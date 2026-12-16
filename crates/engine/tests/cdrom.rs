//! CD/DVD drives (HW.1): changing and ejecting discs, shut down and running, and adding
//! and removing drives.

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

use bundle::Bundle;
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

    /// A small file standing in for an ISO (QEMU reads it as raw).
    fn image(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, vec![0u8; 64 * 1024]).unwrap();
        path
    }

    fn drives(&self) -> Vec<spec::Cdrom> {
        Bundle::open(Path::new(&self.vm))
            .unwrap()
            .spec()
            .cdroms
            .clone()
    }
}

#[test]
fn a_shut_down_vms_disc_is_changed_and_ejected() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let first = lab.drives()[0].id.clone();
    let iso = lab.image("installer.iso");
    let changed = lab
        .run("vm.cdrom", json!({"bundle": vm, "image": iso}))
        .unwrap();
    assert_eq!(changed["running"], false);
    assert_eq!(changed["drives"][0]["id"], first);
    assert_eq!(changed["drives"][0]["image"], iso.to_str().unwrap());
    assert_eq!(lab.drives()[0].image.as_deref(), iso.to_str());
    // Named by id, then ejected.
    let ejected = lab
        .run("vm.cdrom", json!({"bundle": vm, "drive": first}))
        .unwrap();
    assert_eq!(ejected["drives"][0]["image"], Value::Null);
    assert_eq!(lab.drives()[0].image, None);
}

#[test]
fn drives_are_added_and_removed_with_their_limits() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let before = lab.drives().len();
    let iso = lab.image("tools.iso");
    let added = lab
        .run("vm.cdrom-add", json!({"bundle": vm, "image": iso}))
        .unwrap();
    let id = added["added"].as_str().unwrap().to_owned();
    assert_eq!(lab.drives().len(), before + 1);
    let new = lab.drives().into_iter().find(|c| c.id == id).unwrap();
    assert_eq!(new.image.as_deref(), iso.to_str());
    assert_eq!(new.boot_order, None, "the boot order stays as it was");
    // Up to the limit, or until the SATA ports would leave none for the tools drive.
    let mut refused = None;
    for _ in 0..8 {
        match lab.run("vm.cdrom-add", json!({"bundle": vm})) {
            Ok(_) => {}
            Err(e) => {
                refused = Some(e);
                break;
            }
        }
    }
    let refused = refused.expect("adding stops somewhere").to_string();
    assert!(
        refused.contains("at most") || refused.contains("tools drive"),
        "{refused}"
    );
    assert!(lab.drives().len() <= spec::MAX_CDROMS);
    lab.run("vm.cdrom-remove", json!({"bundle": vm, "drive": id}))
        .unwrap();
    assert!(lab.drives().iter().all(|c| c.id != id));
    assert!(iso.exists(), "the image stays on this computer");
    assert!(matches!(
        lab.run("vm.cdrom-remove", json!({"bundle": vm, "drive": id})),
        Err(CommandError::Disabled(_))
    ));
}

#[test]
fn bad_images_and_drives_are_refused_with_why() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let folder = lab.dir.path().to_owned();
    for (arguments, words) in [
        (
            json!({"bundle": vm, "image": "/nonexistent/disc.iso"}),
            "not a file",
        ),
        (json!({"bundle": vm, "image": folder}), "not a file"),
        (
            json!({"bundle": vm, "drive": "cd9"}),
            "no CD/DVD drive \"cd9\"",
        ),
    ] {
        let refused = lab.run("vm.cdrom", arguments).unwrap_err().to_string();
        assert!(refused.contains(words), "{refused}");
    }
    assert!(matches!(
        lab.run("vm.cdrom", json!({"bundle": vm, "image": "relative.iso"})),
        Err(CommandError::BadArguments(_))
    ));
    // Without any drive, it says how to get one.
    let drives: Vec<String> = lab.drives().iter().map(|c| c.id.clone()).collect();
    for drive in drives {
        lab.run("vm.cdrom-remove", json!({"bundle": vm, "drive": drive}))
            .unwrap();
    }
    let refused = lab
        .run("vm.cdrom", json!({"bundle": vm}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("add one"), "{refused}");
}

#[test]
fn templates_keep_their_drives() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    lab.run("vm.make-template", json!({"bundle": vm})).unwrap();
    let iso = lab.image("x.iso");
    for (id, arguments) in [
        ("vm.cdrom", json!({"bundle": vm, "image": iso})),
        ("vm.cdrom-add", json!({"bundle": vm})),
    ] {
        assert!(
            matches!(lab.run(id, arguments), Err(CommandError::Disabled(_))),
            "{id}"
        );
    }
}

/// A running VM's disc changes at once, the guest seeing it, and the change is kept and
/// written in the VM's log; a drive added since it started says so.
#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_running_vms_disc_changes_and_ejects() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    let mut lab = Lab::on(dir, host);
    let vm = lab.vm.clone();
    let first = lab.drives()[0].id.clone();
    let iso = lab.image("live.iso");
    lab.run("vm.power-on", json!({"bundle": vm})).unwrap();

    let changed = lab
        .run("vm.cdrom", json!({"bundle": vm, "image": iso}))
        .unwrap();
    assert_eq!(changed["running"], true);
    assert_eq!(changed["drives"][0]["inserted"], iso.to_str().unwrap());
    let media = |lab: &mut Lab| {
        let said = lab.run("vm.cdrom-status", json!({"bundle": vm})).unwrap();
        said["drives"][0]["inserted"].as_str().map(PathBuf::from)
    };
    assert_eq!(media(&mut lab), Some(iso.clone()));
    assert_eq!(lab.drives()[0].image.as_deref(), iso.to_str(), "kept");

    // Another image in its place, then ejected.
    let other = lab.image("other.iso");
    lab.run("vm.cdrom", json!({"bundle": vm, "image": other}))
        .unwrap();
    assert_eq!(media(&mut lab), Some(other));
    lab.run("vm.cdrom", json!({"bundle": vm})).unwrap();
    assert_eq!(media(&mut lab), None);
    assert_eq!(lab.drives()[0].image, None);
    // Ejecting an empty drive is no error.
    lab.run("vm.cdrom", json!({"bundle": vm})).unwrap();

    // Drives are added only while the VM is shut down.
    assert!(matches!(
        lab.run("vm.cdrom-add", json!({"bundle": vm})),
        Err(CommandError::Disabled(_))
    ));

    lab.run("vm.power-off", json!({"bundle": vm})).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let log = std::fs::read_to_string(Path::new(&vm).join("Logs/vm.log")).unwrap();
    for words in [
        format!("CD/DVD {first}: {} put in", iso.display()),
        format!("CD/DVD {first}: disc ejected"),
        "command vm.cdrom (bundle, image): done".to_owned(),
    ] {
        assert!(log.contains(&words), "no {words:?} in\n{log}");
    }
}
