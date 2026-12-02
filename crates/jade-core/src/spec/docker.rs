//! Docker: a Compose-style project (services, networks, volumes) on a
//! Docker engine reached locally or over SSH.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{LinuxOnlyOs, Size, SshConnection};

pub(crate) fn yes() -> bool {
    true
}

/// Where the Docker engine runs. Jade drives the `docker` CLI there.
/// Defaults to `{ "via": "local" }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "via", rename_all = "kebab-case")]
pub enum DockerAccess {
    /// The `docker` CLI on the machine Jade runs on (honours `DOCKER_HOST` and
    /// the current Docker context).
    #[schemars(title = "DockerLocalAccess")]
    Local(DockerLocalAccess),
    /// The `docker` CLI on another machine, over SSH.
    #[schemars(title = "DockerHostAccess")]
    Host(DockerHostAccess),
}

impl Default for DockerAccess {
    fn default() -> Self {
        DockerAccess::Local(DockerLocalAccess::default())
    }
}

impl DockerAccess {
    pub fn is_local(&self) -> bool {
        matches!(self, DockerAccess::Local(_))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerLocalAccess {
    /// Run `docker` through `sudo`. Default false (be in the `docker` group, or root).
    #[serde(default)]
    pub sudo: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerHostAccess {
    /// SSH connection to the Docker host. Its `sudo` defaults to false here:
    /// the SSH user should be root or in the `docker` group.
    pub connection: DockerHostConnection,
}

/// How to reach the Docker host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum DockerHostConnection {
    #[schemars(title = "SshConnection")]
    Ssh(SshConnection),
}

impl DockerHostConnection {
    pub fn ssh(&self) -> &SshConnection {
        match self {
            DockerHostConnection::Ssh(s) => s,
        }
    }
}

/// One service: a container. Containers are immutable: when the service (or
/// its image) changes, Jade replaces the container. Keep data in volumes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerService {
    /// Image reference, e.g. `nginx:1.27` or `ghcr.io/org/app@sha256:...`.
    #[schemars(extend("examples" = ["nginx:1.27-alpine", "postgres:17"]), length(min = 1))]
    pub image: String,
    /// When to pull the image. Default `missing`.
    #[serde(default)]
    pub pull: PullPolicy,
    /// Override the image's `ENTRYPOINT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,
    /// Override the image's `CMD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// User to run as (`name`, `uid` or `uid:gid`). Default: the image's `USER`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Working directory. Default: the image's `WORKDIR`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^/"))]
    pub workdir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(
        pattern = r"^[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(\.[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*$"
    ))]
    pub hostname: Option<String>,
    /// Environment variables. Values are passed on stdin, not the command line.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Extra labels. Labels starting with `jade.` are reserved.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// Published ports.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<DockerPort>,
    /// Named volumes (declared in the project's `volumes`), bind mounts and tmpfs mounts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volumes: Vec<DockerMount>,
    /// Project networks (keys of the project's `networks`) to join. On each,
    /// other services reach this one by its service name. Default: the
    /// project's `default` network.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<String>,
    /// Use the host's network stack, or none, instead of project networks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_mode: Option<NetworkMode>,
    /// Services to create and start before this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// DNS servers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dns: Vec<String>,
    /// Extra `/etc/hosts` entries: hostname → IP (`host-gateway` for the Docker host).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_hosts: BTreeMap<String, String>,
    /// Restart policy. Default `unless-stopped`.
    #[serde(default)]
    pub restart: RestartPolicy,
    /// Memory limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<Size>,
    /// CPU limit, in CPUs (`1.5` = one and a half cores).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.01))]
    pub cpus: Option<f64>,
    /// Give the container full access to the host. Avoid unless needed.
    #[serde(default)]
    pub privileged: bool,
    /// Linux capabilities to add, e.g. `NET_ADMIN`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cap_add: Vec<String>,
    /// Linux capabilities to drop, e.g. `ALL`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cap_drop: Vec<String>,
    /// Host devices, e.g. `/dev/dri:/dev/dri`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Run an init process (`tini`) as PID 1, which reaps zombies and forwards signals.
    #[serde(default)]
    pub init: bool,
    /// Mount the root filesystem read-only.
    #[serde(default)]
    pub read_only: bool,
    /// Start the container. Default true.
    #[serde(default = "yes")]
    pub start: bool,
    /// Container name. Default `<project>-<service>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^[a-zA-Z0-9][a-zA-Z0-9_.-]*$"), length(max = 128))]
    pub container_name: Option<String>,
    /// The OS inside the container, applied with `docker exec` as root after
    /// it starts. The image needs `sh`. Prefer baking changes into the image;
    /// this is for a user, file or package on top of a stock one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<LinuxOnlyOs>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkMode {
    Host,
    None,
}

impl NetworkMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            NetworkMode::Host => "host",
            NetworkMode::None => "none",
        }
    }
}

