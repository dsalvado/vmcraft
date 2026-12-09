//! The console against a fake QEMU display: a D-Bus peer serving
//! `org.qemu.Display1.Console`, which takes the console's listener and then sends it
//! frames, updates and pointer changes, good and hostile.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use console::Console;
use console::frame::Rect;
use zbus::blocking::Connection;

const XRGB: u32 = 0x2002_0888;
const LISTENER: &str = "/org/qemu/Display1/Listener";
const LISTENER_IFACE: &str = "org.qemu.Display1.Listener";

/// The rooms a fake was asked for: width, height and their millimetres.
type Rooms = Arc<Mutex<Vec<(u32, u32, u16, u16)>>>;

/// The fake console: hands each listener connection it is given to the test.
struct FakeConsole {
    listeners: Mutex<mpsc::Sender<Connection>>,
    /// The rooms asked for, or `None` to refuse them as a VGA console does.
    rooms: Option<Rooms>,
}

#[zbus::interface(name = "org.qemu.Display1.Console")]
impl FakeConsole {
    async fn register_listener(&self, listener: zbus::zvariant::OwnedFd) {
        let stream = UnixStream::from(std::os::fd::OwnedFd::from(listener));
        let sender = self.listeners.lock().unwrap().clone();
        // QEMU is the server on the listener's connection too. The console connects
        // only after this reply, so the handshake runs on a thread of its own.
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
    fn set_ui_info(
        &self,
        width_mm: u16,
        height_mm: u16,
        _xoff: i32,
        _yoff: i32,
        width: u32,
        height: u32,
    ) -> zbus::fdo::Result<()> {
        match &self.rooms {
            Some(rooms) => {
                rooms
                    .lock()
                    .unwrap()
                    .push((width, height, width_mm, height_mm));
                Ok(())
            }
            None => Err(zbus::fdo::Error::NotSupported("no resizing".into())),
        }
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

fn send<B: serde::Serialize + zbus::zvariant::DynamicType>(
    listener: &Connection,
    method: &str,
    body: &B,
) {
    listener
        .call_method(None::<&str>, LISTENER, Some(LISTENER_IFACE), method, body)
        .unwrap();
}

fn xrgb(pixels: &[u32]) -> Vec<u8> {
    pixels.iter().flat_map(|p| p.to_ne_bytes()).collect()
}

#[test]
fn frames_from_the_display_land_on_the_screen() {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let (sender, listeners) = mpsc::channel();
    let fake = FakeConsole {
        listeners: Mutex::new(sender),
        rooms: None,
    };
    let server = std::thread::spawn(move || {
        zbus::blocking::connection::Builder::async_io_unix_stream(theirs)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at("/org/qemu/Display1/Console_0", fake)
            .unwrap()
            .build()
            .unwrap()
    });
    let repaints = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&repaints);
    let console = Console::connect(ours, move || {
        counted.fetch_add(1, Ordering::SeqCst);
    })
    .unwrap();
    let _display = server.join().unwrap();
    let listener = listeners.recv_timeout(Duration::from_secs(10)).unwrap();

    // A 2 × 2 surface: red, green / blue, white.
    let pixels = xrgb(&[0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0x00ff_ffff]);
    send(&listener, "Scanout", &(2_u32, 2_u32, 8_u32, XRGB, pixels));
    console.with_screen(|screen| {
        assert_eq!((screen.frame.width, screen.frame.height), (2, 2));
        assert_eq!(&screen.frame.rgba[..4], [255, 0, 0, 255]);
        assert_eq!(screen.surface, 1);
        assert!(screen.enabled);
        assert_eq!(
            screen.take_changed(),
            Some(Rect {
                x: 0,
                y: 0,
                width: 2,
                height: 2
            })
        );
    });

    // One pixel changes; only it is reported.
    send(
        &listener,
        "Update",
        &(1_i32, 1_i32, 1_i32, 1_i32, 4_u32, XRGB, xrgb(&[0])),
    );
    // Hostile: outside the surface, and claiming more pixels than came.
    send(
        &listener,
        "Update",
        &(1_i32, 1_i32, 5_i32, 1_i32, 20_u32, XRGB, xrgb(&[0])),
    );
    send(
        &listener,
        "Scanout",
        &(4_u32, 4_u32, 16_u32, XRGB, xrgb(&[0])),
    );
    console.with_screen(|screen| {
        assert_eq!(&screen.frame.rgba[12..16], [0, 0, 0, 255]);
        assert_eq!(
            screen.take_changed(),
            Some(Rect {
                x: 1,
                y: 1,
                width: 1,
                height: 1
            })
        );
        assert_eq!(screen.refused, 2, "{:?}", screen.last_refusal);
        assert_eq!(screen.surface, 1, "the bad surface replaced nothing");
    });

    // The pointer: its shape, then where the guest draws it.
    send(
        &listener,
        "CursorDefine",
        &(1_i32, 1_i32, 0_i32, 0_i32, xrgb(&[0xff00_00ff])),
    );
    send(&listener, "MouseSet", &(5_i32, 6_i32, 1_i32));
    send(&listener, "Disable", &());
    console.with_screen(|screen| {
        assert_eq!(screen.cursor.as_ref().unwrap().rgba, [0, 0, 255, 255]);
        let pointer = screen.pointer.unwrap();
        assert_eq!((pointer.x, pointer.y, pointer.visible), (5, 6, true));
        assert!(!screen.enabled);
    });
    assert!(repaints.load(Ordering::SeqCst) >= 6);

    // Dropping the console closes its side; the fake sees the listener go.
    drop(console);
    let gone = listener.call_method(None::<&str>, LISTENER, Some(LISTENER_IFACE), "Disable", &());
    assert!(gone.is_err());
}

#[test]
fn the_console_notices_when_qemu_closes_the_display() {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let (sender, listeners) = mpsc::channel();
    let fake = FakeConsole {
        listeners: Mutex::new(sender),
        rooms: None,
    };
    let server = std::thread::spawn(move || {
        zbus::blocking::connection::Builder::async_io_unix_stream(theirs)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at("/org/qemu/Display1/Console_0", fake)
            .unwrap()
            .build()
            .unwrap()
    });
    let console = Console::connect(ours, || {}).unwrap();
    let display = server.join().unwrap();
    let listener = listeners.recv_timeout(Duration::from_secs(10)).unwrap();
    console.with_screen(|screen| assert_eq!(screen.closed, None));
    // QEMU exits: both its connections go.
    drop(listener);
    drop(display);
    let started = std::time::Instant::now();
    while console.with_screen(|screen| screen.closed.is_none()) {
        assert!(started.elapsed() < Duration::from_secs(10), "never noticed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_peer_that_isnt_a_display_is_refused() {
    let (ours, theirs) = UnixStream::pair().unwrap();
    drop(theirs);
    let refused = Console::connect(ours, || {}).unwrap_err();
    assert!(
        matches!(refused, console::ConsoleError::Display(_)),
        "{refused}"
    );
}

/// A fake whose console answers `SetUIInfo` (or refuses it), served on `theirs`.
fn serve(theirs: UnixStream, rooms: Option<Rooms>) -> std::thread::JoinHandle<Connection> {
    let (sender, _listeners) = mpsc::channel();
    let fake = FakeConsole {
        listeners: Mutex::new(sender),
        rooms,
    };
    std::thread::spawn(move || {
        zbus::blocking::connection::Builder::async_io_unix_stream(theirs)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at("/org/qemu/Display1/Console_0", fake)
            .unwrap()
            .build()
            .unwrap()
    })
}

fn wait_for(console: &Console, what: &str, done: impl Fn(&console::Screen) -> bool) {
    let started = std::time::Instant::now();
    while !console.with_screen(|screen| done(screen)) {
        assert!(started.elapsed() < Duration::from_secs(10), "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_room_reaches_qemu_and_a_refusal_is_noted() {
    let room = console::Room {
        width: 1280,
        height: 800,
        width_mm: 338,
        height_mm: 211,
    };
    let rooms = Arc::new(Mutex::new(Vec::new()));
    let (ours, theirs) = UnixStream::pair().unwrap();
    let server = serve(theirs, Some(Arc::clone(&rooms)));
    let console = Console::connect(ours, || {}).unwrap();
    let _display = server.join().unwrap();
    console.resize(room);
    wait_for(&console, "the room is taken", |screen| {
        screen.resizes == Some(true)
    });
    assert_eq!(*rooms.lock().unwrap(), [(1280, 800, 338, 211)]);
    // A room past what the console takes is never sent.
    console.resize(console::Room {
        width: 1_000_000,
        ..room
    });
    console.resize(room);
    wait_for(&console, "the second room", |_| {
        rooms.lock().unwrap().len() == 2
    });

    let (ours, theirs) = UnixStream::pair().unwrap();
    let server = serve(theirs, None);
    let console = Console::connect(ours, || {}).unwrap();
    let _display = server.join().unwrap();
    console.resize(room);
    wait_for(&console, "the refusal", |screen| {
        screen.resizes == Some(false)
    });
}

const CLIPBOARD: &str = "/org/qemu/Display1/Clipboard";
const CLIPBOARD_IFACE: &str = "org.qemu.Display1.Clipboard";
const TEXT: &str = "text/plain;charset=utf-8";

/// What the fake clipboard was told, in order.
type Calls = Arc<Mutex<Vec<String>>>;

/// QEMU's side of the clipboard: logs the console's calls and answers a request with
/// whatever `guest` holds.
struct FakeClipboard {
    calls: Calls,
    guest: Arc<Mutex<Vec<u8>>>,
}

#[zbus::interface(name = "org.qemu.Display1.Clipboard")]
impl FakeClipboard {
    fn register(&self) {
        self.calls.lock().unwrap().push("register".into());
    }

    fn unregister(&self) {
        self.calls.lock().unwrap().push("unregister".into());
    }

    fn grab(&self, selection: u32, serial: u32, mimes: Vec<String>) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("grab {selection} {serial} {}", mimes.join(",")));
    }

    fn release(&self, selection: u32) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("release {selection}"));
    }

    fn request(&self, selection: u32, mimes: Vec<String>) -> (String, Vec<u8>) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("request {selection} {}", mimes.join(",")));
        (TEXT.into(), self.guest.lock().unwrap().clone())
    }
}

