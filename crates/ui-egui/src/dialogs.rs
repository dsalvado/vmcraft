//! The dialogs that collect arguments for snapshot, clone and template commands.
//!
//! Each dialog only gathers what the user chose and says what to run
//! ([`Outcome`]); the window ([`crate::Vmcraft`]) runs it through the backend, as it
//! runs every other command. One dialog is open at a time: opening one from the
//! Snapshot Manager closes the manager, and the manager comes back when it finishes.

use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::Stack;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Map, Value, json};

/// The VM a dialog is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub bundle: String,
    pub name: String,
    pub running: bool,
    pub template: bool,
}

/// What a dialog asks the window to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Run backend command `id` with `arguments`.
    Run {
        id: String,
        arguments: Map<String, Value>,
    },
    /// From the manager: open another dialog over the VM, then come back.
    Take,
    Revert {
        id: String,
        name: String,
    },
    Delete {
        id: String,
        name: String,
    },
    Clone {
        id: String,
        name: String,
    },
    /// From the Virtual Network Editor: delete network `name`, once the user agrees.
    DeleteNetwork {
        name: String,
    },
    /// From Scan for Virtual Machines: add these bundles to the library.
    AddToLibrary {
        bundles: Vec<String>,
    },
    /// From Settings, closed with changes not applied yet: run each of these in order
    /// (the command and its arguments), then close.
    ApplyAll {
        commands: Vec<(String, Map<String, Value>)>,
    },
    /// From the question before the window closes: what happens to the running VMs.
    CloseWindow(crate::closing::CloseHow),
    /// From Set Up This Computer: what to do next.
    FirstRun(crate::first_run::Next),
    Problem(crate::problem::Next),
    /// Closed without doing anything.
    Closed,
}

pub(crate) fn run(id: &str, arguments: Value) -> Outcome {
    Outcome::Run {
        id: id.into(),
        arguments: arguments.as_object().cloned().unwrap_or_default(),
    }
}

/// The OK and Cancel pair, OK labelled `accept`.
pub(crate) fn ok_cancel(accept: &str) -> [FooterButton; 2] {
    [
        FooterButton::new(accept.to_owned(), DialogRole::Accept),
        FooterButton::new("Cancel", DialogRole::Cancel),
    ]
}

/// Take Snapshot: a name, a description, and the memory of a running VM.
#[derive(Debug, Clone)]
pub struct TakeSnapshot {
    pub target: Target,
    pub name: String,
    pub description: String,
    /// Save the running VM's memory too.
    pub memory: bool,
    open: bool,
}

impl TakeSnapshot {
    pub fn new(target: Target) -> Self {
        Self {
            memory: target.running,
            target,
            name: String::new(),
            description: String::new(),
            open: true,
        }
    }

    /// What OK runs.
    pub fn accept(&self) -> Outcome {
        let mut arguments = json!({
            "bundle": self.target.bundle,
            "description": self.description.trim(),
        });
        if let Some(object) = arguments.as_object_mut() {
            let name = self.name.trim();
            if !name.is_empty() {
                object.insert("name".into(), json!(name));
            }
            if self.target.running {
                object.insert("memory".into(), json!(self.memory));
            }
        }
        run("vm.snapshot", arguments)
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Outcome> {
        let Self {
            target,
            name,
            description,
            memory,
            open,
        } = self;
        let shown = Dialog::new(format!("Take Snapshot of {}", target.name))
            .opened(Bind::bound(open))
            .close_on_enter(true)
            .buttons(ok_cancel("Take Snapshot"))
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    TextField::new("Name", Bind::bound(name))
                        .placeholder("Snapshot 1, Snapshot 2 and so on")
                        .show(ui);
                    TextField::new("Description", Bind::bound(description))
                        .lines(3)
                        .show(ui);
                    if target.running {
                        Checkbox::new(Bind::bound(memory))
                            .label("Include the VM's memory, so reverting resumes it where it was")
                            .show(ui);
                    } else {
                        Text::new("The VM is shut down, so its disks are saved.")
                            .shade(Shade::Muted)
                            .show(ui);
                    }
                });
            });
        match (shown.output.picked, shown.output.closed) {
            (Some(0), _) => Some(self.accept()),
            (_, Some(_)) => Some(Outcome::Closed),
            _ => None,
        }
    }
}

