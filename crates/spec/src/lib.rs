//! The VM spec: what a virtual machine is.
//!
//! The spec is the source of truth for a VM. It describes the machine in vmcraft's own
//! terms, independent of QEMU command-line flags and of the host OS, so the same spec
//! can be launched on Linux, Windows or macOS hosts, moved between hosts inside a VM
//! bundle, and later turned into live-migration or cloud-export settings.
//!
//! It is stored as JSON with a `spec_version` field. Reading a spec ([`VmSpec::from_json`])
//! treats the text as hostile: the size is capped, unknown fields are refused, older
//! versions are upgraded step by step, newer versions are refused with a clear message,
//! and every value is validated (see [`VmSpec::problems`]).

mod mac;
mod path;
mod upgrade;
mod validate;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use mac::{MacAddress, MacError};
pub use path::{BundlePath, BundlePathError};
pub use validate::{
    MAX_AUTOSTART_DELAY_SECS, MAX_AUTOSTART_ORDER, MAX_CDROMS, MAX_CPUS, MAX_DESCRIPTION_CHARS,
    MAX_DISKS, MAX_DISPLAYS, MAX_FORWARDS, MAX_MEMORY_MIB, MAX_NAME_CHARS, MAX_NICS,
    MAX_SHARED_FOLDERS, MAX_USB_RULES, MIN_MEMORY_MIB, Problem, check_account, check_description,
    is_sound_device,
};

/// The spec version this build writes, and the newest it can read.
pub const SPEC_VERSION: u32 = 4;

/// The largest spec accepted, in bytes. A real one is a few kilobytes.
pub const MAX_SPEC_LEN: usize = 1024 * 1024;

/// A virtual machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmSpec {
    /// The format version of this spec; see [`SPEC_VERSION`].
    pub spec_version: u32,
    /// Stable identity, kept when the VM is renamed or moved.
    pub id: Uuid,
    /// The name people see.
    pub name: String,
    pub guest: GuestOs,
    pub arch: Arch,
    pub machine: Machine,
    pub cpu: Cpu,
    /// Memory in MiB.
    pub memory_mib: u64,
    pub firmware: Firmware,
    /// Whether the VM has a TPM 2.0 (provided by swtpm; Windows 11 needs one).
    #[serde(default)]
    pub tpm: bool,
    #[serde(default)]
    pub disks: Vec<Disk>,
    #[serde(default)]
    pub cdroms: Vec<Cdrom>,
    #[serde(default)]
    pub nics: Vec<Nic>,
    /// How the VM is kept apart from other VMs on the host (M8): Regular unless set.
    /// Written only when not Regular.
    #[serde(default, skip_serializing_if = "Isolation::is_default")]
    pub isolation: Isolation,
    /// A template is never started or changed: it is the master copy clones are made
    /// from. Written only when set, so other specs stay as they were.
    #[serde(default, skip_serializing_if = "is_false")]
    pub template: bool,
    /// Share the clipboard with the guest even on a machine version before 10.1, whose
    /// clipboard channel (QEMU's vdagent) stops the VM's memory from being saved: no
    /// Suspend and no snapshots with memory while on. Machine versions 10.1 and later
    /// always have the clipboard. Written only when set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub clipboard: bool,
    /// Give the guest the host's microphone (its sound card gets an input). Off unless
    /// turned on. Written only when set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub microphone: bool,
    /// The sound device of this host the guest plays to and records from, by the sound
    /// server's name for it (such as `alsa_output.pci-0000_00_1f.3.analog-stereo`);
    /// unset, the system's default. Another host may not have it, and then plays to its
    /// default. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_input: Option<String>,
    /// The USB controller's version: USB 3 (xHCI) unless USB 2 (EHCI, with USB 1.1
    /// companions) is chosen for guests without USB 3 drivers. Written only when not
    /// the default.
    #[serde(default, skip_serializing_if = "UsbVersion::is_default")]
    pub usb_version: UsbVersion,
    /// How many displays (heads) the guest gets, 1 to [`MAX_DISPLAYS`]. Only a virtio-gpu
    /// display device has more than one, so other guests get one whatever this says.
    /// Written only when more than one.
    #[serde(default = "one_display", skip_serializing_if = "is_one_display")]
    pub displays: u8,
    /// Start with the guest tools disk in the tools drive (virtio-win for Windows
    /// guests), so Setup finds the storage and network drivers. Set when a Windows VM is
    /// made on a host with virtio-win; cleared once the guest tools are seen installed.
    /// Written only when set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tools_at_start: bool,
    /// The display is virtio-gpu (virtio-vga, so firmware shows too) where the guest
    /// would otherwise get the standard VGA: chosen for Windows guests once the virtio
    /// drivers are in. Written only when set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub virtio_gpu: bool,
    /// The user chose virtio devices ([`VmSpec::switch_to_virtio`]); the next fresh start
    /// (not a resume, whose saved state needs the devices it was saved with) switches
    /// them and clears this. Written only when set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub virtio_at_next_start: bool,
    /// Started by the host agent when it starts (at host boot), if set. Written only
    /// when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autostart: Option<Autostart>,
    /// Folders of the host the guest sees. Written only when there are some.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_folders: Vec<SharedFolder>,
    /// USB devices of the host the VM may have, by vendor and product. Written only
    /// when there are some.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usb: Vec<UsbRule>,
    /// Notes about the VM, shown on its summary page: at most
    /// [`MAX_DESCRIPTION_CHARS`], with no control characters but new lines and tabs.
    /// Not a setting, so reverting to a snapshot keeps the current one. Written only
    /// when there is one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The console stops suggesting the guest tools for this VM (Never Remind Me). A
    /// preference, not a setting, so reverting to a snapshot keeps the current one.
    /// Written only when set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tools_reminder_off: bool,
    /// How vmcraft treats the VM (Settings › Options): what happens at power on and
    /// off, automatic snapshots, drag and drop, the guest's clock, autologin. Not
    /// settings of its hardware, so reverting to a snapshot keeps the current ones.
    /// Written only when one is set.
    #[serde(default, skip_serializing_if = "VmOptions::is_default")]
    pub options: VmOptions,
}

