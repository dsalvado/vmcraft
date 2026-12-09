//! The console's ways in: a running VM's D-Bus display, reached through a socket vmcraft
//! hands QEMU over QMP, and its VNC server on a socket in the VM's private runtime folder. Needs QEMU with its D-Bus display (`qemu-system-modules-opengl`
//! on Debian and Ubuntu), so the tests are ignored by default; CI's `qemu` job runs them.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::os::unix::net::UnixStream;

use bundle::Bundle;
use engine::host::Host;
use engine::launcher::{self, LaunchError};
use serde_json::{Value, json};
use spec::VmSpec;
use tempfile::TempDir;

const SPEC: &str = include_str!("../../spec/tests/data/v1-windows-11.json");

/// A diskless Linux VM with BIOS: it sits in the firmware, which draws on the display.
fn setup(dir: &TempDir) -> (Bundle, Host) {
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    value["memory_mib"] = json!(256);
    value["cpu"] = json!({"count": 1, "model": "max"});
    value["cdroms"] = json!([]);
    value["disks"] = json!([]);
    value["firmware"] = json!({"type": "bios"});
    value["tpm"] = json!(false);
    value["guest"] = json!({"family": "linux"});
    let spec = VmSpec::from_json(&value.to_string()).unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    let bundle = Bundle::create(&dir.path().join("Display.vmcraft"), spec).unwrap();
    (bundle, host)
}

/// Reads the VM's name and consoles over a display connection, as the console will.
fn vm_on(stream: UnixStream) -> (String, Vec<u32>) {
    let connection = zbus::blocking::connection::Builder::async_io_unix_stream(stream)
        .p2p()
        .build()
        .unwrap();
    let vm = zbus::blocking::Proxy::new(
        &connection,
        "org.qemu",
        "/org/qemu/Display1/VM",
        "org.qemu.Display1.VM",
    )
    .unwrap();
    (
        vm.get_property("Name").unwrap(),
        vm.get_property("ConsoleIDs").unwrap(),
    )
}

#[test]
#[ignore = "needs QEMU with its D-Bus display; run with --ignored"]
fn a_running_vm_serves_its_display_to_whoever_holds_the_socket() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(&dir);
    let mut vm = launcher::start(&bundle, &host).unwrap();
    if !host.dbus_display {
        assert!(matches!(vm.open_display(), Err(LaunchError::NoDisplay)));
        eprintln!("this QEMU has no D-Bus display: only the refusal was checked");
        return;
    }
    let (name, consoles) = vm_on(vm.open_display().unwrap());
    assert_eq!(name, bundle.spec().name);
    assert_eq!(consoles, [0], "one display, one console");
    // Each console gets a connection of its own, and the first may go away.
    let (again, _) = vm_on(vm.open_display().unwrap());
    assert_eq!(again, name);
    // QMP still answers after handing sockets over.
    assert!(vm.status().unwrap().running);
    vm.power_off().unwrap();
}

#[test]
#[ignore = "needs QEMU with its D-Bus display; run with --ignored"]
fn the_engine_hands_out_the_display_of_a_vm_it_runs() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(&dir);
    let has_display = host.dbus_display;
    let mut engine = engine::Engine::new(host);
    let registry = engine::commands::Registry::default();
    let arguments = json!({"bundle": bundle.root()});
    assert!(
        registry
            .run(&mut engine, "vm.console", arguments.as_object().unwrap())
            .is_err(),
        "no console for a stopped VM"
    );
    assert!(matches!(
        engine.open_serial(bundle.root()),
        Err(LaunchError::NotRunning)
    ));
    let not_running = engine.open_display(bundle.root()).unwrap_err();
    assert!(
        matches!(not_running, LaunchError::NotRunning),
        "{not_running}"
    );
    registry
        .run(&mut engine, "vm.power-on", arguments.as_object().unwrap())
        .unwrap();
    if !has_display {
        eprintln!("this QEMU has no D-Bus display: skipped");
        return;
    }
    // The serial port opens, and takes what is written to it.
    {
        use std::io::Write as _;
        let mut serial = engine.open_serial(bundle.root()).unwrap();
        serial.write_all(b"\r").unwrap();
    }
    registry
        .run(
            &mut engine,
            "vm.serial-console",
            arguments.as_object().unwrap(),
        )
        .unwrap();
    // Open Console checks there is a display before the window shows it.
    let console = registry
        .run(&mut engine, "vm.console", arguments.as_object().unwrap())
        .unwrap();
    assert_eq!(console, json!({"display": "dbus"}));
    registry
        .run(
            &mut engine,
            "vm.send-ctrl-alt-del",
            arguments.as_object().unwrap(),
        )
        .unwrap();
    let (name, _) = vm_on(engine.open_display(bundle.root()).unwrap());
    assert_eq!(name, bundle.spec().name);
    registry
        .run(&mut engine, "vm.power-off", arguments.as_object().unwrap())
        .unwrap();
}

