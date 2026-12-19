//! An OVA: the OVF package's files in one tar, the descriptor first. Read with the move
//! packages' ustar reader (GNU's header form taken too), and only regular files with
//! plain names, each written once into a folder of the caller's and hashed as it is.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};

use package::ustar::{self, BLOCK};

use crate::envelope::MAX_DESCRIPTOR;
use crate::manifest::{Hashes, Sums};
use crate::{OvfError, io, plain_name};

/// The most entries an OVA may hold.
const MAX_ENTRIES: usize = 1000;

const CHUNK: usize = 1 << 20;

/// A file unpacked from an OVA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub sums: Sums,
}

/// An unpacked OVA: its descriptor's name and text, and every entry, the descriptor's
/// included.
#[derive(Debug)]
pub struct Unpacked {
    pub descriptor_name: String,
    pub descriptor: String,
    pub entries: Vec<Entry>,
}

impl Unpacked {
    pub fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }
}

/// Reads only the OVA's descriptor (its first entry), to describe it before unpacking.
pub fn read_descriptor(ova: &Path) -> Result<(String, String), OvfError> {
    let file = File::open(ova).map_err(io(|| ova.display().to_string()))?;
    let mut input = BufReader::new(file);
    let entry = next_entry(&mut input)?.ok_or_else(|| damaged("it is empty"))?;
    let name = descriptor_name(&entry)?;
    let mut bytes = vec![0u8; usize::try_from(entry.size).unwrap_or(0)];
    read_exact(&mut input, &mut bytes)?;
    Ok((name, descriptor_text(bytes)?))
}

/// Unpacks `ova` into `dir` (an existing, empty folder), reporting the bytes read so far
/// to `progress`, which returns false to cancel. What was written stays for the caller
/// to remove.
pub fn unpack(
    ova: &Path,
    dir: &Path,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<Unpacked, OvfError> {
    let file = File::open(ova).map_err(io(|| ova.display().to_string()))?;
    let mut input = BufReader::with_capacity(CHUNK, file);
    let mut done: u64 = 0;
    let mut names = BTreeSet::new();
    let mut entries = Vec::new();
    let mut descriptor = None;
    let mut buffer = vec![0u8; CHUNK];
    while let Some(entry) = next_entry(&mut input)? {
        done = done.saturating_add(BLOCK as u64);
        if entries.len() >= MAX_ENTRIES {
            return Err(damaged("it has too many files"));
        }
        let name = if entries.is_empty() {
            descriptor_name(&entry)?
        } else {
            name_of(&entry)?
        };
        if !names.insert(name.to_ascii_lowercase()) {
            return Err(damaged(&format!("it holds {name} twice")));
        }
        let path = dir.join(&name);
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(io(|| path.display().to_string()))?;
        let mut hashes = Hashes::default();
        let mut text = Vec::new();
        let mut left = entry.size;
        while left > 0 {
            let take = usize::try_from(left.min(CHUNK as u64)).unwrap_or(CHUNK);
            let part = buffer.get_mut(..take).unwrap_or_default();
            read_exact(&mut input, part)?;
            hashes.update(part);
            if entries.is_empty() {
                text.extend_from_slice(part);
            }
            out.write_all(part)
                .map_err(io(|| path.display().to_string()))?;
            left -= take as u64;
            done = done.saturating_add(take as u64);
            if !progress(done) {
                return Err(OvfError::Cancelled);
            }
        }
        out.flush().map_err(io(|| path.display().to_string()))?;
        let mut padding = [0u8; BLOCK];
        let pad = usize::try_from(ustar::padding(entry.size)).unwrap_or(0);
        read_exact(&mut input, padding.get_mut(..pad).unwrap_or_default())?;
        done = done.saturating_add(pad as u64);
        if entries.is_empty() {
            descriptor = Some((name.clone(), descriptor_text(text)?));
        }
        entries.push(Entry {
            name,
            path,
            size: entry.size,
            sums: hashes.finish(),
        });
    }
    let (descriptor_name, descriptor) = descriptor.ok_or_else(|| damaged("it is empty"))?;
    Ok(Unpacked {
        descriptor_name,
        descriptor,
        entries,
    })
}

fn damaged(why: &str) -> OvfError {
    OvfError::Ova(why.to_owned())
}

fn read_exact(input: &mut impl Read, buffer: &mut [u8]) -> Result<(), OvfError> {
    input.read_exact(buffer).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            damaged("it ends too soon")
        } else {
            OvfError::Io {
                context: "reading the OVA".into(),
                source: e,
            }
        }
    })
}

/// The next entry's header, or `None` at the end (an all-zero block, or the file's end
/// right after the last entry).
fn next_entry(input: &mut impl Read) -> Result<Option<ustar::Entry>, OvfError> {
    let mut block = [0u8; BLOCK];
    let mut filled = 0;
    while filled < BLOCK {
        let read = input
            .read(block.get_mut(filled..).unwrap_or_default())
            .map_err(|e| OvfError::Io {
                context: "reading the OVA".into(),
                source: e,
            })?;
        if read == 0 {
            return if filled == 0 {
                Ok(None)
            } else {
                Err(damaged("it ends too soon"))
            };
        }
        filled += read;
    }
    ustar::decode_any(&block).map_err(|e| damaged(&e.to_string()))
}

/// An entry's plain name (a leading `./` taken off).
fn name_of(entry: &ustar::Entry) -> Result<String, OvfError> {
    let name = entry.name.strip_prefix("./").unwrap_or(&entry.name);
    if plain_name(name) {
        Ok(name.to_owned())
    } else {
        Err(damaged(&format!(
            "it holds {:?}, which isn't a plain file name",
            entry.name
        )))
    }
}

/// The first entry's name, which must be the descriptor's.
fn descriptor_name(entry: &ustar::Entry) -> Result<String, OvfError> {
    let name = name_of(entry)?;
    if !name.to_ascii_lowercase().ends_with(".ovf") {
        return Err(damaged("its first file isn't an OVF descriptor"));
    }
    if entry.size > MAX_DESCRIPTOR as u64 {
        return Err(OvfError::TooBig);
    }
    Ok(name)
}

/// The descriptor as text (UTF-8, a byte-order mark dropped).
fn descriptor_text(bytes: Vec<u8>) -> Result<String, OvfError> {
    let text =
        String::from_utf8(bytes).map_err(|_| OvfError::Damaged("it isn't UTF-8 text".into()))?;
    Ok(text
        .strip_prefix('\u{feff}')
        .map(str::to_owned)
        .unwrap_or(text))
}

#[cfg(test)]
mod tests;
