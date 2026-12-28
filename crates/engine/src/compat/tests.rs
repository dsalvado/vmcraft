#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use serde_json::{Value, json};

use super::*;
use crate::firmware::Firmware as Installed;

const SPEC: &str = include_str!("../../../spec/tests/data/v1-windows-11.json");

fn spec_with(change: impl FnOnce(&mut Value)) -> VmSpec {
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    change(&mut value);
    VmSpec::from_json(&value.to_string()).unwrap()
}

fn ovmf(secure_boot: bool) -> Installed {
    Installed {
        name: "test.json".into(),
        description: String::new(),
        arch: spec::Arch::X86_64,
        machines: vec!["pc-q35-*".into()],
        code: "/fw/CODE.fd".into(),
        vars_template: "/fw/VARS.fd".into(),
        features: if secure_boot {
            vec!["secure-boot".into(), "enrolled-keys".into()]
        } else {
            Vec::new()
        },
    }
}

/// A host with everything the example VM needs.
fn full_host() -> Host {
    let mut host = Host::empty(PathBuf::from("/run/test"));
    host.qemu_x86_64 = Some("/usr/bin/qemu-system-x86_64".into());
    host.qemu_version = Some((11, 2));
    host.machine_versions = vec![(11, 2), (10, 1), (8, 2)];
    host.firmware = vec![ovmf(true)];
    host.swtpm = Some("/usr/bin/swtpm".into());
    host.vdagent = true;
    host.usb_host = true;
    host.vhost_net = true;
    host.virtiofsd = Some("/usr/libexec/virtiofsd".into());
    host
}

fn row<'a>(rows: &'a [Row], item: &str) -> &'a Row {
    rows.iter()
        .find(|row| row.item == item)
        .unwrap_or_else(|| panic!("no {item} row in {rows:?}"))
}

#[test]
fn a_host_with_everything_runs_the_vm() {
    let rows = check(&full_host(), &spec_with(|_| {}), None, &Facts::default());
    assert!(starts(&rows), "{rows:?}");
    for item in [
        "Architecture",
        "Machine version",
        "Firmware",
        "TPM",
        "Processor model",
    ] {
        assert_eq!(row(&rows, item).state, State::Ok, "{item}");
    }
    // Needs the VM doesn't have get no row.
    assert!(
        rows.iter()
            .all(|r| r.item != "USB devices" && r.item != "Shared folders")
    );
}

#[test]
fn what_blocks_a_start_is_said_with_the_reason() {
    let mut host = full_host();
    host.machine_versions = vec![(8, 2)];
    host.qemu_version = Some((8, 2));
    host.firmware = vec![ovmf(false)];
    host.swtpm = None;
    let spec = spec_with(|v| v["machine"]["version"] = json!("10.1"));
    let rows = check(&host, &spec, None, &Facts::default());
    assert!(!starts(&rows));
    assert_eq!(row(&rows, "Machine version").state, State::Blocks);
    assert!(row(&rows, "Machine version").detail.contains("10.1"));
    let firmware = row(&rows, "Firmware");
    assert_eq!(firmware.state, State::Blocks);
    assert!(
        firmware.detail.contains("Secure Boot"),
        "{}",
        firmware.detail
    );
    assert_eq!(row(&rows, "TPM").state, State::Blocks);

    let none = Host::empty(PathBuf::from("/run/test"));
    let rows = check(&none, &spec_with(|_| {}), None, &Facts::default());
    assert_eq!(row(&rows, "Architecture").state, State::Blocks);
}

#[test]
fn what_a_qemu_build_lacks_turns_off_instead_of_blocking() {
    let mut host = full_host();
    host.vdagent = false;
    host.usb_host = false;
    host.vhost_net = false;
    let spec = spec_with(|v| {
        v["clipboard"] = json!(true);
        v["usb"] = json!([{"vendor": "0781", "product": "5583"}]);
        v["nics"][0]["network"] = json!({"mode": "host-only", "network": "lab"});
    });
    let rows = check(&host, &spec, None, &Facts::default());
    assert!(starts(&rows), "{rows:?}");
    for item in ["Clipboard", "USB devices", "Network speed"] {
        assert_eq!(row(&rows, item).state, State::Off, "{item}");
    }
}

