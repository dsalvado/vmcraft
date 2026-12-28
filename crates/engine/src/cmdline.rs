//! Turning a VM spec into QEMU's command line.
//!
//! This is a pure function of its inputs, so it is tested without QEMU. Two rules keep
//! values from changing the meaning of the command line:
//!
//! - block devices and devices are passed as JSON (`-blockdev {...}`, `-device {...}`),
//!   so file paths and names are ordinary JSON strings;
//! - everything still in QEMU's `key=value,key=value` syntax has commas in its values
//!   doubled ([`escape`]), which is how QEMU reads a literal comma. A folder name may
//!   legally contain one.
//!
//! The spec has already been validated, so ids and MAC addresses are known to be plain.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use spec::{
    Arch, DiskBus, Firmware as SpecFirmware, GuestFamily, NetworkAttachment, NicModel, VmSpec,
};

use crate::firmware::Firmware;

/// AHCI ports on the q35 machine (`ide.0` to `ide.5`).
const SATA_PORTS: usize = 6;

/// How QEMU will run the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accel {
    /// Hardware virtualisation (Linux).
    Kvm,
    /// Software emulation: slow, used when KVM isn't available (tests, CI).
    Tcg,
}

/// Everything about this host and this launch that the spec doesn't say.
#[derive(Debug, Clone)]
pub struct Launch<'a> {
    pub spec: &'a VmSpec,
    /// Each disk's images on this host, in spec order: the VM's own image first, then
    /// each snapshot image under it down to the base ([`bundle::Bundle::disk_chains`]).
    /// QEMU is given every layer and never opens a backing file named inside an image.
    pub disk_chains: Vec<Vec<PathBuf>>,
    /// Whether each disk is reported to the guest as an SSD, in spec order.
    pub disk_ssd: Vec<bool>,
    /// How QEMU reads and writes each disk's images, in spec order ([`DiskIo`]).
    pub disk_io: Vec<DiskIo>,
    /// The firmware, for UEFI VMs.
    pub firmware: Option<&'a Firmware>,
    /// The VM's own UEFI variables file, for UEFI VMs.
    pub uefi_vars: Option<PathBuf>,
    /// swtpm's control socket, for VMs with a TPM.
    pub tpm_socket: Option<PathBuf>,
    pub qmp_socket: PathBuf,
    /// The guest agent's socket: the host end of its virtio-serial port.
    pub agent_socket: PathBuf,
    /// The serial port's socket. Nothing is connected to it yet, and what the guest
    /// writes meanwhile is dropped.
    pub serial_socket: PathBuf,
    /// QEMU's VNC server's socket, in the VM's private runtime folder: the console's
    /// fallback when QEMU has no D-Bus display. VNC is never put on the network.
    pub vnc_socket: PathBuf,
    /// The VM's cloud-init seed ([`bundle::Bundle::seed_path`]), if it has one: attached
    /// read-only as a virtio disk after every other drive, never booted from.
    pub seed: Option<PathBuf>,
    /// The answer disk of an unattended Windows install in progress
    /// ([`crate::windows_install::answer_disk`]), in the VM's private runtime folder:
    /// attached read-only on the SATA port after the tools drive ([`answer_drive`]).
    pub answer_disk: Option<PathBuf>,
    /// A second QMP socket, for the thread that answers Windows' "Press any key to boot
    /// from CD or DVD" on an install's first boot; the main one stays the VM's client's.
    pub keys_socket: Option<PathBuf>,
    /// The open macvtap device of each adapter on a bridged network, by adapter id, as
    /// QEMU inherits it (`crate::launcher::AdapterDevices`).
    pub adapter_fds: std::collections::BTreeMap<String, i32>,
    /// The PCI address of the SR-IOV virtual function each such adapter has instead, by
    /// adapter id ([`crate::isolation::sr_iov`]): given to the guest whole.
    pub functions: std::collections::BTreeMap<String, String>,
    /// The folder of private networks' switch sockets ([`crate::host::Host::switch_dir`]).
    pub switch_dir: PathBuf,
    /// The installed QEMU's version, for options that were renamed.
    pub qemu_version: Option<(u32, u32)>,
    /// Whether QEMU has its D-Bus display ([`crate::host::Host::dbus_display`]): the
    /// console connects to it. Without it the VM runs headless with the same devices.
    pub dbus_display: bool,
    /// The host GPU's render node that draws this VM's 3D graphics ([`uses_3d`]); `None`
    /// gives it the plain display.
    pub render_node: Option<PathBuf>,
    /// Whether QEMU has its clipboard agent ([`crate::host::Host::vdagent`]): without
    /// it the VM runs without clipboard sharing.
    pub vdagent: bool,
    /// Whether QEMU makes monitors as objects ([`crate::host::Host::monitor_objects`])
    /// instead of the deprecated `-mon`.
    pub monitor_objects: bool,
    /// Whether taps and macvtaps get vhost-net ([`crate::host::Host::vhost_net`]).
    pub vhost_net: bool,
    /// The device layout to make ([`DEVICE_LAYOUT`] for a fresh start, a saved state's
    /// for one being loaded).
    pub layout: u32,
    /// Where QEMU plays the guest's sound ([`crate::host::Host::audio`]).
    pub audio: crate::host::Audio,
    pub accel: Accel,
    /// This processor's virtualization extensions (`VT-x` or `AMD-V`), which nested
    /// virtualization turns on in the guest's CPU.
    pub host_virtualization: Option<&'static str>,
    /// Run QEMU under its seccomp sandbox.
    pub sandbox: bool,
    /// Start paused, waiting for a saved state (`-S -incoming defer`): resuming a
    /// suspended VM. The state is loaded over QMP once QEMU is up.
    pub incoming: bool,
    /// What the VM holds on this host, if it is isolated: its memory's NUMA node and
    /// huge pages ([`crate::isolation`]).
    pub hold: Option<&'a crate::isolation::Hold>,
    /// Start paused (`-S`) even when not resuming, so an isolated VM's threads are
    /// pinned before the guest runs ([`crate::isolation::pin`]).
    pub paused: bool,
    /// The Hyper-V enlightenment set ([`HYPERV_SET`]) a Windows guest gets: this
    /// host's for a fresh start, the saved state's for a resume.
    pub hyperv: u32,
    /// Show the firmware's boot menu prompt and wait this many milliseconds for a key
    /// (`-boot menu=on,splash-time=…`): Power On to Firmware.
    pub boot_menu_wait: Option<u16>,
    /// The vhost-user socket of each shared folder's `virtiofsd`, in spec order
    /// ([`crate::virtiofs`]). With any, the guest's memory is shared memory, which
    /// virtiofsd maps.
    pub virtiofs_sockets: Vec<PathBuf>,
    /// The key of the VM's encrypted disks ([`crate::encryption`]), a private file in
    /// its runtime folder, removed once QEMU has read it.
    pub disk_key: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CmdlineError {
    #[error("{0} comes in a later version of vmcraft")]
    NotYet(&'static str),
    #[error("{0}")]
    Unsupported(String),
    #[error("{0} is not valid UTF-8; vmcraft needs UTF-8 paths")]
    NonUtf8Path(PathBuf),
    #[error("internal: {0}")]
    Internal(&'static str),
}

/// The version of the device set every VM gets beyond its spec (controllers, the guest
/// agent port). QEMU can load a saved memory state only into the same devices, so saved
/// states record this and are refused when it changed. Raise it with every such change.
///
/// - 1: M1 (no guest agent port).
/// - 2: M2.1 adds the guest agent's virtio-serial port.
/// - 3: M2.10a adds the serial port (COM1): cloud images send their boot loader and
///   console there, and Debian's hang without one.
/// - 4: M3.1 adds the display device and a USB controller with a tablet (and, on Arm, a
///   keyboard) for the console.
/// - 5: M3.6 adds the clipboard agent's port (`com.redhat.spice.0`) to VMs that have
///   it ([`clipboard_port`]).
/// - 6: M3.7 adds the sound card (an HDA controller and codec).
/// - 7: M4.2 adds the empty tools CD/DVD drive ([`TOOLS_DRIVE`]), and on Arm the SCSI
///   controller it is on.
/// - 8: M4.9 moves Linux and BSD guests' tools drive to the SCSI controller (added for
///   it when their disks don't need it): minimal kernels such as Debian's cloud one have
///   no SATA (AHCI) driver, and so never saw it.
///
/// - 9: PERF.4 adds the memory balloon with free page reporting ([`BALLOON`]), last of
///   all devices so the others keep their PCI slots.
///
/// Devices that follow the spec (the clipboard port, the microphone) need no number of
/// their own: a saved state keeps the spec it was saved with. Layouts from
/// [`OLDEST_LAYOUT`] on can still be made, so a state saved with one starts QEMU with
/// that layout again ([`Launch::layout`]).
pub const DEVICE_LAYOUT: u32 = 9;

/// The oldest device layout this code can still make, for saved states.
pub const OLDEST_LAYOUT: u32 = 8;

/// Whether a state saved with device layout `layout` can be loaded.
pub fn loadable_layout(layout: u32) -> bool {
    (OLDEST_LAYOUT..=DEVICE_LAYOUT).contains(&layout)
}

/// The memory balloon's device id.
pub const BALLOON: &str = "balloon_0";

/// The Hyper-V enlightenments Windows guests start with under KVM. A saved state
/// (a suspend, a snapshot's memory) records the set it ran with and is loaded with
/// the same one, since the guest's state depends on it ([`hyperv_flags`]):
///
/// - 1: before PERF.1: `hv-relaxed`, `hv-vapic`, `hv-spinlocks` and `hv-time`.
/// - 2: PERF.1 adds the rest of the recommended set: `hv-vpindex`, `hv-runtime`,
///   `hv-synic`, `hv-stimer`, `hv-frequencies`, `hv-tlbflush`, `hv-ipi`, and
///   `hv-evmcs` when the guest has Intel's nested virtualization.
///
/// Never `hv-passthrough`: it hands the guest whatever this host's KVM has, so a
/// saved state or a moved VM would depend on the host.
pub const HYPERV_SET: u32 = 2;

/// The oldest kernel whose KVM has every enlightenment of set 2 (`hv-ipi` came in
/// 4.20, the others before).
const FULL_HYPERV_KERNEL: (u32, u32) = (5, 0);

/// The set a VM started afresh gets on a host with this kernel release
/// (`/proc/sys/kernel/osrelease`): [`HYPERV_SET`], or set 1 on a kernel too old for
/// it. An unreadable release counts as new enough.
pub fn hyperv_set_for(kernel: Option<&str>) -> u32 {
    let version = kernel.and_then(|release| {
        let mut parts = release
            .split(|c: char| !c.is_ascii_digit())
            .map(str::parse::<u32>);
        Some((parts.next()?.ok()?, parts.next()?.ok()?))
    });
    match version {
        Some(version) if version < FULL_HYPERV_KERNEL => 1,
        _ => HYPERV_SET,
    }
}

/// The `-cpu` properties of Hyper-V enlightenment set `set` ([`HYPERV_SET`]), with
/// `hv-evmcs` when `evmcs` (an Intel host, nested virtualization on). Each property
/// needs the ones before it: `hv-synic` needs `hv-vpindex`, `hv-stimer` needs
/// `hv-synic` and `hv-time`, `hv-tlbflush` and `hv-ipi` need `hv-vpindex`.
pub fn hyperv_flags(set: u32, evmcs: bool) -> String {
    let mut flags = String::from(",hv-relaxed,hv-vapic,hv-spinlocks=0x1fff,hv-time");
    if set >= 2 {
        flags.push_str(
            ",hv-vpindex,hv-runtime,hv-synic,hv-stimer,hv-frequencies,hv-tlbflush,hv-ipi",
        );
        if evmcs {
            flags.push_str(",hv-evmcs");
        }
    }
    flags
}

/// The tools CD/DVD drive's device id: empty at start, guest tools go in while the VM
/// runs (`vm.tools-disk`). Spec ids can't hold `_`, so it never clashes with a drive of
/// the spec's.
pub const TOOLS_DRIVE: &str = "tools_cd";

/// Whether the tools drive is on the virtio-scsi controller: on Arm, which has no SATA,
/// and for Linux and BSD guests, whose kernels all have virtio-scsi but not always a
/// SATA driver (Debian's cloud kernel has none).
fn tools_on_scsi(spec: &VmSpec) -> bool {
    spec.arch == Arch::Aarch64 || matches!(spec.guest.family, GuestFamily::Linux | GuestFamily::Bsd)
}

/// Where the VM's tools drive goes: the SCSI controller ([`tools_on_scsi`]), else the
/// first SATA port the spec leaves free (Windows Setup reads SATA without drivers); or
/// why the VM has none.
pub fn tools_drive(spec: &VmSpec) -> Result<String, String> {
    if tools_on_scsi(spec) {
        return Ok("scsi0.0".into());
    }
    let used = spec.disks.iter().filter(|d| d.bus == DiskBus::Sata).count() + spec.cdroms.len();
    if used < SATA_PORTS {
        Ok(format!("ide.{used}"))
    } else {
        Err(format!(
            "its {SATA_PORTS} SATA ports are taken by its disks and CD/DVD drives"
        ))
    }
}

/// The answer disk's device id (see [`TOOLS_DRIVE`] on `_`).
pub const ANSWER_DRIVE: &str = "answer_cd";

/// Where an unattended install's answer disk goes: the SATA port after the tools
/// drive's (Windows Setup reads SATA without drivers); or why the VM can't have one.
pub fn answer_drive(spec: &VmSpec) -> Result<String, String> {
    if tools_on_scsi(spec) {
        return Err("unattended installs are for Windows on x86 only".into());
    }
    let used = spec.disks.iter().filter(|d| d.bus == DiskBus::Sata).count() + spec.cdroms.len();
    // One port for the tools drive, then the answer disk's.
    if used + 1 < SATA_PORTS {
        Ok(format!("ide.{}", used + 1))
    } else {
        Err(format!(
            "its {SATA_PORTS} SATA ports are taken by its disks, CD/DVD drives and tools drive, \
             leaving none for the answer disk"
        ))
    }
}

/// The sound card's controller id.
pub const SOUND_CONTROLLER: &str = "sound_ctl";
/// The sound card's `-audiodev` id.
pub const AUDIODEV: &str = "sound_out";

/// Whether the VM gets the clipboard agent's port: always from machine version 10.1,
/// whose QEMU saves the vdagent's state with the VM's memory; before that only when
/// the spec asks, since the vdagent then stops the memory from being saved.
pub fn clipboard_port(spec: &VmSpec) -> bool {
    spec.clipboard || machine_saves_clipboard(&spec.machine.version)
}

/// Whether the clipboard agent's port stops the VM's memory from being saved.
pub fn clipboard_blocks_saving(spec: &VmSpec) -> bool {
    clipboard_port(spec) && !machine_saves_clipboard(&spec.machine.version)
}

/// Whether QEMU's vdagent saves its state on machine `version` (10.1 and later).
pub fn machine_saves_clipboard(version: &str) -> bool {
    let mut parts = version.split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= (10, 1),
        (Some(Ok(major)), None) => major > 10,
        _ => false,
    }
}

/// The display device's id; QEMU's D-Bus display shows its console.
pub const DISPLAY_DEVICE: &str = "display_0";
/// The USB controller the tablet (and keyboard) hang off.
pub const USB_CONTROLLER: &str = "usb_ctl";

/// The chardev behind the guest agent's port. Ids with `_` can't clash with spec device
/// ids, which never contain one.
pub const AGENT_CHARDEV: &str = "agent_chr";
/// The chardev behind the serial port.
pub const SERIAL_CHARDEV: &str = "serial_chr";
/// The guest agent's port name, which `qemu-ga` looks for.
pub const AGENT_PORT: &str = "org.qemu.guest_agent.0";
/// The chardev behind the clipboard agent's port: QEMU's own vdagent.
pub const CLIPBOARD_CHARDEV: &str = "vdagent_chr";
/// The clipboard agent's port name, which spice-vdagent looks for.
pub const CLIPBOARD_PORT: &str = "com.redhat.spice.0";

/// The QEMU node name of the disk at `index` in the spec, as the VM starts. Node names
/// are made from the disk's place, not its id: QEMU allows 31 characters and a disk id
/// may have 32. The device keeps the id.
/// How QEMU reads and writes a disk's image files (PERF.2): with io_uring where this
/// QEMU and kernel have it, else with QEMU's thread pool. Either way through the
/// host's page cache (QEMU's default, which honours the guest's flushes): measured
/// against direct I/O (`cache.direct`) on the same guest, it was faster at every test,
/// so direct I/O is not the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiskIo {
    /// QEMU and the kernel can use io_uring ([`crate::host::Host::io_uring`]).
    pub io_uring: bool,
}

