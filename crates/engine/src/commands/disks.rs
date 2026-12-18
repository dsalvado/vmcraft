//! Disks (HW.2): adding a disk to a shut-down VM (a new empty image, or a copy of an
//! image on this computer), removing one (keeping or deleting its image), and growing
//! one. Snapshots and linked clones are respected: a snapshot keeps the images it
//! froze, so removing a disk never deletes those, and a linked clone's template disk is
//! never touched. An encrypted VM's new disks are encrypted with its key.

use std::path::{Path, PathBuf};

use bundle::Bundle;
use serde_json::{Value, json};
use spec::{BundlePath, Disk, DiskBus, SsdReport, VmSpec};

use super::vm::open_repaired;
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params};
use crate::Engine;
use crate::encryption;

/// The most disks a VM takes.
pub const MAX_DISKS: usize = 16;
/// The largest disk, in GiB.
const MAX_GIB: u64 = 65536;
const GIB: u64 = 1024 * 1024 * 1024;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");
const DISK: ParamSpec = ParamSpec::required(
    "disk",
    ParamKind::Text { max_len: 64 },
    "The disk's id, such as disk1.",
);

const ADD_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "size-gib",
        ParamKind::Integer {
            min: 1,
            max: MAX_GIB,
        },
        "The new disk's size in GiB (with image: grown to it when larger). Needed without image.",
    ),
    ParamSpec::optional(
        "image",
        ParamKind::Path,
        "A disk image on this computer (qcow2 or raw, absolute) to copy as the new disk; the original is left as it is.",
    ),
    ParamSpec::optional(
        "bus",
        ParamKind::Choice(&["virtio-scsi", "virtio-blk", "nvme", "sata"]),
        "How the guest sees the disk. Default: as the VM's first disk, else virtio-scsi (SATA for Windows without virtio drivers).",
    ),
    ParamSpec::optional(
        "ssd",
        ParamKind::Choice(&["automatic", "on", "off"]),
        "Report as SSD to the guest. Default: automatic, from the storage under the image.",
    ),
    ParamSpec::optional(
        "discard",
        ParamKind::Bool,
        "Pass the guest's TRIM through, returning freed space. Default: on.",
    ),
];

const REMOVE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    DISK,
    ParamSpec::optional(
        "delete-file",
        ParamKind::Bool,
        "Delete the disk's image too, unless a snapshot needs it. Default: keep it in the VM's folder.",
    ),
];

const GROW_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    DISK,
    ParamSpec::required(
        "size-gib",
        ParamKind::Integer {
            min: 1,
            max: MAX_GIB,
        },
        "The disk's new size in GiB, larger than it is. The guest then grows its partitions itself.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.disk-add",
            label: "Add Disk",
            description: "Adds a disk to the shut-down VM: a new empty one of a size, or a copy of a disk image on this computer.",
            shortcut: None,
            params: ADD_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(add),
        },
        Command {
            id: "vm.disk-remove",
            label: "Remove Disk",
            description: "Removes a disk from the shut-down VM, keeping its image in the VM's folder unless asked to delete it. Images a snapshot needs are always kept.",
            shortcut: None,
            params: REMOVE_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(remove),
        },
        Command {
            id: "vm.disk-grow",
            label: "Expand Disk",
            description: "Makes one of the shut-down VM's disks larger. Disks never shrink; the guest grows its own partitions afterwards.",
            shortcut: None,
            params: GROW_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(grow),
        },
    ]
}

/// The first `diskN` id no disk or drive of the VM has.
fn free_id(spec: &VmSpec) -> String {
    (0..)
        .map(|n| format!("disk{n}"))
        .find(|id| {
            !spec.disks.iter().any(|d| &d.id == id) && !spec.cdroms.iter().any(|c| &c.id == id)
        })
        .unwrap_or_else(|| "disk".into())
}

/// A file under `disks/` for disk `id` that doesn't exist yet.
fn free_file(bundle: &Bundle, id: &str) -> Result<BundlePath, CommandError> {
    for n in 0..1000 {
        let name = if n == 0 {
            format!("disks/{id}.qcow2")
        } else {
            format!("disks/{id}-new{n}.qcow2")
        };
        let path = BundlePath::new(&name).map_err(CommandError::failed)?;
        if std::fs::symlink_metadata(bundle.path_of(&path)).is_err() {
            return Ok(path);
        }
    }
    Err(CommandError::Failed(
        "no free file name in the VM's disks folder".into(),
    ))
}

