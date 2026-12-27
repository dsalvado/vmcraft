//! Pause, Reset and Power On to Firmware (UI.3), on real QEMU. The tests are ignored
//! by default; run them with `cargo test -p engine -- --ignored` (CI's `qemu` job does).

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::time::{Duration, Instant};

use bundle::Bundle;
use engine::Engine;
use engine::commands::{Availability, CommandError, Registry};
use engine::host::Host;
use engine::launcher::{self, AdapterDevices};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// An engine on this host's QEMU, with everything it writes under `dir`.
fn engine(dir: &TempDir) -> (Registry, Engine) {
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.logs = dir.path().join("logs");
    (Registry::default(), Engine::new(host))
}

/// A small VM with `firmware` ("bios" or "uefi"), shut down.
fn vm(
    registry: &Registry,
    engine: &mut Engine,
    dir: &TempDir,
    firmware: &str,
) -> Map<String, Value> {
    let created = registry
        .run(
            engine,
            "vm.create",
            &args(
                json!({"folder": dir.path(), "name": "Switch", "disk-gib": 1,
                "memory-mib": 256, "cpus": 1, "cpu-model": "x86-64-v2", "firmware": firmware}),
            ),
        )
        .unwrap();
    args(json!({"bundle": created["bundle"]}))
}

fn state(registry: &Registry, engine: &mut Engine, on: &Map<String, Value>) -> Value {
    registry.run(engine, "vm.status", on).unwrap()["state"].clone()
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn pause_freezes_the_vm_and_again_lets_it_run_on() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine) = engine(&dir);
    let on = vm(&registry, &mut engine, &dir, "bios");
    for id in ["vm.pause", "vm.reset", "vm.restart"] {
        assert!(
            matches!(
                registry.availability(&engine, id, &on),
                Availability::Disabled(_)
            ),
            "{id} needs a running VM"
        );
    }
    registry.run(&mut engine, "vm.power-on", &on).unwrap();

    // Nothing in this guest answers: Restart says so, and what to do instead.
    match registry.run(&mut engine, "vm.restart", &on) {
        Err(CommandError::Disabled(why)) => assert!(why.contains("guest tools"), "{why}"),
        other => panic!("refused without a guest agent: {other:?}"),
    }

    let paused = registry.run(&mut engine, "vm.pause", &on).unwrap();
    assert_eq!(paused, json!({"paused": true}));
    assert_eq!(state(&registry, &mut engine, &on), "paused");
    match registry.run(&mut engine, "vm.restart", &on) {
        Err(CommandError::Disabled(why)) => assert!(why.contains("paused"), "{why}"),
        other => panic!("refused while paused: {other:?}"),
    }
    assert_eq!(engine.running_count(), 1, "QEMU keeps the VM in memory");

    let resumed = registry.run(&mut engine, "vm.pause", &on).unwrap();
    assert_eq!(resumed, json!({"paused": false}));
    assert_eq!(state(&registry, &mut engine, &on), "running");

    let reset = registry.run(&mut engine, "vm.reset", &on).unwrap();
    assert_eq!(reset, json!({"reset": true}));
    assert_eq!(state(&registry, &mut engine, &on), "running");
    assert!(
        matches!(
            registry.availability(&engine, "vm.power-on-firmware", &on),
            Availability::Disabled(_)
        ),
        "not while it runs"
    );
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
}

/// The share of the screen in OVMF's setup grey, from a binary PPM.
fn grey_share(ppm: &[u8]) -> f64 {
    // "P6", width, height, maxval, each followed by one whitespace byte.
    let mut fields = Vec::new();
    let mut at = 0;
    while fields.len() < 4 {
        let start = at;
        while !ppm[at].is_ascii_whitespace() {
            at += 1;
        }
        fields.push(String::from_utf8(ppm[start..at].to_vec()).unwrap());
        at += 1;
    }
    assert_eq!(fields[0], "P6");
    let pixels = &ppm[at..];
    let grey = pixels
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|&&[r, g, b]| {
            (0x90..=0xD8).contains(&r) && r.abs_diff(g) < 16 && r.abs_diff(b) < 16
        })
        .count();
    grey as f64 / (pixels.len() / 3) as f64
}

