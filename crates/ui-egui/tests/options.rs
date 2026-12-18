//! VM Settings › Options (UI.8) over a real engine: each pane's change read back from
//! the VM's spec, and what the window does when a VM stops (closing its tab, asking
//! what to do with its disks).

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::{Cell, RefCell};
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
use ui_egui::dialogs::Outcome;
use ui_egui::settings::{NetworkSettings, OPTIONS, Pane};
use ui_egui::{BuildInfo, Vmcraft};

/// The engine, with power and status played by the test: `running` says whether the
/// VM runs, Power On and Power Off flip it.
struct Local(Engine, Registry, Rc<Cell<bool>>);

impl Backend for Local {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.1.describe())
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        match id {
            "vm.power-on" => {
                self.2.set(true);
                Ok(json!({}))
            }
            "vm.power-off" => {
                self.2.set(false);
                Ok(json!({}))
            }
            "vm.status" if self.2.get() => Ok(json!({"running": true, "state": "running"})),
            "vm.console" => Err("no console in this test".into()),
            _ => self
                .1
                .run(&mut self.0, id, arguments)
                .map_err(|e| e.to_string()),
        }
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// A window over a diskless VM "Alpine", its files in `dir`.
fn window(dir: &TempDir) -> (Rc<RefCell<Vmcraft>>, Rc<Cell<bool>>) {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    let running = Rc::new(Cell::new(false));
    let mut local = Local(Engine::new(host), Registry::default(), Rc::clone(&running));
    local
        .run(
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "Alpine", "disk-gib": 0})),
        )
        .unwrap();
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(local),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    (app, running)
}

fn spec(app: &Rc<RefCell<Vmcraft>>) -> Value {
    let bundle = app.borrow().context().bundle.unwrap();
    let text = std::fs::read_to_string(std::path::Path::new(&bundle).join("vm.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn settings(app: &Rc<RefCell<Vmcraft>>) -> NetworkSettings {
    match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => (**settings).clone(),
        other => panic!("Settings is open, not {other:?}"),
    }
}

fn act(
    app: &Rc<RefCell<Vmcraft>>,
    change: impl FnOnce(&mut NetworkSettings),
    act: impl FnOnce(&NetworkSettings) -> Result<Outcome, String>,
) {
    let answer = match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => {
            change(settings);
            act(settings)
        }
        other => panic!("Settings is open, not {other:?}"),
    };
    app.borrow_mut().answer_dialog(answer);
}

/// The labels shown with the open dialog on `pane`.
fn shows(app: &Rc<RefCell<Vmcraft>>, pane: Pane, labels: &[&str]) {
    match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => settings.show_pane(pane),
        other => panic!("Settings is open, not {other:?}"),
    }
    let input = app.borrow_mut().command_input();
    let shown = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture
        .commands(input)
        .room(Vec2::new(1400.0, 1100.0))
        .idle(20);
    for label in labels {
        assert!(
            fixture.by_label(label).is_some(),
            "{label} is shown on {pane:?}"
        );
    }
}

