//! What a VM needs that this host may lack (M7.4): one row per need, each saying
//! whether the VM is fine here, runs without something, or can't start. The same rows
//! describe a package before it is moved in and a VM already in the library
//! (`vm.compatibility`), so a QEMU update or another computer shows what it changes.

use net::{Mode, Networks};
use serde::Serialize;
use spec::{Firmware, NetworkAttachment, VmSpec};

use crate::cmdline;
use crate::firmware;
use crate::host::{Host, version_text};

/// How a need is met here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// Met.
    Ok,
    /// Met, with something worth knowing.
    Note,
    /// Not met: the VM starts without it.
    Off,
    /// Not met: the VM can't start here.
    Blocks,
}

/// One need and how it is met.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    /// What is needed, as the user knows it.
    pub item: &'static str,
    pub state: State,
    /// Why, in a sentence or two.
    pub detail: String,
}

impl Row {
    pub(crate) fn new(item: &'static str, state: State, detail: impl Into<String>) -> Self {
        Self {
            item,
            state,
            detail: detail.into(),
        }
    }
}

/// What is known about the VM beyond its spec.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// The processor of the computer the VM last ran on, when it came from another one.
    pub origin_cpu: Option<String>,
    /// The newest QEMU that saved memory with one of its snapshots.
    pub memory_saved_by: Option<(u32, u32)>,
    /// The QEMU that saved its suspended state, when it is suspended.
    pub suspended_by: Option<(u32, u32)>,
    /// Whether virtiofsd here shares folders read-only ([`crate::launcher`] asks it);
    /// `None` when there is no virtiofsd or no folder is read-only.
    pub read_only_shares: Option<bool>,
}

/// Whether a VM with these rows starts here.
pub fn starts(rows: &[Row]) -> bool {
    rows.iter().all(|row| row.state != State::Blocks)
}

/// Each need of the VM `spec` and how this host meets it. `networks` is this host's
/// registry, to check the networks the adapters name; `None` leaves them out (a package
/// maps its networks when it is moved in).
pub fn check(host: &Host, spec: &VmSpec, networks: Option<&Networks>, facts: &Facts) -> Vec<Row> {
    let mut rows = vec![architecture(host, spec), machine(host, spec)];
    rows.extend(saved_memory(host, facts));
    rows.push(firmware_row(host, spec));
    if spec.tpm {
        rows.push(match host.swtpm {
            Some(_) if host.swtpm_rules_missing => Row::new(
                "TPM",
                State::Blocks,
                "swtpm is installed, and this computer's AppArmor profile for it doesn't allow the TPM's files yet: run the system setup again (host.setup), which adds the rules.",
            ),
            Some(_) => Row::new("TPM", State::Ok, "swtpm is installed."),
            None => Row::new(
                "TPM",
                State::Blocks,
                "The VM has a TPM, and swtpm isn't installed here (craft-launcher installs it).",
            ),
        });
    }
    rows.push(cpu(host, spec, facts));
    rows.extend(imported_devices(host, spec));
    if cmdline::clipboard_port(spec) {
        rows.push(if host.vdagent {
            Row::new("Clipboard", State::Ok, "Shared with the console.")
        } else {
            Row::new(
                "Clipboard",
                State::Off,
                "This computer's QEMU was built without its clipboard agent: the VM runs without clipboard sharing.",
            )
        });
    }
    if cmdline::uses_3d(spec) {
        rows.push(match &host.graphics_3d {
            Ok(_) => Row::new("3D graphics", State::Ok, "Drawn by this computer's GPU."),
            Err(why) => Row::new(
                "3D graphics",
                State::Off,
                format!("{why} The VM runs without them."),
            ),
        });
    }
    if !spec.usb.is_empty() {
        rows.push(if host.usb_host {
            Row::new("USB devices", State::Ok, "This QEMU passes host USB devices through.")
        } else {
            Row::new(
                "USB devices",
                State::Off,
                "This computer's QEMU was built without host USB support: the VM runs without its USB devices.",
            )
        });
    }
    if !spec.shared_folders.is_empty() {
        rows.push(shared_folders(host, spec, facts));
    }
    if spec.nics.iter().any(|nic| on_a_tap(&nic.network)) {
        rows.push(if host.vhost_net {
            Row::new("Network speed", State::Ok, "Packets move in the kernel (vhost-net).")
        } else {
            Row::new(
                "Network speed",
                State::Off,
                "This computer doesn't let vmcraft open /dev/vhost-net: the network works, more slowly, through QEMU.",
            )
        });
    }
    if let Some(networks) = networks {
        rows.extend(network_rows(spec, networks));
    }
    // One row per isolation setting, around what other running VMs hold.
    rows.extend(crate::isolation::check::rows(
        &crate::isolation::read_report(host),
        cfg!(target_os = "linux"),
        spec,
        &crate::isolation::held(&host.runtime_root, Some(spec.id)),
    ));
    rows
}

