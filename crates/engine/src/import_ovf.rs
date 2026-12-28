//! Importing a VM from another program's OVF or OVA (M7.5).
//!
//! The descriptor is read ([`ovf::parse`]) and mapped onto a vmcraft spec ([`map`]):
//! processors, memory, firmware, TPM, disks, CD/DVD drive and network adapters, each
//! with a row saying what it became, and every device vmcraft leaves out named, never
//! silently dropped. [`describe`] gives that before anything is unpacked
//! (`vm.ovf-info`). The import itself (`vm.import-ovf`) is a job: an OVA is unpacked
//! into a staging folder next to where the VM goes, every file is checked against the
//! manifest when there is one, each VMDK is checked ([`ovf::vmdk::check`], then
//! [`crate::disk::vmdk_size`]) and converted to qcow2 by qemu-img with its format given,
//! and the bundle is placed and added to the library under the engine. Cancelled or
//! failed, nothing is left behind.
//!
//! The devices are the ones the guest has drivers for (SATA disks, NVMe kept, e1000e
//! adapters for Windows) unless asked for virtio; MAC addresses are new unless asked to
//! keep them, and every adapter starts on the VM's own NAT.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use bundle::Bundle;
use ovf::{Envelope, Hashes, Manifest, Sums};
use serde::Serialize;
use serde_json::{Value, json};
use spec::{
    Arch, Cdrom, Cpu, Disk, DiskBus, Firmware, GuestFamily, GuestOs, Isolation, MacAddress,
    Machine, MachineType, NetworkAttachment, Nic, NicModel, SsdReport, VmSpec,
};
use uuid::Uuid;

use crate::compat::{self, Facts, State};
use crate::host::Host;
use crate::jobs::Ticket;
use crate::library::Library;

/// The largest `.ovf` file read next to its disks.
const MAX_DESCRIPTOR_FILE: u64 = ovf::envelope::MAX_DESCRIPTOR as u64;

/// Which devices the imported VM gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Devices {
    /// Ones the guest has drivers for already: SATA disks (NVMe kept), and e1000e
    /// adapters for Windows and unknown guests (virtio-net for Linux and BSD, whose
    /// kernels have it).
    Compatible,
    /// virtio disks and adapters, the fastest, for guests that have virtio drivers.
    Virtio,
}

impl Devices {
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "compatible" => Some(Self::Compatible),
            "virtio" => Some(Self::Virtio),
            _ => None,
        }
    }
}

/// What the import does with one part of the VM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub item: String,
    pub state: State,
    pub detail: String,
}

pub(crate) fn row(item: impl Into<String>, state: State, detail: impl Into<String>) -> Row {
    Row {
        item: item.into(),
        state,
        detail: detail.into(),
    }
}

/// A disk the import makes: from a file of the package, or empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskPlan {
    pub id: String,
    pub href: Option<String>,
    pub capacity_bytes: u64,
    pub bus: DiskBus,
}

/// A network adapter the import makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NicPlan {
    pub model: NicModel,
    /// The original's MAC address, when asked to keep it.
    pub mac: Option<MacAddress>,
}

/// The VM a descriptor maps to, and a row for each of its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    pub name: String,
    pub guest: GuestFamily,
    pub cpus: u32,
    /// Cores in each socket, when the original names a layout.
    pub cores_per_socket: Option<u32>,
    pub memory_mib: u64,
    pub firmware: Firmware,
    pub tpm: bool,
    pub disks: Vec<DiskPlan>,
    pub nics: Vec<NicPlan>,
    pub description: String,
    pub rows: Vec<Row>,
}

/// Choices for the import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choices {
    pub devices: Devices,
    pub guest: Option<GuestFamily>,
    pub keep_macs: bool,
    pub name: Option<String>,
}

impl Default for Choices {
    fn default() -> Self {
        Self {
            devices: Devices::Compatible,
            guest: None,
            keep_macs: false,
            name: None,
        }
    }
}

/// Words in a descriptor's OS names that mean Linux.
const LINUX_WORDS: &[&str] = &[
    "linux",
    "ubuntu",
    "debian",
    "centos",
    "rhel",
    "redhat",
    "red hat",
    "fedora",
    "suse",
    "sles",
    "oracle",
    "alma",
    "rocky",
    "arch",
    "gentoo",
    "mandriva",
    "mint",
    "coreos",
    "photon",
    "amazon",
    "turbolinux",
    "asianux",
    "mageia",
    "kali",
];

