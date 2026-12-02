//! Docker: drives the `docker` CLI on the machine Jade runs on, or on a remote
//! host over SSH. No state file: everything Jade creates carries `jade.*`
//! labels, and each service's container stores the spec it was created from
//! (`jade.spec`) so changes can be diffed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::pve::Change;
use crate::pve::pvesh::HostShell;
use crate::spec::{DockerAccess, DockerConfig, DockerService};
use crate::transport::local::LocalExec;
use crate::transport::ssh::SshExec;
use crate::transport::{ExecOutput, RawExec, sh_quote};

pub const LABEL_PROJECT: &str = "jade.project";
pub const LABEL_SERVICE: &str = "jade.service";
pub const LABEL_SPEC: &str = "jade.spec";

/// A Docker engine.
pub struct Docker {
    shell: Arc<HostShell>,
    version: String,
}

impl Docker {
    pub fn connect(access: &DockerAccess) -> Result<Self> {
        let shell = match access {
            DockerAccess::Local(l) => HostShell::from_raw(Box::new(LocalExec), l.sudo.then_some(None)),
            DockerAccess::Host(h) => {
                let s = h.connection.ssh();
                let opts = s.options();
                let raw = SshExec::connect(&s.host, &opts)?;
                let sudo = opts.sudo.unwrap_or(false).then(|| opts.sudo_password.clone().or(opts.password.clone()));
                HostShell::from_raw(Box::new(raw), sudo)
            }
        };
        let mut me = Docker { shell: Arc::new(shell), version: String::new() };
        let out = me.run(&["version", "--format", "{{.Server.Version}}"], None)?;
        if !out.success() {
            let err = first_line(&out.stderr_str(), &out.stdout_str());
            return Err(Error::Connect(format!("Docker is not usable on {}: {err}", me.shell.describe())));
        }
        me.version = out.stdout_str().trim().to_string();
        Ok(me)
    }

    pub fn describe(&self) -> String {
        format!("Docker {} via {}", self.version, self.shell.describe())
    }

