//! Log commands (LOG.3): reading the programs' logs and a VM's, a page at a time.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// A VM with no disk and a host with nothing installed, its logs folder included, all in
/// a temporary folder.
struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    vm: String,
}

impl Lab {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::empty(dir.path().join("run"));
        host.qemu_img = Some(PathBuf::from("/nonexistent/qemu-img"));
        host.qemu_version = Some((8, 2));
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.logs = dir.path().join("logs");
        let mut lab = Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
            vm: String::new(),
        };
        let folder = lab.dir.path().to_owned();
        let created = lab
            .run(
                "vm.create",
                json!({"folder": folder, "name": "dev", "disk-gib": 0, "memory-mib": 256,
                       "cpus": 1, "cpu-model": "x86-64-v2"}),
            )
            .unwrap();
        lab.vm = created["bundle"].as_str().unwrap().to_owned();
        lab
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn write(&self, path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

fn line(time: &str, level: &str, source: &str, message: &str) -> String {
    format!("2026-12-15T21:51:{time}Z {level:<5} [main] {source}: {message}\n")
}

#[test]
fn the_apps_log_is_read_by_level_search_and_page() {
    let mut lab = Lab::new();
    let logs = lab.dir.path().join("logs");
    let text = [
        line(
            "01.000",
            "INFO",
            "vmcraft",
            "log opened: vmcraft 0.2.0, process 7",
        ),
        line(
            "02.000",
            "DEBUG",
            "engine::commands",
            "command vm.status (bundle)",
        ),
        line("03.000", "WARN", "engine::jobs", "job 3 failed: disk full"),
        line(
            "04.000",
            "ERROR",
            "vmcraft",
            "panicked at main.rs:1:1: boom",
        ),
        "   0: backtrace\n".to_owned(),
    ]
    .concat();
    lab.write(logs.join("vmcraft.log"), &text);
    lab.write(
        logs.join("vmcraft.1.log"),
        &line("00.000", "INFO", "vmcraft", "earlier"),
    );
    lab.write(
        logs.join("vmcraft-agent.log"),
        &line("00.000", "INFO", "vmcraft_agent", "agent"),
    );

    let all = lab.run("log.read", json!({})).unwrap();
    assert_eq!(all["exists"], true);
    assert_eq!(all["runs"], json!([0, 1]));
    assert_eq!(all["total"], 4);
    assert_eq!(
        all["counts"],
        json!({"error": 1, "warn": 1, "info": 1, "debug": 1, "trace": 0, "other": 0})
    );
    let crash = &all["entries"][3];
    assert_eq!(crash["level"], "error");
    assert_eq!(crash["source"], "vmcraft");
    assert_eq!(crash["time"], "2026-12-15T21:51:04.000Z");
    assert_eq!(crash["line"], 4);
    assert_eq!(
        crash["message"],
        "panicked at main.rs:1:1: boom\n   0: backtrace"
    );

    let warnings = lab.run("log.read", json!({"level": "warn"})).unwrap();
    assert_eq!(warnings["total"], 2);
    let found = lab.run("log.read", json!({"search": "DISK"})).unwrap();
    assert_eq!(found["entries"][0]["source"], "engine::jobs");
    let page = lab
        .run("log.read", json!({"offset": 1, "limit": 2}))
        .unwrap();
    assert_eq!(page["offset"], 1);
    assert_eq!(page["entries"].as_array().unwrap().len(), 2);
    assert_eq!(page["entries"][0]["level"], "debug");

    let earlier = lab.run("log.read", json!({"run": 1})).unwrap();
    assert_eq!(earlier["entries"][0]["message"], "earlier");
    let agent = lab.run("log.read", json!({"program": "agent"})).unwrap();
    assert_eq!(agent["entries"][0]["message"], "agent");
    // A program that hasn't logged yet has an empty log, not an error.
    let cli = lab.run("log.read", json!({"program": "cli"})).unwrap();
    assert_eq!(
        (cli["exists"].clone(), cli["total"].clone()),
        (json!(false), json!(0))
    );

    let folder = lab.run("log.folder", json!({})).unwrap();
    assert_eq!(folder["folder"], logs.to_str().unwrap());
    assert_eq!(folder["exists"], true);
}

#[test]
fn bad_log_arguments_are_refused() {
    let mut lab = Lab::new();
    for arguments in [
        json!({"program": "netd"}),
        json!({"run": 3}),
        json!({"level": "loud"}),
        json!({"limit": 0}),
        json!({"limit": 5001}),
        json!({"search": "a\u{7}b"}),
    ] {
        assert!(
            matches!(
                lab.run("log.read", arguments.clone()),
                Err(CommandError::BadArguments(_))
            ),
            "{arguments}"
        );
    }
    let vm = lab.vm.clone();
    assert!(matches!(
        lab.run("vm.log", json!({"bundle": vm, "run": 4})),
        Err(CommandError::BadArguments(_))
    ));
    // Something not a VM's folder is refused.
    let elsewhere = lab.dir.path().join("logs");
    std::fs::create_dir_all(&elsewhere).unwrap();
    assert!(matches!(
        lab.run("vm.log", json!({"bundle": elsewhere})),
        Err(CommandError::Failed(_))
    ));
}

#[test]
fn a_vms_log_is_read_from_its_folder() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let folder = lab.run("vm.log-folder", json!({"bundle": vm})).unwrap();
    let logs = PathBuf::from(folder["folder"].as_str().unwrap());
    assert_eq!(logs, PathBuf::from(&vm).join(bundle::LOGS_DIR));
    assert_eq!(folder["exists"], false);
    // Never started: no log yet.
    let none = lab.run("vm.log", json!({"bundle": vm})).unwrap();
    assert_eq!(none["exists"], false);
    assert_eq!(none["runs"], json!([]));

    let mut text = line("01.000", "INFO", "vmcraft", "VM dev starting");
    text.push_str("2026-12-15T21:51:02.000Z INFO  [vm] event: STOP {}\n");
    text.push_str(&line("03.000", "ERROR", "qemu", "could not open disk"));
    lab.write(logs.join("vm.log"), &text);
    lab.write(
        logs.join("vm.3.log"),
        &line("00.000", "INFO", "vmcraft", "old"),
    );

    let read = lab.run("vm.log", json!({"bundle": vm})).unwrap();
    assert_eq!(read["runs"], json!([0, 3]));
    assert_eq!(read["total"], 3);
    assert_eq!(read["entries"][1]["source"], "event");
    assert_eq!(read["entries"][1]["thread"], "vm");
    let errors = lab
        .run("vm.log", json!({"bundle": vm, "level": "error"}))
        .unwrap();
    assert_eq!(errors["entries"][0]["source"], "qemu");
    let old = lab.run("vm.log", json!({"bundle": vm, "run": 3})).unwrap();
    assert_eq!(old["entries"][0]["message"], "old");
    // Reading the log is not itself written in the VM's log.
    let again = lab.run("vm.log", json!({"bundle": vm})).unwrap();
    assert_eq!(again["total"], 3);
}

