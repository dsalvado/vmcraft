//! The console's device bar (LOG.5): the devices read it polls, and network cables
//! pulled out and plugged in.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};
use std::time::Duration;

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
    fn on(dir: TempDir, mut host: Host, disk_gib: u64) -> Self {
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
                json!({"folder": folder, "name": "dev", "disk-gib": disk_gib, "memory-mib": 256,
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
        Self::on(dir, host, 0)
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }
}

#[test]
fn a_shut_down_vms_devices_are_listed() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let said = lab.run("vm.device-status", json!({"bundle": vm})).unwrap();
    assert_eq!(said["running"], false);
    assert_eq!(said["accelerator"], Value::Null);
    assert_eq!(said["cpus"], 1);
    assert_eq!(said["memory_mib"], 256);
    assert!(said["disks"].as_array().unwrap().is_empty());
    let cdroms = said["cdroms"].as_array().unwrap();
    assert!(!cdroms.is_empty());
    assert!(cdroms[0].get("inserted").is_none(), "only while it runs");
    let nic = &said["nics"][0];
    assert_eq!(nic["mode"], "nat");
    assert_eq!(nic["network"], Value::Null);
    assert!(nic["mac"].as_str().unwrap().contains(':'));
    assert!(nic.get("connected").is_none(), "only while it runs");
    assert!(said["usb"].as_array().unwrap().is_empty());
    assert!(said["shares"].as_array().unwrap().is_empty());
}

#[test]
fn cables_are_pulled_only_while_the_vm_runs() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let refused = lab
        .run("vm.link", json!({"bundle": vm, "connected": false}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("isn't running"), "{refused}");
    assert!(matches!(
        lab.run("vm.link", json!({"bundle": vm})),
        Err(CommandError::BadArguments(_))
    ));
}

/// A running VM says how QEMU runs it, how much each disk read and wrote, and which
/// cables are plugged in; a cable pulled out is seen by QEMU and written in the log.
#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_running_vms_devices_and_cables() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    let mut lab = Lab::on(dir, host, 1);
    let vm = lab.vm.clone();
    lab.run("vm.power-on", json!({"bundle": vm})).unwrap();
    // The firmware reads the disk looking for something to boot.
    std::thread::sleep(Duration::from_secs(3));
    let said = lab.run("vm.device-status", json!({"bundle": vm})).unwrap();
    assert_eq!(said["running"], true);
    assert!(
        ["kvm", "tcg"].contains(&said["accelerator"].as_str().unwrap()),
        "{said}"
    );
    let disk = &said["disks"][0];
    assert!(disk["read_bytes"].as_u64().is_some(), "{said}");
    assert!(disk["written_bytes"].as_u64().is_some(), "{said}");
    assert_eq!(said["nics"][0]["connected"], true);
    assert_eq!(said["cdroms"][0]["inserted"], Value::Null);

    let adapter = said["nics"][0]["id"].as_str().unwrap().to_owned();
    let pulled = lab
        .run("vm.link", json!({"bundle": vm, "connected": false}))
        .unwrap();
    assert_eq!(pulled["nics"][0]["connected"], false);
    let unknown = lab
        .run(
            "vm.link",
            json!({"bundle": vm, "adapter": "net9", "connected": true}),
        )
        .unwrap_err()
        .to_string();
    assert!(unknown.contains("no network adapter"), "{unknown}");
    let plugged = lab
        .run(
            "vm.link",
            json!({"bundle": vm, "adapter": adapter, "connected": true}),
        )
        .unwrap();
    assert_eq!(plugged["nics"][0]["connected"], true);

    lab.run("vm.power-off", json!({"bundle": vm})).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let log = std::fs::read_to_string(Path::new(&vm).join("Logs/vm.log")).unwrap();
    for words in [
        format!("network adapter {adapter}: cable pulled out"),
        format!("network adapter {adapter}: cable plugged in"),
    ] {
        assert!(log.contains(&words), "no {words:?} in\n{log}");
    }
    assert!(
        !log.contains("command vm.device-status"),
        "the bar's polling stays out of the VM's log"
    );
}