impl DiskIo {
    /// The `file` node's options for this way of doing I/O, merged into `options`.
    pub fn apply(self, options: &mut Value) {
        if self.io_uring
            && let Some(object) = options.as_object_mut()
        {
            object.insert("aio".into(), json!("io_uring"));
        }
    }
}

/// The L2 table cache of a disk's own image: 128 MiB maps a 1 TiB disk of 64 KiB
/// clusters whole, so random reads never wait for the table. QEMU keeps only what
/// the image needs (32 MiB by default, a 256 GiB disk's).
pub const L2_CACHE_BYTES: u64 = 128 * 1024 * 1024;

/// The I/O thread of a virtio disk or of the SCSI controller, by its device's node:
/// the disk's work leaves QEMU's main thread.
pub fn iothread_id(node: &str) -> String {
    format!("io-{node}")
}

/// The oldest QEMU whose SCSI controller gets an I/O thread (M9.4). On QEMU 8.2 a
/// medium swapped or ejected on a SCSI CD/DVD drive behind an I/O thread could hang
/// QEMU for good while other guests kept the disks busy: `blockdev-change-medium`
/// went unanswered for 3 minutes and `quit` after it. virtio-blk disks keep theirs.
pub const SCSI_IOTHREAD_QEMU: (u32, u32) = (9, 0);

/// Whether the SCSI controller gets an I/O thread on QEMU `version` (an unknown
/// version is taken as new enough).
pub fn scsi_iothread(version: Option<(u32, u32)>) -> bool {
    version.is_none_or(|v| v >= SCSI_IOTHREAD_QEMU)
}

pub fn disk_node(index: usize) -> String {
    format!("d{index}")
}

/// The arguments after the QEMU program name.
pub fn qemu_args(launch: &Launch<'_>) -> Result<Vec<OsString>, CmdlineError> {
    let spec = launch.spec;
    let mut args = Args::default();

    args.push("-name");
    args.push(format!("guest={},debug-threads=on", escape(&spec.name)));
    args.push("-uuid");
    args.push(spec.id.to_string());
    for flag in ["-nodefaults", "-no-user-config"] {
        args.push(flag);
    }
    args.push("-msg");
    args.push("timestamp=on");
    // The console reaches the display over D-Bus, through a socket vmcraft hands QEMU
    // over QMP (`add_client`), so QEMU opens no window and joins no bus. With 3D
    // graphics QEMU draws on the host's GPU without a window and copies each finished
    // frame out, for its VNC server: its D-Bus display would hand out GPU buffers,
    // which take `unsafe` code to read.
    args.push("-display");
    args.push(match &launch.render_node {
        Some(node) => format!("egl-headless,rendernode={}", escape(utf8(node)?)),
        None if launch.dbus_display => "dbus,p2p=yes".into(),
        None => "none".into(),
    });
    // Every viewer shares the screen: none can ask the others to be disconnected.
    args.push("-vnc");
    args.push(format!(
        "unix:{},share=force-shared",
        escape(utf8(&launch.vnc_socket)?)
    ));
    if launch.sandbox {
        args.push("-sandbox");
        args.push("on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny");
    }

    machine(&mut args, launch)?;
    cpu(&mut args, launch);
    if let Some(wait) = launch.boot_menu_wait {
        args.push("-boot");
        args.push(format!("menu=on,splash-time={wait}"));
    }
    if launch.incoming || launch.paused {
        args.push("-S");
    }
    if launch.incoming {
        args.push("-incoming");
        args.push("defer");
    }
    args.push("-smp");
    args.push(smp(&spec.cpu));
    args.push("-m");
    args.push(format!("{}M", spec.memory_mib));
    if let Some(backend) = memory_backend(launch) {
        args.push("-object");
        args.push(backend);
    }
    args.push("-rtc");
    args.push(if spec.guest.family == GuestFamily::Windows {
        "base=localtime"
    } else {
        "base=utc"
    });

    // The QMP control socket.
    args.push("-chardev");
    args.push(format!(
        "socket,id=qmp,path={},server=on,wait=off",
        escape(utf8(&launch.qmp_socket)?)
    ));
    monitor(&mut args, launch, "qmp");
    if let Some(keys) = &launch.keys_socket {
        args.push("-chardev");
        args.push(format!(
            "socket,id=keys,path={},server=on,wait=off",
            escape(utf8(keys)?)
        ));
        monitor(&mut args, launch, "keys");
    }

    storage(&mut args, launch)?;
    network(&mut args, launch)?;
    guest_agent(&mut args, launch)?;
    serial(&mut args, launch)?;
    display(&mut args, launch);
    sound(&mut args, launch);
    tpm(&mut args, launch)?;
    shared_folders(&mut args, launch)?;
    // Last of all, so every device before it keeps its PCI slot.
    balloon(&mut args, launch);
    Ok(args.0)
}

/// The memory balloon, from device layout 9, with free page reporting: the guest tells
/// QEMU which of its pages are free, and QEMU gives them back to the host. It never
/// takes memory from the guest. Windows guests get it only with virtio drivers (from
/// virtio-win, whose balloon driver reports), since without them it would be a device
/// Windows has no driver for.
fn balloon(args: &mut Args, launch: &Launch<'_>) {
    let spec = launch.spec;
    if launch.layout < 9 || !has_virtio_drivers(spec) {
        return;
    }
    args.json(
        "-device",
        &json!({"driver": "virtio-balloon-pci", "id": BALLOON,
                "free-page-reporting": true}),
    );
}

/// Whether the guest has virtio drivers: any guest but Windows, and Windows when one of
/// its disks or network adapters is virtio (set up with virtio-win).
fn has_virtio_drivers(spec: &VmSpec) -> bool {
    spec.guest.family != GuestFamily::Windows
        || spec
            .disks
            .iter()
            .any(|disk| matches!(disk.bus, DiskBus::VirtioScsi | DiskBus::VirtioBlk))
        || spec.nics.iter().any(|nic| nic.model == NicModel::VirtioNet)
}

/// A QMP monitor on chardev `chardev`: an object where QEMU has them, else `-mon`.
fn monitor(args: &mut Args, launch: &Launch<'_>, chardev: &str) {
    if launch.monitor_objects {
        args.push("-object");
        args.push(format!("monitor-qmp,id=mon_{chardev},chardev={chardev}"));
    } else {
        args.push("-mon");
        args.push(format!("chardev={chardev},mode=control"));
    }
}

/// The memory backend of VMs with shared folders.
const SHARED_MEMORY: &str = "shared_mem";

