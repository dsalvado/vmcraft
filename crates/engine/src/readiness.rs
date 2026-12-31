//! Whether this computer is ready to run VMs (M9.2): every program and permission
//! vmcraft needs, each with what is missing and how it gets fixed. Reads only.
//!
//! [`check`] is a pure function of the [`Host`] and a [`Probe`] of the few facts the
//! host doesn't hold, so tests can give it any computer; [`Probe::read`] reads them from
//! this one.

use std::path::{Path, PathBuf};

use serde::Serialize;
use vm_core::branding::{AGENT_SERVICE, DISPLAY_NAME};

use crate::host::{Host, OLDEST_QEMU, version_text};

/// Below this much free space where new VMs go, the space item is `low`.
pub const LOW_SPACE_BYTES: u64 = 20 * 1024 * 1024 * 1024;

/// How much an item matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// No VM runs without it.
    Required,
    /// VMs run, but common ones (Windows 11, networks, enough disks) need it.
    Recommended,
    /// Only some features need it.
    Optional,
}

/// What was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Ok,
    /// There, but not enough (free space) or too old (QEMU).
    Low,
    Missing,
}

/// How a missing item gets fixed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Fix {
    /// `host.setup` fixes it, with one administrator's password.
    Setup,
    /// A package to install (craft-launcher installs these, or the distribution):
    /// the command for each family of distributions (none where none packages it),
    /// the guide's section on the parts, and the publisher's download page where
    /// there is no package (UI.17).
    Install {
        package: String,
        commands: Vec<InstallCommand>,
        guide: String,
        download: Option<String>,
    },
    /// A command the user runs, then what else to do.
    Command { command: String, then: String },
    /// Something only the user can do, such as freeing space or a firmware setting.
    Manual { what: String },
    /// `network.make-defaults` makes them, with no password (UI.19).
    Networks,
}

/// The command that installs a part on one family of distributions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallCommand {
    /// `debian`, `fedora` or `suse`, as [`Family::id`] names them.
    pub family: &'static str,
    /// The distributions it is for, as people know them.
    pub systems: &'static str,
    pub command: String,
}

/// A family of Linux distributions that share a package manager and package names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Debian, Ubuntu and those built on them (apt).
    Debian,
    /// Fedora, RHEL, CentOS Stream, AlmaLinux and Rocky (dnf).
    Fedora,
    /// openSUSE and SLES (zypper).
    Suse,
}

impl Family {
    pub const ALL: [Family; 3] = [Family::Debian, Family::Fedora, Family::Suse];

    pub fn id(self) -> &'static str {
        match self {
            Family::Debian => "debian",
            Family::Fedora => "fedora",
            Family::Suse => "suse",
        }
    }

    fn systems(self) -> &'static str {
        match self {
            Family::Debian => "Ubuntu and Debian",
            Family::Fedora => "Fedora",
            Family::Suse => "openSUSE",
        }
    }

    fn install(self) -> &'static str {
        match self {
            Family::Debian => "sudo apt install",
            Family::Fedora => "sudo dnf install",
            Family::Suse => "sudo zypper install",
        }
    }

    /// The family `/etc/os-release` names in its `ID` or `ID_LIKE`, if one of these.
    pub fn from_os_release(text: &str) -> Option<Family> {
        let mut words = Vec::new();
        for line in text.lines().take(200) {
            for key in ["ID=", "ID_LIKE="] {
                if let Some(value) = line.strip_prefix(key) {
                    words.extend(
                        value
                            .trim_matches(|c| c == '"' || c == '\'')
                            .split_whitespace()
                            .map(str::to_ascii_lowercase),
                    );
                }
            }
        }
        words.iter().find_map(|word| match word.as_str() {
            "debian" | "ubuntu" => Some(Family::Debian),
            "fedora" | "rhel" | "centos" => Some(Family::Fedora),
            "suse" | "opensuse" | "sles" => Some(Family::Suse),
            _ => None,
        })
    }

    /// This computer's family, from `/etc/os-release`.
    pub fn of_this_computer() -> Option<Family> {
        let text = std::fs::read_to_string("/etc/os-release")
            .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
            .ok()?;
        Family::from_os_release(&text)
    }
}

