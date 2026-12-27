#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

/// A Linux VM as the other program writes it: split disk on an LSI Logic controller, a
/// CD/DVD drive with an image on SATA, one adapter on NAT.
pub const LINUX: &str = r#"#!/usr/bin/other
.encoding = "UTF-8"
config.version = "8"
virtualHW.version = "22"
displayName = "Ubuntu 64-bit"
guestOS = "ubuntu-64"
numvcpus = "2"
cpuid.coresPerSocket = "1"
memsize = "6144"
scsi0.virtualDev = "lsilogic"
scsi0.present = "TRUE"
sata0.present = "TRUE"
scsi0:0.fileName = "Ubuntu 64-bit.vmdk"
scsi0:0.present = "TRUE"
sata0:1.deviceType = "cdrom-image"
sata0:1.fileName = "/isos/ubuntu-live-server-amd64.iso"
sata0:1.present = "TRUE"
usb.present = "TRUE"
sound.present = "TRUE"
ethernet0.connectionType = "nat"
ethernet0.addressType = "generated"
ethernet0.virtualDev = "e1000"
ethernet0.present = "TRUE"
ethernet0.generatedAddress = "00:0c:29:07:dd:0e"
floppy0.present = "FALSE"
annotation = "Line one|0Aa |22quoted|22 word|7Cbar"
cleanShutdown = "TRUE"
"#;

/// A Windows 11 VM: UEFI with Secure Boot, NVMe, an encrypted TPM, vmxnet3 with a
/// static MAC.
pub const WINDOWS: &str = r#".encoding = "UTF-8"
displayName = "Windows 11"
guestOS = "windows11-64"
firmware = "efi"
uefi.secureBoot.enabled = "TRUE"
numvcpus = "4"
cpuid.coresPerSocket = "2"
memsize = "8192"
nvme0.present = "TRUE"
nvme0:0.fileName = "Windows 11.vmdk"
nvme0:0.present = "TRUE"
vtpm.present = "TRUE"
encryption.keySafe = "x"
encryption.data = "AAAA"
ethernet0.present = "TRUE"
ethernet0.virtualDev = "vmxnet3"
ethernet0.addressType = "static"
ethernet0.address = "00:50:56:3f:00:01"
sharedFolder0.hostPath = "/home/someone/shared"
sharedFolder1.hostPath = "/home/someone/other"
"#;

#[test]
fn a_linux_vm_is_read() {
    let vmx = parse(LINUX.as_bytes()).unwrap();
    assert_eq!(vmx.get("displayname"), Some("Ubuntu 64-bit"));
    assert_eq!(vmx.get("DisplayName"), Some("Ubuntu 64-bit"));
    assert_eq!(vmx.number("memsize"), Some(6144));
    assert_eq!(vmx.number("numvcpus"), Some(2));
    assert!(vmx.present("usb"));
    assert!(!vmx.present("floppy0"));
    assert!(!vmx.present("serial0"));
    assert_eq!(
        vmx.get("annotation"),
        Some("Line one\na \"quoted\" word|bar")
    );
    let devices = vmx.devices();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0].bus, Bus::Scsi);
    assert_eq!(devices[0].slot(), "scsi0:0");
    assert_eq!(devices[0].kind, DeviceKind::Disk);
    assert_eq!(devices[0].file.as_deref(), Some("Ubuntu 64-bit.vmdk"));
    assert_eq!(devices[0].controller_model.as_deref(), Some("lsilogic"));
    assert_eq!(devices[1].kind, DeviceKind::CdImage);
    assert_eq!(devices[1].controller_model, None);
    let nics = vmx.ethernets();
    assert_eq!(nics.len(), 1);
    assert_eq!(nics[0].model.as_deref(), Some("e1000"));
    assert_eq!(nics[0].mac.as_deref(), Some("00:0c:29:07:dd:0e"));
    assert_eq!(nics[0].connection.as_deref(), Some("nat"));
    assert_eq!(vmx.shared_folders(), 0);
    assert!(!vmx.any_key("encryption."));
}

#[test]
fn a_windows_vm_is_read() {
    let vmx = parse(WINDOWS.as_bytes()).unwrap();
    assert_eq!(vmx.get("firmware"), Some("efi"));
    assert_eq!(vmx.flag("uefi.secureboot.enabled"), Some(true));
    assert!(vmx.any_key("encryption."));
    let devices = vmx.devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].bus, Bus::Nvme);
    assert_eq!(vmx.ethernets()[0].mac.as_deref(), Some("00:50:56:3f:00:01"));
    assert_eq!(vmx.shared_folders(), 2);
}

