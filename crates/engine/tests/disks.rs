//! Disks (HW.2) and network adapters (HW.3) on real QEMU and qemu-img: adding a new
//! disk and a copy of an image, growing one, removing one with snapshots around (their
//! images stay), an encrypted VM's new disk encrypted with its key, and adapters added
//! and removed; the VM starting after each change.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use engine::jobs::State;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

const GIB: u64 = 1024 * 1024 * 1024;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    registry: Registry,
    engine: Engine,
    dir: TempDir,
}

impl Lab {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::detect();
        host.runtime_root = dir.path().join("run");
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.logs = dir.path().join("logs");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        Lab {
            registry: Registry::default(),
            engine: Engine::new(host),
            dir,
        }
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.engine.settle_jobs();
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn ok(&mut self, id: &str, arguments: Value) -> Value {
        self.run(id, arguments)
            .unwrap_or_else(|e| panic!("{id}: {e}"))
    }

    fn vm(&mut self, name: &str) -> PathBuf {
        let folder = self.dir.path().to_path_buf();
        let made = self.ok(
            "vm.create",
            json!({"folder": folder, "name": name, "disk-gib": 1, "memory-mib": 256,
                   "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"}),
        );
        PathBuf::from(made["bundle"].as_str().unwrap())
    }

    fn job(&mut self, id: &str, vm: &Path) {
        let started = self.ok(id, json!({"bundle": vm}));
        let job = self
            .engine
            .jobs()
            .get(started["job"].as_u64().unwrap())
            .unwrap();
        let until = Instant::now() + Duration::from_secs(120);
        while matches!(job.state(), State::Running { .. }) {
            assert!(Instant::now() < until, "{id} took too long");
            std::thread::sleep(Duration::from_millis(20));
        }
        self.engine.settle_jobs();
        assert!(matches!(job.state(), State::Done(_)), "{:?}", job.state());
    }

    /// Powers the VM on and off: QEMU opened every disk.
    fn starts(&mut self, vm: &Path) {
        self.ok("vm.power-on", json!({"bundle": vm}));
        std::thread::sleep(Duration::from_secs(2));
        let status = self.ok("vm.status", json!({"bundle": vm}));
        assert_eq!(status["running"], true, "{status}");
        self.ok("vm.power-off", json!({"bundle": vm}));
    }
}

fn spec(vm: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(vm.join("vm.json")).unwrap()).unwrap()
}

fn size_of(disks: &Value, id: &str) -> u64 {
    disks
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == id)
        .unwrap()["size_bytes"]
        .as_u64()
        .unwrap()
}

fn refused(result: Result<Value, CommandError>) -> String {
    match result {
        Err(CommandError::Disabled(why)) => why,
        Err(CommandError::BadArguments(whys)) => whys.join(" "),
        other => panic!("expected a refusal: {other:?}"),
    }
}