/// The VM's options (Settings › Options), each written only when set.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmOptions {
    /// The window shows the console full screen after powering the VM on.
    #[serde(default, skip_serializing_if = "is_false")]
    pub full_screen_on_power_on: bool,
    /// The window closes the VM's tab after it powers off or suspends.
    #[serde(default, skip_serializing_if = "is_false")]
    pub close_on_power_off: bool,
    /// What happens when the VM powers off.
    #[serde(default, skip_serializing_if = "PowerOffAction::is_default")]
    pub on_power_off: PowerOffAction,
    /// Snapshots taken on a schedule while the VM runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_snapshots: Option<AutoSnapshots>,
    /// Files dropped on the console are not copied into the guest.
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_drag_and_drop: bool,
    /// The guest's clock is set from this computer's through the guest agent, at
    /// each start and resume and every few minutes.
    #[serde(default, skip_serializing_if = "is_false")]
    pub time_sync: bool,
    /// The account a Windows guest logs on to by itself; its password is only in the
    /// OS keyring (and the guest's own autologin store).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autologin: Option<String>,
}

impl VmOptions {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// What happens when the VM powers off (Settings › Options › Snapshots).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PowerOffAction {
    /// Nothing more: the VM is off.
    #[default]
    PowerOff,
    /// Go back to the current snapshot, so each run starts from it.
    Revert,
    /// Take a snapshot of what the VM had when it stopped.
    Snapshot,
    /// The window asks which.
    Ask,
}

impl PowerOffAction {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::PowerOff => "power-off",
            Self::Revert => "revert",
            Self::Snapshot => "snapshot",
            Self::Ask => "ask",
        }
    }
}

/// Automatic snapshots: one every `every_hours` while the VM runs, the newest `keep`
/// kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoSnapshots {
    pub every_hours: u32,
    pub keep: u32,
}

/// The longest interval between automatic snapshots, in hours (30 days).
pub const MAX_AUTO_SNAPSHOT_HOURS: u32 = 720;
/// The most automatic snapshots kept.
pub const MAX_AUTO_SNAPSHOTS_KEPT: u32 = 100;
/// The longest autologin account name, in characters (Windows' own limit).
pub const MAX_ACCOUNT_CHARS: usize = 20;

/// Starting with the host: when, and in which order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Autostart {
    /// Lower starts first, 0 to [`MAX_AUTOSTART_ORDER`]; VMs with the same order start
    /// in no particular order between them.
    #[serde(default)]
    pub order: u32,
    /// Seconds to wait before starting it, 0 to [`MAX_AUTOSTART_DELAY_SECS`].
    #[serde(default)]
    pub delay_secs: u32,
    /// Wait for its guest agent to answer before starting the next VM.
    #[serde(default, skip_serializing_if = "is_false")]
    pub wait_for_agent: bool,
}

