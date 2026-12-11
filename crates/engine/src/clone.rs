//! Cloning a VM into a new bundle.
//!
//! A full clone is a new VM made from the source's current state: each disk's whole
//! chain (into a template's bundle too, when the source is a linked clone) is copied
//! into one standalone image (`qemu-img convert`), so the clone shares nothing with the
//! source. A linked clone is made from a template: each disk is a new empty overlay on
//! the template's disk ([`crate::linked`]), so it takes almost no space and is made at
//! once, but it needs the template on this host to run.
//!
//! Either way the clone gets its own id, name and MAC addresses, a copy of the source's
//! UEFI variables (boot entries and Secure Boot keys) and a fresh TPM, so it never holds
//! the source's TPM-sealed secrets. Snapshots and a suspended state are the source's
//! own and are not copied; the clone starts shut down, with no snapshots. A source with
//! a cloud-init seed gives the clone a seed of its own: the same account and keys, but
//! a new SSH host key and the clone's id as instance id, so cloud-init sets it up again.
//!
//! The source must be shut down. While its disks are being copied, `qemu-img` holds
//! them so QEMU can't start writing to them, and the bundle's lock keeps other vmcraft
//! operations out. A failure removes the half-made clone.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use bundle::{Bundle, UEFI_VARS_FILE, folder_name_for, read_header, template_marker};
use spec::{BundlePath, MacAddress, TemplateDisk, VmSpec};
use uuid::Uuid;

use crate::disk::{convert, create_overlay};
use crate::linked::{CloneRecord, Templates, chain_at, full_chains, recorded_clones, save_clones};
use crate::snapshot::SnapshotError;

/// A clone just made.
#[derive(Debug)]
pub struct Cloned {
    pub bundle: Bundle,
}

/// Makes a full clone of the VM in `source` as it is now, or as it was at snapshot
/// `snapshot`, named `name`, in a new bundle folder inside `folder`. `library` finds the
/// template of a linked clone. From its current state the source must be shut down,
/// which the caller makes sure of; a snapshot's images are frozen, so a snapshot can
/// be cloned whatever the VM is doing.
pub fn full_clone(
    source: &Bundle,
    qemu_img: Option<&Path>,
    library: &Path,
    snapshot: Option<Uuid>,
    folder: &Path,
    name: &str,
) -> Result<Cloned, SnapshotError> {
    let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
    let _lock = source.lock()?;
    let (from, chains, vars) = match snapshot {
        None => {
            check_source(source)?;
            let chains = full_chains(source, library)?;
            (source.spec().clone(), chains, source.uefi_vars_path())
        }
        Some(id) => {
            source.verify_files()?;
            let tree = source.snapshots()?;
            if tree.get(id).is_none() {
                return Err(SnapshotError::Unknown(id));
            }
            let spec = source.snapshot_spec(id)?;
            let mut templates = Templates::new(library);
            let chains = spec
                .disks
                .iter()
                .map(|disk| chain_at(source, &tree, Some(id), disk, &mut templates))
                .collect::<Result<Vec<_>, _>>()?;
            let vars = source.snapshot_dir(id).map(|dir| dir.join(UEFI_VARS_FILE));
            (spec, chains, vars)
        }
    };

    let mut spec = cloned_spec(&from, name)?;
    for disk in &mut spec.disks {
        disk.base = None;
    }
    let seed = crate::cloud_init::config_of(source)?;
    make(vars, seed, spec, folder, |clone| {
        for (chain, to) in chains.iter().zip(&clone.spec().disks) {
            convert(qemu_img, chain, &clone.path_of(&to.file))?;
        }
        Ok(())
    })
}

/// Makes a linked clone of the template in `template`, named `name`, in a new bundle
/// folder inside `folder`. The template records the clone first, so a crash can leave a
/// record of a clone that was never made, but never a clone it doesn't know about.
pub fn linked_clone(
    template: &Bundle,
    qemu_img: Option<&Path>,
    library: &Path,
    folder: &Path,
    name: &str,
) -> Result<Cloned, SnapshotError> {
    let qemu_img = qemu_img.ok_or(SnapshotError::NoQemuImg)?;
    if !template.spec().template {
        return Err(SnapshotError::NotTemplate);
    }
    // Held until the clone exists, so Convert to VM never sees a record without it.
    let _lock = template.lock()?;
    check_source(template)?;
    // Checks the template as its clones will find it: through the library.
    crate::linked::find(library, template.spec().id)?;

    let mut spec = cloned_spec(template.spec(), name)?;
    let id = template.spec().id;
    let mut sizes = Vec::new();
    for disk in &mut spec.disks {
        let image = template
            .spec()
            .disks
            .iter()
            .find(|d| d.id == disk.id)
            .map(|d| template.path_of(&d.file))
            .ok_or(SnapshotError::Internal("template disk"))?;
        let header = read_header(&image)
            .map_err(|e| SnapshotError::Image(image.display().to_string(), e.to_string()))?;
        sizes.push(header.size);
        disk.base = Some(TemplateDisk {
            template: id,
            disk: disk.id.clone(),
        });
    }
    let root = folder.join(folder_name_for(name));
    let mut records = recorded_clones(template)?;
    records.push(CloneRecord {
        id: spec.id,
        bundle: root,
    });
    save_clones(template, records)?;

    let seed = crate::cloud_init::config_of(template)?;
    make(template.uefi_vars_path(), seed, spec, folder, |clone| {
        for (disk, size) in clone.spec().disks.iter().zip(&sizes) {
            let base = disk
                .base
                .as_ref()
                .ok_or(SnapshotError::Internal("linked disk"))?;
            create_overlay(
                qemu_img,
                &clone.path_of(&disk.file),
                &template_marker(base),
                *size,
            )?;
        }
        Ok(())
    })
}

/// A source must be shut down for good: a suspended state belongs to disks the clone
/// won't have.
fn check_source(source: &Bundle) -> Result<(), SnapshotError> {
    if source.suspended()?.is_some() {
        return Err(SnapshotError::Suspended);
    }
    source.verify_files()?;
    Ok(())
}

/// Creates the clone's bundle with `spec` in `folder`, fills its disks with `disks`,
/// copies the UEFI variables at `vars` (the source's, when it has any), gives it a
/// cloud-init seed of its own from the source's settings `seed`, and checks the result.
/// A failure removes the bundle, which this made.
fn make(
    vars: Option<PathBuf>,
    seed: Option<seed::Config>,
    spec: VmSpec,
    folder: &Path,
    disks: impl FnOnce(&Bundle) -> Result<(), SnapshotError>,
) -> Result<Cloned, SnapshotError> {
    let root = folder.join(folder_name_for(&spec.name));
    let clone = Bundle::create(&root, spec)?;
    let made = (|| {
        disks(&clone)?;
        if let (Some(from), Some(to)) = (vars, clone.uefi_vars_path())
            && from.is_file()
        {
            fs::copy(&from, &to).map_err(|e| SnapshotError::Io {
                path: to.clone(),
                message: e.to_string(),
            })?;
        }
        if let Some(seed) = seed {
            crate::cloud_init::seed_clone(&clone, seed)?;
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
/// disk an image named after its id, no template flag, and no autostart (a clone
/// starting with the host unasked would be a surprise; its shared folders and USB
/// rules are kept).
fn cloned_spec(source: &VmSpec, name: &str) -> Result<VmSpec, SnapshotError> {
    let mut spec = source.clone();
    spec.id = Uuid::new_v4();
    name.clone_into(&mut spec.name);
    spec.template = false;
    spec.autostart = None;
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
