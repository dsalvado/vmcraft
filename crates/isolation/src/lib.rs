//! What a Linux host offers for isolating VMs, read from sysfs and procfs in Rust.
//!
//! [`Report::read`] gathers facts only: the cores and their SMT siblings, NUMA nodes,
//! huge page pools, cache and bandwidth allocation (resctrl), the cgroup controllers
//! this process may use, the IOMMU and SR-IOV adapters. Whether a feature can be used,
//! and what to do when it can't, is the engine's to say. Nothing here changes the host.
//!
//! Every file is hostile (another program, or a test, may have put anything there): each
//! is read capped at [`MAX_FILE`] bytes, lists are capped at [`MAX_CPUS`] CPUs and
//! [`MAX_ENTRIES`] folder entries, numbers must parse, and names are checked before use.
//! What can't be read is left out, never guessed.

mod cpulist;

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::Serialize;

pub use cpulist::{format_cpulist, parse_cpulist};

/// The most bytes read from one file. `/proc/cpuinfo`'s first processor and
/// `/proc/mounts` are read with [`MAX_TABLE`] instead.
pub const MAX_FILE: u64 = 4096;
/// The most bytes read from a table file (`/proc/mounts`, `/proc/cpuinfo`).
pub const MAX_TABLE: u64 = 256 * 1024;
/// The highest CPU number taken.
pub const MAX_CPUS: u32 = 8192;
/// The most entries looked at in one folder.
pub const MAX_ENTRIES: usize = 4096;

/// Where the host's files are: `/sys` and `/proc`, or a test's folders.
#[derive(Debug, Clone)]
pub struct Roots {
    pub sys: PathBuf,
    pub proc: PathBuf,
}

impl Roots {
    /// The host's own.
    pub fn host() -> Self {
        Self {
            sys: PathBuf::from("/sys"),
            proc: PathBuf::from("/proc"),
        }
    }
}

/// Everything read about the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// The online logical CPUs (threads).
    pub threads: Vec<u32>,
    /// The physical cores, each with its threads (SMT siblings), in order of their
    /// first thread.
    pub cores: Vec<Core>,
    /// CPUs the kernel keeps its scheduler off (`isolcpus`).
    pub isolated: Vec<u32>,
    /// CPUs the kernel's timer tick mostly leaves alone (`nohz_full`).
    pub nohz_full: Vec<u32>,
    /// The NUMA nodes; one even on hosts without NUMA.
    pub nodes: Vec<Node>,
    /// The huge page pools of the whole host, by page size.
    pub huge_pages: Vec<PagePool>,
    pub resctrl: Resctrl,
    /// The cgroup v2 controllers this process's cgroup may use (`cpu`, `io`, ...).
    pub cgroup_controllers: Vec<String>,
    /// This process's cgroup, as `/proc/self/cgroup` names it.
    pub cgroup: Option<String>,
    /// Whether an IOMMU is on (there are IOMMU groups).
    pub iommu: bool,
    /// `GenuineIntel`, `AuthenticAMD` or another vendor, when known.
    pub cpu_vendor: Option<String>,
    /// Network adapters with SR-IOV virtual functions.
    pub sr_iov: Vec<SrIovAdapter>,
    /// Whether systemd is the init system (process 1).
    pub systemd: bool,
}

/// A physical core and its threads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Core {
    pub threads: Vec<u32>,
    /// Its NUMA node, when known.
    pub node: Option<u32>,
}

/// A NUMA node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Node {
    pub id: u32,
    pub cpus: Vec<u32>,
    pub memory_mib: Option<u64>,
    pub free_mib: Option<u64>,
    /// Its huge page pools, by page size.
    pub huge_pages: Vec<PagePool>,
}

/// A pool of huge pages of one size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PagePool {
    pub size_kib: u64,
    /// Pages reserved (`nr_hugepages`).
    pub total: u64,
    /// Of those, not in use (`free_hugepages`).
    pub free: u64,
}

/// Cache and memory-bandwidth allocation (Intel RDT, AMD QoS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Resctrl {
    /// The processor can share out its last-level cache (`cat_l3`).
    pub cache: bool,
    /// The processor can cap memory bandwidth (`mba`).
    pub bandwidth: bool,
    /// The kernel has resctrl (`/proc/filesystems`).
    pub kernel: bool,
    /// Where it is mounted, if it is.
    pub mounted: Option<String>,
    /// How many groups the hardware has (`info/L3/num_closids`), the default one
    /// included.
    pub closids: Option<u32>,
    /// Groups made already, the default one not counted.
    pub groups: Option<u32>,
}

/// A network adapter with SR-IOV.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SrIovAdapter {
    pub adapter: String,
    pub total_vfs: u32,
    pub enabled_vfs: u32,
}

