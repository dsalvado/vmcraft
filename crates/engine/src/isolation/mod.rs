//! Isolation (M8): keeping a VM apart from the others on its host.
//!
//! The spec records what each VM wants ([`spec::Isolation`], per-disk limits, SR-IOV on
//! an adapter). The settings arrive in steps (M8.4 to M8.9), and until each one is
//! applied at start, a VM that asks for it is refused with the reason rather than
//! started without it.

pub mod pages;
pub mod pin;
mod place;

use std::fs::{File, OpenOptions};
use std::io::Read as _;
use std::path::Path;

use isolation::Report;
use serde::Serialize;
use spec::VmSpec;
use uuid::Uuid;
use vm_core::branding::{AGENT_SERVICE, DISPLAY_NAME};

pub use place::{Hold, Pages, pages_free, place, place_unchecked};

/// A running VM's hold, in its private runtime folder. It counts only while the VM's
/// lock there is held, so it is released however the VM stops.
pub const HOLD_FILE: &str = "isolation.json";
/// Held, in the runtime root, while a VM is placed and its hold written, so two starts
/// never take the same cores.
const LEDGER_LOCK: &str = "isolation.lock";
/// The largest hold file read.
const MAX_HOLD_FILE: u64 = 64 * 1024;
/// The most runtime folders looked at.
const MAX_RUNTIME_DIRS: usize = 4096;

/// What running VMs hold now (theirs or another vmcraft process's), but `except`'s.
pub fn held(runtime_root: &Path, except: Option<Uuid>) -> Vec<Hold> {
    let Ok(entries) = std::fs::read_dir(runtime_root) else {
        return Vec::new();
    };
    let mut holds: Vec<Hold> = entries
        .take(MAX_RUNTIME_DIRS)
        .flatten()
        .filter_map(|entry| {
            let id: Uuid = entry.file_name().to_str()?.parse().ok()?;
            if Some(id) == except || !crate::launcher::is_owned_elsewhere(runtime_root, &id) {
                return None;
            }
            let mut text = String::new();
            File::open(entry.path().join(HOLD_FILE))
                .ok()?
                .take(MAX_HOLD_FILE)
                .read_to_string(&mut text)
                .ok()?;
            let hold: Hold = serde_json::from_str(&text).ok()?;
            (hold.vm == id).then_some(hold)
        })
        .collect();
    holds.sort_by_key(|hold| hold.vm);
    holds
}

/// Gives back the huge pages vmcraft added to `pages`' pool beyond what running VMs
/// (but `stopped`) hold from it. Returns whether some of vmcraft's are still beyond
/// that (the stopped VM's QEMU hasn't freed them yet), so it is worth asking again.
pub fn give_back(host: &crate::host::Host, pages: Pages, stopped: Uuid) -> bool {
    let keep: u64 = held(&host.runtime_root, Some(stopped))
        .iter()
        .filter_map(|hold| hold.huge_pages)
        .filter(|held| held.size_kib == pages.size_kib && held.node == pages.node)
        .map(|held| held.count)
        .sum();
    match self::pages::release(&host.netd_socket, pages.size_kib, pages.node, keep) {
        Ok((released, left)) => {
            if released > 0 {
                log::info!("gave back {released} huge pages of {} KiB", pages.size_kib);
            }
            left > 0
        }
        Err(e) => {
            log::debug!("huge pages not given back: {e}");
            false
        }
    }
}

