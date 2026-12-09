//! The Virtual Network Editor: this computer's named networks, to add, change and
//! delete.
//!
//! Built from `network.list`, `host.adapters` (for bridged networks) and
//! `host.setup-status` ([`NetworkEditor::new`]). Save and Install System Components
//! each answer with one [`Outcome::Run`]; Delete answers [`Outcome::DeleteNetwork`] and
//! the window asks first. After each, the window opens the editor again, read afresh, on
//! the same network.

use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Map, Value, json};

use crate::dialogs::Outcome;
use crate::settings::mode_words;

/// The longest text kept from a backend answer.
const MAX_TEXT: usize = 300;
/// The kinds of network, as `network.create` takes them.
pub const MODES: [&str; 4] = ["nat", "host-only", "private", "bridged"];
/// The adapter choice meaning "the one with the default route".
pub const AUTO: &str = "auto";

/// One network on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkRow {
    pub name: String,
    pub mode: String,
    pub subnet: Option<String>,
    pub dhcp: bool,
    pub host_adapter: Option<String>,
    /// The VMs using it, by name.
    pub used_by: Vec<String>,
}

/// One of this computer's physical adapters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAdapter {
    pub name: String,
    pub problem: Option<String>,
    pub default_route: bool,
}

/// The Virtual Network Editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkEditor {
    pub networks: Vec<NetworkRow>,
    /// The network shown, by index; `networks.len()` is a new one.
    pub selected: usize,
    pub adapters: Vec<HostAdapter>,
    /// Why host-only, NAT and bridged networks can't be used yet, if so.
    pub helper_problem: Option<String>,
    pub offer_setup: bool,
    pub error: Option<String>,
    /// The form: the network shown, or a new one.
    pub name: String,
    pub mode: String,
    pub subnet: String,
    pub dhcp: bool,
    pub adapter: String,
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

fn optional(value: &Value, key: &str) -> Option<String> {
    Some(text(value, key)).filter(|t| !t.is_empty())
}

