//! Starting real VMs. Needs QEMU, qemu-img, swtpm and OVMF, so the tests are ignored by
//! default; run them with `cargo test -p engine -- --ignored` (CI's `qemu` job does).

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::time::Duration;

use bundle::Bundle;
use engine::disk::create_disk;
use engine::host::Host;
use engine::launcher::{self, LaunchError};
use qmp::qapi::qmp::RunState;
use serde_json::{Value, json};
use spec::VmSpec;
use tempfile::TempDir;

const SPEC: &str = include_str!("../../spec/tests/data/v1-windows-11.json");

/// A small VM: no install media, a 64 MiB disk, little memory.
fn small_spec(change: impl FnOnce(&mut Value)) -> VmSpec {
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    value["memory_mib"] = json!(512);
    value["cpu"] = json!({"count": 1, "model": "max"});
    value["cdroms"] = json!([]);
    value["nics"][0]["model"] = json!("virtio-net");
    change(&mut value);
    VmSpec::from_json(&value.to_string()).unwrap()
}

/// A bundle with its disk, and a host whose runtime folder is inside the temp folder.
fn setup(dir: &TempDir, spec: VmSpec) -> (Bundle, Host) {
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    let bundle = Bundle::create(&dir.path().join("Test, VM.vmcraft"), spec).unwrap();
    let disk = bundle.path_of(&bundle.spec().disks[0].file);
    create_disk(host.qemu_img.as_deref().expect("qemu-img"), &disk, 64 << 20).unwrap();
    (bundle, host)
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_bios_vm_starts_and_powers_off() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
        }),
    );
    let mut vm = launcher::start(&bundle, &host).unwrap();
    let pid = vm.pid();
    let status = vm.status().unwrap();
    assert!(status.running, "{:?}", status.status);
    assert_eq!(status.status, RunState::running);
    assert_eq!(vm.swtpm_pid(), None);
    // The memory balloon gives freed guest pages back to the host, and the VM started
    // with the newest device layout, which a state saved now records.
    let reporting = vm
        .qmp()
        .execute_raw(
            "qom-get",
            json!({"path": engine::cmdline::BALLOON, "property": "free-page-reporting"}),
        )
        .unwrap();
    assert_eq!(reporting, json!(true));
    assert_eq!(vm.layout(), engine::cmdline::DEVICE_LAYOUT);

    // A second start of the same VM is refused while the first runs.
    assert!(matches!(
        launcher::start(&bundle, &host),
        Err(LaunchError::AlreadyRunning)
    ));

    let runtime = vm.runtime_dir().to_path_buf();
    let exit = vm.power_off().unwrap();
    assert!(exit.success(), "{exit}");
    assert!(!alive(pid));
    assert!(!runtime.exists(), "the runtime folder is cleaned up");
}

/// The sound card plays to the host's sound server (none in CI), and a VM with the
/// microphone gets the codec with an input; QEMU stays up under its sandbox.
#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn the_sound_card_plays_to_the_hosts_server() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
            v["microphone"] = json!(true);
        }),
    );
    let mut vm = launcher::start(&bundle, &host).unwrap();
    let audiodevs = vm.qmp().execute_raw("query-audiodevs", json!({})).unwrap();
    assert_eq!(audiodevs[0]["id"], engine::cmdline::AUDIODEV, "{audiodevs}");
    assert_eq!(audiodevs[0]["driver"], host.audio.driver(), "{audiodevs}");
    let codec = vm
        .qmp()
        .execute_raw(
            "qom-get",
            json!({"path": "/machine/peripheral/sound_codec", "property": "type"}),
        )
        .unwrap();
    assert_eq!(codec, "hda-micro");
    // Long enough for the sound server's connection to settle.
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(vm.status().unwrap().running);
    assert!(vm.power_off().unwrap().success());
}

#[test]
#[ignore = "needs QEMU, swtpm and OVMF; run with --ignored"]
fn a_secure_boot_vm_with_a_tpm_starts() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(&dir, small_spec(|_| {}));
    let mut vm = launcher::start(&bundle, &host).unwrap();
    let swtpm = vm.swtpm_pid().expect("swtpm runs for a VM with a TPM");
    assert!(alive(swtpm));
    assert!(vm.status().unwrap().running);
    assert!(
        bundle.uefi_vars_path().unwrap().is_file(),
        "the VM got its own UEFI variables"
    );
    let qemu = vm.pid();
    vm.power_off().unwrap();
    assert!(!alive(qemu));
    assert!(!alive(swtpm), "swtpm stops with QEMU");
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn dropping_a_running_vm_leaves_no_process_behind() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(&dir, small_spec(|_| {}));
    let vm = launcher::start(&bundle, &host).unwrap();
    let (qemu, swtpm) = (vm.pid(), vm.swtpm_pid().unwrap());
    drop(vm);
    assert!(!alive(qemu) && !alive(swtpm));
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_graceful_shutdown_request_reaches_the_guest() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(&dir, small_spec(|_| {}));
    let mut vm = launcher::start(&bundle, &host).unwrap();
    // With no OS installed nothing answers the power button, so QEMU keeps running.
    vm.request_shutdown().unwrap();
    assert_eq!(vm.wait_exit(Duration::from_millis(500)).unwrap(), None);
    vm.power_off().unwrap();
}

