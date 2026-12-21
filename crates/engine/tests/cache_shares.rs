//! Cache and bandwidth shares for isolated VMs made through the helper (M8.7), with a
//! real helper on a socket over a fake resctrl tree and /proc: nothing on the host
//! changes.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use engine::Engine;
use engine::commands::Registry;
use engine::host::Host;
use netd::system::{Program, Runner};
use netd::{Action, Authority, Peer, Service};
use tempfile::TempDir;
use uuid::Uuid;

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

struct Lab {
    _dir: TempDir,
    host: Host,
    resctrl: PathBuf,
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

/// QEMU's pretend process: this user's, with two threads.
const QEMU: u32 = 4242;

/// An 8-way cache with Intel's bandwidth steps, and a helper whose administrator
/// refuses `refuse`.
fn lab(refuse: Option<Action>) -> Lab {
    let dir = TempDir::new().unwrap();
    let sysfs = dir.path().join("sys");
    let resctrl = sysfs.join("fs/resctrl");
    put(&resctrl, "info/L3/cbm_mask", "ff\n");
    put(&resctrl, "info/L3/min_cbm_bits", "1\n");
    put(&resctrl, "info/MB/min_bandwidth", "10\n");
    put(&resctrl, "info/MB/bandwidth_gran", "10\n");
    put(&resctrl, "schemata", "L3:0=ff\nMB:0=100\n");
    let me = fs::metadata("/proc/self").unwrap().uid();
    let proc = dir.path().join("proc");
    put(
        &proc,
        &format!("{QEMU}/status"),
        &format!("Name:\tqemu\nUid:\t{me}\t{me}\t{me}\t{me}\n"),
    );
    for thread in [QEMU, QEMU + 1] {
        fs::create_dir_all(proc.join(format!("{QEMU}/task/{thread}"))).unwrap();
    }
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
        .with_procfs(&proc),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = Arc::clone(&stop);
    std::thread::spawn(move || {
        netd::server::serve(&listener, &service, Path::new("/proc"), &stopping);
    });
    let mut host = Host::empty(dir.path().join("run"));
    host.library = dir.path().join("library.json");
    host.netd_socket = socket;
    fs::create_dir_all(&host.runtime_root).unwrap();
    Lab {
        _dir: dir,
        host,
        resctrl,
        asked,
        stop,
    }
}

#[test]
fn a_vm_gets_a_share_once_an_administrator_allows_it_and_the_host_gets_it_back() {
    let lab = lab(None);
    let vm = Uuid::new_v4();
    // 2 of 8 cores: 2 of the 8 ways, the top ones, and 30% of the bandwidth.
    let reply =
        engine::isolation::cache::join(&lab.host.netd_socket, vm, 2, 8, vec![QEMU]).unwrap();
    assert_eq!(reply["cache"], "c0");
    assert_eq!(reply["bandwidth"], 30);
    assert_eq!(reply["threads"], 2);
    // Nothing was allowed yet: the start asked an administrator to allow it.
    let asked = lab.asked.lock().unwrap().clone();
    assert!(asked.contains(&Action::IsolationConfigure), "{asked:?}");
    let group = lab.resctrl.join(reply["group"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(group.join("schemata")).unwrap(),
        "L3:0=c0\nMB:0=30\n"
    );
    assert_eq!(
        fs::read_to_string(lab.resctrl.join("schemata")).unwrap(),
        "L3:0=3f\n",
        "the host's programs keep the other ways"
    );

    // Shown in host.isolation.
    let mut engine = Engine::new(lab.host.clone());
    let report = Registry::default()
        .run(&mut engine, "host.isolation", &serde_json::Map::new())
        .unwrap();
    assert_eq!(report["cache_shares"]["allowed"], true, "{report}");
    assert_eq!(report["cache_shares"]["groups"][0]["vm"], vm.to_string());

    // The VM stops: the host's programs get every way back.
    fs::remove_dir_all(&group).unwrap();
    engine::isolation::cache::leave(&lab.host.netd_socket, vm);
    assert_eq!(
        fs::read_to_string(lab.resctrl.join("schemata")).unwrap(),
        "L3:0=ff\n"
    );
}

#[test]
fn a_refused_allowance_or_someone_elses_process_gives_the_reason() {
    let lab = lab(Some(Action::IsolationConfigure));
    let why =
        engine::isolation::cache::join(&lab.host.netd_socket, Uuid::new_v4(), 2, 8, vec![QEMU])
            .unwrap_err();
    assert!(why.contains("didn't allow"), "{why}");

    let lab = self::lab(None);
    engine::isolation::cache::allow(&lab.host.netd_socket, true).unwrap();
    // Process 1 (init) isn't in this fake /proc; a real one of root's would be refused
    // as another user's.
    let why = engine::isolation::cache::join(&lab.host.netd_socket, Uuid::new_v4(), 2, 8, vec![1])
        .unwrap_err();
    assert!(why.contains("no process 1"), "{why}");
}
