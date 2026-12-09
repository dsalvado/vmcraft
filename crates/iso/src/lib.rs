//! Reads what vmcraft needs from an ISO 9660 image: its volume label and the names in its
//! top folder, written from ECMA-119 and the Joliet specification.
//!
//! Images come from outside (a download, a package someone else built), so every byte
//! is hostile: the reader looks at a bounded number of volume descriptors, reads at most
//! [`MAX_ROOT`] bytes of the top folder, keeps at most [`MAX_ENTRIES`] names, checks
//! every record lies inside its folder and every folder inside the volume, and never
//! panics. Joliet's names (UTF-16, any case) are used when the image has them; the
//! primary names otherwise, without their `;1` version.

#[cfg(test)]
mod tests;

use std::io::{Read, Seek, SeekFrom};

/// The size of a sector, the only logical block size the reader takes.
pub const SECTOR: usize = 2048;
/// The first volume descriptor's sector.
const FIRST_DESCRIPTOR: u64 = 16;
/// The most volume descriptors looked at before giving up on finding the end.
const MAX_DESCRIPTORS: u64 = 32;
/// The most bytes of the top folder read.
pub const MAX_ROOT: u32 = 256 * 1024;
/// The most names kept from the top folder.
pub const MAX_ENTRIES: usize = 4096;
/// A directory record's fixed part.
const RECORD: usize = 33;

/// Why an image couldn't be read.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum IsoError {
    #[error("can't read the image: {0}")]
    Io(String),
    #[error("isn't an ISO 9660 image")]
    NotIso,
    #[error("the image is damaged: {0}")]
    Damaged(&'static str),
}

/// A name in the image's top folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    /// The file's size in bytes (a folder's: its records').
    pub size: u32,
}

/// What the reader found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// The primary volume label, without its padding.
    pub label: String,
    /// Whether the names are Joliet's.
    pub joliet: bool,
    /// The top folder's names, in the image's order.
    pub root: Vec<Entry>,
}

impl Volume {
    /// The file or folder `name` in the top folder, ignoring ASCII case.
    pub fn entry(&self, name: &str) -> Option<&Entry> {
        self.root
            .iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(name))
    }
}

/// Reads `image`'s volume label and top folder.
pub fn read<R: Read + Seek>(image: &mut R) -> Result<Volume, IsoError> {
    let mut primary = None;
    let mut joliet = None;
    let mut ended = false;
    for index in 0..MAX_DESCRIPTORS {
        let sector = read_sector(image, FIRST_DESCRIPTOR + index)?;
        if sector.get(1..6) != Some(b"CD001".as_slice()) {
            return Err(if index == 0 {
                IsoError::NotIso
            } else {
                IsoError::Damaged("a volume descriptor")
            });
        }
        match sector.first() {
            Some(1) if primary.is_none() => primary = Some(sector),
            Some(2) if joliet.is_none() && is_joliet(&sector) => joliet = Some(sector),
            Some(255) => {
                ended = true;
                break;
            }
            _ => {}
        }
    }
    let primary = primary.ok_or(IsoError::NotIso)?;
    if !ended {
        return Err(IsoError::Damaged("the volume descriptors never end"));
    }
    if le16(&primary, 128) != Some(2048) {
        return Err(IsoError::Damaged("the block size isn't 2048"));
    }
    let sectors = le32(&primary, 80).ok_or(IsoError::Damaged("the volume size"))?;
    let label = text(primary.get(40..72).unwrap_or_default());

    let (descriptor, is_joliet) = match &joliet {
        Some(joliet) if le16(joliet, 128) == Some(2048) => (joliet, true),
        _ => (&primary, false),
    };
    let root = descriptor
        .get(156..156 + 34)
        .ok_or(IsoError::Damaged("the top folder's record"))?;
    let extent = le32(root, 2).ok_or(IsoError::Damaged("the top folder's record"))?;
    let size = le32(root, 10).ok_or(IsoError::Damaged("the top folder's record"))?;
    if root.get(25).is_none_or(|flags| flags & 2 == 0) {
        return Err(IsoError::Damaged("the top folder isn't a folder"));
    }
    let size = size.min(MAX_ROOT);
    let length = u32::try_from((size as usize).div_ceil(SECTOR)).unwrap_or(u32::MAX);
    if extent == 0 || extent.checked_add(length).is_none_or(|end| end > sectors) {
        return Err(IsoError::Damaged("the top folder lies outside the volume"));
    }
    let mut folder = Vec::with_capacity(size as usize);
    for at in 0..length {
        folder.extend_from_slice(&read_sector(image, u64::from(extent) + u64::from(at))?);
    }
    folder.truncate(size as usize);
    Ok(Volume {
        label,
        joliet: is_joliet,
        root: entries(&folder, is_joliet)?,
    })
}