/// The VM's own log (LOG.2): the header with the host and devices, QEMU's events with
/// their times while it runs, and how it ended.
#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_run_is_told_in_the_vms_own_log() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
        }),
    );
    let mut vm = launcher::start(&bundle, &host).unwrap();
    // The power button: QEMU sends POWERDOWN, which nothing in this disk answers.
    vm.request_shutdown().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    vm.record_events();
    vm.power_off().unwrap();

    let logs = bundle.root().join(bundle::LOGS_DIR);
    let text = std::fs::read_to_string(logs.join("vm.log")).unwrap();
    for words in [
        "INFO  [vm] vmcraft: VM ",
        "vmcraft: host: ",
        "vmcraft: QEMU: ",
        "vmcraft: firmware: BIOS; TPM: off",
        "vmcraft: disk disk0: disks/disk0.qcow2 (qcow2, 64.0 MiB, ",
        "vmcraft: network adapter ",
        "DEBUG [vm] vmcraft: command line: ",
        "vmcraft: QEMU started (process ",
        "INFO  [vm] event: POWERDOWN",
        "vmcraft: QEMU exited normally (status 0)",
        "vmcraft: stopped after ",
    ] {
        assert!(text.contains(words), "no {words:?} in\n{text}");
    }
    // The next start keeps this run as vm.1.log.
    let vm = launcher::start(&bundle, &host).unwrap();
    drop(vm);
    assert!(logs.join("vm.1.log").exists());
    let text = std::fs::read_to_string(logs.join("vm.log")).unwrap();
    assert!(
        text.contains("QEMU was still running: vmcraft ends it"),
        "{text}"
    );
    assert!(text.contains("signal 9"), "{text}");
    // Logs are no bundle content.
    assert!(
        bundle
            .verify_files()
            .unwrap()
            .iter()
            .all(|f| !f.as_str().starts_with(bundle::LOGS_DIR))
    );
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn qemu_errors_are_reported_with_its_log() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| v["cpu"]["model"] = json!("no-such-cpu")),
    );
    match launcher::start(&bundle, &host) {
        Err(LaunchError::Exited { program, log }) => {
            assert_eq!(program, "QEMU");
            assert!(log.contains("no-such-cpu"), "{log}");
        }
        other => panic!("expected QEMU to exit, got {other:?}"),
    }
    assert!(
        std::fs::read_dir(dir.path().join("run")).unwrap().count() <= 1,
        "nothing but the VM's runtime folder"
    );
    // The VM's log says so, with QEMU's own words as an error.
    let text =
        std::fs::read_to_string(bundle.root().join(bundle::LOGS_DIR).join("vm.log")).unwrap();
    assert!(text.contains("vmcraft: the start failed: "), "{text}");
    assert!(text.contains("vmcraft: qemu's error output:"), "{text}");
    assert!(
        text.lines()
            .any(|line| line.contains(" [vm] qemu: ") && line.contains("no-such-cpu")),
        "{text}"
    );
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_newer_machine_version_is_refused_before_starting() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| v["machine"]["version"] = json!("99.0")),
    );
    assert!(matches!(
        launcher::start(&bundle, &host),
        Err(LaunchError::QemuTooOld { .. })
    ));
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_vm_with_a_snapshot_runs_on_the_chain_vmcraft_gives() {
    let dir = TempDir::new().unwrap();
    let (mut bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
        }),
    );
    // A snapshot taken by hand, as `qemu-img create -b` and M1.3 make it.
    let id = uuid::Uuid::from_u128(1);
    let folder = bundle.snapshot_dir(id).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("vm.json"), bundle.spec().to_json().unwrap()).unwrap();
    let disks = bundle.root().join("disks");
    let made = std::process::Command::new(host.qemu_img.as_deref().unwrap())
        .current_dir(&disks)
        .args([
            "create",
            "-q",
            "-f",
            "qcow2",
            "-b",
            "disk0.qcow2",
            "-F",
            "qcow2",
        ])
        .arg("disk0-1.qcow2")
        .status()
        .unwrap();
    assert!(made.success());
    let mut tree = bundle::SnapshotTree::default();
    tree.take(bundle::Snapshot {
        id,
        parent: None,
        name: "Fresh".into(),
        description: String::new(),
        created: 0,
        memory: false,
        devices: engine::cmdline::DEVICE_LAYOUT,
        hyperv: 1,
        qemu: None,
    })
    .unwrap();
    bundle.save_snapshots(&tree).unwrap();
    let mut spec = bundle.spec().clone();
    spec.disks[0].file = spec::BundlePath::new("disks/disk0-1.qcow2").unwrap();
    bundle.save_spec(spec).unwrap();

    let mut vm = launcher::start(&bundle, &host).unwrap();
    let nodes = vm
        .qmp()
        .execute_raw("query-named-block-nodes", json!({}))
        .unwrap();
    let node = |name: &str| {
        nodes
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["node-name"] == name)
            .unwrap_or_else(|| panic!("no node {name}: {nodes}"))
            .clone()
    };
    // With its backing named by vmcraft, QEMU describes the top layer as JSON.
    let top = node("d0");
    assert_eq!(top["ro"], false);
    assert!(
        top["file"]
            .as_str()
            .unwrap()
            .contains("disks/disk0-1.qcow2")
    );
    assert!(
        top["backing_file"]
            .as_str()
            .unwrap()
            .ends_with("disks/disk0.qcow2")
    );
    assert_eq!(top["backing_file_depth"], 1);
    let base = node("d0b1");
    assert_eq!(base["ro"], true, "a snapshot's image is never written");
    assert!(
        base["file"]
            .as_str()
            .unwrap()
            .ends_with("disks/disk0.qcow2")
    );
    assert_eq!(base["backing_file_depth"], 0);
    vm.power_off().unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_running_snapshot_moves_every_disk_onto_its_overlay() {
    let dir = TempDir::new().unwrap();
    let (mut bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
        }),
    );
    let mut vm = launcher::start(&bundle, &host).unwrap();
    let qemu_img = host.qemu_img.as_deref();
    let mut depths = Vec::new();
    for memory in [true, false] {
        let taken = engine::snapshot::take_running(
            &mut bundle,
            &mut vm,
            qemu_img,
            engine::snapshot::NewSnapshot::default(),
            memory,
        )
        .unwrap();
        assert_eq!(taken.warning, None);
        let top = vm.top_node("disk0").unwrap().to_owned();
        assert!(top.starts_with("d0s"), "{top}");
        let nodes = vm
            .qmp()
            .execute_raw("query-named-block-nodes", json!({}))
            .unwrap();
        let node = nodes
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["node-name"] == top.as_str())
            .unwrap()
            .clone();
        assert_eq!(node["ro"], false);
        assert!(
            node["file"]
                .as_str()
                .unwrap()
                .contains(taken.images[0].as_str())
        );
        depths.push(node["backing_file_depth"].as_u64().unwrap());
        let block = vm.qmp().execute_raw("query-block", json!({})).unwrap();
        let device = block
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["inserted"]["node-name"] == top.as_str());
        assert!(device.is_some(), "the disk device now uses {top}: {block}");
    }
    assert_eq!(depths, [1, 2]);
    assert_eq!(vm.status().unwrap().status, RunState::running);
    bundle.verify_files().unwrap();

    // A write after the snapshots lands in the newest overlay; the frozen images keep
    // what they had (nothing: the disk was new).
    let wrote = vm
        .qmp()
        .execute_raw(
            "human-monitor-command",
            json!({"command-line": "qemu-io -d disk0 \"write -P 0xab 0 64k\""}),
        )
        .unwrap();
    assert!(!wrote.as_str().unwrap_or("").contains("rror"), "{wrote}");
    vm.power_off().unwrap();
    let allocated = |image: &str| {
        let out = std::process::Command::new(host.qemu_img.as_deref().unwrap())
            .args(["map", "--output=json", "-U"])
            .arg(bundle.root().join(image))
            .output()
            .unwrap();
        let map: Value = serde_json::from_slice(&out.stdout).unwrap();
        map.as_array()
            .unwrap()
            .iter()
            // New disks have their metadata preallocated: their clusters are there but
            // read as zeros, so only data that isn't zeros counts.
            .any(|extent| {
                extent["start"] == 0
                    && extent["data"] == true
                    && extent["zero"] == false
                    && extent["depth"] == 0
            })
    };
    let bundle = Bundle::open(bundle.root()).unwrap();
    let chain = bundle.disk_chains().unwrap()[0].clone();
    assert!(
        allocated(chain[0].as_str()),
        "the newest overlay has the write"
    );
    for frozen in &chain[1..] {
        assert!(!allocated(frozen.as_str()), "{frozen} is untouched");
    }
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_resumed_vm_has_the_memory_it_was_suspended_with() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
        }),
    );
    let dump = |vm: &mut launcher::RunningVm, name: &str| {
        let file = dir.path().join(name);
        vm.qmp()
            .execute_raw(
                "pmemsave",
                json!({"val": 0, "size": 1 << 20, "filename": file.to_str().unwrap()}),
            )
            .unwrap();
        std::fs::read(file).unwrap()
    };

    let mut vm = launcher::start(&bundle, &host).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    vm.pause().unwrap();
    let before = dump(&mut vm, "before.bin");
    let memory = bundle.prepare_suspend().unwrap();
    vm.save_state(&memory, bundle.spec().memory_mib).unwrap();
    bundle
        .save_suspended(&bundle::SuspendInfo {
            version: bundle::SuspendInfo::VERSION,
            saved: 0,
            qemu: host.qemu_version.unwrap(),
            devices: engine::cmdline::DEVICE_LAYOUT,
            hyperv: 1,
        })
        .unwrap();
    vm.power_off().unwrap();

    assert!(matches!(
        launcher::start(&bundle, &host),
        Err(LaunchError::Suspended)
    ));
    let mut vm = launcher::resume(&bundle, &host).unwrap();
    assert!(
        !vm.status().unwrap().running,
        "resume leaves the guest paused"
    );
    let after = dump(&mut vm, "after.bin");
    assert!(before == after, "the guest's memory is back as it was");
    vm.cont().unwrap();
    assert!(vm.status().unwrap().running);
    vm.power_off().unwrap();

    // The control: a cold start has different memory, so the comparison above means
    // the state was loaded, not that every boot looks alike.
    bundle.discard_suspended().unwrap();
    let mut vm = launcher::start(&bundle, &host).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    vm.pause().unwrap();
    let cold = dump(&mut vm, "cold.bin");
    assert!(
        cold != before,
        "a fresh boot doesn't reproduce the saved memory"
    );
    vm.power_off().unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn reverting_to_a_snapshot_with_memory_brings_the_memory_back() {
    let dir = TempDir::new().unwrap();
    let (mut bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
        }),
    );
    let dump = |vm: &mut launcher::RunningVm, name: &str| {
        let file = dir.path().join(name);
        vm.qmp()
            .execute_raw(
                "pmemsave",
                json!({"val": 0, "size": 1 << 20, "filename": file.to_str().unwrap()}),
            )
            .unwrap();
        std::fs::read(file).unwrap()
    };
    let qemu_img = host.qemu_img.as_deref();

    let mut vm = launcher::start(&bundle, &host).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    vm.pause().unwrap();
    let at_snapshot = dump(&mut vm, "snapshot.bin");
    // Paused when taken, so it stays paused and the memory saved is the dump's.
    let taken = engine::snapshot::take_running(
        &mut bundle,
        &mut vm,
        qemu_img,
        engine::snapshot::NewSnapshot::default(),
        true,
    )
    .unwrap();
    vm.cont().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    vm.power_off().unwrap();

    // The QEMU that saved the memory is recorded: an older one doesn't load it, and
    // the VM is left shut down at the snapshot's disks.
    assert_eq!(taken.snapshot.qemu, host.qemu_version);
    let reverted =
        engine::snapshot::revert(&mut bundle, qemu_img, taken.snapshot.id, Some((1, 0))).unwrap();
    assert_eq!(reverted.memory, None);
    assert_eq!(reverted.memory_saved_by_newer, host.qemu_version);

    let reverted =
        engine::snapshot::revert(&mut bundle, qemu_img, taken.snapshot.id, host.qemu_version)
            .unwrap();
    assert_eq!(reverted.memory_saved_by_newer, None);
    let memory = reverted.memory.expect("the snapshot saved memory");
    assert_eq!(reverted.snapshot.hyperv, engine::cmdline::HYPERV_SET);
    // The running VM's layout is recorded: this one started afresh, so the newest.
    assert_eq!(reverted.snapshot.devices, engine::cmdline::DEVICE_LAYOUT);
    let saved = launcher::Saved {
        hyperv: reverted.snapshot.hyperv,
        layout: reverted.snapshot.devices,
    };
    let mut vm = launcher::start_from_state(&bundle, &host, &memory, saved).unwrap();
    assert!(dump(&mut vm, "reverted.bin") == at_snapshot);
    vm.cont().unwrap();
    assert!(vm.status().unwrap().running);
    vm.power_off().unwrap();

    // The snapshot's memory stays, for the next revert.
    assert!(memory.exists());
    let reverted =
        engine::snapshot::revert(&mut bundle, qemu_img, taken.snapshot.id, None).unwrap();
    let memory = reverted.memory.unwrap();
    let mut vm = launcher::start_from_state(&bundle, &host, &memory, saved).unwrap();
    assert!(dump(&mut vm, "again.bin") == at_snapshot);
    vm.power_off().unwrap();
    bundle.verify_files().unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn every_vm_has_a_guest_agent_port_that_waits_for_the_guest() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
        }),
    );
    let mut vm = launcher::start(&bundle, &host).unwrap();
    // The guest has no OS, so nothing opens the port: QEMU says so without asking it...
    assert!(!vm.agent_connected().unwrap());
    // ...and a session gives up after its timeout instead of hanging.
    let started = std::time::Instant::now();
    let error = vm.guest_agent(Duration::from_millis(500)).unwrap_err();
    assert!(
        matches!(error, LaunchError::Agent(qmp::ga::GaError::NoAnswer)),
        "{error:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    // The VM still runs, and the port can be tried again.
    assert!(vm.status().unwrap().running);
    assert!(vm.guest_agent(Duration::from_millis(100)).is_err());
    vm.power_off().unwrap();
}

