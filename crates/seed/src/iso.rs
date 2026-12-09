//! A minimal ISO 9660 image: one volume, a root folder and a few small files, which is
//! all a NoCloud seed needs. No Rock Ridge or Joliet: Linux shows plain ISO 9660 names
//! in lowercase without the `;1` version, so `USER-DATA;1` reads as `user-data`.
//!
//! Layout, in 2048-byte sectors: 0 to 15 empty, 16 the primary volume descriptor, 17 the
//! set terminator, 18 and 19 the path table (little- and big-endian), 20 the root
//! folder, then each file from a sector of its own.

use crate::SeedError;

const SECTOR: usize = 2048;
const DESCRIPTOR: usize = 16;
const PATH_TABLE_L: u32 = 18;
const PATH_TABLE_M: u32 = 19;
const ROOT: u32 = 20;
const FIRST_FILE: u32 = 21;
/// The root folder is one sector: room for well over the few files a seed has.
const MAX_FILES: usize = 16;
/// The largest file: seeds are a few kilobytes.
const MAX_FILE: usize = 1 << 20;

fn both16(value: u16) -> [u8; 4] {
    let (le, be) = (value.to_le_bytes(), value.to_be_bytes());
    [le[0], le[1], be[0], be[1]]
}

fn both32(value: u32) -> [u8; 8] {
    let (le, be) = (value.to_le_bytes(), value.to_be_bytes());
    [le[0], le[1], le[2], le[3], be[0], be[1], be[2], be[3]]
}

/// Writes `bytes` into `buffer` at `at`; the layout is fixed, so it always fits.
fn put(buffer: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(slot) = buffer.get_mut(at..at.saturating_add(bytes.len())) {
        slot.copy_from_slice(bytes);
    }
}

/// `text` in the `width` bytes at `at`, padded with spaces.
fn field(buffer: &mut [u8], at: usize, width: usize, text: &[u8]) {
    let padded: Vec<u8> = (0..width)
        .map(|index| text.get(index).copied().unwrap_or(b' '))
        .collect();
    put(buffer, at, &padded);
}

/// A directory record for `name` at sector `extent`, `size` bytes long.
fn record(extent: u32, size: u32, folder: bool, name: &[u8]) -> Vec<u8> {
    let mut out = vec![0_u8; 33];
    put(&mut out, 2, &both32(extent));
    put(&mut out, 10, &both32(size));
    // 18..25: the recording date, all zeros ("not specified").
    put(&mut out, 25, &[if folder { 2 } else { 0 }]);
    put(&mut out, 28, &both16(1));
    put(&mut out, 32, &[u8::try_from(name.len()).unwrap_or(0)]);
    out.extend_from_slice(name);
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let length = u8::try_from(out.len()).unwrap_or(0);
    put(&mut out, 0, &[length]);
    out
}

