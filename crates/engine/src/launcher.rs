//! Starting and stopping a VM: swtpm, QEMU and the QMP connection.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use bundle::{Bundle, BundleError};
use qmp::ga::{GaError, GuestAgent};
use qmp::qapi::qmp::{StatusInfo, add_client, query_status, quit, system_powerdown};
use qmp::{Client, QmpError};
use spec::{Firmware as SpecFirmware, SsdReport, VmSpec};

use crate::cmdline::{self, CmdlineError, Launch};
use crate::firmware;
use crate::host::{self, Host};

/// How long QEMU and swtpm get to create their sockets.
const START_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a QMP command may take.
const QMP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a QMP command that drains or flushes the disks before QEMU answers may
/// take, such as `stop`, a save's end, a snapshot's, or changing or ejecting a disc: on a slow disk with much cached, well past
/// [`QMP_TIMEOUT`] (M9.1: 40 MB/s disks went over 10 s).
pub const SLOW_QMP_TIMEOUT: Duration = Duration::from_secs(180);
/// How long a process gets to exit after being asked, before it is killed.
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
/// How much of a log is quoted in an error.
const LOG_TAIL: u64 = 4096;

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error(transparent)]
    Bundle(#[from] BundleError),
    /// The VM's isolation settings can't be met on this host now ([`crate::isolation`]).
    #[error("{0}")]
    Isolation(String),
    /// The encrypted disks' key couldn't be had.
    #[error("{0}")]
    Encryption(String),
    #[error(transparent)]
    Cmdline(#[from] CmdlineError),
    #[error(transparent)]
    Qmp(#[from] QmpError),
    #[error("the unattended install: {0}")]
    Install(#[from] crate::windows_install::WindowsInstallError),
    #[error("{0} is not installed")]
    MissingProgram(&'static str),
    #[error("no UEFI firmware{} is installed for this VM", if *.secure_boot { " with Secure Boot and Microsoft's keys" } else { "" })]
    NoFirmware { secure_boot: bool },
    #[error(
        "this VM has machine version {needs}, newer than this computer's QEMU ({has}): start it on a computer with QEMU {needs} or newer"
    )]
    QemuTooOld { needs: String, has: String },
    #[error("the VM is already running")]
    AlreadyRunning,
    #[error("{path}: {message}")]
    Io { path: PathBuf, message: String },
    #[error("could not start {program}: {message}")]
    Start {
        program: &'static str,
        message: String,
    },
    #[error("{program} stopped while starting: {log}")]
    Exited { program: &'static str, log: String },
    #[error("{0} did not start in time")]
    Timeout(&'static str),
    #[error("{0} can't be used: {1}")]
    BadPath(PathBuf, &'static str),
    #[error("the VM is suspended; power it on to resume it, or discard its saved state")]
    Suspended,
    #[error("the VM is not suspended")]
    NotSuspended,
    #[error("the VM was suspended by QEMU {saved}, newer than QEMU {has} on this host")]
    SavedByNewer { saved: String, has: String },
    #[error("the VM's state could not be saved or loaded: {0}")]
    State(String),
    #[error(
        "the running VM has no tools drive (it was started before VMs had one): shut it down and start it again"
    )]
    NoToolsDrive,
    #[error(
        "the running VM has no CD/DVD drive {0:?}: drives added since it started appear when it starts again"
    )]
    NoDrive(String),
    #[error(
        "the VM's saved state is from an earlier version whose virtual hardware differs, so it can't be loaded; discard the saved state to start the VM afresh"
    )]
    OtherDevices,
    #[error(transparent)]
    Agent(#[from] GaError),
    #[error("{0}")]
    Network(String),
    #[error(transparent)]
    Share(#[from] crate::virtiofs::ShareError),
    #[error("{TEMPLATE}")]
    Template,
    #[error(transparent)]
    Link(#[from] crate::linked::LinkError),
    #[error(
        "this QEMU has no D-Bus display, so the VM runs without a console; install it (qemu-system-modules-opengl on Debian and Ubuntu) and restart the VM"
    )]
    NoDisplay,
    #[error("the VM is not running")]
    NotRunning,
    #[error("the VM runs in another vmcraft process, which alone can reach it")]
    RunningElsewhere,
}

/// The name QEMU files the display's socket under between `getfd` and `add_client`.
const DISPLAY_FD: &str = "vmcraft_display";

/// The guest agent's socket in a VM's runtime folder.
pub const AGENT_SOCKET: &str = "agent.sock";
/// The serial port's socket in a VM's runtime folder.
pub const SERIAL_SOCKET: &str = "serial.sock";
/// QEMU's VNC server's socket in a VM's runtime folder. It is never on the network:
/// the folder is private to the user, so only their programs reach the screen.
pub const VNC_SOCKET: &str = "vnc.sock";

/// The second QMP socket's name, on an unattended install's first boot.
const KEYS_SOCKET: &str = "keys.sock";

/// The answer disk's name in the runtime folder.
const ANSWER_DISK: &str = "answers.iso";

/// How a fresh start begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boot {
    /// Straight to the guest.
    Normal,
    /// In the firmware: OVMF's setup screen (Esc is pressed until it shows), or
    /// SeaBIOS's boot menu prompt, which waits [`BIOS_MENU_WAIT`] for the user's Esc
    /// (SeaBIOS has no setup screen, and a second Esc closes its menu).
    Firmware,
}

/// How long OVMF shows its boot prompt on Power On to Firmware, in milliseconds,
/// while Esc is pressed.
const UEFI_MENU_WAIT: u16 = 5_000;

/// How long SeaBIOS waits for Esc on Power On to Firmware, in milliseconds.
pub const BIOS_MENU_WAIT: u16 = 60_000;

/// How long, and how often, Esc is pressed on Power On to Firmware: OVMF stays on its
/// setup screen however often it is pressed there.
const ESC_FOR: Duration = Duration::from_secs(30);
const ESC_EVERY: Duration = Duration::from_millis(200);

/// How long, from QEMU's start, Space is pressed on an install's first boot: past the
/// firmware and Windows' "Press any key to boot from CD or DVD" (about 5 seconds), and
/// well before Setup shows anything a key could change.
const PRESS_FOR: Duration = Duration::from_secs(25);
const PRESS_EVERY: Duration = Duration::from_millis(500);

/// Why a template can't be started or changed.
pub const TEMPLATE: &str = "this VM is a template, which is never started or changed: clone it, or convert it back to a VM";

fn io(path: &Path, error: &std::io::Error) -> LaunchError {
    LaunchError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}

/// A running VM. Dropping it kills QEMU and swtpm if they still run, so no process is
/// ever left behind by a crash in vmcraft's own code.
#[derive(Debug)]
pub struct RunningVm {
    qemu: Child,
    /// What it holds on this host, if it is isolated ([`crate::isolation`]).
    hold: Option<crate::isolation::Hold>,
    /// The threads already pinned: [`RunningVm::repin`] moves only new ones.
    pinned: Vec<u32>,
    /// Its cgroup, with its CPU weight and limit, when the service can give it one
    /// ([`crate::isolation::cgroup`]); removed once its processes are gone.
    cpu_group: Option<PathBuf>,
    /// The helper's socket, when the VM has a cache and bandwidth group there
    /// ([`crate::isolation::cache`]); it is removed when the VM goes.
    cache_group: Option<PathBuf>,
    /// The helper's socket, when the host's programs are kept off the VM's cores
    /// ([`crate::isolation::host_cores`]); they get them back when the VM goes.
    host_cores_kept: Option<PathBuf>,
    /// The SR-IOV virtual functions its adapters have; given back when the VM goes,
    /// after QEMU (a field, so dropped after [`Drop::drop`]'s body ends QEMU).
    functions: Option<crate::isolation::sr_iov::Functions>,
    swtpm: Option<Child>,
    /// Each shared folder's virtiofsd ([`crate::virtiofs`]).
    virtiofsd: Vec<Child>,
    qmp: Client<UnixStream>,
    runtime_dir: PathBuf,
    /// Each disk's id and the QEMU node at the top of its chain: the image the VM writes
    /// to. A snapshot of the running VM puts a new node on top.
    disk_nodes: Vec<(String, String)>,
    /// The named networks (private, host-only, ...) the VM's adapters are on.
    networks: Vec<String>,
    /// Port forwards Connect now added to the running VM's own NAT, as (adapter, guest
    /// port, host port); they last as long as this QEMU.
    connect_forwards: Vec<(String, u16, u16)>,
    /// Whether QEMU runs its D-Bus display, so [`RunningVm::open_display`] can work.
    dbus_display: bool,
    /// The serial port's socket ([`RunningVm::open_serial`]).
    serial_socket: PathBuf,
    /// QEMU's VNC server's socket ([`RunningVm::open_vnc`]).
    vnc_socket: PathBuf,
    /// What the guest agent last said about the guest tools, kept while it stays
    /// connected ([`crate::tools_status`]).
    tools_seen: Option<crate::tools_status::Seen>,
    /// The guest's clock being set after its memory was restored, if it was.
    clock: Option<crate::clock::ClockSync>,
    /// The host's USB devices given to the VM ([`crate::usb_attach`]).
    usb: Vec<AttachedUsb>,
    /// How QEMU runs the guest: KVM or emulation.
    accel: cmdline::Accel,
    /// The Hyper-V enlightenment set it started with ([`cmdline::HYPERV_SET`]), which
    /// a saved state records.
    hyperv: u32,
    /// The device layout it started with ([`cmdline::DEVICE_LAYOUT`], or a saved
    /// state's): a state saved now records it.
    layout: u32,
    /// The version of the QEMU it runs on, which a snapshot with memory records: an
    /// older QEMU can't load the memory.
    qemu_version: Option<(u32, u32)>,
    /// How QEMU does each disk's I/O, by disk id: a snapshot's overlay gets the same.
    disk_io: Vec<(String, cmdline::DiskIo)>,
    /// The adapters whose cable is pulled out ([`RunningVm::set_link`]), by id.
    links_down: Vec<String>,
    /// The VM's own log for this run ([`crate::vm_log`]); `Drop` writes its end.
    log: crate::vm_log::VmLog,
    /// Whether vmcraft asked QEMU to stop or killed it, so the log can tell that from
    /// QEMU ended by something outside.
    stopping: bool,
    /// The VM's folder, for finding the running VM a command names.
    root: PathBuf,
    /// Held while this process owns the VM; see [`is_owned_elsewhere`]. Released after
    /// `Drop` has removed the runtime folder.
    _lock: File,
}

