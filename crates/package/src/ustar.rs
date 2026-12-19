//! The ustar header block (POSIX.1-1988), the only tar form a package uses.
//!
//! Only regular files are written or read. A size too big for the field's 11 octal digits
//! (8 GiB and up) is written in base-256, as GNU tar and bsdtar do and read. Everything
//! else a tar can hold (links, devices, folders, pax and GNU long-name records) is
//! refused when read.

/// The size of a tar block.
pub const BLOCK: usize = 512;

/// The largest size the octal field holds: eleven digits.
const OCTAL_LIMIT: u64 = 1 << 33;

/// A regular file's header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UstarError {
    #[error("the name {0:?} doesn't fit in a ustar header")]
    NameTooLong(String),
    #[error("a header's checksum is wrong")]
    BadChecksum,
    #[error("a header isn't a ustar header")]
    NotUstar,
    #[error("an entry is not a regular file (type {0:?})")]
    NotAFile(char),
    #[error("an entry's name is unreadable")]
    BadName,
    #[error("an entry's size is unreadable")]
    BadSize,
}

/// The header block for a regular file `name` of `size` bytes.
pub fn encode(name: &str, size: u64) -> Result<[u8; BLOCK], UstarError> {
    let (prefix, short) = split_name(name).ok_or_else(|| UstarError::NameTooLong(name.into()))?;
    let mut block = Vec::with_capacity(BLOCK);
    put(&mut block, short.as_bytes(), 100);
    put(&mut block, b"0000644\0", 8);
    put(&mut block, b"0000000\0", 8);
    put(&mut block, b"0000000\0", 8);
    if size < OCTAL_LIMIT {
        put(&mut block, format!("{size:011o}\0").as_bytes(), 12);
    } else {
        let mut field = [0u8; 12];
        let mut rest = size;
        for byte in field.iter_mut().rev() {
            *byte = (rest & 0xff) as u8;
            rest >>= 8;
        }
        if let Some(first) = field.first_mut() {
            *first = 0x80;
        }
        put(&mut block, &field, 12);
    }
    put(&mut block, b"00000000000\0", 12);
    put(&mut block, b"        ", 8);
    put(&mut block, b"0", 1);
    put(&mut block, b"", 100);
    put(&mut block, b"ustar\0", 6);
    put(&mut block, b"00", 2);
    put(&mut block, b"", 32);
    put(&mut block, b"", 32);
    put(&mut block, b"0000000\0", 8);
    put(&mut block, b"0000000\0", 8);
    put(&mut block, prefix.as_bytes(), 155);
    put(&mut block, b"", 12);
    let sum: u32 = block.iter().map(|&b| u32::from(b)).sum();
    if let Some(field) = block.get_mut(148..156) {
        field.copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    }
    block
        .try_into()
        .map_err(|_| UstarError::NameTooLong(name.into()))
}

/// Reads a header block: `None` for an all-zero block (the end of the archive), else the
/// regular file it describes. Anything else is refused.
pub fn decode(block: &[u8; BLOCK]) -> Result<Option<Entry>, UstarError> {
    decode_as(block, false)
}

/// As [`decode`], also taking GNU tar's header (magic `ustar  `), which other programs
/// write OVA files with (M7.5). Its name is only the 100-byte field: GNU's header has no
/// prefix field, and its long-name records are refused as any other non-file entry.
pub fn decode_any(block: &[u8; BLOCK]) -> Result<Option<Entry>, UstarError> {
    decode_as(block, true)
}

