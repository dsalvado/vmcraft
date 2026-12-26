//! Reading just enough of a qcow2 header to know which other files QEMU would open.
//!
//! A qcow2 image can name a backing file and an external data file. QEMU opens both
//! when it opens the image, so a hostile bundle could point them at any file on the
//! host (`/etc/shadow`, another user's disks) and have the guest read it. vmcraft
//! therefore reads the header itself before QEMU ever sees the image: it refuses
//! external data files, and accepts a backing file only as a plain relative path that
//! stays inside the bundle. Everything here treats the bytes as hostile.
//!
//! Format reference: QEMU's `docs/interop/qcow2.txt`. All numbers are big-endian.

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// `QFI\xfb`
const MAGIC: [u8; 4] = [0x51, 0x46, 0x49, 0xfb];
/// Bytes read from the start of the image. The header, its extensions and the backing
/// file name sit in the first cluster, and QEMU's smallest cluster is 512 bytes; this
/// covers every layout `qemu-img` writes.
const HEADER_READ: u64 = 64 * 1024;
/// QEMU refuses backing file names longer than this.
const MAX_BACKING_NAME: usize = 1023;
/// Incompatible feature bit 2: the image's data lives in an external file.
const EXTERNAL_DATA_BIT: u64 = 1 << 2;
/// Header extension: the name of the external data file.
const EXT_DATA_FILE: u32 = 0x4441_5441;
const EXT_END: u32 = 0;
const MAX_EXTENSIONS: usize = 64;

