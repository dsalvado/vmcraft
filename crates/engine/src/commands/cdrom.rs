//! CD/DVD drives (HW.1): putting an image in a drive or ejecting it, while the VM is
//! shut down or running, and adding or removing drives while it is shut down.
//!
//! A change is kept in the VM's spec, so it lasts to the next start; on a running VM it
//! also goes to QEMU at once (QMP `blockdev-change-medium` and `eject`, forced past a
//! guest's tray lock), and the guest sees the disc change. A suspended VM keeps its
//! drives as they were saved.

use std::path::Path;

use bundle::Bundle;
use serde_json::{Map, Value, json};
use spec::{Cdrom, VmSpec};

use super::vm::{ELSEWHERE, not_template, open_repaired, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params};
use crate::Engine;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");
const DRIVE: ParamSpec = ParamSpec::optional(
    "drive",
    ParamKind::Text { max_len: 64 },
    "The drive's id, such as cd0. Default: the VM's first CD/DVD drive.",
);
const IMAGE_DOC: &str =
    "The disc image (an ISO file) on this computer, absolute. Leave it out to eject the disc.";

const CHANGE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    DRIVE,
    ParamSpec::optional("image", ParamKind::Path, IMAGE_DOC),
    ParamSpec::optional(
        "host-drive",
        ParamKind::Path,
        "One of this computer's own CD/DVD drives, as host.cdrom-drives lists them (such as /dev/sr0), in place of an image: the guest sees whatever disc is in it.",
    ),
];

const ADD_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "image",
        ParamKind::Path,
        "A disc image (an ISO file) on this computer to put in the new drive, absolute. Default: none.",
    ),
];

const REMOVE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "drive",
        ParamKind::Text { max_len: 64 },
        "The drive's id, such as cd1.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.cdrom",
            label: "Change CD/DVD",
            description: "Puts a disc image in one of the VM's CD/DVD drives, or ejects its disc when no image is given. A running VM's guest sees the disc change at once, even when it locked the drive; the choice is kept for the next start.",
            shortcut: None,
            params: CHANGE_PARAMS,
            enabled: when_not_suspended,
            implementation: Implementation::Ready(change),
        },
        Command {
            id: "host.cdrom-drives",
            label: "CD/DVD Drives of This Computer",
            description: "Lists this computer's own CD/DVD drives, which a VM's drive can use in place of an image.",
            shortcut: None,
            params: &[],
            enabled: super::always,
            implementation: Implementation::Ready(host_drives_command),
        },
        Command {
            id: "vm.cdrom-status",
            label: "CD/DVD Drives",
            description: "Lists the VM's CD/DVD drives and the disc image in each; for a running VM also what the drive holds now.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: super::always,
            implementation: Implementation::Ready(status),
        },
        Command {
            id: "vm.cdrom-add",
            label: "Add CD/DVD Drive",
            description: "Adds a CD/DVD drive to the shut-down VM, optionally with a disc image in it.",
            shortcut: None,
            params: ADD_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(add),
        },
        Command {
            id: "vm.cdrom-remove",
            label: "Remove CD/DVD Drive",
            description: "Removes a CD/DVD drive from the shut-down VM. The disc image it held stays on this computer.",
            shortcut: None,
            params: REMOVE_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(remove),
        },
    ]
}

/// A disc can change while the VM is shut down or running, not while it is suspended
/// (its saved state holds the drives as they were) or runs in another process.
fn when_not_suspended(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    not_template(arguments)?;
    if let Some(id) = vm_id(arguments)
        && engine.is_running_elsewhere(&id)
    {
        return Err(ELSEWHERE.into());
    }
    let suspended = arguments
        .get("bundle")
        .and_then(Value::as_str)
        .and_then(|path| Bundle::open(Path::new(path)).ok())
        .is_some_and(|b| matches!(b.suspended(), Ok(Some(_))));
    if suspended {
        return Err("The VM is suspended: resume it first, or discard its saved state.".into());
    }
    Ok(())
}

/// This computer's CD/DVD drives, from `sys_block` (`/sys/block`): each `sr<n>` with
/// its device path and the drive's vendor and model, sorted by name.
pub fn host_drives(sys_block: &Path) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(sys_block) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            name.strip_prefix("sr")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .collect();
    names.sort_by_key(|name| (name.len(), name.clone()));
    names
        .into_iter()
        .map(|name| {
            let read = |file: &str| {
                std::fs::read_to_string(sys_block.join(&name).join("device").join(file))
                    .ok()
                    .map(|text| {
                        text.trim()
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(64)
                            .collect::<String>()
                    })
                    .filter(|text| !text.is_empty())
            };
            let model = [read("vendor"), read("model")]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            json!({"path": format!("/dev/{name}"), "name": name, "model": model})
        })
        .collect()
}

fn host_drives_command(_engine: &mut Engine, _params: &Params) -> Output {
    Ok(json!({"drives": host_drives(Path::new("/sys/block"))}))
}

