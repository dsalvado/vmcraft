//! The programs' own log (LOG.1).
//!
//! Each program (the desktop app, the host agent, the CLI) writes `<program>.log` in the
//! user's state folder (`$XDG_STATE_HOME/<app>/logs`, else `~/.local/state/<app>/logs`),
//! through craft's logger: each start moves the previous log to `<program>.1.log` and that
//! one to `.2`, so the log of a run that crashed survives the next start, and a log stops
//! growing at 16 MiB. A panic is written to the log and, with a backtrace, to
//! `crash-<day>.log` beside it.
//!
//! vmcraft's own crates log at debug level (for now, decided 15 Dec 2026), everything else
//! (egui, wgpu, winit, rustls) at warning level. `RUST_LOG` replaces that with
//! env_logger-style directives (`info`, `warn,engine=trace`).
//!
//! Each run's log starts with [`OPENED`] and the host's details and ends with [`CLOSED`];
//! a start that finds the previous log without its closing line says the previous run ended
//! unexpectedly (a crash, a kill, a power loss).
//!
//! Nothing here logs secrets, and callers must not either: log a command's argument names,
//! never their values.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use craft_platform::logs::{AppLogger, Filter, LogNames, crash};

pub mod host;
pub mod read;

/// The line format every vmcraft log uses (`<time> <LEVEL> [<thread>] <target>: <message>`)
/// and its UTC timestamp, so one reader reads the programs' logs and the VMs'.
pub use craft_platform::logs::{format_line, timestamp};

/// Every crate of vmcraft's, by the name its log records carry (`-` written `_`). The
/// programs' own records carry their binary's name, which [`PROGRAMS`] covers.
pub const CRATES: &[&str] = &[
    "agent",
    "bench",
    "bundle",
    "console",
    "desktop",
    "dhcp",
    "engine",
    "iso",
    "isolation",
    "logging",
    "net",
    "netd",
    "openpgp_verify",
    "ovf",
    "package",
    "qmp",
    "release_verify",
    "rfb",
    "secrets",
    "seed",
    "spec",
    "switch",
    "ui_egui",
    "unattend",
    "usb",
    "vm_core",
];

/// The published programs' records: their binaries all start with the product's folder name
/// (`vmcraft`, `vmcraft-agent`, `vmcraft-cli`), so one prefix directive covers them.
const PROGRAMS: &str = vm_core::branding::DIR_NAME;

/// How many earlier runs' logs each program keeps (`<program>.1.log` ...).
pub const EARLIER_RUNS: usize = craft_platform::logs::KEEP;

/// The log file of `program`'s run `run`: `<program>.log` for the latest,
/// `<program>.<run>.log` for earlier ones (as craft's logger names them).
pub fn file_name(program: &str, run: usize) -> String {
    if run == 0 {
        format!("{program}.log")
    } else {
        format!("{program}.{run}.log")
    }
}

/// The first line of each run's log, after which the host's details follow.
pub const OPENED: &str = "log opened";
/// The last line of a run that ended normally.
pub const CLOSED: &str = "log closed";

/// How much of the start and of the end of the previous log is read for its opening and
/// closing lines.
const PART: u64 = 16 * 1024;

/// The filter when `RUST_LOG` is unset: warnings from libraries, debug from vmcraft.
pub fn default_filter() -> String {
    let mut spec = String::from("warn");
    for name in CRATES {
        spec.push(',');
        spec.push_str(name);
        spec.push_str("=debug");
    }
    spec.push(',');
    spec.push_str(PROGRAMS);
    spec.push_str("*=debug");
    spec
}

