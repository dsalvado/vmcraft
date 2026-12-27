#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

/// A sparse VMDK header of `sectors`, with no descriptor of its own.
fn sparse(sectors: u64) -> Vec<u8> {
    let mut bytes = vec![0u8; 512];
    bytes[0..4].copy_from_slice(b"KDMV");
    bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
    bytes[12..20].copy_from_slice(&sectors.to_le_bytes());
    bytes
}

/// A VM folder with `vmx` and a split disk `disk.vmdk` of 64 MiB.
fn folder(vmx: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("disk-s001.vmdk"), sparse(131_072)).unwrap();
    fs::write(
        d.join("disk.vmdk"),
        "# Disk DescriptorFile\nversion=1\ncreateType=\"twoGbMaxExtentSparse\"\nRW 131072 SPARSE \"disk-s001.vmdk\"\n",
    )
    .unwrap();
    let path = d.join("My VM.vmx");
    fs::write(&path, vmx).unwrap();
    (dir, path)
}

const LINUX: &str = r#"displayName = "Ubuntu Server"
guestOS = "ubuntu-64"
numvcpus = "4"
cpuid.coresPerSocket = "2"
memsize = "4096"
scsi0.present = "TRUE"
scsi0.virtualDev = "lsilogic"
scsi0:0.present = "TRUE"
scsi0:0.fileName = "disk.vmdk"
sata0.present = "TRUE"
sata0:1.present = "TRUE"
sata0:1.deviceType = "cdrom-image"
sata0:1.fileName = "/somewhere/ubuntu.iso"
ethernet0.present = "TRUE"
ethernet0.virtualDev = "e1000"
ethernet0.connectionType = "nat"
ethernet0.addressType = "generated"
ethernet0.generatedAddress = "00:0c:29:07:dd:0e"
sound.present = "TRUE"
usb.present = "TRUE"
floppy0.present = "TRUE"
annotation = "Notes|0Aon two lines"
guestInfo.detailed.data = "architecture='X86' bitness='64' prettyName='Ubuntu 26.04.1 LTS'"
"#;

fn windows(controller: &str, adapter: &str) -> String {
    format!(
        "displayName = \"Win\"\nguestOS = \"windows2019srv-64\"\nfirmware = \"efi\"\nuefi.secureBoot.enabled = \"TRUE\"\nmemsize = \"8192\"\nnumvcpus = \"2\"\n\
         scsi0.present = \"TRUE\"\nscsi0.virtualDev = \"{controller}\"\nscsi0:0.present = \"TRUE\"\nscsi0:0.fileName = \"disk.vmdk\"\n\
         ethernet0.present = \"TRUE\"\nethernet0.virtualDev = \"{adapter}\"\nethernet0.addressType = \"static\"\nethernet0.address = \"00:50:56:01:02:03\"\n"
    )
}

fn mapped(text: &str, choices: &Choices) -> Result<Mapping, String> {
    let (dir, path) = folder(text);
    let vmx = read_settings(&path).unwrap();
    map(dir.path(), &path, &vmx, choices).map(|(mapping, _)| mapping)
}

fn detail<'a>(mapping: &'a Mapping, item: &str) -> &'a str {
    &mapping
        .rows
        .iter()
        .find(|r| r.item == item)
        .unwrap_or_else(|| panic!("no {item} row in {:#?}", mapping.rows))
        .detail
}

#[test]
fn a_linux_vm_gets_the_devices_its_kernel_has() {
    let mapping = mapped(LINUX, &Choices::default()).unwrap();
    assert_eq!(mapping.name, "Ubuntu Server");
    assert_eq!(mapping.guest, GuestFamily::Linux);
    assert_eq!((mapping.cpus, mapping.cores_per_socket), (4, Some(2)));
    assert_eq!(mapping.memory_mib, 4096);
    assert_eq!(mapping.firmware, Firmware::Bios {});
    assert_eq!(mapping.description, "Notes\non two lines");
    assert_eq!(mapping.disks.len(), 1);
    assert_eq!(mapping.disks[0].bus, DiskBus::Sata);
    assert_eq!(mapping.disks[0].capacity_bytes, 64 << 20);
    assert_eq!(mapping.nics[0].model, NicModel::VirtioNet);
    assert_eq!(mapping.nics[0].mac, None);
    assert!(detail(&mapping, "Disk 1").contains("was on LSI Logic SCSI"));
    assert_eq!(
        detail(&mapping, "Guest operating system"),
        "Ubuntu 26.04.1 LTS (Linux)."
    );
    assert!(detail(&mapping, "CD/DVD drive").contains("ubuntu.iso"));
    assert!(detail(&mapping, "Network adapter 1").contains("new name"));
    assert_eq!(
        mapping
            .rows
            .iter()
            .find(|r| r.item == "Sound")
            .unwrap()
            .state,
        State::Off
    );
    assert!(detail(&mapping, "Floppy drive").contains("Left out"));
    // No product name in what users read.
    for r in &mapping.rows {
        assert!(!r.detail.to_ascii_lowercase().contains("vmware"), "{r:?}");
    }
}

