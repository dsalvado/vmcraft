//! Memory and processors (HW.4): changed while the VM is shut down, checked against this
//! host. A snapshot keeps the settings it was taken with, so returning to it brings back
//! the memory its saved state needs.

use serde_json::{Value, json};
use spec::VmSpec;

use super::vm::open_repaired;
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params};
use crate::Engine;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

/// The CPU models a VM may be given: the host's own, or an x86-64 level.
const CPU_MODELS: &[&str] = &["host", "x86-64-v2", "x86-64-v3", "x86-64-v4"];

const MEMORY_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "memory-mib",
        ParamKind::Integer {
            min: spec::MIN_MEMORY_MIB,
            max: spec::MAX_MEMORY_MIB,
        },
        "Memory in MiB, at most this computer's.",
    ),
];

const CPU_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "cpus",
        ParamKind::Integer { min: 1, max: 1024 },
        "Number of virtual CPUs, at most this computer's logical processors.",
    ),
    ParamSpec::optional(
        "cpu-model",
        ParamKind::Choice(CPU_MODELS),
        "host is fastest; an x86-64 level keeps the VM movable between different hosts. Default: as it is.",
    ),
    ParamSpec::optional(
        "cores-per-socket",
        ParamKind::Integer { min: 1, max: 1024 },
        "Cores in each processor (socket); cpus must be a multiple of it. Default: as it is (all on one socket unless set).",
    ),
    ParamSpec::optional(
        "nested",
        ParamKind::Bool,
        "Give the guest the processor's virtualization extensions, so it can run VMs itself (needs nesting allowed on this computer). Default: as it is.",
    ),
    ParamSpec::optional(
        "perf-counters",
        ParamKind::Bool,
        "Give the guest the processor's performance counters, for profilers. Default: as it is.",
    ),
];

const USB_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "version",
        ParamKind::Choice(&["2.0", "3"]),
        "3 (xHCI) takes every device; 2.0 (EHCI, with USB 1.1 companions) suits guests without USB 3 drivers.",
    ),
];

const SOUND_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "output",
        ParamKind::Text { max_len: 256 },
        "The output to play to, by name as host.sound-devices lists it; default for the system's default. Default: as it is.",
    ),
    ParamSpec::optional(
        "input",
        ParamKind::Text { max_len: 256 },
        "The input the microphone records from, likewise. Default: as it is.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.set-usb-version",
            label: "USB Version",
            description: "Chooses the shut-down VM's USB controller: USB 3 (the default) or USB 2.0 for guests without USB 3 drivers.",
            shortcut: None,
            params: USB_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_usb_version),
        },
        Command {
            id: "vm.sound-devices",
            label: "Sound Devices",
            description: "Chooses which of this computer's sound devices the shut-down VM plays to and records from, or the system's default.",
            shortcut: None,
            params: SOUND_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_sound_devices),
        },
        Command {
            id: "host.sound-devices",
            label: "Sound Devices of This Computer",
            description: "Lists this computer's sound outputs and inputs, as its sound server names them, for vm.sound-devices.",
            shortcut: None,
            params: &[],
            enabled: super::always,
            implementation: Implementation::Ready(host_sound_devices),
        },
        Command {
            id: "vm.set-memory",
            label: "Change Memory",
            description: "Changes the shut-down VM's memory, up to this computer's. More than half of it is allowed, with a warning.",
            shortcut: None,
            params: MEMORY_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_memory),
        },
        Command {
            id: "vm.set-cpus",
            label: "Change Processors",
            description: "Changes the shut-down VM's number of virtual CPUs, up to this computer's logical processors, and optionally its CPU model, its cores per processor, nested virtualization and performance counters.",
            shortcut: None,
            params: CPU_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_cpus),
        },
    ]
}

/// What the VM has now, with a warning when there is one.
fn report(spec: &VmSpec, warning: Option<String>) -> Value {
    let mut out = json!({
        "memory_mib": spec.memory_mib,
        "cpus": spec.cpu.count,
        "cpu_model": spec.cpu.model,
        "cores_per_socket": spec.cpu.cores_per_socket,
        "nested": spec.cpu.nested,
        "perf_counters": spec.cpu.perf_counters,
    });
    if let (Some(warning), Some(object)) = (warning, out.as_object_mut()) {
        object.insert("warning".into(), json!(warning));
    }
    out
}

/// Checks `memory_mib` against a host with `host_bytes` of memory: refused past it, a
/// warning past half of it.
pub fn check_memory(memory_mib: u64, host_bytes: Option<u64>) -> Result<Option<String>, String> {
    let Some(host_mib) = host_bytes.map(|bytes| bytes / (1024 * 1024)) else {
        return Ok(None);
    };
    if memory_mib > host_mib {
        return Err(format!(
            "This computer has {host_mib} MiB of memory: give the VM at most that."
        ));
    }
    if memory_mib > host_mib / 2 {
        return Ok(Some(format!(
            "The VM may use more than half of this computer's {host_mib} MiB of memory: this computer may slow down while it runs."
        )));
    }
    Ok(None)
}

