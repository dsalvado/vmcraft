//! What the helper reads and runs on the host: `ip`, `nft`, `sysctl`, and systemd's
//! `busctl` and `systemctl`, and the network interfaces in sysfs.

use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use std::process::{Command, Stdio};
use vm_core::branding::DIR_NAME;

use crate::names::{is_adapter_name, is_ours};

/// The programs the helper runs, and nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    Ip,
    Nft,
    Sysctl,
    /// systemd's D-Bus caller: a transient scope for an isolated VM.
    Busctl,
    /// Runtime limits on systemd's slices.
    Systemctl,
}

impl Program {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ip => "ip",
            Self::Nft => "nft",
            Self::Sysctl => "sysctl",
            Self::Busctl => "busctl",
            Self::Systemctl => "systemctl",
        }
    }
}

/// Runs a program with fixed arguments, returning its output or its error message.
pub trait Runner: Send + Sync {
    fn run(&self, program: Program, args: &[String]) -> Result<String, String>;
    /// Runs a program with `input` on its standard input (`nft -f -`).
    fn run_input(&self, program: Program, args: &[String], input: &str) -> Result<String, String>;
}

/// The folders searched for the programs. A root service never uses `PATH`.
pub const SYSTEM_DIRS: &[&str] = &["/usr/sbin", "/sbin", "/usr/bin", "/bin"];

/// How much of a program's output is kept.
const MAX_OUTPUT: u64 = 64 * 1024;

/// Runs the system's own `ip` and `nft`, with no shell and an empty environment.
#[derive(Debug, Default)]
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, program: Program, args: &[String]) -> Result<String, String> {
        run_system(program, args, None)
    }

    fn run_input(&self, program: Program, args: &[String], input: &str) -> Result<String, String> {
        run_system(program, args, Some(input))
    }
}

fn run_system(program: Program, args: &[String], input: Option<&str>) -> Result<String, String> {
    {
        let path = SYSTEM_DIRS
            .iter()
            .map(|dir| Path::new(dir).join(program.name()))
            .find(|path| path.is_file())
            .ok_or_else(|| format!("{} is not installed", program.name()))?;
        let mut child = Command::new(&path)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .env("LC_ALL", "C")
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("can't run {}: {e}", program.name()))?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            // The input is small (a ruleset), and nft reads all of it before writing.
            let _ = stdin.write_all(input.as_bytes());
        }
        let mut output = String::new();
        let mut errors = String::new();
        if let Some(stdout) = child.stdout.take() {
            let _ = stdout.take(MAX_OUTPUT).read_to_string(&mut output);
        }
        if let Some(stderr) = child.stderr.take() {
            let _ = stderr.take(MAX_OUTPUT).read_to_string(&mut errors);
        }
        let status = child
            .wait()
            .map_err(|e| format!("{} didn't finish: {e}", program.name()))?;
        if status.success() {
            Ok(output)
        } else {
            let errors = errors.trim();
            Err(if errors.is_empty() {
                format!("{} failed ({status})", program.name())
            } else {
                format!("{}: {errors}", program.name())
            })
        }
    }
}

/// `IFF_TAP` in a tun device's flags.
const IFF_TAP: u32 = 0x0002;

/// The host's network interfaces, as sysfs shows them under `root` (`/sys` normally;
/// tests use a folder of their own).
#[derive(Debug, Clone)]
pub struct Interfaces {
    root: PathBuf,
}

/// One of vmcraft's interfaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Bridge,
    Tap {
        owner: Option<u32>,
    },
    /// A macvtap on one of the host's adapters; its owner is kept in its alias, as
    /// macvtaps have none of their own.
    Macvtap {
        owner: Option<u32>,
    },
    Other,
}

/// A macvtap's alias, naming the user it was made for.
pub fn owner_alias(uid: u32) -> String {
    format!("{DIR_NAME} uid={uid}")
}

/// The user an alias from [`owner_alias`] names.
fn alias_owner(alias: &str) -> Option<u32> {
    let uid = alias.trim().strip_prefix(DIR_NAME)?.strip_prefix(" uid=")?;
    uid.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| uid.parse().ok())
        .flatten()
}

