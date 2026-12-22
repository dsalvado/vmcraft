//! The desktop app's backend: the host agent when one runs, so VMs outlive the window;
//! otherwise an engine in this process, whose VMs shut down when the app quits.

use ui_egui::Backend;

#[cfg(unix)]
pub fn connect() -> Box<dyn Backend> {
    unix::connect()
}

#[cfg(not(unix))]
pub fn connect() -> Box<dyn Backend> {
    Box::new(ui_egui::backend::Offline)
}

#[cfg(unix)]
mod unix {
    use std::path::PathBuf;
    use std::time::Duration;

    use engine::Engine;
    use engine::commands::Registry;
    use engine::host::{self, Host};
    use serde_json::{Map, Value};
    use ui_egui::Backend;

    /// How long VMs started in this process get to shut down when the app quits.
    const GRACE: Duration = Duration::from_secs(30);

    pub fn connect() -> Box<dyn Backend> {
        let socket = agent::socket_path(&host::default_runtime_root());
        match agent::Client::connect(&socket) {
            Ok(_) => {
                log::info!("commands run in the host agent ({})", socket.display());
                Box::new(Agent { socket })
            }
            Err(e) => {
                log::info!(
                    "no host agent at {} ({e}): commands run in this process",
                    socket.display()
                );
                Box::new(Local {
                    engine: Engine::new(Host::detect()),
                    registry: Registry::default(),
                })
            }
        }
    }

    /// The host agent, reached afresh for each call so a restarted agent is picked up.
    struct Agent {
        socket: PathBuf,
    }

    impl Agent {
        fn client(&self) -> Result<agent::Client, String> {
            agent::Client::connect(&self.socket).map_err(|e| e.to_string())
        }
    }

    impl Backend for Agent {
        fn describe(&mut self) -> Result<Value, String> {
            self.client()?.describe().map_err(|e| e.to_string())
        }

        fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
            let result = self
                .client()
                .and_then(|mut client| client.run(id, arguments).map_err(|e| e.to_string()));
            if let Err(problem) = &result {
                // The agent's own log has the details; this says what the window asked.
                log::debug!("{id} in the host agent: {problem}");
            }
            result
        }

        fn place(&self) -> String {
            "the host agent".into()
        }

        #[cfg(target_os = "linux")]
        fn open_display(&mut self, bundle: &str) -> Result<std::os::unix::net::UnixStream, String> {
            self.client()?
                .open_display(std::path::Path::new(bundle))
                .map_err(|e| e.to_string())
        }

        #[cfg(target_os = "linux")]
        fn open_vnc(&mut self, bundle: &str) -> Result<std::os::unix::net::UnixStream, String> {
            self.client()?
                .open_vnc(std::path::Path::new(bundle))
                .map_err(|e| e.to_string())
        }

        #[cfg(target_os = "linux")]
        fn open_serial(&mut self, bundle: &str) -> Result<std::os::unix::net::UnixStream, String> {
            self.client()?
                .open_serial(std::path::Path::new(bundle))
                .map_err(|e| e.to_string())
        }
    }

    /// An engine in this process.
    struct Local {
        engine: Engine,
        registry: Registry,
    }

    impl Backend for Local {
        fn describe(&mut self) -> Result<Value, String> {
            Ok(self.registry.describe())
        }

        fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
            self.registry
                .run(&mut self.engine, id, arguments)
                .map_err(|e| e.to_string())
        }

        fn place(&self) -> String {
            "this app (VMs stop when it quits; start vmcraft-agent to keep them running)".into()
        }

        fn vms_outlive_window(&self) -> bool {
            false
        }

        #[cfg(target_os = "linux")]
        fn open_display(&mut self, bundle: &str) -> Result<std::os::unix::net::UnixStream, String> {
            self.engine
                .open_display(std::path::Path::new(bundle))
                .map_err(|e| e.to_string())
        }

        #[cfg(target_os = "linux")]
        fn open_vnc(&mut self, bundle: &str) -> Result<std::os::unix::net::UnixStream, String> {
            self.engine
                .open_vnc(std::path::Path::new(bundle))
                .map_err(|e| e.to_string())
        }

        #[cfg(target_os = "linux")]
        fn open_serial(&mut self, bundle: &str) -> Result<std::os::unix::net::UnixStream, String> {
            self.engine
                .open_serial(std::path::Path::new(bundle))
                .map_err(|e| e.to_string())
        }
    }

    impl Drop for Local {
        fn drop(&mut self) {
            self.engine.shut_down_all(GRACE);
        }
    }
}

/// The native file and folder dialogs (the XDG portal on Linux), through craft's
/// non-blocking queue.
pub struct NativePicker {
    dialogs: craft::dialogs::Dialogs<ui_egui::backend::PickFor>,
}