#[test]
fn a_host_that_cant_draw_3d_runs_the_vm_without() {
    let spec = spec_with(|v| {
        v["guest"]["family"] = json!("linux");
        v["graphics_3d"] = json!(true);
    });
    let mut host = full_host();
    host.graphics_3d = Err("No GPU.".into());
    let rows = check(&host, &spec, None, &Facts::default());
    let graphics = row(&rows, "3D graphics");
    assert_eq!(graphics.state, State::Off);
    assert!(graphics.detail.starts_with("No GPU."), "{graphics:?}");
    host.graphics_3d = Ok("/dev/dri/renderD128".into());
    let rows = check(&host, &spec, None, &Facts::default());
    assert_eq!(row(&rows, "3D graphics").state, State::Ok);
}

#[test]
fn saved_memory_from_a_newer_qemu_is_named() {
    let mut host = full_host();
    host.qemu_version = Some((8, 2));
    host.machine_versions = vec![(8, 2)];
    let facts = Facts {
        memory_saved_by: Some((11, 2)),
        suspended_by: Some((11, 2)),
        ..Facts::default()
    };
    let rows = check(&host, &spec_with(|_| {}), None, &facts);
    assert_eq!(row(&rows, "Snapshots with memory").state, State::Off);
    assert_eq!(row(&rows, "Suspended state").state, State::Blocks);
    let older = Facts {
        memory_saved_by: Some((8, 2)),
        ..Facts::default()
    };
    let rows = check(&host, &spec_with(|_| {}), None, &older);
    assert_eq!(row(&rows, "Snapshots with memory").state, State::Ok);
}

#[test]
fn shared_folders_need_virtiofsd_and_a_new_one_for_read_only() {
    let shared = spec_with(|v| {
        v["shared_folders"] =
            json!([{"name": "docs", "host_path": "/home/someone/docs", "read_only": true}]);
    });
    let mut host = full_host();
    let rows = check(
        &host,
        &shared,
        None,
        &Facts {
            read_only_shares: Some(false),
            ..Facts::default()
        },
    );
    assert_eq!(row(&rows, "Shared folders").state, State::Blocks);
    let rows = check(
        &host,
        &shared,
        None,
        &Facts {
            read_only_shares: Some(true),
            ..Facts::default()
        },
    );
    assert_eq!(row(&rows, "Shared folders").state, State::Note);
    host.virtiofsd = None;
    let rows = check(&host, &shared, None, &Facts::default());
    assert_eq!(row(&rows, "Shared folders").state, State::Blocks);
}

#[test]
fn the_host_cpu_model_from_another_processor_is_a_note() {
    let spec = spec_with(|v| v["cpu"]["model"] = json!("host"));
    let facts = Facts {
        origin_cpu: Some("A processor no computer has".into()),
        ..Facts::default()
    };
    let rows = check(&full_host(), &spec, None, &facts);
    let cpu = row(&rows, "Processor model");
    // This computer's own name is unknown in some sandboxes: then nothing is compared.
    if logging::host::Facts::read().cpu.is_some() {
        assert_eq!(cpu.state, State::Note);
        assert!(cpu.detail.contains("A processor no computer has"));
    }
    assert!(starts(&rows));
}

#[test]
fn networks_must_be_here_with_the_mode_the_adapter_expects() {
    let spec = spec_with(|v| {
        v["nics"][0]["network"] = json!({"mode": "host-only", "network": "lab"});
    });
    let mut networks = Networks::default();
    let rows = check(&full_host(), &spec, Some(&networks), &Facts::default());
    assert_eq!(row(&rows, "Network").state, State::Blocks);

    let private: net::Network =
        serde_json::from_value(json!({"name": "lab", "mode": "private"})).unwrap();
    networks.add(private).unwrap();
    let rows = check(&full_host(), &spec, Some(&networks), &Facts::default());
    assert_eq!(row(&rows, "Network").state, State::Blocks);

    let mut networks = Networks::default();
    let host_only: net::Network = serde_json::from_value(
        json!({"name": "lab", "mode": "host-only", "subnet": "10.9.8.0/24", "dhcp": true}),
    )
    .unwrap();
    networks.add(host_only).unwrap();
    let rows = check(&full_host(), &spec, Some(&networks), &Facts::default());
    assert_eq!(row(&rows, "Network").state, State::Ok);
}