#[test]
fn a_windows_vm_keeps_the_devices_its_drivers_know() {
    for (controller, adapter, bus, model) in [
        ("pvscsi", "vmxnet3", DiskBus::Pvscsi, NicModel::Vmxnet3),
        ("lsisas1068", "e1000e", DiskBus::LsiSas, NicModel::E1000e),
        ("lsilogic", "e1000", DiskBus::LsiSas, NicModel::E1000),
    ] {
        let mapping = mapped(&windows(controller, adapter), &Choices::default()).unwrap();
        assert_eq!(mapping.guest, GuestFamily::Windows);
        assert_eq!(mapping.firmware, Firmware::Uefi { secure_boot: true });
        assert_eq!(mapping.disks[0].bus, bus, "{controller}");
        assert_eq!(mapping.nics[0].model, model, "{adapter}");
    }
    let lsi = mapped(&windows("lsilogic", "e1000"), &Choices::default()).unwrap();
    assert!(detail(&lsi, "Disk 1").contains("INACCESSIBLE_BOOT_DEVICE"));
    let pv = mapped(&windows("pvscsi", "vmxnet3"), &Choices::default()).unwrap();
    assert!(detail(&pv, "Disk 1").contains("security-supported"));
    assert!(detail(&pv, "Network adapter 1").contains("switch to virtio"));
    // Asked for virtio, and to keep the MAC.
    let choices = Choices {
        devices: Devices::Virtio,
        keep_macs: true,
        name: Some("Renamed".into()),
        ..Choices::default()
    };
    let virtio = mapped(&windows("pvscsi", "vmxnet3"), &choices).unwrap();
    assert_eq!(virtio.name, "Renamed");
    assert_eq!(virtio.disks[0].bus, DiskBus::VirtioScsi);
    assert_eq!(virtio.nics[0].model, NicModel::VirtioNet);
    assert_eq!(virtio.nics[0].mac.unwrap().to_string(), "00:50:56:01:02:03");
}

#[test]
fn vms_that_cant_come_across_are_refused_with_why() {
    let encrypted = format!("{LINUX}encryption.keySafe = \"x\"\nvtpm.present = \"TRUE\"\n");
    assert!(
        mapped(&encrypted, &Choices::default())
            .unwrap_err()
            .contains("encrypted")
    );
    let saved = format!("{LINUX}checkpoint.vmState = \"My VM.vmss\"\n");
    assert!(
        mapped(&saved, &Choices::default())
            .unwrap_err()
            .contains("suspended")
    );
    let outside = LINUX.replace("\"disk.vmdk\"", "\"/other/disk.vmdk\"");
    assert!(
        mapped(&outside, &Choices::default())
            .unwrap_err()
            .contains("isn't in the VM's folder")
    );
    let missing = LINUX.replace("\"disk.vmdk\"", "\"gone.vmdk\"");
    assert!(
        mapped(&missing, &Choices::default())
            .unwrap_err()
            .contains("missing")
    );

    // A saved-state file in the folder, and a disk in use.
    let (dir, path) = folder(LINUX);
    let vmx = read_settings(&path).unwrap();
    fs::write(dir.path().join("My VM.vmss"), b"").unwrap();
    assert!(
        map(dir.path(), &path, &vmx, &Choices::default())
            .unwrap_err()
            .contains("suspended")
    );
    fs::remove_file(dir.path().join("My VM.vmss")).unwrap();
    fs::create_dir(dir.path().join("disk-s001.vmdk.lck")).unwrap();
    let err = map(dir.path(), &path, &vmx, &Choices::default()).unwrap_err();
    assert!(err.contains("in use"), "{err}");
}

