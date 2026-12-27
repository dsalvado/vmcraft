//! Importing a VM another program keeps in a folder with a `.vmx` file (M7.5b).
//!
//! The `.vmx` is read ([`ovf::vmx::parse`]) and mapped onto a spec ([`map`]) the way an
//! OVF is ([`crate::import_ovf`]), part by part with a row each: processors (and their
//! layout), memory, firmware and Secure Boot, disks, CD/DVD drive, network adapters,
//! and every device left out named. Each disk is checked with the disks it is based on
//! ([`ovf::vmdk::check_chain`]: split, flat or a snapshot's delta, every file a plain
//! one in the VM's folder), then by qemu-img's own reading
//! ([`crate::disk::vmdk_chain_size`]), and converted to qcow2 as the guest sees it now.
//! [`describe`] gives the rows before anything is copied (`vm.vmx-info`); the import
//! (`vm.import-vmx`) is a job whose last step is the OVF import's.
//!
//! Windows guests keep the controller and adapter models their drivers know: a
//! paravirtual SCSI or LSI SAS controller, NVMe or SATA; vmxnet3, e1000 or e1000e. The
//! VM page then offers virtio adapters once the guest tools are in. Linux and BSD guests
//! get SATA disks (NVMe kept) and virtio-net, as an OVF import gives them, since their
//! kernels have the drivers. Refused, with why: an encrypted VM (every VM with a TPM is
//! one), a suspended one, one whose disks are in use, and disks the checks refuse. The
//! VM's snapshots, its memory and its firmware's boot entries stay behind, and the rows
//! say so.

use std::fs;
use std::path::{Path, PathBuf};

use bundle::Bundle;
use ovf::vmdk::Chain;
use ovf::vmx::{Bus, DeviceKind, Vmx};
use serde_json::{Value, json};
use spec::{DiskBus, Firmware, GuestFamily, NicModel, VmSpec};
use uuid::Uuid;
use vm_core::branding::DISPLAY_NAME;

use crate::compat::State;
use crate::host::Host;
use crate::import_ovf::{
    Built, Choices, Devices, DiskPlan, Mapping, NicPlan, Staging, bus_name, clean_name,
    family_name, family_of_words, mac_of, model_name, row, size_text,
};
use crate::jobs::Ticket;

/// The most entries of the VM's folder looked through.
const MAX_FOLDER_ENTRIES: usize = 10_000;

/// The VM folder and its `.vmx`, from a path to either.
fn source_of(path: &Path) -> Result<(PathBuf, PathBuf), String> {
    if !path.is_absolute() {
        return Err(format!("{} isn't an absolute path.", path.display()));
    }
    let meta = path
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let is_vmx = |p: &Path| {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("vmx"))
    };
    if meta.is_dir() {
        let mut found = Vec::new();
        for entry in fs::read_dir(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .take(MAX_FOLDER_ENTRIES)
            .flatten()
        {
            let file = entry.path();
            if is_vmx(&file) && entry.file_type().is_ok_and(|t| t.is_file()) {
                found.push(file);
            }
        }
        return match found.as_slice() {
            [one] => Ok((path.to_owned(), one.clone())),
            [] => Err(format!("{} holds no .vmx file.", path.display())),
            _ => Err(format!(
                "{} holds {} .vmx files; choose the one to import.",
                path.display(),
                found.len()
            )),
        };
    }
    if !meta.is_file() {
        return Err(format!("{} isn't a regular file.", path.display()));
    }
    if !is_vmx(path) {
        return Err(format!("{} isn't a .vmx file.", path.display()));
    }
    let dir = path
        .parent()
        .ok_or_else(|| format!("{} has no folder.", path.display()))?;
    Ok((dir.to_owned(), path.to_owned()))
}

