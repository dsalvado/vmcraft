//! Taking snapshots ([`bundle::snapshots`] describes how they are kept).
//!
//! A snapshot of a shut-down VM freezes each disk's current image and puts an empty
//! qcow2 overlay on top of it, which the VM writes to from then on. The steps run in an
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

use bundle::{Bundle, BundleError, SPEC_FILE, Snapshot, TreeError, read_header};
use spec::BundlePath;
use uuid::Uuid;

use crate::disk::{DiskError, create_overlay};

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
}

/// Takes a disk-only snapshot of the shut-down VM in `bundle`. The caller makes sure
/// the VM isn't running.
pub fn take_offline(
    bundle: &mut Bundle,
    qemu_img: Option<&Path>,
    new: NewSnapshot,
) -> Result<Taken, SnapshotError> {
    let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
    let files = bundle.verify_files()?;
    let mut tree = bundle.snapshots()?;
    let id = Uuid::new_v4();
    let name = match new.name {
        Some(name) => name,
        None => next_name(&tree),
    };
    let snapshot = Snapshot {
        id,
        parent: tree.current(),
        name,
        description: new.description,
        created: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        memory: false,
    };
    // Checked before anything is written.
    let before = tree.clone();
    tree.take(snapshot.clone())?;

    let mut made = Made::default();
    let result = write_snapshot(bundle, qemu_img, &snapshot, &files, &mut made).and_then(
        |(spec, images)| {
            bundle.save_snapshots(&tree)?;
            if let Err(error) = bundle.save_spec(spec) {
                // Best effort: the tree goes back to what it was.
                let _ = bundle.save_snapshots(&before);
                return Err(error.into());
            }
            Ok(images)
        },
    );
    match result {
        Ok(images) => Ok(Taken { snapshot, images }),
        Err(error) => {
            made.undo();
            Err(error)
        }
    }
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

/// Makes the snapshot's folder and the overlays; returns the VM's spec switched to
/// the overlays, and the overlays.
fn write_snapshot(
    bundle: &Bundle,
    qemu_img: &Path,
    snapshot: &Snapshot,
    files: &[BundlePath],
    made: &mut Made,
) -> Result<(spec::VmSpec, Vec<BundlePath>), SnapshotError> {
    let folder = bundle
        .snapshot_dir(snapshot.id)
        .ok_or(SnapshotError::Internal("no folder name for the snapshot"))?;
    if let Some(parent) = folder.parent() {
        fs::create_dir_all(parent).map_err(|e| io(parent, &e))?;
    }
    fs::create_dir(&folder).map_err(|e| io(&folder, &e))?;
    made.folder = Some(folder.clone());

    // The spec as it is now: its disks name the images this snapshot freezes.
    let text = bundle.spec().to_json().map_err(BundleError::from)?;
    write_new(&folder.join(SPEC_FILE), text.as_bytes())?;
    // The VM's UEFI variables and TPM state, as they are now.
    for file in files {
        let path = file.as_str();
        if path.starts_with("nvram/") || path.starts_with("tpm/") {
            let target = file.parts().fold(folder.clone(), |at, part| at.join(part));
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| io(parent, &e))?;
            }
            let bytes = fs::read(bundle.path_of(file)).map_err(|e| io(&target, &e))?;
            write_new(&target, &bytes)?;
        }
    }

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

/// `<disk id>-<first 8 hex digits of the snapshot id>.qcow2`: short, and new for each
/// snapshot.
fn overlay_name(disk: &str, snapshot: Uuid) -> String {
    let short: String = snapshot.simple().to_string().chars().take(8).collect();
    format!("{disk}-{short}.qcow2")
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
