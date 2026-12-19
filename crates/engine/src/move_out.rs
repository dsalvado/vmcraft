//! Moving a shut-down VM to another host (M7.3): its bundle written as one package
//! ([`package`]), then the VM here marked moved away ([`bundle::MovedAway`]).
//!
//! [`plan`] runs under the engine and only reads: it checks the VM can move, works out
//! the files, the networks its adapters name and what a linked clone needs, and picks
//! the package's name. [`Plan::run`] does the long part on a job's thread: a linked
//! clone's lowest images are flattened with their template's into standalone ones in a
//! staging folder (with specs that no longer name the template), or the template comes
//! along whole; then the package is written. Its last step, [`Plan::finish`], marks the
//! VM moved away under the engine; a job cancelled before that removes the package, so
//! a package on disk always belongs to a VM marked moved.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bundle::{Bundle, MovedAway, SPEC_FILE, SnapshotTree, snapshots::snapshot_folder};
use package::{Header, Item, Origin, Part, Source};
use serde_json::{Value, json};
use spec::{BundlePath, Disk, VmSpec};
use uuid::Uuid;

use crate::jobs::Ticket;
use crate::linked::Templates;

/// What a linked clone does about its template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linked {
    /// Each disk's lowest image is merged with the template's into a standalone one.
    Flatten,
    /// The template is packed too, and imported first on the other host.
    BringTemplate,
}

/// A move worked out under the engine, ready to run.
#[derive(Debug)]
pub struct Plan {
    root: PathBuf,
    name: String,
    /// Where the package goes.
    pub destination: PathBuf,
    header: Header,
    /// The VM's files, then the template's, as they are here.
    sources: Vec<Source>,
    /// Images to flatten: the image in the bundle and its whole chain on this host.
    flatten: Vec<(BundlePath, Vec<PathBuf>)>,
    /// Specs written again without their template: bundle path and text.
    specs: Vec<(BundlePath, String)>,
    qemu_img: Option<PathBuf>,
    /// The VM's state was dropped first (it was suspended).
    discarded: bool,
}

