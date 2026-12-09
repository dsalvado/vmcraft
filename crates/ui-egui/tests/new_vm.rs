//! New Virtual Machine over a real engine: the form's defaults come from the host, a
//! request the engine refuses brings the form back as it was, and a made VM opens in
//! its tab.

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
use serde_json::{Map, Value};
use tempfile::TempDir;
use ui_egui::app::Open;
use ui_egui::backend::Backend;
use ui_egui::new_vm::{NewVmForm, Source};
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

/// A window over an empty library; every file the engine keeps is in `dir`, and new
/// VMs go in `dir/run/vms` (the host's default folder there).
fn window(dir: &TempDir) -> Rc<RefCell<Vmcraft>> {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    Rc::new(RefCell::new(Vmcraft::new(
        Box::new(Local(Engine::new(host), Registry::default())),
        BuildInfo::UNKNOWN,
        false,
    )))
}

fn form(app: &Rc<RefCell<Vmcraft>>) -> NewVmForm {
    match app.borrow_mut().dialog() {
        Some(Open::NewVm(form)) => form.clone(),
        other => panic!("New Virtual Machine is open, not {other:?}"),
    }
}

fn fill(app: &Rc<RefCell<Vmcraft>>, change: impl FnOnce(&mut NewVmForm)) {
    match app.borrow_mut().dialog() {
        Some(Open::NewVm(form)) => change(form),
        other => panic!("New Virtual Machine is open, not {other:?}"),
    }
}

#[test]
fn a_vm_is_made_from_the_form() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.create");
    let opened = form(&app);
    assert_eq!(
        opened.folder,
        dir.path().join("run").join("vms").to_string_lossy()
    );
    assert!(!opened.cloud_init, "cloud-init is asked for, never assumed");
    {
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture.room(Vec2::new(1200.0, 1200.0)).idle(30);
        for label in [
            "New Virtual Machine",
            "Name",
            "Folder",
            "An installer image",
        ] {
            assert!(fixture.by_label(label).is_some(), "{label} is shown");
        }
    }

    // A disk image that isn't there: refused, and the form comes back as it was.
    fill(&app, |f| {
        f.name = "Cloud".into();
        f.source = Source::DiskImage;
        f.image = dir.path().join("missing.qcow2").to_string_lossy().into();
        f.cloud_init = true;
        f.guest_user = "tester".into();
    });
    app.borrow_mut().accept_dialog();
    let back = form(&app);
    assert_eq!(
        (back.name.as_str(), back.guest_user.as_str()),
        ("Cloud", "tester")
    );
    assert!(!app.borrow().notes().is_empty());

    // Without a disk, which needs no qemu-img: made, and shown in its tab.
    fill(&app, |f| {
        f.name = "Plain".into();
        f.source = Source::Empty;
        f.disk_gib = "0".into();
    });
    app.borrow_mut().accept_dialog();
    let notes = app.borrow().notes().to_vec();
    assert!(app.borrow_mut().dialog().is_none(), "{notes:?}");
    let bundle = app.borrow().context().bundle.unwrap();
    assert!(bundle.starts_with(&*dir.path().join("run").join("vms").to_string_lossy()));
    assert!(
        !std::path::Path::new(&bundle).join("cloud-init").exists(),
        "no seed"
    );
}
