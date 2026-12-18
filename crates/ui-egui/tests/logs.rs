//! The log viewer (LOG.4): View VM Log on a VM's page opens its log, coloured by level,
//! with Next Error, Copy and Open Folder; View vmcraft Log on the Home tab opens the app's.

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use craft::ui::runtime::open::OpenRequest;
use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::Engine;
use engine::commands::Registry;
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use ui_egui::backend::Backend;
use ui_egui::log_view::Source;
use ui_egui::{BuildInfo, Vmcraft};

struct Local {
    engine: Engine,
    registry: Registry,
}

impl Backend for Local {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.registry.describe())
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        self.registry
            .run(&mut self.engine, id, arguments)
            .map_err(|e| e.to_string())
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

/// A window on one VM, with its engine's logs folder and library in `dir`, never the
/// user's. Returns the VM's bundle.
fn window(dir: &TempDir) -> (Rc<RefCell<Vmcraft>>, PathBuf) {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    host.logs = dir.path().join("logs");
    let mut local = Local {
        engine: Engine::new(host),
        registry: Registry::default(),
    };
    let made = local
        .run(
            "vm.create",
            json!({"folder": dir.path(), "name": "Desk", "disk-gib": 0})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let bundle = PathBuf::from(made["bundle"].as_str().unwrap());
    let mut app = Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false);
    app.show_vm(0);
    (Rc::new(RefCell::new(app)), bundle)
}

