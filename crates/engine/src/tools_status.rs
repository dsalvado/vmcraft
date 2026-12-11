//! Whether a running VM's guest tools are in place, from what its guest agent says.
//!
//! [`read`] asks the agent once (its version; on Windows the virtio drivers through
//! `guest-get-devices`; elsewhere the marker `install.sh` writes) and gives what it saw,
//! which the running VM keeps until the agent goes away. [`assess`] turns that into
//! `missing`, `outdated`, `installed` or `unknown`. Every answer comes from the guest,
//! so it is hostile: texts are bounded and cleaned, lists capped, versions parsed strictly.

use base64::Engine as _;
use qmp::ga::{GaError, GuestAgent, Timed};
use serde::Serialize;
use serde_json::{Value, json};

use crate::guest_tools::TOOLS_VERSION;

/// The PCI vendor of the virtio devices (Red Hat).
const VIRTIO_VENDOR: u64 = 0x1af4;
/// The most devices looked at.
const MAX_DEVICES: usize = 512;
/// The most virtio drivers kept.
const MAX_DRIVERS: usize = 32;
/// The longest text kept from the guest.
const MAX_TEXT: usize = 64;
/// The most bytes of the marker read.
const MAX_MARKER: usize = 64;

/// The tools' state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolsState {
    /// No guest agent answers.
    Missing,
    /// In place, but older than what the host has.
    Outdated,
    Installed,
    /// Can't be told: the VM isn't running here, or the agent didn't answer.
    Unknown,
}

/// A virtio driver in a Windows guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Driver {
    pub name: String,
    pub version: String,
    /// The virtio-win build it came from: 285 for driver version `100.101.104.28500`.
    #[serde(skip)]
    pub build: Option<u32>,
}

/// What the guest agent said about the tools.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seen {
    pub agent_version: String,
    /// The virtio drivers (Windows guests).
    pub drivers: Vec<Driver>,
    /// Whether the driver list could be read (Windows guests).
    pub drivers_read: bool,
    /// The version in `install.sh`'s marker (Linux and BSD guests).
    pub marker: Option<[u32; 3]>,
}

/// What [`assess`] makes of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub state: ToolsState,
    /// Why, in a sentence, when not plainly installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub drivers: Vec<Driver>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools_version: Option<String>,
}

impl Report {
    pub fn new(state: ToolsState, why: impl Into<String>) -> Self {
        Self {
            state,
            why: Some(why.into()),
            agent_version: None,
            drivers: Vec::new(),
            tools_version: None,
        }
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// `text` as printable characters, at most [`MAX_TEXT`].
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// A version of exactly three numbers of up to 6 digits each, as `0.1.0`.
pub fn parse_version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.trim().split('.');
    let mut number = || -> Option<u32> {
        let part = parts.next()?;
        (!part.is_empty() && part.len() <= 6 && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())?
    };
    let version = [number()?, number()?, number()?];
    parts.next().is_none().then_some(version)
}

fn version_text([major, minor, patch]: [u32; 3]) -> String {
    format!("{major}.{minor}.{patch}")
}

/// The virtio-win build a driver version comes from: virtio-win 0.1.285's drivers are
/// `100.x.y.28500`, so the last number over 100.
pub fn driver_build(version: &str) -> Option<u32> {
    let last = version.rsplit('.').next()?;
    if last.is_empty() || last.len() > 9 || !last.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    last.parse::<u32>().ok().map(|n| n / 100)
}

/// The virtio drivers in a `guest-get-devices` reply.
pub fn parse_devices(reply: &Value) -> Vec<Driver> {
    let mut drivers: Vec<Driver> = reply
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_DEVICES)
        .filter(|device| {
            let id = device.get("id");
            id.and_then(|id| id.get("type")).and_then(Value::as_str) == Some("pci")
                && id
                    .and_then(|id| id.get("vendor-id"))
                    .and_then(Value::as_u64)
                    == Some(VIRTIO_VENDOR)
        })
        .filter_map(|device| {
            let text = |key: &str| device.get(key).and_then(Value::as_str).map(clean);
            let name = text("driver-name").filter(|name| !name.is_empty())?;
            let version = text("driver-version").unwrap_or_default();
            Some(Driver {
                build: driver_build(&version),
                name,
                version,
            })
        })
        .collect();
    drivers.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    drivers.dedup();
    drivers.truncate(MAX_DRIVERS);
    drivers
}

