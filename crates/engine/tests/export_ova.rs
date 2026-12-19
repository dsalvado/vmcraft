//! Exporting a VM to an OVA (M7.6): `vm.export-ovf` writes it as a job, the disks as
//! the VM is now, every file in a SHA-256 manifest, and what stays here in rows; the
//! OVA imports back (`vm.import-ovf`) as the same VM.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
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
use ovf::Manifest;
use serde_json::{Map, Value, json};
use spec::{DiskBus, GuestFamily};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    /// Where OVAs go.
    away: PathBuf,
}

impl Lab {
    fn on(dir: TempDir, mut host: Host) -> Self {
        host.runtime_root = dir.path().join("run");
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.logs = dir.path().join("logs");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        host.vm_folder = dir.path().join("imported");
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

    fn create(&mut self, extra: Value) -> PathBuf {
        let mut arguments = json!({"folder": self.dir.path(), "disk-gib": 0, "memory-mib": 256,
                                   "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"});
        arguments.as_object_mut().unwrap().extend(args(extra));
        let made = self.run("vm.create", arguments).unwrap();
        PathBuf::from(made["bundle"].as_str().unwrap())
    }

    /// Waits for job `id` and returns its result, or why it failed.
    fn wait(&mut self, id: u64) -> Result<Value, String> {
        let job = self.engine.jobs().get(id).unwrap();
        let until = Instant::now() + Duration::from_secs(600);
        while matches!(job.state(), State::Running { .. }) {
            assert!(Instant::now() < until, "the job took too long");
            std::thread::sleep(Duration::from_millis(20));
        }
        self.engine.settle_jobs();
        match self.engine.jobs().get(id).unwrap().state() {
            State::Done(result) => Ok(result),
            State::Failed(why) => Err(why),
            other => panic!("the job ended {other:?}"),
        }
    }

    /// Runs `vm.export-ovf` to its end: what it said at the start, and the job's result.
    fn export(&mut self, vm: &Path) -> (Value, Value) {
        let away = self.away.clone();
        let started = self
            .run("vm.export-ovf", json!({"bundle": vm, "folder": away}))
            .unwrap();
        let result = self.wait(started["job"].as_u64().unwrap()).unwrap();
        (started, result)
    }

    fn import(&mut self, source: &Path, extra: Value) -> Result<Value, String> {
        let mut arguments = json!({"source": source});
        arguments.as_object_mut().unwrap().extend(args(extra));
        let started = self
            .run("vm.import-ovf", arguments)
            .map_err(|e| e.to_string())?;
        self.wait(started["job"].as_u64().unwrap())
    }

    /// Only finished OVAs in the export folder: nothing staged or partial.
    fn nothing_half_done(&self) {
        for entry in fs::read_dir(&self.away).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with('.') && name.ends_with(".ova"),
                "left behind: {name}"
            );
        }
    }
}

fn row<'a>(rows: &'a Value, item: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["item"] == item)
        .unwrap_or_else(|| panic!("no {item} row in {rows:#}"))
}

/// Unpacks `ova` into a new folder and checks every file against its manifest; returns
/// the folder and the descriptor.
fn unpack_checked(dir: &Path, ova: &Path) -> (PathBuf, ovf::Envelope) {
    let into = dir.join(format!(
        "unpacked-{}",
        ova.file_name().unwrap().to_string_lossy()
    ));
    fs::create_dir(&into).unwrap();
    let unpacked = ovf::ova::unpack(ova, &into, &mut |_| true).unwrap();
    let names: Vec<&str> = unpacked.entries.iter().map(|e| e.name.as_str()).collect();
    assert!(
        names[0].ends_with(".ovf") && names[1].ends_with(".mf"),
        "{names:?}"
    );
    let manifest =
        Manifest::parse(&fs::read_to_string(&unpacked.entries[1].path).unwrap()).unwrap();
    assert_eq!(manifest.strongest(), Some(ovf::Algorithm::Sha256));
    for entry in unpacked.entries.iter().filter(|e| !e.name.ends_with(".mf")) {
        assert!(
            manifest.check(&entry.name, &entry.sums).unwrap(),
            "{} isn't in the manifest",
            entry.name
        );
    }
    let envelope = ovf::parse(&unpacked.descriptor).unwrap();
    (into, envelope)
}

