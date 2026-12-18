//! Commands that organise the library (UI.2): rename a VM, show its folder, mark it as a
//! favorite, and delete it from the disk.

use serde_json::{Map, Value, json};

use super::library::canonical;
use super::vm::{ELSEWHERE, open, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::library::Library;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const RENAME_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "name",
        ParamKind::Text {
            max_len: spec::MAX_NAME_CHARS,
        },
        "The VM's new name: 1 to 100 characters, not starting or ending with spaces.",
    ),
];

const FAVORITE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "on",
        ParamKind::Bool,
        "Whether the VM is a favorite. By default it changes: a favorite stops being one, and the others become one.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.rename",
            label: "Rename",
            description: "Gives the VM a new name, in its spec and the library; its folder keeps its name. Can be done while the VM runs.",
            shortcut: None,
            params: RENAME_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(rename),
        },
        Command {
            id: "vm.open-folder",
            label: "Open VM Folder",
            description: "Gives the VM's bundle folder, which the window shows in the file manager.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(folder),
        },
        Command {
            id: "library.favorite",
            label: "Mark as Favorite",
            description: "Marks the VM as a favorite, kept at the top of the library, or takes the mark away.",
            shortcut: None,
            params: FAVORITE_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(favorite),
        },
        Command {
            id: "vm.delete",
            label: "Delete from Disk",
            description: "Deletes the shut-down VM's bundle folder (its disks, snapshots, firmware state and logs), takes it off the library and forgets its passwords in the keyring. It can't be undone. Refused while the VM runs, while a job works on it, and for a template that linked clones are built on.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_deletable,
            implementation: Implementation::Ready(delete),
        },
    ]
}

/// The new name, as the spec takes it: the spec's own check says what is wrong.
fn rename(engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let name = params.text("name").unwrap_or_default().to_owned();
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    spec.name.clone_from(&name);
    if let Some(problem) = spec.problems().into_iter().find(|p| p.field == "name") {
        return Err(CommandError::BadArguments(vec![format!(
            "name {}",
            problem.message
        )]));
    }
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    // The library keeps the name too, for a bundle that can't be opened later.
    let path = &engine.host.library;
    let mut library = Library::load(path).map_err(CommandError::failed)?;
    let root = canonical(bundle.root());
    if let Some(entry) = library.get_mut(&root) {
        entry.name.clone_from(&name);
        library.save(path).map_err(CommandError::failed)?;
    }
    Ok(json!({"name": name}))
}

fn folder(_engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    Ok(json!({"folder": bundle.root(), "exists": true}))
}

fn favorite(engine: &mut Engine, params: &Params) -> Output {
    let bundle = params
        .path("bundle")
        .ok_or_else(|| CommandError::Failed("bundle is required".into()))?;
    let path = &engine.host.library;
    let mut library = Library::load(path).map_err(CommandError::failed)?;
    let root = canonical(&bundle);
    let Some(entry) = library.get_mut(&root) else {
        return Err(CommandError::Disabled(
            "That VM is not in the library.".into(),
        ));
    };
    entry.favorite = params.flag("on").unwrap_or(!entry.favorite);
    let on = entry.favorite;
    library.save(path).map_err(CommandError::failed)?;
    Ok(json!({"favorite": on}))
}

/// Shut down here and in every other vmcraft process.
fn when_deletable(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match vm_id(arguments) {
        Some(id) if engine.is_running(&id) => Err("Shut the VM down first.".into()),
        Some(id) if engine.is_running_elsewhere(&id) => Err(ELSEWHERE.into()),
        _ => Ok(()),
    }
}

fn delete(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let id = bundle.spec().id;
    if engine.is_running(&id) {
        return Err(CommandError::Disabled("Shut the VM down first.".into()));
    }
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    if bundle.spec().template {
        let (clones, _) = crate::linked::live_clones(&bundle, &engine.host.library)
            .map_err(CommandError::failed)?;
        if !clones.is_empty() {
            return Err(CommandError::Disabled(format!(
                "{} linked clone(s) are built on this template's disks; delete them first.",
                clones.len()
            )));
        }
    }
    let root = canonical(bundle.root());
    // Only a real folder is removed, never what a link points to.
    let real_folder = std::fs::symlink_metadata(bundle.root())
        .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink());
    if !real_folder {
        return Err(CommandError::Failed(
            "The VM's folder is a link; delete it yourself.".into(),
        ));
    }
    let lock = bundle.lock().map_err(CommandError::failed)?;
    std::fs::remove_dir_all(bundle.root()).map_err(|e| {
        CommandError::Failed(format!(
            "{} was only partly deleted: {e}",
            bundle.root().display()
        ))
    })?;
    drop(lock);
    let path = &engine.host.library;
    let mut library = Library::load(path).map_err(CommandError::failed)?;
    let removed = library.remove(&root) | library.remove(bundle.root());
    if removed {
        library.save(path).map_err(CommandError::failed)?;
    }
    // A copy of the VM elsewhere in the library (same id) still needs its passwords.
    let copies = library.entries().iter().any(|entry| entry.id == id);
    let mut result = Map::new();
    result.insert("deleted".into(), json!(bundle.root()));
    if !copies && let Err(why) = forget_secrets(engine, &id) {
        result.insert(
            "warning".into(),
            json!(format!(
                "The VM is deleted, but its passwords couldn't be taken out of the keyring: {why}"
            )),
        );
    }
    Ok(Value::Object(result))
}

/// Removes VM `id`'s passwords and product key from the keyring.
fn forget_secrets(engine: &Engine, id: &uuid::Uuid) -> Result<(), String> {
    let store = engine.host.secrets.store().map_err(|e| e.to_string())?;
    let [password, key] = crate::windows_install::secret_names(id);
    for name in [
        crate::cloud_init::password_name(id),
        password,
        key,
        crate::autologin::secret_name(id),
        crate::encryption::secret_name(id),
    ] {
        store.remove(&name).map_err(|e| e.to_string())?;
    }
    Ok(())
}
