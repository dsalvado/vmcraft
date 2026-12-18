//! Moving a VM to another host (M7.3): `vm.move` writes it as a package and marks it
//! moved away here ([`crate::move_out`]); `vm.move-back` takes the move back.

use std::path::Path;

use bundle::Bundle;
use serde_json::{Map, Value, json};

use super::vm::{ELSEWHERE, open_repaired, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params};
use crate::Engine;
use crate::jobs::Outcome;
use crate::move_out::{Linked, plan};

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const MOVE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "folder",
        ParamKind::Path,
        "The folder the package goes to (a USB drive, a network share, a synced folder), absolute. The package is named after the VM.",
    ),
    ParamSpec::with_default(
        "linked",
        ParamKind::Choice(&["flatten", "template"]),
        "flatten",
        "For a linked clone: flatten copies what it uses of its template into its own disks, so it stands alone; template brings the template along, imported first on the other host.",
    ),
    ParamSpec::with_default(
        "discard-state",
        ParamKind::Bool,
        "false",
        "For a suspended VM: throw away its saved state (another host's QEMU can't load it), as after a power cut. Without it, a suspended VM isn't moved.",
    ),
];

/// Commands that still run on a VM that moved away: they read it, take the move back,
/// or take it off the library.
pub const ON_MOVED: &[&str] = &[
    "vm.move-back",
    "library.remove",
    "vm.open",
    "vm.delete",
    "vm.open-folder",
    "library.favorite",
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.move",
            label: "Move to Another Host",
            description: "Writes the shut-down VM, snapshots included, as one checksummed package (<name>.vmcraftpkg) in a folder you choose, for importing on another host. A linked clone is flattened or brings its template. Runs as a job (job.list follows it). The VM stays here, marked moved away: it can't start or change, so two copies never run with one MAC address, until you take the move back (vm.move-back) or remove it from the library and delete its folder.",
            shortcut: None,
            params: MOVE_PARAMS,
            enabled: when_shut_down,
            implementation: Implementation::Ready(move_vm),
        },
        Command {
            id: "vm.move-back",
            label: "Take Move Back",
            description: "Makes a VM that moved away this host's again, so it starts and changes here. Only if the other host doesn't run it: both copies have the same MAC addresses. The package is kept.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_moved,
            implementation: Implementation::Ready(move_back),
        },
    ]
}

/// Refuses a command on a VM that moved away, unless it only reads it or is one of
/// [`ON_MOVED`].
pub fn moved_away(id: &str, arguments: &Map<String, Value>) -> Result<(), String> {
    if id.starts_with("job.") || super::READS_ONLY.contains(&id) || ON_MOVED.contains(&id) {
        return Ok(());
    }
    let Some(bundle) = arguments.get("bundle").and_then(Value::as_str) else {
        return Ok(());
    };
    if bundle::is_moved_away(Path::new(bundle)) {
        return Err(MOVED.into());
    }
    Ok(())
}

/// Why a VM that moved away can't be used.
pub const MOVED: &str = "The VM has moved to another host. Take the move back to use it here, or remove it from the library.";

fn when_shut_down(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match vm_id(arguments) {
        Some(id) if engine.is_running(&id) => Err("Shut the VM down first.".into()),
        Some(id) if engine.is_running_elsewhere(&id) => Err(ELSEWHERE.into()),
        _ => Ok(()),
    }
}

fn when_moved(_: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match arguments.get("bundle").and_then(Value::as_str) {
        Some(bundle) if !bundle::is_moved_away(Path::new(bundle)) => {
            Err("The VM hasn't moved away.".into())
        }
        _ => Ok(()),
    }
}

fn move_vm(engine: &mut Engine, params: &Params) -> Output {
    let (bundle, _) = open_repaired(engine, params)?;
    if let Some(why) = crate::encryption::blocker(bundle.spec()) {
        return Err(CommandError::Disabled(why.into()));
    }
    let folder = params
        .path("folder")
        .ok_or_else(|| CommandError::Failed("folder is required".into()))?;
    let linked = match params.text("linked") {
        Some("template") => Linked::BringTemplate,
        _ => Linked::Flatten,
    };
    let discard = params.flag("discard-state").unwrap_or(false);
    let plan = plan(
        &bundle,
        &folder,
        linked,
        discard,
        &engine.host.library,
        &engine.host.networks,
        engine.host.qemu_img.as_deref(),
    )
    .map_err(CommandError::Disabled)?;
    let package = plan.destination.clone();
    let label = format!("Moving {}", plan.name());
    let job = engine
        .jobs()
        .start(
            "vm.move",
            label,
            Some(bundle.root()),
            Box::new(move |ticket| {
                let written = plan.run(ticket)?;
                Ok(Outcome::Finish(written.finish()))
            }),
        )
        .map_err(CommandError::Disabled)?;
    Ok(json!({"job": job.id(), "package": package}))
}

fn move_back(_: &mut Engine, params: &Params) -> Output {
    let path = params
        .path("bundle")
        .ok_or_else(|| CommandError::Failed("bundle is required".into()))?;
    let bundle = Bundle::open(&path).map_err(CommandError::failed)?;
    let Some(moved) = bundle.moved_away().map_err(CommandError::failed)? else {
        return Err(CommandError::Disabled("The VM hasn't moved away.".into()));
    };
    bundle.clear_moved_away().map_err(CommandError::failed)?;
    log::info!("VM {}: the move was taken back", bundle.spec().name);
    Ok(json!({"moved_back": true, "package": moved.package}))
}
