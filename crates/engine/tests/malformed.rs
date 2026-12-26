//! Malformed sample files (M9.6), committed under `tests/data/malformed` and given to the
//! commands people use on files from elsewhere: `vm.ovf-info` and `vm.import-ovf` for
//! OVA and OVF files, `vm.compatibility` and `vm.move-in` for move packages, `vm.import`
//! for VM folders and `vm.create` for disk images. Each is refused with a reason,
//! nothing is written outside the folders chosen, and no VM is added to the library.
//! The files are made by `write_malformed_samples` (ignored; run it with
//! `VMCRAFT_WRITE_SAMPLES=1` to remake them).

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
use std::time::{Duration, Instant};

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use engine::jobs::State;
use package::ustar::{self, BLOCK};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

const SAMPLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/malformed");
const GOOD_PACKAGE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/data/formats/move-v1.vmcraftpkg"
);
const QCOW2_SAMPLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../bundle/tests/data");

/// What the samples try to read or write: a file that must never be read into an
/// answer, and names that must never be made.
const SECRET: &str = "the-canary-must-stay-unread";

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// An engine in a temporary folder, with the samples copied into `in/` and a canary
/// file beside them.
struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
}

impl Lab {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::empty(dir.path().join("run"));
        host.qemu_version = Some((8, 2));
        // A qemu-img that does nothing: every sample must be refused before it is run.
        host.qemu_img = Some(PathBuf::from("/bin/false"));
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.logs = dir.path().join("logs");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        host.vm_folder = dir.path().join("vms");
        let input = dir.path().join("in");
        fs::create_dir(&input).unwrap();
        for entry in fs::read_dir(SAMPLES).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                fs::copy(entry.path(), input.join(entry.file_name())).unwrap();
            }
        }
        fs::write(dir.path().join("canary.txt"), SECRET).unwrap();
        fs::create_dir(dir.path().join("vms")).unwrap();
        Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
        }
    }

    fn sample(&self, name: &str) -> PathBuf {
        self.dir.path().join("in").join(name)
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    /// Runs a command that may start a job, to its end: its result, or why it failed.
    fn run_to_end(&mut self, id: &str, arguments: Value) -> Result<Value, String> {
        let started = self.run(id, arguments).map_err(|e| e.to_string())?;
        let Some(job) = started["job"].as_u64() else {
            return Ok(started);
        };
        let until = Instant::now() + Duration::from_secs(120);
        while matches!(
            self.engine.jobs().get(job).unwrap().state(),
            State::Running { .. }
        ) {
            assert!(Instant::now() < until, "{id} took too long");
            std::thread::sleep(Duration::from_millis(20));
        }
        self.engine.settle_jobs();
        match self.engine.jobs().get(job).unwrap().state() {
            State::Done(result) => Ok(result),
            State::Failed(why) => Err(why),
            other => panic!("{id} ended {other:?}"),
        }
    }

    /// Refused, without the canary's text, with nothing made where it shouldn't be.
    fn refused(&mut self, what: &str, result: Result<Value, String>) -> String {
        let why = match result {
            Ok(value) => panic!("{what} was accepted: {value}"),
            Err(why) => why,
        };
        assert!(!why.contains(SECRET), "{what} read the canary: {why}");
        assert!(!why.trim().is_empty(), "{what} gave no reason");
        self.nothing_made(what);
        why
    }

    fn nothing_made(&self, what: &str) {
        let mut top: Vec<String> = fs::read_dir(self.dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| !matches!(name.as_str(), "run" | "logs" | "secrets"))
            .collect();
        top.sort();
        assert_eq!(top, ["canary.txt", "in", "vms"], "{what} made files");
        let in_vms = fs::read_dir(self.dir.path().join("vms")).unwrap().count();
        assert_eq!(in_vms, 0, "{what} left a VM folder");
        let library = fs::read_to_string(self.dir.path().join("library.json")).unwrap_or_default();
        assert!(
            !library.contains("\"name\""),
            "{what} added a VM: {library}"
        );
        assert_eq!(
            fs::read_to_string(self.dir.path().join("canary.txt")).unwrap(),
            SECRET
        );
    }
}

