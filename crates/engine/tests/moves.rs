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

/// How long a test waits for a move job. Generous: on a slow disk, with other tests
/// running beside it, a small move took over two minutes (M9.1).
const JOB_LIMIT: Duration = Duration::from_secs(600);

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
        let until = Instant::now() + JOB_LIMIT;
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
    let header = package::peek(&package).unwrap();
    assert!(header.template.is_none());
    assert!(
        header.spec.unwrap()["disks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d.get("base").is_none()),
        "the header describes the flattened VM"
    );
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

    // Both packages move into another library. The flattened one stands alone; the
    // other brings its template, which records its clone, and reads the same data.
    let mut here = Lab::real();
    here.run("network.create", json!({"name": "office", "mode": "nat"}))
        .unwrap();
    let flat_in = here
        .move_in(&PathBuf::from(flat["package"].as_str().unwrap()), json!({}))
        .unwrap();
    let flat_vm = Bundle::open(Path::new(flat_in["bundle"].as_str().unwrap())).unwrap();
    flat_vm.verify_files().unwrap();
    assert_eq!(flat_in["template"], Value::Null);
    let here_library = here.engine.host.library.clone();
    let flat_chain = full_chains(&flat_vm, &here_library).unwrap()[0].clone();
    for (slot, pattern) in [(0, 0x11), (1, 0x22), (2, 0x33)] {
        assert!(reads(&flat_chain, slot, pattern), "flattened, slot {slot}");
    }
    here.run("vm.delete", json!({"bundle": flat_vm.root()}))
        .unwrap();

    let linked_in = here.move_in(&package, json!({})).unwrap();
    assert_eq!(linked_in["template_added"], true);
    let linked_vm = Bundle::open(Path::new(linked_in["bundle"].as_str().unwrap())).unwrap();
    linked_vm.verify_files().unwrap();
    let linked_chain = full_chains(&linked_vm, &here_library).unwrap()[0].clone();
    for (slot, pattern) in [(0, 0x11), (1, 0x22), (2, 0x33)] {
        assert!(reads(&linked_chain, slot, pattern), "linked, slot {slot}");
    }
    let template_here = Bundle::open(Path::new(linked_in["template"].as_str().unwrap())).unwrap();
    let (clones, _) = engine::linked::live_clones(&template_here, &here_library).unwrap();
    assert_eq!(clones.len(), 1, "the template knows its clone");
    let refused = here
        .run("vm.delete", json!({"bundle": template_here.root()}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("linked clone"), "{refused}");
    assert!(
        linked_in["warnings"].as_array().unwrap().is_empty(),
        "{linked_in}"
    );

    // Again, with the template here already: it is used, not brought in twice.
    here.run("vm.delete", json!({"bundle": linked_vm.root()}))
        .unwrap();
    let again = here.move_in(&package, json!({})).unwrap();
    assert_eq!(again["template_added"], false);
    assert_eq!(again["template"], linked_in["template"]);
    let again_vm = Bundle::open(Path::new(again["bundle"].as_str().unwrap())).unwrap();
    let again_chain = full_chains(&again_vm, &here_library).unwrap()[0].clone();
    assert!(reads(&again_chain, 2, 0x33));
    here.nothing_left(&here.dir.path().join("vms"));
}

/// A VM's adapters are pointed at their networks here in its snapshots too.
#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn snapshots_follow_the_network_mapping() {
    let mut there = Lab::real();
    there
        .run(
            "network.create",
            json!({"name": "lab", "mode": "host-only"}),
        )
        .unwrap();
    let vm = there.create("Snapped", 1);
    there
        .run("vm.network", json!({"bundle": vm, "network": "lab"}))
        .unwrap();
    there.run("vm.snapshot", json!({"bundle": vm})).unwrap();
    let moved = there.move_vm(&vm, json!({}));
    let package = PathBuf::from(moved["package"].as_str().unwrap());

    let mut here = Lab::real();
    here.run("network.create", json!({"name": "office", "mode": "nat"}))
        .unwrap();
    let result = here
        .move_in(&package, json!({"networks": "lab=to:office"}))
        .unwrap();
    let bundle = Bundle::open(Path::new(result["bundle"].as_str().unwrap())).unwrap();
    bundle.verify_files().unwrap();
    let office = json!({"mode": "nat-network", "network": "office"});
    assert_eq!(json!(bundle.spec().nics[0].network), office);
    let tree = bundle.snapshots().unwrap();
    let frozen = bundle.snapshot_spec(tree.snapshots()[0].id).unwrap();
    assert_eq!(json!(frozen.nics[0].network), office, "the snapshot's too");
}

