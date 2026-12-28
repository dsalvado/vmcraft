//! VM Settings, on two pages. Hardware: the network adapters (which network each
//! adapter is on, and the port forwards of the VM's own NAT), the displays, the sound
//! and the USB devices the VM connects. Options: the clipboard, starting with this
//! computer, and the shared folders.
//!
//! The dialog is built from the backend's answers ([`NetworkSettings::new`]): `vm.info`
//! (the adapters and their forwards, and the spec's autostart, shared folders and USB
//! rules), `network.list` (this host's networks), `host.setup-status` (whether the
//! network helper, which host-only, NAT and bridged networks need, is there) and
//! `vm.shares` ([`NetworkSettings::with_shares`]). Each action answers with one
//! [`Outcome::Run`]; the window runs it and opens the dialog again, read afresh, on the
//! same page and adapter.

use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{
    Bind, Gap, Props as _, Scroll, Show as _, ShowCollection as _, ShowContainer as _, Sizing,
};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::runtime::focus::Initial;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Map, Value, json};

use craft::behavior::{ColumnWidth, keyed};
use craft::ui::form::{Field, Help};
use craft::ui::layout::CellAlign;
use craft::ui::layout_components::Grid;
use craft::ui::patterns::form_dialogs::PathRow;
use craft::ui::tabs::{Tab, TabStrip};

use crate::dialogs::{Outcome, Target};
use crate::hardware::Device;
use crate::look::{self, Entry};

mod devices;
mod edits;
mod memory;
mod options;
mod processors;
mod resources;

pub use devices::{AddForm, DiskRow};
pub use edits::{Edit, edit_key};
pub use memory::MemoryGuide;
pub use options::OptionsForm;
pub use processors::CpuExtras;
pub use resources::{IsolationForm, IsolationHost, held_words};

/// The longest text kept from a backend answer.
const MAX_TEXT: usize = 300;

/// One port forward of the VM's own NAT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardRow {
    pub protocol: String,
    pub host_address: String,
    pub host_port: u16,
    pub guest_port: u16,
}

/// One of the VM's network adapters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterRow {
    pub id: String,
    /// What it is attached to, as `vm.network` takes it: `nat`, `disconnected` or a
    /// network's name.
    pub attached: String,
    pub forwards: Vec<ForwardRow>,
    /// Its cable is plugged in when the VM starts (UI.9).
    pub connect_at_power_on: bool,
}

/// The VM's clipboard sharing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardRow {
    /// The VM has it.
    pub on: bool,
    /// Its machine version always has it (and still saves memory).
    pub always: bool,
}

/// The VM's sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundRow {
    /// Where QEMU plays it on this host: `pipewire`, `pulseaudio` or `none`.
    pub output: String,
    pub microphone: bool,
    /// The devices of this host it plays to and records from; empty for the default.
    pub output_device: String,
    pub input_device: String,
}

/// The VM's displays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayRow {
    /// How many it has.
    pub heads: u8,
    /// Whether its display device can have more than one.
    pub multihead: bool,
    /// The most it can have.
    pub max: u8,
    /// Whether its guest can have 3D graphics, and whether it has them.
    pub can_3d: bool,
    pub on_3d: bool,
    /// Why this computer can't draw them, if it can't.
    pub why_no_3d: Option<String>,
}

/// Whether the VM starts with this computer, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutostartRow {
    pub on: bool,
    pub order: u32,
    pub delay_secs: u32,
    pub wait_for_agent: bool,
}

/// One folder shared with the VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareRow {
    pub name: String,
    pub host_path: String,
    pub read_only: bool,
    /// The host folder is there, when known.
    pub present: Option<bool>,
    /// Where a Linux guest mounts it.
    pub guest_path: Option<String>,
}

/// One USB rule of the VM's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbRuleRow {
    pub vendor: String,
    pub product: String,
    pub serial: Option<String>,
    pub label: Option<String>,
    pub auto_connect: bool,
}

impl UsbRuleRow {
    /// What to call the device.
    pub fn name(&self) -> String {
        let ids = format!("{}:{}", self.vendor, self.product);
        match (&self.label, &self.serial) {
            (Some(label), _) => format!("{label} ({ids})"),
            (None, Some(serial)) => format!("USB device {ids}, serial {serial}"),
            (None, None) => format!("USB device {ids}"),
        }
    }
}

/// The dialog's pages.
pub const HARDWARE: usize = 0;
pub const OPTIONS: usize = 1;

/// Settings' window: the same size for every entry (the mockup's 900 x 575).
const SIZE: egui::Vec2 = egui::Vec2::new(900.0, 575.0);
/// The least it can be resized to.
const MIN_SIZE: egui::Vec2 = egui::Vec2::new(640.0, 420.0);

/// What one entry of a page's list shows on the right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    /// A device the VM was made with (memory, processors, a disk, a drive, firmware,
    /// TPM): what it has, by `devices` index.
    Readout(usize),
    /// The memory, changed while the VM is shut down.
    Memory,
    /// The processors and CPU model, changed while the VM is shut down.
    Processors,
    /// A network adapter, by index.
    Adapter(usize),
    /// A CD/DVD drive, by index among the drives.
    Cdrom(usize),
    /// A hard disk, by index among the disks (HW.5).
    Disk(usize),
    /// Add Hardware (HW.5).
    Add,
    Usb,
    Sound,
    Display,
    Clipboard,
    Autostart,
    Shares,
    /// Options (UI.8): the guest OS.
    General,
    Power,
    Snapshots,
    Isolation,
    /// Regular or Isolated, and each isolated setting (M8.11).
    ResourceIsolation,
    GuestTools,
    Autologin,
    Encryption,
    Advanced,
}

/// The fewest MiB of memory the backend takes.
const MIN_MEMORY_MIB: u64 = 16;

/// What to know about choosing `wanted` on a computer whose highest whole baseline is
/// `best`: whether it lacks some of the model's features, else which baseline is best.
fn baseline_hint(wanted: &str, best: Option<&str>) -> Option<String> {
    let best = best?;
    let rank = |model: &str| CPU_MODELS.iter().position(|(known, _)| *known == model);
    if wanted != "host" && rank(wanted) > rank(best) {
        return Some(format!(
            "This computer's processor lacks some of {wanted}'s features: the guest starts without them. {best} is the highest it runs whole."
        ));
    }
    Some(format!(
        "{best} is the highest baseline this computer runs whole."
    ))
}

/// The CPU models the backend takes, with what each means.
const CPU_MODELS: &[(&str, &str)] = &[
    ("host", "This computer's CPU (fastest)"),
    ("x86-64-v2", "x86-64-v2 (movable to most computers)"),
    ("x86-64-v3", "x86-64-v3 (movable to computers with AVX2)"),
    ("x86-64-v4", "x86-64-v4 (movable to computers with AVX-512)"),
];

/// The list's width beside the pane.
const LIST_COLUMNS: &[ColumnWidth] = &[ColumnWidth::Fixed(330.0), ColumnWidth::fill(1.0)];

/// The highest autostart order and delay the backend takes.
const MAX_ORDER: u32 = 999;
const MAX_DELAY: u32 = 3600;

/// One choice for an adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// What `vm.network` is given; empty for a line that can't be chosen.
    pub value: String,
    pub label: String,
    pub detail: String,
    /// Why it can't be chosen now, if it can't.
    pub blocked: Option<String>,
}

/// What the dialog asks the window, besides running a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkSettings {
    pub target: Target,
    pub adapters: Vec<AdapterRow>,
    /// The adapter shown, by index.
    pub adapter: usize,
    pub choices: Vec<Choice>,
    /// The choice picked for the adapter shown, by its value.
    pub chosen: String,
    /// The choices picked for the adapters shown before it, by adapter id.
    picks: std::collections::BTreeMap<String, String>,
    /// Why nothing can be changed now (running, suspended, template), if so.
    pub locked: Option<String>,
    /// The helper is missing and the setup can run: offer it.
    pub offer_setup: bool,
    /// Why the setup can't run, when the helper is missing.
    pub setup_blocked: Option<String>,
    /// A backend answer that couldn't be read.
    pub error: Option<String>,
    /// The VM's clipboard sharing, as `vm.info` reports it.
    pub clipboard: Option<ClipboardRow>,
    /// The clipboard checkbox.
    pub clipboard_wanted: bool,
    /// The VM's sound, as `vm.info` reports it.
    pub sound: Option<SoundRow>,
    /// The microphone checkbox.
    pub microphone_wanted: bool,
    /// The VM's displays, as `vm.info` reports them.
    pub display: Option<DisplayRow>,
    /// The 3D graphics checkbox.
    pub graphics_3d_wanted: bool,
    /// The displays picked.
    pub displays_wanted: u8,
    /// The new forward's fields.
    pub host_port: String,
    pub guest_port: String,
    pub udp: bool,
    /// The page shown: [`HARDWARE`] or [`OPTIONS`].
    pub page: usize,
    /// Starting with this computer, as the VM has it.
    pub autostart: AutostartRow,
    /// The autostart fields.
    pub autostart_on: bool,
    pub autostart_order: String,
    pub autostart_delay: String,
    pub autostart_wait: bool,
    /// The folders shared with the VM.
    pub shares: Vec<ShareRow>,
    /// Whether this computer has virtiofsd, when known.
    pub virtiofsd: Option<bool>,
    /// What shared folders turn off (Suspend), when there are some.
    pub shares_note: Option<String>,
    /// The new shared folder's fields.
    pub share_path: String,
    pub share_name: String,
    pub share_read_only: bool,
    /// The VM's USB rules.
    pub usb_rules: Vec<UsbRuleRow>,
    /// The VM's devices in words, for the Hardware page's list.
    pub devices: Vec<Device>,
    /// The entry of the page's list shown on the right, by index.
    pub entry: usize,
    /// The VM's CD/DVD drives.
    pub cdroms: Vec<CdromRow>,
    /// The disc image typed or picked for the drive shown.
    pub cdrom_path: String,
    /// The drive and the disk last shown: what the typed image and size are for.
    drive_at: usize,
    disk_at: usize,
    /// The memory and processors the VM has, and what the panes' fields say.
    memory_mib: Option<u64>,
    pub memory_text: String,
    cpus: Option<u64>,
    pub cpus_text: String,
    cpu_model: String,
    pub cpu_model_wanted: String,
    /// The highest baseline model this computer runs whole, when QEMU said.
    pub best_baseline: Option<String>,
    /// Cores per processor, nested virtualization and performance counters (UI.9): as
    /// the VM has them, and as the pane's fields say.
    cpu_extras: CpuExtras,
    pub cpu_extras_wanted: CpuExtras,
    /// The Memory slider's markers (UI.9).
    pub memory_guide: MemoryGuide,
    /// This computer's sound outputs and inputs (name, description), and the ones the
    /// Sound pane chose, empty for the default (UI.9).
    pub sound_outputs: Vec<(String, String)>,
    pub sound_inputs: Vec<(String, String)>,
    pub sound_output_wanted: String,
    pub sound_input_wanted: String,
    /// The USB controller's version (`3` or `2.0`), and the one the pane chose (UI.9).
    usb_version: String,
    pub usb_version_wanted: String,
    /// This computer's own CD/DVD drives: each one's device path and model (UI.9).
    pub host_drives: Vec<(String, String)>,
    /// The window can show file dialogs (Add Folder's and the CD/DVD's Browse).
    pub can_browse: bool,
    /// The VM's options as it has them, and as the Options panes' fields say.
    pub options: OptionsForm,
    pub options_wanted: OptionsForm,
    /// The VM's disks, Expand's size, and whether Remove deletes the image (HW.5).
    pub disks: Vec<DiskRow>,
    pub grow_text: String,
    pub delete_image: bool,
    /// Add Hardware is listed and shown, with its fields.
    pub adding: bool,
    pub add: AddForm,
    /// Browse was pressed: for a folder to share, or a disc image.
    browse: Option<crate::backend::PickFor>,
    /// The VM's isolation as it has it and as the Resource isolation pane says, its
    /// preset's name, what it holds while it runs, and what this computer has (M8.11).
    isolation: IsolationForm,
    pub isolation_wanted: IsolationForm,
    isolation_label: String,
    isolation_held: Option<String>,
    isolation_host: IsolationHost,
    /// The memory typed to let isolated VMs set aside in huge pages, in MiB.
    pub allowance_text: String,
    /// Closed with changes not applied: the question about them shows instead.
    asking: bool,
    open: bool,
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(MAX_TEXT)
        .collect()
}

