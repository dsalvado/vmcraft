//! Where the interface's commands run.
//!
//! The interface never runs the engine itself: it sends every action through a [`Backend`].
//! The desktop app's backend is the host agent (or an engine in its own process when no
//! agent runs); the web build's will be the host agent's REST API. This module knows
//! nothing of the engine, so it builds for the web.

use serde_json::{Map, Value};

/// Runs the engine's commands for the interface.
pub trait Backend {
    /// Every command the backend offers, in the form of the engine registry's `describe`.
    fn describe(&mut self) -> Result<Value, String>;

    /// Runs command `id` with `arguments`, returning its result or a message for the user.
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String>;

    /// Where the commands run, for the status bar: "Host agent", "This app".
    fn place(&self) -> String;

    /// A new connection to the running VM's display (QEMU's D-Bus display), for its
    /// console. Backends without consoles keep the default, which says so.
    #[cfg(target_os = "linux")]
    fn open_display(&mut self, _bundle: &str) -> Result<std::os::unix::net::UnixStream, String> {
        Err("This backend can't show consoles.".into())
    }

    /// A connection to the running VM's VNC server, for its console when QEMU has no
    /// D-Bus display.
    #[cfg(target_os = "linux")]
    fn open_vnc(&mut self, _bundle: &str) -> Result<std::os::unix::net::UnixStream, String> {
        Err("This backend can't show consoles.".into())
    }

    /// A connection to the running VM's serial port, for its serial console.
    #[cfg(target_os = "linux")]
    fn open_serial(&mut self, _bundle: &str) -> Result<std::os::unix::net::UnixStream, String> {
        Err("This backend can't show serial consoles.".into())
    }
}

/// A backend with no commands, for the interface's tests and a host it can't reach.
#[derive(Debug, Default)]
pub struct Offline;

impl Backend for Offline {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(Value::Array(Vec::new()))
    }

    fn run(&mut self, _id: &str, _arguments: &Map<String, Value>) -> Result<Value, String> {
        Err("No backend is connected.".into())
    }

    fn place(&self) -> String {
        "Not connected".into()
    }
}

/// Reads the host's clipboard: the desktop app's system clipboard. egui's own can only
/// be written, and the window's writes still go through craft's `ClipboardHandle`.
pub trait HostClipboard {
    /// The clipboard's text, if it holds any.
    fn read_text(&mut self) -> Option<String>;
}

/// Asks the user for a folder, without blocking the window: the desktop app's native
/// dialog. The web build has none, and Open VM Bundle is disabled there.
pub trait FolderPicker {
    /// Asks for a folder; the answer comes from [`poll`](Self::poll) on a later frame.
    fn ask(&mut self, title: &str);

    /// Shows a dialog asked for, and returns the answers that came in: `Ok(Some(path))`
    /// for a folder, `Ok(None)` when the user cancelled, `Err(why)` when no dialog could
    /// be shown. Called every frame.
    fn poll(&mut self) -> Vec<Result<Option<String>, String>>;
}
