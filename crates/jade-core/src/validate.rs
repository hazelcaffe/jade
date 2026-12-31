//! Semantic validation: rules that span several fields, which the JSON Schema
//! can't express.

use std::path::Path;

use crate::diag::Diagnostic;
use crate::interp::resolve_path;
use crate::spec::*;

pub fn validate(config: &Config, base_dir: &Path) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    if config.spec_version() != SPEC_VERSION {
        d.push(Diagnostic::error(
            "/jade",
            format!("unsupported spec version {}: this Jade supports {SPEC_VERSION}", config.spec_version()),
        ));
    }
    match config {
        Config::Host(c) => host(c, &mut d),
        Config::PveVm(c) => vm(c, &mut d),
        Config::PveLxc(c) => lxc(c, &mut d),
        Config::Docker(c) => docker(c, base_dir, &mut d),
    }
    if let Some(os) = config.os() {
        match &os {
            Os::Linux(l) => linux(l, base_dir, &mut d),
            Os::Windows(w) => windows(w, base_dir, &mut d),
        }
    }
    d
}

fn host(c: &HostConfig, d: &mut Vec<Diagnostic>) {
    match (&c.connection, &c.os) {
        (HostConnection::Winrm(_), Os::Linux(_)) => {
            d.push(Diagnostic::error("/connection/type", "WinRM only works with `os.family: \"windows\"`"))
        }
        (HostConnection::Ssh(s), Os::Windows(_)) if s.sudo == Some(true) => {
            d.push(Diagnostic::warning("/connection/sudo", "`sudo` is ignored for Windows hosts"))
        }
        (HostConnection::Docker(_), Os::Windows(_)) => {
            d.push(Diagnostic::error("/os/family", "`connection.type: \"docker\"` works with Linux containers only"))
        }
        (HostConnection::Local(_), os) => {
            let local_windows = cfg!(windows);
            if os.is_windows() != local_windows {
                d.push(Diagnostic::error(
                    "/os/family",
                    format!(
                        "`connection.type: \"local\"` targets this machine, which runs {}",
                        if local_windows { "Windows" } else { "a Unix-like OS" }
                    ),
                ));
            }
        }
        _ => {}
    }
    ssh_auth_checks(
        "/connection",
        match &c.connection {
            HostConnection::Ssh(s) => Some((s.password.is_some(), s.private_key.is_some(), s.passphrase.is_some())),
            _ => None,
        },
        d,
    );
    if let HostConnection::Winrm(w) = &c.connection
        && !w.https
    {
        d.push(Diagnostic::warning(
                "/connection/https",
                "WinRM Basic auth over HTTP sends the password unencrypted, and Windows refuses it unless AllowUnencrypted is on",
            ));
    }
}

