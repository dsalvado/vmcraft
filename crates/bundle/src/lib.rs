//! VM bundles: the folder that holds one virtual machine.
//!
//! ```text
//! Windows 11.vmcraft/
//!   vm.json                 the VM spec (see the `spec` crate)
//!   disks/disk0.qcow2       disks, at the paths the spec names
//!   nvram/uefi-vars.fd      UEFI variables, for UEFI VMs
//!   tpm/                    swtpm state, for VMs with a TPM
//!   cloud-init/seed.iso     the cloud-init seed, for VMs made from a cloud image
//!   cloud-init/config.json  what the seed says, without the guest's private host key
//!   snapshots.json          the snapshot tree, once there are snapshots
//!   snapshots/<id>/         each snapshot's spec and state (see [`snapshots`])
//!   suspend/                a suspended VM's saved state (see [`SuspendInfo`])
//! ```
//!
//! A bundle is what moves between hosts, so its contents are hostile until checked:
//! [`Bundle::verify_files`] refuses symbolic links, anything that isn't a regular file,
//! qcow2 images with external data files, and any backing file other than the one the
//! snapshot tree says the image is based on.
//! [`import`] copies a checked bundle into a folder the user chose and never writes
//! anywhere else.

mod import;
mod journal;
mod qcow2;
pub mod snapshots;

use std::collections::HashSet;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use spec::{BundlePath, Disk, Firmware, MAX_SPEC_LEN, SpecError, TemplateDisk, VmSpec};
use uuid::Uuid;
use vm_core::branding::BUNDLE_EXTENSION;

pub use import::import;
pub use journal::{BundleLock, JOURNAL_DIR, JOURNAL_FILE, Journal, LOCK_FILE, is_overlay_name};
pub use qcow2::{Header, Qcow2Error, is_unpartitioned, parse_header, read_header};
pub use snapshots::{
    MEMORY_FILE, SNAPSHOTS_DIR, SNAPSHOTS_FILE, Snapshot, SnapshotTree, TreeError, snapshot_folder,
};

/// The spec's file name in the bundle.
pub const SPEC_FILE: &str = "vm.json";
/// The UEFI variables file, for UEFI VMs.
pub const UEFI_VARS_FILE: &str = "nvram/uefi-vars.fd";
/// The swtpm state folder, for VMs with a TPM.
pub const TPM_DIR: &str = "tpm";
/// The cloud-init seed (a NoCloud ISO). It holds the guest's private SSH host key, so it
/// is written for this user only.
pub const SEED_FILE: &str = "cloud-init/seed.iso";
/// What the seed says, without private keys (see the `seed` crate's `Config`).
pub const SEED_CONFIG_FILE: &str = "cloud-init/config.json";
/// An unattended Windows install in progress: the user's choices, without the password
/// (that is only in the OS keyring). The answer disk is made from it at each start.
pub const INSTALL_FILE: &str = "install/windows.json";
/// A Windows VM being generalized (sysprep) or generalized, so its clones get answers
/// for their first start.
pub const GENERALIZE_FILE: &str = "install/generalize.json";

/// The VM's own logs, one per run (`vm.log`, then `vm.1.log` ...). Not bundle content:
/// [`Bundle::verify_files`] doesn't list them, so a clone or a move leaves them behind.
pub const LOGS_DIR: &str = "Logs";

/// A suspended VM's saved state: QEMU's memory and device state, then the record that
/// makes it count, written last.
pub const SUSPEND_MEMORY_FILE: &str = "suspend/memory.state";
pub const SUSPEND_INFO_FILE: &str = "suspend/info.json";
const SUSPEND_INFO_TEMP_FILE: &str = "suspend/info.json.tmp";
const MAX_SUSPEND_INFO: u64 = 64 * 1024;

/// The record of a VM moved to another host (M7.3): while it is there, the VM can't
/// start or change here, so two copies never run with one MAC address. Not bundle
/// content: a move or clone leaves it behind.
pub const MOVED_FILE: &str = "moved.json";
const MOVED_TEMP_FILE: &str = "moved.json.tmp";
const MAX_MOVED: u64 = 64 * 1024;

const SPEC_TEMP_FILE: &str = "vm.json.tmp";
const SNAPSHOTS_TEMP_FILE: &str = "snapshots.json.tmp";
const MAX_TPM_FILES: usize = 64;