impl Lab {
    /// Waits for job `id` and settles it.
    fn settle(&mut self, id: u64) -> State {
        let job = self.engine.jobs().get(id).unwrap();
        let until = Instant::now() + JOB_LIMIT;
        while matches!(job.state(), State::Running { .. }) {
            assert!(Instant::now() < until, "the job took too long");
            std::thread::sleep(Duration::from_millis(10));
        }
        self.engine.settle_jobs();
        self.engine.jobs().get(id).unwrap().state()
    }

    /// Moves `package` in with `extra` arguments and returns the job's result.
    fn move_in(&mut self, package: &Path, extra: Value) -> Result<Value, String> {
        let mut arguments = json!({"package": package, "folder": self.dir.path().join("vms")});
        arguments.as_object_mut().unwrap().extend(args(extra));
        let started = self
            .run("vm.move-in", arguments)
            .map_err(|e| e.to_string())?;
        match self.settle(started["job"].as_u64().unwrap()) {
            State::Done(result) => Ok(result),
            State::Failed(why) => Err(why),
            other => panic!("the move-in ended {other:?}"),
        }
    }

    fn library_ids(&self) -> Vec<String> {
        let listed = self
            .registry
            .run(
                &mut Engine::new(self.engine.host.clone()),
                "library.list",
                &Map::new(),
            )
            .unwrap();
        listed["vms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|vm| vm["id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// No folder in `folder` is a staging folder left behind.
    fn nothing_left(&self, folder: &Path) {
        let Ok(entries) = fs::read_dir(folder) else {
            return;
        };
        for entry in entries {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(".moving-in"), "{name} was left behind");
        }
    }
}

/// A VM on a host-only network, moved out of one library and into another: the network
/// is made there from the package's definition, and the VM keeps its MAC address.
#[test]
fn a_moved_vm_moves_into_another_library_with_its_network() {
    let mut there = Lab::offline();
    there
        .run(
            "network.create",
            json!({"name": "lab", "mode": "host-only"}),
        )
        .unwrap();
    let vm = there.create("Web Server", 0);
    there
        .run("vm.network", json!({"bundle": vm, "network": "lab"}))
        .unwrap();
    let spec = Bundle::open(&vm).unwrap().spec().clone();
    let moved = there.move_vm(&vm, json!({}));
    let package = PathBuf::from(moved["package"].as_str().unwrap());

    let mut here = Lab::offline();
    let described = here
        .run("vm.compatibility", json!({"package": package}))
        .unwrap();
    assert_eq!(described["vm"]["name"], "Web Server");
    assert_eq!(described["vm"]["id"], json!(spec.id));
    assert_eq!(described["networks"][0]["name"], "lab");
    assert_eq!(described["networks"][0]["mode"], "host-only");
    assert_eq!(described["networks"][0]["here"], Value::Null);
    assert_eq!(described["networks"][0]["default"], "create");
    assert_eq!(described["origin"]["qemu"], "8.2");
    assert_eq!(described["already_here"], Value::Null);
    // This test host has no QEMU at all: the summary says so before anything moves.
    assert_eq!(described["starts"], false);
    assert!(
        described["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["item"] == "Architecture" && row["state"] == "blocks")
    );

    let result = here.move_in(&package, json!({})).unwrap();
    let bundle = PathBuf::from(result["bundle"].as_str().unwrap());
    assert_eq!(bundle, here.dir.path().join("vms/Web Server.vmcraft"));
    assert_eq!(result["created_networks"], json!(["lab"]));
    let arrived = Bundle::open(&bundle).unwrap();
    assert_eq!(arrived.spec(), &spec, "the spec travels unchanged");
    assert!(!bundle::is_moved_away(&bundle));
    assert_eq!(here.library_ids(), [spec.id.to_string()]);
    let networks = here.run("network.list", json!({})).unwrap();
    assert_eq!(networks["networks"][0]["name"], "lab");
    assert_eq!(networks["networks"][0]["mode"], "host-only");
    here.nothing_left(&here.dir.path().join("vms"));

    // Moved in twice: the copy here is live, so the second is refused.
    let refused = here.move_in(&package, json!({})).unwrap_err();
    assert!(refused.contains("in the library already"), "{refused}");

    // The package still describes itself from either library, as described from here.
    let again = here
        .run("vm.compatibility", json!({"package": package}))
        .unwrap();
    assert_eq!(again["already_here"]["moved_away"], false);
    assert_eq!(again["networks"][0]["default"], "keep");
}

/// A network here with another mode must be chosen for: mapped to another network, or
/// the adapters disconnected. (Snapshots' adapters: the linked clone's real test.)
#[test]
fn networks_are_mapped_or_disconnected_as_asked() {
    let mut there = Lab::offline();
    there
        .run(
            "network.create",
            json!({"name": "lab", "mode": "host-only"}),
        )
        .unwrap();
    let vm = there.create("Db", 0);
    there
        .run("vm.network", json!({"bundle": vm, "network": "lab"}))
        .unwrap();
    let moved = there.move_vm(&vm, json!({}));
    let package = PathBuf::from(moved["package"].as_str().unwrap());

    let mut here = Lab::offline();
    here.run("network.create", json!({"name": "lab", "mode": "private"}))
        .unwrap();
    here.run("network.create", json!({"name": "office", "mode": "nat"}))
        .unwrap();
    let described = here
        .run("vm.compatibility", json!({"package": package}))
        .unwrap();
    assert_eq!(described["networks"][0]["default"], Value::Null);
    assert!(
        described["networks"][0]["problem"]
            .as_str()
            .unwrap()
            .contains("private here")
    );
    let refused = here.move_in(&package, json!({})).unwrap_err();
    assert!(refused.contains("private here"), "{refused}");
    let refused = here
        .move_in(&package, json!({"networks": "lab=create"}))
        .unwrap_err();
    assert!(refused.contains("is here already"), "{refused}");
    let refused = here
        .move_in(&package, json!({"networks": "elsewhere=disconnect"}))
        .unwrap_err();
    assert!(refused.contains("named elsewhere"), "{refused}");

    let result = here
        .move_in(&package, json!({"networks": "lab=to:office"}))
        .unwrap();
    let bundle = Bundle::open(Path::new(result["bundle"].as_str().unwrap())).unwrap();
    let office = json!({"mode": "nat-network", "network": "office"});
    assert_eq!(json!(bundle.spec().nics[0].network), office);
    bundle.verify_files().unwrap();
    assert_eq!(result["created_networks"], json!([]));
    here.run("vm.delete", json!({"bundle": bundle.root()}))
        .unwrap();

    // The processor model can be chosen on the way in.
    assert_eq!(described["cpu_model"], "x86-64-v2");
    let result = here
        .move_in(
            &package,
            json!({"networks": "lab=disconnect", "cpu-model": "host"}),
        )
        .unwrap();
    let bundle = Bundle::open(Path::new(result["bundle"].as_str().unwrap())).unwrap();
    assert_eq!(
        json!(bundle.spec().nics[0].network),
        json!({"mode": "disconnected"})
    );
    assert_eq!(bundle.spec().cpu.model, "host");
}

/// Moving a VM back to the host it left: its old copy, marked moved away, is replaced
/// only when asked, and takes the old folder's place.
#[test]
fn a_vm_moving_back_replaces_its_old_copy_when_asked() {
    let mut lab = Lab::offline();
    let vm = lab.create("Round Trip", 0);
    let id = Bundle::open(&vm).unwrap().spec().id;
    let moved = lab.move_vm(&vm, json!({}));
    let package = PathBuf::from(moved["package"].as_str().unwrap());
    assert!(bundle::is_moved_away(&vm));

    let described = lab
        .run("vm.compatibility", json!({"package": package}))
        .unwrap();
    assert_eq!(described["already_here"]["moved_away"], true);
    let refused = lab
        .run(
            "vm.move-in",
            json!({"package": package, "folder": lab.dir.path()}),
        )
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("moved away from here earlier"),
        "{refused}"
    );

    let folder = lab.dir.path().to_owned();
    let mut arguments = json!({"package": package, "folder": folder, "replace": true});
    let started = lab.run("vm.move-in", arguments.take()).unwrap();
    let State::Done(result) = lab.settle(started["job"].as_u64().unwrap()) else {
        panic!("the move-in failed");
    };
    assert_eq!(PathBuf::from(result["bundle"].as_str().unwrap()), vm);
    assert_eq!(PathBuf::from(result["replaced"].as_str().unwrap()), vm);
    assert!(
        !bundle::is_moved_away(&vm),
        "the copy that came back isn't marked"
    );
    assert_eq!(lab.library_ids(), [id.to_string()]);
    assert!(fs::read_dir(&folder).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".replaced")
    }));
    lab.nothing_left(&folder);
}