/// One disk's or drive's reads and writes since QEMU started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockStats {
    /// The device's id: a disk's or drive's id in the spec.
    pub id: String,
    pub read_bytes: u64,
    pub written_bytes: u64,
}

/// A host USB device the VM has: QEMU's `usb-host` device on the VM's USB controller,
/// opened from a file set holding the device the network helper opened.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AttachedUsb {
    pub port: String,
    pub bus: u16,
    pub address: u16,
    pub vendor: String,
    pub product: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    pub name: String,
    /// QEMU's id for the device.
    #[serde(skip)]
    pub qdev: String,
    /// The file set holding the open device.
    #[serde(skip)]
    pub fdset: u64,
}

/// QEMU's id for the host USB device at `port`: `usbhost-2-1.4`.
pub fn usb_qdev(port: &str) -> String {
    format!("usbhost-{port}")
}

/// The named networks `spec`'s adapters are on, each once.
fn named_networks(spec: &VmSpec) -> Vec<String> {
    let mut names: Vec<String> = spec
        .nics
        .iter()
        .filter_map(|nic| net::Mode::of(&nic.network).map(|(_, name)| name.to_owned()))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// What the bridged adapters have ([`crate::Engine::prepare_networks`]): the macvtaps
/// the network helper opened, which QEMU inherits, by adapter id, and the SR-IOV
/// virtual functions it gave ([`crate::isolation::sr_iov`]).
#[derive(Debug, Default)]
pub struct AdapterDevices {
    pub fds: Vec<(String, OwnedFd)>,
    pub functions: Option<crate::isolation::sr_iov::Functions>,
}

/// What preparing a VM's networks gave ([`crate::Engine::prepare_networks`]): warnings
/// that don't stop it, and the open devices of its bridged adapters.
#[derive(Debug, Default)]
pub struct Prepared {
    pub warnings: Vec<String>,
    pub devices: AdapterDevices,
}

/// Starts the VM in `bundle`. A suspended VM is started with [`resume`] instead.
pub fn start(bundle: &Bundle, host: &Host) -> Result<RunningVm, LaunchError> {
    start_with(bundle, host, AdapterDevices::default())
}

/// [`start`], with the open devices of the VM's bridged adapters.
pub fn start_with(
    bundle: &Bundle,
    host: &Host,
    devices: AdapterDevices,
) -> Result<RunningVm, LaunchError> {
    if bundle.suspended()?.is_some() {
        return Err(LaunchError::Suspended);
    }
    launch(bundle, host, None, devices, Boot::Normal)
}

/// [`start_with`], starting in the firmware ([`Boot::Firmware`]).
pub fn start_to_firmware(
    bundle: &Bundle,
    host: &Host,
    devices: AdapterDevices,
) -> Result<RunningVm, LaunchError> {
    if bundle.suspended()?.is_some() {
        return Err(LaunchError::Suspended);
    }
    launch(bundle, host, None, devices, Boot::Firmware)
}

/// Starts the suspended VM in `bundle` from its saved state, and leaves it paused: the
/// caller discards the saved state (so it can never be loaded twice) and then calls
/// [`RunningVm::cont`].
pub fn resume(bundle: &Bundle, host: &Host) -> Result<RunningVm, LaunchError> {
    resume_with(bundle, host, AdapterDevices::default())
}

/// [`resume`], with the open devices of the VM's bridged adapters.
pub fn resume_with(
    bundle: &Bundle,
    host: &Host,
    devices: AdapterDevices,
) -> Result<RunningVm, LaunchError> {
    let info = bundle.suspended()?.ok_or(LaunchError::NotSuspended)?;
    if !cmdline::loadable_layout(info.devices) {
        return Err(LaunchError::OtherDevices);
    }
    if let Some(has) = host.qemu_version
        && has < info.qemu
    {
        return Err(LaunchError::SavedByNewer {
            saved: format!("{}.{}", info.qemu.0, info.qemu.1),
            has: format!("{}.{}", has.0, has.1),
        });
    }
    let memory = bundle
        .suspend_memory_path()
        .ok_or(LaunchError::NotSuspended)?;
    let saved = Saved {
        hyperv: info.hyperv,
        layout: info.devices,
    };
    start_from_state_with(bundle, host, &memory, saved, devices)
}

/// What a saved state (a suspend's, or a snapshot's memory) ran with, which QEMU must
/// start with again to load it: its Hyper-V enlightenment set
/// ([`cmdline::HYPERV_SET`]) and device layout ([`cmdline::DEVICE_LAYOUT`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Saved {
    pub hyperv: u32,
    pub layout: u32,
}

/// Starts the VM in `bundle` from the saved state in `file` (a suspend's, or a
/// snapshot's memory) and leaves it paused; [`RunningVm::cont`] lets it run. The disks
/// must be as they were when the state was saved, and `saved` what it recorded.
pub fn start_from_state(
    bundle: &Bundle,
    host: &Host,
    file: &Path,
    saved: Saved,
) -> Result<RunningVm, LaunchError> {
    start_from_state_with(bundle, host, file, saved, AdapterDevices::default())
}

/// [`start_from_state`], with the open devices of the VM's bridged adapters.
pub fn start_from_state_with(
    bundle: &Bundle,
    host: &Host,
    file: &Path,
    saved: Saved,
    devices: AdapterDevices,
) -> Result<RunningVm, LaunchError> {
    if !cmdline::loadable_layout(saved.layout) {
        return Err(LaunchError::OtherDevices);
    }
    let mut vm = launch(bundle, host, Some(saved), devices, Boot::Normal)?;
    vm.load_state(file, bundle.spec().memory_mib)?;
    Ok(vm)
}