#[test]
fn the_clipboard_goes_both_ways_and_hostile_text_is_refused() {
    let calls: Calls = Arc::default();
    let guest = Arc::new(Mutex::new(b"from the guest\0".to_vec()));
    let (ours, theirs) = UnixStream::pair().unwrap();
    let (sender, _listeners) = mpsc::channel();
    let fake = FakeConsole {
        listeners: Mutex::new(sender),
        rooms: None,
    };
    let clipboard = FakeClipboard {
        calls: Arc::clone(&calls),
        guest: Arc::clone(&guest),
    };
    let server = std::thread::spawn(move || {
        zbus::blocking::connection::Builder::async_io_unix_stream(theirs)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at("/org/qemu/Display1/Console_0", fake)
            .unwrap()
            .serve_at(CLIPBOARD, clipboard)
            .unwrap()
            .build()
            .unwrap()
    });
    let console = Console::connect(ours, || {}).unwrap();
    let display = server.join().unwrap();
    wait_for(&console, "the clipboard is shared", |screen| {
        screen.clipboard == Some(true)
    });
    assert_eq!(*calls.lock().unwrap(), ["register"]);
    let qemu = |method: &str, body: &dyn erased::Body| body.call(&display, method);

    // The guest copies: the console asks for the text, and drops the NUL.
    qemu("Register", &());
    qemu("Grab", &(0_u32, 7_u32, vec![TEXT]));
    wait_for(&console, "the guest's text arrives", |screen| {
        screen.guest_clipboard_serial == 1
    });
    console.with_screen(|screen| {
        assert_eq!(screen.guest_clipboard.as_deref(), Some("from the guest"));
    });
    assert_eq!(
        calls.lock().unwrap().last().unwrap(),
        &format!("request 0 {TEXT}")
    );
    // The primary selection and other types are left alone.
    qemu("Grab", &(1_u32, 8_u32, vec![TEXT]));
    qemu("Grab", &(0_u32, 9_u32, vec!["image/png"]));

    // The host's text: announced past the guest's last number, then given on a paste.
    console.offer_clipboard("from the host".into());
    let started = std::time::Instant::now();
    while calls.lock().unwrap().len() < 3 {
        assert!(started.elapsed() < Duration::from_secs(10), "no grab");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(calls.lock().unwrap()[2], format!("grab 0 10 {TEXT}"));
    let pasted: (String, Vec<u8>) = display
        .call_method(
            None::<&str>,
            CLIPBOARD,
            Some(CLIPBOARD_IFACE),
            "Request",
            &(0_u32, vec![TEXT]),
        )
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(pasted, (TEXT.to_string(), b"from the host".to_vec()));
    assert!(
        display
            .call_method(
                None::<&str>,
                CLIPBOARD,
                Some(CLIPBOARD_IFACE),
                "Request",
                &(0_u32, vec!["image/png"])
            )
            .is_err()
    );

    // Too much text from the guest is refused, never taken.
    *guest.lock().unwrap() = vec![b'x'; console::MAX_CLIPBOARD + 1];
    qemu("Grab", &(0_u32, 11_u32, vec![TEXT]));
    wait_for(&console, "the flood is refused", |screen| {
        screen.clipboard_errors == 1
    });
    console.with_screen(|screen| {
        assert_eq!(screen.guest_clipboard.as_deref(), Some("from the guest"));
        assert_eq!(screen.guest_clipboard_serial, 1);
    });

    // Sharing off: nothing is fetched, the guest gets nothing, and offers are dropped.
    console.share_clipboard(false);
    let before = calls.lock().unwrap().len();
    qemu("Grab", &(0_u32, 12_u32, vec![TEXT]));
    assert!(
        display
            .call_method(
                None::<&str>,
                CLIPBOARD,
                Some(CLIPBOARD_IFACE),
                "Request",
                &(0_u32, vec![TEXT])
            )
            .is_err()
    );
    console.offer_clipboard("secret".into());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(calls.lock().unwrap().len(), before);

    // QEMU takes one clipboard peer: the console gives its place back when it goes.
    drop(console);
    assert_eq!(calls.lock().unwrap().last().unwrap(), "unregister");
}

/// Calls the console's clipboard as QEMU does, with any body.
mod erased {
    pub trait Body {
        fn call(&self, display: &zbus::blocking::Connection, method: &str);
    }

    impl<T: serde::Serialize + zbus::zvariant::DynamicType> Body for T {
        fn call(&self, display: &zbus::blocking::Connection, method: &str) {
            display
                .call_method(
                    None::<&str>,
                    super::CLIPBOARD,
                    Some(super::CLIPBOARD_IFACE),
                    method,
                    self,
                )
                .unwrap();
        }
    }
}
