//! Encrypted disks (UI.8): QEMU's own qcow2 encryption (LUKS), one random key per VM,
//! kept only in the OS keyring. `qemu-img` and QEMU read the key from a private file
//! made for the moment (in a private temporary folder, or the VM's private runtime
//! folder), never from their command lines, which other users can read.
//!
//! What an encrypted VM can't do yet, since its images would need the key in places
//! that don't take one (snapshot overlays, linked clones, templates, move packages) or
//! would hold the guest's data unencrypted (a suspended VM's memory), is refused with
//! the reason ([`blocker`]).

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use spec::VmSpec;
use zeroize::Zeroizing;

use crate::host::Host;

/// The secret object's id on QEMU's and qemu-img's command lines.
pub const SECRET_ID: &str = "disk-key";

/// The key file's name in the VM's runtime folder.
pub const KEY_FILE: &str = "disk-key";

/// Why an encrypted VM can't do something yet.
pub const REFUSED: &str = "The VM's disks are encrypted: remove the encryption (Settings › Options › Encryption) to do this.";

/// The keyring entry holding VM `id`'s disk key.
pub fn secret_name(id: &uuid::Uuid) -> String {
    format!("disk-key-{id}")
}

/// Whether any of the VM's disks is encrypted.
pub fn encrypted(spec: &VmSpec) -> bool {
    spec.disks.iter().any(|disk| disk.encrypted)
}

/// Why `spec`'s VM can't do what needs plain images, if it is encrypted.
pub fn blocker(spec: &VmSpec) -> Option<&'static str> {
    encrypted(spec).then_some(REFUSED)
}

/// A new key: 32 random bytes as base64 text, which is the LUKS passphrase itself
/// (LUKS takes UTF-8 passphrases, so the text is never decoded).
pub fn new_key() -> Result<Zeroizing<String>, String> {
    let mut bytes = Zeroizing::new([0_u8; 32]);
    getrandom::fill(bytes.as_mut()).map_err(|e| format!("no random key: {e}"))?;
    Ok(Zeroizing::new(
        base64::engine::general_purpose::STANDARD.encode(bytes.as_ref()),
    ))
}

/// The VM's key from the keyring.
pub fn key(host: &Host, spec: &VmSpec) -> Result<Zeroizing<String>, String> {
    host.secrets
        .store()
        .map_err(|e| e.to_string())?
        .get(&secret_name(&spec.id))
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            "The key of the VM's encrypted disks isn't in your keyring: without it they can't be opened.".to_owned()
        })
}

/// Keeps `key` in the keyring as the VM's disk key, and reads it back: a key that
/// can't be read back must never encrypt anything.
pub fn keep_key(host: &Host, spec: &VmSpec, key: &str) -> Result<(), String> {
    let store = host.secrets.store().map_err(|e| e.to_string())?;
    let name = secret_name(&spec.id);
    store
        .set(
            &name,
            &format!(
                "{} disk key: {}",
                vm_core::branding::DISPLAY_NAME,
                spec.name
            ),
            key,
        )
        .map_err(|e| e.to_string())?;
    match store.get(&name).map_err(|e| e.to_string())? {
        Some(back) if back.as_str() == key => Ok(()),
        _ => Err("The keyring didn't keep the disk key.".into()),
    }
}

/// Writes `key` to a new file at `path` that only this user can read.
pub fn write_key_file(path: &Path, key: &str) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(key.as_bytes())?;
    file.sync_all()
}

/// The secret object for `key_file`, as `--object` / `-object` take it.
pub fn secret_object(key_file: &Path) -> Result<String, String> {
    let file = key_file
        .to_str()
        .ok_or_else(|| format!("{} is not valid UTF-8", key_file.display()))?;
    if file.contains(',') {
        return Err(format!("{file} has a comma, which qemu-img can't take"));
    }
    Ok(format!("secret,id={SECRET_ID},file={file}"))
}

/// A private folder for a key file, removed with its contents when dropped.
pub fn key_folder(host: &Host) -> Result<tempfile::TempDir, String> {
    crate::host::ensure_private_dir(&host.runtime_root).map_err(|e| e.to_string())?;
    tempfile::Builder::new()
        .prefix("key-")
        .tempdir_in(&host.runtime_root)
        .map_err(|e| e.to_string())
}

/// The image at `file` as a `json:` name with its key secret, so `qemu-img` opens it.
fn keyed(file: &Path) -> Result<String, String> {
    let filename = file
        .to_str()
        .filter(|_| file.is_absolute())
        .ok_or_else(|| format!("{} needs an absolute UTF-8 path", file.display()))?;
    let node = serde_json::json!({
        "driver": "qcow2",
        "file": {"driver": "file", "filename": filename},
        "encrypt": {"key-secret": SECRET_ID},
    });
    Ok(format!("json:{node}"))
}

