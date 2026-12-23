//! Whether this host can give a VM its isolation settings (M8.10): one compatibility
//! row per setting, and the settings an Isolated VM keeps here when some can't be had
//! (Partially isolated).
//!
//! A setting the host can never give (a feature it lacks, more cores than it has)
//! blocks the start; one other running VMs hold now is only a note, since it starts once
//! they stop; one the VM runs without (a CPU weight without a cgroup, SR-IOV without a
//! virtual function) is off.

use isolation::Report;
use spec::{Isolation, VmSpec};

use super::{Feature, Hold, State as FeatureState, features, pages_free, place_unchecked};
use crate::compat::{Row, State};

/// The rows' item names, also used to drop the settings they stand for.
const CORES: &str = "Dedicated cores";
const EMULATOR: &str = "A core of its own for QEMU's threads";
const NUMA: &str = "Memory near its cores";
const PAGES: &str = "Huge pages";
const CACHE: &str = "Cache and memory bandwidth";
const WEIGHT: &str = "CPU weight and limit";
const DISKS: &str = "Disk limits";
const SR_IOV: &str = "SR-IOV network adapters";

/// One row per isolation setting `spec` asks for, on a host with this `report`, around
/// `held` (what running VMs hold now). `linux`: whether this host runs Linux.
pub fn rows(report: &Report, linux: bool, spec: &VmSpec, held: &[Hold]) -> Vec<Row> {
    let features = features(report, linux);
    let feature = |id: &str| features.iter().find(|f| f.id == id);
    let wanted = &spec.isolation;
    let mut rows = Vec::new();
    if wanted.dedicated_cores {
        rows.push(cores(report, feature("dedicated-cores"), spec, held));
    }
    if wanted.numa_bind {
        rows.push(if report.nodes.len() > 1 {
            Row::new(
                NUMA,
                State::Ok,
                format!(
                    "Its memory stays on one of this computer's {} NUMA nodes, the one of its cores.",
                    report.nodes.len()
                ),
            )
        } else {
            Row::new(
                NUMA,
                State::Note,
                "This computer has one NUMA node, so there is nothing to bind: its memory is equally near every core. The setting counts on computers with more.",
            )
        });
    }
    if let Some(size) = wanted.huge_pages {
        rows.push(pages(report, spec, size.kib(), held));
    }
    if wanted.cache_share {
        rows.push(match feature("cache-share") {
            Some(f) if f.state == FeatureState::Available => {
                Row::new(CACHE, State::Ok, f.detail.clone())
            }
            Some(f) => Row::new(CACHE, State::Blocks, lacking(f)),
            None => Row::new(CACHE, State::Blocks, "Not on this computer."),
        });
    }
    if wanted.cpu_weight.is_some() || wanted.cpu_limit_percent.is_some() {
        rows.push(match feature("cpu-weight") {
            Some(f) if f.state == FeatureState::Available => {
                Row::new(WEIGHT, State::Ok, f.detail.clone())
            }
            Some(f) => Row::new(
                WEIGHT,
                State::Off,
                format!("The VM runs with the host's default share: {}", lacking(f)),
            ),
            None => Row::new(WEIGHT, State::Off, "Not on this computer."),
        });
    }
    if spec.disks.iter().any(|disk| disk.limits.is_some()) {
        rows.push(Row::new(
            DISKS,
            State::Ok,
            "QEMU caps the disks itself, on any computer.",
        ));
    }
    if spec.nics.iter().any(|nic| nic.sr_iov) {
        rows.push(match feature("sr-iov") {
            Some(f) if f.state == FeatureState::Available => Row::new(
                SR_IOV,
                State::Note,
                format!(
                    "{}. The adapters get a free virtual function at each fresh start; with none free, their bridged network.",
                    f.detail
                ),
            ),
            Some(f) => Row::new(
                SR_IOV,
                State::Off,
                format!(
                    "The adapters use their bridged network as usual: {}",
                    lacking(f)
                ),
            ),
            None => Row::new(SR_IOV, State::Off, "Not on this computer."),
        });
    }
    rows
}

