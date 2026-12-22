//! The console's device bar (LOG.5): what a VM has and what each device is doing, in
//! one read the bar polls (`vm.device-status`), and pulling a network adapter's cable
//! out or plugging it back in while the VM runs (`vm.link`).
//!
//! A cable's state belongs to the run, as with a real cable: every start plugs it in,
//! unless the adapter isn't connected at power on (`vm.connect-at-power-on`, UI.9),
//! which also keeps a CD/DVD drive empty at start until its image is put in. To keep
//! an adapter off the network for good, set it to Disconnected in the VM's settings.

use serde_json::{Map, Value, json};
use spec::VmSpec;

use super::vm::{ELSEWHERE, not_template, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params};
use crate::Engine;
use crate::cmdline::Accel;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const LINK_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "adapter",
        ParamKind::Text { max_len: 64 },
        "The network adapter's id, such as net0. Default: the VM's first adapter.",
    ),
    ParamSpec::required(
        "connected",
        ParamKind::Bool,
        "true plugs the cable in, false pulls it out.",
    ),
];

const AT_POWER_ON_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "device",
        ParamKind::Text { max_len: 64 },
        "The CD/DVD drive's or network adapter's id, such as cd0 or net1.",
    ),
    ParamSpec::required(
        "connected",
        ParamKind::Bool,
        "true connects it at each start (the default), false starts it unplugged or empty.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.device-status",
            label: "Devices",
            description: "Lists the VM's devices for the console's device bar: disks (with the bytes read and written, while it runs), CD/DVD drives, network adapters and their cables, USB devices, shared folders, processors and displays, and whether QEMU uses hardware virtualisation.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: super::always,
            implementation: Implementation::Ready(status),
        },
        Command {
            id: "vm.link",
            label: "Connect Network Cable",
            description: "Plugs a running VM's network adapter cable in or pulls it out: the guest sees its link go up or down. Each start plugs it in again, unless the adapter isn't connected at power on.",
            shortcut: None,
            params: LINK_PARAMS,
            enabled: when_running,
            implementation: Implementation::Ready(link),
        },
        Command {
            id: "vm.connect-at-power-on",
            label: "Connect at Power On",
            description: "Chooses whether a CD/DVD drive's image or a network adapter's cable is connected when the VM starts. Off, the drive starts empty (the image stays chosen, for Change CD/DVD to put in) and the adapter starts with its cable out (vm.link plugs it in). Takes effect at the next start.",
            shortcut: None,
            params: AT_POWER_ON_PARAMS,
            enabled: not_elsewhere,
            implementation: Implementation::Ready(at_power_on),
        },
    ]
}

/// A setting for the next start: allowed unless the VM is a template or runs in
/// another process.
fn not_elsewhere(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    not_template(arguments)?;
    if let Some(id) = vm_id(arguments)
        && engine.is_running_elsewhere(&id)
    {
        return Err(ELSEWHERE.into());
    }
    Ok(())
}

fn at_power_on(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = super::vm::open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let device = params.text("device").unwrap_or_default().to_owned();
    let connected = params.flag("connected").unwrap_or(true);
    let mut spec = bundle.spec().clone();
    let kind = if let Some(cdrom) = spec.cdroms.iter_mut().find(|c| c.id == device) {
        cdrom.connect_at_power_on = connected;
        "CD/DVD drive"
    } else if let Some(nic) = spec.nics.iter_mut().find(|n| n.id == device) {
        nic.connect_at_power_on = connected;
        "network adapter"
    } else {
        return Err(CommandError::Disabled(format!(
            "The VM has no CD/DVD drive or network adapter {device:?}."
        )));
    };
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    let said = format!(
        "{kind} {device}: {} at power on",
        if connected {
            "connected"
        } else {
            "not connected"
        }
    );
    engine.log_to_vm(
        bundle.root(),
        log::Level::Info,
        crate::vm_log::Source::Vmcraft,
        &said,
    );
    Ok(json!({"device": device, "connected_at_power_on": connected}))
}

fn when_running(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    not_template(arguments)?;
    let Some(id) = vm_id(arguments) else {
        return Ok(());
    };
    if engine.is_running_elsewhere(&id) {
        return Err(ELSEWHERE.into());
    }
    if !engine.is_running(&id) {
        return Err("The VM isn't running: a cable can be pulled out only while it runs.".into());
    }
    Ok(())
}