/// The memory slider's markers (UI.9), in MiB: the guest OS's recommended memory and
/// its minimum (from the catalog by the VM's OS, else by its family; `null` for other
/// guests), this computer's memory (`null` when unknown) and the most it is
/// recommended to give, half of it: past that [`check_memory`] warns, since this
/// computer may start to swap.
pub fn memory_guide(spec: &VmSpec, host_bytes: Option<u64>) -> Value {
    use spec::GuestFamily;
    let os = spec.guest.variant.as_deref().and_then(crate::catalog::find);
    let (recommended, minimum) = match (os, spec.guest.family) {
        (Some(os), _) => (Some(os.memory_mib), Some(os.min_memory_mib)),
        (None, GuestFamily::Windows) => (Some(4096), Some(2048)),
        (None, GuestFamily::Linux | GuestFamily::Bsd) => (Some(2048), Some(512)),
        (None, GuestFamily::Other) => (None, None),
    };
    let host_mib = host_bytes.map(|bytes| bytes / (1024 * 1024));
    json!({
        "recommended_mib": recommended,
        "minimum_mib": minimum,
        "host_mib": host_mib,
        "most_recommended_mib": host_mib.map(|mib| mib / 2),
    })
}

/// Checks `cpus` against a host with `threads` logical processors (0 when unknown).
pub fn check_cpus(cpus: u64, threads: usize) -> Result<(), String> {
    if threads > 0 && cpus > threads as u64 {
        return Err(format!(
            "This computer has {threads} logical processors: give the VM at most that."
        ));
    }
    Ok(())
}

fn save(
    engine: &mut Engine,
    params: &Params,
    change: impl FnOnce(&mut VmSpec) -> Result<String, CommandError>,
    warning: Option<String>,
) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let said = change(&mut spec)?;
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    log::info!("VM {}: {said}", spec.name);
    Ok(report(&spec, warning))
}

fn set_memory(engine: &mut Engine, params: &Params) -> Output {
    let memory_mib = params
        .integer("memory-mib")
        .ok_or_else(|| CommandError::BadArguments(vec!["memory-mib is needed.".into()]))?;
    let warning = check_memory(memory_mib, logging::host::Facts::read().memory)
        .map_err(CommandError::Disabled)?;
    save(
        engine,
        params,
        |spec| {
            let before = spec.memory_mib;
            spec.memory_mib = memory_mib;
            Ok(format!("memory: {before} MiB changed to {memory_mib} MiB"))
        },
        warning,
    )
}

fn set_cpus(engine: &mut Engine, params: &Params) -> Output {
    let cpus = params
        .integer("cpus")
        .ok_or_else(|| CommandError::BadArguments(vec!["cpus is needed.".into()]))?;
    check_cpus(cpus, logging::host::Facts::read().threads).map_err(CommandError::Disabled)?;
    let count = u32::try_from(cpus)
        .map_err(|_| CommandError::BadArguments(vec!["cpus is too large.".into()]))?;
    let model = params.text("cpu-model").map(str::to_owned);
    let cores = params
        .integer("cores-per-socket")
        .map(u32::try_from)
        .transpose()
        .map_err(|_| CommandError::BadArguments(vec!["cores-per-socket is too large.".into()]))?;
    let nested = params.flag("nested");
    if nested == Some(true) {
        nesting_allowed(&host_nesting()).map_err(CommandError::Disabled)?;
    }
    let perf_counters = params.flag("perf-counters");
    save(
        engine,
        params,
        |spec| {
            if nested.is_some() && spec.arch != spec::Arch::X86_64 {
                return Err(CommandError::Disabled(
                    "Nested virtualization is only offered for x86_64 VMs.".into(),
                ));
            }
            let before = describe_cpu(&spec.cpu);
            spec.cpu.count = count;
            if let Some(model) = model {
                spec.cpu.model = model;
            }
            if let Some(cores) = cores {
                spec.cpu.cores_per_socket = Some(cores);
            }
            if let Some(per) = spec.cpu.cores_per_socket
                && !count.is_multiple_of(per)
            {
                return Err(CommandError::Disabled(format!(
                    "{count} CPUs can't be shared out on processors of {per} cores each: choose a number of cores that divides it."
                )));
            }
            if nested.is_some() {
                spec.cpu.nested = nested;
            }
            if perf_counters.is_some() {
                spec.cpu.perf_counters = perf_counters;
            }
            Ok(format!(
                "processors: {before} changed to {}",
                describe_cpu(&spec.cpu)
            ))
        },
        None,
    )
}

fn set_usb_version(engine: &mut Engine, params: &Params) -> Output {
    let version = match params.text("version") {
        Some("2.0") => spec::UsbVersion::Usb2,
        _ => spec::UsbVersion::Usb3,
    };
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    spec.usb_version = version;
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    let word = usb_word(version);
    log::info!("VM {}: USB {word}", spec.name);
    Ok(json!({"usb_version": word}))
}

