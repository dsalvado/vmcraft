//! Move packages: the one file a shut-down VM travels to another host in.
//!
//! A package is a ustar archive written and read here in Rust (no tar program, no tar
//! crate). Its first entry is `header.json` ([`Header`]: the VM, its template if it
//! brings one, the networks its adapters name, and how many files and bytes follow), so
//! a package can be described before it is unpacked. Then come the VM's bundle files
//! under `vm/` and its template's under `template/`, and last `manifest.json`
//! ([`Manifest`]): every entry's path, size and SHA-256, written last so each file is
//! read only once.
//!
//! The manifest finds damage (a bad copy, a truncated download), not tampering: anyone
//! can write a matching manifest. Packages are read as hostile all the same: only
//! regular files with plain relative paths ([`BundlePath`]s under `vm/` or `template/`),
//! no links, devices or folders, no more files or bytes than the header announced, only
//! files the manifest lists, and every size and checksum verified before [`extract`]
//! returns. A package that fails any check leaves nothing behind.

pub mod ustar;

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use net::Network;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spec::{Arch, BundlePath};
use uuid::Uuid;

use ustar::BLOCK;

/// The package format this version writes and reads.
pub const FORMAT: u32 = 1;
/// The first entry.
pub const HEADER_NAME: &str = "header.json";
/// The last entry.
pub const MANIFEST_NAME: &str = "manifest.json";
/// The most bundle files a package may hold.
pub const MAX_FILES: u32 = 4096;
/// The largest header read.
const MAX_HEADER: u64 = 1024 * 1024;
/// The largest manifest read.
const MAX_MANIFEST: u64 = 8 * 1024 * 1024;
/// The most bytes accepted after the manifest (zeros only: the end-of-archive blocks and
/// any padding a copy added).
const MAX_TRAILER: u64 = 1024 * 1024;
/// How much is read or written at a time.
const CHUNK: usize = 1024 * 1024;

/// What a package holds, written first so it can be read without unpacking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    /// See [`FORMAT`].
    pub format: u32,
    pub vm: Item,
    /// The template a linked clone brings with it; `None` when the clone was flattened or
    /// the VM isn't a clone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<Item>,
    /// The networks the VM's adapters name, as they were defined on the old host.
    #[serde(default)]
    pub networks: Vec<Network>,
    /// How many bundle files follow (not counting the header and manifest).
    pub files: u32,
    /// Their size in total, in bytes.
    pub bytes: u64,
    /// A copy of the VM's spec, so the other host can say whether it runs the VM before
    /// unpacking it. Only a preview: the import uses the spec in the bundle, verified by
    /// the manifest. Kept as JSON, so a spec from a newer version still reads as one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<serde_json::Value>,
    /// The host the package was made on, as far as the VM depends on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
}

impl Header {
    /// A header for `vm`; [`write`] fills in the file count and size.
    pub fn new(vm: Item, template: Option<Item>, networks: Vec<Network>) -> Self {
        Self {
            format: FORMAT,
            vm,
            template,
            networks,
            files: 0,
            bytes: 0,
            spec: None,
            origin: None,
        }
    }
}

/// What the old host was, as far as the VM depends on it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    /// Its QEMU's version (major, minor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qemu: Option<(u32, u32)>,
    /// Its processor's model name, as the OS gives it (such as `AMD Ryzen 7 7840U`): a
    /// VM on the host's CPU model saw that processor's features.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<String>,
    /// The newest QEMU that saved memory with one of the VM's snapshots, when one has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_saved_by: Option<(u32, u32)>,
}

/// A VM (or template) in a package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: Uuid,
    pub name: String,
    pub arch: Arch,
}

/// The last entry: every other entry's path, size and SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    pub files: Vec<Listed>,
}

/// One entry in the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listed {
    /// Its path in the archive, such as `vm/disks/disk0.qcow2`.
    pub path: String,
    pub size: u64,
    /// Lower-case hex.
    pub sha256: String,
}

/// Which bundle a file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Vm,
    Template,
}

impl Part {
    /// Its folder in the archive (and in the folder [`extract`] fills).
    pub fn folder(self) -> &'static str {
        match self {
            Self::Vm => "vm",
            Self::Template => "template",
        }
    }
}

/// A bundle file to pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub part: Part,
    /// Its path in the bundle.
    pub path: BundlePath,
    /// Where it is on this host.
    pub file: PathBuf,
}

