//! Move to Another Host (M7.3) from the VM menu: a folder is asked for, the move runs
//! as a job in the status bar, and the VM ends marked moved away. Export to OVA (M7.6)
//! asks for a folder the same way.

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

/// Answers every question with the same folder.
struct Picker {
    folder: String,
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
            .map(|purpose| (purpose, Ok(Some(self.folder.clone()))))
            .collect()
    }
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

#[test]
fn move_to_another_host_asks_for_a_folder_and_moves_the_vm() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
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
    let away = dir.path().join("usb-drive");
    std::fs::create_dir(&away).unwrap();
    let mut app =
        Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false).with_picker(Box::new(Picker {
            folder: away.to_str().unwrap().to_owned(),
            asked: Vec::new(),
        }));
    app.show_vm(0);
    let app = Rc::new(RefCell::new(app));
    let mut fixture = Fixture::new({
        let app = Rc::clone(&app);
        move |ui| app.borrow_mut().ui(ui)
    });
    fixture.room(Vec2::new(1400.0, 900.0)).idle(4);

    // The VM menu's command (command buttons go to the shell, so fired as it would).
    app.borrow_mut().fire("vm.move");
    fixture.idle(4);
    let package = away.join("Desk.vmcraftpkg");
    assert!(shows(&fixture, "Moving to "), "{:?}", fixture.texts());
    // The job ends, and its last step runs at the window's next look at the jobs.
    for _ in 0..200 {
        fixture.advance(1.0).idle(2);
        if bundle.join("moved.json").is_file() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(bundle.join("moved.json").is_file());
    assert!(package.is_file());
    fixture.advance(1.0).idle(4);
    assert!(
        shows(&fixture, "Moving Desk is done."),
        "{:?}",
        fixture.texts()
    );
    assert!(
        shows(&fixture, "Moved to another host"),
        "{:?}",
        fixture.texts()
    );

    // Taking the move back makes it this host's again.
    app.borrow_mut().fire("vm.move-back");
    fixture.advance(1.0).idle(4);
    assert!(!bundle.join("moved.json").exists());
    assert!(shows(&fixture, "Powered off"), "{:?}", fixture.texts());
}

#[test]
fn export_to_ova_asks_for_a_folder_and_writes_the_ova() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    host.logs = dir.path().join("logs");
    let mut local = Local {
        engine: Engine::new(host),
        registry: Registry::default(),
    };
    local
        .run(
            "vm.create",
            json!({"folder": dir.path(), "name": "Desk", "disk-gib": 0})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let away = dir.path().join("usb-drive");
    std::fs::create_dir(&away).unwrap();
    let mut app =
        Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false).with_picker(Box::new(Picker {
            folder: away.to_str().unwrap().to_owned(),
            asked: Vec::new(),
        }));
    app.show_vm(0);
    let app = Rc::new(RefCell::new(app));
    let mut fixture = Fixture::new({
        let app = Rc::clone(&app);
        move |ui| app.borrow_mut().ui(ui)
    });
    fixture.room(Vec2::new(1400.0, 900.0)).idle(4);

    app.borrow_mut().fire("vm.export-ovf");
    fixture.idle(4);
    assert!(shows(&fixture, "Exporting to "), "{:?}", fixture.texts());
    let ova = away.join("Desk.ova");
    for _ in 0..200 {
        fixture.advance(1.0).idle(2);
        if ova.is_file() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(ova.is_file());
    fixture.advance(1.0).idle(4);
    assert!(
        shows(&fixture, "Exporting Desk is done."),
        "{:?}",
        fixture.texts()
    );
}