#[test]
fn hostile_ovf_and_ova_files_are_refused() {
    let mut lab = Lab::new();
    for name in [
        "external-entity.ovf",
        "entity-expansion.ovf",
        "two-machines.ovf",
        "disk-outside.ovf",
        "name-leaves.ova",
        "link-inside.ova",
        "descriptor-not-first.ova",
        "flat-extent.ova",
        "huge-capacity.ova",
        "truncated.ova",
    ] {
        let source = lab.sample(name);
        let info = lab.run("vm.ovf-info", json!({"source": source}));
        let import = lab.run_to_end(
            "vm.import-ovf",
            json!({"source": source, "folder": lab.dir.path().join("vms")}),
        );
        // Describing may succeed for files whose damage only the import finds; the
        // import itself never does.
        if let Err(e) = info {
            assert!(!e.to_string().contains(SECRET), "{name}: {e}");
        }
        lab.refused(name, import);
    }
}

#[test]
fn hostile_move_packages_are_refused() {
    let mut lab = Lab::new();
    for name in [
        "name-leaves.vmcraftpkg",
        "absolute-name.vmcraftpkg",
        "checksum-wrong.vmcraftpkg",
        "truncated.vmcraftpkg",
        "no-manifest.vmcraftpkg",
        "header-lies.vmcraftpkg",
    ] {
        let package = lab.sample(name);
        let _ = lab.run("vm.compatibility", json!({"package": package}));
        let moved = lab.run_to_end(
            "vm.move-in",
            json!({"package": package, "folder": lab.dir.path().join("vms")}),
        );
        lab.refused(name, moved);
    }
}

#[test]
fn a_vm_folder_whose_files_leave_it_is_refused() {
    let mut lab = Lab::new();
    let vms = lab.dir.path().join("vms");
    for spec in ["disk-outside-vm.json", "disk-absolute-vm.json"] {
        // A folder from elsewhere, with this spec; its disk "exists" beside it.
        let source = lab.dir.path().join("in").join("Hostile.vmcraft");
        fs::create_dir_all(&source).unwrap();
        fs::copy(lab.sample(spec), source.join("vm.json")).unwrap();
        let imported = lab
            .run("vm.import", json!({"source": source, "destination": vms}))
            .map_err(|e| e.to_string());
        lab.refused(spec, imported);
        fs::remove_dir_all(&source).unwrap();
    }
    // A disk that is a link to the canary.
    let source = lab.dir.path().join("in").join("Linked.vmcraft");
    fs::create_dir_all(&source).unwrap();
    fs::copy(lab.sample("good-vm.json"), source.join("vm.json")).unwrap();
    let spec: Value =
        serde_json::from_str(&fs::read_to_string(source.join("vm.json")).unwrap()).unwrap();
    let disk = source.join(spec["disks"][0]["file"].as_str().unwrap());
    fs::create_dir_all(disk.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(lab.dir.path().join("canary.txt"), &disk).unwrap();
    let imported = lab
        .run("vm.import", json!({"source": source, "destination": vms}))
        .map_err(|e| e.to_string());
    lab.refused("a linked disk", imported);
}

#[test]
fn disk_images_based_on_other_files_are_refused() {
    let mut lab = Lab::new();
    for name in [
        "backing-absolute.qcow2",
        "backing-dotdot.qcow2",
        "backing-relative.qcow2",
        "external-data.qcow2",
    ] {
        let image = lab.dir.path().join("in").join(name);
        fs::copy(Path::new(QCOW2_SAMPLES).join(name), &image).unwrap();
        let made = lab
            .run(
                "vm.create",
                json!({"name": "From image", "folder": lab.dir.path().join("vms"),
                       "disk-image": image, "disk-gib": 1}),
            )
            .map_err(|e| e.to_string());
        let why = lab.refused(name, made);
        assert!(
            why.contains("based on another image") || why.contains("external file"),
            "{name}: {why}"
        );
        fs::remove_file(&image).unwrap();
    }
}

// The samples, as written.

/// A tar of `entries` (name, type flag, data), as `tar --format=ustar` writes it.
fn tar(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, kind, data) in entries {
        let mut block = ustar::encode(name, data.len() as u64).unwrap();
        if *kind != b'0' {
            block[156] = *kind;
            reseal(&mut block);
        }
        out.extend_from_slice(&block);
        out.extend_from_slice(data);
        out.resize(out.len() + ustar::padding(data.len() as u64) as usize, 0);
    }
    out.extend_from_slice(&[0; BLOCK * 2]);
    out
}

