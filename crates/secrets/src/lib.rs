//! The user's secrets, kept in the OS keyring and nowhere else.
//!
//! [`SecretStore`] is what the engine uses. On Linux [`SecretService`] speaks the
//! freedesktop Secret Service API (GNOME Keyring, KWallet, KeePassXC) over the session
//! bus; it may show the keyring's unlock prompt. [`FolderStore`] keeps secrets as
//! private files in a folder: it exists for tests, which must never touch the user's
//! real keyring.
//!
//! Secrets are found by two attributes: `application` (vmcraft's app id) and
//! `vmcraft-secret` (the secret's name, such as `ssh-key`). Values are text, held in
//! [`Zeroizing`] buffers and never logged.

#[cfg(target_os = "linux")]
mod service;

use std::fmt::Debug;
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

#[cfg(target_os = "linux")]
pub use service::SecretService;

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("the keyring isn't available ({0}); vmcraft keeps its SSH key only there")]
    Unavailable(String),
    #[error("the keyring stayed locked")]
    Locked,
    #[error("the keyring: {0}")]
    Failed(String),
    #[error("invalid secret name")]
    Name,
}

/// Where secrets live.
pub trait SecretStore: Debug + Send + Sync {
    /// Secret `name`, if there is one.
    fn get(&self, name: &str) -> Result<Option<Zeroizing<String>>, SecretError>;
    /// Stores `value` as secret `name`, replacing an earlier one; `label` is what the
    /// keyring's own tools show.
    fn set(&self, name: &str, label: &str, value: &str) -> Result<(), SecretError>;
    /// Removes secret `name`; nothing to remove is no error.
    fn remove(&self, name: &str) -> Result<(), SecretError>;
}

/// A secret name: 1 to 64 lowercase letters, digits and `-`.
pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The longest secret kept.
pub const MAX_SECRET: usize = 64 * 1024;

/// Secrets as files (mode 0600) in a folder (mode 0700). For tests only: anything the
/// user keeps belongs in the OS keyring.
#[derive(Debug, Clone)]
pub struct FolderStore {
    dir: PathBuf,
}

impl FolderStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn path(&self, name: &str) -> Result<PathBuf, SecretError> {
        if valid_name(name) {
            Ok(self.dir.join(name))
        } else {
            Err(SecretError::Name)
        }
    }
}

fn failed(path: &Path, error: &std::io::Error) -> SecretError {
    SecretError::Failed(format!("{}: {error}", path.display()))
}

impl SecretStore for FolderStore {
    fn get(&self, name: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
        use std::io::Read;
        let path = self.path(name)?;
        let file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(&path, &e)),
        };
        let mut text = Zeroizing::new(String::new());
        let limit = u64::try_from(MAX_SECRET).unwrap_or(u64::MAX);
        file.take(limit)
            .read_to_string(&mut text)
            .map_err(|e| failed(&path, &e))?;
        Ok(Some(text))
    }

    fn set(&self, name: &str, _label: &str, value: &str) -> Result<(), SecretError> {
        use std::io::Write;
        #[cfg(unix)]
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let path = self.path(name)?;
        let mut folder = std::fs::DirBuilder::new();
        folder.recursive(true);
        #[cfg(unix)]
        folder.mode(0o700);
        folder
            .create(&self.dir)
            .map_err(|e| failed(&self.dir, &e))?;
        let temporary = path.with_extension("new");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .open(&temporary)
            .map_err(|e| failed(&temporary, &e))?;
        file.write_all(value.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| failed(&temporary, &e))?;
        std::fs::rename(&temporary, &path).map_err(|e| failed(&path, &e))
    }

    fn remove(&self, name: &str) -> Result<(), SecretError> {
        let path = self.path(name)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(failed(&path, &e)),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_folder_store_keeps_private_files() {
        let dir = tempfile::TempDir::new().unwrap();
        let store = FolderStore::new(dir.path().join("secrets"));
        assert!(store.get("ssh-key").unwrap().is_none());
        store.set("ssh-key", "label", "one").unwrap();
        store.set("ssh-key", "label", "two").unwrap();
        assert_eq!(store.get("ssh-key").unwrap().unwrap().as_str(), "two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("secrets").join("ssh-key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        for name in ["", "../x", "A", "a b"] {
            assert!(matches!(store.get(name), Err(SecretError::Name)), "{name}");
            assert!(
                matches!(store.remove(name), Err(SecretError::Name)),
                "{name}"
            );
        }
        store.remove("ssh-key").unwrap();
        assert!(store.get("ssh-key").unwrap().is_none());
        store.remove("ssh-key").unwrap();
    }
}