/// The packages each part comes in, for Ubuntu and Debian, Fedora and openSUSE, as
/// their package lists name them (checked 28 Dec 2026). virtio-win has none there.
const PACKAGES: &[(&str, [&str; 3])] = &[
    ("qemu", ["qemu-system-x86", "qemu-kvm", "qemu-x86"]),
    ("qemu-img", ["qemu-utils", "qemu-img", "qemu-tools"]),
    ("firmware", ["ovmf", "edk2-ovmf", "qemu-ovmf-x86_64"]),
    ("swtpm", ["swtpm swtpm-tools", "swtpm swtpm-tools", "swtpm"]),
    ("virtiofsd", ["virtiofsd", "virtiofsd", "virtiofsd"]),
];

/// Where virtio-win's publisher offers its ISO.
pub const VIRTIO_WIN_DOWNLOADS: &str =
    "https://github.com/virtio-win/virtio-win-pkg-scripts/blob/master/README.md";

/// The guide's section on getting the parts.
pub fn parts_guide() -> String {
    format!(
        "{}#getting-the-parts-vmcraft-uses",
        vm_core::guide::url("getting-started.md")
    )
}

/// One thing checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub id: &'static str,
    pub title: &'static str,
    pub level: Level,
    pub state: State,
    /// What was found, or what is missing, in a sentence.
    pub detail: String,
    /// What it is needed for.
    pub needed_for: &'static str,
    pub fix: Option<Fix>,
}

/// The facts the readiness check needs beyond the [`Host`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// Whether `/dev/kvm` exists at all (the host's `kvm` says whether it opens).
    pub kvm_device: bool,
    /// The user's name, for the command that adds them to the `kvm` group.
    pub user: Option<String>,
    /// Whether the user is listed in the group that owns `/dev/kvm`, though this
    /// session doesn't have it yet (signed in before being added).
    pub kvm_group_listed: bool,
    /// Bytes free where new VMs go, when it could be read.
    pub free_bytes: Option<u64>,
    /// Whether the network helper answered, or why not.
    pub helper: Result<(), String>,
    /// Whether the agent's systemd user service is installed: the user's own unit, or a
    /// package's turned on for this user.
    pub service: bool,
    /// The AppImage this app runs from, whose file the service's command names.
    pub appimage: Option<PathBuf>,
    /// Whether an IOMMU is on (devices for VMs, SR-IOV).
    pub iommu: bool,
    /// The default network kinds this host has no network of (UI.19).
    pub missing_networks: Vec<net::Mode>,
    /// Other firewalls' forward chains that drop what VMs on NAT networks send out,
    /// as the helper reads them; `None` when it can't say (PERF.7).
    pub forwarding_blocked_by: Option<Vec<String>>,
    /// Whether ufw is turned on, so the fix can be its command.
    pub ufw: bool,
}

impl Probe {
    /// Reads the facts from this computer. Changes nothing.
    pub fn read(host: &Host) -> Self {
        let (kvm_device, kvm_group_listed, user) = kvm_facts(Path::new("/dev/kvm"));
        Self {
            kvm_device,
            user,
            kvm_group_listed,
            free_bytes: free_bytes(&host.vm_folder),
            helper: helper(&host.netd_socket),
            service: service_unit().is_some_and(|unit| {
                unit.is_file()
                    || unit
                        .parent()
                        .map(|user| {
                            user.join("default.target.wants")
                                .join(unit.file_name().unwrap_or_default())
                        })
                        .is_some_and(|link| link.exists())
            }),
            appimage: crate::host::appimage().map(|image| image.file),
            iommu: std::fs::read_dir(host.sysfs.join("class/iommu"))
                .map(|mut entries| entries.next().is_some())
                .unwrap_or(false),
            missing_networks: crate::commands::network::missing_defaults(&host.networks),
            forwarding_blocked_by: forwarding_blocked_by(&host.netd_socket),
            ufw: std::fs::read_to_string("/etc/ufw/ufw.conf").is_ok_and(|text| {
                text.lines()
                    .any(|line| line.trim().eq_ignore_ascii_case("ENABLED=yes"))
            }),
        }
    }
}

