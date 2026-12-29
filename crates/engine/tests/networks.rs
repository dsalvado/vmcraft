//! The host's named networks through the registry, and connecting VM adapters to them.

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
use spec::NetworkAttachment;
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// An engine whose library and network registry live in `dir`.
fn engine(dir: &TempDir) -> Engine {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    Engine::new(host)
}

fn run(registry: &Registry, engine: &mut Engine, id: &str, arguments: Value) -> Value {
    registry.run(engine, id, &args(arguments)).unwrap()
}

fn refused(registry: &Registry, engine: &mut Engine, id: &str, arguments: Value) -> String {
    match registry.run(engine, id, &args(arguments)) {
        Err(CommandError::Disabled(why)) => why,
        other => panic!("{id} should be refused, got {other:?}"),
    }
}

/// A shut-down VM in the library, with one NAT adapter.
fn vm(registry: &Registry, engine: &mut Engine, dir: &TempDir, name: &str) -> PathBuf {
    let made = run(
        registry,
        engine,
        "vm.create",
        json!({"folder": dir.path(), "name": name, "disk-gib": 0}),
    );
    PathBuf::from(made["bundle"].as_str().unwrap())
}

#[test]
fn networks_are_made_listed_changed_and_deleted() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine(&dir);
    assert_eq!(
        run(&registry, &mut engine, "network.list", json!({})),
        json!({"networks": []})
    );

    let lab = run(
        &registry,
        &mut engine,
        "network.create",
        json!({"name": "lab-nat", "mode": "nat"}),
    );
    assert_eq!(lab["subnet"], "192.168.100.0/24", "a free /24 is picked");
    assert_eq!(lab["host_address"], "192.168.100.1");
    assert_eq!(lab["dhcp"], true);
    let host_only = run(
        &registry,
        &mut engine,
        "network.create",
        json!({"name": "host", "mode": "host-only"}),
    );
    assert_eq!(host_only["subnet"], "192.168.101.0/24", "the next free one");
    let private = run(
        &registry,
        &mut engine,
        "network.create",
        json!({"name": "cluster", "mode": "private"}),
    );
    assert_eq!(private["subnet"], Value::Null);
    assert_eq!(private["dhcp"], false);
    run(
        &registry,
        &mut engine,
        "network.create",
        json!({"name": "office", "mode": "bridged", "adapter": "enp3s0"}),
    );

    let listed = run(&registry, &mut engine, "network.list", json!({}));
    let names: Vec<&str> = listed["networks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["lab-nat", "host", "cluster", "office"]);

    let changed = run(
        &registry,
        &mut engine,
        "network.edit",
        json!({"name": "cluster", "subnet": "10.10.0.0/16", "dhcp": true}),
    );
    assert_eq!(changed["subnet"], "10.10.0.0/16");
    assert_eq!(changed["dhcp"], true);
    let cleared = run(
        &registry,
        &mut engine,
        "network.edit",
        json!({"name": "cluster", "subnet": "none"}),
    );
    assert_eq!(cleared["subnet"], Value::Null);
    assert_eq!(cleared["dhcp"], false, "no DHCP without a subnet");
    let auto = run(
        &registry,
        &mut engine,
        "network.edit",
        json!({"name": "office", "adapter": "auto"}),
    );
    assert_eq!(auto["host_adapter"], Value::Null);

    assert_eq!(
        run(
            &registry,
            &mut engine,
            "network.delete",
            json!({"name": "host"})
        ),
        json!({"deleted": "host"})
    );
    // The registry is in the engine's folder, never the user's.
    assert!(dir.path().join("run").join("networks.json").is_file());
}

#[test]
fn bad_networks_are_refused_and_change_nothing() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine(&dir);
    run(
        &registry,
        &mut engine,
        "network.create",
        json!({"name": "lab", "mode": "nat", "subnet": "10.0.0.0/16"}),
    );
    let before = std::fs::read(dir.path().join("run/networks.json")).unwrap();
    for (arguments, expected) in [
        (
            json!({"name": "lab", "mode": "private"}),
            "already a network named lab",
        ),
        (
            json!({"name": "Lab", "mode": "private"}),
            "can't name a network",
        ),
        (
            json!({"name": "nat", "mode": "private"}),
            "means something else",
        ),
        (
            json!({"name": "b", "mode": "host-only", "subnet": "10.0.5.0/24"}),
            "overlaps the network lab",
        ),
        (
            json!({"name": "b", "mode": "nat", "subnet": "8.8.8.0/24"}),
            "private range",
        ),
        (
            json!({"name": "b", "mode": "bridged", "subnet": "192.168.1.0/24"}),
            "no subnet",
        ),
        (
            json!({"name": "b", "mode": "private", "adapter": "eth0"}),
            "only bridged networks",
        ),
        (
            json!({"name": "b", "mode": "bridged", "adapter": "eth0; reboot"}),
            "host adapter",
        ),
    ] {
        let why = refused(&registry, &mut engine, "network.create", arguments.clone());
        assert!(why.contains(expected), "{arguments}: {why}");
    }
    for (arguments, expected) in [
        (json!({"name": "lab", "subnet": "none"}), "needs a subnet"),
        (
            json!({"name": "nowhere", "dhcp": false}),
            "no network named nowhere",
        ),
    ] {
        let why = refused(&registry, &mut engine, "network.edit", arguments.clone());
        assert!(why.contains(expected), "{arguments}: {why}");
    }
    let why = refused(
        &registry,
        &mut engine,
        "network.delete",
        json!({"name": "nowhere"}),
    );
    assert!(why.contains("no network named nowhere"), "{why}");
    assert_eq!(
        std::fs::read(dir.path().join("run/networks.json")).unwrap(),
        before,
        "nothing was saved"
    );
}

