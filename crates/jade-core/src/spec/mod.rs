//! The Jade spec: one document describes one machine.
//!
//! These types are the single source of truth. The JSON Schema
//! (`schema/jade.schema.json`) and the TypeScript types in the npm package are
//! generated from them.

pub mod connection;
pub mod docker;
pub mod os;
pub mod pve;
pub mod size;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use connection::*;
pub use docker::*;
pub use os::*;
pub use pve::*;
pub use size::Size;

/// The current spec version.
pub const SPEC_VERSION: u32 = 1;

/// A Jade document. `kind` picks what is being deployed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind")]
#[schemars(title = "Jade configuration")]
#[allow(clippy::large_enum_variant)] // parsed once per run; boxing would only add noise
pub enum Config {
    /// An existing Linux or Windows machine, reached over SSH, WinRM, or locally.
    #[serde(rename = "host")]
    #[schemars(title = "HostConfig")]
    Host(HostConfig),
    /// A Proxmox VE virtual machine, plus (optionally) the OS inside it.
    #[serde(rename = "pve-vm")]
    #[schemars(title = "PveVmConfig")]
    PveVm(PveVmConfig),
    /// A Proxmox VE LXC container, plus (optionally) the OS inside it.
    #[serde(rename = "pve-lxc")]
    #[schemars(title = "PveLxcConfig")]
    PveLxc(PveLxcConfig),
    /// A set of Docker containers, Compose-style, on a local or remote Docker engine.
    #[serde(rename = "docker")]
    #[schemars(title = "DockerConfig")]
    Docker(DockerConfig),
}

/// A generic Linux or Windows host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    /// Editor hint: path or URL of the Jade JSON Schema. Ignored by Jade.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Spec version. Always `1`.
    #[schemars(extend("const" = 1))]
    pub jade: u32,
    pub connection: HostConnection,
    pub os: Os,
}

/// A Proxmox VE virtual machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PveVmConfig {
    /// Editor hint: path or URL of the Jade JSON Schema. Ignored by Jade.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Spec version. Always `1`.
    #[schemars(extend("const" = 1))]
    pub jade: u32,
    pub pve: PveAccess,
    pub vm: Vm,
    /// How to reach the OS inside the VM to apply `os`. Default `qemu-agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<VmGuestConnection>,
    /// The OS inside the VM. Omit to only manage the VM itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
}

/// A Proxmox VE LXC container.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PveLxcConfig {
    /// Editor hint: path or URL of the Jade JSON Schema. Ignored by Jade.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Spec version. Always `1`.
    #[schemars(extend("const" = 1))]
    pub jade: u32,
    pub pve: PveAccess,
    pub lxc: Lxc,
    /// How to reach the OS inside the container to apply `os`. Default `pct`
    /// with `pve.via: "host"`; required with `pve.via: "api"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<LxcGuestConnection>,
    /// The OS inside the container. Omit to only manage the container itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<LinuxOnlyOs>,
}

/// A Docker project: services (containers), networks and volumes, like a
/// Compose file. Jade replaces containers whose service changed and removes
/// containers of services no longer listed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerConfig {
    /// Editor hint: path or URL of the Jade JSON Schema. Ignored by Jade.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Spec version. Always `1`.
    #[schemars(extend("const" = 1))]
    pub jade: u32,
    /// Where the Docker engine runs. Default `{ "via": "local" }`.
    #[serde(default)]
    pub docker: DockerAccess,
    /// Project name. Prefixes container, network and volume names, and labels
    /// everything Jade creates so it can find it again.
    #[schemars(regex(pattern = r"^[a-z0-9][a-z0-9_-]*$"), length(max = 63))]
    pub project: String,
    /// The containers, by service name.
    #[schemars(extend("propertyNames" = { "pattern": "^[a-zA-Z0-9][a-zA-Z0-9_.-]*$" }), extend("minProperties" = 1))]
    pub services: std::collections::BTreeMap<String, DockerService>,
    /// Networks, by key. A `default` network is created for services that
    /// list none; declare `default` to configure it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub networks: std::collections::BTreeMap<String, DockerNetwork>,
    /// Named volumes, by key.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub volumes: std::collections::BTreeMap<String, DockerVolume>,
    /// Remove containers of this project whose service is no longer listed. Default true.
    #[serde(default = "docker::yes")]
    pub remove_orphans: bool,
}

impl Config {
    pub fn kind(&self) -> &'static str {
        match self {
            Config::Host(_) => "host",
            Config::PveVm(_) => "pve-vm",
            Config::PveLxc(_) => "pve-lxc",
            Config::Docker(_) => "docker",
        }
    }

    pub fn spec_version(&self) -> u32 {
        match self {
            Config::Host(c) => c.jade,
            Config::PveVm(c) => c.jade,
            Config::PveLxc(c) => c.jade,
            Config::Docker(c) => c.jade,
        }
    }

    /// The OS section, if any.
    pub fn os(&self) -> Option<Os> {
        match self {
            Config::Host(c) => Some(c.os.clone()),
            Config::PveVm(c) => c.os.clone(),
            Config::PveLxc(c) => c.os.clone().map(LinuxOnlyOs::into_os),
            Config::Docker(_) => None,
        }
    }

    /// A short human label, e.g. `pve-vm/120 (web-01)`.
    pub fn label(&self) -> String {
        match self {
            Config::Host(c) => match &c.connection {
                HostConnection::Ssh(s) => format!("host/{}", s.host),
                HostConnection::Winrm(w) => format!("host/{}", w.host),
                HostConnection::Local(_) => "host/local".into(),
                HostConnection::Docker(d) => format!("host/docker:{}", d.container),
            },
            Config::PveVm(c) => format!("pve-vm/{} ({})", c.vm.id, c.vm.name),
            Config::PveLxc(c) => format!("pve-lxc/{} ({})", c.lxc.id, c.lxc.hostname),
            Config::Docker(c) => format!("docker/{}", c.project),
        }
    }
}