/// Reads a small regular file (never through a link) as settings.
fn read_settings(path: &Path) -> Result<Vmx, String> {
    let meta = path
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} isn't a regular file.", path.display()));
    }
    if meta.len() > ovf::vmx::MAX_VMX as u64 {
        return Err(format!("{} is too large.", path.display()));
    }
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    ovf::vmx::parse(&bytes).map_err(|e| e.to_string())
}

/// How many snapshots the VM's snapshot list (`.vmsd`) names; 0 when it has none.
fn snapshot_count(vmx_path: &Path) -> u64 {
    read_settings(&vmx_path.with_extension("vmsd"))
        .ok()
        .and_then(|list| list.number("snapshot.numsnapshots"))
        .unwrap_or(0)
}

/// Whether the VM is suspended: its `.vmx` names saved state, or the folder holds one.
fn suspended(dir: &Path, vmx: &Vmx) -> bool {
    if vmx
        .get("checkpoint.vmstate")
        .is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    fs::read_dir(dir)
        .map(|entries| {
            entries.take(MAX_FOLDER_ENTRIES).flatten().any(|entry| {
                entry
                    .path()
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("vmss"))
            })
        })
        .unwrap_or(false)
}

/// The first of `files` the other program has locked (a `<file>.lck` folder beside it,
/// there while the VM runs), if any.
fn locked<'a>(dir: &Path, files: &'a [String]) -> Option<&'a str> {
    files
        .iter()
        .find(|file| dir.join(format!("{file}.lck")).symlink_metadata().is_ok())
        .map(String::as_str)
}

/// The guest family a `.vmx`'s `guestOS` means.
fn guest_of(vmx: &Vmx) -> Option<GuestFamily> {
    let os = vmx.get("guestos")?.to_ascii_lowercase();
    if os.starts_with("longhorn") {
        // Windows Server 2008.
        return Some(GuestFamily::Windows);
    }
    family_of_words(&os.replace('-', " "))
}

/// The OS name the guest reported when it last ran (`prettyName` in the
/// `guestInfo.detailed.data` setting the other program's guest tools fill in).
fn reported_name(vmx: &Vmx) -> Option<String> {
    let data = vmx.get("guestinfo.detailed.data")?;
    let (_, rest) = data.split_once("prettyName='")?;
    let (name, _) = rest.split_once('\'')?;
    let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    (!name.trim().is_empty()).then(|| name.trim().to_owned())
}

/// What the original's controller was, as the user knows it.
fn controller_text(bus: Bus, model: Option<&str>) -> &'static str {
    match (bus, model) {
        (Bus::Nvme, _) => "NVMe",
        (Bus::Sata, _) => "SATA",
        (Bus::Ide, _) => "IDE",
        (Bus::Scsi, Some("pvscsi")) => "paravirtual SCSI",
        (Bus::Scsi, Some("lsisas1068")) => "LSI SAS",
        (Bus::Scsi, Some("buslogic")) => "BusLogic SCSI",
        (Bus::Scsi, _) => "LSI Logic SCSI",
    }
}

/// The controller a disk goes on here, and a note when the guest may not boot from it.
fn disk_bus(
    devices: Devices,
    guest: GuestFamily,
    bus: Bus,
    model: Option<&str>,
) -> (DiskBus, Option<&'static str>) {
    if devices == Devices::Virtio {
        return (DiskBus::VirtioScsi, None);
    }
    let kept = "QEMU doesn't count this controller among its security-supported devices.";
    let moved = "Windows starts only from a controller whose driver it loads at boot, so it may stop at startup with INACCESSIBLE_BOOT_DEVICE; if it does, import it again with virtio devices after installing the virtio storage driver in the original.";
    match (bus, guest) {
        (Bus::Nvme, _) => (DiskBus::Nvme, None),
        (_, GuestFamily::Linux | GuestFamily::Bsd) => (DiskBus::Sata, None),
        (Bus::Sata, _) => (DiskBus::Sata, None),
        (Bus::Scsi, _) if model == Some("pvscsi") => (DiskBus::Pvscsi, Some(kept)),
        (Bus::Scsi, _) if model == Some("lsisas1068") => (DiskBus::LsiSas, None),
        (Bus::Scsi, _) => (DiskBus::LsiSas, Some(moved)),
        (Bus::Ide, _) => (DiskBus::Sata, Some(moved)),
    }
}