/// Places the VM about to start (its runtime folder `runtime_dir` made and locked) and
/// writes its hold there. `None` when it reserves nothing; the reason when this host
/// can't give it what it asks for.
pub fn take(
    host: &crate::host::Host,
    spec: &VmSpec,
    runtime_dir: &Path,
) -> Result<Option<Hold>, String> {
    let hold_path = runtime_dir.join(HOLD_FILE);
    // A hold from an earlier run must never count.
    let _ = std::fs::remove_file(&hold_path);
    if !spec.isolation.reserves() {
        return Ok(None);
    }
    let lock_path = host.runtime_root.join(LEDGER_LOCK);
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| format!("can't open {}: {e}", lock_path.display()))?;
    lock.lock()
        .map_err(|e| format!("can't lock {}: {e}", lock_path.display()))?;
    let report = Report::read(&isolation::Roots {
        sys: host.sysfs.clone(),
        proc: host.procfs.clone(),
    });
    let others = held(&host.runtime_root, Some(spec.id));
    let hold = match place(&report, spec, &others) {
        Ok(hold) => hold,
        // Short of huge pages: reserve the difference through the helper, then again.
        Err(why) => {
            let Ok(Some(wanted)) = place_unchecked(&report, spec, &others) else {
                return Err(why);
            };
            let Some(pages) = wanted.huge_pages else {
                return Err(why);
            };
            let free = pages_free(&report, &others, pages.size_kib, pages.node);
            let lacking = pages.count.saturating_sub(free);
            if lacking == 0 {
                return Err(why);
            }
            match self::pages::reserve(&host.netd_socket, pages.size_kib, pages.node, lacking) {
                Ok(added) => log::info!(
                    "reserved {added} huge pages of {} KiB for VM {}",
                    pages.size_kib,
                    spec.id
                ),
                Err(e) => return Err(format!("{why} More couldn't be reserved: {e}")),
            }
            let report = Report::read(&isolation::Roots {
                sys: host.sysfs.clone(),
                proc: host.procfs.clone(),
            });
            place(&report, spec, &others)?
        }
    };
    let Some(hold) = hold else {
        return Ok(None);
    };
    let text = serde_json::to_string_pretty(&hold).map_err(|e| e.to_string())?;
    crate::launcher::write_private_file(&hold_path, text.as_bytes()).map_err(|e| e.to_string())?;
    log::info!(
        "VM {} holds cores {}{}{}",
        spec.id,
        isolation::format_cpulist(&hold.cores.concat()),
        hold.emulator
            .as_ref()
            .map_or_else(String::new, |core| format!(
                ", QEMU's threads on {}",
                isolation::format_cpulist(core)
            )),
        hold.huge_pages.map_or_else(String::new, |pages| format!(
            ", {} huge pages of {} KiB",
            pages.count, pages.size_kib
        )),
    );
    Ok(Some(hold))
}

/// Why the VM can't start because it asks for an isolation setting this version of
/// vmcraft doesn't apply yet, if it does.
pub fn not_built(spec: &VmSpec) -> Option<String> {
    let wanted = wanted_not_built(spec);
    if wanted.is_empty() {
        return None;
    }
    Some(format!(
        "This VM asks for isolation settings this version of {} can't apply yet: {}. Turn them off in Settings to start it.",
        vm_core::branding::DISPLAY_NAME,
        wanted.join(", ")
    ))
}

/// The settings the VM asks for that aren't applied yet, in words.
fn wanted_not_built(spec: &VmSpec) -> Vec<&'static str> {
    let isolation = &spec.isolation;
    let mut wanted = Vec::new();
    if isolation.cache_share {
        wanted.push("a cache and memory-bandwidth share");
    }
    if isolation.cpu_weight.is_some() {
        wanted.push("a CPU weight");
    }
    if isolation.cpu_limit_percent.is_some() {
        wanted.push("a CPU limit");
    }
    if spec.disks.iter().any(|disk| disk.limits.is_some()) {
        wanted.push("disk limits");
    }
    if spec.nics.iter().any(|nic| nic.sr_iov) {
        wanted.push("SR-IOV");
    }
    wanted
}

/// Whether a feature can be used on this host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// Ready to use.
    Available,
    /// The host could have it after a setup step, which [`Feature::setup`] says.
    NeedsSetup,
    /// This host doesn't have it.
    NotHere,
}

