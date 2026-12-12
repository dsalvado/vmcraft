//! VM > Removable Devices over a real engine, with a fake sysfs holding a USB stick and
//! no system helper: the device is listed, can't be connected, and can be set to
//! connect automatically; the status bar names shared folders.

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
use ui_egui::devices::{Holder, RemovableDevices};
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

fn window(dir: &TempDir) -> Rc<RefCell<Vmcraft>> {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    host.sysfs = dir.path().join("sys");
    let stick = host.sysfs.join("bus/usb/devices/2-1");
    std::fs::create_dir_all(&stick).unwrap();
    for (file, value) in [
        ("busnum", "2"),
        ("devnum", "5"),
        ("idVendor", "0781"),
        ("idProduct", "5583"),
        ("bDeviceClass", "00"),
        ("speed", "5000"),
        ("manufacturer", "SanDisk"),
        ("product", "Ultra Fit"),
    ] {
        std::fs::write(stick.join(file), format!("{value}\n")).unwrap();
    }
    let mut local = Local(Engine::new(host), Registry::default());
    local
        .run(
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "Desk", "disk-gib": 0})),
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

fn dialog(app: &Rc<RefCell<Vmcraft>>) -> RemovableDevices {
    match app.borrow_mut().dialog() {
        Some(Open::Devices(dialog)) => dialog.clone(),
        other => panic!("Removable Devices is open, not {other:?}"),
    }
}

#[test]
fn a_device_is_listed_and_set_to_connect_automatically() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.removable-devices");
    let opened = dialog(&app);
    assert_eq!(opened.devices.len(), 1);
    let stick = opened.devices[0].clone();
    assert_eq!(stick.name, "SanDisk Ultra Fit");
    assert_eq!(stick.holder, Holder::Nobody);
    assert_eq!(stick.allowed, None, "no helper to ask");
    assert!(
        opened
            .allowed_unknown
            .as_deref()
            .unwrap()
            .contains("host.setup"),
        "{:?}",
        opened.allowed_unknown
    );
    let fixture = {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1200.0, 1000.0))
            .idle(30);
        fixture
    };
    for label in ["Removable Devices for Desk", "Connect 2-1 automatically"] {
        assert!(fixture.by_label(label).is_some(), "{label} is shown");
    }
    drop(fixture);

    // The VM is shut down: connecting says so, and the dialog stays.
    let refused = opened.connect(&stick);
    app.borrow_mut().answer_dialog(refused);
    assert!(matches!(app.borrow_mut().dialog(), Some(Open::Devices(_))));

    // Connect automatically: a rule, and the dialog comes back read afresh.
    let asked = opened.set_auto(&stick, true);
    app.borrow_mut().answer_dialog(asked);
    let again = dialog(&app);
    assert!(again.devices[0].auto_connect);
    let bundle = app.borrow().context().bundle.unwrap();
    let spec: Value = serde_json::from_str(
        &std::fs::read_to_string(std::path::Path::new(&bundle).join("vm.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        spec["usb"],
        json!([{"vendor": "0781", "product": "5583", "label": "SanDisk Ultra Fit",
                "auto_connect": true}])
    );
    let asked = again.set_auto(&again.devices[0], false);
    app.borrow_mut().answer_dialog(asked);
    assert!(!dialog(&app).devices[0].auto_connect);

    // A shared folder shows in the status bar.
    let folder = dir.path().join("docs");
    std::fs::create_dir(&folder).unwrap();
    app.borrow_mut()
        .answer_dialog(Ok(ui_egui::dialogs::Outcome::Run {
            id: "vm.share-add".into(),
            arguments: args(json!({"bundle": bundle, "host-path": folder})),
        }));
    assert_eq!(app.borrow().devices_line().as_deref(), Some("Shared: docs"));
}
