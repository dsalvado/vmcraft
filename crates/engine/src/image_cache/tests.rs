#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::os::unix::fs::MetadataExt as _;

use super::*;
use crate::catalog::find;

const DEBIAN: &str = "debian-13";
const NAME: &str = "debian-13-genericcloud-amd64.qcow2";

/// Puts a verified Debian 13 image of `bytes` in `cache`, as a download would.
fn cached(cache: &Path, bytes: &[u8]) -> PathBuf {
    let os = find(DEBIAN).unwrap();
    let image = os.cloud_image.unwrap();
    let folder = cache.join(os.id);
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join(image_name(&image));
    fs::write(&path, bytes).unwrap();
    let hash = hash_file(&path, image.checksum).unwrap();
    fs::write(record_path(&folder, &image), record_text(&image, &hash)).unwrap();
    fs::write(folder.join(".lock"), b"").unwrap();
    path
}

#[test]
fn images_are_listed_and_removed() {
    let cache = tempfile::tempdir().unwrap();
    assert!(list(cache.path()).is_empty());
    let path = cached(cache.path(), &[7; 5000]);
    let listed = list(cache.path());
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].os.id, &listed[0].path, listed[0].bytes),
        (DEBIAN, &path, 5000)
    );

    let os = find(DEBIAN).unwrap();
    assert_eq!(remove(os, cache.path()), Ok(5000));
    assert!(list(cache.path()).is_empty());
    assert!(
        !cache.path().join(DEBIAN).exists(),
        "the empty folder goes too"
    );
    assert!(
        remove(os, cache.path())
            .unwrap_err()
            .contains("no downloaded image")
    );
    let windows = find("windows-11").unwrap();
    assert!(remove(windows, cache.path()).unwrap_err().contains("ISO"));
}

#[test]
fn an_image_is_archived_and_brought_back() {
    let cache = tempfile::tempdir().unwrap();
    let backup = tempfile::tempdir().unwrap();
    let os = find(DEBIAN).unwrap();
    cached(cache.path(), b"debian image");
    let archived = archive(os, cache.path(), backup.path()).unwrap();
    assert_eq!(archived, backup.path().join(NAME));
    assert_eq!(fs::read(&archived).unwrap(), b"debian image");
    assert!(backup.path().join(format!("{NAME}.verified")).is_file());
    assert!(list(cache.path()).is_empty(), "its space is freed");
    assert!(!cache.path().join(DEBIAN).exists());

    let restored = restore(os, cache.path(), backup.path()).unwrap();
    assert_eq!(crate::download::cached(os, cache.path()), Some(restored));
    assert!(!archived.exists());
    assert!(!backup.path().join(format!("{NAME}.verified")).exists());

    // Not over one already there, and not into a folder that isn't there.
    archive(os, cache.path(), backup.path()).unwrap();
    cached(cache.path(), b"debian image");
    let twice = archive(os, cache.path(), backup.path()).unwrap_err();
    assert!(twice.contains("there already"), "{twice}");
    let back = restore(os, cache.path(), backup.path()).unwrap_err();
    assert!(back.contains("there already"), "{back}");
    let nowhere = archive(os, cache.path(), &backup.path().join("missing")).unwrap_err();
    assert!(nowhere.contains("isn't a folder"), "{nowhere}");
}

#[test]
fn a_changed_backup_is_refused() {
    let cache = tempfile::tempdir().unwrap();
    let backup = tempfile::tempdir().unwrap();
    let os = find(DEBIAN).unwrap();
    cached(cache.path(), b"debian image");
    let archived = archive(os, cache.path(), backup.path()).unwrap();
    fs::write(&archived, b"something else").unwrap();
    let refused = restore(os, cache.path(), backup.path()).unwrap_err();
    assert!(refused.contains("doesn't match"), "{refused}");
    assert!(archived.exists(), "left where it was");
    assert!(list(cache.path()).is_empty());

    // A broken record too.
    fs::write(backup.path().join(format!("{NAME}.verified")), "md5:00").unwrap();
    let refused = restore(os, cache.path(), backup.path()).unwrap_err();
    assert!(refused.contains("isn't a record"), "{refused}");
}

#[test]
fn the_whole_cache_moves() {
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    cached(from.path(), b"debian image");
    let moved = move_all(from.path(), to.path());
    assert_eq!(moved.moved, [DEBIAN]);
    assert!(moved.left.is_empty());
    assert!(list(from.path()).is_empty());
    assert_eq!(list(to.path()).len(), 1);

    // One already at the new place stays where it was, and says why.
    cached(from.path(), b"another");
    let moved = move_all(from.path(), to.path());
    assert!(moved.moved.is_empty());
    assert!(moved.left[0].1.contains("there already"));
    assert_eq!(list(from.path()).len(), 1);
}

/// Across file systems the image is copied, checked, and only then deleted. Needs a
/// second file system: /dev/shm, when the temporary folder isn't on it.
#[test]
fn moving_across_file_systems_copies_and_checks() {
    let cache = tempfile::tempdir().unwrap();
    let shm = Path::new("/dev/shm");
    let other = shm.is_dir()
        && fs::metadata(shm).unwrap().dev() != fs::metadata(cache.path()).unwrap().dev();
    if !other {
        eprintln!("no second file system: skipped");
        return;
    }
    let backup = tempfile::tempdir_in(shm).unwrap();
    let os = find(DEBIAN).unwrap();
    let original = cached(cache.path(), &[3; 100_000]);
    let archived = archive(os, cache.path(), backup.path()).unwrap();
    assert_eq!(fs::read(&archived).unwrap(), vec![3; 100_000]);
    assert!(!original.exists());
    assert!(!backup.path().join(format!("{NAME}.copying")).exists());

    // Changed while away: the copy back is checked first and refused.
    fs::write(&archived, [4; 100_000]).unwrap();
    assert!(restore(os, cache.path(), backup.path()).is_err());
    assert!(list(cache.path()).is_empty());

    // Unchanged: copied back and checked.
    fs::write(&archived, [3; 100_000]).unwrap();
    let restored = restore(os, cache.path(), backup.path()).unwrap();
    assert_eq!(fs::read(restored).unwrap(), vec![3; 100_000]);
    assert!(!archived.exists());
}
