#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use isolation::{Core, Node, PagePool, Resctrl};

use super::*;

fn no_rdt() -> Resctrl {
    Resctrl {
        cache: false,
        bandwidth: false,
        kernel: false,
        mounted: None,
        closids: None,
        groups: None,
    }
}

fn report(cores: Vec<Core>, nodes: Vec<Node>, pools: Vec<PagePool>) -> Report {
    let mut threads: Vec<u32> = cores.iter().flat_map(|c| c.threads.clone()).collect();
    threads.sort_unstable();
    Report {
        threads,
        cores,
        isolated: Vec::new(),
        nohz_full: Vec::new(),
        nodes,
        huge_pages: pools,
        resctrl: no_rdt(),
        cgroup_controllers: Vec::new(),
        cgroup: None,
        iommu: false,
        cpu_vendor: None,
        sr_iov: Vec::new(),
        systemd: true,
    }
}

/// 4 cores with 2 threads (t and t + 4), one node, `pages` free 2 MiB pages.
fn laptop(pages: u64) -> Report {
    let cores = (0..4)
        .map(|c| Core {
            threads: vec![c, c + 4],
            node: Some(0),
        })
        .collect();
    report(
        cores,
        vec![Node {
            id: 0,
            cpus: (0..8).collect(),
            memory_mib: Some(16384),
            free_mib: Some(8192),
            huge_pages: Vec::new(),
        }],
        vec![PagePool {
            size_kib: 2048,
            total: pages,
            free: pages,
        }],
    )
}

/// Two nodes of 4 cores without SMT (0-3 and 4-7), each with `pages` 1 GiB pages.
fn server(pages: [u64; 2]) -> Report {
    let cores = (0..8)
        .map(|c| Core {
            threads: vec![c],
            node: Some(c / 4),
        })
        .collect();
    let node = |id: u32| Node {
        id,
        cpus: (id * 4..id * 4 + 4).collect(),
        memory_mib: Some(65536),
        free_mib: Some(1000 * u64::from(id + 1)),
        huge_pages: vec![PagePool {
            size_kib: 1_048_576,
            total: pages[id as usize],
            free: pages[id as usize],
        }],
    };
    report(
        cores,
        vec![node(0), node(1)],
        vec![PagePool {
            size_kib: 1_048_576,
            total: pages[0] + pages[1],
            free: pages[0] + pages[1],
        }],
    )
}

fn vm(cpus: u32, memory_mib: u64, isolation: serde_json::Value) -> VmSpec {
    VmSpec::from_json(
        &serde_json::json!({
            "spec_version": spec::SPEC_VERSION,
            "id": Uuid::new_v4(),
            "name": "db",
            "guest": {"family": "linux"},
            "arch": "x86_64",
            "machine": {"type": "q35", "version": "8.2"},
            "cpu": {"count": cpus, "model": "host"},
            "memory_mib": memory_mib,
            "firmware": {"type": "bios"},
            "isolation": isolation,
        })
        .to_string(),
    )
    .unwrap()
}

fn cores() -> serde_json::Value {
    serde_json::json!({"dedicated_cores": true, "emulator_core": true})
}

#[test]
fn a_regular_vm_or_one_with_only_a_weight_holds_nothing() {
    let host = laptop(0);
    assert_eq!(
        place(&host, &vm(2, 1024, serde_json::json!({})), &[]),
        Ok(None)
    );
    let weighted = vm(
        2,
        1024,
        serde_json::json!({"cpu_weight": 50, "cpu_limit_percent": 100}),
    );
    assert_eq!(place(&host, &weighted, &[]), Ok(None));
}

#[test]
fn virtual_cpus_fill_whole_cores_and_cpu_0s_core_comes_last() {
    let host = laptop(0);
    let first = place(&host, &vm(4, 1024, cores()), &[]).unwrap().unwrap();
    assert_eq!(first.cores, [vec![1, 5], vec![2, 6]]);
    assert_eq!(first.emulator, Some(vec![3, 7]));
    assert_eq!(first.core_count(), 3);
    // An odd count still takes whole cores: 3 virtual CPUs on 2 cores.
    let odd = place(
        &host,
        &vm(3, 1024, serde_json::json!({"dedicated_cores": true})),
        &[],
    )
    .unwrap()
    .unwrap();
    assert_eq!(odd.cores, [vec![1, 5], vec![2, 6]]);
    assert_eq!(odd.emulator, None);
}