fn port(value: &Value, key: &str) -> u16 {
    value
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(0)
}

/// Each mode in words, with what it does in one line.
pub(crate) fn mode_words(mode: &str) -> (&'static str, &'static str) {
    match mode {
        "nat" => (
            "NAT network",
            "VMs on it reach each other, this computer, and the outside world through this computer.",
        ),
        "host-only" => (
            "Host-only network",
            "VMs on it reach each other and this computer, but nothing beyond.",
        ),
        "bridged" => (
            "Bridged network",
            "The VM joins the physical network as a computer of its own; this computer can't reach it.",
        ),
        "private" => ("Private network", "VMs on it reach only each other."),
        _ => ("Network", ""),
    }
}

/// The adapters in `vm.info`'s spec.
fn adapters(info: &Value) -> Vec<AdapterRow> {
    let empty = Vec::new();
    info.pointer("/spec/nics")
        .and_then(Value::as_array)
        .unwrap_or(&empty)
        .iter()
        .take(32)
        .map(|nic| {
            let network = nic.get("network").cloned().unwrap_or(Value::Null);
            let mode = text(&network, "mode");
            let attached = match mode.as_str() {
                "nat" => "nat".to_owned(),
                "disconnected" | "" => "disconnected".to_owned(),
                _ => text(&network, "network"),
            };
            AdapterRow {
                id: text(nic, "id"),
                attached,
                connect_at_power_on: nic.get("connect_at_power_on").and_then(Value::as_bool)
                    != Some(false),
                forwards: network
                    .get("forwards")
                    .and_then(Value::as_array)
                    .unwrap_or(&empty)
                    .iter()
                    .take(64)
                    .map(|f| ForwardRow {
                        protocol: text(f, "protocol"),
                        host_address: text(f, "host_address"),
                        host_port: port(f, "host_port"),
                        guest_port: port(f, "guest_port"),
                    })
                    .collect(),
            }
        })
        .collect()
}

/// The choices for any adapter: the VM's own NAT, each of this host's networks (those
/// needing the helper blocked while it's missing), a line for each kind with no network
/// yet, and no network.
fn choices(networks: &Value, helper_problem: Option<&str>) -> Vec<Choice> {
    let mut choices = vec![Choice {
        value: "nat".into(),
        label: "NAT (this VM's own)".into(),
        detail: "The VM reaches the outside world through this computer; nothing reaches the VM except through its port forwards.".into(),
        blocked: None,
    }];
    let empty = Vec::new();
    let listed = networks
        .get("networks")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    for mode in ["nat", "host-only", "bridged", "private"] {
        let (kind, detail) = mode_words(mode);
        let blocked = match (mode, helper_problem) {
            ("private", _) | (_, None) => None,
            (_, Some(problem)) => Some(format!(
                "Needs vmcraft's system components (the network helper): {problem}"
            )),
        };
        let mut any = false;
        for network in listed.iter().take(256).filter(|n| text(n, "mode") == mode) {
            any = true;
            let name = text(network, "name");
            let subnet = text(network, "subnet");
            let detail = if subnet.is_empty() {
                detail.to_owned()
            } else {
                format!("{detail} Subnet {subnet}.")
            };
            choices.push(Choice {
                value: name.clone(),
                label: format!("{kind} {name}"),
                detail,
                blocked: blocked.clone(),
            });
        }
        if !any {
            choices.push(Choice {
                value: String::new(),
                label: kind.to_owned(),
                detail: detail.to_owned(),
                blocked: Some(format!(
                    "This computer has no {} yet: add one in the Virtual Network Editor.",
                    kind.to_lowercase()
                )),
            });
        }
    }
    choices.push(Choice {
        value: "disconnected".into(),
        label: "Not connected".into(),
        detail: "Like an unplugged cable.".into(),
        blocked: None,
    });
    choices
}

/// Where a VM's sound plays, for an output `host.info` and `vm.info` name.
pub(crate) fn sound_words(output: &str) -> &'static str {
    match output {
        "pipewire" => {
            "Sound plays through PipeWire on this computer. Its volume is the VM's entry, under its name, in the system's sound settings."
        }
        "pulseaudio" => {
            "Sound plays through PulseAudio on this computer. Its volume is the VM's entry, under its name, in the system's sound settings."
        }
        _ => {
            "This computer runs no sound server QEMU can play to (PipeWire or PulseAudio), so the VM's sound card plays into silence."
        }
    }
}

/// The autostart settings in a spec (off when it has none).
fn autostart(spec: &Value) -> AutostartRow {
    let number = |key: &str| {
        spec.pointer(&format!("/autostart/{key}"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0)
    };
    AutostartRow {
        on: spec.get("autostart").is_some_and(Value::is_object),
        order: number("order").min(MAX_ORDER),
        delay_secs: number("delay_secs").min(MAX_DELAY),
        wait_for_agent: spec
            .pointer("/autostart/wait_for_agent")
            .and_then(Value::as_bool)
            == Some(true),
    }
}

/// The shared folders in a spec.
fn shares(spec: &Value) -> Vec<ShareRow> {
    spec.get("shared_folders")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(64)
        .map(|f| ShareRow {
            name: text(f, "name"),
            host_path: text(f, "host_path"),
            read_only: f.get("read_only").and_then(Value::as_bool) == Some(true),
            present: None,
            guest_path: None,
        })
        .collect()
}

/// The USB rules in a spec.
/// A CD/DVD drive, as Settings shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdromRow {
    pub id: String,
    /// The disc image's path on this computer, when the drive holds one, or one of
    /// this computer's own drives (`/dev/…`).
    pub image: Option<String>,
    /// The image is in the drive when the VM starts (UI.9).
    pub connect_at_power_on: bool,
}

/// A sound device's name in `vm.info`'s sound, empty for the default.
fn device(sound: &Value, key: &str) -> String {
    sound
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(256)
        .collect()
}

/// `vm.info`'s USB version: `2.0` or `3`.
fn usb_word(info: &Value) -> String {
    match info.get("usb_version").and_then(Value::as_str) {
        Some("2.0") => "2.0".into(),
        _ => "3".into(),
    }
}

/// `host.sound-devices`' `outputs` or `inputs`: each name with its description.
fn sound_list(listed: &Value, key: &str) -> Vec<(String, String)> {
    listed
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(64)
        .map(|d| (text(d, "name"), text(d, "description")))
        .filter(|(name, _)| !name.is_empty())
        .collect()
}

fn cdroms(spec: &Value) -> Vec<CdromRow> {
    spec.get("cdroms")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(16)
        .map(|cdrom| CdromRow {
            id: text(cdrom, "id"),
            image: Some(text(cdrom, "image")).filter(|image| !image.is_empty()),
            connect_at_power_on: cdrom.get("connect_at_power_on").and_then(Value::as_bool)
                != Some(false),
        })
        .collect()
}

fn usb_rules(spec: &Value) -> Vec<UsbRuleRow> {
    let optional = |rule: &Value, key: &str| Some(text(rule, key)).filter(|t| !t.is_empty());
    spec.get("usb")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(64)
        .map(|rule| UsbRuleRow {
            vendor: text(rule, "vendor"),
            product: text(rule, "product"),
            serial: optional(rule, "serial"),
            label: optional(rule, "label"),
            auto_connect: rule.get("auto_connect").and_then(Value::as_bool) == Some(true),
        })
        .collect()
}

fn run(id: &str, arguments: Value) -> Outcome {
    Outcome::Run {
        id: id.into(),
        arguments: arguments.as_object().cloned().unwrap_or_default(),
    }
}

/// The arguments naming `rule` for the USB rule commands.
fn usb_rule_arguments(bundle: &str, rule: &UsbRuleRow) -> Value {
    let mut arguments = json!({"bundle": bundle, "vendor": rule.vendor, "product": rule.product});
    if let (Some(serial), Some(object)) = (&rule.serial, arguments.as_object_mut()) {
        object.insert("serial".into(), json!(serial));
    }
    arguments
}

