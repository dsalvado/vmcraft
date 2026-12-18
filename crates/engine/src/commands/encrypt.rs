//! Settings › Options › Encryption (UI.8): `vm.encrypt` and `vm.decrypt` rewrite a
//! shut-down VM's disks as encrypted (or plain) qcow2 images, as jobs. Each disk's
//! image is written beside it, takes its place, and the spec says so at once, so a
//! failure part way leaves every disk's image and spec in step.

use std::path::{Path, PathBuf};

use bundle::Bundle;
use serde_json::json;

use super::options::open_shut_down;
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::encryption;
use crate::jobs::{Outcome, Ticket};

const PARAMS: &[ParamSpec] = &[ParamSpec::required(
    "bundle",
    ParamKind::Path,
    "The VM's bundle folder.",
)];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.encrypt",
            label: "Encrypt",
            description: "Encrypts the shut-down VM's disks (qcow2 with LUKS) with a new random key kept only in your keyring, as a job. Not for templates, linked clones or VMs with snapshots; while encrypted, the VM can't be suspended, snapshotted, cloned, made a template or moved.",
            shortcut: None,
            params: PARAMS,
            enabled: always,
            implementation: Implementation::Ready(encrypt),
        },
        Command {
            id: "vm.decrypt",
            label: "Remove Encryption",
            description: "Rewrites the shut-down VM's encrypted disks as plain images, as a job, and takes their key out of your keyring.",
            shortcut: None,
            params: PARAMS,
            enabled: always,
            implementation: Implementation::Ready(decrypt),
        },
    ]
}

fn encrypt(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open_shut_down(engine, params)?;
    let spec = bundle.spec().clone();
    let refuse = |why: &str| Err(CommandError::Disabled(why.into()));
    if spec.template {
        return refuse("A template's disks stay as they are: its linked clones read them.");
    }
    if spec.disks.iter().any(|disk| disk.base.is_some()) {
        return refuse(
            "A linked clone's disks build on its template's: make a full clone to encrypt it.",
        );
    }
    if !bundle.snapshots().map_err(CommandError::failed)?.is_empty() {
        return refuse("Delete the VM's snapshots first: their images would stay unencrypted.");
    }
    if spec.options.auto_snapshots.is_some()
        || spec.options.on_power_off == spec::PowerOffAction::Snapshot
    {
        return refuse(
            "Turn off automatic snapshots and taking a snapshot at power off first (Settings › Options › Snapshots).",
        );
    }
    if spec.disks.is_empty() {
        return refuse("The VM has no disks to encrypt.");
    }
    if spec.disks.iter().all(|disk| disk.encrypted) {
        return refuse("The VM's disks are encrypted already.");
    }
    if engine.host.qemu_img.is_none() {
        return refuse("qemu-img is not installed.");
    }
    // A run that stopped part way left the key: the disks done use it.
    let key = if encryption::encrypted(&spec) {
        encryption::key(&engine.host, &spec).map_err(CommandError::Failed)?
    } else {
        let key = encryption::new_key().map_err(CommandError::Failed)?;
        encryption::keep_key(&engine.host, &spec, &key).map_err(CommandError::Failed)?;
        key
    };
    let todo: Vec<String> = spec
        .disks
        .iter()
        .filter(|disk| !disk.encrypted)
        .map(|disk| disk.id.clone())
        .collect();
    start(engine, bundle, &key, todo, false)
}

fn decrypt(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open_shut_down(engine, params)?;
    let spec = bundle.spec().clone();
    if !encryption::encrypted(&spec) {
        return Err(CommandError::Disabled(
            "The VM's disks aren't encrypted.".into(),
        ));
    }
    let key = encryption::key(&engine.host, &spec).map_err(CommandError::Failed)?;
    let todo: Vec<String> = spec
        .disks
        .iter()
        .filter(|disk| disk.encrypted)
        .map(|disk| disk.id.clone())
        .collect();
    start(engine, bundle, &key, todo, true)
}

