//! The console's device bar (LOG.5): a row of icons along the console's bottom edge,
//! one per kind of device, that tell what the VM has and what each device does, with
//! the quick actions at hand: change or eject a disc, pull a network cable out or plug
//! it back in, the VM's USB devices, the display's fit and full screen, and the VM's
//! log.
//!
//! The bar reads `vm.device-status` about once a second while the console shows; the
//! hard disk icon lights while the disks read or write. Every action is an engine
//! command, answered as an [`Action`] the window runs. The icons are craft's where one
//! fits; the disc, USB plug and processor are vmcraft's own drawings ([`DeviceGlyph`]).

use craft::behavior::IconId;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::popover::Popover;
use craft::ui::primitives::{Glyph, IconSpec};
use craft::ui::style::{TypeRole, UiTokens};
use egui::{Color32, Painter, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::{Map, Value, json};

/// Seconds between two reads of the devices.
pub const POLL_SECS: f64 = 1.0;
/// Seconds the disk icon stays lit after the disks last read or wrote.
const LIT_SECS: f64 = 1.5;
/// The longest text kept from the backend's answer.
const MAX_TEXT: usize = 300;
/// The most devices of one kind shown.
const MAX_ROWS: usize = 16;

/// What the window does for the bar.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Runs engine command `id` with `arguments` (the VM's bundle included).
    Run {
        id: &'static str,
        arguments: Map<String, Value>,
    },
    /// Fires window command `id`, as its menu item would.
    Fire(&'static str),
    /// Asks for a disc image for CD/DVD drive `drive`, then puts it in.
    PickImage(String),
}

/// The bar's icons, each opening its own popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Disks,
    Cdroms,
    Network,
    Usb,
    Shares,
    Display,
    Processor,
}

impl Item {
    const ALL: [Item; 7] = [
        Item::Disks,
        Item::Cdroms,
        Item::Network,
        Item::Usb,
        Item::Shares,
        Item::Display,
        Item::Processor,
    ];

    /// The icon's accessible name, which tests find it by.
    pub fn label(self) -> &'static str {
        match self {
            Item::Disks => "Hard Disks",
            Item::Cdroms => "CD/DVD Drives",
            Item::Network => "Network Adapters",
            Item::Usb => "USB Devices",
            Item::Shares => "Shared Folders",
            Item::Display => "Display",
            Item::Processor => "Processors",
        }
    }
}

