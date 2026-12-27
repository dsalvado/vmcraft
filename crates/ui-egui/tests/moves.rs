//! The forms of moves and interchange (M7.7): Move to Another Host writes a package
//! and marks the VM moved away; Move In on a second library reads the package, shows
//! what the VM becomes there, and brings it in; Export to OVA writes an OVA, and Import
//! OVA or OVF reads it back. The VM page shows its compatibility.

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::Engine;
use engine::commands::Registry;
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use ui_egui::app::Open;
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

/// Answers each question with the path given for its purpose; a question with none
/// is cancelled.
#[derive(Default)]
struct Picker {
    answers: HashMap<PickFor, String>,
    asked: Vec<(PickFor, Pick)>,
}

impl PathPicker for Picker {
    fn ask(&mut self, purpose: PickFor, _title: &str, pick: Pick) {
        self.asked.push((purpose, pick));
    }

    fn poll(&mut self) -> Vec<(PickFor, Result<Option<String>, String>)> {
        self.asked
            .drain(..)
            .map(|(purpose, _)| (purpose, Ok(self.answers.get(&purpose).cloned())))
            .collect()
    }
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

/// An engine over a library of its own in `dir`.
fn local(dir: &Path) -> Local {
    let mut host = Host::empty(dir.join("run"));
    host.qemu_version = Some((8, 2));
    host.vm_folder = dir.join("vms");
    host.library = dir.join("library.json");
    host.networks = dir.join("networks.json");
    host.secrets = Secrets::Folder(dir.join("secrets"));
    host.logs = dir.join("logs");
    Local {
        engine: Engine::new(host),
        registry: Registry::default(),
    }
}

/// A window over `local` with `picker`, showing its first VM when it has one.
fn window(local: Local, picker: Picker) -> (Rc<RefCell<Vmcraft>>, Fixture) {
    let mut app =
        Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false).with_picker(Box::new(picker));
    app.show_vm(0);
    let app = Rc::new(RefCell::new(app));
    let mut fixture = Fixture::new({
        let app = Rc::clone(&app);
        move |ui| app.borrow_mut().ui(ui)
    });
    fixture.room(Vec2::new(1400.0, 1000.0)).idle(4);
    (app, fixture)
}

