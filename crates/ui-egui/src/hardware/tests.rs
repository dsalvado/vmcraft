#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use serde_json::json;

use super::*;

fn info() -> Value {
    json!({
        "spec": {
            "arch": "x86_64",
            "cdroms": [{"id": "cd0", "image": "/isos/alpine-virt-3.25.0-x86_64.iso"}, {"id": "cd1"}],
            "cpu": {"count": 4, "model": "host"},
            "disks": [{"id": "disk0", "bus": "virtio-scsi"}, {"id": "disk1", "bus": "sata"}],
            "firmware": {"type": "uefi", "secure_boot": true},
            "guest": {"family": "windows", "variant": "windows-11"},
            "machine": {"type": "q35", "version": "8.2"},
            "memory_mib": 8192,
            "nics": [
                {"id": "net0", "network": {"mode": "nat"}},
                {"id": "net1", "network": {"mode": "host-only", "network": "lab"}},
                {"id": "net2", "network": {"mode": "disconnected"}}
            ],
            "shared_folders": [{"name": "projects"}],
            "tpm": true,
            "usb": [{"vendor": "0781", "product": "5583"}]
        },
        "disk_sizes": {"disk0": 34359738368_u64, "disk1": null},
        "sound": {"output": "pipewire"},
        "display": {"heads": 2},
        "isolation": "regular"
    })
}

fn line(devices: &[Device], label: &str) -> String {
    devices
        .iter()
        .find(|d| d.label == label)
        .map(|d| d.value.clone())
        .unwrap_or_else(|| panic!("no {label} in {devices:?}"))
}

#[test]
fn every_device_is_labelled_with_what_it_has() {
    let devices = devices(&info());
    assert_eq!(line(&devices, "Memory"), "8 GiB");
    assert_eq!(line(&devices, "Processors"), "4 (this computer's CPU)");
    assert_eq!(line(&devices, "Hard disk (SCSI)"), "32 GiB");
    assert_eq!(line(&devices, "Hard disk (SATA)"), "Size unknown");
    let drives: Vec<&str> = devices
        .iter()
        .filter(|d| d.label == "CD/DVD")
        .map(|d| d.value.as_str())
        .collect();
    assert_eq!(drives, ["alpine-virt-3.25.0-x86_64.iso", "Empty"]);
    assert_eq!(line(&devices, "Network adapter 1"), "NAT (this VM's own)");
    assert_eq!(
        line(&devices, "Network adapter 2"),
        "Host-only network: lab"
    );
    assert_eq!(line(&devices, "Network adapter 3"), "Not connected");
    assert_eq!(line(&devices, "USB controller"), "USB 3, 1 device rule");
    assert_eq!(line(&devices, "Sound card"), "Plays through PipeWire");
    assert_eq!(line(&devices, "Display"), "2 monitors");
    assert_eq!(line(&devices, "Firmware"), "UEFI with Secure Boot");
    assert_eq!(line(&devices, "Trusted Platform Module"), "TPM 2.0");
    assert_eq!(line(&devices, "Shared folders"), "1 folder");
    assert_eq!(devices[0].label, "Memory", "memory comes first");
}

#[test]
fn one_adapter_has_no_number_and_odd_answers_say_unknown() {
    let devices = devices(&json!({
        "spec": {"nics": [{"network": {"mode": "bridged", "network": "lan"}}], "cpu": {"count": 2, "model": "x86-64-v3"}},
        "sound": {"output": "none"}
    }));
    assert_eq!(line(&devices, "Network adapter"), "Bridged network: lan");
    assert_eq!(line(&devices, "Processors"), "2 (x86-64-v3)");
    assert_eq!(line(&devices, "Memory"), "Unknown");
    assert_eq!(line(&devices, "Sound card"), "Silent (no sound server)");
    assert_eq!(line(&devices, "Firmware"), "Unknown");
    assert!(devices.iter().all(|d| d.label != "Trusted Platform Module"));

    // Not even a spec: the basics still show, as unknown.
    let hostile = super::devices(&json!("hostile"));
    assert_eq!(line(&hostile, "Memory"), "Unknown");
    assert_eq!(line(&hostile, "Processors"), "Unknown");
}

#[test]
fn hostile_lists_and_names_are_bounded() {
    let disks: Vec<Value> = (0..100)
        .map(|n| json!({"id": format!("d{n}"), "bus": "nvme"}))
        .collect();
    let long = "x".repeat(10_000);
    let devices = devices(&json!({"spec": {"disks": disks, "cdroms": [{"image": long}]}}));
    assert_eq!(
        devices.iter().filter(|d| d.icon == "drive").count(),
        MAX_EACH
    );
    assert!(line(&devices, "CD/DVD").chars().count() <= MAX_TEXT);
}

#[test]
fn sizes_read_as_people_say_them() {
    assert_eq!(bytes_words(0), "0 bytes");
    assert_eq!(bytes_words(512), "512 bytes");
    assert_eq!(bytes_words(1536), "1.5 KiB");
    assert_eq!(bytes_words(64 << 30), "64 GiB");
    assert_eq!(bytes_words(u64::MAX), "16777216 TiB");
    assert_eq!(memory_words(512), "512 MiB");
    assert_eq!(memory_words(4096), "4 GiB");
    assert_eq!(memory_words(3072), "3 GiB");
    assert_eq!(memory_words(1536), "1.5 GiB");
}

#[test]
fn details_name_the_guest_machine_and_bundle() {
    let details = details(&info(), "/vms/Win 11.vmcraft");
    let value = |name: &str| {
        details
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .unwrap()
    };
    assert_eq!(value("Guest OS"), "Windows (windows-11)");
    assert_eq!(value("Machine"), "q35 8.2, x86_64");
    assert_eq!(
        value("Isolation"),
        "Regular · shares processors and memory with other VMs."
    );
    assert_eq!(value("Bundle"), "/vms/Win 11.vmcraft");
}

#[test]
fn a_partially_isolated_vm_says_what_it_goes_without_and_what_it_holds() {
    let info = json!({
        "isolation": "partially-isolated",
        "isolation_label": "Partially isolated",
        "isolation_held": {
            "cores": "1-2,5-6",
            "emulator": "3,7",
            "huge_pages": {"size_kib": 2048, "count": 1024},
            "cache_group": false,
        },
        "spec": {"isolation": {
            "dedicated_cores": true,
            "emulator_core": true,
            "numa_bind": true,
            "huge_pages": "2m",
        }},
    });
    let details = details(&info, "/vms/x");
    let value = |name: &str| {
        details
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .unwrap()
    };
    assert_eq!(
        value("Isolation"),
        "Partially isolated · everything but a cache share."
    );
    assert_eq!(
        value("Holds"),
        "Cores 1-2,5-6, QEMU's work on 3,7, 2 GiB of huge pages."
    );
}
