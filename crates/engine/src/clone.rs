//! Cloning a VM into a new bundle.
//!
//! A full clone is a new VM made from the source's current state: each disk's backing
//! chain is copied into one standalone image (`qemu-img convert`), so the clone shares
//! nothing with the source. It gets its own id, name and MAC addresses, a copy of the
//! source's UEFI variables (boot entries and Secure Boot keys) and a fresh TPM, so it
//! never holds the source's TPM-sealed secrets. Snapshots and a suspended state are the
//! source's own and are not copied; the clone starts shut down, with no snapshots.
//!
//! The source must be shut down. While its disks are being copied, `qemu-img` holds
//! them so QEMU can't start writing to them, and the bundle's lock keeps other vmcraft
//! operations out. A failure removes the half-made clone.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use bundle::{Bundle, folder_name_for};
use spec::{BundlePath, MacAddress, VmSpec};
use uuid::Uuid;

use crate::disk::convert;
use crate::snapshot::SnapshotError;

/// A clone just made.
#[derive(Debug)]
pub struct Cloned {
    pub bundle: Bundle,
}

/// Makes a full clone of the shut-down VM in `source`, named `name`, in a new bundle
/// folder inside `folder`. The caller makes sure no process runs the source.
pub fn full_clone(
    source: &Bundle,
    qemu_img: Option<&Path>,
    folder: &Path,
    name: &str,
) -> Result<Cloned, SnapshotError> {
    let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
    let _lock = source.lock()?;
    if source.suspended()?.is_some() {
        return Err(SnapshotError::Suspended);
    }
    source.verify_files()?;

    let spec = cloned_spec(source.spec(), name)?;
    let root = folder.join(folder_name_for(name));
    let clone = Bundle::create(&root, spec)?;
    // The folder is new and the clone's alone: on failure it all goes.
    let made = (|| {
        for (from, to) in source.spec().disks.iter().zip(&clone.spec().disks) {
            convert(
                qemu_img,
                &source.path_of(&from.file),
                &clone.path_of(&to.file),
            )?;
        }
        if let (Some(from), Some(to)) = (source.uefi_vars_path(), clone.uefi_vars_path())
            && from.exists()
        {
            fs::copy(&from, &to).map_err(|e| SnapshotError::Io {
                path: to.clone(),
                message: e.to_string(),
            })?;
        }
        clone.verify_files()?;
        Ok(())
    })();
    if let Err(error) = made {
        let _ = fs::remove_dir_all(&root);
        return Err(error);
    }
    Ok(Cloned { bundle: clone })
}

/// The clone's spec: the source's settings with a new id, name and MAC addresses, each
/// disk a standalone image named after its id, and no template flag.
fn cloned_spec(source: &VmSpec, name: &str) -> Result<VmSpec, SnapshotError> {
    let mut spec = source.clone();
    spec.id = Uuid::new_v4();
    name.clone_into(&mut spec.name);
    spec.template = false;
    for disk in &mut spec.disks {
        let file = format!("{}.qcow2", disk.id);
        disk.file = BundlePath::new(&match disk.file.as_str().rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{file}"),
            None => file,
        })
        .map_err(|_| SnapshotError::Internal("clone image name"))?;
    }
    let mut taken = HashSet::new();
    for nic in &mut spec.nics {
        nic.mac = loop {
            let mac = new_mac()?;
            if taken.insert(mac) {
                break mac;
            }
        };
    }
    Ok(spec)
}

/// A random, locally administered MAC in QEMU's 52:54:00 range.
fn new_mac() -> Result<MacAddress, SnapshotError> {
    let [a, b, c, ..] = *Uuid::new_v4().as_bytes();
    MacAddress::new([0x52, 0x54, 0x00, a, b, c]).map_err(|_| SnapshotError::Internal("MAC address"))
}

/// The name a clone gets when none is given: "Clone of <name>", cut to the 100
/// characters a VM name may have.
pub fn default_name(source: &str) -> String {
    let name: String = format!("Clone of {source}").chars().take(100).collect();
    name.trim_end().to_owned()
}

/// Where the clone of the VM in `source` goes when no folder is given: next to it.
pub fn default_folder(source: &Bundle) -> Option<PathBuf> {
    source.root().parent().map(Path::to_path_buf)
}
