//! The Virtual Network Editor over a real engine: creating, changing and deleting a
//! network, each change read back from the engine's registry.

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
use ui_egui::editor::NetworkEditor;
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

/// A window over a diskless VM "Alpine"; every file the engine keeps, and the helper's
/// socket (never there), are in `dir`.
fn window(dir: &TempDir) -> Rc<RefCell<Vmcraft>> {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    let mut local = Local(Engine::new(host), Registry::default());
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

fn editor(app: &Rc<RefCell<Vmcraft>>) -> NetworkEditor {
    match app.borrow_mut().dialog() {
        Some(Open::Editor(editor)) => editor.clone(),
        other => panic!("the editor is open, not {other:?}"),
    }
}

/// Changes the open editor with `change`, then answers it with what `act` makes.
fn act(
    app: &Rc<RefCell<Vmcraft>>,
    change: impl FnOnce(&mut NetworkEditor),
    act: impl FnOnce(&NetworkEditor) -> Result<Outcome, String>,
) {
    let answer = match app.borrow_mut().dialog() {
        Some(Open::Editor(editor)) => {
            change(editor);
            act(editor)
        }
        other => panic!("the editor is open, not {other:?}"),
    };
    app.borrow_mut().answer_dialog(answer);
}

fn registry(dir: &TempDir) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.path().join("networks.json")).unwrap())
        .unwrap()
}

#[test]
fn networks_are_created_changed_and_deleted() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("edit.network-editor");
    let opened = editor(&app);
    assert!(opened.networks.is_empty() && opened.current().is_none());
    assert!(
        opened.helper_problem.is_some(),
        "the helper isn't running here"
    );
    {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1200.0, 1000.0))
            .idle(30);
        for label in ["Virtual Network Editor", "New network", "Name", "Create"] {
            assert!(fixture.by_label(label).is_some(), "{label} is shown");
        }
    }

    // A private network with a subnet; the editor comes back showing it.
    act(
        &app,
        |e| {
            e.name = "quiet".into();
            e.mode = "private".into();
            e.subnet = "10.77.0.0/24".into();
        },
        NetworkEditor::save,
    );
    let shown = editor(&app);
    assert_eq!(shown.current().unwrap().name, "quiet");
    assert_eq!(shown.subnet, "10.77.0.0/24");
    assert!(registry(&dir).to_string().contains("10.77.0.0/24"));

    // A bad subnet is refused and the editor comes back as it was.
    act(&app, |e| e.subnet = "nonsense".into(), NetworkEditor::save);
    assert_eq!(editor(&app).subnet, "nonsense");
    let notes = app.borrow().notes().to_vec();
    assert!(notes.last().unwrap().contains("subnet"), "{notes:?}");

    // Its subnet removed.
    act(&app, |e| e.subnet.clear(), NetworkEditor::save);
    assert_eq!(editor(&app).current().unwrap().subnet, None);

    // In use, it can't be deleted.
    let bundle = app.borrow().context().bundle.unwrap();
    app.borrow_mut().answer_dialog(Ok(Outcome::Closed));
    app.borrow_mut().fire("edit.network-editor");
    app.borrow_mut().answer_dialog(Ok(Outcome::Run {
        id: "vm.network".into(),
        arguments: json!({"bundle": bundle, "network": "quiet"})
            .as_object()
            .unwrap()
            .clone(),
    }));
    let in_use = editor(&app);
    assert_eq!(in_use.current().unwrap().used_by, ["Alpine"]);
    assert!(in_use.delete().unwrap_err().starts_with("Alpine uses it"));
    app.borrow_mut().answer_dialog(Ok(Outcome::Run {
        id: "vm.network".into(),
        arguments: json!({"bundle": bundle, "network": "nat"})
            .as_object()
            .unwrap()
            .clone(),
    }));

    // Deleted once the user agrees; cancelling brings the editor back.
    act(&app, |_| {}, NetworkEditor::delete);
    assert!(matches!(app.borrow_mut().dialog(), Some(Open::Confirm(_))));
    app.borrow_mut().answer_dialog(Ok(Outcome::Closed));
    assert_eq!(editor(&app).networks.len(), 1);
    act(&app, |_| {}, NetworkEditor::delete);
    app.borrow_mut().accept_dialog();
    assert!(editor(&app).networks.is_empty());
    assert!(!registry(&dir).to_string().contains("quiet"));
}
