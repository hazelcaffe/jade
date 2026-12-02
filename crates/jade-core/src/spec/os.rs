//! The `os` section: what Jade configures inside the machine.
//!
//! Every setting is declarative and idempotent: Jade checks the current state
//! and only changes what differs, so applying twice is safe.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}

/// The operating system to configure, chosen by `family`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "family", rename_all = "lowercase")]
pub enum Os {
    #[schemars(title = "LinuxOs")]
    Linux(LinuxOs),
    #[schemars(title = "WindowsOs")]
    Windows(WindowsOs),
}

impl Os {
    pub fn is_windows(&self) -> bool {
        matches!(self, Os::Windows(_))
    }
}

/// `os` for containers: always Linux.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "family", rename_all = "lowercase")]
pub enum LinuxOnlyOs {
    #[schemars(title = "LinuxOs")]
    Linux(LinuxOs),
}

impl LinuxOnlyOs {
    pub fn into_os(self) -> Os {
        match self {
            LinuxOnlyOs::Linux(l) => Os::Linux(l),
        }
    }
}

/// Whether a resource should exist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Presence {
    #[default]
    Present,
    Absent,
}

// ---------------------------------------------------------------------------
// Linux
// ---------------------------------------------------------------------------

/// Linux configuration. Works on Debian/Ubuntu (apt), Fedora/RHEL (dnf/yum),
/// Alpine (apk), Arch (pacman) and openSUSE (zypper), with systemd or OpenRC.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinuxOs {
    /// Hostname (`hostnamectl set-hostname`). `/etc/hosts` is updated to match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^[A-Za-z0-9]([A-Za-z0-9.-]{0,251}[A-Za-z0-9])?$"))]
    pub hostname: Option<String>,
    /// IANA time zone, e.g. `Europe/London` or `UTC`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packages: Option<LinuxPackages>,
    /// Groups to create, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// Users, keyed by user name. Created if missing, updated if present.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub users: BTreeMap<String, LinuxUser>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<File>,
    /// OpenSSH server settings, written to `/etc/ssh/sshd_config.d/00-jade.conf`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_server: Option<LinuxSshServer>,
    /// Services, keyed by unit/service name (systemd or OpenRC).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, Service>,
    /// Commands to run, in order, after everything else. As root unless `user` is set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exec: Vec<LinuxExec>,
}

/// Package manager. `auto` detects it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LinuxPackageManager {
    #[default]
    Auto,
    Apt,
    Dnf,
    Yum,
    Apk,
    Pacman,
    Zypper,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinuxPackages {
    #[serde(default)]
    pub manager: LinuxPackageManager,
    /// Refresh package indexes before installing. Default true.
    #[serde(default = "yes")]
    pub update: bool,
    /// Upgrade all installed packages. Default false.
    #[serde(default)]
    pub upgrade: bool,
    /// Packages to install.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub install: Vec<String>,
    /// Packages to remove.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinuxUser {
    #[serde(default)]
    pub state: Presence,
    /// Plain-text password. Sent to `chpasswd` on stdin, never on a command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// Pre-hashed password (`openssl passwd -6`, `mkpasswd`). Use instead of `password`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^\$[0-9a-z]+\$"))]
    pub password_hash: Option<String>,
    /// Grant sudo (adds the user to `sudo` or `wheel`, whichever exists).
    #[serde(default)]
    pub admin: bool,
    /// With `admin`: allow sudo without a password.
    #[serde(default)]
    pub sudo_nopasswd: bool,
    /// Login shell. Default `/bin/bash` if present, else `/bin/sh`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Home directory. Default `/home/NAME` (`/root` for root).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// Extra groups. Groups are added, never removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// SSH public keys. Jade manages a marked block in `~/.ssh/authorized_keys`;
    /// keys outside that block are left alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh_keys: Vec<String>,
    /// Create as a system account (no home, low UID).
    #[serde(default)]
    pub system: bool,
}

