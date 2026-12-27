//! Creating disk images with `qemu-img`.

use std::path::{Path, PathBuf};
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
    #[error("{0}")]
    Image(String),
}

/// How a disk image to import is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Qcow2,
    Raw,
}

/// The format of the image at `source`, from its first bytes. Formats vmcraft doesn't
/// import are refused rather than read as raw; qcow2 images are read by vmcraft first,
/// and one that names a backing or data file is refused, as qemu-img would open it.
pub fn image_format(source: &Path) -> Result<ImageFormat, DiskError> {
    use std::io::Read;
    let shown = source.display().to_string();
    let mut magic = [0_u8; 8];
    let mut file =
        std::fs::File::open(source).map_err(|e| DiskError::Image(format!("{shown}: {e}")))?;
    let read = file
        .read(&mut magic)
        .map_err(|e| DiskError::Image(format!("{shown}: {e}")))?;
    let magic = magic.get(..read).unwrap_or_default();
    let other = [
        (&b"KDMV"[..], "VMDK"),
        (&b"vhdxfile"[..], "VHDX"),
        (&b"conectix"[..], "VHD"),
        (&b"<<< "[..], "VDI"),
    ];
    if let Some((_, name)) = other.iter().find(|(m, _)| magic.starts_with(m)) {
        return Err(DiskError::Image(format!(
            "{shown} is a {name} image; convert it to qcow2 or raw first"
        )));
    }
    if !magic.starts_with(b"QFI\xfb") {
        return Ok(ImageFormat::Raw);
    }
    let header =
        bundle::read_header(source).map_err(|e| DiskError::Image(format!("{shown}: {e}")))?;
    if header.backing_file.is_some() {
        return Err(DiskError::Image(format!(
            "{shown} is based on another image; import a standalone image"
        )));
    }
    Ok(ImageFormat::Qcow2)
}

/// Copies the disk image at `source` (qcow2 or raw, see [`image_format`]) into a new
/// qcow2 image at `file`, which must not exist, then grows it to `size_bytes` when that
/// is larger. The format is given to qemu-img, never guessed by it.
pub fn import_disk(
    qemu_img: &Path,
    source: &Path,
    file: &Path,
    size_bytes: u64,
) -> Result<(), DiskError> {
    let shown = file.display().to_string();
    if !file.is_absolute() {
        return Err(DiskError::NotAbsolute(shown));
    }
    if !source.is_absolute() {
        return Err(DiskError::NotAbsolute(source.display().to_string()));
    }
    if std::fs::symlink_metadata(file).is_ok() {
        return Err(DiskError::Exists(shown));
    }
    if !source.is_file() {
        return Err(DiskError::Image(format!(
            "{} isn't a disk image file",
            source.display()
        )));
    }
    let format = match image_format(source)? {
        ImageFormat::Qcow2 => "qcow2",
        ImageFormat::Raw => "raw",
    };
    let run = |command: &mut Command| -> Result<(), DiskError> {
        let output = command
            .output()
            .map_err(|e| DiskError::QemuImg(e.to_string()))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(DiskError::QemuImg(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ))
        }
    };
    run(Command::new(qemu_img)
        .args(["convert", "-q", "-f", format, "-O", "qcow2", "-o"])
        .arg("cluster_size=65536,lazy_refcounts=on")
        .arg(source)
        .arg(file))?;
    let imported = bundle::read_header(file).map_err(|e| DiskError::Image(e.to_string()))?;
    let size = size_bytes.div_ceil(512).saturating_mul(512);
    if size > imported.size {
        run(Command::new(qemu_img)
            .args(["resize", "-q", "-f", "qcow2"])
            .arg(file)
            .arg(size.to_string()))?;
    }
    Ok(())
}