/// What a feature lacks here, with its setup step when it has one.
fn lacking(feature: &Feature) -> String {
    match &feature.setup {
        Some(step) => format!("{} {step}", feature.detail),
        None => feature.detail.clone(),
    }
}

fn cores(report: &Report, feature: Option<&Feature>, spec: &VmSpec, held: &[Hold]) -> Row {
    match feature {
        Some(f) if f.state == FeatureState::Available => {}
        Some(f) => return Row::new(CORES, State::Blocks, lacking(f)),
        None => return Row::new(CORES, State::Blocks, "Not on this computer."),
    }
    // Only the cores (and their node): the other settings have rows of their own.
    let only_cores = VmSpec {
        isolation: Isolation {
            dedicated_cores: true,
            emulator_core: spec.isolation.emulator_core,
            numa_bind: spec.isolation.numa_bind,
            ..Isolation::default()
        },
        ..spec.clone()
    };
    let hold = match place_unchecked(report, &only_cores, &[]) {
        Ok(Some(hold)) => hold,
        Ok(None) => return Row::new(CORES, State::Ok, "Nothing to hold."),
        Err(why) => return Row::new(CORES, State::Blocks, why),
    };
    let what = format!(
        "{} of this computer's {} cores{}",
        hold.core_count(),
        report.cores.len(),
        if hold.emulator.is_some() {
            ", one of them for QEMU's own threads"
        } else {
            ""
        }
    );
    if held.is_empty() {
        return Row::new(CORES, State::Ok, format!("{what}."));
    }
    match place_unchecked(report, &only_cores, held) {
        Ok(_) => {
            let left = report
                .cores
                .len()
                .saturating_sub(held.iter().map(Hold::core_count).sum::<usize>())
                .saturating_sub(hold.core_count());
            Row::new(
                CORES,
                State::Ok,
                format!("{what}; {left} would remain for the host and other VMs."),
            )
        }
        Err(why) => Row::new(
            CORES,
            State::Note,
            format!(
                "{what}, held now by other isolated VMs: {why} It starts once enough of them stop."
            ),
        ),
    }
}

fn pages(report: &Report, spec: &VmSpec, size_kib: u64, held: &[Hold]) -> Row {
    let words = if size_kib >= 1024 * 1024 {
        "1 GiB"
    } else {
        "2 MiB"
    };
    if report.pool(size_kib).is_none() {
        return Row::new(
            PAGES,
            State::Blocks,
            format!("This computer's kernel doesn't offer {words} pages."),
        );
    }
    let count = spec.memory_mib.saturating_mul(1024) / size_kib;
    let free = pages_free(report, held, size_kib, None);
    if free >= count {
        Row::new(
            PAGES,
            State::Ok,
            format!("{count} pages of {words}, reserved and free now."),
        )
    } else {
        Row::new(
            PAGES,
            State::Note,
            format!(
                "{count} pages of {words}; {free} are reserved and free now. The rest are reserved at start, within the memory an administrator lets VMs reserve (host.isolation)."
            ),
        )
    }
}

/// Whether any row blocks the start.
pub fn blocks(rows: &[Row]) -> bool {
    rows.iter().any(|row| row.state == State::Blocks)
}

/// The settings `spec` keeps on this host when those it can never have are dropped,
/// with the names of what was dropped. The CPU weight and limit, disk limits and SR-IOV
/// never block, so they stay. Only cores other VMs hold now don't count.
pub fn partial(report: &Report, linux: bool, spec: &VmSpec) -> (Isolation, Vec<&'static str>) {
    let mut spec = spec.clone();
    let mut dropped = Vec::new();
    // Each pass drops one blocking setting (the emulator core first, then the cores).
    for _ in 0..5 {
        let rows = rows(report, linux, &spec, &[]);
        let Some(row) = rows.iter().find(|row| row.state == State::Blocks) else {
            break;
        };
        let emulator_only = row.item == CORES
            && spec.isolation.emulator_core
            && fits_without_emulator(report, linux, &spec);
        let isolation = &mut spec.isolation;
        match row.item {
            CORES if emulator_only => {
                isolation.emulator_core = false;
                dropped.push(EMULATOR);
            }
            CORES => {
                isolation.dedicated_cores = false;
                isolation.emulator_core = false;
                dropped.push(CORES);
                // A cache share is in proportion to dedicated cores.
                if std::mem::take(&mut isolation.cache_share) {
                    dropped.push(CACHE);
                }
            }
            PAGES => {
                isolation.huge_pages = None;
                dropped.push(PAGES);
            }
            CACHE => {
                isolation.cache_share = false;
                dropped.push(CACHE);
            }
            _ => break,
        }
    }
    (spec.isolation, dropped)
}

