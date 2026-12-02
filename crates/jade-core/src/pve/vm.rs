//! QEMU VMs: spec → PVE config keys, diffing against the live config, and
//! create / clone / update / resize.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde_json::Value;

use super::{Change, Method, Params, Pve, num, parse_prop_string, parse_pve_size, scalar, text, urldecode, urlencode};
use crate::error::{Error, Result};
use crate::spec::*;

const TASK_TIMEOUT: Duration = Duration::from_secs(30 * 60);

pub fn effective_os_type(c: &PveVmConfig) -> VmOsType {
    c.vm.os_type.unwrap_or(match &c.os {
        Some(Os::Windows(_)) => VmOsType::Win11,
        _ => VmOsType::L26,
    })
}

pub fn effective_bios(c: &PveVmConfig) -> Bios {
    c.vm.bios.unwrap_or(if effective_os_type(c).is_windows() { Bios::Ovmf } else { Bios::Seabios })
}

fn wants_tpm(c: &PveVmConfig) -> bool {
    c.vm.tpm.is_some() || effective_os_type(c) == VmOsType::Win11
}

pub fn needs_cloudinit(vm: &Vm) -> bool {
    if vm.install.is_some() {
        // The install sets IPs itself; Windows has no cloud-init.
        return vm.cloud_init.is_some();
    }
    vm.cloud_init.is_some() || vm.dns.is_some() || vm.network.iter().any(|n| n.ip.is_some() || n.ip6.is_some())
}

/// Which config key each disk, CD-ROM and the cloud-init drive use.
#[derive(Debug, Clone, PartialEq)]
pub struct Slots {
    pub disks: Vec<String>,
    pub cdroms: Vec<String>,
    pub cloudinit: Option<String>,
}

/// Slot layout for a VM. With `existing` (a live config), the boot disk and
/// any cloud-init drive are taken from it (cloned templates bring their own).
pub fn allocate_with(c: &PveVmConfig, existing: Option<&Value>) -> std::result::Result<Slots, String> {
    let vm = &c.vm;
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut disks = Vec::new();
    let mut counters: BTreeMap<&str, usize> = BTreeMap::new();

    let cloned_boot = existing.filter(|_| matches!(vm.source, VmSource::Clone(_))).and_then(boot_disk_key);
    for (i, d) in vm.disks.iter().enumerate() {
        if i == 0
            && let Some(k) = &cloned_boot
        {
            used.insert(k.clone());
            disks.push(k.clone());
            continue;
        }
        let bus = d.bus.as_str();
        let n = counters.entry(bus).or_insert(0);
        loop {
            let key = format!("{bus}{n}");
            *n += 1;
            if !used.contains(&key) {
                if *n - 1 > d.bus.max_index() {
                    return Err(format!("too many {bus} disks (PVE allows {bus}0-{bus}{})", d.bus.max_index()));
                }
                used.insert(key.clone());
                disks.push(key);
                break;
            }
        }
    }

    let existing_ci = existing.and_then(|cfg| {
        cfg.as_object()?
            .iter()
            .find(|(_, v)| v.as_str().is_some_and(|s| s.contains("cloudinit")))
            .map(|(k, _)| k.clone())
    });
    if let Some(k) = &existing_ci {
        used.insert(k.clone());
    }

    let mut pool: Vec<String> = ["ide2", "ide0", "ide1", "ide3"].iter().map(|s| s.to_string()).collect();
    pool.extend((0..=5).map(|i| format!("sata{i}")));
    let mut free = pool.into_iter().filter(|k| !used.contains(k));

    // A live VM keeps its install drives where they are; they are not managed.
    let cd_count = if existing.is_some() { managed_isos(c).len() } else { create_isos(c).len() };
    let mut cdroms = Vec::new();
    for _ in 0..cd_count {
        cdroms.push(free.next().ok_or("too many CD-ROMs: no free IDE/SATA slots left")?);
    }
    let cloudinit = if needs_cloudinit(vm) {
        Some(match existing_ci {
            Some(k) => k,
            None => free.next().ok_or("no free IDE/SATA slot for the cloud-init drive")?,
        })
    } else {
        existing_ci
    };
    Ok(Slots { disks, cdroms, cloudinit })
}

/// ISOs Jade keeps attached: the installer and `cdroms`.
fn managed_isos(c: &PveVmConfig) -> Vec<String> {
    let mut v: Vec<String> = match &c.vm.source {
        VmSource::Iso(i) => vec![i.file.clone()],
        _ => vec![],
    };
    v.extend(c.vm.cdroms.iter().cloned());
    v
}

/// ISOs on a new VM: the managed ones, then for an unattended install the
/// drivers and an empty drive for the answer disk (made once the VM exists).
fn create_isos(c: &PveVmConfig) -> Vec<String> {
    let mut v = managed_isos(c);
    if let Some(w) = c.vm.install.as_ref().and_then(|i| i.windows()) {
        if !v.contains(&w.drivers) {
            v.push(w.drivers.clone());
        }
        v.push("none".into());
    }
    v
}

/// MAC addresses of `net0`, `net1`, ... in a live config.
pub fn macs(c: &PveVmConfig, cfg: &Value) -> Vec<Option<String>> {
    (0..c.vm.network.len()).map(|i| text(cfg, &format!("net{i}")).and_then(nic_mac)).collect()
}

