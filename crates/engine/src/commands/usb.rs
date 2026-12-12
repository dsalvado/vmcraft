//! Commands on a VM's USB devices ([`crate::usb_attach`]) and its USB rules.

use serde_json::{Value, json};
use spec::{UsbRule, VmSpec};

use super::vm::{open, when_running};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");
const PORT: ParamSpec = ParamSpec::required(
    "port",
    ParamKind::Text { max_len: 64 },
    "The device's port, as host.usb lists it (such as 2-1.4).",
);

const ATTACH_PARAMS: &[ParamSpec] = &[BUNDLE, PORT];

const RULE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "vendor",
        ParamKind::Text { max_len: 4 },
        "The device's vendor id, four hex digits (as host.usb lists it).",
    ),
    ParamSpec::required(
        "product",
        ParamKind::Text { max_len: 4 },
        "The device's product id, four hex digits.",
    ),
    ParamSpec::optional(
        "serial",
        ParamKind::Text { max_len: 126 },
        "Its serial number, for only that one device; leave it out for any device with these ids.",
    ),
    ParamSpec::optional(
        "label",
        ParamKind::Text { max_len: 128 },
        "What to call it; by default the device's own name.",
    ),
    ParamSpec::optional(
        "auto-connect",
        ParamKind::Bool,
        "Connect it to the VM when the VM starts and whenever it is plugged in while the VM runs. Default: true.",
    ),
];

const FORGET_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "vendor",
        ParamKind::Text { max_len: 4 },
        "The rule's vendor id.",
    ),
    ParamSpec::required(
        "product",
        ParamKind::Text { max_len: 4 },
        "The rule's product id.",
    ),
    ParamSpec::optional(
        "serial",
        ParamKind::Text { max_len: 126 },
        "The rule's serial number, if it has one.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.usb",
            label: "USB Devices",
            description: "Lists the host USB devices the running VM has (name, port, ids, serial number) and the VM's USB rules (the devices it connects, automatically or when asked).",
            shortcut: None,
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(list),
        },
        Command {
            id: "vm.usb-attach",
            label: "Connect USB Device",
            description: "Connects a USB device of this computer to the running VM, by its port (host.usb lists them): this computer stops using it until it is disconnected or the VM stops. An administrator must have allowed the device once (host.usb-allow). One VM has a device at a time.",
            shortcut: None,
            params: ATTACH_PARAMS,
            enabled: when_running,
            implementation: Implementation::Ready(attach),
        },
        Command {
            id: "vm.usb-detach",
            label: "Disconnect USB Device",
            description: "Disconnects a USB device from the running VM and gives it back to this computer.",
            shortcut: None,
            params: ATTACH_PARAMS,
            enabled: when_running,
            implementation: Implementation::Ready(detach),
        },
        Command {
            id: "vm.usb-rule-add",
            label: "Add USB Rule",
            description: "Adds (or changes) a rule naming a USB device for the VM, by vendor and product id and optionally serial number. With auto-connect (the default), a matching device is connected when the VM starts and whenever it is plugged in while the VM runs. Rules are kept with the VM and move with it; a device must still be allowed on each computer (host.usb-allow).",
            shortcut: None,
            params: RULE_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(rule_add),
        },
        Command {
            id: "vm.usb-rule-remove",
            label: "Remove USB Rule",
            description: "Removes one of the VM's USB rules. A device the VM has now stays connected until disconnected.",
            shortcut: None,
            params: FORGET_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(rule_remove),
        },
    ]
}

fn report(engine: &Engine, spec: &VmSpec) -> Value {
    let attached = engine
        .running(&spec.id)
        .map(|vm| json!(vm.usb()))
        .unwrap_or_else(|| json!([]));
    json!({
        "running": engine.is_running(&spec.id),
        "attached": attached,
        "rules": spec.usb,
    })
}

fn list(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    Ok(report(engine, bundle.spec()))
}

fn port(params: &Params) -> Result<String, CommandError> {
    let port = params.text("port").unwrap_or_default();
    if usb::is_device_name(port) {
        Ok(port.to_owned())
    } else {
        Err(CommandError::BadArguments(vec![format!(
            "{port:?} is not a USB port (such as 2-1.4)"
        )]))
    }
}

fn attach(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let port = port(params)?;
    let attached = crate::usb_attach::attach(engine, &bundle.spec().id, &port)
        .map_err(CommandError::Failed)?;
    let mut result = report(engine, bundle.spec());
    if let Some(object) = result.as_object_mut() {
        object.insert("connected".into(), json!(attached));
    }
    Ok(result)
}

fn detach(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let port = port(params)?;
    let detached = crate::usb_attach::detach(engine, &bundle.spec().id, &port)
        .map_err(CommandError::Failed)?;
    let mut result = report(engine, bundle.spec());
    if let Some(object) = result.as_object_mut() {
        object.insert("disconnected".into(), json!(detached));
    }
    Ok(result)
}

/// The rule's ids from `params`, checked and lowercased.
fn ids(params: &Params) -> Result<(String, String, Option<String>), CommandError> {
    let id = netd::UsbId {
        vendor: params.text("vendor").unwrap_or_default().to_owned(),
        product: params.text("product").unwrap_or_default().to_owned(),
        serial: params.text("serial").map(str::to_owned),
    };
    if !id.is_valid() {
        return Err(CommandError::BadArguments(vec![
            "vendor and product are four hex digits each, and a serial number is printable ASCII without spaces".into(),
        ]));
    }
    let id = id.normalized();
    Ok((id.vendor, id.product, id.serial))
}

fn rule_add(engine: &mut Engine, params: &Params) -> Output {
    let (vendor, product, serial) = ids(params)?;
    let mut bundle = open(params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let rule = UsbRule {
        label: params
            .text("label")
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned),
        auto_connect: params.flag("auto-connect").unwrap_or(true),
        vendor,
        product,
        serial,
    };
    let same = |r: &UsbRule| {
        r.vendor == rule.vendor && r.product == rule.product && r.serial == rule.serial
    };
    match spec.usb.iter_mut().find(|r| same(r)) {
        Some(existing) => *existing = rule,
        None => {
            if spec.usb.len() >= spec::MAX_USB_RULES {
                return Err(CommandError::Disabled(format!(
                    "A VM has at most {} USB rules.",
                    spec::MAX_USB_RULES
                )));
            }
            spec.usb.push(rule);
        }
    }
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    Ok(report(engine, &spec))
}

fn rule_remove(engine: &mut Engine, params: &Params) -> Output {
    let (vendor, product, serial) = ids(params)?;
    let mut bundle = open(params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let before = spec.usb.len();
    spec.usb
        .retain(|r| !(r.vendor == vendor && r.product == product && r.serial == serial));
    if spec.usb.len() == before {
        return Err(CommandError::Disabled(
            "The VM has no USB rule for that device.".into(),
        ));
    }
    bundle
        .save_spec(spec.clone())
        .map_err(CommandError::failed)?;
    Ok(report(engine, &spec))
}