/// What the Isolated preset would give a VM like `spec` on this host, for the New VM
/// wizard: one row per setting (those it keeps as checked, those dropped with why, as
/// Off), what was dropped, and the cores it would hold.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Preview {
    /// `isolated`, `partially-isolated`, or `regular` when nothing can be given here.
    pub preset: &'static str,
    pub label: &'static str,
    pub rows: Vec<Row>,
    pub dropped: Vec<&'static str>,
    /// This host's cores.
    pub cores_total: usize,
    /// The cores its virtual CPUs would hold, and whether one more is QEMU's.
    pub cores_vm: usize,
    pub emulator_core: bool,
    /// The cores left for the host and other VMs.
    pub cores_left: usize,
}

/// The Isolated preset fitted to this host for a VM like `spec` (its processors and
/// memory), around no running VM.
pub fn preview(report: &Report, linux: bool, spec: &VmSpec) -> Preview {
    let mut wanted = spec.clone();
    wanted.isolation = Isolation::isolated();
    let asked = rows(report, linux, &wanted, &[]);
    let (kept, dropped) = partial(report, linux, &wanted);
    let fitted = VmSpec {
        isolation: kept,
        ..wanted
    };
    let mut shown = Vec::new();
    for item in [CORES, NUMA, PAGES, CACHE] {
        let kept_row = rows(report, linux, &fitted, &[])
            .into_iter()
            .find(|row| row.item == item);
        let row = kept_row.or_else(|| {
            asked
                .iter()
                .find(|row| row.item == item)
                .map(|row| Row::new(item, State::Off, row.detail.clone()))
        });
        shown.extend(row);
    }
    if dropped.contains(&EMULATOR) {
        let why = asked
            .iter()
            .find(|row| row.item == CORES)
            .map_or_else(String::new, |row| row.detail.clone());
        shown.push(Row::new(
            EMULATOR,
            State::Off,
            format!("QEMU's threads share its cores instead: {why}"),
        ));
    }
    let hold = if fitted.isolation.dedicated_cores {
        place_unchecked(report, &fitted, &[]).ok().flatten()
    } else {
        None
    };
    let cores_vm = hold.as_ref().map_or(0, |hold| hold.cores.len());
    let emulator_core = hold.as_ref().is_some_and(|hold| hold.emulator.is_some());
    let cores_total = report.cores.len();
    let preset = if fitted.isolation.reserves() {
        fitted.isolation.preset()
    } else {
        spec::Preset::Regular
    };
    let preset = match preset {
        spec::Preset::Custom => spec::Preset::Partial,
        other => other,
    };
    Preview {
        preset: preset.as_str(),
        label: preset.label(),
        rows: shown,
        dropped,
        cores_total,
        cores_vm,
        emulator_core,
        cores_left: cores_total
            .saturating_sub(cores_vm)
            .saturating_sub(usize::from(emulator_core)),
    }
}

/// Whether the VM's virtual CPUs fit on dedicated cores without QEMU's threads on a
/// core of their own.
fn fits_without_emulator(report: &Report, linux: bool, spec: &VmSpec) -> bool {
    let fewer = VmSpec {
        isolation: Isolation {
            dedicated_cores: true,
            numa_bind: spec.isolation.numa_bind,
            ..Isolation::default()
        },
        ..spec.clone()
    };
    let features = features(report, linux);
    let feature = features.iter().find(|f| f.id == "dedicated-cores");
    cores(report, feature, &fewer, &[]).state != State::Blocks
}

#[cfg(test)]
mod tests;
