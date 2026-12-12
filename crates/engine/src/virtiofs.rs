//! Shared folders through virtiofsd: one per folder, started before QEMU.
//!
//! virtiofsd (Apache-2.0 and BSD-3-Clause, a separate program installed like QEMU) serves
//! one host folder over a vhost-user socket in the VM's private runtime folder; QEMU's
//! `vhost-user-fs-pci` device connects to it, and the guest mounts it by the folder's
//! name. virtiofsd runs as this user, always in its namespace sandbox (its own mount,
//! PID and network namespaces, with only the shared folder in view) and under its
//! seccomp filter: a folder is never shared without them. Hosts that forbid unprivileged
//! user namespaces make it fail to start, and the VM doesn't start, with virtiofsd's
//! reason.
//!
//! It exits when QEMU disconnects, so it lives exactly as long as the VM.
//!
//! QEMU can't save a VM that uses virtiofs (its state is in virtiofsd), so Suspend and
//! memory snapshots are off for VMs with shared folders
//! ([`crate::snapshot::memory_blocker`]).

use std::path::{Path, PathBuf};

use spec::SharedFolder;

/// Where distributions install virtiofsd, besides the PATH: Debian, Ubuntu and Fedora
/// put it in `/usr/libexec`, older QEMU packages in their own folder.
const PLACES: &[&str] = &[
    "/usr/libexec/virtiofsd",
    "/usr/lib/qemu/virtiofsd",
    "/usr/lib/virtiofsd",
];

/// This host's virtiofsd, if it has one.
pub fn find() -> Option<PathBuf> {
    crate::host::find_program("virtiofsd")
        .or_else(|| PLACES.iter().map(PathBuf::from).find(|path| path.is_file()))
}

/// The socket of shared folder `index` in the VM's runtime folder.
pub fn socket_name(index: usize) -> String {
    format!("virtiofs-{index}.sock")
}

/// Whether `name` is a file virtiofsd left in a runtime folder: a socket, or the PID
/// file it writes beside it.
pub fn is_leftover(name: &str) -> bool {
    name.starts_with("virtiofs-")
}

/// The log of shared folder `index` in the VM's runtime folder.
pub fn log_name(index: usize) -> String {
    format!("virtiofs-{index}.log")
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShareError {
    #[error("shared folder {name:?}: {path} is not a folder on this host")]
    NotAFolder { name: String, path: String },
    #[error(
        "shared folder {name:?} is read-only, and this host's virtiofsd can't share read-only (it needs virtiofsd 1.11 or newer); make it writable, or update virtiofsd"
    )]
    NoReadOnly { name: String },
}

/// The host folder `folder` shares, checked to be a folder here (it follows symlinks:
/// the path is the user's own choice). A Windows path, from a VM moved from a Windows
/// host, is no folder on a Linux host.
pub fn host_folder(folder: &SharedFolder) -> Result<PathBuf, ShareError> {
    let path = Path::new(&folder.host_path);
    if path.is_absolute() && path.is_dir() {
        Ok(path.to_path_buf())
    } else {
        Err(ShareError::NotAFolder {
            name: folder.name.clone(),
            path: folder.host_path.clone(),
        })
    }
}

/// Whether virtiofsd's `--help` text offers `--readonly`.
pub fn offers_read_only(help: &str) -> bool {
    help.split_whitespace()
        .any(|word| word == "--readonly" || word.starts_with("--readonly="))
}

/// virtiofsd's arguments for `folder` (already checked, [`host_folder`]) on `socket`.
/// The sandbox and seccomp filter are asked for explicitly, whatever the defaults.
pub fn args(folder: &Path, socket: &Path, read_only: bool) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    let mut with = |name: &str, value: &Path| {
        let mut arg = std::ffi::OsString::from(name);
        arg.push("=");
        arg.push(value);
        args.push(arg);
    };
    with("--socket-path", socket);
    with("--shared-dir", folder);
    for fixed in [
        "--sandbox=namespace",
        "--seccomp=kill",
        "--announce-submounts",
        "--cache=auto",
    ] {
        args.push(fixed.into());
    }
    if read_only {
        args.push("--readonly".into());
    }
    args
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    fn folder(name: &str, host_path: &str) -> SharedFolder {
        SharedFolder {
            name: name.into(),
            host_path: host_path.into(),
            read_only: false,
        }
    }

    #[test]
    fn only_a_folder_on_this_host_is_shared() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path().to_str().unwrap();
        assert_eq!(host_folder(&folder("a", here)).unwrap(), dir.path());

        let file = dir.path().join("file");
        std::fs::write(&file, b"").unwrap();
        for path in [
            file.to_str().unwrap(),
            "/no/such/folder",
            "relative",
            "C:\\Users\\me",
        ] {
            assert!(
                matches!(
                    host_folder(&folder("a", path)),
                    Err(ShareError::NotAFolder { .. })
                ),
                "{path}"
            );
        }
    }

    #[test]
    fn the_sandbox_is_always_asked_for() {
        let args = args(Path::new("/home/me/a,b"), Path::new("/run/v/s.sock"), true);
        let args: Vec<&str> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "--socket-path=/run/v/s.sock",
                "--shared-dir=/home/me/a,b",
                "--sandbox=namespace",
                "--seccomp=kill",
                "--announce-submounts",
                "--cache=auto",
                "--readonly",
            ]
        );
    }

    #[test]
    fn read_only_support_is_read_from_the_help() {
        assert!(offers_read_only(
            "      --readonly\n          Mount the shared directory read-only"
        ));
        assert!(!offers_read_only(
            "      --shared-dir <SHARED_DIR>\n      --sandbox <SANDBOX>"
        ));
    }

    #[test]
    fn leftovers_are_only_virtiofsd_files() {
        assert!(is_leftover(&socket_name(3)));
        assert!(is_leftover("virtiofs-3.sock.pid"));
        assert!(!is_leftover("qmp.sock"));
    }
}
