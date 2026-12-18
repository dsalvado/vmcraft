//! Moving a VM out (M7.3): `vm.move` writes a package as a job and marks the VM moved
//! away; a moved VM can't start or change until `vm.move-back`.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use bundle::Bundle;
use engine::Engine;
use engine::commands::{Availability, CommandError, Registry};
use engine::disk::chain_json;
use engine::host::{Host, Secrets};
use engine::jobs::State;
use engine::linked::full_chains;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    /// Where packages go.
    away: PathBuf,
}

impl Lab {
    fn on(dir: TempDir, mut host: Host) -> Self {
        host.runtime_root = dir.path().join("run");
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.logs = dir.path().join("logs");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        let away = dir.path().join("usb-drive");
        fs::create_dir(&away).unwrap();
        Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
            away,
        }
    }

    /// No QEMU or qemu-img: VMs without disks.
    fn offline() -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::empty(dir.path().join("run"));
        host.qemu_version = Some((8, 2));
        Self::on(dir, host)
    }

    fn real() -> Self {
        let dir = TempDir::new().unwrap();
        Self::on(dir, Host::detect())
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn create(&mut self, name: &str, disk_gib: u64) -> PathBuf {
        let folder = self.dir.path().to_owned();
        let made = self
            .run(
                "vm.create",
                json!({"folder": folder, "name": name, "disk-gib": disk_gib, "memory-mib": 256,
                       "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"}),
            )
            .unwrap();
        PathBuf::from(made["bundle"].as_str().unwrap())
    }

    /// Starts `vm.move` and waits for its job's work, without settling it.
    fn start_move(&mut self, vm: &Path, extra: Value) -> (u64, PathBuf) {
        let mut arguments = json!({"bundle": vm, "folder": self.away});
        arguments.as_object_mut().unwrap().extend(args(extra));
        let started = self.run("vm.move", arguments).unwrap();
        let id = started["job"].as_u64().unwrap();
        let package = PathBuf::from(started["package"].as_str().unwrap());
        let job = self.engine.jobs().get(id).unwrap();
        let until = Instant::now() + Duration::from_secs(120);
        while matches!(job.state(), State::Running { .. }) {
            assert!(Instant::now() < until, "the move took too long");
            std::thread::sleep(Duration::from_millis(10));
        }
        (id, package)
    }

    /// Moves `vm` and returns the job's result.
    fn move_vm(&mut self, vm: &Path, extra: Value) -> Value {
        let (id, _) = self.start_move(vm, extra);
        self.engine.settle_jobs();
        match self.engine.jobs().get(id).unwrap().state() {
            State::Done(result) => result,
            other => panic!("the move ended {other:?}"),
        }
    }

    fn available(&self, id: &str, vm: &Path) -> Availability {
        self.registry
            .availability(&self.engine, id, &args(json!({"bundle": vm})))
    }

    /// Unpacks `package` and returns the folder holding `vm/` (and `template/`).
    fn unpack(&self, package: &Path) -> (package::Package, PathBuf) {
        let staging = self.dir.path().join(format!(
            "unpacked-{}",
            package.file_name().unwrap().to_str().unwrap()
        ));
        let unpacked = package::extract(package, &staging, &mut |_| true).unwrap();
        (unpacked, staging)
    }
}

