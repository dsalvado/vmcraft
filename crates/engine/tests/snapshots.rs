//! Taking snapshots of shut-down VMs through the registry.
//!
//! Tests that make real overlays need `qemu-img` and are ignored by default (CI's `qemu`
//! job runs them); the ones about failures use a stand-in `qemu-img` and run anywhere.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use bundle::{Bundle, read_header};
use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

const PLAIN: &[u8] = include_bytes!("../../bundle/tests/data/plain-v3.qcow2");

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn engine_with(dir: &TempDir, qemu_img: Option<PathBuf>) -> Engine {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.qemu_img = qemu_img;
    Engine::new(host)
}

/// A shut-down VM with one disk (a small qcow2 image) and UEFI variables.
fn vm(registry: &Registry, engine: &mut Engine, dir: &TempDir) -> PathBuf {
    let created = registry
        .run(
            engine,
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "Snap", "disk-gib": 0})),
        )
        .unwrap();
    let root = PathBuf::from(created["bundle"].as_str().unwrap());
    let mut bundle = Bundle::open(&root).unwrap();
    let mut spec = bundle.spec().clone();
    spec.disks.push(
        serde_json::from_value(json!({"id": "disk0", "file": "disks/disk0.qcow2",
            "bus": "virtio-scsi", "report_ssd": "automatic", "discard": true, "boot_order": 1}))
        .unwrap(),
    );
    bundle.save_spec(spec).unwrap();
    fs::create_dir_all(root.join("disks")).unwrap();
    fs::write(root.join("disks/disk0.qcow2"), PLAIN).unwrap();
    fs::create_dir_all(root.join("nvram")).unwrap();
    fs::write(root.join("nvram/uefi-vars.fd"), b"vars before").unwrap();
    root
}

/// Every file under `root`, relative, sorted.
fn tree_of(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.file_name().is_some_and(|name| name == ".lock") {
                // The operations lock: made on first use, never part of the VM.
            } else {
                found.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    found.sort();
    found
}

fn real_qemu_img() -> PathBuf {
    Host::detect().qemu_img.expect("qemu-img")
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn snapshots_freeze_the_disks_and_stack_up() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, Some(real_qemu_img()));
    let root = vm(&registry, &mut engine, &dir);
    let bundle_arg = json!(root.to_str().unwrap());

    let first = registry
        .run(
            &mut engine,
            "vm.snapshot",
            &args(json!({"bundle": bundle_arg, "description": "Fresh install"})),
        )
        .unwrap();
    assert_eq!(first["snapshot"]["name"], "Snapshot 1");
    assert_eq!(first["snapshot"]["parent"], Value::Null);
    assert_eq!(first["snapshot"]["description"], "Fresh install");
    let overlay = first["images"][0].as_str().unwrap().to_owned();
    assert!(overlay.starts_with("disks/disk0-"), "{overlay}");

    // The VM now writes to the overlay, based on the frozen image by a relative name.
    let bundle = Bundle::open(&root).unwrap();
    assert_eq!(bundle.spec().disks[0].file.as_str(), overlay);
    let header = read_header(&root.join(&overlay)).unwrap();
    assert_eq!(header.backing_file.as_deref(), Some("disk0.qcow2"));
    assert_eq!(
        header.size,
        read_header(&root.join("disks/disk0.qcow2")).unwrap().size
    );
    let id = first["snapshot"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        fs::read(root.join(format!("snapshots/{id}/nvram/uefi-vars.fd"))).unwrap(),
        b"vars before",
        "the snapshot keeps the UEFI variables of its moment"
    );
    assert_eq!(
        bundle.snapshot_spec(id.parse().unwrap()).unwrap().disks[0]
            .file
            .as_str(),
        "disks/disk0.qcow2"
    );

    let second = registry
        .run(
            &mut engine,
            "vm.snapshot",
            &args(json!({"bundle": bundle_arg, "name": "Before updates"})),
        )
        .unwrap();
    assert_eq!(second["snapshot"]["parent"].as_str(), Some(id.as_str()));

    let listed = registry
        .run(
            &mut engine,
            "snapshot.list",
            &args(json!({"bundle": bundle_arg})),
        )
        .unwrap();
    assert_eq!(listed["current"], second["snapshot"]["id"]);
    let names: Vec<&str> = listed["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Snapshot 1", "Before updates"]);

    let bundle = Bundle::open(&root).unwrap();
    assert_eq!(bundle.disk_chains().unwrap()[0].len(), 3);
    let verified = registry
        .run(
            &mut engine,
            "vm.verify",
            &args(json!({"bundle": bundle_arg})),
        )
        .unwrap();
    assert_eq!(verified["snapshots"], 2);

    // qemu-img agrees about the chain.
    let info = std::process::Command::new(real_qemu_img())
        .args(["info", "--backing-chain", "--output=json", "-U"])
        .arg(root.join(bundle.spec().disks[0].file.as_str()))
        .output()
        .unwrap();
    assert!(info.status.success());
    let chain: Value = serde_json::from_slice(&info.stdout).unwrap();
    assert_eq!(chain.as_array().unwrap().len(), 3);
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn a_refused_name_leaves_the_vm_as_it_was() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, Some(real_qemu_img()));
    let root = vm(&registry, &mut engine, &dir);
    let before = tree_of(&root);
    let refused = registry.run(
        &mut engine,
        "vm.snapshot",
        &args(json!({"bundle": root, "name": "   "})),
    );
    assert!(matches!(refused, Err(CommandError::Failed(m)) if m.contains("name is empty")));
    assert_eq!(tree_of(&root), before);
}