#[test]
#[ignore = "needs QEMU and OVMF; run with --ignored"]
fn power_on_to_firmware_opens_the_uefi_setup_screen() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine) = engine(&dir);
    let on = vm(&registry, &mut engine, &dir, "uefi");
    let root = Path::new(on["bundle"].as_str().unwrap()).to_path_buf();
    let bundle = Bundle::open(&root).unwrap();
    let mut vm =
        launcher::start_to_firmware(&bundle, &engine.host, AdapterDevices::default()).unwrap();
    // Esc is pressed for 30 seconds; the setup screen shows within a few, or later on a
    // busy host.
    let shot = dir.path().join("screen.ppm");
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut share = 0.0;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(2));
        vm.qmp()
            .execute_raw("screendump", json!({"filename": shot}))
            .unwrap();
        share = grey_share(&std::fs::read(&shot).unwrap());
        if share > 0.4 {
            break;
        }
    }
    assert!(share > 0.4, "the setup screen's grey covers {share:.2}");
    // Still there once the presses have stopped.
    std::thread::sleep(Duration::from_secs(32));
    vm.qmp()
        .execute_raw("screendump", json!({"filename": shot}))
        .unwrap();
    let share = grey_share(&std::fs::read(&shot).unwrap());
    assert!(share > 0.4, "after the presses: {share:.2}");
    vm.power_off().unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn power_on_to_firmware_through_the_command_says_what_to_do() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine) = engine(&dir);
    let on = vm(&registry, &mut engine, &dir, "bios");
    let started = registry
        .run(&mut engine, "vm.power-on-firmware", &on)
        .unwrap();
    assert!(
        started["note"].as_str().unwrap().contains("Press Esc"),
        "{started}"
    );
    assert_eq!(state(&registry, &mut engine, &on), "running");
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn capture_screen_saves_a_png_of_the_running_vm() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine) = engine(&dir);
    let on = vm(&registry, &mut engine, &dir, "bios");
    let shot = dir.path().join("Switch.png");
    let mut asked = on.clone();
    asked.insert("path".into(), json!(shot));
    assert!(
        matches!(
            registry.availability(&engine, "vm.screenshot", &asked),
            Availability::Disabled(_)
        ),
        "Capture Screen needs a running VM"
    );
    registry.run(&mut engine, "vm.power-on", &on).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    // Also while paused.
    registry.run(&mut engine, "vm.pause", &on).unwrap();
    let saved = registry.run(&mut engine, "vm.screenshot", &asked).unwrap();
    assert_eq!(saved["path"], json!(shot));
    let picture = std::fs::read(&shot).unwrap();
    assert!(picture.starts_with(b"\x89PNG\r\n\x1a\n"), "a PNG file");
    assert_eq!(saved["bytes"], json!(picture.len()));
    // QEMU's own copy in the runtime folder is gone.
    let leftovers: Vec<_> = walk(&dir.path().join("run"))
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    // Anything but a PNG file in a folder that exists is refused.
    let mut wrong = on.clone();
    wrong.insert("path".into(), json!(dir.path().join("Switch.jpg")));
    assert!(registry.run(&mut engine, "vm.screenshot", &wrong).is_err());
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
}

fn walk(folder: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn an_older_machine_version_runs_and_upgrades_to_the_newest() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine) = engine(&dir);
    let on = vm(&registry, &mut engine, &dir, "bios");
    let root = Path::new(on["bundle"].as_str().unwrap()).to_path_buf();
    let (major, minor) = engine.host.qemu_version.unwrap();
    // As a VM made by an older QEMU, one release back.
    let older = if minor > 0 {
        format!("{major}.{}", minor - 1)
    } else {
        format!("{}.2", major - 1)
    };
    {
        let mut bundle = Bundle::open(&root).unwrap();
        let _lock = bundle.lock().unwrap();
        let mut spec = bundle.spec().clone();
        spec.machine.version = older.clone();
        bundle.save_spec(spec).unwrap();
    }
    registry.run(&mut engine, "vm.power-on", &on).unwrap();
    assert!(
        registry
            .run(&mut engine, "vm.upgrade-machine", &on)
            .is_err(),
        "not while it runs"
    );
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
    let upgraded = registry
        .run(&mut engine, "vm.upgrade-machine", &on)
        .unwrap();
    assert_eq!(upgraded["from"], json!(older));
    assert_eq!(upgraded["to"], json!(format!("{major}.{minor}")));
    registry.run(&mut engine, "vm.power-on", &on).unwrap();
    assert_eq!(state(&registry, &mut engine, &on), "running");
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn status_says_stopped_while_qemu_is_on_its_way_out() {
    // A guest that shuts itself down: QEMU closes QMP a moment before its process ends.
    // vm.status asked in between said "the QMP connection is no longer usable" (found by
    // M9.7's cold boot); it must say the VM stopped. SIGTERM ends QEMU the same way.
    let dir = TempDir::new().unwrap();
    let (registry, mut engine) = engine(&dir);
    let on = vm(&registry, &mut engine, &dir, "bios");
    registry.run(&mut engine, "vm.power-on", &on).unwrap();
    let id = Bundle::open(Path::new(on["bundle"].as_str().unwrap()))
        .unwrap()
        .spec()
        .id;
    let pid = engine.qemu_pid(&id).unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let said = registry.run(&mut engine, "vm.status", &on).unwrap();
        if said["running"] == false {
            assert_eq!(said["state"], "stopped", "{said}");
            break;
        }
        assert!(Instant::now() < end, "still running: {said}");
    }
    assert_eq!(engine.running_count(), 0);
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn power_on_and_connect_starts_the_vm_and_names_the_protocol() {
    // M9.8: it starts the VM as Power On does and says how callers then connect;
    // vm.connect answers (not ready yet: the guest has no OS) without failing.
    let dir = TempDir::new().unwrap();
    let (registry, mut engine) = engine(&dir);
    let on = vm(&registry, &mut engine, &dir, "bios");
    let started = registry
        .run(&mut engine, "vm.power-on-connect", &on)
        .unwrap();
    assert_eq!(started["connect"], "ssh");
    assert_eq!(state(&registry, &mut engine, &on), "running");
    let asked = registry.run(&mut engine, "vm.connect", &on).unwrap();
    assert_eq!(asked["ready"], false, "{asked}");
    assert_eq!(asked["protocol"], "ssh");
    assert!(
        registry
            .run(&mut engine, "vm.power-on-connect", &on)
            .is_err(),
        "a running VM isn't started twice"
    );
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
}
