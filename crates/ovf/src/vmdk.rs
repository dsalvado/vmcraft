//! The VMDK header check, before qemu-img is handed a disk from a package.
//!
//! A VMDK can be a text descriptor naming other files (extents) anywhere on this
//! computer, and a sparse VMDK whose header says its capacity is 0 is read through its
//! embedded descriptor the same way. A hostile package could so make qemu-img copy host
//! files into the imported disk, where the guest reads them. So only a single sparse
//! file is taken: the `KDMV` header, a capacity above 0, and an embedded descriptor (if
//! any) of the stream-optimized or monolithic sparse kind with at most one extent. The
//! engine also checks qemu-img's own reading of it (`qemu-img info`) before converting.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::{OvfError, io};

/// The largest embedded descriptor read, in sectors.
const MAX_DESCRIPTOR_SECTORS: u64 = 2048;

/// What a checked sparse VMDK holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sparse {
    pub capacity_bytes: u64,
    /// `streamOptimized` (what exports write) or `monolithicSparse`.
    pub create_type: String,
}

/// Checks the VMDK at `path` is one sparse file vmcraft can hand to qemu-img.
pub fn check(path: &Path) -> Result<Sparse, OvfError> {
    let shown = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let refuse = |why: &str| OvfError::Vmdk(shown.clone(), why.to_owned());
    let meta = path
        .symlink_metadata()
        .map_err(io(|| path.display().to_string()))?;
    if !meta.is_file() {
        return Err(refuse("it isn't a regular file"));
    }
    let mut file = File::open(path).map_err(io(|| path.display().to_string()))?;
    let mut header = [0u8; 512];
    file.read_exact(&mut header)
        .map_err(|_| refuse("it is too short to be a disk"))?;
    if header.get(0..4) != Some(b"KDMV".as_slice()) {
        return Err(refuse(
            "it isn't a sparse VMDK (a descriptor naming other files is never read)",
        ));
    }
    let version = le_u32(&header, 4).unwrap_or(0);
    if !(1..=3).contains(&version) {
        return Err(refuse(&format!("its VMDK version {version} is unknown")));
    }
    let capacity = le_u64(&header, 12).unwrap_or(0);
    if capacity == 0 {
        return Err(refuse(
            "its header gives no capacity, so it would be read through a descriptor",
        ));
    }
    let capacity_bytes = capacity
        .checked_mul(512)
        .ok_or_else(|| refuse("its capacity is too large"))?;
    let offset = le_u64(&header, 28).unwrap_or(0);
    let sectors = le_u64(&header, 36).unwrap_or(0);
    let mut create_type = "monolithicSparse".to_owned();
    if offset > 0 && sectors > 0 {
        if sectors > MAX_DESCRIPTOR_SECTORS {
            return Err(refuse("its embedded descriptor is too large"));
        }
        let start = offset
            .checked_mul(512)
            .ok_or_else(|| refuse("its descriptor offset is unreadable"))?;
        file.seek(SeekFrom::Start(start))
            .map_err(io(|| path.display().to_string()))?;
        let mut bytes = vec![0u8; usize::try_from(sectors * 512).unwrap_or(0)];
        file.read_exact(&mut bytes)
            .map_err(|_| refuse("its embedded descriptor is cut short"))?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(bytes.get(..end).unwrap_or_default());
        let described = descriptor(&text).map_err(|why| refuse(&why))?;
        create_type = described;
    }
    Ok(Sparse {
        capacity_bytes,
        create_type,
    })
}