/// Lets the jobs run until `done` holds and the window says `note` (a job's end is
/// heard at the window's next look at the jobs, which a slow computer reaches later).
fn until(fixture: &mut Fixture, done: impl Fn() -> bool, note: &str) {
    for _ in 0..600 {
        fixture.advance(1.0).idle(2);
        if done() && shows(fixture, note) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("{note:?} never came: {:?}", fixture.texts());
}

fn made_vm(local: &mut Local, folder: &Path) -> PathBuf {
    let made = local
        .run(
            "vm.create",
            json!({"folder": folder, "name": "Desk", "disk-gib": 0})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    PathBuf::from(made["bundle"].as_str().unwrap())
}

#[test]
fn a_vm_moves_out_through_its_form_and_in_on_another_library() {
    let dir = TempDir::new().unwrap();
    let here = dir.path().join("here");
    let there = dir.path().join("there");
    let away = dir.path().join("usb-drive");
    for folder in [&here, &there, &away] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let mut first = local(&here);
    let bundle = made_vm(&mut first, &here);
    let (app, mut fixture) = window(first, Picker::default());

    // The VM page says what this computer gives the VM: this one has no QEMU.
    assert!(
        shows(&fixture, "This VM can't start on this computer"),
        "{:?}",
        fixture.texts()
    );
    assert!(shows(&fixture, "Blocks the start"), "{:?}", fixture.texts());

    // Move to Another Host opens its form; OK without a folder says what is missing.
    app.borrow_mut().fire("vm.move");
    fixture.idle(4);
    assert!(
        shows(&fixture, "Move Desk to Another Host"),
        "{:?}",
        fixture.texts()
    );
    app.borrow_mut().accept_dialog();
    fixture.idle(2);
    assert!(shows(&fixture, "Choose the folder the package goes to"));
    match app.borrow_mut().dialog() {
        Some(Open::MoveOut(form)) => form.folder = away.to_str().unwrap().to_owned(),
        other => panic!("not the move form: {other:?}"),
    }
    app.borrow_mut().accept_dialog();
    fixture.idle(4);
    assert!(
        shows(&fixture, "Move to Another Host: started"),
        "{:?}",
        fixture.texts()
    );
    until(
        &mut fixture,
        || bundle.join("moved.json").is_file(),
        "Moving Desk is done.",
    );
    assert!(
        shows(&fixture, "Moved to another host"),
        "{:?}",
        fixture.texts()
    );
    let package = away.join("Desk.vmcraftpkg");
    assert!(package.is_file());

    // On the other library, Move In asks for the package and reads it at once.
    let picker = Picker {
        answers: HashMap::from([(PickFor::Package, package.to_str().unwrap().to_owned())]),
        ..Picker::default()
    };
    let (other, mut fixture) = window(local(&there), picker);
    other.borrow_mut().fire("vm.move-in");
    fixture.idle(6);
    assert!(
        shows(&fixture, "Move In from Another Host"),
        "{:?}",
        fixture.texts()
    );
    assert!(
        shows(&fixture, "Desk can't start on this computer"),
        "{:?}",
        fixture.texts()
    );
    assert!(shows(&fixture, "Processor model"), "{:?}", fixture.texts());
    other.borrow_mut().accept_dialog();
    fixture.idle(4);
    assert!(
        shows(&fixture, "Move In from Another Host: started"),
        "{:?}",
        fixture.texts()
    );
    let moved_in = there.join("vms").join("Desk.vmcraft");
    until(
        &mut fixture,
        || moved_in.join("vm.json").is_file(),
        "Moving in Desk is done.",
    );

    // Back here, the move is taken back.
    app.borrow_mut().fire("vm.move-back");
    let mut fixture = Fixture::new({
        let app = Rc::clone(&app);
        move |ui| app.borrow_mut().ui(ui)
    });
    fixture.room(Vec2::new(1400.0, 1000.0)).advance(1.0).idle(4);
    assert!(!bundle.join("moved.json").exists());
}

#[test]
fn a_vm_exports_to_an_ova_that_imports_back() {
    let dir = TempDir::new().unwrap();
    let here = dir.path().join("here");
    let there = dir.path().join("there");
    let away = dir.path().join("usb-drive");
    for folder in [&here, &there, &away] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let mut first = local(&here);
    made_vm(&mut first, &here);
    let picker = Picker {
        answers: HashMap::from([(PickFor::ExportFolder, away.to_str().unwrap().to_owned())]),
        ..Picker::default()
    };
    let (app, mut fixture) = window(first, picker);

    app.borrow_mut().fire("vm.export-ovf");
    fixture.idle(4);
    assert!(
        shows(&fixture, "Export Desk to OVA"),
        "{:?}",
        fixture.texts()
    );
    assert!(
        shows(&fixture, "Stays with this VM"),
        "{:?}",
        fixture.texts()
    );
    // Browse fills the folder in.
    let browse = fixture
        .by_label("Browse…")
        .expect("the folder row has Browse");
    fixture.click(&browse).idle(4);
    match app.borrow_mut().dialog() {
        Some(Open::Export(form)) => assert_eq!(form.folder, away.to_str().unwrap()),
        other => panic!("not the export form: {other:?}"),
    }
    app.borrow_mut().accept_dialog();
    fixture.idle(4);
    let ova = away.join("Desk.ova");
    until(&mut fixture, || ova.is_file(), "Exporting Desk is done.");

    // Another library imports it: the form reads the file before anything is made.
    let picker = Picker {
        answers: HashMap::from([(PickFor::ImportOvfSource, ova.to_str().unwrap().to_owned())]),
        ..Picker::default()
    };
    let (other, mut fixture) = window(local(&there), picker);
    other.borrow_mut().fire("vm.import-ovf");
    fixture.idle(6);
    assert!(shows(&fixture, "Import a VM"), "{:?}", fixture.texts());
    assert!(
        shows(&fixture, "2 processors, 2.0 GB of memory"),
        "{:?}",
        fixture.texts()
    );
    assert!(shows(&fixture, "Linux, "), "{:?}", fixture.texts());
    match other.borrow_mut().dialog() {
        Some(Open::ImportOvf(form)) => {
            assert_eq!(form.name, "Desk");
            form.name = "Desk copy".into();
        }
        other => panic!("not the import form: {other:?}"),
    }
    other.borrow_mut().accept_dialog();
    fixture.idle(4);
    let imported = there.join("vms").join("Desk copy.vmcraft");
    until(
        &mut fixture,
        || imported.join("vm.json").is_file(),
        "Importing Desk copy is done.",
    );
}

/// File › Open on a folder another program keeps a VM in (a `.vmx`, M7.5b) opens the
/// import form already read, as Open opens such a folder in that program; importing it
/// adds the VM.
#[test]
fn opening_a_vmx_folder_offers_its_import() {
    let dir = TempDir::new().unwrap();
    let other = dir.path().join("other").join("Rescue");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        other.join("Rescue.vmx"),
        "displayName = \"Rescue\"\nguestOS = \"debian12-64\"\nnumvcpus = \"2\"\nmemsize = \"1024\"\nethernet0.present = \"TRUE\"\nethernet0.virtualDev = \"e1000\"\n",
    )
    .unwrap();
    let picker = Picker {
        answers: HashMap::from([(PickFor::OpenBundle, other.to_str().unwrap().to_owned())]),
        ..Picker::default()
    };
    let (app, mut fixture) = window(local(dir.path()), picker);
    app.borrow_mut().fire("vm.open");
    fixture.idle(6);
    assert!(shows(&fixture, "Import a VM"), "{:?}", fixture.texts());
    assert!(
        shows(&fixture, "2 processors, 1.0 GB of memory"),
        "{:?}",
        fixture.texts()
    );
    match app.borrow_mut().dialog() {
        Some(Open::ImportOvf(form)) => assert_eq!(form.name, "Rescue"),
        other => panic!("not the import form: {other:?}"),
    }
    app.borrow_mut().accept_dialog();
    fixture.idle(4);
    let imported = dir.path().join("vms").join("Rescue.vmcraft");
    until(
        &mut fixture,
        || imported.join("vm.json").is_file(),
        "Importing Rescue is done.",
    );
    // A folder with neither a VM nor a .vmx is still refused as before.
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let picker = Picker {
        answers: HashMap::from([(PickFor::OpenBundle, empty.to_str().unwrap().to_owned())]),
        ..Picker::default()
    };
    let (app, mut fixture) = window(local(dir.path()), picker);
    app.borrow_mut().fire("vm.open");
    fixture.idle(6);
    assert!(
        !matches!(app.borrow_mut().dialog(), Some(Open::ImportOvf(_))),
        "an empty folder opened the import form"
    );
}
