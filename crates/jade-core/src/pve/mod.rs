//! Proxmox VE client.
//!
//! Both access modes speak the same API: the REST client calls
//! `https://host:8006/api2/json/...`, and the host client runs `pvesh` (the
//! PVE API's own command line front end) over SSH. Everything above this
//! module is shared.

pub mod lxc;
pub mod pvesh;
pub mod rest;
pub mod vm;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::error::{Error, Result};
use crate::spec::PveAccess;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
}

pub type Params = Vec<(String, String)>;

pub enum Backend {
    Rest(rest::RestClient),
    Host(pvesh::HostShell),
    /// Recorded responses, for tests.
    #[cfg(test)]
    Mock(std::sync::Mutex<mock::Mock>),
}

/// A connected PVE client.
pub struct Pve {
    pub backend: Backend,
}

impl Pve {
    pub fn connect(access: &PveAccess) -> Result<Self> {
        let backend = match access {
            PveAccess::Api(a) => Backend::Rest(rest::RestClient::connect(a)?),
            PveAccess::Host(h) => Backend::Host(pvesh::HostShell::connect(h.connection.ssh())?),
        };
        Ok(Pve { backend })
    }

    pub fn call(&self, method: Method, path: &str, params: &[(String, String)]) -> Result<Value> {
        match &self.backend {
            Backend::Rest(r) => r.call(method, path, params),
            // pvesh takes the path literally: undo the URL encoding the REST API needs.
            Backend::Host(h) => h.pvesh(method, &urldecode(path), params),
            #[cfg(test)]
            Backend::Mock(m) => m.lock().unwrap().call(method, path, params),
        }
    }

    pub fn get(&self, path: &str) -> Result<Value> {
        self.call(Method::Get, path, &[])
    }

    pub fn host_shell(&self) -> Option<&pvesh::HostShell> {
        match &self.backend {
            Backend::Host(h) => Some(h),
            _ => None,
        }
    }

    pub fn describe(&self) -> String {
        match &self.backend {
            Backend::Rest(r) => r.describe(),
            Backend::Host(h) => format!("pvesh via {}", h.describe()),
            #[cfg(test)]
            Backend::Mock(_) => "mock".into(),
        }
    }

    /// Run a call that may start a task, and wait for the task if it did.
    pub fn call_wait(
        &self,
        method: Method,
        path: &str,
        params: &[(String, String)],
        node: &str,
        timeout: Duration,
    ) -> Result<Value> {
        let v = self.call(method, path, params)?;
        if let Some(upid) = upid_of(&v) {
            self.wait_task(node, &upid, timeout)?;
        }
        Ok(v)
    }

    /// Put an ISO image on `storage` as `iso/{file_name}`, replacing any old one.
    pub fn upload_iso(&self, node: &str, storage: &str, file_name: &str, data: &[u8]) -> Result<()> {
        match &self.backend {
            Backend::Rest(r) => {
                let path = format!("/nodes/{node}/storage/{storage}/upload");
                let v = r.upload(&path, &[("content", "iso")], "filename", file_name, data)?;
                if let Some(upid) = upid_of(&v) {
                    self.wait_task(node, &upid, Duration::from_secs(600))?;
                }
                Ok(())
            }
            Backend::Host(h) => {
                let volume = format!("{storage}:iso/{file_name}");
                let out = h.exec_root(&format!("pvesm path {}", crate::transport::sh_quote(&volume)), None)?;
                let dest = out.stdout_str().trim().to_string();
                if !out.success() || dest.is_empty() {
                    return Err(Error::Pve(format!("pvesm path {volume}: {}", out.stderr_str().trim())));
                }
                let q = crate::transport::sh_quote(&dest);
                let tmp = crate::transport::sh_quote(&format!("{dest}.part"));
                let out =
                    h.exec_root(&format!("mkdir -p \"$(dirname {q})\" && cat > {tmp} && mv -f {tmp} {q}"), Some(data))?;
                if !out.success() {
                    return Err(Error::Pve(format!("writing {dest}: {}", out.stderr_str().trim())));
                }
                Ok(())
            }
            #[cfg(test)]
            Backend::Mock(m) => {
                m.lock().unwrap().call(
                    Method::Post,
                    &format!("/nodes/{node}/storage/{storage}/upload"),
                    &[("filename".into(), file_name.into())],
                )?;
                Ok(())
            }
        }
    }

    pub fn volume_exists(&self, node: &str, volume: &str) -> bool {
        let storage = volume.split(':').next().unwrap_or_default();
        self.get(&format!("/nodes/{node}/storage/{storage}/content/{}", urlencode(volume))).is_ok()
    }

    /// Delete a volume, e.g. `local:iso/x.iso`.
    pub fn delete_volume(&self, node: &str, volume: &str) -> Result<()> {
        let storage = volume.split(':').next().unwrap_or_default();
        self.call_wait(
            Method::Delete,
            &format!("/nodes/{node}/storage/{storage}/content/{}", urlencode(volume)),
            &[],
            node,
            Duration::from_secs(120),
        )?;
        Ok(())
    }