/// `boot` (`order=a;b;c`) without `key`, or None if `key` is not in it.
pub fn boot_without(boot: &str, key: &str) -> Option<String> {
    let order = boot.split(',').find_map(|p| p.strip_prefix("order="))?;
    let devices: Vec<&str> = order.split(';').collect();
    if !devices.contains(&key) {
        return None;
    }
    let kept: Vec<&str> = devices.into_iter().filter(|d| *d != key).collect();
    Some(format!("order={}", kept.join(";")))
}

/// The CD-ROM slot holding `volume`, if any.
pub fn slot_with(cfg: &Value, volume: &str) -> Option<String> {
    cfg.as_object()?
        .iter()
        .find(|(_, v)| v.as_str().is_some_and(|s| s.split(',').next() == Some(volume)))
        .map(|(k, _)| k.clone())
}

pub fn allocate_slots(c: &PveVmConfig) -> std::result::Result<Slots, String> {
    allocate_with(c, None)
}

/// The boot disk of a live config: first disk in `boot: order=...`, else the
/// first disk-looking key.
fn boot_disk_key(cfg: &Value) -> Option<String> {
    let is_disk = |k: &str, v: &str| {
        ["scsi", "virtio", "sata", "ide"].iter().any(|b| k.starts_with(b) && k[b.len()..].parse::<u32>().is_ok())
            && !v.contains("media=cdrom")
            && !v.contains("cloudinit")
    };
    if let Some(order) = text(cfg, "boot").and_then(|b| parse_prop_string(b, "legacy").get("order").cloned()) {
        for k in order.split(';') {
            if let Some(v) = text(cfg, k)
                && is_disk(k, v)
            {
                return Some(k.to_string());
            }
        }
    }
    let obj = cfg.as_object()?;
    for bus in ["scsi", "virtio", "sata", "ide"] {
        for i in 0..31 {
            let k = format!("{bus}{i}");
            if let Some(v) = obj.get(&k).and_then(Value::as_str)
                && is_disk(&k, v)
            {
                return Some(k);
            }
        }
    }
    None
}

fn bool01(b: bool) -> String {
    if b { "1" } else { "0" }.into()
}

/// The option part of a disk string (everything after the volume).
fn disk_opts(d: &VmDisk, creating: bool) -> Vec<(String, String)> {
    let mut o = Vec::new();
    if d.discard {
        o.push(("discard".into(), "on".into()));
    }
    if d.ssd && d.bus != DiskBus::Virtio {
        o.push(("ssd".into(), "1".into()));
    }
    if d.iothread && matches!(d.bus, DiskBus::Scsi | DiskBus::Virtio) {
        o.push(("iothread".into(), "1".into()));
    }
    if let Some(c) = d.cache {
        o.push(("cache".into(), serde_json::to_value(c).unwrap().as_str().unwrap().to_string()));
    }
    if !d.backup {
        o.push(("backup".into(), "0".into()));
    }
    if creating && let Some(f) = d.format {
        o.push(("format".into(), serde_json::to_value(f).unwrap().as_str().unwrap().to_string()));
    }
    o
}

fn join_opts(head: &str, opts: &[(String, String)]) -> String {
    let mut s = head.to_string();
    for (k, v) in opts {
        s.push_str(&format!(",{k}={v}"));
    }
    s
}

/// Do the managed options of a live disk string match the spec?
fn disk_opts_match(d: &VmDisk, current: &BTreeMap<String, String>) -> bool {
    let want: BTreeMap<String, String> = disk_opts(d, false).into_iter().collect();
    let norm = |k: &str, v: Option<&String>| -> Option<String> {
        let v = v.map(String::as_str);
        match (k, v) {
            ("discard", Some("on")) => Some("on".into()),
            ("discard", _) => None,
            ("ssd" | "iothread", Some("1" | "on")) => Some("1".into()),
            ("ssd" | "iothread", _) => None,
            ("backup", Some("0" | "off")) => Some("0".into()),
            ("backup", _) => None,
            ("cache", Some(x)) if !x.is_empty() => Some(x.into()),
            _ => None,
        }
    };
    ["discard", "ssd", "iothread", "cache", "backup"].iter().all(|k| norm(k, want.get(*k)) == norm(k, current.get(*k)))
}

const NIC_MODELS: [&str; 5] = ["virtio", "e1000", "e1000e", "rtl8139", "vmxnet3"];

fn nic_model(n: &VmNic) -> &'static str {
    match n.model {
        NicModel::Virtio => "virtio",
        NicModel::E1000 => "e1000",
        NicModel::E1000e => "e1000e",
        NicModel::Rtl8139 => "rtl8139",
        NicModel::Vmxnet3 => "vmxnet3",
    }
}

pub fn nic_string(n: &VmNic, existing_mac: Option<&str>) -> String {
    let mut s = nic_model(n).to_string();
    if let Some(mac) = n.mac.as_deref().or(existing_mac) {
        s.push_str(&format!("={}", mac.to_ascii_uppercase()));
    }
    s.push_str(&format!(",bridge={}", n.bridge));
    if n.firewall {
        s.push_str(",firewall=1");
    }
    if let Some(t) = n.vlan {
        s.push_str(&format!(",tag={t}"));
    }
    if let Some(m) = n.mtu {
        s.push_str(&format!(",mtu={m}"));
    }
    s
}

