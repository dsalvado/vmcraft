//! The VNC console against a scripted server on a socket pair: what it draws, what it
//! sends, and how it ends when the server breaks the protocol.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use console::{Button, Console, Input};

/// The server's half of a 3.8 handshake for a `width` × `height` screen; reads what
/// the client sends back up to its first update request.
fn serve_hello(server: &mut UnixStream, width: u16, height: u16) {
    server.write_all(b"RFB 003.008\n").unwrap();
    let mut version = [0; 12];
    server.read_exact(&mut version).unwrap();
    assert_eq!(&version, b"RFB 003.008\n");
    server.write_all(&[1, 1]).unwrap();
    let mut choice = [0; 1];
    server.read_exact(&mut choice).unwrap();
    assert_eq!(choice, [1], "security None");
    server.write_all(&0_u32.to_be_bytes()).unwrap();
    let mut init = [0; 1];
    server.read_exact(&mut init).unwrap();
    assert_eq!(init, [1], "shared");
    let mut hello = Vec::new();
    hello.extend_from_slice(&width.to_be_bytes());
    hello.extend_from_slice(&height.to_be_bytes());
    hello.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    hello.extend_from_slice(&4_u32.to_be_bytes());
    hello.extend_from_slice(b"fake");
    server.write_all(&hello).unwrap();
    // SetPixelFormat (20), SetEncodings (4 + 8 × 4), FramebufferUpdateRequest (10).
    let mut setup = [0; 20 + 36 + 10];
    server.read_exact(&mut setup).unwrap();
    assert_eq!(setup[56], 3, "a full update is asked for");
}

fn rect(x: u16, y: u16, w: u16, h: u16, encoding: i32) -> Vec<u8> {
    let mut out = Vec::new();
    for n in [x, y, w, h] {
        out.extend_from_slice(&n.to_be_bytes());
    }
    out.extend_from_slice(&encoding.to_be_bytes());
    out
}