fn decode_as(block: &[u8; BLOCK], gnu_too: bool) -> Result<Option<Entry>, UstarError> {
    if block.iter().all(|&b| b == 0) {
        return Ok(None);
    }
    let stored = block
        .get(148..156)
        .and_then(octal)
        .ok_or(UstarError::BadChecksum)?;
    let sum: u64 = block
        .iter()
        .enumerate()
        .map(|(at, &b)| {
            if (148..156).contains(&at) {
                32
            } else {
                u64::from(b)
            }
        })
        .sum();
    if stored != sum {
        return Err(UstarError::BadChecksum);
    }
    let posix =
        block.get(257..263) == Some(b"ustar\0".as_slice()) && block.get(263..265) == Some(b"00");
    let gnu = gnu_too && block.get(257..265) == Some(b"ustar  \0".as_slice());
    if !posix && !gnu {
        return Err(UstarError::NotUstar);
    }
    match block.get(156).copied().unwrap_or(0) {
        b'0' | 0 => {}
        other => return Err(UstarError::NotAFile(char::from(other))),
    }
    let short = text(block.get(0..100).unwrap_or_default())?;
    let prefix = if posix {
        text(block.get(345..500).unwrap_or_default())?
    } else {
        ""
    };
    if short.is_empty() {
        return Err(UstarError::BadName);
    }
    let name = if prefix.is_empty() {
        short.to_owned()
    } else {
        format!("{prefix}/{short}")
    };
    let size = size(block.get(124..136).unwrap_or_default()).ok_or(UstarError::BadSize)?;
    Ok(Some(Entry { name, size }))
}

/// Zero bytes after `size` bytes of data, to the end of its last block.
pub fn padding(size: u64) -> u64 {
    let block = BLOCK as u64;
    (block - size % block) % block
}

/// Splits a name into the header's prefix (up to 155 bytes) and name (up to 100 bytes),
/// at a `/`.
fn split_name(name: &str) -> Option<(&str, &str)> {
    if name.is_empty() || name.contains('\0') {
        return None;
    }
    if name.len() <= 100 {
        return Some(("", name));
    }
    name.match_indices('/')
        .map(|(at, _)| (name.get(..at), name.get(at + 1..)))
        .filter_map(|(prefix, short)| Some((prefix?, short?)))
        .find(|(prefix, short)| prefix.len() <= 155 && !short.is_empty() && short.len() <= 100)
}

/// Appends `bytes` as a field of `width`, padded with zeros.
fn put(block: &mut Vec<u8>, bytes: &[u8], width: usize) {
    let start = block.len();
    block.extend(bytes.iter().take(width));
    block.resize(start + width, 0);
}

/// A NUL-terminated (or full-width) UTF-8 field.
fn text(field: &[u8]) -> Result<&str, UstarError> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    std::str::from_utf8(field.get(..end).unwrap_or_default()).map_err(|_| UstarError::BadName)
}

/// An octal number field: optional leading spaces, at least one digit, then only NULs
/// and spaces.
fn octal(field: &[u8]) -> Option<u64> {
    let mut value: u64 = 0;
    let mut digits = 0;
    let mut bytes = field.iter().copied().skip_while(|&b| b == b' ').peekable();
    while let Some(b) = bytes.next_if(u8::is_ascii_digit) {
        if b > b'7' {
            return None;
        }
        value = value.checked_mul(8)?.checked_add(u64::from(b - b'0'))?;
        digits += 1;
    }
    (digits > 0 && bytes.all(|b| b == 0 || b == b' ')).then_some(value)
}

