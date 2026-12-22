//! VM Settings › Network adapters over a real engine: moving an adapter between
//! networks and editing port forwards, each change read back from the VM's spec.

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
use ui_egui::app::Open;
use ui_egui::backend::Backend;
use ui_egui::settings::{NetworkSettings, Pane};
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

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// A window over a diskless VM "Alpine" and a private network "quiet"; every file the
/// engine keeps, and the helper's socket (never there), are in `dir`.
fn window(dir: &TempDir) -> Rc<RefCell<Vmcraft>> {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    let mut local = Local(Engine::new(host), Registry::default());
    local
        .run(
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "Alpine", "disk-gib": 0})),
        )
        .unwrap();
    local
        .run(
            "network.create",
            &args(json!({"name": "quiet", "mode": "private"})),
        )
        .unwrap();
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(local),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    app
}

/// Shows `pane` in the open Settings dialog, as a click on its entry does.
fn show_pane(app: &Rc<RefCell<Vmcraft>>, pane: Pane) {
    match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => settings.show_pane(pane),
        other => panic!("Settings is open, not {other:?}"),
    }
}

fn settings(app: &Rc<RefCell<Vmcraft>>) -> NetworkSettings {
    match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => (**settings).clone(),
        other => panic!("Settings is open, not {other:?}"),
    }
}

/// Changes the open dialog with `change`, then answers it with what `act` makes.
fn act(
    app: &Rc<RefCell<Vmcraft>>,
    change: impl FnOnce(&mut NetworkSettings),
    act: impl FnOnce(&NetworkSettings) -> Result<ui_egui::dialogs::Outcome, String>,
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

#[test]
fn an_adapter_moves_between_networks_and_gets_forwards() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    let opened = settings(&app);
    assert_eq!(opened.chosen, "nat");
    assert!(
        opened.choices.iter().any(|c| c.label == "Host-only network"
            && c.blocked
                .as_deref()
                .is_some_and(|b| b.contains("Virtual Network Editor"))),
        "{:?}",
        opened.choices
    );
    // The Hardware page lists every device, labelled, with what it has.
    let labels: Vec<String> = opened
        .panes()
        .iter()
        .map(|(_, e)| e.label.clone())
        .collect();
    for label in [
        "Memory",
        "Processors",
        "Network adapter",
        "Display",
        "Firmware",
    ] {
        assert!(labels.iter().any(|l| l == label), "{label} in {labels:?}");
    }
    assert_eq!(opened.pane(), Some(Pane::Memory), "memory comes first");
    show_pane(&app, Pane::Adapter(0));
    let fixture = {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1200.0, 1000.0))
            .idle(30);
        fixture
    };
    for label in [
        "Settings for Alpine",
        "Private network quiet",
        "Port forwards",
        "Port on this computer",
        "Add Forward",
        "Memory",
        "Options",
    ] {
        assert!(fixture.by_label(label).is_some(), "{label} is shown");
    }
    drop(fixture);

    // Onto the private network; the dialog comes back, read afresh.
    act(
        &app,
        |s| s.chosen = "quiet".into(),
        NetworkSettings::connect,
    );
    assert_eq!(settings(&app).chosen, "quiet");
    let spec = |app: &Rc<RefCell<Vmcraft>>| {
        let bundle = app.borrow().context().bundle.unwrap();
        let text = std::fs::read_to_string(std::path::Path::new(&bundle).join("vm.json")).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()
    };
    assert_eq!(
        spec(&app)["nics"][0]["network"],
        json!({"mode": "private", "network": "quiet"})
    );

    // Back to its own NAT, with a forward added and then removed.
    act(&app, |s| s.chosen = "nat".into(), NetworkSettings::connect);
    act(
        &app,
        |s| {
            s.host_port = "2222".into();
            s.guest_port = "22".into();
        },
        NetworkSettings::add_forward,
    );
    let forwards = settings(&app).current().unwrap().forwards.clone();
    assert_eq!(
        (
            forwards.len(),
            forwards[0].host_port,
            forwards[0].guest_port
        ),
        (1, 2222, 22)
    );
    assert_eq!(
        spec(&app)["nics"][0]["network"]["forwards"][0]["host_port"],
        2222
    );
    act(&app, |_| {}, |s| s.remove_forward(&forwards[0]));
    assert!(settings(&app).current().unwrap().forwards.is_empty());

    // A bad port is refused in the dialog, which stays open.
    act(
        &app,
        |s| {
            s.host_port = "x".into();
            s.guest_port = "22".into();
        },
        NetworkSettings::add_forward,
    );
    assert!(matches!(app.borrow_mut().dialog(), Some(Open::Settings(_))));
    let notes = app.borrow().notes().to_vec();
    assert!(notes.last().unwrap().contains("host port"), "{notes:?}");
}

