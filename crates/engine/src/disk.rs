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
