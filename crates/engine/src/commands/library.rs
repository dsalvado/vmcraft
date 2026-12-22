//! Commands on the library: the VMs the user has opened or made ([`crate::library`]).
//!
//! `vm.open` (in [`super::vm`]) adds a bundle; `vm.create` and `vm.import` add the VM they
//! make. These list the library and take a VM off it; its files are never touched.

use std::path::{Path, PathBuf};

use bundle::Bundle;
use serde_json::{Map, Value, json};

use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::library::{Entry, Library};

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "library.list",
            label: "Library",
            description: "Lists the VMs in the library, and whether each bundle is still there and running.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(list),
        },
        Command {
            id: "library.remove",
            label: "Remove from Library",
            description: "Takes the VM off the library. Its files stay where they are; Open VM Bundle adds it back.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(remove),
        },
    ]
}

/// `path` with `.` and `..` resolved and symlinks followed when it exists, so one bundle
/// has one entry however it was named; as given otherwise.
pub(super) fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.components().collect())
}

/// Adds `bundle` to the library. True when it was new.
pub(super) fn add(engine: &Engine, bundle: &Bundle) -> Result<bool, CommandError> {
    let path = &engine.host.library;
    let mut library = Library::load(path).map_err(CommandError::failed)?;
    let entry = Entry {
        bundle: canonical(bundle.root()),
        id: bundle.spec().id,
        name: bundle.spec().name.clone(),
        favorite: false,
    };
    let added = library.add(entry).map_err(CommandError::failed)?;
    library.save(path).map_err(CommandError::failed)?;
    Ok(added)
}

/// Adds a VM a command just made, reporting a library problem in the result instead of
/// failing: the VM exists either way.
pub(super) fn add_made(engine: &Engine, bundle: &Bundle, mut result: Map<String, Value>) -> Value {
    match add(engine, bundle) {
        Ok(_) => {
            result.insert("in_library".into(), Value::Bool(true));
        }
        Err(error) => {
            result.insert("in_library".into(), Value::Bool(false));
            result.insert("library_error".into(), Value::String(error.to_string()));
        }
    }
    Value::Object(result)
}

fn list(engine: &mut Engine, _params: &Params) -> Output {
    let library = Library::load(&engine.host.library).map_err(CommandError::failed)?;
    let vms: Vec<Value> = library
        .entries()
        .iter()
        .map(|entry| {
            // The bundle's own spec is newer than the name kept in the library.
            let opened = Bundle::open(&entry.bundle)
                .ok()
                .filter(|bundle| bundle.spec().id == entry.id);
            let name = opened
                .as_ref()
                .map_or(entry.name.as_str(), |bundle| bundle.spec().name.as_str());
            let here = engine.is_running(&entry.id);
            let running = here || engine.is_running_elsewhere(&entry.id);
            json!({
                "bundle": entry.bundle,
                "id": entry.id,
                "name": name,
                "present": opened.is_some(),
                "template": opened.as_ref().is_some_and(|bundle| bundle.spec().template),
                "running": running,
                "running_here": here,
                "favorite": entry.favorite,
            })
        })
        .collect();
    Ok(json!({"vms": vms}))
}

fn remove(engine: &mut Engine, params: &Params) -> Output {
    let bundle = params
        .path("bundle")
        .ok_or_else(|| CommandError::Failed("bundle is required".into()))?;
    let path = &engine.host.library;
    let mut library = Library::load(path).map_err(CommandError::failed)?;
    // The folder may be gone, or named another way than when it was added.
    let removed = library.remove(&canonical(&bundle))
        | library.remove(&bundle.components().collect::<PathBuf>());
    if !removed {
        return Err(CommandError::Disabled(
            "That VM is not in the library.".into(),
        ));
    }
    library.save(path).map_err(CommandError::failed)?;
    Ok(json!({"removed": true}))
}
