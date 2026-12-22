//! Closing the window while VMs run: it stays open and asks, and each answer does what
//! it says with the VMs before the window closes.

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
use ui_egui::app::Open;
use ui_egui::backend::Backend;
use ui_egui::closing::Closing;
use ui_egui::{BuildInfo, Vmcraft};

/// What the backend was asked, and which of its two VMs run.
#[derive(Default)]
struct World {
    asked: Vec<String>,
    running: [bool; 2],
    /// The VMs run in another process.
    elsewhere: bool,
    /// Refuses to suspend.
    no_suspend: bool,
}

struct Canned {
    world: Rc<RefCell<World>>,
    outlive: bool,
}

const VMS: [(&str, &str); 2] = [("/vms/A.vmcraft", "Alpha"), ("/vms/B.vmcraft", "Bravo")];

impl Backend for Canned {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(Registry::default().describe())
    }

    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        let mut world = self.world.borrow_mut();
        let at = arguments
            .get("bundle")
            .and_then(Value::as_str)
            .and_then(|bundle| VMS.iter().position(|(b, _)| *b == bundle));
        match (id, at) {
            ("library.list", _) => {
                let vms: Vec<Value> = VMS
                    .iter()
                    .zip(world.running)
                    .map(|((bundle, name), running)| {
                        json!({"bundle": bundle, "name": name, "present": true,
                               "running": running,
                               "running_here": running && !world.elsewhere})
                    })
                    .collect();
                Ok(json!({"vms": vms}))
            }
            ("vm.suspend", _) if world.no_suspend => Err("It can't be suspended.".into()),
            ("vm.suspend" | "vm.power-off", Some(at)) => {
                world.asked.push(format!("{id} {}", VMS[at].1));
                world.running[at] = false;
                Ok(json!({}))
            }
            ("vm.shut-down", Some(at)) => {
                world.asked.push(format!("{id} {}", VMS[at].1));
                Ok(json!({"requested": true}))
            }
            (other, _) => Err(format!("{other} isn't canned")),
        }
    }

    fn place(&self) -> String {
        "this test".into()
    }

    fn vms_outlive_window(&self) -> bool {
        self.outlive
    }
}

struct Setup {
    world: Rc<RefCell<World>>,
    app: Rc<RefCell<Vmcraft>>,
    fixture: Fixture,
}

fn setup(world: World, outlive: bool) -> Setup {
    let world = Rc::new(RefCell::new(world));
    let backend = Canned {
        world: Rc::clone(&world),
        outlive,
    };
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(backend),
        BuildInfo::UNKNOWN,
        false,
    )));
    let input = app.borrow_mut().command_input();
    let drawn = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| drawn.borrow_mut().ui(ui));
    fixture
        .commands(input)
        .room(Vec2::new(1200.0, 800.0))
        .idle(4);
    Setup {
        world,
        app,
        fixture,
    }
}

impl Setup {
    fn click(&mut self, label: &str) {
        let button = self.fixture.by_label(label).expect(label);
        self.fixture.click(&button).idle(4);
    }

    fn closing(&self) -> Closing {
        self.app.borrow().closing()
    }

    fn asks(&self) -> bool {
        matches!(self.app.borrow_mut().dialog(), Some(Open::Choose(_)))
    }
}

fn both() -> World {
    World {
        running: [true, true],
        ..World::default()
    }
}

#[test]
fn with_nothing_running_here_the_window_just_closes() {
    let idle = setup(World::default(), true);
    assert!(idle.app.borrow_mut().close_requested());
    let elsewhere = setup(
        World {
            elsewhere: true,
            ..both()
        },
        false,
    );
    assert!(elsewhere.app.borrow_mut().close_requested());
    assert!(!elsewhere.asks());
}