/// Checks that the shut-down VM at `bundle` can move and works out the move: `folder`
/// is where the package goes, `linked` what a linked clone does, and `library` and
/// `networks` this host's. A suspended VM moves only when `discard_state` is set, and
/// then its saved state is dropped here (another host's QEMU can't load it). The caller
/// makes sure no process runs the VM. `origin` describes this host (its QEMU and
/// processor); the newest QEMU that saved a snapshot's memory is added here. Errors are
/// sentences for the user.
#[allow(clippy::too_many_arguments)]
pub fn plan(
    bundle: &Bundle,
    folder: &Path,
    linked: Linked,
    discard_state: bool,
    library: &Path,
    networks: &Path,
    qemu_img: Option<&Path>,
    mut origin: Origin,
) -> Result<Plan, String> {
    let spec = bundle.spec().clone();
    if bundle.moved_away().map_err(|e| e.to_string())?.is_some() {
        return Err("The VM has moved to another host already.".into());
    }
    if !folder.is_dir() {
        return Err(format!("{} isn't a folder.", folder.display()));
    }
    if folder.starts_with(bundle.root()) {
        return Err("Choose a folder outside the VM's own.".into());
    }
    if spec.template {
        let (clones, _) = crate::linked::live_clones(bundle, library).map_err(|e| e.to_string())?;
        if !clones.is_empty() {
            return Err(format!(
                "Linked clones are built on this template ({}); move them first, flattened, or delete them.",
                clones.len()
            ));
        }
    }
    let mut discarded = false;
    if bundle.suspended().map_err(|e| e.to_string())?.is_some() {
        if !discard_state {
            return Err("The VM is suspended, and another host's QEMU can't load its saved state. Resume it and shut it down first, or discard the saved state (the guest loses what it had in memory, as after a power cut).".into());
        }
        bundle.discard_suspended().map_err(|e| e.to_string())?;
        discarded = true;
    }
    let files = bundle.verify_files().map_err(|e| e.to_string())?;
    let tree = bundle.snapshots().map_err(|e| e.to_string())?;
    let mut specs: Vec<(Option<Uuid>, VmSpec)> = vec![(None, spec.clone())];
    for snapshot in tree.snapshots() {
        let frozen = bundle
            .snapshot_spec(snapshot.id)
            .map_err(|e| e.to_string())?;
        specs.push((Some(snapshot.id), frozen));
    }

    // The networks the adapters name, now or in a snapshot, as this host defines them.
    let defined = net::Networks::load(networks).map_err(|e| e.to_string())?;
    let mut named = BTreeMap::new();
    for (_, frozen) in &specs {
        for nic in &frozen.nics {
            if let Some(network) = nic.network.network()
                && let Some(definition) = defined.get(network)
            {
                named.insert(network.to_owned(), definition.clone());
            }
        }
    }

    let templates: Vec<Uuid> = {
        let mut ids: Vec<Uuid> = specs
            .iter()
            .flat_map(|(_, frozen)| &frozen.disks)
            .filter_map(|disk| disk.base.as_ref().map(|base| base.template))
            .collect();
        ids.sort();
        ids.dedup();
        ids
    };
    let mut sources: Vec<Source> = files
        .iter()
        .map(|path| Source {
            part: Part::Vm,
            path: path.clone(),
            file: bundle.path_of(path),
        })
        .collect();
    let mut flatten = Vec::new();
    let mut rewritten = Vec::new();
    let mut template_item = None;
    match (templates.as_slice(), linked) {
        ([], _) => {}
        ([id], Linked::BringTemplate) => {
            let template = crate::linked::find(library, *id).map_err(|e| e.to_string())?;
            let paths = template.verify_files().map_err(|e| e.to_string())?;
            sources.extend(paths.iter().map(|path| Source {
                part: Part::Template,
                path: path.clone(),
                file: template.path_of(path),
            }));
            template_item = Some(Item {
                id: *id,
                name: template.spec().name.clone(),
                arch: template.spec().arch,
            });
        }
        (_, Linked::BringTemplate) => {
            return Err(
                "The VM's disks come from more than one template: flatten it to move it.".into(),
            );
        }
        (_, Linked::Flatten) => {
            if qemu_img.is_none() {
                return Err(
                    "qemu-img isn't installed, and flattening a linked clone needs it.".into(),
                );
            }
            let mut found = Templates::new(library);
            for (snapshot, frozen) in &specs {
                // The snapshot this spec's images are based on.
                let on = match snapshot {
                    None => tree.current(),
                    Some(id) => tree.get(*id).and_then(|s| s.parent),
                };
                for disk in frozen.disks.iter().filter(|d| d.base.is_some()) {
                    if image_of(bundle, &tree, on, &disk.id)?.is_some() {
                        continue;
                    }
                    let mut chain = vec![bundle.path_of(&disk.file)];
                    chain.extend(found.under(disk).map_err(|e| e.to_string())?);
                    flatten.push((disk.file.clone(), chain));
                }
                let mut alone = frozen.clone();
                for disk in &mut alone.disks {
                    disk.base = None;
                }
                let path = match snapshot {
                    None => Some(SPEC_FILE.to_owned()),
                    Some(id) => snapshot_folder(*id).map(|folder| format!("{folder}/{SPEC_FILE}")),
                }
                .and_then(|path| BundlePath::new(&path).ok())
                .ok_or_else(|| "a snapshot's folder name is invalid".to_owned())?;
                rewritten.push((path, alone.to_json().map_err(|e| e.to_string())?));
            }
        }
    }

    origin.memory_saved_by = tree
        .snapshots()
        .iter()
        .filter(|snapshot| snapshot.memory)
        .filter_map(|snapshot| snapshot.qemu)
        .max();
    let destination = free_name(folder, &spec.name)?;
    let mut header = Header::new(
        Item {
            id: spec.id,
            name: spec.name.clone(),
            arch: spec.arch,
        },
        template_item,
        named.into_values().collect(),
    );
    // The spec as the package holds it: a flattened clone's disks no longer name a
    // template.
    let mut described = spec.clone();
    if !flatten.is_empty() || !rewritten.is_empty() {
        for disk in &mut described.disks {
            disk.base = None;
        }
    }
    header.spec = Some(serde_json::to_value(&described).map_err(|e| e.to_string())?);
    header.origin = Some(origin);
    Ok(Plan {
        root: bundle.root().to_owned(),
        name: spec.name,
        destination,
        header,
        sources,
        flatten,
        specs: rewritten,
        qemu_img: qemu_img.map(Path::to_owned),
        discarded,
    })
}

/// The image of disk `disk` at snapshot `on`, if that snapshot had the disk.
fn image_of(
    bundle: &Bundle,
    tree: &SnapshotTree,
    on: Option<Uuid>,
    disk: &str,
) -> Result<Option<BundlePath>, String> {
    let Some(on) = on else {
        return Ok(None);
    };
    if tree.get(on).is_none() {
        return Ok(None);
    }
    let spec = bundle.snapshot_spec(on).map_err(|e| e.to_string())?;
    Ok(spec
        .disks
        .iter()
        .find(|d: &&Disk| d.id == disk)
        .map(|d| d.file.clone()))
}

/// `<folder>/<name>.vmcraftpkg`, or `<name> 2.vmcraftpkg` and so on when taken.
pub fn free_name(folder: &Path, vm_name: &str) -> Result<PathBuf, String> {
    free_file(folder, vm_name, vm_core::branding::PACKAGE_EXTENSION)
}

/// `<folder>/<name>.<extension>`, or `<name> 2.<extension>` and so on when taken, the
/// name made safe as a bundle folder's is.
pub fn free_file(folder: &Path, vm_name: &str, extension: &str) -> Result<PathBuf, String> {
    let bundle_name = bundle::folder_name_for(vm_name);
    let stem = bundle_name
        .strip_suffix(&format!(".{}", vm_core::branding::BUNDLE_EXTENSION))
        .unwrap_or("vm");
    for n in 1..100 {
        let name = if n == 1 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem} {n}.{extension}")
        };
        let path = folder.join(name);
        if path.symlink_metadata().is_err() {
            return Ok(path);
        }
    }
    Err(format!(
        "{} holds too many exports of this VM already.",
        folder.display()
    ))
}

