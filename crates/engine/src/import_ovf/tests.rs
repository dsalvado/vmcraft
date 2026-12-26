#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

/// A descriptor with `os` (its OperatingSystemSection), the hardware `items`, and
/// `extra` after the hardware section (a VirtualBox machine section).
pub fn descriptor(os: &str, items: &str, extra: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
<Envelope xmlns="http://schemas.dmtf.org/ovf/envelope/1" xmlns:ovf="http://schemas.dmtf.org/ovf/envelope/1" xmlns:rasd="http://schemas.dmtf.org/wbem/wscim/1/cim-schema/2/CIM_ResourceAllocationSettingData" xmlns:vmw="http://www.vmware.com/schema/ovf" xmlns:vbox="http://www.virtualbox.org/ovf/machine">
  <References>
    <File ovf:id="file1" ovf:href="vm-disk1.vmdk"/>
  </References>
  <DiskSection>
    <Disk ovf:capacity="8" ovf:capacityAllocationUnits="byte * 2^30" ovf:diskId="vmdisk1" ovf:fileRef="file1" ovf:format="http://www.vmware.com/interfaces/specifications/vmdk.html#streamOptimized"/>
    <Disk ovf:capacity="1073741824" ovf:diskId="vmdisk2" ovf:format="http://www.vmware.com/interfaces/specifications/vmdk.html#streamOptimized"/>
  </DiskSection>
  <VirtualSystem ovf:id="Lab VM">
    {os}
    <AnnotationSection><Annotation>From the lab</Annotation></AnnotationSection>
    <VirtualHardwareSection>
      <Item><rasd:InstanceID>1</rasd:InstanceID><rasd:ResourceType>3</rasd:ResourceType><rasd:VirtualQuantity>2</rasd:VirtualQuantity></Item>
      <Item><rasd:AllocationUnits>byte * 2^20</rasd:AllocationUnits><rasd:InstanceID>2</rasd:InstanceID><rasd:ResourceType>4</rasd:ResourceType><rasd:VirtualQuantity>1024</rasd:VirtualQuantity></Item>
      <Item><rasd:ElementName>sata0</rasd:ElementName><rasd:InstanceID>3</rasd:InstanceID><rasd:ResourceSubType>AHCI</rasd:ResourceSubType><rasd:ResourceType>20</rasd:ResourceType></Item>
      <Item><rasd:ElementName>nvme0</rasd:ElementName><rasd:InstanceID>4</rasd:InstanceID><rasd:ResourceSubType>vmware.nvme.controller</rasd:ResourceSubType><rasd:ResourceType>20</rasd:ResourceType></Item>
      <Item><rasd:ElementName>scsi0</rasd:ElementName><rasd:InstanceID>5</rasd:InstanceID><rasd:ResourceSubType>lsilogic</rasd:ResourceSubType><rasd:ResourceType>6</rasd:ResourceType></Item>
      {items}
    </VirtualHardwareSection>
    {extra}
  </VirtualSystem>
</Envelope>
"#
    )
}

const LINUX_OS: &str = r#"<OperatingSystemSection ovf:id="96"><Description>Debian_64</Description></OperatingSystemSection>"#;
const WINDOWS_OS: &str = r#"<OperatingSystemSection ovf:id="112" vmw:osType="windows2019srv_64Guest"><Description>Microsoft Windows Server 2019 (64-bit)</Description></OperatingSystemSection>"#;

fn disk_on(parent: u32, disk: &str, id: u32) -> String {
    format!(
        "<Item><rasd:ElementName>disk</rasd:ElementName><rasd:HostResource>ovf:/disk/{disk}</rasd:HostResource><rasd:InstanceID>{id}</rasd:InstanceID><rasd:Parent>{parent}</rasd:Parent><rasd:ResourceType>17</rasd:ResourceType></Item>"
    )
}