/// Reads an embedded descriptor: its kind, which must be a single sparse file.
fn descriptor(text: &str) -> Result<String, String> {
    let mut create_type = None;
    let mut extents = 0;
    for line in text.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("createType") {
            let value = value.trim_start().trim_start_matches('=').trim();
            create_type = Some(value.trim_matches('"').to_owned());
        } else if ["RW ", "RDONLY ", "NOACCESS "]
            .iter()
            .any(|p| line.starts_with(p))
        {
            extents += 1;
        } else if line.starts_with("parentFileNameHint") {
            return Err("it is based on another disk; export the VM with its disks whole".into());
        }
    }
    if extents > 1 {
        return Err("it is split into several files".into());
    }
    match create_type.as_deref() {
        Some(kind @ ("streamOptimized" | "monolithicSparse")) => Ok(kind.to_owned()),
        Some(other) => Err(format!("its kind {other:?} isn't a single sparse file")),
        None => Err("its descriptor names no kind".into()),
    }
}

fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let field: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(field))
}

fn le_u64(bytes: &[u8], at: usize) -> Option<u64> {
    let field: [u8; 8] = bytes.get(at..at + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(field))
}

/// The largest text descriptor read from a VM folder.
const MAX_TEXT_DESCRIPTOR: u64 = 64 * 1024;
/// The most extents one disk may be split into.
const MAX_EXTENTS: usize = 1024;
/// The most disks a chain may hold (the disk and the snapshots it is based on).
pub const MAX_LAYERS: usize = 64;

/// A disk of a VM folder, checked: every file it reads is a plain file in that folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    /// What the guest sees, from the newest layer.
    pub capacity_bytes: u64,
    /// Each layer's own file (the one qemu-img opens), newest first.
    pub layers: Vec<String>,
    /// Every file read: each layer and each of its extents.
    pub files: Vec<String>,
    /// The newest layer's kind (`twoGbMaxExtentSparse`, `monolithicSparse`, ...).
    pub create_type: String,
}

/// One layer's descriptor, as read.
#[derive(Debug, Default)]
struct Described {
    create_type: Option<String>,
    parent: Option<String>,
    /// Sectors, type, file and offset in sectors.
    extents: Vec<(u64, String, String, u64)>,
}

/// Reads a descriptor's text: its kind, extents and parent.
fn describe(text: &str) -> Result<Described, String> {
    let mut found = Described::default();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let value = value.trim().trim_matches('"');
            match key.trim() {
                "createType" => found.create_type = Some(value.chars().take(64).collect()),
                "parentFileNameHint" => found.parent = Some(value.to_owned()),
                _ => {}
            }
            continue;
        }
        let Some(rest) = ["RW ", "RDONLY ", "NOACCESS "]
            .iter()
            .find_map(|p| line.strip_prefix(p))
        else {
            continue;
        };
        if line.starts_with("NOACCESS ") {
            return Err("part of it can't be read (an extent is marked NOACCESS)".into());
        }
        if found.extents.len() >= MAX_EXTENTS {
            return Err(format!("it is split into more than {MAX_EXTENTS} files"));
        }
        let rest = rest.trim();
        let (sectors, rest) = rest.split_once(' ').ok_or("an extent line is damaged")?;
        let sectors: u64 = sectors
            .parse()
            .map_err(|_| "an extent's size is unreadable")?;
        let rest = rest.trim_start();
        let (kind, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let rest = rest.trim();
        let (file, offset) = match rest.strip_prefix('"') {
            Some(quoted) => {
                let (file, after) = quoted
                    .split_once('"')
                    .ok_or("an extent's file name is damaged")?;
                (file.to_owned(), after.trim())
            }
            None if kind == "ZERO" => (String::new(), ""),
            None => return Err("an extent names no file".into()),
        };
        let offset = if offset.is_empty() {
            0
        } else {
            offset
                .parse()
                .map_err(|_| "an extent's offset is unreadable")?
        };
        found.extents.push((sectors, kind.to_owned(), file, offset));
    }
    Ok(found)
}

