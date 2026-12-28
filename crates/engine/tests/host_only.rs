//! Host-only and shared NAT networks for real: the network helper (in this process)
//! makes the bridge and taps with the real `ip` (and for NAT, the real `nft` and
//! `sysctl`), QEMU joins through its tap, and the VM's boot ROM gets its address from
//! vmcraft's DHCP server on the bridge. All inside a throwaway user, mount and network
//! namespace, never on the host's own network.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::Ipv4Addr;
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
use net::{Mode, Network, Networks, Subnet, interfaces};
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

/// Runs `test` of this binary again inside new user, mount and network namespaces,
/// with a sysfs showing the new namespace's interfaces.
fn in_namespace(test: &str) {
    let status = Command::new("unshare")
        .args(["--user", "--map-root-user", "--net", "--mount", "--"])
        .args(["sh", "-c", "mount -t sysfs none /sys && exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            test,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(IN_NAMESPACE, "1")
        .status()
        .unwrap();
    assert!(status.success(), "the test failed inside the namespace");
}

#[test]
#[ignore = "needs QEMU, iPXE, unshare and ip; works in its own namespace"]
fn a_vm_on_a_host_only_network_gets_an_address_on_the_bridge() {
    if std::env::var_os(IN_NAMESPACE).is_none() {
        return in_namespace("a_vm_on_a_host_only_network_gets_an_address_on_the_bridge");
    }
    let dir = TempDir::new().unwrap();
    vm_on_bridge(&dir, Mode::HostOnly, 43);
}

#[test]
#[ignore = "needs QEMU, iPXE, unshare, ip and nft; works in its own namespace"]
fn a_vm_on_a_nat_network_gets_an_address_and_the_subnet_is_masqueraded() {
    if std::env::var_os(IN_NAMESPACE).is_none() {
        return in_namespace("a_vm_on_a_nat_network_gets_an_address_and_the_subnet_is_masqueraded");
    }
    let dir = TempDir::new().unwrap();
    let engine = vm_on_bridge(&dir, Mode::Nat, 44);
    let table = SystemRunner
        .run(
            Program::Nft,
            &[
                "list".into(),
                "table".into(),
                "inet".into(),
                "vmcraft".into(),
            ],
        )
        .unwrap();
    let bridge = interfaces::bridge("lab");
    assert!(
        table.contains(&format!(
            "ip saddr 10.44.0.0/24 oifname != \"{bridge}\" masquerade"
        )),
        "{table}"
    );
    assert_eq!(
        std::fs::read_to_string("/proc/sys/net/ipv4/ip_forward")
            .unwrap()
            .trim(),
        "1"
    );
    // Deleting the network takes its bridge and its NAT away.
    drop(engine);
    let mut engine = Engine::new(host_in(&dir));
    let deleted = engine::commands::Registry::default()
        .run(
            &mut engine,
            "network.delete",
            json!({"name": "lab"}).as_object().unwrap(),
        )
        .unwrap();
    assert!(deleted.get("warning").is_none(), "{deleted}");
    let tables = SystemRunner
        .run(Program::Nft, &["list".into(), "tables".into()])
        .unwrap();
    assert!(!tables.contains("vmcraft"), "{tables}");
}

fn host_in(dir: &TempDir) -> Host {
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    host
}

/// Starts a VM on a new network "lab" of `mode`, on 10.`octet`.0.0/24, and waits for
/// its boot ROM's address. Returns the engine, still serving DHCP.
fn vm_on_bridge(dir: &TempDir, mode: Mode, octet: u8) -> Engine {
    // The network helper, as its service would run it, minus polkit.
    let socket = dir.path().join("netd.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let service = Arc::new(Service::new(
        Box::new(SystemRunner),
        Box::new(AllowAll),
        "/sys",
    ));
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    std::thread::spawn(move || netd::server::serve(&listener, &service, Path::new("/proc"), &flag));

    let host = host_in(dir);
    assert_eq!(host.netd_socket, socket);
    Networks::update(&host.networks, |networks| {
        networks.add(Network {
            name: "lab".into(),
            mode,
            subnet: Some(Subnet::new(Ipv4Addr::new(10, octet, 0, 0), 24)?),
            dhcp: true,
            host_adapter: None,
        })
    })
    .unwrap();

    // A BIOS VM with an empty disk: its network boot ROM asks for an address.
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    value["memory_mib"] = json!(512);
    value["cpu"] = json!({"count": 1, "model": "max"});
    value["cdroms"] = json!([]);
    value["firmware"] = json!({"type": "bios"});
    value["tpm"] = json!(false);
    value["guest"] = json!({"family": "linux"});
    value["nics"][0]["model"] = json!("virtio-net");
    let attachment = if mode == Mode::Nat {
        "nat-network"
    } else {
        "host-only"
    };
    value["nics"][0]["network"] = json!({"mode": attachment, "network": "lab"});
    let spec = VmSpec::from_json(&value.to_string()).unwrap();
    let bundle = Bundle::create(&dir.path().join("Node.vmcraft"), spec).unwrap();
    let disk = bundle.path_of(&bundle.spec().disks[0].file);
    create_disk(host.qemu_img.as_deref().unwrap(), &disk, 64 << 20).unwrap();

    let mut engine = Engine::new(host);
    engine.prepare_networks(bundle.spec()).unwrap();
    let bridge = interfaces::bridge("lab");
    let addresses = SystemRunner
        .run(
            Program::Ip,
            &[
                "-j".into(),
                "addr".into(),
                "show".into(),
                "dev".into(),
                bridge,
            ],
        )
        .unwrap();
    let addresses: Value = serde_json::from_str(&addresses).unwrap();
    assert_eq!(
        addresses[0]["addr_info"][0]["local"],
        format!("10.{octet}.0.1"),
        "the host's address"
    );
    assert_eq!(engine.bridges().serving(), ["lab"]);

    let vm = launcher::start(&bundle, &engine.host).unwrap();
    // Where this user can open /dev/vhost-net, the kernel moves the tap's packets.
    let cmdline = std::fs::read(format!("/proc/{}/cmdline", vm.pid())).unwrap();
    let vhost = String::from_utf8_lossy(&cmdline).contains("vhost=on");
    assert_eq!(vhost, engine.host.vhost_net, "vhost-net as the host allows");
    let mac = bundle.spec().nics[0].mac.to_string();
    let start = Instant::now();
    let lease = loop {
        let leases = engine.bridges().leases("lab").unwrap();
        if let Some(lease) = leases.into_iter().find(|l| l.mac == mac && l.bound) {
            break lease;
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "no address acknowledged"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(
        lease.ip,
        Ipv4Addr::new(10, octet, 0, 2),
        "the host's .1 is never given"
    );
    // vm.addresses finds it: the VM runs (here, outside the engine, so as if another
    // vmcraft process ran it) and its lease is bound.
    let bundle_path = bundle.root().to_string_lossy().into_owned();
    let addresses = engine::commands::Registry::default()
        .run(
            &mut engine,
            "vm.addresses",
            json!({"bundle": bundle_path}).as_object().unwrap(),
        )
        .unwrap();
    assert_eq!(addresses["running"], true, "{addresses}");
    let adapter = &addresses["adapters"][0];
    assert_eq!(adapter["state"], "ok", "{addresses}");
    assert_eq!(
        adapter["addresses"][0],
        json!({"address": format!("10.{octet}.0.2"), "prefix": 24, "family": "ipv4", "source": "dhcp"})
    );
    vm.power_off().unwrap();

    // Starting again makes the adapter's tap afresh and keeps the address.
    engine.prepare_networks(bundle.spec()).unwrap();
    let vm = launcher::start(&bundle, &engine.host).unwrap();
    vm.power_off().unwrap();
    // The helper keeps serving: the namespace goes when the test ends.
    drop(stop);
    engine
}

#[test]
fn without_the_helper_a_host_only_start_says_how_to_get_it() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    Networks::update(&host.networks, |networks| {
        networks.add(Network {
            name: "lab".into(),
            mode: Mode::HostOnly,
            subnet: Some(Subnet::new(Ipv4Addr::new(10, 43, 0, 0), 24)?),
            dhcp: true,
            host_adapter: None,
        })
    })
    .unwrap();
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    value["nics"][0]["network"] = json!({"mode": "host-only", "network": "lab"});
    let mut spec = VmSpec::from_json(&value.to_string()).unwrap();
    let mut engine = Engine::new(host);
    let error = engine.prepare_networks(&spec).unwrap_err().to_string();
    assert!(error.contains("host.setup"), "{error}");

    // A spec naming a network of another mode is explained before the helper is asked.
    spec.nics[0].network = spec::NetworkAttachment::HostOnly {
        network: "ghost".into(),
    };
    let error = engine.prepare_networks(&spec).unwrap_err().to_string();
    assert!(error.contains("doesn't exist"), "{error}");
}

/// The network helper as its service runs it, minus polkit, on `dir`'s socket.
fn serve_helper(dir: &TempDir) {
    let listener = UnixListener::bind(dir.path().join("netd.sock")).unwrap();
    let service = Arc::new(Service::new(
        Box::new(SystemRunner),
        Box::new(AllowAll),
        "/sys",
    ));
    std::thread::spawn(move || {
        netd::server::serve(
            &listener,
            &service,
            Path::new("/proc"),
            &AtomicBool::new(false),
        );
    });
}

fn command(program: &str, args: &[&str]) {
    let output = Command::new(program).args(args).output().unwrap();
    assert!(output.status.success(), "{program} {args:?}: {output:?}");
}

/// The setup's shared network becomes the one new VMs join; a firewall that drops its
/// traffic sends new VMs back to their own NAT; and a forward, TCP and UDP, reaches a
/// guest on it. A second network namespace stands for the guest.
#[test]
#[ignore = "needs unshare, nsenter, ip and nft; works in its own namespace"]
fn new_vms_join_the_shared_network_and_forwards_reach_them() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream, UdpSocket};

    if std::env::var_os(IN_NAMESPACE).is_none() {
        return in_namespace("new_vms_join_the_shared_network_and_forwards_reach_them");
    }
    let dir = TempDir::new().unwrap();
    command("ip", &["link", "set", "lo", "up"]);
    // DNS servers a VM can reach, whatever the test's computer uses.
    let resolv = dir.path().join("resolv.conf");
    std::fs::write(&resolv, "nameserver 192.0.2.53\n").unwrap();
    command(
        "mount",
        &["--bind", resolv.to_str().unwrap(), "/etc/resolv.conf"],
    );
    serve_helper(&dir);
    let mut host = host_in(&dir);
    host.settings = dir.path().join("settings.json");
    host.vm_folder = dir.path().join("vms");
    let network = engine::default_network::plan(&host).unwrap();
    assert!(engine::default_network::ready(&host).is_err(), "not set up");
    let subnet = network.subnet.unwrap();
    let bridge = interfaces::bridge(&network.name);
    let address = format!("{}/{}", subnet.host(), subnet.prefix());
    // Twice, as a setup run again does.
    for _ in 0..2 {
        netd::install::share(&host.netd_socket, &bridge, &address).unwrap();
    }
    engine::default_network::adopt(&host, &network).unwrap();
    assert_eq!(
        engine::default_network::ready(&host),
        Ok(network.name.clone())
    );

    let mut engine = Engine::new(host);
    let registry = engine::commands::Registry::default();
    let folder = dir.path().join("vms").to_string_lossy().into_owned();
    let mut run = |id: &str, arguments: Value| {
        registry
            .run(&mut engine, id, arguments.as_object().unwrap())
            .unwrap()
    };
    let made = run(
        "vm.create",
        json!({"name": "Fast", "folder": folder, "disk-gib": 0}),
    );
    assert!(made.get("network_note").is_none(), "{made}");
    let bundle = made["bundle"].clone();
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = tcp.local_addr().unwrap().port();
    drop(tcp);
    for protocol in ["tcp", "udp"] {
        run(
            "vm.forward-add",
            json!({"bundle": bundle, "host-port": port, "guest-port": 7, "protocol": protocol}),
        );
    }

    // An isolated VM keeps its own NAT, unless a network is given.
    let mut isolated = |name: &str, network: Option<&str>| {
        let mut arguments = json!({
            "name": name, "folder": folder, "disk-gib": 0,
            "isolation": "isolated", "partial": true, "cpus": 1, "memory-mib": 512,
        });
        if let Some(network) = network {
            arguments["network"] = json!(network);
        }
        let made = run("vm.create", arguments);
        let bundle = Bundle::open(Path::new(made["bundle"].as_str().unwrap())).unwrap();
        let joined = bundle.spec().nics[0].network.network().map(str::to_owned);
        (joined, made)
    };
    let (joined, made) = isolated("Apart", None);
    assert_eq!(joined, None);
    let note = made["network_note"].as_str().unwrap();
    assert!(note.contains("It is isolated"), "{note}");
    let (joined, made) = isolated("Chosen", Some(&network.name));
    assert_eq!(joined.as_deref(), Some(network.name.as_str()));
    assert!(made.get("network_note").is_none(), "{made}");

    // Another firewall drops forwarded traffic: the next VM gets its own NAT.
    command("nft", &["add", "table", "ip", "filter"]);
    let drops = "{ type filter hook forward priority 0; policy drop; }";
    command("nft", &["add", "chain", "ip", "filter", "FORWARD", drops]);
    let slow = run(
        "vm.create",
        json!({"name": "Blocked", "folder": folder, "disk-gib": 0}),
    );
    let note = slow["network_note"].as_str().unwrap();
    assert!(note.contains("ip filter FORWARD"), "{note}");
    command("nft", &["delete", "table", "ip", "filter"]);

    // The "guest": a namespace joined to the bridge, with the VM's MAC and a lease.
    let spec = Bundle::open(Path::new(bundle.as_str().unwrap()))
        .unwrap()
        .spec()
        .clone();
    assert_eq!(spec.nics[0].network.network(), Some(network.name.as_str()));
    let mac = spec.nics[0].mac.to_string();
    let guest_ip = Ipv4Addr::from(u32::from(subnet.host()) + 1);
    let mut guest = Command::new("unshare")
        .args(["--net", "sleep", "120"])
        .spawn()
        .unwrap();
    let pid = guest.id().to_string();
    std::thread::sleep(Duration::from_millis(500));
    command(
        "ip",
        &["link", "add", "vh", "type", "veth", "peer", "name", "vg"],
    );
    command("ip", &["link", "set", "vg", "address", &mac]);
    command("ip", &["link", "set", "vg", "netns", &pid]);
    command("ip", &["link", "set", "vh", "master", &bridge, "up"]);
    let inside = |args: &[&str]| {
        let mut all = vec!["-t", pid.as_str(), "--net"];
        all.extend(args);
        command("nsenter", &all);
    };
    let guest_address = format!("{guest_ip}/24");
    inside(&["ip", "addr", "add", &guest_address, "dev", "vg"]);
    inside(&["ip", "link", "set", "vg", "up"]);
    switch::save_leases(
        &engine.host.leases_path(&network.name),
        &[dhcp::LeaseRecord {
            mac,
            ip: guest_ip,
            expires: u64::MAX,
            bound: true,
        }],
    )
    .unwrap();
    let (ready, started) = std::sync::mpsc::channel();
    let ns = std::fs::File::open(format!("/proc/{pid}/ns/net")).unwrap();
    std::thread::spawn(move || {
        nix::sched::setns(&ns, nix::sched::CloneFlags::CLONE_NEWNET).unwrap();
        let tcp = TcpListener::bind((guest_ip, 7)).unwrap();
        let udp = UdpSocket::bind((guest_ip, 7)).unwrap();
        ready.send(()).unwrap();
        std::thread::spawn(move || {
            let mut buffer = [0; 2048];
            while let Ok((length, from)) = udp.recv_from(&mut buffer) {
                udp.send_to(&buffer[..length], from).unwrap();
            }
        });
        for stream in tcp.incoming() {
            let mut stream = stream.unwrap();
            let mut text = Vec::new();
            stream.read_to_end(&mut text).unwrap();
            stream.write_all(&text).unwrap();
        }
    });
    started.recv().unwrap();

    let forwards = engine::bridges::forward_ports(&engine.host, &spec).unwrap();
    let sent = vec![b'x'; 64 << 20];
    let start = Instant::now();
    let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut writer = client.try_clone().unwrap();
    let copy = sent.clone();
    let writing = std::thread::spawn(move || {
        writer.write_all(&copy).unwrap();
        writer.shutdown(std::net::Shutdown::Write).unwrap();
    });
    let mut back = Vec::new();
    client.read_to_end(&mut back).unwrap();
    writing.join().unwrap();
    assert!(back == sent, "{} bytes came back", back.len());
    eprintln!("64 MiB each way through a forward in {:?}", start.elapsed());
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    udp.send_to(b"ping", ("127.0.0.1", port)).unwrap();
    let mut answer = [0; 16];
    let (length, _) = udp.recv_from(&mut answer).unwrap();
    assert_eq!(&answer[..length], b"ping");

    // The VM stops: open connections end and the port is free again.
    let mut open = TcpStream::connect(("127.0.0.1", port)).unwrap();
    open.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop(forwards);
    assert!(matches!(open.read(&mut answer), Ok(0) | Err(_)));
    drop(open);
    TcpListener::bind(("127.0.0.1", port)).unwrap();
    guest.kill().unwrap();
    guest.wait().unwrap();
}
