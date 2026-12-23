//! A VM's hardware and details in words, from `vm.info`: the device list the summary
//! page and Settings show ("Memory 4 GiB", "Hard disk (SCSI) 32 GiB"), and the details
//! beside it. Everything here reads the backend's answer as hostile: missing or odd
//! fields give "Unknown", long text is cut, and lists stop at a bound.

use serde_json::Value;

/// The most of one kind of device listed (disks, drives, adapters).
const MAX_EACH: usize = 16;

/// The most snapshots looked through for the current one.
const MAX_SNAPSHOTS: usize = 4096;

/// The longest description, as the backend takes it.
const MAX_DESCRIPTION: usize = 4096;

/// The most characters of a name or path shown.
const MAX_TEXT: usize = 256;

/// One line of the device list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// The icon's name in the craft catalogue.
    pub icon: &'static str,
    /// What the device is: "Memory", "Hard disk (SCSI)".
    pub label: String,
    /// What it has: "4 GiB", "32 GiB", "Empty".
    pub value: String,
}

impl Device {
    fn new(icon: &'static str, label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            icon,
            label: label.into(),
            value: value.into(),
        }
    }
}

fn text(value: &Value, pointer: &str) -> Option<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(|s| s.chars().take(MAX_TEXT).collect())
}

fn list<'a>(value: &'a Value, pointer: &str) -> impl Iterator<Item = &'a Value> {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_EACH)
}

/// A size in bytes as people read it: "32 GiB", "512 MiB", "1.5 TiB".
pub fn bytes_words(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KiB", "MiB", "GiB", "TiB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit + 1 < UNITS.len() {
        size /= 1024.0;
        unit += 1;
    }
    let name = UNITS.get(unit).copied().unwrap_or("bytes");
    if unit == 0 || (size - size.round()).abs() < 0.05 {
        format!("{size:.0} {name}")
    } else {
        format!("{size:.1} {name}")
    }
}

/// The memory size in MiB as people read it: "4 GiB", "512 MiB".
pub fn memory_words(mib: u64) -> String {
    bytes_words(mib.saturating_mul(1024 * 1024))
}

/// A disk bus as the device list names it.
fn bus_words(bus: &str) -> &'static str {
    match bus {
        "virtio-scsi" => "SCSI",
        "virtio-blk" => "VirtIO",
        "nvme" => "NVMe",
        "sata" => "SATA",
        _ => "Unknown bus",
    }
}

/// What a network adapter is connected to.
fn network_words(network: &Value) -> String {
    let name = text(network, "/network");
    match (text(network, "/mode").as_deref(), name) {
        (Some("nat"), _) => "NAT (this VM's own)".into(),
        (Some("disconnected"), _) => "Not connected".into(),
        (Some(mode), Some(name)) => {
            let (label, _) = crate::settings::mode_words(match mode {
                "nat-network" => "nat",
                other => other,
            });
            format!("{label}: {name}")
        }
        _ => "Unknown".into(),
    }
}

/// The last part of a path, for an inserted image.
fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
        .to_owned()
}

