//! The client against a real QEMU. Needs `qemu-system-x86_64` on the PATH, so it is
//! ignored by default; run it with `cargo test -p qmp -- --ignored`.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use qmp::Client;
use qmp::qapi::qmp::{query_status, query_version, quit};

#[test]
#[ignore = "needs qemu-system-x86_64; run with --ignored"]
fn talks_to_a_real_qemu() {
    let dir = tempfile::TempDir::new().unwrap();
    let socket = dir.path().join("qmp.sock");
    let mut qemu = Command::new("qemu-system-x86_64")
        .args([
            "-machine",
            "none",
            "-nodefaults",
            "-display",
            "none",
            "-qmp",
        ])
        .arg(format!("unix:{},server=on,wait=off", socket.display()))
        .stdin(Stdio::null())
        .spawn()
        .expect("qemu-system-x86_64 must be installed");

    let started = Instant::now();
    let mut client = loop {
        match Client::connect_unix(&socket, Duration::from_secs(5)) {
            Ok(client) => break client,
            Err(e) if started.elapsed() < Duration::from_secs(10) => {
                let _ = e;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = qemu.kill();
                panic!("could not connect: {e}");
            }
        }
    };

    let version = client.execute(&query_version {}).unwrap();
    let greeting = client.greeting().clone();
    assert_eq!(version.qemu.major, i64::from(greeting.major));
    assert_eq!(version.qemu.minor, i64::from(greeting.minor));

    let status = client.execute(&query_status {}).unwrap();
    println!(
        "QEMU {}.{}: {:?}",
        greeting.major, greeting.minor, status.status
    );

    client.execute(&quit {}).unwrap();
    let exit = qemu.wait().unwrap();
    assert!(exit.success(), "{exit}");
}