impl NetworkSettings {
    /// The dialog for `target` from the backend's answers, showing adapter `adapter`
    /// (by id) when it still exists.
    pub fn new(
        target: Target,
        info: Result<Value, String>,
        networks: Result<Value, String>,
        setup: Result<Value, String>,
        adapter: Option<&str>,
    ) -> Self {
        let mut error = None;
        let info = info.unwrap_or_else(|e| {
            error = Some(e);
            Value::Null
        });
        let networks = networks.unwrap_or_else(|e| {
            error.get_or_insert(e);
            Value::Null
        });
        let setup = setup.unwrap_or(Value::Null);
        let helper_running = setup
            .pointer("/network_helper/running")
            .and_then(Value::as_bool);
        let helper_problem = match helper_running {
            Some(true) => None,
            _ => Some(
                setup
                    .pointer("/network_helper/problem")
                    .and_then(Value::as_str)
                    .map_or("it isn't running".to_owned(), |p| {
                        p.chars().take(MAX_TEXT).collect()
                    }),
            ),
        };
        let can_set_up = setup.get("can_set_up").and_then(Value::as_bool) == Some(true);
        let adapters = adapters(&info);
        let at = adapter
            .and_then(|id| adapters.iter().position(|a| a.id == id))
            .unwrap_or(0);
        let chosen = adapters
            .get(at)
            .map(|a| a.attached.clone())
            .unwrap_or_default();
        let locked = if target.template {
            Some(
                "A template's settings stay as they are: convert it back to a VM to change them."
                    .to_owned(),
            )
        } else if target.running || info.get("running").and_then(Value::as_bool) == Some(true) {
            Some("Shut the VM down to change its settings.".to_owned())
        } else {
            None
        };
        let clipboard = info.get("clipboard").and_then(|c| {
            Some(ClipboardRow {
                on: c.get("on")?.as_bool()?,
                always: c.get("always")?.as_bool()?,
            })
        });
        let sound = info.get("sound").and_then(|sound| {
            Some(SoundRow {
                output: sound
                    .get("output")?
                    .as_str()?
                    .chars()
                    .take(MAX_TEXT)
                    .collect(),
                microphone: sound.get("microphone")?.as_bool()?,
                output_device: device(sound, "output_device"),
                input_device: device(sound, "input_device"),
            })
        });
        let display = info.get("display").and_then(|display| {
            let number = |key: &str| {
                display
                    .get(key)?
                    .as_u64()
                    .and_then(|n| u8::try_from(n).ok())
            };
            let max = number("max")?.clamp(1, 16);
            let graphics = |key: &str| display.get("graphics_3d")?.get(key);
            Some(DisplayRow {
                heads: number("heads")?.clamp(1, max),
                multihead: display.get("multihead")?.as_bool()?,
                max,
                can_3d: graphics("guest_can").and_then(Value::as_bool) == Some(true),
                on_3d: graphics("on").and_then(Value::as_bool) == Some(true),
                why_no_3d: graphics("why_not")
                    .and_then(Value::as_str)
                    .map(|why| why.chars().take(MAX_TEXT).collect()),
            })
        });
        let spec = info.get("spec").cloned().unwrap_or(Value::Null);
        let autostart = autostart(&spec);
        let options = OptionsForm::read(&spec);
        let devices = crate::hardware::devices(&info);
        Self {
            devices,
            disks: devices::disks(&info),
            memory_guide: MemoryGuide::read(&info),
            sound_outputs: Vec::new(),
            sound_inputs: Vec::new(),
            sound_output_wanted: info
                .get("sound")
                .map_or_else(String::new, |s| device(s, "output_device")),
            sound_input_wanted: info
                .get("sound")
                .map_or_else(String::new, |s| device(s, "input_device")),
            usb_version: usb_word(&info),
            usb_version_wanted: usb_word(&info),
            host_drives: Vec::new(),
            grow_text: String::new(),
            delete_image: false,
            adding: false,
            add: AddForm::default(),
            options_wanted: options.clone(),
            options,
            entry: 0,
            can_browse: false,
            browse: None,
            cdroms: cdroms(&spec),
            cdrom_path: String::new(),
            drive_at: 0,
            disk_at: 0,
            asking: false,
            isolation: IsolationForm::read(&info),
            isolation_wanted: IsolationForm::read(&info),
            isolation_label: info
                .get("isolation_label")
                .and_then(Value::as_str)
                .unwrap_or("Regular")
                .chars()
                .take(MAX_TEXT)
                .collect(),
            isolation_held: info
                .get("isolation_held")
                .filter(|held| !held.is_null())
                .and_then(held_words),
            isolation_host: IsolationHost::default(),
            allowance_text: String::new(),
            memory_mib: spec.pointer("/memory_mib").and_then(Value::as_u64),
            memory_text: spec
                .pointer("/memory_mib")
                .and_then(Value::as_u64)
                .map(|mib| mib.to_string())
                .unwrap_or_default(),
            cpus: spec.pointer("/cpu/count").and_then(Value::as_u64),
            cpus_text: spec
                .pointer("/cpu/count")
                .and_then(Value::as_u64)
                .map(|n| n.to_string())
                .unwrap_or_default(),
            cpu_model: spec
                .get("cpu")
                .map(|cpu| text(cpu, "model"))
                .unwrap_or_default(),
            cpu_model_wanted: spec
                .get("cpu")
                .map(|cpu| text(cpu, "model"))
                .unwrap_or_default(),
            cpu_extras: CpuExtras::read(&spec),
            cpu_extras_wanted: CpuExtras::read(&spec),
            best_baseline: info
                .get("best_baseline")
                .and_then(Value::as_str)
                .filter(|model| CPU_MODELS.iter().any(|(known, _)| known == model))
                .map(str::to_owned),
            page: HARDWARE,
            autostart_on: autostart.on,
            autostart_order: autostart.order.to_string(),
            autostart_delay: autostart.delay_secs.to_string(),
            autostart_wait: autostart.wait_for_agent,
            autostart,
            shares: shares(&spec),
            virtiofsd: None,
            shares_note: None,
            share_path: String::new(),
            share_name: String::new(),
            share_read_only: false,
            usb_rules: usb_rules(&spec),
            displays_wanted: display.as_ref().map_or(1, |d| d.heads),
            graphics_3d_wanted: display.as_ref().is_some_and(|d| d.on_3d),
            display,
            microphone_wanted: sound.as_ref().is_some_and(|s| s.microphone),
            sound,
            clipboard,
            clipboard_wanted: clipboard.is_some_and(|c| c.on),
            choices: choices(&networks, helper_problem.as_deref()),
            offer_setup: helper_problem.is_some() && can_set_up,
            setup_blocked: helper_problem
                .is_some()
                .then(|| text(&setup, "why_not"))
                .filter(|why| !why.is_empty()),
            target,
            adapters,
            adapter: at,
            chosen,
            picks: std::collections::BTreeMap::new(),
            locked,
            error,
            host_port: String::new(),
            guest_port: String::new(),
            udp: false,
            open: true,
        }
        .showing_adapter(at, adapter.is_some())
    }

    /// With `asked`, shows adapter `at` in the list.
    fn showing_adapter(mut self, at: usize, asked: bool) -> Self {
        if asked
            && let Some(entry) = self
                .panes()
                .iter()
                .position(|(pane, _)| *pane == Pane::Adapter(at))
        {
            self.entry = entry;
        }
        self
    }

    /// The page's list: each entry's pane and how the list shows it.
    pub fn panes(&self) -> Vec<(Pane, Entry)> {
        if self.page == OPTIONS {
            let on = |on: bool| if on { "On" } else { "Off" };
            let o = &self.options;
            let family = match o.family.as_str() {
                "windows" => "Windows",
                "bsd" => "BSD",
                "other" => "Other",
                _ => "Linux",
            };
            let mut panes = vec![
                (Pane::General, Entry::new("info", "General").value(family)),
                (
                    Pane::Power,
                    Entry::new("play", "Power").value(on(o.full_screen || o.close_tab)),
                ),
                (
                    Pane::Snapshots,
                    Entry::new("camera", "Snapshots")
                        .value(on(o.auto_on || o.on_power_off != "power-off")),
                ),
                (
                    Pane::Isolation,
                    Entry::new("hand", "Guest isolation").value(if o.drag_and_drop {
                        "Drag and drop"
                    } else {
                        "Isolated"
                    }),
                ),
                (
                    Pane::ResourceIsolation,
                    Entry::new("gauge", "Resource isolation").value(self.isolation_value()),
                ),
                (
                    Pane::GuestTools,
                    Entry::new("clock", "Guest tools").value(if o.time_sync {
                        "Time sync on"
                    } else {
                        "Time sync off"
                    }),
                ),
            ];
            if self.clipboard.is_some() {
                let on = if self.clipboard_wanted || self.clipboard.is_some_and(|c| c.always) {
                    "Shared"
                } else {
                    "Not shared"
                };
                panes.push((Pane::Clipboard, Entry::new("copy", "Clipboard").value(on)));
            }
            panes.push((
                Pane::Autostart,
                Entry::new("play", "Start with this computer").value(if self.autostart.on {
                    "On"
                } else {
                    "Off"
                }),
            ));
            panes.push((
                Pane::Shares,
                Entry::new("folder", "Shared folders").value(self.shares.len().to_string()),
            ));
            if self.options.family == "windows" {
                panes.push((
                    Pane::Autologin,
                    Entry::new("lock_open", "Autologin").value(
                        if self.options.autologin.is_empty() {
                            "Off"
                        } else {
                            "On"
                        },
                    ),
                ));
            }
            panes.push((
                Pane::Encryption,
                Entry::new("lock", "Encryption").value(if self.options.encrypted {
                    "Encrypted"
                } else {
                    "Off"
                }),
            ));
            let firmware = match self.options.firmware.as_str() {
                "bios" => "BIOS",
                _ => "UEFI",
            };
            panes.push((
                Pane::Advanced,
                Entry::new("settings", "Advanced").value(firmware),
            ));
            return panes;
        }
        let mut adapter = 0;
        let mut cdrom = 0;
        let mut disk = 0;
        let mut panes: Vec<(Pane, Entry)> = self
            .devices
            .iter()
            .enumerate()
            .map(|(at, device)| {
                let pane = match device.icon {
                    "network" => {
                        adapter += 1;
                        Pane::Adapter(adapter - 1)
                    }
                    "link" => Pane::Usb,
                    "file" => {
                        cdrom += 1;
                        Pane::Cdrom(cdrom - 1)
                    }
                    "volume" => Pane::Sound,
                    "layers" => Pane::Memory,
                    "gauge" => Pane::Processors,
                    "monitor" => Pane::Display,
                    "drive" => {
                        disk += 1;
                        Pane::Disk(disk - 1)
                    }
                    _ => Pane::Readout(at),
                };
                (
                    pane,
                    Entry::new(device.icon, device.label.clone()).value(device.value.clone()),
                )
            })
            .collect();
        if self.adding {
            panes.push((Pane::Add, Entry::new("plus", "Add Hardware").value("New")));
        }
        panes
    }

    /// The pane of the entry shown.
    pub fn pane(&self) -> Option<Pane> {
        self.panes().get(self.entry).map(|(pane, _)| *pane)
    }

    /// Shows the page's entry at `entry` (the summary page's device line of the same
    /// index), if there is one.
    pub fn show_entry(&mut self, entry: usize) {
        if let Some(pane) = self.panes().get(entry).map(|(pane, _)| *pane) {
            self.show_pane(pane);
        }
    }

    /// Shows the entry whose pane is `pane`, if the page has it.
    pub fn show_pane(&mut self, pane: Pane) {
        if let Some(entry) = self.panes().iter().position(|(p, _)| *p == pane) {
            self.entry = entry;
            if let Pane::Adapter(at) = pane {
                self.switch_adapter(at);
            }
        }
    }

    /// Lets Add Folder's Browse button ask the window for a folder dialog.
    #[must_use]
    pub fn browsable(mut self, can: bool) -> Self {
        self.can_browse = can;
        self
    }