/// One line of the Snapshot Manager's tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    /// `None` for the "You are here" line.
    pub id: Option<String>,
    pub name: String,
    pub detail: String,
    pub depth: usize,
}

/// The Snapshot Manager: the VM's snapshots as a tree, and what can be done with one.
#[derive(Debug, Clone)]
pub struct Manager {
    pub target: Target,
    pub rows: Vec<SnapshotRow>,
    /// The row picked, by index.
    pub selected: usize,
    /// Why the snapshots couldn't be listed, if they couldn't.
    pub error: Option<String>,
    open: bool,
}

impl Manager {
    /// The manager over `listed`, the result of `snapshot.list` (or why it failed).
    pub fn new(target: Target, listed: Result<Value, String>) -> Self {
        let (rows, error) = match listed {
            Ok(listed) => (tree_rows(&listed), None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let selected = rows.iter().position(|r| r.id.is_none()).unwrap_or(0);
        Self {
            target,
            rows,
            selected,
            error,
            open: true,
        }
    }

    /// The snapshot picked, as `(id, name)`; `None` on "You are here".
    pub fn picked(&self) -> Option<(String, String)> {
        let row = self.rows.get(self.selected)?;
        Some((row.id.clone()?, row.name.clone()))
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Outcome> {
        let picked = self.picked();
        let template = self.target.template;
        let Self {
            target,
            rows,
            selected,
            error,
            open,
        } = self;
        let mut outcome = None;
        let shown = Dialog::new(format!("Snapshots of {}", target.name))
            .opened(Bind::bound(open))
            .resizable(true)
            .buttons([FooterButton::new("Close", DialogRole::Cancel)])
            .show(ui, |ui, _| {
                let why = if template {
                    Some("A template's snapshots stay as they are.")
                } else {
                    None
                };
                let picked_row = rows.get(*selected).cloned();
                // The snapshots in a white box, what is selected and its buttons beside
                // it, as the mockup has them.
                ui.horizontal_top(|ui| {
                    egui::Frame::new()
                        .fill(egui::Color32::WHITE)
                        .stroke(egui::Stroke::new(
                            1.0,
                            egui::Color32::from_rgb(0xc8, 0xc8, 0xc8),
                        ))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_min_size(egui::vec2(SNAPSHOT_BOX.0, SNAPSHOT_BOX.1));
                            Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                                if let Some(error) = error {
                                    Text::new(error.clone()).shade(Shade::Muted).show(ui);
                                } else if rows.iter().all(|r| r.id.is_none()) {
                                    Text::new("No snapshots yet.").shade(Shade::Muted).show(ui);
                                }
                                RadioGroup::new("Snapshots", Bind::bound(selected)).show(
                                    ui,
                                    |ui, _| {
                                        for (at, row) in rows.iter().enumerate() {
                                            ui.horizontal(|ui| {
                                                ui.add_space(row.depth as f32 * 20.0);
                                                Radio::new(at)
                                                    .label(row.name.clone())
                                                    .detail(row.detail.clone())
                                                    .show(ui);
                                            });
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.set_width(SNAPSHOT_SIDE);
                        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                            crate::look::section(ui, "Selected");
                            if let Some(row) = &picked_row {
                                Text::new(row.name.clone())
                                    .role(TypeRole::BodyStrong)
                                    .show(ui);
                                Text::new(row.detail.clone()).shade(Shade::Muted).show(ui);
                            }
                            if Button::new("Take Snapshot...")
                                .enabled(why.is_none())
                                .show(ui)
                                .clicked()
                            {
                                outcome = Some(Outcome::Take);
                            }
                            let on = picked.is_some();
                            let (id, name) = picked.clone().unwrap_or_default();
                            if Button::new("Revert to Snapshot")
                                .enabled(on && why.is_none())
                                .show(ui)
                                .clicked()
                            {
                                outcome = Some(Outcome::Revert {
                                    id: id.clone(),
                                    name: name.clone(),
                                });
                            }
                            if Button::new("Clone...").enabled(on).show(ui).clicked() {
                                outcome = Some(Outcome::Clone {
                                    id: id.clone(),
                                    name: name.clone(),
                                });
                            }
                            if Button::new("Delete")
                                .enabled(on && why.is_none())
                                .show(ui)
                                .clicked()
                            {
                                outcome = Some(Outcome::Delete { id, name });
                            }
                            if let Some(why) = why {
                                Text::new(why).shade(Shade::Faint).show(ui);
                            }
                        });
                    });
                });
            });
        if outcome.is_some() {
            return outcome;
        }
        shown.output.closed.map(|_| Outcome::Closed)
    }
}

/// The snapshot manager's box of snapshots, at its least (width, height), and the width
/// of the column beside it.
const SNAPSHOT_BOX: (f32, f32) = (380.0, 260.0);
const SNAPSHOT_SIDE: f32 = 190.0;

/// The rows of `listed` (a `snapshot.list` result): each snapshot under its parent,
/// in the order they were taken, with "You are here" under the current one.
pub fn tree_rows(listed: &Value) -> Vec<SnapshotRow> {
    let snapshots: Vec<&Value> = listed
        .get("snapshots")
        .and_then(Value::as_array)
        .map(|list| list.iter().collect())
        .unwrap_or_default();
    let text = |s: &Value, key: &str| s.get(key).and_then(Value::as_str).map(str::to_owned);
    let current = listed.get("current").and_then(Value::as_str);
    let mut rows = Vec::new();
    // Depth-first from the roots, without recursion; a parent never seen makes a root.
    let known: Vec<String> = snapshots.iter().filter_map(|s| text(s, "id")).collect();
    let mut stack: Vec<(Option<String>, usize)> = Vec::new();
    let roots: Vec<&Value> = snapshots
        .iter()
        .copied()
        .filter(|s| text(s, "parent").is_none_or(|p| !known.contains(&p)))
        .collect();
    for root in roots.iter().rev() {
        stack.push((text(root, "id"), 0));
    }
    let mut seen = Vec::new();
    while let Some((id, depth)) = stack.pop() {
        let Some(id) = id else { continue };
        if seen.contains(&id) || rows.len() > 4096 {
            continue;
        }
        seen.push(id.clone());
        let Some(snapshot) = snapshots
            .iter()
            .find(|s| text(s, "id").as_deref() == Some(&id))
        else {
            continue;
        };
        let mut detail = created_text(snapshot.get("created").and_then(Value::as_u64));
        if snapshot.get("memory").and_then(Value::as_bool) == Some(true) {
            detail.push_str(", with memory");
        }
        if let Some(description) = text(snapshot, "description").filter(|d| !d.is_empty()) {
            detail = format!("{detail}. {description}");
        }
        rows.push(SnapshotRow {
            id: Some(id.clone()),
            name: text(snapshot, "name").unwrap_or_default(),
            detail,
            depth,
        });
        if current == Some(id.as_str()) {
            rows.push(you_are_here(depth + 1));
        }
        let children: Vec<&Value> = snapshots
            .iter()
            .copied()
            .filter(|s| text(s, "parent").as_deref() == Some(&id))
            .collect();
        for child in children.iter().rev() {
            stack.push((text(child, "id"), depth + 1));
        }
    }
    if current.is_none() {
        rows.insert(0, you_are_here(0));
    }
    rows
}

fn you_are_here(depth: usize) -> SnapshotRow {
    SnapshotRow {
        id: None,
        name: "You are here".into(),
        detail: "The VM's current state".into(),
        depth,
    }
}

/// `seconds` since 1970 as a UTC date and time, `2026-12-08 14:20 UTC`.
pub fn created_text(seconds: Option<u64>) -> String {
    let Some(seconds) = seconds else {
        return "Date unknown".into();
    };
    let days = i64::try_from(seconds / 86_400).unwrap_or(0);
    let minutes = (seconds % 86_400) / 60;
    // Howard Hinnant's days-to-civil algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        minutes / 60,
        minutes % 60
    )
}

/// Clone: full or linked, a name and a folder, from the current state or a snapshot.
#[derive(Debug, Clone)]
pub struct CloneForm {
    pub target: Target,
    /// Cloning a snapshot, as `(id, name)`, instead of the current state.
    pub snapshot: Option<(String, String)>,
    pub name: String,
    pub folder: String,
    pub linked: bool,
    open: bool,
}

impl CloneForm {
    pub fn new(target: Target, snapshot: Option<(String, String)>) -> Self {
        let folder = std::path::Path::new(&target.bundle)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            name: format!("Clone of {}", target.name)
                .chars()
                .take(100)
                .collect::<String>()
                .trim_end()
                .to_owned(),
            linked: target.template && snapshot.is_none(),
            target,
            snapshot,
            folder,
            open: true,
        }
    }

