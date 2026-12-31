//! LXC containers: spec → PVE config keys, diffing and create / update / resize.

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::Value;

use super::{Change, Method, Params, Pve, parse_prop_string, parse_pve_size, text};
use crate::error::{Error, Result};
use crate::spec::*;

const TASK_TIMEOUT: Duration = Duration::from_secs(30 * 60);

fn bool01(b: bool) -> String {
    if b { "1" } else { "0" }.into()
}

pub fn effective_swap(l: &Lxc) -> u64 {
    l.swap.as_ref().map(Size::mib).unwrap_or(512)
}

pub fn nic_name(n: &LxcNic, i: usize) -> String {
    n.name.clone().unwrap_or_else(|| format!("eth{i}"))
}

pub fn nic_string(n: &LxcNic, i: usize, existing_mac: Option<&str>) -> String {
    let mut s = format!("name={},bridge={}", nic_name(n, i), n.bridge);
    if n.firewall {
        s.push_str(",firewall=1");
    }
    if let Some(mac) = n.mac.as_deref().or(existing_mac) {
        s.push_str(&format!(",hwaddr={}", mac.to_ascii_uppercase()));
    }
    if let Some(t) = n.vlan {
        s.push_str(&format!(",tag={t}"));
    }
    if let Some(m) = n.mtu {
        s.push_str(&format!(",mtu={m}"));
    }
    if let Some(ip) = &n.ip {
        s.push_str(&format!(",ip={ip}"));
    }
    if let Some(gw) = &n.gateway {
        s.push_str(&format!(",gw={gw}"));
    }
    if let Some(ip6) = &n.ip6 {
        s.push_str(&format!(",ip6={ip6}"));
    }
    if let Some(gw6) = &n.gateway6 {
        s.push_str(&format!(",gw6={gw6}"));
    }
    s
}

fn nic_matches(n: &LxcNic, i: usize, current: &str) -> bool {
    let mut cur = parse_prop_string(current, "");
    let mut want = parse_prop_string(&nic_string(n, i, None), "");
    // PVE adds `type=veth`; and the MAC only counts if the spec pins one.
    cur.remove("type");
    if n.mac.is_none() {
        cur.remove("hwaddr");
    } else if let Some(m) = cur.get_mut("hwaddr") {
        *m = m.to_ascii_uppercase();
    }
    if cur.get("firewall").map(String::as_str) == Some("0") {
        cur.remove("firewall");
    }
    want.remove("type");
    cur == want
}

pub fn features_string(l: &Lxc) -> Option<String> {
    let f = match &l.features {
        Some(f) => f.clone(),
        // PVE's UI turns nesting on for new unprivileged containers.
        None if l.unprivileged => LxcFeatures { nesting: Some(true), ..Default::default() },
        None => return None,
    };
    let mut parts = Vec::new();
    for (k, v) in [("nesting", f.nesting), ("keyctl", f.keyctl), ("fuse", f.fuse)] {
        if let Some(v) = v {
            parts.push(format!("{k}={}", bool01(v)));
        }
    }
    if !f.mount.is_empty() {
        parts.push(format!("mount={}", f.mount.join(";")));
    }
    (!parts.is_empty()).then(|| parts.join(","))
}

fn features_match(want: &str, have: Option<&str>) -> bool {
    let norm = |s: &str| -> BTreeSet<(String, String)> {
        parse_prop_string(s, "").into_iter().filter(|(_, v)| v != "0").collect()
    };
    norm(want) == norm(have.unwrap_or(""))
}

fn mount_string(m: &LxcMount, alloc: bool, volume: Option<&str>) -> String {
    match m {
        LxcMount::Volume(v) => {
            let head = match (alloc, volume) {
                (true, _) | (_, None) => format!("{}:{}", v.storage, v.size.gib_string()),
                (false, Some(vol)) => vol.to_string(),
            };
            let mut s = format!("{head},mp={}", v.path);
            if v.backup {
                s.push_str(",backup=1");
            }
            if v.read_only {
                s.push_str(",ro=1");
            }
            s
        }
        LxcMount::Bind(b) => {
            let mut s = format!("{},mp={}", b.source, b.path);
            if b.read_only {
                s.push_str(",ro=1");
            }
            s
        }
    }
}

