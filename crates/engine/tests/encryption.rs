//! Encrypted disks (UI.8) on real QEMU: a VM made from a cloud image
//! (`VMCRAFT_TEST_CLOUD_IMAGE`, such as Debian's) is encrypted with a key kept only in
//! the keyring (a folder here), its image holds none of the guest's data in plain text,
//! encrypting and removing it again gives back the same disk, and the encrypted VM boots
//! to its login prompt. While encrypted, what would need plain images is refused.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use engine::jobs::State;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    registry: Registry,
    engine: Engine,
    dir: TempDir,
}

impl Lab {
    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.engine.settle_jobs();
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn ok(&mut self, id: &str, arguments: Value) -> Value {
        self.run(id, arguments)
            .unwrap_or_else(|e| panic!("{id}: {e}"))
    }

    /// Runs job command `id` and waits for its result.
    fn job(&mut self, id: &str, vm: &Path) -> Value {
        let started = self.ok(id, json!({"bundle": vm}));
        let job = self
            .engine
            .jobs()
            .get(started["job"].as_u64().unwrap())
            .unwrap();
        let until = Instant::now() + Duration::from_secs(600);
        while matches!(job.state(), State::Running { .. }) {
            assert!(Instant::now() < until, "{id} took too long");
            std::thread::sleep(Duration::from_millis(50));
        }
        self.engine.settle_jobs();
        match job.state() {
            State::Done(result) => result,
            other => panic!("{id} ended {other:?}"),
        }
    }

    fn spec(vm: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(vm.join("vm.json")).unwrap()).unwrap()
    }

    fn disk(vm: &Path) -> PathBuf {
        vm.join(Self::spec(vm)["disks"][0]["file"].as_str().unwrap())
    }

    fn key_kept(&self, vm: &Path) -> bool {
        let id = Self::spec(vm)["id"].as_str().unwrap().to_owned();
        let store = self.engine.host.secrets.store().unwrap();
        store.get(&format!("disk-key-{id}")).unwrap().is_some()
    }
}

/// Whether `file` holds `needle`, read in pieces.
fn holds(file: &Path, needle: &[u8]) -> bool {
    let mut reader = std::fs::File::open(file).unwrap();
    let mut buffer = vec![0_u8; 1 << 20];
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let n = reader.read(&mut buffer).unwrap();
        if n == 0 {
            return false;
        }
        carry.extend_from_slice(&buffer[..n]);
        if carry.windows(needle.len()).any(|w| w == needle) {
            return true;
        }
        let keep = carry.len().saturating_sub(needle.len());
        carry.drain(..keep);
    }
}

fn qemu_img(lab: &Lab) -> PathBuf {
    lab.engine.host.qemu_img.clone().unwrap()
}

