//! VM bundles: the folder that holds one virtual machine.
//!
//! ```text
//! Windows 11.vmcraft/
//!   vm.json                 the VM spec (see the `spec` crate)
//!   disks/disk0.qcow2       disks, at the paths the spec names
//!   nvram/uefi-vars.fd      UEFI variables, for UEFI VMs
//!   tpm/                    swtpm state, for VMs with a TPM
//! ```
//!
//! A bundle is what moves between hosts, so its contents are hostile until checked:
//! [`Bundle::verify_files`] refuses symbolic links, anything that isn't a regular file,
//! and qcow2 images whose backing or data files would lead QEMU outside the bundle.
//! [`import`] copies a checked bundle into a folder the user chose and never writes
//! anywhere else.

mod import;
mod qcow2;

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use spec::{BundlePath, Firmware, MAX_SPEC_LEN, SpecError, VmSpec};
use vm_core::branding::BUNDLE_EXTENSION;

pub use import::import;
pub use qcow2::{Header, Qcow2Error, parse_header, read_header};

/// The spec's file name in the bundle.
pub const SPEC_FILE: &str = "vm.json";
/// The UEFI variables file, for UEFI VMs.
pub const UEFI_VARS_FILE: &str = "nvram/uefi-vars.fd";
/// The swtpm state folder, for VMs with a TPM.
pub const TPM_DIR: &str = "tpm";

const SPEC_TEMP_FILE: &str = "vm.json.tmp";
const MAX_TPM_FILES: usize = 64;
const MAX_BACKING_DEPTH: usize = 16;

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
    #[error("{path}: its backing file {backing:?} is outside the bundle")]
    BackingOutside { path: String, backing: String },
    #[error("{0}: the chain of backing files is longer than {MAX_BACKING_DEPTH}")]
    BackingTooDeep(String),
    #[error("{TPM_DIR}: holds more than {MAX_TPM_FILES} files")]
    TooManyTpmFiles,
    #[error("{0:?} can't be used as a bundle folder name")]
    BadFolderName(String),
    #[error("a bundle's VM id can't change")]
    IdChanged,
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

    /// The swtpm state folder, if the VM has a TPM.
    pub fn tpm_dir(&self) -> Option<PathBuf> {
        self.spec.tpm.then(|| self.root.join(TPM_DIR))
    }

    /// Checks every file the bundle uses and returns their bundle paths: the spec, each
    /// disk and its backing files, the UEFI variables and the TPM state (when present).
    ///
    /// Fails on the first problem: a symbolic link anywhere on a file's path, something
    /// other than a regular file, a missing disk, or a qcow2 image that would make QEMU
    /// open a file outside the bundle.
    pub fn verify_files(&self) -> Result<Vec<BundlePath>, BundleError> {
        let mut files = Vec::new();
        let spec_file = fixed_path(SPEC_FILE).ok_or(BundleError::Missing(SPEC_FILE.into()))?;
        self.require_file(&spec_file)?;
        files.push(spec_file);

        for disk in &self.spec.disks {
            let mut current = disk.file.clone();
            for depth in 0.. {
                if depth >= MAX_BACKING_DEPTH {
                    return Err(BundleError::BackingTooDeep(disk.file.to_string()));
                }
                self.require_file(&current)?;
                let header =
                    read_header(&self.path_of(&current)).map_err(|error| BundleError::Disk {
                        path: current.to_string(),
                        error,
                    })?;
                if !files.contains(&current) {
                    files.push(current.clone());
                }
                let Some(backing) = header.backing_file else {
                    break;
                };
                current = resolve_backing(&current, &backing).ok_or_else(|| {
                    BundleError::BackingOutside {
                        path: current.to_string(),
                        backing: backing.clone(),
                    }
                })?;
            }
        }

        if self.uefi_vars_path().is_some()
            && let Some(vars) = fixed_path(UEFI_VARS_FILE)
            && self.optional_file(&vars)?
        {
            files.push(vars);
        }
        if self.spec.tpm {
            files.extend(self.tpm_files()?);
        }
        Ok(files)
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

    fn tpm_files(&self) -> Result<Vec<BundlePath>, BundleError> {
        let dir = fixed_path(TPM_DIR).ok_or(BundleError::Missing(TPM_DIR.into()))?;
        match self.metadata(&dir)? {
            None => return Ok(Vec::new()),
            Some(m) if m.is_dir() => {}
            Some(_) => return Err(BundleError::NotAFile(TPM_DIR.into())),
        }
        let on_disk = self.path_of(&dir);
        let entries = fs::read_dir(&on_disk).map_err(|e| io_error(&on_disk, &e))?;
        let mut files = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| io_error(&on_disk, &e))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let path = BundlePath::new(&format!("{TPM_DIR}/{name}"))
                .map_err(|_| BundleError::NotAFile(format!("{TPM_DIR}/{name}")))?;
            self.require_file(&path)?;
            files.push(path);
            if files.len() > MAX_TPM_FILES {
                return Err(BundleError::TooManyTpmFiles);
            }
        }
        files.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        Ok(files)
    }

    fn write_spec(&self) -> Result<(), BundleError> {
        let text = self.spec.to_json()?;
        let temp = self.root.join(SPEC_TEMP_FILE);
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
        let path = self.root.join(SPEC_FILE);
        fs::rename(&temp, &path).map_err(|e| io_error(&path, &e))
    }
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
        for path in [SPEC_FILE, UEFI_VARS_FILE, TPM_DIR, SPEC_TEMP_FILE] {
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