/// Whether `name` is a file name this writer accepts: 1 to 30 characters of uppercase
/// letters, digits, `_`, `-` and at most one `.`.
fn valid_name(name: &str) -> bool {
    (1..=30).contains(&name.len())
        && name.bytes().filter(|b| *b == b'.').count() <= 1
        && name.bytes().all(|b| {
            b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
}

/// An image labelled `label` (at most 32 characters) holding `files`, each a name (see
/// [`valid_name`]) and its contents.
pub fn image(label: &str, files: &[(&str, &[u8])]) -> Result<Vec<u8>, SeedError> {
    if label.is_empty() || label.len() > 32 || !label.is_ascii() {
        return Err(SeedError::Invalid("the volume label"));
    }
    if files.len() > MAX_FILES {
        return Err(SeedError::Invalid("too many files"));
    }
    let mut sorted: Vec<&(&str, &[u8])> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    for pair in sorted.windows(2) {
        if let [a, b] = pair
            && a.0 == b.0
        {
            return Err(SeedError::Invalid("a file name is used twice"));
        }
    }

    // Where each file goes.
    let mut next = FIRST_FILE;
    let mut placed = Vec::new();
    for (name, data) in sorted {
        if !valid_name(name) {
            return Err(SeedError::Invalid("a file name"));
        }
        if data.len() > MAX_FILE {
            return Err(SeedError::Invalid("a file is too large"));
        }
        let size = u32::try_from(data.len()).map_err(|_| SeedError::Invalid("a file size"))?;
        let sectors = u32::try_from(data.len().div_ceil(SECTOR).max(1))
            .map_err(|_| SeedError::Invalid("a file size"))?;
        placed.push((*name, *data, next, size));
        next = next.saturating_add(sectors);
    }
    let total = next;
    let length = usize::try_from(total).unwrap_or(0).saturating_mul(SECTOR);
    let mut out = vec![0_u8; length];
    let mut write = |sector: u32, bytes: &[u8]| -> Result<(), SeedError> {
        let start = usize::try_from(sector)
            .unwrap_or(usize::MAX)
            .saturating_mul(SECTOR);
        out.get_mut(start..start.saturating_add(bytes.len()))
            .ok_or(SeedError::Invalid("the image layout"))?
            .copy_from_slice(bytes);
        Ok(())
    };

    let root_size = u32::try_from(SECTOR).unwrap_or(0);
    let root_record = record(ROOT, root_size, true, &[0]);

    // The primary volume descriptor.
    let mut pvd = vec![0_u8; SECTOR];
    put(&mut pvd, 0, &[1]);
    put(&mut pvd, 1, b"CD001");
    put(&mut pvd, 6, &[1]);
    field(&mut pvd, 8, 32, b"LINUX");
    field(&mut pvd, 40, 32, label.as_bytes());
    put(&mut pvd, 80, &both32(total));
    put(&mut pvd, 120, &both16(1));
    put(&mut pvd, 124, &both16(1));
    put(&mut pvd, 128, &both16(2048));
    // The path table: the root folder alone, 10 bytes.
    put(&mut pvd, 132, &both32(10));
    put(&mut pvd, 140, &PATH_TABLE_L.to_le_bytes());
    put(&mut pvd, 148, &PATH_TABLE_M.to_be_bytes());
    put(&mut pvd, 156, &root_record);
    field(&mut pvd, 190, 813 - 190, b"");
    for start in [813, 830, 847, 864] {
        // "Not specified": sixteen zero digits, then a zero offset.
        field(&mut pvd, start, 16, b"0000000000000000");
    }
    put(&mut pvd, 881, &[1]);
    write(u32::try_from(DESCRIPTOR).unwrap_or(16), &pvd)?;

    let mut terminator = vec![255_u8];
    terminator.extend_from_slice(b"CD001");
    terminator.push(1);
    write(17, &terminator)?;

    let path_table = |extent: [u8; 4], parent: [u8; 2]| {
        let mut entry = vec![1_u8, 0];
        entry.extend_from_slice(&extent);
        entry.extend_from_slice(&parent);
        entry.extend_from_slice(&[0, 0]);
        entry
    };
    write(
        PATH_TABLE_L,
        &path_table(ROOT.to_le_bytes(), 1_u16.to_le_bytes()),
    )?;
    write(
        PATH_TABLE_M,
        &path_table(ROOT.to_be_bytes(), 1_u16.to_be_bytes()),
    )?;

    let mut root = root_record.clone();
    root.extend_from_slice(&record(ROOT, root_size, true, &[1]));
    for (name, data, extent, size) in &placed {
        root.extend_from_slice(&record(
            *extent,
            *size,
            false,
            format!("{name};1").as_bytes(),
        ));
        write(*extent, data)?;
    }
    if root.len() > SECTOR {
        return Err(SeedError::Invalid("too many files"));
    }
    write(ROOT, &root)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn the_layout_is_as_documented() {
        let iso = image("cidata", &[("USER-DATA", b"hello"), ("META-DATA", b"x")]).unwrap();
        assert_eq!(iso.len(), 23 * SECTOR);
        assert_eq!(&iso[16 * SECTOR + 1..16 * SECTOR + 6], b"CD001");
        assert_eq!(&iso[16 * SECTOR + 40..16 * SECTOR + 46], b"cidata");
        assert_eq!(iso[17 * SECTOR], 255);
        // META-DATA sorts first, so USER-DATA is the second file.
        assert_eq!(&iso[22 * SECTOR..22 * SECTOR + 5], b"hello");
        assert_eq!(iso[21 * SECTOR], b'x');
    }

    #[test]
    fn bad_names_and_labels_are_refused() {
        for name in ["user-data", "A/B", "", "A.B.C", &"A".repeat(31)] {
            assert!(image("cidata", &[(name, b"")]).is_err(), "{name}");
        }
        assert!(image("", &[]).is_err());
        assert!(image("cidata", &[("A", b""), ("A", b"")]).is_err());
        let many: Vec<(String, Vec<u8>)> = (0..17).map(|n| (format!("F{n}"), vec![])).collect();
        let many: Vec<(&str, &[u8])> = many
            .iter()
            .map(|(n, d)| (n.as_str(), d.as_slice()))
            .collect();
        assert!(image("cidata", &many).is_err());
    }

    /// `isoinfo` and `blkid`, when installed, read the image as a real ISO 9660 volume.
    #[test]
    fn real_tools_read_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("seed.iso");
        let iso = image(
            "cidata",
            &[
                ("USER-DATA", b"#cloud-config\n"),
                ("META-DATA", b"instance-id: x\n"),
            ],
        )
        .unwrap();
        std::fs::write(&path, iso).unwrap();
        if let Ok(output) = std::process::Command::new("isoinfo")
            .arg("-l")
            .arg("-i")
            .arg(&path)
            .output()
        {
            let listing = String::from_utf8_lossy(&output.stdout);
            assert!(listing.contains("USER-DATA;1"), "{listing}");
            assert!(listing.contains("META-DATA;1"), "{listing}");
            let file = std::process::Command::new("isoinfo")
                .args(["-x", "/USER-DATA;1", "-i"])
                .arg(&path)
                .output()
                .unwrap();
            assert_eq!(file.stdout, b"#cloud-config\n");
        }
        for blkid in ["/usr/sbin/blkid", "/sbin/blkid"] {
            if let Ok(output) = std::process::Command::new(blkid)
                .arg("-p")
                .arg(&path)
                .output()
            {
                let text = String::from_utf8_lossy(&output.stdout);
                assert!(text.contains("LABEL=\"cidata\""), "{text}");
                assert!(text.contains("TYPE=\"iso9660\""), "{text}");
                break;
            }
        }
    }
}