/// Starts QEMU for the VM in `bundle`: afresh when `saved` is `None`, else waiting for
/// a saved state that ran with that Hyper-V enlightenment set and device layout.
fn launch(
    bundle: &Bundle,
    host: &Host,
    saved: Option<Saved>,
    devices: AdapterDevices,
    boot: Boot,
) -> Result<RunningVm, LaunchError> {
    let incoming = saved.is_some();
    let mut devices = devices;
    // A saved state has its bridged adapters, never a virtual function: any given go
    // back. Otherwise they are given back if the start fails, or once the VM stops.
    let functions = devices.functions.take().filter(|_| !incoming);
    let spec = bundle.spec();
    let uefi = matches!(spec.firmware, SpecFirmware::Uefi { .. });
    let to_firmware = boot == Boot::Firmware && !incoming;
    if spec.template {
        return Err(LaunchError::Template);
    }
    bundle.verify_files()?;

    let qemu_program = host
        .qemu_for(spec.arch)
        .ok_or(LaunchError::MissingProgram("QEMU"))?;
    check_qemu_version(qemu_program, spec)?;

    let firmware = match spec.firmware {
        SpecFirmware::Uefi { secure_boot } => Some(
            firmware::select(
                &host.firmware,
                spec.arch,
                &cmdline::machine_type(spec),
                secure_boot,
            )
            .ok_or(LaunchError::NoFirmware { secure_boot })?,
        ),
        SpecFirmware::Bios {} => None,
    };
    let uefi_vars = bundle.uefi_vars_path();
    if let (Some(firmware), Some(vars)) = (firmware, &uefi_vars) {
        create_vars_file(&firmware.vars_template, vars)?;
    }

    let (runtime_dir, lock) = prepare_runtime_dir(&host.runtime_root, spec)?;
    // The cores, node and huge pages an isolated VM holds: released with the lock.
    let hold = crate::isolation::take(host, spec, &runtime_dir).map_err(LaunchError::Isolation)?;
    let pinned = hold.as_ref().is_some_and(|hold| !hold.cores.is_empty());
    let qmp_socket = runtime_dir.join("qmp.sock");
    let tpm_socket = runtime_dir.join("swtpm.sock");
    let agent_socket = runtime_dir.join(AGENT_SOCKET);

    // An unattended Windows install in progress: its answer disk, made afresh from the
    // bundle's record and the keyring, and on its first boot (never a resume) the key
    // presses that start Setup. The disk holds the password: it is removed with the
    // runtime folder when the VM stops, and here if the start fails.
    let install = match spec.guest.family {
        spec::GuestFamily::Windows => {
            crate::windows_install::state(bundle)?.filter(|state| !state.finished)
        }
        _ => None,
    };
    let answer_disk = match &install {
        Some(state) => {
            let image = crate::windows_install::answer_disk(host, bundle, state)?;
            let path = runtime_dir.join(ANSWER_DISK);
            write_private_file(&path, &image)?;
            Some(path)
        }
        // A Windows installed by hand onto a virtio disk: a disk that only tells Setup
        // where virtio-win's drivers are, in the answer disk's place (UI.24). Without a
        // free SATA port for it, Setup's "Load driver" still finds them.
        None if crate::windows_install::wants_drivers_disk(host, bundle)
            && cmdline::answer_drive(spec).is_ok() =>
        {
            let image = crate::windows_install::drivers_disk(spec)?;
            let path = runtime_dir.join(ANSWER_DISK);
            write_private_file(&path, &image)?;
            log::info!(
                "the VM {} starts with the drivers disk for Windows Setup",
                spec.id
            );
            Some(path)
        }
        None => None,
    };
    let mut answers_guard = RemoveOnDrop(answer_disk.clone());
    // The key pressed through the second monitor: Enter on an install's first boot,
    // Esc on a UEFI VM's Power On to Firmware.
    let key = if to_firmware {
        uefi.then_some("esc")
    } else {
        install
            .as_ref()
            .is_some_and(|state| !state.first_boot_done && !incoming)
            .then_some("ret")
    };
    let keys_socket = key.map(|_| runtime_dir.join(KEYS_SOCKET));

    let swtpm = match bundle.tpm_dir() {
        Some(state) => Some(start_swtpm(host, &state, &tpm_socket, &runtime_dir)?),
        None => None,
    };
    // From here on, a failure must not leave swtpm running.
    let mut guard = ChildGuard(swtpm);
    // Nor virtiofsd: one per shared folder, each serving its socket before QEMU starts.
    let mut shares = ChildrenGuard(Vec::new());
    let mut virtiofs_sockets = Vec::new();
    if !spec.shared_folders.is_empty() {
        let program = host
            .virtiofsd
            .as_deref()
            .ok_or(LaunchError::MissingProgram("virtiofsd"))?;
        let read_only =
            spec.shared_folders.iter().any(|f| f.read_only) && virtiofsd_offers_read_only(program);
        for (index, folder) in spec.shared_folders.iter().enumerate() {
            let path = crate::virtiofs::host_folder(folder)?;
            if folder.read_only && !read_only {
                return Err(crate::virtiofs::ShareError::NoReadOnly {
                    name: folder.name.clone(),
                }
                .into());
            }
            let socket = runtime_dir.join(crate::virtiofs::socket_name(index));
            let log = runtime_dir.join(crate::virtiofs::log_name(index));
            shares.0.push(start_virtiofsd(
                program,
                &path,
                &socket,
                &log,
                folder.read_only,
            )?);
            virtiofs_sockets.push(socket);
        }
    }

    // Encrypted disks: their key from the keyring, in a private file QEMU reads at its
    // start, removed when this function returns (QEMU has read it by then) or fails.
    let disk_key = if crate::encryption::encrypted(spec) {
        let key = crate::encryption::key(host, spec).map_err(LaunchError::Encryption)?;
        let path = runtime_dir.join(crate::encryption::KEY_FILE);
        let _ = std::fs::remove_file(&path);
        crate::encryption::write_key_file(&path, &key).map_err(|e| io(&path, &e))?;
        Some(path)
    } else {
        None
    };
    let _key_guard = RemoveOnDrop(disk_key.clone());

    // A linked clone's chains go on into its template's bundle.
    let disk_chains = crate::linked::full_chains(bundle, &host.library)?;
    let disk_ssd: Vec<bool> = spec
        .disks
        .iter()
        .zip(&disk_chains)
        .map(|(disk, chain)| match disk.report_ssd {
            SsdReport::On => true,
            SsdReport::Off => false,
            // Unknown storage is reported as a spinning disk, the safe choice.
            SsdReport::Automatic => chain
                .first()
                .and_then(|file| host::is_on_ssd(file))
                .unwrap_or(false),
        })
        .collect();
    let disk_io = vec![
        cmdline::DiskIo {
            io_uring: host.io_uring,
        };
        spec.disks.len()
    ];
    let chosen_firmware = firmware;
    let ssd_reported = disk_ssd.clone();
    let accel = host.accel_for(spec.arch);
    let facts = logging::host::Facts::read();
    let hyperv = saved.map_or_else(
        || cmdline::hyperv_set_for(facts.kernel.as_deref()),
        |saved| saved.hyperv,
    );
    let layout = saved.map_or(cmdline::DEVICE_LAYOUT, |saved| saved.layout);
    let args = cmdline::qemu_args(&Launch {
        spec,
        disk_chains,
        disk_ssd,
        disk_io: disk_io.clone(),
        firmware,
        uefi_vars,
        tpm_socket: spec.tpm.then(|| tpm_socket.clone()),
        qmp_socket: qmp_socket.clone(),
        agent_socket,
        serial_socket: runtime_dir.join(SERIAL_SOCKET),
        vnc_socket: runtime_dir.join(VNC_SOCKET),
        seed: bundle.seed_path()?,
        answer_disk: answer_disk.clone(),
        keys_socket: keys_socket.clone(),
        functions: functions
            .as_ref()
            .map(|held| {
                held.list()
                    .iter()
                    .map(|f| (f.nic.clone(), f.address.clone()))
                    .collect()
            })
            .unwrap_or_default(),
        adapter_fds: devices
            .fds
            .iter()
            .map(|(adapter, fd)| (adapter.clone(), fd.as_raw_fd()))
            .collect(),
        switch_dir: host.switch_dir(),
        qemu_version: host.qemu_version,
        dbus_display: host.dbus_display,
        vdagent: host.vdagent,
        monitor_objects: host.monitor_objects,
        vhost_net: host.vhost_net,
        audio: host.audio,
        accel,
        host_virtualization: facts.virtualization,
        sandbox: host.sandbox,
        incoming,
        paused: pinned && !incoming,
        hold: hold.as_ref(),
        hyperv,
        layout,
        boot_menu_wait: to_firmware.then_some(if uefi { UEFI_MENU_WAIT } else { BIOS_MENU_WAIT }),
        virtiofs_sockets,
        disk_key,
    })?;

    // The run's own log in the VM's folder, opened before QEMU starts so a start that
    // fails is in it too.
    let mut vm_log = crate::vm_log::VmLog::open(bundle.root());
    crate::vm_log::header(
        &mut vm_log,
        &crate::vm_log::Start {
            bundle,
            host,
            qemu: qemu_program,
            args: &args,
            incoming,
            firmware: chosen_firmware,
            disk_ssd: &ssd_reported,
            accel,
        },
    );

    let qemu_log = runtime_dir.join("qemu.log");
    let log = File::create(&qemu_log).map_err(|e| io(&qemu_log, &e))?;
    // QEMU inherits the devices under the numbers on its command line: they stay open
    // across exec only without close-on-exec. Ours close once QEMU has started. A
    // process another thread starts in that moment inherits them too, keeping the
    // macvtap open until it exits: only vmcraft's own tools (qemu-img, swtpm, ssh).
    for (adapter, fd) in &devices.fds {
        rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::empty()).map_err(|e| {
            LaunchError::Network(format!("can't hand {adapter}'s device to QEMU: {e}"))
        })?;
    }
    let qemu = Command::new(qemu_program)
        .args(&args)
        // Own process group: Ctrl+C in a terminal must reach vmcraft, which shuts the
        // guest down, not kill QEMU outright. Dropping the RunningVm still kills it.
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .map_err(|e| LaunchError::Start {
            program: "QEMU",
            message: e.to_string(),
        });
    drop(devices);
    let mut qemu = match qemu {
        Ok(qemu) => qemu,
        Err(e) => {
            vm_log.write(
                log::Level::Error,
                crate::vm_log::Source::Vmcraft,
                &format!("the start failed: {e}"),
            );
            return Err(e);
        }
    };
    vm_log.write(
        log::Level::Info,
        crate::vm_log::Source::Vmcraft,
        &format!("QEMU started (process {})", qemu.id()),
    );
    let mut helpers = vec![qemu.id()];
    helpers.extend(guard.0.as_ref().map(Child::id));
    helpers.extend(shares.0.iter().map(Child::id));
    let cpu_group = cpu_group(host, spec, &helpers, &mut vm_log);

    let qmp = match connect_qmp(&mut qemu, &qmp_socket, &qemu_log) {
        Ok(qmp) => qmp,
        Err(e) => {
            let _ = qemu.kill();
            let status = qemu.wait().ok();
            vm_log.write(
                log::Level::Error,
                crate::vm_log::Source::Vmcraft,
                &format!("the start failed: {e}"),
            );
            end_log(&mut vm_log, &runtime_dir, status, true);
            return Err(e);
        }
    };
    if let (Some(keys), Some(key)) = (keys_socket, key) {
        let (press_for, every) = if key == "esc" {
            (ESC_FOR, ESC_EVERY)
        } else {
            (PRESS_FOR, PRESS_EVERY)
        };
        std::thread::spawn(move || press_key(&keys, key, press_for, every));
    }
    let disk_nodes = spec
        .disks
        .iter()
        .enumerate()
        .map(|(index, disk)| (disk.id.clone(), cmdline::disk_node(index)))
        .collect();
    // Started: the answer disk now goes with the runtime folder.
    answers_guard.0 = None;
    let mut vm = RunningVm {
        hold,
        pinned: Vec::new(),
        cpu_group,
        cache_group: None,
        host_cores_kept: None,
        functions,
        qemu,
        swtpm: guard.0.take(),
        virtiofsd: std::mem::take(&mut shares.0),
        qmp,
        serial_socket: runtime_dir.join(SERIAL_SOCKET),
        vnc_socket: runtime_dir.join(VNC_SOCKET),
        tools_seen: None,
        clock: None,
        usb: Vec::new(),
        accel,
        hyperv,
        layout,
        qemu_version: host.qemu_version,
        disk_io: spec
            .disks
            .iter()
            .map(|disk| disk.id.clone())
            .zip(disk_io)
            .collect(),
        links_down: Vec::new(),
        stopping: false,
        runtime_dir,
        disk_nodes,
        networks: named_networks(spec),
        connect_forwards: Vec::new(),
        dbus_display: host.dbus_display,
        log: vm_log,
        root: bundle.root().to_path_buf(),
        _lock: lock,
    };
    // An isolated VM's threads go to its cores before the guest runs: QEMU started
    // paused, and a resumed VM stays paused until its caller lets it run.
    if pinned {
        if let Err(why) = vm.pin(host) {
            vm.log.write(
                log::Level::Error,
                crate::vm_log::Source::Vmcraft,
                &format!("the start failed: {why}"),
            );
            return Err(LaunchError::Isolation(why));
        }
        if let Err(why) = vm.share_cache(host, spec.id) {
            vm.log.write(
                log::Level::Error,
                crate::vm_log::Source::Vmcraft,
                &format!("the start failed: {why}"),
            );
            return Err(LaunchError::Isolation(why));
        }
        vm.keep_host_off(host, spec);
        if !incoming {
            vm.cont()?;
        }
    }
    // Adapters not connected at power on start with their cable out; a resumed VM's
    // saved state keeps the links it had.
    if !incoming {
        for nic in spec.nics.iter().filter(|nic| !nic.connect_at_power_on) {
            if let Err(e) = vm.set_link(&nic.id, false) {
                vm.log.write(
                    log::Level::Warn,
                    crate::vm_log::Source::Vmcraft,
                    &format!("adapter {} couldn't be left unplugged: {e}", nic.id),
                );
            }
        }
    }
    Ok(vm)
}

