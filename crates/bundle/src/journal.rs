//! Operations that change several files of a bundle, and what to do if one stops
//! part-way.
//!
//! Taking, reverting and deleting snapshots each write several files. Before the first
//! write, the operation records in `journal.json` how to recover: put the records back
//! as they were ([`Journal::Undo`]), or carry a snapshot deletion through to the end
//! ([`Journal::Delete`]: by then images may have been changed in place, which can't be
//! undone but can be finished). The journal is removed once the operation is complete.
//! A bundle with a journal fails [`Bundle::verify_files`] until it is repaired.
//!
//! The journal can come with a bundle from elsewhere, so it is read as hostile: what it
//! would restore is validated like any spec or tree, and it only ever removes files
//! vmcraft itself makes (overlays named `<disk id>-<8 hex digits>.qcow2` and snapshot
//! folders) that nothing in the restored records uses.
//!
//! Operations hold [`BundleLock`] while they run, so two vmcraft processes never change
//! the same bundle at once, and a repair never runs under an operation still going.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use spec::{BundlePath, VmSpec};
use uuid::Uuid;

use crate::snapshots::SnapshotTree;
use crate::{
    Bundle, BundleError, SNAPSHOTS_DIR, SNAPSHOTS_FILE, SPEC_FILE, TPM_DIR, UEFI_VARS_FILE, fixed,
    io_error,
};

/// The journal's file name in the bundle.
pub const JOURNAL_FILE: &str = "journal.json";
/// Where an operation keeps copies of the VM's UEFI variables and TPM state.
pub const JOURNAL_DIR: &str = "journal";
/// The file operations lock; not part of the VM, never copied.
pub const LOCK_FILE: &str = ".lock";

const JOURNAL_TEMP_FILE: &str = "journal.json.tmp";
const JOURNAL_VERSION: u32 = 1;
/// Room for a spec, a tree and a list of files.
const MAX_JOURNAL: u64 = 4 << 20;
const MAX_CREATED: usize = 4096;

/// How to recover from an operation that stopped part-way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Journal {
    /// Put the records back as they were before the operation.
    Undo {
        /// `vm.json` as it was.
        spec: String,
        /// `snapshots.json` as it was; `None` when there was none.
        tree: Option<String>,
        /// Whether the UEFI variables and TPM state were copied to [`JOURNAL_DIR`]
        /// first, to be put back too.
        state: bool,
        /// What the operation made: overlays and snapshot folders, removed on undo.
        created: Vec<BundlePath>,
    },
    /// Finish deleting the snapshot `snapshot`.
    Delete { snapshot: Uuid },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JournalFile {
    version: u32,
    operation: Journal,
}

/// How long [`Bundle::lock`] keeps trying a held lock before saying it is busy.
pub const LOCK_PATIENCE: Duration = Duration::from_millis(500);

/// How long [`Bundle::lock`] waits between tries.
const LOCK_RETRY: Duration = Duration::from_millis(10);

/// Held while an operation changes a bundle. Dropping it lets the next one in.
#[derive(Debug)]
pub struct BundleLock {
    _file: File,
}