/// A macvtap's character device: its name in `/dev` (`tap7`) and its numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapDevice {
    pub name: String,
    pub major: u32,
    pub minor: u32,
}

impl Interfaces {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.join("class").join("net").join(name)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.dir(name).exists()
    }

    /// What interface `name` is, if it exists.
    pub fn kind(&self, name: &str) -> Option<Kind> {
        let dir = self.dir(name);
        if !dir.exists() {
            return None;
        }
        if dir.join("bridge").is_dir() {
            return Some(Kind::Bridge);
        }
        if dir.join("macvtap").is_dir() {
            let owner = read_small(&dir.join("ifalias")).and_then(|alias| alias_owner(&alias));
            return Some(Kind::Macvtap { owner });
        }
        let flags = read_small(&dir.join("tun_flags"))
            .and_then(|text| u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok());
        match flags {
            Some(flags) if flags & IFF_TAP != 0 => {
                // The kernel writes -1 when the tap has no owner.
                let owner =
                    read_small(&dir.join("owner")).and_then(|text| text.trim().parse::<u32>().ok());
                Some(Kind::Tap { owner })
            }
            _ => Some(Kind::Other),
        }
    }

    /// Why host adapter `name` can't carry bridged VMs, if it can't.
    pub fn uplink_problem(&self, name: &str) -> Option<String> {
        if !is_adapter_name(name) {
            return Some(format!(
                "{:?} isn't a host adapter name",
                name.chars().take(32).collect::<String>()
            ));
        }
        let dir = self.dir(name);
        if !dir.exists() {
            return Some(format!("this computer has no adapter {name}"));
        }
        if dir.join("wireless").exists() || dir.join("phy80211").exists() {
            return Some(format!(
                "{name} is a Wi-Fi adapter. Wi-Fi only carries frames for the adapter's own address, so VMs can't appear on the network through it; use a NAT network, or a wired adapter"
            ));
        }
        // ARPHRD_ETHER: not loopback, a tunnel or a point-to-point link.
        if read_small(&dir.join("type")).as_deref().map(str::trim) != Some("1") {
            return Some(format!("{name} isn't an Ethernet adapter"));
        }
        None
    }

    /// Macvtap `name`'s character device, as sysfs lists it.
    pub fn tap_device(&self, name: &str) -> Option<TapDevice> {
        let entries = std::fs::read_dir(self.dir(name)).ok()?;
        entries.filter_map(Result::ok).find_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            let digits = file.strip_prefix("tap")?;
            if digits.is_empty() || digits.len() > 10 || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let numbers = read_small(&entry.path().join("dev"))?;
            let (major, minor) = numbers.trim().split_once(':')?;
            Some(TapDevice {
                name: file.clone(),
                major: major.parse().ok()?,
                minor: minor.parse().ok()?,
            })
        })
    }

    /// vmcraft's interfaces (by name prefix), sorted.
    pub fn ours(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.root.join("class").join("net")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| is_ours(name))
            .collect();
        names.sort();
        names
    }

    /// The host's physical adapters (those sysfs links to a device), sorted, at most 64:
    /// what a bridged network can be on. Bridges, taps, veths and other virtual
    /// interfaces have no device.
    pub fn physical(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.root.join("class").join("net")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| is_adapter_name(name) && !is_ours(name))
            .filter(|name| self.dir(name).join("device").exists())
            .take(64)
            .collect();
        names.sort();
        names
    }
}

/// A USB device's node, `/dev/bus/usb/<bus>/<address>`, with the numbers sysfs gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsbNode {
    pub bus: u16,
    pub address: u16,
    pub major: u32,
    pub minor: u32,
}

/// Opens macvtaps' and USB devices' character devices.
pub trait Devices: Send + Sync {
    fn open(&self, device: &TapDevice) -> io::Result<OwnedFd>;
    fn open_usb(&self, node: &UsbNode) -> io::Result<OwnedFd>;
}

/// How long a new macvtap's device may take to appear in `/dev`.
const DEVICE_WAIT: Duration = Duration::from_secs(2);

/// The devices in `/dev` (or another folder, for tests), checked to be the character
/// device sysfs names before they are handed out.
#[derive(Debug, Clone)]
pub struct DevDevices {
    root: PathBuf,
}

