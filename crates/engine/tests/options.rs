//! Settings › Options (UI.8) on real QEMU: what happens when the VM powers off, and
//! drag and drop turned off. Ignored by default; run with
//! `cargo test -p engine -- --ignored` (CI's `qemu` job does).

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn engine(dir: &TempDir) -> (Registry, Engine) {
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.logs = dir.path().join("logs");
    (Registry::default(), Engine::new(host))
}

fn vm(registry: &Registry, engine: &mut Engine, dir: &TempDir) -> Map<String, Value> {
    let created = registry
        .run(
            engine,
            "vm.create",
            &args(
                json!({"folder": dir.path(), "name": "Options", "disk-gib": 1,
                "memory-mib": 256, "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"}),
            ),
        )
        .unwrap();
    args(json!({"bundle": created["bundle"]}))
}

fn with(on: &Map<String, Value>, extra: Value) -> Map<String, Value> {
    let mut a = on.clone();
    a.extend(args(extra));
    a
}

fn snapshot_names(
    registry: &Registry,
    engine: &mut Engine,
    on: &Map<String, Value>,
) -> Vec<String> {
    let listed = registry.run(engine, "snapshot.list", on).unwrap();
    let mut names = Vec::new();
    fn walk(node: &Value, names: &mut Vec<String>) {
        if let Some(name) = node.get("name").and_then(Value::as_str) {
            names.push(name.to_owned());
        }
        for key in ["snapshots", "children"] {
            for child in node
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                walk(child, names);
            }
        }
    }
    walk(&listed, &mut names);
    names
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn powering_off_takes_a_snapshot_or_reverts_as_asked() {
    let dir = TempDir::new().unwrap();
    let (registry, mut engine) = engine(&dir);
    let on = vm(&registry, &mut engine, &dir);

    // Take a snapshot at power off.
    registry
        .run(
            &mut engine,
            "vm.snapshot-on-power-off",
            &with(&on, json!({"action": "snapshot"})),
        )
        .unwrap();
    registry.run(&mut engine, "vm.power-on", &on).unwrap();
    // Drag and drop off: a drop is refused while the VM runs.
    registry
        .run(
            &mut engine,
            "vm.drag-and-drop",
            &with(&on, json!({"on": false})),
        )
        .unwrap();
    let refused = registry.run(
        &mut engine,
        "vm.drop-file",
        &with(&on, json!({"file": "/etc/hostname"})),
    );
    assert!(
        matches!(&refused, Err(CommandError::Disabled(why)) if why.contains("Drag and drop is off")),
        "{refused:?}"
    );
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
    let names = snapshot_names(&registry, &mut engine, &on);
    assert!(
        names.iter().any(|name| name.starts_with("At power off ")),
        "{names:?}"
    );

    // Revert at power off: the memory changed after the snapshot comes back.
    registry
        .run(
            &mut engine,
            "vm.snapshot-on-power-off",
            &with(&on, json!({"action": "revert"})),
        )
        .unwrap();
    registry
        .run(
            &mut engine,
            "vm.set-memory",
            &with(&on, json!({"memory-mib": 320})),
        )
        .unwrap();
    registry.run(&mut engine, "vm.power-on", &on).unwrap();
    registry.run(&mut engine, "vm.power-off", &on).unwrap();
    let info = registry.run(&mut engine, "vm.info", &on).unwrap();
    assert_eq!(
        info["spec"]["memory_mib"],
        json!(256),
        "back to the snapshot's"
    );
    assert_eq!(
        info["spec"]["options"]["on_power_off"],
        json!("revert"),
        "the options stay through the revert"
    );
}