#[test]
fn a_failed_overlay_is_undone() {
    let dir = TempDir::new().unwrap();
    let failing = dir.path().join("qemu-img");
    fs::write(&failing, "#!/bin/sh\necho 'disk full' >&2\nexit 1\n").unwrap();
    fs::set_permissions(&failing, fs::Permissions::from_mode(0o755)).unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, Some(failing));
    let root = vm(&registry, &mut engine, &dir);
    let before = tree_of(&root);
    let spec_before = fs::read(root.join("vm.json")).unwrap();

    let failed = registry.run(&mut engine, "vm.snapshot", &args(json!({"bundle": root})));
    assert!(
        matches!(&failed, Err(CommandError::Failed(m)) if m.contains("disk full")),
        "{failed:?}"
    );
    assert_eq!(
        tree_of(&root),
        before,
        "no snapshot folder, tree file or overlay is left"
    );
    assert_eq!(fs::read(root.join("vm.json")).unwrap(), spec_before);
}

#[test]
fn without_qemu_img_nothing_is_written() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, None);
    let root = vm(&registry, &mut engine, &dir);
    let before = tree_of(&root);
    let failed = registry.run(&mut engine, "vm.snapshot", &args(json!({"bundle": root})));
    assert_eq!(
        failed,
        Err(CommandError::Failed("qemu-img is not installed".into()))
    );
    assert_eq!(tree_of(&root), before);
    let listed = registry
        .run(&mut engine, "snapshot.list", &args(json!({"bundle": root})))
        .unwrap();
    assert_eq!(listed, json!({"current": null, "snapshots": []}));
}

#[test]
fn a_bundle_that_fails_its_check_is_not_snapshotted() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, Some(PathBuf::from("/nonexistent/qemu-img")));
    let root = vm(&registry, &mut engine, &dir);
    fs::remove_file(root.join("disks/disk0.qcow2")).unwrap();
    let failed = registry.run(&mut engine, "vm.snapshot", &args(json!({"bundle": root})));
    assert_eq!(
        failed,
        Err(CommandError::Failed("disks/disk0.qcow2 is missing".into()))
    );
    assert!(!root.join("snapshots").exists());
}

