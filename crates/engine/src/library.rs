//! The library: the VMs this host's user has opened or made, by bundle folder.
//!
//! It lives in `library.json` in the user's data folder (`$XDG_DATA_HOME/vmcraft`, else
//! `~/.local/share/vmcraft`). The bundles themselves stay wherever they are; the library only
//! remembers where. Every front end (the desktop app, the CLI, the agent) reads the same
//! file, so it is read again before each change and replaced atomically.
//!
//! The file is the user's, but it is still read as hostile: it is size-capped, its version
//! checked, and entries that aren't absolute paths are dropped. A file that can't be read is
//! reported and left alone, never overwritten with an empty library.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The format this code reads and writes.
pub const LIBRARY_VERSION: u32 = 1;

/// The largest library file read.
pub const MAX_FILE: u64 = 4 << 20;

/// The most VMs a library holds.
pub const MAX_ENTRIES: usize = 10_000;

/// One VM in the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The bundle folder, absolute.
    pub bundle: PathBuf,
    /// The VM's id, from its spec when it was added.
    pub id: Uuid,
    /// The VM's name when it was added (the spec's is newer, when the bundle opens).
    pub name: String,
    /// Kept at the top of the library. Written only when set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub favorite: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    vms: Vec<Entry>,
}

/// Why the library couldn't be read or written.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path} is larger than {MAX_FILE} bytes; it was left as it is")]
    TooLarge { path: PathBuf },
    #[error("{path} can't be read ({why}); it was left as it is")]
    Unreadable { path: PathBuf, why: String },
    #[error("{}", vm_core::formats::newer(&format!("The library ({})", path.display()), u64::from(*found), LIBRARY_VERSION))]
    Newer { path: PathBuf, found: u32 },
    #[error("the library is full ({MAX_ENTRIES} VMs)")]
    Full,
}

/// The library file's contents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Library {
    entries: Vec<Entry>,
}

impl Library {
    /// Reads the library at `path`; a missing file is an empty library.
    pub fn load(path: &Path) -> Result<Self, LibraryError> {
        let io = |source| LibraryError::Io {
            path: path.to_owned(),
            source,
        };
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(io(e)),
        };
        let mut text = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(file, MAX_FILE + 1), &mut text)
            .map_err(io)?;
        if text.len() as u64 > MAX_FILE {
            return Err(LibraryError::TooLarge {
                path: path.to_owned(),
            });
        }
        let unreadable = |why: String| LibraryError::Unreadable {
            path: path.to_owned(),
            why,
        };
        let value: serde_json::Value =
            serde_json::from_slice(&text).map_err(|e| unreadable(e.to_string()))?;
        let found = value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| unreadable("it has no version".into()))?;
        if found == 0 {
            return Err(unreadable(
                "it has version 0, which was never written".into(),
            ));
        }
        if found > u64::from(LIBRARY_VERSION) {
            return Err(LibraryError::Newer {
                path: path.to_owned(),
                found: u32::try_from(found).unwrap_or(u32::MAX),
            });
        }
        let file: File = serde_json::from_value(value).map_err(|e| unreadable(e.to_string()))?;
        let mut library = Self::default();
        for entry in file
            .vms
            .into_iter()
            .filter(|entry| entry.bundle.is_absolute())
            .take(MAX_ENTRIES)
        {
            library.add(entry)?;
        }
        Ok(library)
    }

    /// Writes the library to `path`, replacing the file in one step, readable by this user only.
    pub fn save(&self, path: &Path) -> Result<(), LibraryError> {
        let io = |source| LibraryError::Io {
            path: path.to_owned(),
            source,
        };
        let folder = path.parent().unwrap_or(Path::new("."));
        create_private_folder(folder).map_err(io)?;
        let file = File {
            version: LIBRARY_VERSION,
            vms: self.entries.clone(),
        };
        let mut text =
            serde_json::to_vec_pretty(&file).map_err(|e| io(std::io::Error::other(e)))?;
        text.push(b'\n');
        let mut temporary = tempfile_in(folder).map_err(io)?;
        temporary.as_file_mut().write_all(&text).map_err(io)?;
        temporary.as_file().sync_all().map_err(io)?;
        temporary.persist(path).map_err(|e| io(e.error))?;
        Ok(())
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Adds `entry`, or updates the one with the same bundle folder. True when it was new.
    pub fn add(&mut self, entry: Entry) -> Result<bool, LibraryError> {
        if let Some(known) = self
            .entries
            .iter_mut()
            .find(|known| known.bundle == entry.bundle)
        {
            // Adding a VM again keeps its place among the favorites.
            let favorite = known.favorite || entry.favorite;
            *known = entry;
            known.favorite = favorite;
            return Ok(false);
        }
        if self.entries.len() >= MAX_ENTRIES {
            return Err(LibraryError::Full);
        }
        self.entries.push(entry);
        Ok(true)
    }

    /// The entry whose bundle is `bundle`, to change.
    pub fn get_mut(&mut self, bundle: &Path) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|entry| entry.bundle == bundle)
    }

    /// Removes the VM whose bundle is `bundle`. True when it was there.
    pub fn remove(&mut self, bundle: &Path) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.bundle != bundle);
        self.entries.len() != before
    }
}

