//! The console's extras (UI.4): the guest tools banner (Install Tools, Remind Me
//! Later, Never Remind Me), Capture Screen through a Save dialog, and the thumbnail bar.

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
use ui_egui::backend::{Backend, PathPicker, Pick, PickFor};
use ui_egui::{BuildInfo, Vmcraft};

const WEB: &str = "/vms/Web.vmcraft";
const DB: &str = "/vms/Db.vmcraft";

/// What the engine says, as the test sets it, and what it was asked.
#[derive(Default)]
struct Guest {
    tools_state: &'static str,
    reminder_off: bool,
    ran: Vec<(String, Map<String, Value>)>,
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
            "library.list" => Ok(json!({"vms": [
                {"bundle": WEB, "name": "Web", "running": true, "present": true},
                {"bundle": DB, "name": "Db", "running": false, "present": true},
            ]})),
            "vm.status" if arguments["bundle"] == WEB => {
                Ok(json!({"running": true, "state": "running"}))
            }
            "vm.status" => Ok(json!({"running": false, "state": "shutoff"})),
            "vm.info" => Ok(json!({"spec": {"name": "Web",
                "tools_reminder_off": guest.reminder_off}, "running": true})),
            "vm.tools" => Ok(json!({"state": guest.tools_state})),
            "vm.console" => Ok(json!({})),
            "vm.tools-reminder" => {
                guest.reminder_off = !arguments
                    .get("remind")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                guest.ran.push((id.into(), arguments.clone()));
                Ok(json!({"remind": !guest.reminder_off}))
            }
            "vm.install-tools" | "vm.screenshot" => {
                guest.ran.push((id.into(), arguments.clone()));
                Ok(json!({}))
            }
            other => Err(format!("{other} isn't canned")),
        }
    }

    fn place(&self) -> String {
        "this test".into()
    }
}

type Answer = (PickFor, Result<Option<String>, String>);

#[derive(Clone, Default)]
struct Picker {
    asked: Rc<RefCell<Vec<(PickFor, Pick)>>>,
    answers: Rc<RefCell<Vec<Answer>>>,
}

impl PathPicker for Picker {
    fn ask(&mut self, purpose: PickFor, _title: &str, pick: Pick) {
        self.asked.borrow_mut().push((purpose, pick));
    }
    fn poll(&mut self) -> Vec<Answer> {
        std::mem::take(&mut self.answers.borrow_mut())
    }
}

fn window(guest: &Rc<RefCell<Guest>>, picker: &Picker) -> (Rc<RefCell<Vmcraft>>, Fixture) {
    let backend = Canned {
        described: Registry::default().describe(),
        guest: Rc::clone(guest),
    };
    let app = Rc::new(RefCell::new(
        Vmcraft::new(Box::new(backend), BuildInfo::UNKNOWN, false)
            .with_picker(Box::new(picker.clone())),
    ));
    app.borrow_mut().show_vm(0);
    app.borrow_mut().fire("vm.console");
    let shown = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1200.0, 900.0));
    fixture.idle(2);
    (app, fixture)
}

fn ran(guest: &Rc<RefCell<Guest>>) -> Vec<String> {
    guest
        .borrow()
        .ran
        .iter()
        .map(|(id, _)| id.clone())
        .collect()
}

#[test]
fn the_banner_suggests_the_tools_until_put_off() {
    let guest = Rc::new(RefCell::new(Guest {
        tools_state: "missing",
        ..Guest::default()
    }));
    let (app, mut fixture) = window(&guest, &Picker::default());
    let install = fixture.by_label("Install Tools").expect("the banner shows");
    fixture.click(&install).idle(2);
    assert_eq!(ran(&guest), ["vm.install-tools"]);

    // Remind Me Later: gone until the window closes.
    let later = fixture.by_label("Remind Me Later").unwrap();
    fixture.click(&later).idle(2);
    assert!(fixture.by_label("Install Tools").is_none());

    // A new window still suggests them; Never Remind Me asks the engine.
    drop((app, fixture));
    let (_app, mut fixture) = window(&guest, &Picker::default());
    let never = fixture.by_label("Never Remind Me").unwrap();
    fixture.click(&never).idle(2);
    assert_eq!(ran(&guest), ["vm.install-tools", "vm.tools-reminder"]);
    assert!(guest.borrow().reminder_off);
    assert!(fixture.by_label("Install Tools").is_none());

    // And no later window shows it.
    let (_app, fixture) = window(&guest, &Picker::default());
    assert!(fixture.by_label("Never Remind Me").is_none());
}

