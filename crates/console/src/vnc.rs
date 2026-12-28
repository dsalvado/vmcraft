//! The console over QEMU's VNC server, for QEMU without its D-Bus display: the `rfb`
//! client reads the screen into the same [`Screen`] the D-Bus console fills, and the
//! front end's [`Input`] goes to the server as VNC key and pointer events.
//!
//! Two threads: one reads the server and applies what it sends, one writes input. Both
//! hold the client's lock while they write, so messages never interleave.

use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc as channel;

use crate::frame::{Cursor, Frame, Rect};
use crate::listener::{Console, Notify, Request, START_TIMEOUT, lock};
use crate::{Button, ConsoleError, Input, Pointer, Screen};

/// What the reading thread takes from the socket at once.
///
/// Frames come uncompressed, so a full one is megabytes; the socket's buffer gives what
/// it has each time.
const READ_SIZE: usize = 1 << 20;

fn lock_client(client: &Mutex<VncState>) -> MutexGuard<'_, VncState> {
    client.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The VNC session and what the console remembers of the pointer.
struct VncState {
    client: rfb::Client,
    /// The buttons held, as VNC's mask.
    buttons: u8,
    /// Where the pointer was last sent.
    at: (u32, u32),
    /// Whether the guest's pointer shape is empty (hidden).
    hidden: bool,
    /// The screen size asked for before the server said it takes such requests.
    room: Option<(u32, u32)>,
}