fn nic_matches(n: &VmNic, current: &str) -> bool {
    let cur = parse_prop_string(current, "");
    let (model, mac) = cur
        .iter()
        .find(|(k, _)| NIC_MODELS.contains(&k.as_str()))
        .map(|(k, v)| (k.as_str(), Some(v.as_str())))
        .unwrap_or(("", None));
    model == nic_model(n)
        && cur.get("bridge").map(String::as_str) == Some(n.bridge.as_str())
        && cur.get("firewall").is_some_and(|f| f == "1") == n.firewall
        && cur.get("tag").and_then(|t| t.parse::<u16>().ok()) == n.vlan
        && cur.get("mtu").and_then(|t| t.parse::<u16>().ok()) == n.mtu
        && n.mac.as_ref().is_none_or(|m| mac.is_some_and(|x| x.eq_ignore_ascii_case(m)))
}

fn nic_mac(current: &str) -> Option<String> {
    parse_prop_string(current, "").into_iter().find(|(k, _)| NIC_MODELS.contains(&k.as_str())).map(|(_, v)| v)
}

fn ipconfig(n: &VmNic) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(ip) = &n.ip {
        parts.push(format!("ip={ip}"));
    }
    if let Some(gw) = &n.gateway {
        parts.push(format!("gw={gw}"));
    }
    if let Some(ip6) = &n.ip6 {
        parts.push(format!("ip6={ip6}"));
    }
    if let Some(gw6) = &n.gateway6 {
        parts.push(format!("gw6={gw6}"));
    }
    (!parts.is_empty()).then(|| parts.join(","))
}

/// How a desired key compares with the live value.
#[derive(Clone, Copy)]
enum Cmp {
    Exact,
    Trimmed,
    /// `;`/`,`/space separated sets (tags, nameservers).
    Set,
    /// First element / `enabled=` flag (agent).
    Flag,
    /// First element or `cputype=` (cpu).
    CpuType,
    /// URL-encoded newline-separated keys.
    SshKeys,
    /// Property strings compared as maps.
    Props,
    /// Absent means 0.
    ZeroDefault,
    /// Never read back (secrets): only set at creation.
    CreateOnly,
}

struct Desired {
    key: String,
    value: String,
    cmp: Cmp,
}

fn want(list: &mut Vec<Desired>, key: &str, value: impl Into<String>, cmp: Cmp) {
    list.push(Desired { key: key.into(), value: value.into(), cmp });
}

/// Scalar settings. `scratch`: creating from nothing (apply create-time defaults).
fn settings(c: &PveVmConfig, scratch: bool) -> Vec<Desired> {
    let vm = &c.vm;
    let mut d = Vec::new();
    want(&mut d, "name", &vm.name, Cmp::Exact);
    let ostype = serde_json::to_value(effective_os_type(c)).unwrap().as_str().unwrap().to_string();
    want(&mut d, "ostype", ostype, Cmp::Exact);
    want(&mut d, "cores", vm.cores.to_string(), Cmp::Exact);
    want(&mut d, "sockets", vm.sockets.to_string(), Cmp::Exact);
    want(&mut d, "memory", vm.memory.mib().to_string(), Cmp::Exact);
    if let Some(b) = &vm.balloon {
        want(&mut d, "balloon", b.mib().to_string(), Cmp::Exact);
    }
    match (&vm.cpu, scratch) {
        (Some(cpu), _) => want(&mut d, "cpu", cpu, Cmp::CpuType),
        (None, true) => want(&mut d, "cpu", "x86-64-v2-AES", Cmp::CpuType),
        _ => {}
    }
    match (vm.bios, scratch) {
        (Some(b), _) => want(&mut d, "bios", if b == Bios::Ovmf { "ovmf" } else { "seabios" }, Cmp::Exact),
        (None, true) if effective_bios(c) == Bios::Ovmf => want(&mut d, "bios", "ovmf", Cmp::Exact),
        _ => {}
    }
    match (&vm.machine, scratch) {
        (Some(m), _) => want(&mut d, "machine", m, Cmp::Exact),
        (None, true) => want(&mut d, "machine", "q35", Cmp::Exact),
        _ => {}
    }
    match (vm.scsi_controller, scratch) {
        (Some(s), _) => want(&mut d, "scsihw", s.as_str(), Cmp::Exact),
        (None, true) => want(&mut d, "scsihw", "virtio-scsi-single", Cmp::Exact),
        _ => {}
    }
    if let Some(disp) = vm.display {
        let v = serde_json::to_value(disp).unwrap().as_str().unwrap().to_string();
        if disp == Display::Serial0 {
            want(&mut d, "serial0", "socket", Cmp::Exact);
        }
        want(&mut d, "vga", v, Cmp::Flag);
    }
    want(&mut d, "agent", if vm.agent { "enabled=1" } else { "enabled=0" }, Cmp::Flag);
    want(&mut d, "onboot", bool01(vm.start_on_boot), Cmp::ZeroDefault);
    if !vm.tags.is_empty() {
        want(&mut d, "tags", vm.tags.join(";"), Cmp::Set);
    }
    if let Some(desc) = &vm.description {
        want(&mut d, "description", desc, Cmp::Trimmed);
    }
    if let Some(dns) = &vm.dns {
        if !dns.servers.is_empty() {
            want(&mut d, "nameserver", dns.servers.join(" "), Cmp::Set);
        }
        if let Some(s) = &dns.search {
            want(&mut d, "searchdomain", s, Cmp::Exact);
        }
    }
    for (i, n) in vm.network.iter().enumerate() {
        if let Some(ipc) = ipconfig(n) {
            want(&mut d, &format!("ipconfig{i}"), ipc, Cmp::Props);
        }
    }
    if let Some(ci) = &vm.cloud_init {
        if let Some(u) = &ci.user {
            want(&mut d, "ciuser", u, Cmp::Exact);
        }
        if let Some(p) = &ci.password {
            want(&mut d, "cipassword", p, Cmp::CreateOnly);
        }
        if !ci.ssh_keys.is_empty() {
            want(&mut d, "sshkeys", urlencode(&ci.ssh_keys.join("\n")), Cmp::SshKeys);
        }
        want(&mut d, "ciupgrade", bool01(ci.upgrade), Cmp::Flag);
        if let Some(cu) = &ci.custom {
            let mut parts = Vec::new();
            for (k, v) in [("user", &cu.user), ("network", &cu.network), ("meta", &cu.meta), ("vendor", &cu.vendor)] {
                if let Some(v) = v {
                    parts.push(format!("{k}={v}"));
                }
            }
            if !parts.is_empty() {
                want(&mut d, "cicustom", parts.join(","), Cmp::Props);
            }
        }
    }
    d
}