/// The size qemu-img reads a VMDK from another program's package as, once it has made
/// sure qemu-img reads it as vmcraft did ([`ovf::vmdk::check`]): one extent, the file
/// itself, and nothing under it. A VMDK naming any other file is refused here too.
pub fn vmdk_size(qemu_img: &Path, file: &Path) -> Result<u64, DiskError> {
    let name = file
        .to_str()
        .filter(|_| file.is_absolute())
        .ok_or_else(|| DiskError::NotAbsolute(file.display().to_string()))?;
    let output = Command::new(qemu_img)
        .args(["info", "--output=json", "-f", "vmdk"])
        .arg(file)
        .output()
        .map_err(|e| DiskError::QemuImg(e.to_string()))?;
    if !output.status.success() {
        return Err(DiskError::QemuImg(
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(1000)
                .collect(),
        ));
    }
    let info: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| DiskError::QemuImg(format!("unreadable qemu-img info: {e}")))?;
    vmdk_info_size(&info, name)
}

/// [`vmdk_size`]'s check of `qemu-img info`'s answer for `name`.
fn vmdk_info_size(info: &serde_json::Value, name: &str) -> Result<u64, DiskError> {
    let shown = Path::new(name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let refuse = |why: &str| DiskError::Image(format!("{shown} {why}"));
    if info.get("format").and_then(|f| f.as_str()) != Some("vmdk") {
        return Err(refuse("isn't read as a VMDK"));
    }
    if info.get("backing-filename").is_some() || info.get("full-backing-filename").is_some() {
        return Err(refuse("is based on another disk"));
    }
    let extents = info
        .pointer("/format-specific/data/extents")
        .and_then(|e| e.as_array())
        .ok_or_else(|| refuse("lists no extents"))?;
    let [extent] = extents.as_slice() else {
        return Err(refuse("is split into several files"));
    };
    if extent.get("filename").and_then(|f| f.as_str()) != Some(name) {
        return Err(refuse("reads from another file"));
    }
    let children = info
        .get("children")
        .and_then(|c| c.as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    if children
        .iter()
        .any(|c| c.pointer("/info/filename").and_then(|f| f.as_str()) != Some(name))
    {
        return Err(refuse("reads from another file"));
    }
    info.get("virtual-size")
        .and_then(serde_json::Value::as_u64)
        .filter(|size| *size > 0)
        .ok_or_else(|| refuse("has no size"))
}

/// The size of the VM folder disk at `top` (checked by [`ovf::vmdk::check_chain`]),
/// from qemu-img's own reading of it and the disks it is based on (`qemu-img info
/// --backing-chain`): every layer must be read as a VMDK, there must be `layers` of
/// them, and every file qemu-img opens (each layer, each extent) must be one of
/// `allowed`, the files the check found in the VM's folder.
pub fn vmdk_chain_size(
    qemu_img: &Path,
    top: &Path,
    layers: usize,
    allowed: &[std::path::PathBuf],
) -> Result<u64, DiskError> {
    if !top.is_absolute() {
        return Err(DiskError::NotAbsolute(top.display().to_string()));
    }
    let output = Command::new(qemu_img)
        .args(["info", "--output=json", "--backing-chain", "-f", "vmdk"])
        .arg(top)
        .output()
        .map_err(|e| DiskError::QemuImg(e.to_string()))?;
    if !output.status.success() {
        return Err(DiskError::QemuImg(
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(1000)
                .collect(),
        ));
    }
    let info: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| DiskError::QemuImg(format!("unreadable qemu-img info: {e}")))?;
    vmdk_chain_info_size(&info, top, layers, allowed)
}

/// [`vmdk_chain_size`]'s check of `qemu-img info --backing-chain`'s answer.
fn vmdk_chain_info_size(
    info: &serde_json::Value,
    top: &Path,
    layers: usize,
    allowed: &[std::path::PathBuf],
) -> Result<u64, DiskError> {
    let shown = top
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let refuse = |why: &str| DiskError::Image(format!("{shown} {why}"));
    let known =
        |name: Option<&str>| name.is_some_and(|n| allowed.iter().any(|a| a.as_os_str() == n));
    let images = info
        .as_array()
        .ok_or_else(|| refuse("isn't described by qemu-img"))?;
    if images.len() != layers {
        return Err(refuse("is read by qemu-img on a different chain of disks"));
    }
    for (n, image) in images.iter().enumerate() {
        if image.get("format").and_then(|f| f.as_str()) != Some("vmdk") {
            return Err(refuse("isn't read as a VMDK"));
        }
        let filename = image.get("filename").and_then(|f| f.as_str());
        if !known(filename) || (n == 0 && filename != top.to_str()) {
            return Err(refuse("is read from a file outside the VM's folder"));
        }
        let extents = image
            .pointer("/format-specific/data/extents")
            .and_then(|e| e.as_array())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let children = image
            .get("children")
            .and_then(|c| c.as_array())
            .map(Vec::as_slice)
            .unwrap_or_default();
        if extents
            .iter()
            .any(|e| !known(e.get("filename").and_then(|f| f.as_str())))
            || children
                .iter()
                .any(|c| !known(c.pointer("/info/filename").and_then(|f| f.as_str())))
        {
            return Err(refuse("reads a file outside the VM's folder"));
        }
        let backing = image.get("full-backing-filename").and_then(|f| f.as_str());
        let next = images
            .get(n + 1)
            .and_then(|i| i.get("filename"))
            .and_then(|f| f.as_str());
        if backing != next {
            return Err(refuse("is based on a disk outside the VM's folder"));
        }
    }
    images
        .first()
        .and_then(|i| i.get("virtual-size"))
        .and_then(serde_json::Value::as_u64)
        .filter(|size| *size > 0)
        .ok_or_else(|| refuse("has no size"))
}

/// Converts the VMDK at `source` (checked by [`vmdk_size`]) into a new qcow2 image at
/// `file`, which must not exist, then grows it to `size_bytes` when that is larger. The
/// format is given to qemu-img, never guessed.
pub fn import_vmdk(
    qemu_img: &Path,
    source: &Path,
    file: &Path,
    size_bytes: u64,
) -> Result<(), DiskError> {
    for path in [source, file] {
        if !path.is_absolute() {
            return Err(DiskError::NotAbsolute(path.display().to_string()));
        }
    }
    if std::fs::symlink_metadata(file).is_ok() {
        return Err(DiskError::Exists(file.display().to_string()));
    }
    run(Command::new(qemu_img)
        .args(["convert", "-q", "-f", "vmdk", "-O", "qcow2", "-o"])
        .arg("cluster_size=65536,lazy_refcounts=on")
        .arg(source)
        .arg(file))?;
    let imported = bundle::read_header(file).map_err(|e| DiskError::Image(e.to_string()))?;
    let size = size_bytes.div_ceil(512).saturating_mul(512);
    if size > imported.size {
        run(Command::new(qemu_img)
            .args(["resize", "-q", "-f", "qcow2"])
            .arg(file)
            .arg(size.to_string()))?;
    }
    Ok(())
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

/// Copies what the guest sees through `chain` (an image, then each image under it, as
/// vmcraft worked them out) into a new standalone qcow2 image at `to`, which must not
/// exist (`qemu-img convert` would overwrite it). Unwritten space stays unallocated.
/// The chain is handed to `qemu-img` whole, so the names stored in the images are never
/// followed.
pub fn convert(qemu_img: &Path, chain: &[PathBuf], to: &Path) -> Result<(), DiskError> {
    if !to.is_absolute() {
        return Err(DiskError::NotAbsolute(to.display().to_string()));
    }
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(DiskError::Exists(to.display().to_string()));
    }
    run(Command::new(qemu_img)
        .args(["convert", "-q", "-O", "qcow2"])
        .args(["-o", "cluster_size=65536,lazy_refcounts=on"])
        .arg(chain_json(chain)?)
        .arg(to))
}

/// Writes what the guest sees through `chain` (an image, then each image under it, as
/// vmcraft worked them out) as a new stream-optimized VMDK at `to`, which must not exist:
/// the form an OVA carries (M7.6). As with [`convert`], the chain is handed over whole,
/// so no name stored in an image is followed.
pub fn export_vmdk(qemu_img: &Path, chain: &[PathBuf], to: &Path) -> Result<(), DiskError> {
    if !to.is_absolute() {
        return Err(DiskError::NotAbsolute(to.display().to_string()));
    }
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(DiskError::Exists(to.display().to_string()));
    }
    run(Command::new(qemu_img)
        .args(["convert", "-q", "-O", "vmdk"])
        .args(["-o", "subformat=streamOptimized"])
        .arg(chain_json(chain)?)
        .arg(to))
}

