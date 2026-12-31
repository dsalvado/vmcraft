//! One run: a throwaway VM made and started by the engine, as vmcraft makes VMs, in a
//! temporary library, with the guest script on a disc. It times the boot from the
//! serial port (the firmware, the boot loader, the kernel and services), logs in there,
//! waits for cloud-init, measures QEMU's CPU use while the guest is idle and how long a
//! key typed in the console takes to show, runs the script, and writes every number to
//! one JSON file.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use engine::Engine;
use engine::commands::Registry;
use engine::host::{Host, Secrets, version_text};
use serde_json::{Map, Value, json};

/// The guest script, as `guest.py` on the disc.
pub const GUEST_SCRIPT: &str = include_str!("guest.py");
/// The disc's volume label.
const LABEL: &str = "VMCBENCH";
const USER: &str = "bench";
/// How long the guest gets to show its login prompt, and the script to finish.
const BOOT_TIMEOUT: Duration = Duration::from_secs(300);
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(1200);
/// How long QEMU's CPU use is measured with the guest idle.
const IDLE: Duration = Duration::from_secs(30);
/// Linux's clock ticks per second in `/proc` (`USER_HZ`), fixed for user space.
const USER_HZ: f64 = 100.0;
/// What the boot loader prints on the serial port first (GRUB's menu, or its
/// "Welcome" line): the firmware is done.
const LOADER_MARKS: [&str; 3] = ["GNU GRUB", "Welcome to GRUB", "Booting `"];
/// The kernel's first line: the boot loader is done.
const KERNEL_MARK: &str = "Linux version";

/// What one run measures with.
#[derive(Debug, Clone)]
pub struct Options {
    /// A Linux cloud image with cloud-init and Python 3 (Debian's genericcloud).
    pub image: PathBuf,
    /// Where the results file goes.
    pub out: PathBuf,
    /// Also measure a host-only network (a second boot; needs vmcraft's network helper).
    pub host_only: bool,
    /// Also measure a shared NAT network, as new VMs get when Set Up This Computer made
    /// one (PERF.7; a further boot; needs vmcraft's network helper).
    pub shared_nat: bool,
    /// How many times to measure, each on a fresh VM: the results are the medians, and
    /// each measurement's lowest and highest are kept beside them.
    pub repeat: usize,
    /// Also write each boot's serial output, with the time each part came, beside the
    /// results (`serial-<time>-<repeat>.txt`), to see where the boot's time goes.
    pub trace: bool,
}

/// The median of each measurement over `runs`, and its lowest and highest.
pub fn summarize(runs: &[Map<String, Value>]) -> (Map<String, Value>, Map<String, Value>) {
    let mut names: Vec<&String> = runs.iter().flat_map(Map::keys).collect();
    names.sort();
    names.dedup();
    let mut medians = Map::new();
    let mut ranges = Map::new();
    for name in names {
        let mut values: Vec<f64> = runs
            .iter()
            .filter_map(|run| run.get(name).and_then(Value::as_f64))
            .collect();
        values.sort_by(f64::total_cmp);
        let (Some(low), Some(high)) = (values.first(), values.last()) else {
            continue;
        };
        let middle = values.len() / 2;
        let median = if values.len() % 2 == 1 {
            values.get(middle).copied().unwrap_or(*low)
        } else {
            let below = values
                .get(middle.saturating_sub(1))
                .copied()
                .unwrap_or(*low);
            let above = values.get(middle).copied().unwrap_or(*high);
            (below + above) / 2.0
        };
        medians.insert(name.clone(), json!(round1(median)));
        ranges.insert(name.clone(), json!([low, high]));
    }
    (medians, ranges)
}