/// A package [`extract`] verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub header: Header,
    pub manifest: Manifest,
    /// The bundle files, in the order they were packed.
    pub files: Vec<(Part, BundlePath)>,
}

#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("{} already exists", .0.display())]
    Exists(PathBuf),
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
    #[error("this isn't a move package, or it is damaged: {0}")]
    Damaged(String),
    #[error("{}", vm_core::formats::newer("The move package", u64::from(*.0), FORMAT))]
    Newer(u32),
    #[error("{} changed while it was being packed", .0.display())]
    Changed(PathBuf),
    #[error("can't pack this: {0}")]
    Invalid(String),
    #[error("cancelled")]
    Cancelled,
}

fn io(context: impl FnOnce() -> String) -> impl FnOnce(io::Error) -> PackageError {
    move |source| PackageError::Io {
        context: context(),
        source,
    }
}

fn damaged(reason: impl Into<String>) -> PackageError {
    PackageError::Damaged(reason.into())
}

/// Told the bytes written or read so far; returns `false` to cancel.
pub type Progress<'a> = &'a mut dyn FnMut(u64) -> bool;

/// Writes a package of `sources` to `destination`, which must not exist yet.
///
/// The archive is written beside it under a hidden `.partial` name and renamed into place
/// once complete and synced, so `destination` never holds half a package. `header`'s file
/// count and size are filled in here. Each source must be a regular file (not a link),
/// and must not change while it is packed. Returns the manifest written.
pub fn write(
    destination: &Path,
    mut header: Header,
    sources: &[Source],
    progress: Progress<'_>,
) -> Result<Manifest, PackageError> {
    if destination.symlink_metadata().is_ok() {
        return Err(PackageError::Exists(destination.into()));
    }
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| PackageError::Invalid("the package needs a file name".into()))?;
    let partial = destination.with_file_name(format!(".{name}.partial"));

    let sizes = plan(&mut header, sources)?;
    if partial.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        fs::remove_file(&partial).map_err(io(|| format!("removing {}", partial.display())))?;
    }
    let file = File::options()
        .write(true)
        .create_new(true)
        .open(&partial)
        .map_err(io(|| format!("creating {}", partial.display())))?;

    let written = write_archive(file, &header, sources, &sizes, progress).and_then(|manifest| {
        if destination.symlink_metadata().is_ok() {
            return Err(PackageError::Exists(destination.into()));
        }
        fs::rename(&partial, destination)
            .map_err(io(|| format!("renaming to {}", destination.display())))?;
        Ok(manifest)
    });
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    written
}

/// Checks the sources and fills in the header's count and size; returns each source's size.
fn plan(header: &mut Header, sources: &[Source]) -> Result<Vec<u64>, PackageError> {
    if header.format != FORMAT {
        return Err(PackageError::Invalid(format!(
            "package format {} isn't this version's ({FORMAT})",
            header.format
        )));
    }
    header.files = u32::try_from(sources.len())
        .ok()
        .filter(|&count| count <= MAX_FILES)
        .ok_or_else(|| PackageError::Invalid(format!("more than {MAX_FILES} files")))?;
    let mut names = HashSet::new();
    let mut sizes = Vec::with_capacity(sources.len());
    let mut total: u64 = 0;
    for source in sources {
        if source.part == Part::Template && header.template.is_none() {
            return Err(PackageError::Invalid(format!(
                "{} belongs to a template the header doesn't name",
                source.path
            )));
        }
        if !names.insert(entry_name(source.part, &source.path)) {
            return Err(PackageError::Invalid(format!(
                "{} is listed twice",
                source.path
            )));
        }
        let meta = source
            .file
            .symlink_metadata()
            .map_err(io(|| format!("reading {}", source.file.display())))?;
        if !meta.is_file() {
            return Err(PackageError::Invalid(format!(
                "{} isn't a regular file",
                source.file.display()
            )));
        }
        sizes.push(meta.len());
        total = total
            .checked_add(meta.len())
            .ok_or_else(|| PackageError::Invalid("the files are too big".into()))?;
    }
    header.bytes = total;
    Ok(sizes)
}

fn entry_name(part: Part, path: &BundlePath) -> String {
    format!("{}/{path}", part.folder())
}

