//! A VM folder another program keeps (M7.5b): its `.vmx` configuration, read into
//! settings and devices.
//!
//! A `.vmx` is text, one `key = "value"` per line, keys in any case. Inside a value, `|`
//! and two hex digits stand for one byte (`|22` a quote, `|0A` a line break). The
//! snapshot list beside it (`.vmsd`) has the same form. Every byte is hostile: the file
//! is capped in size, lines and value length, keys are kept only when plain, and every
//! device number is bounded, so a damaged or crafted file is read into something
//! bounded or refused, never trusted.

use std::collections::BTreeMap;

use crate::OvfError;

/// The largest `.vmx` (or `.vmsd`) read.
pub const MAX_VMX: usize = 1 << 20;
/// The most lines read.
const MAX_LINES: usize = 20_000;
/// The longest key kept.
const MAX_KEY: usize = 128;
/// The longest value kept, after decoding.
const MAX_VALUE: usize = 64 * 1024;
/// The highest controller number read for each kind (`scsi0` to `scsi3`).
const MAX_CONTROLLER: u32 = 3;
/// The highest unit read on a controller.
const MAX_UNIT: u32 = 64;
/// The highest adapter number read (`ethernet0` to `ethernet9`).
const MAX_ETHERNET: u32 = 9;
/// The most devices listed of each kind.
const MAX_DEVICES: usize = 64;

/// The settings of a `.vmx` (or `.vmsd`), keys lowercased.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Vmx {
    values: BTreeMap<String, String>,
}

/// The kind of controller a device is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bus {
    Nvme,
    Scsi,
    Sata,
    Ide,
}

impl Bus {
    fn prefix(self) -> &'static str {
        match self {
            Self::Nvme => "nvme",
            Self::Scsi => "scsi",
            Self::Sata => "sata",
            Self::Ide => "ide",
        }
    }
}

/// What a storage device is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceKind {
    /// A virtual disk in a VMDK file.
    Disk,
    /// A CD/DVD drive with a disc image.
    CdImage,
    /// A CD/DVD drive on one of the host's drives.
    CdHost,
    /// Anything else (a host's physical disk, a SCSI pass-through), by its type.
    Other(String),
}

/// A storage device: a disk or a CD/DVD drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub bus: Bus,
    pub controller: u32,
    pub unit: u32,
    pub kind: DeviceKind,
    /// The file it reads, as the `.vmx` names it.
    pub file: Option<String>,
    /// The controller's model (`lsilogic`, `lsisas1068`, `pvscsi`, `buslogic`), for
    /// SCSI controllers that name one.
    pub controller_model: Option<String>,
}

impl Device {
    /// Where it is, as the `.vmx` names it: `scsi0:0`.
    pub fn slot(&self) -> String {
        format!("{}{}:{}", self.bus.prefix(), self.controller, self.unit)
    }
}

/// A network adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ethernet {
    pub index: u32,
    /// `e1000`, `e1000e`, `vmxnet3`, `vlance`; absent in very old files.
    pub model: Option<String>,
    /// Its MAC address as written (a static one, else the generated one).
    pub mac: Option<String>,
    /// `nat`, `bridged`, `hostonly`, `custom`.
    pub connection: Option<String>,
}

/// Decodes a value's `|XX` escapes; a `|` not followed by two hex digits stays.
fn decode(raw: &str) -> String {
    let mut bytes = Vec::with_capacity(raw.len());
    let source = raw.as_bytes();
    let mut at = 0;
    while let Some(&byte) = source.get(at) {
        if byte == b'|'
            && let Some(hex) = source.get(at + 1..at + 3)
            && let Ok(text) = std::str::from_utf8(hex)
            && let Ok(value) = u8::from_str_radix(text, 16)
        {
            bytes.push(value);
            at += 3;
            continue;
        }
        bytes.push(byte);
        at += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Whether `key` is one kept: letters, digits and `.:_-[]` only.
fn plain_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".:_-[]".contains(&b))
}

/// Reads a `.vmx` or `.vmsd`. Lines that aren't settings are skipped; a file too large,
/// with too many lines, or with no setting at all is refused.
pub fn parse(bytes: &[u8]) -> Result<Vmx, OvfError> {
    if bytes.len() > MAX_VMX {
        return Err(OvfError::Vmx(format!(
            "it is larger than {} MiB",
            MAX_VMX >> 20
        )));
    }
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut values = BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        if n >= MAX_LINES {
            return Err(OvfError::Vmx(format!("it has more than {MAX_LINES} lines")));
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if !plain_key(&key) {
            continue;
        }
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        let value = decode(value);
        if value.len() > MAX_VALUE {
            return Err(OvfError::Vmx(format!("its setting {key} is too long")));
        }
        values.insert(key, value);
    }
    if values.is_empty() {
        return Err(OvfError::Vmx("it has no settings".into()));
    }
    Ok(Vmx { values })
}