fn reseal(block: &mut [u8]) {
    block[148..156].copy_from_slice(b"        ");
    let sum: u32 = block.iter().map(|&b| u32::from(b)).sum();
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

/// An OVF descriptor with one disk file `href` of `capacity` bytes.
fn descriptor(href: &str, capacity: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
<Envelope ovf:version="1.0" xmlns="http://schemas.dmtf.org/ovf/envelope/1" xmlns:ovf="http://schemas.dmtf.org/ovf/envelope/1" xmlns:rasd="http://schemas.dmtf.org/wbem/wscim/1/cim-schema/2/CIM_ResourceAllocationSettingData">
  <References><File ovf:id="file1" ovf:href="{href}"/></References>
  <DiskSection><Info>Disks</Info><Disk ovf:capacity="{capacity}" ovf:diskId="vmdisk1" ovf:fileRef="file1" ovf:format="http://www.vmware.com/interfaces/specifications/vmdk.html#streamOptimized"/></DiskSection>
  <VirtualSystem ovf:id="Hostile">
    <Info>A virtual machine</Info>
    <VirtualHardwareSection><Info>Hardware</Info>
      <Item><rasd:ElementName>1 CPU</rasd:ElementName><rasd:InstanceID>1</rasd:InstanceID><rasd:ResourceType>3</rasd:ResourceType><rasd:VirtualQuantity>1</rasd:VirtualQuantity></Item>
      <Item><rasd:AllocationUnits>MegaBytes</rasd:AllocationUnits><rasd:ElementName>Memory</rasd:ElementName><rasd:InstanceID>2</rasd:InstanceID><rasd:ResourceType>4</rasd:ResourceType><rasd:VirtualQuantity>512</rasd:VirtualQuantity></Item>
      <Item><rasd:ElementName>sata</rasd:ElementName><rasd:InstanceID>3</rasd:InstanceID><rasd:ResourceSubType>AHCI</rasd:ResourceSubType><rasd:ResourceType>20</rasd:ResourceType></Item>
      <Item><rasd:AddressOnParent>0</rasd:AddressOnParent><rasd:ElementName>disk</rasd:ElementName><rasd:HostResource>/disk/vmdisk1</rasd:HostResource><rasd:InstanceID>4</rasd:InstanceID><rasd:Parent>3</rasd:Parent><rasd:ResourceType>17</rasd:ResourceType></Item>
    </VirtualHardwareSection>
  </VirtualSystem>
</Envelope>
"#
    )
}

/// A sparse VMDK's first sector, with `descriptor` in the next ones.
fn sparse_vmdk(capacity_sectors: u64, descriptor: &str) -> Vec<u8> {
    let mut bytes = vec![0_u8; 512];
    bytes[0..4].copy_from_slice(b"KDMV");
    bytes[4..8].copy_from_slice(&3_u32.to_le_bytes());
    bytes[12..20].copy_from_slice(&capacity_sectors.to_le_bytes());
    bytes[28..36].copy_from_slice(&1_u64.to_le_bytes());
    bytes[36..44].copy_from_slice(&2_u64.to_le_bytes());
    bytes.extend_from_slice(descriptor.as_bytes());
    bytes.resize(512 * 3, 0);
    bytes
}