#[test]
fn every_options_pane_changes_the_spec() {
    let dir = TempDir::new().unwrap();
    let (app, _) = window(&dir);
    app.borrow_mut().fire("vm.settings");
    act(&app, |s| s.page = OPTIONS, |_| Err("nothing to run".into()));
    let listed: Vec<String> = settings(&app)
        .panes()
        .iter()
        .map(|(_, e)| e.label.clone())
        .collect();
    for label in [
        "General",
        "Power",
        "Snapshots",
        "Guest isolation",
        "Guest tools",
        "Advanced",
    ] {
        assert!(listed.iter().any(|l| l == label), "{label} in {listed:?}");
    }
    shows(&app, Pane::General, &["Guest OS", "Version", "Windows"]);
    shows(&app, Pane::Power, &["Enter full screen after powering on"]);
    shows(
        &app,
        Pane::Snapshots,
        &["Ask me", "Take snapshots on a schedule while the VM runs"],
    );
    shows(
        &app,
        Pane::Isolation,
        &["Copy files dropped on the console into the guest"],
    );
    shows(
        &app,
        Pane::GuestTools,
        &["Synchronize the guest's time with this computer"],
    );
    shows(
        &app,
        Pane::Advanced,
        &["Firmware", "BIOS", "Change Firmware"],
    );

    act(
        &app,
        |s| {
            s.options_wanted.family = "windows".into();
            s.options_wanted.variant = "windows-11".into();
        },
        NetworkSettings::set_guest_os,
    );
    assert_eq!(
        spec(&app)["guest"],
        json!({"family": "windows", "variant": "windows-11"})
    );
    let back = settings(&app);
    assert_eq!(back.page, OPTIONS, "the page stays");
    assert_eq!(back.options.family, "windows");

    act(
        &app,
        |s| {
            s.options_wanted.full_screen = true;
            s.options_wanted.close_tab = true;
        },
        NetworkSettings::set_power,
    );
    act(
        &app,
        |s| s.options_wanted.on_power_off = "ask".into(),
        NetworkSettings::set_on_power_off,
    );
    act(
        &app,
        |s| {
            s.options_wanted.auto_on = true;
            s.options_wanted.auto_hours = "12".into();
            s.options_wanted.auto_keep = "5".into();
        },
        NetworkSettings::set_auto_snapshots,
    );
    act(
        &app,
        |s| s.options_wanted.drag_and_drop = false,
        NetworkSettings::set_drag_and_drop,
    );
    act(
        &app,
        |s| s.options_wanted.time_sync = true,
        NetworkSettings::set_time_sync,
    );
    let options = &spec(&app)["options"];
    assert_eq!(options["full_screen_on_power_on"], true);
    assert_eq!(options["close_on_power_off"], true);
    assert_eq!(options["on_power_off"], "ask");
    assert_eq!(
        options["auto_snapshots"],
        json!({"every_hours": 12, "keep": 5})
    );
    assert_eq!(options["no_drag_and_drop"], true);
    assert_eq!(options["time_sync"], true);
    let back = settings(&app);
    assert_eq!(back.options, back.options_wanted, "read back as set");

    // A bad schedule is refused in the dialog, which stays open.
    let mut bad = settings(&app);
    bad.options_wanted.auto_hours = "1000".into();
    assert!(bad.set_auto_snapshots().unwrap_err().contains("720"));
    // Turned off.
    act(
        &app,
        |s| s.options_wanted.auto_on = false,
        NetworkSettings::set_auto_snapshots,
    );
    assert!(spec(&app)["options"].get("auto_snapshots").is_none());

    act(
        &app,
        |s| s.options_wanted.firmware = "bios".into(),
        NetworkSettings::set_firmware,
    );
    assert_eq!(spec(&app)["firmware"]["type"], "bios");
    assert_eq!(settings(&app).options.firmware, "bios");
}

/// With "close the tab" and "ask me" set, powering the VM off closes its tab and asks
/// what to do with its disks; Take Snapshot takes one.
#[test]
fn powering_off_closes_the_tab_and_asks() {
    let dir = TempDir::new().unwrap();
    let (app, running) = window(&dir);
    let bundle = app.borrow().context().bundle.unwrap();
    {
        let mut app = app.borrow_mut();
        app.fire("vm.power-on");
        assert!(running.get());
        assert!(!app.is_full_screen(), "full screen is off by default");
        app.fire("vm.power-off");
        assert!(app.dialog().is_none(), "nothing asked by default");
        assert_eq!(app.context().bundle.as_deref(), Some(bundle.as_str()));
    }

    app.borrow_mut().fire("vm.settings");
    act(
        &app,
        |s| {
            s.options_wanted.full_screen = true;
            s.options_wanted.close_tab = true;
        },
        NetworkSettings::set_power,
    );
    act(
        &app,
        |s| s.options_wanted.on_power_off = "ask".into(),
        NetworkSettings::set_on_power_off,
    );
    app.borrow_mut().answer_dialog(Ok(Outcome::Closed));

    let mut app = app.borrow_mut();
    app.fire("vm.power-on");
    assert!(app.is_full_screen(), "full screen after powering on");
    app.fire("vm.power-off");
    assert_eq!(app.context().tab_count, 0, "the tab closed");
    match app.dialog() {
        Some(Open::Choose(choose)) => {
            let labels: Vec<&str> = choose.answers.iter().map(|(l, _)| l.as_str()).collect();
            assert_eq!(
                labels,
                ["Revert to Snapshot", "Take Snapshot", "Just Power Off"]
            );
        }
        other => panic!("the choice is asked, not {other:?}"),
    }
    let take = match app.dialog() {
        Some(Open::Choose(choose)) => choose.answers[1].1.clone(),
        _ => unreachable!(),
    };
    match take {
        Outcome::Run { id, arguments } => {
            assert_eq!(id, "vm.snapshot");
            assert_eq!(arguments["bundle"], json!(bundle));
        }
        other => panic!("Take Snapshot runs vm.snapshot, not {other:?}"),
    }
    app.answer_dialog(Ok(Outcome::Closed));
    assert!(app.dialog().is_none(), "Just Power Off does nothing more");
}

