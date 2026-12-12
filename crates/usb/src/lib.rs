//! The host's USB devices, read from sysfs (`/sys/bus/usb/devices`) in Rust: no libusb
//! (LGPL), no libudev.
//!
//! Each device folder is named by its port (`1-4.4.3`: bus 1, then the hub ports down to
//! it); interfaces (`1-4:1.0`) and root hubs (`usb1`) are other entries. Everything read
//! is hostile, as a device chooses its own strings: each file is capped at [`MAX_FILE`]
//! bytes, ids must be four hex digits, numbers must parse, and names are cleaned of
//! control characters and shortened. A device that can't be read whole is left out.
//!
//! Hubs are left out too: a VM is given the devices on them, never a hub itself.
//!
//! Devices plugged in and out are heard from the kernel's uevents ([`uevent`]).

use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// The most bytes read from one sysfs file.
pub const MAX_FILE: u64 = 512;
/// The longest name or serial kept, in characters.
pub const MAX_TEXT: usize = 126;
/// The most entries looked at in the devices folder.
pub const MAX_ENTRIES: usize = 4096;

/// The USB class code of hubs.
const HUB_CLASS: u8 = 0x09;

/// What a device is, from its own or its interfaces' class codes: enough to name an
/// unnamed device and to warn before taking the host's keyboard away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Audio,
    Communications,
    Input,
    Printer,
    Storage,
    SmartCard,
    Video,
    Wireless,
    Other,
}

impl Kind {
    /// The kind of USB class `class` (the device's or an interface's).
    pub fn of_class(class: u8) -> Self {
        match class {
            0x01 => Self::Audio,
            0x02 | 0x0a => Self::Communications,
            0x03 => Self::Input,
            0x07 => Self::Printer,
            0x08 => Self::Storage,
            0x0b => Self::SmartCard,
            0x0e => Self::Video,
            0xe0 => Self::Wireless,
            _ => Self::Other,
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Audio => "audio device",
            Self::Communications => "communications device",
            Self::Input => "input device",
            Self::Printer => "printer",
            Self::Storage => "storage device",
            Self::SmartCard => "smart card reader",
            Self::Video => "camera",
            Self::Wireless => "wireless adapter",
            Self::Other => "device",
        }
    }
}

/// One USB device of the host.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Device {
    /// Its port, as sysfs names it (`1-4.4.3`): stays the same while it stays plugged
    /// in the same place.
    pub port: String,
    pub bus: u16,
    /// Its address on the bus; a new one each time it is plugged in.
    pub address: u16,
    /// Vendor and product ids, four lowercase hex digits each.
    pub vendor: String,
    pub product: String,
    /// What it calls itself, if anything.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// Its speed in Mbit/s, as the kernel says (1.5, 12, 480, 5000, ...).
    pub speed_mbps: f64,
    /// Its kinds, from its interfaces (a headset is audio and input), each once.
    pub kinds: Vec<Kind>,
}

impl Device {
    /// A name to show: its own, else its manufacturer's and kind, else its kind and ids.
    pub fn display_name(&self) -> String {
        let kind = self
            .kinds
            .iter()
            .find(|k| **k != Kind::Other)
            .copied()
            .unwrap_or(Kind::Other)
            .noun();
        match (&self.manufacturer, &self.product_name) {
            (Some(maker), Some(name))
                if !name.to_lowercase().starts_with(&maker.to_lowercase()) =>
            {
                format!("{maker} {name}")
            }
            (_, Some(name)) => name.clone(),
            (Some(maker), None) => format!("{maker} {kind}"),
            (None, None) => format!("USB {kind} {}:{}", self.vendor, self.product),
        }
    }

    /// Its node in `/dev/bus/usb`, which opening it for a VM needs.
    pub fn node(&self) -> PathBuf {
        PathBuf::from(format!("/dev/bus/usb/{:03}/{:03}", self.bus, self.address))
    }

    /// The USB speed name of [`Device::speed_mbps`].
    pub fn speed_name(&self) -> &'static str {
        match self.speed_mbps {
            s if s <= 1.5 => "low",
            s if s <= 12.0 => "full",
            s if s <= 480.0 => "high",
            s if s <= 5000.0 => "super",
            _ => "super-plus",
        }
    }
}

/// Whether `name` is a device folder's name: `<bus>-<port>[.<port>...]`, all digits.
pub fn is_device_name(name: &str) -> bool {
    let Some((bus, ports)) = name.split_once('-') else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit());
    digits(bus) && name.len() <= 64 && ports.split('.').all(digits)
}

