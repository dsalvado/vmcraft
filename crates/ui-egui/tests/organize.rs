//! Organizing the library (UI.2): its right-click menu, search and filter, favorites
//! listed first, Rename and Delete from Disk.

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

use craft::ui::testing::{Fixture, pointer};
use egui::{Event, Key, Modifiers, Vec2};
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
    host.qemu_img = Some("/bin/false".into());
    host
}

/// Two shut-down VMs, Desk and Build (Build marked as a favorite when `favorite`),
/// with no tab open. Returns Build's bundle.
fn setup(dir: &TempDir, favorite: bool) -> (Rc<RefCell<Vmcraft>>, Fixture, PathBuf) {
    let mut local = Local {
        engine: Engine::new(host(dir.path())),
        registry: Registry::default(),
    };
    let mut made = Vec::new();
    for name in ["Desk", "Build"] {
        let vm = local
            .run(
                "vm.create",
                json!({"folder": dir.path(), "name": name, "disk-gib": 0})
                    .as_object()
                    .unwrap(),
            )
            .unwrap();
        made.push(PathBuf::from(vm["bundle"].as_str().unwrap()));
    }
    let build = made.pop().unwrap();
    if favorite {
        local
            .run(
                "library.favorite",
                json!({"bundle": build}).as_object().unwrap(),
            )
            .unwrap();
    }
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(local),
        BuildInfo::UNKNOWN,
        false,
    )));
    let mut fixture = Fixture::new({
        let app = Rc::clone(&app);
        move |ui| app.borrow_mut().ui(ui)
    });
    fixture.commands(app.borrow_mut().command_input());
    fixture.room(Vec2::new(1400.0, 1000.0)).idle(4);
    (app, fixture, build)
}

/// The VMs' names as drawn, top to bottom.
fn listed(fixture: &Fixture) -> Vec<String> {
    let mut rows: Vec<_> = fixture
        .texts()
        .iter()
        .filter(|t| t.text == "Desk" || t.text == "Build")
        .map(|t| (t.rect.top(), t.text.clone()))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, text)| text).collect()
}

/// Shows the tab of the VM named `name`.
fn show(app: &Rc<RefCell<Vmcraft>>, name: &str) {
    let at = app
        .borrow()
        .library_vms()
        .iter()
        .position(|vm| vm.name == name)
        .unwrap();
    app.borrow_mut().show_vm(at);
}

#[test]
fn a_right_click_shows_the_vm_menu_for_that_vm() {
    let dir = TempDir::new().unwrap();
    let (app, mut fixture, build) = setup(&dir, false);
    assert!(!shows(&fixture, "Delete from Disk"), "no menu yet");
    let at = fixture.by_label("Build").expect("Build's row").center();
    fixture
        .frame(vec![Event::PointerMoved(at)])
        .frame(vec![pointer::secondary(at, true)])
        .frame(vec![pointer::secondary(at, false)])
        .idle(2);
    for words in [
        "Rename",
        "Open VM Folder",
        "Mark as Favorite",
        "Delete from Disk",
    ] {
        assert!(shows(&fixture, words), "{words}: {:?}", fixture.texts());
    }
    assert_eq!(
        app.borrow().context().bundle.as_deref(),
        Some(build.to_str().unwrap()),
        "the menu acts on the VM clicked"
    );
}

#[test]
fn favorites_are_listed_first() {
    let dir = TempDir::new().unwrap();
    let (_app, fixture, _) = setup(&dir, false);
    assert_eq!(listed(&fixture), ["Desk", "Build"]);
    let dir = TempDir::new().unwrap();
    let (_app, fixture, _) = setup(&dir, true);
    assert_eq!(listed(&fixture), ["Build", "Desk"]);
    assert!(shows(&fixture, "favorite"), "{:?}", fixture.texts());
}

#[test]
fn mark_as_favorite_toggles() {
    let dir = TempDir::new().unwrap();
    let (app, mut fixture, _) = setup(&dir, false);
    show(&app, "Build");
    app.borrow_mut().fire("library.favorite");
    fixture.idle(2);
    assert!(app.borrow().context().favorite);
    assert_eq!(listed(&fixture)[0], "Build");
    app.borrow_mut().fire("library.favorite");
    assert!(!app.borrow().context().favorite);
}

#[test]
fn the_search_and_the_filter_narrow_the_library() {
    let dir = TempDir::new().unwrap();
    let (_app, mut fixture, _) = setup(&dir, true);
    let search = fixture
        .by_label("Search the library")
        .expect("the search field");
    fixture.click(&search);
    fixture.type_text("des").idle(2);
    assert_eq!(listed(&fixture), ["Desk"]);
    fixture.type_text("x").idle(2);
    assert!(shows(&fixture, "No VM matches"), "{:?}", fixture.texts());
    for _ in 0..4 {
        fixture.key(Key::Backspace, Modifiers::NONE);
    }
    fixture.idle(2);
    assert_eq!(listed(&fixture), ["Build", "Desk"]);
    let favorites = fixture.by_label("Favorites").expect("the Favorites filter");
    fixture.click(&favorites).idle(2);
    assert_eq!(listed(&fixture), ["Build"]);
}

#[test]
fn rename_asks_for_the_new_name() {
    let dir = TempDir::new().unwrap();
    let (app, mut fixture, build) = setup(&dir, false);
    show(&app, "Build");
    app.borrow_mut().fire("vm.rename");
    fixture.idle(2);
    assert!(shows(&fixture, "Rename Build"), "{:?}", fixture.texts());
    let field = fixture.by_label("New name").expect("the name field");
    fixture.click(&field);
    for _ in 0..5 {
        fixture.key(Key::Backspace, Modifiers::NONE);
    }
    fixture.type_text("Builder").idle(1);
    app.borrow_mut().accept_dialog();
    fixture.idle(2);
    let spec = std::fs::read_to_string(build.join("vm.json")).unwrap();
    assert!(spec.contains("\"name\": \"Builder\""), "{spec}");
    assert!(build.is_dir(), "the folder keeps its name");
    assert!(
        app.borrow()
            .library_vms()
            .iter()
            .any(|vm| vm.name == "Builder"),
        "the library follows"
    );
}

#[test]
fn delete_from_disk_asks_first_then_closes_the_tab() {
    let dir = TempDir::new().unwrap();
    let (app, mut fixture, build) = setup(&dir, false);
    show(&app, "Build");
    app.borrow_mut().fire("vm.delete");
    fixture.idle(2);
    assert!(
        shows(&fixture, "Delete Build from the disk?"),
        "{:?}",
        fixture.texts()
    );
    assert!(build.is_dir(), "nothing goes before the answer");
    let delete = fixture.by_label("Delete").expect("the Delete button");
    fixture.click(&delete).idle(2);
    assert!(!build.exists());
    assert_eq!(app.borrow().context().bundle, None, "its tab closed");
    assert_eq!(listed(&fixture), ["Desk"]);
}