impl Bundle {
    /// Takes the bundle's operation lock, or says another vmcraft process holds it.
    ///
    /// A lock just let go can still look held for a moment: a program this process
    /// starts on another thread holds a copy of the lock file's descriptor from its fork
    /// until its exec. So a held lock is tried again for up to [`LOCK_PATIENCE`] before
    /// the answer is busy.
    pub fn lock(&self) -> Result<BundleLock, BundleError> {
        let path = self.root.join(LOCK_FILE);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
        let file = options.open(&path).map_err(|e| io_error(&path, &e))?;
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(BundleLock { _file: file }),
                Err(TryLockError::WouldBlock) if started.elapsed() < LOCK_PATIENCE => {
                    std::thread::sleep(LOCK_RETRY);
                }
                Err(TryLockError::WouldBlock) => return Err(BundleError::Busy),
                Err(TryLockError::Error(e)) => return Err(io_error(&path, &e)),
            }
        }
    }

    /// The journal of an operation that didn't finish, if there is one.
    pub fn journal(&self) -> Result<Option<Journal>, BundleError> {
        let path = fixed(JOURNAL_FILE)?;
        let Some(text) = self.read_text(&path, MAX_JOURNAL)? else {
            return Ok(None);
        };
        if text.len() as u64 > MAX_JOURNAL {
            return Err(BundleError::Journal("too large".into()));
        }
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| BundleError::Journal(e.to_string()))?;
        vm_core::formats::check_json(
            "The VM's record of an unfinished change",
            &value,
            "version",
            None,
            JOURNAL_VERSION,
        )
        .map_err(BundleError::Format)?;
        let file: JournalFile =
            serde_json::from_value(value).map_err(|e| BundleError::Journal(e.to_string()))?;
        if let Journal::Undo { created, .. } = &file.operation
            && created.len() > MAX_CREATED
        {
            return Err(BundleError::Journal("lists too many files".into()));
        }
        Ok(Some(file.operation))
    }

    /// Starts an operation that can be undone: records the spec and tree as they are,
    /// copies the UEFI variables and TPM state aside when `state` is set, and lists what
    /// the operation will make (`created`), so an interrupted operation can be undone.
    pub fn begin_undoable(
        &self,
        _lock: &BundleLock,
        created: Vec<BundlePath>,
        state: bool,
    ) -> Result<(), BundleError> {
        if self.journal()?.is_some() {
            return Err(BundleError::Interrupted);
        }
        let spec = self
            .read_text(&fixed(SPEC_FILE)?, spec::MAX_SPEC_LEN as u64)?
            .ok_or_else(|| BundleError::Missing(SPEC_FILE.into()))?;
        let tree = self.read_text(&fixed(SNAPSHOTS_FILE)?, crate::snapshots::MAX_TREE_FILE)?;
        if state {
            self.copy_state_aside()?;
        }
        self.write_journal(&Journal::Undo {
            spec,
            tree,
            state,
            created,
        })
    }

    /// Starts deleting snapshot `snapshot`: from here on, an interruption is finished,
    /// not undone.
    pub fn begin_delete(&self, _lock: &BundleLock, snapshot: Uuid) -> Result<(), BundleError> {
        if self.journal()?.is_some() {
            return Err(BundleError::Interrupted);
        }
        self.write_journal(&Journal::Delete { snapshot })
    }

    /// Ends an operation: removes the journal, then the copies it kept.
    pub fn end_operation(&self, _lock: &BundleLock) -> Result<(), BundleError> {
        let path = self.root.join(JOURNAL_FILE);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(&path, &e)),
        }
        let folder = self.root.join(JOURNAL_DIR);
        match fs::remove_dir_all(&folder) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_error(&folder, &e)),
        }
    }

    /// Undoes an interrupted operation recorded as [`Journal::Undo`]: the spec, tree and
    /// state go back as they were, and what the operation made is removed. Then the
    /// journal goes.
    pub fn undo(&mut self, lock: &BundleLock) -> Result<(), BundleError> {
        let Some(Journal::Undo {
            spec,
            tree,
            state,
            created,
        }) = self.journal()?
        else {
            return Err(BundleError::Journal("there is nothing to undo".into()));
        };
        // Everything is checked before anything is written.
        let spec = VmSpec::from_json(&spec)?;
        let tree = match tree {
            Some(text) => Some(SnapshotTree::from_json(&text)?),
            None => None,
        };
        let mut used: Vec<String> = spec
            .disks
            .iter()
            .map(|d| d.file.as_str().to_ascii_lowercase())
            .collect();
        for snapshot in tree.iter().flat_map(SnapshotTree::snapshots) {
            // A snapshot spec the tree keeps; unreadable ones keep nothing extra.
            if let Ok(kept) = self.snapshot_spec(snapshot.id) {
                used.extend(
                    kept.disks
                        .iter()
                        .map(|d| d.file.as_str().to_ascii_lowercase()),
                );
            }
        }
        let kept_folder = |path: &BundlePath| {
            tree.iter()
                .flat_map(SnapshotTree::snapshots)
                .filter_map(|s| crate::snapshot_folder(s.id))
                .any(|folder| folder == *path)
        };
        for path in &created {
            let ours = is_overlay_name(path) || is_snapshot_folder(path);
            if !ours || used.contains(&path.as_str().to_ascii_lowercase()) || kept_folder(path) {
                return Err(BundleError::Journal(format!(
                    "won't remove {path}: it isn't something an operation makes, or it is in use"
                )));
            }
        }

        if state {
            self.restore_state_aside()?;
        }
        self.save_spec(spec)?;
        match &tree {
            Some(tree) => self.save_snapshots(tree)?,
            None => {
                let path = self.root.join(SNAPSHOTS_FILE);
                match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => return Err(io_error(&path, &e)),
                }
            }
        }
        for path in &created {
            let on_disk = self.path_of(path);
            let removed = if is_snapshot_folder(path) {
                fs::remove_dir_all(&on_disk)
            } else {
                fs::remove_file(&on_disk)
            };
            match removed {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(io_error(&on_disk, &e)),
            }
        }
        self.end_operation(lock)
    }

    fn write_journal(&self, journal: &Journal) -> Result<(), BundleError> {
        let text = serde_json::to_string(&JournalFile {
            version: JOURNAL_VERSION,
            operation: journal.clone(),
        })
        .map_err(|e| BundleError::Journal(e.to_string()))?;
        self.write_atomic(JOURNAL_FILE, JOURNAL_TEMP_FILE, &text)
    }

    /// Copies `nvram/uefi-vars.fd` and `tpm/*` into [`JOURNAL_DIR`], replacing what
    /// was there.
    fn copy_state_aside(&self) -> Result<(), BundleError> {
        let aside = self.root.join(JOURNAL_DIR);
        match fs::remove_dir_all(&aside) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(&aside, &e)),
        }
        fs::create_dir(&aside).map_err(|e| io_error(&aside, &e))?;
        for file in self.state_files_now()? {
            let target = file.parts().fold(aside.clone(), |at, part| at.join(part));
            copy_new(&self.path_of(&file), &target)?;
        }
        Ok(())
    }

    /// Puts the state copied by [`Self::copy_state_aside`] back in place of the VM's.
    fn restore_state_aside(&self) -> Result<(), BundleError> {
        self.replace_state_with(&fixed(JOURNAL_DIR)?)
    }

    /// Replaces the VM's UEFI variables and TPM state with the copies in `folder` (a
    /// snapshot's folder, or the journal's). A copy that isn't there leaves none: the
    /// VM's own goes either way, so nothing newer stays mixed in.
    pub fn replace_state_with(&self, folder: &BundlePath) -> Result<(), BundleError> {
        // The copies, checked like any bundle file: no links, regular files only.
        let mut copies = Vec::new();
        let vars = fixed(&format!("{folder}/{UEFI_VARS_FILE}"))?;
        if self.optional_file(&vars)? {
            copies.push(vars);
        }
        copies.extend(self.tpm_files(&fixed(&format!("{folder}/{TPM_DIR}"))?)?);
        for file in self.state_files_now()? {
            let path = self.path_of(&file);
            fs::remove_file(&path).map_err(|e| io_error(&path, &e))?;
        }
        for copy in copies {
            let inside = copy
                .as_str()
                .strip_prefix(&format!("{folder}/"))
                .ok_or_else(|| BundleError::Journal("odd state copy".into()))?;
            let target = self.path_of(&fixed(inside)?);
            copy_new(&self.path_of(&copy), &target)?;
        }
        Ok(())
    }

    /// The VM's UEFI variables and TPM state files as they are now.
    fn state_files_now(&self) -> Result<Vec<BundlePath>, BundleError> {
        let mut files = Vec::new();
        let vars = fixed(UEFI_VARS_FILE)?;
        if self.optional_file(&vars)? {
            files.push(vars);
        }
        files.extend(self.tpm_files(&fixed(TPM_DIR)?)?);
        Ok(files)
    }
}

