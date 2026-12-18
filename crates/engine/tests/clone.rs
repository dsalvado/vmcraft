//! Full clones: a new VM with the source's current state and nothing else of it.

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
use engine::commands::{CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    source: PathBuf,
}

impl Lab {
    /// A UEFI VM with a TPM, and a 1 GiB disk on this host's QEMU tools, or no disk and
    /// no programs when `offline`, so the test runs anywhere.
    fn new(offline: bool) -> Self {
        let dir = TempDir::new().unwrap();
        let registry = Registry::default();
        let mut host = if offline {
            let mut host = Host::empty(dir.path().join("run"));
            // Never run: the VM has no disk.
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
                    "memory-mib": 256, "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "uefi",
                    "tpm": true}),
                ),
            )
            .unwrap();
        let source = PathBuf::from(created["bundle"].as_str().unwrap());
        // As a VM that has run has them.
        fs::write(source.join("nvram/uefi-vars.fd"), b"boot entries").unwrap();
        fs::write(source.join("tpm/tpm2-00.permall"), b"sealed secrets").unwrap();
        Self {
            dir,
            registry,
            engine,
            source,
        }
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn clone(&mut self, extra: Value) -> Result<Value, CommandError> {
        let mut arguments = json!({"bundle": self.source});
        arguments.as_object_mut().unwrap().extend(args(extra));
        self.run("vm.clone", arguments)
    }
}

fn active(root: &Path) -> PathBuf {
    let bundle = Bundle::open(root).unwrap();
    root.join(bundle.spec().disks[0].file.as_str())
}

#[test]
fn a_clone_gets_its_own_identity_and_a_fresh_tpm() {
    let mut lab = Lab::new(true);
    // Host integration (spec 3): autostart isn't cloned; folders and USB rules are.
    let mut source = Bundle::open(&lab.source).unwrap();
    let mut spec = source.spec().clone();
    spec.autostart = Some(spec::Autostart {
        order: 1,
        delay_secs: 0,
        wait_for_agent: false,
    });
    spec.shared_folders = vec![spec::SharedFolder {
        name: "projects".into(),
        host_path: "/srv/projects".into(),
        read_only: false,
    }];
    spec.usb = vec![spec::UsbRule {
        vendor: "046d".into(),
        product: "c52b".into(),
        serial: None,
        label: None,
        auto_connect: true,
    }];
    source.save_spec(spec).unwrap();
    lab.run("vm.snapshot", json!({"bundle": lab.source}))
        .unwrap();
    let cloned = lab.clone(json!({})).unwrap();
    assert_eq!(cloned["name"], "Clone of Gold");
    assert_eq!(cloned["in_library"], true);
    let root = PathBuf::from(cloned["bundle"].as_str().unwrap());
    assert_eq!(root.parent(), lab.source.parent(), "next to the source");

    let source = Bundle::open(&lab.source).unwrap();
    let clone = Bundle::open(&root).unwrap();
    assert_ne!(clone.spec().id, source.spec().id);
    assert!(source.spec().autostart.is_some() && clone.spec().autostart.is_none());
    assert_eq!(clone.spec().shared_folders, source.spec().shared_folders);
    assert_eq!(clone.spec().usb, source.spec().usb);
    assert_eq!(cloned["id"], json!(clone.spec().id));
    assert_ne!(clone.spec().nics[0].mac, source.spec().nics[0].mac);
    assert_eq!(clone.spec().memory_mib, source.spec().memory_mib);
    assert_eq!(clone.spec().firmware, source.spec().firmware);
    assert_eq!(
        fs::read(root.join("nvram/uefi-vars.fd")).unwrap(),
        b"boot entries"
    );
    assert!(root.join("tpm").is_dir());
    assert_eq!(
        fs::read_dir(root.join("tpm")).unwrap().count(),
        0,
        "a fresh TPM"
    );
    assert!(
        clone.snapshots().unwrap().is_empty(),
        "snapshots stay with the source"
    );
    clone.verify_files().unwrap();

    let library = lab.run("library.list", json!({})).unwrap();
    assert_eq!(library["vms"].as_array().unwrap().len(), 2);

    // A name and folder of the user's choosing; a folder taken is refused, untouched.
    let elsewhere = lab.dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let named = lab
        .clone(json!({"name": "Test Box", "folder": elsewhere}))
        .unwrap();
    assert!(Path::new(named["bundle"].as_str().unwrap()).starts_with(&elsewhere));
    assert!(matches!(
        lab.clone(json!({"name": "Test Box", "folder": elsewhere})),
        Err(CommandError::Failed(_))
    ));
    Bundle::open(Path::new(named["bundle"].as_str().unwrap())).unwrap();

    // A template never starts with the host either.
    let mut named_bundle = Bundle::open(Path::new(named["bundle"].as_str().unwrap())).unwrap();
    let mut spec = named_bundle.spec().clone();
    spec.autostart = Some(spec::Autostart {
        order: 0,
        delay_secs: 0,
        wait_for_agent: false,
    });
    named_bundle.save_spec(spec).unwrap();
    lab.run("vm.make-template", json!({"bundle": named["bundle"]}))
        .unwrap();
    let template = Bundle::open(Path::new(named["bundle"].as_str().unwrap())).unwrap();
    assert!(template.spec().template && template.spec().autostart.is_none());
}

