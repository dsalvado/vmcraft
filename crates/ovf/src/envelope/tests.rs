#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

/// A descriptor in the form VirtualBox's export writes (OVF 1.0, its own `vbox:Machine`
/// section), written for this test.
pub const VBOX_STYLE: &str = r#"<?xml version="1.0"?>
<Envelope ovf:version="1.0" xml:lang="en-US" xmlns="http://schemas.dmtf.org/ovf/envelope/1" xmlns:ovf="http://schemas.dmtf.org/ovf/envelope/1" xmlns:rasd="http://schemas.dmtf.org/wbem/wscim/1/cim-schema/2/CIM_ResourceAllocationSettingData" xmlns:vssd="http://schemas.dmtf.org/wbem/wscim/1/cim-schema/2/CIM_VirtualSystemSettingData" xmlns:vbox="http://www.virtualbox.org/ovf/machine">
  <References>
    <File ovf:id="file1" ovf:href="Test VM-disk001.vmdk"/>
  </References>
  <DiskSection>
    <Info>List of the virtual disks used in the package</Info>
    <Disk ovf:capacity="21474836480" ovf:diskId="vmdisk1" ovf:fileRef="file1" ovf:format="http://www.vmware.com/interfaces/specifications/vmdk.html#streamOptimized"/>
  </DiskSection>
  <NetworkSection>
    <Info>Logical networks used in the package</Info>
    <Network ovf:name="NAT"><Description>Logical network used by this appliance.</Description></Network>
  </NetworkSection>
  <VirtualSystem ovf:id="Test VM">
    <Info>A virtual machine</Info>
    <OperatingSystemSection ovf:id="96">
      <Info>The kind of installed guest operating system</Info>
      <Description>Debian_64</Description>
      <vbox:OSType ovf:required="false">Debian_64</vbox:OSType>
    </OperatingSystemSection>
    <AnnotationSection><Info>A human-readable annotation</Info><Annotation>Made for a test &amp; nothing else</Annotation></AnnotationSection>
    <VirtualHardwareSection>
      <Info>Virtual hardware requirements for a virtual machine</Info>
      <System><vssd:ElementName>Virtual Hardware Family</vssd:ElementName><vssd:InstanceID>0</vssd:InstanceID><vssd:VirtualSystemIdentifier>Test VM</vssd:VirtualSystemIdentifier><vssd:VirtualSystemType>virtualbox-2.2</vssd:VirtualSystemType></System>
      <Item><rasd:Caption>2 virtual CPU</rasd:Caption><rasd:ElementName>2 virtual CPU</rasd:ElementName><rasd:InstanceID>1</rasd:InstanceID><rasd:ResourceType>3</rasd:ResourceType><rasd:VirtualQuantity>2</rasd:VirtualQuantity></Item>
      <Item><rasd:AllocationUnits>MegaBytes</rasd:AllocationUnits><rasd:ElementName>2048 MB of memory</rasd:ElementName><rasd:InstanceID>2</rasd:InstanceID><rasd:ResourceType>4</rasd:ResourceType><rasd:VirtualQuantity>2048</rasd:VirtualQuantity></Item>
      <Item><rasd:Address>0</rasd:Address><rasd:ElementName>ideController0</rasd:ElementName><rasd:InstanceID>3</rasd:InstanceID><rasd:ResourceSubType>PIIX4</rasd:ResourceSubType><rasd:ResourceType>5</rasd:ResourceType></Item>
      <Item><rasd:Address>0</rasd:Address><rasd:ElementName>sataController0</rasd:ElementName><rasd:InstanceID>5</rasd:InstanceID><rasd:ResourceSubType>AHCI</rasd:ResourceSubType><rasd:ResourceType>20</rasd:ResourceType></Item>
      <Item><rasd:AutomaticAllocation>true</rasd:AutomaticAllocation><rasd:Connection>NAT</rasd:Connection><rasd:ElementName>Ethernet adapter on 'NAT'</rasd:ElementName><rasd:InstanceID>6</rasd:InstanceID><rasd:ResourceSubType>E1000</rasd:ResourceSubType><rasd:ResourceType>10</rasd:ResourceType></Item>
      <Item><rasd:AddressOnParent>3</rasd:AddressOnParent><rasd:AutomaticAllocation>false</rasd:AutomaticAllocation><rasd:ElementName>sound</rasd:ElementName><rasd:InstanceID>7</rasd:InstanceID><rasd:ResourceSubType>ensoniq1371</rasd:ResourceSubType><rasd:ResourceType>35</rasd:ResourceType></Item>
      <Item><rasd:AddressOnParent>0</rasd:AddressOnParent><rasd:ElementName>disk1</rasd:ElementName><rasd:HostResource>/disk/vmdisk1</rasd:HostResource><rasd:InstanceID>8</rasd:InstanceID><rasd:Parent>5</rasd:Parent><rasd:ResourceType>17</rasd:ResourceType></Item>
      <Item><rasd:AddressOnParent>0</rasd:AddressOnParent><rasd:AutomaticAllocation>true</rasd:AutomaticAllocation><rasd:ElementName>cdrom1</rasd:ElementName><rasd:InstanceID>9</rasd:InstanceID><rasd:Parent>3</rasd:Parent><rasd:ResourceType>15</rasd:ResourceType></Item>
    </VirtualHardwareSection>
    <vbox:Machine ovf:required="false" version="1.19-linux" uuid="{00000000-0000-4000-8000-000000000001}" name="Test VM" OSType="Debian_64">
      <ovf:Info>Complete VirtualBox machine configuration in VirtualBox format</ovf:Info>
      <Hardware>
        <CPU count="2"/>
        <Memory RAMSize="2048"/>
        <Firmware type="EFI"/>
        <TrustedPlatformModule type="v2_0"/>
        <Network>
          <Adapter slot="1" enabled="false" MACAddress="080027000002" type="82540EM"/>
          <Adapter slot="0" enabled="true" MACAddress="080027AABBCC" type="82540EM"><NAT/></Adapter>
        </Network>
      </Hardware>
    </vbox:Machine>
  </VirtualSystem>
