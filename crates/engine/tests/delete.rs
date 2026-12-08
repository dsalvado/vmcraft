//! Deleting snapshots: what every remaining snapshot and the VM see must not change.
//!
//! The tests write a known pattern into each layer with `qemu-io` and read the patterns
//! back through the chains after each deletion. They need `qemu-img` and `qemu-io`
//! (and QEMU for the running case), so they are ignored by default; CI's `qemu` job
//! runs them.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};
use std::process::Command;

use bundle::{Bundle, read_header};
use engine::Engine;
use engine::commands::{CommandError, Registry};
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
    /// A BIOS VM with a 1 GiB disk, on this host's QEMU tools.
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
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
                &args(
                    json!({"folder": dir.path(), "name": "Layers", "disk-gib": 1,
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

    fn snapshot(&mut self) -> String {
        let taken = self.run("vm.snapshot", json!({})).unwrap();
        taken["snapshot"]["id"].as_str().unwrap().to_owned()
    }

    fn bundle(&self) -> Bundle {
        Bundle::open(&self.root).unwrap()
    }

    /// The image the VM writes to now.
    fn active(&self) -> PathBuf {
        self.root.join(self.bundle().spec().disks[0].file.as_str())
    }

    /// The image holding disk0 at `snapshot`.
    fn image_of(&self, snapshot: &str) -> PathBuf {
        let spec = self
            .bundle()
            .snapshot_spec(snapshot.parse().unwrap())
            .unwrap();
        self.root.join(spec.disks[0].file.as_str())
    }
}

/// Writes 64 KiB of `pattern` at `slot` × 64 KiB into `image`.
fn write(image: &Path, slot: u32, pattern: u8) {
    qemu_io(
        image,
        &format!("write -P {pattern} {}k 64k", slot * 64),
        true,
    );
}

/// Whether `image`, through its backing chain, reads `pattern` at `slot`.
fn reads(image: &Path, slot: u32, pattern: u8) -> bool {
    qemu_io(
        image,
        &format!("read -P {pattern} {}k 64k", slot * 64),
        false,
    )
}

fn qemu_io(image: &Path, command: &str, must: bool) -> bool {
    let out = Command::new("qemu-io")
        .args(["-f", "qcow2", "-c", command])
        .arg(image)
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    let ok = out.status.success() && !text.contains("Pattern verification failed");
    assert!(ok || !must, "qemu-io {command}: {text}");
    ok
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn deleting_snapshots_in_a_line_keeps_what_the_vm_sees() {
    let mut vm = Vm::new();
    write(&vm.active(), 0, 0x11);
    let first = vm.snapshot();
    write(&vm.active(), 1, 0x22);
    let second = vm.snapshot();
    write(&vm.active(), 2, 0x33);
    let base = vm.image_of(&first);
    let middle = vm.image_of(&second);

    // The middle one, which the VM's state is built on.
    assert_eq!(
        vm.run("snapshot.delete", json!({"snapshot": second}))
            .unwrap()["deleted"],
        json!(second)
    );
    let active = vm.active();
    for (slot, pattern) in [(0, 0x11), (1, 0x22), (2, 0x33)] {
        assert!(reads(&active, slot, pattern), "slot {slot}");
    }
    assert!(!middle.exists(), "its image is gone");
    assert!(!vm.root.join(format!("snapshots/{second}")).exists());
    let listed = vm.run("snapshot.list", json!({})).unwrap();
    assert_eq!(listed["current"], json!(first));
    assert_eq!(listed["snapshots"].as_array().unwrap().len(), 1);
    assert_eq!(
        read_header(&active).unwrap().backing_file.as_deref(),
        base.file_name().unwrap().to_str()
    );
    vm.bundle().verify_files().unwrap();

    // Then the first, the base image itself: the VM's disk stands alone.
    vm.run("snapshot.delete", json!({"snapshot": first}))
        .unwrap();
    for (slot, pattern) in [(0, 0x11), (1, 0x22), (2, 0x33)] {
        assert!(reads(&active, slot, pattern), "slot {slot}");
    }
    assert!(!base.exists());
    assert_eq!(read_header(&active).unwrap().backing_file, None);
    let listed = vm.run("snapshot.list", json!({})).unwrap();
    assert_eq!(listed, json!({"current": null, "snapshots": []}));
    vm.bundle().verify_files().unwrap();
    assert!(!vm.root.join("journal.json").exists());

    // And snapshots start again from there.
    vm.snapshot();
    vm.bundle().verify_files().unwrap();
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn deleting_a_branch_point_keeps_every_branch() {
    let mut vm = Vm::new();
    write(&vm.active(), 0, 0x11);
    let root = vm.snapshot();
    write(&vm.active(), 1, 0x22);
    let left = vm.snapshot();
    vm.run("snapshot.revert", json!({"snapshot": root}))
        .unwrap();
    write(&vm.active(), 1, 0x44);
    let right = vm.snapshot();
    write(&vm.active(), 2, 0x55);

    vm.run("snapshot.delete", json!({"snapshot": root}))
        .unwrap();
    let left_image = vm.image_of(&left);
    let right_image = vm.image_of(&right);
    assert!(reads(&left_image, 0, 0x11) && reads(&left_image, 1, 0x22));
    assert!(reads(&right_image, 0, 0x11) && reads(&right_image, 1, 0x44));
    let active = vm.active();
    assert!(reads(&active, 0, 0x11) && reads(&active, 1, 0x44) && reads(&active, 2, 0x55));
    let listed = vm.run("snapshot.list", json!({})).unwrap();
    assert_eq!(listed["current"], json!(right));
    for snapshot in listed["snapshots"].as_array().unwrap() {
        assert_eq!(
            snapshot["parent"],
            Value::Null,
            "both branches are roots now"
        );
    }
    vm.bundle().verify_files().unwrap();

    // A leaf that nothing is based on just goes.
    vm.run("snapshot.delete", json!({"snapshot": left}))
        .unwrap();
    assert!(!left_image.exists());
    assert!(reads(&active, 1, 0x44));
    vm.bundle().verify_files().unwrap();
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn an_interrupted_deletion_is_finished() {
    let mut vm = Vm::new();
    write(&vm.active(), 0, 0x11);
    let first = vm.snapshot();
    write(&vm.active(), 1, 0x22);
    let second = vm.snapshot();
    write(&vm.active(), 2, 0x33);

    // Deleting the first, stopped after its dependent was merged, before the tree
    // changed: as a crash would leave it.
    let bundle = vm.bundle();
    let lock = bundle.lock().unwrap();
    bundle.begin_delete(&lock, first.parse().unwrap()).unwrap();
    let dependent = vm.image_of(&second);
    let merged = Command::new("qemu-img")
        .args(["rebase", "-q", "-f", "qcow2", "-b", ""])
        .arg(&dependent)
        .status()
        .unwrap();
    assert!(merged.success());
    drop(lock);
    let checked = vm.run("vm.verify", json!({})).unwrap();
    assert_eq!(
        checked["repaired"],
        "An interrupted snapshot deletion was finished."
    );
    assert_eq!(checked["snapshots"], 1);
    let active = vm.active();
    for (slot, pattern) in [(0, 0x11), (1, 0x22), (2, 0x33)] {
        assert!(reads(&active, slot, pattern), "slot {slot}");
    }
    assert!(!vm.root.join(format!("snapshots/{first}")).exists());
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_running_vm_keeps_the_snapshots_it_is_built_on() {
    let mut vm = Vm::new();
    let first = vm.snapshot();
    let second = vm.snapshot();
    let third = vm.snapshot();
    // Back on the first, so the second and third are a branch the VM doesn't use.
    vm.run("snapshot.revert", json!({"snapshot": first}))
        .unwrap();
    vm.run("vm.power-on", json!({})).unwrap();

    assert_eq!(
        vm.run("snapshot.delete", json!({"snapshot": first})),
        Err(CommandError::Disabled(
            "The running VM's current state is built on this snapshot; shut the VM down to delete it."
                .into()
        ))
    );
    // The second is merged into the third, reading the first's image, which QEMU has
    // open.
    vm.run("snapshot.delete", json!({"snapshot": second}))
        .unwrap();
    let listed = vm.run("snapshot.list", json!({})).unwrap();
    let parent_of_third = listed["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!(third))
        .unwrap()["parent"]
        .clone();
    assert_eq!(parent_of_third, json!(first));
    assert_eq!(vm.run("vm.status", json!({})).unwrap()["state"], "running");
    vm.run("vm.power-off", json!({})).unwrap();
    vm.bundle().verify_files().unwrap();
}