/// Every item, required ones first.
pub fn check(host: &Host, probe: &Probe) -> Vec<Item> {
    let mut items = vec![
        kvm(host, probe),
        qemu(host),
        qemu_img(host),
        firmware(host),
        space(host, probe),
        network_helper(probe),
        swtpm(host),
        virtio_win(host),
        virtiofsd(host),
        service(probe),
        iommu(probe),
        networks(probe),
    ];
    if let Some(item) = forwarding(probe) {
        items.push(item);
    }
    items.sort_by_key(|item| match item.level {
        Level::Required => 0,
        Level::Recommended => 1,
        Level::Optional => 2,
    });
    items
}

/// Whether nothing required is missing.
pub fn ready(items: &[Item]) -> bool {
    items
        .iter()
        .all(|item| item.level != Level::Required || item.state == State::Ok)
}

fn item(id: &'static str, title: &'static str, level: Level, needed_for: &'static str) -> Item {
    Item {
        id,
        title,
        level,
        state: State::Ok,
        detail: String::new(),
        needed_for,
        fix: None,
    }
}

impl Item {
    fn ok(mut self, detail: impl Into<String>) -> Self {
        self.state = State::Ok;
        self.detail = detail.into();
        self
    }

    fn not_ok(mut self, state: State, detail: impl Into<String>, fix: Fix) -> Self {
        self.state = state;
        self.detail = detail.into();
        self.fix = Some(fix);
        self
    }
}

/// How to install the part `id` checks for, named `package` on Ubuntu and Debian.
fn install(id: &str, package: &str) -> Fix {
    let names = PACKAGES
        .iter()
        .find(|(part, _)| *part == id)
        .map(|(_, names)| names);
    let commands = names
        .map(|names| {
            Family::ALL
                .iter()
                .zip(names.iter())
                .map(|(family, name)| InstallCommand {
                    family: family.id(),
                    systems: family.systems(),
                    command: format!("{} {name}", family.install()),
                })
                .collect()
        })
        .unwrap_or_default();
    Fix::Install {
        package: package.to_owned(),
        commands,
        guide: parts_guide(),
        download: (id == "virtio-win").then(|| VIRTIO_WIN_DOWNLOADS.to_owned()),
    }
}

fn kvm(host: &Host, probe: &Probe) -> Item {
    let item = item(
        "kvm",
        "Hardware virtualization (KVM)",
        Level::Required,
        "Running VMs at full speed.",
    );
    if host.kvm {
        return item.ok("/dev/kvm opens for you.");
    }
    if !probe.kvm_device {
        return item.not_ok(
            State::Missing,
            "There is no /dev/kvm: virtualization is off in the computer's firmware, or the kvm module isn't loaded.",
            Fix::Manual {
                what: "Turn on Intel VT-x or AMD-V (sometimes called SVM) in the computer's firmware settings, then restart.".into(),
            },
        );
    }
    if probe.kvm_group_listed {
        return item.not_ok(
            State::Missing,
            "You were added to the kvm group after signing in, so this session doesn't have it yet.",
            Fix::Manual {
                what: "Sign out and in again (or restart).".into(),
            },
        );
    }
    let user = probe.user.as_deref().unwrap_or("$USER");
    item.not_ok(
        State::Missing,
        "/dev/kvm is there, but you aren't in the group allowed to open it.",
        Fix::Command {
            command: format!("sudo usermod -aG kvm {user}"),
            then: "Sign out and in again.".into(),
        },
    )
}