fn nic(sub: &str, mac: &str, id: u32) -> String {
    format!(
        "<Item><rasd:Address>{mac}</rasd:Address><rasd:Connection>bridged</rasd:Connection><rasd:ElementName>nic</rasd:ElementName><rasd:InstanceID>{id}</rasd:InstanceID><rasd:ResourceSubType>{sub}</rasd:ResourceSubType><rasd:ResourceType>10</rasd:ResourceType></Item>"
    )
}

fn item(kind: u32, name: &str, id: u32) -> String {
    format!(
        "<Item><rasd:ElementName>{name}</rasd:ElementName><rasd:InstanceID>{id}</rasd:InstanceID><rasd:ResourceType>{kind}</rasd:ResourceType></Item>"
    )
}

fn linux() -> Envelope {
    let items = [
        disk_on(3, "vmdisk1", 10),
        item(15, "cdrom1", 11),
        nic("E1000", "", 12),
        item(35, "sound", 13),
        item(23, "usb", 14),
    ]
    .concat();
    let vbox = r#"<vbox:Machine><Hardware><Firmware type="EFI"/><TrustedPlatformModule type="v2_0"/><Network><Adapter slot="0" enabled="true" MACAddress="080027AABBCC"/></Network></Hardware></vbox:Machine>"#;
    ovf::parse(&descriptor(LINUX_OS, &items, vbox)).unwrap()
}

fn windows() -> Envelope {
    let items = [
        disk_on(4, "vmdisk1", 10),
        disk_on(5, "vmdisk2", 11),
        nic("VmxNet3", "00:50:56:12:34:56", 12),
        nic("E1000e", "00:50:56:12:34:57", 13),
        item(14, "Floppy drive 1", 14),
        item(1, "VMCI device", 15),
        item(24, "Video card", 16),
    ]
    .concat();
    let config = r#"<vmw:Config vmw:key="firmware" vmw:value="efi"/>"#;
    let text = descriptor(WINDOWS_OS, &items, "").replace(
        "</VirtualHardwareSection>",
        &format!("{config}</VirtualHardwareSection>"),
    );
    ovf::parse(&text).unwrap()
}

fn find<'a>(mapping: &'a Mapping, item: &str) -> &'a Row {
    mapping
        .rows
        .iter()
        .find(|r| r.item == item)
        .unwrap_or_else(|| panic!("no row {item}: {:#?}", mapping.rows))
}

#[test]
fn a_linux_vm_maps_to_devices_its_kernel_has() {
    let mapping = map(&linux(), &Choices::default()).unwrap();
    assert_eq!(mapping.name, "Lab VM");
    assert_eq!(mapping.guest, GuestFamily::Linux);
    assert_eq!((mapping.cpus, mapping.memory_mib), (2, 1024));
    assert_eq!(mapping.firmware, Firmware::Uefi { secure_boot: false });
    assert!(mapping.tpm);
    assert_eq!(find(&mapping, "TPM").state, State::Note);
    assert_eq!(
        mapping.disks,
        [DiskPlan {
            id: "disk0".into(),
            href: Some("vm-disk1.vmdk".into()),
            capacity_bytes: 8 << 30,
            bus: DiskBus::Sata,
        }]
    );
    assert_eq!(
        find(&mapping, "Disk 1").detail,
        "8 GiB, on SATA (was on SATA), from vm-disk1.vmdk."
    );
    assert_eq!(
        mapping.nics,
        [NicPlan {
            model: NicModel::VirtioNet,
            mac: None
        }]
    );
    assert!(
        find(&mapping, "Network adapter 1")
            .detail
            .contains("new MAC address")
    );
    assert_eq!(find(&mapping, "Sound").state, State::Off);
    assert_eq!(find(&mapping, "USB controller").state, State::Ok);
    assert_eq!(find(&mapping, "CD/DVD drive").state, State::Ok);
    assert_eq!(mapping.description, "From the lab");

    let kept = map(
        &linux(),
        &Choices {
            keep_macs: true,
            ..Choices::default()
        },
    )
    .unwrap();
    assert_eq!(kept.nics[0].mac.unwrap().to_string(), "08:00:27:aa:bb:cc");
}