/// Copies the plain image `from` into a new encrypted image `to` (or with `decrypt`,
/// the encrypted `from` into a plain `to`), with the key in `key_file`.
pub fn convert(
    qemu_img: &Path,
    key_file: &Path,
    from: &Path,
    to: &Path,
    decrypt: bool,
) -> Result<(), String> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(format!("{} already exists", to.display()));
    }
    let mut command = Command::new(qemu_img);
    command
        .args(["convert", "-q", "--object"])
        .arg(secret_object(key_file)?);
    if decrypt {
        command.arg(keyed(from)?).args([
            "-O",
            "qcow2",
            "-o",
            "cluster_size=65536,lazy_refcounts=on",
        ]);
    } else {
        command.args(["-f", "qcow2"]).arg(from).args([
            "-O",
            "qcow2",
            "-o",
            &format!("cluster_size=65536,lazy_refcounts=on,encrypt.format=luks,encrypt.key-secret={SECRET_ID}"),
        ]);
    }
    let output = command.arg(to).output().map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        let _ = fs::remove_file(to);
        Err(format!(
            "qemu-img failed: {}",
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(1000)
                .collect::<String>()
        ))
    }
}

/// Writes the encrypted image `from` again into a new encrypted image `to`, with the
/// same key from `key_file`, leaving out what reads as zeros and what was never
/// written: Compact Disk (UI.9) on an encrypted disk, which never has a backing image.
pub fn compact(qemu_img: &Path, key_file: &Path, from: &Path, to: &Path) -> Result<(), String> {
    if fs::symlink_metadata(to).is_ok() || !to.is_absolute() {
        return Err(format!("{} can't be made", to.display()));
    }
    let done = run(Command::new(qemu_img)
        .args(["convert", "-q", "--object"])
        .arg(secret_object(key_file)?)
        .arg(keyed(from)?)
        .args([
            "-O",
            "qcow2",
            "-o",
            &format!("cluster_size=65536,lazy_refcounts=on,encrypt.format=luks,encrypt.key-secret={SECRET_ID}"),
        ])
        .arg(to));
    if done.is_err() {
        let _ = fs::remove_file(to);
    }
    done
}

/// Runs `qemu-img` as `command` says, with its error output as the error.
fn run(command: &mut Command) -> Result<(), String> {
    let output = command.output().map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "qemu-img failed: {}",
        String::from_utf8_lossy(&output.stderr)
            .trim()
            .chars()
            .take(1000)
            .collect::<String>()
    ))
}

/// Creates a new, empty encrypted qcow2 image of `size` bytes at `file` (which must not
/// exist), with the key in `key_file`.
pub fn create(qemu_img: &Path, key_file: &Path, file: &Path, size: u64) -> Result<(), String> {
    if fs::symlink_metadata(file).is_ok() || !file.is_absolute() {
        return Err(format!("{} can't be made", file.display()));
    }
    run(Command::new(qemu_img)
        .args(["create", "-q", "-f", "qcow2", "--object"])
        .arg(secret_object(key_file)?)
        .args([
            "-o",
            &format!("cluster_size=65536,lazy_refcounts=on,preallocation=metadata,encrypt.format=luks,encrypt.key-secret={SECRET_ID}"),
        ])
        .arg(file)
        .arg(size.to_string()))
}

/// Grows the encrypted image at `file` to `size` bytes, with the key in `key_file`.
pub fn resize(qemu_img: &Path, key_file: &Path, file: &Path, size: u64) -> Result<(), String> {
    run(Command::new(qemu_img)
        .args(["resize", "-q", "--object"])
        .arg(secret_object(key_file)?)
        .arg(keyed(file)?)
        .arg(size.to_string()))
}

/// Where a disk's image is rewritten before it takes the image's place.
pub fn staging(image: &Path) -> PathBuf {
    let mut name = image.file_name().unwrap_or_default().to_os_string();
    name.push(".converting");
    image.with_file_name(name)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn keys_are_random_and_valid_names() {
        let (a, b) = (new_key().unwrap(), new_key().unwrap());
        assert_ne!(a.as_str(), b.as_str());
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(a.as_str())
                .unwrap()
                .len(),
            32
        );
        assert!(secrets::valid_name(&secret_name(&uuid::Uuid::new_v4())));
    }

    #[test]
    fn key_files_are_private_and_never_on_a_command_line() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(KEY_FILE);
        write_key_file(&file, "c2VjcmV0").unwrap();
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(write_key_file(&file, "again").is_err(), "never overwritten");
        let object = secret_object(&file).unwrap();
        assert!(object.contains("file=") && !object.contains("c2VjcmV0"));
        assert!(secret_object(Path::new("/a,b/key")).is_err());
        let name = keyed(Path::new("/vm/disks/disk0.qcow2")).unwrap();
        assert!(name.starts_with("json:") && name.contains("\"key-secret\":\"disk-key\""));
        assert!(keyed(Path::new("relative.qcow2")).is_err());
        assert_eq!(
            staging(Path::new("/vm/disks/disk0.qcow2")),
            Path::new("/vm/disks/disk0.qcow2.converting")
        );
    }
}
