//! The window at launch (UI.20): the VM tabs open last time come back, each VM page
//! draws without egui's ID clash warnings, and shows what it last read while the engine
//! answers.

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

/// An engine on `dir` with two VMs.
fn local(dir: &TempDir) -> Local {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    let mut local = Local(Engine::new(host), Registry::default());
    for name in ["Desk", "Lab"] {
        local
            .run(
                "vm.create",
                &args(json!({"folder": dir.path(), "name": name, "disk-gib": 0})),
            )
            .unwrap();
    }
    local
}

/// Texts of egui's ID clash warnings drawn in the last frame.
fn clashes(fixture: &Fixture) -> Vec<String> {
    fixture
        .texts()
        .iter()
        .filter(|t| t.text.contains(" use of ") && t.text.contains(" ID "))
        .map(|t| t.text.clone())
        .collect()
}

#[test]
fn vm_pages_draw_without_id_clashes() {
    let dir = TempDir::new().unwrap();
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(local(&dir)),
        BuildInfo::UNKNOWN,
        false,
    )));
    let drawn = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| drawn.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1400.0, 1000.0));
    fixture.idle(2);
    let mut seen = clashes(&fixture);
    // A VM's page shown for the first time, another, and the first again.
    for at in [0, 1, 0] {
        app.borrow_mut().show_vm(at);
        for _ in 0..4 {
            fixture.idle(1);
            seen.extend(clashes(&fixture));
        }
    }
    seen.dedup();
    assert!(seen.is_empty(), "{seen:#?}");
}

/// A Windows 11 VM as people make them: a TPM, the installer and virtio-win in two
/// CD/DVD drives. Its tabs clicked back and forth, and the window resized and moved,
/// draw no ID clash warnings either.
/// The engine, with the VM whose bundle ends in `Win.vmcraft` running: no guest agent
/// yet, its console not served here.
struct Running(Local);