const STREAM: &str = "# Disk DescriptorFile\nversion=1\nCID=fffffffe\nparentCID=ffffffff\ncreateType=\"streamOptimized\"\n\nRDONLY 2048 SPARSE \"disk.vmdk\"\n";

/// A package's entries: header block offset, name, size and data range.
struct Entry {
    at: usize,
    name: String,
    data: std::ops::Range<usize>,
}

fn entries(bytes: &[u8]) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(block) = bytes.get(at..at + BLOCK) {
        let Ok(Some(entry)) = ustar::decode(block.try_into().unwrap()) else {
            break;
        };
        let start = at + BLOCK;
        let end = start + entry.size as usize;
        out.push(Entry {
            at,
            name: entry.name,
            data: start..end,
        });
        at = end + ustar::padding(entry.size) as usize;
    }
    out
}

/// The good package with entry `from` renamed `to`, its manifest changed to match.
fn renamed(good: &[u8], from: &str, to: &str) -> Vec<u8> {
    let mut parts: Vec<(String, Vec<u8>)> = entries(good)
        .into_iter()
        .map(|e| (e.name.clone(), good[e.data].to_vec()))
        .collect();
    for (name, data) in &mut parts {
        if name == from {
            *name = to.to_owned();
        }
        if name == package::MANIFEST_NAME {
            let text = String::from_utf8(data.clone()).unwrap();
            *data = text
                .replace(&format!("\"{from}\""), &format!("\"{to}\""))
                .into_bytes();
        }
    }
    let refs: Vec<(&str, u8, &[u8])> = parts
        .iter()
        .map(|(name, data)| (name.as_str(), b'0', data.as_slice()))
        .collect();
    tar(&refs)
}