/// A host folder shared with the guest. The spec says what is shared, never how: each
/// host picks the mechanism (virtiofs on Linux hosts). The host path belongs to this
/// host, like a CD/DVD image, so a moved VM may need it chosen again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedFolder {
    /// The name the guest mounts it by, unique in the VM ([`is_share_name`]).
    pub name: String,
    /// The folder on the host: an absolute path.
    pub host_path: String,
    /// The guest may read but not change it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
}

/// A host USB device the VM may have: every device with this vendor and product (and
/// serial number, when given).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsbRule {
    /// The USB vendor id, four lowercase hex digits (`046d`).
    pub vendor: String,
    /// The USB product id, four lowercase hex digits.
    pub product: String,
    /// Only the device with this serial number, if given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// What people call it (the device's own name, by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Connected to the VM when it starts and whenever it is plugged in; otherwise only
    /// when asked.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_connect: bool,
}

impl UsbRule {
    /// Whether the rule covers the device with these ids and serial: the same vendor
    /// and product (case aside), and the same serial when the rule names one.
    pub fn matches(&self, vendor: &str, product: &str, serial: Option<&str>) -> bool {
        self.vendor.eq_ignore_ascii_case(vendor)
            && self.product.eq_ignore_ascii_case(product)
            && self
                .serial
                .as_deref()
                .is_none_or(|wanted| serial == Some(wanted))
    }
}

/// Whether `name` can name a shared folder: 1 to 32 letters, digits, '-' or '_',
/// starting with a letter or digit (the guest mounts it by this name).
pub fn is_share_name(name: &str) -> bool {
    validate::is_share_name(name)
}

/// The guest operating system, used for defaults and guest-preparation profiles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestOs {
    pub family: GuestFamily,
    /// A catalog id such as `windows-11` or `ubuntu-24.04`, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuestFamily {
    Linux,
    Windows,
    Bsd,
    Other,
}

/// The guest's CPU architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Arch {
    #[serde(rename = "x86_64")]
    X86_64,
    #[serde(rename = "aarch64")]
    Aarch64,
}

/// The virtual machine type, with its version pinned at creation so the guest sees the
/// same hardware after QEMU is upgraded or the VM moves to another host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    #[serde(rename = "type")]
    pub kind: MachineType,
    /// The QEMU machine version, such as `8.2`.
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MachineType {
    /// The modern PC chipset, for x86_64 guests.
    Q35,
    /// The generic Arm machine, for aarch64 guests.
    Virt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cpu {
    /// Number of virtual CPUs.
    pub count: u32,
    /// `host` passes the host CPU through (fastest, but ties the VM to similar hosts);
    /// any other value names a baseline model such as `x86-64-v3`, which keeps the VM
    /// movable between hosts.
    pub model: String,
    /// Cores in each processor (socket): `count` must be a multiple of it. Without it
    /// QEMU puts every virtual CPU on one socket. Some guests, such as Windows client
    /// editions, use at most two sockets. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cores_per_socket: Option<u32>,
    /// Gives the guest the processor's virtualization extensions (VT-x or AMD-V), so it
    /// can run VMs of its own (nested virtualization): on or off when set; unset, as
    /// the CPU model gives them (the host's model passes them when this computer
    /// allows nesting, baseline models don't). Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nested: Option<bool>,
    /// Gives the guest the processor's performance counters (for profilers): on or off
    /// when set; unset, as QEMU's default for the CPU model. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perf_counters: Option<bool>,
}

/// The firmware the VM boots with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Firmware {
    // Empty braces rather than a unit variant, so serde refuses unknown fields here.
    Bios {},
    /// UEFI (OVMF on x86_64). Its variables live in the VM bundle.
    Uefi {
        secure_boot: bool,
    },
}

