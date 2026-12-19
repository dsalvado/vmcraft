//! Importing a VM from another program's OVA or OVF (M7.5): `vm.ovf-info` describes it,
//! `vm.import-ovf` brings it in as a job, checked against its manifest, its VMDK disks
//! checked and converted, and nothing left behind when it fails.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use bundle::Bundle;
use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use engine::jobs::State;
use ovf::Hashes;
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
    /// Where the VMs go.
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

    /// No QEMU or qemu-img.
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

    /// Runs `vm.import-ovf` to its end: the job's result, or why it failed.
    fn import(&mut self, source: &Path, extra: Value) -> Result<Value, String> {
        let mut arguments = json!({"source": source});
        arguments.as_object_mut().unwrap().extend(args(extra));
        let started = self
            .run("vm.import-ovf", arguments)
            .map_err(|e| e.to_string())?;
        let id = started["job"].as_u64().unwrap();
        let job = self.engine.jobs().get(id).unwrap();
        let until = Instant::now() + Duration::from_secs(600);
        while matches!(job.state(), State::Running { .. }) {
            assert!(Instant::now() < until, "the import took too long");
            std::thread::sleep(Duration::from_millis(20));
        }
        self.engine.settle_jobs();
        match self.engine.jobs().get(id).unwrap().state() {
            State::Done(result) => Ok(result),
            State::Failed(why) => Err(why),
            other => panic!("the import ended {other:?}"),
        }
    }

    fn library_names(&self) -> Vec<String> {
        let text = fs::read_to_string(self.dir.path().join("library.json")).unwrap_or_default();
        let value: Value = serde_json::from_str(&text).unwrap_or(json!({}));
        value["vms"]
            .as_array()
            .map(|vms| {
                vms.iter()
                    .filter_map(|vm| vm["name"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Nothing but finished VM folders in the VM folder: no staging left.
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

/// A descriptor for a VM named `name`, with `disks` (each a file name and capacity in
/// bytes) on a SATA controller, one e1000 adapter and a CD/DVD drive.
fn descriptor(name: &str, os: &str, disks: &[(&str, u64)]) -> String {
    let mut files = String::new();
    let mut section = String::new();
    let mut items = String::new();
    for (n, (file, capacity)) in disks.iter().enumerate() {
        files += &format!(r#"<File ovf:id="file{n}" ovf:href="{file}"/>"#);
        section += &format!(
            r#"<Disk ovf:capacity="{capacity}" ovf:diskId="vmdisk{n}" ovf:fileRef="file{n}" ovf:format="http://www.vmware.com/interfaces/specifications/vmdk.html#streamOptimized"/>"#
        );
        items += &format!(
            "<Item><rasd:AddressOnParent>{n}</rasd:AddressOnParent><rasd:ElementName>disk{n}</rasd:ElementName><rasd:HostResource>/disk/vmdisk{n}</rasd:HostResource><rasd:InstanceID>{}</rasd:InstanceID><rasd:Parent>3</rasd:Parent><rasd:ResourceType>17</rasd:ResourceType></Item>",
            10 + n
        );
    }
    format!(
        r#"<?xml version="1.0"?>
<Envelope ovf:version="1.0" xmlns="http://schemas.dmtf.org/ovf/envelope/1" xmlns:ovf="http://schemas.dmtf.org/ovf/envelope/1" xmlns:rasd="http://schemas.dmtf.org/wbem/wscim/1/cim-schema/2/CIM_ResourceAllocationSettingData">
  <References>{files}</References>
  <DiskSection><Info>Disks</Info>{section}</DiskSection>
  <VirtualSystem ovf:id="{name}">
    <Info>A virtual machine</Info>
    <OperatingSystemSection ovf:id="96"><Info>OS</Info><Description>{os}</Description></OperatingSystemSection>
    <VirtualHardwareSection>
      <Info>Hardware</Info>
      <Item><rasd:InstanceID>1</rasd:InstanceID><rasd:ResourceType>3</rasd:ResourceType><rasd:VirtualQuantity>1</rasd:VirtualQuantity></Item>
      <Item><rasd:AllocationUnits>MegaBytes</rasd:AllocationUnits><rasd:InstanceID>2</rasd:InstanceID><rasd:ResourceType>4</rasd:ResourceType><rasd:VirtualQuantity>512</rasd:VirtualQuantity></Item>
      <Item><rasd:ElementName>sataController0</rasd:ElementName><rasd:InstanceID>3</rasd:InstanceID><rasd:ResourceSubType>AHCI</rasd:ResourceSubType><rasd:ResourceType>20</rasd:ResourceType></Item>
      <Item><rasd:Connection>NAT</rasd:Connection><rasd:ElementName>Ethernet adapter</rasd:ElementName><rasd:InstanceID>4</rasd:InstanceID><rasd:ResourceSubType>E1000</rasd:ResourceSubType><rasd:ResourceType>10</rasd:ResourceType></Item>
      <Item><rasd:ElementName>cdrom1</rasd:ElementName><rasd:InstanceID>5</rasd:InstanceID><rasd:Parent>3</rasd:Parent><rasd:ResourceType>15</rasd:ResourceType></Item>
      <Item><rasd:ElementName>floppy</rasd:ElementName><rasd:InstanceID>6</rasd:InstanceID><rasd:ResourceType>14</rasd:ResourceType></Item>
      {items}
    </VirtualHardwareSection>
  </VirtualSystem>
</Envelope>
"#
    )
}

/// A manifest of `files` (name and bytes) in `algorithm` (`SHA1` or `SHA256`).
fn manifest(files: &[(&str, &[u8])], algorithm: &str) -> String {
    files
        .iter()
        .map(|(name, bytes)| {
            let sums = Hashes::of(bytes);
            let hex = if algorithm == "SHA1" {
                sums.sha1
            } else {
                sums.sha256
            };
            format!("{algorithm}({name})= {hex}\n")
        })
        .collect()
}

/// An OVA of `files`, in order.
fn ova(path: &Path, files: &[(&str, &[u8])]) {
    let mut out = fs::File::create(path).unwrap();
    for (name, bytes) in files {
        out.write_all(&package::ustar::encode(name, bytes.len() as u64).unwrap())
            .unwrap();
        out.write_all(bytes).unwrap();
        out.write_all(&vec![
            0u8;
            package::ustar::padding(bytes.len() as u64) as usize
        ])
        .unwrap();
    }
    out.write_all(&[0u8; 1024]).unwrap();
}

/// A diskless OVA with a SHA-256 manifest.
fn diskless(dir: &Path, name: &str) -> PathBuf {
    let ovf = descriptor(name, "Debian_64", &[]);
    let mf = manifest(&[("vm.ovf", ovf.as_bytes())], "SHA256");
    let path = dir.join(format!("{name}.ova"));
    ova(
        &path,
        &[("vm.ovf", ovf.as_bytes()), ("vm.mf", mf.as_bytes())],
    );
    path
}

#[test]
fn a_diskless_ova_is_described_then_imported_into_the_library() {
    let mut lab = Lab::offline();
    let source = diskless(lab.dir.path(), "Appliance");
    let info = lab.run("vm.ovf-info", json!({"source": source})).unwrap();
    assert_eq!(info["name"], "Appliance");
    assert_eq!(info["guest"], "linux");
    assert_eq!(info["cpus"], 1);
    assert_eq!(info["memory_mib"], 512);
    let rows = info["rows"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["item"] == "Floppy drive" && r["state"] == "off")
    );

    let result = lab.import(&source, json!({})).unwrap();
    assert_eq!(result["name"], "Appliance");
    let root = PathBuf::from(result["bundle"].as_str().unwrap());
    assert_eq!(root, lab.vms.join("Appliance.vmcraft"));
    let spec = Bundle::open(&root).unwrap().spec().clone();
    assert_eq!(spec.guest.family, GuestFamily::Linux);
    assert_eq!((spec.cpu.count, spec.memory_mib), (1, 512));
    assert!(spec.disks.is_empty());
    assert_eq!(spec.nics.len(), 1);
    assert_eq!(spec.nics[0].model, NicModel::VirtioNet);
    let rows = result["rows"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["item"] == "Checksums" && r["state"] == "ok"),
        "{rows:?}"
    );
    assert!(result["compatibility"].is_array());
    assert_eq!(lab.library_names(), ["Appliance"]);
    lab.nothing_half_done();

    // A second import of the same package gets a folder of its own.
    let again = lab
        .import(&source, json!({"name": "Appliance copy"}))
        .unwrap();
    assert_eq!(again["name"], "Appliance copy");
    assert_ne!(again["id"], result["id"]);
    assert_eq!(lab.library_names().len(), 2);
}

#[test]
fn a_damaged_or_unlisted_package_leaves_nothing() {
    let mut lab = Lab::offline();
    let ovf = descriptor("Broken", "Debian_64", &[]);
    let other = descriptor("Other", "Debian_64", &[]);
    let wrong = manifest(&[("vm.ovf", other.as_bytes())], "SHA256");
    let damaged = lab.dir.path().join("damaged.ova");
    ova(
        &damaged,
        &[("vm.ovf", ovf.as_bytes()), ("vm.mf", wrong.as_bytes())],
    );
    let err = lab.import(&damaged, json!({})).unwrap_err();
    assert!(err.contains("doesn't match its SHA-256 checksum"), "{err}");

    let unlisted = manifest(&[("other.ovf", ovf.as_bytes())], "SHA256");
    let missing = lab.dir.path().join("unlisted.ova");
    ova(
        &missing,
        &[("vm.ovf", ovf.as_bytes()), ("vm.mf", unlisted.as_bytes())],
    );
    let err = lab.import(&missing, json!({})).unwrap_err();
    assert!(err.contains("isn't in the package's manifest"), "{err}");

    let hostile = lab.dir.path().join("hostile.ova");
    ova(&hostile, &[("vm.ovf", ovf.as_bytes()), ("../escape", b"x")]);
    let err = lab.import(&hostile, json!({})).unwrap_err();
    assert!(err.contains("plain file name"), "{err}");
    assert!(!lab.dir.path().join("escape").exists());

    assert!(lab.library_names().is_empty());
    lab.nothing_half_done();
}

#[test]
fn disks_need_qemu_img_and_odd_sources_are_refused_up_front() {
    let mut lab = Lab::offline();
    let ovf = descriptor("Disky", "Debian_64", &[("d.vmdk", 1 << 30)]);
    let source = lab.dir.path().join("disky.ova");
    ova(&source, &[("vm.ovf", ovf.as_bytes()), ("d.vmdk", b"KDMV")]);
    let err = lab
        .run("vm.import-ovf", json!({"source": source}))
        .unwrap_err();
    assert!(
        err.to_string().contains("qemu-img is not installed"),
        "{err}"
    );
    let err = lab
        .run(
            "vm.import-ovf",
            json!({"source": lab.dir.path().join("vm.vmx")}),
        )
        .unwrap_err();
    assert!(err.to_string().contains("isn't an OVA or OVF"), "{err}");
    // Describing needs no qemu-img.
    let info = lab.run("vm.ovf-info", json!({"source": source})).unwrap();
    assert_eq!(info["disks"], 1);
    assert!(lab.library_names().is_empty());
}

fn qemu_img(arguments: &[&str]) {
    let status = Command::new("qemu-img").args(arguments).status().unwrap();
    assert!(status.success(), "qemu-img {arguments:?}");
}

/// A raw image of `mib` MiB with recognisable bytes, and its stream-optimized VMDK.
fn vmdk_pair(dir: &Path, mib: usize) -> (PathBuf, PathBuf) {
    let raw = dir.join("disk.raw");
    let mut bytes = vec![0u8; mib << 20];
    for (n, chunk) in bytes.chunks_mut(1 << 20).enumerate() {
        chunk[..16].copy_from_slice(format!("vmcraft-block{n:03}").as_bytes());
    }
    fs::write(&raw, &bytes).unwrap();
    let vmdk = dir.join("disk1.vmdk");
    qemu_img(&[
        "convert",
        "-q",
        "-f",
        "raw",
        "-O",
        "vmdk",
        "-o",
        "subformat=streamOptimized",
        raw.to_str().unwrap(),
        vmdk.to_str().unwrap(),
    ]);
    (raw, vmdk)
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn vmdk_disks_come_across_byte_for_byte_from_an_ova_or_an_ovf() {
    let mut lab = Lab::real();
    if lab.engine.host.qemu_img.is_none() {
        eprintln!("qemu-img is not installed: skipped");
        return;
    }
    let (raw, vmdk) = vmdk_pair(lab.dir.path(), 16);
    let disk = fs::read(&vmdk).unwrap();
    let ovf = descriptor(
        "Disk VM",
        "Microsoft Windows Server 2019 (64-bit)",
        &[("disk1.vmdk", 32 << 20), ("", 0)][..1],
    );
    let mf = manifest(
        &[("vm.ovf", ovf.as_bytes()), ("disk1.vmdk", &disk)],
        "SHA256",
    );
    let source = lab.dir.path().join("disk.ova");
    ova(
        &source,
        &[
            ("vm.ovf", ovf.as_bytes()),
            ("vm.mf", mf.as_bytes()),
            ("disk1.vmdk", &disk),
        ],
    );
    let result = lab.import(&source, json!({})).unwrap();
    let root = PathBuf::from(result["bundle"].as_str().unwrap());
    let bundle = Bundle::open(&root).unwrap();
    let spec = bundle.spec();
    assert_eq!(spec.guest.family, GuestFamily::Windows);
    assert_eq!(spec.disks[0].bus, DiskBus::Sata);
    assert_eq!(spec.nics[0].model, NicModel::E1000e);
    let qcow2 = bundle.path_of(&spec.disks[0].file);
    // Grown to the descriptor's 32 MiB, the first 16 MiB the same as the original.
    assert_eq!(bundle::read_header(&qcow2).unwrap().size, 32 << 20);
    let status = Command::new("qemu-img")
        .args(["compare", "-q", "-f", "raw", "-F", "qcow2"])
        .arg(&raw)
        .arg(&qcow2)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "the imported disk differs from the original"
    );
    lab.nothing_half_done();

    // The same as an OVF beside its files, with a SHA-1 manifest.
    let folder = lab.dir.path().join("exported");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("vm.ovf"), &ovf).unwrap();
    fs::write(folder.join("disk1.vmdk"), &disk).unwrap();
    fs::write(
        folder.join("vm.mf"),
        manifest(&[("vm.ovf", ovf.as_bytes()), ("disk1.vmdk", &disk)], "SHA1"),
    )
    .unwrap();
    let result = lab
        .import(&folder.join("vm.ovf"), json!({"devices": "virtio"}))
        .unwrap();
    let spec = Bundle::open(Path::new(result["bundle"].as_str().unwrap()))
        .unwrap()
        .spec()
        .clone();
    assert_eq!(spec.disks[0].bus, DiskBus::VirtioScsi);
    assert!(
        result["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["detail"].as_str().unwrap().contains("SHA-1"))
    );
    // The package's own files are untouched.
    assert_eq!(fs::read(folder.join("disk1.vmdk")).unwrap(), disk);
    assert_eq!(lab.library_names().len(), 2);
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn a_vmdk_that_reads_other_files_is_refused() {
    let mut lab = Lab::real();
    if lab.engine.host.qemu_img.is_none() {
        eprintln!("qemu-img is not installed: skipped");
        return;
    }
    let secret = lab.dir.path().join("secret.txt");
    fs::write(&secret, "the host's own file").unwrap();
    // A descriptor VMDK naming a host file as its data, padded past one sector.
    let mut descriptor_vmdk = format!(
        "# Disk DescriptorFile\nversion=1\nCID=fffffffe\nparentCID=ffffffff\ncreateType=\"monolithicFlat\"\nRW 1 FLAT \"{}\" 0\n",
        secret.display()
    )
    .into_bytes();
    descriptor_vmdk.resize(1024, b'\n');
    // A sparse header with no capacity, so QEMU would read its embedded descriptor.
    let (_, real) = vmdk_pair(lab.dir.path(), 1);
    let mut zero_capacity = fs::read(&real).unwrap();
    zero_capacity[12..20].copy_from_slice(&0u64.to_le_bytes());

    for (n, bytes) in [descriptor_vmdk, zero_capacity].iter().enumerate() {
        let ovf = descriptor("Sneaky", "Debian_64", &[("disk1.vmdk", 1 << 20)]);
        let source = lab.dir.path().join(format!("sneaky{n}.ova"));
        ova(
            &source,
            &[("vm.ovf", ovf.as_bytes()), ("disk1.vmdk", bytes)],
        );
        let err = lab.import(&source, json!({})).unwrap_err();
        assert!(err.contains("isn't a disk vmcraft can import"), "{err}");
    }
    assert!(lab.library_names().is_empty());
    lab.nothing_half_done();
}

#[test]
#[ignore = "needs QEMU, KVM and Debian's generic cloud image in VMCRAFT_TEST_NESTED_IMAGE; run with --ignored"]
fn an_imported_linux_vm_boots_to_a_login_prompt() {
    // Debian's "generic" image, whose kernel has the SATA driver a VM exported from
    // other VM software has; the "genericcloud" one has only virtio's.
    let Some(image) = std::env::var_os("VMCRAFT_TEST_NESTED_IMAGE").map(PathBuf::from) else {
        eprintln!("VMCRAFT_TEST_NESTED_IMAGE is not set: skipped");
        return;
    };
    let mut lab = Lab::real();
    let vmdk = lab.dir.path().join("debian-disk1.vmdk");
    qemu_img(&[
        "convert",
        "-q",
        "-f",
        "qcow2",
        "-O",
        "vmdk",
        "-o",
        "subformat=streamOptimized",
        image.to_str().unwrap(),
        vmdk.to_str().unwrap(),
    ]);
    let disk = fs::read(&vmdk).unwrap();
    let ovf = descriptor("Debian", "Debian_64", &[("debian-disk1.vmdk", 3 << 30)]);
    let mf = manifest(
        &[("vm.ovf", ovf.as_bytes()), ("debian-disk1.vmdk", &disk)],
        "SHA256",
    );
    let source = lab.dir.path().join("debian.ova");
    ova(
        &source,
        &[
            ("vm.ovf", ovf.as_bytes()),
            ("vm.mf", mf.as_bytes()),
            ("debian-disk1.vmdk", &disk),
        ],
    );
    drop(disk);
    let result = lab.import(&source, json!({})).unwrap();
    assert_eq!(result["starts"], true, "{result}");
    let root = PathBuf::from(result["bundle"].as_str().unwrap());
    lab.run("vm.power-on", json!({"bundle": root})).unwrap();
    let mut serial: UnixStream = lab.engine.open_serial(&root).unwrap();
    serial
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(240);
    let mut seen = Vec::new();
    let mut buffer = [0u8; 4096];
    let shown = loop {
        match serial.read(&mut buffer) {
            Ok(0) => break false,
            Ok(n) => seen.extend_from_slice(&buffer[..n]),
            Err(_) => {
                let _ = serial.write_all(b"\r");
            }
        }
        if String::from_utf8_lossy(&seen).contains("login:") {
            break true;
        }
        if Instant::now() > deadline {
            break false;
        }
    };
    let _ = lab.run("vm.power-off", json!({"bundle": root}));
    let text = String::from_utf8_lossy(&seen);
    let tail: String = text
        .chars()
        .skip(text.chars().count().saturating_sub(2000))
        .collect();
    assert!(shown, "no login prompt from the imported VM:\n{tail}");
}

#[test]
#[ignore = "needs QEMU, KVM and another program's export of a Linux VM in VMCRAFT_TEST_OVA; run with --ignored"]
fn another_program_s_export_imports_and_boots() {
    let Some(source) = std::env::var_os("VMCRAFT_TEST_OVA").map(PathBuf::from) else {
        eprintln!("VMCRAFT_TEST_OVA is not set: skipped");
        return;
    };
    let mut lab = Lab::real();
    let info = lab.run("vm.ovf-info", json!({"source": source})).unwrap();
    eprintln!("{info:#}");
    let result = lab.import(&source, json!({})).unwrap();
    assert_eq!(result["starts"], true, "{result}");
    eprintln!("{:#}", result["rows"]);
    let root = PathBuf::from(result["bundle"].as_str().unwrap());
    let spec = Bundle::open(&root).unwrap().spec().clone();
    assert!(!spec.disks.is_empty());
    if spec.guest.family != GuestFamily::Linux {
        eprintln!("not a Linux guest, whose login prompt is on the serial console: not booted");
        return;
    }
    lab.run("vm.power-on", json!({"bundle": root})).unwrap();
    let mut serial: UnixStream = lab.engine.open_serial(&root).unwrap();
    serial
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(240);
    let mut seen = Vec::new();
    let mut buffer = [0u8; 4096];
    let shown = loop {
        match serial.read(&mut buffer) {
            Ok(0) => break false,
            Ok(n) => seen.extend_from_slice(&buffer[..n]),
            Err(_) => {
                let _ = serial.write_all(b"\r");
            }
        }
        if String::from_utf8_lossy(&seen).contains("login:") {
            break true;
        }
        if Instant::now() > deadline {
            break false;
        }
    };
    let _ = lab.run("vm.power-off", json!({"bundle": root}));
    let text = String::from_utf8_lossy(&seen);
    let tail: String = text
        .chars()
        .skip(text.chars().count().saturating_sub(2000))
        .collect();
    assert!(shown, "no login prompt from the imported VM:\n{tail}");
}
