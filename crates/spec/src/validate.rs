//! Checks on every value of a spec. Specs come from bundles, the API and other hosts,
//! so nothing is assumed: each rule here has a test.

use std::collections::HashSet;
use std::fmt;

use crate::{
    Arch, Firmware, Isolation, MachineType, NetworkAttachment, Preset, SPEC_VERSION, VmSpec,
};

pub const MAX_NAME_CHARS: usize = 100;
/// The longest VM description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 4096;
pub const MAX_CPUS: u32 = 1024;
pub const MIN_MEMORY_MIB: u64 = 16;
/// 16 TiB, far above any host today.
pub const MAX_MEMORY_MIB: u64 = 16 * 1024 * 1024;
pub const MAX_DISKS: usize = 64;
pub const MAX_CDROMS: usize = 4;
pub const MAX_NICS: usize = 16;
pub const MAX_FORWARDS: usize = 64;
/// The most displays (heads) a VM has.
pub const MAX_DISPLAYS: u8 = 4;
/// The most shared folders a VM has.
pub const MAX_SHARED_FOLDERS: usize = 16;
/// The most USB rules a VM has.
pub const MAX_USB_RULES: usize = 32;
/// The largest autostart order.
pub const MAX_AUTOSTART_ORDER: u32 = 999;
/// The longest autostart delay: an hour.
pub const MAX_AUTOSTART_DELAY_SECS: u32 = 3600;
const MAX_ID_LEN: usize = 32;
const MAX_SERIAL_LEN: usize = 126;
const MAX_HOST_PATH_LEN: usize = 4096;
/// Device ids vmcraft gives devices of its own (the SCSI controller).
const RESERVED_IDS: &[&str] = &["scsi0"];

/// One thing wrong with a spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The field, such as `name` or `disks[1].file`.
    pub field: String,
    /// What is wrong, in words a person can act on.
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

/// The first few problems, for an error message.
pub(crate) fn summary(problems: &[Problem]) -> String {
    let mut text: Vec<String> = problems.iter().take(3).map(Problem::to_string).collect();
    if problems.len() > 3 {
        text.push(format!("and {} more", problems.len() - 3));
    }
    text.join("; ")
}

pub(crate) struct Problems(Vec<Problem>);

impl Problems {
    fn add(&mut self, field: impl Into<String>, message: impl Into<String>) {
        self.0.push(Problem {
            field: field.into(),
            message: message.into(),
        });
    }
}