/// One disk, with its counters while the VM runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disk {
    pub id: String,
    pub bus: String,
    pub bytes: Option<(u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cdrom {
    pub id: String,
    /// The image the spec names.
    pub image: Option<String>,
    /// What QEMU has in the drive while the VM runs; `None` when that is unknown.
    pub inserted: Option<Option<String>>,
}

impl Cdrom {
    /// What the drive holds now: QEMU's answer while the VM runs, else the spec's.
    pub fn holds(&self) -> Option<&str> {
        match &self.inserted {
            Some(inserted) => inserted.as_deref(),
            None => self.image.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nic {
    pub id: String,
    pub model: String,
    pub mac: String,
    /// nat, nat-network, bridged, host-only, private or disconnected.
    pub mode: String,
    pub network: Option<String>,
    /// Whether the cable is plugged in, while the VM runs.
    pub connected: Option<bool>,
}

impl Nic {
    /// What the adapter is attached to, in words.
    pub fn attached(&self) -> String {
        let mode = match self.mode.as_str() {
            "nat" => "NAT",
            "nat-network" => "NAT network",
            "bridged" => "Bridged",
            "host-only" => "Host-only",
            "private" => "Private network",
            "disconnected" => "Not connected",
            _ => "Network",
        };
        match &self.network {
            Some(network) => format!("{mode} {network}"),
            None => mode.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub name: String,
    pub host_path: String,
    pub read_only: bool,
}

/// The devices, read from `vm.device-status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Devices {
    pub running: bool,
    /// kvm or tcg while the VM runs.
    pub accelerator: Option<String>,
    pub cpus: u64,
    pub cpu_model: String,
    pub memory_mib: u64,
    pub displays: u64,
    pub disks: Vec<Disk>,
    pub cdroms: Vec<Cdrom>,
    pub nics: Vec<Nic>,
    /// The host USB devices the VM has: port and name.
    pub usb: Vec<(String, String)>,
    pub usb_rules: u64,
    pub shares: Vec<Share>,
}

/// `value` as text, cleaned of control characters and cut to [`MAX_TEXT`].
fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(|text| {
        text.chars()
            .filter(|c| !c.is_control())
            .take(MAX_TEXT)
            .collect()
    })
}

fn rows<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_ROWS)
}

impl Devices {
    /// The backend's answer, read defensively: what isn't as expected is left out.
    pub fn from_answer(answer: &Value) -> Self {
        let number = |key: &str| answer.get(key).and_then(Value::as_u64).unwrap_or(0);
        Devices {
            running: answer
                .get("running")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            accelerator: text(answer.get("accelerator")),
            cpus: number("cpus"),
            cpu_model: text(answer.get("cpu_model")).unwrap_or_default(),
            memory_mib: number("memory_mib"),
            displays: number("displays"),
            disks: rows(answer, "disks")
                .filter_map(|disk| {
                    let read = disk.get("read_bytes").and_then(Value::as_u64);
                    let written = disk.get("written_bytes").and_then(Value::as_u64);
                    Some(Disk {
                        id: text(disk.get("id"))?,
                        bus: text(disk.get("bus")).unwrap_or_default(),
                        bytes: read.zip(written),
                    })
                })
                .collect(),
            cdroms: rows(answer, "cdroms")
                .filter_map(|cdrom| {
                    Some(Cdrom {
                        id: text(cdrom.get("id"))?,
                        image: text(cdrom.get("image")),
                        inserted: cdrom.get("inserted").and_then(|inserted| match inserted {
                            Value::Null => Some(None),
                            Value::String(_) => Some(text(Some(inserted))),
                            _ => None,
                        }),
                    })
                })
                .collect(),
            nics: rows(answer, "nics")
                .filter_map(|nic| {
                    Some(Nic {
                        id: text(nic.get("id"))?,
                        model: text(nic.get("model")).unwrap_or_default(),
                        mac: text(nic.get("mac")).unwrap_or_default(),
                        mode: text(nic.get("mode")).unwrap_or_default(),
                        network: text(nic.get("network")),
                        connected: nic.get("connected").and_then(Value::as_bool),
                    })
                })
                .collect(),
            usb: rows(answer, "usb")
                .filter_map(|device| Some((text(device.get("port"))?, text(device.get("name"))?)))
                .collect(),
            usb_rules: number("usb_rules"),
            shares: rows(answer, "shares")
                .filter_map(|share| {
                    Some(Share {
                        name: text(share.get("name"))?,
                        host_path: text(share.get("host_path")).unwrap_or_default(),
                        read_only: share
                            .get("read_only")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    })
                })
                .collect(),
        }
    }

    /// The bytes all disks have read and written.
    fn disk_bytes(&self) -> u64 {
        self.disks
            .iter()
            .filter_map(|disk| disk.bytes)
            .fold(0u64, |sum, (read, written)| {
                sum.saturating_add(read).saturating_add(written)
            })
    }

    /// The icon's tooltip: what it stands for, in a line or a few.
    pub fn tooltip(&self, item: Item) -> String {
        match item {
            Item::Disks => {
                if self.disks.is_empty() {
                    return "Hard disks: none".into();
                }
                let disks: Vec<String> = self
                    .disks
                    .iter()
                    .map(|disk| match disk.bytes {
                        Some((read, written)) => format!(
                            "{} ({}): read {}, written {}",
                            disk.id,
                            disk.bus,
                            bytes(read),
                            bytes(written)
                        ),
                        None => format!("{} ({})", disk.id, disk.bus),
                    })
                    .collect();
                format!("Hard disks\n{}", disks.join("\n"))
            }
            Item::Cdroms => {
                if self.cdroms.is_empty() {
                    return "CD/DVD drives: none".into();
                }
                let drives: Vec<String> = self
                    .cdroms
                    .iter()
                    .map(|drive| format!("{}: {}", drive.id, disc_name(drive.holds())))
                    .collect();
                format!("CD/DVD drives\n{}", drives.join("\n"))
            }
            Item::Network => {
                if self.nics.is_empty() {
                    return "Network adapters: none".into();
                }
                let nics: Vec<String> = self
                    .nics
                    .iter()
                    .map(|nic| {
                        let cable = match nic.connected {
                            Some(false) => ", cable pulled out",
                            _ => "",
                        };
                        format!("{}: {}{cable}", nic.id, nic.attached())
                    })
                    .collect();
                format!("Network adapters\n{}", nics.join("\n"))
            }
            Item::Usb => match (self.usb.len(), self.running) {
                (0, true) => "USB devices: none connected".into(),
                (0, false) => format!("USB devices: {} rules", self.usb_rules),
                (_, _) => {
                    let names: Vec<&str> = self.usb.iter().map(|(_, name)| name.as_str()).collect();
                    format!("USB devices\n{}", names.join("\n"))
                }
            },
            Item::Shares => {
                if self.shares.is_empty() {
                    return "Shared folders: none".into();
                }
                let shares: Vec<String> = self.shares.iter().map(share_line).collect();
                format!("Shared folders\n{}", shares.join("\n"))
            }
            Item::Display => format!(
                "Display: {} screen{}",
                self.displays.max(1),
                if self.displays > 1 { "s" } else { "" }
            ),
            Item::Processor => {
                let how = match self.accelerator.as_deref() {
                    Some("kvm") => "\nHardware virtualisation (KVM)",
                    Some("tcg") => "\nEmulated: no hardware virtualisation, so slow",
                    _ => "",
                };
                format!(
                    "{} processor{} ({}), {} MiB memory{how}",
                    self.cpus,
                    if self.cpus == 1 { "" } else { "s" },
                    self.cpu_model,
                    self.memory_mib
                )
            }
        }
    }
}

fn share_line(share: &Share) -> String {
    let access = if share.read_only {
        "read only"
    } else {
        "read and write"
    };
    format!("{}: {} ({access})", share.name, share.host_path)
}

/// A disc image's file name, or "Empty".
pub fn disc_name(image: Option<&str>) -> String {
    match image {
        Some(path) => path.rsplit('/').next().unwrap_or(path).to_owned(),
        None => "Empty".into(),
    }
}

/// `n` bytes in KiB, MiB or GiB.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "KiB", "MiB", "GiB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let name = UNITS.get(unit).copied().unwrap_or("bytes");
    if unit == 0 {
        format!("{n} {name}")
    } else {
        format!("{value:.1} {name}")
    }
}

/// The disc, USB plug and processor, drawn for vmcraft (craft has no icons for them).
#[derive(Clone, Copy, Debug, PartialEq, Eq, craft::ui::contract::MemoProps)]
pub enum DeviceGlyph {
    Disc,
    Usb,
    Processor,
}

const DISC: DeviceGlyph = DeviceGlyph::Disc;
const USB: DeviceGlyph = DeviceGlyph::Usb;
const PROCESSOR: DeviceGlyph = DeviceGlyph::Processor;

impl Glyph for DeviceGlyph {
    fn paint(&self, painter: &Painter, tokens: &UiTokens, rect: Rect, color: Color32, _: bool) {
        let side = rect.width().min(rect.height());
        let c = rect.center();
        let stroke = Stroke::new(tokens.stroke.medium, color);
        // Shares of the icon square, on a 16-unit grid.
        let u = side / 16.0;
        match self {
            DeviceGlyph::Disc => {
                painter.circle_stroke(c, 6.5 * u, stroke);
                painter.circle_stroke(c, 1.75 * u, stroke);
                // A glint on the disc's face.
                let arc: Vec<_> = (0..=6)
                    .map(|step| {
                        let angle = -2.6 + f32::from(step as u8) * 0.17;
                        c + vec2(angle.cos(), angle.sin()) * 4.25 * u
                    })
                    .collect();
                painter.add(egui::Shape::line(arc, stroke));
            }
            DeviceGlyph::Usb => {
                // A plug: the metal shell with its two windows, on a grip.
                let shell = Rect::from_min_max(c + vec2(-3.5, -7.0) * u, c + vec2(3.5, -1.0) * u);
                painter.rect_stroke(shell, 0.5 * u, stroke, StrokeKind::Middle);
                for x in [-1.75, 1.75] {
                    let window = Rect::from_center_size(c + vec2(x, -4.5) * u, vec2(1.5, 1.5) * u);
                    painter.rect_filled(window, 0.0, color);
                }
                let grip = Rect::from_min_max(c + vec2(-5.0, -1.0) * u, c + vec2(5.0, 5.0) * u);
                painter.rect_stroke(grip, 1.5 * u, stroke, StrokeKind::Middle);
                painter.line_segment([c + vec2(0.0, 5.0) * u, c + vec2(0.0, 7.5) * u], stroke);
            }
            DeviceGlyph::Processor => {
                let chip = Rect::from_center_size(c, vec2(9.0, 9.0) * u);
                painter.rect_stroke(chip, 1.0 * u, stroke, StrokeKind::Middle);
                let core = Rect::from_center_size(c, vec2(3.5, 3.5) * u);
                painter.rect_filled(core, 0.5 * u, color);
                for at in [-2.5f32, 0.0, 2.5] {
                    for (from, to) in [
                        (pos2(at, -4.5), pos2(at, -7.0)),
                        (pos2(at, 4.5), pos2(at, 7.0)),
                        (pos2(-4.5, at), pos2(-7.0, at)),
                        (pos2(4.5, at), pos2(7.0, at)),
                    ] {
                        painter
                            .line_segment([c + from.to_vec2() * u, c + to.to_vec2() * u], stroke);
                    }
                }
            }
        }
    }
}

impl Item {
    fn icon(self, devices: Option<&Devices>) -> IconSpec<'static> {
        match self {
            Item::Disks => IconSpec::svg(IconId::new("drive")),
            Item::Cdroms => IconSpec::glyph(&DISC),
            Item::Network => {
                let all_out = devices.is_some_and(|devices| {
                    !devices.nics.is_empty()
                        && devices
                            .nics
                            .iter()
                            .all(|nic| nic.connected == Some(false) || nic.mode == "disconnected")
                });
                IconSpec::svg(IconId::new(if all_out { "unlink" } else { "network" }))
            }
            Item::Usb => IconSpec::glyph(&USB),
            Item::Shares => IconSpec::svg(IconId::new("folder")),
            Item::Display => IconSpec::svg(IconId::new("monitor")),
            Item::Processor => IconSpec::glyph(&PROCESSOR),
        }
    }
}

