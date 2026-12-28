//! What this host offers: QEMU and its tools, KVM, firmware, a private runtime folder.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use spec::Arch;
use vm_core::branding::{DIR_NAME, NETWORK_HELPER};

use crate::cmdline::Accel;
use crate::firmware::{self, Firmware};

/// Programs and settings found on this host.
#[derive(Debug, Clone)]
pub struct Host {
    pub qemu_x86_64: Option<PathBuf>,
    pub qemu_aarch64: Option<PathBuf>,
    pub qemu_img: Option<PathBuf>,
    /// The installed QEMU's version, used to pin new VMs' machine version.
    pub qemu_version: Option<(u32, u32)>,
    /// The q35 machine versions this QEMU offers from [`OLDEST_QEMU`] on, newest
    /// first: what a new VM can be made compatible with ([`Host::machine_choices`]).
    pub machine_versions: Vec<(u32, u32)>,
    /// The machine versions QEMU marks deprecated: they still run, but a later QEMU
    /// drops them (QEMU removes a machine version about six years after its release).
    pub deprecated_machines: Vec<(u32, u32)>,
    /// Whether QEMU has its D-Bus display (`-display dbus`), which the console uses. On
    /// Debian and Ubuntu it comes in `qemu-system-modules-opengl`; without it VMs run
    /// headless.
    pub dbus_display: bool,
    /// The render node of the GPU that draws VMs' 3D graphics ([`find_graphics_3d`]), or
    /// why this computer can't.
    pub graphics_3d: Result<PathBuf, String>,
    /// Whether QEMU has its clipboard agent (the `qemu-vdagent` chardev, built only
    /// with spice-protocol's headers): without it VMs run without clipboard sharing.
    pub vdagent: bool,
    /// Whether QEMU makes monitors as objects (`-object monitor-qmp`, QEMU 11.x), which
    /// replace the deprecated `-mon`.
    pub monitor_objects: bool,
    /// Whether QEMU can pass host USB devices through (its `usb-host` device, built
    /// only with libusb): without it, USB devices can't be connected to VMs.
    pub usb_host: bool,
    /// The devices kept for VMs imported from other VM software (M7.5b) that this QEMU
    /// was built without (some distributions leave them out), by QEMU's name.
    pub missing_imported_devices: Vec<String>,
    /// Whether QEMU can do disk I/O with io_uring ([`has_io_uring`]); else it uses its
    /// thread pool.
    pub io_uring: bool,
    /// Where QEMU plays the guests' sound: the sound server this user runs, when QEMU
    /// can talk to it.
    pub audio: Audio,
    pub swtpm: Option<PathBuf>,
    /// AppArmor confines swtpm here (Ubuntu, Debian) and the setup hasn't added the
    /// rules VMs' TPMs need, so their sockets and state are refused (M0.4).
    pub swtpm_rules_missing: bool,
    /// virtiofsd, for shared folders ([`crate::virtiofs`]): a separate program, installed
    /// like QEMU. Distributions put it outside the PATH (`/usr/libexec`).
    pub virtiofsd: Option<PathBuf>,
    pub firmware: Vec<Firmware>,
    /// Whether `/dev/kvm` can be opened by this user.
    pub kvm: bool,
    /// Whether `/dev/vhost-net` can be opened by this user (the `kvm` group, as
    /// vmcraft's first run sets up): taps and macvtaps then move packets in the
    /// kernel (vhost-net) instead of through QEMU.
    pub vhost_net: bool,
    /// For each baseline CPU model ([`BASELINES`]), the features this host's KVM can't
    /// give a guest of it, as QEMU says (`query-cpu-definitions`): an empty list means
    /// the model runs whole here. `None` when QEMU couldn't be asked (no KVM, no QEMU).
    pub cpu_baselines: Option<BTreeMap<String, Vec<String>>>,
    /// Where sysfs is (`/sys`): the host's USB devices are read there. Tests use a
    /// folder of their own.
    pub sysfs: PathBuf,
    /// Where procfs is (`/proc`): the isolation report reads it. Tests use a folder of
    /// their own.
    pub procfs: PathBuf,
    /// Run QEMU under its seccomp sandbox.
    pub sandbox: bool,
    /// Where per-VM sockets and logs go while a VM runs (private to this user).
    pub runtime_root: PathBuf,
    /// The library file ([`crate::library`]).
    pub library: PathBuf,
    /// Where the New VM form puts VMs unless told otherwise: `~/vmcraft`.
    pub vm_folder: PathBuf,
    /// Where downloaded catalog images are kept ([`crate::download`]): the folder the
    /// user chose ([`Host::find_image_cache`]), else `~/.cache/vmcraft/images`.
    pub image_cache: PathBuf,
    /// Whether the user chose [`Host::image_cache`]. A chosen folder is never made:
    /// when it is missing (a drive not connected), downloads say so.
    pub image_cache_chosen: bool,
    /// The image cache folder when the user chose none.
    pub image_cache_default: PathBuf,
    /// The programs' logs folder ([`logging::folder`]): `~/.local/state/vmcraft/logs`.
    /// Tests use a folder of their own.
    pub logs: PathBuf,
    /// The host's network registry ([`net::Networks`]).
    pub networks: PathBuf,
    /// The network helper's socket, while its service runs.
    pub netd_socket: PathBuf,
    /// The network helper's program, for the setup to install: beside this program,
    /// else on `PATH`.
    pub netd_program: Option<PathBuf>,
    /// polkit's `pkexec`, which the setup runs the installer with.
    pub pkexec: Option<PathBuf>,
    /// Where the user's secrets (the SSH key for Connect now) are kept.
    pub secrets: Secrets,
    /// This host's own settings file ([`crate::guest_tools::HostSettings`]).
    pub settings: PathBuf,
    /// The folders searched for a virtio-win ISO when the user chose none.
    pub virtio_win_dirs: Vec<PathBuf>,
    /// The virtio-win ISO for Windows guests, or why there is none
    /// ([`Host::find_virtio_win`]).
    pub virtio_win: Result<crate::guest_tools::VirtioWin, String>,
}