/// The devices kept from the program a VM was imported from (M7.5b): whether this QEMU
/// has them, and a note on the ones virtio replaces.
fn imported_devices(host: &Host, spec: &VmSpec) -> Option<Row> {
    use spec::{DiskBus, NicModel};
    let mut used = Vec::new();
    for disk in &spec.disks {
        let name = match disk.bus {
            DiskBus::Pvscsi => ("pvscsi", "paravirtual SCSI"),
            DiskBus::LsiSas => ("mptsas1068", "LSI SAS"),
            _ => continue,
        };
        used.push(name);
    }
    for nic in &spec.nics {
        let name = match nic.model {
            NicModel::Vmxnet3 => ("vmxnet3", "vmxnet3"),
            NicModel::E1000 => ("e1000", "e1000"),
            _ => continue,
        };
        used.push(name);
    }
    used.sort_unstable();
    used.dedup();
    if used.is_empty() {
        return None;
    }
    let missing: Vec<&str> = used
        .iter()
        .filter(|(qemu, _)| host.missing_imported_devices.iter().any(|m| m == qemu))
        .map(|(_, words)| *words)
        .collect();
    if !missing.is_empty() {
        return Some(Row::new(
            "Devices from the original",
            State::Blocks,
            format!(
                "This computer's QEMU was built without the {} {} the guest starts with; switch the VM's adapters to virtio (vm.use-virtio-devices), or import it again with virtio devices.",
                missing.join(" and "),
                if missing.len() == 1 {
                    "device"
                } else {
                    "devices"
                }
            ),
        ));
    }
    let words: Vec<&str> = used.iter().map(|(_, words)| *words).collect();
    Some(Row::new(
        "Devices from the original",
        State::Note,
        format!(
            "The VM keeps the {} {} its guest's drivers know from the program it came from; virtio devices are faster, and the VM page offers them once the guest tools are in.",
            words.join(" and "),
            if words.len() == 1 {
                "device"
            } else {
                "devices"
            }
        ),
    ))
}

fn architecture(host: &Host, spec: &VmSpec) -> Row {
    let name = match spec.arch {
        spec::Arch::X86_64 => "x86_64",
        spec::Arch::Aarch64 => "aarch64",
    };
    match host.qemu_for(spec.arch) {
        Some(_) => Row::new(
            "Architecture",
            State::Ok,
            format!("{name}, which QEMU runs here."),
        ),
        None => Row::new(
            "Architecture",
            State::Blocks,
            format!("The VM is {name}, and this computer has no QEMU for it."),
        ),
    }
}

fn machine(host: &Host, spec: &VmSpec) -> Row {
    let version = &spec.machine.version;
    if let Some(why) = host.machine_blocker(version) {
        return Row::new("Machine version", State::Blocks, why);
    }
    if host.machine_deprecated(version) {
        return Row::new(
            "Machine version",
            State::Note,
            format!(
                "{version}: this QEMU marks it deprecated. The VM runs; Upgrade Machine Version moves it to a newer one."
            ),
        );
    }
    Row::new(
        "Machine version",
        State::Ok,
        format!("{version}, which this QEMU runs."),
    )
}

fn saved_memory(host: &Host, facts: &Facts) -> Vec<Row> {
    let Some(has) = host.qemu_version else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    if let Some(saved) = facts.suspended_by {
        rows.push(if saved > has {
            Row::new(
                "Suspended state",
                State::Blocks,
                format!(
                    "Saved by QEMU {}, newer than this computer's ({}): resume it where it was suspended, or discard the saved state.",
                    version_text(saved),
                    version_text(has)
                ),
            )
        } else {
            Row::new("Suspended state", State::Ok, "Resumes here.")
        });
    }
    if let Some(saved) = facts.memory_saved_by {
        rows.push(if saved > has {
            Row::new(
                "Snapshots with memory",
                State::Off,
                format!(
                    "Saved by QEMU {}, newer than this computer's ({}): reverting to them restores the disks only, with the VM shut down.",
                    version_text(saved),
                    version_text(has)
                ),
            )
        } else {
            Row::new("Snapshots with memory", State::Ok, "Revert as they were taken.")
        });
    }
    rows
}