/// The VM's devices in the device list's order: memory, processors, disks,
/// CD/DVD drives, network adapters, USB, sound, display, then firmware and TPM.
pub fn devices(info: &Value) -> Vec<Device> {
    let mut devices = Vec::new();
    let memory = info
        .pointer("/spec/memory_mib")
        .and_then(Value::as_u64)
        .map_or_else(|| "Unknown".to_owned(), memory_words);
    devices.push(Device::new("layers", "Memory", memory));
    let cpus = info.pointer("/spec/cpu/count").and_then(Value::as_u64);
    let model = text(info, "/spec/cpu/model");
    let processors = match (cpus, model.as_deref()) {
        (Some(count), Some("host")) => format!("{count} (this computer's CPU)"),
        (Some(count), Some(model)) => format!("{count} ({model})"),
        (Some(count), None) => count.to_string(),
        (None, _) => "Unknown".into(),
    };
    devices.push(Device::new("gauge", "Processors", processors));
    for disk in list(info, "/spec/disks") {
        let id = text(disk, "/id").unwrap_or_default();
        let bus = text(disk, "/bus").unwrap_or_default();
        let size = info
            .get("disk_sizes")
            .and_then(|sizes| sizes.get(&id))
            .and_then(Value::as_u64)
            .map_or_else(|| "Size unknown".to_owned(), bytes_words);
        devices.push(Device::new(
            "drive",
            format!("Hard disk ({})", bus_words(&bus)),
            size,
        ));
    }
    for cdrom in list(info, "/spec/cdroms") {
        let media =
            text(cdrom, "/image").map_or_else(|| "Empty".to_owned(), |path| file_name(&path));
        devices.push(Device::new("file", "CD/DVD", media));
    }
    let nics: Vec<&Value> = list(info, "/spec/nics").collect();
    for (at, nic) in nics.iter().enumerate() {
        let label = if nics.len() > 1 {
            format!("Network adapter {}", at + 1)
        } else {
            "Network adapter".to_owned()
        };
        let network = nic.get("network").unwrap_or(&Value::Null);
        devices.push(Device::new("network", label, network_words(network)));
    }
    let rules = list(info, "/spec/usb").count();
    devices.push(Device::new(
        "link",
        "USB controller",
        match rules {
            0 => "USB 3".to_owned(),
            1 => "USB 3, 1 device rule".to_owned(),
            n => format!("USB 3, {n} device rules"),
        },
    ));
    let sound = match text(info, "/sound/output").as_deref() {
        Some("pipewire") => "Plays through PipeWire",
        Some("pulseaudio") => "Plays through PulseAudio",
        Some(_) => "Silent (no sound server)",
        None => "Unknown",
    };
    devices.push(Device::new("volume", "Sound card", sound));
    let heads = info
        .pointer("/display/heads")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    devices.push(Device::new(
        "monitor",
        "Display",
        if heads == 1 {
            "1 monitor".to_owned()
        } else {
            format!("{heads} monitors")
        },
    ));
    let firmware = match (
        text(info, "/spec/firmware/type").as_deref(),
        info.pointer("/spec/firmware/secure_boot")
            .and_then(Value::as_bool),
    ) {
        (Some("uefi"), Some(true)) => "UEFI with Secure Boot",
        (Some("uefi"), _) => "UEFI",
        (Some("bios"), _) => "BIOS",
        _ => "Unknown",
    };
    devices.push(Device::new("settings", "Firmware", firmware));
    if info.pointer("/spec/tpm").and_then(Value::as_bool) == Some(true) {
        devices.push(Device::new("lock", "Trusted Platform Module", "TPM 2.0"));
    }
    let shares = list(info, "/spec/shared_folders").count();
    if shares > 0 {
        devices.push(Device::new(
            "folder",
            "Shared folders",
            if shares == 1 {
                "1 folder".to_owned()
            } else {
                format!("{shares} folders")
            },
        ));
    }
    devices
}

/// The guest family in words.
fn family_words(family: &str) -> &'static str {
    match family {
        "linux" => "Linux",
        "windows" => "Windows",
        "bsd" => "BSD",
        "other" => "Other",
        _ => "Unknown",
    }
}

/// The VM's details: guest OS, machine, isolation and where its bundle is.
pub fn details(info: &Value, bundle: &str) -> Vec<(String, String)> {
    let mut details = Vec::new();
    let family = family_words(&text(info, "/spec/guest/family").unwrap_or_default());
    let guest = match text(info, "/spec/guest/variant") {
        Some(variant) => format!("{family} ({variant})"),
        None => family.to_owned(),
    };
    details.push(("Guest OS".to_owned(), guest));
    let machine = match (
        text(info, "/spec/machine/type"),
        text(info, "/spec/machine/version"),
        text(info, "/spec/arch"),
    ) {
        (Some(kind), Some(version), Some(arch)) => format!("{kind} {version}, {arch}"),
        (Some(kind), Some(version), None) => format!("{kind} {version}"),
        _ => "Unknown".to_owned(),
    };
    details.push(("Machine".to_owned(), machine));
    if let Some(note) = info.pointer("/machine_note").and_then(Value::as_str) {
        let note: String = note.chars().take(MAX_TEXT * 4).collect();
        details.push(("Compatibility".to_owned(), note));
    }
    if let Some(line) = isolation_line(info) {
        details.push(("Isolation".to_owned(), line));
    }
    if let Some(held) = info
        .get("isolation_held")
        .filter(|held| !held.is_null())
        .and_then(crate::settings::held_words)
    {
        let mut words = held;
        if let Some(first) = words.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        details.push(("Holds".to_owned(), format!("{words}.")));
    }
    let bundle: String = bundle.chars().take(MAX_TEXT * 4).collect();
    details.push(("Bundle".to_owned(), bundle));
    details
}