/// Why a bundle could not be created, opened, checked or imported.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BundleError {
    #[error("{path}: {message}")]
    Io { path: PathBuf, message: String },
    #[error("{0} already exists")]
    AlreadyExists(PathBuf),
    #[error("{0} is not a VM bundle: it has no {SPEC_FILE}")]
    NotABundle(PathBuf),
    #[error("{SPEC_FILE}: {0}")]
    Spec(#[from] SpecError),
    #[error("{0} is a symbolic link; bundles can't contain links")]
    Link(String),
    #[error("{0} is not a regular file")]
    NotAFile(String),
    #[error("{0} is missing")]
    Missing(String),
    #[error("{path}: {error}")]
    Disk { path: String, error: Qcow2Error },
    #[error("{path}: its backing file {backing:?} is not a relative name inside the bundle")]
    BackingOutside { path: String, backing: String },
    #[error("{path}: its backing file {backing:?} is not a snapshot of this disk")]
    UnexpectedBacking { path: String, backing: String },
    #[error("{path}: its backing file is {backing:?}, but its snapshot's image is {expected}")]
    WrongBacking {
        path: String,
        backing: String,
        expected: String,
    },
    #[error("{path} should be based on {expected}, its snapshot's image, but has no backing file")]
    MissingBacking { path: String, expected: String },
    #[error("{0} is used by more than one disk or snapshot")]
    SharedImage(String),
    #[error("{SNAPSHOTS_FILE}: {0}")]
    Snapshots(#[from] TreeError),
    #[error("snapshot {snapshot}: {SPEC_FILE}: {error}")]
    SnapshotSpec { snapshot: Uuid, error: SpecError },
    #[error("snapshot {0} belongs to another VM")]
    ForeignSnapshot(Uuid),
    #[error("{SUSPEND_INFO_FILE}: {0}")]
    SuspendInfo(String),
    #[error("another vmcraft process is changing this VM; try again when it has finished")]
    Busy,
    #[error("{JOURNAL_FILE}: {0}")]
    Journal(String),
    /// A record in a format this version doesn't read ([`vm_core::formats`]).
    #[error("{0}")]
    Format(String),
    #[error("an operation on this VM was interrupted; Check Files repairs it")]
    Interrupted,
    #[error("{0}: holds more than {MAX_TPM_FILES} files")]
    TooManyTpmFiles(String),
    #[error("{0:?} can't be used as a bundle folder name")]
    BadFolderName(String),
    #[error("a bundle's VM id can't change")]
    IdChanged,
    #[error("{MOVED_FILE}: {0}")]
    MovedAway(String),
}

/// Where a VM moved away to ([`MOVED_FILE`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovedAway {
    /// The format; this code writes and reads 1.
    pub version: u32,
    /// When it moved, in seconds since 1970-01-01 UTC.
    pub moved: u64,
    /// The package it was written to, as this host saw it.
    pub package: String,
}

impl MovedAway {
    pub const VERSION: u32 = 1;
}

/// Whether the bundle at `root` holds a VM moved to another host. Only looks for the
/// record (one `stat`), so it is cheap enough for every command's checks; a link is not
/// taken for one.
pub fn is_moved_away(root: &Path) -> bool {
    fs::symlink_metadata(root.join(MOVED_FILE)).is_ok_and(|m| m.is_file())
}

/// The record of a suspended VM's saved state ([`SUSPEND_MEMORY_FILE`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuspendInfo {
    /// The format; this code writes and reads 1.
    pub version: u32,
    /// When the state was saved, in seconds since 1970-01-01 UTC.
    pub saved: u64,
    /// The QEMU version (major, minor) that saved it: an older one can't load it.
    pub qemu: (u32, u32),
    /// The engine's device layout when it was saved (`engine::cmdline::DEVICE_LAYOUT`):
    /// the state loads only into the same devices. Records from before it was kept
    /// were saved with layout 1.
    #[serde(default = "first_layout")]
    pub devices: u32,
    /// The Hyper-V enlightenments a Windows VM was started with
    /// (`engine::cmdline::HYPERV_SET`): the state loads only with the same ones, so a
    /// resume keeps them. Records from before it was kept were saved with set 1.
    #[serde(default = "first_hyperv")]
    pub hyperv: u32,
}

/// The device layout of saved states recorded before layouts were.
pub fn first_layout() -> u32 {
    1
}

/// The Hyper-V enlightenment set of saved states recorded before sets were.
pub fn first_hyperv() -> u32 {
    1
}

impl SuspendInfo {
    pub const VERSION: u32 = 1;
}

fn io_error(path: &Path, error: &std::io::Error) -> BundleError {
    BundleError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}

/// An opened bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    root: PathBuf,
    spec: VmSpec,
}

impl Bundle {
    /// Creates a new bundle folder at `root` (which must not exist yet) with its spec and
    /// empty folders. Disk images are created separately, by the engine.
    pub fn create(root: &Path, spec: VmSpec) -> Result<Self, BundleError> {
        spec.validate()?;
        fs::create_dir(root).map_err(|e| match e.kind() {
            ErrorKind::AlreadyExists => BundleError::AlreadyExists(root.to_path_buf()),
            _ => io_error(root, &e),
        })?;
        let bundle = Self {
            root: root.to_path_buf(),
            spec,
        };
        let mut folders: Vec<PathBuf> = bundle
            .spec
            .disks
            .iter()
            .filter_map(|d| bundle.parent_folder(&d.file))
            .collect();
        if let Some(vars) = bundle.uefi_vars_path() {
            folders.extend(vars.parent().map(Path::to_path_buf));
        }
        folders.extend(bundle.tpm_dir());
        for folder in folders {
            fs::create_dir_all(&folder).map_err(|e| io_error(&folder, &e))?;
        }
        bundle.write_spec()?;
        Ok(bundle)
    }