/// CIM operating system ids, read only when the descriptor names no OS in words.
const WINDOWS_IDS: &[u32] = &[
    58, 63, 67, 69, 70, 71, 72, 73, 74, 76, 77, 103, 105, 111, 112, 113, 114, 115, 116,
];
const LINUX_IDS: &[u32] = &[
    36, 79, 80, 82, 83, 84, 85, 86, 88, 89, 90, 91, 93, 94, 95, 96, 97, 98, 99, 100, 101, 106, 107,
    108, 109,
];
const BSD_IDS: &[u32] = &[42, 65, 78];

/// The guest family the descriptor names, if it names one.
pub fn guest_of(e: &Envelope) -> Option<GuestFamily> {
    let words = [e.os_type.as_deref(), e.os_description.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    family_of_words(&words).or_else(|| {
        let id = e.os_id?;
        if WINDOWS_IDS.contains(&id) {
            Some(GuestFamily::Windows)
        } else if LINUX_IDS.contains(&id) {
            Some(GuestFamily::Linux)
        } else if BSD_IDS.contains(&id) {
            Some(GuestFamily::Bsd)
        } else {
            None
        }
    })
}

/// The guest family an OS name in words means (`Ubuntu 64-bit`, `windows9-64`), if it
/// means one.
pub(crate) fn family_of_words(words: &str) -> Option<GuestFamily> {
    let words = words.to_ascii_lowercase();
    if !words.trim().is_empty() {
        if [
            "darwin", "macos", "mac os", "solaris", "netware", "os/2", "dos",
        ]
        .iter()
        .any(|w| words.contains(w))
        {
            return Some(GuestFamily::Other);
        }
        if words.contains("win") {
            return Some(GuestFamily::Windows);
        }
        if words.contains("bsd") {
            return Some(GuestFamily::Bsd);
        }
        if LINUX_WORDS.iter().any(|w| words.contains(w)) {
            return Some(GuestFamily::Linux);
        }
    }
    None
}

pub(crate) fn family_name(family: GuestFamily) -> &'static str {
    match family {
        GuestFamily::Linux => "Linux",
        GuestFamily::Windows => "Windows",
        GuestFamily::Bsd => "BSD",
        GuestFamily::Other => "another OS",
    }
}

pub(crate) fn bus_name(bus: DiskBus) -> &'static str {
    match bus {
        DiskBus::VirtioScsi => "virtio-scsi",
        DiskBus::VirtioBlk => "virtio-blk",
        DiskBus::Nvme => "NVMe",
        DiskBus::Sata => "SATA",
        DiskBus::Pvscsi => "paravirtual SCSI",
        DiskBus::LsiSas => "LSI SAS",
    }
}

pub(crate) fn model_name(model: NicModel) -> &'static str {
    match model {
        NicModel::VirtioNet => "virtio-net",
        NicModel::E1000e => "e1000e",
        NicModel::E1000 => "e1000",
        NicModel::Vmxnet3 => "vmxnet3",
    }
}

/// A size in GiB (or MiB below 1 GiB), for rows.
pub(crate) fn size_text(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        // In u128: a hostile OVF may give any capacity up to u64::MAX (M9.6).
        let tenths = (u128::from(bytes) * 10).div_ceil(1 << 30);
        if tenths.is_multiple_of(10) {
            format!("{} GiB", tenths / 10)
        } else {
            format!("{}.{} GiB", tenths / 10, tenths % 10)
        }
    } else {
        format!("{} MiB", bytes.div_ceil(1 << 20))
    }
}

/// The controller a disk hangs on, as the user knows it, and whether it is NVMe.
fn controller(e: &Envelope, item: &ovf::Item) -> (String, bool) {
    let Some(parent) = item.parent.as_deref().and_then(|p| e.item(p)) else {
        return ("an unnamed controller".into(), false);
    };
    let sub = parent.sub_type.clone().unwrap_or_default();
    let lower = sub.to_ascii_lowercase();
    match parent.resource_type {
        5 => ("IDE".into(), false),
        6 if lower.is_empty() => ("SCSI".into(), false),
        6 => (format!("SCSI ({sub})"), false),
        20 if lower.contains("nvme") => ("NVMe".into(), true),
        20 if lower.contains("ahci") || lower.contains("sata") => ("SATA".into(), false),
        20 if lower.contains("sas") => ("SAS".into(), false),
        _ if parent.name.is_empty() => ("an unnamed controller".into(), false),
        _ => (parent.name.clone(), false),
    }
}

/// A MAC address as a descriptor gives it (`00:50:56:...`, or VirtualBox's twelve hex
/// digits), if it is one a VM can use.
pub(crate) fn mac_of(text: &str) -> Option<MacAddress> {
    let digits: String = text.chars().filter(|c| !matches!(c, ':' | '-')).collect();
    if digits.len() != 12 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0u8; 6];
    for (n, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(digits.get(n * 2..n * 2 + 2)?, 16).ok()?;
    }
    MacAddress::new(bytes).ok()
}