/// Checks the disk `name` in the VM folder `dir`, and every disk it is based on: each
/// file it reads must be a plain, regular file in `dir`, read nowhere else, so qemu-img
/// reads only the VM's own files. A text descriptor may split the disk into sparse or
/// flat files (`twoGbMaxExtentSparse`, `monolithicFlat`, ...); a sparse file may carry
/// its own descriptor; either may be based on another disk (a snapshot's delta) named
/// by `parentFileNameHint`.
pub fn check_chain(dir: &Path, name: &str) -> Result<Chain, OvfError> {
    let mut chain = Chain {
        capacity_bytes: 0,
        layers: Vec::new(),
        files: Vec::new(),
        create_type: String::new(),
    };
    let mut next = Some(name.to_owned());
    while let Some(layer) = next.take() {
        let refuse = |why: &str| OvfError::Vmdk(layer.clone(), why.to_owned());
        if chain.layers.len() >= MAX_LAYERS {
            return Err(refuse(&format!(
                "it is based on more than {MAX_LAYERS} other disks"
            )));
        }
        if !crate::plain_name(&layer) {
            return Err(refuse("it isn't a file in the VM's folder"));
        }
        let take = |chain: &mut Chain, file: &str| -> Result<std::path::PathBuf, OvfError> {
            if !crate::plain_name(file) {
                return Err(refuse(&format!(
                    "it reads {file:?}, which isn't a file in the VM's folder"
                )));
            }
            if chain.files.iter().any(|f| f == file) {
                return Err(refuse(&format!("it reads {file} twice")));
            }
            let path = dir.join(file);
            let meta = path
                .symlink_metadata()
                .map_err(|_| refuse(&format!("its file {file} is missing")))?;
            if !meta.is_file() {
                return Err(refuse(&format!("its file {file} isn't a regular file")));
            }
            chain.files.push(file.to_owned());
            Ok(path)
        };
        let path = take(&mut chain, &layer)?;
        let mut file = File::open(&path).map_err(io(|| path.display().to_string()))?;
        let mut magic = [0u8; 4];
        let short = file.read_exact(&mut magic).is_err();
        let described = if !short && &magic == b"KDMV" {
            // A sparse file: its header, and its own descriptor when it has one.
            let sparse = sparse_layer(&path).map_err(|why| refuse(&why))?;
            if chain.layers.is_empty() {
                chain.capacity_bytes = sparse.0;
            }
            match sparse.1 {
                Some(text) => {
                    let described = describe(&text).map_err(|why| refuse(&why))?;
                    match described.extents.as_slice() {
                        [] => {}
                        [(_, kind, own, _)] if kind == "SPARSE" && *own == layer => {}
                        _ => return Err(refuse("its own descriptor names other files")),
                    }
                    match described.create_type.as_deref() {
                        Some("monolithicSparse" | "streamOptimized") | None => {}
                        Some(other) => {
                            return Err(refuse(&format!(
                                "its kind {other:?} isn't one of a single sparse file"
                            )));
                        }
                    }
                    described
                }
                None => Described::default(),
            }
        } else if !short && &magic == b"COWD" {
            return Err(refuse(
                "it is in a server's sparse format, which can't be imported here",
            ));
        } else {
            // A text descriptor naming the files that hold the disk.
            let text = text_descriptor(&path).map_err(|why| refuse(&why))?;
            let described = describe(&text).map_err(|why| refuse(&why))?;
            let kind = described.create_type.as_deref().unwrap_or("");
            let flat = matches!(kind, "monolithicFlat" | "twoGbMaxExtentFlat" | "vmfs");
            let sparse = matches!(kind, "twoGbMaxExtentSparse" | "monolithicSparse");
            if !flat && !sparse {
                return Err(refuse(&format!(
                    "its kind {kind:?} isn't one that can be imported"
                )));
            }
            if described.extents.is_empty() {
                return Err(refuse("it names no file holding the disk"));
            }
            let mut sectors = 0u64;
            for (size, extent_kind, extent, offset) in &described.extents {
                sectors = sectors
                    .checked_add(*size)
                    .ok_or_else(|| refuse("its size is too large"))?;
                match extent_kind.as_str() {
                    "ZERO" => {}
                    "SPARSE" if sparse => {
                        let extent_path = take(&mut chain, extent)?;
                        let (capacity, own) = sparse_layer(&extent_path)
                            .map_err(|why| OvfError::Vmdk(extent.clone(), why))?;
                        if own.is_some() {
                            return Err(refuse(&format!(
                                "its part {extent} carries a descriptor of its own"
                            )));
                        }
                        if capacity < size.saturating_mul(512) {
                            return Err(refuse(&format!("its part {extent} is too small")));
                        }
                    }
                    "FLAT" | "VMFS" if flat => {
                        let extent_path = take(&mut chain, extent)?;
                        let length = extent_path.metadata().map(|m| m.len()).unwrap_or(0);
                        let end = offset
                            .checked_add(*size)
                            .and_then(|s| s.checked_mul(512))
                            .ok_or_else(|| refuse("its size is too large"))?;
                        if length < end {
                            return Err(refuse(&format!("its part {extent} is cut short")));
                        }
                    }
                    other => {
                        return Err(refuse(&format!(
                            "its part {extent} is of a kind ({other}) that can't be imported"
                        )));
                    }
                }
            }
            if chain.layers.is_empty() {
                chain.capacity_bytes = sectors
                    .checked_mul(512)
                    .ok_or_else(|| refuse("its size is too large"))?;
            }
            described
        };
        if chain.layers.is_empty() {
            chain.create_type = described
                .create_type
                .clone()
                .unwrap_or_else(|| "monolithicSparse".into());
        }
        chain.layers.push(layer.clone());
        if let Some(parent) = described.parent {
            if !crate::plain_name(&parent) {
                return Err(refuse(
                    "it is based on a disk outside the VM's folder; move that disk into the folder first",
                ));
            }
            next = Some(parent);
        }
    }
    if chain.capacity_bytes == 0 {
        return Err(OvfError::Vmdk(name.to_owned(), "its size is 0".into()));
    }
    Ok(chain)
}