</Envelope>
"#;

/// A descriptor in the form VMware's export writes (OVF 1.0 with `vmw:` settings),
/// written for this test.
pub const VMWARE_STYLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Envelope vmw:buildId="build-1" xmlns="http://schemas.dmtf.org/ovf/envelope/1" xmlns:cim="http://schemas.dmtf.org/wbem/wscim/1/common" xmlns:ovf="http://schemas.dmtf.org/ovf/envelope/1" xmlns:rasd="http://schemas.dmtf.org/wbem/wscim/1/cim-schema/2/CIM_ResourceAllocationSettingData" xmlns:vmw="http://www.vmware.com/schema/ovf" xmlns:vssd="http://schemas.dmtf.org/wbem/wscim/1/cim-schema/2/CIM_VirtualSystemSettingData" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <References>
    <File ovf:href="win-disk1.vmdk" ovf:id="file1" ovf:size="1048576"/>
  </References>
  <DiskSection>
    <Info>Virtual disk information</Info>
    <Disk ovf:capacity="64" ovf:capacityAllocationUnits="byte * 2^30" ovf:diskId="vmdisk1" ovf:fileRef="file1" ovf:format="http://www.vmware.com/interfaces/specifications/vmdk.html#streamOptimized" ovf:populatedSize="0"/>
    <Disk ovf:capacity="1" ovf:capacityAllocationUnits="byte * 2^30" ovf:diskId="vmdisk2" ovf:format="http://www.vmware.com/interfaces/specifications/vmdk.html#streamOptimized"/>
  </DiskSection>
  <NetworkSection>
    <Info>The list of logical networks</Info>
    <Network ovf:name="bridged"><Description>The bridged network</Description></Network>
  </NetworkSection>
  <VirtualSystem ovf:id="win-server">
    <Info>A virtual machine</Info>
    <Name>Win Server</Name>
    <OperatingSystemSection ovf:id="112" vmw:osType="windows2019srv_64Guest">
      <Info>The kind of installed guest operating system</Info>
      <Description>Microsoft Windows Server 2019 (64-bit)</Description>
    </OperatingSystemSection>
    <VirtualHardwareSection>
      <Info>Virtual hardware requirements</Info>
      <System><vssd:ElementName>Virtual Hardware Family</vssd:ElementName><vssd:InstanceID>0</vssd:InstanceID><vssd:VirtualSystemIdentifier>win-server</vssd:VirtualSystemIdentifier><vssd:VirtualSystemType>vmx-19</vssd:VirtualSystemType></System>
      <Item><rasd:AllocationUnits>hertz * 10^6</rasd:AllocationUnits><rasd:ElementName>4 virtual CPU(s)</rasd:ElementName><rasd:InstanceID>1</rasd:InstanceID><rasd:ResourceType>3</rasd:ResourceType><rasd:VirtualQuantity>4</rasd:VirtualQuantity><vmw:CoresPerSocket ovf:required="false">2</vmw:CoresPerSocket></Item>
      <Item><rasd:AllocationUnits>byte * 2^20</rasd:AllocationUnits><rasd:ElementName>8192MB of memory</rasd:ElementName><rasd:InstanceID>2</rasd:InstanceID><rasd:ResourceType>4</rasd:ResourceType><rasd:VirtualQuantity>8192</rasd:VirtualQuantity></Item>
      <Item><rasd:Address>0</rasd:Address><rasd:ElementName>SATA Controller 0</rasd:ElementName><rasd:InstanceID>3</rasd:InstanceID><rasd:ResourceSubType>vmware.sata.ahci</rasd:ResourceSubType><rasd:ResourceType>20</rasd:ResourceType></Item>
      <Item><rasd:Address>0</rasd:Address><rasd:ElementName>NVME Controller 0</rasd:ElementName><rasd:InstanceID>4</rasd:InstanceID><rasd:ResourceSubType>vmware.nvme.controller</rasd:ResourceSubType><rasd:ResourceType>20</rasd:ResourceType></Item>
      <Item><rasd:AddressOnParent>0</rasd:AddressOnParent><rasd:ElementName>Hard Disk 1</rasd:ElementName><rasd:HostResource>ovf:/disk/vmdisk1</rasd:HostResource><rasd:InstanceID>5</rasd:InstanceID><rasd:Parent>4</rasd:Parent><rasd:ResourceType>17</rasd:ResourceType></Item>
      <Item><rasd:AddressOnParent>1</rasd:AddressOnParent><rasd:ElementName>Hard Disk 2</rasd:ElementName><rasd:HostResource>ovf:/disk/vmdisk2</rasd:HostResource><rasd:InstanceID>6</rasd:InstanceID><rasd:Parent>4</rasd:Parent><rasd:ResourceType>17</rasd:ResourceType></Item>
      <Item ovf:required="false"><rasd:AddressOnParent>0</rasd:AddressOnParent><rasd:AutomaticAllocation>false</rasd:AutomaticAllocation><rasd:ElementName>CD/DVD Drive 1</rasd:ElementName><rasd:InstanceID>7</rasd:InstanceID><rasd:Parent>3</rasd:Parent><rasd:ResourceSubType>vmware.cdrom.atapi</rasd:ResourceSubType><rasd:ResourceType>15</rasd:ResourceType></Item>
      <Item><rasd:Address>00:50:56:12:34:56</rasd:Address><rasd:AddressOnParent>7</rasd:AddressOnParent><rasd:AutomaticAllocation>true</rasd:AutomaticAllocation><rasd:Connection>bridged</rasd:Connection><rasd:ElementName>Network adapter 1</rasd:ElementName><rasd:InstanceID>8</rasd:InstanceID><rasd:ResourceSubType>VmxNet3</rasd:ResourceSubType><rasd:ResourceType>10</rasd:ResourceType></Item>
      <Item ovf:required="false"><rasd:AutomaticAllocation>false</rasd:AutomaticAllocation><rasd:ElementName>Video card</rasd:ElementName><rasd:InstanceID>9</rasd:InstanceID><rasd:ResourceType>24</rasd:ResourceType></Item>
      <Item ovf:required="false"><rasd:AutomaticAllocation>false</rasd:AutomaticAllocation><rasd:ElementName>Floppy drive 1</rasd:ElementName><rasd:InstanceID>10</rasd:InstanceID><rasd:ResourceType>14</rasd:ResourceType></Item>
      <vmw:Config ovf:required="false" vmw:key="firmware" vmw:value="efi"/>
      <vmw:Config ovf:required="false" vmw:key="uefi.secureBoot.enabled" vmw:value="true"/>
      <vmw:Config ovf:required="false" vmw:key="tools.syncTimeWithHost" vmw:value="false"/>
    </VirtualHardwareSection>
  </VirtualSystem>
