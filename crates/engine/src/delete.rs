//! Deleting a snapshot, keeping everything taken after it.
//!
//! A snapshot's images are the base of other images: its children's, and the VM's own
//! when the snapshot is the current one. Deleting it merges its changes into each of
//! those dependents (`qemu-img rebase` in safe mode, onto the snapshot's parent's image
//! of the same disk, or onto nothing), so what every remaining snapshot and the VM see
//! doesn't change. Only then does the tree lose the snapshot, and only then are its
//! images and folder removed. File names never change, so no spec has to be rewritten,
//! and memory saved with later snapshots stays valid.
//!
//! Merging changes images in place, which can't be undone, so the journal says "finish
//! deleting this snapshot" ([`bundle::Journal::Delete`]), and every step here can run
//! again: a dependent already on its new base is skipped, a half-copied one is copied
//! again, and once the snapshot is out of the tree only its files are left to remove.
//!
//! The cost: merging the first snapshot copies the base image's data into each
//! dependent. Merging the other way (a single dependent into the snapshot's image) is
//! cheaper but renames files; it can come later.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use bundle::{Bundle, BundleLock, SnapshotTree, snapshot_folder, template_marker};
use spec::{BundlePath, Disk};
use uuid::Uuid;

use crate::disk::{rebase, rebase_explicit, set_backing_name};
use crate::linked::Templates;
use crate::snapshot::{SnapshotError, not_template, remove_unused};

/// Deletes snapshot `target` from the VM in `bundle`. When the VM runs (`running`), the
/// snapshot must not be one its current state is built on: those images are open.
pub fn delete(
    bundle: &mut Bundle,
    qemu_img: Option<&Path>,
    library: &Path,
    target: Uuid,
    running: bool,
) -> Result<(), SnapshotError> {
    let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
    let lock = bundle.lock()?;
    not_template(bundle)?;
    let tree = bundle.snapshots()?;
    if tree.get(target).is_none() {
        return Err(SnapshotError::Unknown(target));
    }
    if running
        && let Some(current) = tree.current()
        && tree.ancestors(current).any(|s| s.id == target)
    {
        return Err(SnapshotError::InUse);
    }
    bundle.verify_files()?;
    bundle.begin_delete(&lock, target)?;
    finish(bundle, &lock, qemu_img, library, target)
}

/// Carries the deletion of `target` through to the end. Every step can run again, so
/// an interrupted deletion is finished by running this again.
pub(crate) fn finish(
    bundle: &mut Bundle,
    lock: &BundleLock,
    qemu_img: &Path,
    library: &Path,
    target: Uuid,
) -> Result<(), SnapshotError> {
    // `qemu-img` reads the backing chains, so they are checked first, as they may be
    // part-way through.
    bundle.verify_files_while_deleting(target)?;
    let mut tree = bundle.snapshots()?;
    let folder = snapshot_folder(target).ok_or(SnapshotError::Internal("snapshot folder"))?;
    let images: Vec<BundlePath> = match bundle.snapshot_spec(target) {
        Ok(spec) => spec.disks.iter().map(|d| d.file.clone()).collect(),
        // Gone with its folder: the deletion had got to its last steps.
        Err(_) if tree.get(target).is_none() => Vec::new(),
        Err(error) => return Err(error.into()),
    };

    if let Some(snapshot) = tree.get(target).cloned() {
        let spec = bundle.snapshot_spec(target)?;
        let parent_spec = match snapshot.parent {
            Some(parent) => Some(bundle.snapshot_spec(parent)?),
            None => None,
        };
        // Each image based on the snapshot's: its children's, and the VM's own when the
        // snapshot is the current one.
        let mut dependents: Vec<(String, BundlePath)> = Vec::new();
        for child in tree.children(target) {
            let child_spec = bundle.snapshot_spec(child.id)?;
            dependents.extend(
                child_spec
                    .disks
                    .iter()
                    .map(|d| (d.id.clone(), d.file.clone())),
            );
        }
        if tree.current() == Some(target) {
            dependents.extend(
                bundle
                    .spec()
                    .disks
                    .iter()
                    .map(|d| (d.id.clone(), d.file.clone())),
            );
        }
        let mut templates = Templates::new(library);
        for (disk, image) in dependents {
            // Only disks the snapshot had are based on it.
            let Some(disk) = spec.disks.iter().find(|d| d.id == disk) else {
                continue;
            };
            let new_base = parent_spec
                .as_ref()
                .and_then(|p| p.disks.iter().find(|d| d.id == disk.id))
                .map(|d| d.file.clone());
            match &disk.base {
                None => merge_into(bundle, qemu_img, &image, new_base.as_ref())?,
                Some(base) => {
                    let mut old = vec![bundle.path_of(&image)];
                    old.extend(chain_at(bundle, &tree, Some(target), disk, &mut templates)?);
                    let new = chain_at(bundle, &tree, snapshot.parent, disk, &mut templates)?;
                    let name = match &new_base {
                        Some(base) => file_name(base)?.to_owned(),
                        None => template_marker(base),
                    };
                    merge_linked(bundle, qemu_img, &image, &old, &new, &name)?;
                }
            }
        }
        tree.remove(target)?;
        bundle.save_snapshots(&tree)?;
    }

    // Out of the tree: what is left is its files.
    remove_unused(bundle, &images, true);
    let on_disk = bundle.path_of(&folder);
    match fs::remove_dir_all(&on_disk) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(SnapshotError::Io {
                path: on_disk,
                message: e.to_string(),
            });
        }
    }
    bundle.end_operation(lock)?;
    Ok(())
}

