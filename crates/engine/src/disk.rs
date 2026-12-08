//! Creating disk images with `qemu-img`.

use std::path::Path;
use std::process::Command;

/// The smallest disk accepted.
pub const MIN_DISK_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DiskError {
    #[error("{0} already exists")]
    Exists(String),
    #[error("disk images need an absolute path, not {0}")]
    NotAbsolute(String),
    #[error("a disk must be at least 1 MiB")]
    TooSmall,
    #[error("qemu-img failed: {0}")]
    QemuImg(String),
    #[error("{0:?} can't be a backing file name")]
    BadBacking(String),
}

/// Puts `file` on `backing` (an image in the same folder, by file name) or on nothing,
/// keeping what the guest sees: whatever the old backing chain provides and the new one
/// doesn't is copied into `file` first (`qemu-img rebase` in its safe mode). The caller
/// checks every backing chain involved first, since `qemu-img` reads them.
pub fn rebase(qemu_img: &Path, file: &Path, backing: Option<&str>) -> Result<(), DiskError> {
    if !file.is_absolute() {
        return Err(DiskError::NotAbsolute(file.display().to_string()));
    }
    let mut command = Command::new(qemu_img);
    command.args(["rebase", "-q", "-f", "qcow2"]);
    match backing {
        Some(name) => {
            if !plain_name(name) {
                return Err(DiskError::BadBacking(name.to_owned()));
            }
            command.args(["-F", "qcow2", "-b", name]);
        }
        None => {
            command.args(["-b", ""]);
        }
    }
    run(command.arg(file))
}

/// Copies what the guest sees through `from` and its backing chain into a new standalone
/// qcow2 image at `to`, which must not exist (`qemu-img convert` would overwrite it).
/// Unwritten space stays unallocated. The caller checks `from`'s chain first, since
/// `qemu-img` reads it.
pub fn convert(qemu_img: &Path, from: &Path, to: &Path) -> Result<(), DiskError> {
    for file in [from, to] {
        if !file.is_absolute() {
            return Err(DiskError::NotAbsolute(file.display().to_string()));
        }
    }
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(DiskError::Exists(to.display().to_string()));
    }
    run(Command::new(qemu_img)
        .args(["convert", "-q", "-f", "qcow2", "-O", "qcow2"])
        .args(["-o", "cluster_size=65536,lazy_refcounts=on"])
        .arg(from)
        .arg(to))
}

fn run(command: &mut Command) -> Result<(), DiskError> {
    let output = command
        .output()
        .map_err(|e| DiskError::QemuImg(e.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(DiskError::QemuImg(
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(1000)
                .collect(),
        ))
    }
}

/// A plain file name: no folders, and nothing QEMU could read as a protocol (`nbd:`) or
/// as JSON options (`json:`).
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

/// Creates an empty qcow2 overlay at `file` (which must not exist) on top of `backing`,
/// a qcow2 image in the same folder named by its file name, as a snapshot does.
///
/// `size_bytes` is the backing image's size, read from its header by vmcraft, so
/// `qemu-img` runs with `-u` and never opens the backing file (or anything that file
/// names). The name stored in the overlay is relative, so the bundle can move.
pub fn create_overlay(
    qemu_img: &Path,
    file: &Path,
    backing: &str,
    size_bytes: u64,
) -> Result<(), DiskError> {
    let shown = file.display().to_string();
    if !file.is_absolute() {
        return Err(DiskError::NotAbsolute(shown));
    }
    if !plain_name(backing) {
        return Err(DiskError::BadBacking(backing.to_owned()));
    }
    if std::fs::symlink_metadata(file).is_ok() {
        return Err(DiskError::Exists(shown));
    }
    let output = Command::new(qemu_img)
        .args([
            "create", "-q", "-u", "-f", "qcow2", "-F", "qcow2", "-b", backing,
        ])
        .args(["-o", "cluster_size=65536,lazy_refcounts=on"])
        .arg(file)
        .arg(size_bytes.to_string())
        .output()
        .map_err(|e| DiskError::QemuImg(e.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(DiskError::QemuImg(
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(1000)
                .collect(),
        ))
    }
}

/// Creates an empty qcow2 image of `size_bytes` (rounded up to whole 512-byte sectors)
/// at `file`, which must not exist: `qemu-img create` would overwrite it.
pub fn create_disk(qemu_img: &Path, file: &Path, size_bytes: u64) -> Result<(), DiskError> {
    let shown = file.display().to_string();
    // An absolute path can't be read as a protocol name such as `nbd:` by qemu-img.
    if !file.is_absolute() {
        return Err(DiskError::NotAbsolute(shown));
    }
    if size_bytes < MIN_DISK_BYTES {
        return Err(DiskError::TooSmall);
    }
    if std::fs::symlink_metadata(file).is_ok() {
        return Err(DiskError::Exists(shown));
    }
    let size = size_bytes.div_ceil(512).saturating_mul(512);
    let output = Command::new(qemu_img)
        .args([
            "create",
            "-q",
            "-f",
            "qcow2",
            "-o",
            "cluster_size=65536,lazy_refcounts=on",
        ])
        .arg(file)
        .arg(size.to_string())
        .output()
        .map_err(|e| DiskError::QemuImg(e.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(DiskError::QemuImg(
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(1000)
                .collect(),
        ))
    }
}
