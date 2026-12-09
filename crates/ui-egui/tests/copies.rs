//! Files dropped on a console: the window asks the engine to copy each, shows how far
//! the copies got over the console, stops them on request, and says how each ended.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::commands::Registry;
use serde_json::{Map, Value, json};
use ui_egui::backend::Backend;
use ui_egui::{BuildInfo, Vmcraft};

const BUNDLE: &str = "/vms/Web.vmcraft";

/// What the engine says of the copies, as the test sets it, and what it was asked.
#[derive(Default)]
struct Guest {
    /// `vm.transfers`'s list.
    transfers: Vec<Value>,
    started: Vec<String>,
    cancelled: Vec<u64>,
    polls: usize,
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
            "vm.console" => Ok(json!({"display": "dbus"})),
            "vm.drop-file" => {
                assert_eq!(arguments["bundle"], BUNDLE);
                let file = arguments["file"].as_str().unwrap().to_owned();
                if file.ends_with("secret") {
                    return Err("The file can't be read: permission denied".into());
                }
                let name = file.rsplit('/').next().unwrap().to_owned();
                guest.started.push(name.clone());
                let id = guest.started.len() as u64;
                guest
                    .transfers
                    .push(json!({"id": id, "name": name, "size": 1000,
                                            "done": 0, "state": "waiting"}));
                Ok(json!({"id": id, "name": name, "size": 1000, "folder": "/var/tmp/drop"}))
            }
            "vm.transfers" => {
                guest.polls += 1;
                Ok(json!({"transfers": guest.transfers, "folder": "/var/tmp/drop"}))
            }
            "vm.cancel-transfer" => {
                guest.cancelled.push(arguments["id"].as_u64().unwrap());
                Ok(json!({}))
            }
            other => Err(format!("{other} isn't canned")),
        }
    }

    fn place(&self) -> String {
        "this test".into()
    }
}

fn set(guest: &Rc<RefCell<Guest>>, id: u64, change: Value) {
    let mut guest = guest.borrow_mut();
    let entry = guest
        .transfers
        .iter_mut()
        .find(|entry| entry["id"] == id)
        .unwrap();
    for (key, value) in change.as_object().unwrap() {
        entry[key] = value.clone();
    }
}

#[test]
fn dropped_files_are_copied_with_progress_and_can_be_stopped() {
    let guest = Rc::new(RefCell::new(Guest::default()));
    let backend = Canned {
        described: Registry::default().describe(),
        guest: Rc::clone(&guest),
    };
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(backend),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    app.borrow_mut().fire("vm.console");
    let shown = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1200.0, 900.0));
    fixture.idle(2);
    assert!(app.borrow().context().console_shown);

    // Three files dropped: one the engine refuses at once, two queued in turn.
    app.borrow_mut().drop_files(vec![
        PathBuf::from("/home/me/notes.txt"),
        PathBuf::from("/home/me/secret"),
        PathBuf::from("/home/me/photo.png"),
    ]);
    let notes = app.borrow().notes().to_vec();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("Couldn't copy secret") && notes[0].contains("permission denied"),
        "{notes:?}"
    );
    assert_eq!(guest.borrow().started, ["notes.txt", "photo.png"]);
    assert_eq!(app.borrow().copies().len(), 2);

    // Over the console: how far the first got, and how many wait.
    set(&guest, 1, json!({"state": "copying", "done": 450}));
    fixture.idle(2);
    assert!(
        fixture
            .by_label("Copying notes.txt into the guest: 45% (1 more waiting)")
            .is_some()
    );
    // Asked again only every half second.
    let polls = guest.borrow().polls;
    fixture.idle(3);
    assert_eq!(guest.borrow().polls, polls);
    fixture.advance(0.6).idle(2);
    assert!(guest.borrow().polls > polls);

    // The first done: it says where the file is, and the second starts.
    set(
        &guest,
        1,
        json!({"state": "done", "done": 1000, "guest_path": "/var/tmp/drop/notes.txt"}),
    );
    set(&guest, 2, json!({"state": "copying", "done": 100}));
    fixture.advance(0.6).idle(2);
    assert_eq!(app.borrow().copies().len(), 1);
    assert!(
        fixture
            .by_label("Copying photo.png into the guest: 10%")
            .is_some()
    );
    assert!(
        fixture
            .by_label("Copied notes.txt to /var/tmp/drop/notes.txt in the guest.")
            .is_some(),
        "the end of a copy is said"
    );

    // Stop Copying asks the engine to stop it; its failure is said, and the line goes.
    let stop = fixture.by_label("Stop Copying").unwrap();
    fixture.click(&stop).idle(2);
    assert_eq!(guest.borrow().cancelled, [2]);
    set(
        &guest,
        2,
        json!({"state": "failed", "error": "Copying photo.png stopped: Cancelled."}),
    );
    fixture.advance(0.6).idle(2);
    assert!(app.borrow().copies().is_empty());
    assert!(fixture.by_label("Stop Copying").is_none());
    assert!(
        fixture
            .by_label("Copying photo.png stopped: Cancelled.")
            .is_some()
    );

    // Nothing left: the engine isn't asked any more.
    let polls = guest.borrow().polls;
    fixture.advance(2.0).idle(3);
    assert_eq!(guest.borrow().polls, polls);
}
