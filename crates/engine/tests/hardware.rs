//! Memory and processors (HW.4): changed while the VM is shut down, checked against this
//! host.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// A VM made by `vm.create` (no disk) on `host`, everything in a temporary folder.
struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    vm: String,
}

impl Lab {
    fn on(dir: TempDir, mut host: Host) -> Self {
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.logs = dir.path().join("logs");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        let mut lab = Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
            vm: String::new(),
        };
        let folder = lab.dir.path().to_owned();
        let created = lab
            .run(
                "vm.create",
                json!({"folder": folder, "name": "dev", "disk-gib": 0, "memory-mib": 256,
                       "cpus": 1}),
            )
            .unwrap();
        lab.vm = created["bundle"].as_str().unwrap().to_owned();
        lab
    }

    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::empty(dir.path().join("run"));
        host.qemu_img = Some(PathBuf::from("/nonexistent/qemu-img"));
        host.qemu_version = Some((8, 2));
        Self::on(dir, host)
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }
}

fn spec(lab: &Lab) -> spec::VmSpec {
    bundle::Bundle::open(Path::new(&lab.vm))
        .unwrap()
        .spec()
        .clone()
}

#[test]
fn memory_and_processors_change() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let said = lab
        .run("vm.set-memory", json!({"bundle": vm, "memory-mib": 1024}))
        .unwrap();
    assert_eq!(said["memory_mib"], 1024);
    assert_eq!(spec(&lab).memory_mib, 1024);
    let said = lab
        .run(
            "vm.set-cpus",
            json!({"bundle": vm, "cpus": 1, "cpu-model": "x86-64-v2"}),
        )
        .unwrap();
    assert_eq!(said["cpus"], 1);
    assert_eq!(said["cpu_model"], "x86-64-v2");
    // The model stays when it isn't given.
    lab.run("vm.set-cpus", json!({"bundle": vm, "cpus": 1}))
        .unwrap();
    assert_eq!(spec(&lab).cpu.model, "x86-64-v2");
}

#[test]
fn sockets_nesting_and_counters_are_kept() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let threads = std::thread::available_parallelism().unwrap().get();
    if threads < 2 {
        eprintln!("one logical processor: skipped");
        return;
    }
    let said = lab
        .run(
            "vm.set-cpus",
            json!({"bundle": vm, "cpus": 2, "cores-per-socket": 1, "perf-counters": true}),
        )
        .unwrap();
    assert_eq!(said["cores_per_socket"], 1);
    assert_eq!(said["perf_counters"], true);
    assert_eq!(spec(&lab).cpu.cores_per_socket, Some(1));
    // Turning nesting off is always allowed; on only where KVM allows it.
    lab.run(
        "vm.set-cpus",
        json!({"bundle": vm, "cpus": 2, "nested": false}),
    )
    .unwrap();
    assert_eq!(spec(&lab).cpu.nested, Some(false));
    let on = lab.run(
        "vm.set-cpus",
        json!({"bundle": vm, "cpus": 2, "nested": true}),
    );
    match engine::commands::hardware::nesting_allowed(&engine::commands::hardware::host_nesting()) {
        Ok(()) => assert_eq!(spec(&lab).cpu.nested, Some(true), "{on:?}"),
        Err(why) => assert!(on.unwrap_err().to_string().contains(&why[..20])),
    }
    // A count the sockets can't share is refused, and nothing changes.
    let refused = lab
        .run(
            "vm.set-cpus",
            json!({"bundle": vm, "cpus": 2, "cores-per-socket": 4}),
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains("divides"), "{refused}");
    assert_eq!(spec(&lab).cpu.cores_per_socket, Some(1));
}

#[test]
fn more_than_this_computer_has_is_refused() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let threads = std::thread::available_parallelism().unwrap().get();
    let refused = lab
        .run("vm.set-cpus", json!({"bundle": vm, "cpus": threads + 1}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("logical processors"), "{refused}");
    let refused = lab
        .run(
            "vm.set-memory",
            json!({"bundle": vm, "memory-mib": spec::MAX_MEMORY_MIB}),
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains("of memory"), "{refused}");
    assert!(matches!(
        lab.run(
            "vm.set-cpus",
            json!({"bundle": vm, "cpus": 1, "cpu-model": "pentium"})
        ),
        Err(CommandError::BadArguments(_))
    ));
    assert_eq!(spec(&lab).memory_mib, 256, "nothing changed");
}

#[test]
fn templates_keep_their_hardware() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    lab.run("vm.make-template", json!({"bundle": vm})).unwrap();
    assert!(matches!(
        lab.run("vm.set-memory", json!({"bundle": vm, "memory-mib": 512})),
        Err(CommandError::Disabled(_))
    ));
}
