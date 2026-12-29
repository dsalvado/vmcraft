//! The console password of a cloud image's account on the VM's page: offered once, put
//! on the clipboard without being shown, then forgotten by the engine.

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

use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::Engine;
use engine::commands::Registry;
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use ui_egui::backend::Backend;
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

/// An engine whose library and keyring are in `dir`, never the user's.
fn backend(dir: &TempDir) -> Local {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    Local {
        engine: Engine::new(host),
        registry: Registry::default(),
    }
}

/// A window on a VM made with cloud-init (and so a console password), and the password.
fn window(
    dir: &TempDir,
    console_password: bool,
) -> (Rc<RefCell<Vmcraft>>, PathBuf, Option<String>) {
    let mut local = backend(dir);
    let made = local
        .run(
            "vm.create",
            json!({"folder": dir.path(), "name": "Ubuntu", "disk-gib": 0,
                   "cloud-init": true, "guest-user": "tester",
                   "console-password": console_password})
            .as_object()
            .unwrap(),
        )
        .unwrap();
    let bundle = PathBuf::from(made["bundle"].as_str().unwrap());
    let password = console_password.then(|| {
        local
            .run(
                "vm.password",
                json!({"bundle": bundle}).as_object().unwrap(),
            )
            .unwrap()["password"]
            .as_str()
            .unwrap()
            .to_owned()
    });
    let mut app = Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false);
    app.show_vm(0);
    (Rc::new(RefCell::new(app)), bundle, password)
}

fn draw(app: &Rc<RefCell<Vmcraft>>) -> Fixture {
    let app = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| app.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1400.0, 1000.0)).idle(4);
    fixture
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

#[test]
fn the_password_is_copied_once_then_forgotten() {
    let dir = TempDir::new().unwrap();
    let (app, bundle, password) = window(&dir, true);
    let password = password.unwrap();
    let mut fixture = draw(&app);
    assert!(shows(&fixture, "Console Sign-in"));
    assert!(shows(&fixture, "tester"));
    assert!(shows(&fixture, "Offered once"));
    assert!(!shows(&fixture, &password), "the password is never drawn");

    let copy = fixture.by_label("Copy Password").unwrap();
    fixture.click(&copy);
    let mut copied = fixture.copied().contains(&password);
    for _ in 0..4 {
        fixture.frame(Vec::new());
        copied |= fixture.copied().contains(&password);
    }
    assert!(copied, "the password went to the clipboard");
    fixture.idle(4);
    assert!(fixture.by_label("Copy Password").is_none());
    assert!(shows(&fixture, "Copied"), "the check mark's words");
    assert!(shows(&fixture, "Store it in your password manager now"));
    assert!(!shows(&fixture, &password), "nor said in the message");

    // The engine no longer has it: offered only this once.
    let mut local = backend(&dir);
    let gone = local
        .run(
            "vm.password",
            json!({"bundle": bundle}).as_object().unwrap(),
        )
        .unwrap_err();
    assert!(gone.contains("offered once"), "{gone}");

    // A new window says where it is.
    let app = Rc::new(RefCell::new({
        let mut app = Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false);
        app.show_vm(0);
        app
    }));
    let fixture = draw(&app);
    assert!(shows(&fixture, "No longer kept"));
    assert!(shows(&fixture, "wherever you stored it"));
    assert!(fixture.by_label("Copy Password").is_none());
}

#[test]
fn a_vm_without_a_console_password_shows_no_panel() {
    let dir = TempDir::new().unwrap();
    let (app, _, _) = window(&dir, false);
    let fixture = draw(&app);
    assert!(!shows(&fixture, "Console Sign-in"));
    assert!(fixture.by_label("Copy Password").is_none());
}

/// UI.23: an unattended Windows install's account on the VM's page. Its password is
/// kept (automatic sign-in and Remote Desktop need it), so Copy Password copies it
/// each time and the engine still has it after.
#[test]
fn a_windows_account_s_password_is_copied_and_kept() {
    let dir = TempDir::new().unwrap();
    let mut local = backend(&dir);
    let made = local
        .run(
            "vm.create",
            json!({"folder": dir.path(), "name": "Win", "disk-gib": 0, "os": "windows-11",
                   "iso": "/isos/win11.iso", "guest-user": "tester"})
            .as_object()
            .unwrap(),
        )
        .unwrap();
    let bundle = PathBuf::from(made["bundle"].as_str().unwrap());
    let ask = |local: &mut Local| {
        local
            .run(
                "vm.password",
                json!({"bundle": bundle}).as_object().unwrap(),
            )
            .unwrap()["password"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let password = ask(&mut local);
    let mut app = Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false);
    app.show_vm(0);
    let app = Rc::new(RefCell::new(app));
    let mut fixture = draw(&app);
    assert!(shows(&fixture, "Windows Sign-in"));
    assert!(!shows(&fixture, "Console Sign-in"));
    assert!(shows(&fixture, "tester"));
    assert!(shows(&fixture, "Remote Desktop"));
    assert!(!shows(&fixture, &password), "the password is never drawn");

    for _ in 0..2 {
        let copy = fixture.by_label("Copy Password").unwrap();
        fixture.click(&copy);
        let mut copied = fixture.copied().contains(&password);
        for _ in 0..4 {
            fixture.frame(Vec::new());
            copied |= fixture.copied().contains(&password);
        }
        assert!(copied, "the password went to the clipboard");
        fixture.idle(2);
        assert!(shows(&fixture, "It stays in your keyring"));
        assert!(!shows(&fixture, &password));
    }
    // Still kept.
    let mut again = backend(&dir);
    assert_eq!(ask(&mut again), password);
}
