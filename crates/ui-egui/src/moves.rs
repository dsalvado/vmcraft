//! The forms of moves and interchange (M7.7): Move to Another Host, Move In, Import OVA
//! or OVF, and Export to OVA.
//!
//! Each form gathers what the user chose and says what to run ([`Outcome`]); the
//! window runs it, as it runs every command. Paths are typed or browsed for. Move In
//! and Import read what they are given first (`vm.compatibility` with the package,
//! `vm.ovf-info`) through [`take_request`](MoveIn::take_request), so the form shows
//! what the VM becomes here before anything is unpacked.

use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Entry, Gap, Props as _, Scroll, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, Help};
use craft::ui::layout_components::Stack;
use craft::ui::patterns::form_dialogs::PathRow;
use craft::ui::pickers::Select;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Map, Value, json};

use crate::backend::{Pick, PickFor};
use crate::compat_view::{self, Need};
use crate::dialogs::{Outcome, Target, ok_cancel, run};
use crate::new_vm::clean_path;

/// What a Browse button asks the window to pick: what for, the title, and the kind.
pub type Browse = (PickFor, &'static str, Pick);

/// The longest text kept from one field of an answer.
const MAX_TEXT: usize = 500;
/// Most networks a package lists that the form offers choices for.
const MAX_NETWORKS: usize = 32;
/// Most networks of this computer offered as a target.
const MAX_HERE: usize = 256;
/// The words for a field Browse can't fill here.
const NO_BROWSE: &str = "This window can't show file dialogs: type the path.";

/// What the window picks for a package to move in.
pub const PACKAGE_PICK: Pick = Pick::File {
    filter: "VM packages",
    extensions: &[vm_core::branding::PACKAGE_EXTENSION],
};

/// What the window picks for an OVA or OVF.
pub const OVF_PICK: Pick = Pick::File {
    filter: "OVA, OVF and .vmx files",
    extensions: &["ova", "ovf", "vmx"],
};

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|t| t.chars().take(MAX_TEXT).collect())
}

/// `bytes` in the largest unit that keeps it at least 1, one decimal under 10.
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let name = UNITS.get(unit).copied().unwrap_or("bytes");
    if unit == 0 {
        format!("{bytes} bytes")
    } else if value < 10.0 {
        format!("{value:.1} {name}")
    } else {
        format!("{value:.0} {name}")
    }
}

/// A path field with Browse; returns whether Browse was pressed.
fn path_field(ui: &mut Ui, label: &str, help: &str, path: &mut String, can_browse: bool) -> bool {
    let shown = Field::new(label.to_owned())
        .help(Help::Text(help.to_owned().into()))
        .show(ui, |ui, _| {
            let mut row = PathRow::new(label.to_owned(), Bind::bound(path));
            if !can_browse {
                row = row.browse_reason(NO_BROWSE);
            }
            row.show(ui)
        });
    shown.inner.is_some_and(|row| row.browse)
}

/// The OK, Cancel and closing answers of a form's dialog.
fn answered<F>(picked: Option<usize>, closed: bool, accept: F) -> Option<Result<Outcome, String>>
where
    F: FnOnce() -> Result<Outcome, String>,
{
    match (picked, closed) {
        (Some(0), _) => Some(accept()),
        (_, true) => Some(Ok(Outcome::Closed)),
        _ => None,
    }
}

/// Move to Another Host: the folder the package goes to, what a linked clone takes
/// along, and a suspended VM's saved state.
#[derive(Debug, Clone)]
pub struct MoveOut {
    pub target: Target,
    pub folder: String,
    /// A linked clone: its disks stand on a template's.
    pub linked: bool,
    /// For a linked clone: copy what it uses of the template (on), or bring the
    /// template along.
    pub flatten: bool,
    pub suspended: bool,
    /// For a suspended VM: throw its saved state away.
    pub discard: bool,
    can_browse: bool,
    browse: Option<Browse>,
    open: bool,
}

impl MoveOut {
    pub fn new(target: Target, linked: bool, suspended: bool, can_browse: bool) -> Self {
        Self {
            target,
            folder: String::new(),
            linked,
            flatten: true,
            suspended,
            discard: false,
            can_browse,
            browse: None,
            open: true,
        }
    }

