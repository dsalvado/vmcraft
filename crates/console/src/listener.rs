//! The listener: a thread holding the D-Bus connections to QEMU's display, and the
//! handler QEMU calls with each frame, update and pointer change.

use std::os::unix::net::UnixStream;
use std::sync::mpsc;

use futures::StreamExt as _;
use futures::channel::oneshot;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use qemu_display::{
    ConsoleListenerHandler, Cursor as QemuCursor, MouseSet, Scanout, ScanoutDMABUF, Update,
    UpdateDMABUF,
};

use crate::frame::{Cursor, Frame, Pixels};
use crate::{ConsoleError, Pointer, Screen};

/// How long QEMU gets to answer while the console starts.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// Tells the front end something changed (such as `egui::Context::request_repaint`).
type Notify = Arc<dyn Fn() + Send + Sync>;

/// A connected console. Dropping it closes the connections and stops its thread.
pub struct Console {
    screen: Arc<Mutex<Screen>>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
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
        let thread = {
            let screen = Arc::clone(&screen);
            std::thread::Builder::new()
                .name("console".into())
                .spawn(move || run(stream, screen, notify, &started, stop_rx))
                .map_err(|e| ConsoleError::Thread(e.to_string()))?
        };
        let mut console = Console {
            screen,
            stop: Some(stop),
            thread: Some(thread),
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
) {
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
    // VM stopped) ends the display connection's messages.
    futures::executor::block_on(async {
        let mut messages = zbus::MessageStream::from(&held.0);
        let closed = async move { while messages.next().await.is_some() {} };
        futures::pin_mut!(closed);
        futures::future::select(closed, stop).await;
    });
    // Dropping the listener tells the handler (`disconnected`), which marks the screen
    // closed for the front end.
    held.1.unregister_listener();
    drop(held);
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
            Ok(shape) => screen.cursor = Some(shape),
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
