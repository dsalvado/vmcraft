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
    drop(console);
    // The VM goes on without its console.
    assert!(vm.status().unwrap().running);
    vm.power_off().unwrap();
}