    /// Opens the bundle at `root` and reads its spec. Files are checked separately by
    /// [`Bundle::verify_files`].
    pub fn open(root: &Path) -> Result<Self, BundleError> {
        let path = root.join(SPEC_FILE);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(BundleError::NotABundle(root.to_path_buf()));
            }
            Err(e) => return Err(io_error(&path, &e)),
        };
        if metadata.is_symlink() {
            return Err(BundleError::Link(SPEC_FILE.into()));
        }
        if !metadata.is_file() {
            return Err(BundleError::NotAFile(SPEC_FILE.into()));
        }
        let file = File::open(&path).map_err(|e| io_error(&path, &e))?;
        let mut text = String::new();
        file.take(
            u64::try_from(MAX_SPEC_LEN)
                .unwrap_or(u64::MAX)
                .saturating_add(1),
        )
        .read_to_string(&mut text)
        .map_err(|e| io_error(&path, &e))?;
        let spec = VmSpec::from_json(&text)?;
        Ok(Self {
            root: root.to_path_buf(),
            spec,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn spec(&self) -> &VmSpec {
        &self.spec
    }

    /// Replaces the spec, writing it safely (a crash leaves the old or the new spec,
    /// never half of one).
    pub fn save_spec(&mut self, spec: VmSpec) -> Result<(), BundleError> {
        spec.validate()?;
        if spec.id != self.spec.id {
            return Err(BundleError::IdChanged);
        }
        let previous = std::mem::replace(&mut self.spec, spec);
        if let Err(e) = self.write_spec() {
            self.spec = previous;
            return Err(e);
        }
        Ok(())
    }

    /// Where a bundle path lives on disk.
    pub fn path_of(&self, path: &BundlePath) -> PathBuf {
        path.parts()
            .fold(self.root.clone(), |acc, part| acc.join(part))
    }

    /// The UEFI variables file, if the VM uses UEFI.
    pub fn uefi_vars_path(&self) -> Option<PathBuf> {
        match self.spec.firmware {
            Firmware::Uefi { .. } => Some(self.path_of(&fixed_path(UEFI_VARS_FILE)?)),
            Firmware::Bios {} => None,
        }
    }

    /// The cloud-init seed, if the VM has one.
    pub fn seed_path(&self) -> Result<Option<PathBuf>, BundleError> {
        let seed = fixed(SEED_FILE)?;
        Ok(self.optional_file(&seed)?.then(|| self.path_of(&seed)))
    }

    /// What the seed says (`cloud-init/config.json`), if the VM has a seed.
    pub fn seed_config(&self) -> Result<Option<String>, BundleError> {
        self.read_text(&fixed(SEED_CONFIG_FILE)?, 64 * 1024)
    }

    /// Writes the cloud-init seed and its config, replacing any earlier ones. Both are
    /// readable by this user only.
    pub fn write_seed(&self, image: &[u8], config: &str) -> Result<(), BundleError> {
        for (name, bytes) in [(SEED_FILE, image), (SEED_CONFIG_FILE, config.as_bytes())] {
            self.write_private(name, bytes)?;
        }
        Ok(())
    }

    /// The unattended install's record (`install/windows.json`), while one is in progress.
    pub fn install_state(&self) -> Result<Option<String>, BundleError> {
        self.read_text(&fixed(INSTALL_FILE)?, 64 * 1024)
    }

    /// Writes the unattended install's record, replacing any earlier one; readable by
    /// this user only.
    pub fn write_install_state(&self, text: &str) -> Result<(), BundleError> {
        self.write_private(INSTALL_FILE, text.as_bytes())
    }

    /// Removes the unattended install's record, if there is one: the install is over.
    pub fn remove_install_state(&self) -> Result<(), BundleError> {
        self.remove_optional(INSTALL_FILE)
    }

    /// The generalize record (`install/generalize.json`), if there is one.
    pub fn generalize_state(&self) -> Result<Option<String>, BundleError> {
        self.read_text(&fixed(GENERALIZE_FILE)?, 64 * 1024)
    }

    /// Writes the generalize record, replacing any earlier one.
    pub fn write_generalize_state(&self, text: &str) -> Result<(), BundleError> {
        self.write_private(GENERALIZE_FILE, text.as_bytes())
    }

    /// Removes the generalize record, if there is one.
    pub fn remove_generalize_state(&self) -> Result<(), BundleError> {
        self.remove_optional(GENERALIZE_FILE)
    }

    /// Removes the bundle file `name`, if there is one.
    fn remove_optional(&self, name: &str) -> Result<(), BundleError> {
        let path = fixed(name)?;
        if self.optional_file(&path)? {
            let on_disk = self.path_of(&path);
            fs::remove_file(&on_disk).map_err(|e| io_error(&on_disk, &e))?;
        }
        Ok(())
    }

    /// Writes `bytes` to the bundle file `name` (one folder deep) through a temporary
    /// file, readable by this user only.
    fn write_private(&self, name: &str, bytes: &[u8]) -> Result<(), BundleError> {
        let path = self.root.join(name);
        if let Some(folder) = path.parent() {
            create_private_dir(folder).map_err(|e| io_error(folder, &e))?;
        }
        let temporary = path.with_extension("tmp");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options
            .open(&temporary)
            .map_err(|e| io_error(&temporary, &e))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| io_error(&temporary, &e))?;
        fs::rename(&temporary, &path).map_err(|e| io_error(&path, &e))?;
        Ok(())
    }

    /// The folder of the VM's logs ([`LOGS_DIR`]).
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join(LOGS_DIR)
    }

    /// The swtpm state folder, if the VM has a TPM.
    pub fn tpm_dir(&self) -> Option<PathBuf> {
        self.spec.tpm.then(|| self.root.join(TPM_DIR))
    }

    /// Checks every file the bundle uses and returns their bundle paths: the spec, each
    /// disk, the UEFI variables and the TPM state (when present), then the snapshot tree
    /// and each snapshot's spec, images, memory and state.
    ///
    /// Fails on the first problem: a symbolic link anywhere on a file's path, something
    /// other than a regular file, a missing disk, a qcow2 image with an external data
    /// file, an image used twice, or a backing file other than the image of the snapshot
    /// the tree says it is based on. So the backing chains QEMU follows are exactly the
    /// tree's, inside the bundle, finite and without loops.
    pub fn verify_files(&self) -> Result<Vec<BundlePath>, BundleError> {
        if self.optional_file(&fixed(JOURNAL_FILE)?)? {
            return Err(BundleError::Interrupted);
        }
        self.verify_core(None)
    }

    /// [`Bundle::verify_files`] for a bundle in the middle of deleting `snapshot`: the
    /// journal is expected, and an image based on the snapshot's may already be based on
    /// the snapshot's parent's instead (or on nothing, when the parent didn't have that
    /// disk), as deleting it leaves them one by one. Every other rule holds.
    pub fn verify_files_while_deleting(
        &self,
        snapshot: Uuid,
    ) -> Result<Vec<BundlePath>, BundleError> {
        self.verify_core(Some(snapshot))
    }

    fn verify_core(&self, deleting: Option<Uuid>) -> Result<Vec<BundlePath>, BundleError> {
        let mut files = Vec::new();
        let spec_file = fixed(SPEC_FILE)?;
        self.require_file(&spec_file)?;
        files.push(spec_file);

        let tree = self.snapshots()?;
        let specs = tree
            .snapshots()
            .iter()
            .map(|s| self.snapshot_spec(s.id))
            .collect::<Result<Vec<_>, _>>()?;
        // The image holding `disk` at `snapshot`, if that snapshot had the disk.
        let image_of = |snapshot: Option<Uuid>, disk: &str| -> Option<&BundlePath> {
            let at = tree
                .snapshots()
                .iter()
                .position(|s| Some(s.id) == snapshot)?;
            let disk = specs.get(at)?.disks.iter().find(|d| d.id == disk)?;
            Some(&disk.file)
        };
        // Every image belongs to one disk of the VM or of one snapshot: a frozen image
        // must never be the one the VM writes to.
        let mut seen = HashSet::new();
        for image in self
            .spec
            .disks
            .iter()
            .chain(specs.iter().flat_map(|spec| &spec.disks))
            .map(|disk| &disk.file)
        {
            if !seen.insert(image.as_str().to_ascii_lowercase()) {
                return Err(BundleError::SharedImage(image.to_string()));
            }
        }

        // While a snapshot is being deleted, the images based on it may already be based
        // on its parent's.
        let deleted_parent = deleting.map(|id| tree.get(id).and_then(|s| s.parent));
        // What `disk`'s image must be based on when its snapshot is `on`: that snapshot's
        // image of the disk, else the template disk of a linked clone, else nothing.
        let below = |on: Option<Uuid>, disk: &Disk| match image_of(on, &disk.id) {
            Some(image) => Below::Image(image),
            None => match &disk.base {
                Some(base) => Below::Template(template_marker(base)),
                None => Below::Nothing,
            },
        };
        let check = |image: &BundlePath, on: Option<Uuid>, disk: &Disk| {
            let result = self.check_image(image, &below(on, disk), false);
            match (result, deleted_parent) {
                // Already merged, or part-way: its header names a whole chain (`json:`)
                // until the merge renames it, which never opens what it names.
                (Err(_), Some(parent)) if on.is_some() && on == deleting => {
                    self.check_image(image, &below(parent, disk), true)
                }
                (result, _) => result,
            }
        };
        for disk in &self.spec.disks {
            check(&disk.file, tree.current(), disk)?;
            files.push(disk.file.clone());
        }
        self.state_files(None, &self.spec, &mut files)?;
        for seed in [SEED_FILE, SEED_CONFIG_FILE, INSTALL_FILE, GENERALIZE_FILE] {
            let seed = fixed(seed)?;
            if self.optional_file(&seed)? {
                files.push(seed);
            }
        }

        let tree_file = fixed(SNAPSHOTS_FILE)?;
        if self.optional_file(&tree_file)? {
            files.push(tree_file);
        }
        for (snapshot, spec) in tree.snapshots().iter().zip(&specs) {
            let folder = folder_of(snapshot.id)?;
            files.push(join(Some(&folder), SPEC_FILE)?);
            for disk in &spec.disks {
                check(&disk.file, snapshot.parent, disk)?;
                files.push(disk.file.clone());
            }
            if snapshot.memory {
                let memory = join(Some(&folder), MEMORY_FILE)?;
                self.require_file(&memory)?;
                files.push(memory);
            }
            self.state_files(Some(&folder), spec, &mut files)?;
        }
        if self.suspended()?.is_some() {
            let memory = fixed(SUSPEND_MEMORY_FILE)?;
            self.require_file(&memory)?;
            files.push(fixed(SUSPEND_INFO_FILE)?);
            files.push(memory);
        }
        Ok(files)
    }

    /// The saved state's record, when the VM is suspended. A memory file without a
    /// record is a suspend that never finished, and doesn't count.
    pub fn suspended(&self) -> Result<Option<SuspendInfo>, BundleError> {
        let path = fixed(SUSPEND_INFO_FILE)?;
        let Some(text) = self.read_text(&path, MAX_SUSPEND_INFO)? else {
            return Ok(None);
        };
        if text.len() as u64 > MAX_SUSPEND_INFO {
            return Err(BundleError::SuspendInfo("too large".into()));
        }
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| BundleError::SuspendInfo(e.to_string()))?;
        vm_core::formats::check_json(
            "The VM's saved state record",
            &value,
            "version",
            None,
            SuspendInfo::VERSION,
        )
        .map_err(BundleError::Format)?;
        let info: SuspendInfo =
            serde_json::from_value(value).map_err(|e| BundleError::SuspendInfo(e.to_string()))?;
        Ok(Some(info))
    }

    /// Where QEMU writes and reads a suspended VM's memory and device state.
    pub fn suspend_memory_path(&self) -> Option<PathBuf> {
        fixed_path(SUSPEND_MEMORY_FILE).map(|path| self.path_of(&path))
    }

    /// Makes the `suspend` folder, and removes a memory file left by a suspend that
    /// never finished, so QEMU can write a new one.
    pub fn prepare_suspend(&self) -> Result<PathBuf, BundleError> {
        if self.suspended()?.is_some() {
            return Err(BundleError::AlreadyExists(
                self.root.join(SUSPEND_INFO_FILE),
            ));
        }
        let memory = self
            .suspend_memory_path()
            .ok_or_else(|| BundleError::Missing(SUSPEND_MEMORY_FILE.into()))?;
        if let Some(folder) = memory.parent() {
            create_private_dir(folder).map_err(|e| io_error(folder, &e))?;
        }
        if self.optional_file(&fixed(SUSPEND_MEMORY_FILE)?)? {
            fs::remove_file(&memory).map_err(|e| io_error(&memory, &e))?;
        }
        Ok(memory)
    }

    /// Records the saved state as complete: from now on the VM is suspended.
    pub fn save_suspended(&self, info: &SuspendInfo) -> Result<(), BundleError> {
        self.require_file(&fixed(SUSPEND_MEMORY_FILE)?)?;
        let text = serde_json::to_string_pretty(info)
            .map_err(|e| BundleError::SuspendInfo(e.to_string()))?;
        self.write_atomic(SUSPEND_INFO_FILE, SUSPEND_INFO_TEMP_FILE, &text)
    }

    /// Drops the saved state: the record first, so the VM stops counting as suspended
    /// even if the memory file can't be removed.
    pub fn discard_suspended(&self) -> Result<(), BundleError> {
        for name in [SUSPEND_INFO_FILE, SUSPEND_MEMORY_FILE] {
            let path = self.path_of(&fixed(name)?);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(io_error(&path, &e)),
            }
        }
        Ok(())
    }

    /// Where the VM moved to, when it was moved to another host.
    pub fn moved_away(&self) -> Result<Option<MovedAway>, BundleError> {
        let path = fixed(MOVED_FILE)?;
        let Some(text) = self.read_text(&path, MAX_MOVED)? else {
            return Ok(None);
        };
        if text.len() as u64 > MAX_MOVED {
            return Err(BundleError::MovedAway("too large".into()));
        }
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| BundleError::MovedAway(e.to_string()))?;
        vm_core::formats::check_json(
            "The VM's moved-away record",
            &value,
            "version",
            None,
            MovedAway::VERSION,
        )
        .map_err(BundleError::Format)?;
        let moved: MovedAway =
            serde_json::from_value(value).map_err(|e| BundleError::MovedAway(e.to_string()))?;
        Ok(Some(moved))
    }

    /// Records that the VM moved to another host: from now on it can't start here.
    pub fn mark_moved_away(&self, moved: &MovedAway) -> Result<(), BundleError> {
        let text = serde_json::to_string_pretty(moved)
            .map_err(|e| BundleError::MovedAway(e.to_string()))?;
        self.write_atomic(MOVED_FILE, MOVED_TEMP_FILE, &text)
    }

    /// Takes the move back: the VM is this host's again.
    pub fn clear_moved_away(&self) -> Result<(), BundleError> {
        let path = self.path_of(&fixed(MOVED_FILE)?);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_error(&path, &e)),
        }
    }

    /// Each disk's chain of images, in spec order: the VM's own image first, then the
    /// image of each snapshot its state descends from, down to the base. Worked out from
    /// the snapshot tree, never from the names stored in the images, so the launcher can
    /// hand QEMU every layer itself. A disk's chain ends at the first snapshot that
    /// didn't have the disk. Call [`Bundle::verify_files`] first: it checks that the
    /// images' own backing names agree.
    pub fn disk_chains(&self) -> Result<Vec<Vec<BundlePath>>, BundleError> {
        let tree = self.snapshots()?;
        let mut chains: Vec<Vec<BundlePath>> = self
            .spec
            .disks
            .iter()
            .map(|disk| vec![disk.file.clone()])
            .collect();
        // Which chains are still going: a disk the snapshot lacks ends its chain there.
        let mut open: Vec<bool> = vec![true; chains.len()];
        if let Some(current) = tree.current() {
            for snapshot in tree.ancestors(current) {
                let spec = self.snapshot_spec(snapshot.id)?;
                for ((disk, chain), going) in self.spec.disks.iter().zip(&mut chains).zip(&mut open)
                {
                    if !*going {
                        continue;
                    }
                    match spec.disks.iter().find(|d| d.id == disk.id) {
                        Some(frozen) => chain.push(frozen.file.clone()),
                        None => *going = false,
                    }
                }
            }
        }
        Ok(chains)
    }

    /// The bundle's snapshot tree; empty when it has none.
    pub fn snapshots(&self) -> Result<SnapshotTree, BundleError> {
        let path = fixed(SNAPSHOTS_FILE)?;
        match self.read_text(&path, snapshots::MAX_TREE_FILE)? {
            None => Ok(SnapshotTree::default()),
            Some(text) => Ok(SnapshotTree::from_json(&text)?),
        }
    }

    /// Replaces the snapshot tree, writing it safely (a crash leaves the old or the new
    /// tree, never half of one).
    pub fn save_snapshots(&self, tree: &SnapshotTree) -> Result<(), BundleError> {
        tree.validate()?;
        self.write_atomic(SNAPSHOTS_FILE, SNAPSHOTS_TEMP_FILE, &tree.to_json()?)
    }

    /// The spec saved with snapshot `id`: the VM's settings at that moment, whose disks
    /// name the snapshot's frozen images.
    pub fn snapshot_spec(&self, id: Uuid) -> Result<VmSpec, BundleError> {
        let path = join(Some(&folder_of(id)?), SPEC_FILE)?;
        let limit = u64::try_from(MAX_SPEC_LEN).unwrap_or(u64::MAX);
        let text = self
            .read_text(&path, limit)?
            .ok_or_else(|| BundleError::Missing(path.to_string()))?;
        let spec = VmSpec::from_json(&text).map_err(|error| BundleError::SnapshotSpec {
            snapshot: id,
            error,
        })?;
        if spec.id != self.spec.id {
            return Err(BundleError::ForeignSnapshot(id));
        }
        Ok(spec)
    }

    /// Where snapshot `id`'s folder is on disk.
    pub fn snapshot_dir(&self, id: Uuid) -> Option<PathBuf> {
        snapshot_folder(id).map(|folder| self.path_of(&folder))
    }

    /// Checks the image at `image`: a regular qcow2 file backed by exactly what `below`
    /// says. With `merging`, a whole-chain name (`json:`) is accepted too: a snapshot
    /// deletion leaves one for a moment on an image of a linked clone.
    fn check_image(
        &self,
        image: &BundlePath,
        below: &Below<'_>,
        merging: bool,
    ) -> Result<(), BundleError> {
        self.require_file(image)?;
        let header = read_header(&self.path_of(image)).map_err(|error| BundleError::Disk {
            path: image.to_string(),
            error,
        })?;
        let path = image.to_string();
        let expected = || match below {
            Below::Nothing => String::new(),
            Below::Image(expected) => expected.to_string(),
            Below::Template(marker) => marker.clone(),
        };
        match (header.backing_file, below) {
            (None, Below::Nothing) => Ok(()),
            (None, _) => Err(BundleError::MissingBacking {
                path,
                expected: expected(),
            }),
            (Some(backing), _) if merging && backing.starts_with("json:") => Ok(()),
            (Some(backing), Below::Template(marker)) => {
                if backing == *marker {
                    Ok(())
                } else {
                    Err(BundleError::WrongBacking {
                        path,
                        backing,
                        expected: expected(),
                    })
                }
            }
            (Some(backing), below) => {
                let Some(resolved) = resolve_backing(image, &backing) else {
                    return Err(BundleError::BackingOutside { path, backing });
                };
                match below {
                    Below::Image(expected) if **expected == resolved => Ok(()),
                    Below::Nothing => Err(BundleError::UnexpectedBacking { path, backing }),
                    _ => Err(BundleError::WrongBacking {
                        path,
                        backing,
                        expected: expected(),
                    }),
                }
            }
        }
    }

    /// Adds the UEFI variables and TPM state `spec` uses, in `folder` (the bundle's top
    /// folder when `None`), to `files`. Both are optional: a VM that never ran has none.
    fn state_files(
        &self,
        folder: Option<&BundlePath>,
        spec: &VmSpec,
        files: &mut Vec<BundlePath>,
    ) -> Result<(), BundleError> {
        if matches!(spec.firmware, Firmware::Uefi { .. }) {
            let vars = join(folder, UEFI_VARS_FILE)?;
            if self.optional_file(&vars)? {
                files.push(vars);
            }
        }
        if spec.tpm {
            files.extend(self.tpm_files(&join(folder, TPM_DIR)?)?);
        }
        Ok(())
    }

    /// The text of `path`, read up to one byte past `limit` (the parsers refuse what is
    /// longer); `None` when there is no such file.
    fn read_text(&self, path: &BundlePath, limit: u64) -> Result<Option<String>, BundleError> {
        if !self.optional_file(path)? {
            return Ok(None);
        }
        let on_disk = self.path_of(path);
        let file = File::open(&on_disk).map_err(|e| io_error(&on_disk, &e))?;
        let mut text = String::new();
        file.take(limit.saturating_add(1))
            .read_to_string(&mut text)
            .map_err(|e| io_error(&on_disk, &e))?;
        Ok(Some(text))
    }

    fn parent_folder(&self, path: &BundlePath) -> Option<PathBuf> {
        self.path_of(path).parent().map(Path::to_path_buf)
    }

    /// The metadata of `path`, after checking nothing on the way to it is a link.
    fn metadata(&self, path: &BundlePath) -> Result<Option<Metadata>, BundleError> {
        let mut on_disk = self.root.clone();
        let mut so_far = String::new();
        let mut last = None;
        for part in path.parts() {
            on_disk.push(part);
            if !so_far.is_empty() {
                so_far.push('/');
            }
            so_far.push_str(part);
            let metadata = match fs::symlink_metadata(&on_disk) {
                Ok(m) => m,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(io_error(&on_disk, &e)),
            };
            if metadata.is_symlink() {
                return Err(BundleError::Link(so_far));
            }
            last = Some(metadata);
        }
        Ok(last)
    }

    fn require_file(&self, path: &BundlePath) -> Result<(), BundleError> {
        if self.optional_file(path)? {
            Ok(())
        } else {
            Err(BundleError::Missing(path.to_string()))
        }
    }

    /// Whether `path` exists as a regular file; anything else there is an error.
    fn optional_file(&self, path: &BundlePath) -> Result<bool, BundleError> {
        match self.metadata(path)? {
            None => Ok(false),
            Some(m) if m.is_file() => Ok(true),
            Some(_) => Err(BundleError::NotAFile(path.to_string())),
        }
    }

    fn tpm_files(&self, dir: &BundlePath) -> Result<Vec<BundlePath>, BundleError> {
        match self.metadata(dir)? {
            None => return Ok(Vec::new()),
            Some(m) if m.is_dir() => {}
            Some(_) => return Err(BundleError::NotAFile(dir.to_string())),
        }
        let on_disk = self.path_of(dir);
        let entries = fs::read_dir(&on_disk).map_err(|e| io_error(&on_disk, &e))?;
        let mut files = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| io_error(&on_disk, &e))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let path = BundlePath::new(&format!("{dir}/{name}"))
                .map_err(|_| BundleError::NotAFile(format!("{dir}/{name}")))?;
            self.require_file(&path)?;
            files.push(path);
            if files.len() > MAX_TPM_FILES {
                return Err(BundleError::TooManyTpmFiles(dir.to_string()));
            }
        }
        files.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        Ok(files)
    }

    fn write_spec(&self) -> Result<(), BundleError> {
        self.write_atomic(SPEC_FILE, SPEC_TEMP_FILE, &self.spec.to_json()?)
    }

    /// Writes `text` to the top-level file `name` through `temp` and a rename.
    fn write_atomic(&self, name: &str, temp: &str, text: &str) -> Result<(), BundleError> {
        let temp = self.root.join(temp);
        match fs::remove_file(&temp) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(&temp, &e)),
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| io_error(&temp, &e))?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| io_error(&temp, &e))?;
        let path = self.root.join(name);
        fs::rename(&temp, &path).map_err(|e| io_error(&path, &e))
    }
}