/// The serialised name of an enum such as a bus or a NIC model.
fn word<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn report(engine: &mut Engine, spec: &VmSpec) -> Value {
    let id = spec.id;
    let running = engine.is_running(&id);
    let mut stats = Vec::new();
    let mut accelerator = Value::Null;
    let mut usb = Vec::new();
    let mut inserted: Vec<(String, Value)> = Vec::new();
    let mut links: Vec<(String, bool)> = Vec::new();
    // The SR-IOV virtual function each adapter has while running, if any.
    let mut functions: Vec<(String, Value)> = Vec::new();
    if let Some(vm) = engine.running_mut(&id) {
        accelerator = json!(match vm.accel() {
            Accel::Kvm => "kvm",
            Accel::Tcg => "tcg",
        });
        // Stats are a nicety for the bar: a QEMU that doesn't answer leaves them out.
        stats = vm.block_stats().unwrap_or_default();
        usb = vm
            .usb()
            .iter()
            .map(|device| json!({"port": device.port, "name": device.name}))
            .collect();
        for cdrom in &spec.cdroms {
            let media = vm
                .media(&cdrom.id)
                .map_or(Value::Null, |media| json!(media));
            inserted.push((cdrom.id.clone(), media));
        }
        for nic in &spec.nics {
            links.push((nic.id.clone(), vm.link_up(&nic.id)));
            if let Some(function) = vm.functions().and_then(|f| f.get(&nic.id)) {
                functions.push((
                    nic.id.clone(),
                    json!({"adapter": function.adapter, "address": function.address}),
                ));
            }
        }
    }
    let disks: Vec<Value> = spec
        .disks
        .iter()
        .map(|disk| {
            let mut entry = json!({"id": disk.id, "bus": word(&disk.bus)});
            if let (Some(object), Some(stat)) = (
                entry.as_object_mut(),
                stats.iter().find(|stat| stat.id == disk.id),
            ) {
                object.insert("read_bytes".into(), json!(stat.read_bytes));
                object.insert("written_bytes".into(), json!(stat.written_bytes));
            }
            entry
        })
        .collect();
    let cdroms: Vec<Value> = spec
        .cdroms
        .iter()
        .map(|cdrom| {
            let mut entry = json!({"id": cdrom.id, "image": cdrom.image});
            if let (Some(object), Some((_, media))) = (
                entry.as_object_mut(),
                inserted.iter().find(|(drive, _)| *drive == cdrom.id),
            ) {
                object.insert("inserted".into(), media.clone());
            }
            entry
        })
        .collect();
    let nics: Vec<Value> = spec
        .nics
        .iter()
        .map(|nic| {
            let mode = word(&nic.network)
                .get("mode")
                .cloned()
                .unwrap_or(Value::Null);
            let mut entry = json!({
                "id": nic.id,
                "model": word(&nic.model),
                "mac": nic.mac.to_string(),
                "mode": mode,
                "network": nic.network.network(),
            });
            if let (Some(object), Some((_, up))) = (
                entry.as_object_mut(),
                links.iter().find(|(adapter, _)| *adapter == nic.id),
            ) {
                object.insert("connected".into(), json!(up));
            }
            if let (Some(object), Some((_, function))) = (
                entry.as_object_mut(),
                functions.iter().find(|(adapter, _)| *adapter == nic.id),
            ) {
                object.insert("virtual_function".into(), function.clone());
            }
            entry
        })
        .collect();
    let shares: Vec<Value> = spec
        .shared_folders
        .iter()
        .map(|share| {
            json!({"name": share.name, "host_path": share.host_path, "read_only": share.read_only})
        })
        .collect();
    json!({
        "running": running,
        "accelerator": accelerator,
        "cpus": spec.cpu.count,
        "cpu_model": spec.cpu.model,
        "memory_mib": spec.memory_mib,
        "displays": spec.displays,
        "disks": disks,
        "cdroms": cdroms,
        "nics": nics,
        "usb": usb,
        "usb_rules": spec.usb.len(),
        "shares": shares,
    })
}

fn status(engine: &mut Engine, params: &Params) -> Output {
    let bundle = super::vm::open(params)?;
    engine.reap_exited();
    Ok(report(engine, bundle.spec()))
}

fn link(engine: &mut Engine, params: &Params) -> Output {
    let bundle = super::vm::open(params)?;
    let spec = bundle.spec().clone();
    let adapter = match params.text("adapter") {
        Some(adapter) => adapter.to_owned(),
        None => spec
            .nics
            .first()
            .map(|nic| nic.id.clone())
            .ok_or_else(|| CommandError::Disabled("The VM has no network adapter.".into()))?,
    };
    let nic = spec
        .nics
        .iter()
        .find(|nic| nic.id == adapter)
        .ok_or_else(|| {
            CommandError::Disabled(format!("The VM has no network adapter {adapter:?}."))
        })?;
    if matches!(nic.network, spec::NetworkAttachment::Disconnected {}) {
        return Err(CommandError::Disabled(format!(
            "Adapter {adapter} is set to Disconnected: choose a network for it in the VM's settings."
        )));
    }
    let connected = params.flag("connected").unwrap_or(true);
    engine.reap_exited();
    let vm = engine.running_mut(&spec.id).ok_or_else(|| {
        CommandError::Disabled(
            "The VM isn't running: a cable can be pulled out only while it runs.".into(),
        )
    })?;
    vm.set_link(&adapter, connected)
        .map_err(CommandError::failed)?;
    let said = if connected {
        format!("network adapter {adapter}: cable plugged in")
    } else {
        format!("network adapter {adapter}: cable pulled out")
    };
    engine.log_to_vm(
        bundle.root(),
        log::Level::Info,
        crate::vm_log::Source::Vmcraft,
        &said,
    );
    Ok(report(engine, &spec))
}