/// The VM name: the asked one, else the descriptor's, cleaned and cut to the spec's
/// length.
pub(crate) fn clean_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(spec::MAX_NAME_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "Imported VM".into()
    } else {
        cleaned.to_owned()
    }
}

/// Maps the descriptor's VM onto vmcraft's devices. Refused (with why) when a disk
/// can't come across: compressed or chunked files, formats other than VMDK, disks
/// named but missing.
pub fn map(e: &Envelope, choices: &Choices) -> Result<Mapping, String> {
    let mut rows = Vec::new();
    let named = guest_of(e);
    let guest = choices.guest.or(named).unwrap_or(GuestFamily::Other);
    let os_words = e
        .os_description
        .clone()
        .or_else(|| e.os_type.clone())
        .unwrap_or_default();
    rows.push(match (choices.guest, named) {
        (Some(_), _) => row(
            "Guest operating system",
            State::Ok,
            format!("{} (as asked).", family_name(guest)),
        ),
        (None, Some(_)) => row(
            "Guest operating system",
            State::Ok,
            format!("{os_words} ({}).", family_name(guest)),
        ),
        (None, None) => row(
            "Guest operating system",
            State::Note,
            "The package doesn't say which OS the VM runs, so it is treated as another OS; choose it in Settings › Options.",
        ),
    });

    let cpus = match e.cpus().and_then(|n| u32::try_from(n).ok()) {
        Some(n) if (1..=spec::MAX_CPUS).contains(&n) => {
            rows.push(row("Processors", State::Ok, format!("{n}.")));
            n
        }
        _ => {
            rows.push(row(
                "Processors",
                State::Note,
                "The package gives no usable processor count: the VM gets 2.",
            ));
            2
        }
    };
    let memory_mib = match e.memory_mib() {
        Some(m) if (spec::MIN_MEMORY_MIB..=spec::MAX_MEMORY_MIB).contains(&m) => {
            rows.push(row("Memory", State::Ok, format!("{m} MiB.")));
            m
        }
        _ => {
            rows.push(row(
                "Memory",
                State::Note,
                "The package gives no usable memory size: the VM gets 2048 MiB.",
            ));
            2048
        }
    };
    let firmware = if e.efi {
        Firmware::Uefi {
            secure_boot: e.secure_boot,
        }
    } else {
        Firmware::Bios {}
    };
    rows.push(row(
        "Firmware",
        State::Ok,
        match firmware {
            Firmware::Bios {} => "BIOS.",
            Firmware::Uefi { secure_boot: true } => "UEFI with Secure Boot.",
            Firmware::Uefi { secure_boot: false } => "UEFI.",
        },
    ));
    if e.tpm {
        rows.push(row(
            "TPM",
            State::Note,
            "A new, empty TPM: the original's keys don't travel, so a disk sealed with them (BitLocker) asks for its recovery key at the first start.",
        ));
    }

    let mut disks = Vec::new();
    for item in e.items.iter().filter(|i| i.resource_type == 17) {
        let n = disks.len() + 1;
        let resource = item.host_resource.as_deref().unwrap_or("");
        let disk_id = resource
            .strip_prefix("ovf:/disk/")
            .or_else(|| resource.strip_prefix("/disk/"))
            .ok_or_else(|| {
                format!(
                    "Disk {n} ({}) doesn't name a disk of the package; vmcraft imports disks from its disk section.",
                    item.name
                )
            })?;
        let def = e.disk(disk_id).ok_or_else(|| {
            format!("The package is damaged: disk {disk_id} is used but not described.")
        })?;
        let href = match &def.file_ref {
            None => None,
            Some(file_id) => {
                let file = e.file(file_id).ok_or_else(|| {
                    format!("The package is damaged: disk {disk_id}'s file {file_id} isn't listed.")
                })?;
                if !ovf::plain_name(&file.href) {
                    return Err(format!(
                        "Disk {n}'s file {:?} isn't a plain file name in the package.",
                        file.href
                    ));
                }
                if let Some(how) = &file.compression {
                    return Err(format!(
                        "Disk {n}'s file {} is compressed ({how}) inside the package; export the VM again without compression.",
                        file.href
                    ));
                }
                if file.chunked {
                    return Err(format!(
                        "Disk {n}'s file {} is split into chunks; export the VM again as whole files.",
                        file.href
                    ));
                }
                let format = def.format.as_deref().unwrap_or("");
                if !format.to_ascii_lowercase().contains("vmdk") {
                    return Err(format!(
                        "Disk {n}'s format {format:?} isn't one vmcraft imports: only VMDK disks are."
                    ));
                }
                Some(file.href.clone())
            }
        };
        if def.capacity_bytes < crate::disk::MIN_DISK_BYTES {
            return Err(format!("Disk {n}'s size is below 1 MiB."));
        }
        let (was, nvme) = controller(e, item);
        let bus = match choices.devices {
            Devices::Virtio => DiskBus::VirtioScsi,
            Devices::Compatible if nvme => DiskBus::Nvme,
            Devices::Compatible => DiskBus::Sata,
        };
        rows.push(row(
            format!("Disk {n}"),
            State::Ok,
            match &href {
                Some(href) => format!(
                    "{}, on {} (was on {was}), from {href}.",
                    size_text(def.capacity_bytes),
                    bus_name(bus)
                ),
                None => format!(
                    "{}, empty, on {} (was on {was}).",
                    size_text(def.capacity_bytes),
                    bus_name(bus)
                ),
            },
        ));
        disks.push(DiskPlan {
            id: format!("disk{}", n - 1),
            href,
            capacity_bytes: def.capacity_bytes,
            bus,
        });
    }
    if disks.len() > spec::MAX_DISKS {
        return Err(format!(
            "The VM has {} disks; vmcraft's VMs have at most {}.",
            disks.len(),
            spec::MAX_DISKS
        ));
    }
    if disks.is_empty() {
        rows.push(row(
            "Disks",
            State::Note,
            "The package has no disk: the VM gets none, and boots from its CD/DVD drive or the network.",
        ));
    }

    let drives: Vec<&ovf::Item> = e
        .items
        .iter()
        .filter(|i| matches!(i.resource_type, 15 | 16))
        .collect();
    if drives.is_empty() {
        rows.push(row(
            "CD/DVD drive",
            State::Ok,
            "One drive, empty, as every vmcraft VM has.",
        ));
    }
    if let Some(first) = drives.first() {
        let with_image = drives.iter().any(|d| {
            d.host_resource
                .as_deref()
                .is_some_and(|r| r.contains("/file/"))
        });
        rows.push(row(
            "CD/DVD drive",
            if with_image { State::Note } else { State::Ok },
            if with_image {
                "One drive, empty: the disc image in the package isn't brought over.".to_owned()
            } else if drives.len() > 1 {
                format!("One drive, empty ({} in the package).", drives.len())
            } else {
                format!("One drive, empty (was {}).", first.name)
            },
        ));
    }

    let mut nics = Vec::new();
    for (index, item) in e.items.iter().filter(|i| i.resource_type == 10).enumerate() {
        let n = index + 1;
        if nics.len() >= spec::MAX_NICS {
            rows.push(row(
                format!("Network adapter {n}"),
                State::Off,
                format!(
                    "Left out: vmcraft's VMs have at most {} adapters.",
                    spec::MAX_NICS
                ),
            ));
            continue;
        }
        let model = match (choices.devices, guest) {
            (Devices::Virtio, _) | (_, GuestFamily::Linux | GuestFamily::Bsd) => {
                NicModel::VirtioNet
            }
            _ => NicModel::E1000e,
        };
        let original = item
            .address
            .as_deref()
            .or_else(|| e.vbox_macs.get(index).map(String::as_str));
        let mac = if choices.keep_macs {
            original.and_then(mac_of)
        } else {
            None
        };
        let was = item.sub_type.as_deref().unwrap_or("an adapter");
        let on = item
            .connection
            .as_deref()
            .map(|c| format!(" on {c:?}"))
            .unwrap_or_default();
        let mac_text = match (choices.keep_macs, mac) {
            (true, Some(mac)) => format!(" Its MAC address {mac} is kept."),
            (true, None) => " The package gives no usable MAC address: it gets a new one.".into(),
            (false, _) => " It gets a new MAC address.".into(),
        };
        rows.push(row(
            format!("Network adapter {n}"),
            State::Ok,
            format!(
                "{} on this VM's own NAT (was {was}{on}); change its network in Settings.{mac_text}",
                model_name(model)
            ),
        ));
        nics.push(NicPlan { model, mac });
    }

    for item in &e.items {
        let (item_name, state, detail) = match item.resource_type {
            3 | 4 | 5 | 6 | 10 | 15 | 16 | 17 | 20 => continue,
            23 => (
                "USB controller",
                State::Ok,
                "vmcraft's own USB 3 controller.",
            ),
            24 => ("Display", State::Ok, "vmcraft's own display."),
            14 => (
                "Floppy drive",
                State::Off,
                "Left out: vmcraft has no floppy drive.",
            ),
            35 => (
                "Sound",
                State::Off,
                "Off: turn sound on in Settings › Hardware if the guest needs it.",
            ),
            21 => (
                "Serial port",
                State::Note,
                "The VM has vmcraft's own serial port; the original's settings aren't brought over.",
            ),
            22 => (
                "Parallel port",
                State::Off,
                "Left out: vmcraft has no parallel port.",
            ),
            _ => {
                let what = if item.name.is_empty() {
                    format!("a device of type {}", item.resource_type)
                } else {
                    item.name.clone()
                };
                rows.push(row(
                    "Other device",
                    State::Off,
                    format!("Left out: {what}."),
                ));
                continue;
            }
        };
        if !rows.iter().any(|r| r.item == item_name) {
            rows.push(row(item_name, state, detail));
        }
    }

    let description: String = e
        .annotation
        .as_deref()
        .unwrap_or("")
        .chars()
        .take(spec::MAX_DESCRIPTION_CHARS)
        .collect();
    Ok(Mapping {
        name: clean_name(choices.name.as_deref().unwrap_or(&e.name)),
        guest,
        cpus,
        cores_per_socket: None,
        memory_mib,
        firmware,
        tpm: e.tpm,
        disks,
        nics,
        description,
        rows,
    })
}