/// The image named by `image`, or the host drive named by `host-drive` (one
/// [`host_drives`] lists), checked: an absolute path, UTF-8, to a file this user can
/// read.
fn image(params: &Params) -> Result<Option<String>, CommandError> {
    if let Some(drive) = params.path("host-drive") {
        if params.given("image") {
            return Err(CommandError::BadArguments(vec![
                "Give an image or a host drive, not both.".into(),
            ]));
        }
        let text = drive.to_str().unwrap_or_default().to_owned();
        let listed = host_drives(Path::new("/sys/block"))
            .iter()
            .any(|d| d["path"] == text.as_str());
        if !listed {
            return Err(CommandError::Disabled(format!(
                "{} is not one of this computer's CD/DVD drives.",
                drive.display()
            )));
        }
        return Ok(Some(text));
    }
    let Some(path) = params.path("image") else {
        return Ok(None);
    };
    let text = path
        .to_str()
        .ok_or_else(|| CommandError::Disabled("The image's path isn't valid UTF-8.".into()))?
        .to_owned();
    let is_file = std::fs::metadata(&path).is_ok_and(|m| m.is_file());
    if !is_file {
        return Err(CommandError::Disabled(format!(
            "{text} is not a file on this computer."
        )));
    }
    if let Err(e) = std::fs::File::open(&path) {
        return Err(CommandError::Disabled(format!(
            "{text} can't be read: {e}."
        )));
    }
    Ok(Some(text))
}

/// The drives and what each holds; for a running VM also what QEMU has in each
/// (`inserted`), which a drive added since it started lacks.
fn report(engine: &mut Engine, spec: &VmSpec) -> Value {
    let id = spec.id;
    let running = engine.is_running(&id);
    let drives: Vec<Value> = spec
        .cdroms
        .iter()
        .map(|cdrom| {
            let mut drive = json!({
                "id": cdrom.id,
                "image": cdrom.image,
                "host_drive": cdrom.is_host_drive(),
                "connect_at_power_on": cdrom.connect_at_power_on,
                "boot_order": cdrom.boot_order,
            });
            if let (Some(vm), Some(object)) = (engine.running_mut(&id), drive.as_object_mut()) {
                let inserted = match vm.media(&cdrom.id) {
                    Ok(media) => json!(media),
                    Err(e) => json!({"unknown": e.to_string()}),
                };
                object.insert("inserted".into(), inserted);
            }
            drive
        })
        .collect();
    json!({"running": running, "drives": drives})
}

fn status(engine: &mut Engine, params: &Params) -> Output {
    let bundle = super::vm::open(params)?;
    engine.reap_exited();
    Ok(report(engine, bundle.spec()))
}

fn change(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let image = image(params)?;
    let mut spec = bundle.spec().clone();
    let drive = match params.text("drive") {
        Some(drive) => drive.to_owned(),
        None => spec
            .cdroms
            .first()
            .map(|cdrom| cdrom.id.clone())
            .ok_or_else(|| {
                CommandError::Disabled(
                    "The VM has no CD/DVD drive: add one while it is shut down.".into(),
                )
            })?,
    };
    let cdrom = spec
        .cdroms
        .iter_mut()
        .find(|cdrom| cdrom.id == drive)
        .ok_or_else(|| CommandError::Disabled(format!("The VM has no CD/DVD drive {drive:?}.")))?;
    cdrom.image.clone_from(&image);
    let id = spec.id;
    engine.reap_exited();
    if let Some(vm) = engine.running_mut(&id) {
        match &image {
            Some(image) => vm.change_medium(&drive, Path::new(image)),
            None => vm.eject_drive(&drive),
        }
        .map_err(CommandError::failed)?;
    }
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    let said = match &image {
        Some(image) if spec::is_host_drive(image) => {
            format!("CD/DVD {drive}: this computer's drive {image} connected")
        }
        Some(image) => format!("CD/DVD {drive}: {image} put in"),
        None => format!("CD/DVD {drive}: disc ejected"),
    };
    engine.log_to_vm(
        bundle.root(),
        log::Level::Info,
        crate::vm_log::Source::Vmcraft,
        &said,
    );
    Ok(report(engine, &spec))
}

/// The first `cd<n>` id the VM doesn't use.
fn free_id(spec: &VmSpec) -> String {
    (0..)
        .map(|n| format!("cd{n}"))
        .find(|id| {
            !spec.cdroms.iter().any(|c| &c.id == id) && !spec.disks.iter().any(|d| &d.id == id)
        })
        .unwrap_or_else(|| "cd".into())
}

fn add(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let image = image(params)?;
    let mut spec = bundle.spec().clone();
    if spec.cdroms.len() >= spec::MAX_CDROMS {
        return Err(CommandError::Disabled(format!(
            "A VM has at most {} CD/DVD drives.",
            spec::MAX_CDROMS
        )));
    }
    let had_tools_drive = crate::cmdline::tools_drive(&spec).is_ok();
    let id = free_id(&spec);
    spec.cdroms.push(Cdrom {
        id: id.clone(),
        image,
        boot_order: None,
        connect_at_power_on: true,
    });
    if had_tools_drive && let Err(why) = crate::cmdline::tools_drive(&spec) {
        return Err(CommandError::Disabled(format!(
            "No room for another drive: {why}, and the guest tools drive needs the last one."
        )));
    }
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    let mut out = report(engine, &spec);
    if let Some(object) = out.as_object_mut() {
        object.insert("added".into(), json!(id));
    }
    Ok(out)
}

fn remove(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let drive = params.text("drive").unwrap_or_default();
    let mut spec = bundle.spec().clone();
    let before = spec.cdroms.len();
    spec.cdroms.retain(|cdrom| cdrom.id != drive);
    if spec.cdroms.len() == before {
        return Err(CommandError::Disabled(format!(
            "The VM has no CD/DVD drive {drive:?}."
        )));
    }
    bundle
        .save_spec(spec.clone())
        .map_err(|e| CommandError::Disabled(e.to_string()))?;
    Ok(report(engine, &spec))
}