#[test]
fn a_state_saved_with_other_devices_is_not_loaded() {
    let dir = TempDir::new().unwrap();
    let bundle = Bundle::create(&dir.path().join("Old.vmcraft"), small_spec(|_| {})).unwrap();
    std::fs::write(bundle.prepare_suspend().unwrap(), b"state").unwrap();
    bundle
        .save_suspended(&bundle::SuspendInfo {
            version: bundle::SuspendInfo::VERSION,
            saved: 0,
            qemu: (8, 2),
            devices: 1,
            hyperv: 1,
        })
        .unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    assert!(matches!(
        launcher::resume(&bundle, &host),
        Err(LaunchError::OtherDevices)
    ));
}

/// A TCP port on 127.0.0.1 that nothing listens on right now.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn bound(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_err()
}

/// A BIOS Linux VM whose NAT adapter forwards `port` on 127.0.0.1 to 22.
fn forwarding_spec(port: u16) -> VmSpec {
    small_spec(|v| {
        v["firmware"] = json!({"type": "bios"});
        v["tpm"] = json!(false);
        v["guest"] = json!({"family": "linux"});
        v["nics"][0]["network"] = json!({"mode": "nat", "forwards": [
            {"protocol": "tcp", "host_port": port, "guest_port": 22}
        ]});
    })
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn nat_forwards_listen_while_the_vm_runs() {
    let dir = TempDir::new().unwrap();
    let port = free_port();
    let (bundle, host) = setup(&dir, forwarding_spec(port));
    let vm = launcher::start(&bundle, &host).unwrap();
    assert!(bound(port), "QEMU listens on the forwarded port");
    vm.power_off().unwrap();
    assert!(!bound(port), "and lets it go with the VM");
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_busy_forwarded_port_is_reported_and_nothing_is_left_running() {
    let dir = TempDir::new().unwrap();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let (bundle, host) = setup(&dir, forwarding_spec(port));
    let error = launcher::start(&bundle, &host).unwrap_err();
    assert!(
        error.to_string().contains(&port.to_string()),
        "the error names the port: {error}"
    );
    // Nothing stays behind: the VM starts once the port is free.
    drop(taken);
    let vm = launcher::start(&bundle, &host).unwrap();
    vm.power_off().unwrap();
}

#[test]
#[ignore = "needs QEMU and its iPXE boot ROMs; run with --ignored"]
fn a_vm_on_a_private_network_gets_an_address_from_the_switch() {
    use engine::switches::Switches;
    use net::{Mode, Network, Networks, Subnet};

    let dir = TempDir::new().unwrap();
    // A BIOS VM with an empty disk: the firmware finds nothing to boot and tries the
    // network, so the adapter's iPXE ROM asks for an address, as a guest would.
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
            v["nics"][0]["network"] = json!({"mode": "private", "network": "lab"});
        }),
    );
    Networks::update(&host.networks, |networks| {
        networks.add(Network {
            name: "lab".into(),
            mode: Mode::Private,
            subnet: Some(Subnet::new(std::net::Ipv4Addr::new(10, 42, 0, 0), 24)?),
            dhcp: true,
            host_adapter: None,
        })
    })
    .unwrap();
    let mut switches = Switches::default();
    switches.ensure(&host, bundle.spec()).unwrap();
    let vm = launcher::start(&bundle, &host).unwrap();

    let switch = switches.get("lab").unwrap();
    let mac = bundle.spec().nics[0].mac.to_string();
    let start = std::time::Instant::now();
    let lease = loop {
        if let Some(lease) = switch
            .leases()
            .into_iter()
            .find(|l| l.mac == mac && l.bound)
        {
            break lease;
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "no address acknowledged; leases: {:?}",
            switch.leases()
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(lease.ip, std::net::Ipv4Addr::new(10, 42, 0, 2));
    assert_eq!(switch.ports(), 1, "QEMU is connected");
    vm.power_off().unwrap();
    assert_eq!(
        switch::load_leases(&host.leases_path("lab")),
        switch.leases(),
        "the lease is saved"
    );
}

/// An unattended install's answer disk is attached read-only from the runtime folder
/// and goes with it; on the first boot only, a second QMP client presses keys.
#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn an_install_gets_its_answer_disk_and_first_boot_key_presses() {
    use engine::windows_install;
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let (bundle, mut host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
        }),
    );
    host.secrets = engine::host::Secrets::Folder(dir.path().join("secrets"));
    let choices = windows_install::Choices {
        user: Some("tester".into()),
        ..Default::default()
    };
    windows_install::begin(&host, &bundle, &choices, None).unwrap();

    let keys_connected = |vm: &mut launcher::RunningVm| {
        let chardevs = vm.qmp().execute_raw("query-chardev", json!({})).unwrap();
        chardevs
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["label"] == "keys")
            .map(|c| !c["filename"].as_str().unwrap().starts_with("disconnected"))
    };

    let mut vm = launcher::start(&bundle, &host).unwrap();
    let iso = vm.runtime_dir().join("answers.iso");
    let mode = std::fs::metadata(&iso).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let blocks = vm.qmp().execute_raw("query-block", json!({})).unwrap();
    let answers = blocks
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["qdev"] == "answer_cd")
        .unwrap_or_else(|| panic!("{blocks}"));
    assert_eq!(answers["inserted"]["file"], iso.to_str().unwrap());
    assert_eq!(answers["inserted"]["ro"], true);
    // The key-pressing client connects within moments.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while keys_connected(&mut vm) != Some(true) {
        assert!(std::time::Instant::now() < deadline, "no key presses");
        std::thread::sleep(Duration::from_millis(100));
    }
    let runtime = vm.runtime_dir().to_path_buf();
    vm.power_off().unwrap();
    assert!(
        !runtime.exists(),
        "the answer disk goes with the runtime folder"
    );

    // Later starts: the disk again (Setup reboots into Windows), no key presses.
    windows_install::first_boot_done(&bundle).unwrap();
    let mut vm = launcher::start(&bundle, &host).unwrap();
    assert!(vm.runtime_dir().join("answers.iso").exists());
    assert_eq!(keys_connected(&mut vm), None);
    vm.power_off().unwrap();

    // Once it ended and was wrapped up: no answer disk.
    windows_install::record_outcome(&bundle, &windows_install::Progress::Done).unwrap();
    let mut bundle = bundle;
    assert!(windows_install::finish(&host, &mut bundle).unwrap());
    let mut vm = launcher::start(&bundle, &host).unwrap();
    assert!(!vm.runtime_dir().join("answers.iso").exists());
    let blocks = vm.qmp().execute_raw("query-block", json!({})).unwrap();
    assert!(!blocks.to_string().contains("answer_cd"), "{blocks}");
    vm.power_off().unwrap();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn isolated_vms_hold_their_cores_until_they_stop() {
    let report = isolation::Report::read(&isolation::Roots::host());
    let spare = report.cores.len().saturating_sub(1);
    if spare == 0 {
        eprintln!("skipped: this host has one core");
        return;
    }
    let threads = report.cores.first().map_or(1, |core| core.threads.len());
    let dir = TempDir::new().unwrap();
    // The first VM takes every core the host can spare; the second needs one more.
    let wide = u32::try_from(spare * threads).unwrap();
    let isolated = |count: u32| {
        small_spec(move |v| {
            v["id"] = json!(uuid::Uuid::new_v4());
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
            v["cpu"] = json!({"count": count, "model": "max"});
            v["isolation"] = json!({"dedicated_cores": true});
        })
    };
    let (first, host) = setup(&dir, isolated(wide));
    let second = Bundle::create(&dir.path().join("second.vmcraft"), isolated(1)).unwrap();
    let disk = second.path_of(&second.spec().disks[0].file);
    create_disk(host.qemu_img.as_deref().unwrap(), &disk, 64 << 20).unwrap();

    let vm = launcher::start(&first, &host).unwrap();
    let held = engine::isolation::held(&host.runtime_root, None);
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].cores.len(), spare);
    assert_eq!(vm.hold(), Some(&held[0]));

    match launcher::start(&second, &host) {
        Err(LaunchError::Isolation(why)) => {
            assert!(why.contains("one always stays with this computer"), "{why}");
        }
        Err(other) => panic!("refused for another reason: {other}"),
        Ok(_) => panic!("the second VM started on cores the first holds"),
    }

    vm.power_off().unwrap();
    assert!(engine::isolation::held(&host.runtime_root, None).is_empty());
    let vm = launcher::start(&second, &host).unwrap();
    assert_eq!(vm.hold().unwrap().cores.len(), 1);
    vm.power_off().unwrap();
}

