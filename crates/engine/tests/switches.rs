//! Private networks' switches: started for a VM, shared between processes, stopped when
//! nothing uses them. No QEMU here; `launch.rs` runs real VMs on a switch.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bundle::Bundle;
use engine::Engine;
use engine::commands::Registry;
use engine::host::Host;
use engine::switches::Switches;
use serde_json::{Map, Value, json};
use spec::{NetworkAttachment, VmSpec};
use tempfile::TempDir;

fn engine(dir: &TempDir) -> Engine {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    Engine::new(host)
}

fn run(registry: &Registry, engine: &mut Engine, id: &str, arguments: Value) -> Value {
    let arguments: Map<String, Value> = arguments.as_object().unwrap().clone();
    registry.run(engine, id, &arguments).unwrap()
}

/// A VM in `dir` with its adapter on `network`, which is made with `create`.
fn vm_on(engine: &mut Engine, dir: &TempDir, create: Value) -> (PathBuf, VmSpec) {
    let registry = Registry::default();
    let made = run(
        &registry,
        engine,
        "vm.create",
        json!({"folder": dir.path(), "name": "Node", "disk-gib": 0}),
    );
    let bundle = PathBuf::from(made["bundle"].as_str().unwrap());
    let name = create["name"].clone();
    run(&registry, engine, "network.create", create);
    run(
        &registry,
        engine,
        "vm.network",
        json!({"bundle": bundle, "network": name}),
    );
    let spec = Bundle::open(&bundle).unwrap().spec().clone();
    (bundle, spec)
}

fn wait_for(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_switch_starts_for_its_vms_and_stops_when_nothing_uses_it() {
    let dir = TempDir::new().unwrap();
    let mut engine = engine(&dir);
    let (_, spec) = vm_on(
        &mut engine,
        &dir,
        json!({"name": "lab", "mode": "private", "subnet": "10.42.0.0/24"}),
    );
    engine.prepare_networks(&spec).unwrap();
    let socket = engine.host.switch_socket("lab");
    assert!(socket.exists());
    assert_eq!(engine.switches().names(), ["lab"]);
    // Starting a second VM on it keeps the one switch.
    engine.prepare_networks(&spec).unwrap();
    assert_eq!(engine.switches().names(), ["lab"]);

    // While an adapter is connected, reaping leaves it alone.
    let client = UnixStream::connect(&socket).unwrap();
    wait_for(|| engine.switches().get("lab").unwrap().ports() == 1);
    engine.reap_exited();
    assert_eq!(engine.switches().names(), ["lab"]);

    drop(client);
    wait_for(|| engine.switches().get("lab").unwrap().ports() == 0);
    engine.reap_exited();
    assert!(engine.switches().names().is_empty());
    assert!(!socket.exists());
}

#[test]
fn another_process_uses_the_running_switch() {
    let dir = TempDir::new().unwrap();
    let mut engine = engine(&dir);
    let (_, spec) = vm_on(&mut engine, &dir, json!({"name": "lab", "mode": "private"}));
    engine.prepare_networks(&spec).unwrap();
    // A second set of switches stands in for another vmcraft process: the lock is
    // held, so it starts nothing and the first switch keeps the socket.
    let mut other = Switches::default();
    other.ensure(&engine.host, &spec).unwrap();
    assert!(other.names().is_empty());
    assert!(UnixStream::connect(engine.host.switch_socket("lab")).is_ok());
}

#[test]
fn a_network_with_dhcp_gets_a_server_whose_leases_are_kept_beside_the_registry() {
    let dir = TempDir::new().unwrap();
    let mut engine = engine(&dir);
    let (_, spec) = vm_on(
        &mut engine,
        &dir,
        json!({"name": "lab", "mode": "private", "subnet": "10.42.0.0/24", "dhcp": true}),
    );
    engine.prepare_networks(&spec).unwrap();
    assert!(engine.switches().get("lab").unwrap().leases().is_empty());
    assert_eq!(
        engine.host.leases_path("lab"),
        dir.path().join("run").join("leases").join("lab.json")
    );
}

#[test]
fn a_missing_network_or_one_of_another_mode_is_explained() {
    let dir = TempDir::new().unwrap();
    let mut engine = engine(&dir);
    let (_, mut spec) = vm_on(
        &mut engine,
        &dir,
        json!({"name": "hosts", "mode": "host-only"}),
    );
    // Specs from elsewhere (an imported bundle) may name anything.
    for (network, expected) in [("ghost", "doesn't exist"), ("hosts", "host-only")] {
        spec.nics[0].network = NetworkAttachment::Private {
            network: network.into(),
        };
        let error = engine.prepare_networks(&spec).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }
    assert!(engine.switches().names().is_empty());
}