/// The adapter model here for the original's.
fn nic_model(devices: Devices, guest: GuestFamily, model: Option<&str>) -> NicModel {
    match (devices, guest, model) {
        (Devices::Virtio, _, _) | (_, GuestFamily::Linux | GuestFamily::Bsd, _) => {
            NicModel::VirtioNet
        }
        (_, _, Some("vmxnet3")) => NicModel::Vmxnet3,
        (_, _, Some("e1000")) => NicModel::E1000,
        _ => NicModel::E1000e,
    }
}

/// A checked disk of the VM's folder, to convert.
#[derive(Debug, Clone)]
pub struct DiskSource {
    pub chain: Chain,
}

/// Maps the `.vmx` in `dir` onto a VM here, checking every disk. Refused (with why)
/// when the VM can't come across.
pub fn map(
    dir: &Path,
    vmx_path: &Path,
    vmx: &Vmx,
    choices: &Choices,
) -> Result<(Mapping, Vec<DiskSource>), String> {
    if vmx.any_key("encryption.") {
        return Err(
            "The VM is encrypted (every VM with a TPM is), and its keys can't come across: remove its encryption and its TPM in the program that made it, then import it."
                .into(),
        );
    }
    if suspended(dir, vmx) {
        return Err(
            "The VM is suspended, and its saved memory can't come across: resume it and shut it down in the program that made it, then import it."
                .into(),
        );
    }
    let mut rows = Vec::new();
    let named = guest_of(vmx);
    let guest = choices.guest.or(named).unwrap_or(GuestFamily::Other);
    let os_text = reported_name(vmx)
        .unwrap_or_else(|| vmx.get("guestos").unwrap_or("").chars().take(64).collect());
    rows.push(match (choices.guest, named) {
        (Some(_), _) => row(
            "Guest operating system",
            State::Ok,
            format!("{} (as asked).", family_name(guest)),
        ),
        (None, Some(_)) => row(
            "Guest operating system",
            State::Ok,
            format!("{os_text} ({}).", family_name(guest)),
        ),
        (None, None) => row(
            "Guest operating system",
            State::Note,
            "The VM doesn't say which OS it runs, so it is treated as another OS; choose it in Settings › Options.",
        ),
    });

    let cpus = match vmx
        .number("numvcpus")
        .or(Some(1))
        .and_then(|n| u32::try_from(n).ok())
    {
        Some(n) if (1..=spec::MAX_CPUS).contains(&n) => n,
        _ => {
            rows.push(row(
                "Processors",
                State::Note,
                "The VM gives no usable processor count: it gets 2.",
            ));
            2
        }
    };
    let cores_per_socket = vmx
        .number("cpuid.corespersocket")
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 1 && cpus.is_multiple_of(*n));
    if !rows.iter().any(|r| r.item == "Processors") {
        rows.push(row(
            "Processors",
            State::Ok,
            match cores_per_socket {
                Some(cores) => format!("{cpus}, {cores} cores in each socket."),
                None => format!("{cpus}."),
            },
        ));
    }
    let memory_mib = match vmx.number("memsize") {
        Some(m) if (spec::MIN_MEMORY_MIB..=spec::MAX_MEMORY_MIB).contains(&m) => {
            rows.push(row("Memory", State::Ok, format!("{m} MiB.")));
            m
        }
        _ => {
            rows.push(row(
                "Memory",
                State::Note,
                "The VM gives no usable memory size: it gets 2048 MiB.",
            ));
            2048
        }
    };
    let efi = vmx
        .get("firmware")
        .is_some_and(|f| f.trim().eq_ignore_ascii_case("efi"));
    let firmware = if efi {
        Firmware::Uefi {
            secure_boot: vmx.flag("uefi.secureboot.enabled") == Some(true),
        }
    } else {
        Firmware::Bios {}
    };
    rows.push(row(
        "Firmware",
        State::Ok,
        match firmware {
            Firmware::Bios {} => "BIOS.",
            Firmware::Uefi { secure_boot: true } => {
                "UEFI with Secure Boot. Its boot entries stay behind; the firmware finds the guest's boot loader itself."
            }
            Firmware::Uefi { secure_boot: false } => {
                "UEFI. Its boot entries stay behind; the firmware finds the guest's boot loader itself."
            }
        },
    ));
    let tpm = vmx.present("vtpm");
    if tpm {
        rows.push(row(
            "TPM",
            State::Note,
            "A new, empty TPM: the original's keys don't travel, so a disk sealed with them (BitLocker) asks for its recovery key at the first start.",
        ));
    }

    let devices = vmx.devices();
    let mut disks = Vec::new();
    let mut sources = Vec::new();
    for device in devices.iter() {
        match &device.kind {
            DeviceKind::Disk => {}
            DeviceKind::Other(kind) => {
                rows.push(row(
                    format!("Device {}", device.slot()),
                    State::Off,
                    format!("Left out: a {kind} device (such as one of the host's own disks) can't come across."),
                ));
                continue;
            }
            DeviceKind::CdImage | DeviceKind::CdHost => continue,
        }
        let n = disks.len() + 1;
        let file = device
            .file
            .as_deref()
            .ok_or_else(|| format!("Disk {n} ({}) names no file.", device.slot()))?;
        if !ovf::plain_name(file) {
            return Err(format!(
                "Disk {n} ({file}) isn't in the VM's folder; move it into the folder, or out of the VM, first."
            ));
        }
        let chain = ovf::vmdk::check_chain(dir, file).map_err(|e| e.to_string())?;
        if let Some(busy) = locked(dir, &chain.files) {
            return Err(format!(
                "Disk {n}'s file {busy} is in use by the program that runs the VM: shut the VM down there, then import it."
            ));
        }
        if chain.capacity_bytes < crate::disk::MIN_DISK_BYTES {
            return Err(format!("Disk {n}'s size is below 1 MiB."));
        }
        let model = device.controller_model.as_deref();
        let (bus, note) = disk_bus(choices.devices, guest, device.bus, model);
        let based = match chain.layers.len() {
            1 => String::new(),
            2 => ", as it is now (with the snapshot it is based on merged in)".into(),
            n => format!(
                ", as it is now (with the {} snapshots it is based on merged in)",
                n - 1
            ),
        };
        rows.push(row(
            format!("Disk {n}"),
            if note.is_some() {
                State::Note
            } else {
                State::Ok
            },
            format!(
                "{}, on {} (was on {}), from {file}{based}.{}",
                size_text(chain.capacity_bytes),
                bus_name(bus),
                controller_text(device.bus, model),
                note.map(|n| format!(" {n}")).unwrap_or_default(),
            ),
        ));
        disks.push(DiskPlan {
            id: format!("disk{}", n - 1),
            href: Some(file.to_owned()),
            capacity_bytes: chain.capacity_bytes,
            bus,
        });
        sources.push(DiskSource { chain });
    }
    if disks.len() > spec::MAX_DISKS {
        return Err(format!(
            "The VM has {} disks; {DISPLAY_NAME}'s VMs have at most {}.",
            disks.len(),
            spec::MAX_DISKS
        ));
    }
    if disks.is_empty() {
        rows.push(row(
            "Disks",
            State::Note,
            "The VM has no disk: it gets none, and boots from its CD/DVD drive or the network.",
        ));
    }

    let drives: Vec<_> = devices
        .iter()
        .filter(|d| matches!(d.kind, DeviceKind::CdImage | DeviceKind::CdHost))
        .collect();
    rows.push(row(
        "CD/DVD drive",
        State::Ok,
        match drives.first() {
            None => format!("One drive, empty, as every {DISPLAY_NAME} VM has."),
            Some(first) => match (&first.kind, first.file.as_deref()) {
                (DeviceKind::CdImage, Some(image)) => {
                    let name = Path::new(image)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    format!("One drive, empty (it held {name}; put a disc in it in Settings when the VM needs one).")
                }
                (DeviceKind::CdHost, _) => {
                    "One drive, empty (it was on one of the host's drives).".to_owned()
                }
                _ => "One drive, empty.".to_owned(),
            },
        },
    ));

    let mut nics = Vec::new();
    for (index, ethernet) in vmx.ethernets().iter().enumerate() {
        let n = index + 1;
        if nics.len() >= spec::MAX_NICS {
            rows.push(row(
                format!("Network adapter {n}"),
                State::Off,
                format!(
                    "Left out: {DISPLAY_NAME}'s VMs have at most {} adapters.",
                    spec::MAX_NICS
                ),
            ));
            continue;
        }
        let model = nic_model(choices.devices, guest, ethernet.model.as_deref());
        let mac = if choices.keep_macs {
            ethernet.mac.as_deref().and_then(mac_of)
        } else {
            None
        };
        let was = ethernet.model.as_deref().unwrap_or("an adapter");
        let on = match ethernet.connection.as_deref() {
            Some("nat") => " on NAT",
            Some("bridged") => " bridged",
            Some("hostonly") => " on host-only",
            Some(_) => " on a custom network",
            None => "",
        };
        let mac_text = match (choices.keep_macs, mac) {
            (true, Some(mac)) => format!(" Its MAC address {mac} is kept."),
            (true, None) => " The VM gives no usable MAC address: it gets a new one.".into(),
            (false, _) => " It gets a new MAC address.".into(),
        };
        let renamed = if guest == GuestFamily::Linux {
            " Linux names adapters after where they sit, so the guest may see it under a new name (such as enp1s0) and need its network settings changed to that name."
        } else {
            ""
        };
        let kept = if model == NicModel::Vmxnet3 {
            " QEMU doesn't count this adapter among its security-supported devices: switch to virtio once the guest tools are in (the VM page offers it)."
        } else {
            ""
        };
        rows.push(row(
            format!("Network adapter {n}"),
            if kept.is_empty() && renamed.is_empty() {
                State::Ok
            } else {
                State::Note
            },
            format!(
                "{} on this VM's own NAT (was {was}{on}); change its network in Settings.{mac_text}{renamed}{kept}",
                model_name(model)
            ),
        ));
        nics.push(NicPlan { model, mac });
    }

    let mut extra = |present: bool, item: &str, state: State, detail: String| {
        if present {
            rows.push(row(item, state, detail));
        }
    };
    extra(
        vmx.present("usb") || vmx.present("usb_xhci") || vmx.present("ehci"),
        "USB controller",
        State::Ok,
        format!(
            "{DISPLAY_NAME}'s own USB 3 controller; host devices are connected again in Settings."
        ),
    );
    extra(
        vmx.present("sound"),
        "Sound",
        State::Off,
        "Off: turn sound on in Settings › Hardware if the guest needs it.".into(),
    );
    extra(
        (0..4).any(|n| vmx.present(&format!("serial{n}"))),
        "Serial port",
        State::Note,
        format!(
            "The VM has {DISPLAY_NAME}'s own serial port; the original's settings aren't brought over."
        ),
    );
    extra(
        (0..3).any(|n| vmx.present(&format!("parallel{n}"))),
        "Parallel port",
        State::Off,
        format!("Left out: {DISPLAY_NAME} has no parallel port."),
    );
    extra(
        (0..2).any(|n| vmx.present(&format!("floppy{n}"))),
        "Floppy drive",
        State::Off,
        format!("Left out: {DISPLAY_NAME} has no floppy drive."),
    );
    let shares = vmx.shared_folders();
    extra(
        shares > 0,
        "Shared folders",
        State::Off,
        format!(
            "Not brought over ({shares}): add them again in Settings › Options; Linux guests mount them with the guest tools."
        ),
    );
    let snapshots = snapshot_count(vmx_path);
    extra(
        snapshots > 0,
        "Snapshots",
        State::Note,
        format!(
            "The VM comes over as it is now; its {snapshots} snapshot{} stay{} behind with the original.",
            if snapshots == 1 { "" } else { "s" },
            if snapshots == 1 { "s" } else { "" },
        ),
    );
    extra(
        vmx.flag("cleanshutdown") == Some(false),
        "Last shutdown",
        State::Note,
        "The VM wasn't shut down cleanly last time, so the guest may check its disks at the first start.".into(),
    );

    let description: String = vmx
        .get("annotation")
        .unwrap_or("")
        .chars()
        .take(spec::MAX_DESCRIPTION_CHARS)
        .collect();
    let fallback = vmx_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = choices
        .name
        .as_deref()
        .or(vmx.get("displayname"))
        .unwrap_or(&fallback);
    Ok((
        Mapping {
            name: clean_name(name),
            guest,
            cpus,
            cores_per_socket,
            memory_mib,
            firmware,
            tpm,
            disks,
            nics,
            description,
            rows,
        },
        sources,
    ))
}