    /// Shows the form again, as it was: OK found something to fix.
    pub fn reopen(&mut self) {
        self.open = true;
    }

    /// Why linked clones can't be made here, if they can't.
    pub fn linked_blocker(&self) -> Option<&'static str> {
        if !self.target.template {
            Some("Linked clones are made from templates.")
        } else if self.snapshot.is_some() {
            Some("Linked clones are made from a template's current state.")
        } else {
            None
        }
    }

    /// What OK runs, or why it can't run yet.
    pub fn accept(&self) -> Result<Outcome, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Give the clone a name.".into());
        }
        if self.folder.trim().is_empty() {
            return Err("Choose the folder to put the clone in.".into());
        }
        if self.snapshot.is_none() && self.target.running {
            return Err(
                "Shut the VM down to clone its current state, or clone one of its snapshots."
                    .into(),
            );
        }
        let mut arguments = json!({
            "bundle": self.target.bundle,
            "name": name,
            "folder": self.folder.trim(),
            "linked": self.linked && self.linked_blocker().is_none(),
        });
        if let (Some((id, _)), Some(object)) = (&self.snapshot, arguments.as_object_mut()) {
            object.insert("snapshot".into(), json!(id));
        }
        Ok(run("vm.clone", arguments))
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let blocker = self.linked_blocker();
        let from = match &self.snapshot {
            Some((_, name)) => format!("From the snapshot {name}"),
            None => "From the VM's current state".into(),
        };
        let Self {
            target,
            name,
            folder,
            linked,
            open,
            ..
        } = self;
        let shown = Dialog::new(format!("Clone {}", target.name))
            .opened(Bind::bound(open))
            .close_on_enter(true)
            .buttons(ok_cancel("Clone"))
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    Text::new(from.clone()).role(TypeRole::Title).show(ui);
                    RadioGroup::new("Kind of clone", Bind::bound(linked)).show(ui, |ui, _| {
                        Radio::new(false)
                            .label("Full clone")
                            .detail("A copy of every disk: it runs on its own, and takes the space of the original.")
                            .show(ui);
                        Radio::new(true)
                            .label("Linked clone")
                            .detail(blocker.unwrap_or(
                                "Built on the template's disks: made at once and small, but it needs the template.",
                            ))
                            .enabled(blocker.is_none())
                            .show(ui);
                    });
                    TextField::new("Name", Bind::bound(name)).show(ui);
                    TextField::new("Folder", Bind::bound(folder)).show(ui);
                });
            });
        match (shown.output.picked, shown.output.closed) {
            (Some(0), _) => Some(self.accept()),
            (_, Some(_)) => Some(Ok(Outcome::Closed)),
            _ => None,
        }
    }
}

