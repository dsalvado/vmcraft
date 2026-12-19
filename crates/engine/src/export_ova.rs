//! Exporting a shut-down VM as an OVA for other VM software (M7.6).
//!
//! [`plan`] runs under the engine and only reads: it checks the VM can be exported,
//! works out each disk's whole chain as the VM is now (snapshots and a linked clone's
//! template included, so the VM itself keeps its snapshots), and says, row by row, what
//! the export writes and what it leaves out. [`Plan::run`] does the long part on a job's
//! thread: each chain is written by qemu-img as one stream-optimized VMDK into a staging
//! folder beside the OVA, every file is checksummed (SHA-256) for the manifest, and the
//! OVA is packed under a hidden name and renamed into place. Cancelled or failed,
//! nothing is left behind.
//!
//! The descriptor (OVF 1.0) uses only devices other programs import: every disk and
//! the CD/DVD drive on one SATA controller, E1000 adapters on one NAT network with
//! their MAC addresses, and UEFI as an optional setting.

use std::fs;
use std::path::{Path, PathBuf};

use bundle::Bundle;
use ovf::write::{Descriptor, Os, OutDisk, Packed};
use serde_json::{Value, json};
use spec::{Arch, DiskBus, Firmware, GuestFamily, NetworkAttachment, VmSpec};
use uuid::Uuid;

use crate::compat::State;
use crate::import_ovf::{Row, bus_name, family_name, model_name, size_text};
use crate::jobs::Ticket;

/// An export worked out under the engine, ready to run.
#[derive(Debug)]
pub struct Plan {
    name: String,
    /// Where the OVA goes.
    pub destination: PathBuf,
    /// The file names' stem inside the OVA.
    stem: String,
    descriptor: Descriptor,
    /// Each disk's whole chain, its current image first.
    chains: Vec<Vec<PathBuf>>,
    qemu_img: Option<PathBuf>,
    /// What the export writes and leaves out.
    pub rows: Vec<Row>,
}

fn row(item: impl Into<String>, state: State, detail: impl Into<String>) -> Row {
    Row {
        item: item.into(),
        state,
        detail: detail.into(),
    }
}

/// The guest OS as other programs name it, from the VM's family and catalog entry.
pub fn os_of(spec: &VmSpec) -> Os {
    let variant = spec.guest.variant.as_deref().unwrap_or("");
    let has = |word: &str| variant.contains(word);
    let (cim_id, description, vmw, vbox) = match spec.guest.family {
        GuestFamily::Windows if has("windows-11") => (
            1,
            "Microsoft Windows 11 (64-bit)",
            "windows11_64Guest",
            "Windows11_64",
        ),
        GuestFamily::Windows if has("2016") => (
            1,
            "Microsoft Windows Server 2016 (64-bit)",
            "windows9Server64Guest",
            "Windows2016_64",
        ),
        GuestFamily::Windows if has("2022") || has("2025") => (
            1,
            "Microsoft Windows Server 2022 (64-bit)",
            "windows2019srvNext_64Guest",
            "Windows2022_64",
        ),
        GuestFamily::Windows if has("server") => (
            1,
            "Microsoft Windows Server 2019 (64-bit)",
            "windows2019srv_64Guest",
            "Windows2019_64",
        ),
        GuestFamily::Windows => (
            1,
            "Microsoft Windows 10 (64-bit)",
            "windows9_64Guest",
            "Windows10_64",
        ),
        GuestFamily::Linux if has("ubuntu") => {
            (94, "Ubuntu (64-bit)", "ubuntu64Guest", "Ubuntu_64")
        }
        GuestFamily::Linux if has("debian") => {
            (96, "Debian (64-bit)", "debian11_64Guest", "Debian_64")
        }
        GuestFamily::Linux if has("fedora") => {
            (101, "Fedora (64-bit)", "fedora64Guest", "Fedora_64")
        }
        GuestFamily::Linux if has("alma") || has("rocky") || has("rhel") || has("centos") => (
            101,
            "Red Hat compatible Linux (64-bit)",
            "rhel9_64Guest",
            "RedHat_64",
        ),
        GuestFamily::Linux if has("suse") => {
            (101, "openSUSE (64-bit)", "opensuse64Guest", "OpenSUSE_64")
        }
        GuestFamily::Linux => (101, "Linux (64-bit)", "otherLinux64Guest", "Linux_64"),
        GuestFamily::Bsd if has("openbsd") => {
            (78, "OpenBSD (64-bit)", "otherGuest64", "OpenBSD_64")
        }
        GuestFamily::Bsd if has("netbsd") => (78, "NetBSD (64-bit)", "otherGuest64", "NetBSD_64"),
        GuestFamily::Bsd => (78, "FreeBSD (64-bit)", "freebsd64Guest", "FreeBSD_64"),
        GuestFamily::Other => (102, "Other (64-bit)", "otherGuest64", "Other_64"),
    };
    Os {
        cim_id,
        description: description.into(),
        vmw_type: vmw.into(),
        vbox_type: vbox.into(),
    }
}

