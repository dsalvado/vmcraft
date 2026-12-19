//! The OVF descriptor: its file references, disks, the one virtual system's operating
//! system and hardware items, and the vendor details vmcraft can use (firmware, Secure
//! Boot, TPM, MAC addresses). OVF 1.x and 2.0 are read alike: elements and attributes
//! are matched by local name, whatever their namespace prefix.

use roxmltree::{Document, Node, ParsingOptions};

use crate::OvfError;

/// The largest descriptor read.
pub const MAX_DESCRIPTOR: usize = 4 << 20;

/// The most XML nodes a descriptor may have.
const MAX_NODES: u32 = 200_000;

/// The most hardware items a virtual system may have.
const MAX_ITEMS: usize = 1000;

/// A file the package holds (`References/File`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRef {
    pub id: String,
    pub href: String,
    pub size: Option<u64>,
    /// `gzip` when the file is compressed inside the package.
    pub compression: Option<String>,
    /// Split into chunks (`chunkSize`).
    pub chunked: bool,
}

/// A virtual disk (`DiskSection/Disk`): from a file, or empty of `capacity_bytes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskDef {
    pub id: String,
    pub file_ref: Option<String>,
    pub capacity_bytes: u64,
    /// The disk format's URI, such as VMware's `...vmdk.html#streamOptimized`.
    pub format: Option<String>,
}

/// A hardware item (`Item`, or OVF 2.0's `StorageItem` and `EthernetPortItem`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Item {
    pub instance_id: String,
    /// The CIM resource type: 3 processors, 4 memory, 5 IDE, 6 SCSI, 10 Ethernet,
    /// 14 floppy, 15 and 16 CD/DVD, 17 disk, 20 other storage (SATA, NVMe), 21 serial
    /// port, 23 USB, 24 graphics, 35 sound.
    pub resource_type: u32,
    pub sub_type: Option<String>,
    pub name: String,
    pub quantity: Option<u64>,
    pub units: Option<String>,
    pub host_resource: Option<String>,
    pub parent: Option<String>,
    pub address_on_parent: Option<u32>,
    pub connection: Option<String>,
    pub address: Option<String>,
}

/// What the descriptor says of its one VM.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Envelope {
    pub name: String,
    /// The CIM operating system id (`OperatingSystemSection`'s `id`).
    pub os_id: Option<u32>,
    /// The writer's own OS name: VMware's `osType`, VirtualBox's `OSType`.
    pub os_type: Option<String>,
    pub os_description: Option<String>,
    pub annotation: Option<String>,
    pub files: Vec<FileRef>,
    pub disks: Vec<DiskDef>,
    pub items: Vec<Item>,
    pub efi: bool,
    pub secure_boot: bool,
    pub tpm: bool,
    /// VirtualBox's MAC addresses of its enabled adapters, in slot order (12 hex digits).
    pub vbox_macs: Vec<String>,
}

impl Envelope {
    /// The number of processors, when given.
    pub fn cpus(&self) -> Option<u64> {
        self.items
            .iter()
            .find(|i| i.resource_type == 3)
            .and_then(|i| i.quantity)
    }

    /// The memory in MiB, when given in units this reads.
    pub fn memory_mib(&self) -> Option<u64> {
        let item = self.items.iter().find(|i| i.resource_type == 4)?;
        let bytes = item
            .quantity?
            .checked_mul(unit_bytes(item.units.as_deref(), 1 << 20)?)?;
        Some(bytes >> 20)
    }

    pub fn file(&self, id: &str) -> Option<&FileRef> {
        self.files.iter().find(|f| f.id == id)
    }

    pub fn disk(&self, id: &str) -> Option<&DiskDef> {
        self.disks.iter().find(|d| d.id == id)
    }

    pub fn item(&self, instance_id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.instance_id == instance_id)
    }
}