    /// What Browse was pressed for, once: a folder to share or a disc image.
    pub fn take_browse(&mut self) -> Option<crate::backend::PickFor> {
        self.browse.take()
    }

    /// The disc image a file dialog picked.
    pub fn picked_cdrom_image(&mut self, path: &str) {
        self.cdrom_path = crate::new_vm::clean_path(path);
    }

    /// The drive shown, if a CD/DVD drive is.
    fn cdrom(&self) -> Option<&CdromRow> {
        match self.pane() {
            Some(Pane::Cdrom(at)) => self.cdroms.get(at),
            _ => None,
        }
    }

    /// Why the drive's disc can't change: a template's stays. A running VM's can.
    fn cdrom_locked(&self) -> Result<(), String> {
        if self.target.template {
            return Err(
                "A template's drives stay as they are: convert it back to a VM to change them."
                    .into(),
            );
        }
        Ok(())
    }

    /// Gives the VM the memory typed, in MiB.
    pub fn set_memory(&self) -> Result<Outcome, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        let mib = self
            .memory_text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|mib| *mib >= MIN_MEMORY_MIB)
            .ok_or_else(|| {
                format!("The memory must be a whole number of MiB, at least {MIN_MEMORY_MIB}.")
            })?;
        Ok(run(
            "vm.set-memory",
            json!({"bundle": self.target.bundle, "memory-mib": mib}),
        ))
    }

    /// Gives the VM the processors typed and the CPU model chosen.
    pub fn set_cpus(&self) -> Result<Outcome, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        let count = self
            .cpus_text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|n| *n >= 1)
            .ok_or("The processors must be a whole number, at least 1.")?;
        let (now, wanted) = (&self.cpu_extras, &self.cpu_extras_wanted);
        // Cores the VM never had set follow the processors, unless typed.
        let cores = if !now.cores_given && wanted.cores_text == now.cores_text {
            count
        } else {
            wanted
                .cores_text
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|n| *n >= 1)
                .ok_or("The cores per processor must be a whole number, at least 1.")?
        };
        if !count.is_multiple_of(cores) {
            return Err(format!(
                "{count} processors can't be shared out on sockets of {cores} cores each: choose a number of cores that divides it."
            ));
        }
        let mut arguments = serde_json::Map::new();
        arguments.insert("bundle".into(), json!(self.target.bundle));
        arguments.insert("cpus".into(), json!(count));
        if CPU_MODELS
            .iter()
            .any(|(model, _)| *model == self.cpu_model_wanted)
        {
            arguments.insert("cpu-model".into(), json!(self.cpu_model_wanted));
        }
        arguments.insert("cores-per-socket".into(), json!(cores));
        if wanted.nested != now.nested {
            arguments.insert("nested".into(), json!(wanted.nested));
        }
        if wanted.perf_counters != now.perf_counters {
            arguments.insert("perf-counters".into(), json!(wanted.perf_counters));
        }
        Ok(run("vm.set-cpus", Value::Object(arguments)))
    }

    /// The Memory pane: the memory in MiB, with common sizes a click away.
    fn memory_section(&mut self, ui: &mut Ui, changeable: bool) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        look::section(ui, "Memory");
        Field::new("Memory (MiB)")
            .help(Help::Text(
                "The system memory the guest sees. Desktops such as KDE Plasma or GNOME want 4096 MiB or more."
                    .into(),
            ))
            .show(ui, |ui, _| {
                TextField::new("Memory (MiB)", Bind::bound(&mut self.memory_text))
                    .enabled(changeable)
                    .show(ui)
            });
        self.memory_guide
            .slider(ui, &mut self.memory_text, changeable);
        Row::new().wrap(true).show(ui, |ui, _| {
            for gib in [2u64, 4, 8, 16] {
                if Button::new(format!("{gib} GiB"))
                    .enabled(changeable)
                    .show(ui)
                    .clicked()
                {
                    self.memory_text = (gib * 1024).to_string();
                }
            }
        });
        let changed = self.memory_changed();
        if Button::new("Apply")
            .enabled(changeable && changed)
            .show(ui)
            .clicked()
        {
            answer = Some(self.set_memory());
        }
        if let Some(why) = &self.locked {
            Text::new(why.clone()).shade(Shade::Faint).show(ui);
        }
        answer
    }

    /// The Processors pane: how many, and the CPU model.
    fn processors_section(
        &mut self,
        ui: &mut Ui,
        changeable: bool,
    ) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        look::section(ui, "Processors");
        Field::new("Processors")
            .help(Help::Text(
                "The virtual CPUs the guest gets, at most this computer's logical processors."
                    .into(),
            ))
            .show(ui, |ui, _| {
                TextField::new("Processors", Bind::bound(&mut self.cpus_text))
                    .enabled(changeable)
                    .show(ui)
            });
        Field::new("Cores per processor")
            .help(Help::Text(
                "How the virtual CPUs sit on processors (sockets): the number of processors divided by this. Some guests use at most two sockets, as Windows client editions do."
                    .into(),
            ))
            .show(ui, |ui, _| {
                TextField::new(
                    "Cores per processor",
                    Bind::bound(&mut self.cpu_extras_wanted.cores_text),
                )
                .enabled(changeable)
                .show(ui)
            });
        Text::new(self.cpu_extras_wanted.layout(&self.cpus_text))
            .shade(Shade::Faint)
            .show(ui);
        RadioGroup::new("CPU model", Bind::bound(&mut self.cpu_model_wanted)).show(ui, |ui, _| {
            for (model, words) in CPU_MODELS {
                Radio::new((*model).to_owned())
                    .label(*words)
                    .enabled(changeable)
                    .show(ui);
            }
        });
        if let Some(hint) = baseline_hint(&self.cpu_model_wanted, self.best_baseline.as_deref()) {
            Text::new(hint).shade(Shade::Faint).show(ui);
        }
        look::section(ui, "Virtualization engine");
        Checkbox::new(Bind::bound(&mut self.cpu_extras_wanted.nested))
            .label("Give the guest the processor's virtualization extensions (nested VMs)")
            .enabled(changeable)
            .show(ui);
        Checkbox::new(Bind::bound(&mut self.cpu_extras_wanted.perf_counters))
            .label("Give the guest the processor's performance counters")
            .enabled(changeable)
            .show(ui);
        let changed = self.cpus_changed();
        if Button::new("Apply")
            .enabled(changeable && changed)
            .show(ui)
            .clicked()
        {
            answer = Some(self.set_cpus());
        }
        if let Some(why) = &self.locked {
            Text::new(why.clone()).shade(Shade::Faint).show(ui);
        }
        answer
    }

    /// Puts the typed or picked image in the drive shown.
    pub fn put_in_cdrom(&self) -> Result<Outcome, String> {
        match self.pane() {
            Some(Pane::Cdrom(at)) => self.put_in(at),
            _ => Err("Pick a CD/DVD drive first.".into()),
        }
    }

    /// Puts the typed or picked image in the drive at `at`.
    fn put_in(&self, at: usize) -> Result<Outcome, String> {
        self.cdrom_locked()?;
        let drive = self.cdroms.get(at).ok_or("Pick a CD/DVD drive first.")?;
        let image = crate::new_vm::clean_path(&self.cdrom_path);
        if image.is_empty() {
            return Err("Type or browse to a disc image first.".into());
        }
        if !image.starts_with('/') {
            return Err(
                "The image's path must start at /, such as /home/me/Downloads/disc.iso.".into(),
            );
        }
        Ok(run(
            "vm.cdrom",
            json!({"bundle": self.target.bundle, "drive": drive.id, "image": image}),
        ))
    }

    /// Ejects the disc in the drive shown.
    pub fn eject_cdrom(&self) -> Result<Outcome, String> {
        self.cdrom_locked()?;
        let drive = self.cdrom().ok_or("Pick a CD/DVD drive first.")?;
        if drive.image.is_none() {
            return Err("The drive is empty already.".into());
        }
        Ok(run(
            "vm.cdrom",
            json!({"bundle": self.target.bundle, "drive": drive.id}),
        ))
    }

    /// Removes the drive shown, while the VM is shut down.
    pub fn remove_cdrom(&self) -> Result<Outcome, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        let drive = self.cdrom().ok_or("Pick a CD/DVD drive first.")?;
        Ok(run(
            "vm.cdrom-remove",
            json!({"bundle": self.target.bundle, "drive": drive.id}),
        ))
    }

    /// The CD/DVD drive shown: its disc, Browse, Put In, Eject and Remove Drive.
    fn cdrom_section(&mut self, ui: &mut Ui, at: usize) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        let drive = self.cdroms.get(at)?.clone();
        look::section(ui, &format!("CD/DVD drive {}", drive.id));
        let holds = drive.image.clone().unwrap_or_else(|| "Empty".to_owned());
        Field::new("Disc").show(ui, |ui, _| Text::new(holds.clone()).show(ui));
        let can_browse = self.can_browse;
        let shown = Field::new("Disc image on this computer").show(ui, |ui, _| {
            let mut row = PathRow::new(
                "Disc image on this computer",
                Bind::bound(&mut self.cdrom_path),
            )
            .placeholder("/home/me/Downloads/disc.iso");
            if !can_browse {
                row = row.browse_reason("This window can't show file dialogs: type the path.");
            }
            row.show(ui)
        });
        if shown.inner.is_some_and(|row| row.browse) {
            self.browse = Some(crate::backend::PickFor::CdromImage);
        }
        let changeable = self.cdrom_locked().is_ok();
        if !self.host_drives.is_empty() {
            Field::new("Or this computer's drive").show(ui, |ui, _| {
                Row::new().wrap(true).show(ui, |ui, _| {
                    for (path, model) in self.host_drives.clone() {
                        let label = if model.is_empty() {
                            format!("Use {path}")
                        } else {
                            format!("Use {model} ({path})")
                        };
                        let used = drive.image.as_deref() == Some(path.as_str());
                        if Button::new(label)
                            .enabled(changeable && !used)
                            .show(ui)
                            .clicked()
                        {
                            answer = Some(self.use_host_drive(&path));
                        }
                    }
                })
            });
        }
        let mut at_power_on = drive.connect_at_power_on;
        Checkbox::new(Bind::bound(&mut at_power_on))
            .label("Connect at power on")
            .enabled(changeable)
            .show(ui);
        if at_power_on != drive.connect_at_power_on {
            answer = Some(self.connect_at_power_on(&drive.id, at_power_on));
        }
        Row::new().wrap(true).show(ui, |ui, _| {
            if Button::new("Put In")
                .enabled(changeable && !self.cdrom_path.trim().is_empty())
                .show(ui)
                .clicked()
            {
                answer = Some(self.put_in_cdrom());
            }
            if Button::new("Eject")
                .enabled(changeable && drive.image.is_some())
                .show(ui)
                .clicked()
            {
                answer = Some(self.eject_cdrom());
            }
            if Button::new("Remove Drive")
                .enabled(self.locked.is_none())
                .show(ui)
                .clicked()
            {
                answer = Some(self.remove_cdrom());
            }
        });
        let note = if self.target.running {
            "The running guest sees the disc change at once, even if it locked the drive. The choice is kept for the next start."
        } else {
            "The VM boots from the disc when its disk has no system."
        };
        Text::new(note).shade(Shade::Faint).show(ui);
        answer
    }

    /// Adds this computer's CD/DVD drives, as `host.cdrom-drives` lists them.
    pub fn with_host_drives(mut self, listed: Result<Value, String>) -> Self {
        self.host_drives = listed
            .ok()
            .as_ref()
            .and_then(|l| l.get("drives"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(16)
            .map(|d| (text(d, "path"), text(d, "model")))
            .filter(|(path, _)| path.starts_with("/dev/"))
            .collect();
        self
    }

    /// Adds this computer's sound devices, as `host.sound-devices` lists them.
    pub fn with_sound_devices(mut self, listed: Result<Value, String>) -> Self {
        if let Ok(listed) = listed {
            self.sound_outputs = sound_list(&listed, "outputs");
            self.sound_inputs = sound_list(&listed, "inputs");
        }
        self
    }

    /// Plays to and records from the devices the Sound pane chose.
    pub fn set_sound_devices(&self) -> Result<Outcome, String> {
        self.options_locked()?;
        let name = |chosen: &str| {
            if chosen.is_empty() {
                "default".to_owned()
            } else {
                chosen.to_owned()
            }
        };
        Ok(run(
            "vm.sound-devices",
            json!({"bundle": self.target.bundle,
                   "output": name(&self.sound_output_wanted),
                   "input": name(&self.sound_input_wanted)}),
        ))
    }

    /// Gives the VM the USB version the USB pane chose.
    pub fn set_usb_version(&self) -> Result<Outcome, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        Ok(run(
            "vm.set-usb-version",
            json!({"bundle": self.target.bundle, "version": self.usb_version_wanted}),
        ))
    }

    /// Connects a CD/DVD drive or adapter at power on, or not.
    pub fn connect_at_power_on(&self, device: &str, connected: bool) -> Result<Outcome, String> {
        self.cdrom_locked()?;
        Ok(run(
            "vm.connect-at-power-on",
            json!({"bundle": self.target.bundle, "device": device, "connected": connected}),
        ))
    }

    /// Gives the drive shown this computer's drive `path` in place of an image.
    pub fn use_host_drive(&self, path: &str) -> Result<Outcome, String> {
        self.cdrom_locked()?;
        let Some(Pane::Cdrom(at)) = self.pane() else {
            return Err("Choose a CD/DVD drive first.".into());
        };
        let drive = self.cdroms.get(at).ok_or("Choose a CD/DVD drive first.")?;
        Ok(run(
            "vm.cdrom",
            json!({"bundle": self.target.bundle, "drive": drive.id, "host-drive": path}),
        ))
    }

    /// The folder a file dialog picked to share.
    pub fn picked_share_folder(&mut self, path: &str) {
        self.share_path = crate::new_vm::clean_path(path);
    }

    /// Adds what `vm.shares` says about the shared folders: whether each host folder is
    /// there, where a Linux guest mounts it, whether this computer has virtiofsd, and
    /// what they turn off.
    pub fn with_shares(mut self, shares: Result<Value, String>) -> Self {
        let Ok(shares) = shares else {
            return self;
        };
        let listed = shares.get("folders").and_then(Value::as_array);
        for row in &mut self.shares {
            let entry = listed
                .into_iter()
                .flatten()
                .find(|f| text(f, "name") == row.name);
            if let Some(entry) = entry {
                row.present = entry.get("present").and_then(Value::as_bool);
                row.guest_path = Some(text(entry, "guest_path")).filter(|p| !p.is_empty());
            }
        }
        self.virtiofsd = shares.get("virtiofsd").and_then(Value::as_bool);
        self.shares_note = Some(text(&shares, "suspend_blocked")).filter(|t| !t.is_empty());
        self
    }

    /// Shows `page` ([`HARDWARE`] or [`OPTIONS`]).
    pub fn on_page(mut self, page: usize) -> Self {
        let page = page.min(OPTIONS);
        if page != self.page {
            self.page = page;
            self.entry = 0;
        }
        self
    }

    /// Why the VM's own settings (not the hardware) can't change: only a template's
    /// can't.
    fn options_locked(&self) -> Result<(), String> {
        if self.target.template {
            Err(
                "A template's settings stay as they are: convert it back to a VM to change them."
                    .into(),
            )
        } else {
            Ok(())
        }
    }

    /// Sets starting with this computer as the fields say.
    pub fn set_autostart(&self) -> Result<Outcome, String> {
        self.options_locked()?;
        let number = |field: &str, what: &str, max: u32| {
            field
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|n| *n <= max)
                .ok_or_else(|| format!("The {what} must be a whole number from 0 to {max}."))
        };
        let mut arguments = json!({"bundle": self.target.bundle, "on": self.autostart_on});
        if self.autostart_on
            && let Some(object) = arguments.as_object_mut()
        {
            object.insert(
                "order".into(),
                json!(number(&self.autostart_order, "start order", MAX_ORDER)?),
            );
            object.insert(
                "delay".into(),
                json!(number(&self.autostart_delay, "delay", MAX_DELAY)?),
            );
            object.insert("wait-for-agent".into(), json!(self.autostart_wait));
        }
        Ok(run("vm.autostart", arguments))
    }

    /// Shares the folder in the form's fields.
    pub fn add_share(&self) -> Result<Outcome, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        let cleaned = crate::new_vm::clean_path(&self.share_path);
        let path = cleaned.as_str();
        if !path.starts_with('/') {
            return Err("Type the folder's full path, starting with /.".into());
        }
        let mut arguments = json!({"bundle": self.target.bundle, "host-path": path,
                                   "read-only": self.share_read_only});
        let name = self.share_name.trim();
        if !name.is_empty()
            && let Some(object) = arguments.as_object_mut()
        {
            object.insert("name".into(), json!(name));
        }
        Ok(run("vm.share-add", arguments))
    }

    /// Stops sharing folder `name`.
    pub fn remove_share(&self, name: &str) -> Result<Outcome, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        Ok(run(
            "vm.share-remove",
            json!({"bundle": self.target.bundle, "name": name}),
        ))
    }

    /// Mounts the shared folders in the running guest now.
    pub fn mount_shares(&self) -> Result<Outcome, String> {
        if !self.target.running {
            return Err("Start the VM first.".into());
        }
        Ok(run(
            "vm.mount-shares",
            json!({"bundle": self.target.bundle}),
        ))
    }

    /// Turns connecting `rule`'s device automatically on or off.
    pub fn set_usb_auto(&self, rule: &UsbRuleRow, on: bool) -> Result<Outcome, String> {
        self.options_locked()?;
        let mut arguments = usb_rule_arguments(&self.target.bundle, rule);
        if let Some(object) = arguments.as_object_mut() {
            object.insert("auto-connect".into(), json!(on));
            if let Some(label) = &rule.label {
                object.insert("label".into(), json!(label));
            }
        }
        Ok(run("vm.usb-rule-add", arguments))
    }

    /// Removes `rule`.
    pub fn remove_usb_rule(&self, rule: &UsbRuleRow) -> Result<Outcome, String> {
        self.options_locked()?;
        Ok(run(
            "vm.usb-rule-remove",
            usb_rule_arguments(&self.target.bundle, rule),
        ))
    }

    /// The adapter shown.
    pub fn current(&self) -> Option<&AdapterRow> {
        self.adapters.get(self.adapter)
    }

    /// The adapter shown, when it can be changed now.
    fn changeable(&self) -> Result<&AdapterRow, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        self.current()
            .ok_or_else(|| "The VM has no network adapter.".to_owned())
    }

    /// Connects the adapter shown to the choice picked.
    pub fn connect(&self) -> Result<Outcome, String> {
        self.connect_to(self.changeable()?, &self.chosen)
    }

    /// Connects `adapter` to the choice `picked`.
    fn connect_to(&self, adapter: &AdapterRow, picked: &str) -> Result<Outcome, String> {
        let choice = self
            .choices
            .iter()
            .find(|c| !c.value.is_empty() && c.value == picked)
            .ok_or("Pick a network first.")?;
        if let Some(why) = &choice.blocked {
            return Err(why.clone());
        }
        Ok(run(
            "vm.network",
            json!({"bundle": self.target.bundle, "adapter": adapter.id, "network": choice.value}),
        ))
    }

    /// Adds the forward in the form's fields to the adapter shown.
    pub fn add_forward(&self) -> Result<Outcome, String> {
        let adapter = self.changeable()?;
        let parse = |field: &str, what: &str| {
            field
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or_else(|| format!("The {what} port must be a number from 1 to 65535."))
        };
        let host = parse(&self.host_port, "host")?;
        let guest = parse(&self.guest_port, "guest")?;
        Ok(run(
            "vm.forward-add",
            json!({"bundle": self.target.bundle, "adapter": adapter.id, "host-port": host,
                   "guest-port": guest, "protocol": if self.udp { "udp" } else { "tcp" }}),
        ))
    }

    /// Removes forward `forward` from the adapter shown.
    pub fn remove_forward(&self, forward: &ForwardRow) -> Result<Outcome, String> {
        let adapter = self.changeable()?;
        let mut arguments = json!({"bundle": self.target.bundle, "adapter": adapter.id,
                                   "host-port": forward.host_port, "protocol": forward.protocol});
        if !forward.host_address.is_empty()
            && let Some(object) = arguments.as_object_mut()
        {
            object.insert("host-address".into(), json!(forward.host_address));
        }
        Ok(run("vm.forward-remove", arguments))
    }

    /// Turns the VM's clipboard sharing to the checkbox's state.
    pub fn set_clipboard(&self) -> Result<Outcome, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        Ok(run(
            "vm.clipboard",
            json!({"bundle": self.target.bundle, "on": self.clipboard_wanted}),
        ))
    }

    /// The USB devices section: the VM's rules, each with its auto-connect checkbox.
    fn usb_section(&mut self, ui: &mut Ui, shut_down: bool) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        look::section(ui, "USB controller");
        RadioGroup::new(
            "USB compatibility",
            Bind::bound(&mut self.usb_version_wanted),
        )
        .show(ui, |ui, _| {
            Radio::new("3".to_owned())
                .label("USB 3")
                .detail("Takes every device. Most guests have its drivers.")
                .enabled(shut_down)
                .show(ui);
            Radio::new("2.0".to_owned())
                .label("USB 2.0")
                .detail("For guests without USB 3 drivers, such as Windows 7 and older.")
                .enabled(shut_down)
                .show(ui);
        });
        if Button::new("Apply USB Version")
            .enabled(shut_down && self.usb_version_wanted != self.usb_version)
            .show(ui)
            .clicked()
        {
            answer = Some(self.set_usb_version());
        }
        let changeable = self.options_locked().is_ok();
        look::section(ui, "USB devices");
        if self.usb_rules.is_empty() {
            Text::new("None yet. Connect a device of this computer's in VM > Removable Devices, where it can also be set to connect automatically.")
                .shade(Shade::Faint)
                .show(ui);
            return answer;
        }
        let rules = self.usb_rules.clone();
        for rule in &rules {
            Row::new().wrap(true).show(ui, |ui, _| {
                let mut auto = rule.auto_connect;
                craft::ui::choice::Checkbox::new(Bind::bound(&mut auto))
                    .label(format!("{}: connect automatically", rule.name()))
                    .enabled(changeable)
                    .show(ui);
                if auto != rule.auto_connect {
                    answer = Some(self.set_usb_auto(rule, auto));
                }
                if Button::new("Remove").enabled(changeable).show(ui).clicked() {
                    answer = Some(self.remove_usb_rule(rule));
                }
            });
        }
        Text::new("A device that connects automatically goes to the VM when it starts and whenever it is plugged in while the VM runs. An administrator allows each device once.")
            .shade(Shade::Faint)
            .show(ui);
        answer
    }

    /// The Start with This Computer section.
    fn autostart_section(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        let changeable = self.options_locked().is_ok();
        look::section(ui, "Start with this computer");
        craft::ui::choice::Checkbox::new(Bind::bound(&mut self.autostart_on))
            .label("Start this VM when the computer starts")
            .enabled(changeable)
            .show(ui);
        if self.autostart_on {
            Field::new("Start order")
                .help(Help::Text("Lower orders start first.".into()))
                .show(ui, |ui, _| {
                    TextField::new("Start order", Bind::bound(&mut self.autostart_order))
                        .placeholder("10")
                        .show(ui)
                });
            Field::new("Delay (seconds)")
                .help(Help::Text(
                    "How long to wait after this VM before starting the next.".into(),
                ))
                .show(ui, |ui, _| {
                    TextField::new("Delay (seconds)", Bind::bound(&mut self.autostart_delay))
                        .placeholder("0")
                        .show(ui)
                });
            craft::ui::choice::Checkbox::new(Bind::bound(&mut self.autostart_wait))
                .label("Start the next VM only once this one's guest agent answers")
                .enabled(changeable)
                .show(ui);
        }
        let changed = self.autostart_changed();
        if Button::new("Apply")
            .enabled(changeable && changed)
            .show(ui)
            .clicked()
        {
            answer = Some(self.set_autostart());
        }
        Text::new("Lower orders start first. VMs start with the computer when vmcraft's background service runs (vmcraft-agent --install-service); when the computer shuts down, they are shut down cleanly.")
            .shade(Shade::Faint)
            .show(ui);
        answer
    }

    /// The Shared Folders section.
    fn shares_section(&mut self, ui: &mut Ui, changeable: bool) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        look::section(ui, "Shared folders");
        if self.virtiofsd == Some(false) {
            Text::new("This computer has no virtiofsd, which shared folders need: install it with vmcraft's other system packages.")
                .shade(Shade::Muted)
                .show(ui);
        }
        if self.shares.is_empty() {
            Text::new("None yet.").shade(Shade::Faint).show(ui);
        }
        let shares = self.shares.clone();
        for share in &shares {
            Row::new().wrap(true).show(ui, |ui, _| {
                let mut line = format!("{}: {}", share.name, share.host_path);
                if share.read_only {
                    line.push_str(" (read-only)");
                }
                if share.present == Some(false) {
                    line.push_str(" (missing on this computer)");
                }
                if let Some(path) = &share.guest_path {
                    line.push_str(&format!(" → {path} in the guest"));
                }
                Text::new(line).show(ui);
                if Button::new("Remove").enabled(changeable).show(ui).clicked() {
                    answer = Some(self.remove_share(&share.name));
                }
            });
        }
        look::section(ui, "Add a folder");
        let can_browse = self.can_browse;
        let shown = Field::new("Folder on this computer").show(ui, |ui, _| {
            let mut row =
                PathRow::new("Folder on this computer", Bind::bound(&mut self.share_path))
                    .placeholder("/home/me/Projects");
            if !can_browse {
                row = row.browse_reason("This window can't show file dialogs: type the path.");
            }
            row.show(ui)
        });
        if shown.inner.is_some_and(|row| row.browse) {
            self.browse = Some(crate::backend::PickFor::ShareFolder);
        }
        Field::new("Name in the guest")
            .help(Help::Text("Blank: the folder's own name.".into()))
            .show(ui, |ui, _| {
                TextField::new("Name in the guest", Bind::bound(&mut self.share_name))
                    .placeholder("its own name")
                    .show(ui)
            });
        Row::new().wrap(true).show(ui, |ui, _| {
            craft::ui::choice::Checkbox::new(Bind::bound(&mut self.share_read_only))
                .label("Read-only")
                .show(ui);
            if Button::new("Add Folder")
                .enabled(changeable)
                .show(ui)
                .clicked()
            {
                answer = Some(self.add_share());
            }
        });
        if self.target.running
            && !self.shares.is_empty()
            && Button::new("Mount in the Guest Now").show(ui).clicked()
        {
            answer = Some(self.mount_shares());
        }
        Text::new("Linux guests with the guest tools mount each folder at /mnt/shared/<name> at every start. Windows guests get each on a drive letter once WinFsp is installed in them.")
            .shade(Shade::Faint)
            .show(ui);
        if let Some(note) = &self.shares_note {
            Text::new(note.clone()).shade(Shade::Faint).show(ui);
        }
        answer
    }

    /// Sets how many displays the VM has, as picked.
    pub fn set_displays(&self) -> Result<Outcome, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        Ok(run(
            "vm.displays",
            json!({"bundle": self.target.bundle, "count": self.displays_wanted}),
        ))
    }

    /// Turns the VM's 3D graphics on or off, as the checkbox says.
    pub fn set_graphics_3d(&self) -> Result<Outcome, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        Ok(run(
            "vm.graphics-3d",
            json!({"bundle": self.target.bundle, "on": self.graphics_3d_wanted}),
        ))
    }

    /// The Display section: 3D graphics and how many displays the VM has; what the
    /// choice asks, when it changed.
    fn display_section(
        &mut self,
        ui: &mut Ui,
        changeable: bool,
    ) -> Option<Result<Outcome, String>> {
        let display = self.display.clone()?;
        look::section(ui, "Display");
        if display.can_3d {
            let before = self.graphics_3d_wanted;
            craft::ui::choice::Checkbox::new(Bind::bound(&mut self.graphics_3d_wanted))
                .label("3D graphics")
                // On a computer that can't, they can still be turned off.
                .enabled(changeable && (display.why_no_3d.is_none() || display.on_3d))
                .show(ui);
            let words = display.why_no_3d.clone().unwrap_or_else(|| "The guest's OpenGL is drawn by this computer's GPU. While on, the VM has one display, can't be suspended or have snapshots with memory, and doesn't share the clipboard.".into());
            Text::new(words).shade(Shade::Faint).show(ui);
            if self.graphics_3d_wanted != before {
                return Some(self.set_graphics_3d());
            }
            if display.on_3d {
                return None;
            }
        }
        if !display.multihead {
            Text::new("This VM has one display: Windows and other guests use the standard VGA until vmcraft's guest tools install virtio-gpu drivers.")
                .shade(Shade::Faint)
                .show(ui);
            return None;
        }
        let before = self.displays_wanted;
        RadioGroup::new("Displays", Bind::bound(&mut self.displays_wanted)).show(ui, |ui, _| {
            for count in 1..=display.max {
                Radio::new(count)
                    .label(count.to_string())
                    .enabled(changeable)
                    .show(ui);
            }
        });
        Text::new("Each display past the first opens in a window of its own when the console shows. The guest turns them on in its display settings.")
            .shade(Shade::Faint)
            .show(ui);
        (self.displays_wanted != before).then(|| self.set_displays())
    }

    /// Gives the VM the microphone, or takes it away, as the checkbox says.
    pub fn set_microphone(&self) -> Result<Outcome, String> {
        if let Some(why) = &self.locked {
            return Err(why.clone());
        }
        Ok(run(
            "vm.microphone",
            json!({"bundle": self.target.bundle, "on": self.microphone_wanted}),
        ))
    }

    /// The Sound section: where the VM's sound plays, and its microphone checkbox; what
    /// the checkbox asks, when it changed.
    fn sound_section(&mut self, ui: &mut Ui, changeable: bool) -> Option<Result<Outcome, String>> {
        let output = self.sound.as_ref()?.output.clone();
        look::section(ui, "Sound");
        Text::new(sound_words(&output)).shade(Shade::Faint).show(ui);
        let before = self.microphone_wanted;
        craft::ui::choice::Checkbox::new(Bind::bound(&mut self.microphone_wanted))
            .label("Give the VM this computer's microphone")
            .enabled(changeable)
            .show(ui);
        if self.microphone_wanted != before {
            return Some(self.set_microphone());
        }
        if output == "none" {
            return None;
        }
        let outputs = self.sound_outputs.clone();
        let inputs = self.sound_inputs.clone();
        let device_radios = |ui: &mut Ui, listed: &[(String, String)], chosen: &str| {
            Radio::new(String::new())
                .label("The system's default")
                .enabled(changeable)
                .show(ui);
            for (name, description) in listed {
                Radio::new(name.clone())
                    .label(description.clone())
                    .enabled(changeable)
                    .show(ui);
            }
            // A device this computer doesn't list now (moved here, or unplugged).
            if !chosen.is_empty() && !listed.iter().any(|(name, _)| name == chosen) {
                Radio::new(chosen.to_owned())
                    .label(format!("{chosen} (not on this computer now)"))
                    .enabled(changeable)
                    .show(ui);
            }
        };
        let chosen = self.sound_output_wanted.clone();
        RadioGroup::new("Plays to", Bind::bound(&mut self.sound_output_wanted))
            .show(ui, |ui, _| device_radios(ui, &outputs, &chosen));
        if self.microphone_wanted {
            let chosen = self.sound_input_wanted.clone();
            RadioGroup::new("Records from", Bind::bound(&mut self.sound_input_wanted))
                .show(ui, |ui, _| device_radios(ui, &inputs, &chosen));
        }
        let changed = self.sound_devices_changed();
        if Button::new("Apply Sound Devices")
            .enabled(changeable && changed)
            .show(ui)
            .clicked()
        {
            return Some(self.set_sound_devices());
        }
        None
    }

    /// The Clipboard section; what the checkbox asks, when it changed.
    fn clipboard_section(
        &mut self,
        ui: &mut Ui,
        changeable: bool,
    ) -> Option<Result<Outcome, String>> {
        let clipboard = self.clipboard?;
        look::section(ui, "Clipboard");
        if clipboard.always {
            Text::new("This VM shares the clipboard with its console, and its memory can still be saved. Share Clipboard in the View menu turns sharing off in this window.")
                .shade(Shade::Faint)
                .show(ui);
            return None;
        }
        let before = self.clipboard_wanted;
        craft::ui::choice::Checkbox::new(Bind::bound(&mut self.clipboard_wanted))
            .label("Share the clipboard with the console")
            .enabled(changeable)
            .show(ui);
        Text::new("This VM's machine version can't save the clipboard with its memory: while sharing is on, it can't be suspended, and its snapshots leave its memory out. The guest needs spice-vdagent.")
            .shade(Shade::Faint)
            .show(ui);
        (self.clipboard_wanted != before).then(|| self.set_clipboard())
    }

    /// The pane of the entry shown; what a control there asks, when one changed.
    fn pane_ui(
        &mut self,
        ui: &mut Ui,
        pane: Option<Pane>,
        changeable: bool,
        saved: Option<&str>,
        current: Option<&AdapterRow>,
    ) -> Option<Result<Outcome, String>> {
        match pane? {
            Pane::Readout(at) => {
                let device = self.devices.get(at)?.clone();
                look::section(ui, &device.label);
                let help = match device.icon {
                    "drive" => {
                        "The disk's size as the guest sees it. On this computer it takes only the room the guest has filled."
                    }
                    "file" => {
                        "The image in the drive; the VM boots from it when its disk has no system."
                    }
                    "settings" => "How the VM boots: UEFI (most systems today) or the older BIOS.",
                    "lock" => "A TPM 2.0 for the guest (Windows 11 needs one), kept with the VM.",
                    _ => "",
                };
                let mut field = Field::new(device.label.clone()).value(device.value.clone());
                if !help.is_empty() {
                    field = field.help(Help::Text(help.into()));
                }
                field.show(ui, |ui, _| Text::new(device.value.clone()).show(ui));
                None
            }
            Pane::Adapter(_) => self.network_pane(ui, changeable, saved, current),
            Pane::Cdrom(at) => {
                self.drive_at = at;
                self.cdrom_section(ui, at)
            }
            Pane::Disk(at) => {
                self.disk_at = at;
                self.disk_section(ui, at, changeable)
            }
            Pane::Add => self.add_section(ui, changeable),
            Pane::Memory => self.memory_section(ui, changeable),
            Pane::Processors => self.processors_section(ui, changeable),
            Pane::Usb => self.usb_section(ui, changeable),
            Pane::Sound => self.sound_section(ui, changeable),
            Pane::Display => {
                if self.display.is_none() {
                    look::section(ui, "Display");
                    Text::new("Unknown").shade(Shade::Muted).show(ui);
                }
                self.display_section(ui, changeable)
            }
            Pane::Clipboard => self.clipboard_section(ui, changeable),
            Pane::Autostart => self.autostart_section(ui),
            Pane::Shares => self.shares_section(ui, changeable),
            Pane::General => self.general_section(ui, changeable),
            Pane::Power => self.power_section(ui),
            Pane::Snapshots => self.snapshots_section(ui),
            Pane::Isolation => self.isolation_section(ui),
            Pane::ResourceIsolation => self.resources_section(ui),
            Pane::GuestTools => self.guest_tools_section(ui),
            Pane::Autologin => self.autologin_section(ui),
            Pane::Encryption => self.encryption_section(ui, changeable),
            Pane::Advanced => self.advanced_section(ui, changeable),
        }
    }

    /// The network adapter shown: what it is connected to, and its port forwards.
    fn network_pane(
        &mut self,
        ui: &mut Ui,
        changeable: bool,
        saved: Option<&str>,
        current: Option<&AdapterRow>,
    ) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        let title = match current {
            Some(adapter) if self.adapters.len() > 1 => format!("Network adapter ({})", adapter.id),
            _ => "Network adapter".to_owned(),
        };
        look::section(ui, &title);
        if let Some(adapter) = current {
            let mut at_power_on = adapter.connect_at_power_on;
            Checkbox::new(Bind::bound(&mut at_power_on))
                .label("Connect at power on")
                .enabled(self.cdrom_locked().is_ok())
                .show(ui);
            if at_power_on != adapter.connect_at_power_on {
                answer = Some(self.connect_at_power_on(&adapter.id, at_power_on));
            }
        }
        RadioGroup::new("Connected to", Bind::bound(&mut self.chosen)).show(ui, |ui, _| {
            for choice in &self.choices {
                let detail = match &choice.blocked {
                    Some(why) => format!("{} {why}", choice.detail),
                    None => choice.detail.clone(),
                };
                Radio::new(choice.value.clone())
                    .label(choice.label.clone())
                    .detail(detail)
                    .enabled(changeable && !choice.value.is_empty() && choice.blocked.is_none())
                    .show(ui);
            }
        });
        Row::new().wrap(true).show(ui, |ui, _| {
            let changed = saved != Some(self.chosen.as_str());
            if Button::new("Connect")
                .enabled(changeable && changed)
                .show(ui)
                .clicked()
            {
                answer = Some(self.connect());
            }
            if self.offer_setup && Button::new("Install System Components").show(ui).clicked() {
                answer = Some(Ok(self.set_up()));
            }
        });
        if let Some(why) = &self.setup_blocked {
            Text::new(why.clone()).shade(Shade::Faint).show(ui);
        }
        if let Some(adapter) = current
            && adapter.attached == "nat"
        {
            look::section(ui, "Port forwards");
            if adapter.forwards.is_empty() {
                Text::new("None yet: nothing outside the VM can reach it.")
                    .shade(Shade::Faint)
                    .show(ui);
            }
            for forward in &adapter.forwards {
                Row::new().show(ui, |ui, _| {
                    Text::new(format!(
                        "{}:{} → guest port {} ({})",
                        forward.host_address,
                        forward.host_port,
                        forward.guest_port,
                        forward.protocol.to_uppercase()
                    ))
                    .show(ui);
                    if Button::new("Remove").enabled(changeable).show(ui).clicked() {
                        answer = Some(self.remove_forward(forward));
                    }
                });
            }
            Field::new("Port on this computer").show(ui, |ui, _| {
                TextField::new("Port on this computer", Bind::bound(&mut self.host_port))
                    .placeholder("2222")
                    .show(ui)
            });
            Field::new("Port in the guest").show(ui, |ui, _| {
                TextField::new("Port in the guest", Bind::bound(&mut self.guest_port))
                    .placeholder("22")
                    .show(ui)
            });
            Row::new().wrap(true).show(ui, |ui, _| {
                craft::ui::choice::Checkbox::new(Bind::bound(&mut self.udp))
                    .label("UDP")
                    .show(ui);
                if Button::new("Add Forward")
                    .enabled(changeable)
                    .show(ui)
                    .clicked()
                {
                    answer = Some(self.add_forward());
                }
            });
            Text::new("Forwards listen on 127.0.0.1, so only this computer reaches them.")
                .shade(Shade::Faint)
                .show(ui);
        }
        answer
    }

    /// Runs the system components' setup.
    pub fn set_up(&self) -> Outcome {
        Outcome::Run {
            id: "host.setup".into(),
            arguments: Map::new(),
        }
    }

    /// Shows the dialog. `Ok(Outcome::Run)` asks the window to run a command and open
    /// the dialog again; `Ok(Outcome::Closed)` closes it; `Err` is a message, and the
    /// dialog stays.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        if self.asking {
            return self.ask_about_edits(ui);
        }
        let mut answer: Option<Result<Outcome, String>> = None;
        let locked = self.locked.clone();
        let changeable = locked.is_none();
        let current = self.current().cloned();
        let saved = current.as_ref().map(|a| a.attached.clone());
        let mut open = self.open;
        let panes = self.panes();
        let entries: Vec<Entry> = panes.iter().map(|(_, entry)| entry.clone()).collect();
        let pane = panes.get(self.entry).map(|(pane, _)| *pane);
        let mut picked_page = None;
        let mut picked_entry = None;
        let shown = Dialog::new(format!("Settings for {}", self.target.name))
            .opened(Bind::bound(&mut open))
            .resizable(true)
            // One size for every entry, as in the mockup: a long page scrolls instead.
            .overlay(|overlay| overlay.size(SIZE).min_size(MIN_SIZE))
            // Focus starts on the tabs: a field partway down a long page would scroll
            // the page to it as it opens.
            .initial_focus(Initial::First)
            .buttons([FooterButton::new("Close", DialogRole::Cancel)])
            .show(ui, |ui, _| {
                Stack::new()
                    .gap(Gap::Stack)
                    .sizing(Sizing::Fill)
                    .show(ui, |ui, _| {
                        let keys = [HARDWARE, OPTIONS];
                        let source = keyed(&keys, |key: &usize| *key);
                        let out = TabStrip::new("Settings pages").shown(self.page).show_items(
                            ui,
                            &source,
                            &mut |key, _| {
                                Tab::new(if *key == OPTIONS {
                                    "Options"
                                } else {
                                    "Hardware"
                                })
                                .closable(false)
                            },
                        );
                        picked_page = look::tab_picked(out).0.filter(|page| *page != self.page);
                        if let Some(error) = &self.error {
                            Text::new(error.clone()).shade(Shade::Muted).show(ui);
                        }
                        if let Some(why) = &locked {
                            let why = if self.page == OPTIONS {
                                format!("{why} (Start with this computer can change now.)")
                            } else {
                                why.clone()
                            };
                            Text::new(why).shade(Shade::Muted).show(ui);
                        }
                        Grid::new(LIST_COLUMNS)
                            .gap(Gap::Section)
                            .cells(CellAlign::Top)
                            .sizing(Sizing::Fill)
                            .show(ui, |ui, _| {
                                let name = if self.page == OPTIONS {
                                    "Options"
                                } else {
                                    "Devices"
                                };
                                // The list scrolls on its own too: it then takes its own
                                // request to show the picked entry, which the page beside
                                // it would otherwise scroll to.
                                Stack::new()
                                    .gap(Gap::Stack)
                                    .sizing(Sizing::FillHeight)
                                    .scroll(Scroll::vertical())
                                    .show(ui, |ui, _| {
                                        let heads = if self.page == OPTIONS {
                                            ("Setting", "Summary")
                                        } else {
                                            ("Device", "Summary")
                                        };
                                        picked_entry =
                                            look::pick_table(ui, name, heads, &entries, self.entry);
                                        if self.page == HARDWARE
                                            && let Some(asked) = self.list_buttons(ui, changeable)
                                        {
                                            answer.get_or_insert(asked);
                                        }
                                    });
                                Stack::new()
                                    .gap(Gap::Stack)
                                    .sizing(Sizing::Fill)
                                    .scroll(Scroll::vertical())
                                    .show(ui, |ui, _| {
                                        if let Some(asked) = self.pane_ui(
                                            ui,
                                            pane,
                                            changeable,
                                            saved.as_deref(),
                                            current.as_ref(),
                                        ) {
                                            answer.get_or_insert(asked);
                                        }
                                    });
                            });
                    });
            });
        if let Some(page) = picked_page.filter(|page| *page != self.page) {
            self.page = page.min(OPTIONS);
            self.entry = 0;
        }
        if let Some(entry) = picked_entry {
            self.entry = entry;
            if let Some(Pane::Adapter(at)) = self.pane() {
                self.switch_adapter(at);
            }
        }
        self.open = open;
        if answer.is_some() {
            return answer;
        }
        shown.output.closed.and_then(|_| self.close())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn the_best_baseline_is_named_and_a_bigger_one_warned_of() {
        assert_eq!(baseline_hint("x86-64-v4", None), None);
        let best = Some("x86-64-v3");
        let warned = baseline_hint("x86-64-v4", best).unwrap();
        assert!(
            warned.contains("lacks some of x86-64-v4's features"),
            "{warned}"
        );
        for fine in ["host", "x86-64-v2", "x86-64-v3"] {
            let hint = baseline_hint(fine, best).unwrap();
            assert_eq!(
                hint,
                "x86-64-v3 is the highest baseline this computer runs whole."
            );
        }
    }

    fn target(running: bool) -> Target {
        Target {
            bundle: "/vms/Web.vmcraft".into(),
            name: "Web".into(),
            running,
            template: false,
        }
    }

    fn info() -> Value {
        json!({"running": false, "spec": {"nics": [
            {"id": "net0", "network": {"mode": "nat", "forwards": [
                {"protocol": "tcp", "host_address": "127.0.0.1", "host_port": 2222, "guest_port": 22}]}},
            {"id": "net1", "network": {"mode": "host-only", "network": "lab"}},
        ]}})
    }

    fn networks() -> Value {
        json!({"networks": [
            {"name": "lab", "mode": "host-only", "subnet": "10.43.0.0/24"},
            {"name": "quiet", "mode": "private", "subnet": null},
        ]})
    }

    fn helper(running: bool) -> Value {
        json!({"network_helper": {"running": running, "problem": "no socket"},
               "can_set_up": true, "why_not": null})
    }

    #[test]
    fn choices_say_what_each_network_does_and_why_one_is_off() {
        let dialog = NetworkSettings::new(
            target(false),
            Ok(info()),
            Ok(networks()),
            Ok(helper(false)),
            None,
        );
        let labels: Vec<&str> = dialog.choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "NAT (this VM's own)",
                "NAT network",
                "Host-only network lab",
                "Bridged network",
                "Private network quiet",
                "Not connected"
            ]
        );
        let lab = &dialog.choices[2];
        assert!(
            lab.detail.ends_with("Subnet 10.43.0.0/24."),
            "{}",
            lab.detail
        );
        assert!(lab.blocked.as_deref().unwrap().contains("no socket"));
        assert!(
            dialog.choices[1]
                .blocked
                .as_deref()
                .unwrap()
                .contains("Virtual Network Editor")
        );
        assert!(
            dialog.choices[4].blocked.is_none(),
            "private networks need no helper"
        );
        assert!(dialog.offer_setup);
        assert_eq!(dialog.chosen, "nat");
        assert_eq!(dialog.current().unwrap().forwards[0].host_port, 2222);

        let mut on_net1 = NetworkSettings::new(
            target(false),
            Ok(info()),
            Ok(networks()),
            Ok(helper(true)),
            Some("net1"),
        );
        assert_eq!((on_net1.adapter, on_net1.chosen.as_str()), (1, "lab"));
        assert!(!on_net1.offer_setup);
        on_net1.chosen = "quiet".into();
        let Ok(Outcome::Run { id, arguments }) = on_net1.connect() else {
            panic!("connects");
        };
        assert_eq!(id, "vm.network");
        assert_eq!(arguments["adapter"], "net1");
        assert_eq!(arguments["network"], "quiet");
    }

    #[test]
    fn forwards_are_checked_before_they_are_sent() {
        let mut dialog = NetworkSettings::new(
            target(false),
            Ok(info()),
            Ok(networks()),
            Ok(helper(true)),
            None,
        );
        dialog.host_port = "80000".into();
        dialog.guest_port = "22".into();
        assert!(dialog.add_forward().unwrap_err().contains("host port"));
        dialog.host_port = " 8080 ".into();
        dialog.udp = true;
        let Ok(Outcome::Run { id, arguments }) = dialog.add_forward() else {
            panic!("adds");
        };
        assert_eq!(id, "vm.forward-add");
        assert_eq!(
            (
                arguments["host-port"].as_u64(),
                arguments["protocol"].as_str()
            ),
            (Some(8080), Some("udp"))
        );
        let forward = dialog.current().unwrap().forwards[0].clone();
        let Ok(Outcome::Run { id, arguments }) = dialog.remove_forward(&forward) else {
            panic!("removes");
        };
        assert_eq!(id, "vm.forward-remove");
        assert_eq!(arguments["host-address"], "127.0.0.1");
    }

    #[test]
    fn a_running_vm_or_a_blocked_choice_changes_nothing() {
        let dialog = NetworkSettings::new(
            target(true),
            Ok(info()),
            Ok(networks()),
            Ok(helper(false)),
            None,
        );
        assert!(
            dialog
                .locked
                .as_deref()
                .unwrap()
                .contains("Shut the VM down")
        );
        let mut dialog = dialog;
        dialog.chosen = "disconnected".into();
        assert!(dialog.connect().unwrap_err().contains("Shut the VM down"));
        let mut blocked = NetworkSettings::new(
            target(false),
            Ok(info()),
            Ok(networks()),
            Ok(helper(false)),
            None,
        );
        blocked.chosen = "lab".into();
        assert!(blocked.connect().unwrap_err().contains("network helper"));
        let broken = NetworkSettings::new(
            target(false),
            Err("no VM".into()),
            Ok(networks()),
            Ok(helper(true)),
            None,
        );
        assert_eq!(broken.error.as_deref(), Some("no VM"));
        assert!(broken.connect().is_err());
    }

    #[test]
    fn clipboard_sharing_is_offered_where_the_machine_cant_save_it() {
        let with = |clipboard: Value, running: bool| {
            let mut info = info();
            info["clipboard"] = clipboard;
            NetworkSettings::new(
                target(running),
                Ok(info),
                Ok(networks()),
                Ok(helper(true)),
                None,
            )
        };
        let mut dialog = with(
            json!({"on": false, "always": false, "blocks_saving": false}),
            false,
        );
        assert_eq!(
            dialog.clipboard,
            Some(ClipboardRow {
                on: false,
                always: false
            })
        );
        assert!(!dialog.clipboard_wanted);
        dialog.clipboard_wanted = true;
        let Ok(Outcome::Run { id, arguments }) = dialog.set_clipboard() else {
            panic!("no command");
        };
        assert_eq!(id, "vm.clipboard");
        assert_eq!(arguments["on"], true);
        assert_eq!(arguments["bundle"], "/vms/Web.vmcraft");

        let on = with(
            json!({"on": true, "always": false, "blocks_saving": true}),
            false,
        );
        assert!(on.clipboard_wanted);
        let running = with(
            json!({"on": true, "always": false, "blocks_saving": true}),
            true,
        );
        assert!(
            running
                .set_clipboard()
                .unwrap_err()
                .contains("Shut the VM down")
        );
        // An answer without it (an older backend) shows no section.
        assert_eq!(with(Value::Null, false).clipboard, None);
    }

    #[test]
    fn displays_are_picked_where_the_vm_can_have_several() {
        let mut info = info();
        info["display"] = json!({"heads": 2, "multihead": true, "max": 4});
        let mut dialog = NetworkSettings::new(
            target(false),
            Ok(info.clone()),
            Ok(networks()),
            Ok(helper(true)),
            None,
        );
        assert_eq!(
            dialog.display,
            Some(DisplayRow {
                heads: 2,
                multihead: true,
                max: 4,
                can_3d: false,
                on_3d: false,
                why_no_3d: None,
            })
        );
        assert_eq!(dialog.displays_wanted, 2);
        dialog.displays_wanted = 3;
        let Ok(Outcome::Run { id, arguments }) = dialog.set_displays() else {
            panic!("no command");
        };
        assert_eq!(
            (id.as_str(), &arguments["count"]),
            ("vm.displays", &json!(3))
        );
        // Hostile numbers are kept in bounds.
        info["display"] = json!({"heads": 200, "multihead": true, "max": 9000});
        let dialog = NetworkSettings::new(
            target(false),
            Ok(info),
            Ok(networks()),
            Ok(helper(true)),
            None,
        );
        assert_eq!(dialog.display, None, "a max that isn't a byte is refused");
    }

    #[test]
    fn graphics_3d_are_asked_for_and_why_not_is_said() {
        let mut info = info();
        info["display"] = json!({"heads": 1, "multihead": true, "max": 4,
            "graphics_3d": {"on": false, "guest_can": true, "why_not": "No GPU."}});
        let mut dialog = NetworkSettings::new(
            target(false),
            Ok(info),
            Ok(networks()),
            Ok(helper(true)),
            None,
        );
        let display = dialog.display.clone().unwrap();
        assert!(display.can_3d && !display.on_3d);
        assert_eq!(display.why_no_3d.as_deref(), Some("No GPU."));
        assert!(!dialog.graphics_3d_wanted);
        dialog.graphics_3d_wanted = true;
        let Ok(Outcome::Run { id, arguments }) = dialog.set_graphics_3d() else {
            panic!("no command");
        };
        assert_eq!(
            (id.as_str(), &arguments["on"]),
            ("vm.graphics-3d", &json!(true))
        );
    }

    #[test]
    fn the_microphone_is_asked_for_and_the_sound_explained() {
        let mut info = info();
        info["sound"] = json!({"output": "pipewire", "microphone": false});
        let mut dialog = NetworkSettings::new(
            target(false),
            Ok(info),
            Ok(networks()),
            Ok(helper(true)),
            None,
        );
        assert_eq!(
            dialog.sound,
            Some(SoundRow {
                output: "pipewire".into(),
                microphone: false,
                output_device: String::new(),
                input_device: String::new(),
            })
        );
        dialog.microphone_wanted = true;
        let Ok(Outcome::Run { id, arguments }) = dialog.set_microphone() else {
            panic!("no command");
        };
        assert_eq!(
            (id.as_str(), &arguments["on"]),
            ("vm.microphone", &json!(true))
        );
        assert!(sound_words("pipewire").contains("PipeWire"));
        assert!(sound_words("none").contains("silence"));
        assert!(sound_words("anything else").contains("silence"));
    }
}