/// A device slot key's parts: `scsi0:1.filename` is (Scsi, 0, 1, "filename").
fn slot_of(key: &str) -> Option<(Bus, u32, u32, &str)> {
    let (slot, field) = key.split_once('.')?;
    let (controller, unit) = slot.split_once(':')?;
    let bus = [Bus::Nvme, Bus::Scsi, Bus::Sata, Bus::Ide]
        .into_iter()
        .find(|bus| controller.starts_with(bus.prefix()))?;
    let number = controller.get(bus.prefix().len()..)?;
    let small = |text: &str, max: u32| {
        (!text.is_empty() && text.len() <= 3 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u32>().ok())
            .flatten()
            .filter(|n| *n <= max)
    };
    Some((
        bus,
        small(number, MAX_CONTROLLER)?,
        small(unit, MAX_UNIT)?,
        field,
    ))
}

impl Vmx {
    /// A setting's value, by key in any case.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values
            .get(&key.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// A TRUE or FALSE setting.
    pub fn flag(&self, key: &str) -> Option<bool> {
        match self.get(key)?.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" => Some(true),
            "false" | "no" | "0" => Some(false),
            _ => None,
        }
    }

    /// A whole-number setting.
    pub fn number(&self, key: &str) -> Option<u64> {
        let text = self.get(key)?.trim();
        (!text.is_empty() && text.len() <= 20 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse().ok())
            .flatten()
    }

    /// Whether `device` (`sound`, `serial0`) is present.
    pub fn present(&self, device: &str) -> bool {
        self.flag(&format!("{device}.present")) == Some(true)
    }

    /// Whether any key starts with `prefix`.
    pub fn any_key(&self, prefix: &str) -> bool {
        let prefix = prefix.to_ascii_lowercase();
        self.values
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(key, _)| key.starts_with(&prefix))
    }

    /// The disks and CD/DVD drives that are present, on controllers that are present,
    /// NVMe first, then SCSI, SATA and IDE, each by controller and unit.
    pub fn devices(&self) -> Vec<Device> {
        let mut slots: Vec<(Bus, u32, u32)> = self
            .values
            .keys()
            .filter_map(|key| slot_of(key))
            .filter(|(_, _, _, field)| *field == "present")
            .map(|(bus, controller, unit, _)| (bus, controller, unit))
            .collect();
        slots.sort_unstable();
        slots.dedup();
        slots
            .into_iter()
            .filter(|(bus, controller, unit)| {
                let name = format!("{}{controller}", bus.prefix());
                // IDE controllers have no present flag of their own.
                (*bus == Bus::Ide || self.present(&name)) && self.present(&format!("{name}:{unit}"))
            })
            .take(MAX_DEVICES)
            .map(|(bus, controller, unit)| {
                let slot = format!("{}{controller}:{unit}", bus.prefix());
                let device_type = self
                    .get(&format!("{slot}.devicetype"))
                    .map(str::to_ascii_lowercase);
                let kind = match device_type.as_deref() {
                    None | Some("disk" | "scsi-harddisk" | "ata-harddisk" | "nvme-harddisk") => {
                        DeviceKind::Disk
                    }
                    Some("cdrom-image") => DeviceKind::CdImage,
                    Some("cdrom-raw" | "atapi-cdrom" | "scsi-cdrom") => DeviceKind::CdHost,
                    Some(other) => DeviceKind::Other(other.chars().take(40).collect()),
                };
                Device {
                    bus,
                    controller,
                    unit,
                    kind,
                    file: self
                        .get(&format!("{slot}.filename"))
                        .filter(|f| !f.is_empty())
                        .map(str::to_owned),
                    controller_model: (bus == Bus::Scsi)
                        .then(|| self.get(&format!("scsi{controller}.virtualdev")))
                        .flatten()
                        .map(|m| m.trim().to_ascii_lowercase().chars().take(40).collect()),
                }
            })
            .collect()
    }

    /// The network adapters that are present, by number.
    pub fn ethernets(&self) -> Vec<Ethernet> {
        (0..=MAX_ETHERNET)
            .filter(|n| self.present(&format!("ethernet{n}")))
            .map(|index| {
                let field = |name: &str| {
                    self.get(&format!("ethernet{index}.{name}"))
                        .filter(|v| !v.is_empty())
                        .map(|v| v.chars().take(64).collect::<String>())
                };
                let fixed = matches!(
                    field("addresstype")
                        .map(|t| t.to_ascii_lowercase())
                        .as_deref(),
                    Some("static")
                );
                Ethernet {
                    index,
                    model: field("virtualdev").map(|m| m.to_ascii_lowercase()),
                    mac: if fixed {
                        field("address").or_else(|| field("generatedaddress"))
                    } else {
                        field("generatedaddress").or_else(|| field("address"))
                    },
                    connection: field("connectiontype").map(|c| c.to_ascii_lowercase()),
                }
            })
            .collect()
    }

    /// The shared folders it names (`sharedFolderN`), however many.
    pub fn shared_folders(&self) -> usize {
        (0..MAX_DEVICES)
            .filter(|n| self.get(&format!("sharedfolder{n}.hostpath")).is_some())
            .count()
    }
}

#[cfg(test)]
mod tests;
