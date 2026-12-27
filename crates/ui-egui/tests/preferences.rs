//! M9.8: Edit > Preferences and File > Configure Auto Start VMs over a real engine in a
//! temporary folder (no system helper), and Power On and Connect over canned answers.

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

struct Local(Engine, Registry);

impl Backend for Local {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.1.describe())
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        self.1
            .run(&mut self.0, id, arguments)
            .map_err(|e| e.to_string())
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn engine(dir: &TempDir) -> Local {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.netd_socket = dir.path().join("netd.sock");
    Local(Engine::new(host), Registry::default())
}

fn window(local: Local) -> (Rc<RefCell<Vmcraft>>, Fixture) {
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(local),
        BuildInfo::UNKNOWN,
        false,
    )));
    let shown = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1400.0, 1100.0)).idle(3);
    (app, fixture)
}

/// Clicks the widget labelled `label`.
fn press(fixture: &mut Fixture, label: &str) {
    let target = fixture
        .by_label(label)
        .unwrap_or_else(|| panic!("{label} is shown"));
    fixture.click(&target);
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

fn preferences(app: &Rc<RefCell<Vmcraft>>) -> ui_egui::preferences::Preferences {
    match app.borrow_mut().dialog() {
        Some(Open::Preferences(dialog)) => (**dialog).clone(),
        other => panic!("Preferences is open, not {other:?}"),
    }
}

#[test]
fn preferences_changes_the_image_folder_and_says_what_it_can_t_set() {
    let dir = TempDir::new().unwrap();
    let (app, mut fixture) = window(engine(&dir));
    app.borrow_mut().fire("edit.preferences");
    fixture.idle(3);
    assert!(shows(&fixture, "Downloaded OS images"));
    assert!(shows(&fixture, "(the default)"));
    assert!(shows(&fixture, "0 images downloaded"));

    // Another folder: the engine keeps images there, and Preferences comes back on the
    // same page saying so.
    let elsewhere = dir.path().join("big-disk/images");
    if let Some(Open::Preferences(dialog)) = app.borrow_mut().dialog() {
        dialog.new_folder = elsewhere.display().to_string();
    }
    press(&mut fixture, "Use This Folder");
    fixture.idle(3);
    let now = preferences(&app);
    assert!(now.chosen, "{now:?}");
    assert_eq!(now.folder, elsewhere.display().to_string());
    assert!(shows(
        &fixture,
        &format!("Kept in {}.", elsewhere.display())
    ));
    press(&mut fixture, "Use the Default Folder");
    fixture.idle(3);
    assert!(!preferences(&app).chosen);

    // With no system helper, the isolation settings say why they can't be set.
    press(&mut fixture, "Isolation");
    fixture.idle(3);
    assert_eq!(preferences(&app).page, ui_egui::preferences::ISOLATION);
    assert!(shows(&fixture, "Can't be set here"));
    assert!(fixture.by_label("Allow").is_none());

    press(&mut fixture, "Guest Tools");
    fixture.idle(3);
    assert!(shows(&fixture, "virtio-win"));
    // A file that isn't a virtio-win ISO is refused, and the dialog stays.
    let fake = dir.path().join("fake.iso");
    std::fs::write(&fake, b"not an ISO").unwrap();
    if let Some(Open::Preferences(dialog)) = app.borrow_mut().dialog() {
        dialog.virtio_path = fake.display().to_string();
    }
    press(&mut fixture, "Use This ISO");
    fixture.idle(3);
    assert!(matches!(
        app.borrow_mut().dialog(),
        Some(Open::Preferences(_))
    ));
}

#[test]
fn configure_auto_start_sets_the_order_of_the_library_s_vms() {
    let dir = TempDir::new().unwrap();
    let mut local = engine(&dir);
    for name in ["Db", "Web"] {
        local
            .run(
                "vm.create",
                &args(json!({"folder": dir.path(), "name": name, "disk-gib": 0})),
            )
            .unwrap();
    }
    let (app, mut fixture) = window(local);
    app.borrow_mut().fire("file.autostart");
    fixture.idle(3);
    assert!(shows(&fixture, "None yet"));
    // Add both, then put Web first.
    press(&mut fixture, "Add");
    fixture.idle(2);
    press(&mut fixture, "Add");
    fixture.idle(2);
    press(&mut fixture, "Move Web Up");
    fixture.idle(2);
    press(&mut fixture, "OK");
    fixture.idle(3);
    assert!(app.borrow_mut().dialog().is_none());
    let plan = engine(&dir).run("host.autostart", &Map::new()).unwrap();
    let names: Vec<&str> = plan["vms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|vm| vm["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Web", "Db"]);

    // Taking one out turns it off; the other keeps its place.
    app.borrow_mut().fire("file.autostart");
    fixture.idle(3);
    press(&mut fixture, "Don't Start Web");
    fixture.idle(2);
    press(&mut fixture, "OK");
    fixture.idle(3);
    let plan = engine(&dir).run("host.autostart", &Map::new()).unwrap();
    assert_eq!(plan["vms"].as_array().unwrap().len(), 1);
    assert_eq!(plan["vms"][0]["name"], "Db");
}

/// Canned answers: one VM, which starts, and whose guest answers on the third ask.
struct Canned {
    asked: Rc<RefCell<Vec<(String, bool)>>>,
    connects: usize,
}

impl Backend for Canned {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(Registry::default().describe())
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        let terminal = arguments.get("terminal").and_then(Value::as_bool) == Some(true);
        self.asked.borrow_mut().push((id.to_owned(), terminal));
        match id {
            "library.list" => Ok(json!({"vms": [{"bundle": "/vms/Lab.vmcraft", "name": "Lab",
                "id": "x", "present": true, "template": false, "running": false}]})),
            "vm.power-on-connect" => Ok(json!({"id": "x", "pid": 1, "connect": "ssh"})),
            "vm.connect" => {
                self.connects += 1;
                if self.connects < 3 {
                    Ok(
                        json!({"ready": false, "protocol": "ssh", "hint": "Waiting for an address."}),
                    )
                } else {
                    Ok(json!({"ready": true, "protocol": "ssh", "command_line": "ssh lab"}))
                }
            }
            _ => Err("not in this test".into()),
        }
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

#[test]
fn power_on_and_connect_connects_once_the_guest_answers() {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let backend = Canned {
        asked: Rc::clone(&asked),
        connects: 0,
    };
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(backend),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    let shown = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1400.0, 1000.0)).idle(2);
    app.borrow_mut().fire("vm.power-on-connect");
    fixture.idle(2);
    assert_eq!(app.borrow().connecting(), ["Lab"]);
    for _ in 0..4 {
        fixture.advance(2.5);
        fixture.idle(1);
    }
    assert!(app.borrow().connecting().is_empty());
    let connects: Vec<bool> = asked
        .borrow()
        .iter()
        .filter(|(id, _)| id == "vm.connect")
        .map(|(_, terminal)| *terminal)
        .collect();
    // Asked without opening anything until ready, then once more to open the terminal.
    assert_eq!(connects, [false, false, false, true]);
}
