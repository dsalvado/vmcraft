//! Snapshots, clones and templates in the window, over a real engine: the Take Snapshot
//! dialog, the Snapshot Manager, the Clone wizard and the template badge.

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
use ui_egui::dialogs::Outcome;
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

/// A window over a library in `dir` holding one diskless VM, "Alpine", whose tab is open.
fn window(dir: &TempDir) -> Rc<RefCell<Vmcraft>> {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library");
    // The VM has no disks, so nothing runs it; `false` fails loudly if anything does.
    host.qemu_img = Some("/bin/false".into());
    let mut local = Local {
        engine: Engine::new(host),
        registry: Registry::default(),
    };
    local
        .run(
            "vm.create",
            json!({"folder": dir.path(), "name": "Alpine", "disk-gib": 0})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(local),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    app
}

/// Draws `app` until it settles and returns what was drawn.
fn draw(app: &Rc<RefCell<Vmcraft>>) -> Fixture {
    let app = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| app.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1200.0, 800.0)).idle(30);
    fixture
}

fn take(app: &Rc<RefCell<Vmcraft>>, name: &str) {
    app.borrow_mut().fire("vm.snapshot");
    match app.borrow_mut().dialog() {
        Some(Open::Take(take)) => name.clone_into(&mut take.name),
        other => panic!("Take Snapshot is open, not {other:?}"),
    }
    app.borrow_mut().accept_dialog();
    let notes = app.borrow().notes().to_vec();
    assert_eq!(
        notes.last().map(String::as_str),
        Some("Take Snapshot: done."),
        "{notes:?}"
    );
}

fn manager_rows(app: &Rc<RefCell<Vmcraft>>) -> Vec<String> {
    match app.borrow_mut().dialog() {
        Some(Open::Manager(manager)) => {
            assert_eq!(manager.error, None);
            manager.rows.iter().map(|row| row.name.clone()).collect()
        }
        other => panic!("the Snapshot Manager is open, not {other:?}"),
    }
}

#[test]
fn snapshots_are_taken_and_listed_in_the_manager() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    take(&app, "Installed");
    assert!(app.borrow_mut().dialog().is_none(), "the dialog closes");
    take(&app, "Updated");

    app.borrow_mut().fire("vm.snapshot-manager");
    assert_eq!(
        manager_rows(&app),
        ["Installed", "Updated", "You are here"],
        "the tree, in order, ends where the VM is"
    );
    let fixture = draw(&app);
    assert!(fixture.by_label("Snapshots of Alpine").is_some());
    assert!(fixture.by_label("Updated").is_some());

    // Take from the manager comes back to it, with the new snapshot listed.
    app.borrow_mut().manager_action(Outcome::Take);
    match app.borrow_mut().dialog() {
        Some(Open::Take(take)) => "Configured".clone_into(&mut take.name),
        other => panic!("Take Snapshot is open, not {other:?}"),
    }
    app.borrow_mut().accept_dialog();
    assert_eq!(
        manager_rows(&app),
        ["Installed", "Updated", "Configured", "You are here"]
    );
}

#[test]
fn the_manager_reverts_and_deletes_after_asking() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    take(&app, "Installed");
    take(&app, "Updated");
    app.borrow_mut().fire("vm.snapshot-manager");
    let (installed, updated) = match app.borrow_mut().dialog() {
        Some(Open::Manager(manager)) => (
            manager.rows[0].id.clone().unwrap(),
            manager.rows[1].id.clone().unwrap(),
        ),
        other => panic!("the Snapshot Manager is open, not {other:?}"),
    };

    app.borrow_mut().manager_action(Outcome::Delete {
        id: updated,
        name: "Updated".into(),
    });
    match app.borrow_mut().dialog() {
        Some(Open::Confirm(confirm)) => assert_eq!(confirm.title, "Delete Updated?"),
        other => panic!("a confirmation is open, not {other:?}"),
    }
    app.borrow_mut().accept_dialog();
    assert_eq!(manager_rows(&app), ["Installed", "You are here"]);

    app.borrow_mut().manager_action(Outcome::Revert {
        id: installed,
        name: "Installed".into(),
    });
    app.borrow_mut().accept_dialog();
    assert_eq!(manager_rows(&app), ["Installed", "You are here"]);
}

#[test]
fn a_template_is_badged_and_only_cloned() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.make-template");
    assert!(matches!(app.borrow_mut().dialog(), Some(Open::Template(_))));
    app.borrow_mut().accept_dialog();

    let context = app.borrow().context();
    assert!(context.template);
    let commands = app.borrow().commands().clone();
    assert!(commands.state("vm.power-on", &context).is_err());
    assert!(commands.state("vm.snapshot", &context).is_err());
    assert!(commands.state("vm.clone", &context).is_ok());
    assert!(commands.state("template.to-vm", &context).is_ok());
    let fixture = draw(&app);
    // The library lists it with "template" at the end of its row.
    assert!(fixture.by_label("Alpine").is_some());
    assert!(
        fixture.texts().iter().any(|run| run.text == "template"),
        "the row says template"
    );
}

#[test]
fn a_full_clone_opens_in_its_own_tab() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.clone");
    match app.borrow_mut().dialog() {
        Some(Open::Clone(form)) => {
            assert_eq!(form.name, "Clone of Alpine");
            "Alpine 2".clone_into(&mut form.name);
            form.linked = false;
        }
        other => panic!("the Clone wizard is open, not {other:?}"),
    }
    app.borrow_mut().accept_dialog();
    assert!(app.borrow_mut().dialog().is_none());
    let fixture = draw(&app);
    assert!(fixture.by_label("Alpine 2").is_some());
    let bundle = app.borrow().context().bundle.unwrap();
    assert!(bundle.ends_with("Alpine 2.vmcraft"), "{bundle}");
}

#[test]
fn a_clone_form_with_a_bad_name_stays_open() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.clone");
    match app.borrow_mut().dialog() {
        Some(Open::Clone(form)) => form.name.clear(),
        other => panic!("the Clone wizard is open, not {other:?}"),
    }
    app.borrow_mut().accept_dialog();
    assert!(matches!(app.borrow_mut().dialog(), Some(Open::Clone(_))));
}
