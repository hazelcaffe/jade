//! How Jade reaches a machine.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn default_ssh_port() -> u16 {
    22
}
fn default_ssh_user() -> String {
    "root".into()
}
fn default_winrm_port() -> u16 {
    5986
}
fn yes() -> bool {
    true
}

/// How to verify the SSH server's host key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum HostKeyCheck {
    /// Trust on first use: accept and record unknown keys in `~/.ssh/known_hosts`, reject changed keys.
    #[default]
    AcceptNew,
    /// Only connect if the key is already in `~/.ssh/known_hosts`.
    Strict,
    /// Do not verify host keys. Only for throwaway lab machines.
    Off,
}

macro_rules! ssh_struct {
    ($(#[$meta:meta])* $name:ident, $(#[$hmeta:meta])* host: $hty:ty) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            $(#[$hmeta])*
            pub host: $hty,
            #[serde(default = "default_ssh_port")]
            pub port: u16,
            #[serde(default = "default_ssh_user")]
            pub user: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub password: Option<String>,
            /// Path to a private key file. `~` is expanded. With no `password` and no
            /// `private_key`, Jade tries the SSH agent, then `~/.ssh/id_ed25519`,
            /// `~/.ssh/id_ecdsa` and `~/.ssh/id_rsa`.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub private_key: Option<String>,
            /// Passphrase for `private_key`.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub passphrase: Option<String>,
            #[serde(default)]
            pub host_key_check: HostKeyCheck,
            /// Pin the server key by its SHA256 fingerprint, as `ssh-keygen -lf` prints it
            /// (`SHA256:...`). Overrides `host_key_check`.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[schemars(regex(pattern = r"^SHA256:[A-Za-z0-9+/]{43}=?$"))]
            pub host_key: Option<String>,
            /// Linux only: run as root through `sudo` when `user` is not root.
            /// Defaults to true for non-root users.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub sudo: Option<bool>,
            /// Password for `sudo`, if it asks for one. Defaults to `password`.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub sudo_password: Option<String>,
        }

        impl $name {
            pub fn options(&self) -> SshOptions {
                SshOptions {
                    port: self.port,
                    user: self.user.clone(),
                    password: self.password.clone(),
                    private_key: self.private_key.clone(),
                    passphrase: self.passphrase.clone(),
                    host_key_check: self.host_key_check,
                    host_key: self.host_key.clone(),
                    sudo: self.sudo,
                    sudo_password: self.sudo_password.clone(),
                }
            }
        }
    };
}

ssh_struct!(
    /// Connect over SSH. Works for Linux and for Windows with OpenSSH Server.
    SshConnection,
    /// Hostname or IP address.
    host: String
);

ssh_struct!(
    /// SSH to a guest. `host` may be omitted: Jade then uses the first static IP
    /// in the guest's `network`, or asks PVE for the guest's address.
    GuestSshConnection,
    /// Hostname or IP address. Optional: see above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host: Option<String>
);

/// Resolved SSH options, shared by host and guest connections.
#[derive(Debug, Clone, PartialEq)]
pub struct SshOptions {
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    pub private_key: Option<String>,
    pub passphrase: Option<String>,
    pub host_key_check: HostKeyCheck,
    pub host_key: Option<String>,
    pub sudo: Option<bool>,
    pub sudo_password: Option<String>,
}

/// Connect to Windows over WinRM (WS-Management) with Basic authentication.
///
/// Use HTTPS (the default): Basic over plain HTTP sends the password in clear text,
/// and Windows refuses it unless `AllowUnencrypted` is set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WinrmConnection {
    pub host: String,
    /// Defaults to 5986 (HTTPS).
    #[serde(default = "default_winrm_port")]
    pub port: u16,
    #[serde(default = "yes")]
    pub https: bool,
    /// A local account such as `Administrator`, or `DOMAIN\\user`.
    pub user: String,
    pub password: String,
    /// Verify the server's TLS certificate. WinRM listeners often use self-signed
    /// certificates; set false for those.
    #[serde(default = "yes")]
    pub verify_tls: bool,
}

/// WinRM to a Windows guest. `host` may be omitted, as for guest SSH.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestWinrmConnection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default = "default_winrm_port")]
    pub port: u16,
    #[serde(default = "yes")]
    pub https: bool,
    pub user: String,
    pub password: String,
    #[serde(default = "yes")]
    pub verify_tls: bool,
}

/// Run on the machine Jade itself runs on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalConnection {
    /// Linux only: run through `sudo` when Jade is not running as root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sudo: Option<bool>,
}

/// Run inside an existing Docker container with `docker exec` (as root).
/// Linux containers only; the image needs `sh`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DockerConnection {
    /// Container name or ID. It must be running.
    #[schemars(length(min = 1))]
    pub container: String,
    /// Where the Docker engine runs. Default `{ "via": "local" }`.
    #[serde(default)]
    pub docker: super::DockerAccess,
}

/// Run commands through the QEMU guest agent, via PVE. The guest needs
/// `qemu-guest-agent` (Linux) or the VirtIO guest tools (Windows) installed, and
/// the VM needs `agent: true`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QemuAgentConnection {
    /// Seconds to wait for the agent to answer after the VM starts. Default 300.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_timeout: Option<u64>,
}

/// Run commands with `pct exec` on the PVE host. Only with `pve.via: "host"`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PctConnection {}

/// How Jade reaches a generic host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum HostConnection {
    #[schemars(title = "SshConnection")]
    Ssh(SshConnection),
    #[schemars(title = "WinrmConnection")]
    Winrm(WinrmConnection),
    #[schemars(title = "LocalConnection")]
    Local(LocalConnection),
    #[schemars(title = "DockerConnection")]
    Docker(DockerConnection),
}

/// How Jade reaches the OS inside a PVE VM, to apply `os`.
/// Defaults to `{ "type": "qemu-agent" }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum VmGuestConnection {
    #[schemars(title = "QemuAgentConnection")]
    QemuAgent(QemuAgentConnection),
    #[schemars(title = "GuestSshConnection")]
    Ssh(GuestSshConnection),
    #[schemars(title = "GuestWinrmConnection")]
    Winrm(GuestWinrmConnection),
}

impl Default for VmGuestConnection {
    fn default() -> Self {
        VmGuestConnection::QemuAgent(QemuAgentConnection::default())
    }
}

/// How Jade reaches the OS inside a PVE container, to apply `os`.
/// Defaults to `{ "type": "pct" }` with `pve.via: "host"`; required with `pve.via: "api"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum LxcGuestConnection {
    #[schemars(title = "PctConnection")]
    Pct(PctConnection),
    #[schemars(title = "GuestSshConnection")]
    Ssh(GuestSshConnection),
}