/// Runs the checks and returns the results file written.
pub fn run(options: &Options) -> Result<PathBuf, String> {
    let image = fs::canonicalize(&options.image)
        .map_err(|e| format!("{}: {e}", options.image.display()))?;
    fs::create_dir_all(&options.out).map_err(|e| format!("{}: {e}", options.out.display()))?;
    let dir = tempfile::TempDir::new().map_err(|e| e.to_string())?;
    let host = lab_host(dir.path());
    let made_with = made_with(&host, &image);
    let mut lab = Lab::new(host);

    let disc = dir.path().join("bench.iso");
    let iso = seed::iso::image(LABEL, &[("GUEST.PY", GUEST_SCRIPT.as_bytes())])
        .map_err(|e| e.to_string())?;
    fs::write(&disc, iso).map_err(|e| e.to_string())?;
    let server = crate::serve::start("127.0.0.1:0".parse().map_err(|_| "address")?)
        .map_err(|e| e.to_string())?;

    // The extra networks to measure: (network, its results' name, the host's address).
    let mut networks = Vec::new();
    for (wanted, name, mode, label) in [
        (options.host_only, "bench", "host-only", "host_only"),
        (options.shared_nat, "bench-nat", "nat", "shared_nat"),
    ] {
        if !wanted {
            continue;
        }
        let network = lab.run("network.create", json!({"name": name, "mode": mode}))?;
        let address = network
            .get("host_address")
            .and_then(Value::as_str)
            .ok_or("the network has no host address")?
            .to_owned();
        networks.push((name, label, address));
    }

    // Each repeat on a VM of its own, made afresh, so every one starts alike.
    let mut runs = Vec::new();
    // The VM being measured, so a failed run still deletes it and then the networks.
    let mut current: Option<PathBuf> = None;
    let measured_all = (|| -> Result<(), String> {
        for repeat in 1..=options.repeat.max(1) {
            eprintln!("bench: run {repeat} of {}", options.repeat.max(1));
            let created = lab.run(
                "vm.create",
                json!({"folder": dir.path().join("vms"), "name": format!("Bench {repeat}"),
                   "disk-image": image, "disk-gib": 8, "memory-mib": 2048, "cpus": 4,
                   "cpu-model": "host", "cloud-init": true, "guest-user": USER}),
            )?;
            let vm = PathBuf::from(
                created
                    .get("bundle")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            );
            current = Some(vm.clone());
            // The disc goes in as a virtio disk, as vmcraft's cloud-init seed does: cloud
            // kernels (Debian's genericcloud) have no driver for the SATA CD/DVD drive.
            lab.run(
                "vm.disk-add",
                json!({"bundle": vm, "image": disc, "bus": "virtio-blk"}),
            )?;
            let mut results = Map::new();
            let trace = options
                .trace
                .then(|| options.out.join(format!("serial-{}-{repeat}.txt", now())));
            let booted = lab.boot(&vm, &mut results, trace.as_deref());
            let measured = booted.and_then(|mut serial| {
                lab.idle(&vm, &mut serial, &mut results)?;
                lab.typing(&vm, &mut serial, &mut results)?;
                let command = format!(
                    "sudo mount -o ro LABEL={LABEL} /mnt; python3 /mnt/guest.py all 10.0.2.2 {}",
                    server.port()
                );
                guest_numbers(&mut serial, &command, &mut results)
            });
            let cold_trace = options.trace.then(|| {
                options
                    .out
                    .join(format!("serial-{}-{repeat}-cold.txt", now()))
            });
            let measured =
                measured.and_then(|()| lab.cold_boot(&vm, &mut results, cold_trace.as_deref()));
            let _ = lab.run("vm.power-off", json!({"bundle": vm}));
            measured?;
            for (network, label, address) in &networks {
                lab.on_network(&vm, network, label, address, &mut results)?;
            }
            let _ = lab.run("vm.delete", json!({"bundle": vm}));
            current = None;
            runs.push(results);
        }
        Ok(())
    })();
    if let Some(vm) = current {
        let _ = lab.run("vm.power-off", json!({"bundle": vm}));
        let _ = lab.run("vm.delete", json!({"bundle": vm}));
    }
    // The networks made for the run go, with their bridges, so none stays on the host.
    for (network, _, _) in &networks {
        let _ = lab.run("network.delete", json!({"name": network}));
    }
    measured_all?;
    let (results, ranges) = summarize(&runs);
    // Raw errors met on the way with no plain message yet (the polish bar's "every
    // error has a mapped message"): counted by the engine in this process.
    let unmapped = lab.run("log.unmapped-errors", json!({}))?;

    let when = now();
    let mut report = made_with;
    report.insert("version".into(), json!(1));
    report.insert("when".into(), json!(when));
    report.insert("repeats".into(), json!(runs.len()));
    report.insert("results".into(), Value::Object(results));
    report.insert("ranges".into(), Value::Object(ranges));
    report.insert("unmapped_errors".into(), unmapped);
    let file = options.out.join(format!("run-{when}.json"));
    let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    fs::write(&file, text + "\n").map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

/// This computer's programs, with every file (library, networks, logs, secrets, VMs,
/// downloads) in the temporary folder `dir`: nothing of the user's is touched.
pub(crate) fn lab_host(dir: &Path) -> Host {
    let mut host = Host::detect();
    host.runtime_root = dir.join("run");
    host.library = dir.join("library.json");
    host.networks = dir.join("networks.json");
    host.settings = dir.join("settings.json");
    host.logs = dir.join("logs");
    host.secrets = Secrets::Folder(dir.join("secrets"));
    host.vm_folder = dir.join("vms");
    host.image_cache = dir.join("images");
    host.image_cache_default = dir.join("images");
    host.image_cache_chosen = false;
    host
}

/// Seconds since 1970, naming a run's files.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// What the run is made with, for the report.
pub(crate) fn made_with(host: &Host, image: &Path) -> Map<String, Value> {
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned());
    let mut made = Map::new();
    made.insert(
        "vmcraft".into(),
        json!(commit.unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())),
    );
    made.insert("qemu".into(), json!(host.qemu_version.map(version_text)));
    made.insert(
        "kernel".into(),
        json!(
            fs::read_to_string("/proc/sys/kernel/osrelease")
                .map(|s| s.trim().to_owned())
                .ok()
        ),
    );
    made.insert("cpu".into(), json!(logging::host::Facts::read().cpu));
    made.insert(
        "guest".into(),
        json!(image.file_name().map(|n| n.to_string_lossy().into_owned())),
    );
    made
}