/// The bar of one VM.
#[derive(Debug, Clone)]
pub struct DeviceBar {
    bundle: String,
    devices: Option<Devices>,
    /// Why the last read failed.
    failed: Option<String>,
    /// When the devices are next read; `None` reads them at once.
    due: Option<f64>,
    /// The disks' byte count at the last read, and until when the disk icon is lit.
    disk_bytes: Option<u64>,
    lit_until: f64,
    open: Option<Item>,
}

impl DeviceBar {
    pub fn new(bundle: &str) -> Self {
        DeviceBar {
            bundle: bundle.to_owned(),
            devices: None,
            failed: None,
            due: None,
            disk_bytes: None,
            lit_until: 0.0,
            open: None,
        }
    }

    pub fn bundle(&self) -> &str {
        &self.bundle
    }

    pub fn devices(&self) -> Option<&Devices> {
        self.devices.as_ref()
    }

    /// The popover open, if any.
    pub fn open(&self) -> Option<Item> {
        self.open
    }

    /// Opens `item`'s popover, as a click on its icon does.
    pub fn open_item(&mut self, item: Item) {
        self.open = Some(item);
    }

    /// Whether the disk icon is lit at `now`.
    pub fn lit(&self, now: f64) -> bool {
        now < self.lit_until
    }

