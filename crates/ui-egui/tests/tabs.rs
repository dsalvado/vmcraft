//! The window (UI.6): the Tabs menu's commands (Next and Previous Tab with Ctrl+Tab and
//! Ctrl+Shift+Tab, a tab by its place), New Window, and hiding the toolbar and status bar.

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

struct Canned {
    described: Value,
}

impl Backend for Canned {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.described.clone())
    }

    fn run(&mut self, id: &str, _arguments: &Map<String, Value>) -> Result<Value, String> {
        match id {
            "library.list" => Ok(json!({"vms": [
                {"bundle": "/vms/A.vmcraft", "name": "Alpha", "running": false, "present": true},
                {"bundle": "/vms/B.vmcraft", "name": "Bravo", "running": false, "present": true},
                {"bundle": "/vms/C.vmcraft", "name": "Charlie", "running": false, "present": true},
            ]})),
            "vm.status" => Ok(json!({"running": false, "state": "shutoff"})),
            other => Err(format!("{other} isn't canned")),
        }
    }

    fn place(&self) -> String {
        "this test".into()
    }
}

struct Setup {
    app: Rc<RefCell<Vmcraft>>,
    fixture: Fixture,
    fired: Rc<RefCell<Vec<String>>>,
}

fn setup(opener: Option<Rc<RefCell<usize>>>) -> Setup {
    let mut app = Vmcraft::new(
        Box::new(Canned {
            described: Registry::default().describe(),
        }),
        BuildInfo::UNKNOWN,
        false,
    );
    if let Some(opened) = opener {
        app = app.with_window_opener(Box::new(move || {
            *opened.borrow_mut() += 1;
            Ok(())
        }));
    }
    let app = Rc::new(RefCell::new(app));
    for at in 0..3 {
        app.borrow_mut().show_vm(at);
    }
    let input = app.borrow_mut().command_input();
    let drawn = Rc::clone(&app);
    let fired = Rc::new(RefCell::new(Vec::new()));
    let keyed = Rc::clone(&fired);
    let mut fixture = Fixture::new(move |ui| {
        drawn.borrow_mut().ui(ui);
        keyed.borrow_mut().extend(
            craft::ui::runtime::commands::take_key_fired(ui.ctx())
                .into_iter()
                .map(|fired| fired.command.id.to_string()),
        );
    });
    fixture
        .commands(input)
        .room(Vec2::new(1200.0, 800.0))
        .idle(2);
    Setup {
        app,
        fixture,
        fired,
    }
}

fn shown(setup: &Setup) -> Option<String> {
    setup.app.borrow().context().bundle
}

/// Presses `key` with `modifiers` and runs what it fired.
fn press(setup: &mut Setup, key: egui::Key, modifiers: egui::Modifiers) {
    let input = setup.app.borrow_mut().command_input();
    let event = |pressed| egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    };
    setup
        .fixture
        .commands(input)
        .frame(vec![event(true)])
        .frame(vec![event(false)]);
    let fired = std::mem::take(&mut *setup.fired.borrow_mut());
    for id in fired {
        setup.app.borrow_mut().fire(&id);
    }
}

#[test]
fn ctrl_tab_goes_round_the_tabs_through_home() {
    let mut setup = setup(None);
    assert_eq!(shown(&setup).as_deref(), Some("/vms/C.vmcraft"));
    press(&mut setup, egui::Key::Tab, egui::Modifiers::CTRL);
    assert_eq!(shown(&setup), None, "after the last tab, Home");
    press(&mut setup, egui::Key::Tab, egui::Modifiers::CTRL);
    assert_eq!(shown(&setup).as_deref(), Some("/vms/A.vmcraft"));
    press(
        &mut setup,
        egui::Key::Tab,
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
    );
    assert_eq!(shown(&setup), None, "before the first tab, Home");
    setup.app.borrow_mut().fire("tabs.previous");
    assert_eq!(shown(&setup).as_deref(), Some("/vms/C.vmcraft"));
}

#[test]
fn the_tabs_menu_shows_a_tab_by_its_place() {
    let setup = setup(None);
    setup.app.borrow_mut().fire("tabs.show-2");
    assert_eq!(shown(&setup).as_deref(), Some("/vms/B.vmcraft"));
    let app = setup.app.borrow();
    assert!(app.commands().state("tabs.show-3", &app.context()).is_ok());
    assert_eq!(
        app.commands().state("tabs.show-4", &app.context()),
        Err("No such tab is open.".into())
    );
}

#[test]
fn the_toolbar_and_status_bar_can_be_hidden() {
    let mut setup = setup(None);
    let status = "Commands run in: this test";
    assert!(setup.fixture.by_label(status).is_some());
    let toolbar_texts = |fixture: &Fixture| {
        fixture
            .texts()
            .iter()
            .filter(|t| t.text == "Connect Now")
            .count()
    };
    let with_toolbar = toolbar_texts(&setup.fixture);
    assert!(setup.fixture.by_label("Power options").is_some());
    setup.app.borrow_mut().fire("view.status-bar");
    setup.app.borrow_mut().fire("view.toolbar");
    {
        let app = setup.app.borrow();
        assert!(!app.context().status_bar_shown);
        assert!(!app.context().toolbar_shown);
    }
    setup.fixture.idle(2);
    assert!(setup.fixture.by_label(status).is_none());
    assert!(
        toolbar_texts(&setup.fixture) < with_toolbar,
        "the toolbar's Connect Now is gone"
    );
    assert!(setup.fixture.by_label("Power options").is_none());
    setup.app.borrow_mut().fire("view.status-bar");
    setup.fixture.idle(2);
    assert!(setup.fixture.by_label(status).is_some());
}

#[test]
fn the_power_button_lists_the_power_commands() {
    let mut setup = setup(None);
    assert!(setup.fixture.by_label("Power Off").is_none());
    let arrow = setup.fixture.by_label("Power options").expect("the arrow");
    setup.fixture.click(&arrow).idle(2);
    for label in ["Power Off", "Reset", "Restart Guest"] {
        assert!(
            setup.fixture.by_label(label).is_some(),
            "{label} is in the power menu"
        );
    }
}

#[test]
fn new_window_opens_another_where_the_app_can() {
    let without = setup(None);
    {
        let app = without.app.borrow();
        assert!(
            app.commands()
                .state("file.new-window", &app.context())
                .is_err()
        );
    }
    let opened = Rc::new(RefCell::new(0));
    let setup = setup(Some(Rc::clone(&opened)));
    setup.app.borrow_mut().fire("file.new-window");
    assert_eq!(*opened.borrow(), 1);
}

#[test]
fn home_shows_its_tiles_and_what_runs() {
    let mut setup = setup(None);
    setup.app.borrow_mut().fire("view.home");
    setup.fixture.idle(4);
    for label in [
        "Create a New Virtual Machine",
        "Open a Virtual Machine",
        "Virtual Network Editor",
        "Running now",
        "No VM is running.",
    ] {
        assert!(setup.fixture.by_label(label).is_some(), "{label} is shown");
    }
    // Planned after v1.0, so a release build leaves it out (M9.8).
    assert!(setup.fixture.by_label("Connect to Another Host").is_none());
}

#[test]
fn clicking_a_tab_shows_it() {
    let mut setup = setup(None);
    assert!(shown(&setup).is_some(), "a VM's tab is in front");
    let home = setup.fixture.by_label("Home").expect("the Home tab");
    setup.fixture.click(&home).idle(4);
    assert_eq!(shown(&setup), None, "Home is in front");
}
