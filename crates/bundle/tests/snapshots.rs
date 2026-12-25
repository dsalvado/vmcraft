//! Bundles with snapshots: the tree, each snapshot's folder, and the backing chains
//! `verify_files` accepts only when the tree explains them.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::fs;

use bundle::{Bundle, BundleError, SNAPSHOTS_FILE, Snapshot, SnapshotTree, TreeError, import};
use spec::{BundlePath, VmSpec};
use tempfile::TempDir;
use uuid::Uuid;

const SPEC: &str = include_str!("../../spec/tests/data/v1-windows-11.json");
const PLAIN: &[u8] = include_bytes!("data/plain-v3.qcow2");

fn id(n: u8) -> Uuid {
    Uuid::from_bytes([n; 16])
}

fn snapshot(n: u8, parent: Option<u8>, memory: bool) -> Snapshot {
    Snapshot {
        id: id(n),
        parent: parent.map(id),
        name: format!("Snapshot {n}"),
        description: "Before updates".into(),
        created: 1_765_000_000,
        memory,
        devices: 2,
        hyperv: 1,
        qemu: None,
    }
}

/// A qcow2 image whose backing file is `backing`, as `qemu-img create -b` writes it.
fn image_on(backing: &str) -> Vec<u8> {
    let mut image = PLAIN.to_vec();
    let at = 512;
    image[8..16].copy_from_slice(&u64::try_from(at).unwrap().to_be_bytes());
    image[16..20].copy_from_slice(&u32::try_from(backing.len()).unwrap().to_be_bytes());
    image[at..at + backing.len()].copy_from_slice(backing.as_bytes());
    image
}

/// `spec` with disk0 at `image`.
fn with_disk(spec: &VmSpec, image: &str) -> VmSpec {
    let mut spec = spec.clone();
    spec.disks[0].file = BundlePath::new(image).unwrap();
    spec
}

/// Writes snapshot `n`'s spec: the VM's as it is now, with disk0 frozen at `image`.
fn write_snapshot_spec(bundle: &Bundle, n: u8, image: &str) {
    let folder = bundle.snapshot_dir(id(n)).unwrap();
    fs::create_dir_all(&folder).unwrap();
    let spec = with_disk(bundle.spec(), image);
    fs::write(folder.join("vm.json"), spec.to_json().unwrap()).unwrap();
}

fn folder(n: u8) -> String {
    format!("snapshots/{}", id(n))
}

/// A VM with two snapshots in a line, as taking them leaves it:
///
/// ```text
/// S1  disks/disk0.qcow2                         (root, no backing file)
/// S2  disks/disk0-1.qcow2 on disk0.qcow2        (with memory)
/// now disks/disk0-2.qcow2 on disk0-1.qcow2      (current: S2)
/// ```
fn line() -> (TempDir, Bundle) {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("vm.vmcraft");
    let first: VmSpec = VmSpec::from_json(SPEC).unwrap();
    let mut bundle = Bundle::create(&root, first).unwrap();
    let disks = root.join("disks");
    fs::write(disks.join("disk0.qcow2"), PLAIN).unwrap();
    fs::write(disks.join("disk0-1.qcow2"), image_on("disk0.qcow2")).unwrap();
    fs::write(disks.join("disk0-2.qcow2"), image_on("disk0-1.qcow2")).unwrap();

    write_snapshot_spec(&bundle, 1, "disks/disk0.qcow2");
    fs::create_dir_all(root.join(folder(1)).join("nvram")).unwrap();
    fs::write(root.join(folder(1)).join("nvram/uefi-vars.fd"), b"vars 1").unwrap();
    write_snapshot_spec(&bundle, 2, "disks/disk0-1.qcow2");
    fs::write(root.join(folder(2)).join("memory.state"), b"ram").unwrap();
    fs::create_dir_all(root.join(folder(2)).join("tpm")).unwrap();
    fs::write(root.join(folder(2)).join("tpm/tpm2-00.permall"), b"tpm 2").unwrap();

    let mut tree = SnapshotTree::default();
    tree.take(snapshot(1, None, false)).unwrap();
    tree.take(snapshot(2, Some(1), true)).unwrap();
    bundle.save_snapshots(&tree).unwrap();
    let now = with_disk(bundle.spec(), "disks/disk0-2.qcow2");
    bundle.save_spec(now).unwrap();
    fs::write(root.join("nvram/uefi-vars.fd"), b"vars now").unwrap();
    (dir, bundle)
}