pub(crate) fn problems(spec: &VmSpec) -> Vec<Problem> {
    let mut p = Problems(Vec::new());

    if spec.spec_version != SPEC_VERSION {
        p.add(
            "spec_version",
            format!("must be {SPEC_VERSION} (read older specs with VmSpec::from_json)"),
        );
    }
    if spec.id.is_nil() {
        p.add("id", "must not be the nil UUID");
    }
    check_name(&mut p, &spec.name);
    for (field, device) in [
        ("sound_output", &spec.sound_output),
        ("sound_input", &spec.sound_input),
    ] {
        if let Some(device) = device
            && !is_sound_device(device)
        {
            p.add(
                field,
                "must be a sound device's name of 1 to 256 letters, digits, '.', '_', '-', ':', '@' or '+'",
            );
        }
    }
    if let Err(why) = check_description(&spec.description) {
        p.add("description", why);
    }
    if let Some(auto) = spec.options.auto_snapshots {
        if !(1..=crate::MAX_AUTO_SNAPSHOT_HOURS).contains(&auto.every_hours) {
            p.add(
                "options.auto_snapshots.every_hours",
                format!("must be 1 to {}", crate::MAX_AUTO_SNAPSHOT_HOURS),
            );
        }
        if !(1..=crate::MAX_AUTO_SNAPSHOTS_KEPT).contains(&auto.keep) {
            p.add(
                "options.auto_snapshots.keep",
                format!("must be 1 to {}", crate::MAX_AUTO_SNAPSHOTS_KEPT),
            );
        }
    }
    if let Some(account) = &spec.options.autologin
        && let Err(why) = check_account(account)
    {
        p.add("options.autologin", why);
    }
    if let Some(variant) = &spec.guest.variant
        && !is_catalog_id(variant)
    {
        p.add(
            "guest.variant",
            "must be 1 to 64 lowercase letters, digits, '.' or '-'",
        );
    }

    match (spec.arch, spec.machine.kind) {
        (Arch::X86_64, MachineType::Q35) | (Arch::Aarch64, MachineType::Virt) => {}
        (Arch::X86_64, _) => p.add("machine.type", "x86_64 guests use the q35 machine"),
        (Arch::Aarch64, _) => p.add("machine.type", "aarch64 guests use the virt machine"),
    }
    if !is_machine_version(&spec.machine.version) {
        p.add(
            "machine.version",
            "must be a QEMU machine version such as 8.2",
        );
    }
    if spec.arch == Arch::Aarch64 && matches!(spec.firmware, Firmware::Bios {}) {
        p.add("firmware", "aarch64 guests need UEFI firmware");
    }

    if !(1..=MAX_CPUS).contains(&spec.cpu.count) {
        p.add("cpu.count", format!("must be 1 to {MAX_CPUS}"));
    }
    if let Some(cores) = spec.cpu.cores_per_socket
        && (cores == 0 || !spec.cpu.count.is_multiple_of(cores))
    {
        p.add(
            "cpu.cores_per_socket",
            "must be at least 1 and divide the number of CPUs".to_owned(),
        );
    }
    if !is_cpu_model(&spec.cpu.model) {
        p.add(
            "cpu.model",
            "must be `host` or a CPU model name of 1 to 64 letters, digits, '.', '_' or '-'",
        );
    }
    if !(MIN_MEMORY_MIB..=MAX_MEMORY_MIB).contains(&spec.memory_mib) {
        p.add(
            "memory_mib",
            format!("must be {MIN_MEMORY_MIB} to {MAX_MEMORY_MIB} MiB"),
        );
    }

    if !(1..=MAX_DISPLAYS).contains(&spec.displays) {
        p.add("displays", format!("must be 1 to {MAX_DISPLAYS}"));
    }

    check_devices(&mut p, spec);
    check_host_integration(&mut p, spec);
    check_isolation(&mut p, "isolation", &spec.isolation, spec);
    if let Some(saved) = &spec.isolation.saved {
        if spec.isolation.preset() != Preset::Regular {
            p.add(
                "isolation.saved",
                "only a Regular VM keeps saved isolation settings",
            );
        }
        if saved.saved.is_some() {
            p.add(
                "isolation.saved.saved",
                "saved settings don't keep settings of their own",
            );
        }
        check_isolation(&mut p, "isolation.saved", saved, spec);
    }
    p.0
}

/// One set of isolation settings (the VM's, or those it saved).
fn check_isolation(p: &mut Problems, field: &str, isolation: &Isolation, spec: &VmSpec) {
    if isolation.emulator_core && !isolation.dedicated_cores {
        p.add(
            format!("{field}.emulator_core"),
            "a core for QEMU's threads needs dedicated cores",
        );
    }
    if isolation.cache_share && !isolation.dedicated_cores {
        p.add(
            format!("{field}.cache_share"),
            "a cache and bandwidth share needs dedicated cores",
        );
    }
    if let Some(weight) = isolation.cpu_weight
        && !(1..=crate::MAX_CPU_WEIGHT).contains(&weight)
    {
        p.add(
            format!("{field}.cpu_weight"),
            format!("must be 1 to {}", crate::MAX_CPU_WEIGHT),
        );
    }
    if let Some(limit) = isolation.cpu_limit_percent {
        let most = spec.cpu.count.saturating_mul(100);
        if !(1..=most).contains(&limit) {
            p.add(
                format!("{field}.cpu_limit_percent"),
                format!("must be 1 to {most} (100 for each virtual CPU)"),
            );
        }
        if isolation.dedicated_cores {
            p.add(
                format!("{field}.cpu_limit_percent"),
                "a VM with dedicated cores has no CPU limit",
            );
        }
    }
    if let Some(size) = isolation.huge_pages
        && !spec
            .memory_mib
            .saturating_mul(1024)
            .is_multiple_of(size.kib())
    {
        p.add(
            format!("{field}.huge_pages"),
            format!(
                "the memory must be a whole number of {} pages",
                match size {
                    crate::HugePageSize::M2 => "2 MiB",
                    crate::HugePageSize::G1 => "1 GiB",
                }
            ),
        );
    }
}

