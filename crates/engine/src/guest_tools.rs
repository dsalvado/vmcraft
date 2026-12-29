//! The guest tools this host can offer its VMs: the virtio-win ISO for Windows guests
//! (drivers, guest agent and spice-vdagent, a separate package craft-launcher installs).
//!
//! vmcraft never copies, unpacks or changes the ISO: it reads its volume label (which
//! holds the version, "virtio-win-0.1.285") and its top folder through the `iso` crate,
//! as hostile input, and later attaches the file to VMs. The ISO is the one the user
//! chose (`host.virtio-win`, kept in the host settings file), else the newest in the
//! folders distributions install it to.
//!
//! Linux and BSD guests get vmcraft's own tools disk instead: a small ISO built here
//! holding `install.sh`, which installs the guest agent and spice-vdagent from the
//! guest's own package manager.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The installer at the top of the ISO that installs everything (drivers, guest agent,
/// spice-vdagent); ISOs older than 0.1.173 don't have it.
pub const INSTALLER: &str = "virtio-win-guest-tools.exe";
/// The label's start, before the version.
const LABEL_PREFIX: &str = "virtio-win-";
/// Folders every virtio-win ISO has: the storage and network drivers.
const DRIVER_FOLDERS: &[&str] = &["vioscsi", "NetKVM"];
/// Where distributions install virtio-win (Fedora, RHEL, Arch).
pub const SYSTEM_DIRS: &[&str] = &["/usr/share/virtio-win"];
/// The most files looked at in each of those folders.
const MAX_LISTED: usize = 64;
/// The host settings file's name, in vmcraft's config folder.
pub const SETTINGS_FILE: &str = "host.json";
/// The largest host settings file read.
const MAX_SETTINGS: u64 = 64 * 1024;
/// The format of [`SETTINGS_FILE`] this version writes (M9.5); files written before
/// it carried one are format 1.
pub const SETTINGS_VERSION: u32 = 1;
/// What [`SETTINGS_FILE`] is called in a refusal ([`vm_core::formats`]).
const SETTINGS_WHAT: &str = "This computer's settings file";

/// A virtio-win ISO, as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtioWin {
    pub path: PathBuf,
    /// Major, minor and build: 0.1.285 is `[0, 1, 285]`.
    pub version: [u32; 3],
    /// Whether it has [`INSTALLER`].
    pub installer: bool,
}

impl VirtioWin {
    pub fn version_text(&self) -> String {
        let [major, minor, build] = self.version;
        format!("{major}.{minor}.{build}")
    }

    pub fn to_json(&self) -> Value {
        json!({"path": self.path, "version": self.version_text(), "installer": self.installer})
    }
}

/// The version in a virtio-win volume label, as `[0, 1, 285]` for "virtio-win-0.1.285".
pub fn version_of(label: &str) -> Option<[u32; 3]> {
    let mut parts = label.strip_prefix(LABEL_PREFIX)?.split('.');
    let mut number = || -> Option<u32> {
        let part = parts.next()?;
        (!part.is_empty() && part.len() <= 6 && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())?
    };
    let version = [number()?, number()?, number()?];
    parts.next().is_none().then_some(version)
}

/// Reads the ISO at `path`, or says why it isn't a virtio-win ISO.
pub fn inspect(path: &Path) -> Result<VirtioWin, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("it isn't a file".into());
    }
    let volume = iso::read(&mut file).map_err(|e| format!("it {e}"))?;
    let version = version_of(&volume.label).ok_or_else(|| {
        format!(
            "its label is \"{}\", not a virtio-win version",
            volume.label.chars().take(40).collect::<String>()
        )
    })?;
    if let Some(missing) = DRIVER_FOLDERS
        .iter()
        .find(|name| volume.entry(name).is_none_or(|entry| !entry.folder))
    {
        return Err(format!("it has no {missing} drivers"));
    }
    let installer = volume.entry(INSTALLER).is_some_and(|entry| !entry.folder);
    Ok(VirtioWin {
        path: path.to_owned(),
        version,
        installer,
    })
}

/// The newest of `paths` that is a virtio-win ISO, read as [`inspect`] reads one: for a
/// VM that already has one in a CD/DVD drive when none is chosen or found here.
pub fn newest_of<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Option<VirtioWin> {
    paths
        .into_iter()
        .take(MAX_LISTED)
        .filter_map(|path| inspect(path).ok())
        .max_by_key(|iso| iso.version)
}