    /// Wait for a task to finish; fail if it did not end with `OK`.
    pub fn wait_task(&self, node: &str, upid: &str, timeout: Duration) -> Result<()> {
        // Tasks may run on another node than the one we asked (e.g. clones).
        let task_node = upid.split(':').nth(1).filter(|n| !n.is_empty()).unwrap_or(node);
        let path = format!("/nodes/{task_node}/tasks/{}/status", urlencode(upid));
        let start = Instant::now();
        let mut delay = Duration::from_millis(300);
        loop {
            let st = self.get(&path)?;
            if st.get("status").and_then(Value::as_str) == Some("stopped") {
                let exit = st.get("exitstatus").and_then(Value::as_str).unwrap_or("unknown");
                if exit == "OK" || exit.starts_with("WARNINGS") {
                    return Ok(());
                }
                let log = self
                    .call(
                        Method::Get,
                        &format!("/nodes/{task_node}/tasks/{}/log", urlencode(upid)),
                        &[("limit".into(), "50".into())],
                    )
                    .ok()
                    .and_then(|l| {
                        l.as_array().map(|lines| {
                            lines
                                .iter()
                                .filter_map(|x| x.get("t").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                    })
                    .unwrap_or_default();
                return Err(Error::Pve(format!("task {upid} failed: {exit}\n{log}")));
            }
            if start.elapsed() > timeout {
                return Err(Error::Timeout(format!("task {upid} still running after {}s", timeout.as_secs())));
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(2));
        }
    }

    /// The node Jade talks to (the API endpoint's node, or the SSH host's node).
    pub fn local_node(&self) -> Result<String> {
        let status = self.get("/cluster/status")?;
        if let Some(n) = status.as_array().and_then(|a| {
            a.iter().find(|e| {
                e.get("type").and_then(Value::as_str) == Some("node")
                    && e.get("local").map(|l| l.as_i64() == Some(1) || l.as_bool() == Some(true)).unwrap_or(false)
            })
        }) && let Some(name) = n.get("name").and_then(Value::as_str)
        {
            return Ok(name.to_string());
        }
        let nodes = self.get("/nodes")?;
        let list: Vec<&str> = nodes
            .as_array()
            .map(|a| a.iter().filter_map(|n| n.get("node").and_then(Value::as_str)).collect())
            .unwrap_or_default();
        match list.as_slice() {
            [one] => Ok(one.to_string()),
            _ => Err(Error::Pve(format!("cannot tell which node to use (found {}); set `pve.node`", list.join(", ")))),
        }
    }

    /// Look up a guest by VM ID anywhere in the cluster.
    pub fn find_guest(&self, vmid: u32) -> Result<Option<GuestInfo>> {
        let all = self.call(Method::Get, "/cluster/resources", &[("type".into(), "vm".into())])?;
        Ok(all.as_array().and_then(|a| {
            a.iter().find(|r| r.get("vmid").and_then(Value::as_u64) == Some(vmid as u64)).map(|r| GuestInfo {
                node: r.get("node").and_then(Value::as_str).unwrap_or_default().to_string(),
                kind: r.get("type").and_then(Value::as_str).unwrap_or_default().to_string(),
                name: r.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                status: r.get("status").and_then(Value::as_str).unwrap_or_default().to_string(),
                template: r
                    .get("template")
                    .map(|t| t.as_i64() == Some(1) || t.as_bool() == Some(true))
                    .unwrap_or(false),
            })
        }))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GuestInfo {
    pub node: String,
    /// `qemu` or `lxc`.
    pub kind: String,
    pub name: String,
    pub status: String,
    pub template: bool,
}

/// A UPID in an API response, if the call started a task.
pub fn upid_of(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    let s = s.trim();
    if s.starts_with("UPID:") {
        return Some(s.lines().next().unwrap_or(s).trim().to_string());
    }
    // pvesh may print task output with the UPID on its own line.
    s.lines().map(str::trim).find(|l| l.starts_with("UPID:")).map(str::to_string)
}

/// The first static IPv4 address (without prefix) in a list of `ip` settings.
pub fn first_static_ip<'a>(ips: impl Iterator<Item = Option<&'a str>>) -> Option<String> {
    ips.flatten().find(|ip| ip.contains('/')).and_then(|ip| ip.split('/').next()).map(str::to_string)
}

/// `encodeURIComponent`: what PVE expects for `sshkeys`, and for path segments.
pub fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn urldecode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse a PVE property string like `virtio=AA:BB,bridge=vmbr0,firewall=1`.
/// Entries without `=` get the key `""` (e.g. the volume in a disk string)
/// unless `default_key` is given.
pub fn parse_prop_string(s: &str, default_key: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for part in s.split(',') {
        match part.split_once('=') {
            Some((k, v)) => {
                out.insert(k.trim().to_string(), v.trim().to_string());
            }
            None if !part.is_empty() => {
                out.insert(default_key.to_string(), part.trim().to_string());
            }
            None => {}
        }
    }
    out
}

/// Read a numeric field that PVE may send as a number or a string.
pub fn num(v: &Value, key: &str) -> Option<u64> {
    let x = v.get(key)?;
    x.as_u64().or_else(|| x.as_str().and_then(|s| s.parse().ok()))
}

pub fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// A config value as a string, whether PVE sent a string, number or bool.
pub fn scalar(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(if *b { "1" } else { "0" }.to_string()),
        _ => None,
    }
}

/// Parse a PVE disk size like `32G`, `512M`, `1T`.
pub fn parse_pve_size(s: &str) -> Option<u64> {
    crate::spec::Size::parse(s).ok().map(|x| x.bytes())
}

/// A property that changed.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Change {
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

#[cfg(test)]
pub mod mock {
    //! A scripted PVE API for tests.
    use super::*;

    pub struct Mock {
        pub routes: Vec<(Method, String, Value)>,
        pub calls: Vec<(Method, String, Params)>,
    }

    impl Mock {
        pub fn new() -> Self {
            Mock { routes: Vec::new(), calls: Vec::new() }
        }
        pub fn on(mut self, method: Method, path: &str, response: Value) -> Self {
            self.routes.push((method, path.to_string(), response));
            self
        }
        pub fn call(&mut self, method: Method, path: &str, params: &[(String, String)]) -> Result<Value> {
            self.calls.push((method, path.to_string(), params.to_vec()));
            self.routes
                .iter()
                .rev()
                .find(|(m, p, _)| {
                    *m == method && (p == path || (p.ends_with('*') && path.starts_with(&p[..p.len() - 1])))
                })
                .map(|(_, _, v)| v.clone())
                .ok_or_else(|| Error::Pve(format!("mock: no route for {method:?} {path}")))
        }
    }

    impl Default for Mock {
        fn default() -> Self {
            Self::new()
        }
    }

    pub fn pve(mock: Mock) -> Pve {
        Pve { backend: Backend::Mock(std::sync::Mutex::new(mock)) }
    }

    pub fn calls(p: &Pve) -> Vec<(Method, String, Params)> {
        match &p.backend {
            Backend::Mock(m) => m.lock().unwrap().calls.clone(),
            _ => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_encoding_round_trips() {
        let key = "ssh-ed25519 AAAA+/= me@host";
        let enc = urlencode(key);
        assert_eq!(enc, "ssh-ed25519%20AAAA%2B%2F%3D%20me%40host");
        assert_eq!(urldecode(&enc), key);
    }

    #[test]
    fn prop_strings() {
        let p = parse_prop_string("virtio=BC:24:11:00:00:01,bridge=vmbr0,firewall=1", "");
        assert_eq!(p["virtio"], "BC:24:11:00:00:01");
        assert_eq!(p["bridge"], "vmbr0");
        let d = parse_prop_string("local-lvm:vm-100-disk-0,discard=on,size=32G", "volume");
        assert_eq!(d["volume"], "local-lvm:vm-100-disk-0");
        assert_eq!(parse_pve_size(&d["size"]), Some(32 << 30));
    }

    #[test]
    fn upids() {
        assert_eq!(
            upid_of(&Value::String("UPID:pve:00001:x:y:qmcreate:100:root@pam:".into())).as_deref(),
            Some("UPID:pve:00001:x:y:qmcreate:100:root@pam:")
        );
        assert_eq!(upid_of(&Value::String("some log\nUPID:pve:1:2\n".into())).as_deref(), Some("UPID:pve:1:2"));
        assert_eq!(upid_of(&Value::Null), None);
    }

    #[test]
    fn static_ip() {
        assert_eq!(first_static_ip([Some("dhcp"), Some("10.0.0.5/24")].into_iter()), Some("10.0.0.5".into()));
        assert_eq!(first_static_ip([None, Some("dhcp")].into_iter()), None);
    }

    /// Found on a real PVE 9 host: pvesh takes paths literally, so the
    /// URL-encoded task ID the REST API needs must be decoded for it.
    #[test]
    fn host_backend_passes_raw_paths_to_pvesh() {
        use std::sync::{Arc, Mutex};

        use crate::transport::{ExecOutput, RawExec};

        struct Recorder(Arc<Mutex<Vec<String>>>);
        impl RawExec for Recorder {
            fn exec(&mut self, command: &str, _stdin: Option<&[u8]>) -> Result<ExecOutput> {
                self.0.lock().unwrap().push(command.to_string());
                let out = r#"{"status":"stopped","exitstatus":"OK"}"#;
                Ok(ExecOutput { code: 0, stdout: out.as_bytes().to_vec(), stderr: Vec::new() })
            }
            fn describe(&self) -> String {
                "recorder".into()
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let shell = pvesh::HostShell::from_raw(Box::new(Recorder(log.clone())), None);
        let pve = Pve { backend: Backend::Host(shell) };
        let upid = "UPID:pve1:000AB668:0297270A:6B105ACF:vzstart:9901:root@pam:";
        pve.wait_task("pve1", upid, Duration::from_secs(5)).unwrap();
        let cmds = log.lock().unwrap();
        assert_eq!(cmds.len(), 1);
        assert!(cmds[0].contains(&format!("/nodes/pve1/tasks/{upid}/status")), "{}", cmds[0]);
    }
}