/// Whether a supplementary descriptor is Joliet's: its escape sequence names UCS-2.
fn is_joliet(sector: &[u8]) -> bool {
    matches!(
        sector.get(88..91),
        Some(b"%/@") | Some(b"%/C") | Some(b"%/E")
    )
}

fn read_sector<R: Read + Seek>(image: &mut R, sector: u64) -> Result<Vec<u8>, IsoError> {
    let io = |e: std::io::Error| IsoError::Io(e.to_string());
    let at = sector
        .checked_mul(SECTOR as u64)
        .ok_or(IsoError::Damaged("a sector number"))?;
    image.seek(SeekFrom::Start(at)).map_err(io)?;
    let mut buffer = vec![0; SECTOR];
    image.read_exact(&mut buffer).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => IsoError::Damaged("the image ends early"),
        _ => io(e),
    })?;
    Ok(buffer)
}

fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    let field = bytes.get(at..at + 2)?;
    Some(u16::from_le_bytes(field.try_into().ok()?))
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    let field = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes(field.try_into().ok()?))
}

/// A space-padded text field, with anything but printable ASCII left out.
fn text(field: &[u8]) -> String {
    let kept: String = field
        .iter()
        .filter(|b| b.is_ascii_graphic() || **b == b' ')
        .map(|b| char::from(*b))
        .collect();
    kept.trim().to_owned()
}

/// The records of a folder: each lies inside its sector, none past the folder's end.
fn entries(folder: &[u8], joliet: bool) -> Result<Vec<Entry>, IsoError> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < folder.len() {
        let length = folder.get(at).copied().map_or(0, usize::from);
        if length == 0 {
            // Records never cross a sector: the rest of this one is padding.
            at = (at / SECTOR + 1) * SECTOR;
            continue;
        }
        let end = at + length;
        if length < RECORD || end > folder.len() || at / SECTOR != (end - 1) / SECTOR {
            return Err(IsoError::Damaged("a folder record"));
        }
        let record = folder.get(at..end).unwrap_or_default();
        at = end;
        let name_length = record.get(32).copied().map_or(0, usize::from);
        let Some(raw) = record.get(RECORD..RECORD + name_length) else {
            return Err(IsoError::Damaged("a folder record's name"));
        };
        // The folder itself and its parent.
        if matches!(raw, [0] | [1]) {
            continue;
        }
        let flags = record.get(25).copied().unwrap_or(0);
        let Some(name) = name(raw, joliet) else {
            continue;
        };
        if out.len() >= MAX_ENTRIES {
            break;
        }
        out.push(Entry {
            name,
            folder: flags & 2 != 0,
            size: le32(record, 10).unwrap_or(0),
        });
    }
    Ok(out)
}

/// A record's name as text, without its `;1` version; `None` for names that can't be
/// read or hold a separator or control character.
fn name(raw: &[u8], joliet: bool) -> Option<String> {
    let mut name = if joliet {
        if !raw.len().is_multiple_of(2) {
            return None;
        }
        let (pairs, _) = raw.as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
        String::from_utf16(&units).ok()?
    } else {
        String::from_utf8(raw.to_vec()).ok()?
    };
    if let Some((stem, version)) = name.rsplit_once(';')
        && !version.is_empty()
        && version.bytes().all(|b| b.is_ascii_digit())
    {
        name = stem.to_owned();
    }
    if !joliet && name.ends_with('.') {
        name.pop();
    }
    let unsafe_char = |c: char| c.is_control() || c == '/' || c == '\\';
    (!name.is_empty() && name != "." && name != ".." && !name.chars().any(unsafe_char))
        .then_some(name)
}
