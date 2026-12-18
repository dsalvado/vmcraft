//! The console's commands (UI.4): save a picture of the VM's screen, and stop the
//! console suggesting the guest tools.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::json;

use super::vm::{ELSEWHERE, open, when_running};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const SCREENSHOT_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "path",
        ParamKind::Path,
        "The PNG file to write, in a folder that exists; a file already there is replaced.",
    ),
];

const REMINDER_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "remind",
        ParamKind::Bool,
        "Whether the console suggests the guest tools again. Off by default: never remind.",
    ),
];

/// The largest picture taken from QEMU: a 16384 by 16384 screen, uncompressed.
const MAX_PICTURE: u64 = 16_384 * 16_384 * 4 + 1024;

/// What every PNG file starts with.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The name of QEMU's picture in the VM's private runtime folder.
const DUMP_NAME: &str = "screen.png";

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.screenshot",
            label: "Capture Screen",
            description: "Saves a picture of the running VM's screen (its first display) as a PNG file, also while it is paused.",
            shortcut: None,
            params: SCREENSHOT_PARAMS,
            enabled: when_running,
            implementation: Implementation::Ready(screenshot),
        },
        Command {
            id: "vm.tools-reminder",
            label: "Never Remind Me",
            description: "Stops the console suggesting the guest tools for this VM, or with remind, starts it again. Kept when reverting to a snapshot.",
            shortcut: None,
            params: REMINDER_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(tools_reminder),
        },
    ]
}

fn screenshot(engine: &mut Engine, params: &Params) -> Output {
    let target = params
        .path("path")
        .ok_or_else(|| CommandError::BadArguments(vec!["path is required".into()]))?;
    let target = checked_target(&target)?;
    let id = open(params)?.spec().id;
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    let vm = engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
    let dump = vm.runtime_dir().join(DUMP_NAME);
    let _ = std::fs::remove_file(&dump);
    let taken = vm.screendump(&dump).map_err(CommandError::failed);
    let picture = taken.and_then(|()| read_picture(&dump));
    let _ = std::fs::remove_file(&dump);
    let picture = picture?;
    write_atomically(&target, &picture)?;
    log::info!("Captured the screen of VM {id}");
    Ok(json!({"path": target, "bytes": picture.len()}))
}

/// Where the picture goes: an absolute path ending in `.png` (any case), in a folder
/// that exists, and not a folder itself.
fn checked_target(path: &Path) -> Result<PathBuf, CommandError> {
    let bad = |why: &str| CommandError::BadArguments(vec![format!("path {why}")]);
    if !path.is_absolute() {
        return Err(bad("must be absolute"));
    }
    let png = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    if !png {
        return Err(bad("must end in .png"));
    }
    let Some(folder) = path.parent().filter(|folder| folder.is_dir()) else {
        return Err(bad("must be in a folder that exists"));
    };
    if path.is_dir() {
        return Err(bad("is a folder"));
    }
    let name = path.file_name().ok_or_else(|| bad("has no file name"))?;
    Ok(folder.join(name))
}

/// Reads QEMU's picture: a PNG file of a sensible size. QEMU is outside vmcraft, so
/// what it wrote is checked before it is passed on.
fn read_picture(dump: &Path) -> Result<Vec<u8>, CommandError> {
    let failed = |e: std::io::Error| CommandError::Failed(format!("{}: {e}", dump.display()));
    let file = std::fs::File::open(dump).map_err(failed)?;
    let mut picture = Vec::new();
    file.take(MAX_PICTURE + 1)
        .read_to_end(&mut picture)
        .map_err(failed)?;
    if picture.len() as u64 > MAX_PICTURE {
        return Err(CommandError::Failed(
            "QEMU's picture of the screen is too large.".into(),
        ));
    }
    if !picture.starts_with(PNG_SIGNATURE) {
        return Err(CommandError::Failed(
            "QEMU's picture of the screen is not a PNG file (this QEMU may be built without PNG support).".into(),
        ));
    }
    Ok(picture)
}

/// Writes `bytes` to `target` whole or not at all: a file beside it, renamed over it.
/// A link at `target` is replaced, never followed.
fn write_atomically(target: &Path, bytes: &[u8]) -> Result<(), CommandError> {
    let failed = |e: std::io::Error| CommandError::Failed(format!("{}: {e}", target.display()));
    let folder = target.parent().unwrap_or(Path::new("/"));
    let mut file = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
    file.write_all(bytes).map_err(failed)?;
    file.as_file().sync_all().map_err(failed)?;
    file.persist(target).map_err(|e| failed(e.error))?;
    Ok(())
}

fn tools_reminder(_engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let remind = params.flag("remind").unwrap_or(false);
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    spec.tools_reminder_off = !remind;
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    Ok(json!({"remind": remind}))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn the_picture_goes_only_to_a_png_file_in_a_folder_that_exists() {
        let temp = tempfile::tempdir().unwrap();
        let ok = temp.path().join("screen.PNG");
        assert_eq!(checked_target(&ok).unwrap(), ok);
        for bad in [
            PathBuf::from("screen.png"),
            temp.path().join("screen.jpg"),
            temp.path().join("missing/screen.png"),
        ] {
            assert!(checked_target(&bad).is_err(), "{}", bad.display());
        }
        let folder = temp.path().join("shots.png");
        std::fs::create_dir(&folder).unwrap();
        assert!(checked_target(&folder).is_err());
    }

    #[test]
    fn only_a_png_from_qemu_is_passed_on() {
        let temp = tempfile::tempdir().unwrap();
        let dump = temp.path().join("screen.png");
        std::fs::write(&dump, b"P6\n640 480\n255\n").unwrap();
        assert!(read_picture(&dump).is_err());
        let mut png = PNG_SIGNATURE.to_vec();
        png.extend_from_slice(b"rest");
        std::fs::write(&dump, &png).unwrap();
        assert_eq!(read_picture(&dump).unwrap(), png);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_the_target_is_replaced_not_followed() {
        let temp = tempfile::tempdir().unwrap();
        let elsewhere = temp.path().join("elsewhere");
        std::fs::write(&elsewhere, b"keep").unwrap();
        let target = temp.path().join("shot.png");
        std::os::unix::fs::symlink(&elsewhere, &target).unwrap();
        write_atomically(&target, b"picture").unwrap();
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"keep");
        assert_eq!(std::fs::read(&target).unwrap(), b"picture");
    }
}