#[test]
fn a_diskless_vm_exports_and_imports_back_as_the_same_vm() {
    let mut lab = Lab::offline();
    let vm = lab.create(json!({"name": "Web server", "firmware": "uefi", "cpus": 2,
                               "memory-mib": 768}));
    lab.run(
        "vm.describe",
        json!({"bundle": vm, "description": "Serves <pages> & more"}),
    )
    .unwrap();
    let (started, result) = lab.export(&vm);
    let ova = PathBuf::from(result["ova"].as_str().unwrap());
    assert_eq!(ova, lab.away.join("Web server.ova"));
    assert_eq!(started["ova"], result["ova"]);
    assert!(ova.is_file());
    assert_eq!(result["bytes"], fs::metadata(&ova).unwrap().len());
    let rows = &result["rows"];
    assert_eq!(row(rows, "Firmware")["state"], "note");
    assert_eq!(row(rows, "Other settings")["state"], "off");
    let nic_id = Bundle::open(&vm).unwrap().spec().nics[0].id.clone();
    let adapter = row(rows, &format!("Adapter {nic_id}"));
    assert!(adapter["detail"].as_str().unwrap().contains("E1000"));
    lab.nothing_half_done();

    let (_, envelope) = unpack_checked(lab.dir.path(), &ova);
    assert_eq!(envelope.name, "Web server");
    assert_eq!(
        envelope.annotation.as_deref(),
        Some("Serves <pages> & more")
    );
    assert!(envelope.efi);
    assert_eq!(
        (envelope.cpus(), envelope.memory_mib()),
        (Some(2), Some(768))
    );

    // A second export gets a name of its own.
    let (_, again) = lab.export(&vm);
    assert_eq!(again["ova"], json!(lab.away.join("Web server 2.ova")));

    // It imports back as the same VM, MAC addresses kept when asked.
    let original = Bundle::open(&vm).unwrap().spec().clone();
    let imported = lab
        .import(&ova, json!({"keep-macs": true, "name": "Web server copy"}))
        .unwrap();
    let copy = Bundle::open(Path::new(imported["bundle"].as_str().unwrap()))
        .unwrap()
        .spec()
        .clone();
    assert_eq!(copy.guest.family, original.guest.family);
    assert_eq!((copy.cpu.count, copy.memory_mib), (2, 768));
    assert_eq!(copy.firmware, original.firmware);
    assert_eq!(copy.nics.len(), original.nics.len());
    assert_eq!(copy.nics[0].mac, original.nics[0].mac);
    assert_eq!(copy.cdroms.len(), 1);
    // The VM itself is unchanged and still starts here.
    assert_eq!(Bundle::open(&vm).unwrap().spec(), &original);
    assert!(!bundle::is_moved_away(&vm));
}