#[test]
fn a_hostile_vm_log_is_read_safely() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let logs = PathBuf::from(&vm).join(bundle::LOGS_DIR);
    std::fs::create_dir_all(&logs).unwrap();
    // A link to a file outside, planted where the log goes, is refused.
    let secret = lab.dir.path().join("elsewhere.txt");
    std::fs::write(&secret, "not a log").unwrap();
    std::os::unix::fs::symlink(&secret, logs.join("vm.log")).unwrap();
    assert!(matches!(
        lab.run("vm.log", json!({"bundle": vm})),
        Err(CommandError::Failed(_))
    ));
    std::fs::remove_file(logs.join("vm.log")).unwrap();
    // Bytes that aren't text, and lines not in the format, stay readable.
    let mut bytes = b"\xff\xfe junk at the top\n".to_vec();
    bytes.extend_from_slice(line("01.000", "INFO", "vmcraft", "fine").as_bytes());
    bytes.extend_from_slice(b"\x1b[2J and more \xc3\n");
    std::fs::write(logs.join("vm.log"), bytes).unwrap();
    let read = lab.run("vm.log", json!({"bundle": vm})).unwrap();
    assert_eq!(read["total"], 2);
    assert_eq!(read["counts"]["other"], 1);
    assert_eq!(read["entries"][0]["level"], Value::Null);
    assert!(
        read["entries"][1]["message"]
            .as_str()
            .unwrap()
            .starts_with("fine\n")
    );
}