/// Starts the job rewriting disks `todo` of `bundle` (decrypting with `decrypt`), with
/// `key` in a private file the job removes when it ends.
fn start(
    engine: &mut Engine,
    bundle: Bundle,
    key: &str,
    todo: Vec<String>,
    decrypt: bool,
) -> Output {
    let qemu_img = engine
        .host
        .qemu_img
        .clone()
        .ok_or_else(|| CommandError::Disabled("qemu-img is not installed.".into()))?;
    let folder = encryption::key_folder(&engine.host).map_err(CommandError::Failed)?;
    let key_file = folder.path().join(encryption::KEY_FILE);
    encryption::write_key_file(&key_file, key).map_err(CommandError::failed)?;
    let root = bundle.root().to_path_buf();
    let name = bundle.spec().name.clone();
    let (command, label) = if decrypt {
        ("vm.decrypt", format!("Removing the encryption of {name}"))
    } else {
        ("vm.encrypt", format!("Encrypting {name}"))
    };
    let secret = encryption::secret_name(&bundle.spec().id);
    let job = engine
        .jobs()
        .start(
            command,
            label,
            Some(bundle.root()),
            Box::new(move |ticket| {
                let done = rewrite(&qemu_img, &key_file, &root, &todo, decrypt, ticket);
                drop(folder);
                done?;
                if decrypt {
                    return Ok(Outcome::Finish(Box::new(move |engine: &mut Engine| {
                        // The disks are plain: their key goes.
                        let removed = engine
                            .host
                            .secrets
                            .store()
                            .map_err(|e| e.to_string())
                            .and_then(|store| store.remove(&secret).map_err(|e| e.to_string()));
                        Ok(match removed {
                            Ok(()) => json!({"encrypted": false}),
                            Err(why) => json!({"encrypted": false,
                                "warning": format!("The disks are plain, but their key couldn't be taken out of the keyring: {why}")}),
                        })
                    })));
                }
                Ok(Outcome::Done(json!({"encrypted": true})))
            }),
        )
        .map_err(CommandError::Disabled)?;
    Ok(json!({"job": job.id()}))
}

/// Rewrites each of disks `todo` in the bundle at `root`, saving the spec after each.
fn rewrite(
    qemu_img: &Path,
    key_file: &Path,
    root: &Path,
    todo: &[String],
    decrypt: bool,
    ticket: &Ticket,
) -> Result<(), String> {
    let total = u64::try_from(todo.len()).unwrap_or(u64::MAX);
    for (done, id) in todo.iter().enumerate() {
        if ticket.cancelled() {
            return Err("cancelled".into());
        }
        let mut bundle = Bundle::open(root).map_err(|e| e.to_string())?;
        let image: PathBuf = bundle
            .spec()
            .disks
            .iter()
            .find(|disk| &disk.id == id)
            .map(|disk| bundle.path_of(&disk.file))
            .ok_or_else(|| format!("the VM has no disk {id} any more"))?;
        let verb = if decrypt { "Decrypting" } else { "Encrypting" };
        ticket.phase(format!("{verb} {id}"), Some(total));
        ticket.progress(u64::try_from(done).unwrap_or(0));
        let staged = encryption::staging(&image);
        let _ = std::fs::remove_file(&staged);
        encryption::convert(qemu_img, key_file, &image, &staged, decrypt)?;
        let _lock = bundle.lock().map_err(|e| e.to_string())?;
        std::fs::rename(&staged, &image).map_err(|e| format!("{}: {e}", image.display()))?;
        let mut spec = bundle.spec().clone();
        for disk in spec.disks.iter_mut().filter(|disk| &disk.id == id) {
            disk.encrypted = !decrypt;
        }
        bundle.save_spec(spec).map_err(|e| e.to_string())?;
        log::info!(
            "VM {}: disk {id} {}",
            bundle.spec().name,
            if decrypt { "decrypted" } else { "encrypted" }
        );
    }
    ticket.progress(total);
    Ok(())
}