pub(crate) struct Lab {
    registry: Registry,
    pub(crate) engine: Engine,
}

impl Lab {
    pub(crate) fn new(host: Host) -> Self {
        Lab {
            registry: Registry::default(),
            engine: Engine::new(host),
        }
    }

    pub(crate) fn run(&mut self, id: &str, arguments: Value) -> Result<Value, String> {
        let arguments = arguments.as_object().cloned().unwrap_or_default();
        self.registry
            .run(&mut self.engine, id, &arguments)
            .map_err(|e| format!("{id}: {e}"))
    }

    /// Starts the VM, measuring the start and the boot's parts, and logs in on its
    /// serial console.
    fn boot(
        &mut self,
        vm: &Path,
        results: &mut Map<String, Value>,
        trace: Option<&Path>,
    ) -> Result<UnixStream, String> {
        let password = self
            .run("vm.password", json!({"bundle": vm}))?
            .get("password")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let started = Instant::now();
        self.run("vm.power-on", json!({"bundle": vm}))?;
        results.insert("start_ms".into(), json!(millis(started.elapsed())));
        let mut serial = self.engine.open_serial(vm).map_err(|e| e.to_string())?;
        serial
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let mut boot = Boot::new(started, trace.is_some());
        let logged_in = login(&mut serial, &password, &mut boot);
        if let Some(file) = trace {
            fs::write(file, &boot.trace).map_err(|e| format!("{}: {e}", file.display()))?;
        }
        logged_in?;
        results.insert(
            "boot_to_login_s".into(),
            json!(round1(started.elapsed().as_secs_f64())),
        );
        for (name, at) in [("firmware_s", boot.loader), ("to_kernel_s", boot.kernel)] {
            if let Some(at) = at {
                results.insert(name.into(), json!(round1(at.as_secs_f64())));
            }
        }
        Ok(serial)
    }