#[test]
fn a_vm_moves_into_a_package_and_stays_here_marked_moved_away() {
    let mut lab = Lab::offline();
    let vm = lab.create("Web Server", 0);
    let result = lab.move_vm(&vm, json!({}));
    let package = PathBuf::from(result["package"].as_str().unwrap());
    assert_eq!(package, lab.away.join("Web Server.vmcraftpkg"));
    assert!(package.is_file());
    assert_eq!(result["flattened"], 0);
    assert_eq!(result["discarded_state"], false);

    let header = package::peek(&package).unwrap();
    let spec = Bundle::open(&vm).unwrap().spec().clone();
    assert_eq!(header.vm.id, spec.id);
    assert_eq!(header.vm.name, "Web Server");
    assert!(header.template.is_none());
    let (unpacked, staging) = lab.unpack(&package);
    assert!(
        unpacked
            .files
            .iter()
            .any(|(_, path)| path.as_str() == "vm.json")
    );
    let moved = Bundle::open(&staging.join("vm")).unwrap();
    assert_eq!(moved.spec().nics[0].mac, spec.nics[0].mac, "MACs travel");
    assert!(moved.moved_away().unwrap().is_none(), "the mark stays here");
    moved.verify_files().unwrap();

    // Here, it is marked moved away.
    let status = lab.run("vm.status", json!({"bundle": vm})).unwrap();
    assert_eq!(status["state"], "moved");
    assert_eq!(status["package"], package.to_str().unwrap());
    for id in [
        "vm.power-on",
        "vm.set-memory",
        "vm.snapshot",
        "vm.move",
        "vm.clone",
    ] {
        match lab.available(id, &vm) {
            Availability::Disabled(why) => assert!(why.contains("moved to another host"), "{why}"),
            other => panic!("{id} is {other:?}"),
        }
    }
    let refused = lab
        .run("vm.power-on", json!({"bundle": vm}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("Take the move back"), "{refused}");
    // Reading it still works.
    lab.run("vm.info", json!({"bundle": vm})).unwrap();
    assert_eq!(lab.available("vm.move-back", &vm), Availability::Enabled);

    // Taking the move back.
    let back = lab.run("vm.move-back", json!({"bundle": vm})).unwrap();
    assert_eq!(back["package"], package.to_str().unwrap());
    assert!(package.is_file(), "the package is kept");
    let status = lab.run("vm.status", json!({"bundle": vm})).unwrap();
    assert_eq!(status["state"], "stopped");
    assert_eq!(lab.available("vm.set-memory", &vm), Availability::Enabled);
    assert!(matches!(
        lab.available("vm.move-back", &vm),
        Availability::Disabled(_)
    ));

    // A second move doesn't overwrite the first package.
    let again = lab.move_vm(&vm, json!({}));
    assert_eq!(
        again["package"],
        lab.away.join("Web Server 2.vmcraftpkg").to_str().unwrap()
    );
}

#[test]
fn a_suspended_vm_moves_only_without_its_saved_state() {
    let mut lab = Lab::offline();
    let vm = lab.create("Sleepy", 0);
    let bundle = Bundle::open(&vm).unwrap();
    let memory = bundle.prepare_suspend().unwrap();
    fs::write(&memory, b"saved memory").unwrap();
    bundle
        .save_suspended(&bundle::SuspendInfo {
            version: bundle::SuspendInfo::VERSION,
            saved: 1,
            qemu: (8, 2),
            devices: 3,
            hyperv: 1,
        })
        .unwrap();
    let away = lab.away.clone();
    let refused = lab
        .run("vm.move", json!({"bundle": vm, "folder": away}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("suspended"), "{refused}");
    assert!(bundle.suspended().unwrap().is_some(), "kept when refused");

    let result = lab.move_vm(&vm, json!({"discard-state": true}));
    assert_eq!(result["discarded_state"], true);
    assert!(bundle.suspended().unwrap().is_none());
    let (unpacked, _) = lab.unpack(Path::new(result["package"].as_str().unwrap()));
    assert!(
        unpacked
            .files
            .iter()
            .all(|(_, path)| !path.as_str().starts_with("suspend/"))
    );
}

#[test]
fn bad_destinations_are_refused() {
    let mut lab = Lab::offline();
    let vm = lab.create("Box", 0);
    let missing = lab.dir.path().join("nowhere");
    let refused = lab
        .run("vm.move", json!({"bundle": vm, "folder": missing}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("isn't a folder"), "{refused}");
    let refused = lab
        .run("vm.move", json!({"bundle": vm, "folder": vm}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("outside the VM's own"), "{refused}");
    assert!(matches!(
        lab.run("vm.move", json!({"bundle": vm})),
        Err(CommandError::BadArguments(_))
    ));
    assert!(!bundle::is_moved_away(&vm));
}

#[test]
fn a_move_cancelled_at_its_last_step_leaves_no_package() {
    let mut lab = Lab::offline();
    let vm = lab.create("Undecided", 0);
    let (id, package) = lab.start_move(&vm, json!({}));
    let job = lab.engine.jobs().get(id).unwrap();
    assert_eq!(job.state(), State::Finishing);
    assert!(package.is_file(), "written, waiting for its last step");
    job.cancel();
    lab.engine.settle_jobs();
    assert_eq!(job.state(), State::Cancelled);
    assert!(!package.exists(), "a cancelled move leaves no package");
    assert!(!bundle::is_moved_away(&vm));
    assert_eq!(
        fs::read_dir(&lab.away).unwrap().count(),
        0,
        "no partial files"
    );
}

/// Writes 64 KiB of `pattern` at `slot` × 64 KiB into the top of `chain`.
fn write(chain: &[PathBuf], slot: u32, pattern: u8) {
    assert!(qemu_io(
        chain,
        &format!("write -P {pattern} {}k 64k", slot * 64)
    ));
}

fn reads(chain: &[PathBuf], slot: u32, pattern: u8) -> bool {
    qemu_io(chain, &format!("read -P {pattern} {}k 64k", slot * 64))
}

fn qemu_io(chain: &[PathBuf], command: &str) -> bool {
    let out = Command::new("qemu-io")
        .args(["-c", command])
        .arg(chain_json(chain).unwrap())
        .output()
        .unwrap();
    out.status.success() && !String::from_utf8_lossy(&out.stdout).contains("verification failed")
}

/// A linked clone moves flattened (standalone disks, snapshots kept, the data its
/// template gave it included) or with its template; a template with clones stays.
#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn a_linked_clone_moves_flattened_or_with_its_template() {
    let mut lab = Lab::real();
    let gold = lab.create("Gold", 1);
    let library = lab.engine.host.library.clone();
    let chain = |vm: &Path| full_chains(&Bundle::open(vm).unwrap(), &library).unwrap()[0].clone();
    write(&chain(&gold), 0, 0x11);
    lab.run("vm.make-template", json!({"bundle": gold}))
        .unwrap();
    let made = lab
        .run(
            "vm.clone",
            json!({"bundle": gold, "linked": true, "name": "Clone"}),
        )
        .unwrap();
    let clone = PathBuf::from(made["bundle"].as_str().unwrap());
    write(&chain(&clone), 1, 0x22);
    lab.run("vm.snapshot", json!({"bundle": clone})).unwrap();
    write(&chain(&clone), 2, 0x33);

    // The template has a clone: it stays.
    let away = lab.away.clone();
    let refused = lab
        .run("vm.move", json!({"bundle": gold, "folder": away}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("Linked clones are built on"), "{refused}");

    // Flattened: the package's disks stand alone and read what the clone read.
    let flat = lab.move_vm(&clone, json!({}));
    assert_eq!(flat["flattened"], 1);
    let package = PathBuf::from(flat["package"].as_str().unwrap());
    assert!(package::peek(&package).unwrap().template.is_none());
    let (_, staging) = lab.unpack(&package);
    let moved = Bundle::open(&staging.join("vm")).unwrap();
    assert!(moved.spec().disks.iter().all(|d| d.base.is_none()));
    moved.verify_files().unwrap();
    assert_eq!(moved.snapshots().unwrap().snapshots().len(), 1);
    let snapshot = moved.snapshots().unwrap().snapshots()[0].id;
    assert!(
        moved
            .snapshot_spec(snapshot)
            .unwrap()
            .disks
            .iter()
            .all(|d| d.base.is_none())
    );
    let chains = moved.disk_chains().unwrap();
    let flat_chain: Vec<PathBuf> = chains[0].iter().map(|p| moved.path_of(p)).collect();
    assert_eq!(flat_chain.len(), 2, "the clone's image on its snapshot's");
    for (slot, pattern) in [(0, 0x11), (1, 0x22), (2, 0x33)] {
        assert!(reads(&flat_chain, slot, pattern), "slot {slot}");
    }
    // Here, the clone still uses its template, and no staging folder is left.
    assert!(Bundle::open(&clone).unwrap().spec().disks[0].base.is_some());
    assert!(fs::read_dir(&clone).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".moving")
    }));

    // With its template: both come, the clone unchanged.
    lab.run("vm.move-back", json!({"bundle": clone})).unwrap();
    let both = lab.move_vm(&clone, json!({"linked": "template"}));
    assert_eq!(both["flattened"], 0);
    assert_eq!(both["template"], "Gold");
    let package = PathBuf::from(both["package"].as_str().unwrap());
    let header = package::peek(&package).unwrap();
    assert_eq!(
        header.template.unwrap().id,
        Bundle::open(&gold).unwrap().spec().id
    );
    let (_, staging) = lab.unpack(&package);
    let template = Bundle::open(&staging.join("template")).unwrap();
    assert!(template.spec().template);
    template.verify_files().unwrap();
    let moved = Bundle::open(&staging.join("vm")).unwrap();
    assert!(moved.spec().disks[0].base.is_some());
}