fn qemu_img(engine: &Engine) -> Result<PathBuf, CommandError> {
    engine
        .host
        .qemu_img
        .clone()
        .ok_or_else(|| CommandError::Disabled("qemu-img is not installed.".into()))
}

/// The VM's key in a private file, for its encrypted disks; `None` when it has none.
fn key_file(engine: &Engine, spec: &VmSpec) -> Result<Option<tempfile::TempDir>, CommandError> {
    if !encryption::encrypted(spec) {
        return Ok(None);
    }
    let key = encryption::key(&engine.host, spec).map_err(CommandError::Failed)?;
    let folder = encryption::key_folder(&engine.host).map_err(CommandError::Failed)?;
    encryption::write_key_file(&folder.path().join(encryption::KEY_FILE), &key)
        .map_err(CommandError::failed)?;
    Ok(Some(folder))
}

fn bus(params: &Params, spec: &VmSpec) -> DiskBus {
    match params.text("bus") {
        Some("virtio-blk") => DiskBus::VirtioBlk,
        Some("nvme") => DiskBus::Nvme,
        Some("sata") => DiskBus::Sata,
        Some(_) => DiskBus::VirtioScsi,
        None => spec
            .disks
            .first()
            .map_or(DiskBus::VirtioScsi, |disk| disk.bus),
    }
}

fn add(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    if spec.disks.len() >= MAX_DISKS {
        return Err(CommandError::Disabled(format!(
            "A VM has at most {MAX_DISKS} disks."
        )));
    }
    let image = params.path("image");
    let size = params
        .integer("size-gib")
        .map(|gib| gib.saturating_mul(GIB));
    if image.is_none() && size.is_none() {
        return Err(CommandError::BadArguments(vec![
            "Give the new disk's size (size-gib), or an image to copy.".into(),
        ]));
    }
    let qemu_img = qemu_img(engine)?;
    let id = free_id(&spec);
    let file = free_file(&bundle, &id)?;
    let path = bundle.path_of(&file);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(CommandError::failed)?;
    }
    let had_tools_drive = crate::cmdline::tools_drive(&spec).is_ok();
    let disk = Disk {
        id: id.clone(),
        file,
        bus: bus(params, &spec),
        report_ssd: match params.text("ssd") {
            Some("on") => SsdReport::On,
            Some("off") => SsdReport::Off,
            _ => SsdReport::Automatic,
        },
        discard: params.flag("discard").unwrap_or(true),
        boot_order: None,
        base: None,
        encrypted: encryption::encrypted(&spec),
    };
    spec.disks.push(disk);
    // Checked before any image is made: SATA ports run out, for one.
    spec.validate()
        .map_err(|e| CommandError::BadArguments(vec![e.to_string()]))?;
    if had_tools_drive && let Err(why) = crate::cmdline::tools_drive(&spec) {
        return Err(CommandError::Disabled(format!(
            "No room for another SATA disk: {why}, and the guest tools drive needs the last one."
        )));
    }
    make_image(engine, &qemu_img, &spec, &path, image.as_deref(), size)?;
    if let Err(e) = bundle.save_spec(spec.clone()) {
        let _ = std::fs::remove_file(&path);
        return Err(CommandError::failed(e));
    }
    log::info!("VM {}: disk {id} added", spec.name);
    Ok(json!({"added": id, "disks": disks(&bundle, &spec)}))
}

/// Makes the new disk's image at `path`: `image` copied (grown to `size`), or a new
/// one of `size`; encrypted when the VM's disks are.
fn make_image(
    engine: &Engine,
    qemu_img: &Path,
    spec: &VmSpec,
    path: &Path,
    image: Option<&Path>,
    size: Option<u64>,
) -> Result<(), CommandError> {
    let keys = key_file(engine, spec)?;
    let key = keys
        .as_ref()
        .map(|folder| folder.path().join(encryption::KEY_FILE));
    let made = match (image, &key) {
        (Some(image), None) => crate::disk::import_disk(qemu_img, image, path, size.unwrap_or(0))
            .map_err(|e| e.to_string()),
        (Some(image), Some(key)) => {
            let plain = encryption::staging(path);
            let _ = std::fs::remove_file(&plain);
            let copied = crate::disk::import_disk(qemu_img, image, &plain, size.unwrap_or(0))
                .map_err(|e| e.to_string())
                .and_then(|()| encryption::convert(qemu_img, key, &plain, path, false));
            let _ = std::fs::remove_file(&plain);
            copied
        }
        (None, None) => {
            crate::disk::create_disk(qemu_img, path, size.unwrap_or(0)).map_err(|e| e.to_string())
        }
        (None, Some(key)) => encryption::create(qemu_img, key, path, size.unwrap_or(0)),
    };
    made.map_err(|why| {
        let _ = std::fs::remove_file(path);
        CommandError::Failed(why)
    })
}