#[test]
fn options_set_autostart_and_shared_folders_and_usb_rules_change_on_hardware() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    let spec = |app: &Rc<RefCell<Vmcraft>>| {
        let bundle = app.borrow().context().bundle.unwrap();
        let text = std::fs::read_to_string(std::path::Path::new(&bundle).join("vm.json")).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()
    };
    app.borrow_mut().fire("vm.settings");
    assert_eq!(settings(&app).page, ui_egui::settings::HARDWARE);

    // The Options page shows its sections.
    act(
        &app,
        |s| s.page = ui_egui::settings::OPTIONS,
        |_| Err("nothing to run".into()),
    );
    let fixture = {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1200.0, 1000.0))
            .idle(30);
        fixture
    };
    for label in ["Clipboard", "Start with this computer", "Shared folders"] {
        assert!(fixture.by_label(label).is_some(), "{label} is listed");
    }
    drop(fixture);
    for (pane, labels) in [
        (
            Pane::Autostart,
            &["Start this VM when the computer starts"][..],
        ),
        (
            Pane::Shares,
            &["Add Folder", "Folder on this computer", "Name in the guest"][..],
        ),
    ] {
        show_pane(&app, pane);
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1200.0, 1000.0))
            .idle(30);
        for label in labels {
            assert!(fixture.by_label(label).is_some(), "{label} is shown");
        }
    }

    // Starting with the computer, then a bad delay refused in the dialog.
    act(
        &app,
        |s| {
            s.autostart_on = true;
            s.autostart_order = "5".into();
            s.autostart_delay = "30".into();
        },
        NetworkSettings::set_autostart,
    );
    let opened = settings(&app);
    assert_eq!(opened.page, ui_egui::settings::OPTIONS, "the page stays");
    assert_eq!(
        (
            opened.autostart.on,
            opened.autostart.order,
            opened.autostart.delay_secs
        ),
        (true, 5, 30)
    );
    assert_eq!(spec(&app)["autostart"]["delay_secs"], 30);
    act(
        &app,
        |s| s.autostart_delay = "4000".into(),
        NetworkSettings::set_autostart,
    );
    let notes = app.borrow().notes().to_vec();
    assert!(notes.last().unwrap().contains("delay"), "{notes:?}");

    // A shared folder, added and removed.
    let folder = dir.path().join("Projects");
    std::fs::create_dir(&folder).unwrap();
    act(
        &app,
        |s| {
            s.share_path = folder.to_str().unwrap().into();
            s.share_read_only = true;
        },
        NetworkSettings::add_share,
    );
    let shares = settings(&app).shares;
    assert_eq!(shares.len(), 1);
    assert_eq!(
        (
            shares[0].name.as_str(),
            shares[0].read_only,
            shares[0].present
        ),
        ("Projects", true, Some(true))
    );
    assert_eq!(
        shares[0].guest_path.as_deref(),
        Some("/mnt/shared/Projects")
    );
    assert!(
        settings(&app)
            .shares_note
            .unwrap()
            .contains("shared folders")
    );
    act(&app, |_| {}, |s| s.remove_share("Projects"));
    assert!(settings(&app).shares.is_empty());
    act(
        &app,
        |s| s.share_path = "relative".into(),
        NetworkSettings::add_share,
    );
    let notes = app.borrow().notes().to_vec();
    assert!(notes.last().unwrap().contains("full path"), "{notes:?}");

    // USB rules: auto-connect turned off, then the rule removed.
    let bundle = app.borrow().context().bundle.unwrap();
    app.borrow_mut()
        .answer_dialog(Ok(ui_egui::dialogs::Outcome::Run {
            id: "vm.usb-rule-add".into(),
            arguments: args(
                json!({"bundle": bundle, "vendor": "0781", "product": "5583",
                               "label": "Backup stick"}),
            ),
        }));
    let rules = settings(&app).usb_rules;
    assert_eq!(rules.len(), 1);
    assert!(rules[0].auto_connect);
    assert_eq!(rules[0].name(), "Backup stick (0781:5583)");
    act(&app, |_| {}, |s| s.set_usb_auto(&rules[0], false));
    let rules = settings(&app).usb_rules;
    assert!(!rules[0].auto_connect);
    assert_eq!(rules[0].label.as_deref(), Some("Backup stick"), "kept");
    act(&app, |_| {}, |s| s.remove_usb_rule(&rules[0]));
    assert!(settings(&app).usb_rules.is_empty());
    assert_eq!(spec(&app).get("usb"), None);
}