fn qemu(host: &Host) -> Item {
    let item = item("qemu", "QEMU", Level::Required, "Running every VM.");
    let oldest = version_text(OLDEST_QEMU);
    match (&host.qemu_x86_64, host.qemu_version) {
        (None, _) => item.not_ok(
            State::Missing,
            "qemu-system-x86_64 wasn't found.",
            install("qemu", "qemu-system-x86"),
        ),
        (Some(_), Some(version)) if version < OLDEST_QEMU => item.not_ok(
            State::Low,
            format!(
                "QEMU {} is installed; {DISPLAY_NAME} needs {oldest} or newer.",
                version_text(version)
            ),
            install("qemu", "qemu-system-x86"),
        ),
        (Some(_), Some(version)) => item.ok(format!("QEMU {}.", version_text(version))),
        (Some(_), None) => item.not_ok(
            State::Low,
            format!("qemu-system-x86_64 is there, but its version couldn't be read; {DISPLAY_NAME} needs {oldest} or newer."),
            install("qemu", "qemu-system-x86"),
        ),
    }
}

fn qemu_img(host: &Host) -> Item {
    let item = item(
        "qemu-img",
        "QEMU disk tools",
        Level::Required,
        "Making, copying and converting disks.",
    );
    if host.qemu_img.is_some() {
        item.ok("qemu-img is installed.")
    } else {
        item.not_ok(
            State::Missing,
            "qemu-img wasn't found.",
            install("qemu-img", "qemu-utils"),
        )
    }
}

fn firmware(host: &Host) -> Item {
    let item = item(
        "firmware",
        "UEFI firmware",
        Level::Recommended,
        "UEFI VMs, Secure Boot and Windows 11; BIOS VMs run without it.",
    );
    if host.firmware.is_empty() {
        return item.not_ok(
            State::Missing,
            "No UEFI firmware (OVMF) was found.",
            install("firmware", "ovmf"),
        );
    }
    let secure = host.firmware.iter().any(|f| f.has("secure-boot"));
    item.ok(if secure {
        "OVMF, with Secure Boot."
    } else {
        "OVMF, without Secure Boot."
    })
}

fn space(host: &Host, probe: &Probe) -> Item {
    let item = item(
        "space",
        "Free space for VMs",
        Level::Recommended,
        "Disks of new VMs, snapshots and suspended VMs' memory.",
    );
    let folder = host.vm_folder.display();
    match probe.free_bytes {
        None => item.not_ok(
            State::Missing,
            format!("The free space in {folder} couldn't be read."),
            Fix::Manual {
                what: "Choose a folder for new VMs that exists and you can write to.".into(),
            },
        ),
        Some(free) if free < LOW_SPACE_BYTES => item.not_ok(
            State::Low,
            format!("{} free in {folder}.", gib(free)),
            Fix::Manual {
                what: "Free some space, or choose a folder for new VMs on a larger disk.".into(),
            },
        ),
        Some(free) => item.ok(format!("{} free in {folder}.", gib(free))),
    }
}

fn gib(bytes: u64) -> String {
    let tenths = bytes / (1024 * 1024 * 1024 / 10);
    format!("{}.{} GiB", tenths / 10, tenths % 10)
}

fn network_helper(probe: &Probe) -> Item {
    let item = item(
        "network-helper",
        "Network helper",
        Level::Recommended,
        "Shared NAT, host-only and bridged networks, USB devices and isolated VMs' extras; each VM's own NAT works without it.",
    );
    match &probe.helper {
        Ok(()) => item.ok("Installed and running."),
        Err(why) => item.not_ok(
            State::Missing,
            format!("It isn't answering: {why}."),
            Fix::Setup,
        ),
    }
}

fn swtpm(host: &Host) -> Item {
    let item = item(
        "swtpm",
        "TPM emulator (swtpm)",
        Level::Recommended,
        "A TPM, which Windows 11 needs.",
    );
    match &host.swtpm {
        None => item.not_ok(
            State::Missing,
            "swtpm wasn't found.",
            install("swtpm", "swtpm"),
        ),
        Some(_) if host.swtpm_rules_missing => item.not_ok(
            State::Missing,
            "swtpm is installed, but AppArmor doesn't yet let it keep VMs' TPMs in their folders.",
            Fix::Setup,
        ),
        Some(_) => item.ok("Installed."),
    }
}