/// The marker files `install.sh` writes, Linux's first.
pub fn marker_paths() -> [String; 2] {
    let name = vm_core::branding::DIR_NAME;
    [
        format!("/var/lib/{name}/tools-version"),
        format!("/var/db/{name}/tools-version"),
    ]
}

/// Reads the start of `path` in the guest, up to `limit` bytes; `None` when it can't be
/// (missing, longer, or file access turned off in the agent).
pub(crate) fn read_small<S: Timed>(
    agent: &mut GuestAgent<S>,
    path: &str,
    limit: usize,
) -> Option<Vec<u8>> {
    let handle = agent
        .execute("guest-file-open", &json!({"path": path, "mode": "r"}))
        .ok()?
        .as_i64()?;
    let reply = agent.execute(
        "guest-file-read",
        &json!({"handle": handle, "count": limit}),
    );
    let _ = agent.execute("guest-file-close", &json!({"handle": handle}));
    let encoded = reply.ok()?.get("buf-b64")?.as_str()?.to_owned();
    // Base64 of `limit` bytes is about 4/3 as long.
    if encoded.len() > 4 * limit.max(1) {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

/// Asks the agent what is in place; only its version is required.
pub fn read<S: Timed>(agent: &mut GuestAgent<S>, windows: bool) -> Result<Seen, GaError> {
    let info = agent.info()?;
    let mut seen = Seen {
        agent_version: clean(&info.version),
        ..Seen::default()
    };
    if windows {
        if let Ok(reply) = agent.execute("guest-get-devices", &json!({})) {
            seen.drivers = parse_devices(&reply);
            seen.drivers_read = true;
        }
    } else {
        seen.marker = marker_paths().iter().find_map(|path| {
            let bytes = read_small(agent, path, MAX_MARKER)?;
            parse_version(std::str::from_utf8(&bytes).ok()?)
        });
    }
    Ok(seen)
}

/// What `seen` means for a guest (`windows` or not), against the virtio-win version on
/// the host, if any.
pub fn assess(seen: &Seen, windows: bool, virtio_win: Option<[u32; 3]>) -> Report {
    let mut report = Report {
        state: ToolsState::Installed,
        why: None,
        agent_version: Some(seen.agent_version.clone()).filter(|v| !v.is_empty()),
        drivers: seen.drivers.clone(),
        tools_version: seen.marker.map(version_text),
    };
    if windows {
        let oldest = seen.drivers.iter().filter_map(|d| d.build).min();
        match (oldest, virtio_win) {
            (Some(oldest), Some([0, 1, newest])) if oldest < newest => {
                report.state = ToolsState::Outdated;
                report.why = Some(format!(
                    "Some drivers come from virtio-win 0.1.{oldest}; this computer has 0.1.{newest}."
                ));
            }
            (None, _) if !seen.drivers_read => {
                report.why = Some(
                    "The guest agent answers, but doesn't list the guest's drivers, so their versions are unknown.".into(),
                );
            }
            _ => {}
        }
    } else {
        let ours = parse_version(TOOLS_VERSION);
        match (seen.marker, ours) {
            (Some(marker), Some(ours)) if marker < ours => {
                report.state = ToolsState::Outdated;
                report.why = Some(format!(
                    "The tools disk installed version {}; this version is {TOOLS_VERSION}.",
                    version_text(marker)
                ));
            }
            (None, _) => {
                report.why = Some(
                    "The guest agent answers; it wasn't installed from the tools disk.".into(),
                );
            }
            _ => {}
        }
    }
    report
}

#[cfg(test)]
mod tests;