/// Reads a sysfs file, capped and trimmed; `None` when missing, unreadable or empty.
fn read(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let cleaned: String = text
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect();
    let cleaned = cleaned.trim().to_owned();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Four hex digits, lowercased.
fn hex_id(text: &str) -> Option<String> {
    (text.len() == 4 && text.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| text.to_ascii_lowercase())
}

/// Two hex digits, as a class code.
fn class(text: &str) -> Option<u8> {
    (text.len() == 2)
        .then(|| u8::from_str_radix(text, 16).ok())
        .flatten()
}

/// The device in folder `dir` (named `name`), or `None` when it is a hub or can't be
/// read whole.
fn device(dir: &Path, name: &str) -> Option<Device> {
    let field = |file: &str| read(&dir.join(file));
    let own_class = class(&field("bDeviceClass")?)?;
    if own_class == HUB_CLASS {
        return None;
    }
    let speed_mbps: f64 = field("speed")?.parse().ok()?;
    if !speed_mbps.is_finite() || speed_mbps <= 0.0 {
        return None;
    }
    let mut kinds: Vec<Kind> = interface_classes(dir, name)
        .into_iter()
        .chain((own_class != 0 && own_class != 0xef).then_some(own_class))
        .map(Kind::of_class)
        .collect();
    kinds.sort();
    kinds.dedup();
    if kinds.len() > 1 {
        kinds.retain(|k| *k != Kind::Other);
    }
    if kinds.is_empty() {
        kinds.push(Kind::Other);
    }
    Some(Device {
        port: name.to_owned(),
        bus: field("busnum")?.parse().ok()?,
        address: field("devnum")?.parse().ok()?,
        vendor: hex_id(&field("idVendor")?)?,
        product: hex_id(&field("idProduct")?)?,
        manufacturer: field("manufacturer"),
        product_name: field("product"),
        serial: field("serial").filter(|s| s.chars().all(|c| c.is_ascii_graphic())),
        speed_mbps,
        kinds,
    })
}

/// The class codes of `name`'s interfaces: its subfolders `<name>:<config>.<n>`.
fn interface_classes(dir: &Path, name: &str) -> Vec<u8> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let prefix = format!("{name}:");
    entries
        .take(64)
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(&prefix))
        })
        .filter_map(|entry| class(&read(&entry.path().join("bInterfaceClass"))?))
        .collect()
}

/// The host's USB devices under sysfs at `sysfs` (`/sys` on a real host), hubs left
/// out, by bus and port. A missing folder (no USB, or not Linux) is no devices.
pub fn list(sysfs: &Path) -> Vec<Device> {
    let Ok(entries) = std::fs::read_dir(devices_folder(sysfs)) else {
        return Vec::new();
    };
    let mut devices: Vec<Device> = entries
        .take(MAX_ENTRIES)
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            is_device_name(&name)
                .then(|| device(&entry.path(), &name))
                .flatten()
        })
        .collect();
    devices.sort_by_key(|d| port_key(&d.port));
    devices
}

/// The device plugged in at `port` (`1-4.4.3`) under sysfs at `sysfs`, or `None` when
/// the name isn't a device folder's, nothing is there, or it is a hub.
pub fn at(sysfs: &Path, port: &str) -> Option<Device> {
    if !is_device_name(port) {
        return None;
    }
    device(&devices_folder(sysfs).join(port), port)
}

/// Whether the kernel is done with the device just plugged in at `port`: it has
/// interfaces and each has a driver (its `driver` link). Until then a driver may still
/// bind (a module being loaded for it) after a VM was given the device, so the host and
/// the VM would both use it. A device that is gone, or a bad name, is settled: there is
/// nothing to wait for. Interfaces no driver wants stay unsettled, so callers wait only
/// so long.
pub fn settled(sysfs: &Path, port: &str) -> bool {
    if !is_device_name(port) {
        return true;
    }
    let dir = devices_folder(sysfs).join(port);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return true;
    };
    let prefix = format!("{port}:");
    let mut interfaces = 0;
    for entry in entries.take(MAX_ENTRIES).flatten() {
        let named = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(&prefix));
        if !named {
            continue;
        }
        interfaces += 1;
        if std::fs::symlink_metadata(entry.path().join("driver")).is_err() {
            return false;
        }
    }
    interfaces > 0
}

/// The major and minor numbers of the device node of the device at `port` (its `dev`
/// file, `189:6`), so the node opened can be checked to be that device.
pub fn device_numbers(sysfs: &Path, port: &str) -> Option<(u32, u32)> {
    if !is_device_name(port) {
        return None;
    }
    let text = read(&devices_folder(sysfs).join(port).join("dev"))?;
    let (major, minor) = text.split_once(':')?;
    let number = |s: &str| {
        (!s.is_empty() && s.len() <= 10 && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    Some((number(major)?, number(minor)?))
}

fn devices_folder(sysfs: &Path) -> PathBuf {
    sysfs.join("bus").join("usb").join("devices")
}

/// `1-4.10` sorts after `1-4.9`.
fn port_key(port: &str) -> Vec<u32> {
    port.split(['-', '.'])
        .map(|n| n.parse().unwrap_or(u32::MAX))
        .collect()
}

pub mod uevent;

#[cfg(test)]
mod tests;
