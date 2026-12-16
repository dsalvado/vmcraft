//! LOG.6: the logs on a real QEMU. A VM started, its CD/DVD changed and ejected and its
//! cable pulled out and plugged in while it runs, then turned off: its log holds each
//! step, the host and devices it started with, and none of its secrets. A QEMU killed
//! from outside is an error in the log, found by reading the errors.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// A VM with cloud-init (so it has secrets: the user's SSH key and a console password)
/// on this host's QEMU, everything in a temporary folder, secrets included.
struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    vm: String,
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
                json!({"folder": folder, "name": "Logged", "disk-gib": 1, "memory-mib": 256,
                       "cpus": 1, "firmware": "bios", "cloud-init": true}),
            )
            .unwrap();
        lab.vm = created["bundle"].as_str().unwrap().to_owned();
        lab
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

    /// The VM's log entries at `level` and above, as `vm.log` gives them.
    fn entries(&mut self, level: &str) -> Vec<Value> {
        let vm = self.vm.clone();
        let read = self
            .run(
                "vm.log",
                json!({"bundle": vm, "level": level, "limit": 2000}),
            )
            .unwrap();
        read["entries"].as_array().unwrap().clone()
    }

    /// Every word of 16 characters or more in the secrets folder: the stored keys and
    /// passwords, whatever form the store keeps them in.
    fn secret_words(&self) -> Vec<String> {
        let mut words = Vec::new();
        let mut folders = vec![self.dir.path().join("secrets")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
                words.extend(
                    text.split(|c: char| c.is_whitespace() || "\"'\\,:{}[]".contains(c))
                        .filter(|word| word.len() >= 16)
                        .map(str::to_owned),
                );
            }
        }
        words
    }
}

fn message(entry: &Value) -> &str {
    entry["message"].as_str().unwrap()
}

/// Whether some entry's message holds `words`.
fn has(entries: &[Value], words: &str) -> bool {
    entries.iter().any(|entry| message(entry).contains(words))
}

/// The index of the first entry holding `words`, for checking the order of steps.
fn at(entries: &[Value], words: &str) -> usize {
    entries
        .iter()
        .position(|entry| message(entry).contains(words))
        .unwrap_or_else(|| panic!("no {words:?} in the log: {entries:#?}"))
}

fn every_file(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_vms_run_is_logged_step_by_step_without_its_secrets() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let secrets = lab.secret_words();
    assert!(
        !secrets.is_empty(),
        "cloud-init gave the VM secrets to look for"
    );
    let iso = lab.image("live.iso");

    lab.run("vm.power-on", json!({"bundle": vm})).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let devices = lab.run("vm.device-status", json!({"bundle": vm})).unwrap();
    let adapter = devices["nics"][0]["id"].as_str().unwrap().to_owned();
    let mac = devices["nics"][0]["mac"].as_str().unwrap().to_owned();
    let drive = devices["cdroms"][0]["id"].as_str().unwrap().to_owned();

    lab.run(
        "vm.cdrom",
        json!({"bundle": vm, "drive": drive, "image": iso}),
    )
    .unwrap();
    lab.run("vm.cdrom", json!({"bundle": vm, "drive": drive}))
        .unwrap();
    lab.run(
        "vm.link",
        json!({"bundle": vm, "adapter": adapter, "connected": false}),
    )
    .unwrap();
    lab.run(
        "vm.link",
        json!({"bundle": vm, "adapter": adapter, "connected": true}),
    )
    .unwrap();
    lab.run("vm.power-off", json!({"bundle": vm})).unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let entries = lab.entries("debug");
    // The host and the devices it started with.
    for words in [
        "VM Logged (",
        "host: ",
        "QEMU: ",
        "machine: ",
        "processors: 1 (",
        "memory: 256.0 MiB",
        "firmware: BIOS; TPM: off",
        "disk disk0: ",
        &format!("network adapter {adapter}: "),
        &format!("MAC {mac}"),
        "command line: ",
        "QEMU started (process ",
    ] {
        assert!(has(&entries, words), "no {words:?} in {entries:#?}");
    }
    // Each step, in order, then the end.
    let steps = [
        format!("CD/DVD {drive}: {} put in", iso.display()),
        format!("CD/DVD {drive}: disc ejected"),
        format!("network adapter {adapter}: cable pulled out"),
        format!("network adapter {adapter}: cable plugged in"),
        "SHUTDOWN {\"guest\":false,\"reason\":\"host-qmp-quit\"}".to_owned(),
        "QEMU exited normally (status 0)".to_owned(),
        "stopped after ".to_owned(),
    ];
    let places: Vec<usize> = steps.iter().map(|step| at(&entries, step)).collect();
    assert!(
        places.windows(2).all(|pair| pair[0] < pair[1]),
        "out of order: {steps:?} at {places:?}"
    );
    // Commands name their arguments, never their values.
    let link = &entries[at(&entries, "command vm.link")];
    assert!(message(link).contains("adapter"), "{link}");
    assert!(!message(link).contains("false"), "{link}");
    // A run Power Off ended has no errors.
    assert!(
        lab.entries("error").is_empty(),
        "{:#?}",
        lab.entries("error")
    );

    // No secret in any log: the VM's runs and the app's.
    let mut logs = every_file(&Path::new(&vm).join(bundle::LOGS_DIR));
    logs.extend(every_file(&lab.dir.path().join("logs")));
    assert!(!logs.is_empty());
    for path in logs {
        let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
        for secret in &secrets {
            assert!(
                !text.contains(secret.as_str()),
                "a secret in {}",
                path.display()
            );
        }
    }
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_qemu_killed_from_outside_is_an_error_in_the_log() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let started = lab.run("vm.power-on", json!({"bundle": vm})).unwrap();
    let pid = started["pid"].as_u64().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    // As the kernel's out-of-memory killer would.
    let killed = std::process::Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());

    // The engine notices at a later command. Just after the kill, QEMU's connection
    // can be closed before the kernel has ended the process: that read fails.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = lab.run("vm.status", json!({"bundle": vm}));
        if status.as_ref().is_ok_and(|s| s["state"] == "stopped") {
            break;
        }
        assert!(Instant::now() < deadline, "still running: {status:?}");
        std::thread::sleep(Duration::from_millis(200));
    }

    let errors = lab.entries("error");
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let words = message(&errors[0]);
    assert!(words.contains("signal 9"), "{words}");
    assert!(words.contains("something outside ended it"), "{words}");
    let entries = lab.entries("debug");
    assert!(
        !has(&entries, "vmcraft ends it"),
        "vmcraft didn't stop it: {entries:#?}"
    );
    assert!(has(&entries, "stopped after "), "{entries:#?}");
}
