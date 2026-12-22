//! Commands on snapshots ([`crate::snapshot`]).

use bundle::Bundle;
use serde_json::{Map, Value, json};

use super::vm::{ELSEWHERE, not_template, open, open_repaired, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params};
use crate::Engine;
use uuid::Uuid;

use crate::delete::delete;
use crate::launcher;
use crate::snapshot::{
    NewSnapshot, SnapshotError, memory_blocker, revert, take_offline, take_running,
};

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

pub(super) const TAKE_PARAMS: &[ParamSpec] = &[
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

pub(super) const SNAPSHOT_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "snapshot",
        ParamKind::Text { max_len: 36 },
        "The snapshot's id, as snapshot.list gives it.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "snapshot.delete",
            label: "Delete Snapshot",
            description: "Deletes the snapshot and frees its space; snapshots taken after it, and the VM's current state, keep everything they had. On a running VM, snapshots its current state is built on can't be deleted.",
            shortcut: None,
            params: SNAPSHOT_PARAMS,
            enabled: here_or_stopped,
            implementation: Implementation::Ready(delete_snapshot),
        },
        Command {
            id: "snapshot.revert",
            label: "Revert to Snapshot",
            description: "Returns the VM to the snapshot: its disks, settings and firmware state as they were then, and its memory too if the snapshot saved it. What the VM had since is lost; a running VM is powered off first.",
            shortcut: None,
            params: SNAPSHOT_PARAMS,
            enabled: here_or_stopped,
            implementation: Implementation::Ready(revert_to),
        },
        Command {
            id: "vm.revert-current",
            label: "Revert to Snapshot",
            description: "Takes the VM back to its current snapshot, the one it last went back to or took: as snapshot.revert does, without naming it.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: has_current,
            implementation: Implementation::Ready(revert_current),
        },
        Command {
            id: "vm.snapshot",
            label: "Take Snapshot",
            description: "Saves the VM's disks, and a running VM's memory, as they are now: a snapshot you can return to.",
            shortcut: None,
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

/// Snapshots are taken by the process that runs the VM, and never of a template.
fn here_or_stopped(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match vm_id(arguments) {
        Some(id) if !engine.is_running(&id) && engine.is_running_elsewhere(&id) => {
            Err(ELSEWHERE.into())
        }
        _ => not_template(arguments),
    }
}

pub(super) fn take(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    if let Some(why) = crate::encryption::blocker(bundle.spec()) {
        return Err(CommandError::Disabled(why.into()));
    }
    let new = NewSnapshot {
        name: params.text("name").map(str::to_owned),
        description: params.text("description").unwrap_or_default().to_owned(),
    };
    let id = bundle.spec().id;
    let qemu_img = engine.host.qemu_img.clone();
    let blocker = memory_blocker(bundle.spec(), engine.host.qemu_version)
        .or_else(|| crate::usb_attach::memory_blocker(engine, &id))
        .or_else(|| crate::isolation::sr_iov::memory_blocker(engine, &id));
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

/// The snapshot id in `params`.
fn snapshot_id(params: &Params) -> Result<Uuid, CommandError> {
    params
        .text("snapshot")
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| CommandError::BadArguments(vec!["snapshot must be a snapshot id".into()]))
}

/// Revert to Snapshot needs a snapshot to go back to.
fn has_current(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    here_or_stopped(engine, arguments)?;
    let Some(bundle) = arguments.get("bundle").and_then(Value::as_str) else {
        return Ok(());
    };
    match Bundle::open(std::path::Path::new(bundle)).and_then(|b| b.snapshots()) {
        Ok(tree) if tree.current().is_none() => Err("The VM has no snapshot to go back to.".into()),
        _ => Ok(()),
    }
}

pub(super) fn revert_current(engine: &mut Engine, params: &Params) -> Output {
    let current = open(params)?
        .snapshots()
        .map_err(CommandError::failed)?
        .current()
        .ok_or_else(|| CommandError::Disabled("The VM has no snapshot to go back to.".into()))?;
    revert_inner(engine, params, current)
}

fn revert_to(engine: &mut Engine, params: &Params) -> Output {
    let target = snapshot_id(params)?;
    revert_inner(engine, params, target)
}

fn revert_inner(engine: &mut Engine, params: &Params, target: Uuid) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let id = bundle.spec().id;
    if bundle
        .snapshots()
        .map_err(CommandError::failed)?
        .get(target)
        .is_none()
    {
        return Err(CommandError::Failed(format!(
            "The VM has no snapshot {target}."
        )));
    }
    // Its current state is being thrown away, so a running VM stops at once.
    if let Some(vm) = engine.take_running(&id) {
        vm.power_off().map_err(CommandError::failed)?;
    }
    let kept = Kept::of(bundle.spec());
    let reverted = revert(
        &mut bundle,
        engine.host.qemu_img.as_deref(),
        target,
        engine.host.qemu_version,
    )
    .map_err(CommandError::failed)?;
    // The description, the guest tools reminder and the options are about the VM, not
    // settings of its hardware: the current ones stay.
    let mut after = Bundle::open(bundle.root()).map_err(CommandError::failed)?;
    if Kept::of(after.spec()) != kept {
        let _lock = after.lock().map_err(CommandError::failed)?;
        let mut spec = after.spec().clone();
        kept.put(&mut spec);
        after.save_spec(spec).map_err(CommandError::failed)?;
    }
    let bundle = after;
    let mut result = json!({
        "snapshot": describe(&reverted.snapshot),
        "images": reverted.images.iter().map(|i| i.as_str()).collect::<Vec<_>>(),
        "running": false,
    });
    if reverted.memory_unusable
        && let Some(object) = result.as_object_mut()
    {
        object.insert(
            "warning".into(),
            json!("Reverted, but the snapshot's memory was saved by an earlier vmcraft whose virtual hardware differs, so the VM is shut down."),
        );
    }
    if let Some(saved) = reverted.memory_saved_by_newer
        && let Some(object) = result.as_object_mut()
    {
        let has = engine
            .host
            .qemu_version
            .map_or_else(|| "?".to_owned(), crate::host::version_text);
        object.insert(
            "warning".into(),
            json!(format!(
                "Reverted, but the snapshot's memory was saved by QEMU {}, newer than this computer's QEMU ({has}), so the VM is shut down.",
                crate::host::version_text(saved)
            )),
        );
    }
    if let Some(memory) = reverted.memory {
        let started = engine
            .prepare_networks(bundle.spec())
            .and_then(|prepared| {
                launcher::start_from_state_with(
                    &bundle,
                    &engine.host,
                    &memory,
                    launcher::Saved {
                        hyperv: reverted.snapshot.hyperv,
                        layout: reverted.snapshot.devices,
                    },
                    prepared.devices,
                )
            })
            .and_then(|mut vm| {
                vm.cont()?;
                vm.sync_clock();
                Ok(vm)
            });
        match started {
            Ok(vm) => {
                engine.insert_running(id, vm);
                if let Some(object) = result.as_object_mut() {
                    object.insert("running".into(), json!(true));
                }
            }
            Err(error) => {
                if let Some(object) = result.as_object_mut() {
                    object.insert(
                        "warning".into(),
                        json!(format!(
                            "Reverted, but the snapshot's memory could not be loaded, so the VM is shut down: {error}"
                        )),
                    );
                }
            }
        }
    }
    Ok(result)
}