/// A sparse file's capacity in bytes and its embedded descriptor's text, if any.
fn sparse_layer(path: &Path) -> Result<(u64, Option<String>), String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut header = [0u8; 512];
    file.read_exact(&mut header)
        .map_err(|_| "it is too short to be a disk".to_owned())?;
    let version = le_u32(&header, 4).unwrap_or(0);
    if !(1..=3).contains(&version) {
        return Err(format!("its VMDK version {version} is unknown"));
    }
    let capacity = le_u64(&header, 12)
        .unwrap_or(0)
        .checked_mul(512)
        .ok_or("its capacity is too large")?;
    let offset = le_u64(&header, 28).unwrap_or(0);
    let sectors = le_u64(&header, 36).unwrap_or(0);
    if offset == 0 || sectors == 0 {
        return Ok((capacity, None));
    }
    if sectors > MAX_DESCRIPTOR_SECTORS {
        return Err("its embedded descriptor is too large".into());
    }
    let start = offset
        .checked_mul(512)
        .ok_or("its descriptor offset is unreadable")?;
    file.seek(SeekFrom::Start(start))
        .map_err(|e| e.to_string())?;
    let mut bytes = vec![0u8; usize::try_from(sectors * 512).unwrap_or(0)];
    file.read_exact(&mut bytes)
        .map_err(|_| "its embedded descriptor is cut short".to_owned())?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let text = String::from_utf8_lossy(bytes.get(..end).unwrap_or_default()).into_owned();
    // An empty descriptor area (QEMU reserves one in every part it writes) is none.
    Ok((capacity, (!text.trim().is_empty()).then_some(text)))
}