/// A Windows VM gets an Autologin pane, changeable while it runs; Turn On runs
/// `vm.autologin` with the account and the password typed.
#[test]
fn a_windows_vm_offers_autologin_while_it_runs() {
    let dir = TempDir::new().unwrap();
    let (app, _) = window(&dir);
    app.borrow_mut().fire("vm.settings");
    act(&app, |s| s.page = OPTIONS, |_| Err("nothing to run".into()));
    assert!(
        !settings(&app)
            .panes()
            .iter()
            .any(|(p, _)| *p == Pane::Autologin),
        "Linux has none"
    );
    act(
        &app,
        |s| s.options_wanted.family = "windows".into(),
        NetworkSettings::set_guest_os,
    );
    assert!(
        settings(&app)
            .panes()
            .iter()
            .any(|(p, _)| *p == Pane::Autologin)
    );
    shows(
        &app,
        Pane::Autologin,
        &[
            "Account",
            "Password",
            "Turn On",
            "Start the VM to change this: it is set inside Windows, through the guest agent.",
        ],
    );
    app.borrow_mut().answer_dialog(Ok(Outcome::Closed));

    app.borrow_mut().fire("vm.power-on");
    app.borrow_mut().fire("vm.settings");
    let mut opened = settings(&app);
    assert!(opened.target.running);
    assert!(opened.set_autologin().unwrap_err().contains("account"));
    opened.options_wanted.autologin = "tester".into();
    opened.options_wanted.password = "typed-here".into();
    match opened.set_autologin().unwrap() {
        Outcome::Run { id, arguments } => {
            assert_eq!(id, "vm.autologin");
            assert_eq!(arguments["account"], "tester");
            assert_eq!(arguments["password"], "typed-here");
        }
        other => panic!("{other:?}"),
    }
    opened.options_wanted.password.clear();
    match opened.set_autologin().unwrap() {
        Outcome::Run { arguments, .. } => assert!(arguments.get("password").is_none()),
        other => panic!("{other:?}"),
    }
}

/// The Encryption pane offers Encrypt for a shut-down VM, and asks the backend for the
/// job; an encrypted VM offers Remove Encryption.
#[test]
fn the_encryption_pane_offers_encrypt_and_remove() {
    let dir = TempDir::new().unwrap();
    let (app, _) = window(&dir);
    app.borrow_mut().fire("vm.settings");
    act(&app, |s| s.page = OPTIONS, |_| Err("nothing to run".into()));
    shows(
        &app,
        Pane::Encryption,
        &["Encryption", "The VM's disks aren't encrypted.", "Encrypt"],
    );
    let opened = settings(&app);
    assert!(!opened.options.encrypted);
    for (on, want) in [(true, "vm.encrypt"), (false, "vm.decrypt")] {
        match opened.set_encryption(on).unwrap() {
            Outcome::Run { id, arguments } => {
                assert_eq!(id, want);
                assert_eq!(arguments["bundle"], json!(opened.target.bundle));
            }
            other => panic!("{other:?}"),
        }
    }
    // A spec saying a disk is encrypted reads as encrypted.
    let spec = json!({"disks": [{"id": "disk0", "encrypted": true}]});
    assert!(ui_egui::settings::OptionsForm::read(&spec).encrypted);
}
