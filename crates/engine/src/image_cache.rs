//! Looking after downloaded OS images (M5.2c): listing them with their sizes, moving the
//! whole cache to another folder, archiving one image to a backup folder (freeing its
//! space), bringing it back, and deleting one.
//!
//! An image travels with its `.verified` record, which holds the hash it was checked
//! against when downloaded. Moving within one file system is a rename. Across file
//! systems it is a copy, checked against that hash before the original is deleted, so a
//! drive unplugged partway loses nothing. An image brought back from a backup folder is
//! checked against its record first, since the folder may have been changed while it was
//! away. VMs never use a cached image directly (creating one copies it into the VM's
//! bundle), so none of this touches existing VMs.

use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use crate::catalog::{CATALOG, Checksum, CloudImage, Os};
use crate::download::{hash_file, hex, image_name, record_path, record_text, unhex};

/// The longest record read.
const MAX_RECORD: u64 = 1024;

/// An image in the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cached {
    pub os: &'static Os,
    pub path: PathBuf,
    pub bytes: u64,
}

/// Every verified image in `cache`.
pub fn list(cache: &Path) -> Vec<Cached> {
    CATALOG
        .iter()
        .filter_map(|os| {
            let path = crate::download::cached(os, cache)?;
            let bytes = fs::metadata(&path).ok()?.len();
            Some(Cached { os, path, bytes })
        })
        .collect()
}

fn why(path: &Path, e: &io::Error) -> String {
    format!("{}: {e}", path.display())
}

fn image_of(os: &Os) -> Result<CloudImage, String> {
    os.cloud_image.ok_or_else(|| {
        format!(
            "{} has no downloaded image: it installs from an ISO.",
            os.name
        )
    })
}

/// Reads a record: the hash an image was verified against.
fn read_record(path: &Path) -> Result<(Checksum, Vec<u8>), String> {
    let mut text = String::new();
    fs::File::open(path)
        .and_then(|file| file.take(MAX_RECORD).read_to_string(&mut text))
        .map_err(|e| why(path, &e))?;
    let bad = || format!("{} isn't a record of a verified image", path.display());
    let (kind, hash) = text.trim().split_once(':').ok_or_else(bad)?;
    let checksum = match kind {
        "sha256" => Checksum::Sha256,
        "sha512" => Checksum::Sha512,
        _ => return Err(bad()),
    };
    let hash = unhex(hash).ok_or_else(bad)?;
    let expected = match checksum {
        Checksum::Sha256 => 32,
        Checksum::Sha512 => 64,
    };
    if hash.len() != expected {
        return Err(bad());
    }
    Ok((checksum, hash))
}

/// Checks the image at `path` against its record.
fn check(path: &Path, checksum: Checksum, expected: &[u8]) -> Result<(), String> {
    let hash = hash_file(path, checksum).map_err(|e| why(path, &e))?;
    if hash == expected {
        Ok(())
    } else {
        Err(format!(
            "{} doesn't match the checksum it was downloaded with ({}), so it wasn't moved",
            path.display(),
            hex(expected).get(..16).unwrap_or_default()
        ))
    }
}

/// Moves an image and its record from `from` to `to` (folders): a rename where it can
/// be, else a copy checked against the record, the original deleted only after. With
/// `check_first`, the image is checked against its record even for a rename. The record
/// goes in last, so a half-done move never looks like a verified image.
fn move_image(
    image: &CloudImage,
    from: &Path,
    to: &Path,
    check_first: bool,
) -> Result<PathBuf, String> {
    let name = image_name(image);
    let (source, source_record) = (from.join(name), record_path(from, image));
    let (target, target_record) = (to.join(name), record_path(to, image));
    if !source.is_file() || !source_record.is_file() {
        return Err(format!(
            "{} isn't there, with its record ({})",
            source.display(),
            source_record.display()
        ));
    }
    if target.exists() || target_record.exists() {
        return Err(format!("{} is there already", target.display()));
    }
    let (checksum, hash) = read_record(&source_record)?;
    if check_first {
        check(&source, checksum, &hash)?;
    }
    fs::create_dir_all(to).map_err(|e| why(to, &e))?;
    let copied = match fs::rename(&source, &target) {
        Ok(()) => false,
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            let copying = to.join(format!("{name}.copying"));
            let done = fs::copy(&source, &copying)
                .map_err(|e| why(&copying, &e))
                .and_then(|_| check(&copying, checksum, &hash))
                .and_then(|()| fs::rename(&copying, &target).map_err(|e| why(&target, &e)));
            if let Err(why) = done {
                let _ = fs::remove_file(&copying);
                return Err(why);
            }
            true
        }
        Err(e) => return Err(why(&target, &e)),
    };
    fs::write(&target_record, record_text(image, &hash)).map_err(|e| why(&target_record, &e))?;
    // Only now, with the new copy whole, checked and recorded, does the old one go: its
    // record first, so it is never an image without one being used.
    let _ = fs::remove_file(&source_record);
    if copied {
        let _ = fs::remove_file(&source);
    }
    Ok(target)
}

/// Removes an OS's folder in the cache once it holds nothing that matters (a lock file,
/// a failed download's part).
fn tidy(folder: &Path) {
    let leftovers = fs::read_dir(folder).map(|entries| {
        entries.filter_map(Result::ok).all(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name == ".lock" || name.ends_with(".part") || name.ends_with(".tmp")
        })
    });
    if leftovers.unwrap_or(false) {
        let _ = fs::remove_dir_all(folder);
    }
}

/// Moves `os`'s image out of `cache` into `folder` (a backup): its space is freed.
pub fn archive(os: &Os, cache: &Path, folder: &Path) -> Result<PathBuf, String> {
    let image = image_of(os)?;
    if !folder.is_dir() {
        return Err(format!("{} isn't a folder", folder.display()));
    }
    let moved = move_image(&image, &cache.join(os.id), folder, false)?;
    tidy(&cache.join(os.id));
    Ok(moved)
}

/// Brings `os`'s image back from `folder` into `cache`, checked against its record.
pub fn restore(os: &Os, cache: &Path, folder: &Path) -> Result<PathBuf, String> {
    let image = image_of(os)?;
    move_image(&image, folder, &cache.join(os.id), true)
}

/// Deletes `os`'s image from `cache`; says how many bytes that freed.
pub fn remove(os: &Os, cache: &Path) -> Result<u64, String> {
    let image = image_of(os)?;
    let folder = cache.join(os.id);
    let path = folder.join(image_name(&image));
    let bytes = fs::metadata(&path)
        .map_err(|_| format!("{} has no downloaded image here.", os.name))?
        .len();
    // The record first: an image without one is never used.
    let _ = fs::remove_file(record_path(&folder, &image));
    fs::remove_file(&path).map_err(|e| why(&path, &e))?;
    tidy(&folder);
    Ok(bytes)
}

/// What moving the cache did.
#[derive(Debug, Default)]
pub struct Moved {
    pub moved: Vec<&'static str>,
    /// Images left where they were, and why.
    pub left: Vec<(&'static str, String)>,
}

/// Moves every verified image from cache `from` to cache `to`.
pub fn move_all(from: &Path, to: &Path) -> Moved {
    let mut result = Moved::default();
    for cached in list(from) {
        let Some(image) = cached.os.cloud_image else {
            continue;
        };
        let id = cached.os.id;
        match move_image(&image, &from.join(id), &to.join(id), false) {
            Ok(_) => {
                tidy(&from.join(id));
                result.moved.push(id);
            }
            Err(why) => result.left.push((id, why)),
        }
    }
    result
}

#[cfg(test)]
mod tests;