fn virtio_win(host: &Host) -> Item {
    let item = item(
        "virtio-win",
        "Windows drivers (virtio-win)",
        Level::Optional,
        "Windows guests' fast disk and network drivers and their guest tools.",
    );
    match &host.virtio_win {
        Ok(iso) => item.ok(format!("{}.", iso.path.display())),
        Err(why) => item.not_ok(
            State::Missing,
            why.clone(),
            install("virtio-win", "virtio-win"),
        ),
    }
}

fn virtiofsd(host: &Host) -> Item {
    let item = item(
        "virtiofsd",
        "Shared folders (virtiofsd)",
        Level::Optional,
        "Sharing this computer's folders with VMs.",
    );
    if host.virtiofsd.is_some() {
        item.ok("Installed.")
    } else {
        item.not_ok(
            State::Missing,
            "virtiofsd wasn't found.",
            install("virtiofsd", "virtiofsd"),
        )
    }
}

fn service(probe: &Probe) -> Item {
    let item = item(
        "service",
        "Background service",
        Level::Optional,
        "Starting VMs with the computer, shutting them down cleanly with it, and isolated VMs' CPU limits.",
    );
    if probe.service {
        item.ok("Installed.")
    } else {
        item.not_ok(
            State::Missing,
            "The background service isn't installed.",
            Fix::Command {
                command: match &probe.appimage {
                    Some(file) => {
                        format!("{} {AGENT_SERVICE} --install-service", shell_quoted(file))
                    }
                    None => format!("{AGENT_SERVICE} --install-service"),
                },
                then: "Nothing else: it starts at once and with the computer.".into(),
            },
        )
    }
}

fn networks(probe: &Probe) -> Item {
    let item = item(
        "networks",
        "Default networks",
        Level::Optional,
        "A host-only network (VMs and this computer) and a shared NAT network (VMs that see each other) to choose in the New VM wizard; each VM's own NAT works without them.",
    );
    let missing: Vec<&str> = probe
        .missing_networks
        .iter()
        .map(|mode| match mode {
            net::Mode::HostOnly => "host-only",
            net::Mode::Nat => "shared NAT",
            net::Mode::Private => "private",
            net::Mode::Bridged => "bridged",
        })
        .collect();
    if missing.is_empty() {
        item.ok("A host-only and a NAT network are set up.")
    } else {
        item.not_ok(
            State::Missing,
            format!("No {} network is set up yet.", missing.join(" or ")),
            Fix::Networks,
        )
    }
}

/// What lets VMs on NAT networks reach outside this computer (PERF.7): only said once
/// the helper could check.
fn forwarding(probe: &Probe) -> Option<Item> {
    let blocked = probe.forwarding_blocked_by.as_ref()?;
    let item = item(
        "forwarding",
        "Forwarding for NAT networks",
        Level::Optional,
        "VMs on shared NAT networks reaching outside this computer; new VMs go on the shared NAT network, which is faster than their own NAT, only when nothing stops it.",
    );
    if blocked.is_empty() {
        return Some(item.ok("Nothing on this computer stops it."));
    }
    let bridges = format!("{}b+", vm_core::branding::INTERFACE_PREFIX);
    let fix = if probe.ufw {
        Fix::Command {
            command: format!("sudo ufw route allow in on {bridges}"),
            then: "New VMs then go on the shared NAT network.".into(),
        }
    } else {
        Fix::Manual {
            what: format!(
                "Allow forwarding of what comes in on vmcraft's bridges ({bridges}) in that firewall."
            ),
        }
    };
    Some(item.not_ok(
        State::Missing,
        format!(
            "Another firewall drops what VMs on NAT networks send out ({}), so new VMs use their own NAT.",
            blocked.join(", ")
        ),
        fix,
    ))
}