/// Removes the package a cancelled move wrote, unless the move was taken.
struct Unclaimed(Option<PathBuf>);

impl Drop for Unclaimed {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Removes the staging folder however the work ends.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What the work hands its last step.
#[derive(Debug)]
pub struct Written {
    root: PathBuf,
    package: PathBuf,
    files: u32,
    bytes: u64,
    flattened: usize,
    template: Option<String>,
    discarded: bool,
}

impl Plan {
    /// The VM's name, for the job's label.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Flattens what needs it and writes the package, reporting through `ticket`. On
    /// failure or cancel, nothing is left behind.
    pub fn run(self, ticket: &Ticket) -> Result<Written, String> {
        let staging = Staging(
            self.root
                .join(format!(".moving-{}", Uuid::new_v4().simple())),
        );
        let mut staged: BTreeMap<String, PathBuf> = BTreeMap::new();
        if !self.flatten.is_empty() || !self.specs.is_empty() {
            fs::create_dir(&staging.0).map_err(|e| format!("{}: {e}", staging.0.display()))?;
        }
        let place = |path: &BundlePath| -> Result<PathBuf, String> {
            let file = staging.0.join(path.as_str());
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            Ok(file)
        };
        if let Some(qemu_img) = &self.qemu_img {
            for (image, chain) in &self.flatten {
                if ticket.cancelled() {
                    return Err("cancelled".into());
                }
                let name = image.as_str().rsplit('/').next().unwrap_or(image.as_str());
                ticket.phase(format!("Flattening {name}"), None);
                let to = place(image)?;
                crate::disk::convert(qemu_img, chain, &to).map_err(|e| e.to_string())?;
                staged.insert(image.as_str().to_owned(), to);
            }
        }
        for (path, text) in &self.specs {
            let to = place(path)?;
            fs::write(&to, text).map_err(|e| format!("{}: {e}", to.display()))?;
            staged.insert(path.as_str().to_owned(), to);
        }
        let sources: Vec<Source> = self
            .sources
            .into_iter()
            .map(|mut source| {
                if source.part == Part::Vm
                    && let Some(file) = staged.get(source.path.as_str())
                {
                    source.file = file.clone();
                }
                source
            })
            .collect();
        let total = sources
            .iter()
            .filter_map(|s| fs::metadata(&s.file).ok())
            .map(|m| m.len())
            .sum();
        ticket.phase("Writing the package", Some(total));
        let template = self.header.template.as_ref().map(|t| t.name.clone());
        package::write(&self.destination, self.header, &sources, &mut |done| {
            ticket.progress(done)
        })
        .map_err(|e| e.to_string())?;
        let mut package = Unclaimed(Some(self.destination.clone()));
        if ticket.cancelled() {
            return Err("cancelled".into());
        }
        let written = fs::metadata(&self.destination)
            .map(|m| m.len())
            .unwrap_or(0);
        let done = Written {
            root: self.root,
            package: self.destination,
            files: u32::try_from(sources.len()).unwrap_or(u32::MAX),
            bytes: written,
            flattened: self.flatten.len(),
            template,
            discarded: self.discarded,
        };
        // From here the last step owns the package.
        package.0 = None;
        Ok(done)
    }
}

impl Written {
    /// The last step, under the engine: marks the VM moved away. Dropped without
    /// running (a cancelled job), it removes the package.
    pub fn finish(self) -> crate::jobs::Finish {
        let guard = Unclaimed(Some(self.package.clone()));
        Box::new(move |engine: &mut crate::Engine| {
            let mut guard = guard;
            let bundle = Bundle::open(&self.root).map_err(|e| e.to_string())?;
            let id = bundle.spec().id;
            if engine.is_running(&id) || engine.is_running_elsewhere(&id) {
                return Err(
                    "The VM was started while it was being packed; the package was removed.".into(),
                );
            }
            let moved = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            bundle
                .mark_moved_away(&MovedAway {
                    version: MovedAway::VERSION,
                    moved,
                    package: self.package.display().to_string(),
                })
                .map_err(|e| e.to_string())?;
            guard.0 = None;
            log::info!(
                "VM {} moved away to {}",
                bundle.spec().name,
                self.package.display()
            );
            Ok(self.report())
        })
    }

    fn report(&self) -> Value {
        let mut report = json!({
            "package": self.package,
            "files": self.files,
            "bytes": self.bytes,
            "flattened": self.flattened,
            "discarded_state": self.discarded,
        });
        if let (Some(template), Some(fields)) = (&self.template, report.as_object_mut()) {
            fields.insert("template".into(), json!(template));
        }
        report
    }
}
