//! Templates: VMs kept as master copies to clone from.
//!
//! A template is a shut-down VM whose spec says `template: true`. It is never started,
//! suspended or snapshotted, and its snapshots are never reverted or deleted, so its
//! disks never change: linked clones ([`crate::clone`]) are built on them. Making one either keeps
//! the disks as they are, snapshots and all, or flattens them: each disk's backing chain
//! is copied into one new image (`qemu-img convert`) and the snapshots are removed.
//!
//! Flattening writes the new images under the undo journal, then saves the empty tree
//! and the spec on the new images, and ends the journal: a crash before that puts the VM
//! back as it was. Only then are the old images and snapshot folders removed (best
//! effort, as after a revert: a leftover takes space, nothing more).

use std::fs;
use std::path::Path;

use bundle::{Bundle, SNAPSHOTS_DIR, SnapshotTree};
use spec::BundlePath;
use uuid::Uuid;

use crate::disk::convert;
use crate::linked::{CLONES_FILE, full_chains, live_clones};
use crate::snapshot::{SnapshotError, overlay_name, remove_unused};

/// A template just made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    /// The images the template's disks are, in spec order.
    pub images: Vec<BundlePath>,
    /// How many snapshots flattening removed.
    pub snapshots_removed: usize,
}

/// Makes the shut-down VM in `bundle` a template, flattening its disks when `flatten`
/// is set. The caller makes sure no process runs the VM.
pub fn make_template(
    bundle: &mut Bundle,
    qemu_img: Option<&Path>,
    library: &Path,
    flatten: bool,
) -> Result<Made, SnapshotError> {
    let lock = bundle.lock()?;
    if bundle.spec().template {
        return Err(SnapshotError::AlreadyTemplate);
    }
    // The saved memory belongs to a VM that would run again; a template never does.
    if bundle.suspended()?.is_some() {
        return Err(SnapshotError::Suspended);
    }
    bundle.verify_files()?;
    let tree = bundle.snapshots()?;
    let mut spec = bundle.spec().clone();
    spec.template = true;
    // A template never starts, with the host or otherwise.
    spec.autostart = None;
    // A template's disks are its own: its clones' chains end in it.
    let linked = spec.disks.iter().any(|d| d.base.is_some());
    if linked && !flatten {
        return Err(SnapshotError::LinkedTemplate);
    }
    // Without snapshots or a template under them, the disks have no backing files:
    // there is nothing to flatten.
    if !flatten || (tree.is_empty() && !linked) {
        bundle.save_spec(spec)?;
        return Ok(Made {
            images: bundle.spec().disks.iter().map(|d| d.file.clone()).collect(),
            snapshots_removed: 0,
        });
    }
    let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
    let chains = full_chains(bundle, library)?;

    let tag = Uuid::new_v4();
    let mut old = Vec::new();
    let mut copies = Vec::new();
    for disk in &mut spec.disks {
        let name = overlay_name(&disk.id, tag);
        let image = BundlePath::new(&match disk.file.as_str().rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{name}"),
            None => name,
        })
        .map_err(|_| SnapshotError::Internal("flattened image name"))?;
        old.push(disk.file.clone());
        copies.push(image.clone());
        disk.file = image;
        disk.base = None;
    }
    for snapshot in tree.snapshots() {
        old.extend(
            bundle
                .snapshot_spec(snapshot.id)?
                .disks
                .into_iter()
                .map(|d| d.file),
        );
    }
    let images: Vec<BundlePath> = spec.disks.iter().map(|d| d.file.clone()).collect();
    bundle.begin_undoable(&lock, images.clone(), false)?;
    let result = (|| {
        for (chain, to) in chains.iter().zip(&copies) {
            convert(qemu_img, chain, &bundle.path_of(to))?;
        }
        bundle.save_snapshots(&SnapshotTree::default())?;
        bundle.save_spec(spec)?;
        bundle.end_operation(&lock)?;
        Ok(())
    })();
    if let Err(error) = result {
        // If this fails too, the journal stays and the next check repairs it.
        let _ = bundle.undo(&lock);
        return Err(error);
    }

    // The template stands; what is left is the old files.
    remove_unused(bundle, &old, true);
    for snapshot in tree.snapshots() {
        if let Some(folder) = bundle.snapshot_dir(snapshot.id) {
            let _ = fs::remove_dir_all(folder);
        }
    }
    // Only goes when empty.
    let _ = fs::remove_dir(bundle.root().join(SNAPSHOTS_DIR));
    Ok(Made {
        images,
        snapshots_removed: tree.snapshots().len(),
    })
}

/// Turns the template in `bundle` back into an ordinary VM, which can be started and
/// changed again; refused while a linked clone it recorded is still built on it (found
/// where it was made, or in the library at `library`). Returns how many recorded clones
/// were found nowhere: their record is dropped.
pub fn convert_to_vm(bundle: &mut Bundle, library: &Path) -> Result<usize, SnapshotError> {
    let _lock = bundle.lock()?;
    if !bundle.spec().template {
        return Err(SnapshotError::NotTemplate);
    }
    let (live, missing) = live_clones(bundle, library)?;
    if !live.is_empty() {
        return Err(SnapshotError::HasClones(live.len()));
    }
    let mut spec = bundle.spec().clone();
    spec.template = false;
    bundle.save_spec(spec)?;
    // Nothing is built on it now.
    let record = bundle.root().join(CLONES_FILE);
    if record.exists() {
        fs::remove_file(&record).map_err(|e| SnapshotError::Io {
            path: record,
            message: e.to_string(),
        })?;
    }
    Ok(missing)
}
