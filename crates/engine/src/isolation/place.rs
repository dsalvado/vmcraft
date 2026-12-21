//! Placing an isolated VM on this host's cores, nodes and huge pages, around what other
//! running VMs hold (M8.3).
//!
//! Rules: cores are taken whole (a core's SMT siblings never go to two VMs; a VM's
//! virtual CPUs fill a core's threads), at least one core always stays with the host,
//! cores the kernel isolates (`isolcpus`) are used first and CPU 0's core last, and with
//! NUMA binding everything comes from one node. Huge pages count against the pool of the
//! VM's node when it is bound, else the host's.

use isolation::Report;
use serde::{Deserialize, Serialize};
use spec::VmSpec;
use uuid::Uuid;

/// What a running VM holds on this host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hold {
    pub vm: Uuid,
    /// The VM's name when it started, for people reading `host.isolation`.
    pub name: String,
    /// The cores its virtual CPUs run on, each a core's threads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cores: Vec<Vec<u32>>,
    /// The core QEMU's other threads run on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator: Option<Vec<u32>>,
    /// The NUMA node its memory is bound to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<u32>,
    /// Huge pages it holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub huge_pages: Option<Pages>,
    /// It has a cache and bandwidth group of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cache_share: bool,
}

/// Huge pages held: how many of which size, from which node's pool (`None`: the
/// host's).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pages {
    pub size_kib: u64,
    pub count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<u32>,
}

impl Hold {
    /// Every thread the VM holds, its emulator core's included.
    pub fn threads(&self) -> impl Iterator<Item = u32> + '_ {
        self.cores
            .iter()
            .chain(self.emulator.iter())
            .flatten()
            .copied()
    }

    /// How many whole cores it holds.
    pub fn core_count(&self) -> usize {
        self.cores.len() + usize::from(self.emulator.is_some())
    }
}

/// A free core, with what decides its order.
#[derive(Debug, Clone)]
struct Free<'a> {
    threads: &'a [u32],
    node: Option<u32>,
    isolated: bool,
    has_cpu0: bool,
}

/// Places the VM `spec` around `held` (other running VMs' holds) on the host `report`
/// describes. `None` when the VM reserves nothing; the reason, in words, when it can't
/// be placed.
pub fn place(report: &Report, spec: &VmSpec, held: &[Hold]) -> Result<Option<Hold>, String> {
    place_with(report, spec, held, true)
}

/// As [`place`], but as if every pool had the huge pages the VM needs: where it would
/// go, so the pages it lacks can be reserved.
pub fn place_unchecked(
    report: &Report,
    spec: &VmSpec,
    held: &[Hold],
) -> Result<Option<Hold>, String> {
    place_with(report, spec, held, false)
}

