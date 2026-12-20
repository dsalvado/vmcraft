//! The report read from fake sysfs and procfs trees of several hosts.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;

use isolation::{PagePool, Report, Roots};

fn put(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

struct Tree {
    _dir: tempfile::TempDir,
    roots: Roots,
}

fn tree() -> Tree {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        sys: dir.path().join("sys"),
        proc: dir.path().join("proc"),
    };
    std::fs::create_dir_all(&roots.sys).unwrap();
    std::fs::create_dir_all(&roots.proc).unwrap();
    Tree { _dir: dir, roots }
}

/// Threads `0..n`, the sibling of `t` being `t + n/2` when `smt`.
fn cpus(sys: &Path, n: u32, smt: bool) {
    put(sys, "devices/system/cpu/online", &format!("0-{}\n", n - 1));
    put(sys, "devices/system/cpu/isolated", "\n");
    for t in 0..n {
        let siblings = if smt {
            let half = n / 2;
            let first = t % half;
            format!("{first},{}\n", first + half)
        } else {
            format!("{t}\n")
        };
        put(
            sys,
            &format!("devices/system/cpu/cpu{t}/topology/thread_siblings_list"),
            &siblings,
        );
    }
}

fn pool(dir: &Path, base: &str, size: u64, total: u64, free: u64) {
    put(
        dir,
        &format!("{base}/hugepages-{size}kB/nr_hugepages"),
        &format!("{total}\n"),
    );
    put(
        dir,
        &format!("{base}/hugepages-{size}kB/free_hugepages"),
        &format!("{free}\n"),
    );
}

/// This laptop: 4 cores with 2 threads, one node, IOMMU on, no RDT, no SR-IOV.
fn laptop() -> Tree {
    let t = tree();
    let (sys, proc) = (&t.roots.sys, &t.roots.proc);
    cpus(sys, 8, true);
    put(sys, "devices/system/node/node0/cpulist", "0-7\n");
    put(
        sys,
        "devices/system/node/node0/meminfo",
        "Node 0 MemTotal:       65384956 kB\nNode 0 MemFree:         1390604 kB\n",
    );
    pool(sys, "devices/system/node/node0/hugepages", 2048, 0, 0);
    pool(sys, "kernel/mm/hugepages", 2048, 0, 0);
    pool(sys, "kernel/mm/hugepages", 1_048_576, 0, 0);
    std::fs::create_dir_all(sys.join("kernel/iommu_groups/0")).unwrap();
    put(
        proc,
        "cpuinfo",
        "processor\t: 0\nvendor_id\t: GenuineIntel\nflags\t\t: fpu vme sse2 vmx\n\nprocessor\t: 1\nflags\t\t: cat_l3\n",
    );
    put(proc, "filesystems", "nodev\tsysfs\nnodev\thugetlbfs\n");
    put(proc, "mounts", "sysfs /sys sysfs rw 0 0\n");
    put(proc, "1/comm", "systemd\n");
    put(
        proc,
        "self/cgroup",
        "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope\n",
    );
    put(
        sys,
        "fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope/cgroup.controllers",
        "cpu memory pids\n",
    );
    t
}

#[test]
fn a_laptop_has_smt_cores_on_one_node_and_no_rdt() {
    let t = laptop();
    let report = Report::read(&t.roots);
    assert_eq!(report.threads, (0..8).collect::<Vec<_>>());
    assert_eq!(report.cores.len(), 4);
    assert_eq!(report.cores[1].threads, [1, 5]);
    assert_eq!(report.cores[1].node, Some(0));
    assert!(report.smt());
    assert!(report.isolated.is_empty() && report.nohz_full.is_empty());
    assert_eq!(report.nodes.len(), 1);
    assert_eq!(report.nodes[0].memory_mib, Some(63852));
    assert_eq!(report.nodes[0].free_mib, Some(1358));
    assert_eq!(
        report.pool(2048),
        Some(PagePool {
            size_kib: 2048,
            total: 0,
            free: 0
        })
    );
    assert!(report.pool(1_048_576).is_some());
    assert!(report.iommu);
    assert_eq!(report.cpu_vendor.as_deref(), Some("GenuineIntel"));
    // The second processor's flags don't count: only the first one's are read.
    assert!(!report.resctrl.cache && !report.resctrl.bandwidth);
    assert!(!report.resctrl.kernel && report.resctrl.mounted.is_none());
    assert_eq!(report.cgroup_controllers, ["cpu", "memory", "pids"]);
    assert!(report.sr_iov.is_empty());
    assert!(report.systemd);
}

