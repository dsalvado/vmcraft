//! File > Configure Auto Start VMs: which VMs start with this computer, in what order,
//! with each one's delay and whether the next waits for its guest agent (M9.8).
//!
//! Built from `host.autostart` (the VMs that start, in order, and those that can't,
//! with why) and `library.list` (the VMs that could be added). OK answers with
//! [`Outcome::ApplyAll`]: one `vm.autostart` for each VM whose place, delay or wait
//! changed, and one turning it off for each VM taken out. Each VM's own Settings ›
//! Options › Start with This Computer edits the same fields.

use craft::ui::buttons::Button;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Entry, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::pickers::Select;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Map, Value, json};

use crate::dialogs::{Outcome, ok_cancel};

/// The longest text kept from a backend answer.
const MAX_TEXT: usize = 300;
/// The most VMs read from an answer.
const MAX_VMS: usize = 512;
/// The highest start order and delay `vm.autostart` takes.
const MAX_ORDER: u32 = 999;
const MAX_DELAY: u32 = 3600;
/// The step between VMs' orders, so one can be put between two later (as the engine
/// does), made smaller when the list is too long for it.
const ORDER_STEP: u32 = 10;

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect()
}

/// A VM that starts with this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRow {
    pub bundle: String,
    pub name: String,
    /// Its order as read, `None` for one added here.
    pub order: Option<u32>,
    pub delay: u32,
    pub delay_text: String,
    pub wait_for_agent: bool,
}

/// A VM that could be added, or one that starts with this computer but can't.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherVm {
    pub bundle: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct StartOrder {
    /// The VMs that start, in the order they start.
    pub rows: Vec<StartRow>,
    /// As read, to see what changed.
    read: Vec<StartRow>,
    /// Library VMs that could be added (present, not templates, not starting).
    pub addable: Vec<OtherVm>,
    /// The one Add adds.
    pub to_add: String,
    /// VMs set to start that can't, with why.
    pub skipped: Vec<(String, String)>,
    pub error: Option<String>,
    open: bool,
}

impl StartOrder {
    /// The dialog from `host.autostart` and `library.list`.
    pub fn new(plan: Result<Value, String>, library: Result<Value, String>) -> Self {
        let mut errors = Vec::new();
        let plan = plan.unwrap_or_else(|error| {
            errors.push(error);
            Value::Null
        });
        let library = library.unwrap_or_else(|error| {
            errors.push(error);
            Value::Null
        });
        let list = |value: &Value, key: &str| -> Vec<Value> {
            value
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(MAX_VMS)
                .cloned()
                .collect()
        };
        let rows: Vec<StartRow> = list(&plan, "vms")
            .iter()
            .map(|vm| {
                let delay = vm
                    .get("delay_secs")
                    .and_then(Value::as_u64)
                    .and_then(|d| u32::try_from(d).ok())
                    .unwrap_or(0)
                    .min(MAX_DELAY);
                StartRow {
                    bundle: text(vm, "bundle"),
                    name: text(vm, "name"),
                    order: vm
                        .get("order")
                        .and_then(Value::as_u64)
                        .and_then(|o| u32::try_from(o).ok()),
                    delay,
                    delay_text: delay.to_string(),
                    wait_for_agent: vm.get("wait_for_agent").and_then(Value::as_bool) == Some(true),
                }
            })
            .filter(|row| !row.bundle.is_empty())
            .collect();
        let skipped: Vec<(String, String)> = list(&plan, "skipped")
            .iter()
            .map(|vm| (text(vm, "name"), text(vm, "why")))
            .collect();
        let skipped_bundles: Vec<String> = list(&plan, "skipped")
            .iter()
            .map(|vm| text(vm, "bundle"))
            .collect();
        let addable: Vec<OtherVm> = list(&library, "vms")
            .iter()
            .filter(|vm| {
                vm.get("present").and_then(Value::as_bool) == Some(true)
                    && vm.get("template").and_then(Value::as_bool) != Some(true)
            })
            .map(|vm| OtherVm {
                bundle: text(vm, "bundle"),
                name: text(vm, "name"),
            })
            .filter(|vm| {
                !vm.bundle.is_empty()
                    && !rows.iter().any(|row| row.bundle == vm.bundle)
                    && !skipped_bundles.contains(&vm.bundle)
            })
            .collect();
        Self {
            read: rows.clone(),
            rows,
            to_add: addable
                .first()
                .map(|vm| vm.bundle.clone())
                .unwrap_or_default(),
            addable,
            skipped,
            error: (!errors.is_empty())
                .then(|| errors.join(" ").chars().take(MAX_TEXT).collect::<String>()),
            open: true,
        }
    }