/// The VM's name as a stem for file names inside the OVA: letters, digits, `-`, `_` and
/// `.` only, so every program reads them.
pub fn stem_of(name: &str) -> String {
    let mapped: String = name
        .chars()
        .filter_map(|c| match c {
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') => Some(c),
            ' ' => Some('-'),
            _ => None,
        })
        .take(60)
        .collect();
    let trimmed = mapped.trim_matches(['.', '-']);
    if trimmed.is_empty() {
        "vm".into()
    } else {
        trimmed.to_owned()
    }
}

/// Checks that the shut-down VM at `bundle` can be exported to `folder` and works the
/// export out: `library` is this host's, for a linked clone's template. The caller makes
/// sure no process runs the VM. Errors are sentences for the user.
pub fn plan(
    bundle: &Bundle,
    folder: &Path,
    library: &Path,
    qemu_img: Option<&Path>,
) -> Result<Plan, String> {
    let spec = bundle.spec().clone();
    if spec.arch != Arch::X86_64 {
        return Err("Only x86_64 VMs can be exported to an OVA: other programs import no other kind from one.".into());
    }
    if bundle.moved_away().map_err(|e| e.to_string())?.is_some() {
        return Err("The VM has moved to another host.".into());
    }
    if bundle.suspended().map_err(|e| e.to_string())?.is_some() {
        return Err("The VM is suspended, and its disks are as a power cut would leave them. Resume it and shut it down first.".into());
    }
    if !folder.is_dir() {
        return Err(format!("{} isn't a folder.", folder.display()));
    }
    if folder.starts_with(bundle.root()) {
        return Err("Choose a folder outside the VM's own.".into());
    }
    if !spec.disks.is_empty() && qemu_img.is_none() {
        return Err("qemu-img isn't installed, and writing the disks needs it.".into());
    }
    bundle.verify_files().map_err(|e| e.to_string())?;
    let chains = crate::linked::full_chains(bundle, library).map_err(|e| e.to_string())?;
    let tree = bundle.snapshots().map_err(|e| e.to_string())?;
    let stem = stem_of(&spec.name);
    let windows = spec.guest.family == GuestFamily::Windows;

    let mut rows = vec![row("Guest OS", State::Ok, family_name(spec.guest.family))];
    let plural = |n: usize, one: &str, many: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {many}")
        }
    };
    rows.push(row(
        "Processors",
        State::Ok,
        plural(spec.cpu.count as usize, "processor", "processors"),
    ));
    rows.push(row(
        "Memory",
        State::Ok,
        size_text(spec.memory_mib.saturating_mul(1 << 20)),
    ));
    let (efi, secure_boot) = match spec.firmware {
        Firmware::Bios {} => {
            rows.push(row("Firmware", State::Ok, "BIOS"));
            (false, false)
        }
        Firmware::Uefi { secure_boot } => {
            let what = if secure_boot {
                "UEFI with Secure Boot"
            } else {
                "UEFI"
            };
            rows.push(row(
                "Firmware",
                State::Note,
                format!("{what}, written as an optional setting that not every program reads: if the VM doesn't start there, set it to UEFI after importing. The boot entries kept in this VM's firmware stay here, so the guest starts from its disk's fallback boot file (\\EFI\\BOOT\\BOOTX64.EFI)."),
            ));
            (true, secure_boot)
        }
    };
    if spec.tpm {
        rows.push(row(
            "TPM",
            State::Off,
            "Left out: its keys stay with this VM. A guest that needs one (Windows 11) needs the other program to give it a new TPM, and BitLocker then asks for its recovery key.",
        ));
    }

    let mut disks = Vec::new();
    for (n, (disk, chain)) in spec.disks.iter().zip(&chains).enumerate() {
        let top = chain
            .first()
            .ok_or_else(|| format!("disk {} has no image", disk.id))?;
        let capacity_bytes = bundle::read_header(top)
            .map_err(|e| format!("{}: {e}", top.display()))?
            .size;
        let (state, detail) = if disk.bus == DiskBus::Sata {
            (State::Ok, "SATA".to_owned())
        } else if windows {
            (
                State::Note,
                format!(
                    "SATA (it is {} here). Windows installed on another kind of disk may not start from SATA until its AHCI driver is on: start it in Safe Mode once, or set the storahci driver to start at boot, before exporting.",
                    bus_name(disk.bus)
                ),
            )
        } else {
            (
                State::Note,
                format!("SATA (it is {} here)", bus_name(disk.bus)),
            )
        };
        rows.push(row(
            format!("Disk {}", disk.id),
            state,
            format!(
                "{}, as a stream-optimized VMDK on {detail}",
                size_text(capacity_bytes)
            ),
        ));
        disks.push(OutDisk {
            href: format!("{stem}-disk{}.vmdk", n + 1),
            file_size: 0,
            capacity_bytes,
        });
    }
    let snapshots = tree.snapshots().len();
    if snapshots > 0 {
        rows.push(row(
            "Snapshots",
            State::Note,
            format!(
                "{}: the disks are written as the VM is now, and this VM keeps its snapshots.",
                plural(snapshots, "snapshot", "snapshots")
            ),
        ));
    }
    if spec.disks.iter().any(|d| d.base.is_some()) {
        rows.push(row(
            "Linked clone",
            State::Note,
            "What the disks use of their template is written into them, so the export stands alone.",
        ));
    }
    match spec.cdroms.as_slice() {
        [] => {}
        drives => {
            let image = drives.iter().any(|d| d.image.is_some());
            let mut detail = "One drive, empty".to_owned();
            if image {
                detail.push_str("; the disc image stays on this computer");
            }
            if drives.len() > 1 {
                detail.push_str(&format!(" ({} drives here)", drives.len()));
            }
            let state = if image || drives.len() > 1 {
                State::Note
            } else {
                State::Ok
            };
            rows.push(row("CD/DVD drive", state, format!("{detail}.")));
        }
    }
    let mut nics = Vec::new();
    for nic in &spec.nics {
        let mut detail = format!("E1000 on the package's {}", ovf::write::NETWORK);
        detail.push_str(&format!(" (it is {} here)", model_name(nic.model)));
        match &nic.network {
            NetworkAttachment::Nat { .. } => {}
            NetworkAttachment::Disconnected {} => detail.push_str(", disconnected here"),
            other => {
                if let Some(network) = other.network() {
                    detail.push_str(&format!(", on {network} here"));
                }
            }
        }
        detail.push_str(&format!(", MAC address {} kept", nic.mac));
        rows.push(row(format!("Adapter {}", nic.id), State::Note, detail));
        nics.push(nic.mac.to_string());
    }
    if !spec.shared_folders.is_empty() {
        rows.push(row(
            "Shared folders",
            State::Off,
            "Left out: they are folders of this computer.",
        ));
    }
    if !spec.usb.is_empty() {
        rows.push(row(
            "USB devices",
            State::Off,
            "Left out: they are devices of this computer.",
        ));
    }
    rows.push(row(
        "Other settings",
        State::Off,
        "Sound, clipboard, port forwards, display and the guest tools' settings stay with this VM.",
    ));

    let destination = crate::move_out::free_file(folder, &spec.name, "ova")?;
    let annotation = Some(spec.description.clone()).filter(|d| !d.trim().is_empty());
    Ok(Plan {
        name: spec.name.clone(),
        destination,
        descriptor: Descriptor {
            name: spec.name.clone(),
            annotation,
            os: os_of(&spec),
            cpus: spec.cpu.count,
            memory_mib: spec.memory_mib,
            efi,
            secure_boot,
            disks,
            cdrom: !spec.cdroms.is_empty(),
            nics,
        },
        stem,
        chains,
        qemu_img: qemu_img.map(Path::to_owned),
        rows,
    })
}