/// A text descriptor's contents, when the file is one.
fn text_descriptor(path: &Path) -> Result<String, String> {
    let length = path.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
    if length > MAX_TEXT_DESCRIPTOR {
        return Err("it isn't a VMDK disk (neither a sparse file nor a descriptor)".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let text = String::from_utf8(bytes)
        .map_err(|_| "it isn't a VMDK disk (neither a sparse file nor a descriptor)")?;
    if !text.trim_start().starts_with("# Disk DescriptorFile") {
        return Err("it isn't a VMDK disk (neither a sparse file nor a descriptor)".into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    /// A sparse header of `capacity` sectors, with `descriptor` at sector 1.
    pub fn sparse(capacity: u64, descriptor: &str) -> Vec<u8> {
        let mut bytes = vec![0u8; 512];
        bytes[0..4].copy_from_slice(b"KDMV");
        bytes[4..8].copy_from_slice(&3u32.to_le_bytes());
        bytes[12..20].copy_from_slice(&capacity.to_le_bytes());
        if !descriptor.is_empty() {
            bytes[28..36].copy_from_slice(&1u64.to_le_bytes());
            bytes[36..44].copy_from_slice(&1u64.to_le_bytes());
            let mut sector = descriptor.as_bytes().to_vec();
            sector.resize(512, 0);
            bytes.extend(sector);
        }
        bytes
    }

    fn write(dir: &Path, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join("disk.vmdk");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    const STREAM: &str = "# Disk DescriptorFile\nversion=1\nCID=fffffffe\nparentCID=ffffffff\ncreateType=\"streamOptimized\"\n\n# Extent description\nRDONLY 41943040 SPARSE \"disk.vmdk\"\n";

    #[test]
    fn single_sparse_files_pass() {
        let dir = tempfile::tempdir().unwrap();
        let checked = check(&write(dir.path(), &sparse(41_943_040, STREAM))).unwrap();
        assert_eq!(checked.capacity_bytes, 20 << 30);
        assert_eq!(checked.create_type, "streamOptimized");
        let plain = check(&write(dir.path(), &sparse(2048, ""))).unwrap();
        assert_eq!(plain.create_type, "monolithicSparse");
    }

    #[test]
    fn descriptors_and_other_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let text = "# Disk DescriptorFile\ncreateType=\"monolithicFlat\"\nRW 2048 FLAT \"/etc/shadow\" 0\n";
        let err = check(&write(dir.path(), text.as_bytes())).unwrap_err();
        assert!(err.to_string().contains("too short"), "{err}");
        let mut padded = text.as_bytes().to_vec();
        padded.resize(1024, b' ');
        let err = check(&write(dir.path(), &padded)).unwrap_err();
        assert!(err.to_string().contains("isn't a sparse VMDK"), "{err}");
        // A sparse header without capacity is read through its descriptor: refused.
        let err = check(&write(dir.path(), &sparse(0, STREAM))).unwrap_err();
        assert!(err.to_string().contains("no capacity"), "{err}");
        let flat = STREAM.replace("streamOptimized", "monolithicFlat");
        assert!(check(&write(dir.path(), &sparse(8, &flat))).is_err());
        let two = format!("{STREAM}RW 8 SPARSE \"other.vmdk\"\n");
        let err = check(&write(dir.path(), &sparse(8, &two))).unwrap_err();
        assert!(err.to_string().contains("several files"), "{err}");
        let child = format!("{STREAM}parentFileNameHint=\"base.vmdk\"\n");
        assert!(check(&write(dir.path(), &sparse(8, &child))).is_err());
        assert!(check(&write(dir.path(), b"KDMV")).is_err());
        let mut odd = sparse(8, "");
        odd[4..8].copy_from_slice(&9u32.to_le_bytes());
        assert!(check(&write(dir.path(), &odd)).is_err());
        let mut huge = sparse(8, STREAM);
        huge[36..44].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(check(&write(dir.path(), &huge)).is_err());
        let link = dir.path().join("link.vmdk");
        std::os::unix::fs::symlink(dir.path().join("disk.vmdk"), &link).unwrap();
        assert!(check(&link).is_err());
    }

    fn descriptor_file(kind: &str, extents: &[&str], parent: Option<&str>) -> String {
        let mut text = format!(
            "# Disk DescriptorFile\nversion=1\nCID=4822e3d7\nparentCID=ffffffff\ncreateType=\"{kind}\"\n"
        );
        if let Some(parent) = parent {
            text.push_str(&format!("parentFileNameHint=\"{parent}\"\n"));
        }
        text.push_str("\n# Extent description\n");
        for extent in extents {
            text.push_str(extent);
            text.push('\n');
        }
        text.push_str("\n# The Disk Data Base\n#DDB\n\nddb.adapterType = \"lsilogic\"\n");
        text
    }

    fn put(dir: &Path, name: &str, bytes: &[u8]) {
        std::fs::write(dir.join(name), bytes).unwrap();
    }

    /// A split disk: a descriptor and two sparse parts of 2048 sectors.
    fn split(dir: &Path) {
        put(dir, "a-s001.vmdk", &sparse(2048, ""));
        put(dir, "a-s002.vmdk", &sparse(2048, ""));
        put(
            dir,
            "a.vmdk",
            descriptor_file(
                "twoGbMaxExtentSparse",
                &[
                    "RW 2048 SPARSE \"a-s001.vmdk\"",
                    "RW 1024 SPARSE \"a-s002.vmdk\"",
                ],
                None,
            )
            .as_bytes(),
        );
    }

    #[test]
    fn split_flat_and_based_disks_pass() {
        let dir = tempfile::tempdir().unwrap();
        split(dir.path());
        let chain = check_chain(dir.path(), "a.vmdk").unwrap();
        assert_eq!(chain.capacity_bytes, 3072 * 512);
        assert_eq!(chain.layers, ["a.vmdk"]);
        assert_eq!(chain.files, ["a.vmdk", "a-s001.vmdk", "a-s002.vmdk"]);
        assert_eq!(chain.create_type, "twoGbMaxExtentSparse");

        // A snapshot's delta on it, a sparse file with its own descriptor.
        let delta = "# Disk DescriptorFile\nversion=1\nCID=1\nparentCID=4822e3d7\ncreateType=\"monolithicSparse\"\nparentFileNameHint=\"a.vmdk\"\nRW 3072 SPARSE \"a-000001.vmdk\"\n";
        put(dir.path(), "a-000001.vmdk", &sparse(3072, delta));
        let chain = check_chain(dir.path(), "a-000001.vmdk").unwrap();
        assert_eq!(chain.layers, ["a-000001.vmdk", "a.vmdk"]);
        assert_eq!(chain.files.len(), 4);
        assert_eq!(chain.capacity_bytes, 3072 * 512);

        // A flat disk: a descriptor and the raw file, long enough.
        put(dir.path(), "f-flat.vmdk", &vec![0u8; 4096]);
        put(
            dir.path(),
            "f.vmdk",
            descriptor_file("monolithicFlat", &["RW 8 FLAT \"f-flat.vmdk\" 0"], None).as_bytes(),
        );
        assert_eq!(
            check_chain(dir.path(), "f.vmdk").unwrap().capacity_bytes,
            4096
        );
        // And a single sparse file.
        put(dir.path(), "m.vmdk", &sparse(4096, ""));
        let chain = check_chain(dir.path(), "m.vmdk").unwrap();
        assert_eq!(chain.files, ["m.vmdk"]);
        assert_eq!(chain.create_type, "monolithicSparse");
    }

    #[test]
    fn files_outside_the_folder_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        split(d);
        let refused = |name: &str, text: String| {
            put(d, name, text.as_bytes());
            check_chain(d, name).unwrap_err().to_string()
        };
        for extent in [
            "RW 8 FLAT \"/etc/shadow\" 0",
            "RW 8 FLAT \"../x-flat.vmdk\" 0",
            "RW 8 SPARSE \"sub/a-s001.vmdk\"",
        ] {
            let kind = if extent.contains("SPARSE") {
                "twoGbMaxExtentSparse"
            } else {
                "monolithicFlat"
            };
            let err = refused("bad.vmdk", descriptor_file(kind, &[extent], None));
            assert!(err.contains("isn't a file in the VM's folder"), "{err}");
        }
        let err = refused(
            "child.vmdk",
            descriptor_file(
                "twoGbMaxExtentSparse",
                &["RW 2048 SPARSE \"a-s001.vmdk\""],
                Some("/other/base.vmdk"),
            ),
        );
        assert!(err.contains("outside the VM's folder"), "{err}");
        // A file read twice, or a disk based on itself.
        let err = refused(
            "twice.vmdk",
            descriptor_file(
                "twoGbMaxExtentSparse",
                &[
                    "RW 2048 SPARSE \"a-s001.vmdk\"",
                    "RW 2048 SPARSE \"a-s001.vmdk\"",
                ],
                None,
            ),
        );
        assert!(err.contains("twice"), "{err}");
        let err = refused(
            "loop.vmdk",
            descriptor_file(
                "monolithicFlat",
                &["RW 8 FLAT \"f.raw\" 0"],
                Some("loop.vmdk"),
            ),
        );
        assert!(err.contains("missing") || err.contains("twice"), "{err}");
        put(d, "f.raw", &[0u8; 4096]);
        let err = refused(
            "loop.vmdk",
            descriptor_file(
                "monolithicFlat",
                &["RW 8 FLAT \"f.raw\" 0"],
                Some("loop.vmdk"),
            ),
        );
        assert!(err.contains("twice"), "{err}");
        // A link, even to a file in the folder.
        std::os::unix::fs::symlink(d.join("a-s001.vmdk"), d.join("l.vmdk")).unwrap();
        assert!(check_chain(d, "l.vmdk").is_err());
        let err = refused(
            "via-link.vmdk",
            descriptor_file("twoGbMaxExtentSparse", &["RW 2048 SPARSE \"l.vmdk\""], None),
        );
        assert!(err.contains("regular"), "{err}");
    }

    #[test]
    fn damaged_and_unknown_disks_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        split(d);
        let refuses = |name: &str, bytes: &[u8]| {
            put(d, name, bytes);
            check_chain(d, name).unwrap_err().to_string()
        };
        assert!(refuses("cow.vmdk", b"COWD and more bytes").contains("server"));
        assert!(refuses("text.vmdk", b"hello").contains("isn't a VMDK"));
        assert!(refuses("big.vmdk", &vec![b'#'; 70_000]).contains("isn't a VMDK"));
        let kinds = descriptor_file("vmfsSparse", &["RW 8 VMFSSPARSE \"a-s001.vmdk\""], None);
        assert!(refuses("k.vmdk", kinds.as_bytes()).contains("kind"));
        let short = descriptor_file("monolithicFlat", &["RW 64 FLAT \"short.raw\" 0"], None);
        put(d, "short.raw", &[0u8; 512]);
        assert!(refuses("s.vmdk", short.as_bytes()).contains("cut short"));
        let small = descriptor_file(
            "twoGbMaxExtentSparse",
            &["RW 99999 SPARSE \"a-s001.vmdk\""],
            None,
        );
        assert!(refuses("small.vmdk", small.as_bytes()).contains("too small"));
        let none = descriptor_file("twoGbMaxExtentSparse", &[], None);
        assert!(refuses("none.vmdk", none.as_bytes()).contains("names no file"));
        let blocked = descriptor_file("monolithicFlat", &["NOACCESS 8 FLAT \"f.raw\" 0"], None);
        assert!(refuses("na.vmdk", blocked.as_bytes()).contains("NOACCESS"));
        // A part with an empty descriptor area, as QEMU writes them, passes.
        let mut reserved = sparse(2048, "");
        reserved[28..36].copy_from_slice(&1u64.to_le_bytes());
        reserved[36..44].copy_from_slice(&20u64.to_le_bytes());
        reserved.resize(512 * 21, 0);
        put(d, "q-s001.vmdk", &reserved);
        let q = descriptor_file(
            "twoGbMaxExtentSparse",
            &["RW 2048 SPARSE \"q-s001.vmdk\""],
            None,
        );
        put(d, "q.vmdk", q.as_bytes());
        assert_eq!(check_chain(d, "q.vmdk").unwrap().capacity_bytes, 2048 * 512);
        // A part that carries its own descriptor naming more files.
        put(d, "nested-s001.vmdk", &sparse(8, STREAM));
        let nested = descriptor_file(
            "twoGbMaxExtentSparse",
            &["RW 8 SPARSE \"nested-s001.vmdk\""],
            None,
        );
        assert!(refuses("nested.vmdk", nested.as_bytes()).contains("descriptor of its own"));
        // A sparse file whose own descriptor names another file.
        let other = "createType=\"monolithicSparse\"\nRW 8 SPARSE \"/etc/passwd\"\n";
        assert!(refuses("o.vmdk", &sparse(8, other)).contains("names other files"));
        assert!(
            check_chain(d, "missing.vmdk")
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
        assert!(check_chain(d, "../a.vmdk").is_err());
    }

    #[test]
    fn long_chains_stop() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        put(d, "base.vmdk", &sparse(8, ""));
        let mut parent = "base.vmdk".to_owned();
        for n in 0..=MAX_LAYERS {
            let name = format!("d{n}.vmdk");
            let text = format!(
                "createType=\"monolithicSparse\"\nparentFileNameHint=\"{parent}\"\nRW 8 SPARSE \"{name}\"\n"
            );
            put(d, &name, &sparse(8, &text));
            parent = name;
        }
        assert!(
            check_chain(d, &parent)
                .unwrap_err()
                .to_string()
                .contains("more than")
        );
    }

    use proptest::strategy::Strategy as _;

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(800))]

        // M9.6: a sparse header with any fields changed, and any descriptor text.
        #[test]
        fn any_sparse_header_is_checked_or_refused(
            changes in proptest::collection::vec((0_usize..80, proptest::prelude::any::<u8>()), 0..12),
            descriptor in proptest::prop_oneof![
                proptest::strategy::Just(STREAM.to_owned()),
                "\\PC{0,200}",
                "[ -~\n]{0,200}".prop_map(|extra| format!("{STREAM}{extra}")),
            ],
            capacity in proptest::prelude::any::<u64>(),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let mut bytes = sparse(capacity, &descriptor);
            for (at, value) in changes {
                bytes[at] = value;
            }
            if let Ok(found) = check(&write(dir.path(), &bytes)) {
                proptest::prop_assert!(found.capacity_bytes > 0);
            }
        }

        // M9.6: any descriptor text a VM folder's disk could hold.
        #[test]
        fn any_text_descriptor_is_checked_or_refused(
            extra in "[ -~\n]{0,300}",
            kind in proptest::prop_oneof![
                proptest::strategy::Just("twoGbMaxExtentSparse"),
                proptest::strategy::Just("monolithicFlat"),
                proptest::strategy::Just("vmfs"),
            ],
        ) {
            let dir = tempfile::tempdir().unwrap();
            split(dir.path());
            put(dir.path(), "raw.vmdk", &[0u8; 2048]);
            let text = format!("# Disk DescriptorFile\ncreateType=\"{kind}\"\n{extra}");
            put(dir.path(), "t.vmdk", text.as_bytes());
            if let Ok(chain) = check_chain(dir.path(), "t.vmdk") {
                proptest::prop_assert!(chain.capacity_bytes > 0);
                for file in &chain.files {
                    proptest::prop_assert!(crate::plain_name(file));
                }
            }
        }
    }
}
