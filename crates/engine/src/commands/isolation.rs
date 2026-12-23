//! Isolation commands (M8.10): a VM's preset or single settings, its disks' limits and
//! its adapters' SR-IOV, each changed while it is shut down and checked against this
//! host ([`crate::isolation::check`]).

use serde_json::{Value, json};
use spec::{DiskLimits, VmSpec};
use spec::{HugePageSize, Isolation, MAX_CPU_WEIGHT, MAX_DISK_IOPS, MAX_DISK_MIB_PER_SEC, Preset};

use super::vm::open_repaired;
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::compat::Row;
use crate::isolation::check;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const PARTIAL: ParamSpec = ParamSpec::with_default(
    "partial",
    ParamKind::Bool,
    "false",
    "Where this computer can never give a setting (a feature it lacks, more cores than it has), drop that setting and keep the rest (Partially isolated), instead of refusing.",
);

const ISOLATION_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "preset",
        ParamKind::Choice(&["regular", "isolated"]),
        "regular shares the host's cores and memory, keeping the isolated settings to come back to; isolated brings them back, or the Isolated preset (dedicated cores, QEMU's threads on a core apart, memory near its cores in 2 MiB huge pages, a cache and bandwidth share). The CPU weight stays. Single settings below apply after it.",
    ),
    ParamSpec::optional(
        "dedicated-cores",
        ParamKind::Bool,
        "Each virtual CPU on a host core of its own. Off also turns off QEMU's core and the cache share.",
    ),
    ParamSpec::optional(
        "emulator-core",
        ParamKind::Bool,
        "QEMU's own threads on one more core of their own (needs dedicated cores).",
    ),
    ParamSpec::optional(
        "numa-bind",
        ParamKind::Bool,
        "Keep the VM's memory on the NUMA node of its cores.",
    ),
    ParamSpec::optional(
        "huge-pages",
        ParamKind::Choice(&["off", "2m", "1g"]),
        "Hold the VM's memory in huge pages of this size, reserved at start.",
    ),
    ParamSpec::optional(
        "cache-share",
        ParamKind::Bool,
        "A share of the processor's cache and memory bandwidth of its own (needs dedicated cores).",
    ),
    ParamSpec::optional(
        "cpu-weight",
        ParamKind::Integer {
            min: 0,
            max: MAX_CPU_WEIGHT as u64,
        },
        "The VM's CPU weight against others on shared cores, 1 to 10000; 0 is the host's default (100).",
    ),
    ParamSpec::optional(
        "cpu-limit-percent",
        ParamKind::Integer {
            min: 0,
            max: 102_400,
        },
        "The most CPU time the VM uses, in percent of one host CPU, up to 100 per virtual CPU; 0 is no cap. Not with dedicated cores.",
    ),
    PARTIAL,
];

const DISK_LIMIT_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "disk",
        ParamKind::Text { max_len: 32 },
        "The disk's id, such as disk0.",
    ),
    ParamSpec::optional(
        "iops",
        ParamKind::Integer {
            min: 0,
            max: MAX_DISK_IOPS as u64,
        },
        "The most operations a second, reads and writes together; 0 is no cap. Default: as it is.",
    ),
    ParamSpec::optional(
        "mib-per-sec",
        ParamKind::Integer {
            min: 0,
            max: MAX_DISK_MIB_PER_SEC as u64,
        },
        "The most MiB a second, reads and writes together; 0 is no cap. Default: as it is.",
    ),
];

const SR_IOV_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "nic",
        ParamKind::Text { max_len: 32 },
        "The adapter's id, such as net0. It must be on a bridged network.",
    ),
    ParamSpec::required(
        "on",
        ParamKind::Bool,
        "Use a virtual function of the host adapter where one is free.",
    ),
];

