//! The Network panel on the summary page, Copy IP Address and Connect Now.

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
use ui_egui::backend::Backend;
use ui_egui::{BuildInfo, Vmcraft};

/// What the canned backend was asked.
#[derive(Default)]
struct Asked {
    addresses: usize,
    connect: Vec<Map<String, Value>>,
}

/// A backend with the engine's real command list and one running VM whose answers are
/// canned: no QEMU needed.
struct Canned {
    described: Value,
    asked: Rc<RefCell<Asked>>,
}

fn report() -> Value {
    json!({"running": true, "guest_agent": "answered", "adapters": [
        {"adapter": "net0", "mode": "nat", "network": null, "state": "forwarded",
         "forwards": [{"protocol": "tcp", "host": "localhost", "port": 2222,
                       "guest_port": 22, "ssh": "ssh -p 2222 localhost"}],
         "addresses": [], "hint": "This adapter's NAT is the VM's own: reach the guest through its port forwards."},
        {"adapter": "net1", "mode": "host-only", "network": "lab", "state": "ok",
         "addresses": [{"address": "10.43.0.5", "family": "ipv4", "source": "dhcp"}]},
        {"adapter": "net2", "mode": "bridged", "network": "office", "state": "waiting",
         "addresses": [], "hint": "Waiting for address: install the QEMU guest agent."},
    ]})
}

impl Backend for Canned {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.described.clone())
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        match id {
            "library.list" => Ok(json!({"vms": [{"bundle": "/vms/Web.vmcraft", "name": "Web",
                                                 "running": true, "present": true}]})),
            "vm.status" => Ok(json!({"running": true, "state": "running"})),
            "vm.addresses" => {
                self.asked.borrow_mut().addresses += 1;
                Ok(report())
            }
            "vm.connect" => {
                self.asked.borrow_mut().connect.push(arguments.clone());
                Ok(json!({"ready": true, "command_line": "ssh -l me 10.43.0.5", "opened": true}))
            }
            other => Err(format!("{other} isn't canned")),
        }
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

fn canned() -> (Rc<RefCell<Vmcraft>>, Rc<RefCell<Asked>>) {
    let asked = Rc::new(RefCell::new(Asked::default()));
    let backend = Canned {
        described: Registry::default().describe(),
        asked: Rc::clone(&asked),
    };
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(backend),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    (app, asked)
}

fn fixture(app: &Rc<RefCell<Vmcraft>>) -> Fixture {
    let input = app.borrow_mut().command_input();
    let app = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| app.borrow_mut().ui(ui));
    // The catalog gives command buttons their labels, as the desktop driver does.
    fixture
        .commands(input)
        .room(Vec2::new(1200.0, 1000.0))
        .idle(30);
    fixture
}

#[test]
fn the_panel_shows_each_adapter_and_copies_addresses() {
    let (app, _) = canned();
    let mut fixture = fixture(&app);
    for label in [
        "Network",
        "net0: NAT (this VM's own)",
        "localhost:2222 → guest port 22 (TCP)",
        "net1: Host-only network lab",
        "10.43.0.5 (from vmcraft's DHCP)",
        "net2: Bridged network office",
        "Waiting for address: install the QEMU guest agent.",
    ] {
        assert!(fixture.by_label(label).is_some(), "{label} is shown");
    }

    let ssh = fixture.by_label("Copy ssh command").unwrap();
    fixture.click(&ssh).idle(5);
    assert_eq!(app.borrow().last_copied(), Some("ssh -p 2222 localhost"));

    // Copy IP Address copies the address this computer reaches.
    app.borrow_mut().fire("edit.copy-ip");
    // `copied` holds what the latest frame put on the clipboard.
    fixture.frame(Vec::new());
    assert_eq!(app.borrow().last_copied(), Some("10.43.0.5"));
    assert!(
        fixture.copied().iter().any(|text| text == "10.43.0.5"),
        "{:?}",
        fixture.copied()
    );
}

#[test]
fn connect_now_asks_for_a_terminal_and_the_panel_keeps_looking() {
    let (app, asked) = canned();
    let mut fixture = fixture(&app);
    // Command buttons fire through the app driver's output, which this fixture doesn't
    // run: they are checked to be there, then fired as the driver would.
    assert!(fixture.by_label("Connect Now").is_some());
    assert!(fixture.by_label("Copy IP Address").is_some());
    app.borrow_mut().fire("vm.connect");
    let connect = asked.borrow().connect.clone();
    assert_eq!(connect.len(), 1);
    assert_eq!(connect[0]["bundle"], "/vms/Web.vmcraft");
    assert_eq!(connect[0]["terminal"], true);

    // An adapter still waits, so the panel asks again after a few seconds.
    let before = asked.borrow().addresses;
    fixture.advance(6.0).idle(5);
    assert!(asked.borrow().addresses > before, "the panel looked again");
    assert!(fixture.by_label("Refresh").is_some());
    let before = asked.borrow().addresses;
    app.borrow_mut().fire("vm.addresses");
    assert!(asked.borrow().addresses > before, "Refresh looks again");
}

/// Over a real engine, a stopped VM shows its adapter and says addresses come later;
/// Copy IP Address says why it can't.
#[test]
fn a_stopped_vm_shows_its_adapters_without_addresses() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library");
    host.networks = dir.path().join("networks.json");
    let mut engine = Engine::new(host);
    let registry = Registry::default();
    registry
        .run(
            &mut engine,
            "vm.create",
            json!({"folder": dir.path(), "name": "Alpine", "disk-gib": 0})
                .as_object()
                .unwrap(),
        )
        .unwrap();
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
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(Local(engine, registry)),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    let fixture = fixture(&app);
    assert!(fixture.by_label("net0: NAT (this VM's own)").is_some());
    assert!(
        fixture
            .by_label("Addresses show while the VM runs.")
            .is_some()
    );

    let context = app.borrow().context();
    let commands = app.borrow().commands().clone();
    assert_eq!(
        commands.state("edit.copy-ip", &context),
        Err("The VM is not running, so it has no address.".into())
    );
    assert!(commands.state("vm.connect", &context).is_err());
}
