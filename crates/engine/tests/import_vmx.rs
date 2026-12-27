//! Importing a VM another program keeps in a `.vmx` folder (M7.5b): `vm.vmx-info`
//! describes it, `vm.import-vmx` brings it in as a job, every disk checked with the
//! disks it is based on and converted as the guest sees it now, the original only read
//! and nothing left behind when it fails.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use bundle::Bundle;
use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use engine::jobs::State;
use serde_json::{Map, Value, json};
use spec::{DiskBus, GuestFamily, NicModel};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    vms: PathBuf,
}

impl Lab {
    fn on(dir: TempDir, mut host: Host) -> Self {
        host.runtime_root = dir.path().join("run");
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.logs = dir.path().join("logs");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        let vms = dir.path().join("vms");
        host.vm_folder = vms.clone();
        Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
            vms,
        }
    }

    fn offline() -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::empty(dir.path().join("run"));
        host.qemu_version = Some((8, 2));
        Self::on(dir, host)
    }

    fn real() -> Self {
        let dir = TempDir::new().unwrap();
        Self::on(dir, Host::detect())
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    /// Runs `vm.import-vmx` to its end: the job's result, or why it failed.
    fn import(&mut self, source: &Path, extra: Value) -> Result<Value, String> {
        let mut arguments = json!({"source": source});
        arguments.as_object_mut().unwrap().extend(args(extra));
        let started = self
            .run("vm.import-vmx", arguments)
            .map_err(|e| e.to_string())?;
        let id = started["job"].as_u64().unwrap();
        let job = self.engine.jobs().get(id).unwrap();
        let until = Instant::now() + Duration::from_secs(1800);
        while matches!(job.state(), State::Running { .. }) {
            assert!(Instant::now() < until, "the import took too long");
            std::thread::sleep(Duration::from_millis(50));
        }
        self.engine.settle_jobs();
        match self.engine.jobs().get(id).unwrap().state() {
            State::Done(result) => Ok(result),
            State::Failed(why) => Err(why),
            other => panic!("the import ended {other:?}"),
        }
    }

    fn library_len(&self) -> usize {
        let text = fs::read_to_string(self.dir.path().join("library.json")).unwrap_or_default();
        let value: Value = serde_json::from_str(&text).unwrap_or(json!({}));
        value["vms"].as_array().map_or(0, Vec::len)
    }

    fn nothing_half_done(&self) {
        let Ok(entries) = fs::read_dir(&self.vms) else {
            return;
        };
        for entry in entries {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(".importing-"), "left behind: {name}");
        }
    }
}

const DISKLESS: &str = r#"displayName = "Rescue"
guestOS = "debian12-64"
numvcpus = "2"
memsize = "1024"
firmware = "efi"
ethernet0.present = "TRUE"
ethernet0.virtualDev = "vmxnet3"
ethernet0.generatedAddress = "00:0c:29:aa:bb:cc"
sata0.present = "TRUE"
sata0:0.present = "TRUE"
sata0:0.deviceType = "cdrom-image"
sata0:0.fileName = "/isos/rescue.iso"
"#;

/// A VM folder holding `vmx` as `<name>.vmx`.
fn vm_folder(lab: &Lab, name: &str, vmx: &str) -> PathBuf {
    let folder = lab.dir.path().join("other").join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(format!("{name}.vmx")), vmx).unwrap();
    folder
}

#[test]
fn a_diskless_vm_is_described_then_imported_into_the_library() {
    let mut lab = Lab::offline();
    let folder = vm_folder(&lab, "Rescue", DISKLESS);
    let info = lab.run("vm.vmx-info", json!({"source": folder})).unwrap();
    assert_eq!(info["name"], "Rescue");
    assert_eq!(info["guest"], "linux");
    assert_eq!(info["disks"], 0);
    assert_eq!(info["adapters"], 1);
    let result = lab.import(&folder, json!({"keep-macs": true})).unwrap();
    let root = PathBuf::from(result["bundle"].as_str().unwrap());
    let spec = Bundle::open(&root).unwrap().spec().clone();
    assert_eq!(spec.name, "Rescue");
    assert_eq!(spec.guest.family, GuestFamily::Linux);
    assert_eq!(spec.memory_mib, 1024);
    assert_eq!(spec.nics[0].model, NicModel::VirtioNet);
    assert_eq!(spec.nics[0].mac.to_string(), "00:0c:29:aa:bb:cc");
    assert_eq!(
        spec.cdroms[0].image, None,
        "the original's ISO stays behind"
    );
    assert!(root.starts_with(&lab.vms));
    assert_eq!(lab.library_len(), 1);
    // The original is untouched.
    assert_eq!(
        fs::read_to_string(folder.join("Rescue.vmx")).unwrap(),
        DISKLESS
    );
    lab.nothing_half_done();
}

