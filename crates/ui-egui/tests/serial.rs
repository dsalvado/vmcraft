//! The serial console in the window: the backend hands out one end of a socket pair,
//! the test plays the guest on the other.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use craft::ui::testing::Fixture;
use egui::{Event, Key, Modifiers, Vec2};
use engine::commands::Registry;
use serde_json::{Map, Value, json};
use ui_egui::backend::Backend;
use ui_egui::{BuildInfo, Vmcraft};

/// A backend with one running VM whose serial port is a socket pair.
struct Canned {
    described: Value,
    running: Arc<AtomicBool>,
    guests: mpsc::Sender<UnixStream>,
}

impl Backend for Canned {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.described.clone())
    }

    fn run(&mut self, id: &str, _arguments: &Map<String, Value>) -> Result<Value, String> {
        let running = self.running.load(Ordering::SeqCst);
        match id {
            "library.list" => Ok(
                json!({"vms": [{"bundle": "/vms/Cloud.vmcraft", "name": "Cloud",
                                                 "running": running, "present": true}]}),
            ),
            "vm.status" => Ok(json!({"running": running,
                                     "state": if running { "running" } else { "stopped" }})),
            "vm.serial-console" => Ok(json!({"serial": "com1"})),
            other => Err(format!("{other} isn't canned")),
        }
    }

    fn place(&self) -> String {
        "this test".into()
    }

    fn open_serial(&mut self, bundle: &str) -> Result<UnixStream, String> {
        assert_eq!(bundle, "/vms/Cloud.vmcraft");
        let (ours, theirs) = UnixStream::pair().unwrap();
        self.guests.send(theirs).unwrap();
        Ok(ours)
    }
}

struct Setup {
    app: Rc<RefCell<Vmcraft>>,
    fixture: Fixture,
    running: Arc<AtomicBool>,
    guests: mpsc::Receiver<UnixStream>,
    fired: Rc<RefCell<Vec<String>>>,
}

fn setup() -> Setup {
    let running = Arc::new(AtomicBool::new(true));
    let (guests_tx, guests) = mpsc::channel();
    let backend = Canned {
        described: Registry::default().describe(),
        running: Arc::clone(&running),
        guests: guests_tx,
    };
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(backend),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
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
    fixture.commands(input).room(Vec2::new(1200.0, 900.0));
    Setup {
        app,
        fixture,
        running,
        guests,
        fired,
    }
}

/// One frame of `events`, as the desktop driver runs it.
fn typed(setup: &mut Setup, events: Vec<Event>) {
    let input = setup.app.borrow_mut().command_input();
    setup.fixture.commands(input).frame(events);
    let fired = std::mem::take(&mut *setup.fired.borrow_mut());
    for id in fired {
        setup.app.borrow_mut().fire(&id);
    }
}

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

