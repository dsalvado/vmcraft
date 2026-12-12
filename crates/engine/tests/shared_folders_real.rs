//! Shared folders on a real guest: a folder of this host's mounted in Alpine's live ISO
//! through virtiofsd, read and written from both sides.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bundle::Bundle;
use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use spec::SharedFolder;
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
}

impl Lab {
    /// This host's programs, with virtiofsd from `VMCRAFT_TEST_VIRTIOFSD` when set; every
    /// file the engine keeps in a temporary folder.
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::detect();
        if let Some(program) = std::env::var_os("VMCRAFT_TEST_VIRTIOFSD") {
            host.virtiofsd = Some(PathBuf::from(program));
        }
        host.runtime_root = dir.path().join("run");
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
        }
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    /// A VM booting the live ISO, with `folders` shared.
    fn live_vm(&mut self, iso: &Path, folders: Vec<SharedFolder>) -> PathBuf {
        let created = self
            .run(
                "vm.create",
                json!({"folder": self.dir.path(), "name": "Live", "guest": "linux", "iso": iso,
                       "disk-gib": 0, "memory-mib": 512, "cpus": 1}),
            )
            .unwrap();
        let root = PathBuf::from(created["bundle"].as_str().unwrap());
        // Written into the spec directly, so a folder missing from this host (which
        // vm.share-add refuses) can be tried too.
        let mut bundle = Bundle::open(&root).unwrap();
        let mut spec = bundle.spec().clone();
        spec.shared_folders = folders;
        bundle.save_spec(spec).unwrap();
        root
    }
}

/// Reads the serial console until `text` appears, pressing Enter when it goes quiet.
fn until(serial: &mut UnixStream, seen: &mut Vec<u8>, text: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut buffer = [0_u8; 4096];
    let start = seen.len();
    loop {
        if String::from_utf8_lossy(&seen[start..]).contains(text) {
            return;
        }
        match serial.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => seen.extend_from_slice(&buffer[..n]),
            Err(_) => {
                let _ = serial.write_all(b"\r");
            }
        }
        if Instant::now() > deadline {
            break;
        }
    }
    let text_seen = String::from_utf8_lossy(seen);
    let tail: String = text_seen
        .chars()
        .skip(text_seen.chars().count().saturating_sub(2000))
        .collect();
    panic!("{text:?} never came on the serial console:\n{tail}");
}

fn iso() -> Option<PathBuf> {
    let iso = std::env::var_os("VMCRAFT_TEST_LIVE_ISO").map(PathBuf::from);
    if iso.is_none() {
        eprintln!("VMCRAFT_TEST_LIVE_ISO is not set: skipped");
    }
    iso
}

#[test]
#[ignore = "needs QEMU, virtiofsd and a live ISO (VMCRAFT_TEST_LIVE_ISO, such as Alpine's virt ISO); run with --ignored"]
fn a_shared_folder_is_read_and_written_from_the_guest() {
    let Some(iso) = iso() else { return };
    let mut lab = Lab::new();
    if lab.engine.host.virtiofsd.is_none() {
        eprintln!("virtiofsd is not installed (or set VMCRAFT_TEST_VIRTIOFSD): skipped");
        return;
    }
    let share = lab.dir.path().join("projects");
    std::fs::create_dir(&share).unwrap();
    std::fs::write(share.join("hello.txt"), b"from-the-host\n").unwrap();
    let root = lab.live_vm(&iso, Vec::new());
    lab.run(
        "vm.share-add",
        json!({"bundle": root, "host-path": share, "name": "projects"}),
    )
    .unwrap();

    // Suspend and snapshots with memory are off, with the reason.
    let why = engine::snapshot::memory_blocker(Bundle::open(&root).unwrap().spec(), Some((8, 2)));
    assert!(why.unwrap().contains("shared folders"));

    lab.run("vm.power-on", json!({"bundle": root})).unwrap();
    let mut serial = lab.engine.open_serial(&root).unwrap();
    serial
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut seen = Vec::new();
    until(&mut serial, &mut seen, "login:", Duration::from_secs(180));
    serial.write_all(b"root\r").unwrap();
    until(&mut serial, &mut seen, "# ", Duration::from_secs(30));
    // The marker is split in the command, so only its output matches.
    serial
        .write_all(
            b"modprobe qemu_fw_cfg; cat /sys/firmware/qemu_fw_cfg/by_name/opt/vmcraft/shares/raw; \
              modprobe virtiofs; mount -t virtiofs projects /mnt && cat /mnt/hello.txt && \
              echo from-the-guest > /mnt/back.txt && sync && echo SHARE''-OK\r",
        )
        .unwrap();
    until(&mut serial, &mut seen, "SHARE-OK", Duration::from_secs(60));
    let text = String::from_utf8_lossy(&seen).into_owned();
    assert!(text.contains("from-the-host"), "{text}");
    // The folder list the guest tools' boot service reads.
    assert!(text.contains("projects rw"), "{text}");

    let back = std::fs::read_to_string(share.join("back.txt")).unwrap();
    assert_eq!(back, "from-the-guest\n");

    // While it runs, Suspend is refused with the reason.
    let suspend = lab.run("vm.suspend", json!({"bundle": root}));
    assert!(
        matches!(&suspend, Err(CommandError::Disabled(why)) if why.contains("virtiofsd")),
        "{suspend:?}"
    );
    lab.run("vm.power-off", json!({"bundle": root})).unwrap();
    // virtiofsd went with QEMU, and the runtime folder with them.
    let runtime = lab
        .dir
        .path()
        .join("run")
        .join(Bundle::open(&root).unwrap().spec().id.to_string());
    assert!(!runtime.exists());
}

#[test]
#[ignore = "needs QEMU, virtiofsd and a live ISO (VMCRAFT_TEST_LIVE_ISO); run with --ignored"]
fn a_missing_folder_or_unsupported_read_only_share_stops_the_start() {
    let Some(iso) = iso() else { return };
    let mut lab = Lab::new();
    let Some(program) = lab.engine.host.virtiofsd.clone() else {
        eprintln!("virtiofsd is not installed (or set VMCRAFT_TEST_VIRTIOFSD): skipped");
        return;
    };
    let missing = lab.live_vm(
        &iso,
        vec![SharedFolder {
            name: "gone".into(),
            host_path: "/no/such/folder".into(),
            read_only: false,
        }],
    );
    let refused = lab.run("vm.power-on", json!({"bundle": missing}));
    assert!(
        matches!(&refused, Err(CommandError::Failed(why)) if why.contains("is not a folder on this host")),
        "{refused:?}"
    );

    let help = std::process::Command::new(&program)
        .arg("--help")
        .output()
        .unwrap();
    if String::from_utf8_lossy(&help.stdout).contains("--readonly") {
        eprintln!("this virtiofsd shares read-only: the refusal isn't needed");
        return;
    }
    std::fs::remove_dir_all(&missing).unwrap();
    let share = lab.dir.path().join("media");
    std::fs::create_dir(&share).unwrap();
    let read_only = lab.live_vm(
        &iso,
        vec![SharedFolder {
            name: "media".into(),
            host_path: share.to_str().unwrap().into(),
            read_only: true,
        }],
    );
    let refused = lab.run("vm.power-on", json!({"bundle": read_only}));
    assert!(
        matches!(&refused, Err(CommandError::Failed(why)) if why.contains("can't share read-only")),
        "{refused:?}"
    );
}