/// The size field: octal, or base-256 (first byte 0x80, a positive number that fits in a
/// `u64`).
fn size(field: &[u8]) -> Option<u64> {
    match field.split_first() {
        Some((&0x80, rest)) => {
            let (high, low) = rest.split_at_checked(rest.len().checked_sub(8)?)?;
            if high.iter().any(|&b| b != 0) {
                return None;
            }
            Some(
                low.iter()
                    .fold(0u64, |value, &b| (value << 8) | u64::from(b)),
            )
        }
        Some((first, _)) if first & 0x80 != 0 => None,
        _ => octal(field),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;

    #[test]
    fn headers_read_back() {
        for (name, size) in [
            ("header.json", 0),
            ("vm/disks/disk0.qcow2", 12345),
            ("vm/a/b/c/d.qcow2", OCTAL_LIMIT - 1),
            ("vm/disks/big.raw", OCTAL_LIMIT),
            ("vm/disks/huge.raw", u64::MAX),
        ] {
            let block = encode(name, size).unwrap();
            assert_eq!(
                decode(&block).unwrap(),
                Some(Entry {
                    name: name.into(),
                    size
                }),
                "{name}"
            );
        }
    }

    #[test]
    fn long_names_split_at_a_slash() {
        let long = format!("template/{}/{}", "a".repeat(140), "b".repeat(90));
        let block = encode(&long, 1).unwrap();
        assert_eq!(decode(&block).unwrap().unwrap().name, long);
        assert!(encode(&format!("vm/{}", "a".repeat(101)), 1).is_err());
        assert!(encode(&"a".repeat(101), 1).is_err());
        assert!(encode("", 1).is_err());
    }

    #[test]
    fn the_size_field_is_octal_or_base_256() {
        assert_eq!(size(b"00000000017\0"), Some(15));
        assert_eq!(size(b"   17 \0\0\0\0\0\0"), Some(15));
        assert_eq!(size(b"\0\0\0\0\0\0\0\0\0\0\0\0"), None);
        assert_eq!(size(b"0000000008\0\0"), None);
        assert_eq!(size(b"00000x00017\0"), None);
        assert_eq!(size(b"777777777777"), Some(0o777777777777));
        assert_eq!(size(&[0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0]), Some(256));
        assert_eq!(size(&[0x80, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(size(&[0xff; 12]), None);
    }

    #[test]
    fn other_entries_are_refused() {
        let mut block = encode("vm/link", 0).unwrap();
        block[156] = b'2';
        reseal(&mut block);
        assert_eq!(decode(&block), Err(UstarError::NotAFile('2')));

        for kind in *b"134567xgLK" {
            let mut block = encode("vm/x", 0).unwrap();
            block[156] = kind;
            reseal(&mut block);
            assert!(matches!(decode(&block), Err(UstarError::NotAFile(_))));
        }

        let mut block = encode("vm/x", 0).unwrap();
        block[300] = 1;
        assert_eq!(decode(&block), Err(UstarError::BadChecksum));

        let mut block = encode("vm/x", 0).unwrap();
        block[257..263].copy_from_slice(b"ustaR\0");
        reseal(&mut block);
        assert_eq!(decode(&block), Err(UstarError::NotUstar));

        let mut block = encode("vm/x", 0).unwrap();
        block[1] = 0xff;
        reseal(&mut block);
        assert_eq!(decode(&block), Err(UstarError::BadName));

        assert_eq!(decode(&[0; BLOCK]), Ok(None));
        assert!(decode(&[7; BLOCK]).is_err());
    }

    #[test]
    fn gnu_headers_are_read_only_when_asked_and_without_a_prefix() {
        let mut block = encode("disk.vmdk", 1024).unwrap();
        block[257..265].copy_from_slice(b"ustar  \0");
        // GNU keeps times here, not a prefix: never part of the name.
        block[345..357].copy_from_slice(b"14771234567\0");
        reseal(&mut block);
        assert_eq!(decode(&block), Err(UstarError::NotUstar));
        assert_eq!(
            decode_any(&block),
            Ok(Some(Entry {
                name: "disk.vmdk".into(),
                size: 1024
            }))
        );
        block[156] = b'L';
        reseal(&mut block);
        assert_eq!(decode_any(&block), Err(UstarError::NotAFile('L')));
        let posix = encode("a/b.ovf", 3).unwrap();
        assert_eq!(decode_any(&posix), decode(&posix));
    }

    #[test]
    fn padding_fills_the_last_block() {
        assert_eq!(padding(0), 0);
        assert_eq!(padding(1), 511);
        assert_eq!(padding(512), 0);
        assert_eq!(padding(513), 511);
    }

    fn reseal(block: &mut [u8; BLOCK]) {
        block[148..156].copy_from_slice(b"        ");
        let sum: u32 = block.iter().map(|&b| u32::from(b)).sum();
        block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    }
}