impl DevDevices {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl Default for DevDevices {
    fn default() -> Self {
        Self::new("/dev")
    }
}

impl Devices for DevDevices {
    fn open(&self, device: &TapDevice) -> io::Result<OwnedFd> {
        let path = self.root.join(&device.name);
        let start = Instant::now();
        let file = loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
            {
                Ok(file) => break file,
                Err(e) if e.kind() == io::ErrorKind::NotFound && start.elapsed() < DEVICE_WAIT => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(e),
            }
        };
        checked(file, &path, device.major, device.minor)
    }

    fn open_usb(&self, node: &UsbNode) -> io::Result<OwnedFd> {
        // Whatever the path leads to, only the device sysfs names is handed out.
        let path = self
            .root
            .join("bus")
            .join("usb")
            .join(format!("{:03}", node.bus))
            .join(format!("{:03}", node.address));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)?;
        checked(file, &path, node.major, node.minor)
    }
}

/// `file`, if it is the character device `major:minor`.
fn checked(file: std::fs::File, path: &Path, major: u32, minor: u32) -> io::Result<OwnedFd> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let metadata = file.metadata()?;
    let rdev = metadata.rdev();
    if !metadata.file_type().is_char_device()
        || rustix::fs::major(rdev) != major
        || rustix::fs::minor(rdev) != minor
    {
        return Err(io::Error::other(format!(
            "{} isn't the device sysfs names",
            path.display()
        )));
    }
    Ok(OwnedFd::from(file))
}