/// Where a host keeps the user's secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Secrets {
    /// The OS keyring (the Secret Service on Linux).
    Keyring,
    /// Private files in a folder: for tests, which must never touch the user's keyring.
    Folder(PathBuf),
    /// None: making an SSH key fails with an explanation.
    Unavailable,
}

impl Secrets {
    /// The store, or why there is none.
    pub fn store(&self) -> Result<Box<dyn secrets::SecretStore>, secrets::SecretError> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Keyring => Ok(Box::new(secrets::SecretService::new(
                vm_core::branding::APP_ID,
            ))),
            #[cfg(not(target_os = "linux"))]
            Self::Keyring => Err(secrets::SecretError::Unavailable(
                "not on this host yet".into(),
            )),
            Self::Folder(dir) => Ok(Box::new(secrets::FolderStore::new(dir.clone()))),
            Self::Unavailable => Err(secrets::SecretError::Unavailable(
                "none was set up for this host".into(),
            )),
        }
    }
}

impl Host {
    /// Looks at this host.
    pub fn detect() -> Self {
        let qemu_x86_64 = find_program("qemu-system-x86_64");
        let machines = qemu_x86_64
            .as_deref()
            .map(machine_versions)
            .unwrap_or_default();
        let devices = qemu_x86_64.as_deref().and_then(device_list);
        Self {
            qemu_version: qemu_x86_64.as_deref().and_then(qemu_version),
            machine_versions: machines.0,
            deprecated_machines: machines.1,
            dbus_display: qemu_x86_64.as_deref().is_some_and(has_dbus_display),
            graphics_3d: find_graphics_3d(
                qemu_x86_64
                    .as_deref()
                    .zip(devices.as_deref())
                    .is_some_and(|(program, devices)| has_graphics_3d(program, devices)),
                Path::new("/dev/dri"),
            ),
            vdagent: qemu_x86_64.as_deref().is_some_and(has_vdagent),
            monitor_objects: qemu_x86_64.as_deref().is_some_and(has_monitor_objects),
            usb_host: devices.as_deref().is_some_and(lists_usb_host),
            missing_imported_devices: devices.as_deref().map_or_else(Vec::new, missing_imported),
            io_uring: find_program("qemu-img")
                .as_deref()
                .is_some_and(has_io_uring),
            audio: qemu_x86_64.as_deref().map_or(Audio::None, |program| {
                pick_audio(
                    &audio_drivers(program),
                    std::env::var_os("XDG_RUNTIME_DIR")
                        .map(PathBuf::from)
                        .filter(|dir| dir.is_absolute())
                        .as_deref(),
                    std::env::var_os("PIPEWIRE_REMOTE").is_some(),
                    std::env::var_os("PULSE_SERVER").is_some(),
                )
            }),
            cpu_baselines: qemu_x86_64.as_deref().and_then(cpu_baselines),
            qemu_x86_64,
            qemu_aarch64: find_program("qemu-system-aarch64"),
            qemu_img: find_program("qemu-img"),
            swtpm: find_program("swtpm"),
            swtpm_rules_missing: swtpm_rules_missing(Path::new("/sys")),
            virtiofsd: crate::virtiofs::find(),
            firmware: firmware::load(&firmware::default_dirs()),
            kvm: std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/kvm")
                .is_ok(),
            vhost_net: std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/vhost-net")
                .is_ok(),
            sysfs: PathBuf::from("/sys"),
            procfs: PathBuf::from("/proc"),
            sandbox: true,
            runtime_root: default_runtime_root(),
            // Without a home folder the library lasts as long as the runtime folder.
            library: crate::library::default_library_path()
                .unwrap_or_else(|| default_runtime_root().join("library.json")),
            vm_folder: std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|home| home.is_absolute())
                .map_or_else(
                    || default_runtime_root().join("vms"),
                    |home| home.join(vm_core::branding::DIR_NAME),
                ),
            image_cache: default_image_cache(),
            image_cache_chosen: false,
            image_cache_default: default_image_cache(),
            logs: logging::folder().unwrap_or_else(|| default_runtime_root().join("logs")),
            networks: net::default_path(vm_core::branding::DIR_NAME)
                .unwrap_or_else(|| default_runtime_root().join(net::NETWORKS_FILE)),
            netd_socket: default_netd_socket(),
            netd_program: find_beside_me(NETWORK_HELPER).or_else(|| find_program(NETWORK_HELPER)),
            pkexec: find_program("pkexec"),
            secrets: Secrets::Keyring,
            settings: crate::guest_tools::default_settings_path()
                .unwrap_or_else(|| default_runtime_root().join(crate::guest_tools::SETTINGS_FILE)),
            virtio_win_dirs: crate::guest_tools::SYSTEM_DIRS
                .iter()
                .map(PathBuf::from)
                .collect(),
            virtio_win: Err(String::new()),
        }
        .with_virtio_win()
    }

    /// Looks for the virtio-win ISO again: the one chosen in the settings, else the
    /// newest in [`Host::virtio_win_dirs`].
    pub fn find_virtio_win(&mut self) {
        self.virtio_win =
            crate::guest_tools::HostSettings::load(&self.settings).and_then(|settings| {
                crate::guest_tools::find(settings.virtio_win.as_deref(), &self.virtio_win_dirs)
            });
    }

    /// Reads which image cache folder the user chose, if any, from the settings.
    pub fn find_image_cache(&mut self) {
        let chosen = crate::guest_tools::HostSettings::load(&self.settings)
            .ok()
            .and_then(|settings| settings.image_cache);
        self.image_cache_chosen = chosen.is_some();
        self.image_cache = chosen.unwrap_or_else(|| self.image_cache_default.clone());
    }

    fn with_virtio_win(mut self) -> Self {
        self.find_virtio_win();
        self.find_image_cache();
        self
    }

    /// A host with nothing installed, for tests and for front ends that only list
    /// commands. Its library and network registry are in `runtime_root`.
    pub fn empty(runtime_root: PathBuf) -> Self {
        Self {
            qemu_x86_64: None,
            qemu_aarch64: None,
            qemu_img: None,
            qemu_version: None,
            machine_versions: Vec::new(),
            deprecated_machines: Vec::new(),
            dbus_display: false,
            graphics_3d: Err("QEMU isn't installed.".into()),
            vdagent: false,
            monitor_objects: false,
            usb_host: false,
            missing_imported_devices: Vec::new(),
            io_uring: false,
            audio: Audio::None,
            swtpm: None,
            swtpm_rules_missing: false,
            virtiofsd: None,
            firmware: Vec::new(),
            kvm: false,
            vhost_net: false,
            cpu_baselines: None,
            sysfs: runtime_root.join("sysfs"),
            procfs: runtime_root.join("procfs"),
            sandbox: true,
            library: runtime_root.join("library.json"),
            vm_folder: runtime_root.join("vms"),
            image_cache: runtime_root.join("images"),
            image_cache_chosen: false,
            image_cache_default: runtime_root.join("images"),
            logs: runtime_root.join("logs"),
            networks: runtime_root.join(net::NETWORKS_FILE),
            netd_socket: runtime_root.join("no-netd.sock"),
            netd_program: None,
            pkexec: None,
            secrets: Secrets::Unavailable,
            settings: runtime_root.join(crate::guest_tools::SETTINGS_FILE),
            virtio_win_dirs: Vec::new(),
            virtio_win: Err("No virtio-win ISO was found.".into()),
            runtime_root,
        }
    }

    pub fn qemu_for(&self, arch: Arch) -> Option<&Path> {
        match arch {
            Arch::X86_64 => self.qemu_x86_64.as_deref(),
            Arch::Aarch64 => self.qemu_aarch64.as_deref(),
        }
    }

    /// The folder of private networks' switch sockets ([`crate::switches`]).
    pub fn switch_dir(&self) -> PathBuf {
        self.runtime_root.join("networks")
    }

    /// The socket of private network `network`'s switch. Network names are checked
    /// ([`spec::is_network_name`]), so this stays inside [`Self::switch_dir`].
    pub fn switch_socket(&self, network: &str) -> PathBuf {
        self.switch_dir().join(format!("{network}.sock"))
    }

    /// Where network `network`'s DHCP leases are kept: in a `leases` folder beside the
    /// network registry, so addresses last across restarts of the host.
    pub fn leases_path(&self, network: &str) -> PathBuf {
        self.networks
            .with_file_name("leases")
            .join(format!("{network}.json"))
    }

    /// KVM runs guests of the host's own architecture only.
    pub fn accel_for(&self, arch: Arch) -> Accel {
        let native = match arch {
            Arch::X86_64 => cfg!(target_arch = "x86_64"),
            Arch::Aarch64 => cfg!(target_arch = "aarch64"),
        };
        if self.kvm && native {
            Accel::Kvm
        } else {
            Accel::Tcg
        }
    }
}

