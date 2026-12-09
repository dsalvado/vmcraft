//! The console view in the window, against a fake QEMU display: the backend hands out a
//! socket served by a D-Bus peer playing `org.qemu.Display1.Console`, which then sends
//! the window frames.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::commands::Registry;
use serde_json::{Map, Value, json};
use ui_egui::backend::Backend;
use ui_egui::{BuildInfo, Vmcraft};
use zbus::blocking::Connection;

const XRGB: u32 = 0x2002_0888;
const LISTENER: &str = "/org/qemu/Display1/Listener";
const LISTENER_IFACE: &str = "org.qemu.Display1.Listener";

/// The fake console: hands each listener connection to the test.
struct FakeConsole {
    listeners: Mutex<mpsc::Sender<Connection>>,
}

#[zbus::interface(name = "org.qemu.Display1.Console")]
impl FakeConsole {
    async fn register_listener(&self, listener: zbus::zvariant::OwnedFd) {
        let stream = UnixStream::from(std::os::fd::OwnedFd::from(listener));
        let sender = self.listeners.lock().unwrap().clone();
        std::thread::spawn(move || {
            let connection = zbus::blocking::connection::Builder::async_io_unix_stream(stream)
                .server(zbus::Guid::generate())
                .unwrap()
                .p2p()
                .build()
                .unwrap();
            sender.send(connection).unwrap();
        });
    }

    #[zbus(property)]
    fn label(&self) -> String {
        "fake".into()
    }

    #[zbus(property)]
    fn width(&self) -> u32 {
        2
    }

    #[zbus(property)]
    fn height(&self) -> u32 {
        2
    }
}

/// A backend with one running VM whose display is the fake.
struct Canned {
    described: Value,
    running: Arc<AtomicBool>,
    displays: mpsc::Sender<Connection>,
    listeners: mpsc::Sender<Connection>,
    consoles: Rc<RefCell<usize>>,
}

impl Backend for Canned {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.described.clone())
    }

    fn run(&mut self, id: &str, _arguments: &Map<String, Value>) -> Result<Value, String> {
        let running = self.running.load(Ordering::SeqCst);
        match id {
            "library.list" => Ok(json!({"vms": [{"bundle": "/vms/Web.vmcraft", "name": "Web",
                                                 "running": running, "present": true}]})),
            "vm.status" => Ok(json!({"running": running,
                                     "state": if running { "running" } else { "stopped" }})),
            "vm.console" => {
                *self.consoles.borrow_mut() += 1;
                Ok(json!({"display": "dbus"}))
            }
            other => Err(format!("{other} isn't canned")),
        }
    }

    fn place(&self) -> String {
        "this test".into()
    }

    fn open_display(&mut self, bundle: &str) -> Result<UnixStream, String> {
        assert_eq!(bundle, "/vms/Web.vmcraft");
        if !self.running.load(Ordering::SeqCst) {
            return Err("the VM is not running".into());
        }
        let (ours, theirs) = UnixStream::pair().unwrap();
        let fake = FakeConsole {
            listeners: Mutex::new(self.listeners.clone()),
        };
        let displays = self.displays.clone();
        std::thread::spawn(move || {
            let display = zbus::blocking::connection::Builder::async_io_unix_stream(theirs)
                .server(zbus::Guid::generate())
                .unwrap()
                .p2p()
                .serve_at("/org/qemu/Display1/Console_0", fake)
                .unwrap()
                .build()
                .unwrap();
            let _ = displays.send(display);
        });
        Ok(ours)
    }
}

struct Setup {
    app: Rc<RefCell<Vmcraft>>,
    fixture: Fixture,
    running: Arc<AtomicBool>,
    displays: mpsc::Receiver<Connection>,
    listeners: mpsc::Receiver<Connection>,
    consoles: Rc<RefCell<usize>>,
}