/// The whole chain of `disk` (a linked clone's) at snapshot `from`: that snapshot's
/// image of it and each one under it in the bundle, then the template's.
fn chain_at(
    bundle: &Bundle,
    tree: &SnapshotTree,
    from: Option<Uuid>,
    disk: &Disk,
    templates: &mut Templates<'_>,
) -> Result<Vec<PathBuf>, SnapshotError> {
    let mut chain = Vec::new();
    if let Some(from) = from {
        for snapshot in tree.ancestors(from) {
            let spec = bundle.snapshot_spec(snapshot.id)?;
            match spec.disks.iter().find(|d| d.id == disk.id) {
                Some(frozen) => chain.push(bundle.path_of(&frozen.file)),
                None => break,
            }
        }
    }
    chain.extend(templates.under(disk)?);
    Ok(chain)
}

/// Puts `image`, whose whole chain is `old`, on `new` (the new base's whole chain),
/// keeping its contents, then stores `name` as its backing name. Each step is skipped
/// when done already: a merged image stores a `json:` name until it is renamed.
fn merge_linked(
    bundle: &Bundle,
    qemu_img: &Path,
    image: &BundlePath,
    old: &[PathBuf],
    new: &[PathBuf],
    name: &str,
) -> Result<(), SnapshotError> {
    let file = bundle.path_of(image);
    let header = bundle::read_header(&file)
        .map_err(|e| SnapshotError::Image(image.to_string(), e.to_string()))?;
    match header.backing_file.as_deref() {
        Some(stored) if stored == name => return Ok(()),
        Some(stored) if stored.starts_with("json:") => {}
        _ => rebase_explicit(qemu_img, old, new)?,
    }
    set_backing_name(qemu_img, &file, name)?;
    Ok(())
}

/// The file name of `path`.
fn file_name(path: &BundlePath) -> Result<&str, SnapshotError> {
    path.as_str()
        .rsplit('/')
        .next()
        .ok_or(SnapshotError::Internal("base name"))
}

/// Puts `image` on `new_base`, keeping its contents; skipped when it is there already.
fn merge_into(
    bundle: &Bundle,
    qemu_img: &Path,
    image: &BundlePath,
    new_base: Option<&BundlePath>,
) -> Result<(), SnapshotError> {
    let header = bundle::read_header(&bundle.path_of(image))
        .map_err(|e| SnapshotError::Image(image.to_string(), e.to_string()))?;
    let folder = |path: &BundlePath| path.as_str().rsplit_once('/').map(|(f, _)| f.to_owned());
    let already = match (&header.backing_file, new_base) {
        (None, None) => true,
        (Some(name), Some(base)) => {
            folder(image).map_or(name.clone(), |f| format!("{f}/{name}")) == base.as_str()
        }
        _ => false,
    };
    if already {
        return Ok(());
    }
    let name = match new_base {
        Some(base) => {
            // A disk's images all live in one folder: overlays are made next to their base.
            if folder(base) != folder(image) {
                return Err(SnapshotError::Internal(
                    "a disk's images are in different folders",
                ));
            }
            Some(
                base.as_str()
                    .rsplit('/')
                    .next()
                    .ok_or(SnapshotError::Internal("base name"))?,
            )
        }
        None => None,
    };
    rebase(qemu_img, &bundle.path_of(image), name)?;
    Ok(())
}