/// An engine on this host's QEMU, with a small BIOS VM to run.
fn running_setup(dir: &TempDir, qemu_version: Option<(u32, u32)>) -> (Registry, Engine, Value) {
    let registry = Registry::default();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    let mut engine = Engine::new(host);
    let created = registry
        .run(
            &mut engine,
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "Live", "disk-gib": 1,
                "memory-mib": 256, "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"})),
        )
        .unwrap();
    let bundle = created["bundle"].clone();
    registry
        .run(&mut engine, "vm.power-on", &args(json!({"bundle": bundle})))
        .unwrap();
    // The VM runs on this host's QEMU; the engine then takes it for the version asked,
    // as if it were older, for what it allows a running VM.
    if qemu_version.is_some() {
        engine.host.qemu_version = qemu_version;
    }
    (registry, engine, bundle)
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_running_vm_is_snapshotted_with_its_memory() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine, bundle_arg) = running_setup(&dir, None);
    let on = args(json!({"bundle": bundle_arg}));
    let root = PathBuf::from(bundle_arg.as_str().unwrap());

    let first = registry.run(&mut engine, "vm.snapshot", &on).unwrap();
    assert_eq!(first["snapshot"]["memory"], true, "{first}");
    assert!(first.get("warning").is_none(), "{first}");
    let id = first["snapshot"]["id"].as_str().unwrap().to_owned();
    let state = root.join(format!("snapshots/{id}/memory.state"));
    let metadata = fs::metadata(&state).unwrap();
    assert!(metadata.len() > 0);
    assert_eq!(
        metadata.permissions().mode() & 0o077,
        0,
        "the guest's memory is this user's only"
    );
    assert_eq!(
        registry.run(&mut engine, "vm.status", &on).unwrap()["state"],
        "running",
        "the VM resumes after the snapshot"
    );

    let second = registry
        .run(
            &mut engine,
            "vm.snapshot",
            &args(json!({"bundle": bundle_arg, "memory": false, "name": "Disks only"})),
        )
        .unwrap();
    assert_eq!(second["snapshot"]["memory"], false);
    assert_eq!(second["snapshot"]["parent"].as_str(), Some(id.as_str()));
    let verified = registry.run(&mut engine, "vm.verify", &on).unwrap();
    assert_eq!(verified["snapshots"], 2);
    assert!(
        verified["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f.as_str() == Some(&format!("snapshots/{id}/memory.state")))
    );

    // Started cold, the VM runs on the chain the tree describes.
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
    registry.run(&mut engine, "vm.power-on", &on).unwrap();
    assert_eq!(
        Bundle::open(&root).unwrap().disk_chains().unwrap()[0].len(),
        3
    );
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn memory_is_skipped_or_refused_when_it_cant_be_saved() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine, bundle_arg) = running_setup(&dir, Some((8, 1)));
    let taken = registry
        .run(
            &mut engine,
            "vm.snapshot",
            &args(json!({"bundle": bundle_arg})),
        )
        .unwrap();
    assert_eq!(taken["snapshot"]["memory"], false);
    assert_eq!(
        taken["memory_skipped"],
        "Saving memory needs QEMU 8.2 or newer."
    );
    assert_eq!(
        registry.run(
            &mut engine,
            "vm.snapshot",
            &args(json!({"bundle": bundle_arg, "memory": true})),
        ),
        Err(CommandError::Disabled(
            "Saving memory needs QEMU 8.2 or newer.".into()
        ))
    );
    registry
        .run(
            &mut engine,
            "vm.power-off",
            &args(json!({"bundle": bundle_arg})),
        )
        .unwrap();
}

#[test]
fn a_shut_down_vm_has_no_memory_to_save() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, None);
    let root = vm(&registry, &mut engine, &dir);
    assert_eq!(
        registry.run(
            &mut engine,
            "vm.snapshot",
            &args(json!({"bundle": root, "memory": true})),
        ),
        Err(CommandError::Disabled(
            "The VM is shut down, so there is no memory to save.".into()
        ))
    );
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn an_interrupted_snapshot_is_undone_by_check_files() {
    use bundle::snapshot_folder;
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, Some(real_qemu_img()));
    let root = vm(&registry, &mut engine, &dir);
    let before = tree_of(&root);
    let spec_before = fs::read(root.join("vm.json")).unwrap();

    // A snapshot that stopped after recording itself, as a crash would leave it: the
    // journal, the folder and overlay made, the tree and spec already switched.
    let mut bundle = Bundle::open(&root).unwrap();
    let lock = bundle.lock().unwrap();
    let id = uuid::Uuid::from_u128(0xabcd_ef01_0000_0000_0000_0000_0000_0001);
    let overlay = spec::BundlePath::new("disks/disk0-abcdef01.qcow2").unwrap();
    let folder = snapshot_folder(id).unwrap();
    bundle
        .begin_undoable(&lock, vec![folder.clone(), overlay.clone()], false)
        .unwrap();
    fs::create_dir_all(bundle.path_of(&folder)).unwrap();
    fs::write(
        bundle.path_of(&folder).join("vm.json"),
        bundle.spec().to_json().unwrap(),
    )
    .unwrap();
    fs::write(bundle.path_of(&overlay), PLAIN).unwrap();
    let mut tree = bundle::SnapshotTree::default();
    tree.take(bundle::Snapshot {
        id,
        parent: None,
        name: "Interrupted".into(),
        description: String::new(),
        created: 0,
        memory: false,
        devices: 2,
        hyperv: 1,
        qemu: None,
    })
    .unwrap();
    bundle.save_snapshots(&tree).unwrap();
    let mut spec = bundle.spec().clone();
    spec.disks[0].file = overlay;
    bundle.save_spec(spec).unwrap();
    drop(lock);

    // Nothing runs on it until it is repaired...
    assert!(matches!(
        Bundle::open(&root).unwrap().verify_files(),
        Err(bundle::BundleError::Interrupted)
    ));
    // ...which Check Files (and Power On, and Take Snapshot) do first.
    let checked = registry
        .run(&mut engine, "vm.verify", &args(json!({"bundle": root})))
        .unwrap();
    assert_eq!(checked["repaired"], "An interrupted operation was undone.");
    assert_eq!(checked["snapshots"], 0);
    assert_eq!(tree_of(&root), before);
    assert_eq!(fs::read(root.join("vm.json")).unwrap(), spec_before);
}

