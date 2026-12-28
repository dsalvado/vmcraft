//! A VM's own log (LOG.2): `Logs/vm.log` in the VM's folder, one file per run, for
//! analysing a problem afterwards.
//!
//! Each start moves the earlier runs up (`vm.log` to `vm.1.log`, ... `vm.3.log`, the
//! oldest dropped) and writes a new `vm.log`: when and how the VM started, vmcraft's
//! version, the host (OS, kernel, processor, memory, KVM), QEMU's program and version,
//! the machine and firmware, every device the VM has, and QEMU's command line with
//! secrets hidden. While it runs, QEMU's events (with QEMU's own times) and the commands
//! run on it follow; when it stops, QEMU's and its helpers' error output, how QEMU ended,
//! and the running time.
//!
//! Lines have the programs' log format (`logging::format_line`), the source in the
//! target's place (`vmcraft`, `qemu`, `swtpm`, `virtiofsd`, `event`, `command`), so one
//! reader reads every log. Logs are not bundle content: verify, clone and move leave
//! them behind. They never hold secrets.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::Level;

/// The current run's log, in the VM's `Logs` folder.
pub const FILE: &str = "vm.log";
/// Earlier runs kept beside it (`vm.1.log` ... `vm.3.log`).
pub const KEEP: usize = 3;
/// A run's log stops growing here, with one line saying so: a guest that floods events
/// can't fill the disk.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// How much of the end of each helper's error output is copied in when the VM stops.
pub const HELPER_TAIL: u64 = 64 * 1024;
/// Longest part of one line taken from outside (an event's data, a line of QEMU's
/// output); the rest is cut.
const MAX_PART: usize = 4096;

/// Where a line came from, written in the target's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// vmcraft itself: the header, the end, what it did.
    Vmcraft,
    /// A QMP event from QEMU.
    Event,
    /// A command run on the VM.
    Command,
    /// A helper program's error output: QEMU, swtpm or virtiofsd.
    Program(&'static str),
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Source::Vmcraft => "vmcraft",
            Source::Event => "event",
            Source::Command => "command",
            Source::Program(name) => name,
        }
    }
}

/// One run's log. Writing never fails the VM: a log that can't be written is said once
/// in the program's own log and then left alone.
#[derive(Debug)]
pub struct VmLog {
    file: Option<File>,
    path: Option<PathBuf>,
    written: u64,
    full: bool,
    started: Instant,
}

impl VmLog {
    /// A log that writes nothing.
    pub fn none() -> Self {
        Self {
            file: None,
            path: None,
            written: 0,
            full: false,
            started: Instant::now(),
        }
    }

    /// Starts a new run's log in the VM folder `root`'s `Logs` folder.
    pub fn open(root: &Path) -> Self {
        let dir = root.join(bundle::LOGS_DIR);
        match rotate(&dir) {
            Ok((file, path)) => Self {
                file: Some(file),
                path: Some(path),
                ..Self::none()
            },
            Err(e) => {
                log::warn!("no log for the VM in {}: {e}", dir.display());
                Self::none()
            }
        }
    }

    /// The log's file, when it has one.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// How long since the log was opened: the VM's running time.
    pub fn running_time(&self) -> Duration {
        self.started.elapsed()
    }

    /// Writes `message` now, each of its lines a line of the log.
    pub fn write(&mut self, level: Level, source: Source, message: &str) {
        self.write_at(SystemTime::now(), level, source, message);
    }

    /// Writes `message` with the time `at` (an event's own time).
    pub fn write_at(&mut self, at: SystemTime, level: Level, source: Source, message: &str) {
        if self.full || self.file.is_none() {
            return;
        }
        let time = logging::timestamp(at);
        let mut text = String::new();
        let mut lines = message.lines().peekable();
        if lines.peek().is_none() {
            text.push_str(&logging::format_line(&time, level, "vm", source.name(), ""));
        }
        for line in lines {
            let line = clean(line);
            text.push_str(&logging::format_line(
                &time,
                level,
                "vm",
                source.name(),
                &line,
            ));
        }
        let len = text.len() as u64;
        if self.written.saturating_add(len) > MAX_BYTES {
            self.full = true;
            text = logging::format_line(
                &logging::timestamp(SystemTime::now()),
                Level::Warn,
                "vm",
                Source::Vmcraft.name(),
                "the log is full: nothing more is written for this run",
            );
        }
        let Some(file) = &mut self.file else {
            return;
        };
        match file.write_all(text.as_bytes()) {
            Ok(()) => self.written = self.written.saturating_add(len),
            Err(e) => {
                log::warn!("the VM's log stopped: {e}");
                self.file = None;
            }
        }
    }
}

