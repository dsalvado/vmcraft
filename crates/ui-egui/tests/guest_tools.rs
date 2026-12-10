//! The summary page's Guest tools panel: the badge, Install Guest Tools while the tools
//! are missing, the install's progress read again every few seconds, and Update Guest
//! Tools when they are out of date; Use Virtio Devices once the drivers are in.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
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
use engine::commands::Registry;
use serde_json::{Map, Value, json};
use ui_egui::backend::Backend;
use ui_egui::{BuildInfo, Vmcraft};

const BUNDLE: &str = "/vms/Web.vmcraft";

/// What the engine says, as the test sets it, and what it was asked.
struct Guest {
    tools: Value,
    install: Result<Value, String>,
    installs: usize,
    reads: usize,
    chosen: usize,
}

struct Canned {
    described: Value,
    guest: Rc<RefCell<Guest>>,
}

impl Backend for Canned {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.described.clone())
    }

    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        let mut guest = self.guest.borrow_mut();
        match id {
            "library.list" => Ok(json!({"vms": [{"bundle": BUNDLE, "name": "Web",
                                                 "running": true, "present": true}]})),
            "vm.status" => Ok(json!({"running": true, "state": "running"})),
            "vm.addresses" => Ok(json!({"running": true, "adapters": []})),
            "vm.tools" => {
                assert_eq!(arguments["bundle"], BUNDLE);
                guest.reads += 1;
                Ok(guest.tools.clone())
            }
            "vm.install-tools" => {
                guest.installs += 1;
                guest.install.clone()
            }
            "vm.use-virtio-devices" => {
                assert_eq!(arguments["bundle"], BUNDLE);
                guest.chosen += 1;
                guest.tools["virtio_devices"] = json!("pending");
                Ok(json!({"virtio_at_next_start": true}))
            }
            other => Err(format!("{other} isn't canned")),
        }
    }

    fn place(&self) -> String {
        "this test".into()
    }
}

fn window(guest: &Rc<RefCell<Guest>>) -> (Rc<RefCell<Vmcraft>>, Fixture) {
    let backend = Canned {
        described: Registry::default().describe(),
        guest: Rc::clone(guest),
    };
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(backend),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    let shown = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1200.0, 1400.0));
    fixture.idle(2);
    (app, fixture)
}

#[test]
fn missing_tools_are_installed_and_followed() {
    let guest = Rc::new(RefCell::new(Guest {
        tools: json!({"state": "missing", "why": "No guest agent is running in the guest."}),
        install: Ok(json!({"install": "started", "tools_disk": "/run/tools.iso"})),
        installs: 0,
        reads: 0,
        chosen: 0,
    }));
    let (app, mut fixture) = window(&guest);
    assert!(fixture.by_label("Guest tools: not installed").is_some());
    assert!(
        fixture
            .by_label("No guest agent is running in the guest.")
            .is_some()
    );

    let install = fixture.by_label("Install Guest Tools").unwrap();
    guest.borrow_mut().tools = json!({"state": "missing", "install": {"state": "running"}});
    fixture.click(&install).idle(2);
    assert_eq!(guest.borrow().installs, 1);
    assert!(
        app.borrow()
            .notes()
            .iter()
            .any(|note| note.contains("Installing the guest tools"))
            || fixture
                .by_label("Installing the guest tools in the guest…")
                .is_some()
    );
    assert!(
        fixture.by_label("Install Guest Tools").is_none(),
        "no second install while one runs"
    );

    // Read again every few seconds until it ends.
    let reads = guest.borrow().reads;
    fixture.idle(3);
    assert_eq!(guest.borrow().reads, reads, "not every frame");
    guest.borrow_mut().tools = json!({"state": "installed",
        "install": {"state": "done", "restart_needed": false}});
    fixture.advance(5.5).idle(2);
    assert!(fixture.by_label("Guest tools: installed").is_some());
    assert!(fixture.by_label("The guest tools are installed.").is_some());
    let reads = guest.borrow().reads;
    fixture.advance(10.0).idle(2);
    assert_eq!(guest.borrow().reads, reads, "installed: no more reads");
}

#[test]
fn out_of_date_tools_offer_an_update_and_failures_are_said() {
    let guest = Rc::new(RefCell::new(Guest {
        tools: json!({"state": "outdated",
            "why": "Some drivers come from virtio-win 0.1.262; this computer has 0.1.285."}),
        install: Err("No virtio-win ISO was found.".into()),
        installs: 0,
        reads: 0,
        chosen: 0,
    }));
    let (app, mut fixture) = window(&guest);
    assert!(fixture.by_label("Guest tools: out of date").is_some());
    let update = fixture.by_label("Update Guest Tools").unwrap();
    fixture.click(&update).idle(2);
    assert_eq!(guest.borrow().installs, 1);
    let notes = app.borrow().notes().to_vec();
    let said = notes.iter().any(|n| n.contains("No virtio-win"))
        || fixture.by_label("No virtio-win ISO was found.").is_some();
    assert!(said, "{notes:?}");

    // Without a guest agent, the disk goes in and the window says what to run.
    guest.borrow_mut().install = Ok(json!({"install": "by-hand",
        "instructions": "In the guest, as root: sh /mnt/install.sh"}));
    app.borrow_mut().fire("vm.install-tools");
    fixture.idle(2);
    let notes = app.borrow().notes().to_vec();
    let said = notes.iter().any(|n| n.contains("sh /mnt/install.sh"))
        || fixture
            .by_label(
                "The guest tools disk is in the VM. In the guest, as root: sh /mnt/install.sh",
            )
            .is_some();
    assert!(said, "{notes:?}");
    assert!(app.borrow().tools_report().is_some());
}

#[test]
fn virtio_devices_are_offered_once_the_drivers_are_in() {
    let guest = Rc::new(RefCell::new(Guest {
        tools: json!({"state": "installed", "virtio_devices": "offered"}),
        install: Err("unused".into()),
        installs: 0,
        reads: 0,
        chosen: 0,
    }));
    let (_app, mut fixture) = window(&guest);
    assert!(fixture.by_label("Install Guest Tools").is_none());
    let choose = fixture.by_label("Use Virtio Devices").unwrap();
    fixture.click(&choose).idle(2);
    assert_eq!(guest.borrow().chosen, 1);
    assert!(fixture.by_label("Use Virtio Devices").is_none(), "chosen");
    assert!(fixture.by_label(ui_egui::tools::VIRTIO_PENDING).is_some());
}
