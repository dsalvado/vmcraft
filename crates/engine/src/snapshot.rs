//! Taking snapshots ([`bundle::snapshots`] describes how they are kept).
//!
//! A snapshot freezes each disk's current image and puts an empty qcow2 overlay on top
//! of it, which the VM writes to from then on. A running VM is paused for the moment
//! of the snapshot, and its memory can be saved with it ([`take_running`]). The steps run in an
//! order that can be undone: the snapshot's folder (spec, UEFI variables, TPM state) and
//! the overlays are made first, then the tree is saved, then the spec is switched to the
//! overlays. A failure at any step removes what was made and puts the tree back.
//!
//! The last two steps are two file replacements; a crash between them (not a failure,
//! which is undone) leaves a tree whose current snapshot shares its images with the VM.
//! `vm.verify` reports that, and repairing it comes with revert and delete (M1.6).

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bundle::{
    Bundle, BundleError, BundleLock, Journal, MEMORY_FILE, SPEC_FILE, Snapshot, SnapshotTree,
    TreeError, is_overlay_name, read_header, snapshot_folder,
};
use serde_json::{Value, json};
use spec::{BundlePath, VmSpec};
use uuid::Uuid;

use crate::disk::{DiskError, create_overlay};
use crate::launcher::RunningVm;

/// Why a snapshot could not be taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError {
    #[error(transparent)]
    Bundle(#[from] BundleError),
    #[error("the snapshot tree: {0}")]
    Tree(#[from] TreeError),
    #[error(transparent)]
    Disk(#[from] DiskError),
    #[error("{path}: {message}")]
    Io { path: PathBuf, message: String },
    #[error("{0}: can't read its size: {1}")]
    Image(String, String),
    #[error("qemu-img is not installed")]
    NoQemuImg,
    #[error("the VM is suspended: resume it, or discard its saved state, first")]
    Suspended,
    #[error("the VM has no snapshot {0}")]
    Unknown(Uuid),
    #[error(
        "the running VM's current state is built on this snapshot; shut the VM down to delete it"
    )]
    InUse,
    #[error("QEMU: {0}")]
    Qmp(String),
    #[error("the VM's memory could not be saved: {0}")]
    Memory(String),
    #[error("{}", crate::launcher::TEMPLATE)]
    Template,
    #[error("the VM is already a template")]
    AlreadyTemplate,
    #[error("the VM is not a template")]
    NotTemplate,
    #[error(transparent)]
    Link(#[from] crate::linked::LinkError),
    #[error("a linked clone becomes a template only with its disks flattened")]
    LinkedTemplate,
    #[error(
        "{0} linked clone(s) are built on this template; delete them, or make full clones of them, first"
    )]
    HasClones(usize),
    #[error("{0}")]
    CloudInit(String),
    #[error("internal: {0}")]
    Internal(&'static str),
}

impl From<crate::cloud_init::CloudInitError> for SnapshotError {
    fn from(error: crate::cloud_init::CloudInitError) -> Self {
        Self::CloudInit(error.to_string())
    }
}

/// Refuses to change a template.
pub(crate) fn not_template(bundle: &Bundle) -> Result<(), SnapshotError> {
    if bundle.spec().template {
        Err(SnapshotError::Template)
    } else {
        Ok(())
    }
}

fn io(path: &Path, error: &std::io::Error) -> SnapshotError {
    SnapshotError::Io {
        path: path.to_owned(),
        message: error.to_string(),
    }
}

/// What the user names a new snapshot.
#[derive(Debug, Clone, Default)]
pub struct NewSnapshot {
    /// `None` for the next free "Snapshot N".
    pub name: Option<String>,
    pub description: String,
}

/// A snapshot just taken, and the images the VM now writes to, in spec order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    pub snapshot: Snapshot,
    pub images: Vec<BundlePath>,
    /// Something the user should know although the snapshot was taken.
    pub warning: Option<String>,
}