/// A new locally administered MAC in QEMU's range.
fn fresh_mac() -> Result<MacAddress, String> {
    let [a, b, c, ..] = *Uuid::new_v4().as_bytes();
    MacAddress::new([0x52, 0x54, 0x00, a, b, c]).map_err(|e| e.to_string())
}

/// The spec of the imported VM.
pub fn spec_of(
    mapping: &Mapping,
    id: Uuid,
    machine_version: String,
    tools_at_start: bool,
) -> Result<VmSpec, String> {
    let disks = mapping
        .disks
        .iter()
        .enumerate()
        .map(|(n, plan)| {
            Ok(Disk {
                id: plan.id.clone(),
                file: spec::BundlePath::new(&format!("disks/{}.qcow2", plan.id))
                    .map_err(|e| e.to_string())?,
                bus: plan.bus,
                report_ssd: SsdReport::Automatic,
                discard: true,
                boot_order: (n == 0).then_some(1),
                base: None,
                encrypted: false,
                limits: None,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let nics = mapping
        .nics
        .iter()
        .enumerate()
        .map(|(n, plan)| {
            Ok(Nic {
                id: format!("net{n}"),
                model: plan.model,
                mac: match plan.mac {
                    Some(mac) => mac,
                    None => fresh_mac()?,
                },
                network: NetworkAttachment::Nat {
                    forwards: Vec::new(),
                },
                connect_at_power_on: true,
                sr_iov: false,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut macs: Vec<[u8; 6]> = nics.iter().map(|n| n.mac.bytes()).collect();
    macs.sort_unstable();
    macs.dedup();
    if macs.len() != nics.len() {
        return Err(
            "Two of the package's adapters have the same MAC address; import with new ones.".into(),
        );
    }
    Ok(VmSpec {
        spec_version: spec::SPEC_VERSION,
        id,
        name: mapping.name.clone(),
        guest: GuestOs {
            family: mapping.guest,
            variant: None,
        },
        arch: Arch::X86_64,
        machine: Machine {
            kind: MachineType::Q35,
            version: machine_version,
        },
        cpu: Cpu {
            count: mapping.cpus,
            model: "host".into(),
            cores_per_socket: mapping.cores_per_socket,
            nested: None,
            perf_counters: None,
        },
        memory_mib: mapping.memory_mib,
        firmware: mapping.firmware,
        tpm: mapping.tpm,
        disks,
        cdroms: vec![Cdrom {
            id: "cd0".into(),
            image: None,
            boot_order: Some(2),
            connect_at_power_on: true,
        }],
        nics,
        isolation: Isolation::default(),
        clipboard: false,
        microphone: false,
        sound_output: None,
        sound_input: None,
        usb_version: spec::UsbVersion::Usb3,
        template: false,
        displays: 1,
        tools_at_start,
        virtio_gpu: false,
        graphics_3d: false,
        virtio_at_next_start: false,
        autostart: None,
        shared_folders: Vec::new(),
        usb: Vec::new(),
        description: mapping.description.clone(),
        tools_reminder_off: false,
        options: spec::VmOptions::default(),
    })
}

/// The package as given: an OVA, or an OVF descriptor with its files beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    Ova(PathBuf),
    Ovf(PathBuf),
}

impl Source {
    fn of(path: &Path) -> Result<Self, String> {
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        if !path.is_absolute() {
            return Err(format!("{} isn't an absolute path.", path.display()));
        }
        match extension.as_deref() {
            Some("ova") => Ok(Self::Ova(path.to_owned())),
            Some("ovf") => Ok(Self::Ovf(path.to_owned())),
            _ => Err(format!(
                "{} isn't an OVA or OVF file (.ova or .ovf).",
                path.display()
            )),
        }
    }

    /// The descriptor's text, read without unpacking.
    fn descriptor(&self) -> Result<String, String> {
        match self {
            Self::Ova(path) => ovf::ova::read_descriptor(path)
                .map(|(_, text)| text)
                .map_err(|e| e.to_string()),
            Self::Ovf(path) => read_small(path, MAX_DESCRIPTOR_FILE),
        }
    }
}

/// A small regular file's text, never through a link.
fn read_small(path: &Path, limit: u64) -> Result<String, String> {
    let meta = path
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} isn't a regular file.", path.display()));
    }
    if meta.len() > limit {
        return Err(format!("{} is too large.", path.display()));
    }
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text =
        String::from_utf8(bytes).map_err(|_| format!("{} isn't UTF-8 text.", path.display()))?;
    Ok(text
        .strip_prefix('\u{feff}')
        .map(str::to_owned)
        .unwrap_or(text))
}

/// Describes the VM in an OVA or OVF without unpacking it (`vm.ovf-info`): what it
/// becomes here, part by part.
pub fn describe(path: &Path, choices: &Choices) -> Result<Value, String> {
    let source = Source::of(path)?;
    let envelope = ovf::parse(&source.descriptor()?).map_err(|e| e.to_string())?;
    let mapping = map(&envelope, choices)?;
    Ok(json!({
        "name": mapping.name,
        "guest": crate::catalog::family_name(mapping.guest),
        "os": envelope.os_description.or(envelope.os_type),
        "cpus": mapping.cpus,
        "memory_mib": mapping.memory_mib,
        "disks": mapping.disks.len(),
        "disk_bytes": mapping.disks.iter().map(|d| d.capacity_bytes).sum::<u64>(),
        "adapters": mapping.nics.len(),
        "rows": mapping.rows,
    }))
}

/// Removes the staging folder however the import ends.
#[derive(Debug)]
pub(crate) struct Staging(pub(crate) PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// An import, checked and ready to run.
#[derive(Debug)]
pub struct Plan {
    source: Source,
    folder: PathBuf,
    staging: PathBuf,
    envelope: Envelope,
    mapping: Mapping,
    spec: VmSpec,
    /// Here whenever the VM has disks.
    qemu_img: Option<PathBuf>,
}

/// Checks an import of `path` into `folder` can start: the descriptor reads and maps,
/// and qemu-img is here.
pub fn plan(
    host: &Host,
    path: &Path,
    folder: &Path,
    choices: &Choices,
    machine_version: String,
) -> Result<Plan, String> {
    let source = Source::of(path)?;
    let envelope = ovf::parse(&source.descriptor()?).map_err(|e| e.to_string())?;
    let mapping = map(&envelope, choices)?;
    let qemu_img = match (&host.qemu_img, mapping.disks.is_empty()) {
        (Some(qemu_img), _) => Some(qemu_img.clone()),
        (None, true) => None,
        (None, false) => {
            return Err("qemu-img is not installed (craft-launcher installs it with QEMU).".into());
        }
    };
    let tools_at_start = mapping.guest == GuestFamily::Windows && host.virtio_win.is_ok();
    let spec = spec_of(&mapping, Uuid::new_v4(), machine_version, tools_at_start)?;
    spec.validate()
        .map_err(|e| format!("The package's VM doesn't fit vmcraft's limits: {e}"))?;
    if !folder.is_absolute() {
        return Err(format!("{} isn't an absolute path.", folder.display()));
    }
    fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let staging = folder.join(format!(".importing-{}", Uuid::new_v4().simple()));
    Ok(Plan {
        source,
        folder: folder.to_owned(),
        staging,
        envelope,
        mapping,
        spec,
        qemu_img,
    })
}

/// A file of the package, with its hashes.
struct Checked {
    path: PathBuf,
    sums: Sums,
}

/// What the work hands its last step.
#[derive(Debug)]
pub struct Built {
    staging: Staging,
    root: PathBuf,
    folder: PathBuf,
    name: String,
    rows: Vec<Row>,
    /// Where the VM came from, for the log.
    from: &'static str,
}

impl Plan {
    /// The VM's name, for the job's label.
    pub fn name(&self) -> &str {
        &self.mapping.name
    }

    /// Unpacks or reads the package, checks it, converts its disks and writes the
    /// bundle in the staging folder, reporting through `ticket`. On failure or cancel,
    /// nothing is left behind.
    pub fn run(self, ticket: &Ticket) -> Result<Built, String> {
        if ticket.cancelled() {
            return Err("cancelled".into());
        }
        fs::create_dir(&self.staging).map_err(|e| format!("{}: {e}", self.staging.display()))?;
        let staging = Staging(self.staging.clone());
        let mut rows = self.mapping.rows.clone();
        let files = staging.0.join("files");
        fs::create_dir(&files).map_err(|e| format!("{}: {e}", files.display()))?;

        // Every file the package holds, hashed, and its manifest and certificate.
        let wanted: Vec<String> = self
            .mapping
            .disks
            .iter()
            .filter_map(|d| d.href.clone())
            .collect();
        let (descriptor_name, descriptor_sums, checked, manifest, signed) = match &self.source {
            Source::Ova(path) => {
                let total = fs::metadata(path).map(|m| m.len()).ok();
                ticket.phase("Unpacking and checking", total);
                let unpacked = ovf::ova::unpack(path, &files, &mut |done| ticket.progress(done))
                    .map_err(|e| e.to_string())?;
                if ovf::parse(&unpacked.descriptor).map_err(|e| e.to_string())? != self.envelope {
                    return Err("The package changed while it was being imported.".into());
                }
                let manifest_entry = unpacked
                    .entries
                    .iter()
                    .find(|e| e.name.to_ascii_lowercase().ends_with(".mf"));
                let manifest = match manifest_entry {
                    Some(entry) => Some(
                        Manifest::parse(&read_small(&entry.path, ovf::manifest::MAX_MANIFEST)?)
                            .map_err(|e| e.to_string())?,
                    ),
                    None => None,
                };
                let signed = unpacked
                    .entries
                    .iter()
                    .any(|e| e.name.to_ascii_lowercase().ends_with(".cert"));
                let descriptor_sums = unpacked
                    .entry(&unpacked.descriptor_name)
                    .map(|e| e.sums.clone())
                    .ok_or("The OVA lost its descriptor.")?;
                let mut checked = Vec::new();
                for name in &wanted {
                    let entry = unpacked.entry(name).ok_or_else(|| {
                        format!("The package is damaged: it doesn't hold {name}, which its descriptor names.")
                    })?;
                    checked.push((
                        name.clone(),
                        Checked {
                            path: entry.path.clone(),
                            sums: entry.sums.clone(),
                        },
                    ));
                }
                (
                    unpacked.descriptor_name.clone(),
                    descriptor_sums,
                    checked,
                    manifest,
                    signed,
                )
            }
            Source::Ovf(path) => {
                let dir = path.parent().ok_or("The descriptor has no folder.")?;
                let text = read_small(path, MAX_DESCRIPTOR_FILE)?;
                if ovf::parse(&text).map_err(|e| e.to_string())? != self.envelope {
                    return Err("The descriptor changed while it was being imported.".into());
                }
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or("The descriptor's name is unreadable.")?;
                let manifest_path = dir.join(format!("{stem}.mf"));
                let manifest = if manifest_path.symlink_metadata().is_ok() {
                    Some(
                        Manifest::parse(&read_small(&manifest_path, ovf::manifest::MAX_MANIFEST)?)
                            .map_err(|e| e.to_string())?,
                    )
                } else {
                    None
                };
                let signed = dir.join(format!("{stem}.cert")).symlink_metadata().is_ok();
                let total = wanted
                    .iter()
                    .filter_map(|name| fs::metadata(dir.join(name)).ok())
                    .map(|m| m.len())
                    .sum();
                ticket.phase("Checking", Some(total));
                let mut done = 0;
                let mut checked = Vec::new();
                for name in &wanted {
                    let file = dir.join(name);
                    let sums = hash_file(&file, &mut |read| ticket.progress(done + read))?;
                    done += fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                    checked.push((name.clone(), Checked { path: file, sums }));
                }
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("The descriptor's name is unreadable.")?
                    .to_owned();
                (name, Hashes::of(text.as_bytes()), checked, manifest, signed)
            }
        };
        if ticket.cancelled() {
            return Err("cancelled".into());
        }

        // The manifest, when there is one, lists and matches every file read.
        match &manifest {
            Some(manifest) => {
                let unlisted = |name: &str| {
                    format!(
                        "{name} isn't in the package's manifest, so it can't be checked; the package is damaged or was changed."
                    )
                };
                if !manifest
                    .check(&descriptor_name, &descriptor_sums)
                    .map_err(|e| e.to_string())?
                {
                    return Err(unlisted(&descriptor_name));
                }
                for (name, file) in &checked {
                    if !manifest
                        .check(name, &file.sums)
                        .map_err(|e| e.to_string())?
                    {
                        return Err(unlisted(name));
                    }
                }
                let algorithm = manifest
                    .strongest()
                    .map(ovf::Algorithm::name)
                    .unwrap_or("its");
                rows.push(row(
                    "Checksums",
                    State::Ok,
                    format!("Every file matched its {algorithm} checksum in the manifest."),
                ));
            }
            None => rows.push(row(
                "Checksums",
                State::Note,
                "The package has no manifest, so its files couldn't be checked for damage.",
            )),
        }
        if signed {
            rows.push(row(
                "Signature",
                State::Note,
                "The package is signed; vmcraft doesn't check the signature (the manifest's checksums were).",
            ));
        }

        // Each VMDK checked twice (vmcraft's reading, then qemu-img's) and converted.
        let root = staging.0.join("vm");
        let bundle = Bundle::create(&root, self.spec.clone()).map_err(|e| e.to_string())?;
        let count = self.mapping.disks.len();
        for (n, (plan, disk)) in self
            .mapping
            .disks
            .iter()
            .zip(&bundle.spec().disks)
            .enumerate()
        {
            if ticket.cancelled() {
                return Err("cancelled".into());
            }
            ticket.phase(format!("Converting disk {} of {count}", n + 1), None);
            let qemu_img = self
                .qemu_img
                .as_deref()
                .ok_or("qemu-img is not installed.")?;
            let to = bundle.path_of(&disk.file);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            match &plan.href {
                Some(href) => {
                    let file = &checked
                        .iter()
                        .find(|(name, _)| name == href)
                        .ok_or("A disk's file went missing.")?
                        .1
                        .path;
                    ovf::vmdk::check(file).map_err(|e| e.to_string())?;
                    crate::disk::vmdk_size(qemu_img, file).map_err(|e| e.to_string())?;
                    crate::disk::import_vmdk(qemu_img, file, &to, plan.capacity_bytes)
                        .map_err(|e| e.to_string())?;
                }
                None => crate::disk::create_disk(qemu_img, &to, plan.capacity_bytes)
                    .map_err(|e| e.to_string())?,
            }
        }
        // The package's own copies are no longer needed.
        let _ = fs::remove_dir_all(&files);
        if ticket.cancelled() {
            return Err("cancelled".into());
        }
        Ok(Built {
            staging,
            root,
            folder: self.folder,
            name: self.mapping.name,
            rows,
            from: "an OVF package",
        })
    }
}

/// The hashes of the file at `path` (a regular file, never through a link), reporting
/// the bytes read to `progress`, which returns false to cancel.
fn hash_file(path: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<Sums, String> {
    let shown = || path.display().to_string();
    let meta = path
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", shown()))?;
    if !meta.is_file() {
        return Err(format!("{} isn't a regular file.", shown()));
    }
    let mut file = fs::File::open(path).map_err(|e| format!("{}: {e}", shown()))?;
    let mut hashes = Hashes::default();
    let mut buffer = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("{}: {e}", shown()))?;
        if read == 0 {
            break;
        }
        hashes.update(buffer.get(..read).unwrap_or_default());
        done += read as u64;
        if !progress(done) {
            return Err("cancelled".into());
        }
    }
    Ok(hashes.finish())
}

impl Built {
    /// What an import made in `staging`: the bundle at `root`, to go to `folder`.
    pub(crate) fn new(
        staging: Staging,
        root: PathBuf,
        folder: PathBuf,
        name: String,
        rows: Vec<Row>,
        from: &'static str,
    ) -> Self {
        Self {
            staging,
            root,
            folder,
            name,
            rows,
            from,
        }
    }

    /// The last step, under the engine: places the VM and adds it to the library.
    /// Dropped without running (a cancelled job), it removes what was made.
    pub fn finish(self) -> crate::jobs::Finish {
        Box::new(move |engine: &mut crate::Engine| self.settle(engine))
    }

    fn settle(self, engine: &mut crate::Engine) -> Result<Value, String> {
        let host = &engine.host;
        let to = crate::move_in::free_folder(&self.folder, &self.name)?;
        crate::move_in::place(&self.root, &to)?;
        let bundle = Bundle::open(&to).map_err(|e| e.to_string())?;
        let mut library = Library::load(&host.library).map_err(|e| e.to_string())?;
        if let Err(e) = library
            .add(crate::move_in::entry(&bundle))
            .and_then(|_| library.save(&host.library))
        {
            // Not in the library: the folder goes, as if never made.
            let _ = fs::remove_dir_all(&to);
            return Err(e.to_string());
        }
        drop(self.staging);
        let compatibility = compat::check(
            host,
            bundle.spec(),
            None,
            &Facts {
                origin_cpu: None,
                memory_saved_by: None,
                suspended_by: None,
                read_only_shares: None,
            },
        );
        log::info!(
            "VM {} imported from {} to {}",
            bundle.spec().name,
            self.from,
            bundle.root().display()
        );
        Ok(json!({
            "bundle": bundle.root(),
            "id": bundle.spec().id,
            "name": bundle.spec().name,
            "rows": self.rows,
            "compatibility": compatibility,
            "starts": compat::starts(&compatibility),
        }))
    }
}

#[cfg(test)]
mod tests;