/// What the header says about other files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub version: u32,
    /// The disk's size as the guest sees it, in bytes.
    pub size: u64,
    /// The backing file name exactly as stored, if there is one.
    pub backing_file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Qcow2Error {
    #[error("not a qcow2 image")]
    NotQcow2,
    #[error("qcow2 version {0} is not supported (only 2 and 3)")]
    Version(u32),
    #[error("the qcow2 header is damaged: {0}")]
    Damaged(&'static str),
    #[error("the image keeps its data in an external file, which bundles don't allow")]
    ExternalData,
    #[error("could not read the image: {0}")]
    Read(String),
}

/// Reads the header of the image at `path`.
pub fn read_header(path: &Path) -> Result<Header, Qcow2Error> {
    let file = File::open(path).map_err(|e| Qcow2Error::Read(e.to_string()))?;
    let mut bytes = Vec::new();
    file.take(HEADER_READ)
        .read_to_end(&mut bytes)
        .map_err(|e| Qcow2Error::Read(e.to_string()))?;
    parse_header(&bytes)
}

/// Reads a header from the first bytes of an image.
pub fn parse_header(bytes: &[u8]) -> Result<Header, Qcow2Error> {
    if bytes.get(0..4) != Some(&MAGIC[..]) {
        return Err(Qcow2Error::NotQcow2);
    }
    let version = be_u32(bytes, 4).ok_or(Qcow2Error::Damaged("too short"))?;
    if version != 2 && version != 3 {
        return Err(Qcow2Error::Version(version));
    }
    let backing_offset = be_u64(bytes, 8).ok_or(Qcow2Error::Damaged("too short"))?;
    let backing_size = be_u32(bytes, 16).ok_or(Qcow2Error::Damaged("too short"))?;
    let size = be_u64(bytes, 24).ok_or(Qcow2Error::Damaged("too short"))?;

    // Version 2 headers are 72 bytes with no feature fields and no extensions list
    // length; version 3 adds both.
    let header_length = if version == 3 {
        let incompatible = be_u64(bytes, 72).ok_or(Qcow2Error::Damaged("too short"))?;
        if incompatible & EXTERNAL_DATA_BIT != 0 {
            return Err(Qcow2Error::ExternalData);
        }
        let length = be_u32(bytes, 100).ok_or(Qcow2Error::Damaged("too short"))?;
        if length < 104 {
            return Err(Qcow2Error::Damaged("header length below 104"));
        }
        length
    } else {
        72
    };
    check_extensions(bytes, usize_from(header_length)?)?;

    let backing_file = if backing_offset == 0 {
        None
    } else {
        let size = usize_from(backing_size)?;
        if size == 0 || size > MAX_BACKING_NAME {
            return Err(Qcow2Error::Damaged("backing file name length"));
        }
        let start = usize::try_from(backing_offset)
            .map_err(|_| Qcow2Error::Damaged("backing file offset"))?;
        let end = start
            .checked_add(size)
            .ok_or(Qcow2Error::Damaged("backing file offset"))?;
        let name = bytes
            .get(start..end)
            .ok_or(Qcow2Error::Damaged("backing file name outside the header"))?;
        let name = std::str::from_utf8(name)
            .map_err(|_| Qcow2Error::Damaged("backing file name is not UTF-8"))?;
        Some(name.to_owned())
    };
    Ok(Header {
        version,
        size,
        backing_file,
    })
}

/// Walks the header extensions, refusing an external data file.
fn check_extensions(bytes: &[u8], mut offset: usize) -> Result<(), Qcow2Error> {
    for _ in 0..MAX_EXTENSIONS {
        let kind =
            be_u32(bytes, offset).ok_or(Qcow2Error::Damaged("extension outside the header"))?;
        if kind == EXT_END {
            return Ok(());
        }
        if kind == EXT_DATA_FILE {
            return Err(Qcow2Error::ExternalData);
        }
        let length = usize_from(
            be_u32(bytes, offset + 4).ok_or(Qcow2Error::Damaged("extension outside the header"))?,
        )?;
        // Data is padded to a multiple of 8 bytes.
        let padded = length
            .checked_add(7)
            .map(|l| l & !7)
            .ok_or(Qcow2Error::Damaged("extension length"))?;
        offset = offset
            .checked_add(8)
            .and_then(|o| o.checked_add(padded))
            .filter(|&o| o <= bytes.len())
            .ok_or(Qcow2Error::Damaged("extension outside the header"))?;
    }
    Err(Qcow2Error::Damaged("too many header extensions"))
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    Some(u32::from_be_bytes(bytes.get(at..end)?.try_into().ok()?))
}

fn be_u64(bytes: &[u8], at: usize) -> Option<u64> {
    let end = at.checked_add(8)?;
    Some(u64::from_be_bytes(bytes.get(at..end)?.try_into().ok()?))
}

fn usize_from(n: u32) -> Result<usize, Qcow2Error> {
    usize::try_from(n).map_err(|_| Qcow2Error::Damaged("number too large"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN_V3: &[u8] = include_bytes!("../tests/data/plain-v3.qcow2");
    const PLAIN_V2: &[u8] = include_bytes!("../tests/data/plain-v2.qcow2");
    const BACKING_RELATIVE: &[u8] = include_bytes!("../tests/data/backing-relative.qcow2");
    const BACKING_ABSOLUTE: &[u8] = include_bytes!("../tests/data/backing-absolute.qcow2");
    const EXTERNAL_DATA: &[u8] = include_bytes!("../tests/data/external-data.qcow2");
    const RAW: &[u8] = include_bytes!("../tests/data/raw.img");

    #[test]
    fn reads_images_made_by_qemu_img() {
        assert_eq!(
            parse_header(PLAIN_V3),
            Ok(Header {
                version: 3,
                size: 1 << 20,
                backing_file: None
            })
        );
        assert_eq!(parse_header(PLAIN_V2).unwrap().version, 2);
        assert_eq!(
            parse_header(BACKING_RELATIVE)
                .unwrap()
                .backing_file
                .as_deref(),
            Some("base.qcow2")
        );
        assert_eq!(
            parse_header(BACKING_ABSOLUTE)
                .unwrap()
                .backing_file
                .as_deref(),
            Some("/etc/hostname")
        );
    }

    #[test]
    fn refuses_external_data_files() {
        assert_eq!(parse_header(EXTERNAL_DATA), Err(Qcow2Error::ExternalData));
    }

    #[test]
    fn refuses_other_formats() {
        assert_eq!(parse_header(RAW), Err(Qcow2Error::NotQcow2));
        assert_eq!(parse_header(b""), Err(Qcow2Error::NotQcow2));
        let mut v4 = PLAIN_V3.to_vec();
        v4[7] = 4;
        assert_eq!(parse_header(&v4), Err(Qcow2Error::Version(4)));
    }

    #[test]
    fn every_truncation_fails_cleanly() {
        for image in [PLAIN_V3, PLAIN_V2, BACKING_RELATIVE] {
            for len in 0..512 {
                let _ = parse_header(&image[..len]);
            }
        }
        assert!(matches!(
            parse_header(&BACKING_RELATIVE[..140]),
            Err(Qcow2Error::Damaged(_))
        ));
    }

    #[test]
    fn hostile_numbers_fail_cleanly() {
        // Backing offset pointing far away, huge name length, extensions running off the
        // end, the external-data feature bit.
        let mut far = BACKING_RELATIVE.to_vec();
        far[8..16].copy_from_slice(&u64::MAX.to_be_bytes());
        assert!(matches!(parse_header(&far), Err(Qcow2Error::Damaged(_))));

        let mut long = BACKING_RELATIVE.to_vec();
        long[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(matches!(parse_header(&long), Err(Qcow2Error::Damaged(_))));

        let mut short_header = PLAIN_V3.to_vec();
        short_header[100..104].copy_from_slice(&50_u32.to_be_bytes());
        assert!(matches!(
            parse_header(&short_header),
            Err(Qcow2Error::Damaged(_))
        ));

        let mut runaway = PLAIN_V3.to_vec();
        runaway[100..104].copy_from_slice(&(u32::MAX - 3).to_be_bytes());
        assert!(matches!(
            parse_header(&runaway),
            Err(Qcow2Error::Damaged(_))
        ));

        let mut flagged = PLAIN_V3.to_vec();
        flagged[79] |= 1 << 2;
        assert_eq!(parse_header(&flagged), Err(Qcow2Error::ExternalData));
    }

    #[test]
    fn random_bytes_after_the_magic_never_panic() {
        // A small deterministic generator, so the test needs no extra crates.
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..2000 {
            let mut bytes = MAGIC.to_vec();
            bytes.extend_from_slice(&[0, 0, 0, 3]);
            for _ in 0..200 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                bytes.push(state.to_le_bytes()[0]);
            }
            let _ = parse_header(&bytes);
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(2000))]

        // M9.6: a real header with fields changed, cut short, or followed by anything.
        #[test]
        fn changed_headers_are_read_or_refused(
            changes in proptest::collection::vec((0_usize..112, proptest::prelude::any::<u8>()), 1..8),
            cut in proptest::prelude::any::<proptest::sample::Index>(),
        ) {
            let mut bytes = PLAIN_V3.to_vec();
            for (at, value) in changes {
                if let Some(byte) = bytes.get_mut(at) {
                    *byte = value;
                }
            }
            let _ = parse_header(&bytes);
            let _ = parse_header(&bytes[..cut.index(bytes.len())]);
        }
    }
}
