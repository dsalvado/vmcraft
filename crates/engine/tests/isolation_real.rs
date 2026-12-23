//! Isolation in a real guest (M8.12): a Debian cloud image made Isolated through the
//! commands (Partially isolated where this computer lacks something) and checked while
//! it runs:
//!
//! - each virtual CPU thread may run only on its own held host CPU, and QEMU's other
//!   threads only on QEMU's core (`/proc/<pid>/task/*/status`, `Cpus_allowed_list`);
//! - its cgroup has the CPU weight asked for (`cpu.weight`);
//! - a disk limit holds inside the guest (`dd` with direct I/O);
//! - a second isolated VM is refused while the first holds the cores, and starts once
//!   the first stops;
//! - another engine (as a restarted agent) sees the first VM's hold from the ledger and
//!   refuses the second VM too;
//! - with `VMCRAFT_TEST_HUGE_PAGES=1`, its memory is in 2 MiB huge pages reserved
//!   through the installed helper within the allowance an administrator gave (the
//!   host's free count drops by its size and comes back after). Without it the VM runs
//!   without huge pages, since reserving them would ask for a password.
//!
//! The test runs itself again in a transient systemd user service with `Delegate=yes`,
//! as the agent's service is, so the VM gets a cgroup of its own. Needs QEMU, ssh, the
//! image in `VMCRAFT_TEST_CLOUD_IMAGE` and a host of at least 4 cores; else it is
//! skipped. Nothing is installed on this computer.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use bundle::Bundle;
use engine::Engine;
use engine::cloud_init;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

const NAME: &str = "an_isolated_guest_runs_on_its_own_cores_in_its_cgroup_within_its_limits";
/// Set inside the transient service the test runs itself in.
const IN_SERVICE: &str = "VMCRAFT_TEST_IN_SERVICE";
/// Set by the user to let the test reserve huge pages through the installed helper.
const HUGE_PAGES: &str = "VMCRAFT_TEST_HUGE_PAGES";
/// The guest's memory, and the disk limit measured in it.
const MEMORY_MIB: u64 = 1024;
const LIMIT_MIB: u64 = 20;
const WRITTEN_MIB: u64 = 100;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The host's 2 MiB pages in use: reserved and not free.
fn used_2m_pages() -> u64 {
    let read = |file: &str| -> u64 {
        fs::read_to_string(format!("/sys/kernel/mm/hugepages/hugepages-2048kB/{file}"))
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0)
    };
    read("nr_hugepages").saturating_sub(read("free_hugepages"))
}

/// A host like the agent's, every file it keeps in `dir`, but the real helper's socket.
fn host(dir: &Path) -> Host {
    let mut host = Host::detect();
    host.runtime_root = dir.join("run");
    host.library = dir.join("library.json");
    host.networks = dir.join("networks.json");
    host.secrets = Secrets::Folder(dir.join("secrets"));
    host.logs = dir.join("logs");
    host.image_cache = dir.join("images");
    host.image_cache_default = host.image_cache.clone();
    host.image_cache_chosen = false;
    host.settings = dir.join("settings.json");
    host
}

/// QEMU's process for VM `id`: the one in the VM's own cgroup.
fn qemu_pid(id: &str) -> u32 {
    let group = format!("/vm-{id}");
    fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .find(|pid| {
            let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
            let cgroup = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
            comm.starts_with("qemu-system") && cgroup.trim().ends_with(&group)
        })
        .unwrap_or_else(|| panic!("no QEMU in a cgroup ending {group}"))
}

/// Each of QEMU's threads: its name and the host CPUs it may run on.
fn threads(pid: u32) -> Vec<(String, Vec<u32>)> {
    fs::read_dir(format!("/proc/{pid}/task"))
        .unwrap()
        .flatten()
        .filter_map(|task| {
            let status = fs::read_to_string(task.path().join("status")).ok()?;
            let list = status
                .lines()
                .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))?;
            let name = fs::read_to_string(task.path().join("comm")).ok()?;
            Some((
                name.trim().to_owned(),
                isolation::parse_cpulist(list.trim())?,
            ))
        })
        .collect()
}

struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    root: PathBuf,
    port: u16,
}

impl Lab {
    fn on(&mut self, bundle: &Path, id: &str, extra: Value) -> Result<Value, CommandError> {
        let mut arguments = args(json!({"bundle": bundle}));
        arguments.extend(args(extra));
        self.registry.run(&mut self.engine, id, &arguments)
    }

    fn run(&mut self, id: &str, extra: Value) -> Result<Value, CommandError> {
        let root = self.root.clone();
        self.on(&root, id, extra)
    }

    fn ssh_once(&self, command: &str) -> Output {
        Command::new("ssh")
            .arg("-F")
            .arg("/dev/null")
            .arg("-i")
            .arg(self.dir.path().join("secrets").join(cloud_init::USER_KEY))
            .args(["-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes"])
            .args(["-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=5"])
            .arg("-o")
            .arg(format!(
                "UserKnownHostsFile={}",
                self.dir.path().join("known_hosts").display()
            ))
            .args(["-p", &self.port.to_string(), "tester@127.0.0.1", command])
            .output()
            .unwrap()
    }

    /// `command`'s output in the guest, which must succeed; a failed connection is
    /// tried again for up to five minutes (the guest's first boot).
    fn ssh_ok(&self, command: &str) -> String {
        let end = Instant::now() + Duration::from_secs(300);
        loop {
            let output = self.ssh_once(command);
            if output.status.success() {
                return String::from_utf8_lossy(&output.stdout).trim().to_owned();
            }
            let said = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(
                !said.contains("Host key verification failed"),
                "the guest's host key must be the one vmcraft made: {said}"
            );
            assert!(
                output.status.code() == Some(255) && Instant::now() < end,
                "{command}: {}{said}",
                String::from_utf8_lossy(&output.stdout)
            );
            std::thread::sleep(Duration::from_secs(3));
        }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = self.run("vm.power-off", json!({}));
    }
}

/// Runs this test again inside a transient user service with `Delegate=yes`. `false`
/// when there is no user manager to run it in.
fn in_service() -> bool {
    let manager = Command::new("systemd-run")
        .args(["--user", "--quiet", "--wait", "--collect", "true"])
        .status();
    if !manager.is_ok_and(|status| status.success()) {
        return false;
    }
    let mut command = Command::new("systemd-run");
    command.args([
        "--user",
        "--quiet",
        "--wait",
        "--collect",
        "--pipe",
        "--same-dir",
        "-p",
        "Delegate=yes",
        "-E",
        &format!("{IN_SERVICE}=1"),
    ]);
    for name in ["PATH", "TMPDIR", "VMCRAFT_TEST_CLOUD_IMAGE", HUGE_PAGES] {
        if let Ok(value) = std::env::var(name) {
            command.args(["-E", &format!("{name}={value}")]);
        }
    }
    let output = command
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            NAME,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!("{text}");
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
    true
}