/// The virtio-win ISO to use: the one `chosen` (which must work), else the newest
/// `virtio-win*.iso` in `dirs`; or why there is none.
pub fn find(chosen: Option<&Path>, dirs: &[PathBuf]) -> Result<VirtioWin, String> {
    if let Some(path) = chosen {
        return inspect(path).map_err(|why| {
            format!(
                "The virtio-win ISO chosen ({}) can't be used: {why}.",
                path.display()
            )
        });
    }
    let mut best: Option<VirtioWin> = None;
    for dir in dirs {
        let Ok(listing) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in listing.flatten().take(MAX_LISTED) {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("virtio-win") || !name.ends_with(".iso") {
                continue;
            }
            if let Ok(found) = inspect(&entry.path())
                && best
                    .as_ref()
                    .is_none_or(|best| found.version > best.version)
            {
                best = Some(found);
            }
        }
    }
    best.ok_or_else(|| {
        "No virtio-win ISO was found. Install it with craft-launcher (or your distribution's virtio-win package), or choose a downloaded ISO.".into()
    })
}

/// Why [`HostSettings`] weren't read, for [`HostSettings::load_to_change`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// Damaged: it may be replaced.
    Damaged,
    /// From a newer version: never replaced.
    Newer,
}

/// Settings of this host's own (not of any VM), kept in [`SETTINGS_FILE`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostSettings {
    /// The virtio-win ISO the user chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtio_win: Option<PathBuf>,
    /// The folder downloaded OS images are kept in, when not the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_cache: Option<PathBuf>,
    /// Whether the first-run screen was seen and closed (M9.3); until then the desktop
    /// app shows it at launch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_run_done: bool,
}

impl HostSettings {
    /// Reads the settings at `path`; none there is the defaults. The file is hostile:
    /// bounded, and paths must be absolute.
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::read(path).map_err(|(why, _)| why)
    }

    /// Reads the settings at `path` to change and save them: a damaged file gives the
    /// defaults, so it is replaced rather than leaving a choice stuck, but a file from
    /// a newer version is refused, and kept.
    pub fn load_to_change(path: &Path) -> Result<Self, String> {
        match Self::read(path) {
            Ok(settings) => Ok(settings),
            Err((why, Kept::Newer)) => Err(why),
            Err((why, Kept::Damaged)) => {
                log::warn!("replacing this computer's settings file, which can't be read: {why}");
                Ok(Self::default())
            }
        }
    }

    fn read(path: &Path) -> Result<Self, (String, Kept)> {
        use std::io::Read as _;
        let damaged = |why: String| (why, Kept::Damaged);
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(damaged(format!("{}: {e}", path.display()))),
        };
        let mut text = Vec::new();
        file.take(MAX_SETTINGS + 1)
            .read_to_end(&mut text)
            .map_err(|e| damaged(format!("{}: {e}", path.display())))?;
        if text.len() as u64 > MAX_SETTINGS {
            return Err(damaged(format!("{}: too large", path.display())));
        }
        let mut value: serde_json::Value = serde_json::from_slice(&text)
            .map_err(|e| damaged(format!("{} can't be read: {e}", path.display())))?;
        vm_core::formats::check_json(SETTINGS_WHAT, &value, "version", Some(1), SETTINGS_VERSION)
            .map_err(|why| {
            let kept = if why.contains(vm_core::formats::NEWER_WORDS) {
                Kept::Newer
            } else {
                Kept::Damaged
            };
            (why, kept)
        })?;
        if let Some(object) = value.as_object_mut() {
            object.remove("version");
        }
        let settings: Self = serde_json::from_value(value)
            .map_err(|e| damaged(format!("{} can't be read: {e}", path.display())))?;
        for (what, chosen) in [
            ("virtio-win", &settings.virtio_win),
            ("image cache", &settings.image_cache),
        ] {
            if chosen.as_ref().is_some_and(|path| !path.is_absolute()) {
                return Err(damaged(format!(
                    "{}: the {what} path isn't absolute",
                    path.display()
                )));
            }
        }
        Ok(settings)
    }

    /// Writes the settings to `path` in one step, readable by this user only.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
        let folder = path.parent().unwrap_or(Path::new("."));
        crate::library::create_private_folder(folder).map_err(|e| fail(&e))?;
        let mut value = serde_json::to_value(self).map_err(|e| fail(&e))?;
        if let Some(object) = value.as_object_mut() {
            object.insert("version".into(), SETTINGS_VERSION.into());
        }
        let mut text = serde_json::to_vec_pretty(&value).map_err(|e| fail(&e))?;
        text.push(b'\n');
        let mut temporary = crate::library::tempfile_in(folder).map_err(|e| fail(&e))?;
        temporary
            .as_file_mut()
            .write_all(&text)
            .map_err(|e| fail(&e))?;
        temporary.as_file().sync_all().map_err(|e| fail(&e))?;
        temporary.persist(path).map_err(|e| fail(&e.error))?;
        Ok(())
    }
}