/// One isolation feature on this host, in words a person can act on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Feature {
    /// `dedicated-cores`, `numa`, `huge-pages-2m`, `huge-pages-1g`, `cache-share`,
    /// `cpu-weight`, `disk-limits`, `sr-iov`, `host-cores`.
    pub id: &'static str,
    pub label: &'static str,
    /// What it does for the VM.
    pub what: &'static str,
    pub state: State,
    /// What this host has, or why it doesn't.
    pub detail: String,
    /// The step that would make it available, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
}

impl Feature {
    fn new(id: &'static str, label: &'static str, what: &'static str) -> Self {
        Self {
            id,
            label,
            what,
            state: State::Available,
            detail: String::new(),
            setup: None,
        }
    }

    fn available(mut self, detail: impl Into<String>) -> Self {
        self.state = State::Available;
        self.detail = detail.into();
        self
    }

    fn not_here(mut self, detail: impl Into<String>) -> Self {
        self.state = State::NotHere;
        self.detail = detail.into();
        self
    }

    fn needs_setup(mut self, detail: impl Into<String>, setup: impl Into<String>) -> Self {
        self.state = State::NeedsSetup;
        self.detail = detail.into();
        self.setup = Some(setup.into());
        self
    }
}

/// Reads this host's report (`host.isolation`): the facts, each feature's state, and
/// what running VMs hold.
pub fn host_report(host: &crate::host::Host) -> serde_json::Value {
    let report = Report::read(&isolation::Roots {
        sys: host.sysfs.clone(),
        proc: host.procfs.clone(),
    });
    let held: Vec<serde_json::Value> = held(&host.runtime_root, None)
        .into_iter()
        .map(|hold| {
            serde_json::json!({
                "vm": hold.vm,
                "name": hold.name,
                "cores": isolation::format_cpulist(&hold.cores.concat()),
                "emulator": hold.emulator.as_deref().map(isolation::format_cpulist),
                "node": hold.node,
                "huge_pages": hold.huge_pages,
                "cache_share": hold.cache_share,
            })
        })
        .collect();
    serde_json::json!({
        "features": features(&report, cfg!(target_os = "linux")),
        "host": report,
        "held": held,
    })
}