/// A damaged package is found out before anything is placed, and a cancelled move-in
/// leaves nothing either.
#[test]
fn a_damaged_or_cancelled_move_in_leaves_nothing() {
    let mut there = Lab::offline();
    let vm = there.create("Fragile", 0);
    let moved = there.move_vm(&vm, json!({}));
    let package = PathBuf::from(moved["package"].as_str().unwrap());

    // One byte changed in the VM's spec, inside the archive.
    let mut bytes = fs::read(&package).unwrap();
    let at = bytes
        .windows(b"Fragile".len())
        .rposition(|w| w == b"Fragile")
        .expect("the last time the name appears is in the bundle's spec");
    bytes[at] = b'f';
    let damaged = there.away.join("damaged.vmcraftpkg");
    fs::write(&damaged, bytes).unwrap();

    let mut here = Lab::offline();
    let why = here.move_in(&damaged, json!({})).unwrap_err();
    assert!(why.contains("damaged") || why.contains("checksum"), "{why}");
    here.nothing_left(&here.dir.path().join("vms"));
    assert!(here.library_ids().is_empty());

    let folder = here.dir.path().join("vms");
    let started = here
        .run("vm.move-in", json!({"package": package, "folder": folder}))
        .unwrap();
    let id = started["job"].as_u64().unwrap();
    here.run("job.cancel", json!({"id": id})).unwrap();
    here.settle(id);
    // A cancelled job says so at once; its thread then removes what it unpacked.
    let until = Instant::now() + Duration::from_secs(30);
    while !here.engine.jobs().idle() {
        assert!(Instant::now() < until, "the cancelled move-in didn't stop");
        std::thread::sleep(Duration::from_millis(10));
    }
    here.nothing_left(&folder);
    assert!(
        fs::read_dir(&folder).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".vmcraft"))
            || here.library_ids().len() == 1,
        "either cancelled in time, or moved in whole"
    );
}

