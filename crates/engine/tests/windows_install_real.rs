//! A real unattended Windows install (M5.9), from end to end: a VM made from the
//! catalog's Windows entry with the ISO in `VMCRAFT_TEST_WINDOWS_ISO` and the virtio-win
//! ISO in `VMCRAFT_TEST_VIRTIO_WIN` installs with nothing asked, to a desktop with the
//! guest tools installed and Remote Desktop answering through Connect now. Then it is
//! generalized, made a template, and a linked clone starts with its own name and the
//! same account, Remote Desktop answering again.
//!
//! Optional: `VMCRAFT_TEST_KEEP` (keep a failed run's folder), `VMCRAFT_TEST_WINDOWS_OS` (the catalog entry, `windows-11` by default) and
//! `VMCRAFT_TEST_WINDOWS_EDITION` (the `install.wim` image name; else the catalog's) and
//! `VMCRAFT_TEST_WINDOWS_EVALUATION` (set for Microsoft's evaluation media: no key).
//! Each step's time is printed (run with `--nocapture`), for the polish bar.
//!
//! Everything is in a temporary folder: the keyring is a folder there, and the ISOs are
//! only read.

#![cfg(target_os = "linux")]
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

struct Lab {
    dir: Option<TempDir>,
    registry: Registry,
    engine: Engine,
    started: Instant,
    running: Vec<PathBuf>,
}

impl Lab {
    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn ok(&mut self, id: &str, arguments: Value) -> Value {
        match self.run(id, arguments) {
            Ok(said) => said,
            Err(e) => panic!("{id}: {e}"),
        }
    }

    fn say(&self, what: &str) {
        let at = self.started.elapsed().as_secs();
        eprintln!("[{:>3}:{:02}] {what}", at / 60, at % 60);
    }

    fn power_on(&mut self, vm: &Path) {
        self.ok("vm.power-on", json!({"bundle": vm}));
        self.running.push(vm.to_path_buf());
    }

    /// Follows `vm.install-status` until done, saying each new state; fails on
    /// `failed` or after `limit`.
    fn install(&mut self, vm: &Path, limit: Duration) -> Value {
        let end = Instant::now() + limit;
        let mut last = String::new();
        loop {
            let said = self.ok("vm.install-status", json!({"bundle": vm}));
            let state = said["state"].as_str().unwrap_or("?").to_owned();
            if state != last {
                self.say(&format!("install: {state} ({})", said["hint"]));
                last.clone_from(&state);
            }
            match state.as_str() {
                "done" => return said,
                "failed" => panic!("the install failed: {said}"),
                _ => {}
            }
            assert!(Instant::now() < end, "not installed in time: {said}");
            std::thread::sleep(Duration::from_secs(10));
        }
    }