/// `PermitRootLogin` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RootLogin {
    Yes,
    No,
    /// Keys only.
    ProhibitPassword,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinuxSshServer {
    /// Install `openssh-server` if missing. Default true.
    #[serde(default = "yes")]
    pub install: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Addresses to listen on (`ListenAddress`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listen: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_auth: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pubkey_auth: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_login: Option<RootLogin>,
    /// Restrict logins to these users (`AllowUsers`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_users: Vec<String>,
}

/// A command. A plain string runs with `sh -c` as root.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum LinuxExec {
    Command(String),
    Detailed(LinuxExecDetailed),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinuxExecDetailed {
    /// Shell command, run with `sh -c`.
    pub run: String,
    /// Run as this user instead of root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Skip if this path exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creates: Option<String>,
    /// Skip if this command succeeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unless: Option<String>,
}

impl LinuxExec {
    pub fn detailed(&self) -> LinuxExecDetailed {
        match self {
            LinuxExec::Command(run) => LinuxExecDetailed {
                run: run.clone(),
                user: None,
                cwd: None,
                env: BTreeMap::new(),
                creates: None,
                unless: None,
            },
            LinuxExec::Detailed(d) => d.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Shared
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FileType {
    #[default]
    File,
    Directory,
}

/// A file or directory on the target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct File {
    /// Absolute path on the target.
    pub path: String,
    #[serde(default)]
    pub state: Presence,
    #[serde(default, rename = "type")]
    pub kind: FileType,
    /// File contents. Use `${file:./local.txt}` to inline a local file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Copy this local file (relative to the config file) byte for byte.
    /// Use instead of `content` for binary files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Linux: octal mode like `"0644"`. Ignored on Windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^0?[0-7]{3,4}$"))]
    pub mode: Option<String>,
    /// Linux: owner user. Ignored on Windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Linux: owner group. Ignored on Windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ServiceState {
    Running,
    Stopped,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Service {
    /// Start at boot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ServiceState>,
    /// Restart the service when any of these paths (from `files`) changed in this run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restart_on: Vec<String>,
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

/// Windows configuration. Works on Windows 10/11 and Windows Server 2016+,
/// through Windows PowerShell 5.1.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowsOs {
    /// Computer name (max 15 characters). Renaming needs a reboot; see `reboot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^[A-Za-z0-9-]{1,15}$"))]
    pub hostname: Option<String>,
    /// Windows time zone ID, e.g. `GMT Standard Time` (`Get-TimeZone -ListAvailable`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packages: Option<WindowsPackages>,
    /// Windows features: server roles on Windows Server (`Install-WindowsFeature`,
    /// e.g. `Web-Server`), optional features on client Windows
    /// (`Enable-WindowsOptionalFeature`, e.g. `Microsoft-Hyper-V`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// Windows capabilities (`Add-WindowsCapability`), e.g. `OpenSSH.Server~~~~0.0.1.0`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// Local groups to create.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// Local users, keyed by user name. Created if missing, updated if present.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub users: BTreeMap<String, WindowsUser>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<File>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry: Vec<RegistryValue>,
    /// OpenSSH Server (installs the `OpenSSH.Server` capability).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_server: Option<WindowsSshServer>,
    /// Remote Desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp: Option<Rdp>,
    /// Services, keyed by service name (not display name).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, Service>,
    /// Commands to run, in order, after everything else.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exec: Vec<WindowsExec>,
    /// Reboot at the end of the run if a change needs it (rename, features). Default false:
    /// Jade only reports that a reboot is pending.
    #[serde(default)]
    pub reboot: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WindowsPackageManager {
    /// WinGet. Present on Windows 10/11; Windows Server 2025 and later.
    #[default]
    Winget,
    /// Chocolatey. Installed automatically if missing. Best on Windows Server.
    Choco,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowsPackages {
    #[serde(default)]
    pub manager: WindowsPackageManager,
    /// Package IDs: WinGet IDs like `Git.Git`, or Chocolatey names like `git`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub install: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
    /// Upgrade all packages the manager knows about. Default false.
    #[serde(default)]
    pub upgrade: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowsUser {
    #[serde(default)]
    pub state: Presence,
    /// Password. Must meet the machine's complexity policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// Add to the local `Administrators` group.
    #[serde(default)]
    pub admin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Extra local groups, e.g. `Remote Desktop Users`. Groups are added, never removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// Default true.
    #[serde(default = "yes")]
    pub password_never_expires: bool,
    /// SSH public keys. For admins these go to
    /// `C:\ProgramData\ssh\administrators_authorized_keys` (what Windows OpenSSH reads
    /// for the Administrators group), otherwise to `~\.ssh\authorized_keys`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh_keys: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RegistryType {
    String,
    ExpandString,
    MultiString,
    Dword,
    Qword,
    Binary,
}

/// A registry value. The key is created if missing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegistryValue {
    /// Key path in PowerShell form, e.g. `HKLM:\SOFTWARE\Contoso`.
    #[schemars(regex(pattern = r"^(HKLM|HKCU|HKCR|HKU|HKCC):\\"))]
    pub key: String,
    /// Value name. Empty string for the key's default value.
    pub name: String,
    #[serde(default)]
    pub state: Presence,
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<RegistryType>,
    /// The data: a string, number, array of strings (multistring) or array of
    /// bytes (binary). Required unless `state` is `absent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "registry_data_schema")]
    pub value: Option<serde_json::Value>,
}

fn registry_data_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "anyOf": [
            { "type": "string" },
            { "type": "integer" },
            { "type": "array", "items": { "type": "string" } },
            { "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 255 } }
        ]
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WindowsShell {
    Powershell,
    Cmd,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowsSshServer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_auth: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pubkey_auth: Option<bool>,
    /// Shell for SSH sessions. Default `cmd` (the Windows default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_shell: Option<WindowsShell>,
    /// Open the port in Windows Firewall. Default true.
    #[serde(default = "yes")]
    pub firewall: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rdp {
    pub enabled: bool,
    /// Require Network Level Authentication. Default true.
    #[serde(default = "yes")]
    pub nla: bool,
    /// Open RDP in Windows Firewall. Default true.
    #[serde(default = "yes")]
    pub firewall: bool,
}

/// A command. A plain string runs in PowerShell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum WindowsExec {
    Command(String),
    Detailed(WindowsExecDetailed),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowsExecDetailed {
    pub run: String,
    /// Default `powershell`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<WindowsShell>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Skip if this path exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creates: Option<String>,
    /// Skip if this PowerShell expression is truthy / exits 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unless: Option<String>,
}

impl WindowsExec {
    pub fn detailed(&self) -> WindowsExecDetailed {
        match self {
            WindowsExec::Command(run) => WindowsExecDetailed {
                run: run.clone(),
                shell: None,
                cwd: None,
                env: BTreeMap::new(),
                creates: None,
                unless: None,
            },
            WindowsExec::Detailed(d) => d.clone(),
        }
    }
}
