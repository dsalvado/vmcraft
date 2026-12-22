//! A bridged network for real: the network helper (in this process) makes a macvtap
//! on a host adapter and opens its device, QEMU inherits it, and the VM's boot ROM's
//! frames come out on the network. A macvtap's device belongs to the real root, so the
//! end-to-end test runs only as root (CI runs it with sudo), and always inside a
//! network namespace of its own, on a veth pair: never on the host's own network.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use bundle::Bundle;
use engine::Engine;
use engine::disk::create_disk;
use engine::host::Host;
use engine::launcher;
use net::{Mode, Network, Networks};
use netd::system::{Program, Runner, SystemRunner};
use netd::{Action, Authority, Peer, Service};
use serde_json::{Value, json};
use spec::VmSpec;
use tempfile::TempDir;

const SPEC: &str = include_str!("../../spec/tests/data/v1-windows-11.json");
const IN_NAMESPACE: &str = "ENGINE_TEST_IN_NAMESPACE";

struct AllowAll;

impl Authority for AllowAll {
    fn allows(&self, _: &Peer, _: Action) -> Result<bool, String> {
        Ok(true)
    }
}

fn ip(args: &[&str]) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    SystemRunner.run(Program::Ip, &args).unwrap();
}

fn received(adapter: &str) -> u64 {
    std::fs::read_to_string(format!("/sys/class/net/{adapter}/statistics/rx_packets"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn bridged_spec(network: &str) -> VmSpec {
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    value["memory_mib"] = json!(512);
    value["cpu"] = json!({"count": 1, "model": "max"});
    value["cdroms"] = json!([]);
    value["firmware"] = json!({"type": "bios"});
    value["tpm"] = json!(false);
    value["guest"] = json!({"family": "linux"});
    value["nics"][0]["model"] = json!("virtio-net");
    let mut spec = VmSpec::from_json(&value.to_string()).unwrap();
    // Set after reading: upgrading this version 1 spec names every bridged network
    // "bridged".
    spec.nics[0].network = spec::NetworkAttachment::Bridged {
        network: network.into(),
    };
    spec
}

fn office(adapter: &str) -> Network {
    Network {
        name: "office".into(),
        mode: Mode::Bridged,
        subnet: None,
        dhcp: false,
        host_adapter: Some(adapter.into()),
    }
}

#[test]
#[ignore = "needs root, QEMU, iPXE and ip; works in its own network namespace"]
fn a_bridged_vm_reaches_the_network_through_its_macvtap() {
    if !nix::unistd::getuid().is_root() {
        eprintln!(
            "skipped: a macvtap's device can only be opened as root (CI runs this with sudo)"
        );
        return;
    }
    if std::env::var_os(IN_NAMESPACE).is_none() {
        // Root makes the namespace directly: no user namespace, so the device is ours.
        let status = Command::new("unshare")
            .args(["--net", "--mount", "--"])
            .args(["sh", "-c", "mount -t sysfs none /sys && exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_bridged_vm_reaches_the_network_through_its_macvtap",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(IN_NAMESPACE, "1")
            .status()
            .unwrap();
        assert!(status.success(), "the test failed inside the namespace");
        return;
    }
    // No IPv6 in the namespace: interfaces coming up send their own neighbour and
    // multicast messages, which would be counted as the VM's frames (until 22 Dec 2026
    // they were, and the test passed with the adapter joined to nothing).
    for conf in ["all", "default"] {
        std::fs::write(format!("/proc/sys/net/ipv6/conf/{conf}/disable_ipv6"), "1").unwrap();
    }
    // The "network": a veth pair, the VM on one end, the other end watched.
    ip(&["link", "add", "up0", "type", "veth", "peer", "name", "far0"]);
    ip(&["link", "set", "dev", "up0", "up"]);
    ip(&["link", "set", "dev", "far0", "up"]);

    let dir = TempDir::new().unwrap();
    let socket = dir.path().join("netd.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let service = Arc::new(
        Service::new(Box::new(SystemRunner), Box::new(AllowAll), "/sys")
            .with_state(dir.path().join("netd").join("bridges.json")),
    );
    let stop = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || netd::server::serve(&listener, &service, Path::new("/proc"), &stop));

    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = socket;
    Networks::update(&host.networks, |networks| networks.add(office("up0"))).unwrap();

    let bundle = Bundle::create(&dir.path().join("Desk.vmcraft"), bridged_spec("office")).unwrap();
    let disk = bundle.path_of(&bundle.spec().disks[0].file);
    create_disk(host.qemu_img.as_deref().unwrap(), &disk, 64 << 20).unwrap();

    let mut engine = Engine::new(host);
    let before = received("far0");
    let prepared = engine.prepare_networks(bundle.spec()).unwrap();
    assert_eq!(prepared.devices.fds.len(), 1);
    let vm = launcher::start_with(&bundle, &engine.host, prepared.devices).unwrap();
    let macvtap = net::interfaces::adapter_macvtap(&bundle.spec().id, "net0");
    let address = std::fs::read_to_string(format!("/sys/class/net/{macvtap}/address")).unwrap();
    assert_eq!(address.trim(), bundle.spec().nics[0].mac.to_string());

    // iPXE asks for an address: its broadcasts arrive at the far end.
    let start = Instant::now();
    while received("far0") < before + 2 {
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "nothing came out of the macvtap"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    vm.power_off().unwrap();

    // Starting again makes the macvtap afresh.
    let prepared = engine.prepare_networks(bundle.spec()).unwrap();
    let vm = launcher::start_with(&bundle, &engine.host, prepared.devices).unwrap();
    vm.power_off().unwrap();
}

#[test]
fn bridged_networks_are_checked_before_the_helper_is_asked() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    // Loopback is no Ethernet adapter.
    Networks::update(&host.networks, |networks| networks.add(office("lo"))).unwrap();
    let mut engine = Engine::new(host);
    let error = engine
        .prepare_networks(&bridged_spec("office"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("isn't an Ethernet adapter"), "{error}");
    let error = engine
        .prepare_networks(&bridged_spec("elsewhere"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("doesn't exist"), "{error}");
}

#[test]
fn bridged_adapters_need_the_network_helper() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    // An Ethernet adapter this host has, if any; the check passes, then the helper
    // isn't there.
    let Some(adapter) = std::fs::read_dir("/sys/class/net")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .find(|name| {
            netd::system::Interfaces::new("/sys")
                .uplink_problem(name)
                .is_none()
        })
    else {
        return;
    };
    Networks::update(&host.networks, |networks| networks.add(office(&adapter))).unwrap();
    let mut engine = Engine::new(host);
    let error = engine
        .prepare_networks(&bridged_spec("office"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("host.setup"), "{error}");
}
