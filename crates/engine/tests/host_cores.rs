//! Keeping the host's programs off isolated VMs' cores through the helper (M8.9), with a
//! real helper on a socket whose programs are only recorded, over a fake sysfs and
//! /proc: nothing on the host changes.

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
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use engine::Engine;
use engine::commands::Registry;
use engine::host::Host;
use engine::isolation::host_cores::{self, Keep};
use netd::system::{Program, Runner};
use netd::{Action, Authority, Peer, Service};
use serde_json::json;
use tempfile::TempDir;
use uuid::Uuid;

/// Allows everything but what `refuse` names.
struct Admin {
    refuse: Option<Action>,
}

impl Authority for Admin {
    fn allows(&self, _: &Peer, action: Action) -> Result<bool, String> {
        Ok(self.refuse != Some(action))
    }
}

/// Records what the helper would run.
#[derive(Clone, Default)]
struct Record(Arc<Mutex<Vec<String>>>);

impl Runner for Record {
    fn run(&self, program: Program, args: &[String]) -> Result<String, String> {
        self.0
            .lock()
            .unwrap()
            .push(format!("{} {}", program.name(), args.join(" ")));
        Ok(String::new())
    }

    fn run_input(&self, program: Program, args: &[String], _: &str) -> Result<String, String> {
        self.run(program, args)
    }
}

struct Lab {
    _dir: TempDir,
    host: Host,
    ran: Record,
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

/// QEMU's pretend process: this user's.
const QEMU: u32 = 4242;

/// Eight CPUs and a helper whose administrator refuses `refuse`.
fn lab(refuse: Option<Action>) -> Lab {
    let dir = TempDir::new().unwrap();
    let sysfs = dir.path().join("sys");
    put(&sysfs, "devices/system/cpu/online", "0-7\n");
    let me = fs::metadata("/proc/self").unwrap().uid();
    let proc = dir.path().join("proc");
    put(
        &proc,
        &format!("{QEMU}/status"),
        &format!("Uid:\t{me}\t{me}\t{me}\t{me}\n"),
    );
    put(&proc, &format!("{QEMU}/comm"), "qemu-system-x86\n");
    put(
        &proc,
        &format!("{QEMU}/stat"),
        &format!("{QEMU} (qemu-system-x86) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 777 0\n"),
    );
    let socket = dir.path().join("netd.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let ran = Record::default();
    let service = Arc::new(
        Service::new(Box::new(ran.clone()), Box::new(Admin { refuse }), &sysfs).with_procfs(&proc),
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
        ran,
        stop,
    }
}

fn asking(vm: Uuid) -> Keep {
    Keep {
        vm,
        pids: vec![QEMU],
        cpus: vec![4, 5, 6],
        weight: None,
        limit_percent: None,
    }
}

#[test]
fn off_by_default_then_the_vm_moves_out_and_the_host_keeps_the_other_cores() {
    let lab = lab(None);
    let vm = Uuid::new_v4();
    // Off: nothing happens, and the VM starts as before.
    assert_eq!(
        host_cores::keep(&lab.host.netd_socket, asking(vm)).unwrap(),
        None
    );
    assert!(lab.ran.0.lock().unwrap().is_empty());

    let mut engine = Engine::new(lab.host.clone());
    Registry::default()
        .run(
            &mut engine,
            "host.keep-host-off-cores",
            json!({"enabled": true}).as_object().unwrap(),
        )
        .unwrap();
    let reply = host_cores::keep(&lab.host.netd_socket, asking(vm))
        .unwrap()
        .unwrap();
    assert_eq!(reply["host_cpus"], "0-3,7");
    let ran = lab.ran.0.lock().unwrap().clone();
    assert!(ran[0].starts_with("busctl call"), "{ran:?}");
    assert!(ran[0].contains(&format!("PIDs au 1 {QEMU}")), "{}", ran[0]);
    assert!(
        ran[1..]
            .iter()
            .all(|line| line.ends_with("AllowedCPUs=0-3,7")),
        "{ran:?}"
    );

    let report = Registry::default()
        .run(&mut engine, "host.isolation", &serde_json::Map::new())
        .unwrap();
    assert_eq!(report["host_cores"]["enabled"], true, "{report}");
    assert_eq!(report["host_cores"]["vms"][0]["cpus"], "4-6");

    // The VM stops: the host gets every core back.
    lab.ran.0.lock().unwrap().clear();
    host_cores::release(&lab.host.netd_socket, vm);
    let ran = lab.ran.0.lock().unwrap().clone();
    assert_eq!(ran.len(), 3, "{ran:?}");
    assert!(
        ran.iter().all(|line| line.ends_with("AllowedCPUs=")),
        "{ran:?}"
    );
}

#[test]
fn turning_it_on_needs_an_administrator() {
    let lab = lab(Some(Action::IsolationConfigure));
    let mut engine = Engine::new(lab.host.clone());
    let refused = Registry::default().run(
        &mut engine,
        "host.keep-host-off-cores",
        json!({"enabled": true}).as_object().unwrap(),
    );
    assert!(refused.is_err());
    assert_eq!(
        host_cores::keep(&lab.host.netd_socket, asking(Uuid::new_v4())).unwrap(),
        None
    );
}
