//! Commands on snapshots ([`crate::snapshot`]).

use serde_json::{Map, Value, json};

use super::vm::{ELSEWHERE, open, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params};
use crate::Engine;
use crate::snapshot::{NewSnapshot, take_offline};

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const TAKE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "name",
        ParamKind::Text { max_len: 100 },
        "The snapshot's name. Default: Snapshot 1, Snapshot 2 and so on.",
    ),
    ParamSpec::optional(
        "description",
        ParamKind::Text { max_len: 4096 },
        "What the snapshot is for.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.snapshot",
            label: "Take Snapshot",
            description: "Saves the VM's disks as they are now, as a snapshot you can return to. The VM must be shut down.",
            shortcut: Some("Ctrl+M"),
            params: TAKE_PARAMS,
            enabled: when_shut_down,
            implementation: Implementation::Ready(take),
        },
        Command {
            id: "snapshot.list",
            label: "Snapshots",
            description: "Lists the VM's snapshots as a tree, and which one its current state comes from.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: super::always,
            implementation: Implementation::Ready(list),
        },
    ]
}

/// Snapshots of a running VM, with or without its memory, come in M1.4.
fn when_shut_down(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match vm_id(arguments) {
        Some(id) if engine.is_running(&id) => Err(
            "Shut down the VM first: this version takes snapshots of shut-down VMs only.".into(),
        ),
        Some(id) if engine.is_running_elsewhere(&id) => Err(ELSEWHERE.into()),
        _ => Ok(()),
    }
}

fn take(engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let new = NewSnapshot {
        name: params.text("name").map(str::to_owned),
        description: params.text("description").unwrap_or_default().to_owned(),
    };
    let taken = take_offline(&mut bundle, engine.host.qemu_img.as_deref(), new)
        .map_err(CommandError::failed)?;
    Ok(json!({
        "snapshot": describe(&taken.snapshot),
        "images": taken.images.iter().map(|i| i.as_str()).collect::<Vec<_>>(),
    }))
}

fn list(_engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let tree = bundle.snapshots().map_err(CommandError::failed)?;
    Ok(json!({
        "current": tree.current(),
        "snapshots": tree.snapshots().iter().map(describe).collect::<Vec<_>>(),
    }))
}

fn describe(snapshot: &bundle::Snapshot) -> Value {
    json!({
        "id": snapshot.id,
        "parent": snapshot.parent,
        "name": snapshot.name,
        "description": snapshot.description,
        "created": snapshot.created,
        "memory": snapshot.memory,
    })
}