fn names(files: &[BundlePath]) -> Vec<String> {
    files.iter().map(ToString::to_string).collect()
}

#[test]
fn a_snapshot_line_verifies_and_lists_every_file() {
    let (_dir, bundle) = line();
    fs::write(bundle.root().join(folder(2)).join("notes.txt"), b"stray").unwrap();
    assert_eq!(
        names(&bundle.verify_files().unwrap()),
        [
            "vm.json".to_owned(),
            "disks/disk0-2.qcow2".into(),
            "nvram/uefi-vars.fd".into(),
            "snapshots.json".into(),
            format!("{}/vm.json", folder(1)),
            "disks/disk0.qcow2".into(),
            format!("{}/nvram/uefi-vars.fd", folder(1)),
            format!("{}/vm.json", folder(2)),
            "disks/disk0-1.qcow2".into(),
            format!("{}/memory.state", folder(2)),
            format!("{}/tpm/tpm2-00.permall", folder(2)),
        ]
    );
}

#[test]
fn a_reverted_vm_branches_from_its_snapshot() {
    // Back at S1: the VM's new image is based on S1's, as S2's is.
    let (_dir, mut bundle) = line();
    let mut tree = bundle.snapshots().unwrap();
    tree.set_current(Some(id(1))).unwrap();
    bundle.save_snapshots(&tree).unwrap();
    let root = bundle.root().to_owned();
    fs::write(root.join("disks/disk0-3.qcow2"), image_on("disk0.qcow2")).unwrap();
    fs::remove_file(root.join("disks/disk0-2.qcow2")).unwrap();
    let now = with_disk(bundle.spec(), "disks/disk0-3.qcow2");
    bundle.save_spec(now).unwrap();
    let files = names(&bundle.verify_files().unwrap());
    assert!(files.contains(&"disks/disk0-3.qcow2".to_owned()));
    assert!(!files.contains(&"disks/disk0-2.qcow2".to_owned()));
}

#[test]
fn the_tree_is_saved_safely_and_read_back() {
    let (_dir, bundle) = line();
    let tree = bundle.snapshots().unwrap();
    assert_eq!(tree.current(), Some(id(2)));
    assert_eq!(tree.snapshots().len(), 2);
    assert!(!bundle.root().join("snapshots.json.tmp").exists());
    assert_eq!(
        bundle.snapshot_spec(id(2)).unwrap().disks[0].file.as_str(),
        "disks/disk0-1.qcow2"
    );

    let dir = TempDir::new().unwrap();
    let fresh = Bundle::create(
        &dir.path().join("new.vmcraft"),
        VmSpec::from_json(SPEC).unwrap(),
    )
    .unwrap();
    assert!(
        fresh.snapshots().unwrap().is_empty(),
        "no file, no snapshots"
    );
}

#[test]
fn import_carries_the_whole_tree() {
    let (_dir, bundle) = line();
    let destination = TempDir::new().unwrap();
    let copy = import(bundle.root(), destination.path(), "Copy.vmcraft").unwrap();
    assert_eq!(copy.snapshots().unwrap(), bundle.snapshots().unwrap());
    assert_eq!(
        names(&copy.verify_files().unwrap()),
        names(&bundle.verify_files().unwrap())
    );
    let root = copy.root();
    assert_eq!(
        fs::read(root.join(folder(2)).join("memory.state")).unwrap(),
        b"ram"
    );
    assert!(!root.join(folder(2)).join("notes.txt").exists());
}

#[test]
fn backing_files_must_be_the_trees() {
    // The VM's disk based on S1's image, though its state descends from S2.
    let (_dir, bundle) = line();
    let disks = bundle.root().join("disks");
    fs::write(disks.join("disk0-2.qcow2"), image_on("disk0.qcow2")).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::WrongBacking {
            path: "disks/disk0-2.qcow2".into(),
            backing: "disk0.qcow2".into(),
            expected: "disks/disk0-1.qcow2".into(),
        })
    );

    // With no base at all.
    fs::write(disks.join("disk0-2.qcow2"), PLAIN).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::MissingBacking {
            path: "disks/disk0-2.qcow2".into(),
            expected: "disks/disk0-1.qcow2".into(),
        })
    );

    // A root snapshot's image with a base.
    let (_dir, bundle) = line();
    let disks = bundle.root().join("disks");
    fs::write(disks.join("base.qcow2"), PLAIN).unwrap();
    fs::write(disks.join("disk0.qcow2"), image_on("base.qcow2")).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::UnexpectedBacking {
            path: "disks/disk0.qcow2".into(),
            backing: "base.qcow2".into(),
        })
    );

    // A snapshot's image pointing outside the bundle.
    fs::write(disks.join("disk0.qcow2"), image_on("../../outside.qcow2")).unwrap();
    assert!(matches!(
        bundle.verify_files(),
        Err(BundleError::BackingOutside { .. })
    ));
}