impl NativePicker {
    /// A picker that wakes `ctx` when an answer comes in.
    pub fn new(ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        let wake = craft::dialogs::Wake::new(move || ctx.request_repaint());
        Self {
            dialogs: craft::dialogs::Dialogs::new(wake),
        }
    }
}

impl ui_egui::backend::PathPicker for NativePicker {
    fn ask(
        &mut self,
        purpose: ui_egui::backend::PickFor,
        title: &str,
        pick: ui_egui::backend::Pick,
    ) {
        use craft::dialogs::FileDialog;
        let dialog = match pick {
            ui_egui::backend::Pick::Folder => FileDialog::folder(),
            ui_egui::backend::Pick::File { filter, extensions } => {
                FileDialog::open().filter(filter, extensions)
            }
            ui_egui::backend::Pick::Save {
                filter,
                extensions,
                name,
            } => FileDialog::save()
                .filter(filter, extensions)
                .file_name(name),
        };
        self.dialogs.ask(dialog.title(title), purpose);
    }

    fn poll(&mut self) -> Vec<(ui_egui::backend::PickFor, Result<Option<String>, String>)> {
        // No parent: Linux shows the portal's dialog on its own; macOS (v1.2) will want the window.
        self.dialogs.show_pending(None::<&eframe::Frame>);
        self.dialogs
            .take_answers()
            .into_iter()
            .map(|(purpose, answer)| {
                let answer = match answer {
                    craft::dialogs::Answer::Paths(paths) => match paths.first() {
                        None => Ok(None),
                        Some(path) => {
                            path.to_str()
                                .map(|path| Some(path.to_owned()))
                                .ok_or_else(|| {
                                    format!(
                                        "{} is not valid UTF-8, which vmcraft needs for paths",
                                        path.display()
                                    )
                                })
                        }
                    },
                    craft::dialogs::Answer::Unavailable(why) => Err(why),
                    _ => Ok(None),
                };
                (purpose, answer)
            })
            .collect()
    }
}

/// The system clipboard, read when a VM's console takes the keyboard, so the guest can
/// paste what was copied here.
///
/// Read on a thread of its own: the desktop's clipboard waits for the program that holds
/// the copy to answer, which took 24 seconds when that program was stuck (and on GNOME
/// Wayland this window may be that program, its UI thread the one waiting). The window
/// never waits; a read that never ends only means nothing is offered.
#[derive(Default)]
pub struct SystemClipboard {
    reader: Option<Reader>,
    /// A read is under way.
    asked: bool,
}

struct Reader {
    ask: std::sync::mpsc::Sender<()>,
    answers: std::sync::mpsc::Receiver<Option<String>>,
}

impl Reader {
    /// The reading thread, which opens the clipboard on first use.
    fn start() -> Option<Self> {
        use craft::platform::clipboard::{Clipboard, SystemClipboard};

        let (ask, asked) = std::sync::mpsc::channel::<()>();
        let (answer, answers) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("host-clipboard".into())
            .spawn(move || {
                let mut clipboard = None;
                while asked.recv().is_ok() {
                    let text = clipboard
                        .get_or_insert_with(|| Clipboard::new(SystemClipboard::new()))
                        .read_text()
                        .ok()
                        .flatten();
                    if answer.send(text).is_err() {
                        return;
                    }
                }
            })
            .ok()?;
        Some(Self { ask, answers })
    }
}

impl ui_egui::backend::HostClipboard for SystemClipboard {
    fn ask_text(&mut self) {
        if self.asked {
            return;
        }
        if self.reader.is_none() {
            self.reader = Reader::start();
        }
        self.asked = self
            .reader
            .as_ref()
            .is_some_and(|reader| reader.ask.send(()).is_ok());
        if !self.asked {
            // The thread is gone; a later ask starts another.
            self.reader = None;
        }
    }

    fn take_text(&mut self) -> Option<Option<String>> {
        if !self.asked {
            return None;
        }
        let reader = self.reader.as_ref()?;
        match reader.answers.try_recv() {
            Ok(text) => {
                self.asked = false;
                Some(text)
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.asked = false;
                self.reader = None;
                Some(None)
            }
        }
    }
}

/// New Window: starts this program again, which opens a window of its own on the same
/// library. A thread waits for it, so it leaves nothing behind when it closes.
pub fn open_window() -> Result<(), String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = std::process::Command::new(&program)
        .stdin(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    std::thread::Builder::new()
        .name("new-window".into())
        .spawn(move || {
            let _ = child.wait();
        })
        .map_err(|e| e.to_string())?;
    log::info!("Opened a new window");
    Ok(())
}