/// Each of QEMU's threads and the host CPUs it may run on (`Cpus_allowed_list`).
fn affinities(pid: u32) -> Vec<(u32, Vec<u32>)> {
    let mut threads: Vec<(u32, Vec<u32>)> = std::fs::read_dir(format!("/proc/{pid}/task"))
        .unwrap()
        .flatten()
        .filter_map(|task| {
            let tid: u32 = task.file_name().to_str()?.parse().ok()?;
            let status = std::fs::read_to_string(task.path().join("status")).ok()?;
            let list = status
                .lines()
                .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))?;
            Some((tid, isolation::parse_cpulist(list)?))
        })
        .collect();
    threads.sort_unstable();
    threads
}

fn vcpu_tids(vm: &mut launcher::RunningVm) -> Vec<u32> {
    let reply = vm.qmp().execute_raw("query-cpus-fast", json!({})).unwrap();
    engine::isolation::pin::vcpu_threads(&reply)
        .unwrap()
        .into_iter()
        .map(|(_, tid)| tid)
        .collect()
}

/// Every virtual CPU on its own held thread, every other thread on the emulator core.
fn assert_pinned(vm: &mut launcher::RunningVm) {
    let hold = vm.hold().unwrap().clone();
    let held: Vec<u32> = hold.cores.concat();
    let emulator = hold.emulator.clone().unwrap();
    let vcpus = vcpu_tids(vm);
    let threads = affinities(vm.pid());
    let mut seen = Vec::new();
    for (tid, cpus) in &threads {
        if let Some(index) = vcpus.iter().position(|v| v == tid) {
            assert_eq!(cpus, &[held[index]], "virtual CPU {index}");
            seen.push(cpus[0]);
        } else {
            let name = std::fs::read_to_string(format!("/proc/{}/task/{tid}/comm", vm.pid()))
                .unwrap_or_default();
            assert_eq!(cpus, &emulator, "QEMU thread {tid} ({})", name.trim());
        }
    }
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(
        seen.len(),
        vcpus.len(),
        "no two virtual CPUs share a host CPU"
    );
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn an_isolated_vm_runs_on_its_own_cores_and_is_pinned_again_when_resumed() {
    let report = isolation::Report::read(&isolation::Roots::host());
    // Two virtual CPUs (one or two cores) and QEMU's core, one core left to the host.
    let threads = report.cores.first().map_or(1, |core| core.threads.len());
    if report.cores.len() < 2 + 2usize.div_ceil(threads) {
        eprintln!("skipped: this host has too few cores");
        return;
    }
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
            v["cpu"] = json!({"count": 2, "model": "max"});
            v["isolation"] = json!({"dedicated_cores": true, "emulator_core": true});
        }),
    );
    let mut vm = launcher::start(&bundle, &host).unwrap();
    assert!(vm.status().unwrap().running, "let run once pinned");
    // KVM's worker appears once a virtual CPU has run, pinned as that CPU; the engine's
    // look between commands moves it.
    std::thread::sleep(Duration::from_millis(300));
    vm.repin(Path::new("/proc"));
    assert_pinned(&mut vm);
    // The VM's log says where each went.
    let log = std::fs::read_to_string(
        bundle
            .root()
            .join(bundle::LOGS_DIR)
            .join(engine::vm_log::FILE),
    )
    .unwrap();
    assert!(log.contains("virtual CPU 1 pinned to host CPU"), "{log}");

    // Suspended and resumed: pinned again before the guest runs.
    vm.pause().unwrap();
    let memory = bundle.prepare_suspend().unwrap();
    vm.save_state(&memory, bundle.spec().memory_mib).unwrap();
    bundle
        .save_suspended(&bundle::SuspendInfo {
            version: bundle::SuspendInfo::VERSION,
            saved: 0,
            qemu: host.qemu_version.unwrap(),
            devices: engine::cmdline::DEVICE_LAYOUT,
            hyperv: 1,
        })
        .unwrap();
    vm.power_off().unwrap();
    let mut vm = launcher::resume(&bundle, &host).unwrap();
    assert!(
        !vm.status().unwrap().running,
        "a resumed VM waits for its caller"
    );
    assert_pinned(&mut vm);
    vm.cont().unwrap();
    assert!(vm.status().unwrap().running);
    std::thread::sleep(Duration::from_millis(300));
    vm.repin(Path::new("/proc"));
    assert_pinned(&mut vm);
    vm.power_off().unwrap();
}

