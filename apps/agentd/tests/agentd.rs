//! Runs the real agent binary.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use agent::Client;
use tempfile::TempDir;

fn agent(xdg: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_vmcraft-agent"));
    command
        .env("XDG_RUNTIME_DIR", xdg)
        // The library goes in the test's folder, never the user's.
        .env("XDG_DATA_HOME", xdg.join("data"))
        .env("XDG_CONFIG_HOME", xdg.join("config"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

fn wait_for(condition: impl Fn() -> bool, what: &str) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn stop(child: &mut Child) -> std::process::ExitStatus {
    let status = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the agent did not stop"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn serves_until_sigterm_and_runs_once_per_user() {
    let xdg = TempDir::new().unwrap();
    let socket = xdg.path().join("vmcraft").join("agent.sock");
    let mut first = agent(xdg.path()).spawn().unwrap();
    wait_for(|| Client::connect(&socket).is_ok(), "the agent to listen");

    let second = agent(xdg.path()).output().unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("already running"));
    Client::connect(&socket).unwrap();

    assert!(stop(&mut first).success());
    assert!(!socket.exists(), "the socket is removed on exit");
    assert!(Client::connect(&socket).unwrap_err().is_absent());
}

#[test]
fn refuses_a_runtime_folder_others_can_open() {
    use std::os::unix::fs::PermissionsExt;
    let xdg = TempDir::new().unwrap();
    let root = xdg.path().join("vmcraft");
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o777)).unwrap();
    let output = agent(xdg.path()).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("can be opened by other users"));
}