#[test]
#[ignore = "writes the malformed samples; set VMCRAFT_WRITE_SAMPLES=1"]
fn write_malformed_samples() {
    if std::env::var_os("VMCRAFT_WRITE_SAMPLES").is_none() {
        eprintln!("skipped: set VMCRAFT_WRITE_SAMPLES=1 to remake the samples");
        return;
    }
    let out = Path::new(SAMPLES);
    fs::create_dir_all(out).unwrap();
    let write = |name: &str, bytes: &[u8]| fs::write(out.join(name), bytes).unwrap();
    let good = descriptor("disk.vmdk", "1048576");
    let disk = sparse_vmdk(2048, STREAM);

    // OVF descriptors.
    write(
        "external-entity.ovf",
        good.replacen(
            "<?xml version=\"1.0\"?>",
            "<?xml version=\"1.0\"?>\n<!DOCTYPE Envelope [<!ENTITY canary SYSTEM \"../canary.txt\">]>",
            1,
        )
        .replace("A virtual machine", "&canary;")
        .as_bytes(),
    );
    let mut laughs = String::from("<!DOCTYPE Envelope [<!ENTITY a0 \"ha\">");
    for n in 1..10 {
        let previous = format!("&a{};", n - 1).repeat(10);
        laughs += &format!("<!ENTITY a{n} \"{previous}\">");
    }
    laughs += "]>";
    write(
        "entity-expansion.ovf",
        good.replacen(
            "<?xml version=\"1.0\"?>",
            &format!("<?xml version=\"1.0\"?>\n{laughs}"),
            1,
        )
        .replace("A virtual machine", "&a9;")
        .as_bytes(),
    );
    let system = &good[good.find("<VirtualSystem").unwrap()..good.find("</Envelope>").unwrap()];
    write(
        "two-machines.ovf",
        good.replace("</Envelope>", &format!("{system}</Envelope>"))
            .as_bytes(),
    );
    write(
        "disk-outside.ovf",
        descriptor("../canary.txt", "1048576").as_bytes(),
    );

    // OVA files.
    write(
        "name-leaves.ova",
        &tar(&[
            ("vm.ovf", b'0', good.as_bytes()),
            ("../escape.vmdk", b'0', &disk),
        ]),
    );
    write("link-inside.ova", &{
        let mut bytes = tar(&[("vm.ovf", b'0', good.as_bytes()), ("disk.vmdk", b'2', b"")]);
        // The link points at the canary.
        let at = BLOCK + ustar::padding(good.len() as u64) as usize + good.len();
        bytes[at + 157..at + 157 + 13].copy_from_slice(b"../canary.txt");
        reseal(&mut bytes[at..at + BLOCK]);
        bytes
    });
    write(
        "descriptor-not-first.ova",
        &tar(&[
            ("disk.vmdk", b'0', &disk),
            ("vm.ovf", b'0', good.as_bytes()),
        ]),
    );
    let flat = "# Disk DescriptorFile\nversion=1\ncreateType=\"monolithicFlat\"\nRW 2048 FLAT \"../canary.txt\" 0\n";
    let mut flat_disk = flat.as_bytes().to_vec();
    flat_disk.resize(1024, b' ');
    write(
        "flat-extent.ova",
        &tar(&[
            ("vm.ovf", b'0', good.as_bytes()),
            ("disk.vmdk", b'0', &flat_disk),
        ]),
    );
    write(
        "huge-capacity.ova",
        &tar(&[
            (
                "vm.ovf",
                b'0',
                descriptor("disk.vmdk", "18446744073709551615").as_bytes(),
            ),
            ("disk.vmdk", b'0', &sparse_vmdk(u64::MAX, STREAM)),
        ]),
    );
    let whole = tar(&[
        ("vm.ovf", b'0', good.as_bytes()),
        ("disk.vmdk", b'0', &disk),
    ]);
    write("truncated.ova", &whole[..whole.len() - BLOCK * 3 - 100]);

    // Move packages, from the format 1 sample.
    let package = fs::read(GOOD_PACKAGE).unwrap();
    let listed = entries(&package);
    let vm_file = listed
        .iter()
        .find(|e| e.name.starts_with("vm/") && !e.data.is_empty())
        .unwrap();
    let vm_name = vm_file.name.clone();
    write(
        "name-leaves.vmcraftpkg",
        &renamed(&package, &vm_name, "vm/../../escape"),
    );
    write(
        "absolute-name.vmcraftpkg",
        &renamed(&package, &vm_name, "/tmp/escape"),
    );
    let mut wrong = package.clone();
    wrong[vm_file.data.start] ^= 0x20;
    write("checksum-wrong.vmcraftpkg", &wrong);
    write("truncated.vmcraftpkg", &package[..package.len() / 2]);
    let manifest = listed.last().unwrap();
    let mut no_manifest = package[..manifest.at].to_vec();
    no_manifest.extend_from_slice(&[0; BLOCK * 2]);
    write("no-manifest.vmcraftpkg", &no_manifest);
    let header = &listed[0];
    let text = String::from_utf8(package[header.data.clone()].to_vec()).unwrap();
    let mut value: Value = serde_json::from_str(&text).unwrap();
    value["files"] = json!(1);
    value["bytes"] = json!(1);
    let lying = serde_json::to_vec(&value).unwrap();
    let mut parts: Vec<(String, Vec<u8>)> = listed
        .iter()
        .map(|e| (e.name.clone(), package[e.data.clone()].to_vec()))
        .collect();
    parts[0].1 = lying;
    let refs: Vec<(&str, u8, &[u8])> = parts
        .iter()
        .map(|(n, d)| (n.as_str(), b'0', d.as_slice()))
        .collect();
    write("header-lies.vmcraftpkg", &tar(&refs));

    // VM folders' specs.
    let spec = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/formats/vms/Linux server.vmcraft/vm.json"
    ))
    .unwrap();
    let value: Value = serde_json::from_str(&spec).unwrap();
    let disk_file = value["disks"][0]["file"].as_str().unwrap().to_owned();
    write("good-vm.json", spec.as_bytes());
    write(
        "disk-outside-vm.json",
        spec.replace(&format!("\"{disk_file}\""), "\"disks/../../canary.txt\"")
            .as_bytes(),
    );
    write(
        "disk-absolute-vm.json",
        spec.replace(&format!("\"{disk_file}\""), "\"/etc/shadow\"")
            .as_bytes(),
    );
}