/// Autostart, shared folders and USB rules.
fn check_host_integration(p: &mut Problems, spec: &VmSpec) {
    if let Some(autostart) = &spec.autostart {
        if autostart.order > MAX_AUTOSTART_ORDER {
            p.add(
                "autostart.order",
                format!("must be 0 to {MAX_AUTOSTART_ORDER}"),
            );
        }
        if autostart.delay_secs > MAX_AUTOSTART_DELAY_SECS {
            p.add(
                "autostart.delay_secs",
                format!("must be 0 to {MAX_AUTOSTART_DELAY_SECS} seconds"),
            );
        }
        if spec.template {
            p.add("autostart", "a template is never started");
        }
    }

    if spec.shared_folders.len() > MAX_SHARED_FOLDERS {
        p.add(
            "shared_folders",
            format!("at most {MAX_SHARED_FOLDERS} shared folders"),
        );
    }
    let mut names = HashSet::new();
    for (i, folder) in spec.shared_folders.iter().enumerate() {
        if !is_share_name(&folder.name) {
            p.add(
                format!("shared_folders[{i}].name"),
                format!("must be 1 to {MAX_ID_LEN} letters, digits, '-' or '_', starting with a letter or digit"),
            );
        } else if !names.insert(folder.name.to_ascii_lowercase()) {
            p.add(
                format!("shared_folders[{i}].name"),
                format!("another shared folder is named {:?}", folder.name),
            );
        }
        if !is_absolute_host_path(&folder.host_path) {
            p.add(
                format!("shared_folders[{i}].host_path"),
                "must be an absolute path of at most 4096 bytes without control characters",
            );
        }
    }

    if spec.usb.len() > MAX_USB_RULES {
        p.add("usb", format!("at most {MAX_USB_RULES} USB devices"));
    }
    let mut rules = HashSet::new();
    for (i, rule) in spec.usb.iter().enumerate() {
        for (field, id) in [("vendor", &rule.vendor), ("product", &rule.product)] {
            if !is_usb_id(id) {
                p.add(
                    format!("usb[{i}].{field}"),
                    "must be four lowercase hex digits, such as 046d",
                );
            }
        }
        if let Some(serial) = &rule.serial
            && (serial.is_empty()
                || serial.len() > MAX_SERIAL_LEN
                || !serial.bytes().all(|b| b.is_ascii_graphic()))
        {
            p.add(
                format!("usb[{i}].serial"),
                format!("must be 1 to {MAX_SERIAL_LEN} printable characters without spaces"),
            );
        }
        if let Some(label) = &rule.label
            && (label.trim().is_empty()
                || label.chars().count() > MAX_NAME_CHARS
                || label.chars().any(char::is_control))
        {
            p.add(
                format!("usb[{i}].label"),
                format!("must be 1 to {MAX_NAME_CHARS} characters without control characters"),
            );
        }
        if !rules.insert((&rule.vendor, &rule.product, &rule.serial)) {
            p.add(format!("usb[{i}]"), "another rule names the same device");
        }
    }
}

/// A shared folder's name: 1 to 32 ASCII letters, digits, '-' or '_', starting with a
/// letter or digit.
pub(crate) fn is_share_name(name: &str) -> bool {
    (1..=MAX_ID_LEN).contains(&name.len())
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// An absolute path on some host: `/...` (Linux, macOS) or `C:\...` (Windows), at most
/// 4096 bytes, no control characters, no `..` part.
fn is_absolute_host_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    let posix = path.starts_with('/');
    let windows = bytes.len() >= 3
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && bytes.get(2) == Some(&b'\\');
    (posix || windows)
        && path.len() <= MAX_HOST_PATH_LEN
        && !path.chars().any(char::is_control)
        && !path.split(['/', '\\']).any(|part| part == "..")
}