fn mount_matches(m: &LxcMount, current: &str) -> bool {
    let cur = parse_prop_string(current, "volume");
    let flag = |k: &str| cur.get(k).is_some_and(|v| v == "1");
    match m {
        LxcMount::Volume(v) => {
            cur.get("mp").map(String::as_str) == Some(v.path.as_str())
                && flag("backup") == v.backup
                && flag("ro") == v.read_only
        }
        LxcMount::Bind(b) => {
            cur.get("mp").map(String::as_str) == Some(b.path.as_str())
                && cur.get("volume").map(String::as_str) == Some(b.source.as_str())
                && flag("ro") == b.read_only
        }
    }
}

/// Parameters for `POST /nodes/{node}/lxc`.
pub fn create_params(l: &Lxc, dns: Option<&Dns>) -> Params {
    let mut p: Params = vec![
        ("vmid".into(), l.id.to_string()),
        ("hostname".into(), l.hostname.clone()),
        ("ostemplate".into(), l.template.clone()),
        ("unprivileged".into(), bool01(l.unprivileged)),
        ("cores".into(), l.cores.to_string()),
        ("memory".into(), l.memory.mib().to_string()),
        ("swap".into(), effective_swap(l).to_string()),
        ("rootfs".into(), format!("{}:{}", l.rootfs.storage, l.rootfs.size.gib_string())),
        ("onboot".into(), bool01(l.start_on_boot)),
    ];
    if let Some(f) = features_string(l) {
        p.push(("features".into(), f));
    }
    for (i, n) in l.network.iter().enumerate() {
        p.push((format!("net{i}"), nic_string(n, i, None)));
    }
    for (i, m) in l.mounts.iter().enumerate() {
        p.push((format!("mp{i}"), mount_string(m, true, None)));
    }
    for (i, d) in l.devices.iter().enumerate() {
        p.push((format!("dev{i}"), d.clone()));
    }
    if let Some(dns) = dns {
        if !dns.servers.is_empty() {
            p.push(("nameserver".into(), dns.servers.join(" ")));
        }
        if let Some(s) = &dns.search {
            p.push(("searchdomain".into(), s.clone()));
        }
    }
    if let Some(root) = &l.root {
        if let Some(pw) = &root.password {
            p.push(("password".into(), pw.clone()));
        }
        if !root.ssh_keys.is_empty() {
            p.push(("ssh-public-keys".into(), root.ssh_keys.join("\n")));
        }
    }
    if !l.tags.is_empty() {
        p.push(("tags".into(), l.tags.join(";")));
    }
    if let Some(d) = &l.description {
        p.push(("description".into(), d.clone()));
    }
    if let Some(pool) = &l.pool {
        p.push(("pool".into(), pool.clone()));
    }
    p
}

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