/// Describes the VM in a `.vmx` folder without copying anything (`vm.vmx-info`): what
/// it becomes here, part by part.
pub fn describe(path: &Path, choices: &Choices) -> Result<Value, String> {
    let (dir, vmx_path) = source_of(path)?;
    let vmx = read_settings(&vmx_path)?;
    let (mapping, _) = map(&dir, &vmx_path, &vmx, choices)?;
    Ok(json!({
        "name": mapping.name,
        "guest": crate::catalog::family_name(mapping.guest),
        "os": reported_name(&vmx).or_else(|| vmx.get("guestos").map(str::to_owned)),
        "cpus": mapping.cpus,
        "memory_mib": mapping.memory_mib,
        "disks": mapping.disks.len(),
        "disk_bytes": mapping.disks.iter().map(|d| d.capacity_bytes).sum::<u64>(),
        "adapters": mapping.nics.len(),
        "vmx": vmx_path,
        "rows": mapping.rows,
    }))
}

/// Whether `folder` (absolute, perhaps not made yet) is `dir` or inside it, through
/// links and `..` too: its nearest existing folder is resolved, and the rest may not
/// climb.
fn inside(folder: &Path, dir: &Path) -> bool {
    let Ok(dir) = dir.canonicalize() else {
        return true;
    };
    let mut existing = folder;
    let mut rest = Vec::new();
    while existing.symlink_metadata().is_err() {
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                existing = parent;
            }
            // `..` at the end of a path that isn't there yet: refused as inside.
            _ => return true,
        }
    }
    let Ok(mut resolved) = existing.canonicalize() else {
        return true;
    };
    for name in rest.into_iter().rev() {
        resolved.push(name);
    }
    resolved.starts_with(&dir)
}