/// `$XDG_CACHE_HOME/vmcraft/images`, else `~/.cache/vmcraft/images`, else a folder in
/// the runtime folder.
pub fn default_image_cache() -> PathBuf {
    let absolute = |var: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_CACHE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".cache")))
        .map_or_else(
            || default_runtime_root().join("images"),
            |cache| cache.join(vm_core::branding::DIR_NAME).join("images"),
        )
}

/// Whether AppArmor is on (as `sys` says) and swtpm's profile lacks the setup's rules.
#[cfg(target_os = "linux")]
fn swtpm_rules_missing(sys: &Path) -> bool {
    std::fs::read_to_string(sys.join("module/apparmor/parameters/enabled"))
        .is_ok_and(|on| on.trim() == "Y")
        && netd::install::Layout::new("/").swtpm_rules_missing()
}

#[cfg(not(target_os = "linux"))]
fn swtpm_rules_missing(_: &Path) -> bool {
    false
}

/// `$XDG_RUNTIME_DIR/vmcraft` (a private, memory-backed folder on Linux), or a folder
/// under the temporary folder named for this user when there is none.
pub fn default_runtime_root() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir).join(DIR_NAME),
        None => {
            let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
            let user: String = user
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            std::env::temp_dir().join(format!("{DIR_NAME}-{user}"))
        }
    }
}

/// Makes `path` a folder only this user can use, or checks that it already is one:
/// a real folder (not a symlink), owned by this user, with no access for anyone else.
/// The fallback runtime folder lives in the shared temporary folder, where another
/// user could have made it first.
#[cfg(unix)]
pub fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    use std::io::ErrorKind;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let metadata = std::fs::symlink_metadata(path)?;
    let refuse = |why: &str| {
        Err(std::io::Error::new(
            ErrorKind::PermissionDenied,
            format!("{} {why}", path.display()),
        ))
    };
    if !metadata.is_dir() {
        return refuse("is not a folder");
    }
    // /proc/self is owned by this process's user; std has no safe getuid.
    let me = std::fs::metadata("/proc/self")?.uid();
    if metadata.uid() != me {
        return refuse("belongs to another user");
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return refuse("can be opened by other users");
    }
    Ok(())
}

/// The network helper's socket while its service runs (`/run/vmcraft-netd/netd.sock`).
pub fn default_netd_socket() -> PathBuf {
    PathBuf::from(format!("/run/{NETWORK_HELPER}/netd.sock"))
}