fn read_small(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(64).read_to_string(&mut text).ok()?;
    Some(text)
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A sysfs-like folder with a bridge, taps and a foreign interface.
    pub(crate) fn fake_sysfs(dir: &Path) {
        let net = dir.join("class").join("net");
        std::fs::create_dir_all(net.join("vmcbr-lab").join("bridge")).unwrap();
        for (name, owner) in [("vmct-a", "1000"), ("vmct-b", "1001"), ("vmct-c", "-1")] {
            std::fs::create_dir_all(net.join(name)).unwrap();
            std::fs::write(net.join(name).join("tun_flags"), "0x1802\n").unwrap();
            std::fs::write(net.join(name).join("owner"), format!("{owner}\n")).unwrap();
        }
        std::fs::create_dir_all(net.join("vmctun")).unwrap();
        std::fs::write(net.join("vmctun").join("tun_flags"), "0x1001\n").unwrap();
        std::fs::create_dir_all(net.join("eth0")).unwrap();
        std::fs::write(net.join("eth0").join("type"), "1\n").unwrap();
        // A macvtap of user 1000's, left from an earlier start.
        std::fs::create_dir_all(net.join("vmcv-m").join("macvtap")).unwrap();
        std::fs::write(net.join("vmcv-m").join("ifalias"), "vmcraft uid=1000\n").unwrap();
        std::fs::create_dir_all(net.join("vmcv-m").join("tap9")).unwrap();
        std::fs::write(net.join("vmcv-m").join("tap9").join("dev"), "508:9\n").unwrap();
    }

    /// Opens a plain file for any device, as tests can't open real ones.
    pub(crate) struct FileDevices(pub(crate) PathBuf);

    impl Devices for FileDevices {
        fn open(&self, _: &TapDevice) -> io::Result<OwnedFd> {
            std::fs::File::open(&self.0).map(OwnedFd::from)
        }

        fn open_usb(&self, _: &UsbNode) -> io::Result<OwnedFd> {
            std::fs::File::open(&self.0).map(OwnedFd::from)
        }
    }

    #[test]
    fn kinds_and_owners_are_read() {
        let dir = tempfile::TempDir::new().unwrap();
        fake_sysfs(dir.path());
        let interfaces = Interfaces::new(dir.path());
        assert_eq!(interfaces.kind("vmcbr-lab"), Some(Kind::Bridge));
        assert_eq!(
            interfaces.kind("vmct-a"),
            Some(Kind::Tap { owner: Some(1000) })
        );
        assert_eq!(interfaces.kind("vmct-c"), Some(Kind::Tap { owner: None }));
        assert_eq!(
            interfaces.kind("vmctun"),
            Some(Kind::Other),
            "a tun, not a tap"
        );
        assert_eq!(interfaces.kind("eth0"), Some(Kind::Other));
        assert_eq!(interfaces.kind("vmct-z"), None);
        assert_eq!(
            interfaces.ours(),
            [
                "vmcbr-lab",
                "vmct-a",
                "vmct-b",
                "vmct-c",
                "vmctun",
                "vmcv-m"
            ]
        );
    }

    #[test]
    fn physical_adapters_are_those_with_a_device() {
        let dir = tempfile::TempDir::new().unwrap();
        fake_sysfs(dir.path());
        let net = dir.path().join("class").join("net");
        for name in ["wlp2s0", "enp3s0"] {
            std::fs::create_dir_all(net.join(name).join("device")).unwrap();
        }
        std::fs::create_dir_all(net.join("wlp2s0").join("wireless")).unwrap();
        std::fs::create_dir_all(net.join("docker0").join("bridge")).unwrap();
        let interfaces = Interfaces::new(dir.path());
        assert_eq!(interfaces.physical(), ["enp3s0", "wlp2s0"]);
        assert!(
            interfaces
                .uplink_problem("wlp2s0")
                .unwrap()
                .contains("Wi-Fi")
        );
    }

    #[test]
    fn macvtaps_uplinks_and_devices_are_read() {
        let dir = tempfile::TempDir::new().unwrap();
        let net = dir.path().join("class").join("net");
        for (name, alias) in [
            ("vmcv-a", "vmcraft uid=1000\n"),
            ("vmcv-b", "uid=1000"),
            ("vmcv-c", "vmcraft uid=-1"),
        ] {
            std::fs::create_dir_all(net.join(name).join("macvtap")).unwrap();
            std::fs::write(net.join(name).join("ifalias"), alias).unwrap();
        }
        std::fs::create_dir_all(net.join("vmcv-a").join("tap12")).unwrap();
        std::fs::write(net.join("vmcv-a").join("tap12").join("dev"), "508:3\n").unwrap();
        let interfaces = Interfaces::new(dir.path());
        assert_eq!(
            interfaces.kind("vmcv-a"),
            Some(Kind::Macvtap { owner: Some(1000) })
        );
        assert_eq!(
            interfaces.kind("vmcv-b"),
            Some(Kind::Macvtap { owner: None })
        );
        assert_eq!(
            interfaces.kind("vmcv-c"),
            Some(Kind::Macvtap { owner: None })
        );
        assert_eq!(
            interfaces.tap_device("vmcv-a"),
            Some(TapDevice {
                name: "tap12".into(),
                major: 508,
                minor: 3
            })
        );
        assert_eq!(interfaces.tap_device("vmcv-b"), None);

        for (name, kind, wireless) in [
            ("eth0", "1", false),
            ("wlan0", "1", true),
            ("lo", "772", false),
        ] {
            std::fs::create_dir_all(net.join(name)).unwrap();
            std::fs::write(net.join(name).join("type"), format!("{kind}\n")).unwrap();
            if wireless {
                std::fs::create_dir_all(net.join(name).join("wireless")).unwrap();
            }
        }
        assert_eq!(interfaces.uplink_problem("eth0"), None);
        assert!(
            interfaces
                .uplink_problem("wlan0")
                .unwrap()
                .contains("Wi-Fi")
        );
        assert!(
            interfaces
                .uplink_problem("lo")
                .unwrap()
                .contains("Ethernet")
        );
        assert!(
            interfaces
                .uplink_problem("eth9")
                .unwrap()
                .contains("no adapter")
        );
        assert!(interfaces.uplink_problem("vmcv-a").is_some());

        // A regular file where the device should be is refused.
        let dev = dir.path().join("dev");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("tap12"), "").unwrap();
        let device = interfaces.tap_device("vmcv-a").unwrap();
        assert!(DevDevices::new(&dev).open(&device).is_err());
    }

    #[test]
    fn missing_programs_are_reported() {
        // `ip` exists on Linux hosts, so try running it with a bad argument instead.
        let error = SystemRunner
            .run(Program::Ip, &["no-such-object".into()])
            .unwrap_err();
        assert!(error.starts_with("ip"), "{error}");
    }
}