/// Writes the top image of `chain` (an image, then each image under it) again into a
/// new qcow2 image at `to`, which must not exist, leaving out what reads as zeros and
/// what it never wrote: Compact Disk (UI.9). With an image under it, `to` keeps only
/// what the top image holds, over the same backing image (`qemu-img convert -B`, given
/// that image's path as vmcraft worked it out), and then stores `backing_name`, the
/// name the top image stores, so the bundle can still move.
pub fn compact(
    qemu_img: &Path,
    chain: &[PathBuf],
    to: &Path,
    backing_name: Option<&str>,
) -> Result<(), DiskError> {
    if !to.is_absolute() {
        return Err(DiskError::NotAbsolute(to.display().to_string()));
    }
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(DiskError::Exists(to.display().to_string()));
    }
    let mut command = Command::new(qemu_img);
    command
        .args(["convert", "-q", "-O", "qcow2"])
        .args(["-o", "cluster_size=65536,lazy_refcounts=on"]);
    let under = chain.get(1);
    if let Some(under) = under {
        if !under.is_absolute() {
            return Err(DiskError::NotAbsolute(under.display().to_string()));
        }
        command.arg("-B").arg(under).args(["-F", "qcow2"]);
    }
    run(command.arg(chain_json(chain)?).arg(to))?;
    if let (Some(_), Some(name)) = (under, backing_name)
        && let Err(e) = set_backing_name(qemu_img, to, name)
    {
        let _ = std::fs::remove_file(to);
        return Err(e);
    }
    Ok(())
}

