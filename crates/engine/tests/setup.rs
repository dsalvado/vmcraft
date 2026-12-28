//! The system components' setup: its status, and installing through pkexec. A script
//! stands in for pkexec, so nothing here asks for a password or touches the system.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use engine::Engine;
use engine::commands::{Availability, CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn engine(dir: &TempDir) -> Engine {
    Engine::new(Host::empty(dir.path().join("run")))
}

fn run(engine: &mut Engine, id: &str) -> Result<Value, CommandError> {
    Registry::default().run(engine, id, &Map::new())
}

/// An executable shell script at `path`.
fn script(path: &Path, body: &str) -> PathBuf {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_path_buf()
}

#[test]
fn the_status_explains_each_item_and_why_setup_cant_run() {
    let dir = TempDir::new().unwrap();
    let mut engine = engine(&dir);
    let status = run(&mut engine, "host.setup-status").unwrap();
    assert_eq!(status["network_helper"]["running"], false);
    assert!(
        status["network_helper"]["problem"]
            .as_str()
            .unwrap()
            .contains("isn't running")
    );
    assert_eq!(status["can_set_up"], false);
    assert!(status["why_not"].as_str().unwrap().contains("vmcraft-netd"));
    let items = status["items"].as_array().unwrap();
    assert_eq!(items.len(), 5);
    assert!(
        items
            .iter()
            .all(|item| item["explanation"].as_str().unwrap().len() > 40)
    );
    assert!(matches!(
        Registry::default().availability(&engine, "host.setup", &Map::new()),
        Availability::Disabled(_)
    ));
}

#[test]
fn a_running_helper_is_reported_with_its_version() {
    struct Nothing;
    impl netd::system::Runner for Nothing {
        fn run(&self, _: netd::system::Program, _: &[String]) -> Result<String, String> {
            Ok(String::new())
        }
        fn run_input(
            &self,
            _: netd::system::Program,
            _: &[String],
            _: &str,
        ) -> Result<String, String> {
            Ok(String::new())
        }
    }
    struct No;
    impl netd::Authority for No {
        fn allows(&self, _: &netd::Peer, _: netd::Action) -> Result<bool, String> {
            Ok(false)
        }
    }
    let dir = TempDir::new().unwrap();
    let socket = dir.path().join("netd.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let service = Arc::new(netd::Service::new(
        Box::new(Nothing),
        Box::new(No),
        dir.path(),
    ));
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    std::thread::spawn(move || netd::server::serve(&listener, &service, Path::new("/proc"), &flag));

    let mut engine = engine(&dir);
    engine.host.netd_socket = socket;
    let status = run(&mut engine, "host.setup-status").unwrap();
    assert_eq!(
        status["network_helper"],
        json!({"running": true, "version": env!("CARGO_PKG_VERSION")})
    );
    stop.store(true, Ordering::SeqCst);
}

#[test]
fn setup_runs_a_copy_of_the_helper_through_pkexec() {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join("pkexec.log");
    let mut engine = engine(&dir);
    engine.host.netd_program = Some(script(&dir.path().join("vmcraft-netd"), "exit 0"));
    engine.host.pkexec = Some(script(
        &dir.path().join("pkexec"),
        &format!(
            "echo \"$@\" > {log}\ntest -x \"$1\" || exit 9\necho installed /opt/vmcraft/bin/vmcraft-netd",
            log = log.display()
        ),
    ));
    let result = run(&mut engine, "host.setup").unwrap();
    assert_eq!(
        result,
        json!({
            "installed": true,
            "steps": ["installed /opt/vmcraft/bin/vmcraft-netd"],
            // The script made nothing, so there is no network to join.
            "warning": result["warning"],
        })
    );
    assert!(
        result["warning"]
            .as_str()
            .unwrap()
            .contains("new VMs get their own NAT")
    );
    let copy = engine.host.runtime_root.join("setup").join("vmcraft-netd");
    let ran = std::fs::read_to_string(&log).unwrap();
    let bridge = net::interfaces::bridge("shared-nat");
    assert!(
        ran.starts_with(&format!(
            "{} install --shared-nat {bridge} 192.168.",
            copy.display()
        )),
        "{ran}"
    );
    assert!(!copy.exists(), "the copy is removed afterwards");
}

#[test]
fn a_refused_password_and_a_failed_install_are_explained() {
    let dir = TempDir::new().unwrap();
    let mut engine = engine(&dir);
    engine.host.netd_program = Some(script(&dir.path().join("vmcraft-netd"), "exit 0"));
    for (body, expected) in [
        ("exit 126", "password wasn't given"),
        (
            "echo 'systemctl: unit failed' >&2; exit 1",
            "systemctl: unit failed",
        ),
    ] {
        engine.host.pkexec = Some(script(&dir.path().join("pkexec"), body));
        match run(&mut engine, "host.setup") {
            Err(CommandError::Failed(why)) => assert!(why.contains(expected), "{why}"),
            other => panic!("{other:?}"),
        }
    }
}
