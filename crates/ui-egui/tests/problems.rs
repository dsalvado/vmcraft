//! Plain error messages (M9.4) in the window: a known error becomes a card with what
//! happened, why and what to do; Fix runs its command; Details opens the dialog with
//! the error's own text behind a toggle. Unknown messages stay as they are.

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::rc::Rc;

use craft::ui::runtime::open::OpenRequest;
use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::Engine;
use engine::commands::Registry;
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use ui_egui::app::Open;
use ui_egui::backend::Backend;
use ui_egui::{BuildInfo, Vmcraft};

/// The real engine, with answers of our own for some commands (`{"error": ..}` makes
/// the command fail with that text), and a record of every command run.
struct Local {
    engine: Engine,
    registry: Registry,
    canned: Map<String, Value>,
    ran: Rc<RefCell<Vec<String>>>,
}

impl Backend for Local {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.registry.describe())
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        self.ran.borrow_mut().push(id.to_owned());
        if let Some(answer) = self.canned.get(id) {
            return match answer.get("error").and_then(Value::as_str) {
                Some(error) => Err(error.to_owned()),
                None => Ok(answer.clone()),
            };
        }
        self.registry
            .run(&mut self.engine, id, arguments)
            .map_err(|e| e.to_string())
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

type Window = Rc<RefCell<Vmcraft>>;

/// A ready computer whose first-run screen is open, and whose `host.first-run-done`
/// fails with `error`.
fn launch(dir: &TempDir, error: &str) -> (Window, Rc<RefCell<Vec<String>>>) {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    host.vm_folder = dir.path().join("VMs");
    let canned = json!({
        "host.readiness": {
            "ready": true, "first_run_done": false, "can_set_up": true, "why_not": null,
            "setup_fixes": [], "items": [],
        },
        "host.first-run-done": {"error": error},
    });
    let ran = Rc::new(RefCell::new(Vec::new()));
    let local = Local {
        engine: Engine::new(host),
        registry: Registry::default(),
        canned: canned.as_object().cloned().unwrap(),
        ran: Rc::clone(&ran),
    };
    let app = Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false).with_first_run();
    (Rc::new(RefCell::new(app)), ran)
}

fn fixture(app: &Window) -> Fixture {
    let shown = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1400.0, 1000.0)).idle(20);
    fixture
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

/// The web pages the window asked the browser for.
fn opened(fixture: &Fixture) -> Vec<String> {
    fixture
        .opened()
        .iter()
        .filter_map(|request| match request {
            OpenRequest::Url { url, .. } => Some(url.clone()),
            _ => None,
        })
        .collect()
}

fn press(fixture: &mut Fixture, label: &str) {
    let target = fixture
        .by_label(label)
        .unwrap_or_else(|| panic!("{label} is shown"));
    fixture.click(&target);
}

const FULL: &str = "/home/someone/.config/app/host.json: No space left on device (os error 28)";

#[test]
fn a_known_error_is_told_plainly_with_its_fix_and_details() {
    let dir = TempDir::new().unwrap();
    let (app, ran) = launch(&dir, FULL);
    let mut fixture = fixture(&app);
    // Later records the screen seen; that fails with a full disk.
    press(&mut fixture, "Later");
    fixture.idle(5);
    assert!(
        shows(&fixture, "The disk is full."),
        "what happened, as the title"
    );
    assert!(shows(&fixture, "has no room left to write"), "why");
    assert!(shows(&fixture, "What to do: Free some space"), "what to do");
    assert!(
        !shows(&fixture, "os error 28"),
        "the raw text waits behind Details"
    );

    // Details: the dialog, the raw text behind its toggle.
    press(&mut fixture, "Details…");
    fixture.idle(3);
    assert!(matches!(app.borrow_mut().dialog(), Some(Open::Problem(_))));
    assert!(!shows(&fixture, "os error 28"));
    press(&mut fixture, "Show Details");
    fixture.idle(2);
    assert!(shows(&fixture, "os error 28"));

    // Help opens the guide's section on the problem, and stays open.
    press(&mut fixture, "Help");
    fixture.idle(2);
    assert!(
        opened(&fixture)
            .iter()
            .any(|url| url.ends_with("/docs/guide/troubleshooting.md#disk-full")),
        "the guide's section opens: {:?}",
        opened(&fixture)
    );
    assert!(matches!(app.borrow_mut().dialog(), Some(Open::Problem(_))));

    // Copy Details takes the words and the detail, and stays open.
    press(&mut fixture, "Copy Details");
    let mut copied = false;
    for _ in 0..4 {
        copied |= fixture
            .copied()
            .iter()
            .any(|text| text.starts_with("The disk is full.") && text.contains("os error 28"));
        fixture.frame(Vec::new());
    }
    assert!(copied, "the details are copied");
    assert!(
        !shows(&fixture, "Copied /home"),
        "a long copy isn't quoted in a note"
    );

    // Fix: Check This Computer, read afresh.
    let before = ran
        .borrow()
        .iter()
        .filter(|id| *id == "host.readiness")
        .count();
    press(&mut fixture, "Check This Computer");
    fixture.idle(3);
    let after = ran
        .borrow()
        .iter()
        .filter(|id| *id == "host.readiness")
        .count();
    assert!(after > before, "the fix ran");
    assert!(matches!(app.borrow_mut().dialog(), Some(Open::FirstRun(_))));
}

#[test]
fn an_unknown_message_stays_as_it_is() {
    let dir = TempDir::new().unwrap();
    let (app, _) = launch(&dir, "The library is being moved; try again in a moment.");
    let mut fixture = fixture(&app);
    press(&mut fixture, "Later");
    fixture.idle(5);
    assert!(shows(&fixture, "The library is being moved"));
    assert!(fixture.by_label("Details…").is_none());
}

#[test]
fn help_opens_the_user_guide() {
    let dir = TempDir::new().unwrap();
    let (app, _) = launch(&dir, FULL);
    let mut fixture = fixture(&app);
    press(&mut fixture, "Later");
    fixture.idle(3);
    app.borrow_mut().fire("help.contents");
    fixture.idle(2);
    assert!(
        opened(&fixture)
            .iter()
            .any(|url| url.ends_with("/docs/guide/README.md")),
        "the guide's contents open: {:?}",
        opened(&fixture)
    );
}