/// A virtual disk, stored as a qcow2 file inside the VM bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Disk {
    /// Device id, unique among the VM's devices (for example `disk0`).
    pub id: String,
    /// The disk file, relative to the bundle folder.
    pub file: BundlePath,
    pub bus: DiskBus,
    /// Whether the guest is told this disk is solid-state.
    #[serde(default)]
    pub report_ssd: SsdReport,
    /// Pass the guest's TRIM through, so freed space is returned to the host.
    #[serde(default = "default_true")]
    pub discard: bool,
    /// Position in the boot order (lower boots first), if the VM may boot from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_order: Option<u32>,
    /// For a linked clone's disk: the template disk under it. The disk's lowest image
    /// is an overlay on that disk's images, which stay in the template's own bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<TemplateDisk>,
    /// The image is encrypted (qcow2 with LUKS, UI.8); the key is only in the OS
    /// keyring, never in the bundle.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub encrypted: bool,
    /// Caps on the disk's reads and writes together, so one VM can't starve storage
    /// it shares. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<DiskLimits>,
}

/// A disk's caps: operations a second and MiB a second, reads and writes together.
/// Either may be unset (no cap); one at least is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiskLimits {
    /// Operations a second, 1 to [`MAX_DISK_IOPS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iops: Option<u32>,
    /// MiB a second, 1 to [`MAX_DISK_MIB_PER_SEC`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mib_per_sec: Option<u32>,
}

/// The largest disk cap in operations a second.
pub const MAX_DISK_IOPS: u32 = 10_000_000;
/// The largest disk cap in MiB a second.
pub const MAX_DISK_MIB_PER_SEC: u32 = 1_000_000;

/// A disk of a template, by the template's id and the disk's id: never by host path,
/// so either bundle can move.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateDisk {
    pub template: Uuid,
    pub disk: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskBus {
    /// virtio-scsi: the default; reports SSDs and has mature discard support.
    VirtioScsi,
    /// virtio-blk: highest throughput, but can't report SSDs to the guest.
    VirtioBlk,
    Nvme,
    Sata,
    /// A paravirtual SCSI controller of the kind other VM software gives its VMs, kept
    /// only for VMs imported from it (M7.5b): their guests boot from it with the drivers
    /// they have. QEMU doesn't count it among its security-supported devices.
    Pvscsi,
    /// An LSI SAS 1068 controller, kept for imported VMs whose guests boot from one
    /// (M7.5b).
    LsiSas,
}

impl DiskBus {
    /// Whether the bus is one kept only for imported VMs, which new disks never get.
    pub fn is_imported_only(self) -> bool {
        matches!(self, Self::Pvscsi | Self::LsiSas)
    }
}

/// The VM's USB controller.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UsbVersion {
    /// EHCI with UHCI companions: USB 2.0 and 1.1 devices.
    Usb2,
    /// xHCI: USB 3 and every older device.
    #[default]
    Usb3,
}

impl UsbVersion {
    #[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if
    fn is_default(&self) -> bool {
        *self == Self::Usb3
    }
}

/// "Report as SSD to the guest": Automatic follows the host storage under the disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SsdReport {
    #[default]
    Automatic,
    On,
    Off,
}

/// A CD/DVD drive. The inserted image is a file on this host, so it is not part of the
/// bundle and is ejected when the VM moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cdrom {
    pub id: String,
    /// The inserted image's path on this host, if any. A path under `/dev/` is one of
    /// this host's own CD/DVD drives, whatever disc is in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_order: Option<u32>,
    /// The image is in the drive when the VM starts; off, the drive starts empty and the
    /// image waits to be connected. Written only when off.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub connect_at_power_on: bool,
}

impl Cdrom {
    /// Whether the drive holds one of this host's own CD/DVD drives, not an image.
    pub fn is_host_drive(&self) -> bool {
        self.image.as_deref().is_some_and(is_host_drive)
    }
}

/// Whether `path` names a device of this host (`/dev/…`), such as a CD/DVD drive.
pub fn is_host_drive(path: &str) -> bool {
    path.starts_with("/dev/")
}

/// A network adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Nic {
    pub id: String,
    pub model: NicModel,
    pub mac: MacAddress,
    pub network: NetworkAttachment,
    /// The cable is plugged in when the VM starts; off, the adapter starts unplugged
    /// until connected. Written only when off.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub connect_at_power_on: bool,
    /// On a bridged network, use a virtual function of the host adapter's own (SR-IOV)
    /// where the host has a free one, bypassing the host's network stack; elsewhere the
    /// adapter uses its bridged network as usual. Written only when set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sr_iov: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NicModel {
    VirtioNet,
    /// Intel e1000e, for guests without virtio drivers (such as Windows before the
    /// guest tools are installed).
    E1000e,
    /// Intel e1000 (82540EM), kept for VMs imported from other VM software (M7.5b)
    /// whose older guests have only its driver.
    E1000,
    /// A paravirtual adapter of the kind other VM software gives its VMs, kept for VMs
    /// imported from it (M7.5b). QEMU doesn't count it among its security-supported
    /// devices.
    Vmxnet3,
}