/// HW.1: the CD/DVD pane puts a disc image in the drive and ejects it, coming back on
/// the same pane each time; the drive can be removed while the VM is shut down.
#[test]
fn a_cd_dvd_drive_takes_a_disc_ejects_it_and_goes() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    let iso = dir.path().join("installer.iso");
    std::fs::write(&iso, b"not really a disc").unwrap();
    app.borrow_mut().fire("vm.settings");
    show_pane(&app, Pane::Cdrom(0));
    let opened = settings(&app);
    let drive = opened.cdroms[0].id.clone();
    assert_eq!(opened.cdroms[0].image, None);
    // Nothing typed: Put In says what to do.
    assert!(opened.put_in_cdrom().unwrap_err().contains("disc image"));
    assert!(opened.eject_cdrom().unwrap_err().contains("empty already"));
    {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1400.0, 1000.0))
            .idle(6);
        for label in [
            "Put In",
            "Eject",
            "Remove Drive",
            "Disc image on this computer",
        ] {
            assert!(fixture.by_label(label).is_some(), "{label} is shown");
        }
        assert!(
            fixture
                .texts()
                .iter()
                .any(|t| t.text.contains(&format!("CD/DVD drive {drive}")))
        );
    }

    act(
        &app,
        |s| s.picked_cdrom_image(iso.to_str().unwrap()),
        NetworkSettings::put_in_cdrom,
    );
    let back = settings(&app);
    assert_eq!(back.pane(), Some(Pane::Cdrom(0)), "back on the same pane");
    assert_eq!(back.cdroms[0].image.as_deref(), iso.to_str());

    act(&app, |_| {}, NetworkSettings::eject_cdrom);
    assert_eq!(settings(&app).cdroms[0].image, None);

    act(&app, |_| {}, NetworkSettings::remove_cdrom);
    assert!(settings(&app).cdroms.iter().all(|c| c.id != drive));
}

