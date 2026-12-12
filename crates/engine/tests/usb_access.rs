//! USB devices through the system helper: allowing one, opening it, and QEMU taking
//! the open device. The helper runs in this process with a fake sysfs and a plain file
//! for the device node, since opening a real one needs root.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::io::{Read, Seek, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::Host;
use engine::usb_access::{self, UsbError};
use netd::system::{Devices, Program, Runner, TapDevice, UsbNode};
use netd::{Action, Authority, Peer, Service};
use serde_json::{Value, json};
use tempfile::TempDir;

struct AllowAll;

impl Authority for AllowAll {
    fn allows(&self, _: &Peer, _: Action) -> Result<bool, String> {
        Ok(true)
    }
}

/// Runs nothing: USB needs no programs.
struct Nothing;

impl Runner for Nothing {
    fn run(&self, program: Program, _: &[String]) -> Result<String, String> {
        Err(format!("{} wasn't expected", program.name()))
    }

    fn run_input(&self, program: Program, args: &[String], _: &str) -> Result<String, String> {
        self.run(program, args)
    }
}

/// A plain file, opened read-write, for any USB device.
struct FileNode(PathBuf);

impl Devices for FileNode {
    fn open(&self, _: &TapDevice) -> std::io::Result<OwnedFd> {
        Err(std::io::Error::other("no macvtaps here"))
    }

    fn open_usb(&self, _: &UsbNode) -> std::io::Result<OwnedFd> {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.0)
            .map(OwnedFd::from)
    }
}

