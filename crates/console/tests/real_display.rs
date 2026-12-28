//! The console on a real VM: SeaBIOS draws on its screen, and the console must see it.
//! Needs QEMU with its D-Bus display, so it is ignored by default; CI's `qemu` job runs
//! it.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::{Duration, Instant};

use bundle::Bundle;
use console::Console;
use engine::host::Host;
use engine::launcher;
use serde_json::{Value, json};
use spec::VmSpec;
use tempfile::TempDir;

const SPEC: &str = include_str!("../../spec/tests/data/v1-windows-11.json");

#[test]
#[ignore = "needs QEMU with its D-Bus display; run with --ignored"]
fn the_firmware_shows_on_the_console() {
    let dir = TempDir::new().unwrap();
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    value["memory_mib"] = json!(256);
    value["cpu"] = json!({"count": 1, "model": "max"});
    value["cdroms"] = json!([]);
    value["disks"] = json!([]);
    value["firmware"] = json!({"type": "bios"});
    value["tpm"] = json!(false);
    value["guest"] = json!({"family": "linux"});
    // The clipboard's vdagent port, whatever the machine version.
    value["clipboard"] = json!(true);
    let spec = VmSpec::from_json(&value.to_string()).unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    if !host.dbus_display {
        eprintln!("this QEMU has no D-Bus display: skipped");
        return;
    }
    let bundle = Bundle::create(&dir.path().join("Console.vmcraft"), spec).unwrap();
    let mut vm = launcher::start(&bundle, &host).unwrap();
    let console = Console::connect(vm.open_display().unwrap(), || {}).unwrap();

    // SeaBIOS's text (and then "No bootable device") is not all black.
    let started = Instant::now();
    let drawn = loop {
        let (size, lit, refused) = console.with_screen(|screen| {
            let lit = screen
                .frame
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|[r, g, b, _]| [*r, *g, *b] != [0, 0, 0]);
            (
                (screen.frame.width, screen.frame.height),
                lit,
                screen.last_refusal.clone(),
            )
        });
        assert_eq!(refused, None, "QEMU's own messages are accepted");
        if size.0 > 0 && lit {
            break size;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "nothing drawn after a minute: {size:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(drawn.0 >= 320 && drawn.1 >= 200, "{drawn:?}");
    console.with_screen(|screen| assert!(screen.surface >= 1 && screen.enabled));

    // QEMU says what pointer the guest has; input of that kind reaches QEMU, which
    // takes it without complaint.
    let started = Instant::now();
    let absolute = loop {
        if let Some(absolute) = console.with_screen(|screen| screen.absolute) {
            break absolute;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "pointer kind unknown"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let motion = if absolute {
        console::Input::Absolute { x: 10, y: 10 }
    } else {
        console::Input::Relative { dx: 3, dy: -2 }
    };
    for input in [
        motion,
        console::Input::Key {
            qnum: 0x1c,
            down: true,
        },
        console::Input::Key {
            qnum: 0x1c,
            down: false,
        },
        console::Input::Button {
            button: console::Button::Left,
            down: true,
        },
        console::Input::Button {
            button: console::Button::Left,
            down: false,
        },
    ] {
        console.send(input);
    }
    std::thread::sleep(Duration::from_millis(500));
    console.with_screen(|screen| {
        assert_eq!(screen.input_errors, 0, "{:?}", screen.last_input_error);
    });
    // virtio-vga follows the window's size (the guest has to act on it; SeaBIOS won't).
    console.resize(console::Room {
        width: 1024,
        height: 768,
        width_mm: 270,
        height_mm: 203,
    });
    let started = Instant::now();
    while console.with_screen(|screen| screen.resizes.is_none()) {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no answer to the room"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    console.with_screen(|screen| assert_eq!(screen.resizes, Some(true)));

    // A key number QEMU has no key for is refused here, not sent.
    console.send(console::Input::Key {
        qnum: 0x1_0000,
        down: true,
    });
    let started = Instant::now();
    while console.with_screen(|screen| screen.input_errors == 0) {
        assert!(started.elapsed() < Duration::from_secs(10), "never refused");
        std::thread::sleep(Duration::from_millis(50));
    }
    // QEMU shares its clipboard, and takes the host's text even with no spice-vdagent
    // in the guest (which then never asks for it).
    console.with_screen(|screen| {
        assert_eq!(
            screen.clipboard,
            Some(true),
            "{:?}",
            screen.last_clipboard_error
        );
    });
    console.offer_clipboard("from the host".into());
    std::thread::sleep(Duration::from_millis(500));
    console.with_screen(|screen| {
        assert_eq!(
            screen.clipboard_errors, 0,
            "{:?}",
            screen.last_clipboard_error
        );
    });
    assert!(!vm.clipboard_agent_connected().unwrap(), "no spice-vdagent");
    drop(console);
    // The console gave its clipboard place back: the next one gets it.
    let again = Console::connect(vm.open_display().unwrap(), || {}).unwrap();
    let started = Instant::now();
    while again.with_screen(|screen| screen.clipboard.is_none()) {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no clipboard answer"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    again.with_screen(|screen| {
        assert_eq!(
            screen.clipboard,
            Some(true),
            "{:?}",
            screen.last_clipboard_error
        );
    });
    drop(again);
    // The VM goes on without its console.
    assert!(vm.status().unwrap().running);
    vm.power_off().unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn without_a_dbus_display_the_firmware_shows_over_vnc() {
    firmware_over_vnc(false);
}

#[test]
#[ignore = "needs QEMU with GL and a GPU; run with --ignored"]
fn with_3d_graphics_the_firmware_shows_over_vnc() {
    if let Err(why) = Host::detect().graphics_3d {
        eprintln!("{why} Skipped");
        return;
    }
    firmware_over_vnc(true);
}

/// A VM's firmware on the console over VNC: QEMU without its D-Bus display, or with the
/// host's GPU drawing.
fn firmware_over_vnc(graphics_3d: bool) {
    let dir = TempDir::new().unwrap();
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    value["memory_mib"] = json!(256);
    value["cpu"] = json!({"count": 1, "model": "max"});
    value["cdroms"] = json!([]);
    value["disks"] = json!([]);
    value["firmware"] = json!({"type": "bios"});
    value["tpm"] = json!(false);
    value["guest"] = json!({"family": "linux"});
    value["graphics_3d"] = json!(graphics_3d);
    let spec = VmSpec::from_json(&value.to_string()).unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.dbus_display = graphics_3d && host.dbus_display;
    let bundle = Bundle::create(&dir.path().join("Vnc.vmcraft"), spec).unwrap();
    let vm = launcher::start(&bundle, &host).unwrap();
    assert!(!vm.has_display(), "the console is told to use VNC");
    let console = Console::connect_vnc(vm.open_vnc().unwrap(), || {}).unwrap();

    let started = Instant::now();
    loop {
        let (size, lit, closed) = console.with_screen(|screen| {
            let lit = screen
                .frame
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|[r, g, b, _]| [*r, *g, *b] != [0, 0, 0]);
            (
                (screen.frame.width, screen.frame.height),
                lit,
                screen.closed.clone(),
            )
        });
        assert_eq!(closed, None);
        if size.0 >= 320 && lit {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "nothing drawn after a minute: {size:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    // Keys by their place, and the pointer at a position: QEMU takes both.
    console.send(console::Input::Key {
        qnum: 0x1c,
        down: true,
    });
    console.send(console::Input::Key {
        qnum: 0x1c,
        down: false,
    });
    console.send(console::Input::Absolute { x: 20, y: 30 });
    console.send(console::Input::Button {
        button: console::Button::Left,
        down: true,
    });
    console.send(console::Input::Button {
        button: console::Button::Left,
        down: false,
    });
    let started = Instant::now();
    while console.with_screen(|screen| screen.pointer.is_none()) {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(50));
    }
    console.with_screen(|screen| {
        assert_eq!(screen.input_errors, 0, "{:?}", screen.last_input_error);
        assert_eq!(screen.pointer.map(|p| (p.x, p.y)), Some((20, 30)));
        assert_eq!(screen.absolute, Some(true));
    });
    // The window's size goes to the guest over VNC too.
    console.resize(console::Room {
        width: 1024,
        height: 768,
        width_mm: 270,
        height_mm: 203,
    });
    let started = Instant::now();
    while console.with_screen(|screen| screen.resizes) != Some(true) {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the size isn't taken"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    vm.power_off().unwrap();
    let started = Instant::now();
    while console.with_screen(|screen| screen.closed.is_none()) {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the console notices QEMU is gone"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "needs QEMU with its D-Bus display; run with --ignored"]
fn each_head_of_a_vm_with_several_displays_has_a_console() {
    let dir = TempDir::new().unwrap();
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    value["memory_mib"] = json!(256);
    value["cpu"] = json!({"count": 1, "model": "max"});
    value["cdroms"] = json!([]);
    value["disks"] = json!([]);
    value["firmware"] = json!({"type": "bios"});
    value["tpm"] = json!(false);
    value["guest"] = json!({"family": "linux"});
    value["displays"] = json!(2);
    let spec = VmSpec::from_json(&value.to_string()).unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    if !host.dbus_display {
        eprintln!("this QEMU has no D-Bus display: skipped");
        return;
    }
    let bundle = Bundle::create(&dir.path().join("Heads.vmcraft"), spec).unwrap();
    let mut vm = launcher::start(&bundle, &host).unwrap();
    let first = Console::connect(vm.open_display().unwrap(), || {}).unwrap();
    let second = Console::connect_to(vm.open_display().unwrap(), 1, || {}).unwrap();
    let started = Instant::now();
    loop {
        let consoles = first.with_screen(|screen| screen.consoles.clone());
        let (width, clipboard, consoles_seen) = second.with_screen(|screen| {
            (
                screen.frame.width,
                screen.clipboard,
                screen.consoles.clone(),
            )
        });
        if consoles == [0, 1] && width > 0 {
            assert_eq!(consoles_seen, [0, 1]);
            assert_eq!(clipboard, None, "only the first head shares the clipboard");
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{consoles:?}, second head {width} wide"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // The second head takes input of its own.
    second.send(console::Input::Absolute { x: 5, y: 5 });
    second.send(console::Input::Key {
        qnum: 0x1c,
        down: true,
    });
    second.send(console::Input::Key {
        qnum: 0x1c,
        down: false,
    });
    std::thread::sleep(Duration::from_millis(300));
    second.with_screen(|screen| {
        // QEMU refuses positions until the guest drives the head's tablet.
        assert!(screen.input_errors <= 1, "{:?}", screen.last_input_error);
    });
    vm.power_off().unwrap();
}