/// Make Template, with the choice to flatten the disks.
#[derive(Debug, Clone)]
pub struct MakeTemplate {
    pub target: Target,
    pub flatten: bool,
    open: bool,
}

impl MakeTemplate {
    pub fn new(target: Target) -> Self {
        Self {
            target,
            flatten: false,
            open: true,
        }
    }

    pub fn accept(&self) -> Outcome {
        run(
            "vm.make-template",
            json!({"bundle": self.target.bundle, "flatten": self.flatten}),
        )
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Outcome> {
        let Self {
            target,
            flatten,
            open,
        } = self;
        let shown = Dialog::new(format!("Make {} a Template", target.name))
            .opened(Bind::bound(open))
            .close_on_enter(true)
            .buttons(ok_cancel("Make Template"))
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    Text::new(
                        "A template is never started or changed: it is the master copy you clone VMs from. Convert to VM turns it back while no linked clone is built on it.",
                    )
                    .show(ui);
                    Checkbox::new(Bind::bound(flatten))
                        .label("Flatten the disks: copy each into one image and delete the snapshots")
                        .show(ui);
                });
            });
        match (shown.output.picked, shown.output.closed) {
            (Some(0), _) => Some(self.accept()),
            (_, Some(_)) => Some(Outcome::Closed),
            _ => None,
        }
    }
}