/// A descriptor with these hostile numbers for the disk, processors and memory.
fn numbered(capacity: &str, units: &str, cpus: &str, memory: &str, memory_units: &str) -> String {
    descriptor("disk.vmdk", capacity)
        .replace(
            "ovf:diskId=\"vmdisk1\"",
            &format!("ovf:diskId=\"vmdisk1\" ovf:capacityAllocationUnits=\"{units}\""),
        )
        .replace(
            "<rasd:VirtualQuantity>1</rasd:VirtualQuantity>",
            &format!("<rasd:VirtualQuantity>{cpus}</rasd:VirtualQuantity>"),
        )
        .replace(
            "<rasd:AllocationUnits>MegaBytes</rasd:AllocationUnits>",
            &format!("<rasd:AllocationUnits>{memory_units}</rasd:AllocationUnits>"),
        )
        .replace(
            "<rasd:VirtualQuantity>512</rasd:VirtualQuantity>",
            &format!("<rasd:VirtualQuantity>{memory}</rasd:VirtualQuantity>"),
        )
}

fn number() -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::prelude::*;
    prop_oneof![
        any::<u64>().prop_map(|n| n.to_string()),
        (0_u64..5000).prop_map(|n| n.to_string()),
        Just("18446744073709551615".to_owned()),
        Just("18446744073709551616".to_owned()),
        Just("-1".to_owned()),
        Just("0".to_owned()),
        Just("1e9".to_owned()),
        "[0-9a-z .^*]{0,12}",
    ]
}

fn units() -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::prelude::*;
    prop_oneof![
        Just("byte".to_owned()),
        Just("byte * 2^30".to_owned()),
        Just("byte * 2^63".to_owned()),
        Just("byte * 2^64".to_owned()),
        Just("MegaBytes".to_owned()),
        Just("GigaBytes".to_owned()),
        (0_u32..80).prop_map(|p| format!("byte * 2^{p}")),
        (0_u64..u64::MAX).prop_map(|m| format!("byte * {m}")),
        "[a-zA-Z0-9 *^]{0,16}",
    ]
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(300))]

    #[test]
    fn any_numbers_in_a_descriptor_are_described_or_refused(
        capacity in number(),
        capacity_units in units(),
        cpus in number(),
        memory in number(),
        memory_units in units(),
    ) {
        let mut lab = Lab::new();
        let source = lab.dir.path().join("in").join("numbers.ovf");
        fs::write(&source, numbered(&capacity, &capacity_units, &cpus, &memory, &memory_units)).unwrap();
        fs::write(lab.dir.path().join("in").join("disk.vmdk"), sparse_vmdk(2048, STREAM)).unwrap();
        let _ = lab.run("vm.ovf-info", json!({"source": source}));
        // qemu-img is /bin/false here, so an import that gets past every check still
        // fails, at the conversion.
        let imported = lab.run_to_end(
            "vm.import-ovf",
            json!({"source": source, "folder": lab.dir.path().join("vms")}),
        );
        proptest::prop_assert!(imported.is_err());
        let left = fs::read_dir(lab.dir.path().join("vms")).unwrap().count();
        proptest::prop_assert_eq!(left, 0);
    }
}