    /// A cold boot of the set-up guest: shut down from inside, started again and timed
    /// to its login prompt, as the polish bar's cold boot to a desktop (the first boot
    /// also ran cloud-init's one-time setup).
    fn cold_boot(
        &mut self,
        vm: &Path,
        results: &mut Map<String, Value>,
        trace: Option<&Path>,
    ) -> Result<(), String> {
        self.run("vm.shut-down", json!({"bundle": vm}))?;
        let end = Instant::now() + Duration::from_secs(120);
        while self
            .run("vm.status", json!({"bundle": vm}))?
            .get("running")
            .and_then(Value::as_bool)
            == Some(true)
        {
            if Instant::now() > end {
                return Err("the guest didn't shut down".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let mut again = Map::new();
        self.boot(vm, &mut again, trace)?;
        for (from, to) in [
            ("boot_to_login_s", "cold_boot_to_login_s"),
            ("firmware_s", "cold_firmware_s"),
            ("to_kernel_s", "cold_to_kernel_s"),
        ] {
            if let Some(value) = again.remove(from) {
                results.insert(to.into(), value);
            }
        }
        Ok(())
    }

    /// How long a key typed in the console takes to show, on the D-Bus display (as the
    /// window shows it) and on the VNC server (the fallback), at the text console's
    /// login prompt, with the cursor's blinking off.
    fn typing(
        &mut self,
        vm: &Path,
        serial: &mut UnixStream,
        results: &mut Map<String, Value>,
    ) -> Result<(), String> {
        command(
            serial,
            "echo 0 | sudo tee /sys/class/graphics/fbcon/cursor_blink >/dev/null",
            Duration::from_secs(30),
        )?;
        if self.engine.host.dbus_display {
            let stream = self.engine.open_display(vm).map_err(|e| e.to_string())?;
            let (notify, changes) = crate::typing::notifier();
            let console = console::Console::connect(stream, notify)
                .map_err(|e| format!("the console: {e}"))?;
            let ms = crate::typing::key_to_frame(&console, &changes)?;
            results.insert("key_to_frame_ms".into(), json!(ms));
        }
        let stream = self.engine.open_vnc(vm).map_err(|e| e.to_string())?;
        let (notify, changes) = crate::typing::notifier();
        let console = console::Console::connect_vnc(stream, notify)
            .map_err(|e| format!("the VNC console: {e}"))?;
        let ms = crate::typing::key_to_frame(&console, &changes)?;
        results.insert("key_to_frame_vnc_ms".into(), json!(ms));
        Ok(())
    }

    /// QEMU's CPU use while the guest does nothing, once cloud-init is through.
    fn idle(
        &mut self,
        vm: &Path,
        serial: &mut UnixStream,
        results: &mut Map<String, Value>,
    ) -> Result<(), String> {
        command(
            serial,
            "cloud-init status --wait >/dev/null",
            Duration::from_secs(300),
        )?;
        std::thread::sleep(Duration::from_secs(5));
        let id = bundle::Bundle::open(vm)
            .map_err(|e| e.to_string())?
            .spec()
            .id;
        let pid = self.engine.qemu_pid(&id).ok_or("QEMU isn't running")?;
        let before = cpu_ticks(pid)?;
        std::thread::sleep(IDLE);
        let after = cpu_ticks(pid)?;
        let used = after.saturating_sub(before) as f64 / USER_HZ;
        results.insert(
            "idle_qemu_cpu_pct".into(),
            json!(round1(used / IDLE.as_secs_f64() * 100.0)),
        );
        Ok(())
    }

    /// A further boot with the adapter on `network` (host-only or shared NAT): its
    /// throughput to this computer, as `net_<label>_…`.
    fn on_network(
        &mut self,
        vm: &Path,
        network: &str,
        label: &str,
        address: &str,
        results: &mut Map<String, Value>,
    ) -> Result<(), String> {
        self.run("vm.network", json!({"bundle": vm, "network": network}))?;
        let mut ignored = Map::new();
        let booted = self.boot(vm, &mut ignored, None);
        // The bridge, and so its address, exists once the VM has started.
        let measured = booted.and_then(|mut serial| {
            let server = crate::serve::start(
                format!("{address}:0")
                    .parse()
                    .map_err(|_| "the network's host address")?,
            )
            .map_err(|e| e.to_string())?;
            let command = format!(
                "sudo mount -o ro LABEL={LABEL} /mnt; python3 /mnt/guest.py net {label} {address} {}",
                server.port()
            );
            guest_numbers(&mut serial, &command, results)
        });
        let _ = self.run("vm.power-off", json!({"bundle": vm}));
        measured
    }
}

pub(crate) fn millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

pub(crate) fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// User and system CPU time of process `pid` and all its threads, in clock ticks.
fn cpu_ticks(pid: u32) -> Result<u64, String> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).map_err(|e| e.to_string())?;
    // The name in parentheses may hold spaces: the fields after it are counted.
    let rest = text.rsplit_once(") ").map(|(_, rest)| rest).unwrap_or("");
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // utime and stime are fields 14 and 15 of the whole line, 12 and 13 here.
    let field = |at: usize| fields.get(at).and_then(|f| f.parse::<u64>().ok());
    match (field(11), field(12)) {
        (Some(user), Some(system)) => Ok(user.saturating_add(system)),
        _ => Err(format!("/proc/{pid}/stat can't be read")),
    }
}

/// When the boot's parts showed on the serial port, from the start.
struct Boot {
    started: Instant,
    /// The boot loader's first words, and the kernel's.
    loader: Option<Duration>,
    kernel: Option<Duration>,
    /// What the port printed, each piece after the time it came (`--trace`).
    tracing: bool,
    trace: String,
}

impl Boot {
    fn new(started: Instant, tracing: bool) -> Self {
        Boot {
            started,
            loader: None,
            kernel: None,
            tracing,
            trace: String::new(),
        }
    }