#[test]
fn snapshots_shares_and_odd_settings_get_rows() {
    let (dir, path) = folder(&format!(
        "{LINUX}sharedFolder0.hostPath = \"/x\"\ncleanShutdown = \"FALSE\"\nnvme0.present = \"TRUE\"\nnvme0:0.present = \"TRUE\"\nnvme0:0.deviceType = \"rawDisk\"\n"
    ));
    fs::write(
        path.with_extension("vmsd"),
        "snapshot.numSnapshots = \"3\"\n",
    )
    .unwrap();
    let vmx = read_settings(&path).unwrap();
    let (mapping, sources) = map(dir.path(), &path, &vmx, &Choices::default()).unwrap();
    assert_eq!(sources.len(), 1);
    assert!(detail(&mapping, "Snapshots").contains("3 snapshots stay behind"));
    assert!(detail(&mapping, "Shared folders").contains("(1)"));
    assert!(detail(&mapping, "Last shutdown").contains("check its disks"));
    assert!(detail(&mapping, "Device nvme0:0").contains("rawdisk"));
    // Odd values fall back.
    let odd = LINUX
        .replace("numvcpus = \"4\"", "numvcpus = \"9999\"")
        .replace("memsize = \"4096\"", "memsize = \"1\"")
        .replace("guestOS = \"ubuntu-64\"", "guestOS = \"other-64\"")
        .replace("displayName = \"Ubuntu Server\"\n", "");
    let mapping = mapped(&odd, &Choices::default()).unwrap();
    assert_eq!((mapping.cpus, mapping.memory_mib), (2, 2048));
    assert_eq!(mapping.guest, GuestFamily::Other);
    assert_eq!(mapping.name, "My VM");
    // The fallback count of 2 still takes the 2 cores a socket.
    assert_eq!(mapping.cores_per_socket, Some(2));
}

#[test]
fn the_source_is_the_vmx_or_its_folder() {
    let (dir, path) = folder(LINUX);
    assert_eq!(
        source_of(&path).unwrap(),
        (dir.path().to_owned(), path.clone())
    );
    assert_eq!(source_of(dir.path()).unwrap().1, path);
    assert!(source_of(Path::new("relative.vmx")).is_err());
    assert!(
        source_of(&dir.path().join("disk.vmdk"))
            .unwrap_err()
            .contains("isn't a .vmx")
    );
    fs::write(dir.path().join("second.vmx"), LINUX).unwrap();
    assert!(source_of(dir.path()).unwrap_err().contains("2 .vmx files"));
    let empty = tempfile::tempdir().unwrap();
    assert!(source_of(empty.path()).unwrap_err().contains("no .vmx"));
    let link = dir.path().join("link.vmx");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert!(source_of(&link).is_err());
}

#[test]
fn the_vm_never_goes_into_its_own_folder() {
    let (dir, path) = folder(LINUX);
    let host = Host::empty(dir.path().join("run"));
    let err = plan(
        &host,
        &path,
        &dir.path().join("inside"),
        &Choices::default(),
        "10.1".into(),
    )
    .unwrap_err();
    assert!(err.contains("outside the VM's own folder"), "{err}");
    let sneaky = dir.path().join("x/../inside");
    let err = plan(&host, &path, &sneaky, &Choices::default(), "10.1".into()).unwrap_err();
    assert!(err.contains("outside the VM's own folder"), "{err}");
    let link = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(dir.path(), link.path().join("to-vm")).unwrap();
    let err = plan(
        &host,
        &path,
        &link.path().join("to-vm/new"),
        &Choices::default(),
        "10.1".into(),
    )
    .unwrap_err();
    assert!(err.contains("outside the VM's own folder"), "{err}");
    // Elsewhere, without qemu-img, it stops there.
    let err = plan(
        &host,
        &path,
        &dir.path().join("../vms"),
        &Choices::default(),
        "10.1".into(),
    )
    .unwrap_err();
    assert!(err.contains("qemu-img"), "{err}");
}