/// The host's free 2 MiB pages (`HugePages_Free` counts the default size, 2 MiB here).
fn free_2m_pages() -> u64 {
    std::fs::read_to_string("/sys/kernel/mm/hugepages/hugepages-2048kB/free_hugepages")
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

#[test]
#[ignore = "needs QEMU and 256 free 2 MiB huge pages; run with --ignored"]
fn a_vm_in_huge_pages_takes_them_up_front_and_frees_them_when_it_stops() {
    let before = free_2m_pages();
    if before < 256 {
        eprintln!(
            "skipped: 256 free 2 MiB huge pages are needed and {before} are free (an administrator can reserve them with: sysctl vm.nr_hugepages=256)"
        );
        return;
    }
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
            v["isolation"] = json!({"huge_pages": "2m"});
        }),
    );
    let vm = launcher::start(&bundle, &host).unwrap();
    assert_eq!(vm.hold().unwrap().huge_pages.unwrap().count, 256);
    // Taken up front: all 512 MiB at once, before the guest touches them.
    assert_eq!(free_2m_pages(), before - 256);
    vm.power_off().unwrap();
    assert_eq!(free_2m_pages(), before);
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_limited_disk_goes_through_a_throttle_group_and_takes_a_live_snapshot() {
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
            v["disks"][0]["limits"] = json!({"iops": 500, "mib_per_sec": 40});
        }),
    );
    let mut vm = launcher::start(&bundle, &host).unwrap();
    let limits = vm
        .qmp()
        .execute_raw("qom-get", json!({"path": "d0tg", "property": "limits"}))
        .unwrap();
    assert_eq!(limits["iops-total"], 500);
    assert_eq!(limits["bps-total"], 40 * 1024 * 1024);
    let nodes = vm
        .qmp()
        .execute_raw("query-named-block-nodes", json!({"flat": true}))
        .unwrap();
    let filter = nodes
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["node-name"] == "d0t")
        .unwrap();
    assert_eq!(filter["drv"], "throttle");
    // A live snapshot's overlay goes under the filter, on the image's node.
    let overlay = dir.path().join("overlay.qcow2");
    create_disk(host.qemu_img.as_deref().unwrap(), &overlay, 64 << 20).unwrap();
    vm.qmp()
        .execute_raw(
            "blockdev-add",
            json!({"driver": "qcow2", "node-name": "s1", "backing": null,
                   "file": {"driver": "file", "filename": overlay.to_str().unwrap()}}),
        )
        .unwrap();
    vm.qmp()
        .execute_raw(
            "transaction",
            json!({"actions": [{"type": "blockdev-snapshot",
                                "data": {"node": "d0", "overlay": "s1"}}]}),
        )
        .unwrap();
    let nodes = vm
        .qmp()
        .execute_raw("query-named-block-nodes", json!({"flat": true}))
        .unwrap();
    let filter = nodes
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["node-name"] == "d0t")
        .unwrap();
    let file = filter["file"].as_str().unwrap();
    assert!(
        file.contains(overlay.to_str().unwrap()),
        "the filter reads the overlay now: {file}"
    );
    vm.power_off().unwrap();
}