fn draw(app: &Rc<RefCell<Vmcraft>>) -> Fixture {
    let input = app.borrow_mut().command_input();
    let shown = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture
        .commands(input)
        .room(Vec2::new(1400.0, 1000.0))
        .idle(6);
    fixture
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

fn line(time: &str, level: &str, source: &str, message: &str) -> String {
    format!("2026-12-15T21:51:{time}Z {level:<5} [vm] {source}: {message}\n")
}

/// Command buttons hand their clicks to the desktop shell, which these tests don't run:
/// check the button is there, then run its command as the shell would.
fn press_command(app: &Rc<RefCell<Vmcraft>>, fixture: &mut Fixture, label: &str, id: &str) {
    assert!(fixture.by_label(label).is_some(), "no {label:?} button");
    app.borrow_mut().fire(id);
    fixture.idle(6);
}

fn click(fixture: &mut Fixture, label: &str) {
    let found = fixture
        .by_label(label)
        .unwrap_or_else(|| panic!("no {label:?}"));
    fixture.click(&found);
}

#[test]
fn a_vms_log_opens_from_its_page_coloured_with_its_errors_found() {
    let dir = TempDir::new().unwrap();
    let (app, bundle) = window(&dir);
    let logs = bundle.join("Logs");
    std::fs::create_dir_all(&logs).unwrap();
    let text = [
        line("01.000", "INFO", "vmcraft", "VM Desk starting"),
        line(
            "02.000",
            "DEBUG",
            "vmcraft",
            "command line: qemu-system-x86_64",
        ),
        line("03.000", "WARN", "qemu", "host doesn't support a feature"),
        line("04.000", "ERROR", "qemu", "could not open disk0.qcow2"),
        line("05.000", "INFO", "event", "SHUTDOWN {}"),
    ]
    .concat();
    std::fs::write(logs.join("vm.log"), text).unwrap();

    let mut fixture = draw(&app);
    press_command(&app, &mut fixture, "View VM Log", "vm.log");
    assert_eq!(app.borrow().log_viewers().len(), 1);
    assert!(shows(&fixture, "Log of Desk"));
    assert!(shows(&fixture, "could not open disk0.qcow2"));
    assert!(shows(&fixture, "1 error, 1 warning, 5 entries shown"));
    assert!(shows(&fixture, "Warning"), "the level column");
    assert!(shows(&fixture, "21:51:04.000"), "the time of day");

    // Next Error selects it and shows its whole text below.
    click(&mut fixture, "Next Error");
    fixture.idle(4);
    assert!(shows(
        &fixture,
        "Error at 2026-12-15T21:51:04.000Z from qemu (line 4)"
    ));
    // Copy puts the entry on the clipboard as the log reads (the text is checked in
    // `log_view`'s tests); the toast says so.
    click(&mut fixture, "Copy");
    assert!(shows(&fixture, "Copied the log entry."));

    // Open Folder shows the log in the file manager.
    click(&mut fixture, "Open Folder");
    assert!(
        fixture
            .opened()
            .contains(&OpenRequest::Reveal(logs.join("vm.log"))),
        "{:?}",
        fixture.opened()
    );

    // Errors only.
    click(&mut fixture, "Errors");
    fixture.idle(4);
    assert!(!shows(&fixture, "VM Desk starting"));
    assert!(shows(&fixture, "could not open disk0.qcow2"));

    // Opening it again keeps one window.
    press_command(&app, &mut fixture, "View VM Log", "vm.log");
    assert_eq!(app.borrow().log_viewers().len(), 1);
}

#[test]
fn vmcraft_s_own_log_opens_from_home() {
    let dir = TempDir::new().unwrap();
    let (app, _) = window(&dir);
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(
        logs.join("vmcraft.log"),
        line(
            "01.000",
            "INFO",
            "logging",
            "log opened: vmcraft 0.1.0, process 7",
        ),
    )
    .unwrap();
    std::fs::write(
        logs.join("vmcraft-agent.log"),
        line("01.000", "ERROR", "engine::jobs", "job 3 failed: disk full"),
    )
    .unwrap();
    app.borrow_mut().fire("view.home");
    let mut fixture = draw(&app);
    // The app's log opens from Help › View vmcraft Log.
    app.borrow_mut().fire("log.read");
    fixture.idle(6);
    let viewers = app.borrow().log_viewers().to_vec();
    assert_eq!(viewers.len(), 1);
    assert_eq!(
        viewers[0].source,
        Source::App {
            program: "desktop".into()
        }
    );
    assert!(shows(&fixture, "vmcraft Log"));
    assert!(shows(&fixture, "log opened: vmcraft 0.1.0, process 7"));
    // The host agent's log, where the VMs' work is.
    click(&mut fixture, "Host agent (runs the VMs)");
    fixture.idle(6);
    assert!(shows(&fixture, "job 3 failed: disk full"));
    assert!(shows(&fixture, "1 error, 0 warnings"));
    // Close.
    click(&mut fixture, "Close");
    fixture.idle(4);
    assert!(app.borrow().log_viewers().is_empty());
}

#[test]
fn a_vm_never_started_says_it_has_no_log() {
    let dir = TempDir::new().unwrap();
    let (app, _) = window(&dir);
    let mut fixture = draw(&app);
    press_command(&app, &mut fixture, "View VM Log", "vm.log");
    assert!(shows(&fixture, "There is no log for this run yet."));
    assert!(shows(&fixture, "No log yet."));
}

/// LOG.6: a QEMU killed from outside, on this host's QEMU, is the error Next Error finds
/// in the VM's log.
#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn next_error_finds_a_qemu_killed_from_outside() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    host.logs = dir.path().join("logs");
    let mut local = Local {
        engine: Engine::new(host),
        registry: Registry::default(),
    };
    let arguments = |value: Value| value.as_object().unwrap().clone();
    let made = local
        .run(
            "vm.create",
            &arguments(json!({"folder": dir.path(), "name": "Desk", "disk-gib": 0,
                              "memory-mib": 256, "cpus": 1, "firmware": "bios"})),
        )
        .unwrap();
    let bundle = made["bundle"].as_str().unwrap().to_owned();
    let started = local
        .run("vm.power-on", &arguments(json!({"bundle": bundle})))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    let pid = started["pid"].as_u64().unwrap().to_string();
    assert!(
        std::process::Command::new("kill")
            .args(["-KILL", &pid])
            .status()
            .unwrap()
            .success()
    );
    // The engine notices at a later command.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !local
        .run("vm.status", &arguments(json!({"bundle": bundle})))
        .is_ok_and(|status| status["state"] == "stopped")
    {
        assert!(std::time::Instant::now() < deadline, "still running");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    let mut app = Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false);
    app.show_vm(0);
    let app = Rc::new(RefCell::new(app));
    let mut fixture = draw(&app);
    press_command(&app, &mut fixture, "View VM Log", "vm.log");
    assert!(shows(&fixture, "Log of Desk"));
    assert!(shows(&fixture, "1 error, "), "{:?}", fixture.texts());
    click(&mut fixture, "Next Error");
    fixture.idle(4);
    assert!(shows(&fixture, "from vmcraft (line "));
    assert!(shows(&fixture, "something outside ended it"));
}