/// Memory and processors change from their panes while the VM is shut down (HW.4), and
/// Settings comes back on the same pane showing the new values.
#[test]
fn memory_and_processors_change_from_settings() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    show_pane(&app, Pane::Memory);
    {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1400.0, 1000.0))
            .idle(6);
        for label in ["Memory (MiB)", "4 GiB", "Apply", "Memory"] {
            assert!(fixture.by_label(label).is_some(), "{label} is shown");
        }
        // UI.9: the slider's legend, from the guide for a Linux guest.
        let texts = fixture.texts();
        assert!(
            texts
                .iter()
                .any(|t| t.text.contains("Guest minimum: 512 MiB")),
            "{texts:?}"
        );
    }
    // Junk is refused with why.
    let mut junk = settings(&app);
    junk.memory_text = "lots".into();
    assert!(junk.set_memory().unwrap_err().contains("whole number"));

    act(
        &app,
        |s| s.memory_text = "4096".into(),
        NetworkSettings::set_memory,
    );
    let back = settings(&app);
    assert_eq!(back.pane(), Some(Pane::Memory), "back on the same pane");
    assert_eq!(back.memory_text, "4096");

    app.borrow_mut().dialog();
    show_pane(&app, Pane::Processors);
    act(
        &app,
        |s| {
            s.cpus_text = "1".into();
            s.cpu_model_wanted = "x86-64-v3".into();
        },
        NetworkSettings::set_cpus,
    );
    let back = settings(&app);
    assert_eq!(back.pane(), Some(Pane::Processors));
    assert_eq!(back.cpus_text, "1");
    assert_eq!(back.cpu_model_wanted, "x86-64-v3");
    assert_eq!(back.cpu_extras_wanted.cores_text, "1", "cores follow");
    assert!(!back.cpu_extras_wanted.perf_counters);

    // UI.9: cores per processor and the counters; a layout that can't be is refused.
    {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1400.0, 1000.0))
            .idle(6);
        for label in [
            "Cores per processor",
            "Give the guest the processor's virtualization extensions (nested VMs)",
            "Give the guest the processor's performance counters",
        ] {
            assert!(fixture.by_label(label).is_some(), "{label} is shown");
        }
    }
    let mut odd = settings(&app);
    odd.cpus_text = "1".into();
    odd.cpu_extras_wanted.cores_text = "2".into();
    assert!(odd.set_cpus().unwrap_err().contains("divides"));
    let mut counters = settings(&app);
    counters.cpu_extras_wanted.perf_counters = true;
    match counters.set_cpus().unwrap() {
        ui_egui::dialogs::Outcome::Run { id, arguments } => {
            assert_eq!(id, "vm.set-cpus");
            assert_eq!(arguments["perf-counters"], true);
            assert_eq!(arguments["cores-per-socket"], 1);
            assert!(arguments.get("nested").is_none(), "unchanged: not sent");
        }
        other => panic!("{other:?}"),
    }
}

/// Connect at Power On (UI.9) on a CD/DVD drive and an adapter, through the engine;
/// this computer's drives are offered as buttons when it has some.
#[test]
fn drives_and_adapters_choose_to_connect_at_power_on() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    show_pane(&app, Pane::Cdrom(0));
    act(
        &app,
        |_| {},
        |s| s.connect_at_power_on(&s.cdroms[0].id, false),
    );
    let back = settings(&app);
    assert_eq!(back.pane(), Some(Pane::Cdrom(0)));
    assert!(!back.cdroms[0].connect_at_power_on);
    show_pane(&app, Pane::Adapter(0));
    act(
        &app,
        |_| {},
        |s| s.connect_at_power_on(&s.adapters[0].id, false),
    );
    assert!(!settings(&app).adapters[0].connect_at_power_on);

    // A made-up drive of this computer is offered; the engine checks it for real.
    match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => {
            let given = (**settings).clone().with_host_drives(Ok(json!({"drives": [
                {"path": "/dev/sr0", "name": "sr0", "model": "ACME BD-ROM"},
                {"path": "relative", "name": "x", "model": "bad"}
            ]})));
            **settings = given;
            settings.show_pane(Pane::Cdrom(0));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        settings(&app).host_drives,
        [("/dev/sr0".to_owned(), "ACME BD-ROM".to_owned())]
    );
    {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1400.0, 1000.0))
            .idle(6);
        for label in ["Use ACME BD-ROM (/dev/sr0)", "Connect at power on"] {
            assert!(fixture.by_label(label).is_some(), "{label} is shown");
        }
    }
    match settings(&app).use_host_drive("/dev/sr0").unwrap() {
        ui_egui::dialogs::Outcome::Run { id, arguments } => {
            assert_eq!(id, "vm.cdrom");
            assert_eq!(arguments["host-drive"], "/dev/sr0");
        }
        other => panic!("{other:?}"),
    }
}