fn matches(cmp: Cmp, want: &str, have: Option<&str>) -> bool {
    let set = |s: &str| -> BTreeSet<String> {
        s.split([';', ',', ' ']).filter(|x| !x.is_empty()).map(str::to_string).collect()
    };
    let flag = |s: &str| -> String {
        let p = parse_prop_string(s, "enabled");
        p.get("enabled").cloned().unwrap_or_default()
    };
    match (cmp, have) {
        (Cmp::CreateOnly, _) => true,
        (Cmp::ZeroDefault, None) => want == "0",
        (Cmp::Flag, None) => want == "0" || want == "enabled=0",
        (Cmp::Set, None) => want.is_empty(),
        (_, None) => false,
        (Cmp::Exact | Cmp::ZeroDefault, Some(h)) => h == want,
        (Cmp::Trimmed, Some(h)) => h.trim() == want.trim(),
        (Cmp::Set, Some(h)) => set(h) == set(want),
        (Cmp::Flag, Some(h)) => {
            let norm = |v: String| {
                if v == "on" {
                    "1".to_string()
                } else if v == "off" {
                    "0".to_string()
                } else {
                    v
                }
            };
            norm(flag(h)) == norm(flag(want))
        }
        (Cmp::CpuType, Some(h)) => {
            let get = |s: &str| parse_prop_string(s, "cputype").get("cputype").cloned().unwrap_or_default();
            get(h) == get(want)
        }
        (Cmp::SshKeys, Some(h)) => {
            let keys = |s: &str| -> BTreeSet<String> {
                urldecode(s).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
            };
            keys(h) == keys(want)
        }
        (Cmp::Props, Some(h)) => parse_prop_string(h, "") == parse_prop_string(want, ""),
    }
}

fn redact(key: &str, v: &str) -> String {
    if key == "cipassword" { "(secret)".into() } else { v.to_string() }
}

fn dash(v: &str) -> Option<String> {
    Some(v.to_string())
}

/// All parameters for creating a VM from scratch (image / iso / empty).
pub fn create_params(c: &PveVmConfig, slots: &Slots) -> Params {
    let vm = &c.vm;
    let mut p: Params = vec![("vmid".into(), vm.id.to_string())];
    for d in settings(c, true) {
        p.push((d.key, d.value));
    }
    if let Some(pool) = &vm.pool {
        p.push(("pool".into(), pool.clone()));
    }
    for (i, (disk, key)) in vm.disks.iter().zip(&slots.disks).enumerate() {
        let head = match (&vm.source, i) {
            (VmSource::Image(img), 0) => format!("{}:0,import-from={}", disk.storage, img.file),
            _ => format!("{}:{}", disk.storage, disk.size.gib_string()),
        };
        p.push((key.clone(), join_opts(&head, &disk_opts(disk, true))));
    }
    let first_storage = vm.disks.first().map(|d| d.storage.clone()).unwrap_or_default();
    if effective_bios(c) == Bios::Ovmf {
        let (storage, keys) = match &vm.efi_disk {
            Some(e) => (e.storage.clone(), e.pre_enrolled_keys),
            None => (first_storage.clone(), true),
        };
        p.push(("efidisk0".into(), format!("{storage}:1,efitype=4m,pre-enrolled-keys={}", bool01(keys))));
    }
    if wants_tpm(c) {
        let storage = vm.tpm.as_ref().map(|t| t.storage.clone()).unwrap_or(first_storage.clone());
        p.push(("tpmstate0".into(), format!("{storage}:1,version=v2.0")));
    }
    for (iso, key) in create_isos(c).iter().zip(&slots.cdroms) {
        p.push((key.clone(), format!("{iso},media=cdrom")));
    }
    if let Some(ci) = &slots.cloudinit {
        let storage = vm.cloud_init.as_ref().and_then(|c| c.storage.clone()).unwrap_or(first_storage);
        p.push((ci.clone(), format!("{storage}:cloudinit")));
    }
    for (i, n) in vm.network.iter().enumerate() {
        p.push((format!("net{i}"), nic_string(n, None)));
    }
    let mut order: Vec<String> = slots.disks.first().cloned().into_iter().collect();
    if matches!(vm.source, VmSource::Iso(_)) {
        order.extend(slots.cdroms.first().cloned());
    }
    if matches!(vm.source, VmSource::Empty(_)) && !vm.network.is_empty() {
        order.push("net0".into());
    }
    p.push(("boot".into(), format!("order={}", order.join(";"))));
    p
}