    pub fn reopen(&mut self) {
        self.open = true;
    }

    /// Adds the VM chosen in the Add list at the end of the order.
    pub fn add(&mut self) -> Result<(), String> {
        let at = self
            .addable
            .iter()
            .position(|vm| vm.bundle == self.to_add)
            .ok_or("Choose a VM to add first.")?;
        let vm = self.addable.remove(at);
        self.rows.push(StartRow {
            bundle: vm.bundle,
            name: vm.name,
            order: None,
            delay: 0,
            delay_text: "0".into(),
            wait_for_agent: false,
        });
        self.to_add = self
            .addable
            .first()
            .map(|vm| vm.bundle.clone())
            .unwrap_or_default();
        Ok(())
    }

    /// Takes the VM at `at` out: it no longer starts with this computer.
    pub fn remove(&mut self, at: usize) {
        if at < self.rows.len() {
            let row = self.rows.remove(at);
            self.addable.push(OtherVm {
                bundle: row.bundle,
                name: row.name,
            });
            if self.to_add.is_empty() {
                self.to_add = self
                    .addable
                    .first()
                    .map(|vm| vm.bundle.clone())
                    .unwrap_or_default();
            }
        }
    }

    /// Moves the VM at `at` one place earlier (`up`) or later.
    pub fn shift(&mut self, at: usize, up: bool) {
        let other = if up {
            at.checked_sub(1)
        } else {
            at.checked_add(1)
        };
        if let Some(other) = other.filter(|other| *other < self.rows.len())
            && at < self.rows.len()
        {
            self.rows.swap(at, other);
        }
    }

    /// The orders the rows get: their own while they still rise down the list, else
    /// new ones a step apart.
    fn orders(&self) -> Vec<u32> {
        let mut kept = Vec::with_capacity(self.rows.len());
        let mut last: Option<u32> = None;
        for row in &self.rows {
            match row.order {
                Some(order) if last.is_none_or(|last| order > last) => {
                    kept.push(order);
                    last = Some(order);
                }
                _ => break,
            }
        }
        if kept.len() == self.rows.len() {
            return kept;
        }
        let count = u32::try_from(self.rows.len()).unwrap_or(u32::MAX).max(1);
        let step = ORDER_STEP.min(MAX_ORDER / count).max(1);
        (1..=count)
            .map(|n| n.saturating_mul(step).min(MAX_ORDER))
            .collect()
    }