impl Console {
    /// Connects to QEMU's VNC server on `stream` (from `engine::Engine::open_vnc`, or
    /// the host agent's `vnc`); `changed` runs whenever the screen changes. Returns once
    /// the handshake is done.
    pub fn connect_vnc(
        stream: UnixStream,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Console, ConsoleError> {
        let display = |e: &dyn std::fmt::Display| ConsoleError::Display(e.to_string());
        let mut client = rfb::Client::new();
        handshake(&stream, &mut client)?;

        let screen = Arc::new(Mutex::new(Screen {
            absolute: Some(true),
            resizes: None,
            clipboard: Some(false),
            ..Screen::default()
        }));
        let notify: Notify = Arc::new(changed);
        let state = Arc::new(Mutex::new(VncState {
            client,
            buttons: 0,
            at: (0, 0),
            hidden: false,
            room: None,
        }));
        apply(&state, &screen);
        let (inputs, inputs_rx) = channel::unbounded();

        let reader = {
            let stream = stream.try_clone().map_err(|e| display(&e))?;
            let (state, screen, notify) =
                (Arc::clone(&state), Arc::clone(&screen), Arc::clone(&notify));
            std::thread::Builder::new()
                .name("console-vnc".into())
                .spawn(move || read(&stream, &state, &screen, &notify))
                .map_err(|e| ConsoleError::Thread(e.to_string()))?
        };
        let writer = {
            let stream = stream.try_clone().map_err(|e| display(&e))?;
            let (screen, notify) = (Arc::clone(&screen), Arc::clone(&notify));
            std::thread::Builder::new()
                .name("console-vnc-input".into())
                .spawn(move || write(&stream, &state, &screen, &notify, inputs_rx))
                .map_err(|e| ConsoleError::Thread(e.to_string()))?
        };
        notify();
        Ok(Console {
            screen,
            stop: None,
            thread: Some(reader),
            inputs,
            sharing: Arc::new(AtomicBool::new(false)),
            vnc: Some((stream, Some(writer))),
        })
    }
}

/// Speaks with the server until the screen is described, or fails.
fn handshake(stream: &UnixStream, client: &mut rfb::Client) -> Result<(), ConsoleError> {
    let display = |e: &dyn std::fmt::Display| ConsoleError::Display(e.to_string());
    let mut stream = stream;
    stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .map_err(|e| display(&e))?;
    let deadline = Instant::now() + START_TIMEOUT;
    let mut buffer = vec![0; READ_SIZE];
    while !client.ready() {
        if Instant::now() >= deadline {
            return Err(ConsoleError::Timeout);
        }
        match stream.read(&mut buffer) {
            Ok(0) => return Err(ConsoleError::Display("the VNC server closed".into())),
            Ok(n) => client
                .feed(buffer.get(..n).unwrap_or_default())
                .map_err(|e| display(&e))?,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(display(&e)),
        }
        stream
            .write_all(&client.take_output())
            .map_err(|e| display(&e))?;
    }
    stream.set_read_timeout(None).map_err(|e| display(&e))
}

/// The reading thread: feeds the client and applies what changed, until the server
/// closes or the console is dropped (which shuts the socket down).
fn read(stream: &UnixStream, state: &Mutex<VncState>, screen: &Mutex<Screen>, notify: &Notify) {
    let mut stream = stream;
    let mut buffer = vec![0; READ_SIZE];
    let why = loop {
        match stream.read(&mut buffer) {
            Ok(0) => break "the VM's display closed".to_string(),
            Ok(n) => {
                let mut session = lock_client(state);
                if let Err(e) = session.client.feed(buffer.get(..n).unwrap_or_default()) {
                    break e.to_string();
                }
                if let Err(e) = stream.write_all(&session.client.take_output()) {
                    break e.to_string();
                }
                drop(session);
                if apply(state, screen) {
                    notify();
                }
                // A size asked for early goes out once the server takes it.
                let late = lock_client(state).client.take_output();
                if let Err(e) = stream.write_all(&late) {
                    break e.to_string();
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => break e.to_string(),
        }
    };
    lock(screen).closed = Some(why);
    notify();
}

/// Copies what the client's events say changed into the screen; `false` when nothing
/// did (part of a frame came).
fn apply(state: &Mutex<VncState>, screen: &Mutex<Screen>) -> bool {
    let mut session = lock_client(state);
    let events = session.client.take_events();
    if events.is_empty() {
        return false;
    }
    let mut screen = lock(screen);
    for event in events {
        match event {
            rfb::Event::Ready { width, height, .. } | rfb::Event::Resized { width, height } => {
                screen.replace(Frame {
                    width,
                    height,
                    rgba: session.client.framebuffer().to_vec(),
                });
            }
            rfb::Event::Damage(rect) => {
                copy(&session.client, &mut screen, rect);
            }
            rfb::Event::Cursor(shape) => {
                session.hidden = shape.width == 0 || shape.height == 0;
                screen.cursor = (!session.hidden).then_some(Cursor {
                    width: shape.width,
                    height: shape.height,
                    hot_x: shape.hot_x,
                    hot_y: shape.hot_y,
                    rgba: shape.rgba,
                });
                screen.cursor_serial = screen.cursor_serial.wrapping_add(1);
                if let Some(pointer) = &mut screen.pointer {
                    pointer.visible = !session.hidden;
                }
            }
            rfb::Event::Resizable => {
                if let Some((width, height)) = session.room.take() {
                    screen.resizes = Some(session.client.request_size(width, height));
                }
            }
            rfb::Event::SizeRefused(_) => screen.resizes = Some(false),
            // The clipboard isn't shared over VNC, and the bell has nowhere to ring.
            rfb::Event::Bell | rfb::Event::CutText(_) | rfb::Event::ExtendedKeys => {}
        }
    }
    true
}

/// Copies `rect` of the client's screen into the console's.
fn copy(client: &rfb::Client, screen: &mut Screen, rect: rfb::Rect) {
    let (width, height) = client.size();
    if screen.frame.width != width || screen.frame.height != height {
        screen.replace(Frame {
            width,
            height,
            rgba: client.framebuffer().to_vec(),
        });
        return;
    }
    let row = rect.width as usize * 4;
    for y in rect.y..rect.y.saturating_add(rect.height).min(height) {
        let at = (y as usize * width as usize + rect.x as usize) * 4;
        let range = at..at.saturating_add(row);
        if let (Some(from), Some(to)) = (
            client.framebuffer().get(range.clone()),
            screen.frame.rgba.get_mut(range),
        ) {
            to.copy_from_slice(from);
        }
    }
    screen.mark(Rect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    });
}

/// VNC's bit for `button`, if VNC has one (it has none for the side buttons).
fn button_bit(button: Button) -> Option<u8> {
    match button {
        Button::Left => Some(1),
        Button::Middle => Some(2),
        Button::Right => Some(4),
        Button::WheelUp => Some(8),
        Button::WheelDown => Some(16),
        Button::Side | Button::Extra => None,
    }
}

/// The writing thread: sends each input in order, until the console is dropped.
fn write(
    stream: &UnixStream,
    state: &Mutex<VncState>,
    screen: &Mutex<Screen>,
    notify: &Notify,
    mut inputs: channel::UnboundedReceiver<Request>,
) {
    let mut stream = stream;
    while let Some(request) = futures::executor::block_on(inputs.next()) {
        let input = match request {
            Request::Input(input) => input,
            Request::Resize(room) => {
                let mut session = lock_client(state);
                let asked = session.client.request_size(room.width, room.height);
                if !asked {
                    session.room = Some((room.width, room.height));
                }
                let sent = stream.write_all(&session.client.take_output());
                drop(session);
                lock(screen).resizes = Some(asked);
                if sent.is_err() {
                    break;
                }
                notify();
                continue;
            }
            // Clipboard requests have no VNC counterpart here.
            _ => continue,
        };
        let mut session = lock_client(state);
        let refused = match input {
            Input::Key { qnum, down } => (!session.client.key(qnum, down))
                .then(|| format!("the VNC server refused key {qnum:#x}")),
            Input::Button { button, down } => match button_bit(button) {
                Some(bit) => {
                    session.buttons = if down {
                        session.buttons | bit
                    } else {
                        session.buttons & !bit
                    };
                    let (buttons, (x, y)) = (session.buttons, session.at);
                    session.client.pointer(buttons, x, y);
                    None
                }
                None => Some(format!("VNC has no {button:?} button")),
            },
            Input::Absolute { x, y } => {
                let (width, height) = session.client.size();
                let at = (
                    x.min(width.saturating_sub(1)),
                    y.min(height.saturating_sub(1)),
                );
                session.at = at;
                let buttons = session.buttons;
                session.client.pointer(buttons, at.0, at.1);
                // VNC never says where the pointer is: draw its shape where it was sent.
                let visible = !session.hidden;
                let mut screen = lock(screen);
                screen.pointer = Some(Pointer {
                    x: i32::try_from(at.0).unwrap_or(0),
                    y: i32::try_from(at.1).unwrap_or(0),
                    visible,
                });
                None
            }
            // Positions only: VNC has no relative motion.
            Input::Relative { .. } => None,
        };
        let output = session.client.take_output();
        let sent = stream.write_all(&output);
        drop(session);
        if let Some(why) = refused {
            lock(screen).input_failed(why);
        }
        if sent.is_err() {
            break;
        }
        notify();
    }
}