fn setup() -> Setup {
    let running = Arc::new(AtomicBool::new(true));
    let (displays_tx, displays) = mpsc::channel();
    let (listeners_tx, listeners) = mpsc::channel();
    let consoles = Rc::new(RefCell::new(0));
    let backend = Canned {
        described: Registry::default().describe(),
        running: Arc::clone(&running),
        displays: displays_tx,
        listeners: listeners_tx,
        consoles: Rc::clone(&consoles),
    };
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(backend),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    let input = app.borrow_mut().command_input();
    let drawn = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| drawn.borrow_mut().ui(ui));
    fixture.commands(input).room(Vec2::new(1200.0, 900.0));
    Setup {
        app,
        fixture,
        running,
        displays,
        listeners,
        consoles,
    }
}

/// Draws frames until `done` holds, for at most ten seconds.
fn until(setup: &mut Setup, what: &str, done: impl Fn(&Vmcraft) -> bool) {
    let started = Instant::now();
    loop {
        setup.fixture.idle(1);
        if done(&setup.app.borrow()) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "never happened: {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn send<B: serde::Serialize + zbus::zvariant::DynamicType>(
    listener: &Connection,
    method: &str,
    body: &B,
) {
    listener
        .call_method(None::<&str>, LISTENER, Some(LISTENER_IFACE), method, body)
        .unwrap();
}

#[test]
fn a_running_vm_shows_its_console_and_lets_it_go_when_it_stops() {
    let mut setup = setup();
    // The summary page opens the console for its live copy.
    setup.fixture.idle(1);
    let display = setup
        .displays
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let listener = setup
        .listeners
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let pixels: Vec<u8> = [0x00ff_0000_u32, 0x0000_ff00, 0x0000_00ff, 0x00ff_ffff]
        .iter()
        .flat_map(|p| p.to_ne_bytes())
        .collect();
    send(&listener, "Scanout", &(2_u32, 2_u32, 8_u32, XRGB, pixels));
    until(&mut setup, "the screen arrives", |app| {
        app.console().and_then(|view| view.size()) == Some([2, 2])
    });
    setup.fixture.idle(2);
    assert!(
        setup.fixture.by_label("Console").is_some(),
        "the summary shows the live copy"
    );
    assert!(setup.fixture.by_label("Devices").is_some());

    // Open Console puts it in the tab; Show Summary goes back.
    setup.app.borrow_mut().fire("vm.console");
    setup.fixture.idle(2);
    assert_eq!(*setup.consoles.borrow(), 1, "the engine was asked first");
    assert!(setup.app.borrow().context().console_shown);
    assert!(setup.fixture.by_label("Show Summary").is_some());
    assert!(
        setup.fixture.by_label("Devices").is_none(),
        "the console replaces the summary"
    );
    // An update to the same surface patches it.
    send(
        &listener,
        "Update",
        &(1_i32, 1_i32, 1_i32, 1_i32, 4_u32, XRGB, vec![0_u8; 4]),
    );
    setup.fixture.idle(2);
    assert_eq!(
        setup.app.borrow().console().and_then(|view| view.size()),
        Some([2, 2])
    );
    assert!(setup.app.borrow().context().console_fit);
    setup.app.borrow_mut().fire("view.fit-console");
    assert!(!setup.app.borrow().context().console_fit, "1:1 now");
    setup.fixture.idle(2);
    setup.app.borrow_mut().fire("view.summary");
    setup.fixture.idle(2);
    assert!(!setup.app.borrow().context().console_shown);
    assert!(setup.fixture.by_label("Devices").is_some());

    // The VM stops: QEMU's display goes, and the window reads the VM's state again.
    setup.app.borrow_mut().fire("vm.console");
    setup.running.store(false, Ordering::SeqCst);
    drop(listener);
    drop(display);
    until(&mut setup, "the console lets go", |app| {
        app.console().is_none() && app.context().running == Some(false)
    });
    setup.fixture.idle(2);
    assert!(
        !setup.app.borrow().context().console_shown,
        "a stopped VM shows its summary"
    );
    assert!(setup.fixture.by_label("Devices").is_some());
}

#[test]
fn a_display_that_cant_open_is_said() {
    let mut setup = setup();
    setup.running.store(false, Ordering::SeqCst);
    // The tab still thinks the VM runs; opening its display fails.
    setup.fixture.idle(2);
    let failure = setup
        .app
        .borrow()
        .console()
        .and_then(|view| view.failure().map(str::to_owned));
    assert_eq!(failure.as_deref(), Some("the VM is not running"));
}