/// Makes `folder` (one level) open to this user only: it will hold guest memory.
fn create_private_dir(folder: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match builder.create(folder) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

/// One of the bundle's fixed paths, as a result.
fn fixed(path: &str) -> Result<BundlePath, BundleError> {
    fixed_path(path).ok_or_else(|| BundleError::Missing(path.to_owned()))
}

/// `rest` inside `folder`, or at the top of the bundle when `folder` is `None`.
fn join(folder: Option<&BundlePath>, rest: &str) -> Result<BundlePath, BundleError> {
    match folder {
        None => fixed(rest),
        Some(folder) => fixed(&format!("{folder}/{rest}")),
    }
}

fn folder_of(id: Uuid) -> Result<BundlePath, BundleError> {
    snapshot_folder(id).ok_or_else(|| BundleError::Missing(format!("{SNAPSHOTS_DIR}/{id}")))
}

/// One of the bundle's fixed paths. They are constants, so this only fails if one of
/// them is edited into something invalid, which the tests catch.
fn fixed_path(path: &str) -> Option<BundlePath> {
    BundlePath::new(path).ok()
}

/// Where a backing file name stored in the image at `image` points, if inside the
/// bundle. QEMU reads a relative name from the image's own folder; anything absolute,
/// with `..`, or with a protocol prefix such as `nbd:` or `json:` is refused.
fn resolve_backing(image: &BundlePath, backing: &str) -> Option<BundlePath> {
    let folder = image.as_str().rsplit_once('/').map(|(folder, _)| folder);
    let joined = match folder {
        Some(folder) => format!("{folder}/{backing}"),
        None => backing.to_owned(),
    };
    BundlePath::new(&joined).ok()
}

/// What an image must be based on.
enum Below<'a> {
    Nothing,
    /// An image in the bundle.
    Image(&'a BundlePath),
    /// A template's disk, by its marker ([`template_marker`]).
    Template(String),
}

/// The backing name a linked clone's lowest image stores in place of a file name:
/// `template:<template id>/<disk id>`. QEMU reads it as an unknown protocol, so a tool
/// that follows image headers fails on it instead of finding some other file; vmcraft
/// hands QEMU the template's images itself.
pub fn template_marker(base: &TemplateDisk) -> String {
    format!("template:{}/{}", base.template.hyphenated(), base.disk)
}

/// A folder name for a new bundle, made from the VM's name: characters other hosts
/// refuse become `_`, and the bundle extension is added.
pub fn folder_name_for(vm_name: &str) -> String {
    let cleaned: String = vm_name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(100)
        .collect();
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']);
    let candidate = format!("{cleaned}.{BUNDLE_EXTENSION}");
    if cleaned.is_empty() || BundlePath::new(&candidate).is_err() {
        format!("vm.{BUNDLE_EXTENSION}")
    } else {
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fixed_paths_are_valid() {
        for path in [
            SPEC_FILE,
            UEFI_VARS_FILE,
            TPM_DIR,
            SPEC_TEMP_FILE,
            SNAPSHOTS_FILE,
            SNAPSHOTS_TEMP_FILE,
            SNAPSHOTS_DIR,
            SUSPEND_MEMORY_FILE,
            SUSPEND_INFO_FILE,
            SUSPEND_INFO_TEMP_FILE,
        ] {
            assert!(fixed_path(path).is_some(), "{path}");
        }
    }

    #[test]
    fn backing_files_resolve_from_the_image_folder() {
        let image = BundlePath::new("disks/disk0.qcow2").unwrap();
        assert_eq!(
            resolve_backing(&image, "base.qcow2").unwrap().as_str(),
            "disks/base.qcow2"
        );
        let top = BundlePath::new("disk0.qcow2").unwrap();
        assert_eq!(
            resolve_backing(&top, "base.qcow2").unwrap().as_str(),
            "base.qcow2"
        );
        for backing in [
            "/etc/shadow",
            "../outside.qcow2",
            "nbd://evil.example/x",
            "json:{\"file\":\"/etc/shadow\"}",
            "C:\\Windows\\x",
            "",
        ] {
            assert_eq!(resolve_backing(&image, backing), None, "{backing:?}");
        }
    }

    #[test]
    fn folder_names_come_from_vm_names() {
        assert_eq!(folder_name_for("Windows 11"), "Windows 11.vmcraft");
        assert_eq!(folder_name_for("a/b:c"), "a_b_c.vmcraft");
        assert_eq!(folder_name_for("  spaced.  "), "spaced.vmcraft");
        for odd in ["", "..", "CON", "   "] {
            assert_eq!(folder_name_for(odd), "vm.vmcraft", "{odd:?}");
        }
        assert_eq!(
            folder_name_for(&"x".repeat(500)).len(),
            100 + ".vmcraft".len()
        );
    }
}