/// Removes the staging folder however the work ends.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Plan {
    /// The VM's name, for the job's label.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Writes the disks, checksums everything and packs the OVA, reporting through
    /// `ticket`. On failure or cancel, nothing is left behind.
    pub fn run(mut self, ticket: &Ticket) -> Result<Value, String> {
        let folder = self
            .destination
            .parent()
            .ok_or("the OVA has no folder")?
            .to_owned();
        let staging = Staging(folder.join(format!(".exporting-{}", Uuid::new_v4().simple())));
        fs::create_dir(&staging.0).map_err(|e| format!("{}: {e}", staging.0.display()))?;
        let mut vmdks = Vec::new();
        for (disk, chain) in self.descriptor.disks.iter_mut().zip(&self.chains) {
            if ticket.cancelled() {
                return Err("cancelled".into());
            }
            let qemu_img = self.qemu_img.as_deref().ok_or("qemu-img isn't installed")?;
            ticket.phase(format!("Writing {}", disk.href), None);
            let to = staging.0.join(&disk.href);
            crate::disk::export_vmdk(qemu_img, chain, &to).map_err(|e| e.to_string())?;
            disk.file_size = fs::metadata(&to)
                .map_err(|e| format!("{}: {e}", to.display()))?
                .len();
            vmdks.push((disk.href.clone(), to));
        }
        let total: u64 = self.descriptor.disks.iter().map(|d| d.file_size).sum();
        let text = ovf::write::descriptor(&self.descriptor).map_err(|e| e.to_string())?;
        let ovf_name = format!("{}.ovf", self.stem);
        let mut sums = vec![(ovf_name.clone(), ovf::Hashes::of(text.as_bytes()).sha256)];
        ticket.phase("Checksumming the disks", Some(total));
        let mut done = 0u64;
        for (name, path) in &vmdks {
            let sum = ovf::write::sha256_file(path, &mut |n| {
                done = done.saturating_add(n);
                ticket.progress(done)
            })
            .map_err(|e| e.to_string())?;
            sums.push((name.clone(), sum));
        }
        let mut files = vec![
            Packed::Text {
                name: ovf_name,
                text,
            },
            Packed::Text {
                name: format!("{}.mf", self.stem),
                text: ovf::write::manifest(&sums),
            },
        ];
        files.extend(
            vmdks
                .into_iter()
                .map(|(name, path)| Packed::File { name, path }),
        );
        ticket.phase("Writing the OVA", Some(total));
        let mut done = 0u64;
        ovf::write::pack(&self.destination, &files, &mut |n| {
            done = done.saturating_add(n);
            ticket.progress(done)
        })
        .map_err(|e| e.to_string())?;
        if ticket.cancelled() {
            let _ = fs::remove_file(&self.destination);
            return Err("cancelled".into());
        }
        let bytes = fs::metadata(&self.destination)
            .map(|m| m.len())
            .unwrap_or(0);
        log::info!(
            "VM {} exported to {}",
            self.name,
            self.destination.display()
        );
        Ok(json!({
            "ova": self.destination,
            "bytes": bytes,
            "disks": self.descriptor.disks.len(),
            "rows": self.rows,
        }))
    }
}

#[cfg(test)]
mod tests;