/// Reads a VNC connection until the screen has something drawn on it: SeaBIOS's text.
/// Gives the client, which still holds the connection's state.
fn vnc_screen(stream: &UnixStream) -> rfb::Client {
    use std::io::{Read as _, Write as _};
    let mut stream = stream;
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    let mut client = rfb::Client::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut buffer = vec![0; 1 << 16];
    while std::time::Instant::now() < deadline {
        stream.write_all(&client.take_output()).unwrap();
        match stream.read(&mut buffer) {
            Ok(0) => panic!("QEMU closed the VNC connection"),
            Ok(n) => client.feed(&buffer[..n]).unwrap(),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("{e}"),
        }
        let drawn = client
            .framebuffer()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|[r, g, b, _]| [*r, *g, *b] != [0, 0, 0]);
        if client.ready() && drawn && client.extended_keys() {
            return client;
        }
    }
    panic!("nothing drawn on the VNC screen in 30 s: {client:?}");
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn without_a_dbus_display_the_console_uses_vnc_shared_by_every_viewer() {
    let dir = TempDir::new().unwrap();
    let (bundle, mut host) = setup(&dir);
    host.dbus_display = false;
    let mut engine = engine::Engine::new(host);
    let registry = engine::commands::Registry::default();
    let arguments = json!({"bundle": bundle.root()});
    assert!(matches!(
        engine.open_vnc(bundle.root()),
        Err(LaunchError::NotRunning)
    ));
    registry
        .run(&mut engine, "vm.power-on", arguments.as_object().unwrap())
        .unwrap();
    let console = registry
        .run(&mut engine, "vm.console", arguments.as_object().unwrap())
        .unwrap();
    assert_eq!(console, json!({"display": "vnc"}));

    // The socket is in the private runtime folder, and nowhere else.
    let socket = dir
        .path()
        .join("run")
        .join(bundle.spec().id.to_string())
        .join(launcher::VNC_SOCKET);
    assert!(socket.exists());
    let first = engine.open_vnc(bundle.root()).unwrap();
    let client = vnc_screen(&first);
    let (width, height) = client.size();
    assert!(width >= 640 && height >= 400, "{width} × {height}");
    // A second viewer shares the screen; the first stays connected.
    let second = engine.open_vnc(bundle.root()).unwrap();
    vnc_screen(&second);
    {
        use std::io::Write as _;
        let mut first = &first;
        let mut client = client;
        assert!(client.key(0x1c, true) && client.key(0x1c, false));
        assert!(client.pointer(0, 10, 10));
        first.write_all(&client.take_output()).unwrap();
    }
    registry
        .run(&mut engine, "vm.power-off", arguments.as_object().unwrap())
        .unwrap();
    assert!(!socket.exists(), "the runtime folder goes with the VM");
}

#[test]
#[ignore = "needs QEMU with its D-Bus display; run with --ignored"]
fn several_displays_are_consoles_of_their_own() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(&dir);
    if !host.dbus_display {
        eprintln!("this QEMU has no D-Bus display: skipped");
        return;
    }
    let mut spec = bundle.spec().clone();
    spec.displays = 3;
    let mut bundle = bundle;
    bundle.save_spec(spec).unwrap();
    // QEMU takes the heads and their bound tablets (it refuses a bad `display`).
    let mut vm = launcher::start(&bundle, &host).unwrap();
    let (_, consoles) = vm_on(vm.open_display().unwrap());
    assert_eq!(consoles, [0, 1, 2], "one console per head");
    let tablet = vm
        .qmp()
        .execute_raw(
            "qom-get",
            json!({"path": "/machine/peripheral/usb_tablet_2", "property": "head"}),
        )
        .unwrap();
    assert_eq!(tablet, 2);
    vm.power_off().unwrap();
}