#[test]
fn a_frozen_image_is_never_the_vms_own() {
    // S2 claims the image the VM writes to.
    let (_dir, bundle) = line();
    write_snapshot_spec(&bundle, 2, "disks/disk0-2.qcow2");
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::SharedImage("disks/disk0-2.qcow2".into()))
    );
}

#[test]
fn snapshot_folders_are_checked() {
    let (_dir, bundle) = line();
    let s2 = bundle.root().join(folder(2));
    fs::remove_file(s2.join("memory.state")).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::Missing(format!("{}/memory.state", folder(2))))
    );

    fs::remove_file(s2.join("vm.json")).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::Missing(format!("{}/vm.json", folder(2))))
    );

    // A spec copied from another VM.
    let mut other = with_disk(bundle.spec(), "disks/disk0-1.qcow2");
    other.id = Uuid::from_u128(42);
    fs::write(s2.join("vm.json"), other.to_json().unwrap()).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::ForeignSnapshot(id(2)))
    );

    fs::write(s2.join("vm.json"), b"{ not json").unwrap();
    assert!(matches!(
        bundle.verify_files(),
        Err(BundleError::SnapshotSpec { snapshot, .. }) if snapshot == id(2)
    ));
}

#[test]
fn a_bad_tree_file_is_refused() {
    let (_dir, bundle) = line();
    let path = bundle.root().join(SNAPSHOTS_FILE);
    fs::write(&path, b"{\"version\": 1}").unwrap();
    assert!(matches!(
        bundle.verify_files(),
        Err(BundleError::Snapshots(TreeError::Unreadable(_)))
    ));
    fs::write(&path, b"{\"version\": 2, \"snapshots\": []}").unwrap();
    let Err(BundleError::Snapshots(TreeError::Format(why))) = bundle.snapshots() else {
        panic!("a newer tree was read");
    };
    assert!(why.contains(vm_core::formats::NEWER_WORDS), "{why}");
}

#[cfg(unix)]
#[test]
fn a_linked_tree_file_is_refused() {
    let (dir, bundle) = line();
    let path = bundle.root().join(SNAPSHOTS_FILE);
    let elsewhere = dir.path().join("tree.json");
    fs::rename(&path, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::Link(SNAPSHOTS_FILE.into()))
    );
}

fn chain_names(bundle: &Bundle) -> Vec<Vec<String>> {
    bundle
        .disk_chains()
        .unwrap()
        .iter()
        .map(|chain| names(chain))
        .collect()
}

#[test]
fn disk_chains_come_from_the_tree() {
    let (_dir, mut bundle) = line();
    assert_eq!(
        chain_names(&bundle),
        [[
            "disks/disk0-2.qcow2",
            "disks/disk0-1.qcow2",
            "disks/disk0.qcow2"
        ]]
    );

    // Back at S1: S2's image is no longer under the VM's.
    let mut tree = bundle.snapshots().unwrap();
    tree.set_current(Some(id(1))).unwrap();
    bundle.save_snapshots(&tree).unwrap();
    let now = with_disk(bundle.spec(), "disks/disk0-3.qcow2");
    bundle.save_spec(now).unwrap();
    assert_eq!(
        chain_names(&bundle),
        [["disks/disk0-3.qcow2", "disks/disk0.qcow2"]]
    );
}

#[test]
fn a_disk_added_after_a_snapshot_has_no_base() {
    let (_dir, mut bundle) = line();
    let mut spec = bundle.spec().clone();
    let mut added = spec.disks[0].clone();
    added.id = "disk1".into();
    added.file = BundlePath::new("disks/disk1.qcow2").unwrap();
    added.boot_order = None;
    spec.disks.push(added);
    bundle.save_spec(spec).unwrap();
    fs::write(bundle.root().join("disks/disk1.qcow2"), PLAIN).unwrap();
    assert_eq!(chain_names(&bundle)[1], ["disks/disk1.qcow2"]);
    bundle.verify_files().unwrap();
}