#[test]
fn a_suspended_vm_is_not_cloned() {
    let mut lab = Lab::new(true);
    let bundle = Bundle::open(&lab.source).unwrap();
    fs::write(bundle.prepare_suspend().unwrap(), b"state").unwrap();
    bundle
        .save_suspended(&SuspendInfo {
            version: 1,
            saved: 0,
            qemu: (8, 2),
            devices: 2,
            hyperv: 1,
        })
        .unwrap();
    assert!(
        matches!(lab.clone(json!({})), Err(CommandError::Disabled(why)) if why.contains("suspended"))
    );
    let library = lab.run("library.list", json!({})).unwrap();
    assert_eq!(library["vms"].as_array().unwrap().len(), 1);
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

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn a_full_clone_copies_the_current_state_into_one_image() {
    let mut lab = Lab::new(false);
    write(&active(&lab.source), 0, 0x11);
    lab.run("vm.snapshot", json!({"bundle": lab.source}))
        .unwrap();
    write(&active(&lab.source), 1, 0x22);

    let cloned = lab.clone(json!({})).unwrap();
    let root = PathBuf::from(cloned["bundle"].as_str().unwrap());
    let image = active(&root);
    assert_eq!(image, root.join("disks/disk0.qcow2"));
    assert_eq!(read_header(&image).unwrap().backing_file, None);
    assert!(reads(&image, 0, 0x11) && reads(&image, 1, 0x22));

    // The two are independent from here on.
    write(&image, 2, 0x33);
    assert!(reads(&active(&lab.source), 2, 0));
    Bundle::open(&lab.source).unwrap().verify_files().unwrap();

    // A template is cloned the same way.
    lab.run("vm.make-template", json!({"bundle": lab.source}))
        .unwrap();
    let again = lab.clone(json!({"name": "From Template"})).unwrap();
    let image = active(Path::new(again["bundle"].as_str().unwrap()));
    assert!(reads(&image, 0, 0x11) && reads(&image, 1, 0x22));
    assert!(
        !Bundle::open(Path::new(again["bundle"].as_str().unwrap()))
            .unwrap()
            .spec()
            .template
    );
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn a_failed_clone_leaves_nothing_behind() {
    let mut lab = Lab::new(false);
    lab.engine.host.qemu_img = Some(PathBuf::from("/bin/false"));
    assert!(matches!(lab.clone(json!({})), Err(CommandError::Failed(_))));
    assert!(!lab.dir.path().join("Clone of Gold").exists());
    assert!(
        !lab.dir
            .path()
            .join(bundle::folder_name_for("Clone of Gold"))
            .exists()
    );
    let library = lab.run("library.list", json!({})).unwrap();
    assert_eq!(library["vms"].as_array().unwrap().len(), 1);
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn a_snapshot_is_cloned_as_it_was() {
    let mut lab = Lab::new(false);
    write(&active(&lab.source), 0, 0x11);
    let taken = lab
        .run("vm.snapshot", json!({"bundle": lab.source}))
        .unwrap();
    let snapshot = taken["snapshot"]["id"].as_str().unwrap().to_owned();
    write(&active(&lab.source), 0, 0x33);
    write(&active(&lab.source), 1, 0x22);
    fs::write(lab.source.join("nvram/uefi-vars.fd"), b"newer entries").unwrap();

    let cloned = lab
        .clone(json!({"snapshot": snapshot, "name": "Then"}))
        .unwrap();
    let root = PathBuf::from(cloned["bundle"].as_str().unwrap());
    let image = active(&root);
    assert!(reads(&image, 0, 0x11) && reads(&image, 1, 0));
    assert_eq!(
        fs::read(root.join("nvram/uefi-vars.fd")).unwrap(),
        b"boot entries",
        "the snapshot's UEFI variables"
    );

    assert!(matches!(
        lab.clone(json!({"snapshot": snapshot, "linked": true, "name": "No"})),
        Err(CommandError::Disabled(_))
    ));
    assert!(matches!(
        lab.clone(json!({"snapshot": uuid::Uuid::new_v4().to_string(), "name": "No"})),
        Err(CommandError::Disabled(why)) if why.contains("no snapshot")
    ));
}