/// The bytes in one of OVF's allocation units (`byte * 2^20`, `MegaBytes`, `GB` and the
/// like); `default` when none is given. `None` for units this doesn't know.
pub fn unit_bytes(units: Option<&str>, default: u64) -> Option<u64> {
    let Some(units) = units else {
        return Some(default);
    };
    let compact: String = units
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    match compact.as_str() {
        "" => Some(default),
        "byte" | "bytes" => Some(1),
        "kilobytes" | "kb" | "kib" => Some(1 << 10),
        "megabytes" | "mb" | "mib" => Some(1 << 20),
        "gigabytes" | "gb" | "gib" => Some(1 << 30),
        "terabytes" | "tb" | "tib" => Some(1 << 40),
        other => {
            let power = other.strip_prefix("byte*2^")?.parse::<u32>().ok()?;
            (power < 64).then(|| 1u64 << power)
        }
    }
}

/// Reads a descriptor.
pub fn parse(source: &str) -> Result<Envelope, OvfError> {
    if source.len() > MAX_DESCRIPTOR {
        return Err(OvfError::TooBig);
    }
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let doc =
        Document::parse_with_options(source, options).map_err(|e| OvfError::Xml(e.to_string()))?;
    let root = doc.root_element();
    if root.tag_name().name() != "Envelope" {
        return Err(OvfError::Damaged("it isn't an OVF envelope".into()));
    }
    let mut envelope = Envelope::default();
    if let Some(references) = child(root, "References") {
        for file in children(references, "File") {
            envelope.files.push(FileRef {
                id: required(file, "id")?,
                href: required(file, "href")?,
                size: attr(file, "size").and_then(|s| s.trim().parse().ok()),
                compression: attr(file, "compression")
                    .map(str::trim)
                    .filter(|c| !c.is_empty() && *c != "identity")
                    .map(str::to_owned),
                chunked: attr(file, "chunkSize").is_some(),
            });
        }
    }
    if let Some(section) = child(root, "DiskSection") {
        for disk in children(section, "Disk") {
            let id = required(disk, "diskId")?;
            let capacity = required(disk, "capacity")?;
            let units = attr(disk, "capacityAllocationUnits");
            let capacity_bytes = capacity
                .trim()
                .parse::<u64>()
                .ok()
                .zip(unit_bytes(units, 1))
                .and_then(|(n, unit)| n.checked_mul(unit))
                .ok_or_else(|| {
                    OvfError::Damaged(format!("disk {id}'s capacity {capacity:?} is unreadable"))
                })?;
            envelope.disks.push(DiskDef {
                file_ref: attr(disk, "fileRef").map(str::to_owned),
                format: attr(disk, "format").map(str::to_owned),
                id,
                capacity_bytes,
            });
        }
    }

    let systems: Vec<Node<'_, '_>> = children(root, "VirtualSystem").collect();
    let system = match systems.as_slice() {
        [one] => *one,
        [] => {
            let count = root
                .descendants()
                .filter(|n| n.tag_name().name() == "VirtualSystem")
                .count();
            return Err(if count > 1 {
                OvfError::Collection(count)
            } else {
                OvfError::Damaged("it describes no VM".into())
            });
        }
        many => return Err(OvfError::Collection(many.len())),
    };
    envelope.name = child(system, "Name")
        .and_then(text)
        .or_else(|| attr(system, "id").map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("Imported VM")
        .to_owned();
    if let Some(os) = child(system, "OperatingSystemSection") {
        envelope.os_id = attr(os, "id").and_then(|id| id.trim().parse().ok());
        envelope.os_type = attr(os, "osType")
            .map(str::trim)
            .or_else(|| child(os, "OSType").and_then(text))
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        envelope.os_description = child(os, "Description").and_then(text).map(str::to_owned);
    }
    envelope.annotation = child(system, "AnnotationSection")
        .and_then(|section| child(section, "Annotation"))
        .and_then(text)
        .map(str::to_owned);
    let hardware = child(system, "VirtualHardwareSection")
        .ok_or_else(|| OvfError::Damaged("it has no hardware section".into()))?;
    for node in hardware.children().filter(|n| {
        matches!(
            n.tag_name().name(),
            "Item" | "StorageItem" | "EthernetPortItem"
        )
    }) {
        if envelope.items.len() >= MAX_ITEMS {
            return Err(OvfError::Damaged("it has too many hardware items".into()));
        }
        envelope.items.push(item(node)?);
    }
    // VMware's settings: `<vmw:Config vmw:key="firmware" vmw:value="efi"/>`.
    for config in children(hardware, "Config") {
        let value = attr(config, "value").unwrap_or("").trim();
        match attr(config, "key").unwrap_or("").trim() {
            "firmware" => envelope.efi = value.eq_ignore_ascii_case("efi"),
            "uefi.secureBoot.enabled" => envelope.secure_boot = value == "true",
            _ => {}
        }
    }
    // VirtualBox's own section: `<vbox:Machine>` with its firmware, TPM and adapters.
    if let Some(machine) = system
        .descendants()
        .find(|n| n.tag_name().name() == "Machine")
        && let Some(hardware) = child(machine, "Hardware")
    {
        if let Some(firmware) = child(hardware, "Firmware") {
            envelope.efi |= attr(firmware, "type").is_some_and(|t| t.starts_with("EFI"));
        }
        if let Some(tpm) = child(hardware, "TrustedPlatformModule") {
            envelope.tpm = attr(tpm, "type").is_some_and(|t| !t.eq_ignore_ascii_case("none"));
        }
        if let Some(nvram) = child(hardware, "NVRAM")
            .or_else(|| child(hardware, "BIOS"))
            .and_then(|n| {
                n.descendants()
                    .find(|n| n.tag_name().name() == "SecureBoot")
            })
        {
            envelope.secure_boot |= attr(nvram, "enabled") == Some("true");
        }
        if let Some(network) = child(hardware, "Network") {
            let mut adapters: Vec<(u32, String)> = children(network, "Adapter")
                .filter(|a| attr(*a, "enabled") == Some("true"))
                .filter_map(|a| {
                    let slot = attr(a, "slot")?.trim().parse().ok()?;
                    Some((slot, attr(a, "MACAddress")?.trim().to_owned()))
                })
                .collect();
            adapters.sort();
            envelope.vbox_macs = adapters.into_iter().map(|(_, mac)| mac).collect();
        }
    }
    Ok(envelope)
}

fn item(node: Node<'_, '_>) -> Result<Item, OvfError> {
    let field = |name: &str| child(node, name).and_then(text).map(str::to_owned);
    let resource_type = field("ResourceType")
        .and_then(|t| t.parse().ok())
        .ok_or_else(|| OvfError::Damaged("a hardware item has no resource type".into()))?;
    Ok(Item {
        instance_id: field("InstanceID").unwrap_or_default(),
        resource_type,
        sub_type: field("ResourceSubType"),
        name: field("ElementName")
            .or_else(|| field("Caption"))
            .unwrap_or_default(),
        quantity: field("VirtualQuantity").and_then(|q| q.parse().ok()),
        units: field("AllocationUnits"),
        host_resource: field("HostResource"),
        parent: field("Parent"),
        address_on_parent: field("AddressOnParent").and_then(|a| a.parse().ok()),
        connection: field("Connection"),
        address: field("Address"),
    })
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.tag_name().name() == name)
}

fn children<'a, 'i: 'a>(
    node: Node<'a, 'i>,
    name: &'a str,
) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    node.children().filter(move |n| n.tag_name().name() == name)
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

fn required(node: Node<'_, '_>, name: &str) -> Result<String, OvfError> {
    attr(node, name)
        .map(str::to_owned)
        .ok_or_else(|| OvfError::Damaged(format!("a {} has no {name}", node.tag_name().name())))
}

fn text<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.text().map(str::trim).filter(|t| !t.is_empty())
}

#[cfg(test)]
mod tests;