fn write_archive(
    file: File,
    header: &Header,
    sources: &[Source],
    sizes: &[u64],
    progress: Progress<'_>,
) -> Result<Manifest, PackageError> {
    let context = || "writing the package".to_owned();
    let mut out = BufWriter::with_capacity(CHUNK, file);
    let mut listed = Vec::with_capacity(sources.len() + 1);
    let mut done: u64 = 0;

    let header_json = serde_json::to_vec_pretty(header)
        .map_err(|e| PackageError::Invalid(format!("the header: {e}")))?;
    listed.push(write_bytes(&mut out, HEADER_NAME, &header_json)?);

    let mut buffer = vec![0u8; CHUNK];
    for (source, &size) in sources.iter().zip(sizes) {
        let name = entry_name(source.part, &source.path);
        let block = ustar::encode(&name, size).map_err(|e| PackageError::Invalid(e.to_string()))?;
        out.write_all(&block).map_err(io(context))?;
        let changed = || PackageError::Changed(source.file.clone());
        let mut input = File::open(&source.file)
            .map_err(io(|| format!("opening {}", source.file.display())))?;
        let meta = input
            .metadata()
            .map_err(io(|| format!("reading {}", source.file.display())))?;
        if !meta.is_file() || meta.len() != size {
            return Err(changed());
        }
        let mut hash = Sha256::new();
        let mut left = size;
        while left > 0 {
            let want = usize::try_from(left.min(CHUNK as u64)).unwrap_or(CHUNK);
            let chunk = buffer.get_mut(..want).unwrap_or_default();
            let read = input
                .read(chunk)
                .map_err(io(|| format!("reading {}", source.file.display())))?;
            let Some(read_bytes) = chunk.get(..read).filter(|bytes| !bytes.is_empty()) else {
                return Err(changed());
            };
            hash.update(read_bytes);
            out.write_all(read_bytes).map_err(io(context))?;
            left -= read as u64;
            done = done.saturating_add(read as u64);
            if !progress(done) {
                return Err(PackageError::Cancelled);
            }
        }
        if input.read(&mut [0u8; 1]).map_err(io(context))? != 0 {
            return Err(changed());
        }
        write_padding(&mut out, size)?;
        listed.push(Listed {
            path: name,
            size,
            sha256: hex(&hash.finalize()),
        });
    }

    let manifest = Manifest {
        format: FORMAT,
        files: listed,
    };
    let manifest_json = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| PackageError::Invalid(format!("the manifest: {e}")))?;
    write_bytes(&mut out, MANIFEST_NAME, &manifest_json)?;
    out.write_all(&[0u8; 2 * BLOCK]).map_err(io(context))?;
    let file = out.into_inner().map_err(|e| PackageError::Io {
        context: context(),
        source: e.into_error(),
    })?;
    file.sync_all().map_err(io(context))?;
    Ok(manifest)
}

fn write_bytes(out: &mut impl Write, name: &str, bytes: &[u8]) -> Result<Listed, PackageError> {
    let size = bytes.len() as u64;
    let block = ustar::encode(name, size).map_err(|e| PackageError::Invalid(e.to_string()))?;
    out.write_all(&block)
        .and_then(|()| out.write_all(bytes))
        .map_err(io(|| "writing the package".into()))?;
    write_padding(out, size)?;
    Ok(Listed {
        path: name.into(),
        size,
        sha256: hex(&Sha256::digest(bytes)),
    })
}

fn write_padding(out: &mut impl Write, size: u64) -> Result<(), PackageError> {
    let zeros = [0u8; BLOCK];
    let padding = usize::try_from(ustar::padding(size)).unwrap_or(0);
    out.write_all(zeros.get(..padding).unwrap_or_default())
        .map_err(io(|| "writing the package".into()))
}

/// Reads only a package's header, to describe it before unpacking.
pub fn peek(package: &Path) -> Result<Header, PackageError> {
    let file = File::open(package).map_err(io(|| format!("opening {}", package.display())))?;
    let mut reader = Reader::new(file);
    let (header, _) = reader.header()?;
    Ok(header)
}

/// Unpacks `package` into `staging`, a folder made here (it must not exist), and verifies
/// it: the VM's files land in `staging/vm`, its template's in `staging/template`. On any
/// failure, including cancelling, `staging` is removed.
pub fn extract(
    package: &Path,
    staging: &Path,
    progress: Progress<'_>,
) -> Result<Package, PackageError> {
    let file = File::open(package).map_err(io(|| format!("opening {}", package.display())))?;
    fs::create_dir(staging).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            PackageError::Exists(staging.into())
        } else {
            PackageError::Io {
                context: format!("creating {}", staging.display()),
                source: e,
            }
        }
    })?;
    let unpacked = Reader::new(file).unpack(staging, progress);
    if unpacked.is_err() {
        let _ = fs::remove_dir_all(staging);
    }
    unpacked
}