/// Rename: the VM's new name, for the library and its tab. Its folder keeps its name.
#[derive(Debug, Clone)]
pub struct Rename {
    pub target: Target,
    pub name: String,
    open: bool,
}

impl Rename {
    pub fn new(target: Target) -> Self {
        Self {
            name: target.name.clone(),
            target,
            open: true,
        }
    }

    pub fn accept(&self) -> Outcome {
        run(
            "vm.rename",
            json!({"bundle": self.target.bundle, "name": self.name.trim()}),
        )
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Outcome> {
        let Self { target, name, open } = self;
        let shown = Dialog::new(format!("Rename {}", target.name))
            .opened(Bind::bound(open))
            .close_on_enter(true)
            .buttons(ok_cancel("Rename"))
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    TextField::new("New name", Bind::bound(name)).show(ui);
                    Text::new("The VM's folder on the disk keeps its name.")
                        .shade(Shade::Muted)
                        .show(ui);
                });
            });
        match (shown.output.picked, shown.output.closed) {
            (Some(0), _) => Some(self.accept()),
            (_, Some(_)) => Some(Outcome::Closed),
            _ => None,
        }
    }
}

/// A question with several answers, each running its own outcome (UI.8's "Ask me"
/// at power off); closing the dialog runs nothing.
#[derive(Debug, Clone)]
pub struct Choose {
    pub title: String,
    pub message: String,
    /// Each answer's button, and what it runs.
    pub answers: Vec<(String, Outcome)>,
    open: bool,
}

