//! Settings › Hardware's Add Hardware and Remove (HW.5) over a real engine: CD/DVD
//! drives and network adapters added and removed through the dialog, the device list
//! following; a disk's Expand and Remove ask for the right commands. With qemu-img on
//! this computer, an ignored test adds, expands and removes a real disk.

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
use ui_egui::settings::{NetworkSettings, Pane};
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

/// A window over VM "Alpine" (with a 1 GiB disk when `qemu_img`), files in `dir`.
fn window(dir: &TempDir, qemu_img: bool) -> Rc<RefCell<Vmcraft>> {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    if qemu_img {
        host.qemu_img = engine::host::find_program("qemu-img");
    }
    let mut local = Local(Engine::new(host), Registry::default());
    local
        .run(
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "Alpine",
                         "disk-gib": if qemu_img { 1 } else { 0 }})),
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

fn settings(app: &Rc<RefCell<Vmcraft>>) -> NetworkSettings {
    match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => (**settings).clone(),
        other => panic!("Settings is open, not {other:?}"),
    }
}

fn act(
    app: &Rc<RefCell<Vmcraft>>,
    change: impl FnOnce(&mut NetworkSettings),
    act: impl FnOnce(&NetworkSettings) -> Result<Outcome, String>,
) {
    let answer = match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => {
            change(settings);
            act(settings)
        }
        other => panic!("Settings is open, not {other:?}"),
    };
    app.borrow_mut().answer_dialog(answer);
}

fn labels(app: &Rc<RefCell<Vmcraft>>) -> Vec<String> {
    settings(app)
        .panes()
        .iter()
        .map(|(_, entry)| entry.label.clone())
        .collect()
}

fn spec(app: &Rc<RefCell<Vmcraft>>) -> Value {
    let bundle = app.borrow().context().bundle.unwrap();
    let text = std::fs::read_to_string(std::path::Path::new(&bundle).join("vm.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn hardware_is_added_and_removed_from_settings() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir, false);
    app.borrow_mut().fire("vm.settings");
    {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1300.0, 1000.0))
            .idle(20);
        for label in ["Add Hardware…", "Remove"] {
            assert!(fixture.by_label(label).is_some(), "{label} is shown");
        }
    }
    // Add Hardware is listed and shown, with its kinds.
    match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => settings.start_adding(),
        other => panic!("{other:?}"),
    }
    assert_eq!(settings(&app).pane(), Some(Pane::Add));
    {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1300.0, 1000.0))
            .idle(20);
        for label in [
            "Hard disk",
            "CD/DVD drive",
            "Network adapter",
            "Size (GiB)",
            "Add",
        ] {
            assert!(fixture.by_label(label).is_some(), "{label} is shown");
        }
    }
    let disk = settings(&app).add_device().unwrap();
    match disk {
        Outcome::Run { id, arguments } => {
            assert_eq!(id, "vm.disk-add");
            assert_eq!(arguments["size-gib"], 16);
        }
        other => panic!("{other:?}"),
    }

    // A CD/DVD drive and a network adapter, through the engine.
    let drives = spec(&app)["cdroms"].as_array().unwrap().len();
    act(
        &app,
        |s| {
            s.start_adding();
            s.add.kind = "cdrom".into();
        },
        NetworkSettings::add_device,
    );
    assert_eq!(spec(&app)["cdroms"].as_array().unwrap().len(), drives + 1);
    act(
        &app,
        |s| {
            s.start_adding();
            s.add.kind = "nic".into();
            s.add.network = "disconnected".into();
        },
        NetworkSettings::add_device,
    );
    let nics = spec(&app)["nics"].as_array().unwrap().clone();
    assert_eq!(nics.len(), 2);
    assert_eq!(nics[1]["network"]["mode"], "disconnected");
    let listed = labels(&app);
    assert!(
        listed.iter().any(|l| l == "Network adapter 2"),
        "{listed:?}"
    );
    assert!(!listed.iter().any(|l| l == "Add Hardware"), "Add is done");

    // Remove the adapter shown.
    act(
        &app,
        |s| s.show_pane(Pane::Adapter(1)),
        NetworkSettings::remove_shown,
    );
    assert_eq!(spec(&app)["nics"].as_array().unwrap().len(), 1);
    // A bad size is refused in the dialog.
    let mut bad = settings(&app);
    bad.start_adding();
    bad.add.size_gib = "lots".into();
    assert!(bad.add_device().unwrap_err().contains("whole number"));
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn a_disk_is_added_expanded_and_removed_from_settings() {
    if engine::host::find_program("qemu-img").is_none() {
        eprintln!("qemu-img is not installed: skipped");
        return;
    }
    let dir = TempDir::new().unwrap();
    let app = window(&dir, true);
    app.borrow_mut().fire("vm.settings");
    act(
        &app,
        |s| {
            s.start_adding();
            s.add.size_gib = "2".into();
            s.add.bus = "sata".into();
        },
        NetworkSettings::add_device,
    );
    let disks = spec(&app)["disks"].as_array().unwrap().clone();
    assert_eq!(disks.len(), 2);
    assert_eq!(disks[1]["bus"], "sata");
    let back = settings(&app);
    assert_eq!(back.disks.len(), 2);
    assert_eq!(back.disks[1].size_bytes, Some(2 << 30));

    // Expanded from its pane; a smaller size is refused in the dialog.
    act(
        &app,
        |s| {
            s.show_pane(Pane::Disk(1));
            s.grow_text = "1".into();
        },
        |s| {
            assert!(s.grow_disk(1).unwrap_err().contains("never shrink"));
            Err("refused".into())
        },
    );
    act(
        &app,
        |s| {
            s.show_pane(Pane::Disk(1));
            s.grow_text = "3".into();
        },
        |s| s.grow_disk(1),
    );
    let back = settings(&app);
    assert_eq!(back.pane(), Some(Pane::Disk(1)), "back on the disk");
    assert_eq!(back.disks[1].size_bytes, Some(3 << 30));

    // UI.9: Compact is offered on the disk shown, for that disk.
    {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1300.0, 1000.0))
            .idle(20);
        assert!(fixture.by_label("Compact").is_some(), "Compact is shown");
    }
    match settings(&app).compact_disk(1).unwrap() {
        Outcome::Run { id, arguments } => {
            assert_eq!(id, "vm.disk-compact");
            assert_eq!(arguments["disk"], back.disks[1].id);
        }
        other => panic!("{other:?}"),
    }

    // Removed with its image.
    let image = std::path::Path::new(&app.borrow().context().bundle.unwrap())
        .join(back.disks[1].file.clone());
    assert!(image.exists());
    act(
        &app,
        |s| {
            s.show_pane(Pane::Disk(1));
            s.delete_image = true;
        },
        NetworkSettings::remove_shown,
    );
    assert_eq!(spec(&app)["disks"].as_array().unwrap().len(), 1);
    assert!(!image.exists());
}
