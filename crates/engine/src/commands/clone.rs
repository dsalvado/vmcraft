//! `vm.clone` ([`crate::clone`]).

use serde_json::{Map, Value, json};

use super::vm::{ELSEWHERE, open_repaired, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, library};
use crate::Engine;
use crate::clone::{default_folder, default_name, full_clone, linked_clone};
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
    ParamSpec::optional(
        "snapshot",
        ParamKind::Text { max_len: 36 },
        "Clone the VM as it was at this snapshot (an id from snapshot.list) instead of as it is now; possible while the VM runs. Full clones only.",
    ),
    ParamSpec::with_default(
        "linked",
        ParamKind::Bool,
        "false",
        "Make a linked clone of a template: its disks are thin layers on the template's, so it is made at once and takes little space, but it needs the template to run.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![Command {
        id: "vm.clone",
        label: "Clone",
        description: "Makes a new VM from the shut-down VM's or template's current state, with its own name, network addresses and TPM: a full copy of its disks, or for a template, a linked clone built on them. Snapshots are not copied.",
        shortcut: None,
        params: PARAMS,
        enabled: when_stopped,
        implementation: Implementation::Ready(clone),
    }]
}

/// A clone of the VM's current state needs it shut down; a snapshot's images are
/// frozen, so a snapshot can be cloned while it runs.
fn when_stopped(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    if arguments.get("snapshot").is_some_and(|s| !s.is_null()) {
        return Ok(());
    }
    match vm_id(arguments) {
        Some(id) if engine.is_running(&id) => Err("Shut the VM down to clone it.".into()),
        Some(id) if engine.is_running_elsewhere(&id) => Err(ELSEWHERE.into()),
        _ => Ok(()),
    }
}

fn clone(engine: &mut Engine, params: &Params) -> Output {
    let (source, _) = open_repaired(engine, params)?;
    if let Some(why) = crate::encryption::blocker(source.spec()) {
        return Err(CommandError::Disabled(why.into()));
    }
    let name = match params.text("name") {
        Some(name) => name.to_owned(),
        None => default_name(&source.spec().name),
    };
    let folder = params
        .path("folder")
        .or_else(|| default_folder(&source))
        .ok_or_else(|| CommandError::Failed("the clone needs a folder".into()))?;
    let linked = params.flag("linked").unwrap_or(false);
    let snapshot = match params.text("snapshot") {
        None => None,
        Some(text) => Some(text.parse().map_err(|_| {
            CommandError::BadArguments(vec!["snapshot must be a snapshot id".into()])
        })?),
    };
    if linked && snapshot.is_some() {
        return Err(CommandError::Disabled(
            "Linked clones are made from a template's current state, not from a snapshot.".into(),
        ));
    }
    let qemu_img = engine.host.qemu_img.as_deref();
    let library_path = &engine.host.library;
    let cloned = if linked {
        linked_clone(&source, qemu_img, library_path, &folder, &name)
    } else {
        full_clone(&source, qemu_img, library_path, snapshot, &folder, &name)
    }
    .map_err(|error| match error {
        SnapshotError::Suspended => CommandError::Disabled(
            "The VM is suspended: resume and shut it down, or discard its saved state, to clone it."
                .into(),
        ),
        SnapshotError::Unknown(id) => CommandError::Disabled(format!("The VM has no snapshot {id}.")),
        SnapshotError::NotTemplate => CommandError::Disabled(
            "Linked clones are made from templates: make this VM a template first, or make a full clone."
                .into(),
        ),
        other => CommandError::failed(other),
    })?;
    let mut result = Map::new();
    // A clone of a generalized Windows gets answers for its first start.
    if snapshot.is_none() {
        let answered = crate::windows_install::generalize_stopped(&source)
            .map(|state| state.filter(|s| s.step == crate::windows_install::GeneralizeStep::Done))
            .and_then(|generalized| match generalized {
                Some(generalized) => crate::windows_install::begin_out_of_box(
                    &engine.host,
                    &cloned.bundle,
                    (source.spec(), &generalized),
                )
                .map(|state| Some(state.user)),
                None => Ok(None),
            });
        match answered {
            Ok(Some(user)) => {
                result.insert("first_start".into(), json!({"user": user}));
            }
            Ok(None) => {}
            Err(e) => {
                result.insert(
                    "warnings".into(),
                    json!([format!("The clone's first start isn't answered: Windows will ask its own questions ({e}).")]),
                );
            }
        }
    }
    // The clone's disk has the source's console password, if it has one.
    if let Err(e) = crate::cloud_init::copy_console_password(
        &engine.host,
        &source.spec().id,
        (&cloned.bundle.spec().id, &cloned.bundle.spec().name),
    ) {
        result.insert(
            "warnings".into(),
            json!([format!(
                "The console password couldn't be kept for the clone: {e}"
            )]),
        );
    }
    result.insert("linked".into(), json!(linked));
    result.insert("bundle".into(), json!(cloned.bundle.root()));
    result.insert("id".into(), json!(cloned.bundle.spec().id));
    result.insert("name".into(), json!(cloned.bundle.spec().name));
    Ok(library::add_made(engine, &cloned.bundle, result))
}