    fn run(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<ExecOutput> {
        self.shell.exec_root(&command(args), stdin)
    }

    /// Run and fail on a non-zero exit.
    fn ok(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
        let out = self.run(args, stdin)?;
        if !out.success() {
            return Err(Error::Command {
                what: format!("docker {}", args.iter().take(2).copied().collect::<Vec<_>>().join(" ")),
                code: out.code,
                output: first_line(&out.stderr_str(), &out.stdout_str()),
            });
        }
        Ok(out.stdout_str())
    }

    /// `docker container inspect`, or `None` if there is no such container.
    pub fn inspect(&self, name: &str) -> Result<Option<Value>> {
        let out = self.run(&["container", "inspect", name], None)?;
        if !out.success() {
            let err = out.stderr_str();
            if err.contains("No such") || err.contains("no such") {
                return Ok(None);
            }
            return Err(Error::Command {
                what: "docker container inspect".into(),
                code: out.code,
                output: err.trim().to_string(),
            });
        }
        let v: Value =
            serde_json::from_str(out.stdout_str().trim()).map_err(|e| Error::other(format!("docker inspect: {e}")))?;
        Ok(v.as_array().and_then(|a| a.first()).cloned())
    }

    /// The local image ID for a reference, if the image is present.
    pub fn image_id(&self, image: &str) -> Result<Option<String>> {
        let out = self.run(&["image", "inspect", "--format", "{{.Id}}", image], None)?;
        Ok(out.success().then(|| out.stdout_str().trim().to_string()))
    }

    pub fn pull(&self, image: &str) -> Result<()> {
        self.ok(&["pull", "--quiet", image], None).map(drop)
    }

    pub fn network_exists(&self, name: &str) -> Result<bool> {
        Ok(self.run(&["network", "inspect", "--format", "{{.Name}}", name], None)?.success())
    }

    pub fn volume_exists(&self, name: &str) -> Result<bool> {
        Ok(self.run(&["volume", "inspect", "--format", "{{.Name}}", name], None)?.success())
    }

    pub fn create_network(&self, project: &str, name: &str, driver: Option<&str>, internal: bool) -> Result<()> {
        let label = format!("{LABEL_PROJECT}={project}");
        let mut args = vec!["network", "create", "--label", &label];
        if let Some(d) = driver {
            args.extend(["--driver", d]);
        }
        if internal {
            args.push("--internal");
        }
        args.push(name);
        self.ok(&args, None).map(drop)
    }

    pub fn create_volume(&self, project: &str, name: &str, driver: Option<&str>) -> Result<()> {
        let label = format!("{LABEL_PROJECT}={project}");
        let mut args = vec!["volume", "create", "--label", &label];
        if let Some(d) = driver {
            args.extend(["--driver", d]);
        }
        args.push(name);
        self.ok(&args, None).map(drop)
    }

    /// Create (not start) a service's container.
    pub fn create(&self, plan: &ServicePlan) -> Result<()> {
        let args: Vec<&str> = plan.create_args.iter().map(String::as_str).collect();
        self.ok(&args, plan.env_file.as_deref())?;
        for (net, alias) in &plan.extra_networks {
            self.ok(&["network", "connect", "--alias", alias, net, &plan.container], None)?;
        }
        Ok(())
    }

    pub fn start(&self, name: &str) -> Result<()> {
        self.ok(&["start", name], None).map(drop)
    }

    /// Remove a container. `volumes` also removes its anonymous volumes.
    pub fn remove(&self, name: &str, volumes: bool) -> Result<()> {
        let args: &[&str] = if volumes { &["rm", "-f", "-v", name] } else { &["rm", "-f", name] };
        self.ok(args, None).map(drop)
    }

    pub fn remove_network(&self, name: &str) -> Result<()> {
        self.ok(&["network", "rm", name], None).map(drop)
    }

    /// Containers of a project: (container name, service label).
    pub fn project_containers(&self, project: &str) -> Result<Vec<(String, String)>> {
        let filter = format!("label={LABEL_PROJECT}={project}");
        let format = format!("{{{{.Names}}}}\t{{{{.Label \"{LABEL_SERVICE}\"}}}}");
        let out = self.ok(&["ps", "-a", "--filter", &filter, "--format", &format], None)?;
        Ok(out.lines().filter_map(|l| l.split_once('\t')).map(|(n, s)| (n.to_string(), s.to_string())).collect())
    }

    /// Networks Jade created for a project.
    pub fn project_networks(&self, project: &str) -> Result<Vec<String>> {
        let filter = format!("label={LABEL_PROJECT}={project}");
        let out = self.ok(&["network", "ls", "--filter", &filter, "--format", "{{.Name}}"], None)?;
        Ok(out.lines().map(str::to_string).filter(|s| !s.is_empty()).collect())
    }

    /// Volumes Jade created for a project.
    pub fn project_volumes(&self, project: &str) -> Result<Vec<String>> {
        let filter = format!("label={LABEL_PROJECT}={project}");
        let out = self.ok(&["volume", "ls", "--filter", &filter, "--format", "{{.Name}}"], None)?;
        Ok(out.lines().map(str::to_string).filter(|s| !s.is_empty()).collect())
    }

    /// Run commands inside a container (for `os`).
    pub fn exec_in(&self, container: &str) -> DockerExec {
        DockerExec { shell: self.shell.clone(), container: container.to_string() }
    }
}

/// `docker exec` into a container, as root.
pub struct DockerExec {
    shell: Arc<HostShell>,
    container: String,
}

impl RawExec for DockerExec {
    fn exec(&mut self, cmd: &str, stdin: Option<&[u8]>) -> Result<ExecOutput> {
        let full = format!("{} sh -c {}", command(&["exec", "-i", "-u", "0", &self.container]), sh_quote(cmd));
        self.shell.exec_root(&full, stdin)
    }

