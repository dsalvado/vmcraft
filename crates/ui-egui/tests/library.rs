//! The library in the window, over a real engine: Open VM Bundle through the folder picker,
//! the library list, and Remove from Library.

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
use ui_egui::backend::{Backend, PathPicker, Pick, PickFor};
use ui_egui::{BuildInfo, Vmcraft};

/// The engine in this process, as the desktop app runs it without an agent.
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

/// What the picker answers: what for, and a path, a cancel, or why no dialog showed.
type Answer = (PickFor, Result<Option<String>, String>);

/// A picker that records what it was asked and answers with what `answers` holds.
#[derive(Clone, Default)]
pub struct Picker {
    pub asked: Rc<RefCell<Vec<(PickFor, Pick)>>>,
    pub answers: Rc<RefCell<Vec<Answer>>>,
}

impl PathPicker for Picker {
    fn ask(&mut self, purpose: PickFor, _title: &str, pick: Pick) {
        self.asked.borrow_mut().push((purpose, pick));
    }
    fn poll(&mut self) -> Vec<Answer> {
        std::mem::take(&mut self.answers.borrow_mut())
    }
}

fn backend(dir: &TempDir) -> Local {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    Local {
        engine: Engine::new(host),
        registry: Registry::default(),
    }
}

/// A VM bundle made outside the library (its library is another folder's).
fn bundle_elsewhere(dir: &TempDir, name: &str) -> String {
    let other = TempDir::new().unwrap();
    let mut local = backend(&other);
    let made = local
        .run(
            "vm.create",
            json!({"folder": dir.path(), "name": name, "disk-gib": 0})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    made["bundle"].as_str().unwrap().to_owned()
}

/// Draws `app` until it settles and returns what was drawn.
fn draw(app: Rc<RefCell<Vmcraft>>) -> Fixture {
    let mut fixture = Fixture::new(move |ui| app.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1200.0, 800.0)).idle(30);
    fixture
}

#[test]
fn a_bundle_opened_through_the_picker_joins_the_library() {
    let dir = TempDir::new().unwrap();
    let folder = bundle_elsewhere(&dir, "Debian");
    let picker = Picker::default();
    let app = Rc::new(RefCell::new(
        Vmcraft::new(Box::new(backend(&dir)), BuildInfo::UNKNOWN, false)
            .with_picker(Box::new(picker.clone())),
    ));
    assert!(draw(Rc::clone(&app)).by_label("No VMs yet").is_some());

    app.borrow_mut().fire("vm.open");
    assert_eq!(
        *picker.asked.borrow(),
        [(PickFor::OpenBundle, Pick::Folder)],
        "Open asks for a folder"
    );
    picker
        .answers
        .borrow_mut()
        .push((PickFor::OpenBundle, Ok(Some(folder.clone()))));
    let fixture = draw(Rc::clone(&app));
    assert!(
        fixture.by_label("Debian").is_some(),
        "the library and the tab show the VM"
    );
    assert!(fixture.by_label("No VMs yet").is_none());
    assert_eq!(
        app.borrow().context().bundle.as_deref(),
        Some(folder.as_str()),
        "its tab is in front"
    );

    // Remove from Library closes the tab; the bundle stays.
    app.borrow_mut().fire("library.remove");
    assert_eq!(app.borrow().context().bundle, None);
    assert!(draw(Rc::clone(&app)).by_label("No VMs yet").is_some());
    assert!(std::path::Path::new(&folder).is_dir());
}

#[test]
fn a_cancelled_or_bad_pick_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let picker = Picker::default();
    let app = Rc::new(RefCell::new(
        Vmcraft::new(Box::new(backend(&dir)), BuildInfo::UNKNOWN, false)
            .with_picker(Box::new(picker.clone())),
    ));
    let not_a_bundle = dir.path().join("Photos");
    std::fs::create_dir(&not_a_bundle).unwrap();
    picker.answers.borrow_mut().extend([
        (PickFor::OpenBundle, Ok(None)),
        (
            PickFor::OpenBundle,
            Ok(Some(not_a_bundle.to_str().unwrap().to_owned())),
        ),
        (PickFor::OpenBundle, Err("no portal".into())),
        // An answer for a wizard that isn't open is dropped.
        (PickFor::WizardImage, Ok(Some("/isos/a.iso".into()))),
    ]);
    let fixture = draw(Rc::clone(&app));
    assert!(fixture.by_label("No VMs yet").is_some());
    assert_eq!(app.borrow().context().bundle, None);
}

#[test]
fn without_a_picker_open_points_to_the_cli() {
    let dir = TempDir::new().unwrap();
    let app = Vmcraft::new(Box::new(backend(&dir)), BuildInfo::UNKNOWN, false);
    let state = app.commands().state("vm.open", &app.context());
    assert_eq!(
        state,
        Err("Not in this app yet; use `vmcraft-cli vm open <folder>`.".into())
    );
}

#[test]
fn a_scan_offers_the_vms_it_found_for_the_library() {
    let dir = TempDir::new().unwrap();
    bundle_elsewhere(&dir, "Debian");
    bundle_elsewhere(&dir, "Fedora");
    let picker = Picker::default();
    let app = Rc::new(RefCell::new(
        Vmcraft::new(Box::new(backend(&dir)), BuildInfo::UNKNOWN, false)
            .with_picker(Box::new(picker.clone())),
    ));
    app.borrow_mut().fire("vm.scan");
    assert_eq!(
        *picker.asked.borrow(),
        [(PickFor::ScanFolder, Pick::Folder)]
    );
    picker.answers.borrow_mut().push((
        PickFor::ScanFolder,
        Ok(Some(dir.path().to_str().unwrap().to_owned())),
    ));
    let fixture = draw(Rc::clone(&app));
    assert!(
        fixture
            .texts()
            .iter()
            .any(|t| t.text.starts_with("2 VMs in ")
                && t.text.ends_with("2 not in the library yet.")),
        "the dialog says what it found"
    );
    app.borrow_mut().accept_dialog();
    let names: Vec<String> = app
        .borrow()
        .library_vms()
        .iter()
        .map(|vm| vm.name.clone())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&"Debian".to_owned()) && names.contains(&"Fedora".to_owned()));
}

#[test]
fn the_library_is_a_tree_under_this_computer_and_closes() {
    let dir = TempDir::new().unwrap();
    let folder = bundle_elsewhere(&dir, "Debian");
    let picker = Picker::default();
    let app = Rc::new(RefCell::new(
        Vmcraft::new(Box::new(backend(&dir)), BuildInfo::UNKNOWN, false)
            .with_picker(Box::new(picker.clone())),
    ));
    app.borrow_mut().fire("vm.open");
    picker
        .answers
        .borrow_mut()
        .push((PickFor::OpenBundle, Ok(Some(folder))));
    let mut fixture = draw(Rc::clone(&app));
    assert!(
        fixture.by_label("This computer").is_some(),
        "the host's node"
    );
    assert!(fixture.by_label("Debian").is_some(), "the VM under it");
    let close = fixture
        .by_label("Close the library")
        .expect("the library's close button");
    fixture.click(&close).idle(2);
    assert!(!app.borrow().context().library_shown);
    assert!(fixture.by_label("This computer").is_none());
}