impl Report {
    /// Reads the host under `roots`.
    pub fn read(roots: &Roots) -> Self {
        let sys = &roots.sys;
        let cpu = sys.join("devices/system/cpu");
        let threads = read_list(&cpu.join("online"));
        let nodes = nodes(sys);
        let node_of = |thread: u32| {
            nodes
                .iter()
                .find(|node| node.cpus.contains(&thread))
                .map(|node| node.id)
        };
        let mut seen = BTreeSet::new();
        let mut cores = Vec::new();
        for &thread in &threads {
            if seen.contains(&thread) {
                continue;
            }
            let dir = cpu.join(format!("cpu{thread}/topology"));
            let mut siblings = read_list(&dir.join("thread_siblings_list"));
            if !siblings.contains(&thread) {
                siblings = vec![thread];
            }
            siblings.retain(|t| threads.contains(t) && !seen.contains(t));
            seen.extend(siblings.iter().copied());
            cores.push(Core {
                threads: siblings,
                node: node_of(thread),
            });
        }
        let resctrl = resctrl(roots);
        let (cgroup, cgroup_controllers) = cgroup(roots);
        let cpuinfo = read_capped(&roots.proc.join("cpuinfo"), MAX_TABLE).unwrap_or_default();
        Self {
            isolated: read_list(&cpu.join("isolated")),
            nohz_full: read_list(&cpu.join("nohz_full")),
            huge_pages: pools(&sys.join("kernel/mm/hugepages")),
            iommu: count_entries(&sys.join("kernel/iommu_groups")) > 0,
            cpu_vendor: cpuinfo_field(&cpuinfo, "vendor_id")
                .filter(|v| v.len() <= 32 && v.bytes().all(|b| b.is_ascii_alphanumeric()))
                .map(str::to_owned),
            sr_iov: sr_iov(sys),
            systemd: read_capped(&roots.proc.join("1/comm"), MAX_FILE)
                .is_some_and(|comm| comm.trim() == "systemd"),
            threads,
            cores,
            nodes,
            resctrl,
            cgroup,
            cgroup_controllers,
        }
    }

    /// Whether any core has more than one thread.
    pub fn smt(&self) -> bool {
        self.cores.iter().any(|core| core.threads.len() > 1)
    }

    /// The host's pool of pages of `size_kib`, if the kernel offers that size.
    pub fn pool(&self, size_kib: u64) -> Option<PagePool> {
        self.huge_pages
            .iter()
            .copied()
            .find(|pool| pool.size_kib == size_kib)
    }
}

/// The NUMA nodes, or none when the host doesn't list them.
fn nodes(sys: &Path) -> Vec<Node> {
    let dir = sys.join("devices/system/node");
    let mut nodes: Vec<Node> = entries(&dir)
        .into_iter()
        .filter_map(|name| {
            let id: u32 = name.strip_prefix("node")?.parse().ok()?;
            (id < MAX_CPUS).then_some(id)
        })
        .map(|id| {
            let node = dir.join(format!("node{id}"));
            let meminfo = read_capped(&node.join("meminfo"), MAX_FILE).unwrap_or_default();
            Node {
                id,
                cpus: read_list(&node.join("cpulist")),
                memory_mib: meminfo_kib(&meminfo, "MemTotal:").map(|kib| kib / 1024),
                free_mib: meminfo_kib(&meminfo, "MemFree:").map(|kib| kib / 1024),
                huge_pages: pools(&node.join("hugepages")),
            }
        })
        .collect();
    nodes.sort_by_key(|node| node.id);
    nodes
}

/// A node's `meminfo` value in KiB: `Node 0 MemTotal:  65384956 kB`.
fn meminfo_kib(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let rest = line.split_once(key)?.1.trim();
        rest.strip_suffix("kB")?.trim().parse().ok()
    })
}

/// The pools under a `hugepages` folder (`hugepages-2048kB/nr_hugepages`, ...).
fn pools(dir: &Path) -> Vec<PagePool> {
    let mut pools: Vec<PagePool> = entries(dir)
        .into_iter()
        .filter_map(|name| {
            let size_kib: u64 = name
                .strip_prefix("hugepages-")?
                .strip_suffix("kB")?
                .parse()
                .ok()?;
            let pool = dir.join(&name);
            Some(PagePool {
                size_kib,
                total: read_number(&pool.join("nr_hugepages"))?,
                free: read_number(&pool.join("free_hugepages"))?,
            })
        })
        .filter(|pool| pool.size_kib > 4 && pool.free <= pool.total)
        .collect();
    pools.sort_by_key(|pool| pool.size_kib);
    pools
}

