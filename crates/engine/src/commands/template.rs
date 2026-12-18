//! Commands on templates ([`crate::template`]).

use std::path::Path;

use bundle::Bundle;
use serde_json::{Map, Value, json};

use super::vm::{ELSEWHERE, open_repaired, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::library::Library;
use crate::snapshot::SnapshotError;
use crate::template::{convert_to_vm, make_template};

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const MAKE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::with_default(
        "flatten",
        ParamKind::Bool,
        "false",
        "Copy each disk, snapshots included, into one image, and delete the VM's snapshots. Clones then read one image per disk instead of a chain.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.make-template",
            label: "Make Template",
            description: "Turns the shut-down VM into a template: a master copy that is never started or changed, for making clones from.",
            shortcut: None,
            params: MAKE_PARAMS,
            enabled: when_vm_stopped,
            implementation: Implementation::Ready(make),
        },
        Command {
            id: "template.to-vm",
            label: "Convert to VM",
            description: "Turns the template back into an ordinary VM that can be started and changed.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_template,
            implementation: Implementation::Ready(to_vm),
        },
        Command {
            id: "template.list",
            label: "Templates",
            description: "Lists the templates in the library.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(list),
        },
    ]
}

/// Whether the `bundle` argument names a template; `None` when it names no bundle.
fn is_template(arguments: &Map<String, Value>) -> Option<bool> {
    let path = arguments.get("bundle")?.as_str()?;
    Bundle::open(Path::new(path))
        .ok()
        .map(|b| b.spec().template)
}

/// An ordinary VM that no process runs.
fn when_vm_stopped(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    if is_template(arguments) == Some(true) {
        return Err("The VM is already a template.".into());
    }
    stopped(engine, arguments)
}

fn when_template(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    if is_template(arguments) == Some(false) {
        return Err("The VM is not a template.".into());
    }
    stopped(engine, arguments)
}

fn stopped(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match vm_id(arguments) {
        Some(id) if engine.is_running(&id) => Err("Shut the VM down first.".into()),
        Some(id) if engine.is_running_elsewhere(&id) => Err(ELSEWHERE.into()),
        _ => Ok(()),
    }
}

/// A refusal the user can act on is shown as such; anything else is a failure.
fn refusal(error: SnapshotError) -> CommandError {
    match error {
        SnapshotError::AlreadyTemplate
        | SnapshotError::NotTemplate
        | SnapshotError::Suspended
        | SnapshotError::Template
        | SnapshotError::LinkedTemplate
        | SnapshotError::HasClones(_) => CommandError::Disabled(sentence(&error.to_string())),
        other => CommandError::failed(other),
    }
}

/// `text` as a sentence: first letter capitalised, full stop at the end.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn make(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    if let Some(why) = crate::encryption::blocker(bundle.spec()) {
        return Err(CommandError::Disabled(why.into()));
    }
    let flatten = params.flag("flatten").unwrap_or(false);
    let made = make_template(
        &mut bundle,
        engine.host.qemu_img.as_deref(),
        &engine.host.library,
        flatten,
    )
    .map_err(refusal)?;
    let mut result = json!({
        "template": true,
        "images": made.images.iter().map(|i| i.as_str()).collect::<Vec<_>>(),
        "snapshots_removed": made.snapshots_removed,
    });
    let windows = bundle.spec().guest.family == spec::GuestFamily::Windows;
    let generalized = crate::windows_install::generalize_stopped(&bundle)
        .ok()
        .flatten()
        .is_some_and(|s| s.step == crate::windows_install::GeneralizeStep::Done);
    if let (true, Some(fields)) = (windows, result.as_object_mut()) {
        fields.insert("generalized".into(), json!(generalized));
        if !generalized {
            fields.insert(
                "note".into(),
                json!("Windows isn't generalized, so its clones share its computer name and identity, and start with no questions answered. To change that, convert it back (template.to-vm), start it, generalize it (vm.generalize) and make it a template again."),
            );
        }
    }
    Ok(result)
}

fn to_vm(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let missing = convert_to_vm(&mut bundle, &engine.host.library).map_err(refusal)?;
    Ok(json!({"template": false, "clones_not_found": missing}))
}

fn list(engine: &mut Engine, _params: &Params) -> Output {
    let library = Library::load(&engine.host.library).map_err(CommandError::failed)?;
    let templates: Vec<Value> = library
        .entries()
        .iter()
        .filter_map(|entry| {
            let bundle = Bundle::open(&entry.bundle)
                .ok()
                .filter(|b| b.spec().id == entry.id && b.spec().template)?;
            Some(json!({
                "bundle": entry.bundle,
                "id": entry.id,
                "name": bundle.spec().name,
                "disks": bundle.spec().disks.len(),
            }))
        })
        .collect();
    Ok(json!({"templates": templates}))
}