/// Four lowercase hex digits.
fn is_usb_id(id: &str) -> bool {
    id.len() == 4
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Checks a Windows account name for autologin: 1 to [`crate::MAX_ACCOUNT_CHARS`]
/// characters, none of those Windows refuses in account names, no control characters.
pub fn check_account(account: &str) -> Result<(), &'static str> {
    let count = account.chars().count();
    if count == 0 || count > crate::MAX_ACCOUNT_CHARS {
        return Err("must be 1 to 20 characters");
    }
    if account.trim() != account || account.ends_with('.') {
        return Err("must not start or end with spaces, or end with a dot");
    }
    let refused = |c: char| c.is_control() || "\"/\\[]:;|=,+*?<>@".contains(c);
    if account.chars().any(refused) {
        return Err("must not hold control characters or any of \" / \\ [ ] : ; | = , + * ? < > @");
    }
    Ok(())
}

/// Whether `name` can be a sound server's device name: what QEMU's option parser
/// takes as it is.
pub fn is_sound_device(name: &str) -> bool {
    (1..=256).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:@+".contains(&b))
}

/// Checks a VM description: at most [`MAX_DESCRIPTION_CHARS`], and no control
/// characters but new lines and tabs.
pub fn check_description(description: &str) -> Result<(), &'static str> {
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err("must be at most 4096 characters");
    }
    if description
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err("must not contain control characters other than new lines and tabs");
    }
    Ok(())
}

fn check_name(p: &mut Problems, name: &str) {
    if name.trim().is_empty() {
        p.add("name", "must not be empty");
    } else if name.trim() != name {
        p.add("name", "must not start or end with spaces");
    }
    if name.chars().count() > MAX_NAME_CHARS {
        p.add(
            "name",
            format!("must be at most {MAX_NAME_CHARS} characters"),
        );
    }
    if name.chars().any(char::is_control) {
        p.add("name", "must not contain control characters");
    }
}