/// Program `name` in the folder of the running program (an AppImage's `usr/bin`).
pub fn find_beside_me(name: &str) -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    Some(me.parent()?.join(name)).filter(|path| is_executable(path))
}

/// The AppImage this program runs from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppImage {
    /// The image's file, which stays where the user keeps it.
    pub file: PathBuf,
    /// Where the image is mounted while it runs: a new folder each time.
    pub dir: PathBuf,
}

/// The AppImage this program runs from, from the variables its runtime sets
/// (`APPIMAGE`, `APPDIR`). Programs started from an AppImage inherit them, so they
/// count only when this program is inside `APPDIR`.
pub fn appimage() -> Option<AppImage> {
    appimage_of(
        std::env::current_exe().ok().as_deref(),
        std::env::var_os("APPIMAGE").map(PathBuf::from),
        std::env::var_os("APPDIR").map(PathBuf::from),
    )
}

/// [`appimage`] for a given program and variables. Anything unclear is no AppImage.
pub fn appimage_of(
    exe: Option<&Path>,
    file: Option<PathBuf>,
    dir: Option<PathBuf>,
) -> Option<AppImage> {
    let (exe, file, dir) = (exe?, file?, dir?);
    if !file.is_absolute() || !dir.is_absolute() {
        return None;
    }
    let dir = dir.canonicalize().ok()?;
    // No image mounts at the root, where every program would count as inside it.
    dir.parent()?;
    (exe.starts_with(&dir) && file.is_file()).then_some(AppImage { file, dir })
}

/// The first executable called `name` on the `PATH`.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// The version of a QEMU program, from `--version` (`QEMU emulator version 8.2.2 ...`).
pub fn qemu_version(program: &Path) -> Option<(u32, u32)> {
    let output = Command::new(program).arg("--version").output().ok()?;
    parse_qemu_version(&String::from_utf8_lossy(&output.stdout))
}

/// The oldest QEMU vmcraft supports (Ubuntu 24.04's), and so the oldest machine version
/// a new VM can be made with.
pub const OLDEST_QEMU: (u32, u32) = (8, 2);

/// QEMU or machine versions as (major, minor).
pub type Versions = Vec<(u32, u32)>;

