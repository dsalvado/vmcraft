//! Linked clones: VMs whose disks are thin overlays on a template's disks.
//!
//! A linked clone's disk names its template disk by template id and disk id
//! ([`spec::TemplateDisk`]), never by host path, and its lowest image stores a marker
//! in place of a backing file name ([`bundle::template_marker`]). The template is found
//! in the library by its id each time it is needed, checked like any bundle (and that it
//! is still a template), and its images are added under the clone's own. Every tool is
//! handed these whole chains: QEMU through the launcher, `qemu-img` through `json:`
//! names ([`crate::disk::chain_json`]).
//!
//! A template keeps a record of its linked clones (`clones.json`), written before each
//! clone is made, so Convert to VM can refuse while one still depends on it.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use bundle::{Bundle, BundleError, SnapshotTree};
use serde::{Deserialize, Serialize};
use spec::Disk;
use uuid::Uuid;

use crate::library::Library;

/// The template's record of its linked clones.
pub const CLONES_FILE: &str = "clones.json";
const CLONES_TEMP_FILE: &str = "clones.json.tmp";
const CLONES_VERSION: u32 = 1;
const MAX_CLONES_FILE: u64 = 4 << 20;
const MAX_CLONES: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error(
        "the template {0} this VM is linked to is not in the library; open the template's bundle to add it back"
    )]
    NotFound(Uuid),
    #[error("more than one bundle in the library has the id of template {0}")]
    Ambiguous(Uuid),
    #[error("{0} is no longer a template, so the VMs linked to it can't use it")]
    NotATemplate(Uuid),
    #[error("the template {template} has no disk {disk}")]
    NoDisk { template: Uuid, disk: String },
    #[error("the template {0}'s own disks are linked to another template")]
    Nested(Uuid),
    #[error("the template {template}: {error}")]
    Template { template: Uuid, error: BundleError },
    #[error(transparent)]
    Bundle(#[from] BundleError),
    #[error("the library: {0}")]
    Library(String),
    #[error("{CLONES_FILE}: {0}")]
    Record(String),
    /// A record in a format this version doesn't read ([`vm_core::formats`]).
    #[error("{0}")]
    Format(String),
}

/// Finds templates in the library by id, each once.
pub struct Templates<'a> {
    library: &'a Path,
    found: HashMap<Uuid, Bundle>,
}

impl<'a> Templates<'a> {
    /// Templates looked up in the library at `library`.
    pub fn new(library: &'a Path) -> Self {
        Self {
            library,
            found: HashMap::new(),
        }
    }

    /// The template with id `id`, checked.
    pub fn get(&mut self, id: Uuid) -> Result<&Bundle, LinkError> {
        if !self.found.contains_key(&id) {
            let template = find(self.library, id)?;
            self.found.insert(id, template);
        }
        self.found.get(&id).ok_or(LinkError::NotFound(id))
    }

    /// The images of template `id`'s disk `disk`, its own image first, on this host.
    pub fn chain(&mut self, id: Uuid, disk: &str) -> Result<Vec<PathBuf>, LinkError> {
        let template = self.get(id)?;
        let index = template
            .spec()
            .disks
            .iter()
            .position(|d| d.id == disk)
            .ok_or_else(|| LinkError::NoDisk {
                template: id,
                disk: disk.to_owned(),
            })?;
        let chains = template
            .disk_chains()
            .map_err(|error| LinkError::Template {
                template: id,
                error,
            })?;
        Ok(chains
            .get(index)
            .map(|chain| chain.iter().map(|image| template.path_of(image)).collect())
            .unwrap_or_default())
    }

    /// What lies under the lowest image of `disk` (a disk of some spec): the template
    /// disk's images for a linked clone's disk, nothing otherwise.
    pub fn under(&mut self, disk: &Disk) -> Result<Vec<PathBuf>, LinkError> {
        match &disk.base {
            Some(base) => self.chain(base.template, &base.disk),
            None => Ok(Vec::new()),
        }
    }
}

/// The bundle in the library at `library` whose spec has id `id`, checked: it is a
/// template, its files pass [`Bundle::verify_files`], and its disks are its own.
pub fn find(library: &Path, id: Uuid) -> Result<Bundle, LinkError> {
    let entries = Library::load(library).map_err(|e| LinkError::Library(e.to_string()))?;
    let mut matches = entries
        .entries()
        .iter()
        .filter(|entry| entry.id == id)
        .filter_map(|entry| Bundle::open(&entry.bundle).ok())
        .filter(|bundle| bundle.spec().id == id);
    let template = matches.next().ok_or(LinkError::NotFound(id))?;
    if matches.next().is_some() {
        return Err(LinkError::Ambiguous(id));
    }
    if !template.spec().template {
        return Err(LinkError::NotATemplate(id));
    }
    if template.spec().disks.iter().any(|d| d.base.is_some()) {
        return Err(LinkError::Nested(id));
    }
    template
        .verify_files()
        .map_err(|error| LinkError::Template {
            template: id,
            error,
        })?;
    Ok(template)
}