const FIT_PARAMS: &[ParamSpec] = &[
    ParamSpec::with_default(
        "cpus",
        ParamKind::Integer { min: 1, max: 1024 },
        "2",
        "The VM's virtual CPUs.",
    ),
    ParamSpec::with_default(
        "memory-mib",
        ParamKind::Integer {
            min: 16,
            max: 16 * 1024 * 1024,
        },
        "2048",
        "The VM's memory in MiB.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "host.isolation-fit",
            label: "Isolation for a New VM",
            description: "Says what the Isolated preset would give a new VM with these processors and memory on this computer, before it is made: one row per setting (ok, note, or off with why: what it can never give is dropped, as vm.create with partial drops it), the preset it ends as (isolated, partially-isolated, or regular when nothing can be given), and the cores it would hold (its processors', QEMU's) of this computer's, with how many remain. Running VMs aren't counted. Changes nothing.",
            shortcut: None,
            params: FIT_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(isolation_fit),
        },
        Command {
            id: "vm.isolation",
            label: "Isolation",
            description: "Sets how the shut-down VM is kept apart from the others on this computer: a preset (regular or isolated), single settings, or both. Switching to Regular keeps the isolated settings to come back to. Checked against this computer: a setting it can never give (a feature it lacks, more cores than it has) is refused with the reason, or dropped with partial (Partially isolated); cores other running VMs hold now are only a note. Returns the preset, the settings, what was dropped and one row per setting (as vm.compatibility).",
            shortcut: None,
            params: ISOLATION_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_isolation),
        },
        Command {
            id: "vm.set-disk-limits",
            label: "Disk Limits",
            description: "Caps the shut-down VM's disk: operations and MiB a second, reads and writes together, so it can't starve storage other VMs share. QEMU applies them on any computer. 0 removes a cap.",
            shortcut: None,
            params: DISK_LIMIT_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_disk_limits),
        },
        Command {
            id: "vm.set-sr-iov",
            label: "SR-IOV",
            description: "Has the shut-down VM's adapter on a bridged network use a virtual function of the host adapter (SR-IOV) where one is free at a fresh start, bypassing this computer's network stack; otherwise it uses its bridged network as usual. An administrator turns virtual functions on with host.sr-iov-enable.",
            shortcut: None,
            params: SR_IOV_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_sr_iov),
        },
    ]
}

fn isolation_fit(engine: &mut Engine, params: &Params) -> Output {
    let cpus = params.integer("cpus").unwrap_or(2);
    let memory = params.integer("memory-mib").unwrap_or(2048);
    let spec = VmSpec::from_json(
        &json!({
            "spec_version": spec::SPEC_VERSION,
            "id": uuid::Uuid::new_v4(),
            "name": "preview",
            "guest": {"family": "linux"},
            "arch": "x86_64",
            "machine": {"type": "q35", "version": "8.2"},
            "cpu": {"count": cpus, "model": "host"},
            "memory_mib": memory,
            "firmware": {"type": "bios"},
        })
        .to_string(),
    )
    .map_err(|e| CommandError::BadArguments(vec![e.to_string()]))?;
    let report = crate::isolation::read_report(&engine.host);
    let preview = check::preview(&report, cfg!(target_os = "linux"), &spec);
    serde_json::to_value(preview).map_err(CommandError::failed)
}

/// The isolation rows of `spec` on this host, around what other running VMs hold.
pub(crate) fn rows(engine: &Engine, spec: &VmSpec) -> Vec<Row> {
    let report = crate::isolation::read_report(&engine.host);
    let held = crate::isolation::held(&engine.host.runtime_root, Some(spec.id));
    check::rows(&report, cfg!(target_os = "linux"), spec, &held)
}

/// What a VM's isolation is, for results and `vm.info`.
pub(crate) fn describe(isolation: &Isolation) -> Value {
    let preset = isolation.preset();
    json!({
        "preset": preset.as_str(),
        "label": preset.label(),
        "settings": isolation,
    })
}

/// The settings asked for, applied over `isolation`. Whether any single setting was
/// given.
fn apply(isolation: &mut Isolation, params: &Params) -> bool {
    match params.text("preset") {
        Some("regular") => isolation.to_regular(),
        Some("isolated") => match isolation.preset() {
            Preset::Regular => isolation.to_isolated(),
            Preset::Isolated => {}
            Preset::Partial | Preset::Custom => {
                *isolation = Isolation {
                    cpu_weight: isolation.cpu_weight,
                    ..Isolation::isolated()
                };
            }
        },
        _ => {}
    }
    let mut single = false;
    if let Some(on) = params.flag("dedicated-cores") {
        single = true;
        isolation.dedicated_cores = on;
        if !on {
            isolation.emulator_core = false;
            isolation.cache_share = false;
        }
    }
    if let Some(on) = params.flag("emulator-core") {
        single = true;
        isolation.emulator_core = on;
    }
    if let Some(on) = params.flag("numa-bind") {
        single = true;
        isolation.numa_bind = on;
    }
    if let Some(size) = params.text("huge-pages") {
        single = true;
        isolation.huge_pages = match size {
            "2m" => Some(HugePageSize::M2),
            "1g" => Some(HugePageSize::G1),
            _ => None,
        };
    }
    if let Some(on) = params.flag("cache-share") {
        single = true;
        isolation.cache_share = on;
    }
    if let Some(weight) = params.integer("cpu-weight") {
        single = true;
        isolation.cpu_weight = u32::try_from(weight).ok().filter(|w| *w > 0);
    }
    if let Some(limit) = params.integer("cpu-limit-percent") {
        single = true;
        isolation.cpu_limit_percent = u32::try_from(limit).ok().filter(|l| *l > 0);
    }
    // Saved settings are kept only while Regular.
    if isolation.preset() != Preset::Regular {
        isolation.saved = None;
    }
    single
}