/// Takes a disk-only snapshot of the shut-down VM in `bundle`. The caller makes sure
/// the VM isn't running.
pub fn take_offline(
    bundle: &mut Bundle,
    qemu_img: Option<&Path>,
    new: NewSnapshot,
) -> Result<Taken, SnapshotError> {
    let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
    let plan = Plan::new(
        bundle,
        new,
        false,
        crate::cmdline::HYPERV_SET,
        None,
        crate::cmdline::DEVICE_LAYOUT,
    )?;
    let result = (|| {
        let folder = make_folder(bundle, &plan.snapshot)?;
        copy_state(bundle, &folder, &plan.files)?;
        create_overlays(bundle, qemu_img, &plan.overlays)?;
        record(bundle, &plan)?;
        bundle.end_operation(&plan.lock)?;
        Ok(())
    })();
    plan.finish(bundle, result.map(|()| None))
}

/// Takes a snapshot of the VM in `bundle`, running as `vm`: every disk at the same
/// moment, and its memory too when `memory` is set (check [`memory_blocker`] first).
///
/// The overlays are made while the VM runs. Then the VM is paused; its UEFI variables
/// and TPM state are copied and its memory saved; the overlays are added to QEMU; the
/// snapshot is recorded in the bundle; one QMP transaction moves every disk onto its
/// overlay; and the VM resumes. Recording comes before the switch so that a crash in
/// between never loses the VM's data: QEMU keeps writing to the image the spec's new
/// overlay is based on, and the journal undoes the records. A failed switch is undone
/// the same way.
pub fn take_running(
    bundle: &mut Bundle,
    vm: &mut RunningVm,
    qemu_img: Option<&Path>,
    new: NewSnapshot,
    memory: bool,
) -> Result<Taken, SnapshotError> {
    let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
    let plan = Plan::new(
        bundle,
        new,
        memory,
        vm.hyperv(),
        vm.qemu_version(),
        vm.layout(),
    )?;
    let result = (|| {
        let folder = make_folder(bundle, &plan.snapshot)?;
        create_overlays(bundle, qemu_img, &plan.overlays)?;
        let was_running = vm.status().map_err(qmp_error)?.running;
        vm.pause().map_err(qmp_error)?;
        let result = switch_paused(bundle, vm, &plan, &folder);
        // Resumed whatever happened. Once the disks have moved the snapshot is taken
        // and its files are in use, so a VM that won't resume is only a warning.
        let resumed = if was_running {
            vm.cont().map_err(qmp_error)
        } else {
            Ok(())
        };
        result?;
        Ok(resumed
            .err()
            .map(|error| format!("The snapshot was taken, but the VM stayed paused: {error}")))
    })();
    plan.finish(bundle, result)
}

/// What a repair did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repaired {
    /// An interrupted operation was undone: the VM is as it was before it.
    Undone,
    /// An interrupted snapshot deletion was carried through.
    Finished,
}

/// Recovers from an operation that stopped part-way, as its journal says. `None` when
/// there was nothing to recover. The caller makes sure no process runs the VM.
pub fn repair(
    bundle: &mut Bundle,
    qemu_img: Option<&Path>,
    library: &Path,
) -> Result<Option<Repaired>, SnapshotError> {
    let lock = bundle.lock()?;
    match bundle.journal()? {
        None => Ok(None),
        Some(Journal::Undo { .. }) => {
            bundle.undo(&lock)?;
            Ok(Some(Repaired::Undone))
        }
        Some(Journal::Delete { snapshot }) => {
            let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
            crate::delete::finish(bundle, &lock, qemu_img, library, snapshot)?;
            Ok(Some(Repaired::Finished))
        }
    }
}

/// A revert done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reverted {
    pub snapshot: Snapshot,
    /// The images the VM writes to now, in spec order.
    pub images: Vec<BundlePath>,
    /// The snapshot's saved memory, to start the VM from, when it has one that this
    /// vmcraft's devices can load.
    pub memory: Option<PathBuf>,
    /// The snapshot saved memory, but with other devices ([`crate::cmdline::DEVICE_LAYOUT`]),
    /// so the VM is left shut down.
    pub memory_unusable: bool,
    /// The snapshot's memory was saved by this QEMU version, newer than the host's, so
    /// the VM is left shut down.
    pub memory_saved_by_newer: Option<(u32, u32)>,
}