#[test]
fn one_core_always_stays_with_the_host_and_held_cores_are_skipped() {
    let host = laptop(0);
    let first = place(&host, &vm(4, 1024, cores()), &[]).unwrap().unwrap();
    let why = place(&host, &vm(2, 1024, cores()), std::slice::from_ref(&first)).unwrap_err();
    assert_eq!(
        why,
        "This VM needs 2 cores; 1 of 4 cores are free, and one always stays with this computer."
    );
    let small = place(
        &host,
        &vm(2, 1024, serde_json::json!({"dedicated_cores": true})),
        &[],
    )
    .unwrap()
    .unwrap();
    let both = place(
        &host,
        &vm(2, 1024, serde_json::json!({"dedicated_cores": true})),
        &[small],
    )
    .unwrap()
    .unwrap();
    assert_eq!(both.cores, [vec![2, 6]], "the first VM's core is skipped");
    let why = place(
        &host,
        &vm(16, 1024, serde_json::json!({"dedicated_cores": true})),
        &[],
    )
    .unwrap_err();
    assert_eq!(
        why,
        "This VM needs 8 cores; 4 of 4 cores are free, and one always stays with this computer."
    );
}

#[test]
fn cores_the_kernel_isolates_are_used_first() {
    let mut host = server([0, 0]);
    host.isolated = vec![6, 7];
    let hold = place(
        &host,
        &vm(2, 1024, serde_json::json!({"dedicated_cores": true})),
        &[],
    )
    .unwrap()
    .unwrap();
    assert_eq!(hold.cores, [vec![6], vec![7]]);
    assert_eq!(hold.node, None, "not bound unless asked");
}

#[test]
fn numa_binding_takes_cores_and_pages_from_one_node() {
    let host = server([8, 2]);
    let bound = serde_json::json!({"dedicated_cores": true, "numa_bind": true, "huge_pages": "1g"});
    // 3 cores and 4 GiB: node 0 has the pages, node 1 doesn't.
    let hold = place(&host, &vm(3, 4096, bound.clone()), &[])
        .unwrap()
        .unwrap();
    assert_eq!(hold.node, Some(0));
    assert_eq!(hold.cores, [vec![1], vec![2], vec![3]]);
    assert_eq!(
        hold.huge_pages,
        Some(Pages {
            size_kib: 1_048_576,
            count: 4,
            node: Some(0)
        })
    );
    // Node 0 has one core left and 4 pages; node 1 has 4 cores and 2 pages.
    let why = place(
        &host,
        &vm(2, 4096, bound.clone()),
        std::slice::from_ref(&hold),
    )
    .unwrap_err();
    assert!(why.contains("on NUMA node 1"), "{why}");
    let small = place(&host, &vm(2, 2048, bound), &[hold]).unwrap().unwrap();
    assert_eq!(small.node, Some(1));
    assert_eq!(small.cores, [vec![4], vec![5]]);
}

#[test]
fn memory_bound_without_dedicated_cores_goes_to_the_node_with_most_free_memory() {
    let host = server([0, 0]);
    let hold = place(
        &host,
        &vm(2, 1024, serde_json::json!({"numa_bind": true})),
        &[],
    )
    .unwrap()
    .unwrap();
    assert_eq!((hold.node, hold.cores.len()), (Some(1), 0));
    // One node: nothing to bind.
    let laptop = laptop(0);
    let hold = place(
        &laptop,
        &vm(2, 1024, serde_json::json!({"numa_bind": true})),
        &[],
    )
    .unwrap()
    .unwrap();
    assert_eq!(hold.node, None);
}

#[test]
fn huge_pages_count_against_the_pool_less_what_others_hold() {
    let host = laptop(1024);
    let pages = serde_json::json!({"huge_pages": "2m"});
    let first = place(&host, &vm(2, 1536, pages.clone()), &[])
        .unwrap()
        .unwrap();
    assert_eq!(first.huge_pages.unwrap().count, 768);
    let why = place(&host, &vm(2, 1024, pages.clone()), &[first]).unwrap_err();
    assert_eq!(
        why,
        "This VM needs 512 2 MiB pages; 256 are reserved and free for it."
    );
    let why = place(
        &host,
        &vm(2, 1024, serde_json::json!({"huge_pages": "1g"})),
        &[],
    )
    .unwrap_err();
    assert_eq!(why, "This computer's kernel doesn't offer 1 GiB pages.");
}

#[test]
fn a_cache_share_needs_a_free_group() {
    let share = serde_json::json!({"dedicated_cores": true, "cache_share": true});
    let mut host = laptop(0);
    let why = place(&host, &vm(2, 1024, share.clone()), &[]).unwrap_err();
    assert!(why.contains("can't share out its cache"), "{why}");
    host.resctrl = Resctrl {
        cache: true,
        bandwidth: true,
        kernel: true,
        mounted: Some("/sys/fs/resctrl".into()),
        closids: Some(4),
        groups: Some(1),
    };
    // 4 groups: the default, one another program made, two for VMs.
    let first = place(&host, &vm(2, 1024, share.clone()), &[])
        .unwrap()
        .unwrap();
    assert!(first.cache_share);
    let second = place(
        &host,
        &vm(2, 1024, share.clone()),
        std::slice::from_ref(&first),
    )
    .unwrap()
    .unwrap();
    let why = place(&host, &vm(1, 1024, share), &[first, second]).unwrap_err();
    assert!(why.contains("taken"), "{why}");
}