#[test]
fn devices_need_their_controller_and_their_own_flag() {
    let text = "scsi0:0.present = \"TRUE\"\nscsi0:0.fileName = \"a.vmdk\"\n\
                sata0.present = \"TRUE\"\nsata0:0.present = \"FALSE\"\nsata0:0.fileName = \"b.vmdk\"\n\
                ide1:0.present = \"TRUE\"\nide1:0.deviceType = \"atapi-cdrom\"\n\
                nvme0.present = \"TRUE\"\nnvme0:1.present = \"TRUE\"\nnvme0:1.deviceType = \"rawDisk\"\n\
                scsi9:0.present = \"TRUE\"\nscsi0:999.present = \"TRUE\"\n";
    let devices = parse(text.as_bytes()).unwrap().devices();
    // scsi0 isn't present, sata0:0 is off, scsi9 and unit 999 are out of range.
    assert_eq!(devices.len(), 2, "{devices:?}");
    assert_eq!(devices[0].kind, DeviceKind::Other("rawdisk".into()));
    assert_eq!(devices[1].bus, Bus::Ide);
    assert_eq!(devices[1].kind, DeviceKind::CdHost);
}

#[test]
fn odd_lines_are_skipped_and_empty_files_refused() {
    let vmx = parse(
        b"# comment\n\nno equals here\nbad key! = \"x\"\n  spaced.key   =   unquoted  \nx = \"|zz|4\"\n",
    )
    .unwrap();
    assert_eq!(vmx.get("spaced.key"), Some("unquoted"));
    assert_eq!(vmx.get("bad key!"), None);
    assert_eq!(vmx.get("x"), Some("|zz|4"));
    assert!(parse(b"").is_err());
    assert!(parse(b"# only a comment\n").is_err());
    assert!(parse(&vec![b'a'; MAX_VMX + 1]).is_err());
    let many = "a = \"1\"\n".repeat(MAX_LINES + 1);
    assert!(parse(many.as_bytes()).is_err());
    let long = format!("a = \"{}\"\n", "x".repeat(MAX_VALUE + 1));
    assert!(parse(long.as_bytes()).is_err());
    // Not UTF-8 (an old file in another encoding): read with the odd bytes replaced.
    let vmx = parse(b"displayName = \"caf\xe9\"\n").unwrap();
    assert_eq!(vmx.get("displayname"), Some("caf\u{fffd}"));
    assert_eq!(vmx.number("displayname"), None);
    assert_eq!(
        parse(b"n = \"99999999999999999999999\"")
            .unwrap()
            .number("n"),
        None
    );
}

fn edited(source: &'static str) -> impl proptest::strategy::Strategy<Value = Vec<u8>> {
    use proptest::prelude::*;
    let edit = (
        any::<proptest::sample::Index>(),
        0_usize..32,
        prop_oneof![
            Just(String::new()),
            Just("\"".to_owned()),
            Just("|".to_owned()),
            Just("|0".to_owned()),
            Just("\n".to_owned()),
            Just("=".to_owned()),
            Just(":".to_owned()),
            Just("18446744073709551616".to_owned()),
            Just("scsi3:64.present = \"TRUE\"\n".to_owned()),
            Just("ethernet9.present = \"TRUE\"\n".to_owned()),
            "\\PC{0,8}",
        ],
    );
    proptest::collection::vec(edit, 1..6).prop_map(move |edits| {
        let mut text: Vec<char> = source.chars().collect();
        for (at, length, insert) in edits {
            let at = at.index(text.len() + 1);
            let end = (at + length).min(text.len());
            text.splice(at..end, insert.chars());
        }
        text.into_iter().collect::<String>().into_bytes()
    })
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1500))]

    // M9.6's rule for every parser of outside input: edited files are read into
    // something bounded, or refused, and never panic.
    #[test]
    fn edited_vmx_files_are_read_or_refused(
        source in proptest::prop_oneof![edited(LINUX), edited(WINDOWS)],
    ) {
        if let Ok(vmx) = parse(&source) {
            let devices = vmx.devices();
            proptest::prop_assert!(devices.len() <= MAX_DEVICES);
            for device in &devices {
                proptest::prop_assert!(device.controller <= MAX_CONTROLLER);
                proptest::prop_assert!(device.unit <= MAX_UNIT);
            }
            proptest::prop_assert!(vmx.ethernets().len() <= MAX_ETHERNET as usize + 1);
            let _ = (vmx.number("memsize"), vmx.flag("firmware"), vmx.shared_folders());
        }
    }

    #[test]
    fn any_bytes_are_read_or_refused(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..2048)) {
        if let Ok(vmx) = parse(&bytes) {
            let _ = (vmx.devices(), vmx.ethernets());
        }
    }
}