impl NicModel {
    /// Whether the model is one chosen for guests without virtio drivers, which the
    /// switch to virtio replaces.
    pub fn is_plain(self) -> bool {
        matches!(self, Self::E1000e | Self::E1000 | Self::Vmxnet3)
    }
}

/// What an adapter is connected to. Named networks are the host's (its network
/// registry); the spec names them and never holds host details such as adapters or
/// bridges, so it moves between hosts unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case", deny_unknown_fields)]
pub enum NetworkAttachment {
    /// The VM's own NAT: it reaches out through the host, and nothing reaches it except
    /// through its port forwards.
    Nat {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        forwards: Vec<PortForward>,
    },
    /// A shared NAT network: as NAT, and the VMs on it see each other. This computer
    /// reaches the VM at its own address, and other computers through its port forwards.
    NatNetwork {
        network: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        forwards: Vec<PortForward>,
    },
    /// The VM appears on the host's own network, through the adapter the host's
    /// bridged network of this name uses.
    Bridged {
        network: String,
    },
    /// The VM and this computer can talk to each other, nothing else.
    HostOnly {
        network: String,
    },
    /// VMs on the same private network can talk only to each other.
    Private {
        network: String,
    },
    Disconnected {},
}

impl NetworkAttachment {
    /// The named network, for the modes that use one.
    pub fn network(&self) -> Option<&str> {
        match self {
            Self::NatNetwork { network, .. }
            | Self::Bridged { network }
            | Self::HostOnly { network }
            | Self::Private { network } => Some(network),
            Self::Nat { .. } | Self::Disconnected {} => None,
        }
    }

    /// The adapter's port forwards; none in the modes that have none.
    pub fn forwards(&self) -> &[PortForward] {
        match self {
            Self::Nat { forwards } | Self::NatNetwork { forwards, .. } => forwards,
            _ => &[],
        }
    }

    /// The adapter's port forwards to change, in the modes that have them: the VM's own
    /// NAT and shared NAT networks.
    pub fn forwards_mut(&mut self) -> Option<&mut Vec<PortForward>> {
        match self {
            Self::Nat { forwards } | Self::NatNetwork { forwards, .. } => Some(forwards),
            _ => None,
        }
    }

    /// This attachment with `before`'s port forwards, when both kinds have them.
    #[must_use]
    pub fn keeping_forwards(mut self, before: &Self) -> Self {
        if let Some(forwards) = self.forwards_mut() {
            *forwards = before.forwards().to_vec();
        }
        self
    }
}

/// A port on the host that leads to a port in the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortForward {
    pub protocol: Protocol,
    /// The host address it listens on: this computer only (127.0.0.1) unless the user
    /// chose otherwise.
    #[serde(default = "localhost")]
    pub host_address: std::net::IpAddr,
    pub host_port: u16,
    pub guest_port: u16,
}

fn localhost() -> std::net::IpAddr {
    std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    Tcp,
    Udp,
}

/// Whether `name` can name a network: 1 to 32 lowercase letters, digits or '-', not
/// starting with '-'.
pub fn is_network_name(name: &str) -> bool {
    validate::is_device_id(name)
}

/// Whether `id` can be a device id (a disk, drive or adapter): 1 to 32 lowercase
/// letters, digits or '-', not starting with '-'.
pub fn is_device_id(id: &str) -> bool {
    validate::is_device_id(id)
}