    /// What OK runs: a `vm.autostart` for each change.
    pub fn accept(&self) -> Result<Outcome, String> {
        let mut delays = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            let delay = row
                .delay_text
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|delay| *delay <= MAX_DELAY)
                .ok_or_else(|| {
                    format!(
                        "{}'s delay: give the seconds, a whole number from 0 to {MAX_DELAY}.",
                        row.name
                    )
                })?;
            delays.push(delay);
        }
        let mut commands = Vec::new();
        for old in &self.read {
            if !self.rows.iter().any(|row| row.bundle == old.bundle) {
                commands.push(autostart(json!({"bundle": old.bundle, "on": false})));
            }
        }
        for ((row, order), delay) in self.rows.iter().zip(self.orders()).zip(delays) {
            let unchanged = self.read.iter().any(|old| {
                old.bundle == row.bundle
                    && old.order == Some(order)
                    && old.delay == delay
                    && old.wait_for_agent == row.wait_for_agent
            });
            if !unchanged {
                commands.push(autostart(json!({
                    "bundle": row.bundle, "on": true, "order": order, "delay": delay,
                    "wait-for-agent": row.wait_for_agent,
                })));
            }
        }
        if commands.is_empty() {
            return Ok(Outcome::Closed);
        }
        Ok(Outcome::ApplyAll { commands })
    }

    /// Shows the dialog: `Ok(Outcome::ApplyAll)` asks the window to run the changes;
    /// `Ok(Outcome::Closed)` closes it; `Err` is a message.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut open = self.open;
        let mut act: Option<Act> = None;
        let shown = Dialog::new("Configure Auto Start VMs")
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons(ok_cancel("OK"))
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    Text::new("VMs that start with this computer")
                        .role(TypeRole::Title)
                        .show(ui);
                    Text::new("They start in this order when the host agent starts, each after its delay. When this computer shuts down, they are shut down cleanly, and powered off only if they don't stop in time.")
                        .shade(Shade::Faint)
                        .show(ui);
                    if let Some(error) = &self.error {
                        Text::new(error.clone()).shade(Shade::Muted).show(ui);
                    }
                    if self.rows.is_empty() {
                        Text::new("None yet: add one below.").shade(Shade::Faint).show(ui);
                    }
                    let count = self.rows.len();
                    for (at, row) in self.rows.iter_mut().enumerate() {
                        Text::new(format!("{}. {}", at.saturating_add(1), row.name))
                            .role(TypeRole::Label)
                            .show(ui);
                        Row::new().wrap(true).show(ui, |ui, _| {
                            TextField::new(
                                format!("{}'s delay (seconds)", row.name),
                                Bind::bound(&mut row.delay_text),
                            )
                            .show(ui);
                            Checkbox::new(Bind::bound(&mut row.wait_for_agent))
                                .label(format!("Next VM waits for {}'s guest agent", row.name))
                                .show(ui);
                            if Button::new(format!("Move {} Up", row.name))
                                .enabled(at > 0)
                                .show(ui)
                                .clicked()
                            {
                                act = Some(Act::Shift(at, true));
                            }
                            if Button::new(format!("Move {} Down", row.name))
                                .enabled(at.saturating_add(1) < count)
                                .show(ui)
                                .clicked()
                            {
                                act = Some(Act::Shift(at, false));
                            }
                            if Button::new(format!("Don't Start {}", row.name))
                                .show(ui)
                                .clicked()
                            {
                                act = Some(Act::Remove(at));
                            }
                        });
                    }
                    if !self.addable.is_empty() {
                        let entries: Vec<Entry<String>> = self
                            .addable
                            .iter()
                            .map(|vm| Entry::new(vm.bundle.clone(), vm.name.clone()))
                            .collect();
                        Row::new().wrap(true).show(ui, |ui, _| {
                            Select::new("VM to add", Bind::bound(&mut self.to_add), &entries)
                                .show(ui);
                            if Button::new("Add").show(ui).clicked() {
                                act = Some(Act::Add);
                            }
                        });
                    }
                    for (name, why) in &self.skipped {
                        Text::new(format!("{name} is set to start, but can't: {why}"))
                            .shade(Shade::Muted)
                            .show(ui);
                    }
                });
            });
        self.open = open;
        match act {
            Some(Act::Add) => {
                if let Err(why) = self.add() {
                    return Some(Err(why));
                }
            }
            Some(Act::Remove(at)) => self.remove(at),
            Some(Act::Shift(at, up)) => self.shift(at, up),
            None => {}
        }
        match (shown.output.picked, shown.output.closed.is_some()) {
            (Some(0), _) => Some(self.accept()),
            (_, true) => Some(Ok(Outcome::Closed)),
            _ => None,
        }
    }
}

/// A change made in the dialog, applied after it is drawn.
enum Act {
    Add,
    Remove(usize),
    Shift(usize, bool),
}

