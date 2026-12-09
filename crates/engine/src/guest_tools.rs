//! The guest tools this host can offer its VMs: the virtio-win ISO for Windows guests
//! (drivers, guest agent and spice-vdagent, a separate package craft-launcher installs).
//!
//! vmcraft never copies, unpacks or changes the ISO: it reads its volume label (which
//! holds the version, "virtio-win-0.1.285") and its top folder through the `iso` crate,
//! as hostile input, and later attaches the file to VMs. The ISO is the one the user
//! chose (`host.virtio-win`, kept in the host settings file), else the newest in the
//! folders distributions install it to.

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

/// Settings of this host's own (not of any VM), kept in [`SETTINGS_FILE`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostSettings {
    /// The virtio-win ISO the user chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtio_win: Option<PathBuf>,
}

impl HostSettings {
    /// Reads the settings at `path`; none there is the defaults. The file is hostile:
    /// bounded, and paths must be absolute.
    pub fn load(path: &Path) -> Result<Self, String> {
        use std::io::Read as _;
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let mut text = Vec::new();
        file.take(MAX_SETTINGS + 1)
            .read_to_end(&mut text)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if text.len() as u64 > MAX_SETTINGS {
            return Err(format!("{}: too large", path.display()));
        }
        let settings: Self = serde_json::from_slice(&text)
            .map_err(|e| format!("{} can't be read: {e}", path.display()))?;
        if settings
            .virtio_win
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err(format!(
                "{}: the virtio-win path isn't absolute",
                path.display()
            ));
        }
        Ok(settings)
    }

    /// Writes the settings to `path` in one step, readable by this user only.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
        let folder = path.parent().unwrap_or(Path::new("."));
        crate::library::create_private_folder(folder).map_err(|e| fail(&e))?;
        let mut text = serde_json::to_vec_pretty(self).map_err(|e| fail(&e))?;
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