/// The q35 machine versions `program` offers (`-machine help`), from [`OLDEST_QEMU`]
/// on, newest first, and those of them it marks deprecated.
pub fn machine_versions(program: &Path) -> (Versions, Versions) {
    Command::new(program)
        .args(["-machine", "help"])
        .output()
        .map(|output| parse_machine_versions(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default()
}

/// The numbered `pc-q35-<major>.<minor>` machines in `-machine help`'s text, from
/// [`OLDEST_QEMU`] on, newest first, and those marked `(deprecated)`. Distribution
/// names (`pc-q35-noble`) and three-part versions are left out.
pub fn parse_machine_versions(text: &str) -> (Versions, Versions) {
    let mut versions = Vec::new();
    let mut deprecated = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let Some(version) = words
            .next()
            .and_then(|name| name.strip_prefix("pc-q35-"))
            .and_then(parse_version_text)
            .filter(|version| *version >= OLDEST_QEMU)
        else {
            continue;
        };
        if !versions.contains(&version) {
            versions.push(version);
        }
        if line.contains("(deprecated)") && !deprecated.contains(&version) {
            deprecated.push(version);
        }
    }
    versions.sort_unstable_by(|a, b| b.cmp(a));
    deprecated.sort_unstable_by(|a, b| b.cmp(a));
    (versions, deprecated)
}

/// "8.2" from (8, 2).
pub fn version_text((major, minor): (u32, u32)) -> String {
    format!("{major}.{minor}")
}

/// (8, 2) from "8.2"; `None` for anything else.
pub fn parse_version_text(text: &str) -> Option<(u32, u32)> {
    let (major, minor) = text.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

impl Host {
    /// The machine versions a new VM can have, newest first: those QEMU listed, or
    /// just its own version when it listed none.
    pub fn machine_choices(&self) -> Vec<(u32, u32)> {
        if self.machine_versions.is_empty() {
            self.qemu_version.into_iter().collect()
        } else {
            self.machine_versions.clone()
        }
    }

    /// Why a VM with machine version `version` can't start on this host's QEMU, if it
    /// can't: QEMU runs older machine versions, never newer ones. `None` when QEMU's
    /// version isn't known (the start itself then says what is missing).
    pub fn machine_blocker(&self, version: &str) -> Option<String> {
        let has = self.qemu_version?;
        match parse_version_text(version) {
            Some(needs) if needs <= has => None,
            Some(_) => Some(too_new(version, has)),
            None => Some(format!(
                "The VM's machine version ({version}) can't be read."
            )),
        }
    }
}

impl Host {
    /// Whether this QEMU marks machine version `version` deprecated: the VM runs, but
    /// should move to a newer machine version before a later QEMU drops it.
    pub fn machine_deprecated(&self, version: &str) -> bool {
        parse_version_text(version)
            .is_some_and(|version| self.deprecated_machines.contains(&version))
    }
}

/// Why a VM with a machine version newer than this host's QEMU can't start.
pub fn too_new(version: &str, has: (u32, u32)) -> String {
    let has = version_text(has);
    format!(
        "This VM has machine version {version}, newer than this computer's QEMU ({has}): start it on a computer with QEMU {version} or newer. VMs only move forward: a newer QEMU runs older VMs, never the reverse."
    )
}

/// Whether `program` lists the `qemu-vdagent` chardev (`-chardev help`).
pub fn has_vdagent(program: &Path) -> bool {
    Command::new(program)
        .args(["-chardev", "help"])
        .output()
        .is_ok_and(|output| lists_vdagent(&String::from_utf8_lossy(&output.stdout)))
}

/// Whether `program` lists the `monitor-qmp` object (`-object help`).
pub fn has_monitor_objects(program: &Path) -> bool {
    Command::new(program)
        .args(["-object", "help"])
        .output()
        .is_ok_and(|output| lists_monitor_objects(&String::from_utf8_lossy(&output.stdout)))
}

/// The baseline CPU models a VM can have instead of the host's own, lowest first: each
/// x86-64 psABI level, as [`crate::cmdline::qemu_cpu_model`] maps it to a QEMU model.
pub const BASELINES: [&str; 3] = ["x86-64-v2", "x86-64-v3", "x86-64-v4"];

/// Asks `program` (QEMU, with KVM) which features of each baseline model this host
/// lacks. `None` when it can't be asked.
pub fn cpu_baselines(program: &Path) -> Option<BTreeMap<String, Vec<String>>> {
    let mut child = Command::new(program)
        .args([
            "-machine",
            "none",
            "-accel",
            "kvm",
            "-nodefaults",
            "-display",
            "none",
            "-qmp",
            "stdio",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut input) = child.stdin.take() {
        // QEMU answers each line in turn, then quits; a write error means it is gone.
        let _ = input.write_all(
            b"{\"execute\":\"qmp_capabilities\"}\n{\"execute\":\"query-cpu-definitions\"}\n{\"execute\":\"quit\"}\n",
        );
    }
    let output = child.wait_with_output().ok()?;
    parse_cpu_baselines(&String::from_utf8_lossy(&output.stdout))
}

/// The missing features of each baseline model in QMP's answer to
/// `query-cpu-definitions` (one JSON object per line).
pub fn parse_cpu_baselines(text: &str) -> Option<BTreeMap<String, Vec<String>>> {
    let definitions = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|reply| reply.get("return")?.as_array().cloned())?;
    let mut found = BTreeMap::new();
    for baseline in BASELINES {
        let model = crate::cmdline::qemu_cpu_model(baseline);
        let definition = definitions
            .iter()
            .find(|d| d.get("name").and_then(serde_json::Value::as_str) == Some(model))?;
        let mut missing: Vec<String> = definition
            .get("unavailable-features")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .filter(|feature| feature.len() <= 64)
            .map(str::to_owned)
            .collect();
        missing.sort();
        missing.dedup();
        found.insert(baseline.to_owned(), missing);
    }
    Some(found)
}

impl Host {
    /// The highest baseline model this host runs whole, if QEMU said.
    pub fn best_baseline(&self) -> Option<&'static str> {
        let baselines = self.cpu_baselines.as_ref()?;
        BASELINES
            .iter()
            .rev()
            .find(|b| baselines.get(**b).is_some_and(Vec::is_empty))
            .copied()
    }

    /// The features of baseline `model` this host lacks; `None` when it has them all or
    /// isn't known.
    pub fn missing_features(&self, model: &str) -> Option<&[String]> {
        self.cpu_baselines
            .as_ref()?
            .get(model)
            .map(Vec::as_slice)
            .filter(|missing| !missing.is_empty())
    }
}

/// Whether `program` lists the `usb-host` device (`-device help`).
pub fn has_usb_host(program: &Path) -> bool {
    device_list(program).is_some_and(|text| lists_usb_host(&text))
}

/// `program`'s `-device help` text.
fn device_list(program: &Path) -> Option<String> {
    Command::new(program)
        .args(["-device", "help"])
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The devices kept for imported VMs, by QEMU's name.
pub const IMPORTED_DEVICES: [&str; 4] = ["pvscsi", "mptsas1068", "vmxnet3", "e1000"];

/// Which of [`IMPORTED_DEVICES`] `-device help`'s text doesn't list.
pub fn missing_imported(text: &str) -> Vec<String> {
    IMPORTED_DEVICES
        .iter()
        .filter(|name| {
            let wanted = format!("name \"{name}\"");
            !text
                .lines()
                .any(|line| line.trim_start().starts_with(&wanted))
        })
        .map(|name| (*name).to_owned())
        .collect()
}

/// Whether `-device help`'s text lists the `usb-host` device.
pub fn lists_usb_host(text: &str) -> bool {
    text.lines()
        .any(|line| line.trim_start().starts_with("name \"usb-host\""))
}

/// Whether `-object help`'s text lists `monitor-qmp`.
pub fn lists_monitor_objects(text: &str) -> bool {
    text.lines().any(|line| line.trim() == "monitor-qmp")
}

/// The host's transparent huge page setting in `file` (`/sys/kernel/mm/
/// transparent_hugepage/enabled` for ordinary memory, `shmem_enabled` for shared
/// memory, which VMs with shared folders use): the word in brackets, such as
/// `madvise`. QEMU asks for huge pages on guest memory, so `always`, `madvise` (and
/// for shared memory `advise` or `within_size`) give guests them.
pub fn huge_pages(file: &Path) -> Option<String> {
    parse_huge_pages(&std::fs::read_to_string(file).ok()?)
}

/// The bracketed word of a transparent huge page setting (`always [madvise] never`).
pub fn parse_huge_pages(text: &str) -> Option<String> {
    let start = text.find('[')?.checked_add(1)?;
    let rest = text.get(start..)?;
    let word = rest.get(..rest.find(']')?)?;
    (!word.is_empty()
        && word.len() <= 16
        && word
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == '_' || c == '+'))
    .then(|| word.to_owned())
}

/// Whether `-chardev help`'s text lists `qemu-vdagent`.
pub fn lists_vdagent(text: &str) -> bool {
    text.lines().any(|line| line.trim() == "qemu-vdagent")
}

/// Whether `program` lists the D-Bus display among its displays (`-display help`).
pub fn has_dbus_display(program: &Path) -> bool {
    Command::new(program)
        .args(["-display", "help"])
        .output()
        .is_ok_and(|output| lists_dbus_display(&String::from_utf8_lossy(&output.stdout)))
}

/// Whether `program`, whose `-device help` is `devices`, can draw guests' OpenGL on the
/// host's GPU: the virtio display with GL, and a GL display without a window. On Debian
/// and Ubuntu both come in `qemu-system-modules-opengl`.
fn has_graphics_3d(program: &Path, devices: &str) -> bool {
    lists_gl_device(devices)
        && Command::new(program)
            .args(["-display", "help"])
            .output()
            .is_ok_and(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .any(|line| line.trim() == "egl-headless")
            })
}

