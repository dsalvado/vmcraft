//! The host's USB devices as `host.usb` lists them, with the VMs that have rules.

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

use bundle::Bundle;
use engine::Engine;
use engine::commands::Registry;
use engine::host::Host;
use serde_json::{Value, json};
use tempfile::TempDir;

fn device(sysfs: &Path, port: &str, files: &[(&str, &str)]) {
    let dir = sysfs.join("bus/usb/devices").join(port);
    fs::create_dir_all(&dir).unwrap();
    for (name, value) in files {
        fs::write(dir.join(name), format!("{value}\n")).unwrap();
    }
}

#[test]
fn devices_are_listed_with_the_vms_that_want_them() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_img = Some(PathBuf::from("/nonexistent/qemu-img"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.sysfs = dir.path().join("sys");
    let usb_stick = [
        ("busnum", "2"),
        ("devnum", "7"),
        ("idVendor", "0781"),
        ("idProduct", "5583"),
        ("bDeviceClass", "00"),
        ("speed", "5000"),
        ("manufacturer", "SanDisk"),
        ("product", "Ultra Fit"),
        ("serial", "4C530001"),
    ];
    device(&host.sysfs, "2-4.1", &usb_stick);
    device(
        &host.sysfs,
        "2-4",
        &[
            ("busnum", "2"),
            ("devnum", "2"),
            ("idVendor", "2109"),
            ("idProduct", "0817"),
            ("bDeviceClass", "09"),
            ("speed", "5000"),
        ],
    );
    let registry = Registry::default();
    let mut engine = Engine::new(host);
    let run = |engine: &mut Engine, id: &str, arguments: Value| {
        registry
            .run(engine, id, arguments.as_object().unwrap())
            .unwrap()
    };
    let created = run(
        &mut engine,
        "vm.create",
        json!({"folder": dir.path(), "name": "Backup", "disk-gib": 0, "memory-mib": 256,
               "cpus": 1, "cpu-model": "x86-64-v2"}),
    );
    // Until M6.7's commands, the rule is written into the spec.
    let root = PathBuf::from(created["bundle"].as_str().unwrap());
    let mut bundle = Bundle::open(&root).unwrap();
    let mut spec = bundle.spec().clone();
    spec.usb = vec![spec::UsbRule {
        vendor: "0781".into(),
        product: "5583".into(),
        serial: Some("4C530001".into()),
        label: Some("Backup stick".into()),
        auto_connect: true,
    }];
    bundle.save_spec(spec).unwrap();

    let listed = run(&mut engine, "host.usb", json!({}));
    let devices = listed["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1, "the hub is left out: {listed}");
    let stick = &devices[0];
    assert_eq!(stick["name"], "SanDisk Ultra Fit");
    assert_eq!(stick["vendor"], "0781");
    assert_eq!(stick["speed"], "super");
    assert_eq!(stick["kinds"], json!(["other"]));
    assert_eq!(
        stick["rules"],
        json!([{"vm": "Backup", "bundle": root, "auto_connect": true, "label": "Backup stick"}])
    );
}