#[test]
fn a_baseline_this_processor_lacks_is_off_and_the_best_one_named() {
    let mut host = full_host();
    let missing = vec!["avx512f".to_owned(), "pku".to_owned()];
    host.cpu_baselines = Some(
        [
            ("x86-64-v2".to_owned(), Vec::new()),
            ("x86-64-v3".to_owned(), Vec::new()),
            ("x86-64-v4".to_owned(), missing),
        ]
        .into_iter()
        .collect(),
    );
    let v4 = spec_with(|v| v["cpu"]["model"] = json!("x86-64-v4"));
    let rows = check(&host, &v4, None, &Facts::default());
    let cpu = row(&rows, "Processor model");
    assert_eq!(cpu.state, State::Off);
    assert!(cpu.detail.contains("avx512f, pku"), "{}", cpu.detail);
    assert!(
        cpu.detail.contains("x86-64-v3 runs whole"),
        "{}",
        cpu.detail
    );
    let v3 = spec_with(|_| {});
    let rows = check(&host, &v3, None, &Facts::default());
    assert_eq!(row(&rows, "Processor model").state, State::Ok);

    let own = spec_with(|v| v["cpu"]["model"] = json!("host"));
    let facts = Facts {
        origin_cpu: Some("A processor no computer has".into()),
        ..Facts::default()
    };
    let rows = check(&host, &own, None, &facts);
    if logging::host::Facts::read().cpu.is_some() {
        assert!(
            row(&rows, "Processor model")
                .detail
                .contains("x86-64-v3 is the highest")
        );
    }
}

/// QEMU with KVM says which baselines this processor runs whole: x86-64-v2 everywhere
/// vmcraft runs.
#[test]
#[ignore = "needs QEMU and KVM; run with --ignored"]
fn this_host_runs_the_lowest_baseline_whole() {
    let host = Host::detect();
    if !host.kvm || host.qemu_x86_64.is_none() {
        eprintln!("skipped: no QEMU or KVM");
        return;
    }
    let baselines = host.cpu_baselines.as_ref().expect("QEMU answered");
    assert_eq!(baselines.len(), 3, "{baselines:?}");
    assert_eq!(host.missing_features("x86-64-v2"), None, "{baselines:?}");
    assert!(host.best_baseline().is_some());
}

#[test]
fn a_tpm_blocks_until_the_setup_adds_swtpm_s_rules() {
    let mut host = full_host();
    host.swtpm_rules_missing = true;
    let rows = check(&host, &spec_with(|_| {}), None, &Facts::default());
    let tpm = row(&rows, "TPM");
    assert_eq!(tpm.state, State::Blocks);
    assert!(tpm.detail.contains("host.setup"), "{}", tpm.detail);
    // A VM without a TPM doesn't care.
    let rows = check(
        &host,
        &spec_with(|v| v["tpm"] = json!(false)),
        None,
        &Facts::default(),
    );
    assert!(rows.iter().all(|r| r.item != "TPM"));
}

#[test]
fn devices_kept_from_another_program_are_noted_or_block() {
    let spec = spec_with(|v| {
        v["disks"][0]["bus"] = json!("pvscsi");
        v["nics"][0]["model"] = json!("vmxnet3");
    });
    let mut host = full_host();
    let row = imported_devices(&host, &spec).unwrap();
    assert_eq!(row.state, State::Note);
    assert!(
        row.detail.contains("paravirtual SCSI and vmxnet3 devices"),
        "{}",
        row.detail
    );
    host.missing_imported_devices = vec!["vmxnet3".into()];
    let row = imported_devices(&host, &spec).unwrap();
    assert_eq!(row.state, State::Blocks);
    assert!(
        row.detail.contains("without the vmxnet3 device"),
        "{}",
        row.detail
    );
    assert!(imported_devices(&host, &spec_with(|_| {})).is_none());
}