pub fn diff(l: &Lxc, dns: Option<&Dns>, cfg: &Value) -> Update {
    let mut u = Update::default();
    let set = |u: &mut Update, key: &str, value: String, from: Option<String>| {
        let to = if key == "password" { "(secret)".to_string() } else { value.clone() };
        u.changes.push(Change { key: key.into(), from, to: Some(to) });
        u.params.push((key.into(), value));
    };
    let s = |k: &str| text(cfg, k).map(str::to_string).or_else(|| super::num(cfg, k).map(|n| n.to_string()));

    for (k, v) in [
        ("hostname", l.hostname.clone()),
        ("cores", l.cores.to_string()),
        ("memory", l.memory.mib().to_string()),
        ("swap", effective_swap(l).to_string()),
    ] {
        if s(k).as_deref() != Some(v.as_str()) {
            set(&mut u, k, v, s(k));
        }
    }
    let onboot = s("onboot").unwrap_or_else(|| "0".into());
    if onboot != bool01(l.start_on_boot) {
        set(&mut u, "onboot", bool01(l.start_on_boot), Some(onboot));
    }
    if !l.tags.is_empty() {
        let have: BTreeSet<String> = s("tags")
            .unwrap_or_default()
            .split([';', ',', ' '])
            .filter(|x| !x.is_empty())
            .map(str::to_string)
            .collect();
        let want: BTreeSet<String> = l.tags.iter().cloned().collect();
        if have != want {
            set(&mut u, "tags", l.tags.join(";"), s("tags"));
        }
    }
    if let Some(d) = &l.description
        && s("description").map(|x| x.trim().to_string()) != Some(d.trim().to_string())
    {
        set(&mut u, "description", d.clone(), s("description"));
    }
    if let Some(dns) = dns {
        if !dns.servers.is_empty() {
            let have: BTreeSet<String> =
                s("nameserver").unwrap_or_default().split_whitespace().map(str::to_string).collect();
            if have != dns.servers.iter().cloned().collect() {
                set(&mut u, "nameserver", dns.servers.join(" "), s("nameserver"));
            }
        }
        if let Some(sd) = &dns.search
            && s("searchdomain").as_deref() != Some(sd.as_str())
        {
            set(&mut u, "searchdomain", sd.clone(), s("searchdomain"));
        }
    }
    // Only enforce features the spec sets explicitly on existing containers.
    if l.features.is_some()
        && let Some(f) = features_string(l)
        && !features_match(&f, s("features").as_deref())
    {
        set(&mut u, "features", f, s("features"));
    }
    let unpriv = s("unprivileged").map(|v| v == "1").unwrap_or(false);
    if unpriv != l.unprivileged {
        u.warnings.push(format!(
            "container is {}, the spec says {}: this cannot change after creation",
            if unpriv { "unprivileged" } else { "privileged" },
            if l.unprivileged { "unprivileged" } else { "privileged" }
        ));
    }

    for (i, n) in l.network.iter().enumerate() {
        let key = format!("net{i}");
        match s(&key) {
            Some(cur) if nic_matches(n, i, &cur) => {}
            cur => {
                let mac = cur.as_deref().and_then(|c| parse_prop_string(c, "").get("hwaddr").cloned());
                set(&mut u, &key, nic_string(n, i, mac.as_deref()), cur);
            }
        }
    }

    // rootfs: grow only.
    if let Some(cur) = s("rootfs") {
        let have = parse_prop_string(&cur, "volume").get("size").and_then(|x| parse_pve_size(x)).unwrap_or(0);
        grow(&mut u, "rootfs", &l.rootfs.size, have);
    }
    for (i, m) in l.mounts.iter().enumerate() {
        let key = format!("mp{i}");
        match s(&key) {
            None => set(&mut u, &key, mount_string(m, true, None), None),
            Some(cur) => {
                if !mount_matches(m, &cur) {
                    let props = parse_prop_string(&cur, "volume");
                    let vol = props.get("volume").cloned();
                    if let LxcMount::Bind(_) = m {
                        set(&mut u, &key, mount_string(m, false, None), Some(cur.clone()));
                    } else {
                        set(&mut u, &key, mount_string(m, false, vol.as_deref()), Some(cur.clone()));
                    }
                }
                if let LxcMount::Volume(v) = m {
                    let have =
                        parse_prop_string(&cur, "volume").get("size").and_then(|x| parse_pve_size(x)).unwrap_or(0);
                    grow(&mut u, &key, &v.size, have);
                }
            }
        }
    }
    for (i, d) in l.devices.iter().enumerate() {
        let key = format!("dev{i}");
        let cur = s(&key);
        // Options like `mode=0666` may have been set by hand; only the path is ours.
        let have = cur.as_deref().and_then(|c| parse_prop_string(c, "path").get("path").cloned());
        if have.as_deref() != Some(d.as_str()) {
            set(&mut u, &key, d.clone(), cur);
        }
    }
    u
}

