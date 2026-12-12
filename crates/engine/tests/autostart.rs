//! Starting VMs with the host: the commands that set it and list the order.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use bundle::Bundle;
use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// VMs with no disk and a host with nothing installed, all in a temporary folder.
struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
}

impl Lab {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::empty(dir.path().join("run"));
        host.qemu_img = Some(PathBuf::from("/nonexistent/qemu-img"));
        host.qemu_version = Some((8, 2));
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
        }
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn vm(&mut self, name: &str) -> String {
        let folder = self.dir.path().to_owned();
        let created = self
            .run(
                "vm.create",
                json!({"folder": folder, "name": name, "disk-gib": 0, "memory-mib": 256,
                       "cpus": 1, "cpu-model": "x86-64-v2"}),
            )
            .unwrap();
        created["bundle"].as_str().unwrap().to_owned()
    }

    fn order(&mut self) -> Vec<(String, u64)> {
        let listed = self.run("host.autostart", json!({})).unwrap();
        listed["vms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|vm| {
                (
                    vm["name"].as_str().unwrap().to_owned(),
                    vm["order"].as_u64().unwrap(),
                )
            })
            .collect()
    }
}

#[test]
fn vms_turned_on_without_an_order_start_after_the_others() {
    let mut lab = Lab::new();
    let (db, web, desktop) = (lab.vm("db"), lab.vm("web"), lab.vm("desktop"));
    assert!(lab.order().is_empty());

    let set = lab
        .run("vm.autostart", json!({"bundle": db, "on": true}))
        .unwrap();
    assert_eq!(
        set["autostart"],
        json!({"order": 10, "delay_secs": 0, "wait_for_agent": false})
    );
    lab.run(
        "vm.autostart",
        json!({"bundle": web, "on": true, "delay": 30, "wait-for-agent": true}),
    )
    .unwrap();
    assert_eq!(lab.order(), [("db".into(), 10), ("web".into(), 20)]);

    // An order of its own puts it first; the rest stay as they were.
    lab.run(
        "vm.autostart",
        json!({"bundle": desktop, "on": true, "order": 5}),
    )
    .unwrap();
    assert_eq!(
        lab.order(),
        [("desktop".into(), 5), ("db".into(), 10), ("web".into(), 20)]
    );

    let listed = lab.run("host.autostart", json!({})).unwrap();
    let web_entry = &listed["vms"][2];
    assert_eq!(web_entry["delay_secs"], 30);
    assert_eq!(web_entry["wait_for_agent"], true);
    assert_eq!(web_entry["running"], false);
    assert_eq!(listed["skipped"], json!([]));
}

#[test]
fn changing_one_setting_keeps_the_others_and_off_forgets_them() {
    let mut lab = Lab::new();
    let db = lab.vm("db");
    lab.run(
        "vm.autostart",
        json!({"bundle": db, "on": true, "order": 3, "delay": 15, "wait-for-agent": true}),
    )
    .unwrap();
    let set = lab
        .run(
            "vm.autostart",
            json!({"bundle": db, "on": true, "delay": 0}),
        )
        .unwrap();
    assert_eq!(
        set["autostart"],
        json!({"order": 3, "delay_secs": 0, "wait_for_agent": true})
    );
    assert_eq!(
        Bundle::open(db.as_ref())
            .unwrap()
            .spec()
            .autostart
            .unwrap()
            .delay_secs,
        0
    );

    let off = lab
        .run("vm.autostart", json!({"bundle": db, "on": false}))
        .unwrap();
    assert_eq!(off["autostart"], Value::Null);
    assert!(
        Bundle::open(db.as_ref())
            .unwrap()
            .spec()
            .autostart
            .is_none()
    );
    assert!(lab.order().is_empty());
}

#[test]
fn out_of_range_settings_and_templates_are_refused() {
    let mut lab = Lab::new();
    let db = lab.vm("db");
    for bad in [
        json!({"bundle": db, "on": true, "order": 1000}),
        json!({"bundle": db, "on": true, "delay": 3601}),
        json!({"bundle": db}),
    ] {
        assert!(
            matches!(
                lab.run("vm.autostart", bad.clone()),
                Err(CommandError::BadArguments(_))
            ),
            "{bad}"
        );
    }

    lab.run("vm.make-template", json!({"bundle": db})).unwrap();
    let refused = lab.run("vm.autostart", json!({"bundle": db, "on": true}));
    assert!(
        matches!(&refused, Err(CommandError::Disabled(why)) if why.contains("template")),
        "{refused:?}"
    );
}
