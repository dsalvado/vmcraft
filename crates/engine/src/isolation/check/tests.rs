#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use isolation::{Core, Node, PagePool, Resctrl};
use serde_json::json;

use super::*;

fn spec(cpus: u32, isolation: serde_json::Value) -> VmSpec {
    VmSpec::from_json(
        &json!({
            "spec_version": spec::SPEC_VERSION,
            "id": "6f1b8f0e-5a7c-4c3e-9d2b-1a2b3c4d5e6f",
            "name": "x",
            "guest": {"family": "linux"},
            "arch": "x86_64",
            "machine": {"type": "q35", "version": "8.2"},
            "cpu": {"count": cpus, "model": "host"},
            "memory_mib": 1024,
            "firmware": {"type": "bios"},
            "isolation": isolation,
        })
        .to_string(),
    )
    .unwrap()
}

/// Like this project's test computer: 4 cores of 2 threads, one node, 2 MiB pages and
/// none reserved, no cache shares, VMs in the service's cgroup.
fn laptop() -> Report {
    Report {
        threads: (0..8).collect(),
        cores: (0..4)
            .map(|c| Core {
                threads: vec![c, c + 4],
                node: Some(0),
            })
            .collect(),
        isolated: Vec::new(),
        nohz_full: Vec::new(),
        nodes: vec![Node {
            id: 0,
            cpus: (0..8).collect(),
            memory_mib: Some(63852),
            free_mib: Some(1358),
            huge_pages: Vec::new(),
        }],
        huge_pages: vec![PagePool {
            size_kib: 2048,
            total: 0,
            free: 0,
        }],
        resctrl: Resctrl {
            cache: false,
            bandwidth: false,
            kernel: false,
            mounted: None,
            closids: None,
            groups: None,
        },
        cgroup_controllers: vec!["cpu".into(), "memory".into(), "pids".into()],
        cgroup: Some("/user.slice/user@1000.service/app.slice/x-agent.service/agent".into()),
        iommu: true,
        cpu_vendor: Some("GenuineIntel".into()),
        sr_iov: Vec::new(),
        systemd: true,
    }
}

fn state_of(rows: &[Row], item: &str) -> State {
    rows.iter()
        .find(|row| row.item == item)
        .unwrap_or_else(|| panic!("no {item} row in {rows:?}"))
        .state
}

#[test]
fn a_regular_vm_has_no_isolation_rows() {
    assert!(rows(&laptop(), true, &spec(2, json!({})), &[]).is_empty());
}

#[test]
fn isolated_on_a_laptop_is_blocked_only_by_the_cache_share() {
    let isolated = serde_json::to_value(Isolation::isolated()).unwrap();
    let rows = rows(&laptop(), true, &spec(2, isolated), &[]);
    assert_eq!(state_of(&rows, CORES), State::Ok);
    assert_eq!(
        state_of(&rows, NUMA),
        State::Note,
        "one node: nothing to bind"
    );
    assert_eq!(
        state_of(&rows, PAGES),
        State::Note,
        "pages reserved at start"
    );
    assert_eq!(state_of(&rows, CACHE), State::Blocks);
    assert!(blocks(&rows));
    let cores = rows.iter().find(|row| row.item == CORES).unwrap();
    assert!(
        cores.detail.contains("2 of this computer's 4 cores"),
        "{}",
        cores.detail
    );
}

#[test]
fn partial_drops_only_what_the_host_lacks() {
    let isolated = serde_json::to_value(Isolation::isolated()).unwrap();
    let (kept, dropped) = partial(&laptop(), true, &spec(2, isolated));
    assert_eq!(dropped, [CACHE]);
    assert_eq!(
        kept,
        Isolation {
            cache_share: false,
            ..Isolation::isolated()
        }
    );
    assert_eq!(kept.preset(), spec::Preset::Partial);
}