/// The USB version and the sound devices (UI.9) change from their panes, through the
/// engine.
#[test]
fn usb_version_and_sound_devices_change_from_settings() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    show_pane(&app, Pane::Usb);
    {
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture
            .commands(input)
            .room(Vec2::new(1400.0, 1000.0))
            .idle(6);
        for label in ["USB 3", "USB 2.0", "Apply USB Version"] {
            assert!(fixture.by_label(label).is_some(), "{label} is shown");
        }
    }
    act(
        &app,
        |s| s.usb_version_wanted = "2.0".into(),
        NetworkSettings::set_usb_version,
    );
    assert_eq!(settings(&app).usb_version_wanted, "2.0");
    assert_eq!(settings(&app).pane(), Some(Pane::Usb));

    act(
        &app,
        |s| {
            *s = s.clone().with_sound_devices(Ok(json!({"outputs": [
                {"name": "alsa_output.pci-0000_00_1f.3.analog-stereo",
                 "description": "Built-in Audio"}
            ], "inputs": []})));
            s.show_pane(Pane::Sound);
            s.sound_output_wanted = "alsa_output.pci-0000_00_1f.3.analog-stereo".into();
        },
        NetworkSettings::set_sound_devices,
    );
    let back = settings(&app);
    assert_eq!(
        back.sound_output_wanted,
        "alsa_output.pci-0000_00_1f.3.analog-stereo"
    );
    assert_eq!(back.sound_input_wanted, "", "the default");
}

#[test]
fn clicking_the_options_tab_shows_its_page() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    let input = app.borrow_mut().command_input();
    let shown = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture
        .commands(input)
        .room(Vec2::new(1200.0, 1000.0))
        .idle(30);
    let options = fixture.by_label("Options").expect("the Options tab");
    fixture.click(&options).idle(4);
    assert_eq!(settings(&app).page, ui_egui::settings::OPTIONS);
}

/// Settings over `app`, drawn and settled.
fn drawn(app: &Rc<RefCell<Vmcraft>>) -> Fixture {
    let input = app.borrow_mut().command_input();
    let shown = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture
        .commands(input)
        .room(Vec2::new(1200.0, 1000.0))
        .idle(30);
    fixture
}

fn click(fixture: &mut Fixture, label: &str) {
    let button = fixture.by_label(label).expect(label);
    fixture.click(&button).idle(6);
}

fn edit(app: &Rc<RefCell<Vmcraft>>, change: impl FnOnce(&mut NetworkSettings)) {
    match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => change(settings),
        other => panic!("Settings is open, not {other:?}"),
    }
}

/// Settings read afresh: what the VM really has.
fn saved(app: &Rc<RefCell<Vmcraft>>) -> NetworkSettings {
    app.borrow_mut().fire("vm.settings");
    settings(app)
}

#[test]
fn closing_settings_without_changes_asks_nothing() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    let mut fixture = drawn(&app);
    click(&mut fixture, "Close");
    assert!(app.borrow_mut().dialog().is_none());
}

#[test]
fn closing_settings_with_changes_asks_and_apply_keeps_them_all() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    edit(&app, |s| {
        s.memory_text = "3072".into();
        s.chosen = "quiet".into();
        s.options_wanted.close_tab = true;
    });
    let mut fixture = drawn(&app);
    click(&mut fixture, "Close");
    assert!(settings(&app).is_asking());
    let texts = fixture.texts();
    assert!(
        texts
            .iter()
            .any(|t| t.text.contains("Memory, Network adapter net0 and Power")),
        "{texts:?}"
    );

    // Keep Editing goes back to them.
    click(&mut fixture, "Keep Editing");
    let back = settings(&app);
    assert!(!back.is_asking());
    assert_eq!(back.memory_text, "3072");

    click(&mut fixture, "Close");
    click(&mut fixture, "Apply");
    assert!(app.borrow_mut().dialog().is_none(), "applied and closed");
    let now = saved(&app);
    assert_eq!(now.memory_text, "3072");
    assert_eq!(now.chosen, "quiet");
    assert!(now.options.close_tab);
}