#[test]
fn adapters_connect_to_networks_and_keep_them_in_use() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine(&dir);
    let bundle = vm(&registry, &mut engine, &dir, "Web");
    run(
        &registry,
        &mut engine,
        "network.create",
        json!({"name": "lab", "mode": "nat"}),
    );

    let attached = run(
        &registry,
        &mut engine,
        "vm.network",
        json!({"bundle": bundle, "network": "lab"}),
    );
    assert_eq!(attached["adapter"], "net0");
    assert_eq!(
        attached["network"],
        json!({"mode": "nat-network", "network": "lab"})
    );
    assert_eq!(
        Bundle::open(&bundle).unwrap().spec().nics[0].network,
        NetworkAttachment::NatNetwork {
            network: "lab".into()
        }
    );

    let listed = run(&registry, &mut engine, "network.list", json!({}));
    assert_eq!(listed["networks"][0]["used_by"][0]["name"], "Web");
    assert_eq!(listed["networks"][0]["used_by"][0]["adapter"], "net0");
    let why = refused(
        &registry,
        &mut engine,
        "network.delete",
        json!({"name": "lab"}),
    );
    assert!(why.contains("Web (net0) uses the network lab"), "{why}");

    for (network, expected) in [
        ("disconnected", json!({"mode": "disconnected"})),
        ("nat", json!({"mode": "nat"})),
    ] {
        let attached = run(
            &registry,
            &mut engine,
            "vm.network",
            json!({"bundle": bundle, "network": network, "adapter": "net0"}),
        );
        assert_eq!(attached["network"], expected);
    }
    run(
        &registry,
        &mut engine,
        "network.delete",
        json!({"name": "lab"}),
    );

    for (arguments, expected) in [
        (
            json!({"bundle": bundle, "network": "lab"}),
            "no network named lab",
        ),
        (
            json!({"bundle": bundle, "network": "nat", "adapter": "net9"}),
            "no network adapter net9",
        ),
    ] {
        let why = refused(&registry, &mut engine, "vm.network", arguments.clone());
        assert!(why.contains(expected), "{arguments}: {why}");
    }
}

#[test]
fn templates_and_suspended_vms_keep_their_adapters() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine(&dir);
    let bundle = vm(&registry, &mut engine, &dir, "Saved");
    let opened = Bundle::open(&bundle).unwrap();
    std::fs::write(opened.prepare_suspend().unwrap(), b"ram").unwrap();
    opened
        .save_suspended(&bundle::SuspendInfo {
            version: bundle::SuspendInfo::VERSION,
            saved: 0,
            qemu: (8, 2),
            devices: engine::cmdline::DEVICE_LAYOUT,
            hyperv: 1,
        })
        .unwrap();
    let why = refused(
        &registry,
        &mut engine,
        "vm.network",
        json!({"bundle": bundle, "network": "disconnected"}),
    );
    assert!(why.contains("suspended"), "{why}");

    let template = vm(&registry, &mut engine, &dir, "Base");
    run(
        &registry,
        &mut engine,
        "vm.make-template",
        json!({"bundle": template}),
    );
    let why = refused(
        &registry,
        &mut engine,
        "vm.network",
        json!({"bundle": template, "network": "disconnected"}),
    );
    assert!(why.contains("template"), "{why}");
}

