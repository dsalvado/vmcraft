use serde_json::json;

use super::*;

fn running() -> serde_json::Value {
    json!({
        "running": true,
        "accelerator": "kvm",
        "cpus": 2,
        "cpu_model": "host",
        "memory_mib": 2048,
        "displays": 1,
        "disks": [{"id": "disk0", "bus": "virtio", "read_bytes": 1024, "written_bytes": 0}],
        "cdroms": [
            {"id": "cd0", "image": "/isos/old.iso", "inserted": "/isos/new.iso"},
            {"id": "cd1", "image": null, "inserted": null}
        ],
        "nics": [{"id": "net0", "model": "virtio-net", "mac": "52:54:00:12:34:56",
                  "mode": "host-only", "network": "lab", "connected": false}],
        "usb": [{"port": "1-2", "name": "Stick\u{7}"}],
        "usb_rules": 1,
        "shares": [{"name": "docs", "host_path": "/home/me/docs", "read_only": true}]
    })
}

#[test]
fn answers_are_read_defensively() {
    let devices = Devices::from_answer(&running());
    assert!(devices.running);
    assert_eq!(devices.accelerator.as_deref(), Some("kvm"));
    assert_eq!(devices.disks[0].bytes, Some((1024, 0)));
    assert_eq!(
        devices.cdroms[0].holds(),
        Some("/isos/new.iso"),
        "QEMU's answer wins"
    );
    assert_eq!(devices.cdroms[1].holds(), None);
    assert_eq!(devices.nics[0].attached(), "Host-only lab");
    assert_eq!(devices.nics[0].connected, Some(false));
    assert_eq!(devices.usb[0].1, "Stick", "control characters are dropped");
    // Junk leaves things out instead of failing.
    let junk = Devices::from_answer(&json!({"disks": [{"bus": 3}], "nics": "x", "cpus": "2"}));
    assert!(junk.disks.is_empty() && junk.nics.is_empty());
    assert_eq!(junk.cpus, 0);
    // A shut-down VM's drive shows the spec's image.
    let stopped = Devices::from_answer(&json!({"cdroms": [{"id": "cd0", "image": "/a/b.iso"}]}));
    assert_eq!(stopped.cdroms[0].holds(), Some("/a/b.iso"));
}

#[test]
fn tooltips_say_what_each_device_does() {
    let devices = Devices::from_answer(&running());
    assert!(
        devices
            .tooltip(Item::Disks)
            .contains("disk0 (virtio): read 1.0 KiB, written 0 bytes")
    );
    assert!(devices.tooltip(Item::Cdroms).contains("cd0: new.iso"));
    assert!(devices.tooltip(Item::Cdroms).contains("cd1: Empty"));
    assert!(
        devices
            .tooltip(Item::Network)
            .contains("net0: Host-only lab, cable pulled out")
    );
    assert!(devices.tooltip(Item::Usb).contains("Stick"));
    assert!(
        devices
            .tooltip(Item::Shares)
            .contains("docs: /home/me/docs (read only)")
    );
    assert!(
        devices
            .tooltip(Item::Processor)
            .contains("2 processors (host), 2048 MiB")
    );
    assert!(devices.tooltip(Item::Processor).contains("KVM"));
    let slow = Devices::from_answer(&json!({"accelerator": "tcg", "cpus": 1}));
    assert!(slow.tooltip(Item::Processor).contains("Emulated"));
}

#[test]
fn the_disk_icon_lights_while_the_disks_work() {
    let mut bar = DeviceBar::new("/vms/a");
    assert!(bar.due(0.0));
    bar.load(Ok(running()), 0.0);
    assert!(!bar.lit(0.1), "the first read only sets the count");
    assert!(!bar.due(0.5));
    assert!(bar.due(1.0));
    bar.load(Ok(running()), 1.0);
    assert!(!bar.lit(1.1), "no change, no light");
    let mut busier = running();
    busier["disks"][0]["written_bytes"] = json!(4096);
    bar.load(Ok(busier), 2.0);
    assert!(bar.lit(2.1));
    assert!(!bar.lit(4.0), "the light goes out");
    bar.load(Err("gone".into()), 5.0);
    assert!(
        bar.devices().is_some(),
        "a failed read keeps the last devices"
    );
    bar.refresh();
    assert!(bar.due(5.1));
}

#[test]
fn sizes_read_well() {
    assert_eq!(bytes(0), "0 bytes");
    assert_eq!(bytes(1536), "1.5 KiB");
    assert_eq!(bytes(3 * 1024 * 1024 * 1024), "3.0 GiB");
    assert_eq!(bytes(u64::MAX).split(' ').nth(1), Some("GiB"));
    assert_eq!(disc_name(Some("/a/b/c.iso")), "c.iso");
    assert_eq!(disc_name(None), "Empty");
}
