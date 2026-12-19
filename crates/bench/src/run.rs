//! One run: a throwaway VM made and started by the engine, as vmcraft makes VMs, in a
//! temporary library, with the guest script on a disc. It logs in on the serial console,
//! waits for cloud-init, measures QEMU's CPU use while the guest is idle, runs the
//! script, and writes every number to one JSON file.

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

/// What one run measures with.
#[derive(Debug, Clone)]
pub struct Options {
    /// A Linux cloud image with cloud-init and Python 3 (Debian's genericcloud).
    pub image: PathBuf,
    /// Where the results file goes.
    pub out: PathBuf,
    /// Also measure a host-only network (a second boot; needs vmcraft's network helper).
    pub host_only: bool,
    /// How many times to measure, each on a fresh VM: the results are the medians, and
    /// each measurement's lowest and highest are kept beside them.
    pub repeat: usize,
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
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.logs = dir.path().join("logs");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    host.vm_folder = dir.path().join("vms");
    let made_with = made_with(&host, &image);
    let mut lab = Lab {
        registry: Registry::default(),
        engine: Engine::new(host),
    };

    let disc = dir.path().join("bench.iso");
    let iso = seed::iso::image(LABEL, &[("GUEST.PY", GUEST_SCRIPT.as_bytes())])
        .map_err(|e| e.to_string())?;
    fs::write(&disc, iso).map_err(|e| e.to_string())?;
    let server = crate::serve::start("127.0.0.1:0".parse().map_err(|_| "address")?)
        .map_err(|e| e.to_string())?;

    let host_only = if options.host_only {
        let network = lab.run(
            "network.create",
            json!({"name": "bench", "mode": "host-only"}),
        )?;
        Some(
            network
                .get("host_address")
                .and_then(Value::as_str)
                .ok_or("the network has no host address")?
                .to_owned(),
        )
    } else {
        None
    };

    // Each repeat on a VM of its own, made afresh, so every one starts alike.
    let mut runs = Vec::new();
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
        // The disc goes in as a virtio disk, as vmcraft's cloud-init seed does: cloud
        // kernels (Debian's genericcloud) have no driver for the SATA CD/DVD drive.
        lab.run(
            "vm.disk-add",
            json!({"bundle": vm, "image": disc, "bus": "virtio-blk"}),
        )?;
        let mut results = Map::new();
        let booted = lab.boot(&vm, &mut results);
        let measured = booted.and_then(|mut serial| {
            lab.idle(&vm, &mut serial, &mut results)?;
            let command = format!(
                "sudo mount -o ro LABEL={LABEL} /mnt; python3 /mnt/guest.py all 10.0.2.2 {}",
                server.port()
            );
            guest_numbers(&mut serial, &command, &mut results)
        });
        let _ = lab.run("vm.power-off", json!({"bundle": vm}));
        measured?;
        if let Some(address) = &host_only {
            lab.host_only(&vm, address, &mut results)?;
        }
        let _ = lab.run("vm.delete", json!({"bundle": vm}));
        runs.push(results);
    }
    let (results, ranges) = summarize(&runs);

    let when = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut report = made_with;
    report.insert("version".into(), json!(1));
    report.insert("when".into(), json!(when));
    report.insert("repeats".into(), json!(runs.len()));
    report.insert("results".into(), Value::Object(results));
    report.insert("ranges".into(), Value::Object(ranges));
    let file = options.out.join(format!("run-{when}.json"));
    let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    fs::write(&file, text + "\n").map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

/// What the run is made with, for the report.
fn made_with(host: &Host, image: &Path) -> Map<String, Value> {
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

struct Lab {
    registry: Registry,
    engine: Engine,
}

impl Lab {
    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, String> {
        let arguments = arguments.as_object().cloned().unwrap_or_default();
        self.registry
            .run(&mut self.engine, id, &arguments)
            .map_err(|e| format!("{id}: {e}"))
    }

    /// Starts the VM, measuring the start, and logs in on its serial console.
    fn boot(&mut self, vm: &Path, results: &mut Map<String, Value>) -> Result<UnixStream, String> {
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
        login(&mut serial, &password)?;
        results.insert(
            "boot_to_login_s".into(),
            json!(round1(started.elapsed().as_secs_f64())),
        );
        Ok(serial)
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

    /// A second boot with the adapter on a host-only network: its throughput.
    fn host_only(
        &mut self,
        vm: &Path,
        address: &str,
        results: &mut Map<String, Value>,
    ) -> Result<(), String> {
        self.run("vm.network", json!({"bundle": vm, "network": "bench"}))?;
        let mut ignored = Map::new();
        let booted = self.boot(vm, &mut ignored);
        // The bridge, and so its address, exists once the VM has started.
        let measured = booted.and_then(|mut serial| {
            let server = crate::serve::start(
                format!("{address}:0")
                    .parse()
                    .map_err(|_| "the network's host address")?,
            )
            .map_err(|e| e.to_string())?;
            let command = format!(
                "sudo mount -o ro LABEL={LABEL} /mnt; python3 /mnt/guest.py net host_only {address} {}",
                server.port()
            );
            guest_numbers(&mut serial, &command, results)
        });
        let _ = self.run("vm.power-off", json!({"bundle": vm}));
        measured
    }
}

fn millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

fn round1(value: f64) -> f64 {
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
    let mut buffer = [0u8; 4096];
    loop {
        match serial.read(&mut buffer) {
            Ok(0) => return None,
            Ok(n) => seen.extend_from_slice(buffer.get(..n).unwrap_or_default()),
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

/// Logs in as the cloud-init account, trying again while cloud-init makes it.
fn login(serial: &mut UnixStream, password: &str) -> Result<(), String> {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let mut seen = Vec::new();
    if wait_for(serial, &mut seen, 0, &["login:"], true, deadline).is_none() {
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