/// Each disk's whole chain, in spec order: the bundle's own images
/// ([`Bundle::disk_chains`]), then, for a linked clone's disk, its template disk's.
/// Call [`Bundle::verify_files`] first.
pub fn full_chains(bundle: &Bundle, library: &Path) -> Result<Vec<Vec<PathBuf>>, LinkError> {
    let mut templates = Templates::new(library);
    let mut chains = Vec::new();
    for (disk, chain) in bundle.spec().disks.iter().zip(bundle.disk_chains()?) {
        let mut full: Vec<PathBuf> = chain.iter().map(|image| bundle.path_of(image)).collect();
        full.extend(templates.under(disk)?);
        chains.push(full);
    }
    Ok(chains)
}

/// The whole chain of `disk` (a disk of the VM in `bundle`) at snapshot `from`, or
/// under nothing when `from` is `None`: that snapshot's image of the disk and each one
/// under it in the bundle, then, for a linked clone's disk, the template's.
pub fn chain_at(
    bundle: &Bundle,
    tree: &SnapshotTree,
    from: Option<Uuid>,
    disk: &Disk,
    templates: &mut Templates<'_>,
) -> Result<Vec<PathBuf>, LinkError> {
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

/// One linked clone, as the template records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloneRecord {
    pub id: Uuid,
    /// Where the clone was made.
    pub bundle: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClonesFile {
    version: u32,
    clones: Vec<CloneRecord>,
}

/// The linked clones `template` has recorded; none when it has no record.
pub fn recorded_clones(template: &Bundle) -> Result<Vec<CloneRecord>, LinkError> {
    let path = template.root().join(CLONES_FILE);
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Err(LinkError::Record("not a regular file".into())),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(LinkError::Record(e.to_string())),
    }
    let file = OpenOptions::new()
        .read(true)
        .open(&path)
        .map_err(|e| LinkError::Record(e.to_string()))?;
    let mut text = String::new();
    file.take(MAX_CLONES_FILE.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|e| LinkError::Record(e.to_string()))?;
    if text.len() as u64 > MAX_CLONES_FILE {
        return Err(LinkError::Record("too large".into()));
    }
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| LinkError::Record(e.to_string()))?;
    vm_core::formats::check_json(
        "The template's list of linked clones",
        &value,
        "version",
        None,
        CLONES_VERSION,
    )
    .map_err(LinkError::Format)?;
    let file: ClonesFile =
        serde_json::from_value(value).map_err(|e| LinkError::Record(e.to_string()))?;
    if file.clones.len() > MAX_CLONES {
        return Err(LinkError::Record("lists too many clones".into()));
    }
    Ok(file.clones)
}

/// Replaces `template`'s record of its linked clones, safely (a crash leaves the old or
/// the new record). The caller holds the template's lock.
pub fn save_clones(template: &Bundle, clones: Vec<CloneRecord>) -> Result<(), LinkError> {
    if clones.len() > MAX_CLONES {
        return Err(LinkError::Record("too many clones".into()));
    }
    let record = |e: std::io::Error| LinkError::Record(e.to_string());
    let mut text = serde_json::to_string_pretty(&ClonesFile {
        version: CLONES_VERSION,
        clones,
    })
    .map_err(|e| LinkError::Record(e.to_string()))?;
    text.push('\n');
    let temp = template.root().join(CLONES_TEMP_FILE);
    match fs::remove_file(&temp) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(record(e)),
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(record)?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(record)?;
    fs::rename(&temp, template.root().join(CLONES_FILE)).map_err(record)
}

/// The recorded clones of `template` that still exist and are linked to it: found at
/// the folder recorded, or in the library at `library` by id. Recorded clones found
/// nowhere are counted in the second value.
pub fn live_clones(
    template: &Bundle,
    library: &Path,
) -> Result<(Vec<CloneRecord>, usize), LinkError> {
    let id = template.spec().id;
    let entries = Library::load(library).map_err(|e| LinkError::Library(e.to_string()))?;
    let linked = |bundle: &Bundle| {
        bundle
            .spec()
            .disks
            .iter()
            .any(|d| d.base.as_ref().is_some_and(|b| b.template == id))
    };
    let mut live = Vec::new();
    let mut missing = 0usize;
    for record in recorded_clones(template)? {
        let found = std::iter::once(record.bundle.clone())
            .chain(
                entries
                    .entries()
                    .iter()
                    .filter(|e| e.id == record.id)
                    .map(|e| e.bundle.clone()),
            )
            .filter_map(|path| Bundle::open(&path).ok())
            .find(|bundle| bundle.spec().id == record.id);
        match found {
            Some(bundle) if linked(&bundle) => live.push(CloneRecord {
                id: record.id,
                bundle: bundle.root().to_path_buf(),
            }),
            Some(_) => {}
            None => missing = missing.saturating_add(1),
        }
    }
    Ok((live, missing))
}