#[test]
#[ignore = "needs QEMU and a cloud image in VMCRAFT_TEST_CLOUD_IMAGE; run with --ignored"]
fn an_encrypted_vm_boots_and_its_disk_holds_no_plain_data() {
    let Some(image) = std::env::var_os("VMCRAFT_TEST_CLOUD_IMAGE") else {
        eprintln!("VMCRAFT_TEST_CLOUD_IMAGE is not set: skipped");
        return;
    };
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.logs = dir.path().join("logs");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    let mut lab = Lab {
        registry: Registry::default(),
        engine: Engine::new(host),
        dir,
    };
    let folder = lab.dir.path().to_path_buf();
    let made = lab.ok(
        "vm.create",
        json!({"folder": folder, "name": "Sealed", "disk-image": PathBuf::from(image),
               "disk-gib": 4, "memory-mib": 1024, "cpu-model": "host"}),
    );
    let vm = PathBuf::from(made["bundle"].as_str().unwrap());
    let disk = Lab::disk(&vm);
    // The cloud image's boot loader is there in plain text.
    let marker = b"GNU GRUB";
    assert!(
        holds(&disk, marker),
        "the plain image shows its boot loader"
    );
    let plain = folder.join("plain-copy.qcow2");
    std::fs::copy(&disk, &plain).unwrap();

    // Not while automatic snapshots are on.
    lab.ok("vm.auto-snapshots", json!({"bundle": vm, "every-hours": 6}));
    let refused = lab.run("vm.encrypt", json!({"bundle": vm}));
    assert!(
        matches!(&refused, Err(CommandError::Disabled(why)) if why.contains("automatic snapshots")),
        "{refused:?}"
    );
    lab.ok("vm.auto-snapshots", json!({"bundle": vm, "every-hours": 0}));

    // Encrypted: nothing of the guest's in plain text, the key only in the keyring.
    assert_eq!(lab.job("vm.encrypt", &vm), json!({"encrypted": true}));
    assert_eq!(Lab::spec(&vm)["disks"][0]["encrypted"], true);
    assert!(lab.key_kept(&vm));
    assert!(!holds(&disk, marker), "the encrypted image shows nothing");
    let bundle_text: String = walk(&vm)
        .iter()
        .filter(|f| f.extension().is_none_or(|e| e != "qcow2"))
        .map(|f| String::from_utf8_lossy(&std::fs::read(f).unwrap()).into_owned())
        .collect();
    let id = Lab::spec(&vm)["id"].as_str().unwrap().to_owned();
    let key = lab
        .engine
        .host
        .secrets
        .store()
        .unwrap()
        .get(&format!("disk-key-{id}"))
        .unwrap()
        .unwrap();
    assert!(
        !bundle_text.contains(key.as_str()),
        "the key is never in the bundle"
    );
    let info = Command::new(qemu_img(&lab))
        .args(["info", "--output=json"])
        .arg(&disk)
        .output()
        .unwrap();
    let info: Value = serde_json::from_slice(&info.stdout).unwrap();
    assert_eq!(info["encrypted"], true, "{info}");

    // Back to plain: the same disk as before.
    assert_eq!(lab.job("vm.decrypt", &vm)["encrypted"], false);
    assert!(!lab.key_kept(&vm), "the key went with the encryption");
    let same = Command::new(qemu_img(&lab))
        .args(["compare", "-q"])
        .arg(&plain)
        .arg(&disk)
        .status()
        .unwrap();
    assert!(
        same.success(),
        "the decrypted disk is the disk that was encrypted"
    );

    // Encrypted again, it boots to its login prompt on the serial console.
    lab.job("vm.encrypt", &vm);
    lab.ok("vm.power-on", json!({"bundle": vm}));
    let runtime = lab.engine.host.runtime_root.join(&id);
    assert!(
        !runtime.join("disk-key").exists(),
        "the key file goes once QEMU has read it"
    );
    lab.ok("vm.serial-console", json!({"bundle": vm}));
    let mut serial = lab.engine.open_serial(&vm).unwrap();
    serial
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let until = Instant::now() + Duration::from_secs(300);
    let mut seen = Vec::new();
    let mut buffer = [0_u8; 4096];
    while !String::from_utf8_lossy(&seen).contains("login:") {
        assert!(
            Instant::now() < until,
            "no login prompt: {}",
            String::from_utf8_lossy(&seen)
        );
        match serial.read(&mut buffer) {
            Ok(0) => panic!("the serial console closed"),
            Ok(n) => seen.extend_from_slice(&buffer[..n]),
            Err(_) => {
                use std::io::Write as _;
                let _ = serial.write_all(b"\r");
            }
        }
    }

    // While encrypted: no Suspend, snapshots, clones, templates or moves.
    for (id, extra) in [("vm.suspend", json!({})), ("vm.snapshot", json!({}))] {
        let mut arguments = json!({"bundle": vm});
        arguments.as_object_mut().unwrap().extend(args(extra));
        let refused = lab.run(id, arguments);
        assert!(
            matches!(&refused, Err(CommandError::Disabled(why)) if why.contains("encrypted")),
            "{id}: {refused:?}"
        );
    }
    lab.ok("vm.power-off", json!({"bundle": vm}));
    for (id, extra) in [
        ("vm.snapshot", json!({})),
        ("vm.clone", json!({"name": "Copy"})),
        ("vm.make-template", json!({})),
        ("vm.move", json!({"folder": folder})),
    ] {
        let mut arguments = json!({"bundle": vm});
        arguments.as_object_mut().unwrap().extend(args(extra));
        let refused = lab.run(id, arguments);
        assert!(
            matches!(&refused, Err(CommandError::Disabled(why)) if why.contains("encrypted")),
            "{id}: {refused:?}"
        );
    }
    lab.job("vm.decrypt", &vm);
    assert!(holds(&disk, marker), "plain again");
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}
