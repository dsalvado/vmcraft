//! Writing an OVF package for other VM software (M7.6): the descriptor (OVF 1.0, the
//! form every program reads), its manifest of SHA-256 checksums, and the OVA that holds
//! them with the disks, the descriptor first and the manifest right after it.
//!
//! The descriptor uses only what other programs import: one SATA controller (named as
//! both common importers read it) holding every disk and the CD/DVD drive, E1000
//! adapters on one network, and firmware as an optional setting. Each `rasd` element is
//! written in alphabetical order, as the CIM schema has it and strict readers expect.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use package::ustar::{self, BLOCK};
use ring::digest;

use crate::{OvfError, io, plain_name};

/// How every disk is stored: a stream-optimized VMDK, as qemu-img writes it.
pub const STREAM_OPTIMIZED: &str =
    "http://www.vmware.com/interfaces/specifications/vmdk.html#streamOptimized";

/// The name of the one network the adapters connect to.
pub const NETWORK: &str = "NAT";

/// The guest OS as the descriptor names it: the CIM id every reader takes, a
/// description, and the identifiers the two common importers read first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Os {
    pub cim_id: u32,
    pub description: String,
    /// Read by importers that know the `vmw` namespace's `osType`.
    pub vmw_type: String,
    /// Read by importers that know the `vbox` namespace's `OSType`.
    pub vbox_type: String,
}

/// A disk in the package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutDisk {
    /// The VMDK's file name in the package.
    pub href: String,
    /// The VMDK file's size.
    pub file_size: u64,
    /// The disk's size as the guest sees it.
    pub capacity_bytes: u64,
}

/// The VM a descriptor describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub name: String,
    pub annotation: Option<String>,
    pub os: Os,
    pub cpus: u32,
    pub memory_mib: u64,
    pub efi: bool,
    pub secure_boot: bool,
    pub disks: Vec<OutDisk>,
    /// Whether the VM has a CD/DVD drive (always empty in the package).
    pub cdrom: bool,
    /// Each adapter's MAC address, `aa:bb:cc:dd:ee:ff`.
    pub nics: Vec<String>,
}

/// Escapes text for an XML element or a quoted attribute.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 can't hold most control characters at all.
            c if c.is_control() && !matches!(c, '\n' | '\t') => {}
            c => out.push(c),
        }
    }
    out
}