#[test]
#[ignore = "needs QEMU and qemu-img; run with --ignored"]
fn disks_are_added_grown_and_removed() {
    let mut lab = Lab::new();
    let vm = lab.vm("Disks");

    // A new empty disk, on the first disk's bus.
    let added = lab.ok("vm.disk-add", json!({"bundle": vm, "size-gib": 2}));
    assert_eq!(added["added"], "disk1");
    assert_eq!(size_of(&added["disks"], "disk1"), 2 * GIB);
    assert_eq!(spec(&vm)["disks"][1]["bus"], spec(&vm)["disks"][0]["bus"]);

    // A copy of a raw image, grown to its size; the original stays as it was.
    let raw = lab.dir.path().join("data.img");
    let mut bytes = vec![0_u8; 1024 * 1024];
    bytes[..10].copy_from_slice(b"hello-disk");
    std::fs::write(&raw, &bytes).unwrap();
    let added = lab.ok(
        "vm.disk-add",
        json!({"bundle": vm, "image": raw, "size-gib": 1, "bus": "virtio-blk", "ssd": "on"}),
    );
    assert_eq!(added["added"], "disk2");
    assert_eq!(size_of(&added["disks"], "disk2"), GIB);
    assert_eq!(std::fs::read(&raw).unwrap(), bytes);
    let disk2 = &spec(&vm)["disks"][2];
    assert_eq!(
        (disk2["bus"].as_str(), disk2["report_ssd"].as_str()),
        (Some("virtio-blk"), Some("on"))
    );
    let why = refused(lab.run("vm.disk-add", json!({"bundle": vm})));
    assert!(why.contains("size"), "{why}");

    // Grown, never shrunk.
    let grown = lab.ok(
        "vm.disk-grow",
        json!({"bundle": vm, "disk": "disk1", "size-gib": 3}),
    );
    assert_eq!(size_of(&grown["disks"], "disk1"), 3 * GIB);
    let why = refused(lab.run(
        "vm.disk-grow",
        json!({"bundle": vm, "disk": "disk1", "size-gib": 2}),
    ));
    assert!(why.contains("never shrink"), "{why}");
    lab.starts(&vm);

    // With a snapshot, removing disk1 deletes only its own new image: the frozen one
    // stays, and reverting brings the disk back.
    lab.ok("vm.snapshot", json!({"bundle": vm, "name": "Before"}));
    let frozen = vm.join("disks/disk1.qcow2");
    let current = vm.join(spec(&vm)["disks"][1]["file"].as_str().unwrap());
    assert_ne!(current, frozen);
    let removed = lab.ok(
        "vm.disk-remove",
        json!({"bundle": vm, "disk": "disk1", "delete-file": true}),
    );
    assert_eq!(removed["deleted"], true);
    assert!(!current.exists() && frozen.exists());
    assert!(
        spec(&vm)["disks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["id"] != "disk1")
    );
    lab.starts(&vm);
    lab.ok("vm.revert-current", json!({"bundle": vm}));
    assert!(
        spec(&vm)["disks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == "disk1")
    );
    lab.starts(&vm);

    // After the revert disk2 runs on a new image over its frozen one: only that new
    // image goes.
    let removed = lab.ok(
        "vm.disk-remove",
        json!({"bundle": vm, "disk": "disk2", "delete-file": true}),
    );
    assert_eq!(removed["deleted"], true, "{removed}");
    assert!(
        vm.join("disks/disk2.qcow2").exists(),
        "the frozen image stays"
    );
    lab.starts(&vm);

    // Not while it runs.
    lab.ok("vm.power-on", json!({"bundle": vm}));
    let why = refused(lab.run("vm.disk-add", json!({"bundle": vm, "size-gib": 1})));
    assert!(why.contains("Shut the VM down"), "{why}");
    lab.ok("vm.power-off", json!({"bundle": vm}));
}

#[test]
#[ignore = "needs QEMU and qemu-img; run with --ignored"]
fn an_encrypted_vms_new_disks_are_encrypted() {
    let mut lab = Lab::new();
    let vm = lab.vm("Sealed Disks");
    lab.job("vm.encrypt", &vm);
    let added = lab.ok("vm.disk-add", json!({"bundle": vm, "size-gib": 1}));
    assert_eq!(added["disks"][1]["encrypted"], true);
    let file = vm.join(spec(&vm)["disks"][1]["file"].as_str().unwrap());
    let info = Command::new(lab.engine.host.qemu_img.clone().unwrap())
        .args(["info", "--output=json"])
        .arg(&file)
        .output()
        .unwrap();
    let info: Value = serde_json::from_slice(&info.stdout).unwrap();
    assert_eq!(info["encrypted"], true, "{info}");
    let grown = lab.ok(
        "vm.disk-grow",
        json!({"bundle": vm, "disk": "disk1", "size-gib": 2}),
    );
    assert_eq!(size_of(&grown["disks"], "disk1"), 2 * GIB);
    lab.starts(&vm);
}

/// HW.3: a VM with added adapters (its own NAT on e1000e, and a disconnected one)
/// starts, and one removed again leaves it starting.
#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn added_network_adapters_start_with_the_vm() {
    let mut lab = Lab::new();
    let vm = lab.vm("Adapters");
    lab.ok("vm.nic-add", json!({"bundle": vm, "model": "e1000e"}));
    lab.ok(
        "vm.nic-add",
        json!({"bundle": vm, "network": "disconnected"}),
    );
    assert_eq!(spec(&vm)["nics"].as_array().unwrap().len(), 3);
    lab.starts(&vm);
    let why = refused(lab.run("vm.nic-add", json!({"bundle": vm})).and_then(|_| {
        lab.ok("vm.power-on", json!({"bundle": vm}));
        lab.run("vm.nic-remove", json!({"bundle": vm, "adapter": "net1"}))
    }));
    assert!(why.contains("Shut the VM down"), "{why}");
    lab.ok("vm.power-off", json!({"bundle": vm}));
    lab.ok("vm.nic-remove", json!({"bundle": vm, "adapter": "net1"}));
    lab.starts(&vm);
}

#[test]
#[ignore = "needs QEMU and qemu-img; run with --ignored"]
fn processor_options_start_with_the_vm() {
    let mut lab = Lab::new();
    let vm = lab.vm("Processors");
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get().min(2))
        .unwrap_or(1);
    lab.ok(
        "vm.set-cpus",
        json!({"bundle": vm, "cpus": cpus, "cores-per-socket": 1,
               "nested": false, "perf-counters": true}),
    );
    lab.starts(&vm);
}