/// The USB version as commands say it.
pub fn usb_word(version: spec::UsbVersion) -> &'static str {
    match version {
        spec::UsbVersion::Usb2 => "2.0",
        spec::UsbVersion::Usb3 => "3",
    }
}

/// A device chosen by name: `default` (or nothing) for the system's default.
fn sound_choice(params: &Params, name: &str) -> Result<Option<Option<String>>, CommandError> {
    match params.text(name) {
        None => Ok(None),
        Some("" | "default") => Ok(Some(None)),
        Some(device) if spec::is_sound_device(device) => Ok(Some(Some(device.to_owned()))),
        Some(_) => Err(CommandError::BadArguments(vec![format!(
            "{name} must be a device's name as host.sound-devices lists it, or default."
        )])),
    }
}

fn set_sound_devices(engine: &mut Engine, params: &Params) -> Output {
    let output = sound_choice(params, "output")?;
    let input = sound_choice(params, "input")?;
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    if let Some(output) = output {
        spec.sound_output = output;
    }
    if let Some(input) = input {
        spec.sound_input = input;
    }
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    Ok(json!({"output": spec.sound_output, "input": spec.sound_input}))
}

fn host_sound_devices(engine: &mut Engine, _params: &Params) -> Output {
    let server = engine.host.audio.as_str();
    Ok(match crate::host_sound::list() {
        Ok((outputs, inputs)) => json!({
            "server": server,
            "outputs": crate::host_sound::to_json(&outputs),
            "inputs": crate::host_sound::to_json(&inputs),
        }),
        Err(why) => json!({"server": server, "outputs": [], "inputs": [], "problem": why}),
    })
}

/// The processors in a line for the log, such as `4 (host, 2 sockets)`.
fn describe_cpu(cpu: &spec::Cpu) -> String {
    let mut text = format!("{} ({}", cpu.count, cpu.model);
    if let Some(cores) = cpu.cores_per_socket {
        text.push_str(&format!(", {cores} cores per socket"));
    }
    if let Some(nested) = cpu.nested {
        text.push_str(if nested { ", nested" } else { ", not nested" });
    }
    if let Some(counters) = cpu.perf_counters {
        text.push_str(if counters {
            ", counters"
        } else {
            ", no counters"
        });
    }
    text.push(')');
    text
}

/// What the KVM modules say about nesting: `kvm_intel`'s or `kvm_amd`'s `nested`
/// parameter, `None` when neither is loaded.
pub fn host_nesting() -> Option<String> {
    ["kvm_intel", "kvm_amd"].iter().find_map(|module| {
        std::fs::read_to_string(format!("/sys/module/{module}/parameters/nested"))
            .ok()
            .map(|text| text.trim().to_owned())
    })
}

/// Whether the KVM module's `nested` parameter (`Y`, `1`, `N`, `0`) allows nesting.
pub fn nesting_allowed(nested: &Option<String>) -> Result<(), String> {
    match nested.as_deref() {
        Some("Y" | "y" | "1") => Ok(()),
        Some(_) => Err("This computer doesn't allow nested virtualization: an administrator can turn it on with the KVM module's nested parameter (for example options kvm_intel nested=1).".into()),
        None => Err("KVM isn't loaded on this computer, so VMs can't be nested.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_and_processors_are_checked_against_the_host() {
        let gib = 1024 * 1024 * 1024;
        assert_eq!(check_memory(8192, Some(64 * gib)), Ok(None));
        assert!(check_memory(40 * 1024, Some(64 * gib)).unwrap().is_some());
        assert!(check_memory(65 * 1024, Some(64 * gib)).is_err());
        assert_eq!(check_memory(1 << 20, None), Ok(None), "unknown: allowed");
        assert!(check_cpus(8, 8).is_ok());
        assert!(check_cpus(9, 8).is_err());
        assert!(check_cpus(64, 0).is_ok(), "unknown: allowed");
    }

    #[test]
    fn the_memory_guide_follows_the_os_and_the_host() {
        let mut spec =
            VmSpec::from_json(include_str!("../../../spec/tests/data/v1-windows-11.json")).unwrap();
        spec.guest.variant = Some("windows-11".into());
        let guide = memory_guide(&spec, Some(32 << 30));
        assert_eq!(guide["recommended_mib"], 8192);
        assert_eq!(guide["minimum_mib"], 4096);
        assert_eq!(guide["host_mib"], 32768);
        assert_eq!(guide["most_recommended_mib"], 16384);
        spec.guest.variant = None;
        spec.guest.family = spec::GuestFamily::Other;
        let guide = memory_guide(&spec, None);
        assert!(guide["recommended_mib"].is_null() && guide["host_mib"].is_null());
    }

    #[test]
    fn nesting_follows_the_kvm_module() {
        assert!(nesting_allowed(&Some("Y".into())).is_ok());
        assert!(nesting_allowed(&Some("1".into())).is_ok());
        assert!(
            nesting_allowed(&Some("N".into()))
                .unwrap_err()
                .contains("nested=1")
        );
        assert!(nesting_allowed(&None).unwrap_err().contains("KVM"));
    }
}