fn check_devices(p: &mut Problems, spec: &VmSpec) {
    if spec.disks.len() > MAX_DISKS {
        p.add("disks", format!("at most {MAX_DISKS} disks"));
    }
    if spec.cdroms.len() > MAX_CDROMS {
        p.add("cdroms", format!("at most {MAX_CDROMS} CD/DVD drives"));
    }
    if spec.nics.len() > MAX_NICS {
        p.add("nics", format!("at most {MAX_NICS} network adapters"));
    }

    let mut ids = HashSet::new();
    let mut boot_orders = HashSet::new();
    let mut check_id = |p: &mut Problems, field: String, id: &str| {
        if RESERVED_IDS.contains(&id) {
            p.add(field, format!("{id:?} is used by vmcraft itself"));
        } else if !is_device_id(id) {
            p.add(
                field,
                format!("must be 1 to {MAX_ID_LEN} lowercase letters, digits or '-'"),
            );
        } else if !ids.insert(id.to_owned()) {
            p.add(
                field,
                format!("the device id {id:?} is used more than once"),
            );
        }
    };

    let mut files = HashSet::new();
    for (i, disk) in spec.disks.iter().enumerate() {
        check_id(p, format!("disks[{i}].id"), &disk.id);
        if !files.insert(disk.file.as_str().to_ascii_lowercase()) {
            p.add(
                format!("disks[{i}].file"),
                "another disk uses the same file",
            );
        }
        if let Some(order) = disk.boot_order
            && !boot_orders.insert(order)
        {
            p.add(
                format!("disks[{i}].boot_order"),
                "another device has the same boot order",
            );
        }
        if let Some(limits) = disk.limits {
            if limits.iops.is_none() && limits.mib_per_sec.is_none() {
                p.add(
                    format!("disks[{i}].limits"),
                    "must cap operations or MiB a second, or be left out",
                );
            }
            if limits
                .iops
                .is_some_and(|n| !(1..=crate::MAX_DISK_IOPS).contains(&n))
            {
                p.add(
                    format!("disks[{i}].limits.iops"),
                    format!("must be 1 to {}", crate::MAX_DISK_IOPS),
                );
            }
            if limits
                .mib_per_sec
                .is_some_and(|n| !(1..=crate::MAX_DISK_MIB_PER_SEC).contains(&n))
            {
                p.add(
                    format!("disks[{i}].limits.mib_per_sec"),
                    format!("must be 1 to {}", crate::MAX_DISK_MIB_PER_SEC),
                );
            }
        }
        if let Some(base) = &disk.base {
            if !is_device_id(&base.disk) {
                p.add(
                    format!("disks[{i}].base.disk"),
                    format!("must be 1 to {MAX_ID_LEN} lowercase letters, digits or '-'"),
                );
            }
            if base.template == spec.id {
                p.add(
                    format!("disks[{i}].base.template"),
                    "a VM can't be its own template",
                );
            }
        }
    }
    for (i, cdrom) in spec.cdroms.iter().enumerate() {
        check_id(p, format!("cdroms[{i}].id"), &cdrom.id);
        if let Some(image) = &cdrom.image
            && (image.is_empty()
                || image.len() > MAX_HOST_PATH_LEN
                || image.chars().any(char::is_control))
        {
            p.add(
                format!("cdroms[{i}].image"),
                "must be a path of 1 to 4096 bytes without control characters",
            );
        }
        if let Some(order) = cdrom.boot_order
            && !boot_orders.insert(order)
        {
            p.add(
                format!("cdroms[{i}].boot_order"),
                "another device has the same boot order",
            );
        }
    }
    let mut macs = HashSet::new();
    for (i, nic) in spec.nics.iter().enumerate() {
        check_id(p, format!("nics[{i}].id"), &nic.id);
        if !macs.insert(nic.mac) {
            p.add(
                format!("nics[{i}].mac"),
                "another adapter has the same MAC address",
            );
        }
        if let Some(network) = nic.network.network()
            && !is_device_id(network)
        {
            p.add(
                format!("nics[{i}].network.network"),
                format!(
                    "must be a network name of 1 to {MAX_ID_LEN} lowercase letters, digits or '-'"
                ),
            );
        }
        if nic.sr_iov && !matches!(nic.network, NetworkAttachment::Bridged { .. }) {
            p.add(
                format!("nics[{i}].sr_iov"),
                "only an adapter on a bridged network can use a virtual function",
            );
        }
        if let NetworkAttachment::Nat { forwards } = &nic.network {
            check_forwards(p, &format!("nics[{i}].network.forwards"), forwards);
        }
    }
}

/// Port forwards: capped, ports not 0, and no two on the same host address and port.
pub(crate) fn check_forwards(p: &mut Problems, field: &str, forwards: &[crate::PortForward]) {
    if forwards.len() > MAX_FORWARDS {
        p.add(field, format!("at most {MAX_FORWARDS} port forwards"));
    }
    let mut seen = HashSet::new();
    for (i, forward) in forwards.iter().enumerate() {
        if forward.host_port == 0 || forward.guest_port == 0 {
            p.add(format!("{field}[{i}]"), "ports must be 1 to 65535");
        }
        if !seen.insert((forward.protocol, forward.host_address, forward.host_port)) {
            p.add(
                format!("{field}[{i}]"),
                "another forward uses the same host address and port",
            );
        }
    }
}

/// Lowercase ASCII letters, digits and '-', 1 to 32 long, starting with a letter or digit.
pub(crate) fn is_device_id(id: &str) -> bool {
    (1..=MAX_ID_LEN).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_catalog_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
}

fn is_cpu_model(model: &str) -> bool {
    (1..=64).contains(&model.len())
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `major.minor`, each one or two digits.
fn is_machine_version(version: &str) -> bool {
    let Some((major, minor)) = version.split_once('.') else {
        return false;
    };
    [major, minor]
        .iter()
        .all(|n| (1..=2).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
}
