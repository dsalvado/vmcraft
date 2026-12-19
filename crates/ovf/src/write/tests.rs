#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::manifest::Manifest;
use crate::{Algorithm, Hashes, envelope, ova};

fn sample() -> Descriptor {
    Descriptor {
        name: "Web <server> & \"db\"".into(),
        annotation: Some("Made with care".into()),
        os: Os {
            cim_id: 101,
            description: "Linux (64-bit)".into(),
            vmw_type: "otherLinux64Guest".into(),
            vbox_type: "Linux_64".into(),
        },
        cpus: 2,
        memory_mib: 2048,
        efi: true,
        secure_boot: true,
        disks: vec![
            OutDisk {
                href: "web-disk1.vmdk".into(),
                file_size: 1234,
                capacity_bytes: 20 << 30,
            },
            OutDisk {
                href: "web-disk2.vmdk".into(),
                file_size: 99,
                capacity_bytes: 1 << 30,
            },
        ],
        cdrom: true,
        nics: vec!["52:54:00:12:34:56".into()],
    }
}

#[test]
fn the_descriptor_reads_back_as_what_was_written() {
    let text = descriptor(&sample()).unwrap();
    let e = envelope::parse(&text).unwrap();
    assert_eq!(e.name, "Web <server> & \"db\"");
    assert_eq!(e.annotation.as_deref(), Some("Made with care"));
    assert_eq!(e.os_id, Some(101));
    assert_eq!(e.os_type.as_deref(), Some("otherLinux64Guest"));
    assert_eq!(e.os_description.as_deref(), Some("Linux (64-bit)"));
    assert_eq!(e.cpus(), Some(2));
    assert_eq!(e.memory_mib(), Some(2048));
    assert!(e.efi && e.secure_boot && !e.tpm);
    assert_eq!(e.files.len(), 2);
    assert_eq!(e.files[0].href, "web-disk1.vmdk");
    assert_eq!(e.files[0].size, Some(1234));
    assert_eq!(e.disks[0].capacity_bytes, 20 << 30);
    assert_eq!(e.disks[1].file_ref.as_deref(), Some("file2"));
    assert_eq!(e.disks[0].format.as_deref(), Some(STREAM_OPTIMIZED));
    let types: Vec<u32> = e.items.iter().map(|i| i.resource_type).collect();
    assert_eq!(types, [3, 4, 20, 17, 17, 15, 10]);
    let nic = e.items.iter().find(|i| i.resource_type == 10).unwrap();
    assert_eq!(nic.address.as_deref(), Some("52:54:00:12:34:56"));
    assert_eq!(nic.sub_type.as_deref(), Some("E1000"));
    assert_eq!(nic.connection.as_deref(), Some(NETWORK));
    let disk = e.items.iter().find(|i| i.resource_type == 17).unwrap();
    assert_eq!(disk.host_resource.as_deref(), Some("ovf:/disk/vmdisk1"));
    assert_eq!(disk.parent.as_deref(), Some("3"));
    assert_eq!(disk.address_on_parent, Some(0));
    let cdrom = e.items.iter().find(|i| i.resource_type == 15).unwrap();
    assert_eq!(cdrom.address_on_parent, Some(2));
}

#[test]
fn each_item_s_elements_are_in_alphabetical_order() {
    let text = descriptor(&sample()).unwrap();
    for item in text.split("<Item>").skip(1) {
        let body = item.split("</Item>").next().unwrap();
        let names: Vec<&str> = body
            .lines()
            .filter_map(|l| l.trim().strip_prefix("<rasd:"))
            .map(|l| l.split('>').next().unwrap())
            .collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
    }
}

#[test]
fn a_bare_vm_and_bad_names_are_handled() {
    let mut bare = sample();
    bare.disks.clear();
    bare.cdrom = false;
    bare.nics.clear();
    bare.efi = false;
    bare.annotation = None;
    bare.name = "a\u{1}b".into();
    let text = descriptor(&bare).unwrap();
    let e = envelope::parse(&text).unwrap();
    assert_eq!(e.name, "ab");
    assert!(!e.efi);
    assert!(e.disks.is_empty() && e.files.is_empty());
    assert!(!text.contains("NetworkSection") && !text.contains("DiskSection"));

    let mut bad = sample();
    bad.disks[0].href = "../x.vmdk".into();
    assert!(descriptor(&bad).is_err());
}

#[test]
fn an_ova_packs_the_descriptor_first_and_reads_back_with_its_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let disk = dir.path().join("source.vmdk");
    let bytes: Vec<u8> = (0..3000u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(&disk, &bytes).unwrap();
    let mut seen = 0;
    let sum = sha256_file(&disk, &mut |n| {
        seen += n;
        true
    })
    .unwrap();
    assert_eq!(seen, 3000);
    assert_eq!(sum, Hashes::of(&bytes).sha256);
    let text = descriptor(&sample()).unwrap();
    let ovf_sum = Hashes::of(text.as_bytes()).sha256;
    let mf = manifest(&[
        ("vm.ovf".into(), ovf_sum.clone()),
        ("web-disk1.vmdk".into(), sum.clone()),
    ]);
    assert_eq!(
        mf,
        format!("SHA256(vm.ovf)= {ovf_sum}\nSHA256(web-disk1.vmdk)= {sum}\n")
    );
    let out = dir.path().join("vm.ova");
    let files = [
        Packed::Text {
            name: "vm.ovf".into(),
            text: text.clone(),
        },
        Packed::Text {
            name: "vm.mf".into(),
            text: mf.clone(),
        },
        Packed::File {
            name: "web-disk1.vmdk".into(),
            path: disk.clone(),
        },
    ];
    let mut copied = 0;
    pack(&out, &files, &mut |n| {
        copied += n;
        true
    })
    .unwrap();
    assert_eq!(copied, 3000);
    assert_eq!(std::fs::metadata(&out).unwrap().len() % 512, 0);
    assert_eq!(ova::read_descriptor(&out).unwrap(), ("vm.ovf".into(), text));

    let into = dir.path().join("unpacked");
    std::fs::create_dir(&into).unwrap();
    let unpacked = ova::unpack(&out, &into, &mut |_| true).unwrap();
    let names: Vec<&str> = unpacked.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["vm.ovf", "vm.mf", "web-disk1.vmdk"]);
    let manifest = Manifest::parse(&mf).unwrap();
    assert_eq!(manifest.strongest(), Some(Algorithm::Sha256));
    for entry in unpacked.entries.iter().filter(|e| e.name != "vm.mf") {
        assert!(manifest.check(&entry.name, &entry.sums).unwrap());
    }
    assert_eq!(std::fs::read(into.join("web-disk1.vmdk")).unwrap(), bytes);

    // Nothing is overwritten, and a cancel leaves nothing behind.
    assert!(pack(&out, &files, &mut |_| true).is_err());
    let other = dir.path().join("other.ova");
    assert!(matches!(
        pack(&other, &files, &mut |_| false),
        Err(OvfError::Cancelled)
    ));
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains("other"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let backwards = [files[2].clone(), files[0].clone()];
    assert!(pack(&other, &backwards, &mut |_| true).is_err());
}