/// What must change on an existing VM.
#[derive(Debug, Default)]
pub struct Update {
    pub params: Params,
    pub changes: Vec<Change>,
    pub resizes: Vec<(String, Size)>,
    pub warnings: Vec<String>,
}

impl Update {
    pub fn is_empty(&self) -> bool {
        self.params.is_empty() && self.resizes.is_empty()
    }
}

/// Diff the spec against a live config. `first_pass`: right after create/clone
/// (set create-only keys like `cipassword`).
pub fn diff(c: &PveVmConfig, cfg: &Value, first_pass: bool) -> std::result::Result<Update, String> {
    let vm = &c.vm;
    let slots = allocate_with(c, Some(cfg))?;
    let mut u = Update::default();
    let set = |u: &mut Update, key: &str, value: String, from: Option<&str>| {
        u.changes.push(Change { key: key.into(), from: from.map(|f| redact(key, f)), to: dash(&redact(key, &value)) });
        u.params.push((key.into(), value));
    };

    for d in settings(c, false) {
        let have = scalar(cfg, &d.key);
        let ok = if matches!(d.cmp, Cmp::CreateOnly) { !first_pass } else { matches(d.cmp, &d.value, have.as_deref()) };
        if !ok {
            set(&mut u, &d.key, d.value.clone(), have.as_deref());
        }
    }

    let first_storage = vm.disks.first().map(|d| d.storage.clone()).unwrap_or_default();
    for (disk, key) in vm.disks.iter().zip(&slots.disks) {
        match text(cfg, key) {
            None => set(
                &mut u,
                key,
                join_opts(&format!("{}:{}", disk.storage, disk.size.gib_string()), &disk_opts(disk, true)),
                None,
            ),
            Some(cur) => {
                let props = parse_prop_string(cur, "volume");
                if !disk_opts_match(disk, &props) {
                    let vol = props.get("volume").cloned().unwrap_or_default();
                    set(&mut u, key, join_opts(&vol, &disk_opts(disk, false)), Some(cur));
                }
                let have = props.get("size").and_then(|s| parse_pve_size(s)).unwrap_or(0);
                if disk.size.bytes() > have {
                    u.resizes.push((key.clone(), disk.size.clone()));
                    u.changes.push(Change {
                        key: format!("{key} size"),
                        from: Some(Size::from_bytes(have).pve_string()),
                        to: Some(disk.size.pve_string()),
                    });
                } else if disk.size.bytes() < have {
                    u.warnings.push(format!(
                        "{key} is {} but the spec says {}: disks are never shrunk",
                        Size::from_bytes(have).pve_string(),
                        disk.size.pve_string()
                    ));
                }
                let vol_storage = props.get("volume").and_then(|v| v.split(':').next()).unwrap_or("");
                if !vol_storage.is_empty() && vol_storage != disk.storage && !matches!(vm.source, VmSource::Clone(_)) {
                    u.warnings.push(format!(
                        "{key} lives on `{vol_storage}`, not `{}`: Jade does not move disks",
                        disk.storage
                    ));
                }
            }
        }
    }

    if effective_bios(c) == Bios::Ovmf && text(cfg, "efidisk0").is_none() {
        let (storage, keys) = match &vm.efi_disk {
            Some(e) => (e.storage.clone(), e.pre_enrolled_keys),
            None => (first_storage.clone(), true),
        };
        set(&mut u, "efidisk0", format!("{storage}:1,efitype=4m,pre-enrolled-keys={}", bool01(keys)), None);
    }
    if wants_tpm(c) && text(cfg, "tpmstate0").is_none() {
        let storage = vm.tpm.as_ref().map(|t| t.storage.clone()).unwrap_or(first_storage.clone());
        set(&mut u, "tpmstate0", format!("{storage}:1,version=v2.0"), None);
    }

    for (iso, key) in managed_isos(c).iter().zip(&slots.cdroms) {
        let have = text(cfg, key);
        let cur_vol = have.map(|h| parse_prop_string(h, "volume").get("volume").cloned().unwrap_or_default());
        if cur_vol.as_deref() != Some(iso.as_str()) {
            set(&mut u, key, format!("{iso},media=cdrom"), have);
        }
    }
    if let Some(ci) = &slots.cloudinit
        && text(cfg, ci).is_none()
    {
        let storage = vm.cloud_init.as_ref().and_then(|c| c.storage.clone()).unwrap_or(first_storage);
        set(&mut u, ci, format!("{storage}:cloudinit"), None);
    }

    for (i, n) in vm.network.iter().enumerate() {
        let key = format!("net{i}");
        match text(cfg, &key) {
            Some(cur) if nic_matches(n, cur) => {}
            cur => {
                let mac = cur.and_then(nic_mac);
                set(&mut u, &key, nic_string(n, mac.as_deref()), cur);
            }
        }
    }
    for i in vm.network.len()..32 {
        if text(cfg, &format!("net{i}")).is_some() {
            u.warnings.push(format!("net{i} is not in the spec; Jade leaves extra interfaces alone"));
        }
    }
    if let Some(obj) = cfg.as_object() {
        for k in obj.keys() {
            let is_disk =
                ["scsi", "virtio", "sata"].iter().any(|b| k.starts_with(b) && k[b.len()..].parse::<u32>().is_ok());
            if is_disk && !slots.disks.contains(k) && !slots.cdroms.contains(k) && slots.cloudinit.as_ref() != Some(k) {
                let v = obj[k].as_str().unwrap_or("");
                if !v.contains("media=cdrom") && !v.contains("cloudinit") {
                    u.warnings.push(format!("{k} is not in the spec; Jade never deletes disks"));
                }
            }
        }
    }
    Ok(u)
}