impl Choose {
    pub fn new(title: String, message: String, answers: Vec<(String, Outcome)>) -> Self {
        Self {
            title,
            message,
            answers,
            open: true,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Outcome> {
        let buttons: Vec<FooterButton> = self
            .answers
            .iter()
            .enumerate()
            .map(|(at, (label, _))| {
                let role = if at == 0 {
                    DialogRole::Accept
                } else {
                    DialogRole::Other
                };
                FooterButton::new(label.clone(), role)
            })
            .collect();
        let message = self.message.clone();
        let shown = Dialog::prompt(self.title.clone())
            .opened(Bind::bound(&mut self.open))
            .buttons(buttons)
            .show(ui, |ui, _| {
                Text::new(message.clone()).show(ui);
            });
        match (shown.output.picked, shown.output.closed) {
            (Some(at), _) => Some(
                self.answers
                    .get(at)
                    .map_or(Outcome::Closed, |(_, outcome)| outcome.clone()),
            ),
            (_, Some(_)) => Some(Outcome::Closed),
            _ => None,
        }
    }
}

/// A question before reverting or deleting.
#[derive(Debug, Clone)]
pub struct Confirm {
    pub title: String,
    pub message: String,
    pub accept: String,
    /// What OK runs.
    pub outcome: Outcome,
    open: bool,
}

impl Confirm {
    pub fn new(title: String, message: String, accept: &str, outcome: Outcome) -> Self {
        Self {
            title,
            message,
            accept: accept.into(),
            outcome,
            open: true,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Outcome> {
        let Self {
            title,
            message,
            accept,
            open,
            ..
        } = self;
        let shown = Dialog::prompt(title.clone())
            .opened(Bind::bound(open))
            .buttons([
                FooterButton::new(accept.clone(), DialogRole::Destructive),
                FooterButton::new("Cancel", DialogRole::Cancel),
            ])
            .show(ui, |ui, _| {
                Text::new(message.clone()).show(ui);
            });
        match (shown.output.picked, shown.output.closed) {
            (Some(0), _) => Some(self.outcome.clone()),
            (_, Some(_)) => Some(Outcome::Closed),
            _ => None,
        }
    }
}

/// A VM Scan for Virtual Machines found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub bundle: String,
    pub name: String,
    pub in_library: bool,
    /// Chosen to be added.
    pub chosen: bool,
}

/// Scan for Virtual Machines' answer: the VMs found under a folder, those not in the
/// library yet ticked, to add with one button.
#[derive(Debug, Clone)]
pub struct ScanResults {
    pub folder: String,
    pub found: Vec<Found>,
    /// The scan stopped before the end (too many folders or VMs).
    pub cut_short: bool,
    open: bool,
}

/// The longest name or path shown from a scan.
const MAX_SHOWN: usize = 300;

impl ScanResults {
    /// Reads a `vm.scan` reply.
    pub fn read(scanned: &Value) -> Self {
        let text = |vm: &Value, key: &str| -> String {
            vm.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .chars()
                .take(MAX_SHOWN)
                .collect()
        };
        let found = scanned
            .get("vms")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|vm| {
                let in_library = vm.get("in_library").and_then(Value::as_bool) == Some(true);
                Found {
                    bundle: text(vm, "bundle"),
                    name: text(vm, "name"),
                    in_library,
                    chosen: !in_library,
                }
            })
            .filter(|vm| !vm.bundle.is_empty())
            .collect();
        Self {
            folder: text(scanned, "folder"),
            found,
            cut_short: scanned.get("complete").and_then(Value::as_bool) == Some(false),
            open: true,
        }
    }

    pub fn accept(&self) -> Outcome {
        Outcome::AddToLibrary {
            bundles: self
                .found
                .iter()
                .filter(|vm| vm.chosen && !vm.in_library)
                .map(|vm| vm.bundle.clone())
                .collect(),
        }
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Outcome> {
        let new = self.found.iter().filter(|vm| !vm.in_library).count();
        let buttons = if new == 0 {
            vec![FooterButton::new("Close", DialogRole::Cancel)]
        } else {
            ok_cancel("Add to Library").to_vec()
        };
        let Self {
            folder,
            found,
            cut_short,
            open,
        } = self;
        let shown = Dialog::new("Scan for Virtual Machines")
            .opened(Bind::bound(open))
            .buttons(buttons)
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    let said = match (found.len(), new) {
                        (0, _) => format!("No VMs in {folder}."),
                        (n, 0) => format!("{n} VMs in {folder}, all in the library already."),
                        (n, new) => format!("{n} VMs in {folder}; {new} not in the library yet."),
                    };
                    Text::new(said).show(ui);
                    if *cut_short {
                        Text::new("The scan stopped early: choose a smaller folder to see everything in it.")
                            .shade(Shade::Muted)
                            .show(ui);
                    }
                    for vm in found.iter_mut() {
                        let label = format!("{} ({})", vm.name, vm.bundle);
                        if vm.in_library {
                            Text::new(format!("{label}: in the library"))
                                .shade(Shade::Muted)
                                .show(ui);
                        } else {
                            Checkbox::new(Bind::bound(&mut vm.chosen))
                                .label(label)
                                .show(ui);
                        }
                    }
                });
            });
        match (shown.output.picked, shown.output.closed) {
            (Some(0), _) if new > 0 => Some(self.accept()),
            (Some(_), _) | (_, Some(_)) => Some(Outcome::Closed),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_puts_children_under_parents_and_marks_the_current_state() {
        let listed = json!({
            "current": "b",
            "snapshots": [
                {"id": "a", "parent": null, "name": "Installed", "description": "", "created": 0, "memory": false},
                {"id": "b", "parent": "a", "name": "Updated", "description": "Before 24.10", "created": 86_400, "memory": true},
                {"id": "c", "parent": "a", "name": "Other", "description": "", "created": 1_765_203_649, "memory": false},
                {"id": "d", "parent": "gone", "name": "Orphan", "description": "", "created": 0, "memory": false},
            ]
        });
        let rows = tree_rows(&listed);
        let shape: Vec<(&str, usize)> = rows.iter().map(|r| (r.name.as_str(), r.depth)).collect();
        assert_eq!(
            shape,
            [
                ("Installed", 0),
                ("Updated", 1),
                ("You are here", 2),
                ("Other", 1),
                ("Orphan", 0)
            ]
        );
        assert_eq!(
            rows[1].detail,
            "1970-01-02 00:00 UTC, with memory. Before 24.10"
        );
        assert_eq!(rows[3].detail, "2025-12-08 14:20 UTC");
    }

    #[test]
    fn without_snapshots_the_tree_is_the_current_state() {
        let rows = tree_rows(&json!({"current": null, "snapshots": []}));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, None);
        // A loop or junk is shown, never followed for ever.
        let looped = json!({"current": null, "snapshots": [
            {"id": "a", "parent": "b", "name": "A"}, {"id": "b", "parent": "a", "name": "B"}, 7
        ]});
        assert!(tree_rows(&looped).len() <= 3);
    }

