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

    /// Whether running VMs go on after the window closes: they do in the host agent, not
    /// in an engine of the window's own process.
    fn vms_outlive_window(&self) -> bool {
        true
    }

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
///
/// Reading never blocks the window: the desktop's clipboard waits for whichever program
/// holds the copy to answer, which can take many seconds (or never come), and that
/// program may be this window itself.
pub trait HostClipboard {
    /// Starts reading the clipboard's text; the answer comes from
    /// [`take_text`](Self::take_text) on a later frame. Asking again while a read is
    /// under way changes nothing.
    fn ask_text(&mut self);

    /// The answer to [`ask_text`](Self::ask_text) once it came: `Some(Some(text))`, or
    /// `Some(None)` when the clipboard holds no text; `None` while still waiting (or
    /// when nothing was asked).
    fn take_text(&mut self) -> Option<Option<String>>;
}

/// What a path is picked for, so its answer goes back to what asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PickFor {
    /// Open VM Bundle: a bundle folder.
    OpenBundle,
    /// The New VM wizard's installer ISO or disk image.
    WizardImage,
    /// The New VM wizard's folder for the bundle.
    WizardFolder,
    /// VM Settings' new shared folder.
    ShareFolder,
    /// VM Settings' disc image for a CD/DVD drive.
    CdromImage,
    /// VM Settings' Add Hardware: a disk image to copy.
    DiskImage,
    /// The console's device bar: a disc image for a CD/DVD drive.
    BarImage,
    /// Move to Another Host: the folder the package goes to.
    MoveFolder,
    /// Export to OVA: the folder the OVA goes to.
    ExportFolder,
    /// Move In: the package another host wrote.
    Package,
    /// Move In: the folder the VM goes in.
    MoveInFolder,
    /// Import OVA or OVF: the file.
    ImportOvfSource,
    /// Import OVA or OVF: the folder the VM goes in.
    ImportOvfFolder,
    /// Import VM Folder: the bundle folder to copy.
    ImportSource,
    /// Import VM Folder: the folder the copy goes in.
    ImportDestination,
    /// Capture Screen: the PNG file the picture goes to.
    Screenshot,
    /// Scan for Virtual Machines: the folder to look in.
    ScanFolder,
    /// Preferences: the folder downloaded OS images are kept in.
    ImageFolder,
    /// Preferences: the backup folder for OS images.
    BackupFolder,
    /// Preferences: the virtio-win ISO.
    VirtioWinIso,
}

/// What kind of path a dialog picks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// A folder.
    Folder,
    /// A file, shown filtered to `extensions` (without dots) under `filter`'s name;
    /// the dialog also offers every file.
    File {
        filter: &'static str,
        extensions: &'static [&'static str],
    },
    /// Where to save a new file: `name` suggested, shown filtered to `extensions`.
    Save {
        filter: &'static str,
        extensions: &'static [&'static str],
        name: String,
    },
}

/// Asks the user for a folder or a file, without blocking the window: the desktop
/// app's native dialog (the XDG portal on Linux). The web build has none: there Open
/// VM Bundle is disabled and paths are typed.
pub trait PathPicker {
    /// Asks for `pick` for `purpose`; the answer comes from [`poll`](Self::poll) on a
    /// later frame.
    fn ask(&mut self, purpose: PickFor, title: &str, pick: Pick);

    /// Shows a dialog asked for, and returns the answers that came in with what each
    /// was for: `Ok(Some(path))` for a path, `Ok(None)` when the user cancelled,
    /// `Err(why)` when no dialog could be shown. Called every frame.
    fn poll(&mut self) -> Vec<(PickFor, Result<Option<String>, String>)>;
}