pub(super) fn delete_snapshot(engine: &mut Engine, params: &Params) -> Output {
    let target = snapshot_id(params)?;
    let (mut bundle, _) = open_repaired(engine, params)?;
    let running = engine.is_running(&bundle.spec().id);
    delete(
        &mut bundle,
        engine.host.qemu_img.as_deref(),
        &engine.host.library,
        target,
        running,
    )
    .map_err(|error| match error {
        SnapshotError::Unknown(_) | SnapshotError::InUse => {
            CommandError::Disabled(capitalised(&error.to_string()))
        }
        other => CommandError::failed(other),
    })?;
    Ok(json!({"deleted": target}))
}

/// `text` with its first letter capitalised, as a sentence for the user.
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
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

/// What a revert keeps from the VM as it is: what is about the VM rather than its
/// hardware.
#[derive(PartialEq)]
struct Kept {
    description: String,
    tools_reminder_off: bool,
    options: spec::VmOptions,
}

impl Kept {
    fn of(spec: &spec::VmSpec) -> Self {
        Self {
            description: spec.description.clone(),
            tools_reminder_off: spec.tools_reminder_off,
            options: spec.options.clone(),
        }
    }

    fn put(self, spec: &mut spec::VmSpec) {
        spec.description = self.description;
        spec.tools_reminder_off = self.tools_reminder_off;
        spec.options = self.options;
    }
}