    /// Asks Connect now until Remote Desktop answers.
    fn remote_desktop(&mut self, vm: &Path, user: &str) -> Value {
        let end = Instant::now() + Duration::from_secs(300);
        loop {
            match self.run("vm.connect", json!({"bundle": vm})) {
                Ok(said) if said["ready"] == true => {
                    assert_eq!(said["protocol"], "rdp", "{said}");
                    assert_eq!(said["user"], user, "{said}");
                    return said;
                }
                Ok(said) => assert!(Instant::now() < end, "no Remote Desktop: {said}"),
                Err(CommandError::Failed(why)) if why.contains("no Remote Desktop client") => {
                    // The guest answered; this computer just has no client to give.
                    return json!({"ready": true, "client": false});
                }
                Err(e) => panic!("vm.connect: {e}"),
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    }

    /// Waits for `vm` to be off (sysprep shuts it down).
    fn until_off(&mut self, vm: &Path, limit: Duration) {
        let end = Instant::now() + limit;
        loop {
            let said = self.ok("vm.status", json!({"bundle": vm}));
            if said["running"] != true {
                self.running.retain(|r| r != vm);
                return;
            }
            let generalize = self.ok("vm.install-status", json!({"bundle": vm}));
            assert_ne!(generalize["generalize"]["state"], "failed", "{generalize}");
            assert!(Instant::now() < end, "still running: {said}");
            std::thread::sleep(Duration::from_secs(10));
        }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        for vm in std::mem::take(&mut self.running) {
            let _ = self.run("vm.power-off", json!({"bundle": vm}));
        }
        // VMCRAFT_TEST_KEEP: a failed run's folder (disks, logs) is kept to look at.
        if std::thread::panicking()
            && std::env::var_os("VMCRAFT_TEST_KEEP").is_some()
            && let Some(dir) = self.dir.take()
        {
            eprintln!("kept: {}", dir.keep().display());
        }
    }
}

#[test]
#[ignore = "needs QEMU, a Windows ISO in VMCRAFT_TEST_WINDOWS_ISO and virtio-win in VMCRAFT_TEST_VIRTIO_WIN; takes about an hour; run with --ignored"]
fn windows_installs_unattended_then_clones() {
    let (Some(iso), Some(virtio)) = (
        std::env::var_os("VMCRAFT_TEST_WINDOWS_ISO").map(PathBuf::from),
        std::env::var_os("VMCRAFT_TEST_VIRTIO_WIN").map(PathBuf::from),
    ) else {
        eprintln!("VMCRAFT_TEST_WINDOWS_ISO or VMCRAFT_TEST_VIRTIO_WIN is not set: skipped");
        return;
    };
    let os = std::env::var("VMCRAFT_TEST_WINDOWS_OS").unwrap_or_else(|_| "windows-11".into());
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    // Nothing of the user's: every file in the temporary folder.
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.settings = dir.path().join("settings.json");
    host.image_cache = dir.path().join("images");
    host.image_cache_default = dir.path().join("images");
    host.image_cache_chosen = false;
    host.vm_folder = dir.path().join("vms");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    host.virtio_win = engine::guest_tools::inspect(&virtio);
    assert!(host.virtio_win.is_ok(), "{:?}", host.virtio_win);
    let mut lab = Lab {
        dir: Some(dir),
        registry: Registry::default(),
        engine: Engine::new(host),
        started: Instant::now(),
        running: Vec::new(),
    };
    let folder = lab.dir.as_ref().unwrap().path().to_path_buf();

    let mut create = json!({"folder": folder, "name": "Win Test", "os": os, "iso": iso,
                            "guest-user": "tester", "disk-gib": 40});
    if let Ok(edition) = std::env::var("VMCRAFT_TEST_WINDOWS_EDITION") {
        create["edition"] = json!(edition);
    }
    if std::env::var_os("VMCRAFT_TEST_WINDOWS_EVALUATION").is_some() {
        create["evaluation"] = json!(true);
    }
    let made = lab.ok("vm.create", create);
    let gold = PathBuf::from(made["bundle"].as_str().unwrap());
    lab.say(&format!("made: {made}"));
    lab.power_on(&gold);
    let done = lab.install(&gold, Duration::from_secs(90 * 60));
    let installed = lab.started.elapsed();
    lab.say(&format!(
        "installed in {} min: {done}",
        installed.as_secs() / 60
    ));

    // Windows' tools are virtio-win's: the guest agent and the drivers.
    let tools = lab.ok("vm.tools", json!({"bundle": gold}));
    assert_eq!(tools["state"], "installed", "{tools}");
    assert!(tools["agent_version"].is_string(), "{tools}");
    assert!(
        tools["drivers"].as_array().is_some_and(|d| !d.is_empty()),
        "{tools}"
    );
    let connect = lab.remote_desktop(&gold, "tester");
    lab.say(&format!("Remote Desktop: {connect}"));
    let password = lab.ok("vm.password", json!({"bundle": gold}));
    assert_eq!(password["user"], "tester", "{password}");
    assert!(password["password"].as_str().is_some_and(|p| p.len() >= 12));

    // Install once, clone many.
    let generalize = lab.ok("vm.generalize", json!({"bundle": gold}));
    lab.say(&format!("generalize: {generalize}"));
    lab.until_off(&gold, Duration::from_secs(30 * 60));
    let status = lab.ok("vm.install-status", json!({"bundle": gold}));
    assert_eq!(status["generalize"]["state"], "done", "{status}");
    assert_eq!(status["finished"], true, "{status}");
    lab.say("generalized and off");
    let template = lab.ok("vm.make-template", json!({"bundle": gold}));
    assert_eq!(template["generalized"], true, "{template}");

    let cloned = lab.ok(
        "vm.clone",
        json!({"bundle": gold, "name": "Win Desk", "linked": true}),
    );
    assert_eq!(cloned["first_start"]["user"], "tester", "{cloned}");
    let desk = PathBuf::from(cloned["bundle"].as_str().unwrap());
    lab.power_on(&desk);
    let done = lab.install(&desk, Duration::from_secs(30 * 60));
    lab.say(&format!("the clone is ready: {done}"));
    let tools = lab.ok("vm.tools", json!({"bundle": desk}));
    assert_eq!(tools["state"], "installed", "{tools}");
    lab.remote_desktop(&desk, "tester");
    lab.say(&format!(
        "done; the install itself took {} min",
        installed.as_secs() / 60
    ));
}