#[test]
fn a_bundle_being_changed_elsewhere_is_left_alone() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, Some(PathBuf::from("/nonexistent/qemu-img")));
    let root = vm(&registry, &mut engine, &dir);
    let held = Bundle::open(&root).unwrap().lock().unwrap();
    let refused = registry.run(&mut engine, "vm.snapshot", &args(json!({"bundle": root})));
    assert!(
        matches!(&refused, Err(CommandError::Failed(m)) if m.contains("another vmcraft process")),
        "{refused:?}"
    );
    drop(held);
}

fn snapshot_ids(registry: &Registry, engine: &mut Engine, root: &Path) -> (Value, Vec<String>) {
    let listed = registry
        .run(engine, "snapshot.list", &args(json!({"bundle": root})))
        .unwrap();
    let ids = listed["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_owned())
        .collect();
    (listed["current"].clone(), ids)
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn reverting_returns_disks_settings_and_firmware_state() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, Some(real_qemu_img()));
    let root = vm(&registry, &mut engine, &dir);
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": root}));
        a.extend(args(extra));
        a
    };

    let first = registry
        .run(&mut engine, "vm.snapshot", &on(json!({})))
        .unwrap();
    let first_id = first["snapshot"]["id"].as_str().unwrap().to_owned();
    // Changes after the first snapshot: firmware state and a setting.
    fs::write(root.join("nvram/uefi-vars.fd"), b"vars later").unwrap();
    let mut bundle = Bundle::open(&root).unwrap();
    let mut spec = bundle.spec().clone();
    spec.memory_mib = 4096;
    bundle.save_spec(spec).unwrap();
    let second = registry
        .run(&mut engine, "vm.snapshot", &on(json!({})))
        .unwrap();
    let left_behind = second["images"][0].as_str().unwrap().to_owned();

    let reverted = registry
        .run(
            &mut engine,
            "snapshot.revert",
            &on(json!({"snapshot": first_id})),
        )
        .unwrap();
    assert_eq!(reverted["running"], false);
    let bundle = Bundle::open(&root).unwrap();
    assert_eq!(
        bundle.spec().memory_mib,
        2048,
        "the settings are the snapshot's"
    );
    assert_eq!(
        fs::read(root.join("nvram/uefi-vars.fd")).unwrap(),
        b"vars before"
    );
    let image = reverted["images"][0].as_str().unwrap();
    assert_eq!(bundle.spec().disks[0].file.as_str(), image);
    assert_eq!(
        read_header(&root.join(image))
            .unwrap()
            .backing_file
            .as_deref(),
        Some("disk0.qcow2"),
        "a new empty layer on the snapshot's image"
    );
    assert!(
        !root.join(&left_behind).exists(),
        "what the VM had since is gone"
    );
    let (current, ids) = snapshot_ids(&registry, &mut engine, &root);
    assert_eq!(current, json!(first_id));
    assert_eq!(ids.len(), 2, "every snapshot stays");
    bundle.verify_files().unwrap();

    // A snapshot now starts a branch beside the second.
    let third = registry
        .run(&mut engine, "vm.snapshot", &on(json!({})))
        .unwrap();
    assert_eq!(third["snapshot"]["parent"], json!(first_id));
    // And the second can be returned to, across branches.
    let second_id = second["snapshot"]["id"].as_str().unwrap();
    registry
        .run(
            &mut engine,
            "snapshot.revert",
            &on(json!({"snapshot": second_id})),
        )
        .unwrap();
    let bundle = Bundle::open(&root).unwrap();
    assert_eq!(bundle.spec().memory_mib, 4096);
    assert_eq!(bundle.disk_chains().unwrap()[0].len(), 3);
    bundle.verify_files().unwrap();
    assert!(!root.join("journal.json").exists());
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn reverting_a_suspended_vm_drops_its_saved_state() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, Some(real_qemu_img()));
    let root = vm(&registry, &mut engine, &dir);
    let taken = registry
        .run(&mut engine, "vm.snapshot", &args(json!({"bundle": root})))
        .unwrap();
    // Suspended as `vm.suspend` leaves it.
    let bundle = Bundle::open(&root).unwrap();
    let memory = bundle.prepare_suspend().unwrap();
    fs::write(&memory, b"ram").unwrap();
    bundle
        .save_suspended(&bundle::SuspendInfo {
            version: bundle::SuspendInfo::VERSION,
            saved: 0,
            qemu: (8, 2),
            devices: 2,
            hyperv: 1,
        })
        .unwrap();
    registry
        .run(
            &mut engine,
            "snapshot.revert",
            &args(json!({"bundle": root, "snapshot": taken["snapshot"]["id"]})),
        )
        .unwrap();
    assert_eq!(Bundle::open(&root).unwrap().suspended(), Ok(None));
    assert!(!memory.exists());
}