    pub fn reopen(&mut self) {
        self.open = true;
    }

    pub fn take_browse(&mut self) -> Option<Browse> {
        self.browse.take()
    }

    pub fn picked(&mut self, path: &str) {
        self.folder = clean_path(path);
    }

    /// What Move runs, or why it can't run yet.
    pub fn accept(&self) -> Result<Outcome, String> {
        let folder = clean_path(&self.folder);
        if folder.is_empty() {
            return Err("Choose the folder the package goes to: a USB drive, a network share or a synced folder.".into());
        }
        if self.suspended && !self.discard {
            return Err("The VM is suspended, and another computer's QEMU can't load its saved state: choose to discard it, or resume the VM here and shut it down first.".into());
        }
        Ok(run(
            "vm.move",
            json!({
                "bundle": self.target.bundle,
                "folder": folder,
                "linked": if self.flatten { "flatten" } else { "template" },
                "discard-state": self.suspended && self.discard,
            }),
        ))
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut browse = false;
        let can_browse = self.can_browse;
        let name = self.target.name.clone();
        let Self {
            folder,
            linked,
            flatten,
            suspended,
            discard,
            open,
            ..
        } = self;
        let shown = Dialog::new(format!("Move {name} to Another Host"))
            .opened(Bind::bound(open))
            .resizable(true)
            .buttons(ok_cancel("Move"))
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    Text::new(format!(
                        "{name} is written, snapshots included, as one checksummed package. Copy it to the other computer, or write it where both can reach, and choose Move In there."
                    ))
                    .show(ui);
                    browse = path_field(
                        ui,
                        "Folder for the package",
                        "A USB drive, a network share or a synced folder. The package is named after the VM.",
                        folder,
                        can_browse,
                    );
                    if *linked {
                        RadioGroup::new("This VM is a linked clone", Bind::bound(flatten)).show(
                            ui,
                            |ui, _| {
                                Radio::new(true)
                                    .label("Make it stand alone")
                                    .detail("What it uses of its template is copied into its own disks: a larger package, and the other computer needs nothing else.")
                                    .show(ui);
                                Radio::new(false)
                                    .label("Bring its template along")
                                    .detail("The template goes in the package too, and is moved in first on the other computer, unless it is there already.")
                                    .show(ui);
                            },
                        );
                    }
                    if *suspended {
                        Checkbox::new(Bind::bound(discard)).label("Discard the saved state (as after a power cut)")
                        .show(ui);
                        Text::new("The VM is suspended, and another computer's QEMU can't load what it saved.")
                            .shade(Shade::Muted)
                            .show(ui);
                    }
                    Text::new("The VM stays here, marked moved away, so two copies never run with the same network addresses: take the move back to use it here again, or remove it once it runs on the other computer.")
                        .shade(Shade::Muted)
                        .show(ui);
                });
            });
        if browse {
            self.browse = Some((PickFor::MoveFolder, "Folder for the Package", Pick::Folder));
        }
        answered(shown.output.picked, shown.output.closed.is_some(), || {
            self.accept()
        })
    }
}

/// Export to OVA: the folder the OVA goes to.
#[derive(Debug, Clone)]
pub struct ExportOva {
    pub target: Target,
    pub folder: String,
    can_browse: bool,
    browse: Option<Browse>,
    open: bool,
}

impl ExportOva {
    pub fn new(target: Target, can_browse: bool) -> Self {
        Self {
            target,
            folder: String::new(),
            can_browse,
            browse: None,
            open: true,
        }
    }

    pub fn reopen(&mut self) {
        self.open = true;
    }

    pub fn take_browse(&mut self) -> Option<Browse> {
        self.browse.take()
    }

    pub fn picked(&mut self, path: &str) {
        self.folder = clean_path(path);
    }

