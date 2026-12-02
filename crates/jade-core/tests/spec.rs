//! The examples, the schema file and the loader must agree.

use std::path::{Path, PathBuf};

use jade_core::interp::Env;
use jade_core::{LoadOptions, load_str};

struct AnyEnv;
impl Env for AnyEnv {
    fn var(&self, name: &str) -> Option<String> {
        Some(format!("test-{name}"))
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn examples() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(root().join("examples/json"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonc"))
        .collect();
    v.sort();
    assert!(v.len() >= 7, "expected the examples, found {v:?}");
    v
}

#[test]
fn every_example_is_valid() {
    for path in examples() {
        let text = std::fs::read_to_string(&path).unwrap();
        let dir = path.parent().unwrap().to_path_buf();
        for interpolate in [false, true] {
            let opts = LoadOptions { base_dir: dir.clone(), env: &AnyEnv, interpolate };
            match load_str(&text, &opts) {
                Ok(l) => {
                    if let Some(w) = l.warnings.first() {
                        panic!("{}: unexpected warning: {w}", path.display());
                    }
                }
                Err(diags) => {
                    let msgs: Vec<String> = diags.iter().map(|d| d.to_string()).collect();
                    panic!("{} (interpolate={interpolate}):\n{}", path.display(), msgs.join("\n"));
                }
            }
        }
    }
}

#[test]
fn every_example_matches_the_schema_file() {
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root().join("schema/jade.schema.json")).unwrap()).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for path in examples() {
        let v = jade_core::jsonc::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let errors: Vec<String> = validator.iter_errors(&v).map(|e| format!("{}: {e}", e.instance_path())).collect();
        assert!(errors.is_empty(), "{}:\n{}", path.display(), errors.join("\n"));
    }
}

#[test]
fn schema_file_is_up_to_date() {
    let on_disk = std::fs::read_to_string(root().join("schema/jade.schema.json")).unwrap();
    assert!(
        on_disk == jade_core::schema::schema_string(),
        "schema/jade.schema.json is stale: run `cargo run -p jade-cli -- schema -o schema/jade.schema.json`"
    );
}

fn errors(src: &str) -> Vec<String> {
    let opts = LoadOptions { base_dir: ".".into(), env: &AnyEnv, interpolate: true };
    match load_str(src, &opts) {
        Ok(_) => vec![],
        Err(d) => d.iter().map(|d| d.to_string()).collect(),
    }
}

const HOST: &str = r#"{ "jade": 1, "kind": "host",
  "connection": { "type": "ssh", "host": "10.0.0.1" },
  "os": { "family": "linux" } }"#;

#[test]
fn minimal_host_is_valid() {
    assert_eq!(errors(HOST), Vec::<String>::new());
}