/// Fits `spec`'s isolation to this host: with `partial`, drops what the host can never
/// give; otherwise refuses it. Returns what was dropped.
pub(crate) fn fit(
    engine: &Engine,
    spec: &mut VmSpec,
    partial: bool,
) -> Result<Vec<&'static str>, CommandError> {
    let report = crate::isolation::read_report(&engine.host);
    let linux = cfg!(target_os = "linux");
    let mut dropped = Vec::new();
    if partial {
        let (kept, lost) = check::partial(&report, linux, spec);
        if spec.isolation.reserves() && !kept.reserves() {
            return Err(CommandError::Disabled(format!(
                "This computer can't give the VM any of its isolation settings: {}.",
                lost.join(", ")
            )));
        }
        spec.isolation = kept;
        dropped = lost;
    }
    let blocking: Vec<String> = check::rows(&report, linux, spec, &[])
        .into_iter()
        .filter(|row| row.state == crate::compat::State::Blocks)
        .map(|row| format!("{}: {}", row.item, row.detail))
        .collect();
    if !blocking.is_empty() {
        return Err(CommandError::Disabled(format!(
            "This computer can't give the VM these settings. {} Ask for partial to keep the rest (Partially isolated), or change them.",
            blocking.join(" ")
        )));
    }
    Ok(dropped)
}

fn set_isolation(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let before = spec.isolation.preset();
    apply(&mut spec.isolation, params);
    let dropped = fit(engine, &mut spec, params.flag("partial").unwrap_or(false))?;
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    let after = spec.isolation.preset();
    log::info!(
        "VM {}: isolation {} changed to {}",
        spec.name,
        before.as_str(),
        after.as_str()
    );
    let mut out = describe(&spec.isolation);
    if let Some(out) = out.as_object_mut() {
        out.insert("dropped".into(), json!(dropped));
        out.insert("rows".into(), json!(rows(engine, &spec)));
    }
    Ok(out)
}

fn set_disk_limits(engine: &mut Engine, params: &Params) -> Output {
    let disk = params
        .text("disk")
        .ok_or_else(|| CommandError::BadArguments(vec!["disk is needed.".into()]))?
        .to_owned();
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let entry = spec
        .disks
        .iter_mut()
        .find(|d| d.id == disk)
        .ok_or_else(|| CommandError::Disabled(format!("The VM has no disk {disk}.")))?;
    let mut limits = entry.limits.unwrap_or(DiskLimits {
        iops: None,
        mib_per_sec: None,
    });
    let cap = |value: u64| u32::try_from(value).ok().filter(|v| *v > 0);
    if let Some(iops) = params.integer("iops") {
        limits.iops = cap(iops);
    }
    if let Some(mib) = params.integer("mib-per-sec") {
        limits.mib_per_sec = cap(mib);
    }
    entry.limits = (limits.iops.is_some() || limits.mib_per_sec.is_some()).then_some(limits);
    let now = entry.limits;
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    log::info!("VM {}: disk {disk} limits changed", spec.name);
    Ok(json!({
        "disk": disk,
        "iops": now.and_then(|l| l.iops),
        "mib_per_sec": now.and_then(|l| l.mib_per_sec),
    }))
}

fn set_sr_iov(engine: &mut Engine, params: &Params) -> Output {
    let nic = params
        .text("nic")
        .ok_or_else(|| CommandError::BadArguments(vec!["nic is needed.".into()]))?
        .to_owned();
    let on = params
        .flag("on")
        .ok_or_else(|| CommandError::BadArguments(vec!["on is needed.".into()]))?;
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let entry = spec
        .nics
        .iter_mut()
        .find(|n| n.id == nic)
        .ok_or_else(|| CommandError::Disabled(format!("The VM has no adapter {nic}.")))?;
    if on && !matches!(entry.network, spec::NetworkAttachment::Bridged { .. }) {
        return Err(CommandError::Disabled(format!(
            "Adapter {nic} isn't on a bridged network: SR-IOV gives it a virtual function of the adapter a bridged network uses."
        )));
    }
    entry.sr_iov = on;
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    log::info!("VM {}: adapter {nic} SR-IOV changed", spec.name);
    Ok(json!({"nic": nic, "sr_iov": on, "rows": rows(engine, &spec)}))
}