/// Puts QEMU and its helpers (`pids`) in a cgroup of the VM's own with its CPU weight
/// and limit, when this process runs in a delegated service. A VM that asks for a
/// weight or limit and can't have one still starts, and its log says why.
fn cpu_group(
    host: &Host,
    spec: &VmSpec,
    pids: &[u32],
    vm_log: &mut crate::vm_log::VmLog,
) -> Option<PathBuf> {
    use crate::isolation::cgroup;
    let isolation = &spec.isolation;
    let asked = isolation.cpu_weight.is_some() || isolation.cpu_limit_percent.is_some();
    let share = cgroup::Share {
        weight: isolation.cpu_weight.unwrap_or(cgroup::DEFAULT_WEIGHT),
        limit_percent: isolation.cpu_limit_percent,
    };
    let joined = cgroup::prepare(&host.sysfs, &host.procfs)
        .and_then(|root| cgroup::join(&root, spec.id, share, pids));
    match joined {
        Ok(group) => {
            if asked {
                vm_log.write(
                    log::Level::Info,
                    crate::vm_log::Source::Vmcraft,
                    &format!(
                        "CPU weight {}{}",
                        share.weight,
                        share
                            .limit_percent
                            .map_or_else(String::new, |percent| format!(
                                ", limited to {percent}% of one host CPU"
                            ))
                    ),
                );
            }
            Some(group)
        }
        Err(why) => {
            if asked {
                vm_log.write(
                    log::Level::Warn,
                    crate::vm_log::Source::Vmcraft,
                    &format!("the CPU weight and limit are off: {why}"),
                );
            } else {
                log::debug!("VM {} has no cgroup of its own: {why}", spec.id);
            }
            None
        }
    }
}

/// The end of a run's log: its helpers' error output, how QEMU ended and the running
/// time. The runtime folder still holds the helpers' output files.
fn end_log(
    log: &mut crate::vm_log::VmLog,
    runtime_dir: &Path,
    status: Option<ExitStatus>,
    asked: bool,
) {
    use crate::vm_log::{Source, output_level, tail};
    let mut outputs = vec![("qemu", runtime_dir.join("qemu.log"))];
    outputs.push(("swtpm", runtime_dir.join("swtpm.log")));
    if let Ok(entries) = fs::read_dir(runtime_dir) {
        let mut shares: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("virtiofs-") && name.ends_with(".log"))
            })
            .collect();
        shares.sort();
        outputs.extend(shares.into_iter().map(|path| ("virtiofsd", path)));
    }
    for (program, path) in outputs {
        let Some(text) = tail(&path) else {
            continue;
        };
        log.write(
            log::Level::Info,
            Source::Vmcraft,
            &format!("{program}'s error output:"),
        );
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            log.write(output_level(line), Source::Program(program), line);
        }
    }
    let (level, words) = crate::vm_log::ending(status, asked);
    log.write(level, Source::Vmcraft, &words);
    let seconds = log.running_time().as_secs();
    log.write(
        log::Level::Info,
        Source::Vmcraft,
        &format!("stopped after {}", logging::running_time(seconds)),
    );
}

impl RunningVm {
    /// What the VM holds on this host, if it is isolated.
    pub fn hold(&self) -> Option<&crate::isolation::Hold> {
        self.hold.as_ref()
    }

    /// Its cgroup, when it has one of its own.
    pub fn cpu_group(&self) -> Option<&Path> {
        self.cpu_group.as_deref()
    }

    /// Whether it has a cache and bandwidth group.
    pub fn has_cache_group(&self) -> bool {
        self.cache_group.is_some()
    }

    /// Moves threads QEMU or its helpers made since the VM was pinned (such as KVM's
    /// own worker, made when a virtual CPU first runs, which inherits that CPU's
    /// pinning) to the emulator core, or the VM's own cores without one. Nothing for a
    /// VM that isn't pinned. Called by the engine between commands.
    pub fn repin(&mut self, procfs: &Path) {
        let Some(hold) = &self.hold else {
            return;
        };
        if self.pinned.is_empty() {
            return;
        }
        let mut processes = vec![self.qemu.id()];
        processes.extend(self.swtpm.as_ref().map(Child::id));
        processes.extend(self.virtiofsd.iter().map(Child::id));
        let new: Vec<u32> = processes
            .iter()
            .flat_map(|pid| crate::isolation::pin::tasks(procfs, *pid))
            .filter(|task| !self.pinned.contains(task))
            .collect();
        if new.is_empty() {
            return;
        }
        let others = hold.emulator.clone().unwrap_or_else(|| hold.cores.concat());
        let pins: Vec<crate::isolation::pin::Pin> = new
            .iter()
            .map(|task| crate::isolation::pin::Pin {
                thread: *task,
                cpus: others.clone(),
            })
            .collect();
        match crate::isolation::pin::apply(&pins) {
            Ok(()) => self.pinned.extend(new),
            Err(why) => self.log.write(
                log::Level::Warn,
                crate::vm_log::Source::Vmcraft,
                &format!("a new QEMU thread couldn't be pinned: {why}"),
            ),
        }
    }

    /// Pins the VM's threads to the cores it holds: each virtual CPU to its own host
    /// thread, QEMU's other threads and its helpers' (swtpm, virtiofsd) to the emulator
    /// core, or to the VM's own cores when it has none. Writes what went where to the
    /// VM's log.
    fn pin(&mut self, host: &Host) -> Result<(), String> {
        let Some(hold) = self.hold.clone() else {
            return Ok(());
        };
        let reply = self
            .qmp
            .execute_raw("query-cpus-fast", serde_json::json!({}))
            .map_err(|e| format!("QEMU didn't list its virtual CPUs: {e}"))?;
        let vcpus = crate::isolation::pin::vcpu_threads(&reply)?;
        let mut processes = vec![self.qemu.id()];
        processes.extend(self.swtpm.as_ref().map(Child::id));
        processes.extend(self.virtiofsd.iter().map(Child::id));
        let tasks: Vec<u32> = processes
            .iter()
            .flat_map(|pid| crate::isolation::pin::tasks(&host.procfs, *pid))
            .collect();
        let plan = crate::isolation::pin::plan(&vcpus, &tasks, &hold)?;
        crate::isolation::pin::apply(&plan)?;
        self.pinned = plan.iter().map(|pin| pin.thread).collect();
        for line in crate::isolation::pin::describe(&vcpus, &hold) {
            self.log
                .write(log::Level::Info, crate::vm_log::Source::Vmcraft, &line);
        }
        Ok(())
    }

    /// Gives the VM its cache and bandwidth group, when its hold has one: a share in
    /// proportion to its cores (and emulator core), with QEMU and its helpers in it.
    /// Threads they make later inherit it.
    fn share_cache(&mut self, host: &Host, vm: uuid::Uuid) -> Result<(), String> {
        let Some(hold) = self.hold.as_ref().filter(|hold| hold.cache_share) else {
            return Ok(());
        };
        let cores = hold.cores.len() + usize::from(hold.emulator.is_some());
        let report = isolation::Report::read(&isolation::Roots {
            sys: host.sysfs.clone(),
            proc: host.procfs.clone(),
        });
        let number = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let mut pids = vec![self.qemu.id()];
        pids.extend(self.swtpm.as_ref().map(Child::id));
        pids.extend(self.virtiofsd.iter().map(Child::id));
        let reply = crate::isolation::cache::join(
            &host.netd_socket,
            vm,
            number(cores),
            number(report.cores.len()),
            pids,
        )
        .map_err(|e| format!("its cache and bandwidth share couldn't be made: {e}"))?;
        self.cache_group = Some(host.netd_socket.clone());
        let cache = reply
            .get("cache")
            .and_then(serde_json::Value::as_str)
            .map_or_else(String::new, |mask| format!(" cache ways {mask}"));
        let bandwidth = reply
            .get("bandwidth")
            .and_then(serde_json::Value::as_u64)
            .map_or_else(String::new, |cap| format!(" memory bandwidth {cap}"));
        self.log.write(
            log::Level::Info,
            crate::vm_log::Source::Vmcraft,
            &format!("cache and bandwidth group:{cache}{bandwidth}"),
        );
        Ok(())
    }

