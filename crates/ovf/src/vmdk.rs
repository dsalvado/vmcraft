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
    }
}