#[test]
#[ignore = "needs QEMU and qemu-img; run with --ignored"]
fn devices_not_connected_at_power_on_start_unplugged() {
    let mut lab = Lab::new();
    let vm = lab.vm("Unplugged");
    let iso = lab.dir.path().join("disc.iso");
    std::fs::write(&iso, vec![0u8; 64 * 1024]).unwrap();
    lab.ok("vm.cdrom", json!({"bundle": vm, "image": iso}));
    for device in ["cd0", "net0"] {
        lab.ok(
            "vm.connect-at-power-on",
            json!({"bundle": vm, "device": device, "connected": false}),
        );
    }
    lab.ok("vm.power-on", json!({"bundle": vm}));
    let status = lab.ok("vm.device-status", json!({"bundle": vm}));
    let cd0 = &status["cdroms"][0];
    assert_eq!(cd0["image"], iso.to_str().unwrap(), "{status}");
    assert!(cd0["inserted"].is_null(), "empty at start: {status}");
    assert_eq!(status["nics"][0]["connected"], false, "{status}");
    // Connected by hand while it runs.
    lab.ok("vm.cdrom", json!({"bundle": vm, "image": iso}));
    lab.ok("vm.link", json!({"bundle": vm, "connected": true}));
    let status = lab.ok("vm.device-status", json!({"bundle": vm}));
    assert_eq!(
        status["cdroms"][0]["inserted"],
        iso.to_str().unwrap(),
        "{status}"
    );
    assert_eq!(status["nics"][0]["connected"], true, "{status}");
    lab.ok("vm.power-off", json!({"bundle": vm}));
}

#[test]
#[ignore = "needs QEMU and qemu-img; run with --ignored"]
fn usb_2_and_a_chosen_sound_device_start() {
    let mut lab = Lab::new();
    let vm = lab.vm("Usb2");
    lab.ok(
        "vm.set-usb-version",
        json!({"bundle": vm, "version": "2.0"}),
    );
    let listed = lab.ok("host.sound-devices", json!({}));
    if let Some(output) = listed["outputs"][0]["name"].as_str() {
        lab.ok("vm.sound-devices", json!({"bundle": vm, "output": output}));
    } else {
        eprintln!("no sound device listed: the default is used");
    }
    lab.starts(&vm);
}
