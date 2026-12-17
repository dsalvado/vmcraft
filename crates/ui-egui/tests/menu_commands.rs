//! Commands the engine had before the app showed them: File › Import VM Folder,
//! VM › Check Files, VM › Open VM Log Folder and Help › Open Log Folder.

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
use egui::Vec2;
use engine::Engine;
use engine::commands::Registry;
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use ui_egui::backend::{Backend, PathPicker, Pick, PickFor};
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

/// Answers Import VM Folder's two questions: the bundle, then where it goes.
struct Picker {
    source: String,
    destination: String,
    asked: Vec<PickFor>,
}

impl PathPicker for Picker {
    fn ask(&mut self, purpose: PickFor, _title: &str, pick: Pick) {
        assert_eq!(pick, Pick::Folder);
        self.asked.push(purpose);
    }

    fn poll(&mut self) -> Vec<(PickFor, Result<Option<String>, String>)> {
        self.asked
            .drain(..)
            .map(|purpose| {
                let folder = match purpose {
                    PickFor::ImportSource => self.source.clone(),
                    PickFor::ImportDestination => self.destination.clone(),
                    other => panic!("asked for {other:?}"),
                };
                (purpose, Ok(Some(folder)))
            })
            .collect()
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
    host
}

#[test]
fn import_check_files_and_the_log_folders_work_from_the_menus() {
    // A VM made by another library, as on a drive brought from another computer.
    let elsewhere = TempDir::new().unwrap();
    let mut other = Local {
        engine: Engine::new(host(elsewhere.path())),
        registry: Registry::default(),
    };
    let made = other
        .run(
            "vm.create",
            json!({"folder": elsewhere.path(), "name": "Desk", "disk-gib": 0})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let source = PathBuf::from(made["bundle"].as_str().unwrap());

    let dir = TempDir::new().unwrap();
    let destination = dir.path().join("vms");
    std::fs::create_dir(&destination).unwrap();
    let local = Local {
        engine: Engine::new(host(dir.path())),
        registry: Registry::default(),
    };
    let app =
        Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false).with_picker(Box::new(Picker {
            source: source.to_str().unwrap().to_owned(),
            destination: destination.to_str().unwrap().to_owned(),
            asked: Vec::new(),
        }));
    let app = Rc::new(RefCell::new(app));
    let mut fixture = Fixture::new({
        let app = Rc::clone(&app);
        move |ui| app.borrow_mut().ui(ui)
    });
    fixture.room(Vec2::new(1400.0, 900.0)).idle(4);

    // File › Import VM Folder asks for both folders, copies the VM and shows it.
    app.borrow_mut().fire("vm.import");
    fixture.idle(4);
    fixture.idle(4);
    let copied = destination.join(source.file_name().unwrap());
    assert!(copied.join("vm.json").is_file(), "{:?}", fixture.texts());
    assert!(
        shows(&fixture, "Import VM Folder: done."),
        "{:?}",
        fixture.texts()
    );
    assert!(shows(&fixture, "Desk"), "{:?}", fixture.texts());

    // VM › Check Files says what it checked.
    app.borrow_mut().fire("vm.verify");
    fixture.idle(4);
    assert!(
        shows(&fixture, "The VM's files are all there and readable"),
        "{:?}",
        fixture.texts()
    );

    // VM › Open VM Log Folder: a VM never started has none yet, and says so.
    app.borrow_mut().fire("vm.log-folder");
    fixture.idle(4);
    assert!(
        shows(&fixture, "There are no logs yet"),
        "{:?}",
        fixture.texts()
    );

    // Help › Open Log Folder asks the file manager to show vmcraft's log folder.
    std::fs::create_dir_all(dir.path().join("logs")).unwrap();
    app.borrow_mut().fire("log.folder");
    fixture.idle(4);
    assert!(!shows(&fixture, "not handled yet"), "{:?}", fixture.texts());
}