/// The id of the guest's memory, which saved states name it by: `shared_mem` with
/// shared folders (as before M8.5), else the machine's own default, so a VM suspended
/// without a backend resumes with one (and back).
fn memory_id(launch: &Launch<'_>) -> &'static str {
    if !launch.virtiofs_sockets.is_empty() {
        SHARED_MEMORY
    } else {
        match launch.spec.arch {
            Arch::X86_64 => "pc.ram",
            Arch::Aarch64 => "mach-virt.ram",
        }
    }
}

/// The guest's memory as an object, when it needs one: shared with virtiofsd (a
/// memfd), in huge pages (a hugetlb memfd, taken up front), or bound to a NUMA node.
fn memory_backend(launch: &Launch<'_>) -> Option<String> {
    let shared = !launch.virtiofs_sockets.is_empty();
    let pages = launch.hold.and_then(|hold| hold.huge_pages);
    let node = launch.hold.and_then(|hold| hold.node);
    if !shared && pages.is_none() && node.is_none() {
        return None;
    }
    let spec = launch.spec;
    let mut backend = if shared || pages.is_some() {
        "memory-backend-memfd".to_owned()
    } else {
        "memory-backend-ram".to_owned()
    };
    backend.push_str(&format!(
        ",id={},size={}M",
        memory_id(launch),
        spec.memory_mib
    ));
    if shared {
        // virtiofsd reads and writes the guest's buffers directly.
        backend.push_str(",share=on");
    }
    if let Some(pages) = pages {
        let size = if pages.size_kib >= 1024 * 1024 {
            "1G"
        } else {
            "2M"
        };
        let threads = spec.cpu.count.clamp(1, 16);
        backend.push_str(&format!(
            ",hugetlb=on,hugetlbsize={size},prealloc=on,prealloc-threads={threads}"
        ));
    }
    if let Some(node) = node {
        backend.push_str(&format!(",host-nodes={node},policy=bind"));
    }
    Some(backend)
}

/// The device and chardev id of the shared folder at `index`. Spec ids can't hold `_`.
pub fn shared_folder_id(index: usize) -> String {
    format!("fs_{index}")
}

/// A `vhost-user-fs` device per shared folder, connected to its virtiofsd. The guest
/// mounts it by the folder's name (the device's tag).
fn shared_folders(args: &mut Args, launch: &Launch<'_>) -> Result<(), CmdlineError> {
    let folders = &launch.spec.shared_folders;
    if folders.len() != launch.virtiofs_sockets.len() {
        return Err(CmdlineError::Internal(
            "a shared folder has no virtiofsd socket",
        ));
    }
    for (index, (folder, socket)) in folders.iter().zip(&launch.virtiofs_sockets).enumerate() {
        let id = shared_folder_id(index);
        args.push("-chardev");
        args.push(format!("socket,id={id},path={}", escape(utf8(socket)?)));
        // The name is checked to be letters, digits, '-' and '_' (spec::is_share_name),
        // so it needs no escaping, and can't add options.
        args.push("-device");
        args.push(format!(
            "vhost-user-fs-pci,id={id},chardev={id},tag={}",
            folder.name
        ));
    }
    if !folders.is_empty() {
        // The folder list, for the guest tools' boot service ([`crate::shares`]).
        args.push("-fw_cfg");
        args.push(format!(
            "name={},string={}",
            crate::shares::fw_cfg_name(),
            escape(&crate::shares::fw_cfg_list(folders))
        ));
    }
    Ok(())
}

/// QEMU's own NAT (slirp) for adapter `id`, with its port forwards. QEMU binds each
/// forward when it starts and exits with a clear message if a port is taken. passt,
/// through QEMU's own `-netdev passt` (QEMU 10.1 and later), may replace it later.
fn slirp(id: &str, forwards: &[spec::PortForward]) -> Result<String, CmdlineError> {
    let mut netdev = format!("user,id={id}");
    for forward in forwards {
        let std::net::IpAddr::V4(address) = forward.host_address else {
            return Err(CmdlineError::Unsupported(
                "port forwards listen on IPv4 host addresses only for now".into(),
            ));
        };
        let protocol = match forward.protocol {
            spec::Protocol::Tcp => "tcp",
            spec::Protocol::Udp => "udp",
        };
        netdev.push_str(&format!(
            ",hostfwd={protocol}:{address}:{}-:{}",
            forward.host_port, forward.guest_port
        ));
    }
    Ok(netdev)
}

/// The guest agent's port: a virtio-serial controller with one port, whose host end is a
/// socket vmcraft connects to when it needs the agent.
fn guest_agent(args: &mut Args, launch: &Launch<'_>) -> Result<(), CmdlineError> {
    args.push("-chardev");
    args.push(format!(
        "socket,id={AGENT_CHARDEV},path={},server=on,wait=off",
        escape(utf8(&launch.agent_socket)?)
    ));
    args.json(
        "-device",
        &json!({"driver": "virtio-serial-pci", "id": "agent_serial"}),
    );
    args.json(
        "-device",
        &json!({"driver": "virtserialport", "bus": "agent_serial.0", "nr": 1,
                "chardev": AGENT_CHARDEV, "name": AGENT_PORT, "id": "agent_port"}),
    );
    // The clipboard: QEMU's vdagent speaks the spice-vdagent protocol to the guest and
    // passes the clipboard to the console (the D-Bus display). Its pointer stays off:
    // the USB tablet points.
    if !clipboard_port(launch.spec) || !launch.vdagent {
        return Ok(());
    }
    args.push("-chardev");
    args.push(format!(
        "qemu-vdagent,id={CLIPBOARD_CHARDEV},clipboard=on,mouse=off"
    ));
    args.json(
        "-device",
        &json!({"driver": "virtserialport", "bus": "agent_serial.0", "nr": 2,
                "chardev": CLIPBOARD_CHARDEV, "name": CLIPBOARD_PORT,
                "id": "vdagent_port"}),
    );
    Ok(())
}

/// The serial port every PC has (COM1; the PL011 on Arm). Cloud images send their boot
/// loader and console there, and some don't boot without one.
fn serial(args: &mut Args, launch: &Launch<'_>) -> Result<(), CmdlineError> {
    args.push("-chardev");
    args.push(format!(
        "socket,id={SERIAL_CHARDEV},path={},server=on,wait=off",
        escape(utf8(&launch.serial_socket)?)
    ));
    args.push("-serial");
    args.push(format!("chardev:{SERIAL_CHARDEV}"));
    Ok(())
}

/// The sound card: an Intel HD Audio controller with an output codec, or one with a
/// microphone when the VM has it. QEMU plays it to the host's sound server itself, so
/// vmcraft links no audio library; the stream carries the VM's name, which is how it
/// shows in the system's mixer.
fn sound(args: &mut Args, launch: &Launch<'_>) {
    let spec = launch.spec;
    let mut audiodev = format!("{},id={AUDIODEV}", launch.audio.driver());
    if launch.audio != crate::host::Audio::None {
        let name = escape(&spec.name);
        audiodev.push_str(&format!(",out.stream-name={name}"));
        // A chosen device, by the sound server's name for it (checked to need no
        // escaping); without, the system's default.
        if let Some(device) = spec
            .sound_output
            .as_deref()
            .filter(|d| spec::is_sound_device(d))
        {
            audiodev.push_str(&format!(",out.name={device}"));
        }
        if spec.microphone {
            audiodev.push_str(&format!(",in.stream-name={name}"));
            if let Some(device) = spec
                .sound_input
                .as_deref()
                .filter(|d| spec::is_sound_device(d))
            {
                audiodev.push_str(&format!(",in.name={device}"));
            }
        }
    }
    args.push("-audiodev");
    args.push(audiodev);
    let controller = match spec.arch {
        Arch::X86_64 => "ich9-intel-hda",
        Arch::Aarch64 => "intel-hda",
    };
    args.json(
        "-device",
        &json!({"driver": controller, "id": SOUND_CONTROLLER}),
    );
    let codec = if spec.microphone {
        "hda-micro"
    } else {
        "hda-output"
    };
    args.json(
        "-device",
        &json!({"driver": codec, "bus": format!("{SOUND_CONTROLLER}.0"),
                "audiodev": AUDIODEV, "id": "sound_codec"}),
    );
}

/// The USB controller: xHCI, or for USB 2 an EHCI controller with three UHCI
/// companions for USB 1.1 devices (keyboards and tablets among them), one bus either
/// way.
fn usb_controller(args: &mut Args, spec: &VmSpec) {
    match spec.usb_version {
        spec::UsbVersion::Usb3 => args.json(
            "-device",
            &json!({"driver": "qemu-xhci", "id": USB_CONTROLLER}),
        ),
        spec::UsbVersion::Usb2 => {
            args.json(
                "-device",
                &json!({"driver": "ich9-usb-ehci1", "id": USB_CONTROLLER}),
            );
            for (n, first) in [(1, 0), (2, 2), (3, 4)] {
                args.json(
                    "-device",
                    &json!({"driver": format!("ich9-usb-uhci{n}"),
                            "id": format!("{USB_CONTROLLER}_uhci{n}"),
                            "masterbus": format!("{USB_CONTROLLER}.0"),
                            "firstport": first}),
                );
            }
        }
    }
}

/// Whether the VM's display device can have several heads: virtio-gpu (virtio-vga for
/// Linux and BSD guests, virtio-gpu-pci on Arm). The standard VGA has one.
pub fn multihead(spec: &VmSpec) -> bool {
    matches!(
        (spec.arch, &spec.guest.family),
        (Arch::Aarch64, _) | (Arch::X86_64, GuestFamily::Linux | GuestFamily::Bsd)
    )
}

/// Whether the guest can have 3D graphics: Linux guests, whose Mesa has virtio-gpu's
/// OpenGL driver (virgl). Windows has no such driver.
pub fn can_have_3d(spec: &VmSpec) -> bool {
    spec.guest.family == GuestFamily::Linux
}

/// Whether the VM is set to have 3D graphics.
pub fn uses_3d(spec: &VmSpec) -> bool {
    spec.graphics_3d && can_have_3d(spec)
}

/// The displays (heads) the VM gets: what the spec asks where the device can have
/// several, else one. One with 3D graphics: the console then reads QEMU's VNC server,
/// which shows the first only.
pub fn display_heads(spec: &VmSpec) -> u8 {
    if multihead(spec) && !uses_3d(spec) {
        spec.displays.clamp(1, spec::MAX_DISPLAYS)
    } else {
        1
    }
}

/// The display device and pointing devices. virtio-vga (VGA-compatible, so firmware
/// and installers show too) for Linux and BSD guests; the standard VGA for Windows and
/// others until the user chooses virtio-gpu once the drivers are in
/// ([`VmSpec::virtio_gpu`], M4.7), when they get virtio-vga too (with one head: the
/// Windows driver shows one display); virtio-gpu on Arm, which has no VGA. A
/// USB tablet gives absolute pointing, so the guest's pointer follows the host's; Arm
/// gets a USB keyboard too, having no PS/2.
///
/// With 3D graphics it is the virtio display's GL twin (virtio-vga-gl), whose guest
/// driver sends OpenGL to the host's GPU.
///
/// A VM with several displays gets them as virtio-gpu heads (`max_outputs`), each a
/// console of QEMU's display, and a tablet for each head past the first bound to it
/// (`display`, `head`): QEMU sends a head's pointer positions to its own tablet, so the
/// guest can tell where on which display the pointer is. The first head's positions go
/// to the unbound tablet, as with one display.
fn display(args: &mut Args, launch: &Launch<'_>) {
    let spec = launch.spec;
    let device = match (spec.arch, &spec.guest.family) {
        (Arch::Aarch64, _) if launch.render_node.is_some() => "virtio-gpu-gl-pci",
        (Arch::X86_64, _) if launch.render_node.is_some() => "virtio-vga-gl",
        (Arch::Aarch64, _) => "virtio-gpu-pci",
        (Arch::X86_64, GuestFamily::Linux | GuestFamily::Bsd) => "virtio-vga",
        (Arch::X86_64, _) if spec.virtio_gpu => "virtio-vga",
        (Arch::X86_64, _) => "VGA",
    };
    let heads = display_heads(spec);
    let gpu = if heads > 1 {
        json!({"driver": device, "id": DISPLAY_DEVICE, "max_outputs": heads})
    } else {
        json!({"driver": device, "id": DISPLAY_DEVICE})
    };
    args.json("-device", &gpu);
    usb_controller(args, spec);
    let bus = format!("{USB_CONTROLLER}.0");
    args.json(
        "-device",
        &json!({"driver": "usb-tablet", "id": "usb_tablet", "bus": bus}),
    );
    for head in 1..heads {
        args.json(
            "-device",
            &json!({"driver": "usb-tablet", "id": format!("usb_tablet_{head}"), "bus": bus,
                    "display": DISPLAY_DEVICE, "head": head}),
        );
    }
    if spec.arch == Arch::Aarch64 {
        args.json(
            "-device",
            &json!({"driver": "usb-kbd", "id": "usb_keyboard", "bus": bus}),
        );
    }
}

#[derive(Default)]
struct Args(Vec<OsString>);

impl Args {
    fn push(&mut self, arg: impl Into<OsString>) {
        self.0.push(arg.into());
    }

    fn json(&mut self, flag: &str, value: &Value) {
        self.push(flag);
        self.push(value.to_string());
    }
}

/// Doubles commas, QEMU's escape for a literal comma in a `key=value,...` option.
pub fn escape(value: &str) -> String {
    value.replace(',', ",,")
}

fn utf8(path: &Path) -> Result<&str, CmdlineError> {
    path.to_str()
        .ok_or_else(|| CmdlineError::NonUtf8Path(path.to_path_buf()))
}

fn machine(args: &mut Args, launch: &Launch<'_>) -> Result<(), CmdlineError> {
    let spec = launch.spec;
    let mut machine = format!("{},accel=", machine_type(spec));
    machine.push_str(match launch.accel {
        Accel::Kvm => "kvm",
        Accel::Tcg => "tcg",
    });
    if memory_backend(launch).is_some() {
        machine.push_str(",memory-backend=");
        machine.push_str(memory_id(launch));
    }
    let mut secure_flash = false;
    if let SpecFirmware::Uefi { .. } = spec.firmware {
        let firmware = launch
            .firmware
            .ok_or(CmdlineError::Internal("no firmware chosen"))?;
        let vars = launch
            .uefi_vars
            .as_deref()
            .ok_or(CmdlineError::Internal("no UEFI variables file"))?;
        args.json(
            "-blockdev",
            &json!({"driver": "file", "node-name": "fw-code-file",
                    "filename": utf8(&firmware.code)?, "read-only": true}),
        );
        args.json(
            "-blockdev",
            &json!({"driver": "raw", "node-name": "fw-code", "file": "fw-code-file", "read-only": true}),
        );
        args.json(
            "-blockdev",
            &json!({"driver": "file", "node-name": "fw-vars-file", "filename": utf8(vars)?}),
        );
        args.json(
            "-blockdev",
            &json!({"driver": "raw", "node-name": "fw-vars", "file": "fw-vars-file"}),
        );
        machine.push_str(",pflash0=fw-code,pflash1=fw-vars");
        if firmware.requires_smm() {
            machine.push_str(",smm=on");
            secure_flash = true;
        }
    }
    args.push("-machine");
    args.push(machine);
    if secure_flash {
        args.push("-global");
        args.push("driver=cfi.pflash01,property=secure,value=on");
    }
    Ok(())
}

/// The QEMU machine type with the spec's pinned version, such as `pc-q35-8.2`.
pub fn machine_type(spec: &VmSpec) -> String {
    match spec.arch {
        Arch::X86_64 => format!("pc-q35-{}", spec.machine.version),
        Arch::Aarch64 => format!("virt-{}", spec.machine.version),
    }
}

fn cpu(args: &mut Args, launch: &Launch<'_>) {
    let spec = launch.spec;
    let mut model = match (spec.cpu.model.as_str(), launch.accel) {
        // The host CPU can only be passed through with KVM; emulation offers everything
        // it can instead.
        ("host", Accel::Tcg) => "max".to_owned(),
        (other, _) => qemu_cpu_model(other).to_owned(),
    };
    // Hyper-V enlightenments: Windows runs noticeably faster with them, and they are
    // only meaningful with KVM. Enlightened VMCS needs Intel's VMX in the guest.
    if spec.guest.family == GuestFamily::Windows && launch.accel == Accel::Kvm {
        let evmcs = spec.arch == Arch::X86_64
            && spec.cpu.nested == Some(true)
            && launch.host_virtualization == Some("VT-x");
        model.push_str(&hyperv_flags(launch.hyperv, evmcs));
    }
    if spec.arch == Arch::X86_64 {
        match (spec.cpu.nested, launch.host_virtualization) {
            (Some(true), Some("AMD-V")) => model.push_str(",svm=on"),
            (Some(true), _) => model.push_str(",vmx=on"),
            (Some(false), _) => model.push_str(",vmx=off,svm=off"),
            (None, _) => {}
        }
    }
    match spec.cpu.perf_counters {
        Some(true) => model.push_str(",pmu=on"),
        Some(false) => model.push_str(",pmu=off"),
        None => {}
    }
    args.push("-cpu");
    args.push(model);
}

/// `-smp`: the number of CPUs and how they sit on sockets: as the spec says, else all
/// on one socket.
pub fn smp(cpu: &spec::Cpu) -> String {
    match cpu.cores_per_socket {
        Some(cores) if cores > 0 && cpu.count.is_multiple_of(cores) => format!(
            "{},sockets={},cores={cores},threads=1",
            cpu.count,
            cpu.count / cores
        ),
        // One socket of single-thread cores, written out rather than left to QEMU's
        // default (the same since QEMU 6.2), so the guest sees the same layout on every
        // QEMU and host. Threads stay 1: the host schedules each virtual CPU on any of
        // its own, so pairing them as hyper-threads would mislead the guest's scheduler.
        _ => format!("{0},sockets=1,cores={0},threads=1", cpu.count),
    }
}

/// The spec names movable baselines by their x86-64 psABI level, which QEMU before 9.x
/// doesn't know; each maps to the oldest QEMU model with that level's features.
pub fn qemu_cpu_model(model: &str) -> &str {
    match model {
        "x86-64-v2" => "Nehalem",
        "x86-64-v3" => "Haswell-noTSX",
        "x86-64-v4" => "Skylake-Server-noTSX-IBRS",
        other => other,
    }
}

fn storage(args: &mut Args, launch: &Launch<'_>) -> Result<(), CmdlineError> {
    let spec = launch.spec;
    let arm = spec.arch == Arch::Aarch64;
    // On Arm the CD/DVD drives, the tools drive among them, are SCSI; so is the tools
    // drive of Linux and BSD guests.
    let needs_scsi = spec.disks.iter().any(|d| d.bus == DiskBus::VirtioScsi) || tools_on_scsi(spec);
    if needs_scsi {
        let controller = if scsi_iothread(launch.qemu_version) {
            let iothread = iothread_id("scsi0");
            args.json("-object", &json!({"qom-type": "iothread", "id": iothread}));
            json!({"driver": "virtio-scsi-pci", "id": "scsi0", "iothread": iothread})
        } else {
            json!({"driver": "virtio-scsi-pci", "id": "scsi0"})
        };
        args.json("-device", &controller);
    }
    // Controllers kept for VMs imported from other VM software (M7.5b).
    for (bus, driver, id) in [
        (DiskBus::Pvscsi, "pvscsi", "pvscsi0"),
        (DiskBus::LsiSas, "mptsas1068", "sas0"),
    ] {
        if spec.disks.iter().any(|d| d.bus == bus) {
            args.json("-device", &json!({"driver": driver, "id": id}));
        }
    }
    let mut sata_port = 0_usize;
    let mut next_sata = |what: &str| {
        if arm {
            return Err(CmdlineError::Unsupported(format!(
                "aarch64 VMs have no SATA controller for {what}"
            )));
        }
        let port = sata_port;
        sata_port += 1;
        if port >= SATA_PORTS {
            return Err(CmdlineError::Unsupported(format!(
                "more than {SATA_PORTS} SATA disks and CD/DVD drives"
            )));
        }
        Ok(format!("ide.{port}"))
    };

    if spec.disks.iter().any(|disk| disk.encrypted) {
        let file = launch
            .disk_key
            .as_deref()
            .ok_or(CmdlineError::Internal("no key for the encrypted disks"))?;
        args.json(
            "-object",
            &json!({"qom-type": "secret", "id": crate::encryption::SECRET_ID,
                    "file": utf8(file)?}),
        );
    }
    for (index, disk) in spec.disks.iter().enumerate() {
        let chain = launch
            .disk_chains
            .get(index)
            .filter(|chain| !chain.is_empty())
            .ok_or(CmdlineError::Internal("missing disk file"))?;
        let ssd = launch.disk_ssd.get(index).copied().unwrap_or(false);
        let io = launch.disk_io.get(index).copied().unwrap_or_default();
        let node = disk_node(index);
        let discard = if disk.discard { "unmap" } else { "ignore" };
        // From the base up, so each layer's backing node already exists. Every layer
        // under the VM's own image is read-only, and the base has no backing at all.
        let mut below = Value::Null;
        for (layer, file) in chain.iter().enumerate().rev() {
            let name = if layer == 0 {
                node.clone()
            } else {
                format!("{node}b{layer}")
            };
            let file_node = format!("{name}f");
            let mut file_options =
                json!({"driver": "file", "node-name": file_node, "filename": utf8(file)?});
            io.apply(&mut file_options);
            let mut format = json!({"driver": "qcow2", "node-name": name, "file": file_node,
                                    "backing": below});
            for options in [&mut file_options, &mut format] {
                if let Some(object) = options.as_object_mut() {
                    if layer == 0 {
                        object.insert("discard".into(), json!(discard));
                    } else {
                        object.insert("read-only".into(), json!(true));
                    }
                }
            }
            if layer == 0
                && let Some(object) = format.as_object_mut()
            {
                object.insert("l2-cache-size".into(), json!(L2_CACHE_BYTES));
                if disk.discard {
                    object.insert("detect-zeroes".into(), json!("unmap"));
                }
            }
            if disk.encrypted
                && let Some(object) = format.as_object_mut()
            {
                object.insert(
                    "encrypt".into(),
                    json!({"format": "luks", "key-secret": crate::encryption::SECRET_ID}),
                );
            }
            args.json("-blockdev", &file_options);
            args.json("-blockdev", &format);
            below = json!(name);
        }
        // A limited disk's device reads and writes through a throttle filter above its
        // image, in a group of its own. Snapshots still put their overlays under the
        // filter, on the image's node.
        let drive = match disk.limits {
            Some(limits) => {
                let group = format!("{node}tg");
                let mut caps = serde_json::Map::new();
                if let Some(iops) = limits.iops {
                    caps.insert("iops-total".into(), json!(iops));
                }
                if let Some(mib) = limits.mib_per_sec {
                    caps.insert(
                        "bps-total".into(),
                        json!(u64::from(mib).saturating_mul(1024 * 1024)),
                    );
                }
                args.json(
                    "-object",
                    &json!({"qom-type": "throttle-group", "id": group, "limits": caps}),
                );
                let filter = format!("{node}t");
                args.json(
                    "-blockdev",
                    &json!({"driver": "throttle", "node-name": filter,
                            "throttle-group": group, "file": node}),
                );
                filter
            }
            None => node.clone(),
        };
        let node = node.as_str();
        let drive = drive.as_str();
        let id = disk.id.as_str();

        let mut device = match disk.bus {
            DiskBus::VirtioScsi => {
                json!({"driver": "scsi-hd", "bus": "scsi0.0", "drive": drive, "id": id})
            }
            DiskBus::VirtioBlk => {
                let iothread = iothread_id(node);
                args.json("-object", &json!({"qom-type": "iothread", "id": iothread}));
                json!({"driver": "virtio-blk-pci", "drive": drive, "id": id, "iothread": iothread})
            }
            DiskBus::Nvme => json!({"driver": "nvme", "drive": drive, "id": id, "serial": id}),
            DiskBus::Sata => json!({"driver": "ide-hd", "bus": next_sata(&disk.id)?,
                                    "drive": drive, "id": id}),
            DiskBus::Pvscsi => {
                json!({"driver": "scsi-hd", "bus": "pvscsi0.0", "drive": drive, "id": id})
            }
            DiskBus::LsiSas => {
                json!({"driver": "scsi-hd", "bus": "sas0.0", "drive": drive, "id": id})
            }
        };
        if let Some(object) = device.as_object_mut() {
            // scsi-hd and ide-hd report a non-rotating disk with rotation_rate=1. NVMe
            // is solid-state by nature, and virtio-blk can't say.
            if ssd
                && matches!(
                    disk.bus,
                    DiskBus::VirtioScsi | DiskBus::Sata | DiskBus::Pvscsi | DiskBus::LsiSas
                )
            {
                object.insert("rotation_rate".into(), json!(1));
            }
            if let Some(order) = disk.boot_order {
                object.insert("bootindex".into(), json!(order));
            }
        }
        args.json("-device", &device);
    }

    for cdrom in &spec.cdroms {
        let node = cdrom.id.as_str();
        let mut device = if arm {
            json!({"driver": "scsi-cd", "bus": "scsi0.0", "id": node})
        } else {
            json!({"driver": "ide-cd", "bus": next_sata(&cdrom.id)?, "id": node})
        };
        if let Some(image) = cdrom.image.as_ref().filter(|_| cdrom.connect_at_power_on) {
            let file_node = format!("{node}-file");
            // One of this host's drives: QEMU's host_cdrom follows its disc changes.
            let protocol = if cdrom.is_host_drive() {
                "host_cdrom"
            } else {
                "file"
            };
            args.json(
                "-blockdev",
                &json!({"driver": protocol, "node-name": file_node, "filename": image,
                        "read-only": true}),
            );
            args.json(
                "-blockdev",
                &json!({"driver": "raw", "node-name": node, "file": file_node, "read-only": true}),
            );
            if let Some(object) = device.as_object_mut() {
                object.insert("drive".into(), json!(node));
            }
        }
        if let (Some(order), Some(object)) = (cdrom.boot_order, device.as_object_mut()) {
            object.insert("bootindex".into(), json!(order));
        }
        args.json("-device", &device);
    }

    // The tools drive, empty, after the spec's own drives.
    if let Ok(bus) = tools_drive(spec) {
        let driver = if tools_on_scsi(spec) {
            "scsi-cd"
        } else {
            "ide-cd"
        };
        args.json(
            "-device",
            &json!({"driver": driver, "bus": bus, "id": TOOLS_DRIVE}),
        );
    }

    if let Some(answers) = &launch.answer_disk {
        let bus = answer_drive(spec).map_err(CmdlineError::Unsupported)?;
        args.json(
            "-blockdev",
            &json!({"driver": "file", "node-name": "answer_file", "filename": utf8(answers)?,
                    "read-only": true}),
        );
        args.json(
            "-blockdev",
            &json!({"driver": "raw", "node-name": "answer_ro", "file": "answer_file",
                    "read-only": true}),
        );
        args.json(
            "-device",
            &json!({"driver": "ide-cd", "bus": bus, "drive": "answer_ro", "id": ANSWER_DRIVE}),
        );
    }

    if let Some(seed) = &launch.seed {
        // `_` is never in a spec's device ids, so these names can't clash with them.
        args.json(
            "-blockdev",
            &json!({"driver": "file", "node-name": "seed_file", "filename": utf8(seed)?,
                    "read-only": true}),
        );
        args.json(
            "-blockdev",
            &json!({"driver": "raw", "node-name": "seed_ro", "file": "seed_file",
                    "read-only": true}),
        );
        args.json(
            "-device",
            &json!({"driver": "virtio-blk-pci", "drive": "seed_ro", "id": "seed_disk"}),
        );
    }
    Ok(())
}

/// A private network's adapter: a client of the network's switch, reconnecting every
/// second if the switch restarts.
fn stream(id: &str, launch: &Launch<'_>, network: &str) -> Result<String, CmdlineError> {
    let socket = launch.switch_dir.join(format!("{network}.sock"));
    // QEMU 9.2 renamed `reconnect` (seconds) to `reconnect-ms`.
    let reconnect = match launch.qemu_version {
        Some(version) if version >= (9, 2) => "reconnect-ms=1000",
        _ => "reconnect=1",
    };
    Ok(format!(
        "stream,id={id},server=off,addr.type=unix,addr.path={},{reconnect}",
        escape(utf8(&socket)?)
    ))
}

fn network(args: &mut Args, launch: &Launch<'_>) -> Result<(), CmdlineError> {
    let spec = launch.spec;
    for (index, nic) in spec.nics.iter().enumerate() {
        let id = nic.id.as_str();
        if let Some(address) = launch.functions.get(id) {
            // The host card's own function, with the adapter's MAC address set on it by
            // the helper: no network backend, and the guest uses the card's driver.
            args.json(
                "-device",
                &json!({"driver": "vfio-pci", "host": address, "id": id}),
            );
            continue;
        }
        let driver = match nic.model {
            NicModel::VirtioNet => "virtio-net-pci",
            NicModel::E1000e => "e1000e",
            NicModel::E1000 => "e1000",
            NicModel::Vmxnet3 => "vmxnet3",
        };
        let mut device = json!({"driver": driver, "id": id, "mac": nic.mac.to_string()});
        match &nic.network {
            NetworkAttachment::Nat { forwards } => {
                args.push("-netdev");
                args.push(slirp(id, forwards)?);
                if let Some(object) = device.as_object_mut() {
                    object.insert("netdev".into(), json!(id));
                }
            }
            NetworkAttachment::Disconnected {} => {
                // An adapter with no network behind it, like an unplugged cable. Each
                // gets its own hub, so two disconnected adapters can't reach each other.
                args.push("-netdev");
                args.push(format!("hubport,id={id},hubid={index}"));
                if let Some(object) = device.as_object_mut() {
                    object.insert("netdev".into(), json!(id));
                }
            }
            NetworkAttachment::Bridged { .. } => {
                // The adapter's macvtap, opened by the network helper and inherited.
                let fd = launch.adapter_fds.get(id).ok_or_else(|| {
                    CmdlineError::Unsupported(format!(
                        "the bridged adapter {id} has no connection to the host's network"
                    ))
                })?;
                args.push("-netdev");
                args.push(format!("tap,id={id},fd={fd}{}", tap_speed(launch)));
                if let Some(object) = device.as_object_mut() {
                    object.insert("netdev".into(), json!(id));
                }
            }
            NetworkAttachment::HostOnly { .. } | NetworkAttachment::NatNetwork { .. } => {
                // The adapter's own tap, made by the network helper on the network's
                // bridge before QEMU starts (`crate::bridges`).
                args.push("-netdev");
                args.push(format!(
                    "tap,id={id},ifname={},script=no,downscript=no{}",
                    net::interfaces::adapter_tap(&spec.id, id),
                    tap_speed(launch)
                ));
                if let Some(object) = device.as_object_mut() {
                    object.insert("netdev".into(), json!(id));
                }
            }
            NetworkAttachment::Private { network } => {
                args.push("-netdev");
                args.push(stream(id, launch, network)?);
                if let Some(object) = device.as_object_mut() {
                    object.insert("netdev".into(), json!(id));
                }
            }
        }
        args.json("-device", &device);
    }
    Ok(())
}

/// What a tap or macvtap backend adds for speed: vhost-net, where this user can open
/// it, so the kernel moves the packets instead of QEMU.
fn tap_speed(launch: &Launch<'_>) -> &'static str {
    if launch.vhost_net { ",vhost=on" } else { "" }
}

fn tpm(args: &mut Args, launch: &Launch<'_>) -> Result<(), CmdlineError> {
    if !launch.spec.tpm {
        return Ok(());
    }
    let socket = launch
        .tpm_socket
        .as_deref()
        .ok_or(CmdlineError::Internal("no TPM socket"))?;
    args.push("-chardev");
    args.push(format!("socket,id=tpm0-chr,path={}", escape(utf8(socket)?)));
    args.push("-tpmdev");
    args.push("emulator,id=tpm0,chardev=tpm0-chr");
    let driver = match launch.spec.arch {
        Arch::X86_64 => "tpm-crb",
        Arch::Aarch64 => "tpm-tis-device",
    };
    args.json("-device", &json!({"driver": driver, "tpmdev": "tpm0"}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = include_str!("../../spec/tests/data/v1-windows-11.json");

    fn spec_with(change: impl FnOnce(&mut Value)) -> VmSpec {
        let mut value: Value = serde_json::from_str(SPEC).unwrap();
        change(&mut value);
        VmSpec::from_json(&value.to_string()).unwrap()
    }

    fn firmware(smm: bool) -> Firmware {
        Firmware {
            name: "test.json".into(),
            description: String::new(),
            arch: Arch::X86_64,
            machines: vec!["pc-q35-*".into()],
            code: "/fw/CODE.fd".into(),
            vars_template: "/fw/VARS.fd".into(),
            features: if smm {
                vec!["requires-smm".into(), "secure-boot".into()]
            } else {
                vec![]
            },
        }
    }

    /// An encrypted disk's qcow2 node takes the key secret, whose object reads the key
    /// file; without a key file the VM doesn't start.
    #[test]
    fn encrypted_disks_take_the_key_from_a_file() {
        let spec = spec_with(|v| v["disks"][0]["encrypted"] = json!(true));
        let firmware = firmware(false);
        assert!(qemu_args(&launch_for(&spec, &firmware)).is_err());
        let mut launch = launch_for(&spec, &firmware);
        launch.disk_key = Some(PathBuf::from("/run/vm/disk-key"));
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let objects = json_values(&args, "-object");
        assert!(objects.iter().any(|o| o["qom-type"] == "secret"
            && o["id"] == "disk-key"
            && o["file"] == "/run/vm/disk-key"
            && o.get("format").is_none()));
        let blockdevs = json_values(&args, "-blockdev");
        let qcow2 = blockdevs.iter().find(|b| b["driver"] == "qcow2").unwrap();
        assert_eq!(
            qcow2["encrypt"],
            json!({"format": "luks", "key-secret": "disk-key"})
        );
        // Plain disks have neither.
        let plain = spec_with(|_| {});
        let args = args_for(&plain, &firmware, Accel::Kvm).unwrap();
        assert!(
            !json_values(&args, "-object")
                .iter()
                .any(|o| o["qom-type"] == "secret")
        );
    }

    fn args_for(
        spec: &VmSpec,
        firmware: &Firmware,
        accel: Accel,
    ) -> Result<Vec<String>, CmdlineError> {
        let mut launch = launch_for(spec, firmware);
        launch.accel = accel;
        qemu_args(&launch).map(|a| a.into_iter().map(|s| s.into_string().unwrap()).collect())
    }

    /// The launch `args_for` uses, with KVM, for tests that change more of it.
    fn launch_for<'a>(spec: &'a VmSpec, firmware: &'a Firmware) -> Launch<'a> {
        Launch {
            spec,
            disk_chains: spec
                .disks
                .iter()
                .map(|d| vec![PathBuf::from(format!("/vms/My, VM.vmcraft/{}", d.file))])
                .collect(),
            disk_ssd: vec![true; spec.disks.len()],
            disk_io: vec![DiskIo { io_uring: true }; spec.disks.len()],
            firmware: Some(firmware),
            uefi_vars: Some("/vms/My, VM.vmcraft/nvram/uefi-vars.fd".into()),
            tpm_socket: Some("/run/vm,1/swtpm.sock".into()),
            qmp_socket: "/run/vm,1/qmp.sock".into(),
            agent_socket: "/run/vm,1/agent.sock".into(),
            serial_socket: "/run/vm,1/serial.sock".into(),
            vnc_socket: "/run/vm,1/vnc.sock".into(),
            seed: None,
            answer_disk: None,
            keys_socket: None,
            adapter_fds: std::collections::BTreeMap::new(),
            functions: std::collections::BTreeMap::new(),
            switch_dir: "/run/vm,1/networks".into(),
            qemu_version: Some((8, 2)),
            dbus_display: true,
            render_node: None,
            vdagent: true,
            monitor_objects: false,
            vhost_net: false,
            layout: DEVICE_LAYOUT,
            audio: crate::host::Audio::PipeWire,
            accel: Accel::Kvm,
            host_virtualization: Some("VT-x"),
            sandbox: true,
            incoming: false,
            paused: false,
            hold: None,
            hyperv: HYPERV_SET,
            boot_menu_wait: None,
            virtiofs_sockets: Vec::new(),
            disk_key: None,
        }
    }

    /// The value after each occurrence of `flag`.
    fn values<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].as_str())
            .collect()
    }

    fn json_values(args: &[String], flag: &str) -> Vec<Value> {
        values(args, flag)
            .into_iter()
            .map(|v| serde_json::from_str(v).unwrap())
            .collect()
    }

    #[test]
    fn huge_pages_and_a_numa_node_give_the_memory_a_backend_under_its_usual_name() {
        let spec = spec_with(|_| {});
        let fw = firmware(true);
        let strings = |launch: &Launch<'_>| -> Vec<String> {
            qemu_args(launch)
                .unwrap()
                .into_iter()
                .map(|s| s.into_string().unwrap())
                .collect()
        };
        let mut hold = crate::isolation::Hold {
            vm: spec.id,
            name: spec.name.clone(),
            cores: Vec::new(),
            emulator: None,
            node: None,
            huge_pages: Some(crate::isolation::Pages {
                size_kib: 2048,
                count: 4096,
                node: None,
            }),
            cache_share: false,
        };
        let mut launch = launch_for(&spec, &fw);
        launch.hold = Some(&hold);
        let args = strings(&launch);
        assert_eq!(
            values(&args, "-object")[0],
            "memory-backend-memfd,id=pc.ram,size=8192M,hugetlb=on,hugetlbsize=2M,prealloc=on,prealloc-threads=4"
        );
        assert!(values(&args, "-machine")[0].contains(",memory-backend=pc.ram"));
        assert_eq!(values(&args, "-m"), ["8192M"]);

        // Bound to a node, in 1 GiB pages, with shared folders: shared and bound.
        hold.node = Some(1);
        hold.huge_pages = Some(crate::isolation::Pages {
            size_kib: 1024 * 1024,
            count: 8,
            node: Some(1),
        });
        let shared = spec_with(|v| {
            v["shared_folders"] = json!([{"name": "projects", "host_path": "/home/me/projects"}]);
        });
        let mut launch = launch_for(&shared, &fw);
        launch.hold = Some(&hold);
        launch.virtiofs_sockets = vec!["/run/vm/virtiofs-0.sock".into()];
        let args = strings(&launch);
        assert_eq!(
            values(&args, "-object")[0],
            "memory-backend-memfd,id=shared_mem,size=8192M,share=on,hugetlb=on,hugetlbsize=1G,prealloc=on,prealloc-threads=4,host-nodes=1,policy=bind"
        );

        // A node without huge pages: ordinary memory, bound.
        hold.huge_pages = None;
        let mut launch = launch_for(&spec, &fw);
        launch.hold = Some(&hold);
        let args = strings(&launch);
        assert_eq!(
            values(&args, "-object")[0],
            "memory-backend-ram,id=pc.ram,size=8192M,host-nodes=1,policy=bind"
        );
    }

    #[test]
    fn shared_folders_get_shared_memory_and_a_device_each() {
        let spec = spec_with(|v| {
            v["shared_folders"] = json!([
                {"name": "projects", "host_path": "/home/me/projects"},
                {"name": "media", "host_path": "/srv/media", "read_only": true},
            ]);
        });
        let fw = firmware(true);
        let mut launch = launch_for(&spec, &fw);
        launch.virtiofs_sockets = vec![
            "/run/vm,1/virtiofs-0.sock".into(),
            "/run/vm,1/virtiofs-1.sock".into(),
        ];
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        assert_eq!(
            values(&args, "-object")[0],
            "memory-backend-memfd,id=shared_mem,size=8192M,share=on"
        );
        assert!(values(&args, "-machine")[0].contains(",memory-backend=shared_mem"));
        let chardevs = values(&args, "-chardev");
        assert!(chardevs.contains(&"socket,id=fs_0,path=/run/vm,,1/virtiofs-0.sock"));
        assert!(chardevs.contains(&"socket,id=fs_1,path=/run/vm,,1/virtiofs-1.sock"));
        let devices = values(&args, "-device");
        assert!(devices.contains(&"vhost-user-fs-pci,id=fs_0,chardev=fs_0,tag=projects"));
        assert!(devices.contains(&"vhost-user-fs-pci,id=fs_1,chardev=fs_1,tag=media"));
        assert_eq!(
            values(&args, "-fw_cfg"),
            ["name=opt/vmcraft/shares,string=projects rw\nmedia ro\n"]
        );

        // Without shared folders, ordinary memory.
        let plain = args_for(&spec_with(|_| {}), &fw, Accel::Kvm).unwrap();
        assert!(
            !values(&plain, "-object")
                .iter()
                .any(|o| o.contains("memory-backend"))
        );
        assert!(!values(&plain, "-machine")[0].contains("memory-backend"));
    }

    #[test]
    fn a_shared_folder_without_its_virtiofsd_is_refused() {
        let spec = spec_with(|v| {
            v["shared_folders"] = json!([{"name": "projects", "host_path": "/home/me/p"}]);
        });
        let fw = firmware(true);
        assert!(matches!(
            qemu_args(&launch_for(&spec, &fw)),
            Err(CmdlineError::Internal(_))
        ));
    }

    #[test]
    fn every_vm_has_an_empty_tools_drive_after_its_own() {
        let tools = |spec: &VmSpec| {
            let args = args_for(spec, &firmware(true), Accel::Kvm).unwrap();
            json_values(&args, "-device")
                .into_iter()
                .find(|d| d["id"] == TOOLS_DRIVE)
        };
        // One CD/DVD drive on ide.0: the tools drive is on ide.1, with no media.
        let spec = spec_with(|_| {});
        assert_eq!(
            tools(&spec),
            Some(json!({"driver": "ide-cd", "bus": "ide.1", "id": TOOLS_DRIVE}))
        );
        assert_eq!(tools_drive(&spec), Ok("ide.1".into()));
        // SATA disks take ports too.
        let spec = spec_with(|v| {
            v["disks"][0]["bus"] = json!("sata");
            v["cdroms"] = json!([{"id": "cd0"}, {"id": "cd1"}]);
        });
        assert_eq!(tools(&spec).unwrap()["bus"], "ide.3");
        // Every port taken: no tools drive, and why.
        let spec = spec_with(|v| {
            v["disks"] = json!([
                {"id": "disk0", "file": "disks/disk0.qcow2", "bus": "sata"},
                {"id": "disk1", "file": "disks/disk1.qcow2", "bus": "sata"}
            ]);
            v["cdroms"] = json!([{"id": "cd0"}, {"id": "cd1"}, {"id": "cd2"}, {"id": "cd3"}]);
        });
        assert_eq!(tools(&spec), None);
        assert!(tools_drive(&spec).unwrap_err().contains("SATA ports"));

        // Linux and BSD guests: on the SCSI controller, which they always get, even
        // with every SATA port taken.
        for family in ["linux", "bsd"] {
            let spec = spec_with(|v| {
                v["guest"]["family"] = json!(family);
                v["disks"] = json!([
                    {"id": "disk0", "file": "disks/disk0.qcow2", "bus": "sata"},
                    {"id": "disk1", "file": "disks/disk1.qcow2", "bus": "sata"}
                ]);
                v["cdroms"] = json!([{"id": "cd0"}, {"id": "cd1"}, {"id": "cd2"},
                                     {"id": "cd3"}]);
            });
            assert_eq!(
                tools(&spec),
                Some(json!({"driver": "scsi-cd", "bus": "scsi0.0", "id": TOOLS_DRIVE}))
            );
            let args = args_for(&spec, &firmware(true), Accel::Kvm).unwrap();
            assert!(
                json_values(&args, "-device")
                    .iter()
                    .any(|d| d["driver"] == "virtio-scsi-pci")
            );
        }
    }

    #[test]
    fn usb_2_and_chosen_sound_devices() {
        let spec = spec_with(|v| {
            v["usb_version"] = json!("usb2");
            v["microphone"] = json!(true);
            v["sound_output"] = json!("alsa_output.pci-0000_00_1f.3.analog-stereo");
            v["sound_input"] = json!("alsa_input.usb-Headset-00.mono-fallback");
        });
        let fw = firmware(true);
        let mut launch = launch_for(&spec, &fw);
        launch.audio = crate::host::Audio::PulseAudio;
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let devices = json_values(&args, "-device");
        assert!(!devices.iter().any(|d| d["driver"] == "qemu-xhci"));
        let ehci = devices.iter().find(|d| d["id"] == USB_CONTROLLER).unwrap();
        assert_eq!(ehci["driver"], "ich9-usb-ehci1");
        let companions: Vec<_> = devices
            .iter()
            .filter(|d| d["masterbus"] == "usb_ctl.0")
            .map(|d| {
                (
                    d["driver"].as_str().unwrap(),
                    d["firstport"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            companions,
            [
                ("ich9-usb-uhci1", 0),
                ("ich9-usb-uhci2", 2),
                ("ich9-usb-uhci3", 4)
            ]
        );
        let audiodev = values(&args, "-audiodev")[0];
        assert!(audiodev.contains(",out.name=alsa_output.pci-0000_00_1f.3.analog-stereo"));
        assert!(audiodev.contains(",in.name=alsa_input.usb-Headset-00.mono-fallback"));
    }

    #[test]
    fn drives_start_empty_or_on_a_host_drive() {
        let spec = spec_with(|v| {
            v["cdroms"] = json!([
                {"id": "cd0", "image": "/isos/a.iso", "connect_at_power_on": false},
                {"id": "cd1", "image": "/dev/sr0"}
            ]);
        });
        let fw = firmware(true);
        let args: Vec<String> = qemu_args(&launch_for(&spec, &fw))
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let blockdevs = json_values(&args, "-blockdev");
        assert!(!blockdevs.iter().any(|b| b["filename"] == "/isos/a.iso"));
        assert!(blockdevs.iter().any(|b| b["driver"] == "host_cdrom"
            && b["filename"] == "/dev/sr0"
            && b["read-only"] == true));
        let devices = json_values(&args, "-device");
        let cd0 = devices.iter().find(|d| d["id"] == "cd0").unwrap();
        assert!(cd0.get("drive").is_none(), "empty at start");
        assert_eq!(
            devices.iter().find(|d| d["id"] == "cd1").unwrap()["drive"],
            "cd1"
        );
    }

    #[test]
    fn processors_take_sockets_nesting_and_counters() {
        let spec = spec_with(|v| {
            v["cpu"]["cores_per_socket"] = json!(2);
            v["cpu"]["nested"] = json!(true);
            v["cpu"]["perf_counters"] = json!(false);
        });
        let fw = firmware(true);
        let mut launch = launch_for(&spec, &fw);
        let args = |launch: &Launch<'_>| -> Vec<String> {
            qemu_args(launch)
                .unwrap()
                .into_iter()
                .map(|s| s.into_string().unwrap())
                .collect()
        };
        let intel = args(&launch);
        assert_eq!(values(&intel, "-smp"), ["4,sockets=2,cores=2,threads=1"]);
        assert!(values(&intel, "-cpu")[0].ends_with(",vmx=on,pmu=off"));
        launch.host_virtualization = Some("AMD-V");
        assert!(values(&args(&launch), "-cpu")[0].ends_with(",svm=on,pmu=off"));
        let off = spec_with(|v| v["cpu"]["nested"] = json!(false));
        let off = args(&launch_for(&off, &fw));
        assert!(values(&off, "-cpu")[0].ends_with(",vmx=off,svm=off"));
    }

    #[test]
    fn windows_gets_the_hyperv_set_it_was_saved_with() {
        let spec = spec_with(|_| {});
        let fw = firmware(true);
        let mut launch = launch_for(&spec, &fw);
        let cpu = |launch: &Launch<'_>| -> String {
            let args: Vec<String> = qemu_args(launch)
                .unwrap()
                .into_iter()
                .map(|s| s.into_string().unwrap())
                .collect();
            values(&args, "-cpu")[0].to_string()
        };
        assert!(cpu(&launch).contains(",hv-synic,hv-stimer,"));
        assert!(!cpu(&launch).contains("hv-evmcs"), "no nesting");
        assert!(!cpu(&launch).contains("passthrough"));
        // A state saved before PERF.1 resumes with the four it ran with.
        launch.hyperv = 1;
        launch.incoming = true;
        assert_eq!(
            cpu(&launch),
            "Haswell-noTSX,hv-relaxed,hv-vapic,hv-spinlocks=0x1fff,hv-time"
        );
        // Emulation gets none.
        launch.hyperv = HYPERV_SET;
        launch.accel = Accel::Tcg;
        assert_eq!(cpu(&launch), "Haswell-noTSX");

        let nested = spec_with(|v| v["cpu"]["nested"] = json!(true));
        let mut launch = launch_for(&nested, &fw);
        launch.host_virtualization = Some("VT-x");
        assert!(cpu(&launch).ends_with(",hv-ipi,hv-evmcs,vmx=on"));
        launch.host_virtualization = Some("AMD-V");
        assert!(cpu(&launch).ends_with(",hv-ipi,svm=on"), "evmcs is Intel's");

        let linux = spec_with(|v| v["guest"]["family"] = json!("linux"));
        assert!(!cpu(&launch_for(&linux, &fw)).contains("hv-"));
    }

    #[test]
    fn old_kernels_get_the_first_hyperv_set() {
        assert_eq!(hyperv_set_for(Some("6.8.0-90-generic")), HYPERV_SET);
        assert_eq!(hyperv_set_for(Some("5.0.0")), HYPERV_SET);
        assert_eq!(hyperv_set_for(Some("4.19.0-27-amd64")), 1);
        assert_eq!(hyperv_set_for(Some("3.10.0-1160.el7.x86_64")), 1);
        assert_eq!(hyperv_set_for(None), HYPERV_SET);
        assert_eq!(hyperv_set_for(Some("garbage")), HYPERV_SET);
        assert_eq!(hyperv_set_for(Some("")), HYPERV_SET);
    }

    #[test]
    fn a_windows_11_vm() {
        let spec = spec_with(|_| {});
        let args = args_for(&spec, &firmware(true), Accel::Kvm).unwrap();
        assert_eq!(
            values(&args, "-name"),
            ["guest=Windows 11 dev box,debug-threads=on"]
        );
        assert_eq!(
            values(&args, "-machine"),
            ["pc-q35-8.2,accel=kvm,pflash0=fw-code,pflash1=fw-vars,smm=on"]
        );
        assert_eq!(
            values(&args, "-global"),
            ["driver=cfi.pflash01,property=secure,value=on"]
        );
        assert_eq!(
            values(&args, "-cpu"),
            [
                "Haswell-noTSX,hv-relaxed,hv-vapic,hv-spinlocks=0x1fff,hv-time,hv-vpindex,\
                 hv-runtime,hv-synic,hv-stimer,hv-frequencies,hv-tlbflush,hv-ipi"
            ]
        );
        assert_eq!(values(&args, "-smp"), ["4,sockets=1,cores=4,threads=1"]);
        assert_eq!(values(&args, "-m"), ["8192M"]);
        assert_eq!(values(&args, "-rtc"), ["base=localtime"]);
        assert!(values(&args, "-sandbox")[0].starts_with("on,"));

        let devices = json_values(&args, "-device");
        let drivers: Vec<&str> = devices
            .iter()
            .map(|d| d["driver"].as_str().unwrap())
            .collect();
        assert_eq!(
            drivers,
            [
                "virtio-scsi-pci",
                "scsi-hd",
                "ide-cd",
                "ide-cd",
                "e1000e",
                "virtio-serial-pci",
                "virtserialport",
                "VGA",
                "qemu-xhci",
                "usb-tablet",
                "ich9-intel-hda",
                "hda-output",
                "tpm-crb",
                "virtio-balloon-pci"
            ]
        );
        assert_eq!(devices[1]["rotation_rate"], 1);
        assert_eq!(devices[1]["bootindex"], 1);
        assert_eq!(devices[2]["bootindex"], 2);
        assert_eq!(devices[3]["id"], TOOLS_DRIVE);
        assert!(devices[3].get("bootindex").is_none(), "never booted from");
        assert_eq!(devices[4]["mac"], "52:54:00:3a:9c:01");
        assert_eq!(values(&args, "-netdev"), ["user,id=net0"]);
    }

    #[test]
    fn nat_forwards_become_hostfwd_rules() {
        let spec = spec_with(|v| {
            v["nics"][0]["network"] = json!({"mode": "nat", "forwards": [
                {"protocol": "tcp", "host_port": 2222, "guest_port": 22},
                {"protocol": "udp", "host_address": "0.0.0.0", "host_port": 5353, "guest_port": 53}
            ]});
        });
        let args = args_for(&spec, &firmware(false), Accel::Kvm).unwrap();
        assert_eq!(
            values(&args, "-netdev"),
            ["user,id=net0,hostfwd=tcp:127.0.0.1:2222-:22,hostfwd=udp:0.0.0.0:5353-:53"]
        );
    }

    #[test]
    fn host_only_and_nat_network_adapters_open_their_own_tap() {
        for mode in ["host-only", "nat-network"] {
            let spec =
                spec_with(|v| v["nics"][0]["network"] = json!({"mode": mode, "network": "lab"}));
            let args = args_for(&spec, &firmware(false), Accel::Kvm).unwrap();
            let tap = net::interfaces::adapter_tap(&spec.id, "net0");
            assert_eq!(
                values(&args, "-netdev"),
                [format!("tap,id=net0,ifname={tap},script=no,downscript=no")]
            );
            // With vhost-net, the kernel moves the packets.
            let fw = firmware(false);
            let mut launch = launch_for(&spec, &fw);
            launch.vhost_net = true;
            let args: Vec<String> = qemu_args(&launch)
                .unwrap()
                .into_iter()
                .map(|s| s.into_string().unwrap())
                .collect();
            assert_eq!(
                values(&args, "-netdev"),
                [format!(
                    "tap,id=net0,ifname={tap},script=no,downscript=no,vhost=on"
                )]
            );
        }
    }

    #[test]
    fn private_adapters_join_their_networks_switch() {
        let spec =
            spec_with(|v| v["nics"][0]["network"] = json!({"mode": "private", "network": "lab"}));
        let uefi = firmware(false);
        let mut launch = launch_for(&spec, &uefi);
        let netdevs = |launch: &Launch<'_>| -> Vec<String> {
            let args: Vec<String> = qemu_args(launch)
                .unwrap()
                .into_iter()
                .map(|s| s.into_string().unwrap())
                .collect();
            values(&args, "-netdev")
                .into_iter()
                .map(String::from)
                .collect()
        };
        // The comma in the runtime path is doubled, so it can't start a new option.
        assert_eq!(
            netdevs(&launch),
            [
                "stream,id=net0,server=off,addr.type=unix,addr.path=/run/vm,,1/networks/lab.sock,reconnect=1"
            ]
        );
        launch.qemu_version = Some((9, 2));
        assert!(netdevs(&launch)[0].ends_with(",reconnect-ms=1000"));
    }

    #[test]
    fn ipv6_host_addresses_are_refused_clearly() {
        let spec = spec_with(|v| {
            v["nics"][0]["network"] = json!({"mode": "nat", "forwards": [
                {"protocol": "tcp", "host_address": "::1", "host_port": 2222, "guest_port": 22}
            ]});
        });
        assert!(matches!(
            args_for(&spec, &firmware(false), Accel::Kvm),
            Err(CmdlineError::Unsupported(why)) if why.contains("IPv4")
        ));
    }

    #[test]
    fn the_sound_card_plays_to_the_hosts_server_under_the_vms_name() {
        let sound = |microphone: bool, audio: crate::host::Audio| {
            let mut spec = spec_with(|v| v["name"] = json!("Lab, 1"));
            spec.microphone = microphone;
            let firmware = firmware(true);
            let mut launch = launch_for(&spec, &firmware);
            launch.audio = audio;
            let args: Vec<String> = qemu_args(&launch)
                .unwrap()
                .into_iter()
                .map(|s| s.into_string().unwrap())
                .collect();
            let audiodev = values(&args, "-audiodev");
            let devices = json_values(&args, "-device");
            let controller = devices
                .iter()
                .find(|d| d["id"] == SOUND_CONTROLLER)
                .unwrap()["driver"]
                .clone();
            let codec = devices
                .iter()
                .find(|d| d["bus"] == "sound_ctl.0")
                .unwrap()
                .clone();
            assert_eq!(codec["audiodev"], AUDIODEV);
            (audiodev.join(" "), controller, codec["driver"].clone())
        };
        use crate::host::Audio;
        assert_eq!(
            sound(false, Audio::PipeWire),
            (
                "pipewire,id=sound_out,out.stream-name=Lab,, 1".to_owned(),
                json!("ich9-intel-hda"),
                json!("hda-output")
            )
        );
        assert_eq!(
            sound(true, Audio::PulseAudio).0,
            "pa,id=sound_out,out.stream-name=Lab,, 1,in.stream-name=Lab,, 1"
        );
        assert_eq!(sound(true, Audio::PulseAudio).2, json!("hda-micro"));
        // No sound server: the card plays into silence, and the guest sees the same
        // devices, so saved states move between hosts.
        let silent = sound(false, Audio::None);
        assert_eq!(silent.0, "none,id=sound_out");
        assert_eq!(silent.2, json!("hda-output"));
    }

    #[test]
    fn every_vm_gets_the_guest_agent_port() {
        let spec = spec_with(|_| {});
        let args = args_for(&spec, &firmware(true), Accel::Kvm).unwrap();
        assert!(
            values(&args, "-chardev")
                .contains(&"socket,id=agent_chr,path=/run/vm,,1/agent.sock,server=on,wait=off"),
            "{args:?}"
        );
        let devices = json_values(&args, "-device");
        let port = devices
            .iter()
            .find(|d| d["driver"] == "virtserialport")
            .unwrap();
        assert_eq!(port["name"], AGENT_PORT);
        assert_eq!(port["chardev"], AGENT_CHARDEV);
        assert_eq!(port["bus"], "agent_serial.0");
        assert_eq!(values(&args, "-serial"), ["chardev:serial_chr"]);
    }

    #[test]
    fn vnc_listens_only_on_the_private_runtime_folder() {
        let args = args_for(&spec_with(|_| {}), &firmware(true), Accel::Kvm).unwrap();
        assert_eq!(
            values(&args, "-vnc"),
            ["unix:/run/vm,,1/vnc.sock,share=force-shared"]
        );
    }

    #[test]
    fn the_clipboard_port_comes_where_the_memory_can_still_be_saved_or_when_asked() {
        let port = |version: &str, asked: bool| {
            let mut spec = spec_with(|v| v["machine"]["version"] = json!(version));
            spec.clipboard = asked;
            let args = args_for(&spec, &firmware(true), Accel::Kvm).unwrap();
            let chardev = values(&args, "-chardev")
                .contains(&"qemu-vdagent,id=vdagent_chr,clipboard=on,mouse=off");
            let devices = json_values(&args, "-device");
            let device = devices.iter().find(|d| d["name"] == CLIPBOARD_PORT);
            if let Some(device) = device {
                assert_eq!(device["chardev"], CLIPBOARD_CHARDEV);
                assert_eq!(device["bus"], "agent_serial.0");
                assert_eq!(device["nr"], 2);
            }
            assert_eq!(chardev, device.is_some());
            (chardev, clipboard_blocks_saving(&spec))
        };
        assert_eq!(port("8.2", false), (false, false));
        assert_eq!(port("8.2", true), (true, true));
        assert_eq!(port("10.0", true), (true, true));
        assert_eq!(port("10.1", false), (true, false));
        assert_eq!(port("11.0", false), (true, false));
        assert!(machine_saves_clipboard("10.2"));
        assert!(machine_saves_clipboard("12"));
        assert!(!machine_saves_clipboard("9.10"));
        assert!(!machine_saves_clipboard("ten"));
        assert!(!machine_saves_clipboard(""));
    }

    #[test]
    fn the_balloon_reports_free_pages_last_of_all_devices_from_layout_9() {
        let devices = |spec: &VmSpec, layout: u32| -> Vec<Value> {
            let fw = firmware(true);
            let mut launch = launch_for(spec, &fw);
            launch.layout = layout;
            let args: Vec<String> = qemu_args(&launch)
                .unwrap()
                .into_iter()
                .map(|s| s.into_string().unwrap())
                .collect();
            json_values(&args, "-device")
        };
        let linux = spec_with(|v| v["guest"]["family"] = json!("linux"));
        let now = devices(&linux, DEVICE_LAYOUT);
        assert_eq!(
            now.last().unwrap(),
            &json!({"driver": "virtio-balloon-pci", "id": BALLOON, "free-page-reporting": true})
        );
        // A state saved with layout 8 gets the devices it had, in the same slots.
        let before = devices(&linux, 8);
        assert!(!before.iter().any(|d| d["driver"] == "virtio-balloon-pci"));
        assert_eq!(before.as_slice(), now.split_last().unwrap().1);
        // Windows without virtio drivers would see a device it has no driver for.
        let plain = spec_with(|v| {
            v["guest"]["family"] = json!("windows");
            v["disks"][0]["bus"] = json!("sata");
            v["nics"][0]["model"] = json!("e1000e");
        });
        assert!(
            !devices(&plain, DEVICE_LAYOUT)
                .iter()
                .any(|d| d["driver"] == "virtio-balloon-pci")
        );
        let windows = spec_with(|v| v["guest"]["family"] = json!("windows"));
        assert!(
            devices(&windows, DEVICE_LAYOUT)
                .iter()
                .any(|d| d["driver"] == "virtio-balloon-pci")
        );
        assert!(loadable_layout(8) && loadable_layout(9));
        assert!(!loadable_layout(7) && !loadable_layout(10));
    }

    #[test]
    fn a_qemu_without_the_clipboard_agent_runs_vms_without_it() {
        let spec = spec_with(|v| v["machine"]["version"] = json!("11.2"));
        let fw = firmware(true);
        let mut launch = launch_for(&spec, &fw);
        launch.vdagent = false;
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        assert!(
            !values(&args, "-chardev")
                .iter()
                .any(|c| c.starts_with("qemu-vdagent"))
        );
        assert!(
            !json_values(&args, "-device")
                .iter()
                .any(|d| d["name"] == CLIPBOARD_PORT)
        );
    }

    #[test]
    fn the_console_gets_a_display_the_guest_can_drive() {
        let display = |family: &str, dbus: bool| {
            let spec = spec_with(|v| v["guest"]["family"] = json!(family));
            let fw = firmware(true);
            let mut launch = launch_for(&spec, &fw);
            launch.dbus_display = dbus;
            let args: Vec<String> = qemu_args(&launch)
                .unwrap()
                .into_iter()
                .map(|s| s.into_string().unwrap())
                .collect();
            let devices = json_values(&args, "-device");
            let device = devices
                .iter()
                .find(|d| d["id"] == DISPLAY_DEVICE)
                .map(|d| d["driver"].as_str().unwrap().to_owned());
            let tablet = devices
                .iter()
                .any(|d| d["driver"] == "usb-tablet" && d["bus"] == "usb_ctl.0");
            (values(&args, "-display").join(" "), device, tablet)
        };
        assert_eq!(
            display("linux", true),
            ("dbus,p2p=yes".into(), Some("virtio-vga".into()), true)
        );
        assert_eq!(display("bsd", true).1.as_deref(), Some("virtio-vga"));
        assert_eq!(display("windows", true).1.as_deref(), Some("VGA"));
        // Windows with virtio-gpu chosen: virtio-vga, one head whatever the spec asks.
        let mut spec = spec_with(|v| v["guest"]["family"] = json!("windows"));
        spec.virtio_gpu = true;
        spec.displays = 3;
        let args = args_for(&spec, &firmware(true), Accel::Kvm).unwrap();
        let devices = json_values(&args, "-device");
        let gpu = devices.iter().find(|d| d["id"] == DISPLAY_DEVICE).unwrap();
        assert_eq!(gpu["driver"], "virtio-vga");
        assert!(gpu.get("max_outputs").is_none());
        assert_eq!(display_heads(&spec), 1);
        // Without the D-Bus display: headless, with the same devices, so a saved state
        // still loads once it is installed.
        assert_eq!(
            display("linux", false),
            ("none".into(), Some("virtio-vga".into()), true)
        );
    }

    #[test]
    fn graphics_3d_are_drawn_on_the_render_node_without_a_window() {
        let spec = spec_with(|v| {
            v["guest"]["family"] = json!("linux");
            v["graphics_3d"] = json!(true);
            v["displays"] = json!(3);
        });
        assert!(uses_3d(&spec));
        assert_eq!(display_heads(&spec), 1);
        let fw = firmware(true);
        let shown = |node: Option<&str>| {
            let mut launch = launch_for(&spec, &fw);
            launch.render_node = node.map(PathBuf::from);
            let args: Vec<String> = qemu_args(&launch)
                .unwrap()
                .into_iter()
                .map(|s| s.into_string().unwrap())
                .collect();
            let gpu = json_values(&args, "-device")
                .into_iter()
                .find(|d| d["id"] == DISPLAY_DEVICE)
                .unwrap();
            assert!(gpu.get("max_outputs").is_none());
            (
                values(&args, "-display").join(" "),
                gpu["driver"].as_str().unwrap().to_owned(),
            )
        };
        assert_eq!(
            shown(Some("/dev/dri/renderD128")),
            (
                "egl-headless,rendernode=/dev/dri/renderD128".into(),
                "virtio-vga-gl".into()
            )
        );
        // A host that can't draw them: the plain display.
        assert_eq!(shown(None), ("dbus,p2p=yes".into(), "virtio-vga".into()));
        // Windows has no driver for them, whatever its spec says.
        let windows = spec_with(|v| v["graphics_3d"] = json!(true));
        assert!(!uses_3d(&windows));
    }

    #[test]
    fn several_displays_are_virtio_gpu_heads_each_with_its_own_tablet() {
        let devices = |family: &str, displays: u8| {
            let mut spec = spec_with(|v| v["guest"]["family"] = json!(family));
            spec.displays = displays;
            let args = args_for(&spec, &firmware(true), Accel::Kvm).unwrap();
            json_values(&args, "-device")
        };
        let one = devices("linux", 1);
        let gpu = one.iter().find(|d| d["id"] == DISPLAY_DEVICE).unwrap();
        assert!(gpu.get("max_outputs").is_none(), "one display: as before");
        assert_eq!(
            one.iter().filter(|d| d["driver"] == "usb-tablet").count(),
            1
        );

        let three = devices("linux", 3);
        let gpu = three.iter().find(|d| d["id"] == DISPLAY_DEVICE).unwrap();
        assert_eq!(gpu["max_outputs"], 3);
        let tablets: Vec<_> = three
            .iter()
            .filter(|d| d["driver"] == "usb-tablet")
            .collect();
        assert_eq!(tablets.len(), 3);
        assert!(tablets[0].get("display").is_none());
        for (head, tablet) in tablets.iter().enumerate().skip(1) {
            assert_eq!(tablet["display"], DISPLAY_DEVICE);
            assert_eq!(tablet["head"], head);
            assert_eq!(tablet["id"], format!("usb_tablet_{head}"));
        }

        // The standard VGA has one head, whatever the spec asks.
        let windows = devices("windows", 3);
        let gpu = windows.iter().find(|d| d["id"] == DISPLAY_DEVICE).unwrap();
        assert_eq!(gpu["driver"], "VGA");
        assert!(gpu.get("max_outputs").is_none());
        assert_eq!(
            windows
                .iter()
                .filter(|d| d["driver"] == "usb-tablet")
                .count(),
            1
        );
    }

    #[test]
    fn paths_with_commas_cannot_inject_options() {
        let spec = spec_with(|_| {});
        let args = args_for(&spec, &firmware(false), Accel::Kvm).unwrap();
        // Key=value options double the comma...
        let chardevs = values(&args, "-chardev");
        assert_eq!(
            chardevs,
            [
                "socket,id=qmp,path=/run/vm,,1/qmp.sock,server=on,wait=off",
                "socket,id=agent_chr,path=/run/vm,,1/agent.sock,server=on,wait=off",
                "socket,id=serial_chr,path=/run/vm,,1/serial.sock,server=on,wait=off",
                "socket,id=tpm0-chr,path=/run/vm,,1/swtpm.sock"
            ]
        );
        // ...and JSON options carry the path as a plain string.
        let blockdevs = json_values(&args, "-blockdev");
        assert!(
            blockdevs
                .iter()
                .any(|b| b["filename"] == "/vms/My, VM.vmcraft/disks/disk0.qcow2")
        );
        let named = spec_with(|v| v["name"] = json!("evil,accel=tcg"));
        let args = args_for(&named, &firmware(false), Accel::Kvm).unwrap();
        assert_eq!(
            values(&args, "-name"),
            ["guest=evil,,accel=tcg,debug-threads=on"]
        );
    }

    #[test]
    fn disks_get_io_uring_io_threads_and_a_large_l2_cache() {
        let spec = spec_with(|v| {
            v["disks"][0]["bus"] = json!("virtio-blk");
        });
        let fw = firmware(true);
        let mut launch = launch_for(&spec, &fw);
        let strings = |launch: &Launch<'_>| -> Vec<String> {
            qemu_args(launch)
                .unwrap()
                .into_iter()
                .map(|s| s.into_string().unwrap())
                .collect()
        };
        let args = strings(&launch);
        let blockdevs = json_values(&args, "-blockdev");
        let file = blockdevs.iter().find(|b| b["node-name"] == "d0f").unwrap();
        assert_eq!(file["aio"], "io_uring");
        assert!(file.get("cache").is_none(), "through the host's page cache");
        let qcow2 = blockdevs.iter().find(|b| b["node-name"] == "d0").unwrap();
        assert_eq!(qcow2["l2-cache-size"], L2_CACHE_BYTES);
        let objects = json_values(&args, "-object");
        assert!(
            objects
                .iter()
                .any(|o| o["qom-type"] == "iothread" && o["id"] == "io-d0")
        );
        let devices = json_values(&args, "-device");
        let disk = devices
            .iter()
            .find(|d| d["driver"] == "virtio-blk-pci")
            .unwrap();
        assert_eq!(disk["iothread"], "io-d0");

        // Without io_uring, QEMU's threads.
        launch.disk_io = vec![DiskIo::default()];
        let args = strings(&launch);
        let blockdevs = json_values(&args, "-blockdev");
        let file = blockdevs.iter().find(|b| b["node-name"] == "d0f").unwrap();
        assert!(file.get("aio").is_none() && file.get("cache").is_none());

        // SCSI disks share their controller's I/O thread, from QEMU 9.0.
        let scsi = spec_with(|v| v["disks"][0]["bus"] = json!("virtio-scsi"));
        let old = strings(&launch_for(&scsi, &fw));
        let controller = json_values(&old, "-device")
            .into_iter()
            .find(|d| d["driver"] == "virtio-scsi-pci")
            .unwrap();
        assert!(controller.get("iothread").is_none(), "{controller}");
        assert!(
            !json_values(&old, "-object")
                .iter()
                .any(|o| o["id"] == "io-scsi0")
        );
        let mut newer = launch_for(&scsi, &fw);
        newer.qemu_version = Some((9, 0));
        let args = strings(&newer);
        let devices = json_values(&args, "-device");
        let controller = devices
            .iter()
            .find(|d| d["driver"] == "virtio-scsi-pci")
            .unwrap();
        assert_eq!(controller["iothread"], "io-scsi0");
        assert!(
            json_values(&args, "-object")
                .iter()
                .any(|o| o["id"] == "io-scsi0")
        );
    }

    #[test]
    fn a_limited_disk_reads_and_writes_through_a_throttle_group_of_its_own() {
        let spec = spec_with(|v| {
            v["disks"][0]["bus"] = json!("virtio-blk");
            v["disks"][0]["limits"] = json!({"iops": 500, "mib_per_sec": 40});
        });
        let fw = firmware(true);
        let launch = launch_for(&spec, &fw);
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let objects = json_values(&args, "-object");
        let group = objects
            .iter()
            .find(|o| o["qom-type"] == "throttle-group")
            .unwrap();
        assert_eq!(group["id"], "d0tg");
        assert_eq!(group["limits"]["iops-total"], 500);
        assert_eq!(group["limits"]["bps-total"], 40 * 1024 * 1024);
        assert!(
            objects.iter().any(|o| o["id"] == iothread_id("d0")),
            "the I/O thread keeps the image's name"
        );
        let blockdevs = json_values(&args, "-blockdev");
        let filter = blockdevs
            .iter()
            .find(|b| b["driver"] == "throttle")
            .unwrap();
        assert_eq!(filter["node-name"], "d0t");
        assert_eq!(filter["throttle-group"], "d0tg");
        assert_eq!(filter["file"], "d0", "above the image, which snapshots use");
        let devices = json_values(&args, "-device");
        let disk = devices
            .iter()
            .find(|d| d["driver"] == "virtio-blk-pci")
            .unwrap();
        assert_eq!(disk["drive"], "d0t");

        // Only one cap: only that one is set. No limits: no filter.
        let spec = spec_with(|v| v["disks"][0]["limits"] = json!({"iops": 100}));
        let launch = launch_for(&spec, &fw);
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let objects = json_values(&args, "-object");
        let group = objects
            .iter()
            .find(|o| o["qom-type"] == "throttle-group")
            .unwrap();
        assert!(group["limits"].get("bps-total").is_none());
        let spec = spec_with(|_| {});
        let launch = launch_for(&spec, &fw);
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        assert!(
            !json_values(&args, "-blockdev")
                .iter()
                .any(|b| b["driver"] == "throttle")
        );
    }

    #[test]
    fn disks_follow_trim_and_ssd_settings() {
        let spec = spec_with(|v| {
            v["disks"][0]["discard"] = json!(false);
            v["disks"][0]["bus"] = json!("sata");
        });
        let args = args_for(&spec, &firmware(false), Accel::Kvm).unwrap();
        let blockdevs = json_values(&args, "-blockdev");
        let qcow2 = blockdevs.iter().find(|b| b["driver"] == "qcow2").unwrap();
        assert_eq!(qcow2["discard"], "ignore");
        assert!(qcow2.get("detect-zeroes").is_none());
        let devices = json_values(&args, "-device");
        assert_eq!(devices[0]["driver"], "ide-hd");
        assert_eq!(devices[0]["bus"], "ide.0");
        assert_eq!(
            devices[1]["bus"], "ide.1",
            "the CD drive takes the next port"
        );
    }

    #[test]
    fn every_layer_of_a_disk_is_named_by_vmcraft() {
        let spec = spec_with(|_| {});
        let uefi = firmware(false);
        let launch = Launch {
            spec: &spec,
            disk_chains: vec![vec![
                "/vm/disks/disk0-2.qcow2".into(),
                "/vm/disks/disk0-1.qcow2".into(),
                "/vm/disks/disk0.qcow2".into(),
            ]],
            disk_ssd: vec![false],
            disk_io: Vec::new(),
            firmware: Some(&uefi),
            uefi_vars: Some("/vm/nvram/uefi-vars.fd".into()),
            tpm_socket: Some("/run/swtpm.sock".into()),
            qmp_socket: "/run/qmp.sock".into(),
            agent_socket: "/run/agent.sock".into(),
            serial_socket: "/run/serial.sock".into(),
            vnc_socket: "/run/vnc.sock".into(),
            seed: None,
            answer_disk: None,
            keys_socket: None,
            adapter_fds: std::collections::BTreeMap::new(),
            functions: std::collections::BTreeMap::new(),
            switch_dir: "/run/vm,1/networks".into(),
            qemu_version: Some((8, 2)),
            dbus_display: true,
            render_node: None,
            vdagent: true,
            monitor_objects: false,
            vhost_net: false,
            layout: DEVICE_LAYOUT,
            audio: crate::host::Audio::PipeWire,
            accel: Accel::Kvm,
            host_virtualization: Some("VT-x"),
            sandbox: true,
            incoming: false,
            paused: false,
            hold: None,
            hyperv: HYPERV_SET,
            boot_menu_wait: None,
            virtiofs_sockets: Vec::new(),
            disk_key: None,
        };
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let blockdevs = json_values(&args, "-blockdev");
        let qcow2: Vec<&Value> = blockdevs
            .iter()
            .filter(|b| b["driver"] == "qcow2")
            .collect();
        // The base first, so each backing node exists before the layer that names it.
        let names: Vec<&str> = qcow2
            .iter()
            .map(|b| b["node-name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["d0b2", "d0b1", "d0"]);
        assert_eq!(
            qcow2[0]["backing"],
            Value::Null,
            "the base opens nothing else"
        );
        assert_eq!(qcow2[1]["backing"], "d0b2");
        assert_eq!(qcow2[2]["backing"], "d0b1");
        for layer in &qcow2[..2] {
            assert_eq!(layer["read-only"], true);
            assert!(layer.get("discard").is_none());
        }
        assert!(
            qcow2[2].get("read-only").is_none(),
            "the VM writes its own image"
        );
        assert_eq!(qcow2[2]["discard"], "unmap");
        let files: Vec<&str> = blockdevs
            .iter()
            .filter(|b| b["driver"] == "file")
            .filter_map(|b| b["filename"].as_str())
            .filter(|f| f.starts_with("/vm/disks/"))
            .collect();
        assert_eq!(
            files,
            [
                "/vm/disks/disk0.qcow2",
                "/vm/disks/disk0-1.qcow2",
                "/vm/disks/disk0-2.qcow2"
            ]
        );
        let devices = json_values(&args, "-device");
        let disk = devices.iter().find(|d| d["id"] == "disk0").unwrap();
        assert_eq!(disk["drive"], "d0");
    }

    #[test]
    fn node_names_fit_qemus_limit_whatever_the_disk_id() {
        let long = "d".repeat(32);
        let spec = spec_with(|v| v["disks"][0]["id"] = json!(long));
        let args = args_for(&spec, &firmware(false), Accel::Kvm).unwrap();
        for blockdev in json_values(&args, "-blockdev") {
            let name = blockdev["node-name"].as_str().unwrap();
            assert!(name.len() <= 31, "{name}");
        }
        let devices = json_values(&args, "-device");
        assert!(devices.iter().any(|d| d["id"] == long.as_str()));
    }

    #[test]
    fn a_disk_without_an_image_is_an_internal_error() {
        let spec = spec_with(|_| {});
        let uefi = firmware(false);
        let launch = Launch {
            spec: &spec,
            disk_chains: vec![Vec::new()],
            disk_ssd: vec![false],
            disk_io: Vec::new(),
            firmware: Some(&uefi),
            uefi_vars: Some("/vm/nvram/uefi-vars.fd".into()),
            tpm_socket: Some("/run/swtpm.sock".into()),
            qmp_socket: "/run/qmp.sock".into(),
            agent_socket: "/run/agent.sock".into(),
            serial_socket: "/run/serial.sock".into(),
            vnc_socket: "/run/vnc.sock".into(),
            seed: None,
            answer_disk: None,
            keys_socket: None,
            adapter_fds: std::collections::BTreeMap::new(),
            functions: std::collections::BTreeMap::new(),
            switch_dir: "/run/vm,1/networks".into(),
            qemu_version: Some((8, 2)),
            dbus_display: true,
            render_node: None,
            vdagent: true,
            monitor_objects: false,
            vhost_net: false,
            layout: DEVICE_LAYOUT,
            audio: crate::host::Audio::PipeWire,
            accel: Accel::Kvm,
            host_virtualization: Some("VT-x"),
            sandbox: true,
            incoming: false,
            paused: false,
            hold: None,
            hyperv: HYPERV_SET,
            boot_menu_wait: None,
            virtiofs_sockets: Vec::new(),
            disk_key: None,
        };
        assert_eq!(
            qemu_args(&launch),
            Err(CmdlineError::Internal("missing disk file"))
        );
    }

    #[test]
    fn bios_vms_have_no_flash_and_linux_keeps_utc() {
        let spec = spec_with(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["guest"] = json!({"family": "linux"});
            v["tpm"] = json!(false);
            v["cpu"]["model"] = json!("host");
        });
        let args = args_for(&spec, &firmware(false), Accel::Tcg).unwrap();
        assert_eq!(values(&args, "-machine"), ["pc-q35-8.2,accel=tcg"]);
        assert!(values(&args, "-global").is_empty());
        assert_eq!(
            values(&args, "-cpu"),
            ["max"],
            "host needs KVM; TCG offers max"
        );
        assert_eq!(values(&args, "-rtc"), ["base=utc"]);
        assert!(values(&args, "-tpmdev").is_empty());
    }

    #[test]
    fn disconnected_adapters_get_an_empty_hub() {
        let spec = spec_with(|v| v["nics"][0]["network"] = json!({"mode": "disconnected"}));
        let args = args_for(&spec, &firmware(false), Accel::Kvm).unwrap();
        assert_eq!(values(&args, "-netdev"), ["hubport,id=net0,hubid=0"]);
    }

    #[test]
    fn a_seed_is_a_read_only_disk_never_booted() {
        let spec = spec_with(|_| {});
        let uefi = firmware(false);
        let mut launch = launch_for(&spec, &uefi);
        launch.seed = Some(PathBuf::from("/vm/cloud-init/seed.iso"));
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let blockdevs = json_values(&args, "-blockdev");
        let file = blockdevs
            .iter()
            .find(|b| b["node-name"] == "seed_file")
            .unwrap();
        assert_eq!(file["filename"], "/vm/cloud-init/seed.iso");
        assert_eq!(file["read-only"], true);
        let raw = blockdevs
            .iter()
            .find(|b| b["node-name"] == "seed_ro")
            .unwrap();
        assert_eq!(
            (&raw["driver"], &raw["read-only"]),
            (&json!("raw"), &json!(true))
        );
        let devices = json_values(&args, "-device");
        let device = devices.iter().find(|d| d["drive"] == "seed_ro").unwrap();
        assert_eq!(device["driver"], "virtio-blk-pci");
        assert!(device.get("bootindex").is_none());
    }

    #[test]
    fn power_on_to_firmware_shows_the_boot_menu_and_waits() {
        let spec = spec_with(|_| {});
        let uefi = firmware(false);
        let mut launch = launch_for(&spec, &uefi);
        let plain: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        assert!(
            !plain.iter().any(|a| a == "-boot"),
            "a normal start has no menu"
        );
        launch.boot_menu_wait = Some(5000);
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let at = args.iter().position(|a| a == "-boot").unwrap();
        assert_eq!(args[at + 1], "menu=on,splash-time=5000");
    }

    #[test]
    fn an_answer_disk_follows_the_tools_drive_read_only() {
        let spec = spec_with(|v| v["guest"]["family"] = json!("windows"));
        let uefi = firmware(false);
        let mut launch = launch_for(&spec, &uefi);
        launch.answer_disk = Some(PathBuf::from("/run/vm/answers.iso"));
        launch.keys_socket = Some(PathBuf::from("/run/vm/keys.sock"));
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let blockdevs = json_values(&args, "-blockdev");
        let file = blockdevs
            .iter()
            .find(|b| b["node-name"] == "answer_file")
            .unwrap();
        assert_eq!(file["filename"], "/run/vm/answers.iso");
        assert_eq!(file["read-only"], true);
        let devices = json_values(&args, "-device");
        let device = devices.iter().find(|d| d["id"] == ANSWER_DRIVE).unwrap();
        // The CD/DVD drive is on ide.0 and the tools drive on ide.1.
        assert_eq!(
            device,
            &json!({"driver": "ide-cd", "bus": "ide.2", "drive": "answer_ro",
                    "id": ANSWER_DRIVE})
        );
        assert_eq!(
            values(&args, "-mon"),
            ["chardev=qmp,mode=control", "chardev=keys,mode=control"]
        );
        let mut launch = launch.clone();
        launch.monitor_objects = true;
        let objects: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        assert!(values(&objects, "-mon").is_empty());
        let made = values(&objects, "-object");
        for monitor in [
            "monitor-qmp,id=mon_qmp,chardev=qmp",
            "monitor-qmp,id=mon_keys,chardev=keys",
        ] {
            assert!(made.contains(&monitor), "{made:?}");
        }
        assert!(
            values(&args, "-chardev")
                .contains(&"socket,id=keys,path=/run/vm/keys.sock,server=on,wait=off")
        );

        // No port left, or a guest whose tools drive is on SCSI: refused.
        let full = spec_with(|v| {
            v["guest"]["family"] = json!("windows");
            // Two SATA disks and three drives: the tools drive takes the last port.
            v["disks"] = json!([
                {"id": "disk0", "file": "disks/disk0.qcow2", "bus": "sata"},
                {"id": "disk1", "file": "disks/disk1.qcow2", "bus": "sata"}
            ]);
            v["cdroms"] = json!([{"id": "cd0"}, {"id": "cd1"}, {"id": "cd2"}]);
        });
        assert!(tools_drive(&full).is_ok());
        assert!(answer_drive(&full).unwrap_err().contains("answer disk"));
        let linux = spec_with(|v| v["guest"]["family"] = json!("linux"));
        assert!(answer_drive(&linux).is_err());
    }

    #[test]
    fn bridged_adapters_use_the_inherited_macvtap() {
        let spec = spec_with(|v| {
            v["nics"][0]["network"] = json!({"mode": "bridged", "network": "office"});
        });
        let uefi = firmware(false);
        let mut launch = launch_for(&spec, &uefi);
        assert!(matches!(
            qemu_args(&launch),
            Err(CmdlineError::Unsupported(_))
        ));
        launch.adapter_fds.insert("net0".into(), 7);
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        assert!(args.contains(&"tap,id=net0,fd=7".to_owned()), "{args:?}");
        // The adapter is joined to its macvtap, not left with no peer.
        let devices = json_values(&args, "-device");
        let nic = devices.iter().find(|d| d["id"] == "net0").unwrap();
        assert_eq!(nic["netdev"], "net0", "{nic}");
        launch.vhost_net = true;
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        assert!(
            args.contains(&"tap,id=net0,fd=7,vhost=on".to_owned()),
            "{args:?}"
        );
        // The VM's own NAT (slirp) and private networks never get it.
        let nat = spec_with(|_| {});
        let mut launch = launch_for(&nat, &uefi);
        launch.vhost_net = true;
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        assert!(!args.iter().any(|a| a.contains("vhost=on")), "{args:?}");
    }

    #[test]
    fn an_adapter_with_a_virtual_function_is_given_it_whole() {
        let spec = spec_with(|v| {
            v["nics"][0]["network"] = json!({"mode": "bridged", "network": "office"});
            v["nics"][0]["sr_iov"] = json!(true);
        });
        let uefi = firmware(false);
        let mut launch = launch_for(&spec, &uefi);
        launch
            .functions
            .insert("net0".into(), "0000:03:10.2".into());
        let args: Vec<String> = qemu_args(&launch)
            .unwrap()
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let devices = json_values(&args, "-device");
        let nic = devices.iter().find(|d| d["id"] == "net0").unwrap();
        assert_eq!(
            *nic,
            json!({"driver": "vfio-pci", "host": "0000:03:10.2", "id": "net0"})
        );
        // No backend of its own: the card carries its frames.
        assert!(
            !values(&args, "-netdev")
                .iter()
                .any(|n| n.contains("id=net0")),
            "{args:?}"
        );
    }

    #[test]
    fn too_many_sata_devices_are_refused() {
        let spec = spec_with(|v| {
            v["cdroms"] = json!(
                (0..4)
                    .map(|n| json!({"id": format!("cd{n}")}))
                    .collect::<Vec<_>>()
            );
            v["disks"] = json!((0..3).map(|n| json!({"id": format!("d{n}"), "file": format!("d{n}.qcow2"), "bus": "sata"})).collect::<Vec<_>>());
        });
        assert!(matches!(
            args_for(&spec, &firmware(false), Accel::Kvm),
            Err(CmdlineError::Unsupported(_))
        ));
    }

    #[test]
    fn aarch64_uses_virt_scsi_cdroms_and_tis() {
        let spec = spec_with(|v| {
            v["arch"] = json!("aarch64");
            v["machine"]["type"] = json!("virt");
            v["disks"][0]["bus"] = json!("virtio-blk");
        });
        let mut fw = firmware(false);
        fw.arch = Arch::Aarch64;
        let args = args_for(&spec, &fw, Accel::Tcg).unwrap();
        assert!(values(&args, "-machine")[0].starts_with("virt-8.2,"));
        let devices = json_values(&args, "-device");
        let drivers: Vec<&str> = devices
            .iter()
            .map(|d| d["driver"].as_str().unwrap())
            .collect();
        assert_eq!(
            drivers,
            [
                "virtio-scsi-pci",
                "virtio-blk-pci",
                "scsi-cd",
                "scsi-cd",
                "e1000e",
                "virtio-serial-pci",
                "virtserialport",
                "virtio-gpu-pci",
                "qemu-xhci",
                "usb-tablet",
                "usb-kbd",
                "intel-hda",
                "hda-output",
                "tpm-tis-device",
                "virtio-balloon-pci"
            ]
        );
    }

    #[test]
    fn baseline_cpu_names_map_to_qemu_models() {
        assert_eq!(qemu_cpu_model("x86-64-v2"), "Nehalem");
        assert_eq!(qemu_cpu_model("x86-64-v3"), "Haswell-noTSX");
        assert_eq!(qemu_cpu_model("x86-64-v4"), "Skylake-Server-noTSX-IBRS");
        assert_eq!(qemu_cpu_model("EPYC"), "EPYC");
    }
}
