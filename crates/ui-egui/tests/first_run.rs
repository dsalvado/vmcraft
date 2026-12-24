//! Set Up This Computer (M9.3) over a real engine: it opens at launch on a computer
//! that lacks what VMs need, Later records it seen, Help opens it again, and on a ready
//! computer it goes straight to the New Virtual Machine wizard.

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::rc::Rc;

use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::Engine;
use engine::commands::Registry;
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use ui_egui::app::Open;
use ui_egui::backend::Backend;
use ui_egui::{BuildInfo, Vmcraft};

/// The real engine, with answers of our own for the commands in `canned`, and a record
/// of every command run.
struct Local {
    engine: Engine,
    registry: Registry,
    canned: Map<String, Value>,
    ran: Rc<RefCell<Vec<String>>>,
}

impl Backend for Local {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.registry.describe())
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        self.ran.borrow_mut().push(id.to_owned());
        if let Some(answer) = self.canned.get(id) {
            return Ok(answer.clone());
        }
        self.registry
            .run(&mut self.engine, id, arguments)
            .map_err(|e| e.to_string())
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

fn host(dir: &TempDir) -> Host {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    host.vm_folder = dir.path().join("VMs");
    host
}

type Window = Rc<RefCell<Vmcraft>>;

/// A window as the desktop app opens it, and the commands it ran.
fn launch(dir: &TempDir, canned: Value) -> (Window, Rc<RefCell<Vec<String>>>) {
    let ran = Rc::new(RefCell::new(Vec::new()));
    let local = Local {
        engine: Engine::new(host(dir)),
        registry: Registry::default(),
        canned: canned.as_object().cloned().unwrap_or_default(),
        ran: Rc::clone(&ran),
    };
    let app = Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false).with_first_run();
    (Rc::new(RefCell::new(app)), ran)
}

fn fixture(app: &Window) -> Fixture {
    let shown = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1400.0, 1200.0)).idle(20);
    fixture
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

fn press(fixture: &mut Fixture, label: &str) {
    let target = fixture
        .by_label(label)
        .unwrap_or_else(|| panic!("{label} is shown"));
    fixture.click(&target);
}

fn screen_open(app: &Window) -> bool {
    matches!(app.borrow_mut().dialog(), Some(Open::FirstRun(_)))
}

#[test]
fn a_bare_computer_gets_the_screen_until_it_can_run_vms() {
    let dir = TempDir::new().unwrap();
    let (app, _) = launch(&dir, json!({}));
    assert!(screen_open(&app), "opens at launch");
    let mut fixture = fixture(&app);
    assert!(shows(&fixture, "VMs can't run here yet"));
    // No QEMU in the test's host: named with the package that gives it.
    assert!(shows(&fixture, "Install qemu-system-x86"));
    // The network helper isn't answering: the setup fixes it, explained first.
    assert!(shows(&fixture, "Fixed with one password"));
    assert!(shows(
        &fixture,
        "The setup asks for an administrator's password once"
    ));
    assert!(fixture.by_label("Fix with One Password…").is_some());

    press(&mut fixture, "Later");
    assert!(!screen_open(&app));
    // Seen now, but VMs still can't run here: the next launch shows it again.
    let (again, _) = launch(&dir, json!({}));
    assert!(screen_open(&again));

    // Help > Check This Computer opens it any time.
    app.borrow_mut().fire("help.check-computer");
    assert!(screen_open(&app));
}

/// What `host.readiness` says on a computer with everything required.
fn ready_computer(done: bool) -> Value {
    json!({
        "host.readiness": {
            "ready": true, "first_run_done": done, "can_set_up": true, "why_not": null,
            "setup_fixes": [],
            "items": [
                {"id": "kvm", "title": "Hardware virtualization (KVM)", "level": "required",
                 "state": "ok", "detail": "/dev/kvm opens for you.",
                 "needed_for": "Running VMs at full speed.", "fix": null},
                {"id": "service", "title": "Background service", "level": "optional",
                 "state": "missing", "detail": "The background service isn't installed.",
                 "needed_for": "Starting VMs with the computer.",
                 "fix": {"kind": "command", "command": "vmcraft-agent --install-service",
                         "then": "Nothing else."}},
            ],
        },
    })
}

#[test]
fn a_ready_computer_goes_straight_to_the_new_vm_wizard() {
    let dir = TempDir::new().unwrap();
    let (app, ran) = launch(&dir, ready_computer(false));
    assert!(screen_open(&app));
    let mut fixture = fixture(&app);
    assert!(shows(
        &fixture,
        "VMs can run here. One more thing is worth setting up."
    ));
    assert!(shows(&fixture, "In place (1)"));

    press(&mut fixture, "Copy Command");
    let command = "vmcraft-agent --install-service".to_owned();
    let mut copied = fixture.copied().contains(&command);
    for _ in 0..4 {
        fixture.frame(Vec::new());
        copied |= fixture.copied().contains(&command);
    }
    assert!(copied, "the command is copied");

    press(&mut fixture, "Create a Virtual Machine…");
    assert!(ran.borrow().iter().any(|id| id == "host.first-run-done"));
    assert!(matches!(app.borrow_mut().dialog(), Some(Open::NewVm(_))));
}

#[test]
fn once_seen_on_a_ready_computer_it_stays_closed() {
    let dir = TempDir::new().unwrap();
    let (app, _) = launch(&dir, ready_computer(true));
    assert!(!screen_open(&app));
}