/// Whether `-device help`'s text lists the virtio display with GL.
pub fn lists_gl_device(text: &str) -> bool {
    text.lines()
        .any(|line| line.trim_start().starts_with("name \"virtio-vga-gl\""))
}

/// The first render node in `folder` (`/dev/dri`) this user can open, for 3D graphics:
/// a GPU's drawing side, without its screens. Else why there is none.
pub fn find_graphics_3d(qemu_can: bool, folder: &Path) -> Result<PathBuf, String> {
    if !qemu_can {
        return Err("This computer's QEMU has no 3D graphics (on Ubuntu and Debian they come in the package qemu-system-modules-opengl).".into());
    }
    let mut nodes: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
        .map(|entry| entry.path())
        .collect();
    nodes.sort();
    if nodes.is_empty() {
        return Err("This computer has no GPU that vmcraft can draw with.".into());
    }
    nodes
        .into_iter()
        .find(|node| {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(node)
                .is_ok()
        })
        .ok_or_else(|| {
            "Your account isn't allowed to use this computer's GPU: add it to the render group, then sign in again.".into()
        })
}

/// Where QEMU plays the guests' sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Audio {
    /// Nowhere: the guest's sound card plays into silence.
    #[default]
    None,
    PipeWire,
    PulseAudio,
}

impl Audio {
    /// The name front ends show and `host.info` reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Audio::None => "none",
            Audio::PipeWire => "pipewire",
            Audio::PulseAudio => "pulseaudio",
        }
    }

    /// QEMU's `-audiodev` driver.
    pub fn driver(self) -> &'static str {
        match self {
            Audio::None => "none",
            Audio::PipeWire => "pipewire",
            Audio::PulseAudio => "pa",
        }
    }
}

/// What `-audiodev help` lists.
pub fn audio_drivers(program: &Path) -> String {
    Command::new(program)
        .args(["-audiodev", "help"])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default()
}

/// The sound server QEMU should play to: PipeWire when it runs and QEMU has its
/// driver, else PulseAudio (or PipeWire's PulseAudio service), else none. `drivers` is
/// `-audiodev help`'s output, `runtime_dir` the user's `XDG_RUNTIME_DIR`, and
/// `pipewire_remote` and `pulse_server` whether `PIPEWIRE_REMOTE` and `PULSE_SERVER`
/// point elsewhere.
pub fn pick_audio(
    drivers: &str,
    runtime_dir: Option<&Path>,
    pipewire_remote: bool,
    pulse_server: bool,
) -> Audio {
    let listed: Vec<&str> = drivers
        .split(|c: char| c.is_whitespace() || c == ':')
        .collect();
    let has = |driver: &str| listed.contains(&driver);
    let socket = |name: &str| runtime_dir.is_some_and(|dir| dir.join(name).exists());
    if has("pipewire") && (pipewire_remote || socket("pipewire-0")) {
        Audio::PipeWire
    } else if has("pa") && (pulse_server || socket("pulse/native")) {
        Audio::PulseAudio
    } else {
        Audio::None
    }
}

/// Whether `-display help`'s output names `dbus`, one display per line.
pub fn lists_dbus_display(text: &str) -> bool {
    text.lines().any(|line| line.trim() == "dbus")
}