/// An import, checked and ready to run.
#[derive(Debug)]
pub struct Plan {
    dir: PathBuf,
    vmx_path: PathBuf,
    vmx: Vmx,
    folder: PathBuf,
    staging: PathBuf,
    mapping: Mapping,
    sources: Vec<DiskSource>,
    spec: VmSpec,
    qemu_img: Option<PathBuf>,
}

/// Checks an import of the VM at `path` (its folder or `.vmx`) into `folder` can start.
pub fn plan(
    host: &Host,
    path: &Path,
    folder: &Path,
    choices: &Choices,
    machine_version: String,
) -> Result<Plan, String> {
    let (dir, vmx_path) = source_of(path)?;
    let vmx = read_settings(&vmx_path)?;
    if !folder.is_absolute() {
        return Err(format!("{} isn't an absolute path.", folder.display()));
    }
    if inside(folder, &dir) {
        return Err("Choose a folder outside the VM's own folder for the imported VM.".into());
    }
    let (mapping, sources) = map(&dir, &vmx_path, &vmx, choices)?;
    let qemu_img = match (&host.qemu_img, mapping.disks.is_empty()) {
        (Some(qemu_img), _) => Some(qemu_img.clone()),
        (None, true) => None,
        (None, false) => {
            return Err("qemu-img is not installed (craft-launcher installs it with QEMU).".into());
        }
    };
    let tools_at_start = mapping.guest == GuestFamily::Windows && host.virtio_win.is_ok();
    let spec =
        crate::import_ovf::spec_of(&mapping, Uuid::new_v4(), machine_version, tools_at_start)?;
    spec.validate()
        .map_err(|e| format!("The VM doesn't fit {DISPLAY_NAME}'s limits: {e}"))?;
    fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let staging = folder.join(format!(".importing-{}", Uuid::new_v4().simple()));
    Ok(Plan {
        dir,
        vmx_path,
        vmx,
        folder: folder.to_owned(),
        staging,
        mapping,
        sources,
        spec,
        qemu_img,
    })
}

