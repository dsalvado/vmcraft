//! Copying a bundle from elsewhere (another host, a USB stick, a download) into a folder
//! the user chose.

use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use spec::BundlePath;

use crate::{Bundle, BundleError, io_error};

/// Copies the bundle at `source` to a new folder `folder_name` inside `destination`.
///
/// The source is checked first ([`Bundle::verify_files`]) and only the files it lists
/// are copied, so stray files, links and anything else in the source folder stay
/// behind. Every write goes to a new file under a staging folder inside `destination`,
/// which is renamed into place once all copies succeed; on failure it is removed, so an
/// import either completes or leaves nothing behind.
pub fn import(source: &Path, destination: &Path, folder_name: &str) -> Result<Bundle, BundleError> {
    let name = BundlePath::new(folder_name)
        .ok()
        .filter(|p| p.parts().count() == 1)
        .ok_or_else(|| BundleError::BadFolderName(folder_name.to_owned()))?;
    let target = destination.join(name.as_str());
    if fs::symlink_metadata(&target).is_ok() {
        return Err(BundleError::AlreadyExists(target));
    }

    let from = Bundle::open(source)?;
    let files = from.verify_files()?;

    let staging = destination.join(format!(".{name}.importing"));
    fs::create_dir(&staging).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => BundleError::AlreadyExists(staging.clone()),
        _ => io_error(&staging, &e),
    })?;
    if let Err(e) = copy_files(&from, &staging, &files) {
        // Best effort: the staging folder is ours, made above.
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }
    if let Err(e) = fs::rename(&staging, &target) {
        let _ = fs::remove_dir_all(&staging);
        return Err(io_error(&target, &e));
    }
    Bundle::open(&target)
}

fn copy_files(from: &Bundle, staging: &Path, files: &[BundlePath]) -> Result<(), BundleError> {
    for file in files {
        let target: PathBuf = file
            .parts()
            .fold(staging.to_path_buf(), |acc, part| acc.join(part));
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| io_error(parent, &e))?;
        }
        let source_path = from.path_of(file);
        let mut source = open_no_follow(&source_path).map_err(|e| io_error(&source_path, &e))?;
        // Checked again on the open file, in case it changed since verify_files.
        let is_file = source
            .metadata()
            .map_err(|e| io_error(&source_path, &e))?
            .is_file();
        if !is_file {
            return Err(BundleError::NotAFile(file.to_string()));
        }
        let mut copy = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|e| io_error(&target, &e))?;
        std::io::copy(&mut source, &mut copy).map_err(|e| io_error(&target, &e))?;
        copy.sync_all().map_err(|e| io_error(&target, &e))?;
    }
    Ok(())
}

/// Opens a file for reading, refusing it if it is (now) a symbolic link, so a file
/// swapped for a link after `verify_files` checked it can't redirect the copy.
#[cfg(unix)]
fn open_no_follow(path: &std::path::Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(not(unix))]
fn open_no_follow(path: &std::path::Path) -> std::io::Result<File> {
    // Windows hosts (v1.1) will use FILE_FLAG_OPEN_REPARSE_POINT here.
    File::open(path)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_refused_when_opened() {
        let dir = tempfile::TempDir::new().unwrap();
        let real = dir.path().join("real");
        let link = dir.path().join("link");
        fs::write(&real, b"secret").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(open_no_follow(&real).is_ok());
        assert!(open_no_follow(&link).is_err());
    }
}