/// Powers `vm` on and waits for a login prompt on its serial console, then powers it
/// off; returns what the console showed last when no prompt came.
fn boots_to_a_login_prompt(lab: &mut Lab, vm: &Path) -> Result<(), String> {
    use std::io::{Read, Write};
    lab.run("vm.power-on", json!({"bundle": vm}))
        .map_err(|e| e.to_string())?;
    let mut serial = lab.engine.open_serial(vm).unwrap();
    serial
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(240);
    let mut seen = Vec::new();
    let mut buffer = [0u8; 4096];
    let shown = loop {
        match serial.read(&mut buffer) {
            Ok(0) => break false,
            Ok(n) => seen.extend_from_slice(&buffer[..n]),
            Err(_) => {
                let _ = serial.write_all(b"\r");
            }
        }
        if String::from_utf8_lossy(&seen).contains("login:") {
            break true;
        }
        if Instant::now() > deadline {
            break false;
        }
    };
    let _ = lab.run("vm.power-off", json!({"bundle": vm}));
    let text = String::from_utf8_lossy(&seen);
    let tail: String = text
        .chars()
        .skip(text.chars().count().saturating_sub(2000))
        .collect();
    if shown { Ok(()) } else { Err(tail) }
}

/// M7.8: a Debian linked clone with a snapshot moves, with its template, into a second
/// library and boots there; reverted to its snapshot, it boots again.
#[test]
#[ignore = "needs QEMU, KVM and Debian's generic cloud image in VMCRAFT_TEST_NESTED_IMAGE; run with --ignored"]
fn a_linked_clone_with_a_snapshot_moves_and_boots_on_another_library() {
    let Some(image) = std::env::var_os("VMCRAFT_TEST_NESTED_IMAGE").map(PathBuf::from) else {
        eprintln!("VMCRAFT_TEST_NESTED_IMAGE is not set: skipped");
        return;
    };
    let mut there = Lab::real();
    let folder = there.dir.path().to_owned();
    let made = there
        .run(
            "vm.create",
            json!({"folder": folder, "name": "Debian", "disk-image": image, "disk-gib": 4,
                   "memory-mib": 1024, "guest": "linux", "cpu-model": "x86-64-v2"}),
        )
        .unwrap();
    let gold = PathBuf::from(made["bundle"].as_str().unwrap());
    there
        .run("vm.make-template", json!({"bundle": gold}))
        .unwrap();
    let made = there
        .run(
            "vm.clone",
            json!({"bundle": gold, "linked": true, "name": "Web"}),
        )
        .unwrap();
    let clone = PathBuf::from(made["bundle"].as_str().unwrap());
    there.run("vm.snapshot", json!({"bundle": clone})).unwrap();
    let moved = there.move_vm(&clone, json!({"linked": "template"}));
    let package = PathBuf::from(moved["package"].as_str().unwrap());

    let mut here = Lab::real();
    let moved_in = here.move_in(&package, json!({})).unwrap();
    assert_eq!(moved_in["template_added"], true, "{moved_in}");
    let vm = PathBuf::from(moved_in["bundle"].as_str().unwrap());
    let bundle = Bundle::open(&vm).unwrap();
    bundle.verify_files().unwrap();
    assert!(
        bundle.spec().disks[0].base.is_some(),
        "still a linked clone"
    );
    assert_eq!(bundle.snapshots().unwrap().snapshots().len(), 1);

    if let Err(tail) = boots_to_a_login_prompt(&mut here, &vm) {
        panic!("no login prompt from the VM moved in:\n{tail}");
    }
    here.run("vm.revert-current", json!({"bundle": vm}))
        .unwrap();
    if let Err(tail) = boots_to_a_login_prompt(&mut here, &vm) {
        panic!("no login prompt after reverting to the snapshot:\n{tail}");
    }
}