    fn describe(&self) -> String {
        format!("docker exec {} via {}", self.container, self.shell.describe())
    }
}

fn command(args: &[&str]) -> String {
    let mut s = String::from("docker");
    for a in args {
        s.push(' ');
        s.push_str(&sh_quote(a));
    }
    s
}

fn first_line(stderr: &str, stdout: &str) -> String {
    let text = if stderr.trim().is_empty() { stdout } else { stderr };
    text.trim().to_string()
}

// ---------------------------------------------------------------------------
// Planning (pure)
// ---------------------------------------------------------------------------

/// Services in start order: dependencies first, then by name.
pub fn service_order(services: &BTreeMap<String, DockerService>) -> std::result::Result<Vec<String>, String> {
    let mut done: Vec<String> = Vec::new();
    let mut visiting = BTreeSet::new();
    fn visit(
        name: &str,
        services: &BTreeMap<String, DockerService>,
        done: &mut Vec<String>,
        visiting: &mut BTreeSet<String>,
        path: &mut Vec<String>,
    ) -> std::result::Result<(), String> {
        if done.iter().any(|d| d == name) {
            return Ok(());
        }
        path.push(name.to_string());
        if !visiting.insert(name.to_string()) {
            return Err(format!("dependency cycle: {}", path.join(" → ")));
        }
        if let Some(s) = services.get(name) {
            for dep in &s.depends_on {
                visit(dep, services, done, visiting, path)?;
            }
        }
        visiting.remove(name);
        path.pop();
        done.push(name.to_string());
        Ok(())
    }
    for name in services.keys() {
        visit(name, services, &mut done, &mut visiting, &mut Vec::new())?;
    }
    Ok(done)
}

/// Docker name of a service's container.
pub fn container_name(project: &str, service: &str, s: &DockerService) -> String {
    s.container_name.clone().unwrap_or_else(|| format!("{project}-{service}"))
}

/// Networks a service joins, as Docker names (empty with `network_mode`).
pub fn service_networks(c: &DockerConfig, s: &DockerService) -> Vec<String> {
    if s.network_mode.is_some() {
        return Vec::new();
    }
    let keys: Vec<&str> =
        if s.networks.is_empty() { vec!["default"] } else { s.networks.iter().map(String::as_str).collect() };
    keys.iter().map(|k| c.networks.get(*k).cloned().unwrap_or_default().docker_name(&c.project, k)).collect()
}

/// Network keys used by any service (so `default` is only created when used).
pub fn used_networks(c: &DockerConfig) -> BTreeSet<String> {
    let mut used = BTreeSet::new();
    for s in c.services.values() {
        if s.network_mode.is_some() {
            continue;
        }
        if s.networks.is_empty() {
            used.insert("default".to_string());
        }
        used.extend(s.networks.iter().cloned());
    }
    used
}

fn short_hash(v: &str) -> String {
    let d = Sha256::digest(v.as_bytes());
    format!("sha256:{}", &hex::encode(d)[..16])
}

/// What Jade would create for one service.
#[derive(Debug, Clone)]
pub struct ServicePlan {
    pub service: String,
    pub container: String,
    /// The spec stored in the `jade.spec` label; env values are hashed.
    pub spec: Value,
    pub create_args: Vec<String>,
    /// `--env-file /dev/stdin` contents.
    pub env_file: Option<Vec<u8>>,
    /// Networks beyond the first: (network, alias).
    pub extra_networks: Vec<(String, String)>,
}

pub fn plan_service(c: &DockerConfig, service: &str, s: &DockerService) -> ServicePlan {
    let container = container_name(&c.project, service, s);
    let networks = service_networks(c, s);
    let volume_name = |key: &str| c.volumes.get(key).cloned().unwrap_or_default().docker_name(&c.project, key);

    // The stored spec: everything that shapes the container, resolved.
    let mut spec = serde_json::to_value(s).expect("service serializes");
    if let Value::Object(m) = &mut spec {
        for k in ["start", "pull", "os", "depends_on", "container_name", "networks"] {
            m.remove(k);
        }
        if let Some(Value::Object(env)) = m.get_mut("env") {
            for v in env.values_mut() {
                *v = Value::String(short_hash(v.as_str().unwrap_or_default()));
            }
        }
        m.insert("networks".into(), json!(networks));
        if !s.volumes.is_empty() {
            m.insert("volumes".into(), json!(s.volumes.iter().map(|v| v.mount_arg(volume_name)).collect::<Vec<_>>()));
        }
        // A stable key order, so equal specs compare equal as strings too.
        let sorted: BTreeMap<String, Value> = std::mem::take(m).into_iter().collect();
        *m = sorted.into_iter().collect::<Map<_, _>>();
    }

    let mut a: Vec<String> = vec!["create".into(), "--name".into(), container.clone()];
    let mut label = |k: &str, v: &str| {
        a.push("--label".into());
        a.push(format!("{k}={v}"));
    };
    label(LABEL_PROJECT, &c.project);
    label(LABEL_SERVICE, service);
    label(LABEL_SPEC, &spec.to_string());
    for (k, v) in &s.labels {
        label(k, v);
    }
    let mut flag = |f: &str, v: String| {
        a.push(f.into());
        a.push(v);
    };
    flag("--restart", s.restart.as_str().into());
    if let Some(h) = &s.hostname {
        flag("--hostname", h.clone());
    }
    if let Some(u) = &s.user {
        flag("--user", u.clone());
    }
    if let Some(w) = &s.workdir {
        flag("--workdir", w.clone());
    }
    for p in &s.ports {
        flag("--publish", p.publish_arg());
    }
    for v in &s.volumes {
        flag("--mount", v.mount_arg(volume_name));
    }
    let mut extra_networks = Vec::new();
    match (&s.network_mode, networks.split_first()) {
        (Some(mode), _) => flag("--network", mode.as_str().into()),
        (None, Some((first, rest))) => {
            flag("--network", first.clone());
            flag("--network-alias", service.into());
            extra_networks = rest.iter().map(|n| (n.clone(), service.to_string())).collect();
        }
        (None, None) => {}
    }
    for d in &s.dns {
        flag("--dns", d.clone());
    }
    for (h, ip) in &s.extra_hosts {
        flag("--add-host", format!("{h}:{ip}"));
    }
    if let Some(m) = &s.memory {
        flag("--memory", format!("{}b", m.bytes()));
    }
    if let Some(cpus) = s.cpus {
        flag("--cpus", format!("{cpus}"));
    }
    for cap in &s.cap_add {
        flag("--cap-add", cap.clone());
    }
    for cap in &s.cap_drop {
        flag("--cap-drop", cap.clone());
    }
    for d in &s.devices {
        flag("--device", d.clone());
    }
    let mut args_tail: Vec<String> = Vec::new();
    if let Some(ep) = &s.entrypoint {
        if let Some((first, rest)) = ep.split_first() {
            flag("--entrypoint", first.clone());
            args_tail.extend(rest.iter().cloned());
        } else {
            flag("--entrypoint", String::new());
        }
    }
    if s.privileged {
        a.push("--privileged".into());
    }
    if s.init {
        a.push("--init".into());
    }
    if s.read_only {
        a.push("--read-only".into());
    }
    let env_file = (!s.env.is_empty()).then(|| {
        a.push("--env-file".into());
        a.push("/dev/stdin".into());
        s.env.iter().map(|(k, v)| format!("{k}={v}\n")).collect::<String>().into_bytes()
    });
    a.push(s.image.clone());
    a.extend(args_tail);
    if let Some(cmd) = &s.command {
        a.extend(cmd.iter().cloned());
    }
    ServicePlan { service: service.to_string(), container, spec, create_args: a, env_file, extra_networks }
}

fn short(v: Option<&Value>) -> Option<String> {
    v.map(|v| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    })
}