/// Returns the shut-down VM in `bundle` to snapshot `target`: its disks get new empty
/// overlays on the snapshot's images, its settings, UEFI variables and TPM state become
/// the snapshot's, and the snapshot becomes the current one. What the VM had since is
/// gone: its images are removed, and so is a suspended state. When the snapshot saved
/// memory, [`Reverted::memory`] says where, for the caller to start the VM from, unless
/// it was saved by a QEMU newer than `qemu`, the host's. The caller makes sure the VM
/// isn't running.
pub fn revert(
    bundle: &mut Bundle,
    qemu_img: Option<&Path>,
    target: Uuid,
    qemu: Option<(u32, u32)>,
) -> Result<Reverted, SnapshotError> {
    let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
    let lock = bundle.lock()?;
    not_template(bundle)?;
    let mut tree = bundle.snapshots()?;
    let snapshot = tree
        .get(target)
        .cloned()
        .ok_or(SnapshotError::Unknown(target))?;
    // A suspended state belongs to the disks being left behind, so it goes first. If the
    // revert is then undone, the VM is as after a power cut: safe.
    bundle.discard_suspended()?;
    bundle.verify_files()?;
    let spec = bundle.snapshot_spec(target)?;
    let folder = snapshot_folder(target).ok_or(SnapshotError::Internal("snapshot folder"))?;
    let (spec, overlays) = overlays_on(&spec, Uuid::new_v4())?;
    let left: Vec<BundlePath> = bundle.spec().disks.iter().map(|d| d.file.clone()).collect();
    let created = overlays.iter().map(|o| o.image.clone()).collect();
    bundle.begin_undoable(&lock, created, true)?;
    let result = (|| {
        create_overlays(bundle, qemu_img, &overlays)?;
        bundle.replace_state_with(&folder)?;
        tree.set_current(Some(target))?;
        bundle.save_snapshots(&tree)?;
        bundle.save_spec(spec)?;
        bundle.end_operation(&lock)?;
        Ok(())
    })();
    if let Err(error) = result {
        // If this fails too, the journal stays and the next check repairs it.
        let _ = bundle.undo(&lock);
        return Err(error);
    }
    remove_unused(bundle, &left, false);
    let saved_by_newer = snapshot
        .qemu
        .filter(|saved| snapshot.memory && qemu.is_some_and(|has| has < *saved));
    let usable = crate::cmdline::loadable_layout(snapshot.devices);
    let memory = (snapshot.memory && usable && saved_by_newer.is_none())
        .then(|| bundle.snapshot_dir(target).map(|dir| dir.join(MEMORY_FILE)))
        .flatten();
    Ok(Reverted {
        memory_unusable: snapshot.memory && !usable,
        memory_saved_by_newer: saved_by_newer,
        snapshot,
        images: overlays.into_iter().map(|o| o.image).collect(),
        memory,
    })
}

/// Removes images the VM no longer uses: those of `images` that neither the spec nor
/// any snapshot names, and that are overlays an operation made, unless `any_name` (the
/// images of a snapshot being deleted, base image included). Best effort: a leftover
/// file takes space, nothing more.
pub(crate) fn remove_unused(bundle: &Bundle, images: &[BundlePath], any_name: bool) {
    let Ok(tree) = bundle.snapshots() else {
        return;
    };
    let mut used: Vec<String> = bundle
        .spec()
        .disks
        .iter()
        .map(|d| d.file.as_str().to_ascii_lowercase())
        .collect();
    for snapshot in tree.snapshots() {
        let Ok(spec) = bundle.snapshot_spec(snapshot.id) else {
            return;
        };
        used.extend(
            spec.disks
                .iter()
                .map(|d| d.file.as_str().to_ascii_lowercase()),
        );
    }
    for image in images {
        if (any_name || is_overlay_name(image))
            && !used.contains(&image.as_str().to_ascii_lowercase())
        {
            let _ = fs::remove_file(bundle.path_of(image));
        }
    }
}