#[test]
#[ignore = "needs QEMU, ssh, VMCRAFT_TEST_CLOUD_IMAGE and the user's systemd manager; run with --ignored"]
fn an_isolated_guest_runs_on_its_own_cores_in_its_cgroup_within_its_limits() {
    let Some(image) = std::env::var_os("VMCRAFT_TEST_CLOUD_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: VMCRAFT_TEST_CLOUD_IMAGE is not set");
        return;
    };
    let report = isolation::Report::read(&isolation::Roots::host());
    if report.cores.len() < 4 {
        eprintln!("skipped: this host has fewer than 4 cores");
        return;
    }
    if std::env::var_os(IN_SERVICE).is_none() {
        if !in_service() {
            eprintln!("skipped: no systemd user manager to run a delegated service in");
        }
        return;
    }
    let threads_per_core = report.cores.first().map_or(1, |core| core.threads.len());
    let spare = report.cores.len() - 1;
    let pages = std::env::var_os(HUGE_PAGES).is_some();

    // The first VM: one core's threads as its processors, Isolated where it can be.
    let dir = TempDir::new().unwrap();
    let mut engine = Engine::new(host(dir.path()));
    let registry = Registry::default();
    let cpus = u64::try_from(threads_per_core).unwrap();
    let created = registry
        .run(
            &mut engine,
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "Isolated Test",
                         "disk-image": image, "disk-gib": 4,
                         "memory-mib": MEMORY_MIB, "cpus": cpus, "cpu-model": "host",
                         "firmware": "bios", "cloud-init": true, "guest-user": "tester",
                         "isolation": "isolated", "partial": true})),
        )
        .unwrap();
    let preset = created["isolation"]["preset"].clone();
    assert!(
        preset == "isolated" || preset == "partially-isolated",
        "{created}"
    );
    let root = PathBuf::from(created["bundle"].as_str().unwrap());
    let port = free_port();
    let mut lab = Lab {
        dir,
        registry,
        engine,
        root,
        port,
    };
    let huge_pages = if pages { "2m" } else { "off" };
    let set = lab
        .run(
            "vm.isolation",
            json!({"huge-pages": huge_pages, "cpu-weight": 300, "emulator-core": true}),
        )
        .unwrap();
    assert_eq!(set["settings"]["cpu_weight"], 300, "{set}");
    lab.run(
        "vm.set-disk-limits",
        json!({"disk": "disk0", "mib-per-sec": LIMIT_MIB}),
    )
    .unwrap();
    lab.run(
        "vm.forward-add",
        json!({"host-port": port, "guest-port": 22}),
    )
    .unwrap();
    let config = cloud_init::config_of(&Bundle::open(&lab.root).unwrap())
        .unwrap()
        .unwrap();
    fs::write(
        lab.dir.path().join("known_hosts"),
        format!("[127.0.0.1]:{port} {}\n", config.host_key),
    )
    .unwrap();
    let id = Bundle::open(&lab.root).unwrap().spec().id.to_string();

    let used_before = used_2m_pages();
    lab.run("vm.power-on", json!({})).unwrap();
    assert_eq!(lab.ssh_ok("echo up"), "up");

    // What it holds, as vm.info says.
    let info = lab.run("vm.info", json!({})).unwrap();
    let held = info["isolation_held"].clone();
    let cores = isolation::parse_cpulist(held["cores"].as_str().unwrap()).unwrap();
    let emulator = isolation::parse_cpulist(held["emulator"].as_str().unwrap()).unwrap();
    assert_eq!(cores.len(), threads_per_core, "{held}");
    assert_eq!(emulator.len(), threads_per_core, "{held}");

    // Every virtual CPU alone on one of its held CPUs; QEMU's other threads on its
    // core. KVM's workers appear as the guest runs; the engine moves them between
    // commands, so ask once more first.
    let pid = qemu_pid(&id);
    lab.run("vm.status", json!({})).unwrap();
    let mut vcpus = Vec::new();
    for (name, allowed) in threads(pid) {
        if name.starts_with("CPU ") && name.ends_with("/KVM") {
            assert_eq!(allowed.len(), 1, "{name} runs on one CPU: {allowed:?}");
            assert!(
                cores.contains(&allowed[0]),
                "{name} on {allowed:?}, not {cores:?}"
            );
            vcpus.push(allowed[0]);
        } else {
            assert_eq!(allowed, emulator, "QEMU thread {name}");
        }
    }
    vcpus.sort_unstable();
    vcpus.dedup();
    assert_eq!(
        vcpus.len(),
        threads_per_core,
        "no two virtual CPUs share a CPU"
    );

    // Its cgroup's weight.
    let cgroup = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    let folder = Path::new("/sys/fs/cgroup").join(
        cgroup
            .trim()
            .trim_start_matches("0::")
            .trim_start_matches('/'),
    );
    assert_eq!(
        fs::read_to_string(folder.join("cpu.weight"))
            .unwrap()
            .trim(),
        "300"
    );

    // Its memory in huge pages, taken up front.
    if pages {
        let count = MEMORY_MIB / 2;
        assert_eq!(held["huge_pages"]["count"], count, "{held}");
        assert_eq!(
            used_2m_pages() - used_before,
            count,
            "the host's huge pages in use grow by its memory"
        );
    } else {
        eprintln!(
            "huge pages not checked: set {HUGE_PAGES}=1 once an administrator allows 1024 MiB (vmcraft-cli host allow-huge-pages --mib 1024)"
        );
    }

    // The disk limit, measured in the guest.
    let said = lab.ssh_ok(&format!(
        "sudo -n dd if=/dev/zero of=/var/tmp/limit bs=1M count={WRITTEN_MIB} oflag=direct 2>&1 | tail -1"
    ));
    let seconds: f64 = said
        .split(", ")
        .find_map(|part| part.strip_suffix(" s"))
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or_else(|| panic!("dd said: {said}"));
    let rate = WRITTEN_MIB as f64 / seconds;
    assert!(
        rate <= LIMIT_MIB as f64 * 1.25,
        "{rate:.1} MiB/s is over the {LIMIT_MIB} MiB/s limit: {said}"
    );
    eprintln!("the guest wrote at {rate:.1} MiB/s under a {LIMIT_MIB} MiB/s limit");

    // A second isolated VM needing one core more than is left is refused while the first
    // runs, by this engine and by another one (a restarted agent reads the ledger).
    let left = spare - 2;
    let wide = u64::try_from(left * threads_per_core).unwrap().max(1);
    let folder = lab.dir.path().to_owned();
    let second = lab
        .registry
        .run(
            &mut lab.engine,
            "vm.create",
            &args(json!({"folder": folder, "name": "Second", "disk-gib": 0,
                         "memory-mib": 256, "cpus": wide, "firmware": "bios",
                         "isolation": "isolated", "partial": true})),
        )
        .unwrap();
    let second = PathBuf::from(second["bundle"].as_str().unwrap());
    lab.on(&second, "vm.isolation", json!({"huge-pages": "off"}))
        .unwrap();
    let refused = lab.on(&second, "vm.power-on", json!({})).unwrap_err();
    eprintln!("refused while the first runs: {refused}");
    let compat = lab.on(&second, "vm.compatibility", json!({})).unwrap();
    let row = compat["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["item"] == "Dedicated cores")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(row["state"], "note", "{compat}");

    let mut restarted = Engine::new(host(lab.dir.path()));
    let ledger = lab
        .registry
        .run(&mut restarted, "host.isolation", &Map::new())
        .unwrap();
    let holds = ledger["held"].as_array().unwrap();
    assert!(
        holds.iter().any(|hold| hold["vm"] == id.as_str()),
        "the restarted engine sees the first VM's hold: {ledger}"
    );
    let seen = lab
        .registry
        .run(
            &mut restarted,
            "vm.info",
            &args(json!({"bundle": lab.root})),
        )
        .unwrap();
    assert_eq!(seen["isolation_held"]["cores"], held["cores"], "{seen}");
    assert!(
        lab.registry
            .run(
                &mut restarted,
                "vm.power-on",
                &args(json!({"bundle": second}))
            )
            .is_err(),
        "the restarted engine refuses the second VM too"
    );

    // The first stops: its cores and pages come back, and the second starts.
    lab.run("vm.power-off", json!({})).unwrap();
    assert!(
        engine::isolation::held(&lab.dir.path().join("run"), None).is_empty(),
        "nothing held once it stopped"
    );
    if pages {
        assert_eq!(
            used_2m_pages(),
            used_before,
            "its huge pages are free again"
        );
    }
    lab.registry
        .run(
            &mut restarted,
            "vm.power-on",
            &args(json!({"bundle": second})),
        )
        .unwrap();
    lab.registry
        .run(
            &mut restarted,
            "vm.power-off",
            &args(json!({"bundle": second})),
        )
        .unwrap();
}