</Envelope>
"#;

#[test]
fn a_vbox_style_descriptor_is_read() {
    let e = parse(VBOX_STYLE).unwrap();
    assert_eq!(e.name, "Test VM");
    assert_eq!(e.os_id, Some(96));
    assert_eq!(e.os_type.as_deref(), Some("Debian_64"));
    assert_eq!(
        e.annotation.as_deref(),
        Some("Made for a test & nothing else")
    );
    assert_eq!(e.cpus(), Some(2));
    assert_eq!(e.memory_mib(), Some(2048));
    assert_eq!(
        e.files,
        [FileRef {
            id: "file1".into(),
            href: "Test VM-disk001.vmdk".into(),
            size: None,
            compression: None,
            chunked: false,
        }]
    );
    assert_eq!(e.disks[0].capacity_bytes, 20 << 30);
    assert_eq!(e.disks[0].file_ref.as_deref(), Some("file1"));
    assert!(e.efi);
    assert!(e.tpm);
    assert!(!e.secure_boot);
    assert_eq!(e.vbox_macs, ["080027AABBCC"]);
    let disk = e.items.iter().find(|i| i.resource_type == 17).unwrap();
    assert_eq!(disk.host_resource.as_deref(), Some("/disk/vmdisk1"));
    assert_eq!(
        e.item(disk.parent.as_deref().unwrap())
            .unwrap()
            .sub_type
            .as_deref(),
        Some("AHCI")
    );
    let nic = e.items.iter().find(|i| i.resource_type == 10).unwrap();
    assert_eq!(nic.sub_type.as_deref(), Some("E1000"));
    assert_eq!(nic.connection.as_deref(), Some("NAT"));
}