/// Why the running VM's memory can't be saved, or `None` when it can.
pub fn memory_blocker(spec: &VmSpec, qemu_version: Option<(u32, u32)>) -> Option<String> {
    // Saving to a file (`file:` migration) came in QEMU 8.2.
    if qemu_version.is_none_or(|version| version < (8, 2)) {
        return Some("Saving memory needs QEMU 8.2 or newer.".into());
    }
    // QEMU's vdagent saves its state only from machine version 10.1.
    if crate::cmdline::clipboard_blocks_saving(spec) {
        return Some(format!(
            "Clipboard sharing is on, and this VM's machine version ({}) can't save the clipboard with its memory. Turn clipboard sharing off in its settings, or use machine version 10.1 or later.",
            spec.machine.version
        ));
    }
    // virtiofs keeps its state (open files, the guest's handles on them) in virtiofsd,
    // outside QEMU, so QEMU refuses to save a VM using it.
    if !spec.shared_folders.is_empty() {
        return Some(
            "This VM has shared folders. Their state (the files the guest has open) is kept by virtiofsd, outside the VM, so it can't be saved with the VM's memory. Shut the VM down instead, or remove its shared folders.".into(),
        );
    }
    // The guest's OpenGL state is in the host's GPU driver ("virgl is not yet migratable").
    if crate::cmdline::uses_3d(spec) {
        return Some(
            "3D graphics are on. The guest's 3D state is kept by this computer's GPU driver, so it can't be saved with the VM's memory. Shut the VM down instead, or turn 3D graphics off in its settings.".into(),
        );
    }
    // Devices passed through from the host whose drivers can't save their state block
    // this too ("Can't be suspended: <device> can't save its state"); the spec has no
    // passthrough devices yet.
    None
}

/// The steps taken while the VM is paused, from copying its state to moving its disks.
fn switch_paused(
    bundle: &mut Bundle,
    vm: &mut RunningVm,
    plan: &Plan,
    folder: &Path,
) -> Result<(), SnapshotError> {
    copy_state(bundle, folder, &plan.files)?;
    if plan.snapshot.memory {
        vm.save_state(&folder.join(MEMORY_FILE), bundle.spec().memory_mib)
            .map_err(|e| SnapshotError::Memory(e.to_string()))?;
    }

    // Each overlay as a QEMU node, with no backing yet: the transaction sets it.
    let mut added: Vec<String> = Vec::new();
    let mut actions = Vec::new();
    let mut tops = Vec::new();
    let short = short_id(plan.snapshot.id);
    for (index, disk) in plan.spec.disks.iter().enumerate() {
        let Some(top) = vm.top_node(&disk.id).map(str::to_owned) else {
            remove_nodes(vm, &added);
            return Err(SnapshotError::Internal("a disk has no QEMU node"));
        };
        let node = format!("d{index}s{short}");
        let discard = if disk.discard { "unmap" } else { "ignore" };
        let mut file = json!({"driver": "file", "node-name": format!("{node}f"),
                              "filename": utf8(&bundle.path_of(&disk.file))?,
                              "discard": discard});
        vm.disk_io(&disk.id).apply(&mut file);
        let mut options = json!({
            "driver": "qcow2",
            "node-name": node,
            "file": file,
            "backing": null,
            "discard": discard,
            "l2-cache-size": crate::cmdline::L2_CACHE_BYTES,
        });
        if disk.discard
            && let Some(object) = options.as_object_mut()
        {
            object.insert("detect-zeroes".into(), json!("unmap"));
        }
        if let Err(error) = qmp(vm, "blockdev-add", options) {
            remove_nodes(vm, &added);
            return Err(error);
        }
        added.push(node.clone());
        actions.push(json!({"type": "blockdev-snapshot", "data": {"node": top, "overlay": node}}));
        tops.push((disk.id.clone(), node));
    }

    if let Err(error) = record(bundle, plan) {
        remove_nodes(vm, &added);
        return Err(error);
    }
    if let Err(error) = qmp(vm, "transaction", json!({"actions": actions})) {
        // Nothing moved: the VM still writes to its old images. The journal puts the
        // records back.
        remove_nodes(vm, &added);
        return Err(error);
    }
    // Committed: the VM writes to the overlays now, so the journal must never undo
    // this. It goes at once.
    for (disk, node) in tops {
        vm.set_top_node(&disk, node);
    }
    bundle.end_operation(&plan.lock)?;
    Ok(())
}

/// Removes nodes added for a snapshot that didn't happen. Best effort.
fn remove_nodes(vm: &mut RunningVm, nodes: &[String]) {
    for node in nodes {
        let _ = qmp(vm, "blockdev-del", json!({"node-name": node}));
    }
}

fn qmp(vm: &mut RunningVm, command: &str, arguments: Value) -> Result<Value, SnapshotError> {
    // Snapshot commands write to or flush the disks before QEMU answers.
    vm.qmp()
        .execute_raw_within(command, arguments, crate::launcher::SLOW_QMP_TIMEOUT)
        .map_err(|e| SnapshotError::Qmp(e.to_string()))
}

fn qmp_error(error: crate::launcher::LaunchError) -> SnapshotError {
    SnapshotError::Qmp(error.to_string())
}