/// Every feature's state on a host with this report; on hosts other than Linux, none.
pub fn features(report: &Report, linux: bool) -> Vec<Feature> {
    let mut all = vec![
        dedicated_cores(report),
        numa(report),
        huge_pages(report, 2048, "huge-pages-2m", "Huge pages (2 MiB)"),
        huge_pages(report, 1_048_576, "huge-pages-1g", "Huge pages (1 GiB)"),
        cache_share(report),
        cpu_weight(report),
        Feature::new(
            "disk-limits",
            "Disk limits",
            "Caps a disk's operations and MiB a second, so one VM can't starve storage others share.",
        )
        .available("QEMU caps each disk itself; nothing to set up."),
        sr_iov(report),
        host_cores(report),
    ];
    if !linux {
        for feature in &mut all {
            *feature = feature
                .clone()
                .not_here("Isolation needs a Linux host; this computer runs VMs with basic CPU and memory sizing only.");
        }
    }
    all
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn dedicated_cores(report: &Report) -> Feature {
    let feature = Feature::new(
        "dedicated-cores",
        "Dedicated cores",
        "Gives each virtual CPU a host core of its own, so other VMs can't take its time.",
    );
    let cores = report.cores.len();
    if cores < 2 {
        return feature.not_here("This computer has one core: nothing is left for the host.");
    }
    let mut detail = format!(
        "{}, {}.",
        plural(cores, "core", "cores"),
        plural(report.threads.len(), "thread", "threads")
    );
    if !report.isolated.is_empty() {
        detail.push_str(&format!(
            " The kernel keeps its scheduler off CPUs {}, which are used first.",
            isolation::format_cpulist(&report.isolated)
        ));
    }
    feature.available(detail)
}

fn numa(report: &Report) -> Feature {
    let feature = Feature::new(
        "numa",
        "Memory near its cores",
        "Keeps the VM's memory on the NUMA node of its cores, avoiding slower remote memory.",
    );
    match report.nodes.len() {
        0 | 1 => feature
            .not_here("This computer has one NUMA node: its memory is equally near every core."),
        n => feature.available(format!("{n} NUMA nodes.")),
    }
}

fn huge_pages(report: &Report, size_kib: u64, id: &'static str, label: &'static str) -> Feature {
    let feature = Feature::new(
        id,
        label,
        "Holds the VM's memory in large pages reserved up front: fewer memory-translation misses, and the memory is the VM's alone.",
    );
    let Some(pool) = report.pool(size_kib) else {
        return feature.not_here("This computer's kernel doesn't offer pages of this size.");
    };
    let free_mib = pool.free.saturating_mul(size_kib) / 1024;
    feature.available(format!(
        "{} reserved, {} free ({free_mib} MiB). More are reserved when a VM needs them, with an administrator's password.",
        pool.total, pool.free
    ))
}

fn cache_share(report: &Report) -> Feature {
    let feature = Feature::new(
        "cache-share",
        "Cache and memory bandwidth",
        "Gives the VM its own share of the processor's shared cache and memory bandwidth, so a busy neighbour can't flush its cache.",
    );
    let rdt = &report.resctrl;
    if !rdt.cache && !rdt.bandwidth {
        return feature.not_here(
            "This processor can't share out its cache or memory bandwidth (Intel RDT or AMD QoS).",
        );
    }
    if !rdt.kernel {
        return feature.not_here(
            "This processor can, but the kernel was built without resctrl (CONFIG_X86_CPU_RESCTRL).",
        );
    }
    let Some(point) = &rdt.mounted else {
        return feature.needs_setup(
            "The kernel's resctrl file system isn't mounted.",
            "As an administrator: mount -t resctrl resctrl /sys/fs/resctrl",
        );
    };
    let what = match (rdt.cache, rdt.bandwidth) {
        (true, true) => "cache and bandwidth",
        (true, false) => "cache only",
        _ => "bandwidth only",
    };
    match (rdt.closids, rdt.groups) {
        (Some(closids), Some(groups)) => {
            let free = closids.saturating_sub(1).saturating_sub(groups);
            if free == 0 {
                feature.needs_setup(
                    format!("Every one of the {closids} groups is taken."),
                    format!("Remove a group other programs made under {point}."),
                )
            } else {
                feature.available(format!("{what}; {free} of {closids} groups free."))
            }
        }
        _ => feature.available(format!("{what}, mounted at {point}.")),
    }
}

fn cpu_weight(report: &Report) -> Feature {
    let feature = Feature::new(
        "cpu-weight",
        "CPU weight and limit",
        "Weights or caps the CPU time a VM gets on cores it shares with others.",
    );
    if report.cgroup_controllers.iter().any(|c| c == "cpu") {
        feature.available("The cpu controller is ready.")
    } else {
        feature.needs_setup(
            format!("{DISPLAY_NAME} can't use the cgroup cpu controller from here."),
            format!(
                "Run VMs through {DISPLAY_NAME}'s service ({AGENT_SERVICE} --install-service), which systemd gives the controller."
            ),
        )
    }
}

fn sr_iov(report: &Report) -> Feature {
    let feature = Feature::new(
        "sr-iov",
        "SR-IOV network adapters",
        "Gives a VM a virtual function of a network adapter, bypassing the host's network stack.",
    );
    if !report.iommu {
        let kernel = match report.cpu_vendor.as_deref() {
            Some("AuthenticAMD") => "amd_iommu=on",
            _ => "intel_iommu=on",
        };
        return feature.needs_setup(
            "The IOMMU is off.",
            format!(
                "Turn on VT-d or AMD-Vi in the computer's firmware and add {kernel} to the kernel's command line, then restart."
            ),
        );
    }
    if report.sr_iov.is_empty() {
        return feature.not_here("No network adapter here has SR-IOV virtual functions.");
    }
    let cards: Vec<String> = report
        .sr_iov
        .iter()
        .map(|card| {
            format!(
                "{} ({} of {} virtual functions on)",
                card.adapter, card.enabled_vfs, card.total_vfs
            )
        })
        .collect();
    feature.available(cards.join(", "))
}

fn host_cores(report: &Report) -> Feature {
    let feature = Feature::new(
        "host-cores",
        "Keep host programs off",
        "Keeps this computer's own programs off the cores isolated VMs hold while they run (off by default).",
    );
    if report.systemd {
        feature.available("systemd can keep its slices off those cores.")
    } else {
        feature.not_here("This needs systemd, which this computer doesn't run.")
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;

    fn spec(isolation: serde_json::Value) -> VmSpec {
        VmSpec::from_json(
            &serde_json::json!({
                "spec_version": spec::SPEC_VERSION,
                "id": "6f1b8f0e-5a7c-4c3e-9d2b-1a2b3c4d5e6f",
                "name": "x",
                "guest": {"family": "linux"},
                "arch": "x86_64",
                "machine": {"type": "q35", "version": "8.2"},
                "cpu": {"count": 2, "model": "host"},
                "memory_mib": 1024,
                "firmware": {"type": "bios"},
                "isolation": isolation,
            })
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn a_regular_vm_starts_and_one_asking_for_settings_not_applied_yet_is_refused() {
        assert_eq!(not_built(&spec(serde_json::json!({}))), None);
        let saved = spec(serde_json::json!({"saved": {"dedicated_cores": true}}));
        assert_eq!(not_built(&saved), None, "saved settings aren't in use");
        let why = not_built(&spec(serde_json::json!({"cpu_weight": 50}))).unwrap();
        assert!(why.contains("a CPU weight"), "{why}");
        let isolated = serde_json::to_value(spec::Isolation::isolated()).unwrap();
        let why = not_built(&spec(isolated)).unwrap();
        assert!(why.contains("cache"), "{why}");
        for applied in ["dedicated cores", "huge pages", "NUMA"] {
            assert!(
                !why.contains(applied),
                "{applied} applied since M8.4 and M8.5: {why}"
            );
        }
        let memory = spec(serde_json::json!({"huge_pages": "2m", "numa_bind": true}));
        assert_eq!(not_built(&memory), None);
        let cores = spec(serde_json::json!({"dedicated_cores": true, "emulator_core": true}));
        assert_eq!(not_built(&cores), None);
    }

    use isolation::{Core, Node, PagePool, Resctrl, SrIovAdapter};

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
            cgroup: Some("/user.slice".into()),
            iommu: true,
            cpu_vendor: Some("GenuineIntel".into()),
            sr_iov: Vec::new(),
            systemd: true,
        }
    }

    fn state(features: &[Feature], id: &str) -> (State, String, Option<String>) {
        let f = features.iter().find(|f| f.id == id).unwrap();
        (f.state, f.detail.clone(), f.setup.clone())
    }

    #[test]
    fn a_laptop_offers_cores_2m_pages_weights_and_limits_but_no_numa_rdt_or_sr_iov() {
        let all = features(&laptop(), true);
        assert_eq!(all.len(), 9);
        let (s, detail, _) = state(&all, "dedicated-cores");
        assert_eq!(
            (s, detail.as_str()),
            (State::Available, "4 cores, 8 threads.")
        );
        assert_eq!(state(&all, "numa").0, State::NotHere);
        assert_eq!(state(&all, "huge-pages-2m").0, State::Available);
        let (s, detail, _) = state(&all, "huge-pages-1g");
        assert_eq!(s, State::NotHere, "{detail}");
        assert_eq!(state(&all, "cache-share").0, State::NotHere);
        assert_eq!(state(&all, "cpu-weight").0, State::Available);
        assert_eq!(state(&all, "disk-limits").0, State::Available);
        let (s, detail, _) = state(&all, "sr-iov");
        assert_eq!(s, State::NotHere, "{detail}");
        assert_eq!(state(&all, "host-cores").0, State::Available);
    }

    #[test]
    fn missing_setup_steps_are_named() {
        let mut host = laptop();
        host.iommu = false;
        host.cpu_vendor = Some("AuthenticAMD".into());
        host.cgroup_controllers.clear();
        host.resctrl = Resctrl {
            cache: true,
            bandwidth: false,
            kernel: true,
            mounted: None,
            closids: None,
            groups: None,
        };
        let all = features(&host, true);
        let (s, _, setup) = state(&all, "sr-iov");
        assert_eq!(s, State::NeedsSetup);
        assert!(setup.unwrap().contains("amd_iommu=on"));
        let (s, _, setup) = state(&all, "cpu-weight");
        assert_eq!(s, State::NeedsSetup);
        assert!(setup.unwrap().contains("--install-service"));
        let (s, _, setup) = state(&all, "cache-share");
        assert_eq!(s, State::NeedsSetup);
        assert!(setup.unwrap().contains("mount -t resctrl"));
        host.resctrl.kernel = false;
        assert_eq!(
            state(&features(&host, true), "cache-share").0,
            State::NotHere
        );
    }

    #[test]
    fn a_server_offers_numa_rdt_and_sr_iov_and_says_when_groups_run_out() {
        let mut host = laptop();
        host.isolated = vec![4, 5, 6, 7];
        host.nodes.push(Node {
            id: 1,
            cpus: Vec::new(),
            memory_mib: None,
            free_mib: None,
            huge_pages: Vec::new(),
        });
        host.resctrl = Resctrl {
            cache: true,
            bandwidth: true,
            kernel: true,
            mounted: Some("/sys/fs/resctrl".into()),
            closids: Some(16),
            groups: Some(2),
        };
        host.sr_iov = vec![SrIovAdapter {
            adapter: "ens1f0".into(),
            total_vfs: 64,
            enabled_vfs: 4,
        }];
        host.systemd = false;
        let all = features(&host, true);
        assert!(state(&all, "dedicated-cores").1.contains("CPUs 4-7"));
        assert_eq!(state(&all, "numa").0, State::Available);
        let (s, detail, _) = state(&all, "cache-share");
        assert_eq!(
            (s, detail.as_str()),
            (
                State::Available,
                "cache and bandwidth; 13 of 16 groups free."
            )
        );
        assert!(state(&all, "sr-iov").1.contains("ens1f0 (4 of 64"));
        assert_eq!(state(&all, "host-cores").0, State::NotHere);
        host.resctrl.groups = Some(15);
        assert_eq!(
            state(&features(&host, true), "cache-share").0,
            State::NeedsSetup
        );
    }

    #[test]
    fn other_hosts_offer_nothing() {
        assert!(
            features(&laptop(), false)
                .iter()
                .all(|f| f.state == State::NotHere && f.detail.contains("Linux host"))
        );
    }

    #[test]
    fn the_report_reads_the_given_folders_only() {
        let dir = tempfile::tempdir().unwrap();
        let sys = dir.path().join("sys");
        std::fs::create_dir_all(sys.join("devices/system/cpu")).unwrap();
        std::fs::write(sys.join("devices/system/cpu/online"), "0-1\n").unwrap();
        let mut host = crate::host::Host::empty(dir.path().join("run"));
        host.sysfs = sys;
        host.procfs = dir.path().join("proc");
        let report = host_report(&host);
        assert_eq!(report["held"], serde_json::json!([]));
        assert_eq!(report["host"]["threads"], serde_json::json!([0, 1]));
        assert_eq!(report["features"][0]["id"], "dedicated-cores");
        assert_eq!(report["features"][0]["state"], "available");
        assert_eq!(report["features"][1]["state"], "not-here");
    }

    /// A host of 4 single-thread cores in `dir`, with its runtime root made.
    fn four_cores(dir: &Path) -> crate::host::Host {
        let mut host = crate::host::Host::empty(dir.join("run"));
        host.sysfs = dir.join("sys");
        host.procfs = dir.join("proc");
        let cpu = host.sysfs.join("devices/system/cpu");
        for t in 0..4 {
            let topology = cpu.join(format!("cpu{t}/topology"));
            std::fs::create_dir_all(&topology).unwrap();
            std::fs::write(topology.join("thread_siblings_list"), format!("{t}\n")).unwrap();
        }
        std::fs::write(cpu.join("online"), "0-3\n").unwrap();
        std::fs::create_dir_all(&host.runtime_root).unwrap();
        host
    }

    /// A VM's runtime folder with its lock taken, as the launcher makes it.
    fn running(host: &crate::host::Host, spec: &VmSpec) -> (std::path::PathBuf, File) {
        let dir = host.runtime_root.join(spec.id.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let lock = File::create(dir.join("lock")).unwrap();
        lock.try_lock().unwrap();
        (dir, lock)
    }

    fn dedicated(id: &str) -> VmSpec {
        let mut spec = spec(serde_json::json!({"dedicated_cores": true}));
        spec.id = id.parse().unwrap();
        spec
    }

    #[test]
    fn a_hold_counts_while_its_vm_runs_and_the_next_vm_is_placed_around_it() {
        let dir = tempfile::tempdir().unwrap();
        let host = four_cores(dir.path());
        let first = dedicated("11111111-1111-4111-8111-111111111111");
        let (first_dir, first_lock) = running(&host, &first);
        let hold = take(&host, &first, &first_dir).unwrap().unwrap();
        assert_eq!(hold.cores, [vec![1], vec![2]]);
        assert!(first_dir.join(HOLD_FILE).exists());
        assert_eq!(held(&host.runtime_root, None), std::slice::from_ref(&hold));
        assert!(held(&host.runtime_root, Some(first.id)).is_empty());
        let report = host_report(&host);
        assert_eq!(report["held"][0]["cores"], "1-2");
        assert_eq!(report["held"][0]["name"], "x");

        let second = dedicated("22222222-2222-4222-8222-222222222222");
        let (second_dir, _second_lock) = running(&host, &second);
        let why = take(&host, &second, &second_dir).unwrap_err();
        assert!(why.contains("2 of 4 cores are free"), "{why}");
        assert!(!second_dir.join(HOLD_FILE).exists());

        // However the first stops, its lock goes and its cores with it.
        drop(first_lock);
        assert!(held(&host.runtime_root, None).is_empty());
        let hold = take(&host, &second, &second_dir).unwrap().unwrap();
        assert_eq!(hold.cores, [vec![1], vec![2]]);
    }

    #[test]
    fn a_regular_vm_removes_an_old_hold_and_forged_holds_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let host = four_cores(dir.path());
        let regular = spec(serde_json::json!({}));
        let (vm_dir, _lock) = running(&host, &regular);
        std::fs::write(vm_dir.join(HOLD_FILE), "{}").unwrap();
        assert_eq!(take(&host, &regular, &vm_dir), Ok(None));
        assert!(
            !vm_dir.join(HOLD_FILE).exists(),
            "an earlier run's hold never counts"
        );

        // A hold naming another VM than its folder's, or not a hold at all.
        let other = dedicated("33333333-3333-4333-8333-333333333333");
        let (other_dir, _other_lock) = running(&host, &other);
        let forged = Hold {
            vm: regular.id,
            name: "x".into(),
            cores: vec![vec![1]],
            emulator: None,
            node: None,
            huge_pages: None,
            cache_share: false,
        };
        std::fs::write(
            other_dir.join(HOLD_FILE),
            serde_json::to_string(&forged).unwrap(),
        )
        .unwrap();
        assert!(held(&host.runtime_root, None).is_empty());
        std::fs::write(other_dir.join(HOLD_FILE), "x".repeat(100_000)).unwrap();
        assert!(held(&host.runtime_root, None).is_empty());
    }
}
