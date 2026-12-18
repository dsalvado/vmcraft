//! Finding VMs and upgrading them (UI.7): scan a folder for VM bundles to offer for the
//! library, and move a shut-down VM to this QEMU's newest machine version.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::library::canonical;
use super::vm::{ELSEWHERE, open};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::library::Library;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const SCAN_PARAMS: &[ParamSpec] = &[ParamSpec::required(
    "folder",
    ParamKind::Path,
    "The folder to look in, with its subfolders.",
)];

/// How deep under the folder a scan looks.
pub const SCAN_DEPTH: usize = 8;
/// How many folders a scan reads at most, so a scan of a whole disk ends.
pub const SCAN_FOLDERS: usize = 20_000;
/// How many VMs a scan reports at most.
pub const SCAN_FOUND: usize = 500;

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.scan",
            label: "Scan for Virtual Machines",
            description: "Finds vmcraft VM bundles in a folder and its subfolders (8 levels down, never following links), and says which are in the library already; Open VM Bundle then adds them.",
            shortcut: None,
            params: SCAN_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(scan),
        },
        Command {
            id: "vm.upgrade-machine",
            label: "Upgrade Machine Version",
            description: "Moves the shut-down VM to this QEMU's newest machine version (newer devices, and from 10.1 the clipboard kept by Suspend). Refused while the VM is suspended or has snapshots that saved its memory, which need the version they were made with; the guest may see new hardware at its next start.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_upgradable,
            implementation: Implementation::Ready(upgrade),
        },
    ]
}

fn scan(engine: &mut Engine, params: &Params) -> Output {
    let folder = params
        .path("folder")
        .ok_or_else(|| CommandError::BadArguments(vec!["folder is required".into()]))?;
    if !folder.is_dir() {
        return Err(CommandError::BadArguments(vec![format!(
            "folder {} is not a folder",
            folder.display()
        )]));
    }
    let library = Library::load(&engine.host.library).map_err(CommandError::failed)?;
    let listed: Vec<PathBuf> = library
        .entries()
        .iter()
        .map(|entry| entry.bundle.clone())
        .collect();
    let mut walk = Walk::default();
    walk.folder(&folder, 0);
    let vms: Vec<Value> = walk
        .found
        .iter()
        .filter_map(|root| {
            let bundle = bundle::Bundle::open(root).ok()?;
            let path = canonical(root);
            Some(json!({
                "bundle": path,
                "name": bundle.spec().name,
                "id": bundle.spec().id,
                "template": bundle.spec().template,
                "in_library": listed.contains(&path),
            }))
        })
        .collect();
    Ok(json!({
        "folder": canonical(&folder),
        "vms": vms,
        "complete": !walk.cut_short,
    }))
}

/// The folders a scan went through and the bundles it found.
#[derive(Default)]
struct Walk {
    found: Vec<PathBuf>,
    read: usize,
    cut_short: bool,
}

impl Walk {
    /// Looks in `folder`, `depth` levels below where the scan started. A bundle isn't
    /// looked into; links are never followed.
    fn folder(&mut self, folder: &Path, depth: usize) {
        if self.read >= SCAN_FOLDERS || self.found.len() >= SCAN_FOUND {
            self.cut_short = true;
            return;
        }
        self.read += 1;
        if folder.join(bundle::SPEC_FILE).is_file() {
            self.found.push(folder.to_owned());
            return;
        }
        if depth >= SCAN_DEPTH {
            return;
        }
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        let mut folders: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        folders.sort();
        for sub in folders {
            self.folder(&sub, depth + 1);
        }
    }
}

/// A machine version as numbers ("8.2" is (8, 2)).
fn version(text: &str) -> Option<(u32, u32)> {
    let (major, minor) = text.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Why the VM can't move to a newer machine version now, if it can't.
fn blocker(engine: &Engine, bundle: &bundle::Bundle) -> Option<String> {
    let id = bundle.spec().id;
    if engine.is_running(&id) {
        return Some("Shut the VM down first.".into());
    }
    if engine.is_running_elsewhere(&id) {
        return Some(ELSEWHERE.into());
    }
    let Some(newest) = engine.host.qemu_version else {
        return Some("QEMU is not installed.".into());
    };
    let current = version(&bundle.spec().machine.version);
    if current.is_some_and(|current| current >= newest) {
        return Some(format!(
            "The VM already has this QEMU's newest machine version, {}.{}.",
            newest.0, newest.1
        ));
    }
    if bundle.suspended().ok().flatten().is_some() {
        return Some(
            "The VM is suspended: its saved state needs its machine version. Resume and shut it down, or discard the saved state, first.".into(),
        );
    }
    let memory = bundle
        .snapshots()
        .ok()
        .is_some_and(|tree| tree.snapshots().iter().any(|snapshot| snapshot.memory));
    if memory {
        return Some(
            "Some of the VM's snapshots saved its memory, which needs its machine version: delete those snapshots first.".into(),
        );
    }
    None
}

fn when_upgradable(
    engine: &Engine,
    arguments: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    let Some(root) = arguments.get("bundle").and_then(Value::as_str) else {
        return Ok(());
    };
    match bundle::Bundle::open(Path::new(root)) {
        Ok(bundle) => blocker(engine, &bundle).map_or(Ok(()), Err),
        Err(_) => Ok(()),
    }
}

fn upgrade(engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    if let Some(why) = blocker(engine, &bundle) {
        return Err(CommandError::Disabled(why));
    }
    let Some((major, minor)) = engine.host.qemu_version else {
        return Err(CommandError::Disabled("QEMU is not installed.".into()));
    };
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let from = std::mem::replace(&mut spec.machine.version, format!("{major}.{minor}"));
    let to = spec.machine.version.clone();
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    log::info!(
        "Upgraded VM {} from machine version {from} to {to}",
        bundle.spec().id
    );
    Ok(json!({"from": from, "to": to}))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn machine_versions_compare_as_numbers() {
        assert_eq!(version("8.2"), Some((8, 2)));
        assert!(version("10.1").unwrap() > version("9.2").unwrap());
        assert_eq!(version("pc"), None);
        assert_eq!(version("8"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_scan_never_follows_links_and_stops_at_its_depth() {
        let temp = tempfile::tempdir().unwrap();
        let deep =
            (0..=SCAN_DEPTH).fold(temp.path().to_owned(), |path, n| path.join(format!("d{n}")));
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join(bundle::SPEC_FILE), "{}").unwrap();
        let shallow = temp.path().join("a/b.vmcraft");
        std::fs::create_dir_all(&shallow).unwrap();
        std::fs::write(shallow.join(bundle::SPEC_FILE), "{}").unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join(bundle::SPEC_FILE), "{}").unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), temp.path().join("link")).unwrap();
        let mut walk = Walk::default();
        walk.folder(temp.path(), 0);
        assert_eq!(walk.found, [shallow]);
    }
}