/// How a VM is kept apart from the others on its host (M8). The spec records what is
/// wanted, never this host's core or node numbers, so it moves between hosts as it is;
/// each host finds cores, nodes and pages for it at start. Every setting is off by
/// default. Regular and Isolated are presets over these settings ([`Isolation::preset`]),
/// and any other mix is Custom.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Isolation {
    /// Each virtual CPU runs on a host core of its own that no other VM shares. Cores
    /// are taken whole: SMT siblings never go to two VMs.
    #[serde(default, skip_serializing_if = "is_false")]
    pub dedicated_cores: bool,
    /// QEMU's own threads (devices, I/O) run on one more core of their own, apart from
    /// the virtual CPUs. Only with `dedicated_cores`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub emulator_core: bool,
    /// The VM's memory stays on the NUMA node of its cores. Hosts with one node have
    /// nothing to bind.
    #[serde(default, skip_serializing_if = "is_false")]
    pub numa_bind: bool,
    /// The VM's memory is in reserved huge pages of this size, taken up front.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub huge_pages: Option<HugePageSize>,
    /// A share of the host's last-level cache and memory bandwidth of its own, in
    /// proportion to its cores (Intel RDT, AMD QoS). Only with `dedicated_cores`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cache_share: bool,
    /// The VM's CPU weight against other VMs on shared cores, 1 to
    /// [`MAX_CPU_WEIGHT`]; unset, the host's default (100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_weight: Option<u32>,
    /// The most CPU time the VM uses, in percent of one host CPU (250 is two and a
    /// half), 1 to 100 per virtual CPU; unset, no cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_limit_percent: Option<u32>,
    /// The isolated settings the VM had before it was switched to Regular, so switching
    /// back restores them. Only while the settings are Regular.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<Box<Isolation>>,
}

/// The largest CPU weight (cgroup v2's own limit).
pub const MAX_CPU_WEIGHT: u32 = 10_000;

/// A huge page size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HugePageSize {
    /// 2 MiB pages.
    #[serde(rename = "2m")]
    M2,
    /// 1 GiB pages.
    #[serde(rename = "1g")]
    G1,
}

impl HugePageSize {
    /// The page size in KiB, as the kernel names it.
    pub fn kib(self) -> u64 {
        match self {
            Self::M2 => 2048,
            Self::G1 => 1024 * 1024,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::M2 => "2m",
            Self::G1 => "1g",
        }
    }
}

/// Which preset a VM's isolation settings match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Preset {
    /// Shared cores, any memory, at most a CPU weight.
    Regular,
    /// [`Isolation::isolated`]'s settings, with any CPU weight.
    Isolated,
    /// Dedicated cores and some, not all, of Isolated's other settings, nothing else:
    /// what an Isolated VM keeps on a host that lacks some features.
    Partial,
    /// Any other mix.
    Custom,
}

impl Preset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Isolated => "isolated",
            Self::Partial => "partially-isolated",
            Self::Custom => "custom",
        }
    }

    /// The preset's name in the interface.
    pub fn label(self) -> &'static str {
        match self {
            Self::Regular => "Regular",
            Self::Isolated => "Isolated",
            Self::Partial => "Partially isolated",
            Self::Custom => "Custom",
        }
    }
}

impl Isolation {
    /// No setting on and nothing saved: what a spec leaves out.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The Isolated preset: dedicated cores with QEMU's threads on a core apart,
    /// memory on their node in 2 MiB huge pages, and a cache and bandwidth share.
    pub fn isolated() -> Self {
        Self {
            dedicated_cores: true,
            emulator_core: true,
            numa_bind: true,
            huge_pages: Some(HugePageSize::M2),
            cache_share: true,
            ..Self::default()
        }
    }

    /// Which preset the settings match. The CPU weight and the saved settings don't
    /// count.
    pub fn preset(&self) -> Preset {
        let core = Self {
            cpu_weight: None,
            saved: None,
            ..self.clone()
        };
        if core == Self::default() {
            Preset::Regular
        } else if core == Self::isolated() {
            Preset::Isolated
        } else if core.dedicated_cores
            && matches!(core.huge_pages, None | Some(HugePageSize::M2))
            && core.cpu_limit_percent.is_none()
        {
            // Every other setting is one Isolated has: some of it is off.
            Preset::Partial
        } else {
            Preset::Custom
        }
    }

    /// Whether any setting reserves host resources or partitions the host: everything
    /// but the CPU weight and limit.
    pub fn reserves(&self) -> bool {
        self.dedicated_cores || self.numa_bind || self.huge_pages.is_some() || self.cache_share
    }

    /// Switches to Regular, keeping the current settings to come back to: the CPU
    /// weight stays. Already Regular, nothing changes.
    pub fn to_regular(&mut self) {
        if self.preset() == Preset::Regular {
            return;
        }
        let weight = self.cpu_weight;
        let mut kept = std::mem::take(self);
        kept.saved = None;
        *self = Self {
            cpu_weight: weight,
            saved: Some(Box::new(kept)),
            ..Self::default()
        };
    }