#[test]
fn a_vm_without_snapshots_has_one_image_per_disk() {
    let dir = TempDir::new().unwrap();
    let bundle = Bundle::create(
        &dir.path().join("new.vmcraft"),
        VmSpec::from_json(SPEC).unwrap(),
    )
    .unwrap();
    assert_eq!(chain_names(&bundle), [["disks/disk0.qcow2"]]);
}

#[test]
fn an_undo_puts_records_and_state_back() {
    let (_dir, mut bundle) = line();
    let root = bundle.root().to_owned();
    let spec_before = fs::read(root.join("vm.json")).unwrap();
    let tree_before = fs::read(root.join("snapshots.json")).unwrap();
    fs::create_dir_all(root.join("tpm")).unwrap();
    fs::write(root.join("tpm/tpm2-00.permall"), b"tpm before").unwrap();

    let lock = bundle.lock().unwrap();
    assert_eq!(bundle.lock().unwrap_err(), BundleError::Busy);
    let overlay = BundlePath::new("disks/disk0-0a0b0c0d.qcow2").unwrap();
    let folder = bundle::snapshot_folder(id(9)).unwrap();
    bundle
        .begin_undoable(&lock, vec![overlay.clone(), folder.clone()], true)
        .unwrap();
    assert!(matches!(
        bundle.begin_undoable(&lock, Vec::new(), false),
        Err(BundleError::Interrupted)
    ));
    // The operation gets some way...
    fs::write(bundle.path_of(&overlay), PLAIN).unwrap();
    fs::create_dir_all(bundle.path_of(&folder)).unwrap();
    fs::write(root.join("nvram/uefi-vars.fd"), b"vars after").unwrap();
    fs::write(root.join("tpm/tpm2-00.permall"), b"tpm after").unwrap();
    fs::write(root.join("tpm/tpm2-01.volatilestate"), b"new").unwrap();
    let mut tree = bundle.snapshots().unwrap();
    tree.set_current(Some(id(1))).unwrap();
    bundle.save_snapshots(&tree).unwrap();
    let moved = with_disk(bundle.spec(), "disks/disk0-0a0b0c0d.qcow2");
    bundle.save_spec(moved).unwrap();
    assert_eq!(bundle.verify_files(), Err(BundleError::Interrupted));

    // ...and is undone.
    bundle.undo(&lock).unwrap();
    assert_eq!(fs::read(root.join("vm.json")).unwrap(), spec_before);
    assert_eq!(fs::read(root.join("snapshots.json")).unwrap(), tree_before);
    assert_eq!(
        fs::read(root.join("nvram/uefi-vars.fd")).unwrap(),
        b"vars now"
    );
    assert_eq!(
        fs::read(root.join("tpm/tpm2-00.permall")).unwrap(),
        b"tpm before"
    );
    assert!(!root.join("tpm/tpm2-01.volatilestate").exists());
    assert!(!bundle.path_of(&overlay).exists());
    assert!(!bundle.path_of(&folder).exists());
    assert!(!root.join("journal.json").exists());
    assert!(!root.join("journal").exists());
    assert_eq!(bundle.spec(), Bundle::open(&root).unwrap().spec());
    bundle.verify_files().unwrap();
}

#[test]
fn a_hostile_journal_never_removes_the_vms_files() {
    let (_dir, mut bundle) = line();
    let root = bundle.root().to_owned();
    for target in [
        "disks/disk0-2.qcow2",
        "disks/disk0.qcow2",
        "vm.json",
        &folder(1),
    ] {
        let lock = bundle.lock().unwrap();
        bundle
            .begin_undoable(&lock, vec![BundlePath::new(target).unwrap()], false)
            .unwrap();
        assert!(
            matches!(bundle.undo(&lock), Err(BundleError::Journal(_))),
            "{target}"
        );
        assert!(root.join(target).exists(), "{target} is still there");
        bundle.end_operation(&lock).unwrap();
    }
    // An overlay name the restored records use is kept too.
    let lock = bundle.lock().unwrap();
    fs::rename(
        root.join("disks/disk0-2.qcow2"),
        root.join("disks/disk0-0a0b0c0d.qcow2"),
    )
    .unwrap();
    let renamed = with_disk(bundle.spec(), "disks/disk0-0a0b0c0d.qcow2");
    bundle.save_spec(renamed).unwrap();
    bundle
        .begin_undoable(
            &lock,
            vec![BundlePath::new("disks/disk0-0a0b0c0d.qcow2").unwrap()],
            false,
        )
        .unwrap();
    assert!(matches!(bundle.undo(&lock), Err(BundleError::Journal(_))));
    assert!(root.join("disks/disk0-0a0b0c0d.qcow2").exists());
}