/// Merges into the image at the top of `old` (the image and each image under it)
/// whatever `old` provides and `new` (the new base and each image under it) doesn't, and
/// bases it on `new` (`qemu-img rebase` in safe mode, with both chains handed over
/// whole). The image then stores `new` as a `json:` name; [`set_backing_name`] gives it
/// its proper one.
pub fn rebase_explicit(qemu_img: &Path, old: &[PathBuf], new: &[PathBuf]) -> Result<(), DiskError> {
    run(Command::new(qemu_img)
        .args(["rebase", "-q", "-F", "qcow2", "-b"])
        .arg(chain_json(new)?)
        .arg(chain_json(old)?))
}

/// Changes the backing name stored in `file` to `name` (a file in the same folder, or a
/// template marker), without opening it or changing any data (`qemu-img rebase -u`).
pub fn set_backing_name(qemu_img: &Path, file: &Path, name: &str) -> Result<(), DiskError> {
    if !file.is_absolute() {
        return Err(DiskError::NotAbsolute(file.display().to_string()));
    }
    if !backing_name(name) {
        return Err(DiskError::BadBacking(name.to_owned()));
    }
    run(Command::new(qemu_img)
        .args([
            "rebase", "-q", "-u", "-f", "qcow2", "-F", "qcow2", "-b", name,
        ])
        .arg(file))
}