#[test]
fn unknown_fields_are_rejected_everywhere() {
    let cases = [
        HOST.replace(r#""kind": "host","#, r#""kind": "host", "bogus": 1,"#),
        HOST.replace(r#""host": "10.0.0.1""#, r#""host": "10.0.0.1", "bogus": 1"#),
        HOST.replace(r#""family": "linux""#, r#""family": "linux", "bogus": 1"#),
        HOST.replace(r#""family": "linux""#, r#""family": "linux", "users": { "a": { "bogus": 1 } }"#),
    ];
    for c in cases {
        let e = errors(&c);
        assert!(e.iter().any(|m| m.contains("bogus")), "not rejected:\n{c}\n{e:?}");
    }
}

#[test]
fn errors_point_at_the_field() {
    let e = errors(&HOST.replace(r#""family": "linux""#, r#""family": "linux", "users": { "a": { "admin": "yes" } }"#));
    assert!(e.iter().any(|m| m.contains("/os/users/a/admin")), "{e:?}");
    let e = errors(&HOST.replace(r#""type": "ssh""#, r#""type": "telnet""#));
    assert!(e.iter().any(|m| m.contains("telnet")), "{e:?}");
}

#[test]
fn schema_patterns_are_enforced() {
    let bad_host = HOST.replace(r#""family": "linux""#, r#""family": "linux", "hostname": "bad_name!""#);
    assert!(errors(&bad_host).iter().any(|m| m.contains("/os/hostname")), "{:?}", errors(&bad_host));
    let vm = r#"{ "jade": 1, "kind": "pve-vm",
      "pve": { "via": "api", "url": "https://pve:8006", "auth": { "type": "token", "id": "root@pam!jade", "secret": "s" } },
      "vm": { "id": 50, "name": "x", "memory": "4G", "source": { "type": "empty" }, "disks": [{ "storage": "local-lvm", "size": "8Q" }] } }"#;
    let e = errors(vm);
    assert!(e.iter().any(|m| m.contains("/vm/disks/0/size")), "{e:?}");
}

#[test]
fn cross_field_rules() {
    let lxc_api_os = r#"{ "jade": 1, "kind": "pve-lxc",
      "pve": { "via": "api", "url": "https://pve:8006", "auth": { "type": "token", "id": "root@pam!jade", "secret": "s" } },
      "lxc": { "id": 200, "hostname": "ct", "template": "local:vztmpl/x.tar.zst", "memory": "1G", "rootfs": { "storage": "local-lvm", "size": "8G" } },
      "os": { "family": "linux" } }"#;
    assert!(errors(lxc_api_os).iter().any(|m| m.contains("/connection")));

    let win_lxc = lxc_api_os.replace(r#""os": { "family": "linux" }"#, r#""os": { "family": "windows" }"#);
    assert!(!errors(&win_lxc).is_empty(), "containers must be Linux");
}

const DOCKER: &str = r#"{ "jade": 1, "kind": "docker", "project": "demo",
  "volumes": { "data": {} },
  "services": {
    "db": { "image": "postgres:17", "volumes": [{ "type": "volume", "source": "data", "target": "/var/lib/postgresql/data" }] },
    "web": { "image": "nginx", "depends_on": ["db"], "ports": [{ "container": 80, "host": 8080 }] }
  } }"#;

#[test]
fn docker_projects() {
    assert_eq!(errors(DOCKER), Vec::<String>::new());
    let has = |src: String, needle: &str| {
        let e = errors(&src);
        assert!(e.iter().any(|m| m.contains(needle)), "expected `{needle}` in {e:?}");
    };
    has(DOCKER.replace(r#""depends_on": ["db"]"#, r#""depends_on": ["nope"]"#), "/services/web/depends_on/0");
    has(
        DOCKER.replace(r#""image": "postgres:17""#, r#""image": "postgres:17", "depends_on": ["web"]"#),
        "dependency cycle",
    );
    has(DOCKER.replace(r#""source": "data""#, r#""source": "other""#), "/services/db/volumes/0/source");
    has(
        DOCKER.replace(r#""image": "nginx""#, r#""image": "nginx", "networks": ["front"]"#),
        "/services/web/networks/0",
    );
    has(
        DOCKER.replace(r#""image": "postgres:17""#, r#""image": "postgres:17", "ports": [{ "container": 8080 }]"#),
        "already published",
    );
    has(DOCKER.replace(r#""image": "nginx""#, r#""image": "nginx", "labels": { "jade.x": "1" }"#), "reserved");
    has(DOCKER.replace(r#""image": "nginx""#, r#""image": "nginx", "env": { "1BAD": "x" }"#), "/services/web/env/1BAD");
    has(DOCKER.replace(r#""project": "demo""#, r#""project": "Demo""#), "/project");
    has(
        DOCKER.replace(
            r#""image": "nginx""#,
            r#""image": "nginx", "os": { "family": "linux", "files": [{ "path": "rel" }] }"#,
        ),
        "/services/web/os/files/0",
    );
    // A `docker` connection on a host config: Linux only.
    let host = HOST.replace(r#"{ "type": "ssh", "host": "10.0.0.1" }"#, r#"{ "type": "docker", "container": "web" }"#);
    assert_eq!(errors(&host), Vec::<String>::new());
    has(host.replace(r#""family": "linux""#, r#""family": "windows""#), "Linux containers only");
}