/// A line from outside, made safe to write: control characters (an escape sequence in
/// a guest's output) shown as `?`, and cut at [`MAX_PART`] characters.
fn clean(line: &str) -> String {
    let mut out: String = line
        .chars()
        .take(MAX_PART)
        .map(|c| if c.is_control() && c != '\t' { '?' } else { c })
        .collect();
    if line.chars().nth(MAX_PART).is_some() {
        out.push('…');
    }
    out
}

/// The log of run `run`: `vm.log` for the latest, `vm.<run>.log` for earlier ones.
pub fn file_name(run: usize) -> String {
    if run == 0 {
        FILE.to_owned()
    } else {
        format!("vm.{run}.log")
    }
}

/// Makes `dir` (private to the user), moves the earlier runs up and opens a new
/// [`FILE`], also private.
pub fn rotate(dir: &Path) -> std::io::Result<(File, PathBuf)> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let numbered = |n: usize| dir.join(file_name(n));
    for n in (0..KEEP).rev() {
        match std::fs::rename(numbered(n), numbered(n + 1)) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    let path = numbered(0);
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(&path)?;
    Ok((file, path))
}

/// The log's lines for one QMP event: its level and text (`SHUTDOWN {"guest": true, ...}`).
/// A guest's panic and disk errors are errors; changes of the VM's state are
/// information; the guest's clock changes are debug.
pub fn event(name: &str, data: &serde_json::Value) -> (Level, String) {
    let level = match name {
        "GUEST_PANICKED" | "GUEST_CRASHLOADED" | "BLOCK_IO_ERROR" | "MEMORY_FAILURE"
        | "BLOCK_JOB_ERROR" => Level::Error,
        "RTC_CHANGE" | "NIC_RX_FILTER_CHANGED" | "VSERPORT_CHANGE" => Level::Debug,
        _ => Level::Info,
    };
    let name: String = name.chars().take(100).collect();
    let text = match data {
        serde_json::Value::Null => name,
        serde_json::Value::Object(map) if map.is_empty() => name,
        data => format!("{name} {data}"),
    };
    (level, text)
}

/// An event's time from QEMU's seconds and microseconds; now, when they make no sense.
pub fn event_time(seconds: i64, microseconds: i64) -> SystemTime {
    match (u64::try_from(seconds), u64::try_from(microseconds)) {
        (Ok(seconds), Ok(micros)) if micros < 1_000_000 => UNIX_EPOCH
            .checked_add(Duration::from_secs(seconds) + Duration::from_micros(micros))
            .unwrap_or_else(SystemTime::now),
        _ => SystemTime::now(),
    }
}

/// QEMU's command line as one line of text, each argument quoted when it needs to be,
/// with the values of options that could carry a secret written `[hidden]`.
pub fn command_line(program: &Path, args: &[std::ffi::OsString]) -> String {
    let mut words = vec![quote(&program.to_string_lossy())];
    words.extend(
        args.iter()
            .map(|arg| quote(&hide_secrets(&arg.to_string_lossy()))),
    );
    words.join(" ")
}