pub fn parse_qemu_version(text: &str) -> Option<(u32, u32)> {
    let rest = text.split("version ").nth(1)?;
    let number = rest.split_whitespace().next()?;
    let mut parts = number.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// Whether `file` sits on solid-state storage, as far as can be told: `Some(true)` for
/// an SSD, `Some(false)` for a spinning disk, `None` when unknown (network storage,
/// some file systems such as Btrfs that report a virtual device, or other host OSes).
#[cfg(target_os = "linux")]
pub fn is_on_ssd(file: &Path) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;
    let dev = std::fs::metadata(file).ok()?.dev();
    let (major, minor) = split_dev(dev);
    let device = PathBuf::from(format!("/sys/dev/block/{major}:{minor}"));
    // A partition's queue settings live on its parent disk.
    for candidate in [
        device.join("queue/rotational"),
        device.join("../queue/rotational"),
    ] {
        if let Ok(text) = std::fs::read_to_string(&candidate) {
            return match text.trim() {
                "0" => Some(true),
                "1" => Some(false),
                _ => None,
            };
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
pub fn is_on_ssd(_file: &Path) -> Option<bool> {
    None
}

/// Whether `qemu_img`'s block layer, and the kernel under it, can do I/O with
/// io_uring: it opens the program's own file that way, read-only. QEMU and qemu-img
/// come from one build, so QEMU can too.
pub fn has_io_uring(qemu_img: &Path) -> bool {
    let Some(file) = qemu_img.to_str() else {
        return false;
    };
    if file.contains(',') {
        return false;
    }
    Command::new(qemu_img)
        .args(["info", "-U", "--image-opts"])
        .arg(format!(
            "driver=raw,file.driver=file,file.filename={file},file.aio=io_uring"
        ))
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Linux's encoding of a device number into major and minor.
pub fn split_dev(dev: u64) -> (u64, u64) {
    // As glibc's gnu_dev_major and gnu_dev_minor.
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & 0xffff_f000);
    let minor = (dev & 0xff) | ((dev >> 12) & 0xffff_ff00);
    (major, minor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_appimage_counts_only_for_programs_inside_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("vm.AppImage");
        std::fs::write(&file, b"image").unwrap();
        let mount = dir.path().join(".mount_vm");
        std::fs::create_dir_all(mount.join("usr/bin")).unwrap();
        let mount = mount.canonicalize().unwrap();
        let inside = mount.join("usr/bin/vmcraft");
        let found = appimage_of(Some(&inside), Some(file.clone()), Some(mount.clone()));
        assert_eq!(
            found,
            Some(AppImage {
                file: file.clone(),
                dir: mount.clone()
            })
        );
        // Inherited by a program elsewhere, such as an installed copy.
        let outside = Path::new("/opt/vmcraft/bin/vmcraft");
        assert_eq!(
            appimage_of(Some(outside), Some(file.clone()), Some(mount.clone())),
            None
        );
        // Relative, missing or rooted at /: none.
        for (file, dir) in [
            (PathBuf::from("vm.AppImage"), mount.clone()),
            (file.clone(), PathBuf::from("mount")),
            (dir.path().join("gone.AppImage"), mount.clone()),
            (file.clone(), PathBuf::from("/")),
            (file.clone(), dir.path().join("no-such-mount")),
        ] {
            assert_eq!(appimage_of(Some(&inside), Some(file), Some(dir)), None);
        }
        assert_eq!(appimage_of(Some(&inside), None, Some(mount)), None);
    }

    #[test]
    fn reads_which_baselines_this_host_runs_whole() {
        let reply = concat!(
            r#"{"QMP": {"version": {}}}"#,
            "\n",
            r#"{"return": {}}"#,
            "\n",
            r#"{"return": [{"name": "host", "unavailable-features": []},"#,
            r#"{"name": "Nehalem", "unavailable-features": []},"#,
            r#"{"name": "Haswell-noTSX", "unavailable-features": []},"#,
            r#"{"name": "Skylake-Server-noTSX-IBRS", "unavailable-features": ["pku", "avx512f", "avx512f"]}]}"#,
            "\n",
        );
        let baselines = parse_cpu_baselines(reply).unwrap();
        assert_eq!(baselines["x86-64-v2"], Vec::<String>::new());
        assert_eq!(baselines["x86-64-v4"], ["avx512f", "pku"]);
        let mut host = Host::empty(PathBuf::from("/run/test"));
        assert_eq!(host.best_baseline(), None);
        host.cpu_baselines = Some(baselines);
        assert_eq!(host.best_baseline(), Some("x86-64-v3"));
        assert_eq!(host.missing_features("x86-64-v3"), None);
        assert_eq!(
            host.missing_features("x86-64-v4").unwrap(),
            ["avx512f", "pku"]
        );
        assert!(parse_cpu_baselines("not json").is_none());
    }

    #[test]
    fn sound_goes_to_the_server_the_user_runs() {
        let dir = tempfile::TempDir::new().unwrap();
        let listed = "Available audio drivers: none alsa dbus jack oss pa pipewire sdl wav \n";
        let runtime = Some(dir.path());
        assert_eq!(pick_audio(listed, runtime, false, false), Audio::None);
        std::fs::create_dir(dir.path().join("pulse")).unwrap();
        std::fs::write(dir.path().join("pulse/native"), "").unwrap();
        assert_eq!(pick_audio(listed, runtime, false, false), Audio::PulseAudio);
        std::fs::write(dir.path().join("pipewire-0"), "").unwrap();
        assert_eq!(pick_audio(listed, runtime, false, false), Audio::PipeWire);
        // A QEMU built without the PipeWire driver uses PipeWire's PulseAudio service.
        let older = "Available audio drivers: none alsa pa sdl wav";
        assert_eq!(pick_audio(older, runtime, false, false), Audio::PulseAudio);
        assert_eq!(pick_audio("", runtime, false, false), Audio::None);
        assert_eq!(pick_audio(listed, None, false, true), Audio::PulseAudio);
        assert_eq!(pick_audio(listed, None, true, true), Audio::PipeWire);
        // "pa" inside another name isn't the driver.
        assert_eq!(pick_audio("spa paw", None, true, true), Audio::None);
        assert_eq!(Audio::PulseAudio.driver(), "pa");
    }

    #[test]
    fn reads_machine_versions_from_the_oldest_supported_on() {
        let text = "Supported machines are:\n\
            q35                  Standard PC (Q35 + ICH9, 2009) (alias of pc-q35-11.2)\n\
            pc-q35-11.2          Standard PC (Q35 + ICH9, 2009) (default)\n\
            pc-q35-9.0           Standard PC (Q35 + ICH9, 2009)\n\
            pc-q35-10.1          Standard PC (Q35 + ICH9, 2009)\n\
            pc-q35-noble         Ubuntu 24.04 PC (Q35 + ICH9, 2009)\n\
            pc-q35-8.2           Standard PC (Q35 + ICH9, 2009) (deprecated) (secure)\n\
            pc-q35-8.1           Standard PC (Q35 + ICH9, 2009)\n\
            pc-q35-4.0.1         Standard PC (Q35 + ICH9, 2009)\n\
            pc-i440fx-11.2       Standard PC (i440FX + PIIX, 1996)\n";
        let (versions, deprecated) = parse_machine_versions(text);
        assert_eq!(versions, [(11, 2), (10, 1), (9, 0), (8, 2)]);
        assert_eq!(deprecated, [(8, 2)]);
        assert!(parse_machine_versions("").0.is_empty());
        let mut host = Host::empty(PathBuf::from("/nonexistent"));
        host.deprecated_machines = deprecated;
        assert!(host.machine_deprecated("8.2"));
        assert!(!host.machine_deprecated("11.2"));
    }

    #[test]
    fn newer_machine_versions_are_refused_with_the_reason() {
        let mut host = Host::empty(PathBuf::from("/nonexistent"));
        assert_eq!(host.machine_blocker("11.2"), None, "QEMU's version unknown");
        assert!(host.machine_choices().is_empty());
        host.qemu_version = Some((8, 2));
        assert_eq!(host.machine_choices(), [(8, 2)]);
        assert_eq!(host.machine_blocker("8.2"), None);
        assert_eq!(host.machine_blocker("7.1"), None);
        let why = host.machine_blocker("10.1").unwrap();
        assert!(why.contains("machine version 10.1"), "{why}");
        assert!(why.contains("QEMU (8.2)"), "{why}");
        assert!(host.machine_blocker("ten").is_some());
        assert_eq!(parse_version_text("11.2"), Some((11, 2)));
        assert_eq!(version_text((9, 0)), "9.0");
    }

    #[test]
    fn reads_the_huge_page_settings() {
        assert_eq!(
            parse_huge_pages("always [madvise] never\n").as_deref(),
            Some("madvise")
        );
        assert_eq!(
            parse_huge_pages("always within_size advise [never] deny force\n").as_deref(),
            Some("never")
        );
        assert_eq!(parse_huge_pages("always madvise never"), None);
        assert_eq!(parse_huge_pages("[$(rm)]"), None);
    }

    #[test]
    fn finds_a_render_node_for_3d_graphics_or_says_why_not() {
        assert!(lists_gl_device(
            "Display devices:\nname \"virtio-vga\", bus PCI\nname \"virtio-vga-gl\", bus PCI\n"
        ));
        assert!(!lists_gl_device(
            "Display devices:\nname \"virtio-vga\", bus PCI\n"
        ));
        let dir = tempfile::TempDir::new().unwrap();
        let why = find_graphics_3d(false, dir.path()).unwrap_err();
        assert!(why.contains("QEMU"), "{why}");
        std::fs::write(dir.path().join("card0"), "").unwrap();
        let why = find_graphics_3d(true, dir.path()).unwrap_err();
        assert!(why.contains("no GPU"), "{why}");
        // A folder can't be opened for writing, whoever asks.
        std::fs::create_dir(dir.path().join("renderD128")).unwrap();
        let why = find_graphics_3d(true, dir.path()).unwrap_err();
        assert!(why.contains("render group"), "{why}");
        let second = dir.path().join("renderD129");
        std::fs::write(&second, "").unwrap();
        assert_eq!(find_graphics_3d(true, dir.path()), Ok(second));
    }

    #[test]
    fn finds_the_clipboard_agent_among_chardevs() {
        assert!(lists_vdagent(
            "Available chardev backend types:\n  qemu-vdagent\n  socket\n"
        ));
        assert!(!lists_vdagent(
            "Available chardev backend types:\n  socket\n  pty\n"
        ));
        assert!(lists_usb_host(
            "USB devices:\nname \"usb-host\", bus usb-bus\nname \"usb-hub\", bus usb-bus\n"
        ));
        assert!(!lists_usb_host(
            "USB devices:\nname \"usb-hub\", bus usb-bus\n"
        ));
        assert!(lists_monitor_objects(
            "List of user creatable objects:\n  monitor-hmp\n  monitor-qmp\n"
        ));
        assert_eq!(
            missing_imported(
                "Storage devices:\nname \"pvscsi\", bus PCI\nname \"mptsas1068\", bus PCI\n\nNetwork devices:\nname \"e1000\", bus PCI, alias \"e1000-82540em\"\nname \"e1000e\", bus PCI\n"
            ),
            ["vmxnet3"]
        );
        assert_eq!(missing_imported("").len(), IMPORTED_DEVICES.len());
        assert!(!lists_monitor_objects(
            "List of user creatable objects:\n  memory-backend-file\n"
        ));
    }

    #[test]
    fn reads_qemu_versions() {
        assert_eq!(
            parse_qemu_version("QEMU emulator version 8.2.2 (Debian 1:8.2.2+ds-0ubuntu1.18)\n"),
            Some((8, 2))
        );
        assert_eq!(
            parse_qemu_version("QEMU emulator version 10.1.0\n"),
            Some((10, 1))
        );
        assert_eq!(parse_qemu_version("something else"), None);
        let displays = "Available display backend types:\nnone\ngtk\nspice-app\ndbus\n";
        assert!(lists_dbus_display(displays));
        assert!(!lists_dbus_display(
            "Available display backend types:\nnone\ndbus-x\n"
        ));
        assert_eq!(parse_qemu_version("version x.y"), None);
    }

    #[test]
    fn splits_device_numbers() {
        // 8:1 is /dev/sda1, 259:3 an NVMe partition, 253:0 a device-mapper volume.
        assert_eq!(split_dev(0x0801), (8, 1));
        assert_eq!(split_dev((259 << 8) | 3), (259, 3));
        assert_eq!(split_dev(0xfd00), (253, 0));
        // Large numbers use the high bits.
        assert_eq!(
            split_dev((0x1000_u64 << 32) | (0x100 << 12)),
            (0x1000, 0x100)
        );
    }

    #[test]
    fn programs_are_found_on_the_path() {
        assert!(find_program("sh").is_some());
        assert!(find_program("surely-not-a-real-program-name").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn private_dirs_are_made_and_checked() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::TempDir::new().unwrap();
        let dir = temp.path().join("run");
        ensure_private_dir(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        ensure_private_dir(&dir).unwrap();

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = ensure_private_dir(&dir).unwrap_err();
        assert!(error.to_string().contains("can be opened by other users"));

        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        let error = ensure_private_dir(&link).unwrap_err();
        assert!(error.to_string().contains("is not a folder"));
    }
}