/// The VM part of a plan or apply run.
pub struct VmOps<'a> {
    pub pve: &'a Pve,
    pub node: String,
}

impl VmOps<'_> {
    fn base(&self, vmid: u32) -> String {
        format!("/nodes/{}/qemu/{vmid}", self.node)
    }

    pub fn config(&self, vmid: u32) -> Result<Value> {
        self.pve.get(&format!("{}/config", self.base(vmid)))
    }

    pub fn create(&self, c: &PveVmConfig) -> Result<()> {
        match &c.vm.source {
            VmSource::Clone(src) => {
                let src_node = src.node.clone().unwrap_or_else(|| self.node.clone());
                let mut p: Params = vec![
                    ("newid".into(), c.vm.id.to_string()),
                    ("name".into(), c.vm.name.clone()),
                    ("full".into(), bool01(src.full)),
                ];
                if src_node != self.node {
                    p.push(("target".into(), self.node.clone()));
                }
                if let Some(s) = src.storage.as_ref().filter(|_| src.full) {
                    p.push(("storage".into(), s.clone()));
                }
                if let Some(pool) = &c.vm.pool {
                    p.push(("pool".into(), pool.clone()));
                }
                self.pve.call_wait(
                    Method::Post,
                    &format!("/nodes/{src_node}/qemu/{}/clone", src.template),
                    &p,
                    &src_node,
                    TASK_TIMEOUT,
                )?;
            }
            _ => {
                let slots = allocate_slots(c).map_err(Error::other)?;
                let p = create_params(c, &slots);
                self.pve.call_wait(
                    Method::Post,
                    &format!("/nodes/{}/qemu", self.node),
                    &p,
                    &self.node,
                    TASK_TIMEOUT,
                )?;
            }
        }
        Ok(())
    }

    pub fn update(&self, vmid: u32, u: &Update) -> Result<()> {
        if !u.params.is_empty() {
            self.pve.call_wait(
                Method::Post,
                &format!("{}/config", self.base(vmid)),
                &u.params,
                &self.node,
                TASK_TIMEOUT,
            )?;
        }
        for (disk, size) in &u.resizes {
            self.pve.call_wait(
                Method::Put,
                &format!("{}/resize", self.base(vmid)),
                &[("disk".into(), disk.clone()), ("size".into(), size.pve_string())],
                &self.node,
                TASK_TIMEOUT,
            )?;
        }
        Ok(())
    }

    pub fn set_config(&self, vmid: u32, params: &[(String, String)]) -> Result<()> {
        self.pve.call_wait(Method::Post, &format!("{}/config", self.base(vmid)), params, &self.node, TASK_TIMEOUT)?;
        Ok(())
    }

    /// Press a key on the VM's keyboard (QEMU key names: `ret`, `spc`, ...).
    pub fn sendkey(&self, vmid: u32, key: &str) -> Result<()> {
        self.pve.call(Method::Put, &format!("{}/sendkey", self.base(vmid)), &[("key".into(), key.into())])?;
        Ok(())
    }

    /// Keys with changes waiting for a reboot.
    pub fn pending(&self, vmid: u32) -> Result<Vec<String>> {
        let v = self.pve.get(&format!("{}/pending", self.base(vmid)))?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter(|e| e.get("pending").is_some() || e.get("delete").is_some())
                    .filter_map(|e| e.get("key").and_then(Value::as_str).map(str::to_string))
                    .filter(|k| k != "cipassword")
                    .collect()
            })
            .unwrap_or_default())
    }

    pub fn status(&self, vmid: u32) -> Result<String> {
        let v = self.pve.get(&format!("{}/status/current", self.base(vmid)))?;
        Ok(text(&v, "status").unwrap_or("unknown").to_string())
    }

    pub fn start(&self, vmid: u32) -> Result<()> {
        self.pve.call_wait(
            Method::Post,
            &format!("{}/status/start", self.base(vmid)),
            &[],
            &self.node,
            Duration::from_secs(300),
        )?;
        Ok(())
    }

    pub fn reboot(&self, vmid: u32) -> Result<()> {
        self.pve.call_wait(
            Method::Post,
            &format!("{}/status/reboot", self.base(vmid)),
            &[],
            &self.node,
            Duration::from_secs(600),
        )?;
        Ok(())
    }

    pub fn destroy(&self, vmid: u32) -> Result<()> {
        if self.status(vmid)? == "running" {
            self.pve.call_wait(
                Method::Post,
                &format!("{}/status/stop", self.base(vmid)),
                &[],
                &self.node,
                Duration::from_secs(300),
            )?;
        }
        self.pve.call_wait(
            Method::Delete,
            &self.base(vmid),
            &[("purge".into(), "1".into()), ("destroy-unreferenced-disks".into(), "1".into())],
            &self.node,
            TASK_TIMEOUT,
        )?;
        Ok(())
    }

    /// An IPv4 address of the guest, from the QEMU guest agent.
    pub fn guest_ip(&self, vmid: u32) -> Result<Option<String>> {
        let v = self.pve.get(&format!("{}/agent/network-get-interfaces", self.base(vmid)))?;
        let list = v.get("result").unwrap_or(&v);
        Ok(list.as_array().and_then(|ifaces| {
            ifaces
                .iter()
                .filter(|i| text(i, "name") != Some("lo"))
                .flat_map(|i| i.get("ip-addresses").and_then(Value::as_array).cloned().unwrap_or_default())
                .filter(|a| text(a, "ip-address-type") == Some("ipv4"))
                .filter_map(|a| text(&a, "ip-address").map(str::to_string))
                .find(|ip| !ip.starts_with("127.") && !ip.starts_with("169.254."))
        }))
    }
}