fn rows(listed: &Value) -> Vec<NetworkRow> {
    listed
        .get("networks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(256)
        .map(|n| NetworkRow {
            name: text(n, "name"),
            mode: text(n, "mode"),
            subnet: optional(n, "subnet"),
            dhcp: n.get("dhcp").and_then(Value::as_bool) == Some(true),
            host_adapter: optional(n, "host_adapter"),
            used_by: n
                .get("used_by")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(64)
                .map(|u| text(u, "name"))
                .collect(),
        })
        .collect()
}

fn host_adapters(listed: &Value) -> Vec<HostAdapter> {
    listed
        .get("adapters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(64)
        .map(|a| HostAdapter {
            name: text(a, "name"),
            problem: optional(a, "problem"),
            default_route: a.get("default_route").and_then(Value::as_bool) == Some(true),
        })
        .collect()
}

/// The network in words, for the list: "lab: Host-only network, 10.43.0.0/24, DHCP".
pub fn summary(row: &NetworkRow) -> String {
    let (kind, _) = mode_words(&row.mode);
    let mut parts = vec![kind.to_owned()];
    if let Some(subnet) = &row.subnet {
        parts.push(subnet.clone());
        if row.dhcp {
            parts.push("DHCP".into());
        }
    }
    if row.mode == "bridged" {
        parts.push(match &row.host_adapter {
            Some(adapter) => format!("on {adapter}"),
            None => "on the default route's adapter".into(),
        });
    }
    format!("{}: {}", row.name, parts.join(", "))
}

impl NetworkEditor {
    /// The editor from the backend's answers, showing network `select` (by name) when
    /// there is one.
    pub fn new(
        networks: Result<Value, String>,
        adapters: Result<Value, String>,
        setup: Result<Value, String>,
        select: Option<&str>,
    ) -> Self {
        let mut error = None;
        let networks = networks.unwrap_or_else(|e| {
            error = Some(e);
            Value::Null
        });
        let adapters = adapters.unwrap_or(Value::Null);
        let setup = setup.unwrap_or(Value::Null);
        let helper_problem = match setup
            .pointer("/network_helper/running")
            .and_then(Value::as_bool)
        {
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
        let networks = rows(&networks);
        let selected = select
            .and_then(|name| networks.iter().position(|n| n.name == name))
            .unwrap_or(0);
        let mut editor = Self {
            offer_setup: helper_problem.is_some()
                && setup.get("can_set_up").and_then(Value::as_bool) == Some(true),
            helper_problem,
            adapters: host_adapters(&adapters),
            networks,
            selected,
            error,
            name: String::new(),
            mode: "nat".into(),
            subnet: String::new(),
            dhcp: true,
            adapter: AUTO.into(),
            open: true,
        };
        editor.load();
        editor
    }

    /// The network shown, unless it is a new one.
    pub fn current(&self) -> Option<&NetworkRow> {
        self.networks.get(self.selected)
    }

    /// Fills the form from the network shown, or empties it for a new one.
    pub fn load(&mut self) {
        match self.current().cloned() {
            Some(row) => {
                self.name = row.name;
                self.mode = row.mode;
                self.subnet = row.subnet.unwrap_or_default();
                self.dhcp = row.dhcp;
                self.adapter = row.host_adapter.unwrap_or_else(|| AUTO.into());
            }
            None => {
                self.name.clear();
                self.mode = "nat".into();
                self.subnet.clear();
                self.dhcp = true;
                self.adapter = AUTO.into();
            }
        }
    }

    /// Starts a new network.
    pub fn new_network(&mut self) {
        self.selected = self.networks.len();
        self.load();
    }

    /// Creates the new network, or saves the one shown.
    pub fn save(&self) -> Result<Outcome, String> {
        let name = self.name.trim();
        let subnet = self.subnet.trim();
        let bridged = self.mode == "bridged";
        let mut arguments = Map::new();
        arguments.insert("name".into(), json!(name));
        let id = match self.current() {
            None => {
                if name.is_empty() {
                    return Err("Give the network a name.".into());
                }
                if !MODES.contains(&self.mode.as_str()) {
                    return Err("Pick what kind of network it is.".into());
                }
                arguments.insert("mode".into(), json!(self.mode));
                if !subnet.is_empty() {
                    arguments.insert("subnet".into(), json!(subnet));
                }
                "network.create"
            }
            Some(row) => {
                match (subnet.is_empty(), row.mode.as_str()) {
                    (false, _) => {
                        arguments.insert("subnet".into(), json!(subnet));
                    }
                    (true, "private") if row.subnet.is_some() => {
                        arguments.insert("subnet".into(), json!("none"));
                    }
                    (true, _) => {}
                }
                "network.edit"
            }
        };
        if bridged {
            arguments.insert("adapter".into(), json!(self.adapter));
        } else if !subnet.is_empty() || self.mode != "private" {
            arguments.insert("dhcp".into(), json!(self.dhcp));
        }
        Ok(Outcome::Run {
            id: id.into(),
            arguments,
        })
    }

    /// Deletes the network shown, after the window asks; refused while VMs use it.
    pub fn delete(&self) -> Result<Outcome, String> {
        let row = self.current().ok_or("Pick a network first.")?;
        if !row.used_by.is_empty() {
            return Err(format!(
                "{} uses it: connect their adapters elsewhere in their Settings first.",
                row.used_by.join(", ")
            ));
        }
        Ok(Outcome::DeleteNetwork {
            name: row.name.clone(),
        })
    }

    /// Shows the editor again, as it was: its command failed.
    pub fn reopen(&mut self) {
        self.open = true;
    }

    /// The name the editor should show when it opens again after `outcome`.
    pub fn reselect(&self) -> Option<String> {
        Some(self.name.trim().to_owned()).filter(|n| !n.is_empty())
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut answer: Option<Result<Outcome, String>> = None;
        let before = self.selected;
        let mut open = self.open;
        let new = self.current().is_none();
        let shown = Dialog::new("Virtual Network Editor")
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons([FooterButton::new("Close", DialogRole::Cancel)])
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    if let Some(error) = &self.error {
                        Text::new(error.clone()).shade(Shade::Muted).show(ui);
                    }
                    if let Some(problem) = &self.helper_problem {
                        Text::new(format!(
                            "NAT, host-only and bridged networks need vmcraft's system components (the network helper): {problem}"
                        ))
                        .shade(Shade::Muted)
                        .show(ui);
                        if self.offer_setup
                            && Button::new("Install System Components").show(ui).clicked()
                        {
                            answer = Some(Ok(Outcome::Run {
                                id: "host.setup".into(),
                                arguments: Map::new(),
                            }));
                        }
                    }
                    Text::new("Networks").role(TypeRole::Title).show(ui);
                    if self.networks.is_empty() {
                        Text::new("No networks yet: VMs use their own NAT.")
                            .shade(Shade::Faint)
                            .show(ui);
                    }
                    let count = self.networks.len();
                    RadioGroup::new("Networks", Bind::bound(&mut self.selected)).show(
                        ui,
                        |ui, _| {
                            for (at, row) in self.networks.iter().enumerate() {
                                let used = if row.used_by.is_empty() {
                                    "Not used by any VM.".to_owned()
                                } else {
                                    format!("Used by {}.", row.used_by.join(", "))
                                };
                                Radio::new(at).label(summary(row)).detail(used).show(ui);
                            }
                            Radio::new(count).label("New network").show(ui);
                        },
                    );
                    Text::new(if new { "New network" } else { "Network" })
                        .role(TypeRole::Label)
                        .show(ui);
                    if new {
                        TextField::new("Name", Bind::bound(&mut self.name))
                            .placeholder("lab, office-lan and so on")
                            .show(ui);
                        RadioGroup::new("Kind", Bind::bound(&mut self.mode)).show(ui, |ui, _| {
                            for mode in MODES {
                                let (kind, detail) = mode_words(mode);
                                Radio::new(mode.to_owned()).label(kind).detail(detail).show(ui);
                            }
                        });
                    } else {
                        let (kind, detail) = mode_words(&self.mode);
                        Text::new(format!("{}: {kind}", self.name)).show(ui);
                        Text::new(detail).shade(Shade::Faint).show(ui);
                    }
                    if self.mode == "bridged" {
                        RadioGroup::new("Host adapter", Bind::bound(&mut self.adapter)).show(
                            ui,
                            |ui, _| {
                                Radio::new(AUTO.to_owned())
                                    .label("Automatic")
                                    .detail("The adapter with the default route, when the VM starts.")
                                    .show(ui);
                                for adapter in &self.adapters {
                                    let detail = match (&adapter.problem, adapter.default_route) {
                                        (Some(problem), _) => format!("{problem}."),
                                        (None, true) => "Has the default route.".into(),
                                        (None, false) => String::new(),
                                    };
                                    Radio::new(adapter.name.clone())
                                        .label(adapter.name.clone())
                                        .detail(detail)
                                        .enabled(adapter.problem.is_none())
                                        .show(ui);
                                }
                            },
                        );
                        Text::new("The first VM to use a host adapter asks for an administrator's password, once.")
                            .shade(Shade::Faint)
                            .show(ui);
                    } else {
                        TextField::new("Subnet", Bind::bound(&mut self.subnet))
                            .placeholder(if self.mode == "private" {
                                "None: VMs set their own addresses"
                            } else {
                                "Automatic: a free 10.x.y.0/24"
                            })
                            .show(ui);
                        Checkbox::new(Bind::bound(&mut self.dhcp))
                            .label("Hand out addresses (DHCP)")
                            .show(ui);
                    }
                    Row::new().wrap(true).show(ui, |ui, _| {
                        if Button::new(if new { "Create" } else { "Save" })
                            .show(ui)
                            .clicked()
                        {
                            answer = Some(self.save());
                        }
                        if !new && Button::new("Delete").show(ui).clicked() {
                            answer = Some(self.delete());
                        }
                    });
                });
            });
        self.open = open;
        if self.selected != before {
            self.load();
        }
        if answer.is_some() {
            return answer;
        }
        shown.output.closed.map(|_| Ok(Outcome::Closed))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    fn listed() -> Value {
        json!({"networks": [
            {"name": "lab", "mode": "host-only", "subnet": "10.43.0.0/24", "dhcp": true,
             "host_adapter": null, "used_by": [{"name": "Web", "bundle": "/x", "adapter": "net1"}]},
            {"name": "office", "mode": "bridged", "subnet": null, "dhcp": false,
             "host_adapter": "enp3s0", "used_by": []},
            {"name": "quiet", "mode": "private", "subnet": "10.50.0.0/24", "dhcp": false,
             "host_adapter": null, "used_by": []},
        ]})
    }

    fn adapters() -> Value {
        json!({"adapters": [
            {"name": "enp3s0", "usable": true, "problem": null, "default_route": true},
            {"name": "wlp2s0", "usable": false, "problem": "wlp2s0 is a Wi-Fi adapter", "default_route": false},
        ]})
    }

    fn helper(running: bool) -> Value {
        json!({"network_helper": {"running": running, "problem": "no socket"}, "can_set_up": true})
    }

    fn run(outcome: Result<Outcome, String>) -> (String, Map<String, Value>) {
        match outcome {
            Ok(Outcome::Run { id, arguments }) => (id, arguments),
            other => panic!("a command, not {other:?}"),
        }
    }

    #[test]
    fn networks_read_in_words() {
        let editor = NetworkEditor::new(
            Ok(listed()),
            Ok(adapters()),
            Ok(helper(false)),
            Some("office"),
        );
        assert_eq!(
            summary(&editor.networks[0]),
            "lab: Host-only network, 10.43.0.0/24, DHCP"
        );
        assert_eq!(
            summary(&editor.networks[1]),
            "office: Bridged network, on enp3s0"
        );
        assert_eq!((editor.selected, editor.adapter.as_str()), (1, "enp3s0"));
        assert!(editor.offer_setup);
        assert_eq!(
            editor.adapters[1].problem.as_deref(),
            Some("wlp2s0 is a Wi-Fi adapter")
        );
    }

    #[test]
    fn new_networks_are_created_with_what_was_filled_in() {
        let mut editor = NetworkEditor::new(Ok(listed()), Ok(adapters()), Ok(helper(true)), None);
        editor.new_network();
        assert!(editor.save().unwrap_err().contains("name"));
        editor.name = " dev ".into();
        let (id, arguments) = run(editor.save());
        assert_eq!(id, "network.create");
        assert_eq!(
            arguments,
            *json!({"name": "dev", "mode": "nat", "dhcp": true})
                .as_object()
                .unwrap()
        );
        editor.mode = "bridged".into();
        editor.adapter = "enp3s0".into();
        let (_, arguments) = run(editor.save());
        assert_eq!(
            arguments,
            *json!({"name": "dev", "mode": "bridged", "adapter": "enp3s0"})
                .as_object()
                .unwrap()
        );
        assert_eq!(editor.reselect().as_deref(), Some("dev"));
    }

    #[test]
    fn edits_and_deletes_say_what_changes() {
        let mut editor = NetworkEditor::new(
            Ok(listed()),
            Ok(adapters()),
            Ok(helper(true)),
            Some("quiet"),
        );
        editor.subnet.clear();
        let (id, arguments) = run(editor.save());
        assert_eq!(id, "network.edit");
        assert_eq!(
            arguments["subnet"], "none",
            "a private network's subnet is removed"
        );
        assert_eq!(
            editor.delete(),
            Ok(Outcome::DeleteNetwork {
                name: "quiet".into()
            })
        );
        editor.selected = 0;
        editor.load();
        assert!(editor.delete().unwrap_err().starts_with("Web uses it"));
        editor.subnet = "192.168.7.0/24".into();
        let (_, arguments) = run(editor.save());
        assert_eq!(
            arguments,
            *json!({"name": "lab", "subnet": "192.168.7.0/24", "dhcp": true})
                .as_object()
                .unwrap()
        );
    }
}