/// The logs folder: `$XDG_STATE_HOME/<app>/logs`, else `~/.local/state/<app>/logs`.
pub fn folder() -> Option<PathBuf> {
    folder_from(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

/// [`folder`] from given values. Relative values are ignored, as the XDG rules say.
pub fn folder_from(state: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute =
        |value: Option<OsString>| value.map(PathBuf::from).filter(|path| path.is_absolute());
    let state = absolute(state).or_else(|| absolute(home).map(|home| home.join(".local/state")))?;
    Some(state.join(vm_core::branding::DIR_NAME).join("logs"))
}

/// The program writing the log.
#[derive(Clone, Copy, Debug)]
pub struct Program {
    /// Its binary's name, which names its log file (`env!("CARGO_BIN_NAME")`).
    pub name: &'static str,
    /// Its version, for the opening line and crash log.
    pub version: &'static str,
    /// Whether records also go to standard error: the agent's, so the journal has them.
    pub stderr: bool,
}

/// One run's log, open until this is dropped, which writes [`CLOSED`].
#[derive(Debug)]
pub struct Session {
    program: &'static str,
    started: Instant,
    file: Option<PathBuf>,
}

impl Session {
    /// The log file this run writes, when there is one.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let seconds = self.started.elapsed().as_secs();
        log::info!(
            target: "logging",
            "{CLOSED}: {} stopped after {}",
            self.program,
            running_time(seconds)
        );
    }
}

/// `1 h 02 min 03 s`, `4 min 05 s`, `6 s`.
pub fn running_time(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours} h {minutes:02} min {seconds:02} s")
    } else if minutes > 0 {
        format!("{minutes} min {seconds:02} s")
    } else {
        format!("{seconds} s")
    }
}

/// Start the program's log in `dir` (normally [`folder`]; `None` logs to standard error
/// only, when `program.stderr`), install the crash hook, and write the opening lines.
/// Never fails: a folder that can't be used leaves the program without a log file, said on
/// standard error.
pub fn start(program: Program, dir: Option<&Path>) -> Session {
    static LOGGER: OnceLock<AppLogger> = OnceLock::new();
    let spec = std::env::var("RUST_LOG")
        .ok()
        .filter(|spec| !spec.trim().is_empty())
        .unwrap_or_else(default_filter);
    let filter = Filter::parse(&spec);
    let max = filter.max();
    let logger =
        LOGGER.get_or_init(|| AppLogger::new(LogNames::new(program.name), filter, program.stderr));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(max);
    }
    let file = match dir {
        Some(dir) => match make_private(dir).and_then(|()| logger.attach_dir(dir)) {
            Ok(path) => Some(path),
            Err(problem) => {
                log::warn!(target: "logging", "no log file: {problem}");
                None
            }
        },
        None => {
            logger.stderr_only();
            None
        }
    };
    crash::install(program.name, program.version, dir.map(Path::to_path_buf));
    log::info!(
        target: "logging",
        "{OPENED}: {} {}, process {}",
        program.name,
        program.version,
        std::process::id()
    );
    log::info!(target: "logging", "host: {}", host::Facts::read().summary());
    if let (Some(dir), Some(file)) = (dir, &file) {
        log::debug!(target: "logging", "log file {}", file.display());
        note_previous_run(dir, file, program.name);
    }
    Session {
        program: program.name,
        started: Instant::now(),
        file,
    }
}

/// Make the logs folder, readable only by its owner: logs name VMs, folders and devices.
fn make_private(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    Ok(())
}

/// Warn when the previous run's log (now `<program>.1.log`) has its opening line but no
/// closing one. Only when this run rotated the logs (it writes `<program>.log`): a run
/// beside another instance writes `<program>-<pid>.log` and moves nothing.
fn note_previous_run(dir: &Path, file: &Path, program: &str) {
    if file != dir.join(format!("{program}.log")) {
        return;
    }
    let previous = dir.join(format!("{program}.1.log"));
    let (Some(head), Some(tail)) = (read_part(&previous, false), read_part(&previous, true)) else {
        return;
    };
    if ended_unexpectedly(&head, &tail) {
        log::warn!(
            target: "logging",
            "the previous run ended unexpectedly (a crash, a kill or a power loss): its log, {}, \
             has no closing line; any crash is in {}",
            previous.display(),
            dir.join("crash-*.log").display()
        );
    }
}

/// The first or last [`PART`] bytes of `path`, as text (invalid UTF-8 replaced).
fn read_part(path: &Path, end: bool) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    if end {
        let len = file.metadata().ok()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(PART))).ok()?;
    }
    let mut bytes = Vec::new();
    file.take(PART).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether a run's log, from its first and last bytes, was opened and never closed. Each start
/// writes a new file, so the opening line is near its start and the closing line at its end.
/// A log written with a filter that leaves out the opening line says nothing either way.
pub fn ended_unexpectedly(head: &str, tail: &str) -> bool {
    head.contains(&format!("logging: {OPENED}: "))
        && !tail.contains(&format!("logging: {CLOSED}: "))
}

#[cfg(test)]
mod tests;