/// The install script on the Linux and BSD tools disk, before its name and version are
/// filled in.
const INSTALL_SCRIPT: &str = include_str!("guest_tools/install.sh");
/// The Linux and BSD tools' version: vmcraft's own. `install.sh` writes it to the
/// guest's marker file (`/var/lib/<DIR_NAME>/tools-version`, on FreeBSD under `/var/db`).
pub const TOOLS_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The folder in the runtime folder that holds the tools disk.
const TOOLS_FOLDER: &str = "tools";

/// The Linux and BSD tools disk's volume label, `<DIR_NAME>-tools`; guests find it at
/// `/dev/disk/by-label/<label>`.
pub fn unix_tools_label() -> String {
    format!("{}-tools", vm_core::branding::DIR_NAME)
}

/// `install.sh` as it goes on the disk.
pub fn install_script() -> String {
    // The mount script goes in first, so its placeholders are filled in too.
    INSTALL_SCRIPT
        .replace("@SHARES@", crate::shares::linux_script().trim_end())
        .replace("@ROOT@", crate::shares::MOUNT_ROOT)
        .replace("@NAME@", vm_core::branding::DIR_NAME)
        .replace("@VERSION@", TOOLS_VERSION)
}

fn readme() -> String {
    let label = unix_tools_label();
    format!(
        "Guest tools for Linux and BSD VMs, version {TOOLS_VERSION}.\n\
         \n\
         install.sh installs QEMU's guest agent, and spice-vdagent when the guest has a\n\
         desktop, from the guest's own packages (apt, dnf, yum, zypper, pacman, apk, or\n\
         FreeBSD's pkg). Run it as root:\n\
         \n\
         \x20   sudo mount -o ro /dev/disk/by-label/{label} /mnt\n\
         \x20   sudo sh /mnt/install.sh\n\
         \n\
         Add --dry-run to see what it would do first.\n"
    )
}

/// The Linux and BSD tools disk: `install.sh`, a README and the version, on a small ISO
/// 9660 image (plain names, which guests show in lowercase). The same build always
/// makes the same bytes.
pub fn unix_tools_image() -> Result<Vec<u8>, String> {
    let script = install_script();
    let readme = readme();
    let version = format!("{TOOLS_VERSION}\n");
    seed::iso::image(
        &unix_tools_label(),
        &[
            ("INSTALL.SH", script.as_bytes()),
            ("README.TXT", readme.as_bytes()),
            ("VERSION", version.as_bytes()),
        ],
    )
    .map_err(|e| e.to_string())
}

/// Writes the Linux and BSD tools disk to `<runtime_root>/tools/` (private to this
/// user), unless the same bytes are already there, and gives its path.
#[cfg(unix)]
pub fn write_unix_tools(runtime_root: &Path) -> Result<PathBuf, String> {
    let folder = runtime_root.join(TOOLS_FOLDER);
    let fail = |path: &Path, e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    crate::host::ensure_private_dir(runtime_root).map_err(|e| fail(runtime_root, &e))?;
    crate::host::ensure_private_dir(&folder).map_err(|e| fail(&folder, &e))?;
    let image = unix_tools_image()?;
    let path = folder.join(format!("{}-{TOOLS_VERSION}.iso", unix_tools_label()));
    if std::fs::read(&path).is_ok_and(|there| there == image) {
        return Ok(path);
    }
    let mut temporary = crate::library::tempfile_in(&folder).map_err(|e| fail(&folder, &e))?;
    temporary
        .as_file_mut()
        .write_all(&image)
        .map_err(|e| fail(&path, &e))?;
    temporary
        .persist(&path)
        .map_err(|e| fail(&path, &e.error))?;
    Ok(path)
}

/// The host settings file: `<config>/<DIR_NAME>/host.json`.
pub fn default_settings_path() -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let config = absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".config")))?;
    Some(config.join(vm_core::branding::DIR_NAME).join(SETTINGS_FILE))
}

#[cfg(test)]
mod tests;
