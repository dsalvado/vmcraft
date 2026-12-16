//! The console's device bar (LOG.5), against a canned backend: its icons, their
//! popovers, and the commands their actions run.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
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
use engine::commands::Registry;
use serde_json::{Map, Value, json};
use ui_egui::backend::{Backend, PathPicker, Pick, PickFor};
use ui_egui::device_bar::Item;
use ui_egui::{BuildInfo, Vmcraft};

const BUNDLE: &str = "/vms/Web.vmcraft";

/// The commands the window ran, with their arguments.
type Ran = Rc<RefCell<Vec<(String, Map<String, Value>)>>>;

struct Canned {
    described: Value,
    ran: Ran,
    connected: Rc<RefCell<bool>>,
}

impl Backend for Canned {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.described.clone())
    }

    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        self.ran
            .borrow_mut()
            .push((id.to_owned(), arguments.clone()));
        match id {
            "library.list" => Ok(json!({"vms": [{"bundle": BUNDLE, "name": "Web",
                                                 "running": true, "present": true}]})),
            "vm.status" => Ok(json!({"running": true, "state": "running"})),
            "vm.console" => Ok(json!({"display": "dbus"})),
            "vm.device-status" => Ok(json!({
                "running": true,
                "accelerator": "kvm",
                "cpus": 2,
                "cpu_model": "host",
                "memory_mib": 2048,
                "displays": 1,
                "disks": [{"id": "disk0", "bus": "virtio", "read_bytes": 1, "written_bytes": 2}],
                "cdroms": [{"id": "cd0", "image": "/isos/alpine.iso",
                            "inserted": "/isos/alpine.iso"}],
                "nics": [{"id": "net0", "model": "virtio-net", "mac": "52:54:00:12:34:56",
                          "mode": "nat", "network": null,
                          "connected": *self.connected.borrow()}],
                "usb": [],
                "usb_rules": 0,
                "shares": []
            })),
            "vm.link" => {
                *self.connected.borrow_mut() = arguments["connected"].as_bool().unwrap();
                Ok(json!({}))
            }
            "vm.cdrom" => Ok(json!({})),
            other => Err(format!("{other} isn't canned")),
        }
    }

    fn place(&self) -> String {
        "this test".into()
    }
}

/// Answers every question with the same disc image.
struct Picker(Vec<PickFor>);

impl PathPicker for Picker {
    fn ask(&mut self, purpose: PickFor, _title: &str, pick: Pick) {
        assert!(matches!(pick, Pick::File { .. }));
        self.0.push(purpose);
    }

    fn poll(&mut self) -> Vec<(PickFor, Result<Option<String>, String>)> {
        self.0
            .drain(..)
            .map(|purpose| (purpose, Ok(Some("/isos/other.iso".to_owned()))))
            .collect()
    }
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

fn click(fixture: &mut Fixture, label: &str) {
    let found = fixture
        .by_label(label)
        .unwrap_or_else(|| panic!("no {label:?}"));
    fixture.click(&found);
    fixture.idle(4);
}

fn runs_of(ran: &Ran, id: &str) -> Vec<Map<String, Value>> {
    ran.borrow()
        .iter()
        .filter(|(said, _)| said == id)
        .map(|(_, arguments)| arguments.clone())
        .collect()
}

#[test]
fn the_bar_shows_the_devices_and_runs_their_actions() {
    let ran: Ran = Rc::default();
    let backend = Canned {
        described: Registry::default().describe(),
        ran: Rc::clone(&ran),
        connected: Rc::new(RefCell::new(true)),
    };
    let app = Rc::new(RefCell::new(
        Vmcraft::new(Box::new(backend), BuildInfo::UNKNOWN, false)
            .with_picker(Box::new(Picker(Vec::new()))),
    ));
    app.borrow_mut().show_vm(0);
    app.borrow_mut().fire("vm.console");
    let input = app.borrow_mut().command_input();
    let drawn = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| drawn.borrow_mut().ui(ui));
    fixture
        .commands(input)
        .room(Vec2::new(1200.0, 900.0))
        .idle(4);

    // Every icon is there, read from vm.device-status.
    for item in [
        Item::Disks,
        Item::Cdroms,
        Item::Network,
        Item::Usb,
        Item::Shares,
        Item::Display,
        Item::Processor,
    ] {
        assert!(fixture.by_label(item.label()).is_some(), "no {item:?}");
    }
    assert!(fixture.by_label("View VM Log").is_some());
    assert!(!runs_of(&ran, "vm.device-status").is_empty());
    let devices = app
        .borrow_mut()
        .device_bar_state()
        .and_then(|bar| bar.devices().cloned())
        .unwrap();
    assert_eq!(devices.nics[0].connected, Some(true));

    // The network popover pulls the cable out, through vm.link.
    click(&mut fixture, "Network Adapters");
    assert!(shows(&fixture, "net0: NAT"));
    click(&mut fixture, "Disconnect Cable from net0");
    let links = runs_of(&ran, "vm.link");
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["bundle"], BUNDLE);
    assert_eq!(links[0]["adapter"], "net0");
    assert_eq!(links[0]["connected"], false);
    fixture.idle(4);
    let bar = app.borrow_mut().device_bar_state().unwrap().clone();
    assert_eq!(
        bar.devices().unwrap().nics[0].connected,
        Some(false),
        "read again"
    );
    assert_eq!(bar.open(), None, "the popover closes after its action");

    // The CD/DVD popover ejects the disc and puts another in.
    click(&mut fixture, "CD/DVD Drives");
    assert!(shows(&fixture, "cd0: alpine.iso"));
    click(&mut fixture, "Eject cd0");
    let ejects = runs_of(&ran, "vm.cdrom");
    assert_eq!(ejects.len(), 1);
    assert_eq!(ejects[0]["drive"], "cd0");
    assert!(ejects[0].get("image").is_none());
    click(&mut fixture, "CD/DVD Drives");
    click(&mut fixture, "Choose Image for cd0…");
    fixture.idle(4);
    let changes = runs_of(&ran, "vm.cdrom");
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[1]["drive"], "cd0");
    assert_eq!(changes[1]["image"], "/isos/other.iso");

    // The processor says how QEMU runs the guest.
    click(&mut fixture, "Processors");
    assert!(shows(&fixture, "Hardware virtualisation (KVM)"));
}
