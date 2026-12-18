//! Templates: making one, what it refuses, flattening its disks, and turning it back.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bundle::{Bundle, SuspendInfo, read_header};
use engine::Engine;
use engine::commands::{Availability, CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Vm {
    _dir: TempDir,
    registry: Registry,
    engine: Engine,
    root: PathBuf,
}

impl Vm {
    /// A BIOS VM with a 1 GiB disk on this host's QEMU tools, or with no disk and no
    /// programs when `offline`, so the test runs anywhere.
    fn new(offline: bool) -> Self {
        let dir = TempDir::new().unwrap();
        let registry = Registry::default();
        let mut host = if offline {
            let mut host = Host::empty(dir.path().join("run"));
            // Never run: the VM has no disk. take_offline only needs to know one.
            host.qemu_img = Some(PathBuf::from("/nonexistent/qemu-img"));
            host.qemu_version = Some((8, 2));
            host
        } else {
            Host::detect()
        };
        host.runtime_root = dir.path().join("run");
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        let mut engine = Engine::new(host);
        let created = registry
            .run(
                &mut engine,
                "vm.create",
                &args(
                    json!({"folder": dir.path(), "name": "Gold", "disk-gib": u32::from(!offline),
                    "memory-mib": 256, "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"}),
                ),
            )
            .unwrap();
        let root = PathBuf::from(created["bundle"].as_str().unwrap());
        Self {
            _dir: dir,
            registry,
            engine,
            root,
        }
    }

    fn run(&mut self, id: &str, extra: Value) -> Result<Value, CommandError> {
        let mut arguments = args(json!({"bundle": self.root}));
        arguments.extend(args(extra));
        self.registry.run(&mut self.engine, id, &arguments)
    }

    fn availability(&self, id: &str) -> Availability {
        self.registry.availability(
            &self.engine,
            id,
            &args(json!({"bundle": self.root, "snapshot": "x"})),
        )
    }

    fn snapshot(&mut self) -> String {
        let taken = self.run("vm.snapshot", json!({})).unwrap();
        taken["snapshot"]["id"].as_str().unwrap().to_owned()
    }

    fn bundle(&self) -> Bundle {
        Bundle::open(&self.root).unwrap()
    }

    fn active(&self) -> PathBuf {
        self.root.join(self.bundle().spec().disks[0].file.as_str())
    }

    fn spec_text(&self) -> String {
        fs::read_to_string(self.root.join("vm.json")).unwrap()
    }
}

fn disabled(result: Result<Value, CommandError>) -> String {
    match result {
        Err(CommandError::Disabled(why)) => why,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_template_is_never_started_or_changed_until_converted_back() {
    let mut vm = Vm::new(true);
    let snapshot = vm.snapshot();
    let before = vm.bundle().spec().clone();
    assert!(
        !vm.spec_text().contains("template"),
        "ordinary specs don't change"
    );

    let made = vm.run("vm.make-template", json!({})).unwrap();
    assert_eq!(made["template"], true);
    assert_eq!(made["snapshots_removed"], 0);
    let after = vm.bundle().spec().clone();
    assert!(after.template);
    assert_eq!(after.disks, before.disks, "kept as they were");
    vm.bundle().verify_files().unwrap();

    for id in [
        "vm.power-on",
        "vm.snapshot",
        "snapshot.revert",
        "snapshot.delete",
    ] {
        assert!(
            matches!(vm.availability(id), Availability::Disabled(ref why) if why.contains("template")),
            "{id} is disabled"
        );
    }
    assert!(disabled(vm.run("vm.power-on", json!({}))).contains("template"));
    assert!(disabled(vm.run("vm.snapshot", json!({}))).contains("template"));
    assert!(
        disabled(vm.run("snapshot.revert", json!({"snapshot": snapshot}))).contains("template")
    );
    assert!(
        disabled(vm.run("snapshot.delete", json!({"snapshot": snapshot}))).contains("template")
    );
    assert_eq!(
        disabled(vm.run("vm.make-template", json!({}))),
        "The VM is already a template."
    );

    // The engine refuses too, whatever front end calls it.
    let mut bundle = vm.bundle();
    assert!(matches!(
        engine::launcher::start(&bundle, &vm.engine.host),
        Err(engine::launcher::LaunchError::Template)
    ));
    assert_eq!(
        engine::delete::delete(
            &mut bundle,
            Some(Path::new("/nonexistent")),
            &vm.engine.host.library,
            snapshot.parse().unwrap(),
            false
        ),
        Err(engine::snapshot::SnapshotError::Template)
    );

    // Listed as a template.
    let templates = vm
        .registry
        .run(&mut vm.engine, "template.list", &Map::new())
        .unwrap();
    assert_eq!(templates["templates"].as_array().unwrap().len(), 1);
    assert_eq!(templates["templates"][0]["name"], "Gold");
    let library = vm
        .registry
        .run(&mut vm.engine, "library.list", &Map::new())
        .unwrap();
    assert_eq!(library["vms"][0]["template"], true);

    // And back.
    assert_eq!(
        vm.run("template.to-vm", json!({})).unwrap()["template"],
        false
    );
    assert_eq!(*vm.bundle().spec(), before);
    assert!(!vm.spec_text().contains("template"));
    assert_eq!(vm.availability("vm.snapshot"), Availability::Enabled);
    assert_eq!(
        disabled(vm.run("template.to-vm", json!({}))),
        "The VM is not a template."
    );
    let templates = vm
        .registry
        .run(&mut vm.engine, "template.list", &Map::new())
        .unwrap();
    assert_eq!(templates["templates"], json!([]));
}

#[test]
fn a_suspended_vm_is_not_made_a_template() {
    let mut vm = Vm::new(true);
    let bundle = vm.bundle();
    let memory = bundle.prepare_suspend().unwrap();
    fs::write(memory, b"state").unwrap();
    bundle
        .save_suspended(&SuspendInfo {
            version: 1,
            saved: 0,
            qemu: (8, 2),
            devices: 2,
            hyperv: 1,
        })
        .unwrap();
    assert!(disabled(vm.run("vm.make-template", json!({}))).contains("suspended"));
    assert!(!vm.bundle().spec().template);
}

/// Writes 64 KiB of `pattern` at `slot` × 64 KiB into `image`.
fn write(image: &Path, slot: u32, pattern: u8) {
    assert!(qemu_io(
        image,
        &format!("write -P {pattern} {}k 64k", slot * 64)
    ));
}

/// Whether `image`, through its backing chain, reads `pattern` at `slot`.
fn reads(image: &Path, slot: u32, pattern: u8) -> bool {
    qemu_io(image, &format!("read -P {pattern} {}k 64k", slot * 64))
}

fn qemu_io(image: &Path, command: &str) -> bool {
    let out = Command::new("qemu-io")
        .args(["-f", "qcow2", "-c", command])
        .arg(image)
        .output()
        .unwrap();
    out.status.success() && !String::from_utf8_lossy(&out.stdout).contains("verification failed")
}

fn files_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn flattening_copies_each_chain_into_one_image() {
    let mut vm = Vm::new(false);
    write(&vm.active(), 0, 0x11);
    let first = vm.snapshot();
    write(&vm.active(), 1, 0x22);
    vm.snapshot();
    // A branch, so the tree has more than one line.
    vm.run("snapshot.revert", json!({"snapshot": first}))
        .unwrap();
    write(&vm.active(), 2, 0x33);

    let made = vm
        .run("vm.make-template", json!({"flatten": true}))
        .unwrap();
    assert_eq!(made["snapshots_removed"], 2);
    let image = vm.active();
    assert_eq!(
        made["images"][0],
        json!(vm.bundle().spec().disks[0].file.as_str())
    );
    assert_eq!(
        read_header(&image).unwrap().backing_file,
        None,
        "stands alone"
    );
    assert!(reads(&image, 0, 0x11) && reads(&image, 2, 0x33));
    assert!(reads(&image, 1, 0), "the other branch's data isn't in it");
    assert_eq!(
        files_in(&vm.root.join("disks")),
        vec![image.file_name().unwrap().to_string_lossy().into_owned()],
        "every old image is gone"
    );
    assert!(!vm.root.join("snapshots").exists());
    assert_eq!(
        vm.run("snapshot.list", json!({})).unwrap(),
        json!({"current": null, "snapshots": []})
    );
    assert!(!vm.root.join("journal.json").exists());
    vm.bundle().verify_files().unwrap();

    // Converted back, it is an ordinary VM on that image.
    vm.run("template.to-vm", json!({})).unwrap();
    vm.snapshot();
    vm.bundle().verify_files().unwrap();
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn a_failed_flatten_leaves_the_vm_as_it_was() {
    let mut vm = Vm::new(false);
    vm.snapshot();
    let spec = vm.spec_text();
    let tree = fs::read_to_string(vm.root.join("snapshots.json")).unwrap();
    let disks = files_in(&vm.root.join("disks"));
    // A qemu-img that fails every command.
    vm.engine.host.qemu_img = Some(PathBuf::from("/bin/false"));

    assert!(matches!(
        vm.run("vm.make-template", json!({"flatten": true})),
        Err(CommandError::Failed(_))
    ));
    assert_eq!(vm.spec_text(), spec);
    assert_eq!(
        fs::read_to_string(vm.root.join("snapshots.json")).unwrap(),
        tree
    );
    assert_eq!(files_in(&vm.root.join("disks")), disks);
    assert!(!vm.root.join("journal.json").exists());
    vm.bundle().verify_files().unwrap();
}