/// A bundle whose disk0 is a linked clone's, on disk0 of template `id(9)`.
fn linked_bundle() -> (TempDir, Bundle, String) {
    let dir = TempDir::new().unwrap();
    let mut spec = VmSpec::from_json(SPEC).unwrap();
    let disk = spec.disks[0].id.clone();
    spec.disks[0].base = Some(spec::TemplateDisk {
        template: id(9),
        disk,
    });
    let marker = bundle::template_marker(spec.disks[0].base.as_ref().unwrap());
    let bundle = Bundle::create(&dir.path().join("vm.vmcraft"), spec).unwrap();
    (dir, bundle, marker)
}

#[test]
fn a_linked_disk_must_end_in_its_own_template_marker() {
    let (_dir, bundle, marker) = linked_bundle();
    let image = bundle.path_of(&bundle.spec().disks[0].file);
    fs::write(&image, image_on(&marker)).unwrap();
    bundle.verify_files().unwrap();
    assert!(marker.starts_with("template:"));

    let other = format!("template:{}/disk0", id(8));
    for wrong in [
        other.as_str(),
        "disk0-base.qcow2",
        "json:{\"driver\":\"qcow2\",\"file\":{\"driver\":\"file\",\"filename\":\"/etc/passwd\"}}",
    ] {
        fs::write(&image, image_on(wrong)).unwrap();
        assert!(
            matches!(bundle.verify_files(), Err(BundleError::WrongBacking { .. })),
            "{wrong}"
        );
    }
    fs::write(&image, PLAIN).unwrap();
    assert!(matches!(
        bundle.verify_files(),
        Err(BundleError::MissingBacking { .. })
    ));
}

#[test]
fn only_a_linked_disk_may_name_a_template() {
    let (_dir, bundle) = {
        let dir = TempDir::new().unwrap();
        let bundle = Bundle::create(
            &dir.path().join("vm.vmcraft"),
            VmSpec::from_json(SPEC).unwrap(),
        )
        .unwrap();
        (dir, bundle)
    };
    let image = bundle.path_of(&bundle.spec().disks[0].file);
    fs::write(&image, image_on(&format!("template:{}/disk0", id(9)))).unwrap();
    assert!(bundle.verify_files().is_err());
}

#[test]
fn a_linked_disks_snapshots_end_in_the_marker_too() {
    let (_dir, bundle, marker) = linked_bundle();
    // Snapshot 1 froze disks/disk0.qcow2; the VM now writes to an overlay on it.
    let frozen = bundle.spec().disks[0].file.as_str().to_owned();
    write_snapshot_spec(&bundle, 1, &frozen);
    let mut tree = SnapshotTree::default();
    tree.take(snapshot(1, None, false)).unwrap();
    bundle.save_snapshots(&tree).unwrap();
    let mut bundle = Bundle::open(bundle.root()).unwrap();
    let overlay = "disks/disk0-01010101.qcow2";
    let spec = with_disk(bundle.spec(), overlay);
    bundle.save_spec(spec).unwrap();
    fs::write(bundle.root().join(&frozen), image_on(&marker)).unwrap();
    fs::write(bundle.root().join(overlay), image_on("disk0.qcow2")).unwrap();
    bundle.verify_files().unwrap();

    // A json: name is accepted only on a dependent of a snapshot being deleted.
    let json = "json:{\"driver\":\"qcow2\"}";
    fs::write(bundle.root().join(overlay), image_on(json)).unwrap();
    assert!(bundle.verify_files().is_err());
    let lock = bundle.lock().unwrap();
    bundle.begin_delete(&lock, id(1)).unwrap();
    bundle.verify_files_while_deleting(id(1)).unwrap();
    // On the snapshot's own image it isn't.
    fs::write(bundle.root().join(&frozen), image_on(json)).unwrap();
    assert!(bundle.verify_files_while_deleting(id(1)).is_err());
}