#[test]
fn port_forwards_are_added_and_removed_on_nat_adapters() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine(&dir);
    let bundle = vm(&registry, &mut engine, &dir, "Web");

    let added = run(
        &registry,
        &mut engine,
        "vm.forward-add",
        json!({"bundle": bundle, "host-port": 2222, "guest-port": 22}),
    );
    assert_eq!(added["adapter"], "net0");
    assert_eq!(
        added["added"],
        json!({"protocol": "tcp", "host_address": "127.0.0.1", "host_port": 2222, "guest_port": 22}),
        "TCP on this computer only by default"
    );
    run(
        &registry,
        &mut engine,
        "vm.forward-add",
        json!({"bundle": bundle, "host-port": 2222, "guest-port": 22, "host-address": "0.0.0.0"}),
    );
    run(
        &registry,
        &mut engine,
        "vm.forward-add",
        json!({"bundle": bundle, "host-port": 2222, "guest-port": 22, "protocol": "udp"}),
    );
    let opened = Bundle::open(&bundle).unwrap();
    let NetworkAttachment::Nat { forwards } = &opened.spec().nics[0].network else {
        panic!("still NAT");
    };
    assert_eq!(forwards.len(), 3);

    for (arguments, expected) in [
        (
            json!({"bundle": bundle, "host-port": 2222, "guest-port": 80}),
            "already forwards tcp port 2222",
        ),
        (
            json!({"bundle": bundle, "host-port": 80, "guest-port": 80}),
            "need root",
        ),
        (
            json!({"bundle": bundle, "host-port": 8080, "guest-port": 80, "host-address": "localhost"}),
            "not an IP address",
        ),
        (
            json!({"bundle": bundle, "host-port": 8080, "guest-port": 80, "host-address": "::1"}),
            "IPv4 addresses for now",
        ),
        (
            json!({"bundle": bundle, "host-port": 8080, "guest-port": 80, "adapter": "net9"}),
            "no network adapter net9",
        ),
    ] {
        let why = refused(&registry, &mut engine, "vm.forward-add", arguments.clone());
        assert!(why.contains(expected), "{arguments}: {why}");
    }

    let why = refused(
        &registry,
        &mut engine,
        "vm.forward-remove",
        json!({"bundle": bundle, "host-port": 2222}),
    );
    assert!(why.contains("give host-address"), "{why}");
    let removed = run(
        &registry,
        &mut engine,
        "vm.forward-remove",
        json!({"bundle": bundle, "host-port": 2222, "host-address": "0.0.0.0"}),
    );
    assert_eq!(removed["removed"]["host_address"], "0.0.0.0");
    assert_eq!(removed["forwards"].as_array().unwrap().len(), 2);
    let why = refused(
        &registry,
        &mut engine,
        "vm.forward-remove",
        json!({"bundle": bundle, "host-port": 9999}),
    );
    assert!(why.contains("no tcp forward on port 9999"), "{why}");

    // Forwards belong to the VM's own NAT: not to a named network or no network.
    run(
        &registry,
        &mut engine,
        "vm.network",
        json!({"bundle": bundle, "network": "disconnected"}),
    );
    let why = refused(
        &registry,
        &mut engine,
        "vm.forward-add",
        json!({"bundle": bundle, "host-port": 8080, "guest-port": 80}),
    );
    assert!(why.contains("no NAT adapter"), "{why}");
    let why = refused(
        &registry,
        &mut engine,
        "vm.forward-add",
        json!({"bundle": bundle, "host-port": 8080, "guest-port": 80, "adapter": "net0"}),
    );
    assert!(why.contains("isn't on the VM's own NAT"), "{why}");
}

/// UI.19: the default networks, a host-only and a shared NAT one, made once, beside
/// what the host already has, and reported by host.readiness.
#[test]
fn the_default_networks_are_made_once() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = engine(&dir);
    let state = |registry: &Registry, engine: &mut Engine| {
        let said = run(registry, engine, "host.readiness", json!({}));
        said["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == "networks")
            .unwrap()["state"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(state(&registry, &mut engine), "missing");

    // A host-only network of the user's own, and one named as a default would be.
    run(
        &registry,
        &mut engine,
        "network.create",
        json!({"name": "lab", "mode": "host-only"}),
    );
    run(
        &registry,
        &mut engine,
        "network.create",
        json!({"name": "shared-nat", "mode": "private"}),
    );
    let made = run(&registry, &mut engine, "network.make-defaults", json!({}));
    let made = made["made"].as_array().unwrap();
    assert_eq!(made.len(), 1, "only the NAT kind was missing: {made:?}");
    assert_eq!(made[0]["name"], "shared-nat-2");
    assert_eq!(made[0]["mode"], "nat");
    assert!(
        made[0]["subnet"].is_string() && made[0]["dhcp"] == true,
        "{made:?}"
    );
    assert_eq!(state(&registry, &mut engine), "ok");

    // Again: nothing more.
    let again = run(&registry, &mut engine, "network.make-defaults", json!({}));
    assert!(again["made"].as_array().unwrap().is_empty());
    assert!(again["note"].as_str().unwrap().contains("already"));
    let listed = run(&registry, &mut engine, "network.list", json!({}));
    assert_eq!(listed["networks"].as_array().unwrap().len(), 3);

    // On a computer with none, both, each with a subnet of its own.
    let fresh = TempDir::new().unwrap();
    let mut other = self::engine(&fresh);
    let made = run(&registry, &mut other, "network.make-defaults", json!({}));
    let made = made["made"].as_array().unwrap();
    let names: Vec<&str> = made.iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["host-only", "shared-nat"]);
    assert_ne!(made[0]["subnet"], made[1]["subnet"]);
}
