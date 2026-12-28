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
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::commands::Registry;
use serde_json::{Map, Value, json};
use ui_egui::backend::{Backend, HostClipboard};
use ui_egui::console_view::ConsoleView;
use ui_egui::{BuildInfo, Vmcraft};
use zbus::blocking::Connection;

const XRGB: u32 = 0x2002_0888;
const LISTENER: &str = "/org/qemu/Display1/Listener";
const LISTENER_IFACE: &str = "org.qemu.Display1.Listener";

/// The fake console: hands each listener connection to the test.
struct FakeConsole {
    listeners: Mutex<mpsc::Sender<Connection>>,
    log: Log,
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

    #[zbus(name = "SetUIInfo")]
    fn set_ui_info(&self, _wmm: u16, _hmm: u16, _x: i32, _y: i32, width: u32, height: u32) {
        self.log
            .lock()
            .unwrap()
            .push(format!("room {width}x{height}"));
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

/// The fake VM: its consoles, one per head.
struct FakeVm {
    heads: u32,
}

#[zbus::interface(name = "org.qemu.Display1.VM")]
impl FakeVm {
    #[zbus(property)]
    fn name(&self) -> String {
        "Web".into()
    }

    #[zbus(property, name = "ConsoleIDs")]
    fn console_ids(&self) -> Vec<u32> {
        (0..self.heads).collect()
    }
}

/// What reached the fake's keyboard and mouse, in order.
type Log = Arc<Mutex<Vec<String>>>;

struct FakeKeyboard {
    log: Log,
}

#[zbus::interface(name = "org.qemu.Display1.Keyboard")]
impl FakeKeyboard {
    fn press(&self, keycode: u32) {
        self.log
            .lock()
            .unwrap()
            .push(format!("key {keycode:#x} down"));
    }

    fn release(&self, keycode: u32) {
        self.log
            .lock()
            .unwrap()
            .push(format!("key {keycode:#x} up"));
    }

    #[zbus(property)]
    fn modifiers(&self) -> u32 {
        0
    }
}

struct FakeMouse {
    log: Log,
}

#[zbus::interface(name = "org.qemu.Display1.Mouse")]
impl FakeMouse {
    fn press(&self, button: u32) {
        self.log
            .lock()
            .unwrap()
            .push(format!("button {button} down"));
    }

    fn release(&self, button: u32) {
        self.log.lock().unwrap().push(format!("button {button} up"));
    }

    fn set_abs_position(&self, x: u32, y: u32) {
        self.log.lock().unwrap().push(format!("at {x},{y}"));
    }

    fn rel_motion(&self, dx: i32, dy: i32) {
        self.log.lock().unwrap().push(format!("by {dx},{dy}"));
    }

    #[zbus(property)]
    fn is_absolute(&self) -> bool {
        true
    }
}

const TEXT: &str = "text/plain;charset=utf-8";
const CLIPBOARD: &str = "/org/qemu/Display1/Clipboard";
const CLIPBOARD_IFACE: &str = "org.qemu.Display1.Clipboard";

/// QEMU's clipboard: logs the console's calls; a request gets the guest's text.
struct FakeClipboard {
    log: Log,
    guest: Arc<Mutex<String>>,
}

#[zbus::interface(name = "org.qemu.Display1.Clipboard")]
impl FakeClipboard {
    fn register(&self) {
        self.log.lock().unwrap().push("register".into());
    }

    fn unregister(&self) {
        self.log.lock().unwrap().push("unregister".into());
    }

    fn grab(&self, selection: u32, serial: u32, mimes: Vec<String>) {
        self.log
            .lock()
            .unwrap()
            .push(format!("grab {selection} {serial} {}", mimes.join(",")));
    }

    fn release(&self, _selection: u32) {}

    fn request(&self, _selection: u32, _mimes: Vec<String>) -> (String, Vec<u8>) {
        (TEXT.into(), self.guest.lock().unwrap().clone().into_bytes())
    }
}

/// The host's clipboard, as the test sets it. It answers a frame after it is asked, as
/// the real one (read on a thread) does at best.
struct CannedClipboard(
    Rc<RefCell<Option<String>>>,
    Rc<RefCell<Asked>>,
    /// Never answers, as a clipboard whose owner is stuck.
    Rc<RefCell<bool>>,
);

#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Asked {
    #[default]
    No,
    Waiting,
    Ready,
}

impl HostClipboard for CannedClipboard {
    fn ask_text(&mut self) {
        let mut asked = self.1.borrow_mut();
        if *asked == Asked::No {
            *asked = Asked::Waiting;
        }
    }
    fn take_text(&mut self) -> Option<Option<String>> {
        if *self.2.borrow() {
            return None;
        }
        let mut asked = self.1.borrow_mut();
        match *asked {
            Asked::No => None,
            Asked::Waiting => {
                *asked = Asked::Ready;
                None
            }
            Asked::Ready => {
                *asked = Asked::No;
                Some(self.0.borrow().clone())
            }
        }
    }
}

/// A backend with one running VM whose display is the fake.
struct Canned {
    described: Value,
    running: Arc<AtomicBool>,
    clipboard_agent: Arc<AtomicBool>,
    clips: Log,
    guest_text: Arc<Mutex<String>>,
    displays: mpsc::Sender<Connection>,
    listeners: mpsc::Sender<Connection>,
    consoles: Rc<RefCell<usize>>,
    log: Log,
    /// QEMU has no D-Bus display: the console must use VNC, served by a fake whose
    /// socket goes here once the session closes.
    vnc: Arc<AtomicBool>,
    vnc_closed: mpsc::Sender<UnixStream>,
    /// The fake display's heads, and where listeners of the heads past the first go.
    heads: Arc<AtomicU32>,
    head_listeners: mpsc::Sender<Connection>,
    /// The guest tools are in (so the guest follows the window's size).
    tools: Arc<AtomicBool>,
}

/// A fake VNC server for a 4 × 2 screen: the handshake, then one update with a red
/// pixel at 1, 1; holds the connection until the screen is told to close (`close`).
fn serve_vnc(mut server: UnixStream, close: mpsc::Receiver<()>, closed: mpsc::Sender<UnixStream>) {
    use std::io::{Read as _, Write as _};
    server.write_all(b"RFB 003.008\n").unwrap();
    let mut version = [0; 12];
    server.read_exact(&mut version).unwrap();
    server.write_all(&[1, 1]).unwrap();
    let mut byte = [0; 1];
    server.read_exact(&mut byte).unwrap();
    server.write_all(&0_u32.to_be_bytes()).unwrap();
    server.read_exact(&mut byte).unwrap();
    let mut hello = vec![0, 4, 0, 2];
    hello.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    hello.extend_from_slice(&3_u32.to_be_bytes());
    hello.extend_from_slice(b"Web");
    server.write_all(&hello).unwrap();
    let mut update = vec![0, 0, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 0, 0, 0];
    update.extend_from_slice(&[0, 0, 255, 0]);
    server.write_all(&update).unwrap();
    let _ = close.recv();
    let _ = closed.send(server);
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
                                     "state": if running { "running" } else { "stopped" },
                                     "clipboard": true,
                                     "clipboard_agent": self.clipboard_agent.load(Ordering::SeqCst)})),
            "vm.console" => {
                *self.consoles.borrow_mut() += 1;
                Ok(json!({"display": "dbus"}))
            }
            "vm.tools" => Ok(json!({"state": if self.tools.load(Ordering::SeqCst) {
                "installed"
            } else {
                "missing"
            }})),
            "vm.send-ctrl-alt-del" => {
                self.log.lock().unwrap().push("ctrl-alt-del".into());
                Ok(json!({}))
            }
            other => Err(format!("{other} isn't canned")),
        }
    }

    fn place(&self) -> String {
        "this test".into()
    }

    fn open_vnc(&mut self, bundle: &str) -> Result<UnixStream, String> {
        assert_eq!(bundle, "/vms/Web.vmcraft");
        if !self.running.load(Ordering::SeqCst) || !self.vnc.load(Ordering::SeqCst) {
            return Err("no VNC here".into());
        }
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (close, closing) = mpsc::channel();
        let closed = self.vnc_closed.clone();
        // The server stops when the VM does: the test's flag, checked every 10 ms.
        let running = Arc::clone(&self.running);
        std::thread::spawn(move || {
            while running.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = close.send(());
        });
        std::thread::spawn(move || serve_vnc(theirs, closing, closed));
        Ok(ours)
    }

    fn open_display(&mut self, bundle: &str) -> Result<UnixStream, String> {
        assert_eq!(bundle, "/vms/Web.vmcraft");
        if !self.running.load(Ordering::SeqCst) {
            return Err("the VM is not running".into());
        }
        if self.vnc.load(Ordering::SeqCst) {
            return Err("this QEMU has no D-Bus display".into());
        }
        let (ours, theirs) = UnixStream::pair().unwrap();
        let fake = FakeConsole {
            listeners: Mutex::new(self.listeners.clone()),
            log: Arc::clone(&self.log),
        };
        let displays = self.displays.clone();
        let heads = self.heads.load(Ordering::SeqCst);
        let others: Vec<(String, FakeConsole)> = (1..heads)
            .map(|head| {
                (
                    format!("/org/qemu/Display1/Console_{head}"),
                    FakeConsole {
                        listeners: Mutex::new(self.head_listeners.clone()),
                        log: Arc::new(Mutex::new(Vec::new())),
                    },
                )
            })
            .collect();
        let clipboard = FakeClipboard {
            log: Arc::clone(&self.clips),
            guest: Arc::clone(&self.guest_text),
        };
        let (keyboard, mouse) = (
            FakeKeyboard {
                log: Arc::clone(&self.log),
            },
            FakeMouse {
                log: Arc::clone(&self.log),
            },
        );
        std::thread::spawn(move || {
            let display = zbus::blocking::connection::Builder::async_io_unix_stream(theirs)
                .server(zbus::Guid::generate())
                .unwrap()
                .p2p()
                .serve_at("/org/qemu/Display1/Console_0", fake)
                .unwrap()
                .serve_at("/org/qemu/Display1/Console_0", keyboard)
                .unwrap()
                .serve_at("/org/qemu/Display1/Console_0", mouse)
                .unwrap()
                .serve_at(CLIPBOARD, clipboard)
                .unwrap()
                .serve_at("/org/qemu/Display1/VM", FakeVm { heads })
                .unwrap();
            let mut display = display;
            for (path, console) in others {
                display = display.serve_at(path, console).unwrap();
            }
            let display = display.build().unwrap();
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
    log: Log,
    fired: Rc<RefCell<Vec<String>>>,
    clipboard_agent: Arc<AtomicBool>,
    clips: Log,
    guest_text: Arc<Mutex<String>>,
    host_text: Rc<RefCell<Option<String>>>,
    clipboard_stuck: Rc<RefCell<bool>>,
    vnc_closed: mpsc::Receiver<UnixStream>,
    head_listeners: mpsc::Receiver<Connection>,
    tools: Arc<AtomicBool>,
}

fn setup() -> Setup {
    setup_with(false, 1)
}

/// The window on the fake VM; `vnc` when its QEMU has no D-Bus display, with `heads`
/// displays.
fn setup_with(vnc: bool, heads: u32) -> Setup {
    setup_full(vnc, heads, true)
}

/// As [`setup_with`], with the guest tools in or not.
fn setup_full(vnc: bool, heads: u32, tools: bool) -> Setup {
    let running = Arc::new(AtomicBool::new(true));
    let (displays_tx, displays) = mpsc::channel();
    let (listeners_tx, listeners) = mpsc::channel();
    let consoles = Rc::new(RefCell::new(0));
    let log = Log::default();
    let clipboard_agent = Arc::new(AtomicBool::new(true));
    let clips = Log::default();
    let guest_text = Arc::new(Mutex::new(String::new()));
    let host_text = Rc::new(RefCell::new(None));
    let clipboard_stuck = Rc::new(RefCell::new(false));
    let (vnc_closed_tx, vnc_closed) = mpsc::channel();
    let (head_listeners_tx, head_listeners) = mpsc::channel();
    let tools = Arc::new(AtomicBool::new(tools));
    let backend = Canned {
        heads: Arc::new(AtomicU32::new(heads)),
        head_listeners: head_listeners_tx,
        tools: Arc::clone(&tools),
        vnc: Arc::new(AtomicBool::new(vnc)),
        vnc_closed: vnc_closed_tx,
        log: Arc::clone(&log),
        clipboard_agent: Arc::clone(&clipboard_agent),
        clips: Arc::clone(&clips),
        guest_text: Arc::clone(&guest_text),
        described: Registry::default().describe(),
        running: Arc::clone(&running),
        displays: displays_tx,
        listeners: listeners_tx,
        consoles: Rc::clone(&consoles),
    };
    let app = Rc::new(RefCell::new(
        Vmcraft::new(Box::new(backend), BuildInfo::UNKNOWN, false).with_host_clipboard(Box::new(
            CannedClipboard(
                Rc::clone(&host_text),
                Rc::default(),
                Rc::clone(&clipboard_stuck),
            ),
        )),
    ));
    app.borrow_mut().show_vm(0);
    let input = app.borrow_mut().command_input();
    let drawn = Rc::clone(&app);
    let fired = Rc::new(RefCell::new(Vec::new()));
    let keyed = Rc::clone(&fired);
    let mut fixture = Fixture::new(move |ui| {
        drawn.borrow_mut().ui(ui);
        // The commands keys fired, as the desktop driver's frame output carries them.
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
        displays,
        listeners,
        consoles,
        log,
        fired,
        clipboard_agent,
        clips,
        guest_text,
        host_text,
        clipboard_stuck,
        vnc_closed,
        head_listeners,
        tools,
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
        setup
            .fixture
            .texts()
            .iter()
            .any(|t| t.text.contains("click the screen to open the console")),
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

#[test]
fn without_a_dbus_display_the_console_shows_the_vms_vnc_server() {
    let mut setup = setup_with(true, 1);
    until(&mut setup, "the screen arrives over VNC", |app| {
        app.console().and_then(|view| view.size()) == Some([4, 2])
    });
    assert_eq!(
        setup.app.borrow().console().unwrap().clipboard_refused(),
        Some("This VM's display doesn't share its clipboard.")
    );
    setup.app.borrow_mut().fire("vm.console");
    setup.fixture.idle(2);
    assert!(setup.app.borrow().context().console_shown);
    // The VM stops: the server closes, and the window lets the console go.
    setup.running.store(false, Ordering::SeqCst);
    let server = setup
        .vnc_closed
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    drop(server);
    until(&mut setup, "the console lets go", |app| {
        app.console().is_none() && app.context().running == Some(false)
    });
}

#[test]
fn each_other_display_shows_in_a_window_of_its_own_with_the_console() {
    let mut setup = setup_with(false, 3);
    setup.fixture.idle(2);
    assert_eq!(
        setup.app.borrow().heads().count(),
        0,
        "the summary's live copy shows the first display only"
    );
    setup.app.borrow_mut().fire("vm.console");
    until(&mut setup, "a window for each other display", |app| {
        app.heads().map(ConsoleView::head).collect::<Vec<_>>() == [1, 2]
    });
    // Each head's console registers on its own console.
    let second = setup
        .head_listeners
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let _third = setup
        .head_listeners
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let pixels: Vec<u8> = [0x00ff_0000_u32; 6]
        .iter()
        .flat_map(|p| p.to_ne_bytes())
        .collect();
    send(&second, "Scanout", &(3_u32, 2_u32, 12_u32, XRGB, pixels));
    until(&mut setup, "a head's picture arrives", |app| {
        app.heads().any(|view| view.size() == Some([3, 2]))
    });
    assert!(
        setup.fixture.by_label("Web: Display 2").is_some(),
        "the window is titled after the VM and its display"
    );
    // Back to the summary: the other displays' windows go.
    setup.app.borrow_mut().fire("view.summary");
    until(&mut setup, "the windows close", |app| {
        app.heads().count() == 0
    });
}

/// One frame of `events`, as the desktop driver runs it: the window's command input
/// (with its gate) first, the commands the frame fired after.
fn typed(setup: &mut Setup, events: Vec<egui::Event>) {
    let input = setup.app.borrow_mut().command_input();
    setup.fixture.commands(input).frame(events);
    let fired = std::mem::take(&mut *setup.fired.borrow_mut());
    for id in fired {
        setup.app.borrow_mut().fire(&id);
    }
}

fn key(key: egui::Key, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    }
}

/// Waits until the fake's log holds `expected` (and nothing else), then empties it.
fn logged(setup: &mut Setup, expected: &[&str]) {
    let started = Instant::now();
    loop {
        setup.fixture.idle(1);
        let log = setup.log.lock().unwrap().clone();
        if log == expected {
            setup.log.lock().unwrap().clear();
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10) && log.len() <= expected.len(),
            "expected {expected:?}, got {log:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_click_hands_the_keyboard_to_the_guest_and_ctrl_alt_takes_it_back() {
    let mut setup = setup();
    setup.fixture.idle(1);
    let _display = setup
        .displays
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let listener = setup
        .listeners
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    // A 4 × 2 screen, so the guest pixel under a click is easy to tell.
    send(
        &listener,
        "Scanout",
        &(4_u32, 2_u32, 16_u32, XRGB, vec![0_u8; 32]),
    );
    // The guest keeps its size here, so the log holds input only.
    setup.app.borrow_mut().fire("view.autofit-guest");
    assert!(!setup.app.borrow().context().console_autofit);
    setup.app.borrow_mut().fire("vm.console");
    until(
        &mut setup,
        "the screen is drawn and the pointer known",
        |app| {
            app.console()
                .is_some_and(|view| view.drawn().is_some() && view.absolute())
        },
    );
    let rect = setup.app.borrow().console().unwrap().drawn().unwrap();
    // The right half's top row: guest pixel (3, 0).
    let at = egui::pos2(rect.max.x - 1.0, rect.min.y + 1.0);

    // Hovering moves the guest's pointer; a click captures and clicks.
    setup.fixture.frame(vec![egui::Event::PointerMoved(at)]);
    logged(&mut setup, &["at 3,0"]);
    assert!(!setup.app.borrow().context().console_captured);
    // The host's pointer is a crosshair over the screen, apart from the guest's arrow.
    assert_eq!(setup.fixture.cursor_icon(), egui::CursorIcon::Crosshair);
    let press = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    setup
        .fixture
        .frame(vec![press(true)])
        .frame(vec![press(false)]);
    logged(
        &mut setup,
        &["at 3,0", "button 0 down", "at 3,0", "button 0 up"],
    );
    assert!(setup.app.borrow().context().console_captured);
    assert!(
        setup
            .fixture
            .by_label("Press and release Ctrl+Alt to give the keyboard and pointer back.")
            .is_some()
    );

    // Ctrl+W goes to the guest; the window's Close Tab doesn't fire.
    let ctrl = egui::Modifiers::CTRL;
    typed(
        &mut setup,
        vec![
            key(egui::Key::ControlLeft, true, ctrl),
            key(egui::Key::W, true, ctrl),
            key(egui::Key::W, false, ctrl),
            key(egui::Key::ControlLeft, false, egui::Modifiers::NONE),
        ],
    );
    logged(
        &mut setup,
        &[
            "key 0x1d down",
            "key 0x11 down",
            "key 0x11 up",
            "key 0x1d up",
        ],
    );
    setup.fixture.idle(2);
    assert!(
        setup.app.borrow().context().bundle.is_some(),
        "the VM's tab is still open"
    );

    // Ctrl+Alt alone gives the keyboard back; the guest sees them released.
    let both = egui::Modifiers::CTRL | egui::Modifiers::ALT;
    typed(
        &mut setup,
        vec![
            key(egui::Key::ControlLeft, true, ctrl),
            key(egui::Key::AltLeft, true, both),
            key(egui::Key::AltLeft, false, ctrl),
        ],
    );
    logged(
        &mut setup,
        &[
            "key 0x1d down",
            "key 0x38 down",
            "key 0x1d up",
            "key 0x38 up",
        ],
    );
    assert!(!setup.app.borrow().context().console_captured);
    // Keys now stay with the window.
    typed(
        &mut setup,
        vec![key(egui::Key::A, true, egui::Modifiers::NONE)],
    );
    setup.fixture.idle(2);
    assert!(setup.log.lock().unwrap().is_empty());

    // Send Ctrl+Alt+Del is the engine's.
    setup.app.borrow_mut().fire("vm.send-ctrl-alt-del");
    logged(&mut setup, &["ctrl-alt-del"]);

    // After a click on a toolbar button, a click on the screen still captures, and
    // Ctrl+C (which the window turns into a Copy event) reaches the guest as Ctrl and C.
    let button = setup.fixture.by_label("Send Ctrl+Alt+Del").unwrap();
    setup.fixture.click(&button).idle(2);
    setup.log.lock().unwrap().clear();
    setup
        .fixture
        .frame(vec![press(true)])
        .frame(vec![press(false)]);
    logged(
        &mut setup,
        &["at 3,0", "button 0 down", "at 3,0", "button 0 up"],
    );
    assert!(setup.app.borrow().context().console_captured);
    typed(&mut setup, vec![key(egui::Key::ControlLeft, true, ctrl)]);
    typed(&mut setup, vec![egui::Event::Copy]);
    typed(
        &mut setup,
        vec![key(egui::Key::ControlLeft, false, egui::Modifiers::NONE)],
    );
    logged(
        &mut setup,
        &[
            "key 0x1d down",
            "key 0x2e down",
            "key 0x2e up",
            "key 0x1d up",
        ],
    );
    typed(
        &mut setup,
        vec![
            key(egui::Key::ControlLeft, true, ctrl),
            key(egui::Key::AltLeft, true, both),
            key(egui::Key::AltLeft, false, ctrl),
        ],
    );
    logged(
        &mut setup,
        &[
            "key 0x1d down",
            "key 0x38 down",
            "key 0x1d up",
            "key 0x38 up",
        ],
    );
    assert!(!setup.app.borrow().context().console_captured);

    // Released, Ctrl+W is the window's again: it closes the tab.
    typed(
        &mut setup,
        vec![
            key(egui::Key::ControlLeft, true, ctrl),
            key(egui::Key::W, true, ctrl),
            key(egui::Key::W, false, ctrl),
            key(egui::Key::ControlLeft, false, egui::Modifiers::NONE),
        ],
    );
    setup.fixture.idle(2);
    assert_eq!(setup.app.borrow().context().bundle, None, "Close Tab fired");
    assert!(setup.log.lock().unwrap().is_empty());
}

/// The keys the window keeps for itself when nothing holds them (Tab and Shift+Tab move
/// focus, Escape cancels, F10 and a lone Alt focus the menu bar, Alt and a letter open a
/// menu, F6 moves between panes) go to the guest while the console has the keyboard: an
/// installer is driven with Tab. Reported 15 Dec 2026 (Tab went to the window).
#[test]
fn keys_the_window_navigates_with_go_to_a_captured_guest() {
    let mut setup = setup();
    setup.fixture.idle(1);
    let _display = setup
        .displays
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let listener = setup
        .listeners
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    send(
        &listener,
        "Scanout",
        &(4_u32, 2_u32, 16_u32, XRGB, vec![0_u8; 32]),
    );
    setup.app.borrow_mut().fire("view.autofit-guest");
    setup.app.borrow_mut().fire("vm.console");
    until(&mut setup, "the screen is drawn", |app| {
        app.console()
            .is_some_and(|view| view.drawn().is_some() && view.absolute())
    });
    let rect = setup.app.borrow().console().unwrap().drawn().unwrap();
    let at = egui::pos2(rect.max.x - 1.0, rect.min.y + 1.0);
    let press = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    setup
        .fixture
        .frame(vec![egui::Event::PointerMoved(at)])
        .frame(vec![press(true)])
        .frame(vec![press(false)]);
    logged(
        &mut setup,
        &["at 3,0", "at 3,0", "button 0 down", "at 3,0", "button 0 up"],
    );
    assert!(setup.app.borrow().context().console_captured);

    let none = egui::Modifiers::NONE;
    let shift = egui::Modifiers::SHIFT;
    let alt = egui::Modifiers::ALT;
    // Each key alone, a frame each, as a person types them.
    for (keys, expected) in [
        (
            vec![
                key(egui::Key::Tab, true, none),
                key(egui::Key::Tab, false, none),
            ],
            vec!["key 0xf down", "key 0xf up"],
        ),
        (
            vec![
                key(egui::Key::Tab, true, none),
                key(egui::Key::Tab, false, none),
                key(egui::Key::Tab, true, none),
                key(egui::Key::Tab, false, none),
            ],
            vec!["key 0xf down", "key 0xf up", "key 0xf down", "key 0xf up"],
        ),
        (
            vec![
                key(egui::Key::ShiftLeft, true, shift),
                key(egui::Key::Tab, true, shift),
                key(egui::Key::Tab, false, shift),
                key(egui::Key::ShiftLeft, false, none),
            ],
            vec!["key 0x2a down", "key 0xf down", "key 0xf up", "key 0x2a up"],
        ),
        (
            vec![
                key(egui::Key::Escape, true, none),
                key(egui::Key::Escape, false, none),
            ],
            vec!["key 0x1 down", "key 0x1 up"],
        ),
        (
            vec![
                key(egui::Key::F10, true, none),
                key(egui::Key::F10, false, none),
            ],
            vec!["key 0x44 down", "key 0x44 up"],
        ),
        (
            vec![
                key(egui::Key::F6, true, none),
                key(egui::Key::F6, false, none),
            ],
            vec!["key 0x40 down", "key 0x40 up"],
        ),
        (
            vec![
                key(egui::Key::AltLeft, true, alt),
                key(egui::Key::AltLeft, false, none),
            ],
            vec!["key 0x38 down", "key 0x38 up"],
        ),
        (
            vec![
                key(egui::Key::AltLeft, true, alt),
                key(egui::Key::F, true, alt),
                key(egui::Key::F, false, alt),
                key(egui::Key::AltLeft, false, none),
            ],
            vec![
                "key 0x38 down",
                "key 0x21 down",
                "key 0x21 up",
                "key 0x38 up",
            ],
        ),
    ] {
        typed(&mut setup, keys);
        logged(&mut setup, &expected);
        assert!(
            setup.app.borrow().context().console_captured,
            "{expected:?} kept the capture"
        );
    }
    // No menu opened and the VM's tab is still in front.
    assert!(setup.app.borrow().context().bundle.is_some());
}

#[test]
fn the_guest_follows_the_window_and_the_console_goes_full_screen() {
    let mut setup = setup();
    setup.fixture.idle(1);
    let display = setup
        .displays
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let listener = setup
        .listeners
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    send(
        &listener,
        "Scanout",
        &(4_u32, 2_u32, 16_u32, XRGB, vec![0_u8; 32]),
    );
    {
        let app = setup.app.borrow();
        assert!(
            app.commands()
                .state("view.full-screen-console", &app.context())
                .is_err(),
            "full screen needs the console"
        );
    }
    setup.app.borrow_mut().fire("vm.console");

    // Once the room settles, the guest is asked to take it: once.
    until(&mut setup, "the guest is asked to resize", |app| {
        app.console().and_then(|view| view.room_asked()).is_some()
    });
    let [width, height] = setup
        .app
        .borrow()
        .console()
        .and_then(|view| view.room_asked())
        .unwrap();
    assert_eq!(width % 8, 0);
    assert!(width >= 640 && height >= 400);
    let asked = format!("room {width}x{height}");
    logged(&mut setup, &[asked.as_str()]);
    setup.fixture.idle(5);
    assert!(setup.log.lock().unwrap().is_empty(), "asked once");

    // Full screen: the console alone under its toolbar.
    assert!(setup.fixture.by_label("Library").is_some());
    setup.app.borrow_mut().fire("view.full-screen-console");
    setup.fixture.idle(2);
    assert!(setup.app.borrow().is_full_screen());
    assert!(setup.fixture.by_label("Library").is_none());
    assert!(setup.fixture.by_label("Send Ctrl+Alt+Del").is_some());
    // The room grew, so the guest is asked again.
    until(&mut setup, "a larger room", |app| {
        app.console()
            .and_then(|view| view.room_asked())
            .is_some_and(|room| room != [width, height])
    });
    setup.log.lock().unwrap().clear();

    // Captured, Ctrl+Alt+Enter is the window's: back from full screen.
    let rect = setup.app.borrow().console().unwrap().drawn().unwrap();
    let press = |pressed| egui::Event::PointerButton {
        pos: rect.center(),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    setup
        .fixture
        .frame(vec![press(true)])
        .frame(vec![press(false)]);
    assert!(setup.app.borrow().context().console_captured);
    let ctrl = egui::Modifiers::CTRL;
    let both = egui::Modifiers::CTRL | egui::Modifiers::ALT;
    typed(
        &mut setup,
        vec![
            key(egui::Key::ControlLeft, true, ctrl),
            key(egui::Key::AltLeft, true, both),
            key(egui::Key::Enter, true, both),
            key(egui::Key::Enter, false, both),
        ],
    );
    setup.fixture.idle(2);
    assert!(!setup.app.borrow().is_full_screen());
    assert!(setup.fixture.by_label("Library").is_some());
    let log = setup.log.lock().unwrap().clone();
    assert!(
        !log.iter().any(|entry| entry == "key 0x1c down"),
        "Enter stayed with the window: {log:?}"
    );

    // The VM stopping ends full screen too.
    setup.app.borrow_mut().fire("view.full-screen-console");
    setup.fixture.idle(2);
    assert!(setup.app.borrow().is_full_screen());
    setup.running.store(false, Ordering::SeqCst);
    drop(listener);
    drop(display);
    until(&mut setup, "full screen ends", |app| !app.is_full_screen());
}

/// Draws frames until the clipboard log holds `expected`, then empties it.
fn clipped(setup: &mut Setup, expected: &[&str]) {
    let started = Instant::now();
    loop {
        setup.fixture.idle(1);
        let log = setup.clips.lock().unwrap().clone();
        if log == expected {
            setup.clips.lock().unwrap().clear();
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10) && log.len() <= expected.len(),
            "expected {expected:?}, got {log:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Calls the console's clipboard as QEMU does.
fn qemu_clipboard<B: serde::Serialize + zbus::zvariant::DynamicType>(
    display: &Connection,
    method: &str,
    body: &B,
) -> zbus::Result<zbus::message::Message> {
    display.call_method(None::<&str>, CLIPBOARD, Some(CLIPBOARD_IFACE), method, body)
}

#[test]
fn the_clipboard_goes_both_ways_through_the_console() {
    let mut setup = setup();
    setup.clipboard_agent.store(false, Ordering::SeqCst);
    setup.fixture.idle(1);
    let display = setup
        .displays
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let listener = setup
        .listeners
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    send(
        &listener,
        "Scanout",
        &(4_u32, 2_u32, 16_u32, XRGB, vec![0_u8; 32]),
    );
    setup.app.borrow_mut().fire("view.autofit-guest");
    setup.app.borrow_mut().fire("vm.console");
    until(&mut setup, "the screen is drawn", |app| {
        app.console().is_some_and(|view| view.drawn().is_some())
    });
    clipped(&mut setup, &["register"]);
    assert!(setup.app.borrow().context().clipboard_shared);
    // No spice-vdagent in the guest: the console says so.
    let hint = "Copy and paste with this VM need spice-vdagent running in the guest.";
    setup.fixture.idle(2);
    assert!(setup.fixture.by_label(hint).is_some());

    // The guest copies: its text lands on the host's clipboard.
    *setup.guest_text.lock().unwrap() = "from the guest".into();
    qemu_clipboard(&display, "Grab", &(0_u32, 1_u32, vec![TEXT])).unwrap();
    let started = Instant::now();
    while !setup
        .fixture
        .copied()
        .iter()
        .any(|text| text == "from the guest")
    {
        assert!(started.elapsed() < Duration::from_secs(10), "never copied");
        setup.fixture.idle(1);
        std::thread::sleep(Duration::from_millis(10));
    }

    // A click hands the console the keyboard, and the host's text to the guest, which
    // gets it when it pastes.
    *setup.host_text.borrow_mut() = Some("from the host".into());
    let rect = setup.app.borrow().console().unwrap().drawn().unwrap();
    let at = rect.center();
    let press = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    setup
        .fixture
        .frame(vec![egui::Event::PointerMoved(at), press(true)])
        .frame(vec![press(false)]);
    clipped(&mut setup, &[&format!("grab 0 2 {TEXT}")]);
    let pasted: (String, Vec<u8>) = qemu_clipboard(&display, "Request", &(0_u32, vec![TEXT]))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(pasted.1, b"from the host");

    // Given back and taken again: the same text isn't offered twice, and neither is
    // the guest's own copy coming back.
    let release = |setup: &mut Setup| {
        let ctrl = egui::Modifiers::CTRL;
        let both = egui::Modifiers::CTRL | egui::Modifiers::ALT;
        typed(
            setup,
            vec![
                key(egui::Key::ControlLeft, true, ctrl),
                key(egui::Key::AltLeft, true, both),
                key(egui::Key::AltLeft, false, ctrl),
            ],
        );
        assert!(!setup.app.borrow().context().console_captured);
    };
    release(&mut setup);
    setup
        .fixture
        .frame(vec![press(true)])
        .frame(vec![press(false)]);
    assert!(setup.app.borrow().context().console_captured);
    release(&mut setup);
    *setup.host_text.borrow_mut() = Some("from the guest".into());
    setup
        .fixture
        .frame(vec![press(true)])
        .frame(vec![press(false)]);
    release(&mut setup);
    setup.fixture.idle(5);
    std::thread::sleep(Duration::from_millis(200));
    setup.fixture.idle(1);
    assert!(setup.clips.lock().unwrap().is_empty());

    // Share Clipboard off: the guest's copies stay in the guest, its pastes get
    // nothing, and the hint goes.
    setup.app.borrow_mut().fire("view.share-clipboard");
    assert!(!setup.app.borrow().context().clipboard_shared);
    *setup.guest_text.lock().unwrap() = "secret".into();
    qemu_clipboard(&display, "Grab", &(0_u32, 3_u32, vec![TEXT])).unwrap();
    assert!(qemu_clipboard(&display, "Request", &(0_u32, vec![TEXT])).is_err());
    setup.fixture.idle(5);
    std::thread::sleep(Duration::from_millis(200));
    setup.fixture.idle(2);
    assert!(!setup.fixture.copied().iter().any(|text| text == "secret"));
    assert!(setup.fixture.by_label(hint).is_none());
    *setup.host_text.borrow_mut() = Some("not for the guest".into());
    setup
        .fixture
        .frame(vec![press(true)])
        .frame(vec![press(false)]);
    setup.fixture.idle(5);
    assert!(setup.clips.lock().unwrap().is_empty());

    let _ = (display, listener);
}

/// Regression: the window read the host's clipboard on its own thread when the console
/// took the keyboard, and froze (GNOME's "not responding") while the clipboard's owner
/// took its time; it was 24 seconds with a stuck owner.
#[test]
fn a_clipboard_that_never_answers_holds_nothing_up() {
    let mut setup = setup();
    *setup.clipboard_stuck.borrow_mut() = true;
    *setup.host_text.borrow_mut() = Some("never read".into());
    setup.fixture.idle(1);
    let _display = setup
        .displays
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let listener = setup
        .listeners
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    send(
        &listener,
        "Scanout",
        &(4_u32, 2_u32, 16_u32, XRGB, vec![0_u8; 32]),
    );
    setup.app.borrow_mut().fire("view.autofit-guest");
    setup.app.borrow_mut().fire("vm.console");
    until(&mut setup, "the screen is drawn", |app| {
        app.console()
            .is_some_and(|view| view.drawn().is_some() && view.absolute())
    });
    clipped(&mut setup, &["register"]);
    let rect = setup.app.borrow().console().unwrap().drawn().unwrap();
    let at = egui::pos2(rect.max.x - 1.0, rect.min.y + 1.0);
    let press = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    setup.fixture.frame(vec![egui::Event::PointerMoved(at)]);
    setup
        .fixture
        .frame(vec![press(true)])
        .frame(vec![press(false)]);
    logged(
        &mut setup,
        &["at 3,0", "at 3,0", "button 0 down", "at 3,0", "button 0 up"],
    );
    assert!(setup.app.borrow().context().console_captured);

    // Typing reaches the guest while the clipboard still hasn't answered.
    typed(
        &mut setup,
        vec![
            key(egui::Key::A, true, egui::Modifiers::NONE),
            key(egui::Key::A, false, egui::Modifiers::NONE),
        ],
    );
    logged(&mut setup, &["key 0x1e down", "key 0x1e up"]);
    // And nothing was offered to the guest.
    setup.fixture.idle(4);
    assert!(setup.clips.lock().unwrap().is_empty());
}

#[test]
fn grab_input_and_stretch_freely() {
    let mut setup = setup();
    setup.fixture.idle(1);
    let _display = setup
        .displays
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let listener = setup
        .listeners
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    send(
        &listener,
        "Scanout",
        &(4_u32, 2_u32, 16_u32, XRGB, vec![0_u8; 32]),
    );
    setup.app.borrow_mut().fire("view.autofit-guest");
    {
        let app = setup.app.borrow();
        assert!(
            app.commands()
                .state("vm.grab-input", &app.context())
                .is_err(),
            "Grab Input needs the console"
        );
    }
    setup.app.borrow_mut().fire("vm.console");
    until(&mut setup, "the screen is drawn", |app| {
        app.console()
            .is_some_and(|view| view.drawn().is_some() && view.absolute())
    });
    // The status bar (drawn before the page) says how to give the VM the keyboard.
    setup.fixture.idle(1);
    assert!(
        setup
            .fixture
            .by_label(
                "To send the keyboard and pointer to the VM, click its screen or press Ctrl+G."
            )
            .is_some()
    );

    // Ctrl+G, with the pointer off the screen: the keys after it go to the guest.
    let ctrl = egui::Modifiers::CTRL;
    typed(
        &mut setup,
        vec![
            key(egui::Key::ControlLeft, true, ctrl),
            key(egui::Key::G, true, ctrl),
        ],
    );
    assert!(setup.app.borrow().context().console_captured);
    typed(
        &mut setup,
        vec![
            key(egui::Key::G, false, ctrl),
            key(egui::Key::ControlLeft, false, egui::Modifiers::NONE),
            egui::Event::PointerMoved(egui::pos2(1.0, 1.0)),
            key(egui::Key::W, true, egui::Modifiers::NONE),
            key(egui::Key::W, false, egui::Modifiers::NONE),
        ],
    );
    logged(&mut setup, &["key 0x11 down", "key 0x11 up"]);
    assert!(setup.app.borrow().context().console_captured);
    assert!(
        setup
            .fixture
            .by_label("Press and release Ctrl+Alt to give the keyboard and pointer back.")
            .is_some()
    );
    let both = egui::Modifiers::CTRL | egui::Modifiers::ALT;
    typed(
        &mut setup,
        vec![
            key(egui::Key::ControlLeft, true, ctrl),
            key(egui::Key::AltLeft, true, both),
            key(egui::Key::AltLeft, false, ctrl),
        ],
    );
    assert!(!setup.app.borrow().context().console_captured);
    setup.fixture.idle(2);
    setup.log.lock().unwrap().clear();

    // Stretch Freely fills the room; the 2:1 screen no longer keeps its shape.
    let fitted = setup.app.borrow().console().unwrap().drawn().unwrap();
    assert!((fitted.width() / fitted.height() - 2.0).abs() < 0.01);
    setup.app.borrow_mut().fire("view.stretch-free");
    {
        let app = setup.app.borrow();
        assert!(app.context().console_stretched);
        assert!(!app.context().console_fit);
    }
    setup.fixture.idle(2);
    let stretched = setup.app.borrow().console().unwrap().drawn().unwrap();
    assert!((stretched.width() / stretched.height() - 2.0).abs() > 0.1);
    assert!(stretched.width() >= fitted.width() && stretched.height() >= fitted.height());
    // Fit to Window takes the screen back to its shape.
    setup.app.borrow_mut().fire("view.fit-console");
    assert!(setup.app.borrow().context().console_fit);
}

#[test]
fn without_guest_tools_the_console_scales_and_leaves_the_guests_size() {
    let mut setup = setup_full(false, 1, false);
    setup.fixture.idle(1);
    let _display = setup
        .displays
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let listener = setup
        .listeners
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    send(
        &listener,
        "Scanout",
        &(4_u32, 2_u32, 16_u32, XRGB, vec![0_u8; 32]),
    );
    setup.app.borrow_mut().fire("vm.console");
    until(&mut setup, "the screen is drawn", |app| {
        app.console().is_some_and(|view| view.drawn().is_some())
    });
    // Longer than the room takes to settle: the guest is never asked to resize.
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(1500) {
        setup.fixture.idle(1);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        setup
            .app
            .borrow()
            .console()
            .and_then(|view| view.room_asked()),
        None
    );
    assert!(
        setup
            .log
            .lock()
            .unwrap()
            .iter()
            .all(|l| !l.starts_with("room"))
    );
    assert!(
        setup
            .fixture
            .texts()
            .iter()
            .any(|t| t.text == ui_egui::app::GUEST_KEEPS_SIZE),
        "the console says why"
    );
    // The screen still fills the room, keeping its shape.
    let rect = setup.app.borrow().console().unwrap().drawn().unwrap();
    assert!(
        (rect.width() / rect.height() - 2.0).abs() < 0.01,
        "{rect:?}"
    );

    // The tools come in: seen within the recheck, and then the guest follows.
    setup.tools.store(true, Ordering::SeqCst);
    setup.fixture.advance(11.0);
    until(&mut setup, "the guest is asked to resize", |app| {
        app.console().and_then(|view| view.room_asked()).is_some()
    });
}