#[test]
fn exports_that_can_t_be_written_are_refused_up_front() {
    let mut lab = Lab::offline();
    let vm = lab.create(json!({"name": "Box"}));
    let missing = lab.dir.path().join("nowhere");
    let refused = lab
        .run("vm.export-ovf", json!({"bundle": vm, "folder": missing}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("isn't a folder"), "{refused}");
    let refused = lab
        .run("vm.export-ovf", json!({"bundle": vm, "folder": vm}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("outside the VM's own"), "{refused}");
    assert!(matches!(
        lab.run("vm.export-ovf", json!({"bundle": vm})),
        Err(CommandError::BadArguments(_))
    ));
    assert_eq!(
        lab.registry
            .availability(&lab.engine, "vm.export-ovf", &args(json!({"bundle": vm}))),
        Availability::Enabled
    );

    // A suspended VM's disks are as a power cut leaves them.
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
        .run("vm.export-ovf", json!({"bundle": vm, "folder": away}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("suspended"), "{refused}");
    assert!(bundle.suspended().unwrap().is_some(), "its state is kept");
    assert_eq!(fs::read_dir(&lab.away).unwrap().count(), 0);
}

fn qemu_io(chain: &[PathBuf], command: &str) {
    let out = Command::new("qemu-io")
        .args(["-c", command])
        .arg(chain_json(chain).unwrap())
        .output()
        .unwrap();
    assert!(out.status.success(), "qemu-io {command}");
}

/// Whether the image `a` (`format_a`) reads the same as `b`, a chain of qcow2 images.
fn same(a: &Path, format_a: &str, b: &[PathBuf]) -> bool {
    Command::new("qemu-img")
        .args(["compare", "-q", "-f", format_a])
        .arg(a)
        .arg(chain_json(b).unwrap())
        .status()
        .unwrap()
        .success()
}

/// A linked clone with a snapshot exports as it is now (the template's data and the
/// snapshot's merged into standalone VMDKs that vmcraft's import checks pass), keeps
/// its snapshot, and imports back reading the same.
#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn a_linked_clone_with_a_snapshot_exports_as_it_is_now() {
    let mut lab = Lab::real();
    if lab.engine.host.qemu_img.is_none() {
        eprintln!("qemu-img is not installed: skipped");
        return;
    }
    let gold = lab.create(json!({"name": "Gold", "disk-gib": 1}));
    let library = lab.engine.host.library.clone();
    let chain = |vm: &Path| full_chains(&Bundle::open(vm).unwrap(), &library).unwrap()[0].clone();
    qemu_io(&chain(&gold), "write -P 17 0 64k");
    lab.run("vm.make-template", json!({"bundle": gold}))
        .unwrap();
    let made = lab
        .run(
            "vm.clone",
            json!({"bundle": gold, "linked": true, "name": "Clone"}),
        )
        .unwrap();
    let clone = PathBuf::from(made["bundle"].as_str().unwrap());
    qemu_io(&chain(&clone), "write -P 34 64k 64k");
    lab.run("vm.snapshot", json!({"bundle": clone})).unwrap();
    qemu_io(&chain(&clone), "write -P 51 128k 64k");
    lab.run(
        "vm.disk-add",
        json!({"bundle": clone, "size-gib": 1, "bus": "virtio-blk"}),
    )
    .unwrap();

    let (_, result) = lab.export(&clone);
    let rows = &result["rows"];
    assert_eq!(row(rows, "Snapshots")["state"], "note");
    assert_eq!(row(rows, "Linked clone")["state"], "note");
    assert_eq!(result["disks"], 2);
    lab.nothing_half_done();
    let ova = PathBuf::from(result["ova"].as_str().unwrap());
    let (unpacked, envelope) = unpack_checked(lab.dir.path(), &ova);
    assert_eq!(envelope.disks.len(), 2);
    let first = unpacked.join(&envelope.files[0].href);
    let sparse = ovf::vmdk::check(&first).unwrap();
    assert_eq!(sparse.capacity_bytes, 1 << 30);
    assert_eq!(
        engine::disk::vmdk_size(lab.engine.host.qemu_img.as_deref().unwrap(), &first).unwrap(),
        1 << 30
    );
    let chains = full_chains(&Bundle::open(&clone).unwrap(), &library).unwrap();
    assert!(
        same(&first, "vmdk", &chains[0]),
        "the export reads as the VM now"
    );
    assert!(same(
        &unpacked.join(&envelope.files[1].href),
        "vmdk",
        &chains[1]
    ));
    assert_eq!(
        Bundle::open(&clone)
            .unwrap()
            .snapshots()
            .unwrap()
            .snapshots()
            .len(),
        1,
        "the VM keeps its snapshot"
    );

    let imported = lab.import(&ova, json!({})).unwrap();
    let copy = Bundle::open(Path::new(imported["bundle"].as_str().unwrap())).unwrap();
    assert!(
        copy.spec()
            .disks
            .iter()
            .all(|d| d.bus == DiskBus::Sata && d.base.is_none())
    );
    let image = copy.path_of(&copy.spec().disks[0].file);
    assert!(
        same(&image, "qcow2", &chains[0]),
        "it imports back the same"
    );

    // Read by VirtualBox when it is here: a dry run only, which registers nothing.
    if Command::new("VBoxManage").arg("--version").output().is_ok() {
        let out = Command::new("VBoxManage")
            .args(["import", "--dry-run"])
            .arg(&ova)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        eprintln!("{text}");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("Hard disk image"), "{text}");
    }
}

#[test]
#[ignore = "needs QEMU, KVM and Debian's generic cloud image in VMCRAFT_TEST_NESTED_IMAGE; run with --ignored"]
fn an_exported_linux_vm_imports_back_and_boots_to_a_login_prompt() {
    let Some(image) = std::env::var_os("VMCRAFT_TEST_NESTED_IMAGE").map(PathBuf::from) else {
        eprintln!("VMCRAFT_TEST_NESTED_IMAGE is not set: skipped");
        return;
    };
    let mut lab = Lab::real();
    let vm = lab.create(json!({"name": "Debian", "disk-image": image, "disk-gib": 4,
                               "memory-mib": 1024, "guest": "linux"}));
    let (_, result) = lab.export(&vm);
    let ova = PathBuf::from(result["ova"].as_str().unwrap());
    let imported = lab.import(&ova, json!({})).unwrap();
    assert_eq!(imported["starts"], true, "{imported}");
    let root = PathBuf::from(imported["bundle"].as_str().unwrap());
    assert_eq!(
        Bundle::open(&root).unwrap().spec().guest.family,
        GuestFamily::Linux
    );
    lab.run("vm.power-on", json!({"bundle": root})).unwrap();
    let mut serial: UnixStream = lab.engine.open_serial(&root).unwrap();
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
    let _ = lab.run("vm.power-off", json!({"bundle": root}));
    let text = String::from_utf8_lossy(&seen);
    let tail: String = text
        .chars()
        .skip(text.chars().count().saturating_sub(2000))
        .collect();
    assert!(
        shown,
        "no login prompt from the VM exported and imported back:\n{tail}"
    );
}