/// `chain` as one `json:` filename: each image a qcow2 node whose backing is the next,
/// the last with none, so QEMU follows no name stored in an image.
pub fn chain_json(chain: &[PathBuf]) -> Result<String, DiskError> {
    let mut node = serde_json::Value::Null;
    for file in chain.iter().rev() {
        let filename = file
            .to_str()
            .filter(|_| file.is_absolute())
            .ok_or_else(|| DiskError::NotAbsolute(file.display().to_string()))?;
        node = serde_json::json!({
            "driver": "qcow2",
            "file": {"driver": "file", "filename": filename},
            "backing": node,
        });
    }
    if node.is_null() {
        return Err(DiskError::QemuImg("no image to read".into()));
    }
    Ok(format!("json:{node}"))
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

/// A name an image may store for its backing file: a plain file name, or a template
/// marker (`template:<uuid>/<disk id>`, [`bundle::template_marker`]).
fn backing_name(name: &str) -> bool {
    plain_name(name)
        || name.strip_prefix("template:").is_some_and(|rest| {
            rest.split_once('/').is_some_and(|(id, disk)| {
                uuid::Uuid::parse_str(id).is_ok()
                    && !disk.is_empty()
                    && disk
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            })
        })
}

/// Creates an empty qcow2 overlay at `file` (which must not exist) on top of `backing`,
/// a qcow2 image in the same folder named by its file name (as a snapshot does) or a
/// template disk named by its marker (as a linked clone does).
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
    if !backing_name(backing) {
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
    create_disk_with(qemu_img, file, size_bytes, false)
}

/// As [`create_disk`]; with `allocate`, the file's whole size is reserved on the host
/// now (`preallocation=falloc`), so the guest never finds the host's disk full.
pub fn create_disk_with(
    qemu_img: &Path,
    file: &Path,
    size_bytes: u64,
    allocate: bool,
) -> Result<(), DiskError> {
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
            if allocate {
                "cluster_size=65536,lazy_refcounts=on,preallocation=falloc"
            } else {
                "cluster_size=65536,lazy_refcounts=on,preallocation=metadata"
            },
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

/// Grows the qcow2 image at `file` to `size_bytes` (rounded up to whole 512-byte
/// sectors); never shrinks it.
pub fn grow(qemu_img: &Path, file: &Path, size_bytes: u64) -> Result<(), DiskError> {
    if !file.is_absolute() {
        return Err(DiskError::NotAbsolute(file.display().to_string()));
    }
    let header = bundle::read_header(file).map_err(|e| DiskError::Image(e.to_string()))?;
    let size = size_bytes.div_ceil(512).saturating_mul(512);
    if size <= header.size {
        return Err(DiskError::Image(format!(
            "the disk is already {} bytes",
            header.size
        )));
    }
    run(Command::new(qemu_img)
        .args(["resize", "-q", "-f", "qcow2"])
        .arg(file)
        .arg(size.to_string()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use serde_json::json;

    use super::*;

    fn info(extents: serde_json::Value) -> serde_json::Value {
        json!({
            "format": "vmdk",
            "virtual-size": 67_108_864,
            "filename": "/x/d.vmdk",
            "children": [{"name": "file", "info": {"filename": "/x/d.vmdk"}}],
            "format-specific": {"type": "vmdk", "data": {"create-type": "streamOptimized", "extents": extents}},
        })
    }

    #[test]
    fn only_a_vmdk_read_from_itself_passes() {
        let one = info(json!([{"filename": "/x/d.vmdk"}]));
        assert_eq!(vmdk_info_size(&one, "/x/d.vmdk").unwrap(), 67_108_864);
        let other = info(json!([{"filename": "/etc/shadow"}]));
        assert!(vmdk_info_size(&other, "/x/d.vmdk").is_err());
        let two = info(json!([{"filename": "/x/d.vmdk"}, {"filename": "/x/d.vmdk"}]));
        assert!(vmdk_info_size(&two, "/x/d.vmdk").is_err());
        let mut child = one.clone();
        child["children"][0]["info"]["filename"] = json!("/dev/sda");
        assert!(vmdk_info_size(&child, "/x/d.vmdk").is_err());
        let mut backed = one.clone();
        backed["backing-filename"] = json!("base.vmdk");
        assert!(vmdk_info_size(&backed, "/x/d.vmdk").is_err());
        let mut raw = one.clone();
        raw["format"] = json!("raw");
        assert!(vmdk_info_size(&raw, "/x/d.vmdk").is_err());
        let mut empty = one;
        empty["virtual-size"] = json!(0);
        assert!(vmdk_info_size(&empty, "/x/d.vmdk").is_err());
        let mut older = info(json!([{"filename": "/x/d.vmdk"}]));
        older.as_object_mut().unwrap().remove("children");
        assert!(vmdk_info_size(&older, "/x/d.vmdk").is_ok());
    }
}