/// A server: two nodes of 4 cores without SMT, isolcpus, 1 GiB pages reserved, resctrl
/// mounted with two groups made, an SR-IOV card, no systemd.
fn server() -> Tree {
    let t = tree();
    let (sys, proc) = (&t.roots.sys, &t.roots.proc);
    cpus(sys, 8, false);
    put(sys, "devices/system/cpu/isolated", "4-7\n");
    put(sys, "devices/system/cpu/nohz_full", "4-7\n");
    put(sys, "devices/system/node/node0/cpulist", "0-3\n");
    put(sys, "devices/system/node/node1/cpulist", "4-7\n");
    pool(sys, "devices/system/node/node1/hugepages", 1_048_576, 8, 6);
    pool(sys, "kernel/mm/hugepages", 1_048_576, 8, 6);
    put(
        proc,
        "cpuinfo",
        "processor\t: 0\nvendor_id\t: AuthenticAMD\nflags\t\t: fpu svm cat_l3 mba\n",
    );
    put(proc, "filesystems", "nodev\tresctrl\n");
    put(proc, "mounts", "resctrl /sys/fs/resctrl resctrl rw 0 0\n");
    put(sys, "fs/resctrl/info/L3/num_closids", "16\n");
    for group in ["info/L3", "mon_data", "mon_groups", "db", "web"] {
        std::fs::create_dir_all(sys.join("fs/resctrl").join(group)).unwrap();
    }
    put(sys, "class/net/ens1f0/device/sriov_totalvfs", "64\n");
    put(sys, "class/net/ens1f0/device/sriov_numvfs", "4\n");
    put(sys, "class/net/eno1/device/sriov_totalvfs", "0\n");
    put(proc, "1/comm", "init\n");
    t
}

#[test]
fn a_server_has_two_nodes_isolated_cpus_1g_pages_rdt_and_sr_iov() {
    let t = server();
    let report = Report::read(&t.roots);
    assert_eq!(report.cores.len(), 8);
    assert!(!report.smt());
    assert_eq!(report.cores[5].node, Some(1));
    assert_eq!(report.isolated, [4, 5, 6, 7]);
    assert_eq!(report.nohz_full, [4, 5, 6, 7]);
    assert_eq!(report.nodes.len(), 2);
    assert_eq!(report.nodes[1].cpus, [4, 5, 6, 7]);
    assert_eq!(
        report.nodes[1].huge_pages,
        [PagePool {
            size_kib: 1_048_576,
            total: 8,
            free: 6
        }]
    );
    assert!(report.nodes[0].huge_pages.is_empty());
    assert_eq!(report.pool(2048), None);
    assert!(!report.iommu);
    let rdt = &report.resctrl;
    assert!(rdt.cache && rdt.bandwidth && rdt.kernel);
    assert_eq!(rdt.mounted.as_deref(), Some("/sys/fs/resctrl"));
    assert_eq!((rdt.closids, rdt.groups), (Some(16), Some(2)));
    assert_eq!(report.sr_iov.len(), 1);
    assert_eq!(report.sr_iov[0].adapter, "ens1f0");
    assert_eq!(
        (report.sr_iov[0].total_vfs, report.sr_iov[0].enabled_vfs),
        (64, 4)
    );
    assert!(!report.systemd);
    assert!(report.cgroup.is_none() && report.cgroup_controllers.is_empty());
}

#[test]
fn hostile_files_are_left_out() {
    let t = tree();
    let (sys, proc) = (&t.roots.sys, &t.roots.proc);
    put(sys, "devices/system/cpu/online", "0-99999\n");
    put(sys, "devices/system/cpu/isolated", "7-3\n");
    put(sys, "devices/system/node/nodeX/cpulist", "0\n");
    put(sys, "devices/system/node/node99999/cpulist", "0\n");
    pool(sys, "kernel/mm/hugepages", 2048, 2, 5);
    put(sys, "kernel/mm/hugepages/hugepages-xkB/nr_hugepages", "1\n");
    put(proc, "cpuinfo", "vendor_id\t: Genuine Intel; rm -rf\n");
    put(proc, "self/cgroup", "0::/../../etc\n");
    put(proc, "mounts", "x /sys/../etc resctrl rw 0 0\n");
    put(
        sys,
        "class/net/a-very-long-adapter-name/device/sriov_totalvfs",
        "8\n",
    );
    let big = "1 ".repeat(5000);
    put(proc, "1/comm", &big);
    let report = Report::read(&t.roots);
    assert!(report.threads.is_empty() && report.cores.is_empty());
    assert!(report.isolated.is_empty());
    assert!(report.nodes.is_empty());
    assert!(
        report.huge_pages.is_empty(),
        "more free than total is refused"
    );
    assert_eq!(report.cpu_vendor, None);
    assert_eq!(report.cgroup, None);
    assert_eq!(report.resctrl.mounted, None);
    assert!(report.sr_iov.is_empty());
    assert!(!report.systemd);
}

#[test]
fn a_missing_tree_reads_as_nothing() {
    let t = tree();
    let report = Report::read(&t.roots);
    assert!(report.threads.is_empty() && report.nodes.is_empty() && !report.iommu);
}

#[cfg(target_os = "linux")]
#[test]
fn this_host_reads_with_every_thread_in_one_core() {
    let report = Report::read(&Roots::host());
    assert!(!report.threads.is_empty());
    let mut covered: Vec<u32> = report
        .cores
        .iter()
        .flat_map(|c| c.threads.clone())
        .collect();
    covered.sort_unstable();
    assert_eq!(covered, report.threads);
    serde_json::to_string(&report).unwrap();
}
