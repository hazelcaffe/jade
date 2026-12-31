//! Proxmox VE: how to reach PVE, and the VM / container definitions.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::connection::SshConnection;
use super::size::Size;

fn yes() -> bool {
    true
}
fn one() -> u32 {
    1
}
fn default_bridge() -> String {
    "vmbr0".into()
}

/// How Jade talks to Proxmox VE.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "via", rename_all = "kebab-case")]
pub enum PveAccess {
    /// Use the PVE REST API (port 8006). Nothing needs to be installed on PVE.
    #[schemars(title = "PveApiAccess")]
    Api(PveApiAccess),
    /// SSH into the PVE host and use its own tools (`pvesh`, `qm`, `pct`).
    /// Needs root (or sudo) on the PVE host. Enables `pct exec` for containers.
    #[schemars(title = "PveHostAccess")]
    Host(PveHostAccess),
}

impl PveAccess {
    pub fn node(&self) -> Option<&str> {
        match self {
            PveAccess::Api(a) => a.node.as_deref(),
            PveAccess::Host(h) => h.node.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PveApiAccess {
    /// Base URL of the PVE API, e.g. `https://192.168.0.5:8006`.
    #[schemars(regex(pattern = r"^https?://"))]
    pub url: String,
    pub auth: PveAuth,
    /// Cluster node to create the guest on. Optional on a single-node install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// Verify the API's TLS certificate. PVE ships a self-signed one: set false
    /// for that, or point `ca_file` at your CA.
    #[serde(default = "yes")]
    pub verify_tls: bool,
    /// PEM file with a CA certificate to trust.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PveHostAccess {
    /// SSH connection to the PVE host.
    pub connection: PveHostConnection,
    /// Cluster node to create the guest on. Defaults to the host's own node name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
}

/// How to reach the PVE host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum PveHostConnection {
    #[schemars(title = "SshConnection")]
    Ssh(SshConnection),
}

impl PveHostConnection {
    pub fn ssh(&self) -> &SshConnection {
        match self {
            PveHostConnection::Ssh(s) => s,
        }
    }
}

/// PVE API credentials.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum PveAuth {
    /// An API token (Datacenter → Permissions → API Tokens). Recommended.
    #[schemars(title = "PveTokenAuth")]
    Token(PveTokenAuth),
    /// A user and password (ticket login). TOTP/2FA accounts are not supported.
    #[schemars(title = "PvePasswordAuth")]
    Password(PvePasswordAuth),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PveTokenAuth {
    /// Full token ID: `USER@REALM!TOKENID`, e.g. `root@pam!jade`.
    #[schemars(regex(pattern = r"^[^@\s]+@[^!\s]+![A-Za-z][A-Za-z0-9._-]*$"))]
    pub id: String,
    /// The token secret (a UUID).
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PvePasswordAuth {
    /// `USER@REALM`, e.g. `root@pam`.
    #[schemars(regex(pattern = r"^[^@\s]+@[^@\s]+$"))]
    pub user: String,
    pub password: String,
}

// ---------------------------------------------------------------------------
// Shared guest settings
// ---------------------------------------------------------------------------

/// DNS settings handed to the guest (`nameserver` / `searchdomain`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dns {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<String>,
    /// Search domain, e.g. `lan`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
}

/// Common guest settings shared by VMs and containers.
pub trait GuestCommon {
    fn id(&self) -> u32;
    fn pool(&self) -> Option<&str>;
    fn tags(&self) -> &[String];
    fn start(&self) -> bool;
}

// ---------------------------------------------------------------------------
// VM
// ---------------------------------------------------------------------------

/// A QEMU/KVM virtual machine. Maps onto `qm create` / the
/// `/nodes/{node}/qemu` API. Changes to an existing VM are applied in place where
/// PVE allows it; some only take effect after a reboot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Vm {
    /// VM ID (`vmid`), unique across the cluster.
    #[schemars(range(min = 100, max = 999_999_999))]
    pub id: u32,
    /// VM name. Must be a valid DNS name.
    #[schemars(regex(pattern = r"^[A-Za-z0-9]([A-Za-z0-9.-]{0,61}[A-Za-z0-9])?$"))]
    pub name: String,
    /// Resource pool to add the VM to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
    /// Notes shown in the PVE UI (`description`). Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Where the VM comes from. Only used when the VM is created.
    pub source: VmSource,
    /// Install the OS from the `source` ISO by itself, with no one at the
    /// console. Only used when the VM is created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<VmInstall>,

    /// Guest OS type (`ostype`). Defaults from `os.family`: `l26` for Linux,
    /// `win11` for Windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_type: Option<VmOsType>,
    /// Firmware. Defaults to `ovmf` (UEFI) for Windows and `seabios` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bios: Option<Bios>,
    /// Machine type: `q35` (default) or `i440fx`, optionally versioned (`pc-q35-9.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^(q35|i440fx|pc|pc-q35-[0-9.]+|pc-i440fx-[0-9.]+)(\+pve[0-9]+)?$"))]
    pub machine: Option<String>,
    /// EFI vars disk, used with `bios: "ovmf"`. Created on the first disk's storage if omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efi_disk: Option<EfiDisk>,
    /// Virtual TPM 2.0. Defaults on for Windows 11 / Server 2022+ (`os_type` `win11`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tpm: Option<Tpm>,

    /// CPU cores per socket.
    #[serde(default = "one")]
    #[schemars(range(min = 1, max = 8192))]
    pub cores: u32,
    #[serde(default = "one")]
    #[schemars(range(min = 1, max = 4))]
    pub sockets: u32,
    /// CPU model. Default `x86-64-v2-AES`; `host` passes the host CPU through
    /// (fastest, but blocks live migration between different CPUs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<String>,
    /// Memory.
    pub memory: Size,
    /// Minimum memory for ballooning. `"0"` disables the balloon device.
    /// Defaults to `memory` (balloon device on, no ballooning).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balloon: Option<Size>,

    /// Disks, in order. The first is the boot disk. With `source.type: "clone"`,
    /// the first disk is the template's disk, grown to `size` if larger.
    #[schemars(length(min = 1))]
    pub disks: Vec<VmDisk>,
    /// SCSI controller. Default `virtio-scsi-single`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scsi_controller: Option<ScsiController>,
    /// Extra ISO images to attach as CD-ROMs, e.g. `local:iso/virtio-win.iso`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cdroms: Vec<Volume>,
    /// Network interfaces (`net0`, `net1`, ...). IP settings are applied through cloud-init.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network: Vec<VmNic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<Dns>,
    /// Cloud-init settings. A cloud-init drive is added when this is set, or when
    /// any `network` entry sets an IP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_init: Option<CloudInit>,

    /// Enable the QEMU guest agent device. Default true. Needed for
    /// `connection.type: "qemu-agent"`.
    #[serde(default = "yes")]
    pub agent: bool,
    /// Display. Default `std`; `serial0` gives a serial console (handy for cloud images).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<Display>,
    /// Start the VM when the PVE node boots (`onboot`).
    #[serde(default)]
    pub start_on_boot: bool,
    /// Ensure the VM is running after apply. Default true.
    #[serde(default = "yes")]
    pub start: bool,
}

impl GuestCommon for Vm {
    fn id(&self) -> u32 {
        self.id
    }
    fn pool(&self) -> Option<&str> {
        self.pool.as_deref()
    }
    fn tags(&self) -> &[String] {
        &self.tags
    }
    fn start(&self) -> bool {
        self.start
    }
}

/// A PVE tag: letters, digits and `-_+.`.
pub type Tag = String;

/// A PVE volume ID, `STORAGE:PATH`, e.g. `local:iso/debian-13.1.0-amd64-netinst.iso`.
pub type Volume = String;

/// Where a new VM comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum VmSource {
    /// Clone a VM template (`qm clone`). The usual way to deploy cloud-init images.
    #[schemars(title = "CloneSource")]
    Clone(CloneSource),
    /// Import a disk image (qcow2/raw/vmdk) as the first disk, e.g. a cloud image
    /// downloaded to `local:import/`.
    #[schemars(title = "ImageSource")]
    Image(ImageSource),
    /// Boot an installer ISO, with blank disks.
    #[schemars(title = "IsoSource")]
    Iso(IsoSource),
    /// Blank disks, nothing to boot. Install later, or by PXE.
    #[schemars(title = "EmptySource")]
    Empty(EmptySource),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CloneSource {
    /// VM ID of the template to clone.
    #[schemars(range(min = 100, max = 999_999_999))]
    pub template: u32,
    /// Full clone (independent copy). `false` makes a linked clone, which needs
    /// storage that supports it. Default true.
    #[serde(default = "yes")]
    pub full: bool,
    /// Storage for the cloned disks. Defaults to the template's storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<String>,
    /// Node the template lives on, when it differs from the target node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageSource {
    /// Volume ID (`local:import/debian-13-genericcloud-amd64.qcow2`) or an absolute
    /// path on the PVE node. Needs PVE 8.2+ for `import` volumes.
    pub file: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IsoSource {
    /// Installer ISO volume, e.g. `local:iso/Win11_24H2_English_x64.iso`.
    pub file: Volume,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmptySource {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Bios {
    Seabios,
    Ovmf,
}

/// PVE `ostype` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum VmOsType {
    /// Linux 2.6+ kernel.
    L26,
    /// Linux 2.4 kernel.
    L24,
    /// Windows 11 / Server 2022 / Server 2025.
    Win11,
    /// Windows 10 / Server 2016 / Server 2019.
    Win10,
    /// Windows 8 / Server 2012.
    Win8,
    /// Windows 7 / Server 2008 R2.
    Win7,
    /// Solaris / illumos.
    Solaris,
    Other,
}

impl VmOsType {
    pub fn is_windows(self) -> bool {
        matches!(self, Self::Win11 | Self::Win10 | Self::Win8 | Self::Win7)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EfiDisk {
    pub storage: String,
    /// Enroll Microsoft Secure Boot keys. Default true.
    #[serde(default = "yes")]
    pub pre_enrolled_keys: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Tpm {
    pub storage: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DiskBus {
    /// VirtIO SCSI. Default. Windows needs the VirtIO drivers to install onto it.
    #[default]
    Scsi,
    /// VirtIO block.
    Virtio,
    /// SATA. Works with every OS installer without extra drivers.
    Sata,
    Ide,
}

impl DiskBus {
    pub fn as_str(self) -> &'static str {
        match self {
            DiskBus::Scsi => "scsi",
            DiskBus::Virtio => "virtio",
            DiskBus::Sata => "sata",
            DiskBus::Ide => "ide",
        }
    }
    /// Highest slot index PVE allows on this bus.
    pub fn max_index(self) -> usize {
        match self {
            DiskBus::Scsi => 30,
            DiskBus::Virtio => 15,
            DiskBus::Sata => 5,
            DiskBus::Ide => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DiskCache {
    None,
    Writethrough,
    Writeback,
    Unsafe,
    Directsync,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DiskFormat {
    Raw,
    Qcow2,
    Vmdk,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisk {
    /// Storage ID, e.g. `local-lvm`.
    pub storage: String,
    /// Disk size. Disks are grown to this size but never shrunk.
    pub size: Size,
    #[serde(default)]
    pub bus: DiskBus,
    /// Image format, on file-based storage only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<DiskFormat>,
    /// Pass TRIM/UNMAP to the storage. Default true.
    #[serde(default = "yes")]
    pub discard: bool,
    /// Present the disk as an SSD to the guest.
    #[serde(default)]
    pub ssd: bool,
    /// Use a dedicated IO thread (scsi with `virtio-scsi-single`, and virtio). Default true.
    #[serde(default = "yes")]
    pub iothread: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<DiskCache>,
    /// Include in backups. Default true.
    #[serde(default = "yes")]
    pub backup: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ScsiController {
    VirtioScsiSingle,
    VirtioScsiPci,
    Lsi,
    Megasas,
    Pvscsi,
}

impl ScsiController {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VirtioScsiSingle => "virtio-scsi-single",
            Self::VirtioScsiPci => "virtio-scsi-pci",
            Self::Lsi => "lsi",
            Self::Megasas => "megasas",
            Self::Pvscsi => "pvscsi",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Display {
    Std,
    Virtio,
    Qxl,
    Serial0,
    None,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum NicModel {
    /// Paravirtualized. Default. Windows needs the VirtIO drivers.
    #[default]
    Virtio,
    /// Intel E1000. Works out of the box on every OS.
    E1000,
    E1000e,
    Rtl8139,
    Vmxnet3,
}

/// IPv4 setting: `"dhcp"` or a CIDR address like `"192.168.0.50/24"`.
pub type Ipv4 = String;
/// IPv6 setting: `"auto"` (SLAAC), `"dhcp"` or a CIDR address.
pub type Ipv6 = String;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmNic {
    /// Bridge to attach to. Default `vmbr0`.
    #[serde(default = "default_bridge")]
    pub bridge: String,
    #[serde(default)]
    pub model: NicModel,
    /// VLAN tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 4094))]
    pub vlan: Option<u16>,
    /// Enable the PVE firewall on this interface. Default true.
    #[serde(default = "yes")]
    pub firewall: bool,
    /// Fixed MAC address. PVE generates one if omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$"))]
    pub mac: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 576, max = 65520))]
    pub mtu: Option<u16>,
    /// IPv4, applied with cloud-init: `"dhcp"` or `"192.168.0.50/24"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^(dhcp|[0-9]{1,3}(\.[0-9]{1,3}){3}/[0-9]{1,2})$"))]
    pub ip: Option<Ipv4>,
    /// IPv4 gateway, with a static `ip`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,
    /// IPv6, applied with cloud-init: `"auto"`, `"dhcp"` or a CIDR address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip6: Option<Ipv6>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway6: Option<String>,
}

/// Cloud-init settings (PVE's built-in NoCloud drive). Linux images need
/// cloud-init; Windows images need cloudbase-init.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CloudInit {
    /// Default user to create (`ciuser`). The image's default user if omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Password for that user (`cipassword`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// SSH public keys for that user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh_keys: Vec<String>,
    /// Upgrade packages on first boot (`ciupgrade`). Default false.
    #[serde(default)]
    pub upgrade: bool,
    /// Storage for the cloud-init drive. Defaults to the first disk's storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<String>,
    /// Custom cloud-init files (`cicustom`), as snippet volumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<CloudInitCustom>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CloudInitCustom {
    /// e.g. `local:snippets/user-data.yaml`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<Volume>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<Volume>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Volume>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<Volume>,
}

// ---------------------------------------------------------------------------
// LXC
// ---------------------------------------------------------------------------

/// An LXC container. Maps onto `pct create` / the `/nodes/{node}/lxc` API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lxc {
    /// Container ID (`vmid`), unique across the cluster.
    #[schemars(range(min = 100, max = 999_999_999))]
    pub id: u32,
    /// Container hostname.
    #[schemars(regex(pattern = r"^[A-Za-z0-9]([A-Za-z0-9.-]{0,61}[A-Za-z0-9])?$"))]
    pub hostname: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
    /// Notes shown in the PVE UI (`description`). Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Template to create from, e.g.
    /// `local:vztmpl/debian-13-standard_13.1-2_amd64.tar.zst`. Only used at creation.
    pub template: Volume,
    /// Download `template` from the Proxmox appliance index if the storage does
    /// not have it yet (`pveam download`). Default false.
    #[serde(default)]
    pub download_template: bool,
    /// Unprivileged container (root inside is not root on the host). Default true.
    /// Cannot be changed after creation.
    #[serde(default = "yes")]
    pub unprivileged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<LxcFeatures>,

    #[serde(default = "one")]
    #[schemars(range(min = 1, max = 8192))]
    pub cores: u32,
    /// Memory.
    pub memory: Size,
    /// Swap. Default `"512M"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap: Option<Size>,
    /// Root filesystem.
    pub rootfs: LxcRootfs,
    /// Extra mount points (`mp0`, `mp1`, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<LxcMount>,
    /// Host devices to pass through (`dev0`, `dev1`, ...), e.g. `/dev/net/tun`
    /// for a VPN. API access needs root@pam for this.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Network interfaces (`net0`, `net1`, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network: Vec<LxcNic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<Dns>,
    /// Root account settings, set when the container is created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<LxcRoot>,

    /// Start the container when the PVE node boots (`onboot`).
    #[serde(default)]
    pub start_on_boot: bool,
    /// Ensure the container is running after apply. Default true.
    #[serde(default = "yes")]
    pub start: bool,
}

impl GuestCommon for Lxc {
    fn id(&self) -> u32 {
        self.id
    }
    fn pool(&self) -> Option<&str> {
        self.pool.as_deref()
    }
    fn tags(&self) -> &[String] {
        &self.tags
    }
    fn start(&self) -> bool {
        self.start
    }
}

/// Container features. `keyctl` and `fuse` changes need root@pam on API access.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LxcFeatures {
    /// Allow nested containers (Docker, Podman, systemd features). Default true
    /// for unprivileged containers in recent PVE.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nesting: Option<bool>,
    /// Allow the `keyctl()` syscall (Docker in unprivileged containers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyctl: Option<bool>,
    /// Allow FUSE mounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fuse: Option<bool>,
    /// Filesystem types the container may mount, e.g. `["nfs", "cifs"]`. Privileged only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mount: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LxcRootfs {
    pub storage: String,
    /// Grown to this size but never shrunk.
    pub size: Size,
}

/// A container mount point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum LxcMount {
    /// A new volume allocated on PVE storage.
    #[schemars(title = "LxcVolumeMount")]
    Volume(LxcVolumeMount),
    /// Bind-mount a directory from the PVE host. Unprivileged containers see
    /// files owned by shifted UIDs (100000+).
    #[schemars(title = "LxcBindMount")]
    Bind(LxcBindMount),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LxcVolumeMount {
    /// Mount path inside the container.
    #[schemars(regex(pattern = r"^/"))]
    pub path: String,
    pub storage: String,
    pub size: Size,
    /// Include in backups. Default false (PVE's default for mount points).
    #[serde(default)]
    pub backup: bool,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LxcBindMount {
    /// Mount path inside the container.
    #[schemars(regex(pattern = r"^/"))]
    pub path: String,
    /// Directory on the PVE host.
    #[schemars(regex(pattern = r"^/"))]
    pub source: String,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LxcNic {
    /// Interface name inside the container. Defaults to `eth0`, `eth1`, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "default_bridge")]
    pub bridge: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 4094))]
    pub vlan: Option<u16>,
    /// Enable the PVE firewall on this interface. Default true.
    #[serde(default = "yes")]
    pub firewall: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$"))]
    pub mac: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 576, max = 65520))]
    pub mtu: Option<u16>,
    /// `"dhcp"`, `"manual"` or a CIDR address like `"192.168.0.60/24"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^(dhcp|manual|[0-9]{1,3}(\.[0-9]{1,3}){3}/[0-9]{1,2})$"))]
    pub ip: Option<Ipv4>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,
    /// `"auto"`, `"dhcp"`, `"manual"` or a CIDR address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip6: Option<Ipv6>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway6: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LxcRoot {
    /// Root password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// SSH public keys for root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh_keys: Vec<String>,
}

/// An unattended OS install from the VM's ISO.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum VmInstall {
    /// Windows 10/11 or Windows Server 2016 and later, from Microsoft's ISO.
    #[schemars(title = "WindowsInstall")]
    Windows(WindowsInstall),
}

impl VmInstall {
    pub fn windows(&self) -> Option<&WindowsInstall> {
        match self {
            VmInstall::Windows(w) => Some(w),
        }
    }
}

/// Jade writes an answer file (`autounattend.xml`) onto a small ISO, attaches
/// it with the VirtIO drivers, and waits until Windows is installed and the
/// QEMU guest agent answers. Then `os` is applied as usual.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowsInstall {
    /// The edition to install: its index in the ISO (`1`, `2`, ...) or its
    /// image name. Image names are not the names Windows shows: Windows 11
    /// ISOs still call their editions `"Windows 10 Pro"`, and Server's are
    /// like `"Windows Server 2025 ServerStandard"` (Desktop Experience) or
    /// `"Windows Server 2025 ServerStandardCore"`. List them with
    /// `dism /Get-WimInfo /WimFile:D:\sources\install.wim` or `wiminfo`.
    #[schemars(extend("examples" = [6, "Windows 10 Pro", "Windows Server 2025 ServerStandard"]))]
    pub image: WindowsImage,
    /// The administrator account Setup creates.
    pub admin: WindowsAdmin,
    /// The VirtIO driver ISO (`virtio-win.iso`, from the Fedora virtio-win
    /// project). Setup loads the disk and network drivers from it, and the
    /// first logon installs the QEMU guest agent from it, which is how Jade
    /// knows the install has finished.
    #[schemars(extend("examples" = ["local:iso/virtio-win.iso"]))]
    pub drivers: Volume,
    /// Product key. Without one, Jade uses Microsoft's public setup key for the
    /// edition named by `image` (Windows installs, unactivated). With `image` as
    /// an index, set a key, or Windows waits at a product key screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^[A-Z0-9]{5}(-[A-Z0-9]{5}){4}$"))]
    pub product_key: Option<String>,
    /// Display language, which must be in the ISO, e.g. `en-US`, `de-DE`.
    #[serde(default = "default_language")]
    #[schemars(regex(pattern = r"^[a-z]{2,3}-[A-Za-z]{2,4}(-[A-Za-z]+)?$"))]
    pub language: String,
    /// Keyboard layout (input locale), e.g. `en-US` or `0409:00000409`.
    /// Defaults to `language`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard: Option<String>,
    /// Windows time zone ID, e.g. `UTC`, `W. Europe Standard Time`. Default `UTC`.
    #[serde(default = "default_windows_timezone")]
    pub timezone: String,
    /// Turn on WinRM over HTTPS (port 5986, self-signed certificate, Basic
    /// auth) so a `winrm` connection works. Default true.
    #[serde(default = "yes")]
    pub winrm: bool,
    /// Storage for the answer ISO. It needs the `iso` content type. Defaults
    /// to the storage of `source.file`. Jade deletes the ISO after the install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<String>,
    /// Minutes to wait for the install to finish. Default 60.
    #[serde(default = "default_install_timeout")]
    #[schemars(range(min = 5, max = 1440))]
    pub timeout: u32,
}

fn default_language() -> String {
    "en-US".into()
}
fn default_windows_timezone() -> String {
    "UTC".into()
}
fn default_install_timeout() -> u32 {
    60
}

/// An edition: index (from 1) or image name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum WindowsImage {
    Index(#[schemars(range(min = 1))] u32),
    Name(#[schemars(length(min = 1))] String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowsAdmin {
    /// Account name. `Administrator` (the default) enables the built-in
    /// account; any other name creates a new member of Administrators.
    #[serde(default = "default_admin")]
    #[schemars(length(min = 1, max = 20))]
    pub user: String,
    /// Its password. Use `${env:...}` or `${file:...}`.
    #[schemars(length(min = 1))]
    pub password: String,
}

fn default_admin() -> String {
    "Administrator".into()
}