/// Differences between the stored spec of a container and the desired one.
pub fn diff_spec(stored: &Value, desired: &Value) -> Vec<Change> {
    let empty = Map::new();
    let a = stored.as_object().unwrap_or(&empty);
    let b = desired.as_object().unwrap_or(&empty);
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    let mut out = Vec::new();
    for k in keys {
        let (x, y) = (a.get(k), b.get(k));
        if x == y {
            continue;
        }
        if k == "env" {
            let (ex, ey) =
                (x.and_then(Value::as_object).unwrap_or(&empty), y.and_then(Value::as_object).unwrap_or(&empty));
            let names: BTreeSet<&String> = ex.keys().chain(ey.keys()).collect();
            for n in names {
                match (ex.get(n), ey.get(n)) {
                    (p, q) if p == q => {}
                    (None, Some(_)) => {
                        out.push(Change { key: format!("env.{n}"), from: None, to: Some("(set)".into()) })
                    }
                    (Some(_), None) => {
                        out.push(Change { key: format!("env.{n}"), from: Some("(set)".into()), to: None })
                    }
                    _ => out.push(Change {
                        key: format!("env.{n}"),
                        from: Some("(old value)".into()),
                        to: Some("(new value)".into()),
                    }),
                }
            }
            continue;
        }
        out.push(Change { key: k.clone(), from: short(x), to: short(y) });
    }
    out
}

/// The spec stored on an existing container, if Jade created it.
pub fn stored_spec(inspect: &Value) -> Option<Value> {
    let raw = inspect.pointer("/Config/Labels")?.get(LABEL_SPEC)?.as_str()?;
    serde_json::from_str(raw).ok()
}