fn autostart(arguments: Value) -> (String, Map<String, Value>) {
    (
        "vm.autostart".into(),
        arguments.as_object().cloned().unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

    use super::*;

    fn plan() -> Value {
        json!({"vms": [
            {"bundle": "/vms/Db.vmcraft", "name": "Db", "order": 10, "delay_secs": 0, "wait_for_agent": true},
            {"bundle": "/vms/Web.vmcraft", "name": "Web\u{1b}[2J", "order": 20, "delay_secs": 30, "wait_for_agent": false},
        ], "skipped": [{"bundle": "/vms/Old.vmcraft", "name": "Old", "why": "It was moved away."}]})
    }

    fn library() -> Value {
        json!({"vms": [
            {"bundle": "/vms/Db.vmcraft", "name": "Db", "present": true, "template": false},
            {"bundle": "/vms/Web.vmcraft", "name": "Web", "present": true, "template": false},
            {"bundle": "/vms/Old.vmcraft", "name": "Old", "present": true, "template": false},
            {"bundle": "/vms/Base.vmcraft", "name": "Base", "present": true, "template": true},
            {"bundle": "/vms/Gone.vmcraft", "name": "Gone", "present": false, "template": false},
            {"bundle": "/vms/Mail.vmcraft", "name": "Mail", "present": true, "template": false},
        ]})
    }

    fn dialog() -> StartOrder {
        StartOrder::new(Ok(plan()), Ok(library()))
    }

    fn commands(outcome: Result<Outcome, String>) -> Vec<(String, Value)> {
        match outcome.unwrap() {
            Outcome::ApplyAll { commands } => commands
                .into_iter()
                .map(|(id, arguments)| (id, Value::Object(arguments)))
                .collect(),
            Outcome::Closed => Vec::new(),
            _ => panic!("expected the changes"),
        }
    }

    #[test]
    fn the_order_and_what_can_be_added_are_read() {
        let d = dialog();
        let names: Vec<&str> = d.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Db", "Web[2J"]);
        assert_eq!(d.rows[1].delay_text, "30");
        // Not templates, missing bundles, VMs already starting or set to and skipped.
        assert_eq!(
            d.addable,
            vec![OtherVm {
                bundle: "/vms/Mail.vmcraft".into(),
                name: "Mail".into()
            }]
        );
        assert_eq!(d.to_add, "/vms/Mail.vmcraft");
        assert_eq!(d.skipped, vec![("Old".into(), "It was moved away.".into())]);
    }

    #[test]
    fn nothing_changed_runs_nothing() {
        assert!(commands(dialog().accept()).is_empty());
    }

    #[test]
    fn changes_become_one_command_each() {
        let mut d = dialog();
        d.add().unwrap();
        assert!(d.addable.is_empty());
        d.rows[0].delay_text = "5".into();
        let ran = commands(d.accept());
        assert_eq!(
            ran,
            vec![
                (
                    "vm.autostart".into(),
                    json!({"bundle": "/vms/Db.vmcraft", "on": true, "order": 10, "delay": 5, "wait-for-agent": true})
                ),
                (
                    "vm.autostart".into(),
                    json!({"bundle": "/vms/Mail.vmcraft", "on": true, "order": 30, "delay": 0, "wait-for-agent": false})
                ),
            ]
        );
    }

    #[test]
    fn moving_and_taking_out_renumber_the_order() {
        let mut d = dialog();
        d.add().unwrap();
        d.shift(2, true);
        d.shift(0, true);
        d.shift(9, false);
        d.remove(0);
        d.remove(7);
        let names: Vec<&str> = d.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Mail", "Web[2J"]);
        assert_eq!(d.addable.len(), 1);
        let ran = commands(d.accept());
        assert_eq!(ran[0].1, json!({"bundle": "/vms/Db.vmcraft", "on": false}));
        assert_eq!(ran[1].1["bundle"], "/vms/Mail.vmcraft");
        assert_eq!(ran[1].1["order"], 10);
        // Web keeps 20, its delay and its wait: nothing to change.
        assert_eq!(ran.len(), 2);
    }

    #[test]
    fn a_long_list_still_fits_the_orders() {
        let vms: Vec<Value> = (0..200)
            .map(|n| json!({"bundle": format!("/vms/{n}.vmcraft"), "name": format!("VM {n}")}))
            .collect();
        let d = StartOrder::new(Ok(json!({"vms": vms})), Ok(json!({"vms": []})));
        let orders = d.orders();
        assert_eq!(orders.len(), 200);
        assert!(orders.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(orders.iter().all(|order| *order <= MAX_ORDER));
    }

    #[test]
    fn a_bad_delay_is_said_and_a_failed_answer_shown() {
        let mut d = dialog();
        d.rows[1].delay_text = "soon".into();
        assert!(d.accept().unwrap_err().contains("whole number"));
        d.rows[1].delay_text = "3601".into();
        assert!(d.accept().is_err());
        let failed = StartOrder::new(Err("no agent".into()), Ok(library()));
        assert_eq!(failed.error.as_deref(), Some("no agent"));
        assert!(failed.rows.is_empty());
        assert_eq!(failed.addable.len(), 4);
        let mut empty = StartOrder::new(Ok(json!({})), Ok(json!({})));
        assert!(empty.add().is_err());
    }
}
