//! Commands on starting VMs with the host ([`crate::autostart`]).

use serde_json::{Map, Value, json};
use spec::{Autostart, MAX_AUTOSTART_DELAY_SECS, MAX_AUTOSTART_ORDER};

use super::vm::{not_template, open};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::library::Library;

/// The step between VMs turned on without an order of their own, so one can be put
/// between two later.
pub const ORDER_STEP: u32 = 10;

const SET_PARAMS: &[ParamSpec] = &[
    ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder."),
    ParamSpec::required(
        "on",
        ParamKind::Bool,
        "Whether the VM starts when the host agent starts (with the computer, when the agent runs as a service).",
    ),
    ParamSpec::optional(
        "order",
        ParamKind::Integer {
            min: 0,
            max: MAX_AUTOSTART_ORDER as u64,
        },
        "Its place in the start order: lower starts first, and VMs with the same order by name. By default the VM's own, or after every other VM that starts with the host.",
    ),
    ParamSpec::optional(
        "delay",
        ParamKind::Integer {
            min: 0,
            max: MAX_AUTOSTART_DELAY_SECS as u64,
        },
        "Seconds to wait before starting it, after the VM before it. By default the VM's own, else 0.",
    ),
    ParamSpec::optional(
        "wait-for-agent",
        ParamKind::Bool,
        "Hold the next VM until this one's guest agent answers (up to 10 minutes). By default the VM's own, else off.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.autostart",
            label: "Start with Host",
            description: "Sets whether the VM starts when the host agent starts, its place in the start order, a delay before it, and whether the next VM waits for its guest agent. When the host shuts down, running VMs are shut down cleanly and powered off only if they don't stop in time; none is suspended. Can be changed while the VM runs. Templates never start with the host.",
            shortcut: None,
            params: SET_PARAMS,
            enabled: when_not_template,
            implementation: Implementation::Ready(set),
        },
        Command {
            id: "host.autostart",
            label: "Start Order",
            description: "Lists the library's VMs that start with the host, in the order they start, with each one's delay and whether the next waits for its guest agent; and those that can't start, with why.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(list),
        },
    ]
}

fn when_not_template(_: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    not_template(arguments)
}

/// Narrows a checked integer argument; the parameter specs keep it in range.
fn small(params: &Params, name: &str) -> Option<u32> {
    params.integer(name).and_then(|n| u32::try_from(n).ok())
}

fn set(engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let before = spec.autostart;
    spec.autostart = if params.flag("on").unwrap_or(false) {
        let order = match small(params, "order").or(before.map(|a| a.order)) {
            Some(order) => order,
            None => next_order(engine, &spec.id),
        };
        Some(Autostart {
            order,
            delay_secs: small(params, "delay")
                .or(before.map(|a| a.delay_secs))
                .unwrap_or(0),
            wait_for_agent: params
                .flag("wait-for-agent")
                .or(before.map(|a| a.wait_for_agent))
                .unwrap_or(false),
        })
    } else {
        None
    };
    let autostart = spec.autostart.map(|a| {
        json!({"order": a.order, "delay_secs": a.delay_secs, "wait_for_agent": a.wait_for_agent})
    });
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    Ok(json!({"autostart": autostart}))
}

/// After every other library VM that starts with the host: [`ORDER_STEP`] past the
/// highest order, within the limit. The first gets [`ORDER_STEP`].
fn next_order(engine: &Engine, this: &uuid::Uuid) -> u32 {
    let highest = Library::load(&engine.host.library)
        .map(|library| crate::autostart::plan(&library).0)
        .unwrap_or_default()
        .iter()
        .filter(|planned| &planned.id != this)
        .map(|planned| planned.order)
        .max()
        .unwrap_or(0);
    highest.saturating_add(ORDER_STEP).min(MAX_AUTOSTART_ORDER)
}

fn list(engine: &mut Engine, _params: &Params) -> Output {
    let library = Library::load(&engine.host.library).map_err(CommandError::failed)?;
    let (planned, skipped) = crate::autostart::plan(&library);
    let vms: Vec<Value> = planned
        .iter()
        .map(|vm| {
            let running = engine.is_running(&vm.id) || engine.is_running_elsewhere(&vm.id);
            let mut value = json!(vm);
            if let Some(object) = value.as_object_mut() {
                object.insert("running".into(), json!(running));
            }
            value
        })
        .collect();
    // Unopenable bundles that may not even autostart are left out: they are already
    // shown as missing in the library.
    let skipped: Vec<_> = skipped.iter().filter(|s| !s.unopened).collect();
    Ok(json!({"vms": vms, "skipped": skipped}))
}
