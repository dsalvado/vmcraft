//! Huge pages for isolated VMs reserved through the helper at start and given back
//! after (M8.5), with a real helper on a socket over a fake sysfs: nothing on the host
//! changes.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs::{self, File};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use engine::Engine;
use engine::commands::Registry;
use engine::host::Host;
use netd::system::{Program, Runner};
use netd::{Action, Authority, Peer, Service};
use serde_json::{Value, json};
use spec::VmSpec;
use tempfile::TempDir;

/// Allows everything but what `refuse` names, and remembers what was asked.
struct Admin {
    refuse: Option<Action>,
    asked: Arc<Mutex<Vec<Action>>>,
}

impl Authority for Admin {
    fn allows(&self, _: &Peer, action: Action) -> Result<bool, String> {
        self.asked.lock().unwrap().push(action);
        Ok(self.refuse != Some(action))
    }
}

struct Nothing;

impl Runner for Nothing {
    fn run(&self, program: Program, _: &[String]) -> Result<String, String> {
        Err(format!("{} wasn't expected", program.name()))
    }

    fn run_input(&self, program: Program, args: &[String], _: &str) -> Result<String, String> {
        self.run(program, args)
    }
}

const POOL: &str = "kernel/mm/hugepages/hugepages-2048kB";

struct Lab {
    _dir: TempDir,
    host: Host,
    sysfs: std::path::PathBuf,
    asked: Arc<Mutex<Vec<Action>>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn put(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Four cores, an empty 2 MiB pool, and a helper whose administrator refuses `refuse`.
fn lab(refuse: Option<Action>) -> Lab {
    let dir = TempDir::new().unwrap();
    let sysfs = dir.path().join("sys");
    put(&sysfs, "devices/system/cpu/online", "0-3\n");
    for t in 0..4 {
        put(
            &sysfs,
            &format!("devices/system/cpu/cpu{t}/topology/thread_siblings_list"),
            &format!("{t}\n"),
        );
    }
    put(&sysfs, &format!("{POOL}/nr_hugepages"), "0\n");
    put(&sysfs, &format!("{POOL}/free_hugepages"), "0\n");
    let socket = dir.path().join("netd.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let service = Arc::new(
        Service::new(
            Box::new(Nothing),
            Box::new(Admin {
                refuse,
                asked: Arc::clone(&asked),
            }),
            &sysfs,
        )
        .with_state(dir.path().join("netd").join("bridges.json")),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = Arc::clone(&stop);
    std::thread::spawn(move || {
        netd::server::serve(&listener, &service, Path::new("/proc"), &stopping);
    });
    let mut host = Host::empty(dir.path().join("run"));
    host.library = dir.path().join("library.json");
    host.sysfs = sysfs.clone();
    host.procfs = dir.path().join("proc");
    host.netd_socket = socket;
    fs::create_dir_all(&host.runtime_root).unwrap();
    Lab {
        _dir: dir,
        host,
        sysfs,
        asked,
        stop,
    }
}

fn pool(lab: &Lab) -> u64 {
    fs::read_to_string(lab.sysfs.join(POOL).join("nr_hugepages"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

/// A VM wanting its 512 MiB in 2 MiB pages, with its runtime folder made and locked.
fn starting(lab: &Lab) -> (VmSpec, std::path::PathBuf, File) {
    let spec = VmSpec::from_json(
        &json!({
            "spec_version": spec::SPEC_VERSION,
            "id": uuid::Uuid::new_v4(),
            "name": "db",
            "guest": {"family": "linux"},
            "arch": "x86_64",
            "machine": {"type": "q35", "version": "8.2"},
            "cpu": {"count": 1, "model": "host"},
            "memory_mib": 512,
            "firmware": {"type": "bios"},
            "isolation": {"huge_pages": "2m"},
        })
        .to_string(),
    )
    .unwrap();
    let dir = lab.host.runtime_root.join(spec.id.to_string());
    fs::create_dir_all(&dir).unwrap();
    let lock = File::create(dir.join("lock")).unwrap();
    lock.try_lock().unwrap();
    (spec, dir, lock)
}

#[test]
fn pages_a_vm_lacks_are_reserved_at_start_and_given_back_when_it_stops() {
    let lab = lab(None);
    let (spec, dir, lock) = starting(&lab);
    let hold = engine::isolation::take(&lab.host, &spec, &dir)
        .unwrap()
        .unwrap();
    assert_eq!(hold.huge_pages.unwrap().count, 256);
    assert_eq!(pool(&lab), 256, "the helper added what the VM lacked");
    // Nothing was allowed yet: the start asked an administrator to allow it.
    let asked = lab.asked.lock().unwrap().clone();
    assert!(asked.contains(&Action::IsolationConfigure), "{asked:?}");
    assert!(asked.contains(&Action::IsolationReserve), "{asked:?}");

    // The allowance and what was added show in host.isolation.
    let mut engine = Engine::new(lab.host.clone());
    let report = Registry::default()
        .run(&mut engine, "host.isolation", &serde_json::Map::new())
        .unwrap();
    assert_eq!(report["huge_pages_allowance"]["added_mib"], 512, "{report}");
    assert_eq!(report["held"][0]["huge_pages"]["count"], 256);

    // A second VM gets pages of its own, not the first one's.
    let (second, second_dir, second_lock) = starting(&lab);
    engine::isolation::take(&lab.host, &second, &second_dir)
        .unwrap()
        .unwrap();
    assert_eq!(pool(&lab), 512);

    // The first stops: only its pages go back.
    drop(lock);
    let again = engine::isolation::give_back(&lab.host, hold.huge_pages.unwrap(), spec.id);
    assert!(!again);
    assert_eq!(pool(&lab), 256);
    drop(second_lock);
    engine::isolation::give_back(&lab.host, hold.huge_pages.unwrap(), second.id);
    assert_eq!(pool(&lab), 0);
}

#[test]
fn a_refused_allowance_stops_the_start_with_the_reason() {
    let lab = lab(Some(Action::IsolationConfigure));
    let (spec, dir, _lock) = starting(&lab);
    let why = engine::isolation::take(&lab.host, &spec, &dir).unwrap_err();
    assert!(why.contains("needs 256 2 MiB pages"), "{why}");
    assert!(why.contains("didn't allow"), "{why}");
    assert_eq!(pool(&lab), 0);
    assert!(!dir.join(engine::isolation::HOLD_FILE).exists());
}

#[test]
fn without_the_helper_the_start_says_so() {
    let mut lab = lab(None);
    lab.host.netd_socket = lab.host.runtime_root.join("no-netd.sock");
    let (spec, dir, _lock) = starting(&lab);
    let why = engine::isolation::take(&lab.host, &spec, &dir).unwrap_err();
    assert!(why.contains("More couldn't be reserved"), "{why}");
    let mut engine = Engine::new(lab.host.clone());
    let report: Value = Registry::default()
        .run(&mut engine, "host.isolation", &serde_json::Map::new())
        .unwrap();
    assert!(report["huge_pages_allowance"]["unknown"].is_string());
}
