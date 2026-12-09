//! The listener: a thread holding the D-Bus connections to QEMU's display, and the
//! handler QEMU calls with each frame, update and pointer change.

use std::os::unix::net::UnixStream;
use std::sync::mpsc;

use futures::channel::{mpsc as channel, oneshot};
use futures::{FutureExt as _, StreamExt as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use qemu_display::{
    ClipboardHandler, ClipboardSelection, ConsoleListenerHandler, Cursor as QemuCursor, MouseSet,
    Scanout, ScanoutDMABUF, Update, UpdateDMABUF,
};

use crate::frame::MAX_SIDE;
use crate::frame::{Cursor, Frame, Pixels};
use crate::{Button, ConsoleError, Input, MAX_CLIPBOARD, MAX_QNUM, Pointer, Room, Screen};

/// What the console's thread does with QEMU, in order: the front end's requests, and
/// what the clipboard handler passes on.
pub(crate) enum Request {
    Input(Input),
    Resize(Room),
    /// Text the host's clipboard holds, for the guest.
    HostClipboard(String),
    /// The guest copied something (`serial` is its grab's number); `text` if it
    /// offers text.
    GuestCopied {
        serial: u32,
        text: bool,
    },
    /// QEMU started clipboard numbering again.
    ClipboardReset,
}

/// How long QEMU gets to answer while the console starts.
pub(crate) const START_TIMEOUT: Duration = Duration::from_secs(10);

/// How long QEMU gets to answer a clipboard call: it may wait on the guest.
const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(5);

/// The clipboard's text type, the only one QEMU's clipboard carries.
const TEXT: &str = "text/plain;charset=utf-8";

/// Tells the front end something changed (such as `egui::Context::request_repaint`).
pub(crate) type Notify = Arc<dyn Fn() + Send + Sync>;

/// A connected console. Dropping it closes the connections and stops its thread.
pub struct Console {
    pub(crate) screen: Arc<Mutex<Screen>>,
    pub(crate) stop: Option<oneshot::Sender<()>>,
    pub(crate) thread: Option<JoinHandle<()>>,
    pub(crate) inputs: channel::UnboundedSender<Request>,
    pub(crate) sharing: Arc<AtomicBool>,
    /// For a VNC console ([`Console::connect_vnc`]): the connection, shut down to stop
    /// the reading thread, and the thread writing input.
    pub(crate) vnc: Option<(UnixStream, Option<JoinHandle<()>>)>,
}

impl std::fmt::Debug for Console {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Console").finish_non_exhaustive()
    }
}