#[test]
fn changes_not_wanted_are_dropped_only_when_said_so() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    let before = settings(&app).memory_text;
    edit(&app, |s| s.memory_text = "3072".into());
    let mut fixture = drawn(&app);
    click(&mut fixture, "Close");
    click(&mut fixture, "Don't Apply");
    assert!(app.borrow_mut().dialog().is_none());
    assert_eq!(saved(&app).memory_text, before);
}

#[test]
fn a_change_that_cant_be_applied_brings_its_pane_back() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    edit(&app, |s| {
        s.memory_text = "3072".into();
        s.options_wanted.auto_on = true;
        s.options_wanted.auto_hours = "often".into();
    });
    let mut fixture = drawn(&app);
    click(&mut fixture, "Close");
    click(&mut fixture, "Apply");
    let back = settings(&app);
    assert!(!back.is_asking());
    assert_eq!(back.pane(), Some(Pane::Snapshots));
    assert_eq!(back.memory_text, "3072", "nothing typed is lost");
    assert_eq!(back.options_wanted.auto_hours, "often");
}

#[test]
fn what_the_backend_refuses_stays_typed_and_the_rest_is_applied() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    edit(&app, |s| {
        s.memory_text = "3072".into();
        s.cdrom_path = String::new();
        s.share_path = "/no/such/folder".into();
        s.options_wanted.close_tab = true;
    });
    let answer = match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => settings.apply_all(),
        other => panic!("{other:?}"),
    };
    app.borrow_mut().answer_dialog(answer);
    let back = settings(&app);
    assert_eq!(back.share_path, "/no/such/folder");
    assert_eq!(back.edits().len(), 1, "{:?}", back.edits());
    assert!(back.options.close_tab, "applied before the refusal");
}

/// Each pane has its own Apply, and Settings is read afresh after it: what was typed in
/// the other panes stays.
#[test]
fn one_panes_apply_keeps_the_other_panes_changes() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    act(
        &app,
        |s| {
            s.memory_text = "3072".into();
            s.cpus_text = "1".into();
            s.options_wanted.full_screen = true;
        },
        NetworkSettings::set_memory,
    );
    let back = settings(&app);
    assert_eq!(back.memory_text, "3072");
    assert_eq!(back.cpus_text, "1");
    assert!(back.options_wanted.full_screen && !back.options.full_screen);
    let left: Vec<String> = back.edits().into_iter().map(|e| e.what).collect();
    assert_eq!(left, ["Processors", "Power"]);
}

#[test]
fn a_network_picked_for_one_adapter_stays_while_another_is_shown() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    act(
        &app,
        |s| {
            s.start_adding();
            s.add.kind = "nic".into();
        },
        NetworkSettings::add_device,
    );
    show_pane(&app, Pane::Adapter(0));
    edit(&app, |s| s.chosen = "quiet".into());
    show_pane(&app, Pane::Adapter(1));
    assert_eq!(settings(&app).chosen, "nat");
    show_pane(&app, Pane::Adapter(0));
    assert_eq!(settings(&app).chosen, "quiet");
    show_pane(&app, Pane::Adapter(1));
    let answer = match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => settings.apply_all(),
        other => panic!("{other:?}"),
    };
    app.borrow_mut().answer_dialog(answer);
    let attached: Vec<String> = saved(&app)
        .adapters
        .iter()
        .map(|a| a.attached.clone())
        .collect();
    assert_eq!(attached, ["quiet", "nat"]);
}

/// Enter answers the question with its default button, as in every other dialog, also
/// when Settings was closed from a field being typed in.
#[test]
fn enter_applies_the_changes_when_settings_asks() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    let mut fixture = drawn(&app);
    let field = fixture.by_label("Memory (MiB)").expect("the memory field");
    fixture.click(&field).idle(4);
    edit(&app, |s| s.memory_text = "3072".into());
    click(&mut fixture, "Close");
    assert!(settings(&app).is_asking());
    let enter = |pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    fixture.frame(vec![enter(true)]);
    fixture.frame(vec![enter(false)]);
    fixture.idle(6);
    assert!(app.borrow_mut().dialog().is_none(), "answered");
    assert_eq!(saved(&app).memory_text, "3072");
}