    /// Switches away from Regular: back to the saved settings if there are some,
    /// otherwise to the Isolated preset. The CPU weight stays. Not Regular, nothing
    /// changes.
    pub fn to_isolated(&mut self) {
        if self.preset() != Preset::Regular {
            return;
        }
        let weight = self.cpu_weight;
        let restored = self
            .saved
            .take()
            .map_or_else(Self::isolated, |saved| *saved);
        *self = Self {
            cpu_weight: weight.or(restored.cpu_weight),
            ..restored
        };
    }
}

fn default_true() -> bool {
    true
}

// serde's skip_serializing_if passes a reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_true(value: &bool) -> bool {
    *value
}

// serde's skip_serializing_if passes a reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(value: &bool) -> bool {
    !*value
}

fn one_display() -> u8 {
    1
}

// serde's skip_serializing_if passes a reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_one_display(value: &u8) -> bool {
    *value == 1
}

/// What a spec is called in a refusal ([`vm_core::formats`]).
const SPEC_WHAT: &str = "The VM's settings file";

/// Why a spec could not be read or written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpecError {
    #[error("the spec is larger than {MAX_SPEC_LEN} bytes")]
    TooLarge,
    #[error("the spec is not valid JSON (line {line}, column {column}): {message}")]
    Json {
        line: usize,
        column: usize,
        message: String,
    },
    #[error("{}", vm_core::formats::unnumbered(SPEC_WHAT))]
    MissingVersion,
    #[error("{}", vm_core::formats::newer(SPEC_WHAT, *found, *supported))]
    NewerVersion { found: u64, supported: u32 },
    #[error("{}", vm_core::formats::unknown(SPEC_WHAT, *found))]
    UnknownVersion { found: u64 },
    #[error("the spec doesn't have the expected shape: {0}")]
    Shape(String),
    #[error("the spec has {} problem(s): {}", .0.len(), validate::summary(.0))]
    Invalid(Vec<Problem>),
}

impl VmSpec {
    /// Whether any device is one chosen for guests without virtio drivers: the
    /// standard VGA on x86 (Linux and BSD guests already get virtio-vga) or an e1000e,
    /// e1000 or vmxnet3 adapter.
    pub fn has_plain_devices(&self) -> bool {
        let plain_display = self.arch == Arch::X86_64
            && !self.virtio_gpu
            && !matches!(self.guest.family, GuestFamily::Linux | GuestFamily::Bsd);
        plain_display || self.nics.iter().any(|nic| nic.model.is_plain())
    }

    /// Switches those devices to virtio ones: virtio-gpu, and virtio-net for every
    /// plain adapter (keeping its MAC and network); disks stay on their controllers,
    /// since a guest boots only from one whose driver it starts at boot. Clears the
    /// pending choice.
    pub fn switch_to_virtio(&mut self) {
        if self.arch == Arch::X86_64
            && !matches!(self.guest.family, GuestFamily::Linux | GuestFamily::Bsd)
        {
            self.virtio_gpu = true;
        }
        for nic in &mut self.nics {
            if nic.model.is_plain() {
                nic.model = NicModel::VirtioNet;
            }
        }
        self.virtio_at_next_start = false;
    }

    /// Reads a spec from JSON, upgrading an older version and validating every value.
    pub fn from_json(text: &str) -> Result<Self, SpecError> {
        if text.len() > MAX_SPEC_LEN {
            return Err(SpecError::TooLarge);
        }
        let value: serde_json::Value = serde_json::from_str(text).map_err(|e| SpecError::Json {
            line: e.line(),
            column: e.column(),
            message: e.to_string(),
        })?;
        let value = upgrade::to_current(value)?;
        let spec: Self =
            serde_json::from_value(value).map_err(|e| SpecError::Shape(e.to_string()))?;
        spec.validate()?;
        Ok(spec)
    }

    /// Writes the spec as pretty-printed JSON, after checking it is valid.
    pub fn to_json(&self) -> Result<String, SpecError> {
        self.validate()?;
        let mut text =
            serde_json::to_string_pretty(self).map_err(|e| SpecError::Shape(e.to_string()))?;
        text.push('\n');
        Ok(text)
    }

    /// Checks every value; fails with all problems found, not just the first.
    pub fn validate(&self) -> Result<(), SpecError> {
        let problems = self.problems();
        if problems.is_empty() {
            Ok(())
        } else {
            Err(SpecError::Invalid(problems))
        }
    }

    /// Every problem with this spec, each with the field it concerns.
    pub fn problems(&self) -> Vec<Problem> {
        validate::problems(self)
    }
}
