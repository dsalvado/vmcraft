//! Commands on snapshots ([`crate::snapshot`]).

use serde_json::{Map, Value, json};

use super::vm::{ELSEWHERE, open, open_repaired, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params};
use crate::Engine;
use crate::snapshot::{NewSnapshot, memory_blocker, take_offline, take_running};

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
    ParamSpec::optional(
        "memory",
        ParamKind::Bool,
        "Save the running VM's memory too, so returning to the snapshot resumes it where it was. Default: on for a running VM when its memory can be saved.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.snapshot",
            label: "Take Snapshot",
            description: "Saves the VM's disks, and a running VM's memory, as they are now: a snapshot you can return to.",
            shortcut: Some("Ctrl+M"),
            params: TAKE_PARAMS,
            enabled: here_or_stopped,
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

/// Snapshots are taken by the process that runs the VM.
fn here_or_stopped(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match vm_id(arguments) {
        Some(id) if !engine.is_running(&id) && engine.is_running_elsewhere(&id) => {
            Err(ELSEWHERE.into())
        }
        _ => Ok(()),
    }
}

fn take(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let new = NewSnapshot {
        name: params.text("name").map(str::to_owned),
        description: params.text("description").unwrap_or_default().to_owned(),
    };
    let id = bundle.spec().id;
    let qemu_img = engine.host.qemu_img.clone();
    let blocker = memory_blocker(bundle.spec(), engine.host.qemu_version);
    let asked = params.flag("memory");
    let mut skipped = None;
    let taken = match engine.running_mut(&id) {
        None => {
            if asked == Some(true) {
                return Err(CommandError::Disabled(
                    "The VM is shut down, so there is no memory to save.".into(),
                ));
            }
            take_offline(&mut bundle, qemu_img.as_deref(), new)
        }
        Some(vm) => {
            let memory = match (asked, blocker) {
                (Some(true), Some(why)) => return Err(CommandError::Disabled(why)),
                (None, Some(why)) => {
                    skipped = Some(why);
                    false
                }
                (Some(false), _) => false,
                (_, None) => true,
            };
            take_running(&mut bundle, vm, qemu_img.as_deref(), new, memory)
        }
    }
    .map_err(CommandError::failed)?;
    let mut result = json!({
        "snapshot": describe(&taken.snapshot),
        "images": taken.images.iter().map(|i| i.as_str()).collect::<Vec<_>>(),
    });
    if let Some(object) = result.as_object_mut() {
        if let Some(why) = skipped {
            object.insert("memory_skipped".into(), json!(why));
        }
        if let Some(warning) = taken.warning {
            object.insert("warning".into(), json!(warning));
        }
    }
    Ok(result)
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