/// Set inside the transient service the cgroup test runs itself in.
const IN_SERVICE: &str = "VMCRAFT_TEST_IN_SERVICE";

#[test]
#[ignore = "needs QEMU and the user's systemd manager; run with --ignored"]
fn a_vm_runs_in_a_cgroup_of_its_own_with_its_cpu_weight_and_limit() {
    const NAME: &str = "a_vm_runs_in_a_cgroup_of_its_own_with_its_cpu_weight_and_limit";
    if std::env::var_os(IN_SERVICE).is_none() {
        // Run again in a transient service with Delegate=yes, as the agent's service is.
        let manager = std::process::Command::new("systemd-run")
            .args(["--user", "--quiet", "--wait", "--collect", "true"])
            .status();
        if !manager.is_ok_and(|status| status.success()) {
            eprintln!("skipped: no systemd user manager to run a delegated service in");
            return;
        }
        let path = std::env::var("PATH").unwrap_or_default();
        let output = std::process::Command::new("systemd-run")
            .args([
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
                "-E",
                &format!("PATH={path}"),
            ])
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
        assert!(output.status.success(), "{text}");
        assert!(text.contains("1 passed"), "{text}");
        return;
    }

    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
            v["isolation"] = json!({"cpu_weight": 300, "cpu_limit_percent": 50});
        }),
    );
    let id = bundle.spec().id;
    let vm = launcher::start(&bundle, &host).unwrap();
    let cgroup_of = |pid: &str| {
        let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
        text.trim().strip_prefix("0::").unwrap().to_owned()
    };
    let group = cgroup_of(&vm.pid().to_string());
    assert!(group.ends_with(&format!("/vm-{id}")), "{group}");
    let folder = Path::new("/sys/fs/cgroup").join(group.trim_start_matches('/'));
    let read = |file: &str| std::fs::read_to_string(folder.join(file)).unwrap();
    assert_eq!(read("cpu.weight").trim(), "300");
    assert_eq!(read("cpu.max").trim(), "50000 100000");
    // This process left the unit's own group for a leaf, so the unit could hand its
    // children the cpu controller.
    let me = cgroup_of("self");
    assert!(me.ends_with("/agent"), "{me}");
    vm.power_off().unwrap();
    assert!(!folder.exists(), "the VM's group goes when it stops");
}