    /// Keeps the host's own programs off the VM's cores, when an administrator turned
    /// that on: QEMU and its helpers move to a systemd scope of their own, and the
    /// host's slices are limited to the other cores. A VM it fails for still runs on
    /// its own cores, and its log says why the host's programs aren't kept off them.
    fn keep_host_off(&mut self, host: &Host, spec: &VmSpec) {
        let Some(hold) = self.hold.as_ref().filter(|hold| !hold.cores.is_empty()) else {
            return;
        };
        let mut cpus = hold.cores.concat();
        cpus.extend(hold.emulator.iter().flatten());
        let mut pids = vec![self.qemu.id()];
        pids.extend(self.swtpm.as_ref().map(Child::id));
        pids.extend(self.virtiofsd.iter().map(Child::id));
        let asked = crate::isolation::host_cores::Keep {
            vm: spec.id,
            pids,
            cpus,
            weight: spec.isolation.cpu_weight,
            limit_percent: spec.isolation.cpu_limit_percent,
        };
        match crate::isolation::host_cores::keep(&host.netd_socket, asked) {
            Ok(None) => {}
            Ok(Some(reply)) => {
                self.host_cores_kept = Some(host.netd_socket.clone());
                let host_cpus = reply
                    .get("host_cpus")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?");
                self.log.write(
                    log::Level::Info,
                    crate::vm_log::Source::Vmcraft,
                    &format!("the host's own programs are kept to CPUs {host_cpus}"),
                );
            }
            Err(why) => self.log.write(
                log::Level::Warn,
                crate::vm_log::Source::Vmcraft,
                &format!("the host's own programs couldn't be kept off this VM's cores: {why}"),
            ),
        }
    }

    /// Writes QEMU's events since the last call to the VM's log, with QEMU's own times.
    /// Never waits: called by the engine's reaper and before the VM goes.
    pub fn record_events(&mut self) {
        let Ok(events) = self.qmp.poll_events() else {
            return;
        };
        for event in events {
            let (level, text) = crate::vm_log::event(&event.name, &event.data);
            let at = crate::vm_log::event_time(event.seconds, event.microseconds);
            self.log
                .write_at(at, level, crate::vm_log::Source::Event, &text);
        }
    }

    /// Writes a line to the VM's log.
    pub fn log(&mut self, level: log::Level, source: crate::vm_log::Source, text: &str) {
        self.log.write(level, source, text);
    }

    /// The VM's folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A new peer-to-peer D-Bus connection to QEMU's display, for a console: vmcraft
    /// makes a socket pair, hands QEMU one end over QMP (`getfd`, then `add_client`
    /// with `@dbus-display`) and returns the other. Each call gives a connection of its
    /// own; QEMU serves `org.qemu.Display1` on it. Nothing is listening anywhere, so
    /// only whoever holds the returned socket reaches the display.
    pub fn open_display(&mut self) -> Result<UnixStream, LaunchError> {
        use std::os::fd::AsFd;

        if !self.dbus_display {
            return Err(LaunchError::NoDisplay);
        }
        let (ours, qemus) = UnixStream::pair().map_err(|e| io(&self.runtime_dir, &e))?;
        self.qmp.execute_with_fd(
            "getfd",
            serde_json::json!({"fdname": DISPLAY_FD}),
            qemus.as_fd(),
        )?;
        drop(qemus);
        self.qmp.execute(&add_client {
            protocol: "@dbus-display".into(),
            fdname: DISPLAY_FD.into(),
            skipauth: None,
            tls: None,
        })?;
        Ok(ours)
    }

