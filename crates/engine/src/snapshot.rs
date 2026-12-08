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
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bundle::{
    Bundle, BundleError, MEMORY_FILE, SPEC_FILE, Snapshot, SnapshotTree, TreeError, read_header,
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
    #[error("QEMU: {0}")]
    Qmp(String),
    #[error("the VM's memory could not be saved: {0}")]
    Memory(String),
    #[error("internal: {0}")]
    Internal(&'static str),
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
    let plan = Plan::new(bundle, new, false)?;
    let mut made = Made::default();
    let result = (|| {
        let folder = make_folder(bundle, &plan.snapshot, &mut made)?;
        copy_state(bundle, &folder, &plan.files)?;
        let (spec, images) = make_overlays(bundle, qemu_img, &plan.snapshot, &mut made)?;
        record(bundle, &plan, spec)?;
        Ok(images)
    })();
    plan.finish(result, made)
}

/// Takes a snapshot of the VM in `bundle`, running as `vm`: every disk at the same
/// moment, and its memory too when `memory` is set (check [`memory_blocker`] first).
///
/// The overlays are made while the VM runs. Then the VM is paused; its UEFI variables
/// and TPM state are copied and its memory saved; the overlays are added to QEMU; the
/// snapshot is recorded in the bundle; one QMP transaction moves every disk onto its
/// overlay; and the VM resumes. Recording comes before the switch so that a crash in
/// between never loses the VM's data: QEMU keeps writing to the image the spec's new
/// overlay is based on. A failed switch is undone, records included.
pub fn take_running(
    bundle: &mut Bundle,
    vm: &mut RunningVm,
    qemu_img: Option<&Path>,
    new: NewSnapshot,
    memory: bool,
) -> Result<Taken, SnapshotError> {
    let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
    let plan = Plan::new(bundle, new, memory)?;
    let mut made = Made::default();
    let result = (|| {
        let folder = make_folder(bundle, &plan.snapshot, &mut made)?;
        let (spec, images) = make_overlays(bundle, qemu_img, &plan.snapshot, &mut made)?;
        let was_running = vm.status().map_err(qmp_error)?.running;
        qmp(vm, "stop", json!({}))?;
        let result = switch_paused(bundle, vm, &plan, &folder, spec);
        // Resumed whatever happened. Once the disks have moved the snapshot is taken
        // and its files are in use, so a VM that won't resume is only a warning.
        let resumed = if was_running {
            qmp(vm, "cont", json!({})).map(|_| ())
        } else {
            Ok(())
        };
        result?;
        Ok(resumed
            .err()
            .map(|error| format!("The snapshot was taken, but the VM stayed paused: {error}")))
        .map(|warning| (images, warning))
    })();
    match result {
        Ok((images, warning)) => Ok(Taken {
            snapshot: plan.snapshot,
            images,
            warning,
        }),
        Err(error) => {
            made.undo();
            Err(error)
        }
    }
}

/// Why the running VM's memory can't be saved, or `None` when it can.
pub fn memory_blocker(_spec: &VmSpec, qemu_version: Option<(u32, u32)>) -> Option<String> {
    // Saving to a file (`file:` migration) came in QEMU 8.2.
    if qemu_version.is_none_or(|version| version < (8, 2)) {
        return Some("Saving memory needs QEMU 8.2 or newer.".into());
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
    spec: VmSpec,
) -> Result<(), SnapshotError> {
    copy_state(bundle, folder, &plan.files)?;
    if plan.snapshot.memory {
        save_memory(vm, &folder.join(MEMORY_FILE), bundle.spec().memory_mib)?;
    }

    // Each overlay as a QEMU node, with no backing yet: the transaction sets it.
    let mut added: Vec<String> = Vec::new();
    let mut actions = Vec::new();
    let mut tops = Vec::new();
    let short = short_id(plan.snapshot.id);
    for (index, disk) in spec.disks.iter().enumerate() {
        let Some(top) = vm.top_node(&disk.id).map(str::to_owned) else {
            remove_nodes(vm, &added);
            return Err(SnapshotError::Internal("a disk has no QEMU node"));
        };
        let node = format!("d{index}s{short}");
        let discard = if disk.discard { "unmap" } else { "ignore" };
        let mut options = json!({
            "driver": "qcow2",
            "node-name": node,
            "file": {"driver": "file", "node-name": format!("{node}f"),
                     "filename": utf8(&bundle.path_of(&disk.file))?, "discard": discard},
            "backing": null,
            "discard": discard,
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

    let previous = bundle.spec().clone();
    if let Err(error) = record(bundle, plan, spec) {
        remove_nodes(vm, &added);
        return Err(error);
    }
    if let Err(error) = qmp(vm, "transaction", json!({"actions": actions})) {
        // Nothing moved: the VM still writes to its old images, so the records go back.
        let _ = bundle.save_spec(previous);
        let _ = bundle.save_snapshots(&plan.before);
        remove_nodes(vm, &added);
        return Err(error);
    }
    for (disk, node) in tops {
        vm.set_top_node(&disk, node);
    }
    Ok(())
}

/// The longest a memory save may take: a minute, plus a second per 50 MiB of memory.
fn save_timeout(memory_mib: u64) -> Duration {
    Duration::from_secs(60_u64.saturating_add(memory_mib / 50))
}

/// Saves the paused VM's memory and device state to `file` (QEMU writes it, mode 0600)
/// and waits until it is complete.
fn save_memory(vm: &mut RunningVm, file: &Path, memory_mib: u64) -> Result<(), SnapshotError> {
    // The default speed limit is for networks; this is a local file.
    qmp(
        vm,
        "migrate-set-parameters",
        json!({"max-bandwidth": 1_u64 << 40}),
    )?;
    qmp(
        vm,
        "migrate",
        json!({"uri": format!("file:{}", utf8(file)?)}),
    )?;
    let deadline = Instant::now() + save_timeout(memory_mib);
    loop {
        let reply = qmp(vm, "query-migrate", json!({}))?;
        match reply.get("status").and_then(Value::as_str) {
            Some("completed") => return Ok(()),
            Some("failed" | "cancelled") => {
                let why = reply
                    .get("error-desc")
                    .and_then(Value::as_str)
                    .unwrap_or("no reason given");
                return Err(SnapshotError::Memory(why.chars().take(500).collect()));
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            let _ = qmp(vm, "migrate_cancel", json!({}));
            return Err(SnapshotError::Memory("it took too long".into()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Removes nodes added for a snapshot that didn't happen. Best effort.
fn remove_nodes(vm: &mut RunningVm, nodes: &[String]) {
    for node in nodes {
        let _ = qmp(vm, "blockdev-del", json!({"node-name": node}));
    }
}

fn qmp(vm: &mut RunningVm, command: &str, arguments: Value) -> Result<Value, SnapshotError> {
    vm.qmp()
        .execute_raw(command, arguments)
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

/// A snapshot about to be taken: checked against the tree before anything is written.
struct Plan {
    snapshot: Snapshot,
    /// The tree as it is, and with the snapshot added.
    before: SnapshotTree,
    after: SnapshotTree,
    /// Every file the VM uses, from `verify_files`.
    files: Vec<BundlePath>,
}

impl Plan {
    fn new(bundle: &Bundle, new: NewSnapshot, memory: bool) -> Result<Self, SnapshotError> {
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
        };
        let mut after = before.clone();
        after.take(snapshot.clone())?;
        Ok(Self {
            snapshot,
            before,
            after,
            files,
        })
    }

    /// The snapshot taken, or the error after removing what was made.
    fn finish(
        self,
        result: Result<Vec<BundlePath>, SnapshotError>,
        made: Made,
    ) -> Result<Taken, SnapshotError> {
        match result {
            Ok(images) => Ok(Taken {
                snapshot: self.snapshot,
                images,
                warning: None,
            }),
            Err(error) => {
                made.undo();
                Err(error)
            }
        }
    }
}

/// Saves the tree with the snapshot, then the VM's spec on its overlays. If the spec
/// can't be saved, the tree goes back.
fn record(bundle: &mut Bundle, plan: &Plan, spec: VmSpec) -> Result<(), SnapshotError> {
    bundle.save_snapshots(&plan.after)?;
    if let Err(error) = bundle.save_spec(spec) {
        // Best effort: the tree goes back to what it was.
        let _ = bundle.save_snapshots(&plan.before);
        return Err(error.into());
    }
    Ok(())
}

/// Files and folders made so far, removed again if the snapshot fails.
#[derive(Default)]
struct Made {
    files: Vec<PathBuf>,
    folder: Option<PathBuf>,
}

impl Made {
    fn undo(self) {
        // Best effort: each of these was created by this snapshot.
        for file in self.files {
            let _ = fs::remove_file(file);
        }
        if let Some(folder) = self.folder {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

/// Makes the snapshot's folder with the spec as it is now, whose disks name the images
/// this snapshot freezes.
fn make_folder(
    bundle: &Bundle,
    snapshot: &Snapshot,
    made: &mut Made,
) -> Result<PathBuf, SnapshotError> {
    let folder = bundle
        .snapshot_dir(snapshot.id)
        .ok_or(SnapshotError::Internal("no folder name for the snapshot"))?;
    if let Some(parent) = folder.parent() {
        fs::create_dir_all(parent).map_err(|e| io(parent, &e))?;
    }
    fs::create_dir(&folder).map_err(|e| io(&folder, &e))?;
    made.folder = Some(folder.clone());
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

/// Puts an empty overlay on each disk's current image; returns the VM's spec switched
/// to the overlays, and the overlays.
fn make_overlays(
    bundle: &Bundle,
    qemu_img: &Path,
    snapshot: &Snapshot,
    made: &mut Made,
) -> Result<(VmSpec, Vec<BundlePath>), SnapshotError> {
    let mut spec = bundle.spec().clone();
    let mut images = Vec::new();
    for disk in &mut spec.disks {
        let frozen = disk.file.clone();
        let (dir, backing) = match frozen.as_str().rsplit_once('/') {
            Some((dir, name)) => (Some(dir), name),
            None => (None, frozen.as_str()),
        };
        let name = overlay_name(&disk.id, snapshot.id);
        let overlay = BundlePath::new(&match dir {
            Some(dir) => format!("{dir}/{name}"),
            None => name,
        })
        .map_err(|_| SnapshotError::Internal("overlay name"))?;
        let size = read_header(&bundle.path_of(&frozen))
            .map_err(|e| SnapshotError::Image(frozen.to_string(), e.to_string()))?
            .size;
        let on_disk = bundle.path_of(&overlay);
        create_overlay(qemu_img, &on_disk, backing, size)?;
        made.files.push(on_disk);
        disk.file = overlay.clone();
        images.push(overlay);
    }
    Ok((spec, images))
}

/// The first 8 hex digits of a snapshot id.
fn short_id(snapshot: Uuid) -> String {
    snapshot.simple().to_string().chars().take(8).collect()
}

/// `<disk id>-<first 8 hex digits of the snapshot id>.qcow2`: short, and new for each
/// snapshot.
fn overlay_name(disk: &str, snapshot: Uuid) -> String {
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
        };
        tree.take(first.clone()).unwrap();
        assert_eq!(next_name(&tree), "Snapshot 3", "2 is taken");
        first.id = Uuid::from_u128(2);
        first.name = "Snapshot 3".into();
        tree.take(first).unwrap();
        assert_eq!(next_name(&tree), "Snapshot 4");
    }
}