fn is_env_name(k: &str) -> bool {
    k.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn docker(c: &DockerConfig, base_dir: &Path, d: &mut Vec<Diagnostic>) {
    if let DockerAccess::Host(h) = &c.docker {
        let s = h.connection.ssh();
        ssh_auth_checks(
            "/docker/connection",
            Some((s.password.is_some(), s.private_key.is_some(), s.passphrase.is_some())),
            d,
        );
    }
    if let Err(e) = crate::docker::service_order(&c.services) {
        d.push(Diagnostic::error("/services", e));
    }
    let mut names: std::collections::BTreeMap<String, &str> = Default::default();
    let mut used_networks = std::collections::BTreeSet::new();
    let mut published: std::collections::BTreeMap<(String, u16, &str), String> = Default::default();
    for (name, s) in &c.services {
        let base = format!("/services/{name}");
        let container = crate::docker::container_name(&c.project, name, s);
        if let Some(other) = names.insert(container.clone(), name) {
            d.push(Diagnostic::error(
                format!("{base}/container_name"),
                format!("container name `{container}` is also used by service `{other}`"),
            ));
        }
        for (i, dep) in s.depends_on.iter().enumerate() {
            if dep == name {
                d.push(Diagnostic::error(format!("{base}/depends_on/{i}"), "a service cannot depend on itself"));
            } else if !c.services.contains_key(dep) {
                d.push(Diagnostic::error(
                    format!("{base}/depends_on/{i}"),
                    format!("no service `{dep}` in this project"),
                ));
            }
        }
        if s.network_mode.is_some() && !s.networks.is_empty() {
            d.push(Diagnostic::error(
                format!("{base}/network_mode"),
                "use either `network_mode` or `networks`, not both",
            ));
        }
        if s.network_mode == Some(NetworkMode::Host) && !s.ports.is_empty() {
            d.push(Diagnostic::warning(format!("{base}/ports"), "`ports` are ignored with `network_mode: \"host\"`"));
        }
        for (i, n) in s.networks.iter().enumerate() {
            used_networks.insert(n.as_str());
            if n != "default" && !c.networks.contains_key(n) {
                d.push(Diagnostic::error(
                    format!("{base}/networks/{i}"),
                    format!("network `{n}` is not declared in `networks`"),
                ));
            }
        }
        if s.networks.is_empty() && s.network_mode.is_none() {
            used_networks.insert("default");
        }
        for (i, p) in s.ports.iter().enumerate() {
            let key = (p.ip.clone().unwrap_or_default(), p.host.unwrap_or(p.container), p.protocol.as_str());
            if let Some(other) = published.insert(key.clone(), name.clone()) {
                d.push(Diagnostic::error(
                    format!("{base}/ports/{i}"),
                    format!("host port {}/{} is already published by `{other}`", key.1, key.2),
                ));
            }
            if let Some(ip) = &p.ip
                && ip.parse::<std::net::IpAddr>().is_err()
            {
                d.push(Diagnostic::error(format!("{base}/ports/{i}/ip"), format!("`{ip}` is not an IP address")));
            }
        }
        let mut targets = std::collections::BTreeSet::new();
        for (i, m) in s.volumes.iter().enumerate() {
            let p = format!("{base}/volumes/{i}");
            if !targets.insert(m.target()) {
                d.push(Diagnostic::error(format!("{p}/target"), format!("`{}` is mounted twice", m.target())));
            }
            if m.target().contains(',') {
                d.push(Diagnostic::error(format!("{p}/target"), "mount paths cannot contain commas"));
            }
            match m {
                DockerMount::Volume(v) if !c.volumes.contains_key(&v.source) => {
                    d.push(Diagnostic::error(
                        format!("{p}/source"),
                        format!("volume `{}` is not declared in `volumes`", v.source),
                    ));
                }
                DockerMount::Bind(b) if b.source.contains(',') => {
                    d.push(Diagnostic::error(format!("{p}/source"), "mount paths cannot contain commas"));
                }
                _ => {}
            }
        }
        for (k, v) in &s.env {
            if !is_env_name(k) {
                d.push(Diagnostic::error(
                    format!("{base}/env/{k}"),
                    format!("`{k}` is not a valid environment variable name"),
                ));
            }
            if v.contains('\n') {
                d.push(Diagnostic::error(format!("{base}/env/{k}"), "environment values cannot contain newlines"));
            }
        }
        for k in s.labels.keys() {
            if k.starts_with("jade.") {
                d.push(Diagnostic::error(format!("{base}/labels/{k}"), "labels starting with `jade.` are reserved"));
            }
        }
        if let Some(os) = &s.os {
            let mut sub = Vec::new();
            match os.clone().into_os() {
                Os::Linux(l) => linux(&l, base_dir, &mut sub),
                Os::Windows(w) => windows(&w, base_dir, &mut sub),
            }
            for mut diag in sub {
                diag.path = format!("{base}{}", diag.path);
                d.push(diag);
            }
            if s.read_only {
                d.push(Diagnostic::warning(format!("{base}/os"), "`os` changes usually fail with `read_only: true`"));
            }
        }
    }
    for key in c.networks.keys() {
        if !used_networks.contains(key.as_str()) {
            d.push(Diagnostic::warning(format!("/networks/{key}"), "no service uses this network"));
        }
    }
    let mut used_volumes = std::collections::BTreeSet::new();
    for s in c.services.values() {
        for m in &s.volumes {
            if let DockerMount::Volume(v) = m {
                used_volumes.insert(v.source.as_str());
            }
        }
    }
    for key in c.volumes.keys() {
        if !used_volumes.contains(key.as_str()) {
            d.push(Diagnostic::warning(format!("/volumes/{key}"), "no service uses this volume"));
        }
    }
}

fn ssh_auth_checks(base: &str, auth: Option<(bool, bool, bool)>, d: &mut Vec<Diagnostic>) {
    if let Some((_pw, key, pass)) = auth
        && pass
        && !key
    {
        d.push(Diagnostic::warning(format!("{base}/passphrase"), "`passphrase` has no effect without `private_key`"));
    }
}

fn pve_access(p: &PveAccess, d: &mut Vec<Diagnostic>) {
    match p {
        PveAccess::Api(a) => {
            if a.url.starts_with("http://") {
                d.push(Diagnostic::warning("/pve/url", "PVE serves its API over HTTPS on port 8006"));
            }
            if a.ca_file.is_some() && !a.verify_tls {
                d.push(Diagnostic::warning("/pve/ca_file", "`ca_file` is unused when `verify_tls` is false"));
            }
        }
        PveAccess::Host(h) => {
            let c = h.connection.ssh();
            ssh_auth_checks(
                "/pve/connection",
                Some((c.password.is_some(), c.private_key.is_some(), c.passphrase.is_some())),
                d,
            );
        }
    }
}

fn tags(base: &str, tags: &[String], d: &mut Vec<Diagnostic>) {
    for (i, t) in tags.iter().enumerate() {
        let ok = !t.is_empty()
            && t.chars().all(|c| c.is_ascii_alphanumeric() || "-_+.".contains(c))
            && !t.starts_with(['-', '_', '+', '.']);
        if !ok {
            d.push(Diagnostic::error(
                format!("{base}/tags/{i}"),
                format!("invalid tag `{t}`: use letters, digits and - _ + . (not at the start)"),
            ));
        }
    }
}

fn ip_rules(
    base: &str,
    ip: Option<&str>,
    gw: Option<&str>,
    ip6: Option<&str>,
    gw6: Option<&str>,
    d: &mut Vec<Diagnostic>,
) {
    let is_static = |v: Option<&str>| v.is_some_and(|s| s.contains('/'));
    if gw.is_some() && !is_static(ip) {
        d.push(Diagnostic::error(format!("{base}/gateway"), "`gateway` needs a static `ip` (CIDR)"));
    }
    if gw6.is_some() && !is_static(ip6) {
        d.push(Diagnostic::error(format!("{base}/gateway6"), "`gateway6` needs a static `ip6` (CIDR)"));
    }
    if let Some(v) = ip6
        && !matches!(v, "auto" | "dhcp" | "manual")
        && !v.contains('/')
    {
        d.push(Diagnostic::error(
            format!("{base}/ip6"),
            "use \"auto\", \"dhcp\" or a CIDR address like \"fd00::10/64\"",
        ));
    }
    if let Some(v) = ip.filter(|v| v.contains('/')) {
        let (addr, prefix) = v.split_once('/').unwrap_or((v, ""));
        let addr_ok = addr.parse::<std::net::Ipv4Addr>().is_ok();
        let prefix_ok = prefix.parse::<u8>().is_ok_and(|p| p <= 32);
        if !addr_ok || !prefix_ok {
            d.push(Diagnostic::error(format!("{base}/ip"), format!("`{v}` is not a valid IPv4 CIDR address")));
        }
    }
}

fn vm(c: &PveVmConfig, d: &mut Vec<Diagnostic>) {
    pve_access(&c.pve, d);
    let v = &c.vm;
    tags("/vm", &v.tags, d);

    let windows_os = c.os.as_ref().is_some_and(Os::is_windows);
    if let Some(t) = v.os_type
        && c.os.is_some()
        && t.is_windows() != windows_os
    {
        d.push(Diagnostic::error("/vm/os_type", format!("`os_type` {t:?} does not match `os.family`").to_lowercase()));
    }
    let os_type = crate::pve::vm::effective_os_type(c);
    let bios = crate::pve::vm::effective_bios(c);
    if os_type == VmOsType::Win11 && bios != Bios::Ovmf {
        d.push(Diagnostic::warning("/vm/bios", "Windows 11 needs UEFI: set `bios: \"ovmf\"`"));
    }
    if v.efi_disk.is_some() && bios != Bios::Ovmf {
        d.push(Diagnostic::warning("/vm/efi_disk", "`efi_disk` is only used with `bios: \"ovmf\"`"));
    }
    if let Some(b) = &v.balloon
        && b.bytes() > v.memory.bytes()
    {
        d.push(Diagnostic::error("/vm/balloon", "`balloon` cannot be larger than `memory`"));
    }
    if v.memory.mib() < 16 {
        d.push(Diagnostic::error("/vm/memory", "memory must be at least 16M"));
    }
    for (i, disk) in v.disks.iter().enumerate() {
        if disk.size.bytes() == 0 {
            d.push(Diagnostic::error(format!("/vm/disks/{i}/size"), "disk size must be larger than 0"));
        }
        if disk.iothread && matches!(disk.bus, DiskBus::Sata | DiskBus::Ide) {
            d.push(Diagnostic::warning(
                format!("/vm/disks/{i}/iothread"),
                "`iothread` only applies to scsi and virtio disks",
            ));
        }
    }
    if let Err(e) = crate::pve::vm::allocate_slots(c) {
        d.push(Diagnostic::error("/vm", e));
    }
    for (i, n) in v.network.iter().enumerate() {
        ip_rules(
            &format!("/vm/network/{i}"),
            n.ip.as_deref(),
            n.gateway.as_deref(),
            n.ip6.as_deref(),
            n.gateway6.as_deref(),
            d,
        );
        if n.ip.as_deref() == Some("manual") {
            d.push(Diagnostic::error(format!("/vm/network/{i}/ip"), "cloud-init does not support `manual`"));
        }
    }
    if let Some(w) = v.install.as_ref().and_then(VmInstall::windows) {
        install_rules(c, w, d);
    }
    let no_drivers = matches!(v.source, VmSource::Iso(_)) && v.cdroms.is_empty() && v.install.is_none();
    if windows_os && v.network.iter().any(|n| n.model == NicModel::Virtio) && no_drivers {
        d.push(Diagnostic::warning(
            "/vm/network",
            "Windows has no VirtIO drivers out of the box: attach virtio-win.iso in `cdroms`, or use the `e1000` model",
        ));
    }
    if windows_os && v.disks.first().is_some_and(|d| matches!(d.bus, DiskBus::Scsi | DiskBus::Virtio)) && no_drivers {
        d.push(Diagnostic::warning(
            "/vm/disks/0/bus",
            "the Windows installer cannot see VirtIO disks without drivers: attach virtio-win.iso in `cdroms`, or use `bus: \"sata\"`",
        ));
    }

    let conn = c.connection.clone().unwrap_or_default();
    match &conn {
        VmGuestConnection::QemuAgent(_) => {
            if c.os.is_some() && !v.agent {
                d.push(Diagnostic::error("/vm/agent", "`connection.type: \"qemu-agent\"` needs `vm.agent: true`"));
            }
            if c.os.is_some() && !v.start {
                d.push(Diagnostic::error(
                    "/vm/start",
                    "`os` can only be applied to a running VM: set `vm.start: true`",
                ));
            }
        }
        VmGuestConnection::Ssh(s) => {
            if c.os.is_some()
                && s.host.is_none()
                && crate::pve::first_static_ip(v.network.iter().map(|n| n.ip.as_deref())).is_none()
                && !v.agent
            {
                d.push(Diagnostic::error(
                    "/connection/host",
                    "set `connection.host`, a static `ip` on the first network, or `vm.agent: true` so Jade can look the address up",
                ));
            }
        }
        VmGuestConnection::Winrm(_) => {
            if !windows_os && c.os.is_some() {
                d.push(Diagnostic::error("/connection/type", "WinRM only works with `os.family: \"windows\"`"));
            }
        }
    }
    if c.connection.is_some() && c.os.is_none() {
        d.push(Diagnostic::warning("/connection", "`connection` is unused without `os`"));
    }
}

fn lxc(c: &PveLxcConfig, d: &mut Vec<Diagnostic>) {
    pve_access(&c.pve, d);
    let l = &c.lxc;
    tags("/lxc", &l.tags, d);
    if !l.template.contains(':') {
        d.push(Diagnostic::error(
            "/lxc/template",
            "use a volume ID like `local:vztmpl/debian-13-standard_13.1-2_amd64.tar.zst`",
        ));
    }
    if l.memory.mib() < 16 {
        d.push(Diagnostic::error("/lxc/memory", "memory must be at least 16M"));
    }
    if l.mounts.len() > 256 {
        d.push(Diagnostic::error("/lxc/mounts", "at most 256 mount points"));
    }
    if l.network.len() > 32 {
        d.push(Diagnostic::error("/lxc/network", "at most 32 network interfaces"));
    }
    for (i, dev) in l.devices.iter().enumerate() {
        if !dev.starts_with("/dev/") || dev.contains(',') {
            d.push(Diagnostic::error(format!("/lxc/devices/{i}"), "use a device path like `/dev/net/tun`"));
        }
    }
    if let Some(f) = &l.features
        && l.unprivileged
        && !f.mount.is_empty()
    {
        d.push(Diagnostic::warning(
            "/lxc/features/mount",
            "unprivileged containers cannot mount most filesystem types; PVE may refuse this",
        ));
    }
    for (i, n) in l.network.iter().enumerate() {
        ip_rules(
            &format!("/lxc/network/{i}"),
            n.ip.as_deref(),
            n.gateway.as_deref(),
            n.ip6.as_deref(),
            n.gateway6.as_deref(),
            d,
        );
    }
    let via_host = matches!(c.pve, PveAccess::Host(_));
    match (&c.connection, &c.os) {
        (Some(LxcGuestConnection::Pct(_)), _) if !via_host => d.push(Diagnostic::error(
            "/connection/type",
            "`pct` runs on the PVE host: it needs `pve.via: \"host\"`. Use `ssh` with the API",
        )),
        (None, Some(_)) if !via_host => d.push(Diagnostic::error(
            "/connection",
            "with `pve.via: \"api\"`, set `connection` (`{ \"type\": \"ssh\" }`) so Jade can reach the container to apply `os`",
        )),
        (Some(LxcGuestConnection::Ssh(s)), Some(_)) => {
            if s.host.is_none() && crate::pve::first_static_ip(l.network.iter().map(|n| n.ip.as_deref())).is_none() && !via_host {
                // With the API, PVE 8.1+ reports container addresses, so this still works.
                d.push(Diagnostic::warning(
                    "/connection/host",
                    "no `connection.host` or static IP: Jade will ask PVE for the container's address (PVE 8.1+)",
                ));
            }
        }
        (Some(_), None) => d.push(Diagnostic::warning("/connection", "`connection` is unused without `os`")),
        _ => {}
    }
    if c.os.is_some() && !l.start {
        d.push(Diagnostic::error(
            "/lxc/start",
            "`os` can only be applied to a running container: set `lxc.start: true`",
        ));
    }
}

fn files(files: &[File], base_dir: &Path, windows: bool, d: &mut Vec<Diagnostic>) {
    for (i, f) in files.iter().enumerate() {
        let p = format!("/os/files/{i}");
        let abs = if windows {
            f.path.len() > 2 && f.path.as_bytes()[1] == b':' || f.path.starts_with("\\\\")
        } else {
            f.path.starts_with('/')
        };
        if !abs {
            d.push(Diagnostic::error(format!("{p}/path"), "use an absolute path"));
        }
        if f.content.is_some() && f.source.is_some() {
            d.push(Diagnostic::error(p.clone(), "set `content` or `source`, not both"));
        }
        if f.kind == FileType::Directory && (f.content.is_some() || f.source.is_some()) {
            d.push(Diagnostic::error(p.clone(), "directories have no `content` or `source`"));
        }
        if let Some(src) = &f.source
            && !resolve_path(base_dir, src).is_file()
        {
            d.push(Diagnostic::error(format!("{p}/source"), format!("local file `{src}` not found")));
        }
        if windows && (f.mode.is_some() || f.owner.is_some() || f.group.is_some()) {
            d.push(Diagnostic::warning(p.clone(), "`mode`, `owner` and `group` are ignored on Windows"));
        }
    }
}

fn services(services: &std::collections::BTreeMap<String, Service>, files: &[File], d: &mut Vec<Diagnostic>) {
    for (name, s) in services {
        for (i, path) in s.restart_on.iter().enumerate() {
            if !files.iter().any(|f| &f.path == path) {
                d.push(Diagnostic::warning(
                    format!("/os/services/{name}/restart_on/{i}"),
                    format!("`{path}` is not in `os.files`, so it never triggers a restart"),
                ));
            }
        }
        if s.state == Some(ServiceState::Stopped) && !s.restart_on.is_empty() {
            d.push(Diagnostic::warning(
                format!("/os/services/{name}/restart_on"),
                "a stopped service is never restarted",
            ));
        }
    }
}

fn linux(os: &LinuxOs, base_dir: &Path, d: &mut Vec<Diagnostic>) {
    for (name, u) in &os.users {
        let p = format!("/os/users/{name}");
        if !valid_linux_name(name) {
            d.push(Diagnostic::error(p.clone(), format!("`{name}` is not a valid Linux user name")));
        }
        if u.password.is_some() && u.password_hash.is_some() {
            d.push(Diagnostic::error(p.clone(), "set `password` or `password_hash`, not both"));
        }
        if u.sudo_nopasswd && !u.admin {
            d.push(Diagnostic::warning(
                format!("{p}/sudo_nopasswd"),
                "`sudo_nopasswd` has no effect without `admin: true`",
            ));
        }
        if u.state == Presence::Absent && name == "root" {
            d.push(Diagnostic::error(p.clone(), "refusing to remove root"));
        }
        if u.admin && !u.sudo_nopasswd && u.password.is_none() && u.password_hash.is_none() && name != "root" {
            d.push(Diagnostic::warning(
                format!("{p}/admin"),
                "sudo will ask for this user's password, and Jade sets none: add `password`, `password_hash` or `sudo_nopasswd: true` (fine if the user already has a password)",
            ));
        }
    }
    for (i, g) in os.groups.iter().enumerate() {
        if !valid_linux_name(g) {
            d.push(Diagnostic::error(format!("/os/groups/{i}"), format!("`{g}` is not a valid group name")));
        }
    }
    files(&os.files, base_dir, false, d);
    services(&os.services, &os.files, d);
    if let Some(s) = &os.ssh_server
        && s.password_auth == Some(false)
        && s.pubkey_auth == Some(false)
    {
        d.push(Diagnostic::warning(
            "/os/ssh_server",
            "both password and key login are off: nobody can log in over SSH",
        ));
    }
}

fn windows(os: &WindowsOs, base_dir: &Path, d: &mut Vec<Diagnostic>) {
    for (name, u) in &os.users {
        let p = format!("/os/users/{name}");
        if name.len() > 20 || name.chars().any(|c| "\"/\\[]:;|=,+*?<>@".contains(c)) {
            d.push(Diagnostic::error(
                p.clone(),
                format!("`{name}` is not a valid Windows user name (max 20 characters, no \"/\\[]:;|=,+*?<>@)"),
            ));
        }
        if u.state == Presence::Present && u.password.is_none() {
            d.push(Diagnostic::warning(
                format!("{p}/password"),
                "new Windows users without a password are created disabled-for-network-logon; set `password`",
            ));
        }
    }
    files(&os.files, base_dir, true, d);
    services(&os.services, &os.files, d);
    for (i, r) in os.registry.iter().enumerate() {
        let p = format!("/os/registry/{i}");
        if r.state == Presence::Present {
            match &r.value {
                None => {
                    d.push(Diagnostic::error(format!("{p}/value"), "`value` is required unless `state` is `absent`"))
                }
                Some(v) => {
                    if let Err(e) = crate::provision::windows::registry_type(r.kind, v) {
                        d.push(Diagnostic::error(format!("{p}/value"), e));
                    }
                }
            }
        }
    }
}

fn valid_linux_name(n: &str) -> bool {
    let mut chars = n.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && n.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' || c == '$')
}

fn install_rules(c: &PveVmConfig, w: &WindowsInstall, d: &mut Vec<Diagnostic>) {
    let v = &c.vm;
    let p = "/vm/install";
    match &v.source {
        VmSource::Iso(iso) if iso.file == w.drivers => {
            d.push(Diagnostic::error(
                format!("{p}/drivers"),
                "`drivers` is the installer ISO; it should be virtio-win.iso",
            ));
        }
        VmSource::Iso(_) => {}
        _ => d.push(Diagnostic::error(p, "an unattended install needs `source.type: \"iso\"` (the Windows ISO)")),
    }
    if let Some(os) = &c.os
        && !os.is_windows()
    {
        d.push(Diagnostic::error(p, "`install` installs Windows, but `os.family` is not `windows`"));
    }
    if v.os_type.is_some_and(|t| !t.is_windows()) {
        d.push(Diagnostic::error("/vm/os_type", "an unattended Windows install needs a Windows `os_type`"));
    }
    if !v.start {
        d.push(Diagnostic::error("/vm/start", "an unattended install runs the VM: set `vm.start: true`"));
    }
    if !v.agent {
        d.push(Diagnostic::error(
            "/vm/agent",
            "Jade watches the install through the QEMU guest agent: set `vm.agent: true`",
        ));
    }
    if v.memory.mib() < 2048 {
        d.push(Diagnostic::warning("/vm/memory", "Windows Setup needs at least 2G of memory (4G for Windows 11)"));
    }
    if v.cpu.as_deref().is_some_and(|cpu| ["kvm64", "qemu64", "kvm32", "qemu32", "486", "pentium"].contains(&cpu)) {
        d.push(Diagnostic::warning(
            "/vm/cpu",
            "Windows 11 24H2 and Server 2025 do not boot on this CPU model (no SSE4.2/POPCNT): use `x86-64-v2-AES` or `host`",
        ));
    }
    if v.disks.is_empty() {
        d.push(Diagnostic::error("/vm/disks", "Windows needs a disk to install to"));
    }
    let name = crate::unattend::computer_name(c);
    if !crate::unattend::valid_computer_name(&name) {
        d.push(Diagnostic::error(
            "/vm/name",
            format!("`{name}` cannot be a Windows computer name (1-15 letters, digits and `-`, not all digits): set `os.hostname`"),
        ));
    }
    let user = &w.admin.user;
    if user.chars().any(|ch| "\"/\\[]:;|=,+*?<>@%".contains(ch)) || user.ends_with('.') || user.trim().is_empty() {
        d.push(Diagnostic::error(format!("{p}/admin/user"), "not a valid Windows user name"));
    }
    if w.product_key.is_none() && crate::unattend::generic_key(&w.image).is_none() {
        d.push(Diagnostic::warning(
            format!("{p}/product_key"),
            "without `product_key`, Windows stops at a product key screen unless `image` names a known edition (e.g. \"Windows 10 Pro\", \"Windows Server 2025 ServerStandard\")",
        ));
    }
    if w.admin.password.is_empty() {
        d.push(Diagnostic::error(format!("{p}/admin/password"), "the admin password cannot be empty"));
    }
    if let Some(VmGuestConnection::Winrm(_)) = &c.connection
        && !w.winrm
    {
        d.push(Diagnostic::warning(
            format!("{p}/winrm"),
            "`connection` is WinRM but the install does not turn WinRM on",
        ));
    }
    if v.network.iter().any(|n| n.ip.as_deref().is_some_and(|ip| ip.contains('/')) && n.gateway.is_some())
        && v.dns.as_ref().is_none_or(|d| d.servers.is_empty())
    {
        d.push(Diagnostic::warning("/vm/dns", "a static IP without `dns.servers` leaves Windows with no DNS server"));
    }
}