#[test]
fn installed_tools_get_no_banner() {
    let guest = Rc::new(RefCell::new(Guest {
        tools_state: "installed",
        ..Guest::default()
    }));
    let (_app, fixture) = window(&guest, &Picker::default());
    assert!(fixture.by_label("Never Remind Me").is_none());
}

#[test]
fn capture_screen_saves_where_the_user_chose() {
    let guest = Rc::new(RefCell::new(Guest {
        tools_state: "installed",
        ..Guest::default()
    }));
    let picker = Picker::default();
    let (app, mut fixture) = window(&guest, &picker);
    app.borrow_mut().fire("vm.screenshot");
    let asked = picker.asked.borrow().clone();
    assert_eq!(asked.len(), 1);
    match &asked[0] {
        (
            PickFor::Screenshot,
            Pick::Save {
                name, extensions, ..
            },
        ) => {
            assert_eq!(name, "Web.png");
            assert_eq!(*extensions, ["png"]);
        }
        other => panic!("asked {other:?}"),
    }
    picker
        .answers
        .borrow_mut()
        .push((PickFor::Screenshot, Ok(Some("/home/me/Web.png".into()))));
    fixture.idle(2);
    let ran = guest.borrow().ran.clone();
    assert_eq!(ran.len(), 1);
    assert_eq!(ran[0].0, "vm.screenshot");
    assert_eq!(ran[0].1["bundle"], WEB);
    assert_eq!(ran[0].1["path"], "/home/me/Web.png");
}

#[test]
fn capture_screen_needs_a_running_vm() {
    let guest = Rc::new(RefCell::new(Guest::default()));
    let (app, _fixture) = window(&guest, &Picker::default());
    app.borrow_mut().show_vm(1);
    let app = app.borrow();
    assert_eq!(
        app.commands().state("vm.screenshot", &app.context()),
        Err("The VM is not running.".into())
    );
}

#[test]
fn the_thumbnail_bar_shows_the_open_vms_and_switches_tabs() {
    let guest = Rc::new(RefCell::new(Guest {
        tools_state: "installed",
        ..Guest::default()
    }));
    let (app, mut fixture) = window(&guest, &Picker::default());
    app.borrow_mut().show_vm(1);
    fixture.idle(2);
    assert!(!app.borrow().context().thumbnail_bar);
    app.borrow_mut().fire("view.thumbnail-bar");
    assert!(app.borrow().context().thumbnail_bar);
    fixture.idle(2);
    // Db's tab is in front; Web's thumbnail is in the bar, its name a button.
    let names: Vec<_> = fixture
        .texts()
        .iter()
        .filter(|t| t.text == "Web")
        .map(|t| t.rect)
        .collect();
    assert!(names.len() >= 2, "the tab and the thumbnail: {names:?}");
    // The bar's is the lowest.
    let lowest = names
        .iter()
        .max_by(|a, b| a.center().y.total_cmp(&b.center().y))
        .unwrap();
    fixture
        .frame(vec![egui::Event::PointerMoved(lowest.center())])
        .frame(vec![pointer(lowest.center(), true)])
        .frame(vec![pointer(lowest.center(), false)])
        .idle(2);
    assert_eq!(
        app.borrow().context().bundle.as_deref(),
        Some(WEB),
        "Web's tab is in front"
    );
    app.borrow_mut().fire("view.thumbnail-bar");
    assert!(!app.borrow().context().thumbnail_bar);
}

fn pointer(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}