    /// Whether the devices should be read again at `now`.
    pub fn due(&self, now: f64) -> bool {
        self.due.is_none_or(|due| now >= due)
    }

    /// Reads the devices again on the next frame, as after an action.
    pub fn refresh(&mut self) {
        self.due = None;
    }

    /// The arguments every command of the bar takes.
    pub fn arguments(&self) -> Map<String, Value> {
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(self.bundle.clone()));
        arguments
    }

    /// Takes the backend's answer to `vm.device-status`, read at `now`.
    pub fn load(&mut self, answer: Result<Value, String>, now: f64) {
        self.due = Some(now + POLL_SECS);
        match answer {
            Ok(answer) => {
                let devices = Devices::from_answer(&answer);
                let total = devices.disk_bytes();
                if self.disk_bytes.is_some_and(|before| before != total) {
                    self.lit_until = now + LIT_SECS;
                }
                self.disk_bytes = devices.running.then_some(total);
                self.devices = Some(devices);
                self.failed = None;
            }
            Err(why) => self.failed = Some(why.chars().take(MAX_TEXT).collect()),
        }
    }

    fn run(&self, id: &'static str, more: Value) -> Action {
        let mut arguments = self.arguments();
        if let Value::Object(more) = more {
            arguments.extend(more);
        }
        Action::Run { id, arguments }
    }

    /// Draws the bar along the bottom of `ui` and returns what the user asked for.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Action> {
        let now = ui.input(|input| input.time);
        let mut action = None;
        Row::new().gap(Gap::Tight).show(ui, |ui, _| {
            for item in Item::ALL {
                let devices = self.devices.as_ref();
                let tip = devices.map_or_else(|| item.label().to_owned(), |d| d.tooltip(item));
                let lit = item == Item::Disks && self.lit(now);
                let opener = IconButton::new(item.icon(devices))
                    .label(item.label())
                    .tooltip(tip)
                    .selected(lit || self.open == Some(item))
                    .show(ui);
                if opener.clicked() {
                    self.open = if self.open == Some(item) {
                        None
                    } else {
                        Some(item)
                    };
                }
                if self.open == Some(item) {
                    let mut open = true;
                    let shown = Popover::new(item.label(), Bind::bound(&mut open))
                        .opened_by(&opener.response)
                        .show(ui, |ui, _| self.body(ui, item));
                    if let Some(chosen) = shown.inner.flatten() {
                        action = Some(chosen);
                        open = false;
                    }
                    if !open {
                        self.open = None;
                    }
                }
            }
            if IconButton::new(IconSpec::svg(IconId::new("list")))
                .label("View VM Log")
                .tooltip("This VM's log")
                .show(ui)
                .clicked()
            {
                action = Some(Action::Fire("vm.log"));
            }
            if let Some(why) = &self.failed {
                Text::new(why.clone()).shade(Shade::Faint).show(ui);
            }
        });
        action
    }

    /// `item`'s popover: the details, then its actions.
    fn body(&self, ui: &mut Ui, item: Item) -> Option<Action> {
        let devices = self.devices.as_ref()?;
        let mut action = None;
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            Text::new(item.label()).role(TypeRole::Heading).show(ui);
            match item {
                Item::Disks => {
                    for line in devices.tooltip(item).lines().skip(1) {
                        Text::new(line.to_owned()).show(ui);
                    }
                    if !devices.running {
                        Text::new("The disks' activity shows while the VM runs.")
                            .shade(Shade::Muted)
                            .show(ui);
                    }
                    if Button::new("Settings…").show(ui).clicked() {
                        action = Some(Action::Fire("vm.settings"));
                    }
                }
                Item::Cdroms => {
                    if devices.cdroms.is_empty() {
                        Text::new("No CD/DVD drive: add one in the VM's settings.")
                            .shade(Shade::Muted)
                            .show(ui);
                    }
                    for drive in &devices.cdroms {
                        let holds = drive.holds();
                        Text::new(format!("{}: {}", drive.id, disc_name(holds))).show(ui);
                        if let Some(path) = holds {
                            Text::new(path.to_owned()).shade(Shade::Faint).show(ui);
                        }
                        Row::new().gap(Gap::Tight).show(ui, |ui, _| {
                            if Button::new(format!("Choose Image for {}…", drive.id))
                                .show(ui)
                                .clicked()
                            {
                                action = Some(Action::PickImage(drive.id.clone()));
                            }
                            if Button::new(format!("Eject {}", drive.id))
                                .enabled(holds.is_some())
                                .show(ui)
                                .clicked()
                            {
                                action = Some(self.run("vm.cdrom", json!({"drive": drive.id})));
                            }
                        });
                    }
                }
                Item::Network => {
                    if devices.nics.is_empty() {
                        Text::new("No network adapter.")
                            .shade(Shade::Muted)
                            .show(ui);
                    }
                    for nic in &devices.nics {
                        Text::new(format!("{}: {}", nic.id, nic.attached())).show(ui);
                        Text::new(format!("{}, MAC {}", nic.model, nic.mac))
                            .shade(Shade::Faint)
                            .show(ui);
                        if nic.mode == "disconnected" {
                            continue;
                        }
                        match nic.connected {
                            Some(true) => {
                                if Button::new(format!("Disconnect Cable from {}", nic.id))
                                    .show(ui)
                                    .clicked()
                                {
                                    action = Some(self.run(
                                        "vm.link",
                                        json!({"adapter": nic.id, "connected": false}),
                                    ));
                                }
                            }
                            Some(false) => {
                                Text::new("Cable pulled out").shade(Shade::Muted).show(ui);
                                if Button::new(format!("Connect Cable to {}", nic.id))
                                    .show(ui)
                                    .clicked()
                                {
                                    action = Some(self.run(
                                        "vm.link",
                                        json!({"adapter": nic.id, "connected": true}),
                                    ));
                                }
                            }
                            None => {}
                        }
                    }
                    if Button::new("Network Settings…").show(ui).clicked() {
                        action = Some(Action::Fire("vm.settings"));
                    }
                }
                Item::Usb => {
                    for (port, name) in &devices.usb {
                        Text::new(format!("{name} (port {port})")).show(ui);
                    }
                    if devices.usb.is_empty() {
                        Text::new("No USB device of this computer is connected to the VM.")
                            .shade(Shade::Muted)
                            .show(ui);
                    }
                    if Button::new("Removable Devices…").show(ui).clicked() {
                        action = Some(Action::Fire("vm.removable-devices"));
                    }
                }
                Item::Shares => {
                    for share in &devices.shares {
                        Text::new(share_line(share)).show(ui);
                    }
                    if devices.shares.is_empty() {
                        Text::new("No shared folder.").shade(Shade::Muted).show(ui);
                    }
                    if Button::new("Shared Folder Settings…").show(ui).clicked() {
                        action = Some(Action::Fire("vm.settings"));
                    }
                }
                Item::Display => {
                    Text::new(devices.tooltip(item)).show(ui);
                    for (label, id) in [
                        ("Fit Window to Console", "view.fit-console"),
                        ("Resize Guest with Window", "view.autofit-guest"),
                        ("Full Screen", "view.full-screen-console"),
                    ] {
                        if Button::new(label).show(ui).clicked() {
                            action = Some(Action::Fire(id));
                        }
                    }
                }
                Item::Processor => {
                    for line in devices.tooltip(item).lines() {
                        Text::new(line.to_owned()).show(ui);
                    }
                }
            }
        });
        action
    }
}

#[cfg(test)]
mod tests;