/// The VM's isolation in words: its preset, and what it means for this VM.
pub fn isolation_line(info: &Value) -> Option<String> {
    let preset = text(info, "/isolation")?;
    let label = text(info, "/isolation_label").unwrap_or_else(|| {
        let mut words = preset.replace('-', " ");
        if let Some(first) = words.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        words
    });
    let isolation = info.pointer("/spec/isolation");
    let flag =
        |key: &str| isolation.and_then(|i| i.get(key)).and_then(Value::as_bool) == Some(true);
    let why = match preset.as_str() {
        "regular" => "shares processors and memory with other VMs.".to_owned(),
        "isolated" => "cores and memory of its own while it runs.".to_owned(),
        _ => {
            let pages = isolation
                .and_then(|i| i.get("huge_pages"))
                .is_some_and(|p| !p.is_null());
            let missing: Vec<&str> = [
                (flag("dedicated_cores"), "dedicated cores"),
                (flag("emulator_core"), "a core for QEMU's own work"),
                (flag("numa_bind"), "memory near its cores"),
                (pages, "huge pages"),
                (flag("cache_share"), "a cache share"),
            ]
            .into_iter()
            .filter(|(on, _)| !on)
            .map(|(_, what)| what)
            .collect();
            if missing.is_empty() {
                "its own choice of isolated settings.".to_owned()
            } else {
                format!("everything but {}.", missing.join(", "))
            }
        }
    };
    Some(format!("{label} · {why}"))
}

/// The dates and snapshot lines of the summary page's details, from `vm.info` with
/// `snapshot.list` under `snapshot_list`.
pub fn history(info: &Value) -> Vec<(String, String)> {
    let date = |pointer: &str| {
        info.pointer(pointer)
            .and_then(Value::as_u64)
            .map(|seconds| crate::dialogs::created_text(Some(seconds)))
    };
    let mut lines = vec![(
        "Created on".to_owned(),
        date("/dates/created").unwrap_or_else(|| "Unknown".into()),
    )];
    let last = if info.pointer("/dates/started").and_then(Value::as_bool) == Some(false) {
        "Never".to_owned()
    } else {
        date("/dates/last_started").unwrap_or_else(|| "Unknown".into())
    };
    lines.push(("Last powered on".to_owned(), last));
    let current = text(info, "/snapshot_list/current");
    let snapshot = match current {
        None => "None".to_owned(),
        Some(id) => info
            .pointer("/snapshot_list/snapshots")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_SNAPSHOTS)
            .find(|s| s.get("id").and_then(Value::as_str) == Some(id.as_str()))
            .map(|s| {
                let name: String = s
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Unnamed")
                    .chars()
                    .take(MAX_TEXT)
                    .collect();
                let when = s.get("created").and_then(Value::as_u64);
                format!("{name} ({})", crate::dialogs::created_text(when))
            })
            .unwrap_or_else(|| "Unknown".to_owned()),
    };
    lines.push(("Snapshot".to_owned(), snapshot));
    lines
}

/// The VM's description from `vm.info`, cut to the longest the backend takes.
pub fn description(info: &Value) -> String {
    info.pointer("/spec/description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(MAX_DESCRIPTION)
        .collect()
}

#[cfg(test)]
mod tests;