fn iommu(probe: &Probe) -> Item {
    let item = item(
        "iommu",
        "IOMMU",
        Level::Optional,
        "Giving VMs network adapters' virtual functions (SR-IOV).",
    );
    if probe.iommu {
        item.ok("On.")
    } else {
        item.not_ok(
            State::Missing,
            "The IOMMU is off.",
            Fix::Manual {
                what: "Turn on VT-d or AMD-Vi in the computer's firmware and add intel_iommu=on or amd_iommu=on to the kernel's command line, then restart.".into(),
            },
        )
    }
}

/// `/dev/kvm`'s facts: whether it exists, whether the user is listed in its group
/// without this session having it, and the user's name.
#[cfg(unix)]
fn kvm_facts(device: &Path) -> (bool, bool, Option<String>) {
    use std::os::unix::fs::MetadataExt;

    use nix::unistd::{Gid, Group, User, getgroups, getuid};

    let user = User::from_uid(getuid())
        .ok()
        .flatten()
        .map(|user| user.name);
    let Ok(metadata) = std::fs::metadata(device) else {
        return (false, false, user);
    };
    let gid = Gid::from_raw(metadata.gid());
    let has_now = getgroups().is_ok_and(|groups| groups.contains(&gid));
    let listed = !has_now
        && user.as_ref().is_some_and(|name| {
            Group::from_gid(gid)
                .ok()
                .flatten()
                .is_some_and(|group| group.mem.iter().any(|member| member == name))
        });
    (true, listed, user)
}

#[cfg(not(unix))]
fn kvm_facts(_device: &Path) -> (bool, bool, Option<String>) {
    (false, false, None)
}

/// Bytes free to this user in `folder`, or in its nearest folder that exists.
#[cfg(unix)]
fn free_bytes(folder: &Path) -> Option<u64> {
    let existing = folder.ancestors().find(|dir| dir.is_dir())?;
    let stats = rustix::fs::statvfs(existing).ok()?;
    Some(stats.f_bavail.saturating_mul(stats.f_frsize))
}

#[cfg(not(unix))]
fn free_bytes(_folder: &Path) -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn helper(socket: &Path) -> Result<(), String> {
    netd::Client::connect(socket)
        .and_then(|mut client| client.call(&netd::Request::Hello))
        .map(|_| ())
        .map_err(|problem| problem.to_string())
}

#[cfg(not(target_os = "linux"))]
fn helper(_socket: &Path) -> Result<(), String> {
    Err("the network helper is for Linux hosts".into())
}

/// The helper protocol with `forward.status`.
#[cfg(target_os = "linux")]
const FORWARD_PROTOCOL: u64 = 9;

/// Other firewalls' forward chains that drop what VMs on NAT networks send out, as the
/// helper reads them (PERF.7); `None` when it isn't running or is too old to say.
#[cfg(target_os = "linux")]
pub fn forwarding_blocked_by(socket: &Path) -> Option<Vec<String>> {
    let mut client = netd::Client::connect(socket).ok()?;
    let hello = client.call(&netd::Request::Hello).ok()?;
    if hello.get("protocol").and_then(serde_json::Value::as_u64)? < FORWARD_PROTOCOL {
        return None;
    }
    let status = client.call(&netd::Request::ForwardStatus).ok()?;
    status.get("blocked_by")?.as_array().map(|chains| {
        chains
            .iter()
            .filter_map(serde_json::Value::as_str)
            .take(16)
            .map(|chain| chain.chars().take(64).collect())
            .collect()
    })
}

#[cfg(not(target_os = "linux"))]
pub fn forwarding_blocked_by(_socket: &Path) -> Option<Vec<String>> {
    None
}

/// `path` for a shell, in single quotes when it holds anything but plain characters.
fn shell_quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
    {
        text.into_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// Where the agent's user service is installed: `$XDG_CONFIG_HOME/systemd/user`, else
/// `~/.config/systemd/user`, as the agent writes it.
fn service_unit() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(
        config
            .join("systemd/user")
            .join(format!("{AGENT_SERVICE}.service")),
    )
}

#[cfg(test)]
mod tests;