fn utf8(path: &Path) -> Result<&str, SnapshotError> {
    path.to_str().ok_or_else(|| SnapshotError::Io {
        path: path.to_owned(),
        message: "not valid UTF-8; vmcraft needs UTF-8 paths".into(),
    })
}

/// A snapshot about to be taken: checked against the tree, the bundle locked and the
/// journal begun before anything is written.
struct Plan {
    snapshot: Snapshot,
    /// The tree with the snapshot added.
    after: SnapshotTree,
    /// Every file the VM uses, from `verify_files`.
    files: Vec<BundlePath>,
    /// The overlays to make, and the spec that uses them.
    overlays: Vec<Overlay>,
    spec: VmSpec,
    lock: BundleLock,
}

impl Plan {
    /// `hyperv` is the running VM's Hyper-V enlightenment set, which a memory snapshot
    /// is restored with; `qemu` the version of the QEMU it runs on, recorded with the
    /// memory; `layout` the device layout it runs with.
    fn new(
        bundle: &Bundle,
        new: NewSnapshot,
        memory: bool,
        hyperv: u32,
        qemu: Option<(u32, u32)>,
        layout: u32,
    ) -> Result<Self, SnapshotError> {
        let lock = bundle.lock()?;
        not_template(bundle)?;
        if bundle.suspended()?.is_some() {
            return Err(SnapshotError::Suspended);
        }
        let files = bundle.verify_files()?;
        let before = bundle.snapshots()?;
        let snapshot = Snapshot {
            id: Uuid::new_v4(),
            parent: before.current(),
            name: new.name.unwrap_or_else(|| next_name(&before)),
            description: new.description,
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            memory,
            devices: layout,
            hyperv,
            qemu: qemu.filter(|_| memory),
        };
        let mut after = before;
        after.take(snapshot.clone())?;
        let (spec, overlays) = overlays_on(bundle.spec(), snapshot.id)?;
        let folder =
            snapshot_folder(snapshot.id).ok_or(SnapshotError::Internal("snapshot folder"))?;
        let mut created = vec![folder];
        created.extend(overlays.iter().map(|o| o.image.clone()));
        bundle.begin_undoable(&lock, created, false)?;
        Ok(Self {
            snapshot,
            after,
            files,
            overlays,
            spec,
            lock,
        })
    }

    /// The snapshot taken, or the error after the journal has undone what was done.
    fn finish(
        self,
        bundle: &mut Bundle,
        result: Result<Option<String>, SnapshotError>,
    ) -> Result<Taken, SnapshotError> {
        match result {
            Ok(warning) => Ok(Taken {
                images: self.overlays.into_iter().map(|o| o.image).collect(),
                snapshot: self.snapshot,
                warning,
            }),
            Err(error) => {
                // If this fails too, the journal stays and the next check repairs it.
                let _ = bundle.undo(&self.lock);
                Err(error)
            }
        }
    }
}

/// Saves the tree with the snapshot, then the VM's spec on its overlays.
fn record(bundle: &mut Bundle, plan: &Plan) -> Result<(), SnapshotError> {
    bundle.save_snapshots(&plan.after)?;
    bundle.save_spec(plan.spec.clone())?;
    Ok(())
}

/// Makes the snapshot's folder with the spec as it is now, whose disks name the images
/// this snapshot freezes.
fn make_folder(bundle: &Bundle, snapshot: &Snapshot) -> Result<PathBuf, SnapshotError> {
    let folder = bundle
        .snapshot_dir(snapshot.id)
        .ok_or(SnapshotError::Internal("no folder name for the snapshot"))?;
    if let Some(parent) = folder.parent() {
        fs::create_dir_all(parent).map_err(|e| io(parent, &e))?;
    }
    fs::create_dir(&folder).map_err(|e| io(&folder, &e))?;
    let text = bundle.spec().to_json().map_err(BundleError::from)?;
    write_new(&folder.join(SPEC_FILE), text.as_bytes())?;
    Ok(folder)
}