/// An isolated VM can come in as Regular, its settings kept to switch back to (M8.10).
#[test]
fn an_isolated_vm_can_move_in_as_regular() {
    let mut there = Lab::offline();
    let vm = there.create("Pinned", 0);
    let mut bundle = Bundle::open(&vm).unwrap();
    let mut spec = bundle.spec().clone();
    spec.isolation = spec::Isolation {
        dedicated_cores: true,
        huge_pages: Some(spec::HugePageSize::M2),
        ..spec::Isolation::default()
    };
    let isolated = spec.isolation.clone();
    bundle.save_spec(spec).unwrap();
    let moved = there.move_vm(&vm, json!({}));
    let package = PathBuf::from(moved["package"].as_str().unwrap());

    let mut here = Lab::offline();
    let described = here
        .run("vm.compatibility", json!({"package": package}))
        .unwrap();
    let rows = described["rows"].as_array().unwrap();
    assert!(
        rows.iter().any(|row| row["item"] == "Dedicated cores"),
        "{described}"
    );
    let result = here.move_in(&package, json!({"as-regular": true})).unwrap();
    let bundle = Bundle::open(Path::new(result["bundle"].as_str().unwrap())).unwrap();
    let came = &bundle.spec().isolation;
    assert_eq!(came.preset(), spec::Preset::Regular);
    let mut back = came.clone();
    back.to_isolated();
    assert_eq!(back, isolated, "the settings are kept to switch back to");
}
