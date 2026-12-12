//! Commands on shared folders ([`crate::shares`], [`crate::virtiofs`]).

use std::path::Path;

use serde_json::{Map, Value, json};
use spec::{SharedFolder, VmSpec};

use super::vm::{open, open_repaired, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");
const NAME_DOC: &str = "The name the guest mounts it by: 1 to 32 letters, digits, '-' or '_', starting with a letter or digit.";

const ADD_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "host-path",
        ParamKind::Path,
        "The folder on this computer to share, absolute.",
    ),
    ParamSpec::optional(
        "name",
        ParamKind::Text { max_len: 32 },
        "The name the guest mounts it by: 1 to 32 letters, digits, '-' or '_', starting with a letter or digit. By default the folder's own name, made to fit.",
    ),
    ParamSpec::optional(
        "read-only",
        ParamKind::Bool,
        "The guest may read the folder but not change it (needs virtiofsd 1.11 or newer on this host). Default: false.",
    ),
];

const REMOVE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required("name", ParamKind::Text { max_len: 32 }, NAME_DOC),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.share-add",
            label: "Add Shared Folder",
            description: "Shares a folder of this computer with the shut-down VM, by a name the guest mounts it by. Linux guests with the guest tools mount it at /mnt/shared/<name> at each start; Windows guests get it on a drive letter through WinFsp, which you install in the guest (vm.mount-shares). A VM with shared folders can't be suspended or have snapshots with memory, since their state is kept outside the VM.",
            shortcut: None,
            params: ADD_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(add),
        },
        Command {
            id: "vm.share-remove",
            label: "Remove Shared Folder",
            description: "Stops sharing a folder with the shut-down VM. The folder and its files stay as they are.",
            shortcut: None,
            params: REMOVE_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(remove),
        },
        Command {
            id: "vm.shares",
            label: "Shared Folders",
            description: "Lists the folders shared with the VM: each one's name, host folder (and whether it is there), read-only or not, and where a Linux guest mounts it; whether this host has virtiofsd; and that Suspend and snapshots with memory are off while there are any.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(list),
        },
        Command {
            id: "vm.mount-shares",
            label: "Mount Shared Folders",
            description: "Mounts the VM's shared folders in the running guest now, through its guest agent: in Linux guests at /mnt/shared/<name> (as the guest tools do at each start), in Windows guests each on the highest free drive letter through WinFsp, which must be installed in the guest (vmcraft doesn't download it). Folders already mounted are left alone. Waits up to 30 seconds.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_running_with_shares,
            implementation: Implementation::Ready(mount),
        },
    ]
}

fn report(engine: &Engine, spec: &VmSpec) -> Value {
    let linux = spec.guest.family == spec::GuestFamily::Linux;
    let folders: Vec<Value> = spec
        .shared_folders
        .iter()
        .map(|f| {
            let mut entry = json!({
                "name": f.name,
                "host_path": f.host_path,
                "read_only": f.read_only,
                "present": crate::virtiofs::host_folder(f).is_ok(),
            });
            if let (true, Some(object)) = (linux, entry.as_object_mut()) {
                object.insert(
                    "guest_path".into(),
                    json!(format!("{}/{}", crate::shares::MOUNT_ROOT, f.name)),
                );
            }
            entry
        })
        .collect();
    let mut result = json!({
        "folders": folders,
        "virtiofsd": engine.host.virtiofsd.is_some(),
    });
    if let (Some(why), Some(object)) = (
        crate::snapshot::memory_blocker(spec, engine.host.qemu_version.or(Some((8, 2))))
            .filter(|_| !spec.shared_folders.is_empty()),
        result.as_object_mut(),
    ) {
        object.insert("suspend_blocked".into(), json!(why));
    }
    result
}

fn add(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let host_path = params
        .path("host-path")
        .ok_or_else(|| CommandError::Failed("host-path is required".into()))?;
    let host_text = host_path
        .to_str()
        .ok_or_else(|| CommandError::Disabled("The folder's path isn't valid UTF-8.".into()))?
        .to_owned();
    if !host_path.is_dir() {
        return Err(CommandError::Disabled(format!(
            "{host_text} is not a folder on this computer."
        )));
    }
    let mut spec = bundle.spec().clone();
    let name = match params.text("name") {
        Some(name) => name.to_owned(),
        None => crate::shares::default_name(&host_path, &spec.shared_folders),
    };
    if !spec::is_share_name(&name) {
        return Err(CommandError::Disabled(format!(
            "{name:?} can't be a shared folder's name. {NAME_DOC}"
        )));
    }
    if spec
        .shared_folders
        .iter()
        .any(|f| f.name.eq_ignore_ascii_case(&name))
    {
        return Err(CommandError::Disabled(format!(
            "The VM already shares a folder named {name:?}."
        )));
    }
    if spec.shared_folders.len() >= spec::MAX_SHARED_FOLDERS {
        return Err(CommandError::Disabled(format!(
            "A VM shares at most {} folders.",
            spec::MAX_SHARED_FOLDERS
        )));
    }
    spec.shared_folders.push(SharedFolder {
        name,
        host_path: host_text,
        read_only: params.flag("read-only").unwrap_or(false),
    });
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    Ok(report(engine, &spec))
}

fn remove(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let name = params.text("name").unwrap_or_default();
    let mut spec = bundle.spec().clone();
    let before = spec.shared_folders.len();
    spec.shared_folders
        .retain(|f| !f.name.eq_ignore_ascii_case(name));
    if spec.shared_folders.len() == before {
        return Err(CommandError::Disabled(format!(
            "The VM shares no folder named {name:?}."
        )));
    }
    bundle
        .save_spec(spec.clone())
        .map_err(CommandError::failed)?;
    Ok(report(engine, &spec))
}

fn list(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    Ok(report(engine, bundle.spec()))
}

/// Running here, with shared folders.
fn when_running_with_shares(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    let Some(path) = arguments.get("bundle").and_then(Value::as_str) else {
        return Ok(());
    };
    let Some(id) = vm_id(arguments) else {
        return Ok(());
    };
    if engine.is_running_elsewhere(&id) {
        return Err(super::vm::ELSEWHERE.into());
    }
    if !engine.is_running(&id) {
        return Err("The VM is not running.".into());
    }
    let shares = bundle::Bundle::open(Path::new(path))
        .map(|b| !b.spec().shared_folders.is_empty())
        .unwrap_or(true);
    if shares {
        Ok(())
    } else {
        Err("The VM has no shared folders.".into())
    }
}

/// How long to wait for the guest agent to answer before mounting.
const AGENT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

fn mount(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let spec = bundle.spec();
    let vm = engine
        .running_mut(&spec.id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
    let mut agent = vm.guest_agent(AGENT_WAIT).map_err(|e| {
        CommandError::Disabled(format!(
            "The guest agent isn't answering ({e}); install the guest tools, or wait for the guest to start."
        ))
    })?;
    match crate::shares::mount(&mut agent, spec) {
        Ok(output) => Ok(json!({"mounted": true, "output": output})),
        Err((why, output)) if output.is_empty() => Err(CommandError::Failed(why)),
        Err((why, output)) => Err(CommandError::Failed(format!("{why}\n{output}"))),
    }
}