pub fn memory_of(cfg: &Value) -> Option<u64> {
    num(cfg, "memory")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg(v: Value) -> PveVmConfig {
        let mut base = json!({
            "jade": 1,
            "pve": { "via": "api", "url": "https://pve:8006", "auth": { "type": "token", "id": "root@pam!jade", "secret": "x" } },
            "vm": {
                "id": 120, "name": "web-01", "memory": "4G", "cores": 2,
                "source": { "type": "image", "file": "local:import/debian-13-genericcloud-amd64.qcow2" },
                "disks": [{ "storage": "local-lvm", "size": "32G" }],
                "network": [{ "bridge": "vmbr0", "ip": "192.168.0.50/24", "gateway": "192.168.0.1" }],
                "cloud_init": { "user": "debian", "ssh_keys": ["ssh-ed25519 AAAA me@x"] }
            }
        });
        json_merge(&mut base, v);
        serde_json::from_value(base).unwrap()
    }

    fn json_merge(a: &mut Value, b: Value) {
        match (a, b) {
            (Value::Object(a), Value::Object(b)) => {
                for (k, v) in b {
                    if k == "source" || v.is_null() {
                        if v.is_null() {
                            a.remove(&k);
                        } else {
                            a.insert(k, v);
                        }
                        continue;
                    }
                    json_merge(a.entry(k).or_insert(Value::Null), v);
                }
            }
            (a, b) => *a = b,
        }
    }

    fn get<'a>(p: &'a Params, k: &str) -> Option<&'a str> {
        p.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn create_from_cloud_image() {
        let c = cfg(json!({}));
        let slots = allocate_slots(&c).unwrap();
        assert_eq!(slots.disks, vec!["scsi0"]);
        assert_eq!(slots.cloudinit.as_deref(), Some("ide2"));
        let p = create_params(&c, &slots);
        assert_eq!(
            get(&p, "scsi0"),
            Some("local-lvm:0,import-from=local:import/debian-13-genericcloud-amd64.qcow2,discard=on,iothread=1")
        );
        assert_eq!(get(&p, "ide2"), Some("local-lvm:cloudinit"));
        assert_eq!(get(&p, "memory"), Some("4096"));
        assert_eq!(get(&p, "ostype"), Some("l26"));
        assert_eq!(get(&p, "scsihw"), Some("virtio-scsi-single"));
        assert_eq!(get(&p, "net0"), Some("virtio,bridge=vmbr0,firewall=1"));
        assert_eq!(get(&p, "ipconfig0"), Some("ip=192.168.0.50/24,gw=192.168.0.1"));
        assert_eq!(get(&p, "sshkeys"), Some("ssh-ed25519%20AAAA%20me%40x"));
        assert_eq!(get(&p, "boot"), Some("order=scsi0"));
        assert_eq!(get(&p, "efidisk0"), None);
    }

    #[test]
    fn windows_iso_layout() {
        let c = cfg(json!({
            "vm": {
                "source": { "type": "iso", "file": "local:iso/Win11.iso" },
                "cdroms": ["local:iso/virtio-win.iso"],
                "network": [{ "bridge": "vmbr0" }],
                "cloud_init": null
            },
            "os": { "family": "windows" }
        }));
        let slots = allocate_slots(&c).unwrap();
        assert_eq!(slots.cdroms, vec!["ide2", "ide0"]);
        assert_eq!(slots.cloudinit, None);
        let p = create_params(&c, &slots);
        assert_eq!(get(&p, "ostype"), Some("win11"));
        assert_eq!(get(&p, "bios"), Some("ovmf"));
        assert_eq!(get(&p, "efidisk0"), Some("local-lvm:1,efitype=4m,pre-enrolled-keys=1"));
        assert_eq!(get(&p, "tpmstate0"), Some("local-lvm:1,version=v2.0"));
        assert_eq!(get(&p, "ide2"), Some("local:iso/Win11.iso,media=cdrom"));
        assert_eq!(get(&p, "ide0"), Some("local:iso/virtio-win.iso,media=cdrom"));
        assert_eq!(get(&p, "boot"), Some("order=scsi0;ide2"));
    }

    #[test]
    fn diff_of_matching_config_is_empty() {
        let c = cfg(json!({}));
        let live = json!({
            "name": "web-01", "ostype": "l26", "cores": 2, "sockets": 1, "memory": "4096",
            "agent": "1", "scsihw": "virtio-scsi-single", "cpu": "x86-64-v2-AES",
            "scsi0": "local-lvm:vm-120-disk-0,discard=on,iothread=1,size=32G",
            "ide2": "local-lvm:vm-120-cloudinit,media=cdrom",
            "net0": "virtio=BC:24:11:AA:BB:CC,bridge=vmbr0,firewall=1",
            "ipconfig0": "gw=192.168.0.1,ip=192.168.0.50/24",
            "ciuser": "debian", "sshkeys": "ssh-ed25519%20AAAA%20me%40x%0A",
        });
        let u = diff(&c, &live, false).unwrap();
        assert!(u.is_empty(), "{:?}", u.changes);
        assert!(u.warnings.is_empty(), "{:?}", u.warnings);
    }

    #[test]
    fn diff_finds_changes_and_keeps_mac() {
        let c = cfg(
            json!({ "vm": { "cores": 4, "disks": [{ "storage": "local-lvm", "size": "64G" }], "tags": ["a", "b"] } }),
        );
        let live = json!({
            "name": "web-01", "ostype": "l26", "cores": 2, "sockets": 1, "memory": 4096, "agent": "enabled=1",
            "scsi0": "local-lvm:vm-120-disk-0,discard=on,iothread=1,size=32G",
            "ide2": "local-lvm:vm-120-cloudinit,media=cdrom",
            "net0": "virtio=BC:24:11:AA:BB:CC,bridge=vmbr1",
            "ipconfig0": "ip=192.168.0.50/24,gw=192.168.0.1",
            "ciuser": "debian", "sshkeys": "ssh-ed25519%20AAAA%20me%40x", "tags": "b;a",
        });
        let u = diff(&c, &live, false).unwrap();
        let keys: Vec<&str> = u.changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["cores", "scsi0 size", "net0"]);
        assert_eq!(get(&u.params, "net0"), Some("virtio=BC:24:11:AA:BB:CC,bridge=vmbr0,firewall=1"));
        assert_eq!(u.resizes[0].0, "scsi0");
    }

    #[test]
    fn clone_uses_template_boot_disk_and_cloudinit() {
        let c = cfg(json!({ "vm": { "source": { "type": "clone", "template": 9000 },
            "disks": [{ "storage": "local-lvm", "size": "20G" }, { "storage": "local-lvm", "size": "100G" }] } }));
        let live = json!({
            "boot": "order=virtio0;net0", "virtio0": "local-lvm:base-9000-disk-0/vm-120-disk-0,size=2G",
            "ide2": "local-lvm:vm-120-cloudinit,media=cdrom", "scsihw": "virtio-scsi-pci"
        });
        let slots = allocate_with(&c, Some(&live)).unwrap();
        assert_eq!(slots.disks, vec!["virtio0", "scsi0"]);
        assert_eq!(slots.cloudinit.as_deref(), Some("ide2"));
        let u = diff(&c, &live, true).unwrap();
        assert_eq!(get(&u.params, "scsi0"), Some("local-lvm:100,discard=on,iothread=1"));
        assert!(u.resizes.iter().any(|(k, s)| k == "virtio0" && s.pve_string() == "20G"));
        // Optional settings left out of the spec are not forced onto clones.
        assert!(get(&u.params, "scsihw").is_none());
    }

    #[test]
    fn boot_order_without_a_drive() {
        assert_eq!(boot_without("order=scsi0;ide2;ide1", "ide1").as_deref(), Some("order=scsi0;ide2"));
        assert_eq!(boot_without("order=scsi0;ide2", "ide1"), None);
        assert_eq!(boot_without("c", "ide1"), None);
    }

    #[test]
    fn too_many_cdroms() {
        let c = cfg(json!({ "vm": { "source": { "type": "iso", "file": "local:iso/a.iso" },
            "cdroms": ["local:iso/b.iso", "local:iso/c.iso", "local:iso/d.iso", "local:iso/e.iso", "local:iso/f.iso",
                       "local:iso/g.iso", "local:iso/h.iso", "local:iso/i.iso", "local:iso/j.iso"] } }));
        assert!(allocate_slots(&c).is_err());
    }
}