impl Backend for Running {
    fn describe(&mut self) -> Result<Value, String> {
        self.0.describe()
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        let win = arguments
            .get("bundle")
            .and_then(Value::as_str)
            .is_some_and(|b| b.ends_with("Win.vmcraft"));
        let answer = match id {
            "vm.status" if win => json!({"running": true, "state": "running",
                                         "agent": false, "clipboard_agent": false}),
            "vm.tools" if win => json!({"state": "missing",
                "why": "No guest agent is running in the guest (it may still be starting)."}),
            "vm.addresses" if win => json!({"running": true, "adapters": [
                {"id": "net0", "mac": "52:54:00:89:82:2a", "addresses": ["192.168.1.40"]}]}),
            "vm.device-status" if win => json!({
                "running": true, "accelerator": "kvm", "cpus": 4, "cpu_model": "host",
                "memory_mib": 8192, "displays": 1, "disks": [],
                "cdroms": [{"id": "cd0", "image": "/isos/win.iso", "inserted": "/isos/win.iso"},
                           {"id": "cd1", "image": "/isos/virtio-win.iso",
                            "inserted": "/isos/virtio-win.iso"}],
                "nics": [{"id": "net0", "model": "e1000e", "mac": "52:54:00:89:82:2a",
                          "mode": "bridged", "network": "bridged-eth0", "connected": true}],
                "usb": [], "usb_rules": 0, "shares": []}),
            "vm.console" if win => return Err("The console isn't served in this test.".into()),
            _ => return self.0.run(id, arguments),
        };
        Ok(answer)
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

#[test]
fn switching_tabs_and_moving_the_window_draw_without_id_clashes() {
    tabs_and_moves_draw_without_id_clashes(false);
}

#[test]
fn a_running_vm_s_page_draws_without_id_clashes() {
    tabs_and_moves_draw_without_id_clashes(true);
}

fn tabs_and_moves_draw_without_id_clashes(running: bool) {
    let dir = TempDir::new().unwrap();
    let mut local = local(&dir);
    let iso = dir.path().join("win.iso");
    std::fs::write(&iso, b"not really").unwrap();
    let virtio = dir.path().join("virtio-win.iso");
    std::fs::write(&virtio, b"not really").unwrap();
    let made = local
        .run(
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "Win", "disk-gib": 0,
                         "guest": "windows", "iso": iso, "tpm": true})),
        )
        .unwrap();
    let bundle = made["bundle"].as_str().unwrap().to_owned();
    local
        .run(
            "vm.cdrom-add",
            &args(json!({"bundle": bundle, "image": virtio})),
        )
        .unwrap();
    let backend: Box<dyn Backend> = if running {
        Box::new(Running(local))
    } else {
        Box::new(local)
    };
    let app = Rc::new(RefCell::new(Vmcraft::new(
        backend,
        BuildInfo::UNKNOWN,
        false,
    )));
    let drawn = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| drawn.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1400.0, 1000.0));
    fixture.idle(2);
    let mut seen = clashes(&fixture);
    for at in 0..3 {
        app.borrow_mut().show_vm(at);
    }
    fixture.idle(3);
    seen.extend(clashes(&fixture));
    // Clicking each tab, as people switch.
    for name in ["Desk", "Win", "Lab", "Win", "Home"] {
        let tab = fixture
            .texts()
            .iter()
            .find(|t| t.text == name && t.rect.top() < 90.0)
            .map(|t| t.rect.center());
        assert!(tab.is_some(), "the {name} tab is drawn");
        if let Some(at) = tab {
            fixture.frame(vec![egui::Event::PointerMoved(at)]);
            seen.extend(clashes(&fixture));
            fixture.frame(vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }]);
            seen.extend(clashes(&fixture));
            fixture.frame(vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            seen.extend(clashes(&fixture));
            for _ in 0..3 {
                fixture.idle(1);
                seen.extend(clashes(&fixture));
            }
        }
    }
    // The title bar dragged, as moving the window does.
    let from = egui::pos2(700.0, 8.0);
    let mut drag = vec![
        egui::Event::PointerMoved(from),
        egui::Event::PointerButton {
            pos: from,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    for step in 1..8 {
        drag.push(egui::Event::PointerMoved(
            from + Vec2::new(step as f32 * 20.0, 4.0),
        ));
        fixture.frame(std::mem::take(&mut drag));
        seen.extend(clashes(&fixture));
    }
    fixture.frame(vec![egui::Event::PointerButton {
        pos: from + Vec2::new(140.0, 4.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    seen.extend(clashes(&fixture));
    // The window resized, as moving it between screens or maximizing does.
    app.borrow_mut().show_vm(2);
    for size in [(1000.0, 700.0), (1920.0, 1080.0), (1400.0, 1000.0)] {
        fixture.room(Vec2::new(size.0, size.1));
        for _ in 0..3 {
            fixture.idle(1);
            seen.extend(clashes(&fixture));
        }
    }
    seen.sort();
    seen.dedup();
    assert!(seen.is_empty(), "{seen:#?}");
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

#[test]
fn the_tabs_open_last_time_come_back_with_their_last_page() {
    let dir = TempDir::new().unwrap();
    let first = Vmcraft::new(Box::new(local(&dir)), BuildInfo::UNKNOWN, false).with_kept_tabs();
    let app = Rc::new(RefCell::new(first));
    let drawn = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| drawn.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1400.0, 1000.0));
    fixture.idle(2);
    // Both VMs' tabs open, Desk in front.
    app.borrow_mut().show_vm(1);
    app.borrow_mut().show_vm(0);
    fixture.idle(3);
    assert!(shows(&fixture, "Virtual machine details"));

    // The window closes and opens again, as the app does at its next launch, on an
    // engine that answers nothing about VMs yet: the tabs come back, Desk in front,
    // and its page draws from what was read last time.
    struct Slow(Local);
    impl Backend for Slow {
        fn describe(&mut self) -> Result<Value, String> {
            self.0.describe()
        }
        fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
            match id {
                "vm.info" | "snapshot.list" | "vm.compatibility" => Err("not yet".into()),
                _ => self.0.run(id, arguments),
            }
        }
        fn place(&self) -> String {
            "this test".into()
        }
    }
    let local2 = Local(
        Engine::new({
            let mut host = Host::empty(dir.path().join("run"));
            host.qemu_version = Some((8, 2));
            host.library = dir.path().join("library");
            host.networks = dir.path().join("networks.json");
            host.netd_socket = dir.path().join("netd.sock");
            host
        }),
        Registry::default(),
    );
    *app.borrow_mut() =
        Vmcraft::new(Box::new(Slow(local2)), BuildInfo::UNKNOWN, false).with_kept_tabs();
    fixture.idle(3);
    let titles: Vec<String> = fixture
        .texts()
        .iter()
        .filter(|t| t.rect.top() < 70.0)
        .map(|t| t.text.clone())
        .collect();
    assert!(
        titles.iter().any(|t| t == "Desk") && titles.iter().any(|t| t == "Lab"),
        "both tabs are back: {titles:?}"
    );
    let front = app.borrow().context().bundle.clone().unwrap_or_default();
    assert!(
        front.contains("Desk"),
        "the one in front last time is in front: {front}"
    );
    assert!(
        shows(&fixture, "q35"),
        "the page shows the details read last time"
    );
}