pub(crate) fn lock(screen: &Mutex<Screen>) -> MutexGuard<'_, Screen> {
    screen.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Console {
    /// Connects to the display on `stream` and listens to its first console; `changed`
    /// runs (on the console's thread) whenever the screen changes.
    pub fn connect(
        stream: UnixStream,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Console, ConsoleError> {
        Self::connect_to(stream, 0, changed)
    }

    /// Connects to the display on `stream` and listens to its console `id` (a head of
    /// a VM with several displays; [`Screen::consoles`] lists them). Only the first
    /// console shares the clipboard: QEMU takes one clipboard peer at a time.
    pub fn connect_to(
        stream: UnixStream,
        id: u32,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Console, ConsoleError> {
        let screen = Arc::new(Mutex::new(Screen::default()));
        let notify: Notify = Arc::new(changed);
        let (started, started_rx) = mpsc::channel();
        let (stop, stop_rx) = oneshot::channel::<()>();
        let (inputs, inputs_rx) = channel::unbounded();
        let sharing = Arc::new(AtomicBool::new(true));
        let thread = {
            let thread = Thread {
                screen: Arc::clone(&screen),
                notify,
                requests: inputs.clone(),
                sharing: Arc::clone(&sharing),
                id,
            };
            std::thread::Builder::new()
                .name("console".into())
                .spawn(move || run(stream, thread, &started, stop_rx, inputs_rx))
                .map_err(|e| ConsoleError::Thread(e.to_string()))?
        };
        let mut console = Console {
            screen,
            stop: Some(stop),
            thread: Some(thread),
            inputs,
            sharing,
            vnc: None,
        };
        match started_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => Ok(console),
            Ok(Err(why)) => Err(ConsoleError::Display(why)),
            // The thread may still be waiting on QEMU: let it go, never wait for it.
            Err(_) => {
                console.thread = None;
                Err(ConsoleError::Timeout)
            }
        }
    }

    /// Sends the guest a key or pointer event. Events go to QEMU in order, on the
    /// console's thread; one QEMU refuses is counted in [`Screen::input_errors`].
    pub fn send(&self, input: Input) {
        let _ = self.inputs.unbounded_send(Request::Input(input));
    }

    /// Tells QEMU the room the front end has for the screen; QEMU passes it to the
    /// guest. A refusal sets [`Screen::resizes`] to `false`.
    pub fn resize(&self, room: Room) {
        let _ = self.inputs.unbounded_send(Request::Resize(room));
    }

    /// Offers the host's clipboard text to the guest, which asks for it when it pastes.
    /// Ignored while sharing is off.
    pub fn offer_clipboard(&self, text: String) {
        if self.sharing.load(Ordering::Relaxed) {
            let _ = self.inputs.unbounded_send(Request::HostClipboard(text));
        }
    }

    /// Turns clipboard sharing on or off (on at first). While off, what the guest
    /// copies isn't fetched, and the guest gets nothing it asks for.
    pub fn share_clipboard(&self, on: bool) {
        self.sharing.store(on, Ordering::Relaxed);
    }

    /// Reads or updates the screen under its lock (keep it short: QEMU's messages wait).
    pub fn with_screen<R>(&self, read: impl FnOnce(&mut Screen) -> R) -> R {
        read(&mut lock(&self.screen))
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some((stream, writer)) = self.vnc.take() {
            self.inputs.close_channel();
            let _ = stream.shutdown(std::net::Shutdown::Both);
            if let Some(writer) = writer {
                let _ = writer.join();
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The console's thread: connects, registers the listener, then holds the connections
/// until told to stop (or the front end is gone), or until QEMU closes the display.
fn run(
    stream: UnixStream,
    thread: Thread,
    started: &mpsc::Sender<Result<(), String>>,
    stop: oneshot::Receiver<()>,
    mut inputs: channel::UnboundedReceiver<Request>,
) {
    let Thread {
        screen,
        notify,
        requests,
        sharing,
        id,
    } = thread;
    let watched = Arc::clone(&screen);
    let handler = Listener {
        screen: Arc::clone(&screen),
        notify: Arc::clone(&notify),
    };
    // What the guest gets when it pastes: the host's text last offered.
    let host_text: Arc<Mutex<Option<String>>> = Arc::default();
    let clip = Clip {
        requests,
        host_text: Arc::clone(&host_text),
        sharing: Arc::clone(&sharing),
    };
    let connected = futures::executor::block_on(async move {
        let connection = zbus::connection::Builder::async_io_unix_stream(stream)
            .p2p()
            .build()
            .await
            .map_err(|e| e.to_string())?;
        let console = qemu_display::Console::new(&connection, id)
            .await
            .map_err(|e| e.to_string())?;
        console
            .register_listener(handler)
            .await
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((connection, console))
    });
    // The display's consoles, one per head: extra, as the clipboard is.
    if let Ok((connection, _)) = &connected {
        let consoles = futures::executor::block_on(within(START_TIMEOUT, console_ids(connection)));
        if let Some(Ok(consoles)) = consoles {
            lock(&screen).consoles = consoles;
        }
    }
    // The clipboard is extra: a display without one still shows. Only the first
    // console is its peer.
    let clipboard = match &connected {
        Ok(_) if id != 0 => Err(qemu_display::Error::Failed("not the first console".into())),
        Ok((connection, _)) => futures::executor::block_on(async {
            let clipboard = qemu_display::Clipboard::new(connection).await?;
            within(CLIPBOARD_TIMEOUT, clipboard.register(clip))
                .await
                .unwrap_or_else(|| Err(qemu_display::Error::Failed("no answer".into())))?;
            Ok::<_, qemu_display::Error>(clipboard)
        }),
        Err(_) => Err(qemu_display::Error::Failed("no display".into())),
    };
    if id == 0 {
        let mut screen = lock(&screen);
        match &clipboard {
            Ok(_) => screen.clipboard = Some(true),
            Err(why) => {
                screen.clipboard = Some(false);
                screen.clipboard_failed(format!("QEMU didn't share its clipboard: {why}"));
            }
        }
    }
    let clipboard = clipboard.ok();
    let held = match connected {
        Ok(held) => {
            let _ = started.send(Ok(()));
            held
        }
        Err(why) => {
            let _ = started.send(Err(why));
            return;
        }
    };
    // A stop request or the Console dropped ends `stop`; QEMU closing the display (the
    // VM stopped) ends the display connection's messages. Meanwhile input goes to QEMU
    // in order, and the pointer's kind is followed.
    futures::executor::block_on(async {
        let (connection, console) = &held;
        let mut messages = zbus::MessageStream::from(connection);
        let closed = async move { while messages.next().await.is_some() {} };
        // The last clipboard grab's number, QEMU's or ours: a grab must go past it.
        let mut serial: u32 = 0;
        let send = async {
            while let Some(request) = inputs.next().await {
                match request {
                    Request::Input(input) => {
                        if let Err(why) = deliver(console, input).await {
                            let mut screen = lock(&watched);
                            screen.input_errors = screen.input_errors.saturating_add(1);
                            screen.last_input_error = Some(why);
                        }
                    }
                    Request::Resize(room) => {
                        let resizes = resize(console, room).await;
                        lock(&watched).resizes = Some(resizes);
                        (notify)();
                    }
                    Request::ClipboardReset => serial = 0,
                    Request::GuestCopied {
                        serial: theirs,
                        text,
                    } => {
                        serial = theirs;
                        if let (Some(clipboard), true) = (&clipboard, text) {
                            if !sharing.load(Ordering::Relaxed) {
                                continue;
                            }
                            let fetched = fetch(clipboard).await;
                            let mut screen = lock(&watched);
                            match fetched {
                                Ok(text) => {
                                    screen.guest_clipboard = Some(text);
                                    screen.guest_clipboard_serial =
                                        screen.guest_clipboard_serial.wrapping_add(1);
                                }
                                Err(why) => screen.clipboard_failed(why),
                            }
                            drop(screen);
                            (notify)();
                        }
                    }
                    Request::HostClipboard(text) => {
                        let Some(clipboard) = &clipboard else {
                            continue;
                        };
                        *lock_text(&host_text) = Some(text);
                        serial = serial.wrapping_add(1);
                        let grabbed = within(
                            CLIPBOARD_TIMEOUT,
                            clipboard
                                .proxy
                                .grab(ClipboardSelection::Clipboard, serial, &[TEXT]),
                        )
                        .await;
                        match grabbed {
                            Some(Ok(())) => {}
                            Some(Err(why)) => lock(&watched)
                                .clipboard_failed(format!("QEMU refused the host's text: {why}")),
                            None => lock(&watched)
                                .clipboard_failed("QEMU didn't take the host's text".into()),
                        }
                    }
                }
            }
            // The Console is gone: so is everything else.
        };
        let pointer = async {
            let mut changes = console.mouse.receive_is_absolute_changed().await;
            if let Ok(absolute) = console.mouse.is_absolute().await {
                lock(&watched).absolute = Some(absolute);
                (notify)();
            }
            while let Some(change) = changes.next().await {
                if let Ok(absolute) = change.get().await {
                    lock(&watched).absolute = Some(absolute);
                    (notify)();
                }
            }
            std::future::pending::<()>().await;
        };
        futures::future::select_all([
            closed.boxed_local(),
            stop.map(|_| ()).boxed_local(),
            send.boxed_local(),
            pointer.boxed_local(),
        ])
        .await;
    });
    // QEMU takes one clipboard peer at a time: give the place back for the next console.
    if let Some(clipboard) = &clipboard {
        futures::executor::block_on(within(Duration::from_secs(1), clipboard.proxy.unregister()));
    }
    // Dropping the listener tells the handler (`disconnected`), which marks the screen
    // closed for the front end.
    held.1.unregister_listener();
    drop(held);
}

/// The ids of the display's consoles (`org.qemu.Display1.VM`'s `ConsoleIDs`), at most
/// [`MAX_CONSOLES`] of them.
async fn console_ids(connection: &zbus::Connection) -> zbus::Result<Vec<u32>> {
    let vm = zbus::Proxy::new(
        connection,
        "org.qemu",
        "/org/qemu/Display1/VM",
        "org.qemu.Display1.VM",
    )
    .await?;
    let mut ids: Vec<u32> = vm.get_property("ConsoleIDs").await?;
    ids.truncate(crate::MAX_CONSOLES);
    Ok(ids)
}

/// What the console's thread is given.
struct Thread {
    screen: Arc<Mutex<Screen>>,
    notify: Notify,
    /// For the clipboard handler, which passes QEMU's calls on to the thread.
    requests: channel::UnboundedSender<Request>,
    sharing: Arc<AtomicBool>,
    /// The console listened to.
    id: u32,
}

/// `future`'s result, or `None` when it takes longer than `limit`.
async fn within<T>(limit: Duration, future: impl std::future::Future<Output = T>) -> Option<T> {
    let timer = async_io::Timer::after(limit);
    match futures::future::select(std::pin::pin!(future), timer).await {
        futures::future::Either::Left((value, _)) => Some(value),
        futures::future::Either::Right(_) => None,
    }
}

/// Asks QEMU for the guest's clipboard text; QEMU is hostile, so the answer is checked.
async fn fetch(clipboard: &qemu_display::Clipboard) -> Result<String, String> {
    let answer = within(
        CLIPBOARD_TIMEOUT,
        clipboard
            .proxy
            .request(ClipboardSelection::Clipboard, &[TEXT]),
    )
    .await
    .ok_or_else(|| "the guest's clipboard didn't come in time".to_string())?
    .map_err(|e| format!("QEMU didn't give the guest's clipboard: {e}"))?;
    guest_text(&answer.0, answer.1)
}

/// The guest's clipboard as text: only the text type, at most [`MAX_CLIPBOARD`] bytes,
/// with NULs (which spice-vdagent may end text with) left out and anything not UTF-8
/// replaced.
pub(crate) fn guest_text(mime: &str, data: Vec<u8>) -> Result<String, String> {
    if mime != TEXT {
        return Err(format!("the guest's clipboard came as {mime:?}, not text"));
    }
    if data.len() > MAX_CLIPBOARD {
        return Err(format!(
            "the guest's clipboard holds {} bytes; at most {MAX_CLIPBOARD} are taken",
            data.len()
        ));
    }
    let text = match String::from_utf8(data) {
        Ok(text) => text,
        Err(bad) => String::from_utf8_lossy(bad.as_bytes()).into_owned(),
    };
    Ok(text.replace('\0', ""))
}

/// What QEMU calls on the clipboard. Calls are passed on to the console's thread, which
/// talks to QEMU in order; a paste is answered here, from the host's text last offered.
struct Clip {
    requests: channel::UnboundedSender<Request>,
    host_text: Arc<Mutex<Option<String>>>,
    sharing: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl ClipboardHandler for Clip {
    async fn register(&mut self) {
        let _ = self.requests.unbounded_send(Request::ClipboardReset);
    }

    async fn unregister(&mut self) {}

    async fn grab(&mut self, selection: ClipboardSelection, serial: u32, mimes: Vec<String>) {
        // Only the clipboard: the primary selection (what's highlighted) stays put.
        if selection == ClipboardSelection::Clipboard {
            let text = mimes.iter().any(|mime| mime == TEXT);
            let _ = self
                .requests
                .unbounded_send(Request::GuestCopied { serial, text });
        }
    }

    async fn release(&mut self, _selection: ClipboardSelection) {}

    async fn request(
        &mut self,
        selection: ClipboardSelection,
        mimes: Vec<String>,
    ) -> qemu_display::Result<(String, Vec<u8>)> {
        let text = lock_text(&self.host_text).clone();
        match text {
            Some(text)
                if selection == ClipboardSelection::Clipboard
                    && mimes.iter().any(|mime| mime == TEXT)
                    && self.sharing.load(Ordering::Relaxed) =>
            {
                Ok((TEXT.into(), text.into_bytes()))
            }
            _ => Err(qemu_display::Error::Failed(
                "the host's clipboard has no text for the guest".into(),
            )),
        }
    }
}

fn lock_text(text: &Mutex<Option<String>>) -> MutexGuard<'_, Option<String>> {
    text.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Passes the front end's room to QEMU; whether QEMU took it. A room outside the
/// screen sizes the console takes is never sent.
async fn resize(console: &qemu_display::Console, room: Room) -> bool {
    let sides = 1..=MAX_SIDE;
    if !sides.contains(&room.width) || !sides.contains(&room.height) {
        return true;
    }
    console
        .proxy
        .set_ui_info(room.width_mm, room.height_mm, 0, 0, room.width, room.height)
        .await
        .is_ok()
}

/// Sends one input event to QEMU's display.
async fn deliver(console: &qemu_display::Console, input: Input) -> Result<(), String> {
    use qemu_display::MouseButton;
    let result = match input {
        Input::Key { qnum, .. } if qnum == 0 || qnum > MAX_QNUM => {
            return Err(format!("key number {qnum:#x} is out of range"));
        }
        Input::Key { qnum, down: true } => console.keyboard.press(qnum).await,
        Input::Key { qnum, down: false } => console.keyboard.release(qnum).await,
        Input::Button { button, down } => {
            let button = match button {
                Button::Left => MouseButton::Left,
                Button::Middle => MouseButton::Middle,
                Button::Right => MouseButton::Right,
                Button::WheelUp => MouseButton::WheelUp,
                Button::WheelDown => MouseButton::WheelDown,
                Button::Side => MouseButton::Side,
                Button::Extra => MouseButton::Extra,
            };
            if down {
                console.mouse.press(button).await
            } else {
                console.mouse.release(button).await
            }
        }
        Input::Absolute { x, y } => console.mouse.set_abs_position(x, y).await,
        Input::Relative { dx, dy } => console.mouse.rel_motion(dx, dy).await,
    };
    result.map_err(|e| e.to_string())
}

/// What QEMU calls. Each message is checked before it touches the screen.
struct Listener {
    screen: Arc<Mutex<Screen>>,
    notify: Notify,
}

impl Listener {
    fn change(&self, apply: impl FnOnce(&mut Screen)) {
        apply(&mut lock(&self.screen));
        (self.notify)();
    }
}

#[async_trait::async_trait]
impl ConsoleListenerHandler for Listener {
    async fn scanout(&mut self, scanout: Scanout) {
        let frame = Frame::scanout(
            scanout.width,
            scanout.height,
            Pixels {
                stride: scanout.stride,
                format: scanout.format,
                data: &scanout.data,
            },
        );
        self.change(|screen| match frame {
            Ok(frame) => screen.replace(frame),
            Err(why) => screen.refuse(&why),
        });
    }

    async fn update(&mut self, update: Update) {
        self.change(|screen| {
            let changed = screen.frame.update(
                update.x,
                update.y,
                update.w,
                update.h,
                Pixels {
                    stride: update.stride,
                    format: update.format,
                    data: &update.data,
                },
            );
            match changed {
                Ok(Some(rect)) => screen.mark(rect),
                Ok(None) => {}
                Err(why) => screen.refuse(&format!(
                    "{why}: {} × {} at {}, {} on a {} × {} surface",
                    update.w, update.h, update.x, update.y, screen.frame.width, screen.frame.height
                )),
            }
        });
    }

    async fn scanout_dmabuf(&mut self, scanout: ScanoutDMABUF) {
        // Never asked for (QEMU runs without GL); dropping it closes its files.
        drop(scanout);
        self.change(|screen| screen.refuse(&"a GPU buffer, which the console doesn't take"));
    }

    async fn update_dmabuf(&mut self, _update: UpdateDMABUF) {}

    async fn disable(&mut self) {
        self.change(|screen| screen.enabled = false);
    }

    async fn mouse_set(&mut self, set: MouseSet) {
        self.change(|screen| {
            screen.pointer = Some(Pointer {
                x: set.x,
                y: set.y,
                visible: set.on != 0,
            });
        });
    }

    async fn cursor_define(&mut self, cursor: QemuCursor) {
        let shape = Cursor::new(
            cursor.width,
            cursor.height,
            cursor.hot_x,
            cursor.hot_y,
            &cursor.data,
        );
        self.change(|screen| match shape {
            Ok(shape) => {
                screen.cursor = Some(shape);
                screen.cursor_serial = screen.cursor_serial.wrapping_add(1);
            }
            Err(why) => screen.refuse(&why),
        });
    }

    fn disconnected(&mut self) {
        self.change(|screen| {
            screen.closed = Some("the VM's display closed".into());
        });
    }

    /// No optional interfaces: QEMU then sends plain 2D frames only.
    fn interfaces(&self) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bounded_text_comes_from_the_guest() {
        assert_eq!(guest_text(TEXT, b"hello\0".to_vec()), Ok("hello".into()));
        assert_eq!(
            guest_text(TEXT, vec![b'a', 0xff, b'b']),
            Ok("a\u{fffd}b".into())
        );
        assert!(guest_text("image/png", b"png".to_vec()).is_err());
        assert!(guest_text(TEXT, vec![b'x'; MAX_CLIPBOARD + 1]).is_err());
        assert_eq!(
            guest_text(TEXT, vec![b'x'; MAX_CLIPBOARD]).map(|t| t.len()),
            Ok(MAX_CLIPBOARD)
        );
    }
}