fn wait_for(console: &Console, what: &str, done: impl Fn(&console::Screen) -> bool) {
    let started = Instant::now();
    while !console.with_screen(|screen| done(screen)) {
        assert!(started.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_screen_comes_in_and_input_goes_out_as_vnc() {
    let (stream, mut server) = UnixStream::pair().unwrap();
    let serving = std::thread::spawn(move || {
        serve_hello(&mut server, 8, 4);
        // One update: extended keys, a red raw pixel at 2, 1, and a pointer shape.
        let mut update = vec![0, 0, 0, 3];
        update.extend_from_slice(&rect(0, 0, 0, 0, -258));
        update.extend_from_slice(&rect(2, 1, 1, 1, 0));
        update.extend_from_slice(&[0, 0, 255, 0]);
        update.extend_from_slice(&rect(0, 0, 1, 1, -239));
        update.extend_from_slice(&[255, 255, 255, 0, 0x80]);
        server.write_all(&update).unwrap();
        server
    });
    let changes = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&changes);
    let console = Console::connect_vnc(stream, move || {
        counted.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();
    let mut server = serving.join().unwrap();
    wait_for(&console, "the pixel and the pointer shape", |screen| {
        screen.cursor.is_some() && screen.frame.rgba.get(4 * (8 + 2)) == Some(&255)
    });
    console.with_screen(|screen| {
        assert_eq!((screen.frame.width, screen.frame.height), (8, 4));
        assert_eq!(&screen.frame.rgba[4 * 10..4 * 11], &[255, 0, 0, 255]);
        assert_eq!(screen.absolute, Some(true));
        assert_eq!(screen.resizes, None, "not asked yet");
        assert_eq!(screen.clipboard, Some(false));
        assert!(screen.take_changed().is_some());
    });
    assert!(changes.load(Ordering::Relaxed) > 0);

    // The update asked for the next one; then come the inputs, in order.
    let mut next = [0; 10];
    server.read_exact(&mut next).unwrap();
    assert_eq!(next, [3, 1, 0, 0, 0, 0, 0, 8, 0, 4]);
    console.send(Input::Key {
        qnum: 0x9d,
        down: true,
    });
    console.send(Input::Absolute { x: 100, y: 2 });
    console.send(Input::Button {
        button: Button::WheelDown,
        down: true,
    });
    console.send(Input::Button {
        button: Button::WheelDown,
        down: false,
    });
    console.send(Input::Relative { dx: 5, dy: 5 });
    console.send(Input::Button {
        button: Button::Side,
        down: true,
    });
    let mut sent = [0; 12 + 6 * 3];
    server.read_exact(&mut sent).unwrap();
    assert_eq!(
        sent,
        [
            255, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0x9d, // the key, by its place
            5, 0, 0, 7, 0, 2, // the pointer, kept on the screen
            5, 16, 0, 7, 0, 2, // the wheel pressed...
            5, 0, 0, 7, 0, 2, // ...and released
        ]
    );
    wait_for(&console, "the side button refused", |screen| {
        screen.input_errors == 1
    });
    console.with_screen(|screen| {
        let pointer = screen.pointer.unwrap();
        assert_eq!((pointer.x, pointer.y, pointer.visible), (7, 2, true));
    });

    // A message the protocol doesn't have ends the console, saying why.
    server.write_all(&[99]).unwrap();
    wait_for(&console, "the console closes", |screen| {
        screen.closed.is_some()
    });
    let closed = console.with_screen(|screen| screen.closed.clone()).unwrap();
    assert!(closed.contains("message type 99"), "{closed}");
    drop(console);
}

#[test]
fn a_size_asked_for_goes_out_once_the_server_takes_it() {
    let (stream, mut server) = UnixStream::pair().unwrap();
    let serving = std::thread::spawn(move || {
        serve_hello(&mut server, 8, 4);
        server
    });
    let console = Console::connect_vnc(stream, || {}).unwrap();
    let mut server = serving.join().unwrap();
    let room = |width, height| console::Room {
        width,
        height,
        width_mm: 0,
        height_mm: 0,
    };
    // Too early: the server hasn't said it takes sizes.
    console.resize(room(16, 9));
    wait_for(&console, "the size kept for later", |screen| {
        screen.resizes == Some(false)
    });
    // ExtendedDesktopSize, one screen: now it does.
    let mut update = vec![0, 0, 0, 1];
    update.extend_from_slice(&rect(0, 0, 8, 4, -308));
    update.extend_from_slice(&[1, 0, 0, 0]);
    update.extend_from_slice(&[0; 16]);
    server.write_all(&update).unwrap();
    let mut sent = [0; 10 + 24];
    server.read_exact(&mut sent).unwrap();
    assert_eq!(sent[0], 3, "the next update");
    assert_eq!(
        sent[10..],
        [
            251, 0, 0, 16, 0, 9, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 16, 0, 9, 0, 0, 0, 0
        ]
    );
    wait_for(&console, "the size asked for", |screen| {
        screen.resizes == Some(true)
    });
    // The server's refusal (x 1: this client asked; y 3: it can't).
    let mut update = vec![0, 0, 0, 1];
    update.extend_from_slice(&rect(1, 3, 8, 4, -308));
    update.extend_from_slice(&[0, 0, 0, 0]);
    server.write_all(&update).unwrap();
    wait_for(&console, "the refusal", |screen| {
        screen.resizes == Some(false)
    });
}

#[test]
fn a_server_that_isnt_vnc_or_says_nothing_is_refused() {
    let (stream, mut server) = UnixStream::pair().unwrap();
    server.write_all(b"SSH-2.0-OpenSSH_9.6\r\n").unwrap();
    let refused = Console::connect_vnc(stream, || {}).unwrap_err();
    assert!(
        refused.to_string().contains("isn't a VNC server"),
        "{refused}"
    );

    let (stream, server) = UnixStream::pair().unwrap();
    drop(server);
    assert!(Console::connect_vnc(stream, || {}).is_err());
}

#[test]
fn dropping_the_console_stops_its_threads_while_the_server_stays() {
    let (stream, mut server) = UnixStream::pair().unwrap();
    let serving = std::thread::spawn(move || {
        serve_hello(&mut server, 4, 4);
        server
    });
    let console = Console::connect_vnc(stream, || {}).unwrap();
    let mut server = serving.join().unwrap();
    console.send(Input::Absolute { x: 1, y: 1 });
    let started = Instant::now();
    drop(console);
    assert!(started.elapsed() < Duration::from_secs(2));
    // The server sees the connection close.
    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut rest = Vec::new();
    server.read_to_end(&mut rest).unwrap();
}