#[test]
fn a_vmware_style_descriptor_is_read() {
    let e = parse(VMWARE_STYLE).unwrap();
    assert_eq!(e.name, "Win Server");
    assert_eq!(e.os_type.as_deref(), Some("windows2019srv_64Guest"));
    assert_eq!(
        e.os_description.as_deref(),
        Some("Microsoft Windows Server 2019 (64-bit)")
    );
    assert_eq!(e.cpus(), Some(4));
    assert_eq!(e.memory_mib(), Some(8192));
    assert_eq!(e.files[0].size, Some(1_048_576));
    assert_eq!(e.disks.len(), 2);
    assert_eq!(e.disks[0].capacity_bytes, 64 << 30);
    assert_eq!(e.disks[1].file_ref, None);
    assert!(e.efi && e.secure_boot && !e.tpm);
    assert!(e.vbox_macs.is_empty());
    let nic = e.items.iter().find(|i| i.resource_type == 10).unwrap();
    assert_eq!(nic.address.as_deref(), Some("00:50:56:12:34:56"));
    assert_eq!(nic.sub_type.as_deref(), Some("VmxNet3"));
    assert!(e.items.iter().any(|i| i.resource_type == 14));
}

#[test]
fn units_are_read_in_every_spelling() {
    assert_eq!(unit_bytes(None, 7), Some(7));
    assert_eq!(unit_bytes(Some("byte * 2^20"), 1), Some(1 << 20));
    assert_eq!(unit_bytes(Some("byte*2^30"), 1), Some(1 << 30));
    assert_eq!(unit_bytes(Some("MegaBytes"), 1), Some(1 << 20));
    assert_eq!(unit_bytes(Some("GB"), 1), Some(1 << 30));
    assert_eq!(unit_bytes(Some("byte"), 9), Some(1));
    assert_eq!(unit_bytes(Some("byte * 2^64"), 1), None);
    assert_eq!(unit_bytes(Some("hertz * 10^6"), 1), None);
}