/// A project network.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerNetwork {
    /// Network driver. Default `bridge`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    /// No outside access: containers on it can only reach each other.
    #[serde(default)]
    pub internal: bool,
    /// Use an existing network instead of creating one. Jade never deletes it.
    #[serde(default)]
    pub external: bool,
    /// Docker name. Default `<project>_<key>`, or `<key>` when `external`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^[a-zA-Z0-9][a-zA-Z0-9_.-]*$"))]
    pub name: Option<String>,
}

/// A named volume. Volumes survive container replacement and `destroy`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerVolume {
    /// Volume driver. Default `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    /// Use an existing volume instead of creating one.
    #[serde(default)]
    pub external: bool,
    /// Docker name. Default `<project>_<key>`, or `<key>` when `external`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^[a-zA-Z0-9][a-zA-Z0-9_.-]*$"))]
    pub name: Option<String>,
}

impl DockerNetwork {
    pub fn docker_name(&self, project: &str, key: &str) -> String {
        resource_name(project, key, self.name.as_deref(), self.external)
    }
}

impl DockerVolume {
    pub fn docker_name(&self, project: &str, key: &str) -> String {
        resource_name(project, key, self.name.as_deref(), self.external)
    }
}

fn resource_name(project: &str, key: &str, name: Option<&str>, external: bool) -> String {
    match name {
        Some(n) => n.to_string(),
        None if external => key.to_string(),
        None => format!("{project}_{key}"),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PullPolicy {
    /// Pull only if the image is not on the host.
    #[default]
    Missing,
    /// Pull on every apply; the container is replaced if the image changed.
    Always,
    /// Never pull; the image must already be on the host.
    Never,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    No,
    Always,
    #[default]
    UnlessStopped,
    OnFailure,
}

impl RestartPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            RestartPolicy::No => "no",
            RestartPolicy::Always => "always",
            RestartPolicy::UnlessStopped => "unless-stopped",
            RestartPolicy::OnFailure => "on-failure",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerPort {
    /// Port inside the container.
    #[schemars(range(min = 1, max = 65535))]
    pub container: u16,
    /// Port on the Docker host. Defaults to `container`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 65535))]
    pub host: Option<u16>,
    #[serde(default)]
    pub protocol: Protocol,
    /// Host address to listen on, e.g. `127.0.0.1`. Default: all addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
}

impl DockerPort {
    /// `-p` syntax: `[ip:]host:container/protocol`.
    pub fn publish_arg(&self) -> String {
        let host = self.host.unwrap_or(self.container);
        let proto = self.protocol.as_str();
        match &self.ip {
            Some(ip) if ip.contains(':') => format!("[{ip}]:{host}:{}/{proto}", self.container),
            Some(ip) => format!("{ip}:{host}:{}/{proto}", self.container),
            None => format!("{host}:{}/{proto}", self.container),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Tcp,
    Udp,
}

impl Protocol {
    pub fn as_str(&self) -> &'static str {
        match self {
            Protocol::Tcp => "tcp",
            Protocol::Udp => "udp",
        }
    }
}

/// A mount, discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum DockerMount {
    /// A named volume from the project's `volumes`.
    #[schemars(title = "DockerVolumeMount")]
    Volume(DockerVolumeMount),
    /// A directory or file on the Docker host.
    #[schemars(title = "DockerBindMount")]
    Bind(DockerBindMount),
    /// An in-memory filesystem.
    #[schemars(title = "DockerTmpfsMount")]
    Tmpfs(DockerTmpfsMount),
}

impl DockerMount {
    pub fn target(&self) -> &str {
        match self {
            DockerMount::Volume(m) => &m.target,
            DockerMount::Bind(m) => &m.target,
            DockerMount::Tmpfs(m) => &m.target,
        }
    }

    /// `--mount` syntax. `volume_name` maps a volume key to its Docker name.
    pub fn mount_arg(&self, volume_name: impl Fn(&str) -> String) -> String {
        match self {
            DockerMount::Volume(m) => {
                format!(
                    "type=volume,source={},target={}{}",
                    volume_name(&m.source),
                    m.target,
                    if m.read_only { ",readonly" } else { "" }
                )
            }
            DockerMount::Bind(m) => {
                format!(
                    "type=bind,source={},target={}{}",
                    m.source,
                    m.target,
                    if m.read_only { ",readonly" } else { "" }
                )
            }
            DockerMount::Tmpfs(m) => match &m.size {
                Some(s) => format!("type=tmpfs,target={},tmpfs-size={}", m.target, s.bytes()),
                None => format!("type=tmpfs,target={}", m.target),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerVolumeMount {
    /// Key in the project's `volumes`.
    #[schemars(regex(pattern = r"^[a-zA-Z0-9][a-zA-Z0-9_.-]*$"))]
    pub source: String,
    /// Path inside the container.
    #[schemars(regex(pattern = r"^/"))]
    pub target: String,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerBindMount {
    /// Absolute path on the Docker host.
    #[schemars(regex(pattern = r"^/"))]
    pub source: String,
    /// Path inside the container.
    #[schemars(regex(pattern = r"^/"))]
    pub target: String,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerTmpfsMount {
    /// Path inside the container.
    #[schemars(regex(pattern = r"^/"))]
    pub target: String,
    /// Size limit. Default: half the host's memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
}