/// One hardware item: its `rasd` elements, which are sorted here.
struct Item(Vec<(&'static str, String)>);

impl Item {
    fn write(mut self, out: &mut String) {
        self.0.sort_by_key(|(name, _)| *name);
        out.push_str("      <Item>\n");
        for (name, value) in self.0 {
            let _ = writeln!(out, "        <rasd:{name}>{}</rasd:{name}>", escape(&value));
        }
        out.push_str("      </Item>\n");
    }
}

/// The descriptor's XML. Disk file names must be plain names.
pub fn descriptor(d: &Descriptor) -> Result<String, OvfError> {
    for disk in &d.disks {
        if !plain_name(&disk.href) {
            return Err(OvfError::Damaged(format!(
                "{:?} can't be a file name in a package",
                disk.href
            )));
        }
    }
    let name = escape(&d.name);
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(concat!(
        "<Envelope ovf:version=\"1.0\" xml:lang=\"en-US\"",
        " xmlns=\"http://schemas.dmtf.org/ovf/envelope/1\"",
        " xmlns:ovf=\"http://schemas.dmtf.org/ovf/envelope/1\"",
        " xmlns:rasd=\"http://schemas.dmtf.org/wbem/wscim/1/cim-schema/2/CIM_ResourceAllocationSettingData\"",
        " xmlns:vssd=\"http://schemas.dmtf.org/wbem/wscim/1/cim-schema/2/CIM_VirtualSystemSettingData\"",
        " xmlns:vmw=\"http://www.vmware.com/schema/ovf\"",
        " xmlns:vbox=\"http://www.virtualbox.org/ovf/machine\"",
        " xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n"
    ));
    out.push_str("  <References>\n");
    for (n, disk) in d.disks.iter().enumerate() {
        let _ = writeln!(
            out,
            "    <File ovf:href=\"{}\" ovf:id=\"file{}\" ovf:size=\"{}\"/>",
            escape(&disk.href),
            n + 1,
            disk.file_size
        );
    }
    out.push_str("  </References>\n");
    if !d.disks.is_empty() {
        out.push_str("  <DiskSection>\n    <Info>The virtual disks</Info>\n");
        for (n, disk) in d.disks.iter().enumerate() {
            let _ = writeln!(
                out,
                "    <Disk ovf:capacity=\"{}\" ovf:diskId=\"vmdisk{n1}\" ovf:fileRef=\"file{n1}\" ovf:format=\"{STREAM_OPTIMIZED}\"/>",
                disk.capacity_bytes,
                n1 = n + 1
            );
        }
        out.push_str("  </DiskSection>\n");
    }
    if !d.nics.is_empty() {
        let _ = write!(
            out,
            "  <NetworkSection>\n    <Info>The networks the adapters connect to</Info>\n    <Network ovf:name=\"{NETWORK}\">\n      <Description>The network the VM's adapters connect to</Description>\n    </Network>\n  </NetworkSection>\n"
        );
    }
    let _ = writeln!(out, "  <VirtualSystem ovf:id=\"{name}\">");
    out.push_str("    <Info>A virtual machine</Info>\n");
    let _ = writeln!(out, "    <Name>{name}</Name>");
    if let Some(annotation) = d.annotation.as_deref().filter(|a| !a.trim().is_empty()) {
        let _ = writeln!(
            out,
            "    <AnnotationSection>\n      <Info>A description of the VM</Info>\n      <Annotation>{}</Annotation>\n    </AnnotationSection>",
            escape(annotation)
        );
    }
    let _ = writeln!(
        out,
        "    <OperatingSystemSection ovf:id=\"{}\" vmw:osType=\"{}\">\n      <Info>The guest operating system</Info>\n      <Description>{}</Description>\n      <vbox:OSType ovf:required=\"false\">{}</vbox:OSType>\n    </OperatingSystemSection>",
        d.os.cim_id,
        escape(&d.os.vmw_type),
        escape(&d.os.description),
        escape(&d.os.vbox_type)
    );
    out.push_str("    <VirtualHardwareSection>\n      <Info>The virtual hardware</Info>\n");
    let _ = writeln!(
        out,
        "      <System>\n        <vssd:ElementName>Virtual Hardware Family</vssd:ElementName>\n        <vssd:InstanceID>0</vssd:InstanceID>\n        <vssd:VirtualSystemIdentifier>{name}</vssd:VirtualSystemIdentifier>\n        <vssd:VirtualSystemType>vmx-10</vssd:VirtualSystemType>\n      </System>"
    );
    let mut id = 0u32;
    let mut next = || {
        id += 1;
        id.to_string()
    };
    let plural = if d.cpus == 1 { "" } else { "s" };
    Item(vec![
        ("AllocationUnits", "hertz * 10^6".into()),
        ("Description", "Number of virtual CPUs".into()),
        ("ElementName", format!("{} virtual CPU{plural}", d.cpus)),
        ("InstanceID", next()),
        ("ResourceType", "3".into()),
        ("VirtualQuantity", d.cpus.to_string()),
    ])
    .write(&mut out);
    Item(vec![
        ("AllocationUnits", "byte * 2^20".into()),
        ("Description", "Memory size".into()),
        ("ElementName", format!("{} MB of memory", d.memory_mib)),
        ("InstanceID", next()),
        ("ResourceType", "4".into()),
        ("VirtualQuantity", d.memory_mib.to_string()),
    ])
    .write(&mut out);
    if !d.disks.is_empty() || d.cdrom {
        let controller = next();
        Item(vec![
            ("Address", "0".into()),
            ("Description", "SATA controller".into()),
            ("ElementName", "SATA controller 0".into()),
            ("InstanceID", controller.clone()),
            ("ResourceSubType", "vmware.sata.ahci".into()),
            ("ResourceType", "20".into()),
        ])
        .write(&mut out);
        let mut port = 0u32;
        for n in 1..=d.disks.len() {
            Item(vec![
                ("AddressOnParent", port.to_string()),
                ("ElementName", format!("Hard disk {n}")),
                ("HostResource", format!("ovf:/disk/vmdisk{n}")),
                ("InstanceID", next()),
                ("Parent", controller.clone()),
                ("ResourceType", "17".into()),
            ])
            .write(&mut out);
            port += 1;
        }
        if d.cdrom {
            Item(vec![
                ("AddressOnParent", port.to_string()),
                ("AutomaticAllocation", "false".into()),
                ("ElementName", "CD/DVD drive 1".into()),
                ("InstanceID", next()),
                ("Parent", controller),
                ("ResourceType", "15".into()),
            ])
            .write(&mut out);
        }
    }
    for (n, mac) in d.nics.iter().enumerate() {
        Item(vec![
            ("Address", mac.clone()),
            ("AutomaticAllocation", "true".into()),
            ("Connection", NETWORK.into()),
            (
                "Description",
                format!("E1000 ethernet adapter on {NETWORK}"),
            ),
            ("ElementName", format!("Network adapter {}", n + 1)),
            ("InstanceID", next()),
            ("ResourceSubType", "E1000".into()),
            ("ResourceType", "10".into()),
        ])
        .write(&mut out);
    }
    if d.efi {
        out.push_str(
            "      <vmw:Config ovf:required=\"false\" vmw:key=\"firmware\" vmw:value=\"efi\"/>\n",
        );
        if d.secure_boot {
            out.push_str("      <vmw:Config ovf:required=\"false\" vmw:key=\"uefi.secureBoot.enabled\" vmw:value=\"true\"/>\n");
        }
    }
    out.push_str("    </VirtualHardwareSection>\n  </VirtualSystem>\n</Envelope>\n");
    Ok(out)
}

/// A manifest of `files` (name and SHA-256, lowercase hex), one `SHA256(name)= hex` line
/// each.
pub fn manifest(files: &[(String, String)]) -> String {
    files
        .iter()
        .map(|(name, sum)| format!("SHA256({name})= {sum}\n"))
        .collect()
}

const CHUNK: usize = 1 << 20;

/// The SHA-256 of the file at `path`, lowercase hex, reporting each chunk's length to
/// `progress`, which returns false to cancel.
pub fn sha256_file(path: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<String, OvfError> {
    let file = File::open(path).map_err(io(|| path.display().to_string()))?;
    let mut input = BufReader::with_capacity(CHUNK, file);
    let mut context = digest::Context::new(&digest::SHA256);
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let read = input
            .read(&mut buffer)
            .map_err(io(|| path.display().to_string()))?;
        if read == 0 {
            break;
        }
        let part = buffer.get(..read).unwrap_or_default();
        context.update(part);
        if !progress(read as u64) {
            return Err(OvfError::Cancelled);
        }
    }
    Ok(context
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// One file of an OVA being written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packed {
    Text {
        name: String,
        text: String,
    },
    File {
        name: String,
        path: std::path::PathBuf,
    },
}

impl Packed {
    fn name(&self) -> &str {
        match self {
            Self::Text { name, .. } | Self::File { name, .. } => name,
        }
    }
}

/// Writes the OVA `out` (which must not exist) holding `files` in order, the descriptor
/// first. It is written beside `out` under a hidden name and renamed into place once
/// whole and synced, so `out` never holds half an OVA. Each file's copied bytes are
/// reported to `progress`, which returns false to cancel.
pub fn pack(
    out: &Path,
    files: &[Packed],
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<(), OvfError> {
    if out.symlink_metadata().is_ok() {
        return Err(OvfError::Damaged(format!(
            "{} exists already",
            out.display()
        )));
    }
    if !files.first().is_some_and(|f| f.name().ends_with(".ovf")) {
        return Err(OvfError::Damaged(
            "an OVA starts with its descriptor".into(),
        ));
    }
    for file in files {
        if !plain_name(file.name()) || file.name().len() >= 100 {
            return Err(OvfError::Damaged(format!(
                "{:?} can't be a file name in an OVA",
                file.name()
            )));
        }
    }
    let name = out
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| OvfError::Damaged("the OVA needs a file name".into()))?;
    let partial = out.with_file_name(format!(".{name}.partial"));
    let written = write_tar(&partial, files, progress).and_then(|()| {
        if out.symlink_metadata().is_ok() {
            return Err(OvfError::Damaged(format!(
                "{} exists already",
                out.display()
            )));
        }
        fs::rename(&partial, out).map_err(io(|| out.display().to_string()))
    });
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    written
}

fn write_tar(
    partial: &Path,
    files: &[Packed],
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<(), OvfError> {
    let shown = || partial.display().to_string();
    let file = File::options()
        .write(true)
        .create_new(true)
        .open(partial)
        .map_err(io(shown))?;
    let mut tar = BufWriter::with_capacity(CHUNK, file);
    let mut buffer = vec![0u8; CHUNK];
    for packed in files {
        let header = |size: u64| {
            ustar::encode(packed.name(), size).map_err(|e| OvfError::Damaged(e.to_string()))
        };
        let size = match packed {
            Packed::Text { text, .. } => {
                let size = text.len() as u64;
                tar.write_all(&header(size)?).map_err(io(shown))?;
                tar.write_all(text.as_bytes()).map_err(io(shown))?;
                size
            }
            Packed::File { path, .. } => {
                let meta = path
                    .symlink_metadata()
                    .map_err(io(|| path.display().to_string()))?;
                if !meta.is_file() {
                    return Err(OvfError::Damaged(format!(
                        "{} isn't a regular file",
                        path.display()
                    )));
                }
                let size = meta.len();
                tar.write_all(&header(size)?).map_err(io(shown))?;
                let mut input = File::open(path).map_err(io(|| path.display().to_string()))?;
                let mut left = size;
                while left > 0 {
                    let take = usize::try_from(left.min(CHUNK as u64)).unwrap_or(CHUNK);
                    let part = buffer.get_mut(..take).unwrap_or_default();
                    input.read_exact(part).map_err(io(|| {
                        format!("{} changed while it was packed", path.display())
                    }))?;
                    tar.write_all(part).map_err(io(shown))?;
                    left -= take as u64;
                    if !progress(take as u64) {
                        return Err(OvfError::Cancelled);
                    }
                }
                size
            }
        };
        let pad = usize::try_from(ustar::padding(size)).unwrap_or(0);
        tar.write_all([0u8; BLOCK].get(..pad).unwrap_or_default())
            .map_err(io(shown))?;
    }
    tar.write_all(&[0u8; BLOCK * 2]).map_err(io(shown))?;
    let file = tar.into_inner().map_err(|e| OvfError::Io {
        context: shown(),
        source: e.into_error(),
    })?;
    file.sync_all().map_err(io(shown))
}

#[cfg(test)]
mod tests;