#[test]
fn a_windows_vm_keeps_nvme_and_gets_e1000e_and_every_left_out_device_is_named() {
    let mapping = map(&windows(), &Choices::default()).unwrap();
    assert_eq!(mapping.guest, GuestFamily::Windows);
    assert_eq!(mapping.firmware, Firmware::Uefi { secure_boot: false });
    assert_eq!(mapping.disks.len(), 2);
    assert_eq!(mapping.disks[0].bus, DiskBus::Nvme);
    assert_eq!(mapping.disks[1].bus, DiskBus::Sata);
    assert_eq!(mapping.disks[1].href, None);
    assert_eq!(
        find(&mapping, "Disk 2").detail,
        "1 GiB, empty, on SATA (was on SCSI (lsilogic))."
    );
    assert!(mapping.nics.iter().all(|n| n.model == NicModel::E1000e));
    assert_eq!(find(&mapping, "Floppy drive").state, State::Off);
    assert!(
        find(&mapping, "Other device")
            .detail
            .contains("VMCI device")
    );
    assert_eq!(find(&mapping, "Display").state, State::Ok);
    assert!(
        find(&mapping, "Network adapter 1")
            .detail
            .contains("was VmxNet3 on \"bridged\"")
    );

    let virtio = map(
        &windows(),
        &Choices {
            devices: Devices::Virtio,
            keep_macs: true,
            name: Some("  Renamed\u{7}  ".into()),
            ..Choices::default()
        },
    )
    .unwrap();
    assert_eq!(virtio.name, "Renamed");
    assert!(virtio.disks.iter().all(|d| d.bus == DiskBus::VirtioScsi));
    assert!(virtio.nics.iter().all(|n| n.model == NicModel::VirtioNet));
    assert_eq!(virtio.nics[1].mac.unwrap().to_string(), "00:50:56:12:34:57");

    let spec = spec_of(&virtio, Uuid::new_v4(), "8.2".into(), true).unwrap();
    spec.validate().unwrap();
    assert_eq!(spec.disks[0].boot_order, Some(1));
    assert_eq!(spec.disks[1].boot_order, None);
    assert_eq!(spec.disks[1].file.as_str(), "disks/disk1.qcow2");
    assert_eq!(spec.cdroms.len(), 1);
    assert!(spec.tools_at_start);
    assert!(
        spec.nics
            .iter()
            .all(|n| matches!(n.network, NetworkAttachment::Nat { .. }))
    );

    let fresh = spec_of(&mapping, Uuid::new_v4(), "8.2".into(), false).unwrap();
    assert_ne!(fresh.nics[0].mac, fresh.nics[1].mac);
    assert_eq!(fresh.nics[0].mac.bytes()[..3], [0x52, 0x54, 0x00]);
}