/// Reads what the window sent the guest until it is `expected`.
fn guest_reads(guest: &mut UnixStream, expected: &[u8]) {
    guest
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut got = vec![0_u8; expected.len()];
    guest.read_exact(&mut got).unwrap();
    assert_eq!(got, expected, "{:?}", String::from_utf8_lossy(&got));
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn the_serial_console_shows_the_guest_and_types_into_it() {
    let mut setup = setup();
    setup.fixture.idle(1);
    setup.app.borrow_mut().fire("vm.serial-console");
    setup.fixture.idle(1);
    let mut guest = setup.guests.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(setup.app.borrow().context().serial_shown);
    assert!(
        setup
            .fixture
            .by_label("Click the terminal to type into the VM.")
            .is_some()
    );

    guest
        .write_all(b"Debian GNU/Linux 12 cloud ttyS0\r\n\r\ncloud login: ")
        .unwrap();
    until(&mut setup, "the login prompt shows", |app| {
        app.serial()
            .is_some_and(|view| view.text().contains("cloud login: "))
    });

    // A click gives the terminal the keyboard; text, Enter and Ctrl+C go to the guest.
    let rect = setup.app.borrow().serial().unwrap().drawn().unwrap();
    let click = |pressed| Event::PointerButton {
        pos: rect.center(),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    setup
        .fixture
        .frame(vec![click(true)])
        .frame(vec![click(false)]);
    assert!(setup.app.borrow().context().console_captured);
    typed(
        &mut setup,
        vec![
            Event::Text("root".into()),
            key(Key::Enter, Modifiers::NONE),
            Event::Copy,
            key(Key::ArrowUp, Modifiers::NONE),
        ],
    );
    guest_reads(&mut guest, b"root\r\x03\x1b[A");

    // Ctrl+W is the guest's while the terminal has the keyboard: the tab stays open.
    typed(&mut setup, vec![key(Key::W, Modifiers::CTRL)]);
    guest_reads(&mut guest, &[0x17]);
    setup.fixture.idle(2);
    assert!(setup.app.borrow().context().bundle.is_some());

    // Tab, Shift+Tab and Escape are the guest's too, not the window's focus moves and
    // cancel (reported 15 Dec 2026 on the graphical console).
    typed(&mut setup, vec![key(Key::Tab, Modifiers::NONE)]);
    typed(&mut setup, vec![key(Key::Tab, Modifiers::SHIFT)]);
    typed(&mut setup, vec![key(Key::Escape, Modifiers::NONE)]);
    guest_reads(&mut guest, b"\t\x1b[Z\x1b");
    assert!(setup.app.borrow().context().console_captured);

    // A paste in bracketed mode stays inside its bracket.
    guest.write_all(b"\x1b[?2004h").unwrap();
    until(&mut setup, "bracketed paste is on", |app| {
        app.serial()
            .is_some_and(|view| view.terminal().screen().bracketed_paste())
    });
    typed(&mut setup, vec![Event::Paste("ls\n".into())]);
    guest_reads(&mut guest, b"\x1b[200~ls\r\x1b[201~");

    // A click elsewhere gives the keyboard back.
    let outside = Event::PointerButton {
        pos: egui::pos2(rect.min.x - 5.0, rect.min.y - 5.0),
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    };
    typed(&mut setup, vec![outside]);
    assert!(!setup.app.borrow().context().console_captured);

    // The summary and back keep the terminal and what it showed.
    setup.app.borrow_mut().fire("view.summary");
    setup.fixture.idle(2);
    assert!(setup.fixture.by_label("Devices").is_some());
    setup.app.borrow_mut().fire("vm.serial-console");
    setup.fixture.idle(2);
    assert!(
        setup.guests.try_recv().is_err(),
        "the same connection, not a new one"
    );
    assert!(
        setup
            .app
            .borrow()
            .serial()
            .unwrap()
            .text()
            .contains("cloud login: ")
    );

    // The VM stops: the port closes and the tab shows the summary.
    setup.running.store(false, Ordering::SeqCst);
    drop(guest);
    until(&mut setup, "the terminal lets go", |app| {
        app.serial().is_none() && app.context().running == Some(false)
    });
    setup.fixture.idle(2);
    assert!(setup.fixture.by_label("Devices").is_some());
}

#[test]
fn a_flood_from_the_guest_never_stalls_the_window() {
    let mut setup = setup();
    setup.fixture.idle(1);
    setup.app.borrow_mut().fire("vm.serial-console");
    setup.fixture.idle(1);
    let mut guest = setup.guests.recv_timeout(Duration::from_secs(10)).unwrap();
    let writer = std::thread::spawn(move || {
        let noise: Vec<u8> = (0..4 * 1024 * 1024_u32)
            .map(|n| match n % 7 {
                0 => 0x1b,
                1 => b'[',
                _ => b'0' + (n % 10) as u8,
            })
            .collect();
        let _ = guest.write_all(&noise);
        let _ = guest.write_all(b"\x1b[0m\r\nthe end\r\n");
        guest
    });
    until(&mut setup, "the flood is read", |app| {
        app.serial()
            .is_some_and(|view| view.text().contains("the end"))
    });
    let _guest = writer.join().unwrap();
    assert_eq!(setup.app.borrow().serial().unwrap().terminal().resets(), 0);
}
