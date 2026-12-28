#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use super::*;
use crate::firmware::Firmware;

/// A computer with everything.
fn complete() -> (Host, Probe) {
    let mut host = Host::empty(PathBuf::from("/run/test"));
    host.kvm = true;
    host.qemu_x86_64 = Some("/usr/bin/qemu-system-x86_64".into());
    host.qemu_version = Some((11, 2));
    host.qemu_img = Some("/usr/bin/qemu-img".into());
    host.swtpm = Some("/usr/bin/swtpm".into());
    host.swtpm_rules_missing = false;
    host.virtiofsd = Some("/usr/libexec/virtiofsd".into());
    host.firmware = vec![Firmware {
        name: "40-edk2-x86_64-secure-enrolled.json".into(),
        description: "OVMF".into(),
        arch: spec::Arch::X86_64,
        machines: vec!["pc-q35-*".into()],
        code: "/usr/share/OVMF/OVMF_CODE.fd".into(),
        vars_template: "/usr/share/OVMF/OVMF_VARS.fd".into(),
        features: vec!["secure-boot".into()],
    }];
    host.virtio_win = Ok(crate::guest_tools::VirtioWin {
        path: "/usr/share/virtio-win/virtio-win.iso".into(),
        version: [0, 1, 285],
        installer: true,
    });
    host.vm_folder = "/home/someone/VMs".into();
    let probe = Probe {
        kvm_device: true,
        user: Some("someone".into()),
        kvm_group_listed: false,
        free_bytes: Some(500 * 1024 * 1024 * 1024),
        helper: Ok(()),
        shared_network: Ok("shared-nat".into()),
        service: true,
        appimage: None,
        iommu: true,
    };
    (host, probe)
}

fn find<'a>(items: &'a [Item], id: &str) -> &'a Item {
    items.iter().find(|item| item.id == id).unwrap()
}

#[test]
fn a_complete_computer_is_ready_with_every_item_ok() {
    let (host, probe) = complete();
    let items = check(&host, &probe);
    assert_eq!(items.len(), 12);
    for item in &items {
        assert_eq!(item.state, State::Ok, "{item:?}");
        assert_eq!(item.fix, None, "{item:?}");
        assert!(!item.detail.is_empty() && !item.needed_for.is_empty());
    }
    assert!(ready(&items));
    assert_eq!(find(&items, "qemu").detail, "QEMU 11.2.");
    assert_eq!(
        find(&items, "space").detail,
        "500.0 GiB free in /home/someone/VMs."
    );
}

#[test]
fn required_items_come_first() {
    let (host, probe) = complete();
    let levels: Vec<Level> = check(&host, &probe).iter().map(|i| i.level).collect();
    let mut sorted = levels.clone();
    sorted.sort_by_key(|level| *level as u8);
    assert_eq!(levels, sorted);
    assert_eq!(levels.first(), Some(&Level::Required));
}

#[test]
fn kvm_says_why_it_cant_open_and_how_to_fix_it() {
    let (mut host, mut probe) = complete();
    host.kvm = false;
    let items = check(&host, &probe);
    assert!(!ready(&items));
    assert_eq!(
        find(&items, "kvm").fix,
        Some(Fix::Command {
            command: "sudo usermod -aG kvm someone".into(),
            then: "Sign out and in again.".into()
        })
    );

    probe.kvm_group_listed = true;
    let items = check(&host, &probe);
    assert!(
        matches!(&find(&items, "kvm").fix, Some(Fix::Manual { what }) if what.contains("Sign out"))
    );

    probe.kvm_device = false;
    let items = check(&host, &probe);
    let kvm = find(&items, "kvm");
    assert!(kvm.detail.contains("no /dev/kvm"));
    assert!(matches!(&kvm.fix, Some(Fix::Manual { what }) if what.contains("firmware")));
}

#[test]
fn qemu_missing_or_too_old_blocks() {
    let (mut host, probe) = complete();
    host.qemu_version = Some((7, 2));
    let items = check(&host, &probe);
    let qemu = find(&items, "qemu");
    assert_eq!(qemu.state, State::Low);
    assert!(qemu.detail.contains("QEMU 7.2") && qemu.detail.contains("8.2 or newer"));
    assert!(!ready(&items));

    host.qemu_x86_64 = None;
    host.qemu_img = None;
    let items = check(&host, &probe);
    assert_eq!(find(&items, "qemu").state, State::Missing);
    assert_eq!(
        find(&items, "qemu-img").fix,
        Some(Fix::Install {
            package: "qemu-utils".into()
        })
    );
}

#[test]
fn what_the_system_setup_fixes_is_marked_so() {
    let (mut host, mut probe) = complete();
    host.swtpm_rules_missing = true;
    probe.helper = Err("no such file".into());
    probe.shared_network = Err(crate::default_network::NotReady::SetUp("no helper".into()));
    let items = check(&host, &probe);
    let by_setup: Vec<&str> = items
        .iter()
        .filter(|item| item.fix == Some(Fix::Setup))
        .map(|item| item.id)
        .collect();
    assert_eq!(by_setup, ["network-helper", "shared-network", "swtpm"]);
    // Recommended only: VMs still run.
    assert!(ready(&items));
}

#[test]
fn low_space_and_optional_items_dont_block() {
    let (mut host, mut probe) = complete();
    probe.free_bytes = Some(3 * 1024 * 1024 * 1024 / 2);
    probe.service = false;
    probe.iommu = false;
    host.virtiofsd = None;
    host.firmware.clear();
    host.virtio_win = Err("virtio-win isn't installed".into());
    let items = check(&host, &probe);
    let space = find(&items, "space");
    assert_eq!(space.state, State::Low);
    assert_eq!(space.detail, "1.5 GiB free in /home/someone/VMs.");
    assert!(
        matches!(&find(&items, "service").fix, Some(Fix::Command { command, .. }) if command.ends_with("--install-service"))
    );
    let command = |items: &[Item]| match &find(items, "service").fix {
        Some(Fix::Command { command, .. }) => command.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(command(&items), "vmcraft-agent --install-service");
    // From an AppImage, the command runs the image's file.
    probe.appimage = Some(PathBuf::from("/home/someone/Apps/vm.AppImage"));
    assert_eq!(
        command(&check(&host, &probe)),
        "/home/someone/Apps/vm.AppImage vmcraft-agent --install-service"
    );
    probe.appimage = Some(PathBuf::from("/home/someone/My Apps/it's.AppImage"));
    assert_eq!(
        command(&check(&host, &probe)),
        r"'/home/someone/My Apps/it'\''s.AppImage' vmcraft-agent --install-service"
    );
    assert_eq!(find(&items, "firmware").state, State::Missing);
    assert_eq!(
        find(&items, "virtio-win").detail,
        "virtio-win isn't installed"
    );
    assert!(ready(&items));
}

#[test]
fn items_serialize_for_the_command() {
    let (mut host, probe) = complete();
    host.qemu_img = None;
    let value = serde_json::to_value(find(&check(&host, &probe), "qemu-img")).unwrap();
    assert_eq!(value["level"], "required");
    assert_eq!(value["state"], "missing");
    assert_eq!(value["fix"]["kind"], "install");
    assert_eq!(value["fix"]["package"], "qemu-utils");
}

#[test]
fn free_space_is_read_from_the_nearest_folder_that_exists() {
    let dir = tempfile::tempdir().unwrap();
    let free = free_bytes(&dir.path().join("not/made/yet")).unwrap();
    assert!(free > 0);
}