/// Copies the VM's UEFI variables and TPM state, as they are now, into `folder`.
fn copy_state(bundle: &Bundle, folder: &Path, files: &[BundlePath]) -> Result<(), SnapshotError> {
    for file in files {
        let path = file.as_str();
        if path.starts_with("nvram/") || path.starts_with("tpm/") {
            let target = file
                .parts()
                .fold(folder.to_owned(), |at, part| at.join(part));
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| io(parent, &e))?;
            }
            let bytes = fs::read(bundle.path_of(file)).map_err(|e| io(&target, &e))?;
            write_new(&target, &bytes)?;
        }
    }
    Ok(())
}

/// A new overlay: `image`, on `base`, in the same folder.
#[derive(Debug, Clone)]
pub(crate) struct Overlay {
    pub image: BundlePath,
    pub base: BundlePath,
}

/// The overlays that put each disk of `spec` on a new empty layer, named after `tag`,
/// and `spec` with its disks moved onto them. Nothing is written.
pub(crate) fn overlays_on(
    spec: &VmSpec,
    tag: Uuid,
) -> Result<(VmSpec, Vec<Overlay>), SnapshotError> {
    let mut spec = spec.clone();
    let mut overlays = Vec::new();
    for disk in &mut spec.disks {
        let base = disk.file.clone();
        let name = overlay_name(&disk.id, tag);
        let image = BundlePath::new(&match base.as_str().rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{name}"),
            None => name,
        })
        .map_err(|_| SnapshotError::Internal("overlay name"))?;
        disk.file = image.clone();
        overlays.push(Overlay { image, base });
    }
    Ok((spec, overlays))
}

/// Makes the overlays with `qemu-img`, each based on its image by file name.
pub(crate) fn create_overlays(
    bundle: &Bundle,
    qemu_img: &Path,
    overlays: &[Overlay],
) -> Result<(), SnapshotError> {
    for overlay in overlays {
        let backing = overlay
            .base
            .as_str()
            .rsplit('/')
            .next()
            .ok_or(SnapshotError::Internal("overlay base"))?;
        let size = read_header(&bundle.path_of(&overlay.base))
            .map_err(|e| SnapshotError::Image(overlay.base.to_string(), e.to_string()))?
            .size;
        create_overlay(qemu_img, &bundle.path_of(&overlay.image), backing, size)?;
    }
    Ok(())
}

/// The first 8 hex digits of a snapshot id.
fn short_id(snapshot: Uuid) -> String {
    snapshot.simple().to_string().chars().take(8).collect()
}

/// `<disk id>-<first 8 hex digits of the snapshot id>.qcow2`: short, and new for each
/// snapshot.
pub(crate) fn overlay_name(disk: &str, snapshot: Uuid) -> String {
    format!("{disk}-{}.qcow2", short_id(snapshot))
}

/// "Snapshot N", with N one past the number of snapshots, or higher until no snapshot
/// has that name.
fn next_name(tree: &bundle::SnapshotTree) -> String {
    let mut n = tree.snapshots().len().saturating_add(1);
    loop {
        let name = format!("Snapshot {n}");
        if tree.snapshots().iter().all(|s| s.name != name) {
            return name;
        }
        n = n.saturating_add(1);
    }
}

/// Writes a new file; an existing one is an error, never overwritten.
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), SnapshotError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| match e.kind() {
            ErrorKind::AlreadyExists => SnapshotError::Io {
                path: path.to_owned(),
                message: "already exists".into(),
            },
            _ => io(path, &e),
        })?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| io(path, &e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlays_are_named_after_the_disk_and_snapshot() {
        let id = Uuid::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0);
        assert_eq!(overlay_name("disk0", id), "disk0-12345678.qcow2");
        let longest = "d".repeat(32);
        assert!(BundlePath::new(&format!("disks/{}", overlay_name(&longest, id))).is_ok());
    }

    #[test]
    fn default_names_skip_ones_in_use() {
        let mut tree = bundle::SnapshotTree::default();
        assert_eq!(next_name(&tree), "Snapshot 1");
        let mut first = Snapshot {
            id: Uuid::from_u128(1),
            parent: None,
            name: "Snapshot 2".into(),
            description: String::new(),
            created: 0,
            memory: false,
            devices: 2,
            hyperv: 1,
            qemu: None,
        };
        tree.take(first.clone()).unwrap();
        assert_eq!(next_name(&tree), "Snapshot 3", "2 is taken");
        first.id = Uuid::from_u128(2);
        first.name = "Snapshot 3".into();
        tree.take(first).unwrap();
        assert_eq!(next_name(&tree), "Snapshot 4");
    }
}