#[test]
fn cancel_keeps_the_window_and_the_vms() {
    let mut s = setup(both(), true);
    assert!(!s.app.borrow_mut().close_requested());
    s.fixture.idle(4);
    let texts = s.fixture.texts();
    assert!(
        texts
            .iter()
            .any(|t| t.text.contains("Alpha and Bravo are still running")),
        "{texts:?}"
    );
    s.click("Cancel");
    assert!(!s.asks());
    assert_eq!(s.closing(), Closing::No);
    assert!(s.world.borrow().asked.is_empty());
    assert!(!s.app.borrow_mut().close_requested(), "it asks again");
}

#[test]
fn run_in_background_leaves_the_vms_alone() {
    let mut s = setup(both(), true);
    assert!(!s.app.borrow_mut().close_requested());
    s.fixture.idle(4);
    s.click("Run in Background");
    assert!(s.app.borrow_mut().close_requested());
    assert!(s.world.borrow().asked.is_empty());
}

#[test]
fn suspend_suspends_each_vm_then_closes() {
    let mut s = setup(both(), false);
    assert!(!s.app.borrow_mut().close_requested());
    s.fixture.idle(4);
    assert!(
        s.fixture.by_label("Run in Background").is_none(),
        "not where the VMs stop with the window"
    );
    s.click("Suspend");
    assert_eq!(
        s.world.borrow().asked,
        ["vm.suspend Alpha", "vm.suspend Bravo"]
    );
    assert!(s.app.borrow_mut().close_requested());
}

#[test]
fn a_vm_that_cant_be_suspended_keeps_the_window_open() {
    let mut s = setup(
        World {
            no_suspend: true,
            ..both()
        },
        false,
    );
    assert!(!s.app.borrow_mut().close_requested());
    s.fixture.idle(4);
    s.click("Suspend");
    assert_eq!(s.closing(), Closing::No);
    assert_eq!(s.world.borrow().running, [true, true]);
}

#[test]
fn shut_down_waits_for_the_guests_and_can_be_forced() {
    let mut s = setup(both(), false);
    assert!(!s.app.borrow_mut().close_requested());
    s.fixture.idle(4);
    s.click("Shut Down");
    assert_eq!(
        s.world.borrow().asked,
        ["vm.shut-down Alpha", "vm.shut-down Bravo"]
    );
    assert!(matches!(s.closing(), Closing::Waiting { .. }));

    // One stops; the other doesn't, so closing again offers to turn it off.
    s.world.borrow_mut().running[0] = false;
    s.fixture.advance(2.0).idle(2);
    assert!(matches!(s.closing(), Closing::Waiting { .. }));
    assert!(!s.app.borrow_mut().close_requested());
    s.fixture.idle(4);
    s.click("Keep Waiting");
    assert!(matches!(s.closing(), Closing::Waiting { .. }));
    assert!(!s.app.borrow_mut().close_requested());
    s.fixture.idle(4);
    s.click("Power Off");
    assert_eq!(
        s.world.borrow().asked.last().map(String::as_str),
        Some("vm.power-off Bravo")
    );
    assert!(s.app.borrow_mut().close_requested());
}

#[test]
fn the_window_closes_once_the_last_guest_has_shut_down() {
    let mut s = setup(both(), true);
    assert!(!s.app.borrow_mut().close_requested());
    s.fixture.idle(4);
    s.click("Shut Down");
    s.world.borrow_mut().running = [false, false];
    s.fixture.advance(2.0).idle(2);
    assert_eq!(s.closing(), Closing::Now);
}

#[test]
fn a_wait_can_be_called_off() {
    let mut s = setup(both(), true);
    assert!(!s.app.borrow_mut().close_requested());
    s.fixture.idle(4);
    s.click("Shut Down");
    assert!(!s.app.borrow_mut().close_requested());
    s.fixture.idle(4);
    s.click("Don't Close");
    s.world.borrow_mut().running = [false, false];
    s.fixture.advance(2.0).idle(2);
    assert_eq!(s.closing(), Closing::No, "the window stays");
}