struct Reader {
    input: BufReader<File>,
    /// Bytes read so far.
    done: u64,
}

impl Reader {
    fn new(file: File) -> Self {
        Self {
            input: BufReader::with_capacity(CHUNK, file),
            done: 0,
        }
    }

    fn read_exact(&mut self, buffer: &mut [u8]) -> Result<(), PackageError> {
        self.input.read_exact(buffer).map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                damaged("it ends too soon")
            } else {
                PackageError::Io {
                    context: "reading the package".into(),
                    source: e,
                }
            }
        })?;
        self.done = self.done.saturating_add(buffer.len() as u64);
        Ok(())
    }

    /// The next entry, or `None` at an all-zero block.
    fn entry(&mut self) -> Result<Option<ustar::Entry>, PackageError> {
        let mut block = [0u8; BLOCK];
        self.read_exact(&mut block)?;
        ustar::decode(&block).map_err(|e| damaged(e.to_string()))
    }

    /// Reads a small entry whole, with its padding.
    fn small(&mut self, size: u64, limit: u64, what: &str) -> Result<Vec<u8>, PackageError> {
        if size > limit {
            return Err(damaged(format!("its {what} is too big")));
        }
        let mut bytes = vec![0u8; usize::try_from(size).unwrap_or(0)];
        self.read_exact(&mut bytes)?;
        self.skip_padding(size)?;
        Ok(bytes)
    }

    fn skip_padding(&mut self, size: u64) -> Result<(), PackageError> {
        let mut padding = [0u8; BLOCK];
        let length = usize::try_from(ustar::padding(size)).unwrap_or(0);
        self.read_exact(padding.get_mut(..length).unwrap_or_default())
    }

    /// The first entry, the header, and its listing.
    fn header(&mut self) -> Result<(Header, Listed), PackageError> {
        let entry = self
            .entry()?
            .filter(|entry| entry.name == HEADER_NAME)
            .ok_or_else(|| damaged(format!("it doesn't start with {HEADER_NAME}")))?;
        let bytes = self.small(entry.size, MAX_HEADER, "header")?;
        let format = serde_json::from_slice::<FormatOnly>(&bytes)
            .map_err(|e| damaged(format!("its header is unreadable: {e}")))?
            .format;
        if format > FORMAT {
            return Err(PackageError::Newer(format));
        }
        let header: Header = serde_json::from_slice(&bytes)
            .map_err(|e| damaged(format!("its header is unreadable: {e}")))?;
        if header.format != FORMAT {
            return Err(damaged(vm_core::formats::unknown(
                "The move package",
                u64::from(header.format),
            )));
        }
        if header.files > MAX_FILES {
            return Err(damaged(format!("it has more than {MAX_FILES} files")));
        }
        let listed = Listed {
            path: HEADER_NAME.into(),
            size: entry.size,
            sha256: hex(&Sha256::digest(&bytes)),
        };
        Ok((header, listed))
    }

    fn unpack(mut self, staging: &Path, progress: Progress<'_>) -> Result<Package, PackageError> {
        let (header, header_listed) = self.header()?;
        let mut seen = vec![header_listed];
        let mut files = Vec::new();
        let mut names = HashSet::new();
        let mut bytes: u64 = 0;
        let mut buffer = vec![0u8; CHUNK];

        let manifest_bytes = loop {
            let entry = self
                .entry()?
                .ok_or_else(|| damaged(format!("it has no {MANIFEST_NAME}")))?;
            if entry.name == MANIFEST_NAME {
                break self.small(entry.size, MAX_MANIFEST, "manifest")?;
            }
            let (part, path) = parse_name(&entry.name)?;
            if part == Part::Template && header.template.is_none() {
                return Err(damaged(format!(
                    "{} belongs to a template the header doesn't name",
                    entry.name
                )));
            }
            if !names.insert(entry.name.clone()) {
                return Err(damaged(format!("{} is in it twice", entry.name)));
            }
            if files.len() >= header.files as usize {
                return Err(damaged("it has more files than its header says"));
            }
            bytes = bytes
                .checked_add(entry.size)
                .filter(|&total| total <= header.bytes)
                .ok_or_else(|| damaged("it has more data than its header says"))?;

            let target = path
                .parts()
                .fold(staging.join(part.folder()), |target, part| {
                    target.join(part)
                });
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(io(|| format!("creating {}", parent.display())))?;
            }
            let mut out = File::options()
                .write(true)
                .create_new(true)
                .open(&target)
                .map_err(io(|| format!("creating {}", target.display())))?;
            let mut hash = Sha256::new();
            let mut left = entry.size;
            while left > 0 {
                let want = usize::try_from(left.min(CHUNK as u64)).unwrap_or(CHUNK);
                let chunk = buffer.get_mut(..want).unwrap_or_default();
                self.read_exact(chunk)?;
                hash.update(&*chunk);
                // Runs of zeros are skipped, not written, so sparse disks stay sparse.
                if chunk.iter().all(|&b| b == 0) {
                    out.seek(SeekFrom::Current(want as i64))
                        .map_err(io(|| format!("writing {}", target.display())))?;
                } else {
                    out.write_all(chunk)
                        .map_err(io(|| format!("writing {}", target.display())))?;
                }
                left -= want as u64;
                if !progress(self.done) {
                    return Err(PackageError::Cancelled);
                }
            }
            out.set_len(entry.size)
                .and_then(|()| out.sync_all())
                .map_err(io(|| format!("writing {}", target.display())))?;
            self.skip_padding(entry.size)?;
            seen.push(Listed {
                path: entry.name,
                size: entry.size,
                sha256: hex(&hash.finalize()),
            });
            files.push((part, path));
        };
        self.trailer()?;

        if files.len() != header.files as usize || bytes != header.bytes {
            return Err(damaged(
                "it has fewer files or less data than its header says",
            ));
        }
        let manifest: Manifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| damaged(format!("its manifest is unreadable: {e}")))?;
        check(&manifest, &seen)?;
        if !progress(self.done) {
            return Err(PackageError::Cancelled);
        }
        Ok(Package {
            header,
            manifest,
            files,
        })
    }

    /// After the manifest: only zeros, and not too many.
    fn trailer(&mut self) -> Result<(), PackageError> {
        let mut buffer = [0u8; BLOCK];
        let mut read_total: u64 = 0;
        loop {
            let read = self
                .input
                .read(&mut buffer)
                .map_err(io(|| "reading the package".into()))?;
            let Some(bytes) = buffer.get(..read).filter(|bytes| !bytes.is_empty()) else {
                return Ok(());
            };
            read_total += read as u64;
            if read_total > MAX_TRAILER || bytes.iter().any(|&b| b != 0) {
                return Err(damaged(format!("something follows its {MANIFEST_NAME}")));
            }
        }
    }
}