struct Lab {
    dir: TempDir,
    host: Host,
    stop: Arc<AtomicBool>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// A helper serving on a socket in a temp folder, over a fake sysfs with a USB stick at
/// port 2-1, and a host whose paths are all in that folder.
fn lab() -> Lab {
    let dir = TempDir::new().unwrap();
    let sysfs = dir.path().join("sys");
    let stick = sysfs.join("bus/usb/devices/2-1");
    fs::create_dir_all(&stick).unwrap();
    for (file, value) in [
        ("busnum", "2"),
        ("devnum", "5"),
        ("idVendor", "0781"),
        ("idProduct", "5583"),
        ("bDeviceClass", "00"),
        ("speed", "5000"),
        ("product", "Ultra Fit"),
        ("serial", "4C530001"),
        ("dev", "189:132"),
    ] {
        fs::write(stick.join(file), format!("{value}\n")).unwrap();
    }
    fs::write(dir.path().join("node"), b"").unwrap();
    let socket = dir.path().join("netd.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let service = Arc::new(
        Service::new(Box::new(Nothing), Box::new(AllowAll), &sysfs)
            .with_state(dir.path().join("netd").join("bridges.json"))
            .with_devices(Box::new(FileNode(dir.path().join("node")))),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = Arc::clone(&stop);
    std::thread::spawn(move || {
        netd::server::serve(&listener, &service, Path::new("/proc"), &stopping);
    });
    let mut host = Host::empty(dir.path().join("run"));
    host.library = dir.path().join("library.json");
    host.sysfs = sysfs;
    host.netd_socket = socket;
    Lab { dir, host, stop }
}

fn run(engine: &mut Engine, id: &str, arguments: Value) -> Result<Value, CommandError> {
    Registry::default().run(engine, id, arguments.as_object().unwrap())
}

#[test]
fn an_allowed_device_is_opened_by_the_helper_and_handed_over() {
    let lab = lab();
    let socket = lab.host.netd_socket.clone();
    let mut engine = Engine::new(lab.host.clone());

    let listed = run(&mut engine, "host.usb", json!({})).unwrap();
    assert_eq!(listed["devices"][0]["allowed"], false, "{listed}");
    assert_eq!(listed["allowed"], json!([]));
    match usb_access::open(&socket, "2-1") {
        Err(UsbError::Refused(message)) => assert!(message.contains("usb.allow"), "{message}"),
        other => panic!("{other:?}"),
    }

    let allowed = run(
        &mut engine,
        "host.usb-allow",
        json!({"vendor": "0781", "product": "5583", "serial": "4C530001"}),
    )
    .unwrap();
    assert_eq!(
        allowed["allowed"],
        json!([{"vendor": "0781", "product": "5583", "serial": "4C530001"}])
    );
    let listed = run(&mut engine, "host.usb", json!({})).unwrap();
    assert_eq!(listed["devices"][0]["allowed"], true, "{listed}");

    let opened = usb_access::open(&socket, "2-1").unwrap();
    assert_eq!(
        (
            opened.bus,
            opened.address,
            opened.vendor.as_str(),
            opened.product.as_str()
        ),
        (2, 5, "0781", "5583")
    );
    // The device that came is the node the helper opened, read-write.
    let mut file = fs::File::from(opened.device);
    file.write_all(b"hello").unwrap();
    file.rewind().unwrap();
    let mut back = String::new();
    file.read_to_string(&mut back).unwrap();
    assert_eq!(back, "hello");
    assert_eq!(
        fs::read_to_string(lab.dir.path().join("node")).unwrap(),
        "hello"
    );

    // Bad ids are refused before the helper is asked.
    for bad in [
        json!({"vendor": "07z1", "product": "5583"}),
        json!({"vendor": "0781", "product": "5583", "serial": "two words"}),
    ] {
        assert!(
            matches!(
                run(&mut engine, "host.usb-allow", bad.clone()),
                Err(CommandError::BadArguments(_))
            ),
            "{bad}"
        );
    }

    let forgotten = run(
        &mut engine,
        "host.usb-forget",
        json!({"vendor": "0781", "product": "5583", "serial": "4C530001"}),
    )
    .unwrap();
    assert_eq!(forgotten["allowed"], json!([]));
    assert!(usb_access::open(&socket, "2-1").is_err());
}

#[test]
fn without_the_helper_the_list_still_comes_and_allowing_says_why() {
    let lab = lab();
    let mut host = lab.host.clone();
    host.netd_socket = lab.dir.path().join("nobody.sock");
    let mut engine = Engine::new(host);
    let listed = run(&mut engine, "host.usb", json!({})).unwrap();
    assert_eq!(listed["devices"].as_array().unwrap().len(), 1);
    assert_eq!(listed["devices"][0]["allowed"], Value::Null);
    assert!(
        listed["allowed_unknown"]
            .as_str()
            .unwrap()
            .contains("host.setup"),
        "{listed}"
    );
    let refused = run(
        &mut engine,
        "host.usb-allow",
        json!({"vendor": "0781", "product": "5583"}),
    )
    .unwrap_err();
    assert!(refused.to_string().contains("isn't running"), "{refused}");
}

/// QEMU takes the open device through `add-fd`, into a file set that `usb-host` opens
/// as `/dev/fdset/<n>` (M6.7).
#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn qemu_takes_the_opened_device_into_a_file_set() {
    let lab = lab();
    let socket = lab.host.netd_socket.clone();
    let mut host = Host::detect();
    host.runtime_root = lab.dir.path().join("run");
    host.library = lab.dir.path().join("library.json");
    host.networks = lab.dir.path().join("networks.json");
    host.netd_socket = socket.clone();
    let mut value: Value =
        serde_json::from_str(include_str!("../../spec/tests/data/v1-windows-11.json")).unwrap();
    value["memory_mib"] = json!(256);
    value["cpu"] = json!({"count": 1, "model": "max"});
    value["cdroms"] = json!([]);
    value["nics"] = json!([]);
    value["firmware"] = json!({"type": "bios"});
    value["tpm"] = json!(false);
    value["guest"] = json!({"family": "linux"});
    let spec = spec::VmSpec::from_json(&value.to_string()).unwrap();
    let bundle = bundle::Bundle::create(&lab.dir.path().join("USB lab.vmcraft"), spec).unwrap();
    let disk = bundle.path_of(&bundle.spec().disks[0].file);
    engine::disk::create_disk(host.qemu_img.as_deref().expect("qemu-img"), &disk, 64 << 20)
        .unwrap();
    let mut vm = engine::launcher::start(&bundle, &host).unwrap();

    netd::Client::connect(&socket)
        .unwrap()
        .call(&netd::Request::UsbAllow(netd::UsbId {
            vendor: "0781".into(),
            product: "5583".into(),
            serial: None,
        }))
        .unwrap();
    let opened = usb_access::open(&socket, "2-1").unwrap();
    let set = vm.add_fd(opened.device.as_fd(), "usb 2-1").unwrap();
    drop(opened);
    assert_eq!(usb_access::fdset_path(set), format!("/dev/fdset/{set}"));
    let sets = vm.qmp().execute_raw("query-fdsets", json!({})).unwrap();
    let ours = sets
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["fdset-id"] == json!(set))
        .unwrap_or_else(|| panic!("{sets}"));
    assert_eq!(ours["fds"][0]["opaque"], "usb 2-1", "{sets}");
    vm.power_off().unwrap();
}