#[test]
#[ignore = "needs QEMU, resctrl and the installed helper; run with --ignored"]
fn an_isolated_vm_gets_a_cache_group_of_its_own_until_it_stops() {
    let report = isolation::Report::read(&isolation::Roots::host());
    let Some(mount) = report.resctrl.mounted.clone() else {
        eprintln!("skipped: this host has no resctrl mounted (Intel RDT or AMD QoS)");
        return;
    };
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
            v["isolation"] = json!({"dedicated_cores": true, "cache_share": true});
        }),
    );
    let ready = engine::isolation::cache::status(&host.netd_socket);
    if !ready.is_ok_and(|status| status["allowed"] == true) {
        eprintln!(
            "skipped: the installed helper doesn't allow cache shares yet (install the system components, then allow them)"
        );
        return;
    }
    let vm = launcher::start(&bundle, &host).unwrap();
    let group = Path::new(&mount).join(format!(
        "{}-{}",
        vm_core::branding::DIR_NAME,
        bundle.spec().id
    ));
    let tasks = std::fs::read_to_string(group.join("tasks")).unwrap();
    assert!(
        tasks.lines().any(|task| task == vm.pid().to_string()),
        "QEMU is in its group: {tasks}"
    );
    vm.power_off().unwrap();
    assert!(!group.exists(), "the group goes when the VM stops");
}