    pub fn accept(&self) -> Result<Outcome, String> {
        let folder = clean_path(&self.folder);
        if folder.is_empty() {
            return Err("Choose the folder the OVA goes to.".into());
        }
        Ok(run(
            "vm.export-ovf",
            json!({"bundle": self.target.bundle, "folder": folder}),
        ))
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut browse = false;
        let can_browse = self.can_browse;
        let name = self.target.name.clone();
        let Self { folder, open, .. } = self;
        let shown = Dialog::new(format!("Export {name} to OVA"))
            .opened(Bind::bound(open))
            .resizable(true)
            .buttons(ok_cancel("Export"))
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    Text::new(format!(
                        "{name} is written as an OVA that other VM software imports: its disks as they are now (snapshots merged in; the VM keeps its own), its processors, memory and firmware, its CD/DVD drive and its network adapters, with their addresses."
                    ))
                    .show(ui);
                    browse = path_field(
                        ui,
                        "Folder for the OVA",
                        "The OVA is named after the VM.",
                        folder,
                        can_browse,
                    );
                    Text::new("Stays with this VM: its TPM, shared folders and USB devices, which other programs set up their own way. The disks go on a SATA controller and the adapters become Intel E1000, which guests have drivers for.")
                        .shade(Shade::Muted)
                        .show(ui);
                });
            });
        if browse {
            self.browse = Some((PickFor::ExportFolder, "Folder for the OVA", Pick::Folder));
        }
        answered(shown.output.picked, shown.output.closed.is_some(), || {
            self.accept()
        })
    }
}

/// One network a package's adapters name, and what it becomes here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkChoice {
    pub name: String,
    /// The mode it had on the other computer.
    pub mode: Option<String>,
    /// The mode of the network of that name here.
    pub here: Option<String>,
    /// The package carries its definition.
    pub defined: bool,
    /// Why the engine's own default doesn't fit.
    pub problem: Option<String>,
    /// The action: `keep`, `create`, `to:<network>` or `disconnect`.
    pub action: String,
}

impl NetworkChoice {
    fn read(value: &Value) -> Option<Self> {
        let name = text(value, "name")?;
        let default = text(value, "default");
        Some(Self {
            mode: text(value, "mode"),
            here: text(value, "here"),
            defined: value.get("defined").and_then(Value::as_bool) == Some(true),
            problem: text(value, "problem"),
            action: default.unwrap_or_else(|| "disconnect".into()),
            name,
        })
    }

    /// The choices offered, as (action, words).
    pub fn entries(&self, networks_here: &[String]) -> Vec<(String, String)> {
        let mut entries = Vec::new();
        if let Some(here) = &self.here {
            entries.push(("keep".to_owned(), format!("{} here ({here})", self.name)));
        }
        if self.defined && self.here.is_none() {
            let mode = self.mode.as_deref().unwrap_or("as it was");
            entries.push((
                "create".to_owned(),
                format!("Make {} here ({mode})", self.name),
            ));
        }
        for other in networks_here.iter().filter(|n| **n != self.name) {
            entries.push((format!("to:{other}"), format!("Connect to {other} instead")));
        }
        if self.mode.as_deref() == Some("nat") {
            entries.push(("to:nat".to_owned(), "Use the VM's own NAT".to_owned()));
        }
        entries.push((
            "disconnect".to_owned(),
            "Leave its adapters unplugged".to_owned(),
        ));
        entries
    }
}

/// The processor models offered: keep the VM's, this computer's own, or a baseline.
const CPU_MODELS: [&str; 4] = ["host", "x86-64-v2", "x86-64-v3", "x86-64-v4"];

/// Move In: a package another host wrote, read first, then the networks, the
/// processor model and the folder.
#[derive(Debug, Clone)]
pub struct MoveIn {
    pub package: String,
    /// The package as last read, and what it was read from.
    pub read: Option<(String, Result<Value, String>)>,
    pub needs: Vec<Need>,
    pub networks: Vec<NetworkChoice>,
    pub networks_here: Vec<String>,
    /// `keep`, or one of [`CPU_MODELS`].
    pub cpu: String,
    pub replace: bool,
    pub folder: String,
    pub expanded: bool,
    request: Option<(String, Map<String, Value>)>,
    can_browse: bool,
    browse: Option<Browse>,
    open: bool,
}

