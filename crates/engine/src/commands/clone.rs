//! `vm.clone` ([`crate::clone`]).

use serde_json::{Map, Value, json};

use super::vm::{ELSEWHERE, open_repaired, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, library};
use crate::Engine;
use crate::clone::{default_folder, default_name, full_clone};
use crate::snapshot::SnapshotError;

const PARAMS: &[ParamSpec] = &[
    ParamSpec::required(
        "bundle",
        ParamKind::Path,
        "The bundle folder of the VM or template to clone.",
    ),
    ParamSpec::optional(
        "name",
        ParamKind::Text { max_len: 100 },
        "The clone's name. Default: Clone of <the source's name>.",
    ),
    ParamSpec::optional(
        "folder",
        ParamKind::Path,
        "The folder to put the clone's bundle in. Default: the source's folder.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![Command {
        id: "vm.clone",
        label: "Clone",
        description: "Makes a new VM from the shut-down VM's or template's current state: a full copy of its disks, with its own name, network addresses and TPM. Snapshots are not copied.",
        shortcut: None,
        params: PARAMS,
        enabled: when_stopped,
        implementation: Implementation::Ready(clone),
    }]
}

fn when_stopped(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match vm_id(arguments) {
        Some(id) if engine.is_running(&id) => Err("Shut the VM down to clone it.".into()),
        Some(id) if engine.is_running_elsewhere(&id) => Err(ELSEWHERE.into()),
        _ => Ok(()),
    }
}

fn clone(engine: &mut Engine, params: &Params) -> Output {
    let (source, _) = open_repaired(engine, params)?;
    let name = match params.text("name") {
        Some(name) => name.to_owned(),
        None => default_name(&source.spec().name),
    };
    let folder = params
        .path("folder")
        .or_else(|| default_folder(&source))
        .ok_or_else(|| CommandError::Failed("the clone needs a folder".into()))?;
    let cloned = full_clone(&source, engine.host.qemu_img.as_deref(), &folder, &name).map_err(
        |error| match error {
            SnapshotError::Suspended => CommandError::Disabled(
                "The VM is suspended: resume and shut it down, or discard its saved state, to clone it."
                    .into(),
            ),
            other => CommandError::failed(other),
        },
    )?;
    let mut result = Map::new();
    result.insert("bundle".into(), json!(cloned.bundle.root()));
    result.insert("id".into(), json!(cloned.bundle.spec().id));
    result.insert("name".into(), json!(cloned.bundle.spec().name));
    Ok(library::add_made(engine, &cloned.bundle, result))
}