fn firmware_row(host: &Host, spec: &VmSpec) -> Row {
    match spec.firmware {
        Firmware::Bios {} => Row::new("Firmware", State::Ok, "BIOS, built into QEMU."),
        Firmware::Uefi { secure_boot } => {
            let what = if secure_boot {
                "UEFI with Secure Boot"
            } else {
                "UEFI"
            };
            let machine = cmdline::machine_type(spec);
            match firmware::select(&host.firmware, spec.arch, &machine, secure_boot) {
                Some(_) => Row::new(
                    "Firmware",
                    State::Ok,
                    format!("{what} (OVMF) is installed."),
                ),
                None => Row::new(
                    "Firmware",
                    State::Blocks,
                    format!(
                        "The VM needs {what} firmware, and none is installed here for it (craft-launcher installs OVMF)."
                    ),
                ),
            }
        }
    }
}

fn cpu(host: &Host, spec: &VmSpec, facts: &Facts) -> Row {
    let model = spec.cpu.model.as_str();
    if model != "host" {
        return match host.missing_features(model) {
            Some(missing) => Row::new(
                "Processor model",
                State::Off,
                format!(
                    "{model}: this computer's processor lacks some of its features ({}), so the guest starts without them, and software that needs them won't run.{}",
                    missing.join(", "),
                    host.best_baseline()
                        .map(|best| format!(" {best} runs whole here."))
                        .unwrap_or_default()
                ),
            ),
            None => Row::new(
                "Processor model",
                State::Ok,
                format!("{model}, a baseline model that moves between computers."),
            ),
        };
    }
    let here = logging::host::Facts::read().cpu;
    match (&facts.origin_cpu, here) {
        (Some(there), Some(here)) if *there != here => Row::new(
            "Processor model",
            State::Note,
            format!(
                "The VM sees the computer's own processor: it ran on {there}, and this one is {here}. Most guests adjust at their next start; some (Windows among them) may ask to be activated again. {}",
                match host.best_baseline() {
                    Some(best) => format!(
                        "A baseline model keeps it the same on every computer: {best} is the highest this one runs whole (Settings › Hardware › Processors)."
                    ),
                    None => "A baseline model in Settings › Hardware › Processors keeps it the same on every computer.".to_owned(),
                }
            ),
        ),
        _ => Row::new(
            "Processor model",
            State::Ok,
            "The VM sees this computer's own processor.",
        ),
    }
}

fn shared_folders(host: &Host, spec: &VmSpec, facts: &Facts) -> Row {
    if host.virtiofsd.is_none() {
        return Row::new(
            "Shared folders",
            State::Blocks,
            "The VM shares folders, and virtiofsd isn't installed here (craft-launcher installs it). Remove the folders to start it without.",
        );
    }
    if spec.shared_folders.iter().any(|f| f.read_only) && facts.read_only_shares == Some(false) {
        return Row::new(
            "Shared folders",
            State::Blocks,
            "A folder is shared read-only, and this virtiofsd is older than 1.11, which can't. Share it read-write or update virtiofsd.",
        );
    }
    Row::new(
        "Shared folders",
        State::Note,
        "Shared through virtiofsd. The folders are this computer's paths: check each one in Settings › Options › Shared folders.",
    )
}

/// Whether the adapter reaches its network through a tap (where vhost-net helps).
fn on_a_tap(network: &NetworkAttachment) -> bool {
    matches!(
        network,
        NetworkAttachment::NatNetwork { .. }
            | NetworkAttachment::Bridged { .. }
            | NetworkAttachment::HostOnly { .. }
    )
}

/// The mode a network of this kind of attachment must have.
pub fn mode_of(network: &NetworkAttachment) -> Option<Mode> {
    match network {
        NetworkAttachment::NatNetwork { .. } => Some(Mode::Nat),
        NetworkAttachment::Bridged { .. } => Some(Mode::Bridged),
        NetworkAttachment::HostOnly { .. } => Some(Mode::HostOnly),
        NetworkAttachment::Private { .. } => Some(Mode::Private),
        NetworkAttachment::Nat { .. } | NetworkAttachment::Disconnected {} => None,
    }
}

fn network_rows(spec: &VmSpec, networks: &Networks) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for nic in &spec.nics {
        let Some(name) = nic.network.network() else {
            continue;
        };
        if !seen.insert(name.to_owned()) {
            continue;
        }
        let wanted = mode_of(&nic.network);
        rows.push(match networks.get(name) {
            None => Row::new(
                "Network",
                State::Blocks,
                format!(
                    "An adapter is on the network {name}, which this computer doesn't have: make it in the network editor, or choose another network for the adapter."
                ),
            ),
            Some(here) if Some(here.mode) != wanted => Row::new(
                "Network",
                State::Blocks,
                format!(
                    "The network {name} is {} here, not what the adapter expects: choose the network for the adapter again.",
                    here.mode.as_str()
                ),
            ),
            Some(_) => Row::new("Network", State::Ok, format!("{name} is here.")),
        });
    }
    rows
}

#[cfg(test)]
mod tests;