#[test]
fn refused_vms_leave_nothing() {
    let mut lab = Lab::offline();
    let encrypted = vm_folder(
        &lab,
        "Locked",
        &format!("{DISKLESS}encryption.keySafe = \"x\"\n"),
    );
    let err = lab
        .run("vm.vmx-info", json!({"source": encrypted}))
        .unwrap_err();
    assert!(err.to_string().contains("encrypted"), "{err}");
    let err = lab.import(&encrypted, json!({})).unwrap_err();
    assert!(err.contains("encrypted"), "{err}");
    let outside = vm_folder(
        &lab,
        "Outside",
        &format!(
            "{DISKLESS}scsi0.present = \"TRUE\"\nscsi0:0.present = \"TRUE\"\nscsi0:0.fileName = \"/etc/passwd\"\n"
        ),
    );
    let err = lab
        .run("vm.vmx-info", json!({"source": outside}))
        .unwrap_err();
    assert!(
        err.to_string().contains("isn't in the VM's folder"),
        "{err}"
    );
    let err = lab
        .run("vm.import-vmx", json!({"source": "relative.vmx"}))
        .unwrap_err();
    assert!(err.to_string().contains("absolute"), "{err}");
    assert_eq!(lab.library_len(), 0);
    lab.nothing_half_done();
}

fn qemu_img(dir: &Path, arguments: &[&str]) {
    let status = Command::new("qemu-img")
        .current_dir(dir)
        .args(arguments)
        .status()
        .unwrap();
    assert!(status.success(), "qemu-img {arguments:?}");
}

fn qemu_io(dir: &Path, file: &str, command: &str) {
    let status = Command::new("qemu-io")
        .current_dir(dir)
        .args(["-f", "vmdk", "-c", command, file])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "qemu-io {command}");
}

/// A Windows VM folder with a split disk on paravirtual SCSI and a snapshot's delta on
/// it, each holding recognisable bytes.
fn split_with_snapshot(lab: &Lab) -> PathBuf {
    let folder = lab.dir.path().join("other").join("Win");
    fs::create_dir_all(&folder).unwrap();
    qemu_img(
        &folder,
        &[
            "create",
            "-q",
            "-f",
            "vmdk",
            "-o",
            "subformat=twoGbMaxExtentSparse",
            "Win.vmdk",
            "64M",
        ],
    );
    qemu_io(&folder, "Win.vmdk", "write -P 0x11 0 1M");
    qemu_img(
        &folder,
        &[
            "create",
            "-q",
            "-f",
            "vmdk",
            "-b",
            "Win.vmdk",
            "-F",
            "vmdk",
            "Win-000001.vmdk",
        ],
    );
    qemu_io(&folder, "Win-000001.vmdk", "write -P 0x22 1M 1M");
    fs::write(
        folder.join("Win.vmx"),
        "displayName = \"Win\"\nguestOS = \"windows2019srv-64\"\nmemsize = \"2048\"\n\
         scsi0.present = \"TRUE\"\nscsi0.virtualDev = \"pvscsi\"\nscsi0:0.present = \"TRUE\"\nscsi0:0.fileName = \"Win-000001.vmdk\"\n\
         ethernet0.present = \"TRUE\"\nethernet0.virtualDev = \"vmxnet3\"\n",
    )
    .unwrap();
    fs::write(folder.join("Win.vmsd"), "snapshot.numSnapshots = \"1\"\n").unwrap();
    folder
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn a_split_disk_with_a_snapshot_comes_across_as_it_is_now() {
    let mut lab = Lab::real();
    let folder = split_with_snapshot(&lab);
    let before: Vec<(String, Vec<u8>)> = fs::read_dir(&folder)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().to_string_lossy().into_owned(),
                fs::read(e.path()).unwrap(),
            )
        })
        .collect();
    let info = lab
        .run("vm.vmx-info", json!({"source": folder.join("Win.vmx")}))
        .unwrap();
    let rows = info["rows"].to_string();
    assert!(rows.contains("merged in"), "{rows}");
    assert!(rows.contains("1 snapshot stays behind"), "{rows}");
    let result = lab.import(&folder, json!({})).unwrap();
    let root = PathBuf::from(result["bundle"].as_str().unwrap());
    let spec = Bundle::open(&root).unwrap().spec().clone();
    assert_eq!(spec.disks[0].bus, DiskBus::Pvscsi);
    assert_eq!(spec.nics[0].model, NicModel::Vmxnet3);
    let disk = root.join("disks/disk0.qcow2");
    // The guest sees what the delta and its base together held.
    let compare = Command::new("qemu-img")
        .current_dir(&folder)
        .args([
            "compare",
            "-q",
            "-f",
            "vmdk",
            "-F",
            "qcow2",
            "Win-000001.vmdk",
        ])
        .arg(&disk)
        .status()
        .unwrap();
    assert!(compare.success(), "the imported disk differs");
    let info = Command::new("qemu-img")
        .args(["info", "--output=json"])
        .arg(&disk)
        .output()
        .unwrap();
    let info: Value = serde_json::from_slice(&info.stdout).unwrap();
    assert!(info.get("backing-filename").is_none(), "{info}");
    // The original folder is exactly as it was.
    for (name, bytes) in &before {
        assert_eq!(
            &fs::read(folder.join(name)).unwrap(),
            bytes,
            "{name} changed"
        );
    }
    assert_eq!(fs::read_dir(&folder).unwrap().count(), before.len());
    lab.nothing_half_done();
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn a_disk_that_reads_other_files_is_refused() {
    let mut lab = Lab::real();
    let folder = split_with_snapshot(&lab);
    // A delta whose parent is named by a full path: refused before qemu-img reads it.
    fs::remove_file(folder.join("Win-000001.vmdk")).unwrap();
    let base = folder.join("Win.vmdk");
    qemu_img(
        &folder,
        &[
            "create",
            "-q",
            "-f",
            "vmdk",
            "-b",
            base.to_str().unwrap(),
            "-F",
            "vmdk",
            "Win-000001.vmdk",
        ],
    );
    let err = lab.import(&folder, json!({})).unwrap_err();
    assert!(err.contains("outside the VM's folder"), "{err}");
    assert_eq!(lab.library_len(), 0);
    lab.nothing_half_done();
}