fn place_with(
    report: &Report,
    spec: &VmSpec,
    held: &[Hold],
    check_pages: bool,
) -> Result<Option<Hold>, String> {
    let wanted = &spec.isolation;
    if !wanted.reserves() {
        return Ok(None);
    }
    let mut hold = Hold {
        vm: spec.id,
        name: spec.name.clone(),
        cores: Vec::new(),
        emulator: None,
        node: None,
        huge_pages: None,
        cache_share: wanted.cache_share,
    };
    let pages = wanted.huge_pages.map(|size| {
        (
            size.kib(),
            spec.memory_mib.saturating_mul(1024) / size.kib(),
        )
    });

    if wanted.dedicated_cores {
        let taken: Vec<u32> = held.iter().flat_map(Hold::threads).collect();
        let held_cores: usize = held.iter().map(Hold::core_count).sum();
        let mut free: Vec<Free<'_>> = report
            .cores
            .iter()
            .filter(|core| !core.threads.is_empty())
            .filter(|core| !core.threads.iter().any(|t| taken.contains(t)))
            .map(|core| Free {
                threads: &core.threads,
                node: core.node,
                isolated: core.threads.iter().all(|t| report.isolated.contains(t)),
                has_cpu0: core.threads.contains(&0),
            })
            .collect();
        // Isolated cores first, CPU 0's last, otherwise in order.
        free.sort_by_key(|core| (!core.isolated, core.has_cpu0));
        let vcpus = usize::try_from(spec.cpu.count).unwrap_or(usize::MAX);
        let needs = |cores: &[&Free<'_>]| cores_for(vcpus, cores, wanted.emulator_core);
        // Cores the host keeps: one at least, counting those other VMs hold.
        let spare = report
            .cores
            .len()
            .saturating_sub(held_cores)
            .saturating_sub(1);

        let nodes: Vec<Option<u32>> = if wanted.numa_bind && report.nodes.len() > 1 {
            let mut nodes: Vec<Option<u32>> = report.nodes.iter().map(|n| Some(n.id)).collect();
            // The node with the most free cores first.
            nodes.sort_by_key(|node| {
                std::cmp::Reverse(free.iter().filter(|core| core.node == *node).count())
            });
            nodes
        } else {
            vec![None]
        };
        let mut best: Option<Hold> = None;
        let mut shortest = String::new();
        for node in nodes {
            let here: Vec<&Free<'_>> = free
                .iter()
                .filter(|core| node.is_none() || core.node == node)
                .collect();
            let Some(count) = needs(&here) else {
                if shortest.is_empty() {
                    let short = count_needed(vcpus, &here, wanted.emulator_core);
                    shortest = shortage(short, here.len(), report.cores.len(), node);
                }
                continue;
            };
            if count > spare {
                if shortest.is_empty() {
                    shortest = shortage(count, free.len(), report.cores.len(), None);
                }
                continue;
            }
            if let (true, Some(node), Some((size, count))) = (check_pages, node, pages) {
                let available = pages_free(report, held, size, Some(node));
                if available < count {
                    if shortest.is_empty() {
                        shortest = pages_short(size, count, available, Some(node));
                    }
                    continue;
                }
            }
            let mut cores: Vec<Vec<u32>> = here
                .into_iter()
                .take(count)
                .map(|core| core.threads.to_vec())
                .collect();
            // QEMU's own threads get the last core taken, the virtual CPUs the best.
            let emulator = if wanted.emulator_core {
                cores.pop()
            } else {
                None
            };
            best = Some(Hold {
                cores,
                emulator,
                node,
                ..hold.clone()
            });
            break;
        }
        let Some(best) = best else {
            return Err(shortest);
        };
        hold = best;
    } else if wanted.numa_bind && report.nodes.len() > 1 {
        // Memory bound without dedicated cores: the node with the most free memory.
        hold.node = report
            .nodes
            .iter()
            .max_by_key(|node| node.free_mib.unwrap_or(0))
            .map(|node| node.id);
    }

    if let Some((size, count)) = pages {
        if report.pool(size).is_none() {
            return Err(format!(
                "This computer's kernel doesn't offer {} pages.",
                size_words(size)
            ));
        }
        let available = pages_free(report, held, size, hold.node);
        if check_pages && available < count {
            return Err(pages_short(size, count, available, hold.node));
        }
        hold.huge_pages = Some(Pages {
            size_kib: size,
            count,
            node: hold.node,
        });
    }

    if wanted.cache_share {
        let rdt = &report.resctrl;
        let free = match (rdt.closids, rdt.groups) {
            (Some(closids), Some(groups)) if rdt.mounted.is_some() => {
                let ours = held.iter().filter(|hold| hold.cache_share).count();
                usize::try_from(closids.saturating_sub(1).saturating_sub(groups))
                    .unwrap_or(0)
                    .saturating_sub(ours)
            }
            _ => 0,
        };
        if free == 0 {
            let feature = super::features(report, true)
                .into_iter()
                .find(|f| f.id == "cache-share");
            return Err(match feature {
                Some(f) if f.state != super::State::Available => {
                    format!(
                        "A cache and bandwidth share isn't possible here: {}",
                        f.detail
                    )
                }
                _ => "Every cache and bandwidth group on this computer is taken.".into(),
            });
        }
    }
    Ok(Some(hold))
}

/// How many of `cores` (taken in order) the VM's virtual CPUs and emulator core need,
/// or `None` if they aren't enough.
fn cores_for(vcpus: usize, cores: &[&Free<'_>], emulator: bool) -> Option<usize> {
    let mut count = 0;
    let mut threads = 0;
    for core in cores {
        if threads >= vcpus {
            break;
        }
        threads += core.threads.len();
        count += 1;
    }
    let count = count + usize::from(emulator);
    (threads >= vcpus && count <= cores.len()).then_some(count)
}

/// How many cores the VM would need if cores were like the first of `cores` (for the
/// message when there aren't enough).
fn count_needed(vcpus: usize, cores: &[&Free<'_>], emulator: bool) -> usize {
    let per = cores.first().map_or(1, |core| core.threads.len().max(1));
    vcpus.div_ceil(per) + usize::from(emulator)
}

fn shortage(needed: usize, free: usize, total: usize, node: Option<u32>) -> String {
    match node {
        Some(node) => format!(
            "This VM needs {} on one NUMA node; node {node} has {free} free.",
            plural(needed, "core")
        ),
        None => format!(
            "This VM needs {}; {free} of {total} cores are free, and one always stays with this computer.",
            plural(needed, "core")
        ),
    }
}

/// Free pages of `size` in the pool of `node` (or the host's), less those other VMs
/// hold from it.
pub fn pages_free(report: &Report, held: &[Hold], size: u64, node: Option<u32>) -> u64 {
    let pool = match node {
        Some(id) => report
            .nodes
            .iter()
            .find(|n| n.id == id)
            .and_then(|n| n.huge_pages.iter().find(|p| p.size_kib == size).copied()),
        None => report.pool(size),
    };
    let held: u64 = held
        .iter()
        .filter_map(|hold| hold.huge_pages)
        .filter(|pages| pages.size_kib == size && (node.is_none() || pages.node == node))
        .map(|pages| pages.count)
        .sum();
    pool.map_or(0, |pool| pool.total.saturating_sub(held))
}

fn pages_short(size: u64, count: u64, available: u64, node: Option<u32>) -> String {
    let place = node.map_or_else(String::new, |node| format!(" on NUMA node {node}"));
    format!(
        "This VM needs {count} {} pages{place}; {available} {} reserved and free for it.",
        size_words(size),
        if available == 1 { "is" } else { "are" }
    )
}

fn size_words(size_kib: u64) -> &'static str {
    if size_kib >= 1024 * 1024 {
        "1 GiB"
    } else {
        "2 MiB"
    }
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests;