#[test]
#[ignore = "needs QEMU and the installed helper with host cores turned on; run with --ignored"]
fn an_isolated_vm_moves_to_its_scope_and_the_host_keeps_the_other_cores() {
    let report = isolation::Report::read(&isolation::Roots::host());
    if report.cores.len() < 3 {
        eprintln!("skipped: this host has too few cores");
        return;
    }
    let dir = TempDir::new().unwrap();
    let (bundle, host) = setup(
        &dir,
        small_spec(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
            v["guest"] = json!({"family": "linux"});
            v["isolation"] = json!({"dedicated_cores": true});
        }),
    );
    let on = engine::isolation::host_cores::status(&host.netd_socket);
    if !on.is_ok_and(|status| status["enabled"] == true) {
        eprintln!(
            "skipped: the installed helper doesn't keep the host off VMs' cores (install the system components, then turn it on with host.keep-host-off-cores)"
        );
        return;
    }
    let vm = launcher::start(&bundle, &host).unwrap();
    let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", vm.pid())).unwrap();
    let slice = format!("/{}.slice/", vm_core::branding::DIR_NAME);
    assert!(cgroup.contains(&slice), "QEMU left user.slice: {cgroup}");
    let held: Vec<u32> = vm.hold().unwrap().cores.concat();
    let user = std::fs::read_to_string("/sys/fs/cgroup/user.slice/cpuset.cpus").unwrap();
    let user = isolation::parse_cpulist(user.trim()).unwrap_or_default();
    assert!(
        held.iter().all(|cpu| !user.contains(cpu)),
        "user.slice keeps off {held:?}: {user:?}"
    );
    vm.power_off().unwrap();
    let user = std::fs::read_to_string("/sys/fs/cgroup/user.slice/cpuset.cpus").unwrap();
    assert!(user.trim().is_empty(), "the limit is lifted: {user}");
}