#[test]
#[ignore = "needs QEMU, KVM and a shut-down Linux VM's .vmx folder in VMCRAFT_TEST_VMX; run with --ignored"]
fn another_program_s_linux_vm_imports_and_boots() {
    let Some(source) = std::env::var_os("VMCRAFT_TEST_VMX").map(PathBuf::from) else {
        eprintln!("VMCRAFT_TEST_VMX is not set: skipped");
        return;
    };
    let mut lab = Lab::real();
    let info = lab.run("vm.vmx-info", json!({"source": source})).unwrap();
    eprintln!("{info:#}");
    let result = lab.import(&source, json!({})).unwrap();
    assert_eq!(result["starts"], true, "{result}");
    let root = PathBuf::from(result["bundle"].as_str().unwrap());
    let spec = Bundle::open(&root).unwrap().spec().clone();
    assert!(!spec.disks.is_empty());
    if spec.guest.family != GuestFamily::Linux {
        eprintln!("not a Linux guest: imported, not booted");
        return;
    }
    lab.run("vm.power-on", json!({"bundle": root})).unwrap();
    // A guest that booted from its disk to its init system answers the ACPI power
    // button by shutting itself down; firmware, a boot loader or an emergency shell
    // stuck without its disk don't.
    // The button is pressed every 20 seconds from the first minute, in case the guest
    // wasn't listening yet.
    std::thread::sleep(Duration::from_secs(60));
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut pressed = Instant::now() - Duration::from_secs(60);
    let mut unanswered = 0;
    let stopped = loop {
        // A busy computer may keep QEMU from answering one question: asked again.
        match lab.run("vm.status", json!({"bundle": root})) {
            Ok(status) if status["running"] == false => break true,
            Ok(_) => unanswered = 0,
            Err(why) => {
                unanswered += 1;
                eprintln!("vm.status: {why}");
                assert!(unanswered < 5, "QEMU stopped answering: {}", vm_log(&root));
            }
        }
        if Instant::now() > deadline {
            break false;
        }
        if pressed.elapsed() > Duration::from_secs(20) {
            let _ = lab.run("vm.shut-down", json!({"bundle": root}));
            pressed = Instant::now();
        }
        std::thread::sleep(Duration::from_secs(2));
    };
    if !stopped {
        let _ = lab.run("vm.power-off", json!({"bundle": root}));
    }
    assert!(
        stopped,
        "the imported guest didn't shut itself down: it didn't boot\n{}",
        vm_log(&root)
    );
}

/// The end of the VM's newest log, for a failure's message.
fn vm_log(root: &Path) -> String {
    let newest = fs::read_dir(root.join("Logs"))
        .into_iter()
        .flatten()
        .flatten()
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
    let text = newest
        .and_then(|e| fs::read_to_string(e.path()).ok())
        .unwrap_or_default();
    text.chars()
        .skip(text.chars().count().saturating_sub(3000))
        .collect()
}