#[test]
fn disks_that_can_t_come_across_refuse_the_import() {
    let base = descriptor(LINUX_OS, &disk_on(3, "vmdisk1", 10), "");
    let cases = [
        (
            base.replace(
                r#"ovf:href="vm-disk1.vmdk""#,
                r#"ovf:href="vm-disk1.vmdk" ovf:compression="gzip""#,
            ),
            "compressed (gzip)",
        ),
        (
            base.replace(
                r#"ovf:href="vm-disk1.vmdk""#,
                r#"ovf:href="vm-disk1.vmdk" ovf:chunkSize="1000""#,
            ),
            "chunks",
        ),
        (
            base.replace(
                r#"ovf:href="vm-disk1.vmdk""#,
                r#"ovf:href="../vm-disk1.vmdk""#,
            ),
            "plain file name",
        ),
        (
            base.replacen("specifications/vmdk.html#streamOptimized", "vhd-format", 1),
            "only VMDK",
        ),
        (
            base.replace("ovf:/disk/vmdisk1", "ovf:/disk/nothing"),
            "not described",
        ),
        (
            base.replace("ovf:/disk/vmdisk1", "ovf:/file/file1"),
            "disk section",
        ),
        (
            base.replace(r#"ovf:fileRef="file1""#, r#"ovf:fileRef="file9""#),
            "isn't listed",
        ),
    ];
    for (text, expected) in cases {
        let err = map(&ovf::parse(&text).unwrap(), &Choices::default()).unwrap_err();
        assert!(err.contains(expected), "{expected}: {err}");
    }
}

#[test]
fn the_guest_family_is_read_from_names_then_ids() {
    let of = |os_type: Option<&str>, description: Option<&str>, id: Option<u32>| {
        guest_of(&Envelope {
            os_type: os_type.map(str::to_owned),
            os_description: description.map(str::to_owned),
            os_id: id,
            ..Envelope::default()
        })
    };
    assert_eq!(
        of(Some("ubuntu64Guest"), None, None),
        Some(GuestFamily::Linux)
    );
    assert_eq!(
        of(Some("Windows11_64"), None, None),
        Some(GuestFamily::Windows)
    );
    assert_eq!(
        of(None, Some("FreeBSD 14 (64-bit)"), None),
        Some(GuestFamily::Bsd)
    );
    assert_eq!(
        of(Some("darwin21_64Guest"), None, None),
        Some(GuestFamily::Other)
    );
    assert_eq!(of(None, None, Some(36)), Some(GuestFamily::Linux));
    assert_eq!(of(None, None, Some(105)), Some(GuestFamily::Windows));
    assert_eq!(of(None, None, Some(1)), None);
    assert_eq!(of(Some("otherGuest"), None, Some(1)), None);

    let unknown = map(
        &Envelope {
            items: Vec::new(),
            ..Envelope::default()
        },
        &Choices::default(),
    )
    .unwrap();
    assert_eq!(unknown.guest, GuestFamily::Other);
    assert_eq!(find(&unknown, "Guest operating system").state, State::Note);
    assert_eq!((unknown.cpus, unknown.memory_mib), (2, 2048));
    assert_eq!(find(&unknown, "Disks").state, State::Note);
    assert_eq!(unknown.name, "Imported VM");
}

#[test]
fn mac_addresses_are_read_in_both_forms() {
    assert_eq!(
        mac_of("080027AABBCC").unwrap().to_string(),
        "08:00:27:aa:bb:cc"
    );
    assert_eq!(
        mac_of("00:50:56:12:34:56").unwrap().to_string(),
        "00:50:56:12:34:56"
    );
    assert_eq!(
        mac_of("00-50-56-12-34-56").unwrap().to_string(),
        "00:50:56:12:34:56"
    );
    for bad in [
        "",
        "0800",
        "zz0027AABBCC",
        "01:00:5e:00:00:01",
        "080027AABBCCDD",
    ] {
        assert!(mac_of(bad).is_none(), "{bad}");
    }
    assert_eq!(size_text(8 << 30), "8 GiB");
    assert_eq!(size_text((3 << 29) + 1), "1.6 GiB");
    assert_eq!(size_text(512 << 20), "512 MiB");
}

#[test]
fn an_ovf_beside_its_files_is_described_without_reading_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lab.ovf");
    fs::write(&path, descriptor(LINUX_OS, &disk_on(3, "vmdisk1", 10), "")).unwrap();
    let info = describe(&path, &Choices::default()).unwrap();
    assert_eq!(info["name"], "Lab VM");
    assert_eq!(info["guest"], "linux");
    assert_eq!(info["disks"], 1);
    assert_eq!(info["disk_bytes"], 8u64 << 30);
    assert!(describe(&dir.path().join("lab.vmx"), &Choices::default()).is_err());
    assert!(describe(Path::new("relative.ovf"), &Choices::default()).is_err());
    let link = dir.path().join("link.ovf");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert!(describe(&link, &Choices::default()).is_err());
}

#[test]
fn any_capacity_has_a_size_text() {
    // M9.6: a hostile OVF gave u64::MAX bytes, which overflowed here.
    assert_eq!(size_text(u64::MAX), "17179869184 GiB");
    assert_eq!(size_text(1 << 30), "1 GiB");
    assert_eq!(size_text(3 << 29), "1.5 GiB");
    assert_eq!(size_text(0), "0 MiB");
}