fn remove(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let id = params.text("disk").unwrap_or_default();
    let mut spec = bundle.spec().clone();
    let Some(at) = spec.disks.iter().position(|disk| disk.id == id) else {
        return Err(CommandError::Disabled(format!(
            "The VM has no disk {id:?}."
        )));
    };
    let disk = spec.disks.remove(at);
    // Images a snapshot froze stay for it.
    let needed = snapshot_files(&bundle).map_err(CommandError::failed)?;
    let delete = params.flag("delete-file").unwrap_or(false);
    bundle
        .save_spec(spec.clone())
        .map_err(CommandError::failed)?;
    let file = bundle.path_of(&disk.file);
    let deleted = if delete && !needed.contains(&disk.file) {
        std::fs::remove_file(&file).map_err(|e| {
            CommandError::Failed(format!(
                "The disk is removed, but its image couldn't be deleted: {}: {e}",
                file.display()
            ))
        })?;
        true
    } else {
        false
    };
    log::info!("VM {}: disk {id} removed", spec.name);
    let mut out = json!({"removed": id, "deleted": deleted, "disks": disks(&bundle, &spec)});
    if delete
        && !deleted
        && let Some(object) = out.as_object_mut()
    {
        object.insert(
            "note".into(),
            json!("The disk's image stays: a snapshot needs it."),
        );
    }
    Ok(out)
}

/// Every image the VM's snapshots froze.
fn snapshot_files(bundle: &Bundle) -> Result<Vec<BundlePath>, bundle::BundleError> {
    let mut files = Vec::new();
    for snapshot in bundle.snapshots()?.snapshots() {
        let spec = bundle.snapshot_spec(snapshot.id)?;
        files.extend(spec.disks.into_iter().map(|disk| disk.file));
    }
    Ok(files)
}

fn grow(engine: &mut Engine, params: &Params) -> Output {
    let (bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let id = params.text("disk").unwrap_or_default();
    let spec = bundle.spec().clone();
    let disk = spec
        .disks
        .iter()
        .find(|disk| disk.id == id)
        .ok_or_else(|| CommandError::Disabled(format!("The VM has no disk {id:?}.")))?;
    let size = params.integer("size-gib").unwrap_or(0).saturating_mul(GIB);
    let path = bundle.path_of(&disk.file);
    let now = bundle::read_header(&path)
        .map_err(CommandError::failed)?
        .size;
    if size <= now {
        return Err(CommandError::BadArguments(vec![format!(
            "The disk is {} GiB already; give a larger size (disks never shrink).",
            now.div_ceil(GIB)
        )]));
    }
    let qemu_img = qemu_img(engine)?;
    if disk.encrypted {
        let keys = key_file(engine, &spec)?;
        let key = keys
            .as_ref()
            .map(|folder| folder.path().join(encryption::KEY_FILE))
            .ok_or_else(|| CommandError::Failed("no key for the encrypted disk".into()))?;
        encryption::resize(&qemu_img, &key, &path, size).map_err(CommandError::Failed)?;
    } else {
        crate::disk::grow(&qemu_img, &path, size).map_err(CommandError::failed)?;
    }
    log::info!("VM {}: disk {id} grown", spec.name);
    Ok(json!({"grown": id, "disks": disks(&bundle, &spec)}))
}

/// The VM's disks, each with its size as the guest sees it.
fn disks(bundle: &Bundle, spec: &VmSpec) -> Value {
    Value::Array(
        spec.disks
            .iter()
            .map(|disk| {
                let size = bundle::read_header(&bundle.path_of(&disk.file))
                    .ok()
                    .map(|header| header.size);
                json!({"id": disk.id, "file": disk.file.as_str(), "size_bytes": size,
                       "encrypted": disk.encrypted})
            })
            .collect(),
    )
}
