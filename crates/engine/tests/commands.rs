//! Running commands through the registry, as every front end does.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use engine::Engine;
use engine::commands::{Availability, CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// An engine that knows a QEMU version but has no programs, so commands that only
/// write files can run anywhere.
fn offline_engine(dir: &TempDir) -> Engine {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    Engine::new(host)
}

fn create(registry: &Registry, engine: &mut Engine, dir: &TempDir, extra: Value) -> PathBuf {
    let mut arguments = args(json!({
        "folder": dir.path().to_str().unwrap(),
        "name": "Test VM",
        "disk-gib": 0,
    }));
    arguments.extend(args(extra));
    let created = registry.run(engine, "vm.create", &arguments).unwrap();
    PathBuf::from(created["bundle"].as_str().unwrap())
}

#[test]
fn create_writes_a_bundle_with_sensible_defaults() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(
        &registry,
        &mut engine,
        &dir,
        json!({"guest": "windows", "tpm": true,
        "firmware": "uefi-secure-boot", "iso": "/isos/win11.iso"}),
    );
    assert_eq!(bundle, dir.path().join("Test VM.vmcraft"));

    let info = registry
        .run(
            &mut engine,
            "vm.info",
            &args(json!({"bundle": bundle.to_str().unwrap()})),
        )
        .unwrap();
    let spec = &info["spec"];
    assert_eq!(info["running"], false);
    assert_eq!(spec["machine"], json!({"type": "q35", "version": "8.2"}));
    assert_eq!(spec["memory_mib"], 2048);
    assert_eq!(spec["cpu"], json!({"count": 2, "model": "host"}));
    assert_eq!(
        spec["firmware"],
        json!({"type": "uefi", "secure_boot": true})
    );
    assert_eq!(spec["tpm"], true);
    assert_eq!(spec["disks"], json!([]));
    assert_eq!(spec["cdroms"][0]["image"], "/isos/win11.iso");
    assert_eq!(
        spec["nics"][0]["model"], "e1000e",
        "Windows starts without virtio drivers"
    );
    assert!(
        spec["nics"][0]["mac"]
            .as_str()
            .unwrap()
            .starts_with("52:54:00:")
    );
}

#[test]
fn two_vms_get_different_ids_and_macs() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let a = create(&registry, &mut engine, &dir, json!({"name": "A"}));
    let b = create(&registry, &mut engine, &dir, json!({"name": "B"}));
    let spec = |path: &PathBuf| {
        let mut engine = Engine::for_tests();
        registry
            .run(
                &mut engine,
                "vm.info",
                &args(json!({"bundle": path.to_str().unwrap()})),
            )
            .unwrap()["spec"]
            .clone()
    };
    let (a, b) = (spec(&a), spec(&b));
    assert_ne!(a["id"], b["id"]);
    assert_ne!(a["nics"][0]["mac"], b["nics"][0]["mac"]);
}

#[test]
fn create_needs_qemu_and_leaves_nothing_when_it_fails() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = Engine::new(Host::empty(dir.path().join("run")));
    let result = registry.run(
        &mut engine,
        "vm.create",
        &args(json!({"folder": dir.path().to_str().unwrap(), "name": "X"})),
    );
    assert_eq!(
        result,
        Err(CommandError::Failed("QEMU is not installed".into()))
    );

    // QEMU known, but no qemu-img to make the disk: the half-made bundle is removed.
    let mut engine = offline_engine(&dir);
    let result = registry.run(
        &mut engine,
        "vm.create",
        &args(json!({"folder": dir.path().to_str().unwrap(), "name": "X", "disk-gib": 1})),
    );
    assert_eq!(
        result,
        Err(CommandError::Failed("qemu-img is not installed".into()))
    );
    assert!(!dir.path().join("X.vmcraft").exists());
}