#[test]
fn too_many_cpus_drop_the_emulator_core_first_then_the_cores() {
    let isolated = serde_json::to_value(Isolation::isolated()).unwrap();
    // 6 threads fill 3 cores; with QEMU's core that is all 4, and one stays with the host.
    let (kept, dropped) = partial(&laptop(), true, &spec(6, isolated.clone()));
    assert_eq!(dropped, [EMULATOR, CACHE]);
    assert!(kept.dedicated_cores && !kept.emulator_core);
    // 8 threads need every core: none can be dedicated.
    let (kept, dropped) = partial(&laptop(), true, &spec(8, isolated));
    assert_eq!(
        dropped,
        [CORES, CACHE],
        "the emulator core goes with the cores"
    );
    assert!(!kept.dedicated_cores && !kept.cache_share);
    assert_eq!(kept.huge_pages, Some(spec::HugePageSize::M2), "pages stay");
}

#[test]
fn cores_other_vms_hold_now_are_a_note_not_a_block() {
    let wanted = spec(4, json!({"dedicated_cores": true}));
    let other = Hold {
        vm: uuid::Uuid::nil(),
        name: "other".into(),
        cores: vec![vec![0, 4], vec![1, 5]],
        emulator: None,
        node: None,
        huge_pages: None,
        cache_share: false,
    };
    let rows = rows(&laptop(), true, &wanted, &[other]);
    let row = rows.iter().find(|row| row.item == CORES).unwrap();
    assert_eq!(row.state, State::Note, "{}", row.detail);
    assert!(row.detail.contains("starts once"), "{}", row.detail);
}

#[test]
fn missing_1g_pages_block_and_a_missing_cgroup_is_off() {
    let mut report = laptop();
    report.cgroup = Some("/user.slice/user@1000.service/app.slice/app-editor.scope".into());
    let rows = rows(
        &report,
        true,
        &spec(2, json!({"huge_pages": "1g", "cpu_weight": 200})),
        &[],
    );
    assert_eq!(state_of(&rows, PAGES), State::Blocks);
    assert_eq!(state_of(&rows, WEIGHT), State::Off);
}

#[test]
fn other_hosts_than_linux_block_dedicated_cores() {
    let rows = rows(
        &laptop(),
        false,
        &spec(2, json!({"dedicated_cores": true})),
        &[],
    );
    assert_eq!(state_of(&rows, CORES), State::Blocks);
}

#[test]
fn the_wizard_s_preview_on_a_laptop_is_partially_isolated() {
    let preview = preview(&laptop(), true, &spec(2, json!({})));
    assert_eq!(preview.preset, "partially-isolated");
    assert_eq!(preview.label, "Partially isolated");
    assert_eq!(preview.dropped, [CACHE]);
    assert_eq!(
        (preview.cores_total, preview.cores_vm, preview.emulator_core),
        (4, 1, true)
    );
    assert_eq!(preview.cores_left, 2);
    assert_eq!(state_of(&preview.rows, CORES), State::Ok);
    let cache = preview.rows.iter().find(|row| row.item == CACHE).unwrap();
    assert_eq!(cache.state, State::Off, "dropped, so the VM goes without");
    assert!(!cache.detail.is_empty());
}

#[test]
fn the_wizard_s_preview_for_8_cpus_holds_no_cores() {
    let preview = preview(&laptop(), true, &spec(8, json!({})));
    assert_eq!(preview.preset, "partially-isolated", "huge pages stay");
    assert_eq!(state_of(&preview.rows, CORES), State::Off);
    assert_eq!((preview.cores_vm, preview.cores_left), (0, 4));
}

#[test]
fn the_wizard_s_preview_off_linux_holds_no_cores_and_blocks_nothing() {
    let mut report = laptop();
    report.huge_pages.clear();
    let preview = preview(&report, false, &spec(2, json!({})));
    assert_eq!(preview.cores_vm, 0);
    assert!(
        preview.rows.iter().all(|row| row.state != State::Blocks),
        "{:?}",
        preview.rows
    );
}