fn grow(u: &mut Update, key: &str, want: &Size, have: u64) {
    if want.bytes() > have {
        u.resizes.push((key.to_string(), want.clone()));
        u.changes.push(Change {
            key: format!("{key} size"),
            from: Some(Size::from_bytes(have).pve_string()),
            to: Some(want.pve_string()),
        });
    } else if want.bytes() < have {
        u.warnings.push(format!(
            "{key} is {} but the spec says {}: volumes are never shrunk",
            Size::from_bytes(have).pve_string(),
            want.pve_string()
        ));
    }
}

pub struct LxcOps<'a> {
    pub pve: &'a Pve,
    pub node: String,
}

impl LxcOps<'_> {
    fn base(&self, vmid: u32) -> String {
        format!("/nodes/{}/lxc/{vmid}", self.node)
    }

    pub fn config(&self, vmid: u32) -> Result<Value> {
        self.pve.get(&format!("{}/config", self.base(vmid)))
    }

    /// Is the template on its storage?
    pub fn template_present(&self, template: &str) -> Result<bool> {
        let (storage, _) =
            template.split_once(':').ok_or_else(|| Error::other(format!("bad template volume `{template}`")))?;
        let content = self.pve.call(
            Method::Get,
            &format!("/nodes/{}/storage/{storage}/content", self.node),
            &[("content".into(), "vztmpl".into())],
        )?;
        Ok(content.as_array().is_some_and(|a| a.iter().any(|c| text(c, "volid") == Some(template))))
    }

    /// `pveam download`: fetch a template from the appliance index.
    pub fn download_template(&self, template: &str) -> Result<()> {
        let (storage, path) = template.split_once(':').unwrap_or(("local", template));
        let file = path.rsplit('/').next().unwrap_or(path);
        self.pve
            .call_wait(
                Method::Post,
                &format!("/nodes/{}/aplinfo", self.node),
                &[("storage".into(), storage.into()), ("template".into(), file.into())],
                &self.node,
                TASK_TIMEOUT,
            )
            .map_err(|e| {
                Error::Pve(format!(
                    "could not download `{file}` from the appliance index ({e}). List available names with `pveam available --section system`"
                ))
            })?;
        Ok(())
    }

    pub fn create(&self, l: &Lxc, dns: Option<&Dns>) -> Result<()> {
        let p = create_params(l, dns);
        self.pve.call_wait(Method::Post, &format!("/nodes/{}/lxc", self.node), &p, &self.node, TASK_TIMEOUT)?;
        Ok(())
    }

    pub fn update(&self, vmid: u32, u: &Update) -> Result<()> {
        if !u.params.is_empty() {
            self.pve.call_wait(
                Method::Put,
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

    pub fn pending(&self, vmid: u32) -> Result<Vec<String>> {
        let v = self.pve.get(&format!("{}/pending", self.base(vmid)))?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter(|e| e.get("pending").is_some() || e.get("delete").is_some())
                    .filter_map(|e| e.get("key").and_then(Value::as_str).map(str::to_string))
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
            Duration::from_secs(300),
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

    /// An IPv4 address of the container (PVE 8.1+ `interfaces` endpoint).
    pub fn guest_ip(&self, vmid: u32) -> Result<Option<String>> {
        let v = self.pve.get(&format!("{}/interfaces", self.base(vmid)))?;
        Ok(v.as_array().and_then(|a| {
            a.iter()
                .filter(|i| text(i, "name") != Some("lo"))
                .filter_map(|i| text(i, "inet"))
                .map(|ip| ip.split('/').next().unwrap_or(ip).to_string())
                .find(|ip| !ip.starts_with("127."))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lxc(extra: Value) -> Lxc {
        let mut v = json!({
            "id": 200, "hostname": "ct-01", "template": "local:vztmpl/debian-13-standard_13.1-2_amd64.tar.zst",
            "memory": "2G", "cores": 2, "rootfs": { "storage": "local-lvm", "size": "8G" },
            "network": [{ "bridge": "vmbr0", "ip": "dhcp" }]
        });
        if let (Value::Object(a), Value::Object(b)) = (&mut v, extra) {
            a.extend(b);
        }
        serde_json::from_value(v).unwrap()
    }

    fn get<'a>(p: &'a Params, k: &str) -> Option<&'a str> {
        p.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn create() {
        let l = lxc(json!({ "mounts": [
            { "type": "volume", "path": "/srv", "storage": "local-lvm", "size": "16G", "backup": true },
            { "type": "bind", "path": "/mnt/media", "source": "/tank/media", "read_only": true }
        ], "root": { "password": "pw", "ssh_keys": ["k1", "k2"] } }));
        let p = create_params(
            &l,
            Some(&Dns { servers: vec!["1.1.1.1".into(), "9.9.9.9".into()], search: Some("lan".into()) }),
        );
        assert_eq!(get(&p, "rootfs"), Some("local-lvm:8"));
        assert_eq!(get(&p, "memory"), Some("2048"));
        assert_eq!(get(&p, "swap"), Some("512"));
        assert_eq!(get(&p, "unprivileged"), Some("1"));
        assert_eq!(get(&p, "features"), Some("nesting=1"));
        assert_eq!(get(&p, "net0"), Some("name=eth0,bridge=vmbr0,firewall=1,ip=dhcp"));
        assert_eq!(get(&p, "mp0"), Some("local-lvm:16,mp=/srv,backup=1"));
        assert_eq!(get(&p, "mp1"), Some("/tank/media,mp=/mnt/media,ro=1"));
        assert_eq!(get(&p, "nameserver"), Some("1.1.1.1 9.9.9.9"));
        assert_eq!(get(&p, "ssh-public-keys"), Some("k1\nk2"));
    }

    #[test]
    fn diff_matches_live() {
        let l = lxc(json!({}));
        let live = json!({
            "hostname": "ct-01", "cores": 2, "memory": 2048, "swap": 512, "unprivileged": 1,
            "rootfs": "local-lvm:vm-200-disk-0,size=8G", "features": "nesting=1",
            "net0": "name=eth0,bridge=vmbr0,firewall=1,hwaddr=BC:24:11:00:00:01,ip=dhcp,type=veth",
        });
        let u = diff(&l, None, &live);
        assert!(u.is_empty(), "{:?}", u.changes);
        assert!(u.warnings.is_empty());
    }

    #[test]
    fn devices() {
        let l = lxc(json!({ "devices": ["/dev/net/tun"] }));
        assert_eq!(get(&create_params(&l, None), "dev0"), Some("/dev/net/tun"));
        let mut live = json!({
            "hostname": "ct-01", "cores": 2, "memory": 2048, "swap": 512, "unprivileged": 1,
            "rootfs": "local-lvm:vm-200-disk-0,size=8G",
            "net0": "name=eth0,bridge=vmbr0,firewall=1,hwaddr=BC:24:11:00:00:01,ip=dhcp,type=veth",
        });
        assert_eq!(get(&diff(&l, None, &live).params, "dev0"), Some("/dev/net/tun"));
        for same in ["/dev/net/tun", "path=/dev/net/tun,mode=0666"] {
            live["dev0"] = json!(same);
            assert!(diff(&l, None, &live).is_empty(), "{same}");
        }
    }

    #[test]
    fn diff_grows_and_updates() {
        let l = lxc(json!({ "memory": "4G", "rootfs": { "storage": "local-lvm", "size": "16G" } }));
        let live = json!({
            "hostname": "ct-01", "cores": 2, "memory": 2048, "swap": 512, "unprivileged": 1,
            "rootfs": "local-lvm:vm-200-disk-0,size=8G",
            "net0": "name=eth0,bridge=vmbr1,hwaddr=BC:24:11:00:00:01,ip=dhcp,type=veth",
        });
        let u = diff(&l, None, &live);
        assert_eq!(get(&u.params, "memory"), Some("4096"));
        assert_eq!(get(&u.params, "net0"), Some("name=eth0,bridge=vmbr0,firewall=1,hwaddr=BC:24:11:00:00:01,ip=dhcp"));
        assert_eq!(u.resizes, vec![("rootfs".to_string(), Size::parse("16G").unwrap())]);
    }
}