/// Quotes a word for a shell when it has spaces or quotes.
fn quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_=,./:@+%[]".contains(c))
    {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// An argument in QEMU's `key=value,key=value` form with the values of keys that could
/// carry a secret (`password`, `passwd`, `secret`, `token`, `key`, and a secret object's
/// `data`) hidden. QEMU's escaped commas (`,,`) are kept inside values.
pub fn hide_secrets(arg: &str) -> String {
    let parts = split_options(arg);
    let secret_object = parts.first().is_some_and(|first| first == "secret");
    parts
        .iter()
        .map(|part| match part.split_once('=') {
            Some((key, _)) if is_secret_key(key, secret_object) => format!("{key}=[hidden]"),
            _ => part.clone(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn is_secret_key(key: &str, secret_object: bool) -> bool {
    let key = key.to_ascii_lowercase();
    ["password", "passwd", "secret", "token"]
        .iter()
        .any(|word| key.contains(word))
        || key == "key"
        || key.ends_with("-key")
        || (secret_object && key == "data")
}

/// `a=1,b=x,,y` into `a=1` and `b=x,,y`: QEMU writes a literal comma as two.
fn split_options(arg: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut chars = arg.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ',' {
            if chars.peek() == Some(&',') {
                chars.next();
                part.push_str(",,");
            } else {
                parts.push(std::mem::take(&mut part));
            }
        } else {
            part.push(c);
        }
    }
    parts.push(part);
    parts
}

/// How QEMU ended, from its exit status: its level and words. `asked` says whether
/// vmcraft ended it (Power Off, or vmcraft closing): a signal nobody in vmcraft sent
/// (the kernel's out-of-memory killer, `kill` from a shell, a crash) is an error.
pub fn ending(status: Option<std::process::ExitStatus>, asked: bool) -> (Level, String) {
    let Some(status) = status else {
        return (Level::Warn, "QEMU's end is unknown".into());
    };
    if let Some(code) = status.code() {
        return if code == 0 {
            (Level::Info, "QEMU exited normally (status 0)".into())
        } else {
            (
                Level::Error,
                format!("QEMU exited with status {code}: it failed"),
            )
        };
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            let name = match signal {
                6 => " (SIGABRT: QEMU aborted, a crash)",
                9 => " (SIGKILL: powered off, or killed)",
                11 => " (SIGSEGV: QEMU crashed)",
                15 => " (SIGTERM: asked to stop)",
                _ => "",
            };
            let level = if matches!(signal, 6 | 11) || !asked {
                Level::Error
            } else {
                Level::Warn
            };
            let core = if status.core_dumped() {
                ", core dumped"
            } else {
                ""
            };
            let unasked = if asked {
                ""
            } else {
                ": vmcraft didn't stop it, so something outside ended it"
            };
            return (
                level,
                format!("QEMU was ended by signal {signal}{name}{core}{unasked}"),
            );
        }
    }
    (Level::Warn, format!("QEMU ended: {status}"))
}

/// The level of a line of a helper's error output, by its words: QEMU writes
/// `qemu-system-x86_64: warning: ...` and errors without a prefix.
pub fn output_level(line: &str) -> Level {
    let lower = line.to_ascii_lowercase();
    if lower.contains("warning") {
        Level::Warn
    } else if lower.contains("error")
        || lower.contains("failed")
        || lower.contains("could not")
        || lower.contains("cannot")
        || lower.contains("can't")
    {
        Level::Error
    } else {
        Level::Info
    }
}

/// The end of the file at `path` (its last [`HELPER_TAIL`] bytes, from a whole line),
/// as text; `None` when it is missing or empty.
pub fn tail(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let start = len.saturating_sub(HELPER_TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(HELPER_TAIL).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // A cut first line is dropped, and said.
    Some(if start > 0 {
        let rest = text.split_once('\n').map_or("", |(_, rest)| rest);
        format!("(earlier output left out)\n{rest}")
    } else {
        text
    })
}

/// `40.0 GiB`, `512 MiB`, `3 KiB`.
pub fn size(bytes: u64) -> String {
    const UNITS: [(&str, u32); 3] = [("GiB", 30), ("MiB", 20), ("KiB", 10)];
    for (unit, shift) in UNITS {
        if bytes >= 1u64 << shift {
            // Display only: one decimal hides the precision an f64 loses.
            #[allow(clippy::cast_precision_loss)]
            let value = bytes as f64 / f64::from(1u32 << shift);
            return format!("{value:.1} {unit}");
        }
    }
    format!("{bytes} bytes")
}

/// What a start knew, for its log's header.
pub struct Start<'a> {
    pub bundle: &'a bundle::Bundle,
    pub host: &'a crate::host::Host,
    pub qemu: &'a Path,
    pub args: &'a [std::ffi::OsString],
    /// Started from saved state (a suspend's or a snapshot's memory), not booted.
    pub incoming: bool,
    pub firmware: Option<&'a crate::firmware::Firmware>,
    /// Each disk reported to the guest as an SSD, in the spec's order.
    pub disk_ssd: &'a [bool],
    pub accel: crate::cmdline::Accel,
}

/// An enum's name as the spec writes it (`virtio-scsi`, `q35`).
fn spec_name(value: &impl serde::Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => name,
        Ok(other) => other.to_string(),
        Err(_) => "unknown".into(),
    }
}

/// Writes the run's opening lines: how it starts, vmcraft, the host, QEMU, the machine
/// and every device, then the command line.
pub fn header(log: &mut VmLog, start: &Start<'_>) {
    use spec::Firmware as SpecFirmware;
    let spec = start.bundle.spec();
    let mut info = |text: String| log.write(Level::Info, Source::Vmcraft, &text);
    let how = if start.incoming {
        "starting from its saved state"
    } else {
        "starting"
    };
    info(format!("VM {} ({}) {how}", spec.name, spec.id));
    info(format!("vmcraft {}", env!("CARGO_PKG_VERSION")));
    info(format!("host: {}", logging::host::Facts::read().summary()));
    let version = start.host.qemu_version.map_or_else(
        || "unknown".into(),
        |(major, minor)| format!("{major}.{minor}"),
    );
    let accel = match start.accel {
        crate::cmdline::Accel::Kvm => "KVM",
        crate::cmdline::Accel::Tcg => "TCG (software emulation: slow)",
    };
    info(format!(
        "QEMU: {}, version {version}, accelerator {accel}",
        start.qemu.display()
    ));
    let variant = spec
        .guest
        .variant
        .as_deref()
        .map(|v| format!(" ({v})"))
        .unwrap_or_default();
    info(format!(
        "machine: {} {}, {}, guest {}{variant}",
        spec_name(&spec.machine.kind),
        spec.machine.version,
        spec_name(&spec.arch),
        spec_name(&spec.guest.family),
    ));
    info(format!(
        "processors: {} ({}), memory: {}",
        spec.cpu.count,
        spec.cpu.model,
        size(spec.memory_mib.saturating_mul(1 << 20)),
    ));
    let firmware = match (&spec.firmware, start.firmware) {
        (SpecFirmware::Uefi { secure_boot }, chosen) => format!(
            "UEFI, secure boot {}{}",
            if *secure_boot { "on" } else { "off" },
            chosen
                .map(|f| format!(" ({}, {})", f.name, f.code.display()))
                .unwrap_or_default()
        ),
        (SpecFirmware::Bios {}, _) => "BIOS".into(),
    };
    info(format!(
        "firmware: {firmware}; TPM: {}",
        if spec.tpm { "on (swtpm)" } else { "off" }
    ));
    for (index, disk) in spec.disks.iter().enumerate() {
        let path = start.bundle.path_of(&disk.file);
        let (format, bytes) = match bundle::read_header(&path) {
            Ok(header) => ("qcow2", Some(header.size)),
            Err(bundle::Qcow2Error::NotQcow2) => {
                ("raw", std::fs::metadata(&path).ok().map(|m| m.len()))
            }
            Err(_) => ("unreadable", None),
        };
        let ssd = start.disk_ssd.get(index).copied().unwrap_or(false);
        let mut text = format!(
            "disk {}: {} ({format}, {}, {}, reported as {}, discard {}",
            disk.id,
            disk.file,
            bytes.map_or_else(|| "size unknown".into(), size),
            spec_name(&disk.bus),
            if ssd { "an SSD" } else { "a spinning disk" },
            if disk.discard { "on" } else { "off" },
        );
        if let Some(order) = disk.boot_order {
            text.push_str(&format!(", boot {order}"));
        }
        if let Some(base) = &disk.base {
            text.push_str(&format!(
                ", linked to template {} disk {}",
                base.template, base.disk
            ));
        }
        text.push(')');
        info(text);
    }
    for cdrom in &spec.cdroms {
        let mut text = format!(
            "CD/DVD {}: {}",
            cdrom.id,
            cdrom.image.as_deref().unwrap_or("empty")
        );
        if let Some(order) = cdrom.boot_order {
            text.push_str(&format!(" (boot {order})"));
        }
        info(text);
    }
    for nic in &spec.nics {
        let network = serde_json::to_string(&nic.network).unwrap_or_default();
        info(format!(
            "network adapter {}: {}, MAC {}, network {network}",
            nic.id,
            spec_name(&nic.model),
            nic.mac
        ));
    }
    info(format!(
        "isolation {}{}; displays {}{}{}; clipboard {}; microphone {}",
        spec.isolation.preset().as_str(),
        if spec.isolation.is_default() {
            String::new()
        } else {
            format!(" {}", spec_name(&spec.isolation))
        },
        spec.displays,
        if spec.virtio_gpu { " (virtio-gpu)" } else { "" },
        if spec.graphics_3d {
            ", 3D graphics"
        } else {
            ""
        },
        if spec.clipboard { "on" } else { "off" },
        if spec.microphone { "on" } else { "off" },
    ));
    for folder in &spec.shared_folders {
        info(format!(
            "shared folder {}: {}{}",
            folder.name,
            folder.host_path,
            if folder.read_only { " (read-only)" } else { "" }
        ));
    }
    for rule in &spec.usb {
        info(format!(
            "USB rule {}:{}{}{}{}",
            rule.vendor,
            rule.product,
            rule.serial
                .as_deref()
                .map(|s| format!(" serial {s}"))
                .unwrap_or_default(),
            rule.label
                .as_deref()
                .map(|l| format!(" ({l})"))
                .unwrap_or_default(),
            if rule.auto_connect {
                ", connected at start"
            } else {
                ""
            },
        ));
    }
    log.write(
        Level::Debug,
        Source::Vmcraft,
        &format!("command line: {}", command_line(start.qemu, start.args)),
    );
}

#[cfg(test)]
mod tests;
