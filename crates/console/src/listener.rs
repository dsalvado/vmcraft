//! The listener: a thread holding the D-Bus connections to QEMU's display, and the
//! handler QEMU calls with each frame, update and pointer change.

use std::os::unix::net::UnixStream;
use std::sync::mpsc;

use futures::channel::{mpsc as channel, oneshot};
use futures::{FutureExt as _, StreamExt as _};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use qemu_display::{
    ConsoleListenerHandler, Cursor as QemuCursor, MouseSet, Scanout, ScanoutDMABUF, Update,
    UpdateDMABUF,
};

use crate::frame::MAX_SIDE;
use crate::frame::{Cursor, Frame, Pixels};
use crate::{Button, ConsoleError, Input, MAX_QNUM, Pointer, Room, Screen};

/// What the front end asks of QEMU, in order.
enum Request {
    Input(Input),
    Resize(Room),
}

/// How long QEMU gets to answer while the console starts.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// Tells the front end something changed (such as `egui::Context::request_repaint`).
type Notify = Arc<dyn Fn() + Send + Sync>;

/// A connected console. Dropping it closes the connections and stops its thread.
pub struct Console {
    screen: Arc<Mutex<Screen>>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    inputs: channel::UnboundedSender<Request>,
}

impl std::fmt::Debug for Console {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Console").finish_non_exhaustive()
    }
}

fn lock(screen: &Mutex<Screen>) -> MutexGuard<'_, Screen> {
    screen.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Console {
    /// Connects to the display on `stream` and listens to its first console; `changed`
    /// runs (on the console's thread) whenever the screen changes.
    pub fn connect(
        stream: UnixStream,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Console, ConsoleError> {
        let screen = Arc::new(Mutex::new(Screen::default()));
        let notify: Notify = Arc::new(changed);
        let (started, started_rx) = mpsc::channel();
        let (stop, stop_rx) = oneshot::channel::<()>();
        let (inputs, inputs_rx) = channel::unbounded();
        let thread = {
            let screen = Arc::clone(&screen);
            std::thread::Builder::new()
                .name("console".into())
                .spawn(move || run(stream, screen, notify, &started, stop_rx, inputs_rx))
                .map_err(|e| ConsoleError::Thread(e.to_string()))?
        };
        let mut console = Console {
            screen,
            stop: Some(stop),
            thread: Some(thread),
            inputs,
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

    /// Reads or updates the screen under its lock (keep it short: QEMU's messages wait).
    pub fn with_screen<R>(&self, read: impl FnOnce(&mut Screen) -> R) -> R {
        read(&mut lock(&self.screen))
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The console's thread: connects, registers the listener, then holds the connections
/// until told to stop (or the front end is gone), or until QEMU closes the display.
fn run(
    stream: UnixStream,
    screen: Arc<Mutex<Screen>>,
    notify: Notify,
    started: &mpsc::Sender<Result<(), String>>,
    stop: oneshot::Receiver<()>,
    mut inputs: channel::UnboundedReceiver<Request>,
) {
    let watched = Arc::clone(&screen);
    let handler = Listener {
        screen: Arc::clone(&screen),
        notify: Arc::clone(&notify),
    };
    let connected = futures::executor::block_on(async move {
        let connection = zbus::connection::Builder::async_io_unix_stream(stream)
            .p2p()
            .build()
            .await
            .map_err(|e| e.to_string())?;
        let console = qemu_display::Console::new(&connection, 0)
            .await
            .map_err(|e| e.to_string())?;
        console
            .register_listener(handler)
            .await
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((connection, console))
    });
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
    // Dropping the listener tells the handler (`disconnected`), which marks the screen
    // closed for the front end.
    held.1.unregister_listener();
    drop(held);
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