impl MoveIn {
    /// The form; `networks` is this computer's `network.list`.
    pub fn new(networks: &Value, can_browse: bool) -> Self {
        let networks_here = networks
            .get("networks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_HERE)
            .filter_map(|n| text(n, "name"))
            .collect();
        Self {
            package: String::new(),
            read: None,
            needs: Vec::new(),
            networks: Vec::new(),
            networks_here,
            cpu: "keep".into(),
            replace: false,
            folder: String::new(),
            expanded: false,
            request: None,
            can_browse,
            browse: None,
            open: true,
        }
    }

    pub fn reopen(&mut self) {
        self.open = true;
    }

    pub fn take_browse(&mut self) -> Option<Browse> {
        self.browse.take()
    }

    pub fn picked(&mut self, purpose: PickFor, path: &str) {
        match purpose {
            PickFor::MoveInFolder => self.folder = clean_path(path),
            _ => {
                self.package = clean_path(path);
                self.ask_read();
            }
        }
    }

    /// The command to run for the form (reading the package), once.
    pub fn take_request(&mut self) -> Option<(String, Map<String, Value>)> {
        self.request.take()
    }

    fn ask_read(&mut self) {
        let package = clean_path(&self.package);
        if package.is_empty() {
            return;
        }
        let mut arguments = Map::new();
        arguments.insert("package".into(), Value::String(package));
        self.request = Some(("vm.compatibility".into(), arguments));
    }

    /// Takes the answer to [`take_request`](Self::take_request).
    pub fn answer(&mut self, result: Result<Value, String>) {
        let package = clean_path(&self.package);
        if let Ok(described) = &result {
            self.needs = compat_view::needs(described);
            self.networks = described
                .get("networks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(MAX_NETWORKS)
                .filter_map(NetworkChoice::read)
                .collect();
            self.replace = false;
        } else {
            self.needs.clear();
            self.networks.clear();
        }
        self.read = Some((package, result));
    }

    /// The package as read, when it is still the one in the field.
    fn described(&self) -> Option<&Value> {
        match &self.read {
            Some((path, Ok(value))) if *path == clean_path(&self.package) => Some(value),
            _ => None,
        }
    }

    fn already_here(&self) -> Option<bool> {
        let copy = self.described()?.get("already_here")?;
        copy.as_object()?;
        Some(copy.get("moved_away").and_then(Value::as_bool) == Some(true))
    }

    /// What Move In runs, or why it can't run yet.
    pub fn accept(&self) -> Result<Outcome, String> {
        if clean_path(&self.package).is_empty() {
            return Err("Choose the package to move in.".into());
        }
        if self.described().is_none() {
            return Err("Read the package first: Check Package says what it holds and what it becomes here.".into());
        }
        let mut arguments = json!({"package": clean_path(&self.package)});
        let Some(object) = arguments.as_object_mut() else {
            return Err("The form couldn't be read.".into());
        };
        let folder = clean_path(&self.folder);
        if !folder.is_empty() {
            object.insert("folder".into(), json!(folder));
        }
        if !self.networks.is_empty() {
            let pairs: Vec<String> = self
                .networks
                .iter()
                .map(|n| format!("{}={}", n.name, n.action))
                .collect();
            object.insert("networks".into(), json!(pairs.join(",")));
        }
        if CPU_MODELS.contains(&self.cpu.as_str()) {
            object.insert("cpu-model".into(), json!(self.cpu));
        }
        if self.already_here().is_some() {
            if !self.replace {
                return Err("A copy of this VM is in the library already: choose to replace it, or remove it first.".into());
            }
            object.insert("replace".into(), json!(true));
        }
        Ok(run("vm.move-in", arguments))
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut browse = None;
        let mut check = false;
        let can_browse = self.can_browse;
        let described = self.described().cloned();
        let failed = match &self.read {
            Some((path, Err(why))) if *path == clean_path(&self.package) => Some(why.clone()),
            _ => None,
        };
        let already = self.already_here();
        let mut open = self.open;
        let shown = Dialog::new("Move In from Another Host")
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons(ok_cancel("Move In"))
            .show(ui, |ui, _| {
                Stack::new()
                    .gap(Gap::Stack)
                    .scroll(Scroll::vertical())
                    .show(ui, |ui, _| {
                        if path_field(
                            ui,
                            "Package",
                            "The .vmcraftpkg file Move to Another Host wrote on the other computer.",
                            &mut self.package,
                            can_browse,
                        ) {
                            browse = Some((PickFor::Package, "Package to Move In", PACKAGE_PICK));
                        }
                        if craft::ui::buttons::Button::new("Check Package").show(ui).clicked() {
                            check = true;
                        }
                        if let Some(why) = &failed {
                            Text::new(format!("The package can't be read: {why}"))
                                .shade(Shade::Muted)
                                .show(ui);
                        }
                        let Some(described) = &described else {
                            if failed.is_none() {
                                Text::new("Choose a package and check it: the form then says what it holds and what it becomes here, before anything is unpacked.")
                                    .shade(Shade::Muted)
                                    .show(ui);
                            }
                            return;
                        };
                        self.package_details(ui, described);
                        let subject = described
                            .get("vm")
                            .and_then(|vm| text(vm, "name"))
                            .unwrap_or_else(|| "The VM".into());
                        compat_view::banner(ui, &self.needs, &subject);
                        compat_view::grouped(ui, &self.needs, &mut self.expanded, false);
                        self.network_choices(ui);
                        self.cpu_choice(ui, described);
                        if path_field(
                            ui,
                            "Folder",
                            "The VM's own folder is made in this one. Empty: where new VMs go.",
                            &mut self.folder,
                            can_browse,
                        ) {
                            browse = Some((PickFor::MoveInFolder, "Folder for the VM", Pick::Folder));
                        }
                        if let Some(moved_away) = already {
                            Checkbox::new(Bind::bound(&mut self.replace)).label("Replace the copy in the library")
                                .show(ui);
                            let why = if moved_away {
                                "This VM moved away from here earlier, and its old copy is still in the library: replacing it deletes that copy's folder (its passwords stay in the keyring)."
                            } else {
                                "A copy of this VM, with the same identity and network addresses, is already in the library: replacing it deletes that copy's folder."
                            };
                            Text::new(why).shade(Shade::Muted).show(ui);
                        }
                    });
            });
        self.open = open;
        if check {
            self.ask_read();
        }
        if browse.is_some() {
            self.browse = browse;
        }
        answered(shown.output.picked, shown.output.closed.is_some(), || {
            self.accept()
        })
    }

    fn package_details(&self, ui: &mut Ui, described: &Value) {
        let name = described
            .get("vm")
            .and_then(|vm| text(vm, "name"))
            .unwrap_or_default();
        let bytes = described.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        let files = described.get("files").and_then(Value::as_u64).unwrap_or(0);
        Text::new(name).role(TypeRole::Title).show(ui);
        let mut lines = vec![format!("{files} files, {}", size_text(bytes))];
        if let Some(origin) = described.get("origin") {
            match (text(origin, "qemu"), text(origin, "cpu")) {
                (Some(qemu), Some(cpu)) => lines.push(format!("Last ran on QEMU {qemu}, on {cpu}")),
                (Some(qemu), None) => lines.push(format!("Last ran on QEMU {qemu}")),
                (None, Some(cpu)) => lines.push(format!("Last ran on {cpu}")),
                (None, None) => {}
            }
        }
        if let Some(template) = described.get("template").filter(|t| t.is_object()) {
            let name = text(template, "name").unwrap_or_default();
            if template.get("here").and_then(Value::as_bool) == Some(true) {
                lines.push(format!("A linked clone of {name}, which is here already"));
            } else {
                lines.push(format!(
                    "A linked clone: its template {name} comes in first"
                ));
            }
        }
        for line in lines {
            Text::new(line).shade(Shade::Muted).show(ui);
        }
    }

    fn network_choices(&mut self, ui: &mut Ui) {
        if self.networks.is_empty() {
            return;
        }
        Text::new("Networks").role(TypeRole::Title).show(ui);
        let here = self.networks_here.clone();
        for network in &mut self.networks {
            let entries: Vec<Entry<String>> = network
                .entries(&here)
                .into_iter()
                .map(|(action, words)| Entry::new(action, words))
                .collect();
            let mode = network.mode.clone().unwrap_or_else(|| "network".into());
            let mut help = format!("A {mode} network on the other computer.");
            if let Some(problem) = &network.problem {
                help = format!("{help} {problem}");
            }
            let label = network.name.clone();
            Field::new(label.clone())
                .help(Help::Text(help.into()))
                .show(ui, |ui, _| {
                    Select::new(label.clone(), Bind::bound(&mut network.action), &entries).show(ui)
                });
        }
    }

    fn cpu_choice(&mut self, ui: &mut Ui, described: &Value) {
        let current = text(described, "cpu_model").unwrap_or_else(|| "host".into());
        let best = text(described, "best_baseline");
        let mut entries = vec![Entry::new(
            "keep".to_owned(),
            format!("Keep its own ({})", model_words(&current)),
        )];
        for model in CPU_MODELS.iter().filter(|m| **m != current) {
            let mut words = model_words(model);
            if best.as_deref() == Some(*model) {
                words.push_str(", the highest this computer runs whole");
            }
            entries.push(Entry::new((*model).to_owned(), words));
        }
        Field::new("Processor model")
            .help(Help::Text(
                "A baseline model stays the same on every computer, so guests (Windows among them) don't see a new processor after a move. The VM's snapshots keep theirs.".into(),
            ))
            .show(ui, |ui, _| {
                Select::new("Processor model", Bind::bound(&mut self.cpu), &entries).show(ui)
            });
    }
}

fn model_words(model: &str) -> String {
    match model {
        "host" => "this computer's own processor".into(),
        other => format!("baseline {other}"),
    }
}

/// Import a VM from another program: an OVA or OVF (`vm.import-ovf`), or a `.vmx` or
/// the folder holding it (`vm.import-vmx`, M7.5b). The file is read first, then the
/// devices, the guest, the addresses, the name and the folder.
#[derive(Debug, Clone)]
pub struct ImportOvf {
    pub source: String,
    /// What was last read, with the choices it was read for.
    pub read: Option<(String, Result<Value, String>)>,
    pub needs: Vec<Need>,
    /// The virtio devices, for guests with their drivers.
    pub virtio: bool,
    /// `""` for what the package says, or a family.
    pub guest: String,
    pub keep_macs: bool,
    pub name: String,
    pub folder: String,
    pub expanded: bool,
    request: Option<(String, Map<String, Value>)>,
    can_browse: bool,
    browse: Option<Browse>,
    open: bool,
}

const GUESTS: [(&str, &str); 5] = [
    ("", "As the file says"),
    ("linux", "Linux"),
    ("windows", "Windows"),
    ("bsd", "BSD"),
    ("other", "Other"),
];

impl ImportOvf {
    pub fn new(can_browse: bool) -> Self {
        Self {
            source: String::new(),
            read: None,
            needs: Vec::new(),
            virtio: false,
            guest: String::new(),
            keep_macs: false,
            name: String::new(),
            folder: String::new(),
            expanded: false,
            request: None,
            can_browse,
            browse: None,
            open: true,
        }
    }

    pub fn reopen(&mut self) {
        self.open = true;
    }

    pub fn take_browse(&mut self) -> Option<Browse> {
        self.browse.take()
    }

    pub fn take_request(&mut self) -> Option<(String, Map<String, Value>)> {
        self.request.take()
    }

    /// The form for the VM at `source` (a `.vmx` or its folder), read at once.
    pub fn for_source(can_browse: bool, source: &str) -> Self {
        let mut form = Self::new(can_browse);
        form.source = clean_path(source);
        form.ask_read();
        form
    }

    /// Whether the file is a `.vmx` or a folder, rather than an OVA or OVF.
    fn is_vmx(&self) -> bool {
        let source = clean_path(&self.source).to_ascii_lowercase();
        !(source.ends_with(".ova") || source.ends_with(".ovf"))
    }

    pub fn picked(&mut self, purpose: PickFor, path: &str) {
        match purpose {
            PickFor::ImportOvfFolder => self.folder = clean_path(path),
            _ => {
                self.source = clean_path(path);
                self.name.clear();
                self.ask_read();
            }
        }
    }

    /// The choices that change what the file becomes, as `vm.ovf-info` and
    /// `vm.import-ovf` take them.
    fn choices(&self) -> Map<String, Value> {
        let mut arguments = Map::new();
        arguments.insert("source".into(), Value::String(clean_path(&self.source)));
        arguments.insert(
            "devices".into(),
            json!(if self.virtio { "virtio" } else { "compatible" }),
        );
        if !self.guest.is_empty() {
            arguments.insert("guest".into(), json!(self.guest));
        }
        arguments.insert("keep-macs".into(), json!(self.keep_macs));
        arguments
    }

    /// What a reading is keyed by: the file and the choices.
    fn key(&self) -> String {
        Value::Object(self.choices()).to_string()
    }

    fn ask_read(&mut self) {
        if clean_path(&self.source).is_empty() {
            return;
        }
        let id = if self.is_vmx() {
            "vm.vmx-info"
        } else {
            "vm.ovf-info"
        };
        self.request = Some((id.into(), self.choices()));
    }

    pub fn answer(&mut self, result: Result<Value, String>) {
        match &result {
            Ok(described) => {
                self.needs = compat_view::needs(described);
                if self.name.trim().is_empty() {
                    self.name = text(described, "name").unwrap_or_default();
                }
            }
            Err(_) => self.needs.clear(),
        }
        self.read = Some((self.key(), result));
    }

    fn described(&self) -> Option<&Value> {
        let source = clean_path(&self.source);
        match &self.read {
            Some((_, Ok(value))) if !source.is_empty() && self.read_source() == Some(source) => {
                Some(value)
            }
            _ => None,
        }
    }

    /// The file the last reading was of.
    fn read_source(&self) -> Option<String> {
        let (key, _) = self.read.as_ref()?;
        serde_json::from_str::<Value>(key)
            .ok()
            .and_then(|k| text(&k, "source"))
    }

    pub fn accept(&self) -> Result<Outcome, String> {
        if clean_path(&self.source).is_empty() {
            return Err("Choose the OVA, OVF or .vmx file to import.".into());
        }
        if self.described().is_none() {
            return Err(
                "Read the file first: Check File says what it holds and what it becomes here."
                    .into(),
            );
        }
        let mut arguments = self.choices();
        let name = self.name.trim();
        if !name.is_empty() {
            arguments.insert("name".into(), json!(name));
        }
        let folder = clean_path(&self.folder);
        if !folder.is_empty() {
            arguments.insert("folder".into(), json!(folder));
        }
        Ok(Outcome::Run {
            id: if self.is_vmx() {
                "vm.import-vmx"
            } else {
                "vm.import-ovf"
            }
            .into(),
            arguments,
        })
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut browse = None;
        let mut check = false;
        let can_browse = self.can_browse;
        let before = (self.virtio, self.guest.clone(), self.keep_macs);
        let described = self.described().cloned();
        let failed = match &self.read {
            Some((_, Err(why))) if self.read_source() == Some(clean_path(&self.source)) => {
                Some(why.clone())
            }
            _ => None,
        };
        let mut open = self.open;
        let shown = Dialog::new("Import a VM")
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons(ok_cancel("Import"))
            .show(ui, |ui, _| {
                Stack::new()
                    .gap(Gap::Stack)
                    .scroll(Scroll::vertical())
                    .show(ui, |ui, _| {
                        if path_field(
                            ui,
                            "File",
                            "An OVA, an OVF with its disks beside it, or a .vmx (or its folder) with its disks, as other VM software exports or keeps a VM. Shut the VM down there first.",
                            &mut self.source,
                            can_browse,
                        ) {
                            browse = Some((PickFor::ImportOvfSource, "VM to Import", OVF_PICK));
                        }
                        if craft::ui::buttons::Button::new("Check File").show(ui).clicked() {
                            check = true;
                        }
                        if let Some(why) = &failed {
                            Text::new(format!("The file can't be read: {why}"))
                                .shade(Shade::Muted)
                                .show(ui);
                        }
                        let Some(described) = &described else {
                            if failed.is_none() {
                                Text::new("Choose a file and check it: the form then says what the VM becomes here, before anything is copied.")
                                    .shade(Shade::Muted)
                                    .show(ui);
                            }
                            return;
                        };
                        ovf_details(ui, described);
                        compat_view::grouped(ui, &self.needs, &mut self.expanded, false);
                        RadioGroup::new("Devices", Bind::bound(&mut self.virtio)).show(ui, |ui, _| {
                            Radio::new(false)
                                .label("Devices the guest has drivers for")
                                .detail("The disk controller and adapters the guest's own drivers know: it starts as it did in the other program.")
                                .show(ui);
                            Radio::new(true)
                                .label("virtio devices")
                                .detail("Faster, for guests with virtio drivers: most Linux guests, and the cloud images whose kernels have no SATA driver.")
                                .show(ui);
                        });
                        let guests: Vec<Entry<String>> = GUESTS
                            .iter()
                            .map(|(value, words)| Entry::new((*value).to_owned(), (*words).to_owned()))
                            .collect();
                        Field::new("Guest OS")
                            .help(Help::Text("Change it only when the file doesn't say, or says wrongly.".into()))
                            .show(ui, |ui, _| {
                                Select::new("Guest OS", Bind::bound(&mut self.guest), &guests).show(ui)
                            });
                        Checkbox::new(Bind::bound(&mut self.keep_macs)).label("Keep the network addresses (MAC) from the file")
                            .show(ui);
                        Text::new("Off, the adapters get new ones, so the original and this copy can share a network.")
                            .shade(Shade::Muted)
                            .show(ui);
                        Field::new("Name").show(ui, |ui, _| {
                            TextField::new("Name", Bind::bound(&mut self.name)).show(ui)
                        });
                        if path_field(
                            ui,
                            "Folder",
                            "The VM's own folder is made in this one. Empty: where new VMs go.",
                            &mut self.folder,
                            can_browse,
                        ) {
                            browse = Some((PickFor::ImportOvfFolder, "Folder for the VM", Pick::Folder));
                        }
                    });
            });
        self.open = open;
        // A choice that changes what the file becomes reads it again.
        if check
            || (described.is_some() && before != (self.virtio, self.guest.clone(), self.keep_macs))
        {
            self.ask_read();
        }
        if browse.is_some() {
            self.browse = browse;
        }
        answered(shown.output.picked, shown.output.closed.is_some(), || {
            self.accept()
        })
    }
}

/// `count` of `thing`, with an s when it isn't one.
fn counted(count: u64, thing: &str) -> String {
    if count == 1 {
        format!("1 {thing}")
    } else {
        format!("{count} {thing}s")
    }
}

/// A guest family as people write it.
fn family_words(family: &str) -> String {
    GUESTS
        .iter()
        .find(|(value, _)| !value.is_empty() && value.eq_ignore_ascii_case(family))
        .map_or_else(|| family.to_owned(), |(_, words)| (*words).to_owned())
}

fn ovf_details(ui: &mut Ui, described: &Value) {
    let name = text(described, "name").unwrap_or_default();
    Text::new(name).role(TypeRole::Title).show(ui);
    let number = |key: &str| described.get(key).and_then(Value::as_u64).unwrap_or(0);
    let guest = family_words(&text(described, "guest").unwrap_or_default());
    let os = text(described, "os")
        .map(|os| format!(", {os}"))
        .unwrap_or_default();
    let lines = [
        format!("{guest}{os}"),
        format!(
            "{}, {} of memory",
            counted(number("cpus"), "processor"),
            size_text(number("memory_mib").saturating_mul(1024 * 1024))
        ),
        format!(
            "{} ({} in all), {}",
            counted(number("disks"), "disk"),
            size_text(number("disk_bytes")),
            counted(number("adapters"), "network adapter")
        ),
    ];
    for line in lines {
        Text::new(line).shade(Shade::Muted).show(ui);
    }
}

#[cfg(test)]
mod tests;