    /// Gives QEMU a copy of open file `fd` in a new file set, labelled `opaque`, and
    /// returns the set's id: QEMU opens it as `/dev/fdset/<id>` (an opened USB device,
    /// [`crate::usb_access`]). The set goes when nothing in QEMU uses it any more.
    pub fn add_fd(
        &mut self,
        fd: std::os::fd::BorrowedFd<'_>,
        opaque: &str,
    ) -> Result<u64, LaunchError> {
        let added =
            self.qmp
                .execute_with_fd("add-fd", serde_json::json!({"opaque": opaque}), fd)?;
        added
            .get("fdset-id")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| LaunchError::Qmp(qmp::QmpError::Io("add-fd gave no file set".into())))
    }

    /// The host USB devices the VM has.
    pub fn usb(&self) -> &[AttachedUsb] {
        &self.usb
    }

    /// Gives the VM the device the network helper opened, described by `device`: QEMU
    /// takes a copy of it into a file set and opens that as a `usb-host` device on the
    /// VM's USB controller. Our copy is closed when this returns.
    pub fn attach_usb(
        &mut self,
        opened: crate::usb_access::Opened,
        device: &usb::Device,
    ) -> Result<&AttachedUsb, LaunchError> {
        use std::os::fd::AsFd;
        let qdev = usb_qdev(&opened.port);
        let fdset = self.add_fd(opened.device.as_fd(), &format!("usb {}", opened.port))?;
        drop(opened.device);
        let added = self.qmp.execute_raw(
            "device_add",
            serde_json::json!({
                "driver": "usb-host",
                "id": qdev,
                "bus": format!("{}.0", crate::cmdline::USB_CONTROLLER),
                "hostdevice": crate::usb_access::fdset_path(fdset),
            }),
        );
        if let Err(error) = added {
            let _ = self
                .qmp
                .execute_raw("remove-fd", serde_json::json!({"fdset-id": fdset}));
            return Err(error.into());
        }
        self.usb.retain(|u| u.port != opened.port);
        self.usb.push(AttachedUsb {
            port: opened.port,
            bus: opened.bus,
            address: opened.address,
            vendor: opened.vendor,
            product: opened.product,
            serial: device.serial.clone(),
            name: device.display_name(),
            qdev,
            fdset,
        });
        self.usb
            .last()
            .ok_or_else(|| LaunchError::Network("the attached device went missing".into()))
    }

    /// Takes the host USB device at `port` away from the VM (it may already be gone,
    /// unplugged). Returns what it was, or `None` when the VM didn't have it.
    pub fn detach_usb(&mut self, port: &str) -> Result<Option<AttachedUsb>, LaunchError> {
        let Some(index) = self.usb.iter().position(|u| u.port == port) else {
            return Ok(None);
        };
        let attached = self.usb.remove(index);
        let deleted = self
            .qmp
            .execute_raw("device_del", serde_json::json!({"id": attached.qdev}));
        // The file set goes once nothing in QEMU uses it.
        let _ = self
            .qmp
            .execute_raw("remove-fd", serde_json::json!({"fdset-id": attached.fdset}));
        match deleted {
            Ok(_) => Ok(Some(attached)),
            // Already gone from QEMU (the device was unplugged): nothing to undo.
            Err(QmpError::Command { class, .. }) if class == "DeviceNotFound" => Ok(Some(attached)),
            Err(error) => {
                self.usb.insert(index, attached);
                Err(error.into())
            }
        }
    }

    /// A connection to the VM's serial port (COM1), for a terminal: what the guest
    /// writes there comes out of it, and what is written to it the guest reads. QEMU
    /// serves one connection at a time; another waits until the first closes.
    pub fn open_serial(&self) -> Result<UnixStream, LaunchError> {
        UnixStream::connect(&self.serial_socket).map_err(|e| io(&self.serial_socket, &e))
    }

    /// A connection to QEMU's VNC server, for a console where QEMU has no D-Bus
    /// display (and, later, the remote console). The server shares the screen between
    /// every connection, so other VNC viewers of the user's can show it too.
    pub fn open_vnc(&self) -> Result<UnixStream, LaunchError> {
        UnixStream::connect(&self.vnc_socket).map_err(|e| io(&self.vnc_socket, &e))
    }

    /// The path of QEMU's VNC server's socket ([`open_vnc`](Self::open_vnc)).
    pub fn vnc_socket(&self) -> &Path {
        &self.vnc_socket
    }

    /// Whether QEMU runs with its D-Bus display, so [`open_display`](Self::open_display)
    /// can give a console.
    pub fn has_display(&self) -> bool {
        self.dbus_display
    }

    /// The QMP connection, for commands this type doesn't wrap.
    pub fn qmp(&mut self) -> &mut Client<UnixStream> {
        &mut self.qmp
    }

    /// The QEMU node the VM writes `disk` to.
    pub fn top_node(&self, disk: &str) -> Option<&str> {
        self.disk_nodes
            .iter()
            .find(|(id, _)| id == disk)
            .map(|(_, node)| node.as_str())
    }

    /// Records that `node` is now at the top of `disk`'s chain.
    pub fn set_top_node(&mut self, disk: &str, node: String) {
        if let Some(entry) = self.disk_nodes.iter_mut().find(|(id, _)| id == disk) {
            entry.1 = node;
        }
    }

    /// QEMU's process id.
    /// The named networks the VM's adapters are on.
    pub fn networks(&self) -> &[String] {
        &self.networks
    }

    /// The host port of a forward Connect now added to `adapter`'s NAT for `guest_port`.
    pub fn connect_forward(&self, adapter: &str, guest_port: u16) -> Option<u16> {
        self.connect_forwards
            .iter()
            .find(|(a, g, _)| a == adapter && *g == guest_port)
            .map(|(_, _, host)| *host)
    }

    /// Adds a TCP forward from `127.0.0.1:host_port` to `guest_port` on `adapter`'s NAT
    /// (QEMU's user networking) while the VM runs; it isn't saved in the spec. `adapter`
    /// is a spec device id, which never needs quoting.
    pub fn add_connect_forward(
        &mut self,
        adapter: &str,
        guest_port: u16,
        host_port: u16,
    ) -> Result<(), LaunchError> {
        if !spec::is_device_id(adapter) {
            return Err(LaunchError::Network(format!(
                "{adapter:?} is not an adapter id"
            )));
        }
        let line = format!("hostfwd_add {adapter} tcp:127.0.0.1:{host_port}-:{guest_port}");
        let reply = self.qmp.execute_raw(
            "human-monitor-command",
            serde_json::json!({"command-line": line}),
        )?;
        // The monitor answers nothing on success and its message on failure.
        match reply.as_str().map(str::trim) {
            None | Some("") => {
                self.connect_forwards
                    .push((adapter.to_owned(), guest_port, host_port));
                Ok(())
            }
            Some(message) => Err(LaunchError::Network(format!(
                "QEMU couldn't forward port {host_port}: {}",
                message.chars().take(200).collect::<String>()
            ))),
        }
    }

    pub fn pid(&self) -> u32 {
        self.qemu.id()
    }

    /// swtpm's process id, for VMs with a TPM.
    pub fn swtpm_pid(&self) -> Option<u32> {
        self.swtpm.as_ref().map(Child::id)
    }

    /// Whether QEMU has exited (for example because the guest shut down).
    pub fn has_exited(&mut self) -> bool {
        !matches!(self.qemu.try_wait(), Ok(None))
    }

    /// Whether QEMU ends within `limit`, checked every 20 ms: after its QMP connection
    /// closed, the process may still be on its way out.
    pub fn exits_within(&mut self, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        loop {
            if self.has_exited() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    pub fn status(&mut self) -> Result<StatusInfo, LaunchError> {
        Ok(self.qmp.execute(&query_status {})?)
    }

    /// Whether a program in the guest has the guest agent's port open: the agent is
    /// most likely running. Asks QEMU, never the guest, so it doesn't wait.
    pub fn agent_connected(&mut self) -> Result<bool, LaunchError> {
        self.port_open(cmdline::AGENT_CHARDEV)
    }

    /// Whether a program in the guest (spice-vdagent) has the clipboard agent's port
    /// open, so the clipboard can be shared. Asks QEMU, never the guest.
    pub fn clipboard_agent_connected(&mut self) -> Result<bool, LaunchError> {
        self.port_open(cmdline::CLIPBOARD_CHARDEV)
    }

    /// Whether the guest has the port behind `chardev` open.
    fn port_open(&mut self, chardev: &str) -> Result<bool, LaunchError> {
        let chardevs = self
            .qmp
            .execute_raw("query-chardev", serde_json::json!({}))?;
        Ok(chardevs
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c.get("label").and_then(serde_json::Value::as_str) == Some(chardev))
            .and_then(|c| c.get("frontend-open"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false))
    }

    /// Sets the guest's clock to the host's through the guest agent, on a thread of its
    /// own: for a VM whose memory was just restored (a resume or a revert).
    pub fn sync_clock(&mut self) {
        let socket = self.agent_socket();
        let connect = crate::transfer::connector(&socket);
        // The agent's socket is in the VM's runtime folder, removed when it stops.
        let alive = move || socket.exists();
        self.clock = Some(crate::clock::ClockSync::start(
            connect,
            alive,
            crate::clock::Pace::default(),
        ));
    }

    /// How setting the clock went, if it was set this run.
    pub fn clock(&self) -> Option<&crate::clock::ClockSync> {
        self.clock.as_ref()
    }

    /// What the guest agent last said about the guest tools, if it said anything since
    /// it connected.
    pub fn tools_seen(&self) -> Option<&crate::tools_status::Seen> {
        self.tools_seen.as_ref()
    }

    /// Keeps (or with `None` forgets) what the guest agent said about the tools.
    pub fn set_tools_seen(&mut self, seen: Option<crate::tools_status::Seen>) {
        self.tools_seen = seen;
    }

    /// The guest agent's socket, for sessions of their own ([`crate::transfer`]).
    pub fn agent_socket(&self) -> PathBuf {
        self.runtime_dir.join(AGENT_SOCKET)
    }

    /// A session with the guest agent; each call waits up to `timeout` for the guest.
    pub fn guest_agent(&self, timeout: Duration) -> Result<GuestAgent<UnixStream>, LaunchError> {
        Ok(GuestAgent::connect_unix(
            &self.runtime_dir.join(AGENT_SOCKET),
            timeout,
        )?)
    }

    /// What is in the tools drive ([`cmdline::TOOLS_DRIVE`]): an image's path, or
    /// `None` when empty.
    pub fn tools_media(&mut self) -> Result<Option<PathBuf>, LaunchError> {
        self.media(cmdline::TOOLS_DRIVE).map_err(|e| match e {
            LaunchError::NoDrive(_) => LaunchError::NoToolsDrive,
            e => e,
        })
    }

    /// Puts the image at `image` in the tools drive, read-only, in place of whatever
    /// was there; a guest's tray lock doesn't stop it.
    pub fn insert_tools(&mut self, image: &Path) -> Result<(), LaunchError> {
        self.tools_media()?;
        self.change_medium(cmdline::TOOLS_DRIVE, image)
    }

    /// Empties the tools drive, even when the guest locked its tray.
    pub fn eject_tools(&mut self) -> Result<(), LaunchError> {
        self.tools_media()?;
        self.eject_drive(cmdline::TOOLS_DRIVE)
    }

    /// How QEMU runs the guest.
    pub fn accel(&self) -> cmdline::Accel {
        self.accel
    }

    /// The Hyper-V enlightenment set QEMU started with ([`cmdline::HYPERV_SET`]): a
    /// state saved now records it.
    pub fn hyperv(&self) -> u32 {
        self.hyperv
    }

    /// The device layout QEMU started with ([`cmdline::DEVICE_LAYOUT`], or that of
    /// the saved state it loaded): a state saved now records it.
    pub fn layout(&self) -> u32 {
        self.layout
    }

    /// The version of the QEMU the VM runs on, when it is known.
    pub fn qemu_version(&self) -> Option<(u32, u32)> {
        self.qemu_version
    }

    /// How QEMU does disk `id`'s I/O ([`cmdline::DiskIo`]).
    pub fn disk_io(&self, id: &str) -> cmdline::DiskIo {
        self.disk_io
            .iter()
            .find(|(disk, _)| disk == id)
            .map(|(_, io)| *io)
            .unwrap_or_default()
    }

    /// Plugs adapter `nic`'s cable in (`up`) or pulls it out (QMP `set_link`): the guest
    /// sees its link go up or down, as with a real cable.
    pub fn set_link(&mut self, nic: &str, up: bool) -> Result<(), LaunchError> {
        // A virtual function's link is the host card's: the helper sets it.
        if let Some(functions) = self.functions.as_ref().filter(|f| f.get(nic).is_some()) {
            functions.link(nic, up).map_err(LaunchError::Network)?;
        } else {
            self.qmp
                .execute_raw("set_link", serde_json::json!({"name": nic, "up": up}))?;
        }
        self.links_down.retain(|down| down != nic);
        if !up {
            self.links_down.push(nic.to_owned());
        }
        Ok(())
    }

    /// The SR-IOV virtual functions the VM's adapters have, if any.
    pub fn functions(&self) -> Option<&crate::isolation::sr_iov::Functions> {
        self.functions.as_ref().filter(|f| !f.is_empty())
    }

    /// Whether adapter `nic`'s cable is plugged in (as it is at each start).
    pub fn link_up(&self, nic: &str) -> bool {
        !self.links_down.iter().any(|down| down == nic)
    }

    /// The bytes each disk and drive has read and written since QEMU started, by device
    /// id, from QMP `query-blockstats`. QEMU's answer is hostile: entries that aren't
    /// read as expected are left out.
    pub fn block_stats(&mut self) -> Result<Vec<BlockStats>, LaunchError> {
        let answer = self.qmp.execute_raw(
            "query-blockstats",
            serde_json::json!({"query-nodes": false}),
        )?;
        Ok(answer
            .as_array()
            .into_iter()
            .flatten()
            .take(64)
            .filter_map(|entry| {
                let qdev = entry.get("qdev")?.as_str()?;
                let id = qdev
                    .trim_end_matches("/virtio-backend")
                    .rsplit('/')
                    .next()?
                    .chars()
                    .take(64)
                    .collect::<String>();
                let stats = entry.get("stats")?;
                Some(BlockStats {
                    id,
                    read_bytes: stats.get("rd_bytes")?.as_u64()?,
                    written_bytes: stats.get("wr_bytes")?.as_u64()?,
                })
            })
            .collect())
    }

    /// What is in CD/DVD drive `drive` (its device id): an image's path, or `None` when
    /// empty. QEMU's answer is hostile: only the drive's own entry is read.
    pub fn media(&mut self, drive: &str) -> Result<Option<PathBuf>, LaunchError> {
        let blocks = self.qmp.execute_raw("query-block", serde_json::json!({}))?;
        let found = blocks
            .as_array()
            .into_iter()
            .flatten()
            .find(|block| {
                block
                    .get("qdev")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|qdev| qdev_is(qdev, drive))
            })
            .ok_or_else(|| LaunchError::NoDrive(drive.to_owned()))?;
        Ok(found
            .get("inserted")
            .and_then(|inserted| inserted.get("file"))
            .and_then(serde_json::Value::as_str)
            .filter(|file| file.len() <= 4096 && !file.contains('\0'))
            .map(PathBuf::from))
    }

    /// Puts the image at `image` in drive `drive`, read-only, in place of whatever was
    /// there; a guest's tray lock doesn't stop it, and the guest sees the change.
    pub fn change_medium(&mut self, drive: &str, image: &Path) -> Result<(), LaunchError> {
        let filename = image
            .to_str()
            .ok_or(LaunchError::BadPath(image.to_owned(), "not UTF-8"))?;
        // QEMU drains the guest's disk I/O before it swaps the medium.
        self.qmp.execute_raw_within(
            "blockdev-change-medium",
            serde_json::json!({"id": drive, "filename": filename,
                               "format": "raw", "read-only-mode": "read-only",
                               "force": true}),
            SLOW_QMP_TIMEOUT,
        )?;
        Ok(())
    }

    /// Empties drive `drive`, even when the guest locked its tray. An empty drive stays
    /// as it is.
    pub fn eject_drive(&mut self, drive: &str) -> Result<(), LaunchError> {
        if self.media(drive)?.is_none() {
            return Ok(());
        }
        self.qmp.execute_raw_within(
            "eject",
            serde_json::json!({"id": drive, "force": true}),
            SLOW_QMP_TIMEOUT,
        )?;
        Ok(())
    }

    /// Stops the guest's CPUs; its state stays in memory.
    pub fn pause(&mut self) -> Result<(), LaunchError> {
        // QEMU drains and flushes every disk before it answers.
        self.qmp
            .execute_raw_within("stop", serde_json::json!({}), SLOW_QMP_TIMEOUT)?;
        Ok(())
    }

    /// Presses Ctrl+Alt+Del in the guest (QMP `send-key`), which a host keyboard can't
    /// send without the host taking it first.
    pub fn send_ctrl_alt_del(&mut self) -> Result<(), LaunchError> {
        self.qmp.execute_raw(
            "send-key",
            serde_json::json!({"keys": [
                {"type": "qcode", "data": "ctrl"},
                {"type": "qcode", "data": "alt"},
                {"type": "qcode", "data": "delete"},
            ]}),
        )?;
        Ok(())
    }

    /// Restarts the VM's virtual hardware at once (QMP `system_reset`), without asking
    /// the guest: like a computer's reset button.
    pub fn reset(&mut self) -> Result<(), LaunchError> {
        self.qmp
            .execute_raw("system_reset", serde_json::json!({}))?;
        Ok(())
    }

    /// Has QEMU write a PNG picture of the VM's first display to `file` (QMP
    /// `screendump`); QEMU itself creates the file, so it goes in the VM's private
    /// runtime folder first.
    pub fn screendump(&mut self, file: &Path) -> Result<(), LaunchError> {
        let filename = file
            .to_str()
            .ok_or_else(|| LaunchError::BadPath(file.to_owned(), "the path is not UTF-8"))?;
        self.qmp.execute_raw(
            "screendump",
            serde_json::json!({"filename": filename, "format": "png"}),
        )?;
        Ok(())
    }

    /// Lets a paused guest run again.
    pub fn cont(&mut self) -> Result<(), LaunchError> {
        self.qmp.execute_raw("cont", serde_json::json!({}))?;
        Ok(())
    }

    /// Saves the paused VM's memory and device state to `file` (QEMU creates it, mode
    /// 0600) and waits until it is complete. The VM stays paused.
    pub fn save_state(&mut self, file: &Path, memory_mib: u64) -> Result<(), LaunchError> {
        let uri = file_uri(file)?;
        // The default speed limit is for networks; this is a local file.
        self.qmp.execute_raw(
            "migrate-set-parameters",
            serde_json::json!({"max-bandwidth": 1_u64 << 40}),
        )?;
        self.qmp.execute_raw_within(
            "migrate",
            serde_json::json!({"uri": uri}),
            SLOW_QMP_TIMEOUT,
        )?;
        self.wait_for_state(memory_mib, true)
    }

    /// Loads a saved state into a VM started with `incoming` and waits until it is in.
    fn load_state(&mut self, file: &Path, memory_mib: u64) -> Result<(), LaunchError> {
        let uri = file_uri(file)?;
        self.qmp
            .execute_raw("migrate-incoming", serde_json::json!({"uri": uri}))?;
        self.wait_for_state(memory_mib, false)
    }

    /// Waits for a save (`saving`) or load to finish: a minute, plus a second per 50 MiB
    /// of memory, at most. A save that takes longer is cancelled.
    fn wait_for_state(&mut self, memory_mib: u64, saving: bool) -> Result<(), LaunchError> {
        let deadline = Instant::now() + Duration::from_secs(60_u64.saturating_add(memory_mib / 50));
        loop {
            // The save's last step flushes the disks while QEMU holds its main loop, so
            // a reply may be slow; the whole save still ends at `deadline`.
            let left = deadline
                .saturating_duration_since(Instant::now())
                .max(QMP_TIMEOUT);
            let reply = self.qmp.execute_raw_within(
                "query-migrate",
                serde_json::json!({}),
                left.min(SLOW_QMP_TIMEOUT),
            )?;
            match reply.get("status").and_then(serde_json::Value::as_str) {
                Some("completed") => return Ok(()),
                Some("failed" | "cancelled") => {
                    let why = reply
                        .get("error-desc")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("no reason given");
                    return Err(LaunchError::State(why.chars().take(500).collect()));
                }
                _ => {}
            }
            if self.has_exited() {
                return Err(LaunchError::State("QEMU stopped".into()));
            }
            if Instant::now() >= deadline {
                if saving {
                    let _ = self
                        .qmp
                        .execute_raw("migrate_cancel", serde_json::json!({}));
                }
                return Err(LaunchError::State("it took too long".into()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Presses the virtual power button; the guest decides whether to shut down.
    pub fn request_shutdown(&mut self) -> Result<(), LaunchError> {
        self.qmp.execute(&system_powerdown {})?;
        Ok(())
    }

    /// Waits up to `timeout` for QEMU to exit; `None` if it is still running.
    pub fn wait_exit(&mut self, timeout: Duration) -> Result<Option<ExitStatus>, LaunchError> {
        wait_child(&mut self.qemu, timeout).map_err(|e| io(&self.runtime_dir, &e))
    }

    /// Turns the VM off at once, like pulling the plug: asks QEMU to quit, and kills it
    /// if it doesn't.
    pub fn power_off(mut self) -> Result<ExitStatus, LaunchError> {
        self.stopping = true;
        // QEMU may close the connection before or after replying to quit.
        if !matches!(self.qmp.execute(&quit {}), Ok(_) | Err(QmpError::Closed)) {
            let _ = self.qemu.kill();
        }
        let status = match self.wait_exit(EXIT_TIMEOUT)? {
            Some(status) => status,
            None => {
                let _ = self.qemu.kill();
                self.qemu.wait().map_err(|e| io(&self.runtime_dir, &e))?
            }
        };
        self.stop_swtpm();
        self.stop_virtiofsd();
        Ok(status)
    }

    /// virtiofsd exits when QEMU disconnects; any that hasn't is killed.
    fn stop_virtiofsd(&mut self) {
        for mut child in self.virtiofsd.drain(..) {
            if !matches!(wait_child(&mut child, EXIT_TIMEOUT), Ok(Some(_))) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    /// The process ids of the shared folders' virtiofsd.
    pub fn virtiofsd_pids(&self) -> Vec<u32> {
        self.virtiofsd.iter().map(Child::id).collect()
    }

    fn stop_swtpm(&mut self) {
        if let Some(swtpm) = &mut self.swtpm {
            // swtpm was started with --terminate, so it exits when QEMU disconnects.
            if !matches!(wait_child(swtpm, EXIT_TIMEOUT), Ok(Some(_))) {
                let _ = swtpm.kill();
                let _ = swtpm.wait();
            }
        }
        self.swtpm = None;
    }
}

impl Drop for RunningVm {
    fn drop(&mut self) {
        self.record_events();
        if matches!(self.qemu.try_wait(), Ok(None)) {
            self.log.write(
                log::Level::Warn,
                crate::vm_log::Source::Vmcraft,
                "QEMU was still running: vmcraft ends it",
            );
            self.stopping = true;
            let _ = self.qemu.kill();
            let _ = self.qemu.wait();
        }
        let status = self.qemu.try_wait().ok().flatten();
        end_log(&mut self.log, &self.runtime_dir, status, self.stopping);
        if let Some(mut swtpm) = self.swtpm.take()
            && matches!(swtpm.try_wait(), Ok(None))
        {
            let _ = swtpm.kill();
            let _ = swtpm.wait();
        }
        drop(ChildrenGuard(std::mem::take(&mut self.virtiofsd)));
        if let Some(group) = self.cpu_group.take() {
            crate::isolation::cgroup::remove(&group);
        }
        if let (Some(socket), Some(hold)) = (self.cache_group.take(), &self.hold) {
            crate::isolation::cache::leave(&socket, hold.vm);
        }
        if let (Some(socket), Some(hold)) = (self.host_cores_kept.take(), &self.hold) {
            crate::isolation::host_cores::release(&socket, hold.vm);
        }
        let _ = fs::remove_dir_all(&self.runtime_dir);
    }
}

/// Kills child processes still running on drop, unless they have been taken.
struct ChildrenGuard(Vec<Child>);

impl Drop for ChildrenGuard {
    fn drop(&mut self) {
        for child in &mut self.0 {
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// Kills a child process on drop unless it has been taken.
struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_child(child: &mut Child, timeout: Duration) -> std::io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn check_qemu_version(program: &Path, spec: &VmSpec) -> Result<(), LaunchError> {
    let has = host::qemu_version(program).ok_or(LaunchError::Start {
        program: "QEMU",
        message: "could not read its version".into(),
    })?;
    let needs = host::parse_qemu_version(&format!("version {}", spec.machine.version)).ok_or(
        LaunchError::Start {
            program: "QEMU",
            message: "the spec's machine version is unreadable".into(),
        },
    )?;
    if needs > has {
        return Err(LaunchError::QemuTooOld {
            needs: spec.machine.version.clone(),
            has: format!("{}.{}", has.0, has.1),
        });
    }
    Ok(())
}

/// Gives a new UEFI VM its own copy of the firmware's variables template.
fn create_vars_file(template: &Path, vars: &Path) -> Result<(), LaunchError> {
    match fs::symlink_metadata(vars) {
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(io(vars, &e)),
    }
    if let Some(parent) = vars.parent() {
        fs::create_dir_all(parent).map_err(|e| io(parent, &e))?;
    }
    let mut source = File::open(template).map_err(|e| io(template, &e))?;
    let mut copy = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(vars)
        .map_err(|e| io(vars, &e))?;
    std::io::copy(&mut source, &mut copy).map_err(|e| io(vars, &e))?;
    Ok(())
}

/// Whether a process owns the VM `id` under `runtime_root`: it holds the VM's lock
/// file. QMP serves one client at a time, so only that process can control the VM.
///
/// Probing the QMP socket instead would hang: QEMU accepts nothing while its client is
/// connected, so probes fill the listen queue and the next `connect` blocks.
pub fn is_owned_elsewhere(runtime_root: &Path, id: &uuid::Uuid) -> bool {
    let path = runtime_root.join(id.to_string()).join(LOCK_FILE);
    File::open(path).is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
}

const LOCK_FILE: &str = "lock";

/// A private folder for this VM's sockets and logs, and its lock, taken here so two
/// starts can't race. Stale sockets from a crash are removed, but not if a QEMU still
/// answers on them (its vmcraft process died, so nothing holds the lock).
fn prepare_runtime_dir(root: &Path, spec: &VmSpec) -> Result<(PathBuf, File), LaunchError> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = root.join(spec.id.to_string());
    for folder in [root, dir.as_path()] {
        if let Some(text) = folder.to_str()
            && text.contains(',')
        {
            return Err(LaunchError::BadPath(
                folder.to_path_buf(),
                "the runtime folder's path contains a comma",
            ));
        }
        host::ensure_private_dir(folder).map_err(|e| io(folder, &e))?;
    }
    let lock_path = dir.join(LOCK_FILE);
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
        .map_err(|e| io(&lock_path, &e))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(LaunchError::AlreadyRunning),
        Err(TryLockError::Error(e)) => return Err(io(&lock_path, &e)),
    }
    let qmp_socket = dir.join("qmp.sock");
    if UnixStream::connect(&qmp_socket).is_ok() {
        return Err(LaunchError::AlreadyRunning);
    }
    for name in [
        "qmp.sock",
        "swtpm.sock",
        AGENT_SOCKET,
        SERIAL_SOCKET,
        VNC_SOCKET,
        KEYS_SOCKET,
        ANSWER_DISK,
    ] {
        let path = dir.join(name);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(io(&path, &e)),
        }
    }
    // virtiofsd's sockets and PID files from a run that didn't clean up.
    for entry in fs::read_dir(&dir).map_err(|e| io(&dir, &e))?.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(crate::virtiofs::is_leftover)
        {
            let path = entry.path();
            fs::remove_file(&path).map_err(|e| io(&path, &e))?;
        }
    }
    Ok((dir, lock))
}

fn start_swtpm(
    host: &Host,
    state: &Path,
    socket: &Path,
    runtime_dir: &Path,
) -> Result<Child, LaunchError> {
    let program = host
        .swtpm
        .as_deref()
        .ok_or(LaunchError::MissingProgram("swtpm"))?;
    fs::create_dir_all(state).map_err(|e| io(state, &e))?;
    let log_path = runtime_dir.join("swtpm.log");
    let log = File::create(&log_path).map_err(|e| io(&log_path, &e))?;
    let socket_text = socket
        .to_str()
        .ok_or(LaunchError::BadPath(socket.to_path_buf(), "not UTF-8"))?;
    // swtpm has no escape for commas in option values, so its state folder is given as
    // its working folder (`dir=.`) and the socket lives in the runtime folder, whose
    // path was checked to have no comma.
    let mut child = Command::new(program)
        .current_dir(state)
        .args([
            "socket",
            "--tpm2",
            "--terminate",
            "--tpmstate",
            "dir=.,mode=0600",
        ])
        .arg("--ctrl")
        .arg(format!("type=unixio,path={socket_text},mode=0600"))
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .map_err(|e| LaunchError::Start {
            program: "swtpm",
            message: e.to_string(),
        })?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if socket.exists() {
            return Ok(child);
        }
        if let Ok(Some(_)) = child.try_wait() {
            let mut log = log_tail(&log_path);
            if host.swtpm_rules_missing && log.contains("Permission denied") {
                log.push_str(SWTPM_RULES_HINT);
            }
            return Err(LaunchError::Exited {
                program: "swtpm",
                log,
            });
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(LaunchError::Timeout("swtpm"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Said when swtpm is refused its files and the setup's rules for it are missing.
pub const SWTPM_RULES_HINT: &str = " This computer's AppArmor profile for swtpm doesn't allow the TPM's files here yet: run the system setup again (host.setup), which adds the rules.";

/// Whether `program` (virtiofsd) can share a folder read-only.
pub fn virtiofsd_offers_read_only(program: &Path) -> bool {
    Command::new(program)
        .arg("--help")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| crate::virtiofs::offers_read_only(&String::from_utf8_lossy(&out.stdout)))
}

/// Starts virtiofsd sharing `folder` on `socket`, and waits for it to listen.
fn start_virtiofsd(
    program: &Path,
    folder: &Path,
    socket: &Path,
    log_path: &Path,
    read_only: bool,
) -> Result<Child, LaunchError> {
    let log = File::create(log_path).map_err(|e| io(log_path, &e))?;
    let mut child = Command::new(program)
        .args(crate::virtiofs::args(folder, socket, read_only))
        // Its own process group, as QEMU's: a terminal's Ctrl+C is vmcraft's to handle.
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .map_err(|e| LaunchError::Start {
            program: "virtiofsd",
            message: e.to_string(),
        })?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if socket.exists() {
            return Ok(child);
        }
        if let Ok(Some(_)) = child.try_wait() {
            return Err(LaunchError::Exited {
                program: "virtiofsd",
                log: log_tail(log_path),
            });
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(LaunchError::Timeout("virtiofsd"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Presses `key` (a QEMU qcode) `every` so often for `press_for` through QMP at
/// `socket`. Stops early when QEMU goes away.
///
/// Enter, on an install's first boot, answers Windows' "Press any key to boot from CD
/// or DVD" and then, on media that show it (Windows Server's, with the serial
/// console's "EMS Enabled" entry), Windows Boot Manager's menu: any other key would
/// stop its countdown and leave it waiting, while Enter starts its first entry, Setup.
/// Esc, on Power On to Firmware, opens OVMF's setup screen.
fn press_key(socket: &Path, key: &str, press_for: Duration, every: Duration) {
    let deadline = Instant::now() + press_for;
    let mut client = None;
    while Instant::now() < deadline {
        if client.is_none() {
            client = Client::connect_unix(socket, QMP_TIMEOUT).ok();
        }
        if let Some(qmp) = client.as_mut() {
            let pressed = qmp.execute_raw(
                "send-key",
                serde_json::json!({"keys": [{"type": "qcode", "data": key}]}),
            );
            if pressed.is_err() {
                return;
            }
        }
        std::thread::sleep(every);
    }
}

/// Writes `bytes` to a new file at `path`, readable by this user only.
pub(crate) fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), LaunchError> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let _ = fs::remove_file(path);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| io(path, &e))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| io(path, &e))
}

/// Removes a file when dropped: one that must not outlive a failed start.
struct RemoveOnDrop(Option<PathBuf>);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

fn connect_qmp(
    qemu: &mut Child,
    socket: &Path,
    log: &Path,
) -> Result<Client<UnixStream>, LaunchError> {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Ok(Some(_)) = qemu.try_wait() {
            return Err(LaunchError::Exited {
                program: "QEMU",
                log: log_tail(log),
            });
        }
        if socket.exists() {
            match Client::connect_unix(socket, QMP_TIMEOUT) {
                Ok(client) => return Ok(client),
                Err(QmpError::Io(_)) => {}
                // QEMU opens the socket before it checks the rest of its command line,
                // so a connection that drops usually means QEMU is exiting with an
                // error: report that, with its log.
                Err(e) => {
                    if let Ok(Some(_)) = wait_child(qemu, Duration::from_secs(2)) {
                        return Err(LaunchError::Exited {
                            program: "QEMU",
                            log: log_tail(log),
                        });
                    }
                    return Err(e.into());
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(LaunchError::Timeout("QEMU"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `file:<path>`, the URI QEMU saves a state to or loads it from (QEMU 8.2 or newer).
fn file_uri(file: &Path) -> Result<String, LaunchError> {
    let path = file.to_str().ok_or_else(|| LaunchError::Io {
        path: file.to_owned(),
        message: "not valid UTF-8; vmcraft needs UTF-8 paths".into(),
    })?;
    Ok(format!("file:{path}"))
}

/// The end of a log file, for error messages.
fn log_tail(path: &Path) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let length = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(length.saturating_sub(LOG_TAIL)));
    let mut bytes = Vec::new();
    let _ = file.take(LOG_TAIL).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

/// Whether `qdev`, from `query-block`, names the tools drive: its id, or its QOM path.
/// Whether QEMU's `qdev` (an id, or a QOM path ending in one) names device `id`.
fn qdev_is(qdev: &str, id: &str) -> bool {
    let path = qdev.trim_end_matches("/virtio-backend");
    path == id || path.ends_with(&format!("/{id}"))
}