fn resctrl(roots: &Roots) -> Resctrl {
    let cpuinfo = read_capped(&roots.proc.join("cpuinfo"), MAX_TABLE).unwrap_or_default();
    let flags: BTreeSet<&str> = cpuinfo_field(&cpuinfo, "flags")
        .map(|flags| flags.split_whitespace().collect())
        .unwrap_or_default();
    let kernel = read_capped(&roots.proc.join("filesystems"), MAX_FILE).is_some_and(|text| {
        text.lines()
            .any(|line| line.split_whitespace().last() == Some("resctrl"))
    });
    let mounted = read_capped(&roots.proc.join("mounts"), MAX_TABLE).and_then(|text| {
        text.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            let _source = fields.next()?;
            let point = fields.next()?;
            (fields.next()? == "resctrl" && point.starts_with('/') && !point.contains(".."))
                .then(|| point.to_owned())
        })
    });
    // Read under the test's sysfs when mounted at the usual place, as the host is.
    let dir = mounted
        .as_ref()
        .and_then(|point| point.strip_prefix("/sys/").map(|rest| roots.sys.join(rest)));
    let closids = dir
        .as_ref()
        .and_then(|dir| read_number(&dir.join("info/L3/num_closids")))
        .and_then(|n| u32::try_from(n).ok());
    let groups = dir.as_ref().map(|dir| {
        let count = entries(dir)
            .iter()
            .filter(|name| !matches!(name.as_str(), "info" | "mon_data" | "mon_groups"))
            .filter(|name| dir.join(name).is_dir())
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    });
    Resctrl {
        cache: flags.contains("cat_l3"),
        bandwidth: flags.contains("mba"),
        kernel,
        mounted,
        closids,
        groups,
    }
}

/// This process's cgroup (v2) and the controllers it may use.
fn cgroup(roots: &Roots) -> (Option<String>, Vec<String>) {
    let Some(path) = read_capped(&roots.proc.join("self/cgroup"), MAX_FILE).and_then(|text| {
        text.lines()
            .find_map(|line| line.strip_prefix("0::").map(str::to_owned))
    }) else {
        return (None, Vec::new());
    };
    let safe = path.starts_with('/')
        && !path.split('/').any(|part| part == ".." || part == ".")
        && !path.chars().any(char::is_control);
    if !safe {
        return (None, Vec::new());
    }
    let file = roots
        .sys
        .join("fs/cgroup")
        .join(path.trim_start_matches('/'))
        .join("cgroup.controllers");
    let controllers = read_capped(&file, MAX_FILE)
        .map(|text| {
            text.split_whitespace()
                .filter(|word| {
                    word.len() <= 32 && word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                })
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    (Some(path), controllers)
}

/// Network adapters with SR-IOV virtual functions.
fn sr_iov(sys: &Path) -> Vec<SrIovAdapter> {
    let net = sys.join("class/net");
    let mut adapters: Vec<SrIovAdapter> = entries(&net)
        .into_iter()
        .filter(|name| is_adapter_name(name))
        .filter_map(|adapter| {
            let device = net.join(&adapter).join("device");
            let total = u32::try_from(read_number(&device.join("sriov_totalvfs"))?).ok()?;
            let enabled = read_number(&device.join("sriov_numvfs"))
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            (total > 0).then(|| SrIovAdapter {
                adapter,
                total_vfs: total,
                enabled_vfs: enabled.min(total),
            })
        })
        .collect();
    adapters.sort_by(|a, b| a.adapter.cmp(&b.adapter));
    adapters
}

/// A network interface's name as the kernel allows it: 1 to 15 bytes, no '/', space or
/// control characters, not `.` or `..`.
fn is_adapter_name(name: &str) -> bool {
    (1..=15).contains(&name.len())
        && name != "."
        && name != ".."
        && name.bytes().all(|b| b.is_ascii_graphic() && b != b'/')
}

/// The first processor's value for `key` in `/proc/cpuinfo`.
fn cpuinfo_field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then(|| value.trim())
    })
}

/// A file's text, at most `cap` bytes, or `None` if it can't be read as UTF-8.
fn read_capped(path: &Path, cap: u64) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(cap).read_to_string(&mut text).ok()?;
    Some(text)
}

/// A file holding one whole number.
fn read_number(path: &Path) -> Option<u64> {
    read_capped(path, MAX_FILE)?.trim().parse().ok()
}

/// A file holding a CPU list (`0-3,8`); empty when missing or bad.
fn read_list(path: &Path) -> Vec<u32> {
    read_capped(path, MAX_FILE)
        .and_then(|text| parse_cpulist(&text))
        .unwrap_or_default()
}

/// The names in a folder, at most [`MAX_ENTRIES`], skipping names that aren't UTF-8.
fn entries(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .take(MAX_ENTRIES)
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn count_entries(dir: &Path) -> usize {
    entries(dir).len()
}