#[test]
fn hostile_or_odd_descriptors_are_refused() {
    let dtd = r#"<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a "aaaa">]><Envelope>&a;</Envelope>"#;
    assert!(matches!(parse(dtd), Err(OvfError::Xml(_))));
    assert!(matches!(parse("<NotOvf/>"), Err(OvfError::Damaged(_))));
    assert!(matches!(parse("<Envelope"), Err(OvfError::Xml(_))));
    let big = format!("<Envelope>{}</Envelope>", " ".repeat(MAX_DESCRIPTOR));
    assert!(matches!(parse(&big), Err(OvfError::TooBig)));
    let nodes = format!("<Envelope>{}</Envelope>", "<a/>".repeat(250_000));
    assert!(matches!(parse(&nodes), Err(OvfError::Xml(_))));

    let collection = VBOX_STYLE.replace(
        "<VirtualSystem ovf:id=\"Test VM\">",
        "<VirtualSystemCollection><VirtualSystem ovf:id=\"a\"><VirtualHardwareSection/></VirtualSystem><VirtualSystem ovf:id=\"Test VM\">",
    ).replace("</VirtualSystem>\n</Envelope>", "</VirtualSystem></VirtualSystemCollection>\n</Envelope>");
    assert!(
        matches!(parse(&collection), Err(OvfError::Collection(2))),
        "{:?}",
        parse(&collection)
    );
    let two = VBOX_STYLE.replace(
        "<VirtualSystem ovf:id=\"Test VM\">",
        "<VirtualSystem ovf:id=\"a\"><VirtualHardwareSection/></VirtualSystem><VirtualSystem ovf:id=\"Test VM\">",
    );
    assert!(matches!(parse(&two), Err(OvfError::Collection(2))));
    let no_capacity = VBOX_STYLE.replace("ovf:capacity=\"21474836480\"", "ovf:capacity=\"lots\"");
    assert!(matches!(parse(&no_capacity), Err(OvfError::Damaged(_))));
    let overflow = VMWARE_STYLE.replace(
        "ovf:capacity=\"64\" ovf:capacityAllocationUnits=\"byte * 2^30\"",
        "ovf:capacity=\"18446744073709551615\" ovf:capacityAllocationUnits=\"byte * 2^30\"",
    );
    assert!(matches!(parse(&overflow), Err(OvfError::Damaged(_))));
    let no_type = VBOX_STYLE.replace("<rasd:ResourceType>35</rasd:ResourceType>", "");
    assert!(matches!(parse(&no_type), Err(OvfError::Damaged(_))));
}

// Property tests (M9.6).

/// Edits of a sound descriptor: a range cut out, text put in, or a range doubled.
fn edited(source: &'static str) -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::prelude::*;
    let edit = (
        any::<proptest::sample::Index>(),
        0_usize..64,
        prop_oneof![
            Just(String::new()),
            Just("<".to_owned()),
            Just("&amp;".to_owned()),
            Just("&#0;".to_owned()),
            Just("\"".to_owned()),
            Just("18446744073709551616".to_owned()),
            Just("-1".to_owned()),
            Just("<Item/>".to_owned()),
            Just("<Disk ovf:diskId=\"vmdisk1\"/>".to_owned()),
            Just("<File ovf:id=\"file1\" ovf:href=\"../x\"/>".to_owned()),
            "\\PC{0,8}",
        ],
        any::<bool>(),
    );
    proptest::collection::vec(edit, 1..5).prop_map(move |edits| {
        let mut text: Vec<char> = source.chars().collect();
        for (at, length, insert, double) in edits {
            let at = at.index(text.len() + 1);
            let end = (at + length).min(text.len());
            let cut: Vec<char> = text.drain(at..end).collect();
            let mut put: Vec<char> = insert.chars().collect();
            if double {
                put.extend(cut.iter().chain(cut.iter()));
            }
            text.splice(at..at, put);
        }
        text.into_iter().collect()
    })
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1500))]

    #[test]
    fn edited_descriptors_are_read_or_refused(
        source in proptest::prop_oneof![edited(VBOX_STYLE), edited(VMWARE_STYLE)],
    ) {
        if let Ok(envelope) = parse(&source) {
            // Whatever is read stays usable: the lookups and sizes never panic.
            let _ = (envelope.cpus(), envelope.memory_mib());
        }
    }

    #[test]
    fn any_text_is_read_or_refused(source in "\\PC{0,400}") {
        let _ = parse(&source);
        let _ = parse(&format!("<Envelope>{source}</Envelope>"));
    }

    #[test]
    fn any_units_are_read_or_refused(units in "\\PC{0,24}", default in proptest::prelude::any::<u64>()) {
        let _ = unit_bytes(Some(&units), default);
        let _ = unit_bytes(Some(&format!("byte * 2^{units}")), default);
    }
}

#[test]
fn deep_nesting_is_refused_or_read_without_overflowing() {
    for depth in [1_000, 20_000] {
        let nested = format!(
            "<Envelope>{}{}</Envelope>",
            "<a>".repeat(depth),
            "</a>".repeat(depth)
        );
        let _ = parse(&nested);
    }
}