/// Copies `from` to a new file `to`, making its folder.
fn copy_new(from: &Path, to: &Path) -> Result<(), BundleError> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|e| io_error(parent, &e))?;
    }
    let mut source = File::open(from).map_err(|e| io_error(from, &e))?;
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(|e| io_error(to, &e))?;
    std::io::copy(&mut source, &mut target).map_err(|e| io_error(to, &e))?;
    target.sync_all().map_err(|e| io_error(to, &e))
}

/// `…/<disk id>-<8 lowercase hex digits>.qcow2`: an overlay a snapshot or revert made.
pub fn is_overlay_name(path: &BundlePath) -> bool {
    let name = path.as_str().rsplit('/').next().unwrap_or_default();
    let Some(stem) = name.strip_suffix(".qcow2") else {
        return false;
    };
    let Some((disk, hex)) = stem.rsplit_once('-') else {
        return false;
    };
    !disk.is_empty()
        && hex.len() == 8
        && hex
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// `snapshots/<uuid>`.
fn is_snapshot_folder(path: &BundlePath) -> bool {
    path.as_str()
        .strip_prefix(&format!("{SNAPSHOTS_DIR}/"))
        .is_some_and(|id| id.parse::<Uuid>().is_ok() && !id.contains('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_operations_make_count_as_theirs() {
        for ours in ["disks/disk0-0a1b2c3d.qcow2", "disk0-ffffffff.qcow2"] {
            assert!(is_overlay_name(&BundlePath::new(ours).unwrap()), "{ours}");
        }
        for theirs in [
            "disks/disk0.qcow2",
            "disks/disk0-0A1B2C3D.qcow2",
            "disks/-0a1b2c3d.qcow2",
            "disks/disk0-0a1b2c3.qcow2",
            "vm.json",
            "nvram/uefi-vars.fd",
        ] {
            assert!(
                !is_overlay_name(&BundlePath::new(theirs).unwrap()),
                "{theirs}"
            );
        }
        let folder = format!("snapshots/{}", Uuid::nil());
        assert!(is_snapshot_folder(&BundlePath::new(&folder).unwrap()));
        assert!(!is_snapshot_folder(
            &BundlePath::new("snapshots/x").unwrap()
        ));
        assert!(!is_snapshot_folder(&BundlePath::new("disks").unwrap()));
    }
}
