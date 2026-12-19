//! Suspending a running VM and resuming it, on real QEMU. The tests are ignored by
//! default; run them with `cargo test -p engine -- --ignored` (CI's `qemu` job does).

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use engine::Engine;
use engine::commands::{Availability, CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// A small BIOS VM on this host's QEMU, running.
fn running(
    dir: &TempDir,
    qemu_version: Option<(u32, u32)>,
) -> (Registry, Engine, Map<String, Value>) {
    let registry = Registry::default();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    let mut engine = Engine::new(host);
    let created = registry
        .run(
            &mut engine,
            "vm.create",
            &args(
                json!({"folder": dir.path(), "name": "Sleeper", "disk-gib": 1,
                "memory-mib": 256, "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"}),
            ),
        )
        .unwrap();
    let on = args(json!({"bundle": created["bundle"]}));
    registry.run(&mut engine, "vm.power-on", &on).unwrap();
    // The VM runs on this host's QEMU; the engine then takes it for the version asked,
    // as if it were older, for what it allows a running VM.
    if qemu_version.is_some() {
        engine.host.qemu_version = qemu_version;
    }
    (registry, engine, on)
}

fn state(registry: &Registry, engine: &mut Engine, on: &Map<String, Value>) -> Value {
    registry.run(engine, "vm.status", on).unwrap()["state"].clone()
}

fn root(on: &Map<String, Value>) -> PathBuf {
    PathBuf::from(on["bundle"].as_str().unwrap())
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_suspended_vm_resumes_where_it_was() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine, on) = running(&dir, None);

    assert_eq!(
        registry.run(&mut engine, "vm.suspend", &on).unwrap(),
        json!({"suspended": true})
    );
    assert_eq!(
        engine.running_count(),
        0,
        "QEMU stops once the state is saved"
    );
    assert_eq!(state(&registry, &mut engine, &on), "suspended");
    let memory = root(&on).join("suspend/memory.state");
    let metadata = fs::metadata(&memory).unwrap();
    assert!(metadata.len() > 0);
    assert_eq!(metadata.permissions().mode() & 0o077, 0);

    // Locked while suspended: no snapshot, no second suspend.
    let refused = registry.run(&mut engine, "vm.snapshot", &on);
    assert!(
        matches!(&refused, Err(CommandError::Failed(m)) if m.contains("suspended")),
        "{refused:?}"
    );
    assert!(matches!(
        registry.availability(&engine, "vm.suspend", &on),
        Availability::Disabled(_)
    ));

    let resumed = registry.run(&mut engine, "vm.power-on", &on).unwrap();
    assert_eq!(resumed["resumed"], true);
    assert_eq!(state(&registry, &mut engine, &on), "running");
    assert!(!memory.exists(), "a saved state is loaded once");
    assert!(!root(&on).join("suspend/info.json").exists());
    // The guest's clock is set through its agent; this guest has none, so it is still
    // being tried (and gives up, saying so, after a minute).
    let status = registry.run(&mut engine, "vm.status", &on).unwrap();
    assert!(
        matches!(
            status["clock"]["state"].as_str(),
            Some("setting" | "failed")
        ),
        "{status}"
    );

    // Suspended again and resumed again: each time from a fresh save.
    registry.run(&mut engine, "vm.suspend", &on).unwrap();
    registry.run(&mut engine, "vm.power-on", &on).unwrap();
    assert_eq!(state(&registry, &mut engine, &on), "running");
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
    assert_eq!(state(&registry, &mut engine, &on), "stopped");
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_discarded_state_means_a_fresh_start() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine, on) = running(&dir, None);
    assert!(matches!(
        registry.run(&mut engine, "vm.discard-state", &on),
        Err(CommandError::Disabled(_))
    ));
    registry.run(&mut engine, "vm.suspend", &on).unwrap();
    assert_eq!(
        registry.run(&mut engine, "vm.discard-state", &on).unwrap(),
        json!({"discarded": true})
    );
    assert_eq!(state(&registry, &mut engine, &on), "stopped");
    let started = registry.run(&mut engine, "vm.power-on", &on).unwrap();
    assert!(started.get("resumed").is_none());
    let status = registry.run(&mut engine, "vm.status", &on).unwrap();
    assert_eq!(
        status.get("clock"),
        None,
        "a fresh start keeps its own time"
    );
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_damaged_state_fails_to_resume_and_stays() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine, on) = running(&dir, None);
    registry.run(&mut engine, "vm.suspend", &on).unwrap();
    let memory = root(&on).join("suspend/memory.state");
    fs::write(&memory, b"not a saved state").unwrap();

    let failed = registry.run(&mut engine, "vm.power-on", &on);
    assert!(matches!(failed, Err(CommandError::Failed(_))), "{failed:?}");
    assert_eq!(engine.running_count(), 0, "no QEMU is left behind");
    assert_eq!(
        state(&registry, &mut engine, &on),
        "suspended",
        "the saved state stays until the user discards it"
    );
    registry.run(&mut engine, "vm.discard-state", &on).unwrap();
    registry.run(&mut engine, "vm.power-on", &on).unwrap();
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn suspend_says_why_it_cant() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine, on) = running(&dir, Some((8, 1)));
    let why = "Can't be suspended: Saving memory needs QEMU 8.2 or newer.";
    assert_eq!(
        registry.availability(&engine, "vm.suspend", &on),
        Availability::Disabled(why.into())
    );
    assert_eq!(
        registry.run(&mut engine, "vm.suspend", &on),
        Err(CommandError::Disabled(why.into()))
    );
    assert_eq!(state(&registry, &mut engine, &on), "running");
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn reverting_a_running_vm_to_a_memory_snapshot_keeps_it_running() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine, on) = running(&dir, None);
    let taken = registry.run(&mut engine, "vm.snapshot", &on).unwrap();
    assert_eq!(taken["snapshot"]["memory"], true);
    let pid_before = engine.running_count();
    let mut revert = on.clone();
    revert.insert("snapshot".into(), taken["snapshot"]["id"].clone());
    let reverted = registry
        .run(&mut engine, "snapshot.revert", &revert)
        .unwrap();
    assert_eq!(reverted["running"], true, "{reverted}");
    assert!(reverted.get("warning").is_none(), "{reverted}");
    assert_eq!(engine.running_count(), pid_before);
    assert_eq!(state(&registry, &mut engine, &on), "running");
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
}