#[test]
fn arguments_are_checked_before_anything_runs() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let result = registry.run(
        &mut engine,
        "vm.create",
        &args(
            json!({"folder": "relative", "memory-mib": 1, "firmware": "coreboot", "extra": true}),
        ),
    );
    let Err(CommandError::BadArguments(problems)) = result else {
        panic!("expected argument problems, got {result:?}");
    };
    assert_eq!(problems.len(), 5, "{problems:?}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn stopped_vms_can_be_checked_but_not_powered_off() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let arguments = args(json!({"bundle": bundle.to_str().unwrap()}));

    assert_eq!(
        registry.run(&mut engine, "vm.status", &arguments).unwrap(),
        json!({"state": "stopped", "running": false})
    );
    assert_eq!(
        registry.run(&mut engine, "vm.verify", &arguments).unwrap(),
        json!({"files": ["vm.json"]})
    );
    assert_eq!(
        registry.availability(&engine, "vm.power-on", &arguments),
        Availability::Enabled
    );
    for id in ["vm.power-off", "vm.shut-down"] {
        assert_eq!(
            registry.availability(&engine, id, &arguments),
            Availability::Disabled("The VM is not running.".into())
        );
        assert_eq!(
            registry.run(&mut engine, id, &arguments),
            Err(CommandError::Disabled("The VM is not running.".into()))
        );
    }
}

#[test]
fn import_copies_a_bundle() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let source = create(&registry, &mut engine, &dir, json!({}));
    let destination = dir.path().join("elsewhere");
    std::fs::create_dir(&destination).unwrap();
    let imported = registry
        .run(
            &mut engine,
            "vm.import",
            &args(json!({"source": source.to_str().unwrap(), "destination": destination.to_str().unwrap()})),
        )
        .unwrap();
    assert_eq!(
        imported["bundle"],
        json!(destination.join("Test VM.vmcraft"))
    );
}

#[test]
fn release_verify_refuses_files_not_signed_by_the_release_key() {
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../release-verify/tests/data");
    let registry = Registry::default();
    let mut engine = Engine::for_tests();
    let result = registry.run(
        &mut engine,
        "release.verify",
        &args(json!({
            "file": format!("{data}/hello.txt"),
            "sums": format!("{data}/SHA256SUMS"),
            "signature": format!("{data}/SHA256SUMS.sig"),
        })),
    );
    // Those files were signed with a throwaway test key, not the release key.
    assert!(
        matches!(&result, Err(CommandError::Failed(m)) if m.contains("signature does not match")),
        "{result:?}"
    );
}

#[test]
fn host_info_reports_whats_missing() {
    let registry = Registry::default();
    let mut engine = Engine::for_tests();
    let info = registry.run(&mut engine, "host.info", &Map::new()).unwrap();
    assert_eq!(info["qemu_x86_64"], Value::Null);
    assert_eq!(info["kvm"], false);
    assert_eq!(info["running_vms"], 0);
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_vm_runs_from_creation_to_power_off_through_commands() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    let mut engine = Engine::new(host);
    let bundle = create(
        &registry,
        &mut engine,
        &dir,
        json!({"disk-gib": 1, "memory-mib": 256, "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"}),
    );
    let arguments = args(json!({"bundle": bundle.to_str().unwrap()}));

    registry
        .run(&mut engine, "vm.power-on", &arguments)
        .unwrap();
    assert_eq!(engine.running_count(), 1);
    assert_eq!(
        registry.availability(&engine, "vm.power-on", &arguments),
        Availability::Disabled("The VM is already running.".into())
    );
    let status = registry.run(&mut engine, "vm.status", &arguments).unwrap();
    assert_eq!(status, json!({"state": "running", "running": true}));

    // Another process (here, another engine) sees it running but can't control it.
    let mut other = Engine::new(Host::empty(dir.path().join("run")));
    assert_eq!(
        registry.run(&mut other, "vm.status", &arguments).unwrap(),
        json!({"state": "elsewhere", "running": true})
    );
    for id in ["vm.power-on", "vm.power-off"] {
        assert!(matches!(
            registry.availability(&other, id, &arguments),
            Availability::Disabled(reason) if reason.contains("another vmcraft process")
        ));
    }

    registry
        .run(&mut engine, "vm.shut-down", &arguments)
        .unwrap();
    registry
        .run(&mut engine, "vm.power-off", &arguments)
        .unwrap();
    assert_eq!(engine.running_count(), 0);
    assert_eq!(
        registry.run(&mut engine, "vm.status", &arguments).unwrap()["state"],
        "stopped"
    );
}