/// Makes `folder` and its parents, the last one open to this user only.
pub(crate) fn create_private_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

/// A new file in `folder` that only this user can read (tempfile makes it mode 0600).
pub(crate) fn tempfile_in(folder: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".library-")
        .suffix(".tmp")
        .tempfile_in(folder)
}

/// `$XDG_DATA_HOME/vmcraft/library.json`, else `~/.local/share/vmcraft/library.json`;
/// `None` without either variable.
pub fn default_library_path() -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let data = absolute("XDG_DATA_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local").join("share")))?;
    Some(data.join(vm_core::branding::DIR_NAME).join("library.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(bundle: &str, name: &str) -> Entry {
        Entry {
            bundle: bundle.into(),
            id: Uuid::nil(),
            name: name.into(),
            favorite: false,
        }
    }

    #[test]
    fn a_library_round_trips_and_dedupes_by_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data").join("library.json");
        assert_eq!(
            Library::load(&path).unwrap(),
            Library::default(),
            "no file is an empty library"
        );
        let mut library = Library::default();
        assert!(library.add(entry("/vms/A.vmcraft", "A")).unwrap());
        assert!(!library.add(entry("/vms/A.vmcraft", "A renamed")).unwrap());
        assert!(library.add(entry("/vms/B.vmcraft", "B")).unwrap());
        library.save(&path).unwrap();
        let loaded = Library::load(&path).unwrap();
        assert_eq!(loaded, library);
        assert_eq!(loaded.entries()[0].name, "A renamed");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "only this user reads the library");
        }
        let mut library = loaded;
        assert!(library.remove(Path::new("/vms/A.vmcraft")));
        assert!(!library.remove(Path::new("/vms/A.vmcraft")));
        assert_eq!(library.entries().len(), 1);
    }

    #[test]
    fn a_bad_file_is_reported_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        let check = |text: &str| {
            std::fs::write(&path, text).unwrap();
            let error = Library::load(&path).unwrap_err();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                text,
                "the file is untouched"
            );
            error
        };
        assert!(matches!(check("not json"), LibraryError::Unreadable { .. }));
        assert!(matches!(
            check("{\"vms\": []}"),
            LibraryError::Unreadable { .. }
        ));
        assert!(matches!(
            check("{\"version\": 9, \"vms\": []}"),
            LibraryError::Newer { found: 9, .. }
        ));
        assert!(matches!(
            check("{\"version\": 1, \"vms\": [], \"extra\": 1}"),
            LibraryError::Unreadable { .. }
        ));
        std::fs::write(&path, vec![b' '; usize::try_from(MAX_FILE).unwrap() + 1]).unwrap();
        assert!(matches!(
            Library::load(&path).unwrap_err(),
            LibraryError::TooLarge { .. }
        ));
    }

    #[test]
    fn relative_entries_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        let id = Uuid::nil();
        std::fs::write(
            &path,
            format!("{{\"version\": 1, \"vms\": [{{\"bundle\": \"rel/A.vmcraft\", \"id\": \"{id}\", \"name\": \"A\"}}, {{\"bundle\": \"/abs/B.vmcraft\", \"id\": \"{id}\", \"name\": \"B\"}}]}}"),
        )
        .unwrap();
        let library = Library::load(&path).unwrap();
        assert_eq!(library.entries().len(), 1);
        assert_eq!(library.entries()[0].name, "B");
    }
}