#[test]
fn reverting_needs_a_snapshot_the_vm_has() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, None);
    let root = vm(&registry, &mut engine, &dir);
    assert!(matches!(
        registry.run(
            &mut engine,
            "snapshot.revert",
            &args(json!({"bundle": root, "snapshot": "not-an-id"})),
        ),
        Err(CommandError::BadArguments(_))
    ));
    let unknown = uuid::Uuid::from_u128(7);
    assert_eq!(
        registry.run(
            &mut engine,
            "snapshot.revert",
            &args(json!({"bundle": root, "snapshot": unknown.to_string()})),
        ),
        Err(CommandError::Failed(format!(
            "The VM has no snapshot {unknown}."
        )))
    );
}

#[test]
fn memory_saved_with_other_devices_is_left_unloaded() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    // No disks, so nothing runs `qemu-img`; `false` fails loudly if anything does.
    let mut engine = engine_with(&dir, Some(PathBuf::from("/bin/false")));
    let created = registry
        .run(
            &mut engine,
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "Old", "disk-gib": 0})),
        )
        .unwrap();
    let root = PathBuf::from(created["bundle"].as_str().unwrap());
    let taken = registry
        .run(&mut engine, "vm.snapshot", &args(json!({"bundle": root})))
        .unwrap();
    let id = taken["snapshot"]["id"].as_str().unwrap().to_owned();

    // As an earlier vmcraft left it: memory saved, with no layout recorded.
    let bundle = Bundle::open(&root).unwrap();
    let folder = bundle.snapshot_dir(id.parse().unwrap()).unwrap();
    fs::write(folder.join(bundle::MEMORY_FILE), b"ram").unwrap();
    let file = root.join("snapshots.json");
    let mut tree: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let entry = &mut tree["snapshots"][0];
    entry["memory"] = json!(true);
    entry.as_object_mut().unwrap().remove("devices");
    fs::write(&file, tree.to_string()).unwrap();

    let reverted = registry
        .run(
            &mut engine,
            "snapshot.revert",
            &args(json!({"bundle": root, "snapshot": id})),
        )
        .unwrap();
    assert_eq!(reverted["running"], false);
    assert!(
        reverted["warning"]
            .as_str()
            .unwrap()
            .contains("virtual hardware differs"),
        "{reverted}"
    );
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn revert_to_snapshot_goes_back_to_the_current_one_and_keeps_the_description() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine_with(&dir, Some(real_qemu_img()));
    let root = vm(&registry, &mut engine, &dir);
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": root}));
        a.extend(args(extra));
        a
    };
    registry
        .run(
            &mut engine,
            "vm.describe",
            &on(json!({"description": "before"})),
        )
        .unwrap();
    let taken = registry
        .run(&mut engine, "vm.snapshot", &on(json!({})))
        .unwrap();
    let mut bundle = Bundle::open(&root).unwrap();
    let mut spec = bundle.spec().clone();
    spec.memory_mib = 4096;
    bundle.save_spec(spec).unwrap();
    drop(bundle);
    registry
        .run(
            &mut engine,
            "vm.describe",
            &on(json!({"description": "after"})),
        )
        .unwrap();

    let reverted = registry
        .run(&mut engine, "vm.revert-current", &on(json!({})))
        .unwrap();
    assert_eq!(reverted["snapshot"]["id"], taken["snapshot"]["id"]);
    let bundle = Bundle::open(&root).unwrap();
    assert_eq!(
        bundle.spec().memory_mib,
        2048,
        "the settings are the snapshot's"
    );
    assert_eq!(bundle.spec().description, "after", "the notes stay");
}