#[derive(Deserialize)]
struct FormatOnly {
    format: u32,
}

/// `vm/<bundle path>` or `template/<bundle path>`.
fn parse_name(name: &str) -> Result<(Part, BundlePath), PackageError> {
    let (folder, rest) = name
        .split_once('/')
        .ok_or_else(|| damaged(format!("{name:?} is outside its vm and template folders")))?;
    let part = match folder {
        "vm" => Part::Vm,
        "template" => Part::Template,
        _ => {
            return Err(damaged(format!(
                "{name:?} is outside its vm and template folders"
            )));
        }
    };
    let path = BundlePath::new(rest).map_err(|e| damaged(format!("{name:?}: {e}")))?;
    Ok((part, path))
}

/// The manifest must list exactly the entries read, with their sizes and checksums.
fn check(manifest: &Manifest, seen: &[Listed]) -> Result<(), PackageError> {
    if manifest.format != FORMAT {
        return Err(damaged(format!(
            "its manifest has format {}",
            manifest.format
        )));
    }
    let mut listed: HashMap<&str, &Listed> = HashMap::with_capacity(manifest.files.len());
    for file in &manifest.files {
        if listed.insert(file.path.as_str(), file).is_some() {
            return Err(damaged(format!("its manifest lists {} twice", file.path)));
        }
    }
    for file in seen {
        let entry = listed
            .remove(file.path.as_str())
            .ok_or_else(|| damaged(format!("its manifest doesn't list {}", file.path)))?;
        if entry.size != file.size {
            return Err(damaged(format!("{} has the wrong size", file.path)));
        }
        if entry.sha256 != file.sha256 {
            return Err(damaged(format!("{} doesn't match its checksum", file.path)));
        }
    }
    if let Some(path) = listed.keys().next() {
        return Err(damaged(format!("{path} is missing")));
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests;
