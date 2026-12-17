//! The summary page (UI.5): the description typed in place, the details with the
//! dates and current snapshot, device lines that open Settings, and Revert to
//! Snapshot.

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use craft::ui::testing::Fixture;
use egui::{Key, Modifiers, Vec2};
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

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

fn host(dir: &Path) -> Host {
    let mut host = Host::empty(dir.join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.join("library.json");
    host.networks = dir.join("networks.json");
    host.secrets = Secrets::Folder(dir.join("secrets"));
    host.logs = dir.join("logs");
    // The VM has no disks, so nothing runs it; `false` fails loudly if anything does.
    host.qemu_img = Some("/bin/false".into());
    host
}

/// A shut-down VM with one snapshot, and the app showing it.
fn setup(dir: &TempDir) -> (Rc<RefCell<Vmcraft>>, Fixture, PathBuf) {
    let mut local = Local {
        engine: Engine::new(host(dir.path())),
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
    local
        .run(
            "vm.snapshot",
            json!({"bundle": bundle, "name": "Clean"})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let mut app = Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false);
    app.show_vm(0);
    let app = Rc::new(RefCell::new(app));
    let mut fixture = Fixture::new({
        let app = Rc::clone(&app);
        move |ui| app.borrow_mut().ui(ui)
    });
    fixture.commands(app.borrow_mut().command_input());
    fixture.room(Vec2::new(1400.0, 1000.0)).idle(4);
    (app, fixture, bundle)
}

#[test]
fn the_details_say_when_it_was_made_started_and_its_snapshot() {
    let dir = TempDir::new().unwrap();
    let (_app, fixture, _) = setup(&dir);
    for words in [
        "Virtual machine details",
        "Created on",
        "Last powered on",
        "Never",
        "Clean (",
    ] {
        assert!(shows(&fixture, words), "{words}: {:?}", fixture.texts());
    }
}

#[test]
fn the_description_is_saved_when_the_field_is_left() {
    let dir = TempDir::new().unwrap();
    let (_app, mut fixture, bundle) = setup(&dir);
    let field = fixture
        .by_label("Description text")
        .expect("the description field");
    fixture.click(&field);
    fixture.type_text("Build box");
    fixture.key(Key::Tab, Modifiers::NONE).idle(2);
    let spec = std::fs::read_to_string(bundle.join("vm.json")).unwrap();
    assert!(spec.contains("\"description\": \"Build box\""), "{spec}");
}

#[test]
fn a_device_line_opens_its_settings() {
    let dir = TempDir::new().unwrap();
    let (_app, mut fixture, _) = setup(&dir);
    assert!(!shows(&fixture, "Memory (MiB)"));
    let memory = fixture.by_label("Memory").expect("the Memory line");
    fixture.click(&memory).idle(2);
    assert!(shows(&fixture, "Memory (MiB)"), "{:?}", fixture.texts());
}

#[test]
fn revert_to_snapshot_asks_first() {
    let dir = TempDir::new().unwrap();
    let (app, mut fixture, bundle) = setup(&dir);
    // A change after the snapshot, which reverting undoes.
    let path = bundle.join("vm.json");
    let spec = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        spec.replace("\"memory_mib\": 2048", "\"memory_mib\": 3072"),
    )
    .unwrap();
    app.borrow_mut().fire("vm.revert-current");
    fixture.idle(2);
    assert!(
        shows(&fixture, "Revert Desk to its snapshot?"),
        "{:?}",
        fixture.texts()
    );
    let revert = fixture.by_label("Revert").expect("the Revert button");
    fixture.click(&revert).idle(2);
    let spec = std::fs::read_to_string(&path).unwrap();
    assert!(spec.contains("\"memory_mib\": 2048"), "{spec}");
}