pub fn label<'a>(inspect: &'a Value, key: &str) -> Option<&'a str> {
    inspect.pointer("/Config/Labels")?.get(key)?.as_str()
}

pub fn is_running(inspect: &Value) -> bool {
    inspect.pointer("/State/Running").and_then(Value::as_bool).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(v: Value) -> DockerConfig {
        serde_json::from_value(v).unwrap()
    }

    fn stack() -> DockerConfig {
        config(json!({
            "jade": 1,
            "project": "blog",
            "networks": { "backend": { "internal": true } },
            "volumes": { "db": {} },
            "services": {
                "web": {
                    "image": "nginx:1.27",
                    "ports": [{ "container": 80, "host": 8080 }],
                    "networks": ["default", "backend"],
                    "depends_on": ["db"],
                    "env": { "MODE": "prod" },
                    "entrypoint": ["/docker-entrypoint.sh", "-x"],
                    "command": ["nginx", "-g", "daemon off;"]
                },
                "db": {
                    "image": "postgres:17",
                    "networks": ["backend"],
                    "volumes": [{ "type": "volume", "source": "db", "target": "/var/lib/postgresql/data" }],
                    "env": { "POSTGRES_PASSWORD": "hunter2" },
                    "memory": "1G"
                }
            }
        }))
    }

    #[test]
    fn orders_dependencies_first() {
        let c = stack();
        assert_eq!(service_order(&c.services).unwrap(), vec!["db", "web"]);
        let mut cyc = c.clone();
        cyc.services.get_mut("db").unwrap().depends_on = vec!["web".into()];
        let err = service_order(&cyc.services).unwrap_err();
        assert!(err.contains("cycle"), "{err}");
    }

    #[test]
    fn builds_create_args() {
        let c = stack();
        let p = plan_service(&c, "web", &c.services["web"]);
        assert_eq!(p.container, "blog-web");
        let args = p.create_args.join(" ");
        assert!(
            args.starts_with(
                "create --name blog-web --label jade.project=blog --label jade.service=web --label jade.spec={"
            ),
            "{args}"
        );
        assert!(args.contains("--publish 8080:80/tcp"));
        assert!(args.contains("--network blog_default --network-alias web"));
        assert!(args.contains("--entrypoint /docker-entrypoint.sh"));
        assert!(args.ends_with("--env-file /dev/stdin nginx:1.27 -x nginx -g daemon off;"), "{args}");
        assert_eq!(p.extra_networks, vec![("blog_backend".to_string(), "web".to_string())]);
        assert_eq!(p.env_file.as_deref(), Some(&b"MODE=prod\n"[..]));
        assert!(!args.contains("prod"), "env values stay off the command line");

        let db = plan_service(&c, "db", &c.services["db"]);
        let args = db.create_args.join(" ");
        assert!(args.contains("--mount type=volume,source=blog_db,target=/var/lib/postgresql/data"));
        assert!(args.contains("--memory 1073741824b"));
        assert!(!db.spec.to_string().contains("hunter2"), "secrets are hashed in the label");
    }

    #[test]
    fn diffs_specs() {
        let c = stack();
        let before = plan_service(&c, "db", &c.services["db"]).spec;
        assert!(diff_spec(&before, &before).is_empty());
        let mut c2 = c.clone();
        let db = c2.services.get_mut("db").unwrap();
        db.image = "postgres:18".into();
        db.env.insert("POSTGRES_PASSWORD".into(), "new".into());
        db.env.insert("TZ".into(), "UTC".into());
        db.start = false; // not part of the container
        let after = plan_service(&c2, "db", &c2.services["db"]).spec;
        let changes = diff_spec(&before, &after);
        let keys: Vec<_> = changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["env.POSTGRES_PASSWORD", "env.TZ", "image"]);
        assert_eq!(changes[2].to.as_deref(), Some("postgres:18"));
    }

    #[test]
    fn network_names() {
        let mut c = stack();
        assert_eq!(used_networks(&c).into_iter().collect::<Vec<_>>(), vec!["backend", "default"]);
        c.networks.insert("proxy".into(), serde_json::from_value(json!({ "external": true })).unwrap());
        c.services.get_mut("web").unwrap().networks = vec!["proxy".into()];
        assert_eq!(service_networks(&c, &c.services["web"]), vec!["proxy"]);
        assert_eq!(used_networks(&c).into_iter().collect::<Vec<_>>(), vec!["backend", "proxy"]);
    }
}