    fn target(running: bool, template: bool) -> Target {
        Target {
            bundle: "/vms/Gold.vmcraft".into(),
            name: "Gold".into(),
            running,
            template,
        }
    }

    #[test]
    fn a_clone_form_says_what_it_can_make() {
        let form = CloneForm::new(target(false, true), None);
        assert!(
            form.linked,
            "a template's clone is linked unless the user says"
        );
        assert_eq!(form.folder, "/vms");
        assert_eq!(form.name, "Clone of Gold");
        let Ok(Outcome::Run { id, arguments }) = form.accept() else {
            panic!("runs");
        };
        assert_eq!(id, "vm.clone");
        assert_eq!(arguments["linked"], true);

        let mut form = CloneForm::new(target(true, false), None);
        assert!(!form.linked && form.linked_blocker().is_some());
        assert!(
            form.accept().is_err(),
            "a running VM's current state isn't cloned"
        );
        form.snapshot = Some(("s1".into(), "Installed".into()));
        form.linked = true;
        let Ok(Outcome::Run { arguments, .. }) = form.accept() else {
            panic!("runs");
        };
        assert_eq!(arguments["snapshot"], "s1");
        assert_eq!(arguments["linked"], false, "never linked unless allowed");
        form.name = "  ".into();
        assert!(form.accept().is_err());
    }

    #[test]
    fn take_snapshot_sends_memory_only_for_a_running_vm() {
        let mut take = TakeSnapshot::new(target(true, false));
        assert!(take.memory);
        take.name = " Before update ".into();
        let Outcome::Run { arguments, .. } = take.accept() else {
            panic!("runs");
        };
        assert_eq!(arguments["name"], "Before update");
        assert_eq!(arguments["memory"], true);
        let Outcome::Run { arguments, .. } = TakeSnapshot::new(target(false, false)).accept()
        else {
            panic!("runs");
        };
        assert!(arguments.get("memory").is_none() && arguments.get("name").is_none());
    }
}