    /// Notes `piece`, just read, with all read so far in `seen`.
    fn heard(&mut self, piece: &[u8], seen: &[u8]) {
        let at = self.started.elapsed();
        if self.tracing {
            let text: String = String::from_utf8_lossy(piece).escape_debug().collect();
            self.trace
                .push_str(&format!("+{:.3}s {text}\n", at.as_secs_f64()));
        }
        if self.loader.is_some() && self.kernel.is_some() {
            return;
        }
        let text = String::from_utf8_lossy(seen);
        if self.loader.is_none() && LOADER_MARKS.iter().any(|m| text.contains(m)) {
            self.loader = Some(at);
        }
        if self.kernel.is_none() && text.contains(KERNEL_MARK) {
            self.kernel = Some(at);
            // A boot loader that printed none of its marks: its time is in the kernel's.
            self.loader.get_or_insert(at);
        }
    }
}

/// Reads the serial port until one of `want` shows after `from`, pressing Enter when it
/// is quiet if `enter`. Returns which one, or `None` at `deadline` or the port's end.
fn wait_for(
    serial: &mut UnixStream,
    seen: &mut Vec<u8>,
    from: usize,
    want: &[&str],
    enter: bool,
    deadline: Instant,
) -> Option<usize> {
    wait_noting(serial, seen, from, want, enter, deadline, None)
}

/// [`wait_for`], telling `boot` what is read.
fn wait_noting(
    serial: &mut UnixStream,
    seen: &mut Vec<u8>,
    from: usize,
    want: &[&str],
    enter: bool,
    deadline: Instant,
    mut boot: Option<&mut Boot>,
) -> Option<usize> {
    let mut buffer = [0u8; 4096];
    loop {
        match serial.read(&mut buffer) {
            Ok(0) => return None,
            Ok(n) => {
                let piece = buffer.get(..n).unwrap_or_default();
                seen.extend_from_slice(piece);
                if let Some(boot) = boot.as_deref_mut() {
                    boot.heard(piece, seen);
                }
            }
            Err(_) if enter => {
                let _ = serial.write_all(b"\r");
            }
            Err(_) => {}
        }
        let text = String::from_utf8_lossy(seen.get(from..).unwrap_or_default());
        if let Some(found) = want.iter().position(|w| text.contains(w)) {
            return Some(found);
        }
        if Instant::now() > deadline {
            return None;
        }
    }
}

/// Logs in as the cloud-init account, trying again while cloud-init makes it; `boot`
/// hears the port until the first login prompt.
fn login(serial: &mut UnixStream, password: &str, boot: &mut Boot) -> Result<(), String> {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let mut seen = Vec::new();
    if wait_noting(
        serial,
        &mut seen,
        0,
        &["login:"],
        true,
        deadline,
        Some(boot),
    )
    .is_none()
    {
        return Err("no login prompt on the serial console".into());
    }
    for _ in 0..10 {
        let from = seen.len();
        write(serial, &format!("{USER}\r"))?;
        if wait_for(serial, &mut seen, from, &["Password:"], false, deadline).is_none() {
            break;
        }
        let from = seen.len();
        write(serial, &format!("{password}\r"))?;
        match wait_for(
            serial,
            &mut seen,
            from,
            &["incorrect", "bench@", "$ "],
            false,
            deadline,
        ) {
            Some(1 | 2) => return Ok(()),
            Some(_) => {
                let from = seen.len();
                let _ = wait_for(serial, &mut seen, from, &["login:"], true, deadline);
            }
            None => break,
        }
    }
    Err("the console password didn't log in".into())
}

fn write(serial: &mut UnixStream, text: &str) -> Result<(), String> {
    serial
        .write_all(text.as_bytes())
        .map_err(|e| format!("the serial console: {e}"))
}

/// Runs `line` in the guest's shell and waits for it to end; returns what it printed.
fn command(serial: &mut UnixStream, line: &str, timeout: Duration) -> Result<String, String> {
    // The marker is printed by arithmetic, so the echoed command line never matches it.
    write(serial, &format!("{line}; echo VMC-$((40+2))-DONE\r"))?;
    let mut seen = Vec::new();
    match wait_for(
        serial,
        &mut seen,
        0,
        &["VMC-42-DONE"],
        false,
        Instant::now() + timeout,
    ) {
        Some(_) => Ok(String::from_utf8_lossy(&seen).into_owned()),
        None => Err(format!(
            "the guest didn't finish {line:?}; it printed:\n{}",
            tail(&seen)
        )),
    }
}

fn tail(seen: &[u8]) -> String {
    let text = String::from_utf8_lossy(seen);
    let start = text.len().saturating_sub(2000);
    text.get(start..).unwrap_or_default().to_owned()
}

/// Runs the guest script with `line` and adds its `BENCH <name> <value>` lines.
fn guest_numbers(
    serial: &mut UnixStream,
    line: &str,
    results: &mut Map<String, Value>,
) -> Result<(), String> {
    let printed = command(serial, line, SCRIPT_TIMEOUT)?;
    let found = parse(&printed);
    if !printed.lines().any(|l| l.trim() == "BENCH-END") || found.is_empty() {
        return Err(format!(
            "the guest script didn't finish:\n{}",
            tail(printed.as_bytes())
        ));
    }
    results.extend(found);
    Ok(())
}

/// The `BENCH <name> <value>` lines in `text`.
pub fn parse(text: &str) -> Map<String, Value> {
    let mut found = Map::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        if words.next() != Some("BENCH") {
            continue;
        }
        let (Some(name), Some(value), None) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        let named = !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if let (true, Ok(value)) = (named, value.parse::<f64>())
            && value.is_finite()
        {
            found.insert(name.to_owned(), json!(value));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn repeats_give_medians_and_ranges() {
        let run = |a: f64, b: f64| {
            let mut map = Map::new();
            map.insert("a_mibs".into(), json!(a));
            map.insert("b_ms".into(), json!(b));
            map
        };
        let (medians, ranges) = summarize(&[run(3.0, 10.0), run(1.0, 30.0), run(2.0, 20.0)]);
        assert_eq!(medians["a_mibs"], json!(2.0));
        assert_eq!(medians["b_ms"], json!(20.0));
        assert_eq!(ranges["a_mibs"], json!([1.0, 3.0]));
        let (medians, _) = summarize(&[run(1.0, 10.0), run(2.0, 20.0)]);
        assert_eq!(medians["a_mibs"], json!(1.5));
        assert!(summarize(&[]).0.is_empty());
    }

    #[test]
    fn numbers_are_read_from_the_guest_lines_only() {
        let printed = "$ python3 /mnt/guest.py all 10.0.2.2 4000; echo VMC-$((40+2))-DONE\r\n\
                       BENCH cpu_sha256_mibs 419.6\r\n\
                       BENCH disk_rand_read_iops 51234.0\r\n\
                       BENCH Bad-Name 1\r\n\
                       BENCH net_nat_send_mibs nan\r\n\
                       BENCH-END\r\nVMC-42-DONE\r\n";
        let found = parse(printed);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found["cpu_sha256_mibs"], json!(419.6));
        assert_eq!(found["disk_rand_read_iops"], json!(51234.0));
    }

    #[test]
    fn cpu_time_is_read_past_a_name_with_spaces() {
        let ticks = cpu_ticks(std::process::id()).unwrap();
        assert!(ticks < u64::MAX);
        assert!(cpu_ticks(u32::MAX).is_err());
    }
}
