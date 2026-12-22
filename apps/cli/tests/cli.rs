//! Runs the real binary, as people and scripts do.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use engine::Engine;
use engine::commands::Registry;
use engine::host::Host;
use serde_json::{Value, json};
use tempfile::TempDir;

/// Runs vmcraft in `dir`, with its runtime folder inside `dir` too.
fn vmcraft(dir: &Path, args: &[&str]) -> Output {
    command(dir, args).output().unwrap()
}

fn command(dir: &Path, args: &[&str]) -> Command {
    // Like a real $XDG_RUNTIME_DIR, the folder exists before vmcraft runs.
    std::fs::create_dir_all(dir.join("xdg")).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_vmcraft-cli"));
    command
        .args(args)
        .current_dir(dir)
        .env("XDG_RUNTIME_DIR", dir.join("xdg"))
        // The library and the network registry go in the test's folder, never the user's.
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"));
    command
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A bundle in `dir`, made without QEMU.
fn bundle(dir: &Path) -> String {
    let mut host = Host::empty(dir.join("unused"));
    host.qemu_version = Some((8, 2));
    let mut engine = Engine::new(host);
    let arguments = json!({"folder": dir.to_str().unwrap(), "name": "Test VM", "disk-gib": 0});
    Registry::default()
        .run(&mut engine, "vm.create", arguments.as_object().unwrap())
        .unwrap();
    "Test VM.vmcraft".into()
}

#[test]
fn help_and_version() {
    let dir = TempDir::new().unwrap();
    let help = vmcraft(dir.path(), &[]);
    assert!(help.status.success());
    assert!(stdout(&help).contains("VM commands:"));
    let create = vmcraft(dir.path(), &["vm", "create", "--help"]);
    assert!(stdout(&create).contains("Usage: vmcraft-cli vm create <folder> <name> [options]"));
    let version = vmcraft(dir.path(), &["--version"]);
    assert_eq!(
        stdout(&version),
        format!("vmcraft-cli {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn commands_json_lists_the_registry() {
    let dir = TempDir::new().unwrap();
    let output = vmcraft(dir.path(), &["commands", "--json"]);
    assert!(output.status.success());
    let listed: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(listed, Registry::default().describe());
}

#[test]
fn exit_codes_tell_mistakes_from_failures() {
    let dir = TempDir::new().unwrap();
    let bundle = bundle(dir.path());

    let unknown = vmcraft(dir.path(), &["frobnicate"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(stderr(&unknown).contains("unknown command \"frobnicate\""));

    let bad = vmcraft(dir.path(), &["vm", "create", "x", "y", "--memory-mib", "1"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(stderr(&bad).contains("memory-mib must be a whole number from 16"));

    let stopped = vmcraft(dir.path(), &["vm", "power-off", &bundle]);
    assert_eq!(stopped.status.code(), Some(3));
    assert!(stderr(&stopped).contains("The VM is not running."));

    let planned = vmcraft(dir.path(), &["vm", "power-on-connect", &bundle]);
    assert_eq!(planned.status.code(), Some(3));
    assert!(stderr(&planned).contains("planned for M2"));

    let missing = vmcraft(dir.path(), &["vm", "info", "Missing.vmcraft"]);
    assert_eq!(missing.status.code(), Some(1));
}

#[test]
fn results_print_for_people_or_as_json() {
    let dir = TempDir::new().unwrap();
    let bundle = bundle(dir.path());

    let text = vmcraft(dir.path(), &["vm", "status", &bundle]);
    assert!(text.status.success(), "{}", stderr(&text));
    assert_eq!(stdout(&text), "running: false\nstate: stopped\n");

    let info = vmcraft(dir.path(), &["vm", "info", &bundle, "--json"]);
    let info: Value = serde_json::from_str(&stdout(&info)).unwrap();
    assert_eq!(info["spec"]["name"], "Test VM");
    assert_eq!(info["running"], false);
}

#[test]
fn a_move_without_the_host_agent_waits_for_its_job() {
    let dir = TempDir::new().unwrap();
    let bundle = bundle(dir.path());
    let away = dir.path().join("usb-drive");
    std::fs::create_dir(&away).unwrap();
    let moved = vmcraft(
        dir.path(),
        &["vm", "move", &bundle, away.to_str().unwrap(), "--json"],
    );
    assert!(moved.status.success(), "{}", stderr(&moved));
    // The command waited for the job: the package is there and the VM is marked when it
    // returns. (Its progress lines are not checked: a quick move can end before the
    // command first looks.)
    assert!(away.join("Test VM.vmcraftpkg").is_file());
    assert_eq!(status(dir.path(), &bundle)["state"], "moved");
    let again = vmcraft(dir.path(), &["vm", "power-on", &bundle]);
    assert_eq!(again.status.code(), Some(3));
    assert!(stderr(&again).contains("moved to another host"));
}

#[test]
fn verify_finds_the_signature_beside_the_file() {
    let dir = TempDir::new().unwrap();
    let data = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/release-verify/tests/data"
    );
    for name in ["hello.txt", "SHA256SUMS", "SHA256SUMS.sig"] {
        std::fs::copy(Path::new(data).join(name), dir.path().join(name)).unwrap();
    }
    let output = vmcraft(dir.path(), &["verify", "hello.txt"]);
    // The test data is signed with a throwaway key, not the release key.
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("signature does not match"),
        "{}",
        stderr(&output)
    );

    std::fs::remove_file(dir.path().join("SHA256SUMS.sig")).unwrap();
    let output = vmcraft(dir.path(), &["verify", "hello.txt"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("SHA256SUMS.sig"),
        "{}",
        stderr(&output)
    );
}

fn signal(child: &Child, name: &str) {
    let status = Command::new("kill")
        .args([&format!("-{name}"), &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

fn wait(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(start.elapsed() < timeout, "vmcraft did not exit");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn status(dir: &Path, bundle: &str) -> Value {
    let output = vmcraft(dir, &["vm", "status", bundle, "--json"]);
    serde_json::from_str(&stdout(&output)).unwrap()
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn power_on_runs_in_the_foreground_until_ctrl_c() {
    let dir = TempDir::new().unwrap();
    let created = vmcraft(
        dir.path(),
        &[
            "vm",
            "create",
            ".",
            "Test",
            "--disk-gib",
            "1",
            "--memory-mib",
            "256",
            "--cpus",
            "1",
            "--cpu-model",
            "x86-64-v2",
            "--firmware",
            "bios",
        ],
    );
    assert!(created.status.success(), "{}", stderr(&created));

    let mut running = command(dir.path(), &["vm", "power-on", "Test.vmcraft"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while status(dir.path(), "Test.vmcraft")["state"] != "elsewhere" {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the VM never started"
        );
        assert!(
            running.try_wait().unwrap().is_none(),
            "vmcraft exited early"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // Another process can see it but not control it.
    let refused = vmcraft(dir.path(), &["vm", "power-off", "Test.vmcraft"]);
    assert_eq!(refused.status.code(), Some(3));
    assert!(stderr(&refused).contains("another vmcraft process"));

    // No guest OS answers the shutdown request, so the second Ctrl+C powers it off.
    signal(&running, "INT");
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        running.try_wait().unwrap().is_none(),
        "the first Ctrl+C only asks"
    );
    signal(&running, "INT");
    assert!(wait(&mut running, Duration::from_secs(10)).success());
    assert_eq!(status(dir.path(), "Test.vmcraft")["state"], "stopped");
}

#[test]
fn commands_go_to_the_host_agent_when_it_runs() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = TempDir::new().unwrap();
    let root = dir.path().join("xdg").join("vmcraft");
    engine::host::ensure_private_dir(&dir.path().join("xdg")).unwrap();
    engine::host::ensure_private_dir(&root).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(agent::socket_path(&root)).unwrap();
    // QEMU 9.0 in the agent's host: a VM pinned to 9.0 was made by the agent.
    let mut host = Host::empty(root.clone());
    host.qemu_version = Some((9, 0));
    let server = agent::Server::new(Engine::new(host));
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let (server, stop) = (Arc::clone(&server), Arc::clone(&stop));
        std::thread::spawn(move || server.serve(&listener, &stop))
    };

    let created = vmcraft(
        dir.path(),
        &["vm", "create", ".", "Remote", "--disk-gib", "0"],
    );
    assert!(created.status.success(), "{}", stderr(&created));
    let info = vmcraft(dir.path(), &["vm", "info", "Remote.vmcraft", "--json"]);
    let info: Value = serde_json::from_str(&stdout(&info)).unwrap();
    assert_eq!(info["spec"]["machine"]["version"], "9.0");

    let planned = vmcraft(dir.path(), &["vm", "power-on-connect", "Remote.vmcraft"]);
    assert_eq!(planned.status.code(), Some(3));
    assert!(stderr(&planned).contains("planned for M2"));
    // A job runs in the agent, which outlives this command.
    let away = dir.path().join("usb-drive");
    std::fs::create_dir(&away).unwrap();
    let moving = vmcraft(
        dir.path(),
        &["vm", "move", "Remote.vmcraft", away.to_str().unwrap()],
    );
    assert!(moving.status.success(), "{}", stderr(&moving));
    assert!(
        stderr(&moving).contains("runs in the host agent"),
        "{}",
        stderr(&moving)
    );
    let bad = vmcraft(dir.path(), &["vm", "create", ".", "X", "--memory-mib", "1"]);
    assert_eq!(bad.status.code(), Some(2));

    stop.store(true, Ordering::SeqCst);
    thread.join().unwrap();
}