impl Plan {
    /// The VM's name, for the job's label.
    pub fn name(&self) -> &str {
        &self.mapping.name
    }

    /// Checks every disk again and converts it into the bundle in the staging folder,
    /// reporting through `ticket`. On failure or cancel, nothing is left behind; the
    /// original is only read.
    pub fn run(self, ticket: &Ticket) -> Result<Built, String> {
        if ticket.cancelled() {
            return Err("cancelled".into());
        }
        if read_settings(&self.vmx_path)? != self.vmx {
            return Err("The VM's .vmx changed while it was being imported.".into());
        }
        fs::create_dir(&self.staging).map_err(|e| format!("{}: {e}", self.staging.display()))?;
        let staging = Staging(self.staging.clone());
        let root = staging.0.join("vm");
        let bundle = Bundle::create(&root, self.spec.clone()).map_err(|e| e.to_string())?;
        let count = self.mapping.disks.len();
        for (n, ((plan, source), disk)) in self
            .mapping
            .disks
            .iter()
            .zip(&self.sources)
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
            let file = plan.href.as_deref().ok_or("A disk lost its file.")?;
            // Checked again now: the files may have changed since the plan.
            let chain = ovf::vmdk::check_chain(&self.dir, file).map_err(|e| e.to_string())?;
            if chain != source.chain {
                return Err(format!(
                    "Disk {}'s files changed while it was being imported.",
                    n + 1
                ));
            }
            if let Some(busy) = locked(&self.dir, &chain.files) {
                return Err(format!(
                    "Disk {}'s file {busy} is in use by the program that runs the VM: shut the VM down there, then import it.",
                    n + 1
                ));
            }
            let allowed: Vec<PathBuf> = chain.files.iter().map(|f| self.dir.join(f)).collect();
            let top = self.dir.join(file);
            crate::disk::vmdk_chain_size(qemu_img, &top, chain.layers.len(), &allowed)
                .map_err(|e| e.to_string())?;
            let to = bundle.path_of(&disk.file);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            crate::disk::import_vmdk(qemu_img, &top, &to, plan.capacity_bytes)
                .map_err(|e| e.to_string())?;
        }
        if ticket.cancelled() {
            return Err("cancelled".into());
        }
        Ok(Built::new(
            staging,
            root,
            self.folder,
            self.mapping.name,
            self.mapping.rows,
            "a .vmx folder",
        ))
    }
}

#[cfg(test)]
mod tests;
