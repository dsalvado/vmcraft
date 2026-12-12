//! VM > Removable Devices: this computer's USB devices, to connect to the VM or give
//! back, allow for VMs, and have connect automatically.
//!
//! Built from `host.usb` (the devices, which VM has each, whether each is allowed and
//! the VM rules that name it) and `vm.usb` (the VM's own rules). Each action answers
//! with one [`Outcome::Run`]; the window runs it and opens the dialog again, read
//! afresh.

use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use egui::Ui;
use serde_json::{Value, json};

use crate::dialogs::{Outcome, Target};

/// The longest text kept from a backend answer.
const MAX_TEXT: usize = 200;

/// Who has a device now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holder {
    Nobody,
    ThisVm,
    /// Another running VM, by name.
    Other(String),
}

/// One USB device of this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    pub port: String,
    pub name: String,
    pub vendor: String,
    pub product: String,
    pub serial: Option<String>,
    pub kinds: Vec<String>,
    pub speed: String,
    pub holder: Holder,
    /// An administrator allowed it for VMs; `None` when that can't be known.
    pub allowed: Option<bool>,
    /// This VM has a rule connecting it automatically.
    pub auto_connect: bool,
}

impl DeviceRow {
    /// What a VM may lose: the keyboard or mouse it is typed and pointed with.
    pub fn warning(&self) -> Option<&'static str> {
        self.kinds.iter().any(|k| k == "input").then_some(
            "An input device: while the VM has it, this computer doesn't (a keyboard or mouse stops working here).",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovableDevices {
    pub target: Target,
    pub devices: Vec<DeviceRow>,
    /// Why whether devices are allowed can't be said (no system helper).
    pub allowed_unknown: Option<String>,
    /// A backend answer that couldn't be read.
    pub error: Option<String>,
    open: bool,
}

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

fn run(id: &str, arguments: Value) -> Outcome {
    Outcome::Run {
        id: id.into(),
        arguments: arguments.as_object().cloned().unwrap_or_default(),
    }
}

impl RemovableDevices {
    /// The dialog for `target` from `host.usb`'s answer and the VM's `vm.usb`.
    pub fn new(target: Target, listed: Result<Value, String>, own: Result<Value, String>) -> Self {
        let (listed, error) = match listed {
            Ok(listed) => (listed, None),
            Err(error) => (Value::Null, Some(error)),
        };
        // The ports of the devices the VM has.
        let ours: Vec<String> = own
            .ok()
            .and_then(|own| own.get("attached").cloned())
            .and_then(|attached| attached.as_array().cloned())
            .into_iter()
            .flatten()
            .take(128)
            .map(|device| text(&device, "port"))
            .collect();
        let devices = listed
            .get("devices")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(128)
            .map(|device| {
                let port = text(device, "port");
                let holder = if ours.contains(&port) {
                    Holder::ThisVm
                } else {
                    match device.get("vm") {
                        Some(vm) if vm.is_object() => Holder::Other(text(vm, "name")),
                        _ => Holder::Nobody,
                    }
                };
                let auto_connect = device
                    .get("rules")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .any(|rule| {
                        rule.get("bundle").and_then(Value::as_str) == Some(target.bundle.as_str())
                            && rule.get("auto_connect").and_then(Value::as_bool) == Some(true)
                    });
                DeviceRow {
                    port,
                    name: text(device, "name"),
                    vendor: text(device, "vendor"),
                    product: text(device, "product"),
                    serial: Some(text(device, "serial")).filter(|s| !s.is_empty()),
                    kinds: device
                        .get("kinds")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .take(16)
                        .filter_map(Value::as_str)
                        .map(|k| k.chars().take(32).collect())
                        .collect(),
                    speed: text(device, "speed"),
                    holder,
                    allowed: device.get("allowed").and_then(Value::as_bool),
                    auto_connect,
                }
            })
            .collect();
        Self {
            devices,
            allowed_unknown: Some(text(&listed, "allowed_unknown")).filter(|t| !t.is_empty()),
            error,
            target,
            open: true,
        }
    }

    pub fn reopen(&mut self) {
        self.open = true;
    }

    /// Connects `device` to the VM.
    pub fn connect(&self, device: &DeviceRow) -> Result<Outcome, String> {
        if !self.target.running {
            return Err(
                "Start the VM first; or have the device connect automatically when it starts."
                    .into(),
            );
        }
        match &device.holder {
            Holder::ThisVm => return Err(format!("{} is connected already.", device.name)),
            Holder::Other(vm) => {
                return Err(format!(
                    "{vm} has {}: disconnect it there first.",
                    device.name
                ));
            }
            Holder::Nobody => {}
        }
        if device.allowed == Some(false) {
            return Err(format!(
                "{} isn't allowed for VMs yet: allow it first (an administrator's password, once).",
                device.name
            ));
        }
        Ok(run(
            "vm.usb-attach",
            json!({"bundle": self.target.bundle, "port": device.port}),
        ))
    }

    /// Gives `device` back to this computer.
    pub fn disconnect(&self, device: &DeviceRow) -> Result<Outcome, String> {
        if device.holder != Holder::ThisVm {
            return Err(format!("The VM doesn't have {}.", device.name));
        }
        Ok(run(
            "vm.usb-detach",
            json!({"bundle": self.target.bundle, "port": device.port}),
        ))
    }

    /// The arguments naming `device` by its ids (and serial, when it has one, so only
    /// that device).
    fn ids(device: &DeviceRow) -> Value {
        let mut ids = json!({"vendor": device.vendor, "product": device.product});
        if let (Some(serial), Some(object)) = (&device.serial, ids.as_object_mut()) {
            object.insert("serial".into(), json!(serial));
        }
        ids
    }

    /// Allows `device` for VMs: asks for an administrator's password.
    pub fn allow(&self, device: &DeviceRow) -> Outcome {
        run("host.usb-allow", Self::ids(device))
    }

    /// Has `device` connect to the VM automatically, or not.
    pub fn set_auto(&self, device: &DeviceRow, on: bool) -> Result<Outcome, String> {
        if self.target.template {
            return Err("A template's settings stay as they are.".into());
        }
        let mut arguments = Self::ids(device);
        if let Some(object) = arguments.as_object_mut() {
            object.insert("bundle".into(), json!(self.target.bundle));
            if on {
                object.insert("auto-connect".into(), json!(true));
                object.insert("label".into(), json!(device.name));
            }
        }
        Ok(run(
            if on {
                "vm.usb-rule-add"
            } else {
                "vm.usb-rule-remove"
            },
            arguments,
        ))
    }

    /// Shows the dialog: `Ok(Outcome::Run)` asks the window to run a command and open
    /// the dialog again; `Ok(Outcome::Closed)` closes it; `Err` is a message.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut answer: Option<Result<Outcome, String>> = None;
        let mut open = self.open;
        let devices = self.devices.clone();
        let shown = Dialog::new(format!("Removable Devices for {}", self.target.name))
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons([FooterButton::new("Close", DialogRole::Cancel)])
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    Text::new("USB devices of this computer")
                        .role(TypeRole::Title)
                        .show(ui);
                    if let Some(error) = &self.error {
                        Text::new(error.clone()).shade(Shade::Muted).show(ui);
                    }
                    if let Some(why) = &self.allowed_unknown {
                        Text::new(format!(
                            "Devices can't be given to VMs until vmcraft's system components run: {why}"
                        ))
                        .shade(Shade::Muted)
                        .show(ui);
                    }
                    if devices.is_empty() && self.error.is_none() {
                        Text::new("None plugged in (hubs aren't listed).")
                            .shade(Shade::Faint)
                            .show(ui);
                    }
                    for device in &devices {
                        Text::new(format!(
                            "{} ({}:{}, port {}, {} speed)",
                            device.name, device.vendor, device.product, device.port, device.speed
                        ))
                        .role(TypeRole::Label)
                        .show(ui);
                        let state = match (&device.holder, device.allowed) {
                            (Holder::ThisVm, _) => "Connected to this VM.".to_owned(),
                            (Holder::Other(vm), _) => format!("Connected to {vm}."),
                            (Holder::Nobody, Some(false)) => {
                                "Not allowed for VMs yet.".to_owned()
                            }
                            (Holder::Nobody, _) => "Used by this computer.".to_owned(),
                        };
                        Text::new(state).shade(Shade::Faint).show(ui);
                        if let Some(warning) = device.warning() {
                            Text::new(warning).shade(Shade::Muted).show(ui);
                        }
                        Row::new().wrap(true).show(ui, |ui, _| {
                            if device.holder == Holder::ThisVm {
                                if Button::new(format!("Disconnect {}", device.port))
                                    .show(ui)
                                    .clicked()
                                {
                                    answer = Some(self.disconnect(device));
                                }
                            } else if device.allowed == Some(false) {
                                if Button::new(format!("Allow {}", device.port))
                                    .show(ui)
                                    .clicked()
                                {
                                    answer = Some(Ok(self.allow(device)));
                                }
                            } else if Button::new(format!("Connect {}", device.port))
                                .enabled(
                                    self.target.running && device.holder == Holder::Nobody,
                                )
                                .show(ui)
                                .clicked()
                            {
                                answer = Some(self.connect(device));
                            }
                            let mut auto = device.auto_connect;
                            craft::ui::choice::Checkbox::new(Bind::bound(&mut auto))
                                .label(format!("Connect {} automatically", device.port))
                                .enabled(!self.target.template)
                                .show(ui);
                            if auto != device.auto_connect {
                                answer = Some(self.set_auto(device, auto));
                            }
                        });
                    }
                    Text::new("A connected device is the VM's alone until it is disconnected, unplugged, or the VM stops. An administrator allows each device once; after that, connecting it asks nothing.")
                        .shade(Shade::Faint)
                        .show(ui);
                });
            });
        self.open = open;
        if answer.is_some() {
            return answer;
        }
        shown.output.closed.map(|_| Ok(Outcome::Closed))
    }
}

/// The status bar's line for a VM: its USB devices and shared folders, from `vm.usb`
/// and `vm.shares`; `None` when it has neither.
pub fn status_line(usb: Option<&Value>, shares: Option<&Value>) -> Option<String> {
    let names = |value: Option<&Value>, list: &str, key: &str| -> Vec<String> {
        value
            .and_then(|v| v.get(list))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(16)
            .map(|item| text(item, key))
            .filter(|name| !name.is_empty())
            .collect()
    };
    let usb = names(usb, "attached", "name");
    let shares = names(shares, "folders", "name");
    let mut parts = Vec::new();
    if !usb.is_empty() {
        parts.push(format!("USB: {}", usb.join(", ")));
    }
    if !shares.is_empty() {
        parts.push(format!("Shared: {}", shares.join(", ")));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

    use super::*;

    fn target(running: bool) -> Target {
        Target {
            bundle: "/vms/Desk.vmcraft".into(),
            name: "Desk".into(),
            running,
            template: false,
        }
    }

    fn listed() -> Value {
        json!({"devices": [
            {"port": "2-1", "name": "Ultra Fit", "vendor": "0781", "product": "5583",
             "serial": "4C53", "kinds": ["storage"], "speed": "super", "allowed": true,
             "vm": null, "rules": [{"bundle": "/vms/Desk.vmcraft", "auto_connect": true}]},
            {"port": "1-4", "name": "Keyboard\u{1b}[31m", "vendor": "046d", "product": "c31c",
             "kinds": ["input"], "speed": "low", "allowed": false, "vm": null, "rules": []},
            {"port": "3-2", "name": "Headset", "vendor": "1395", "product": "0025",
             "kinds": ["audio", "input"], "speed": "full", "allowed": true,
             "vm": {"id": "x", "name": "Lab"}, "rules": []},
        ], "allowed": []})
    }

    #[test]
    fn devices_are_read_with_who_has_them() {
        let own = json!({"attached": [{"port": "2-1", "name": "Ultra Fit"}]});
        let dialog = RemovableDevices::new(target(true), Ok(listed()), Ok(own));
        let d = &dialog.devices;
        assert_eq!(d.len(), 3);
        assert_eq!(d[0].holder, Holder::ThisVm);
        assert!(d[0].auto_connect);
        assert_eq!(d[0].serial.as_deref(), Some("4C53"));
        assert_eq!(d[1].name, "Keyboard[31m", "control characters dropped");
        assert_eq!(d[1].allowed, Some(false));
        assert!(d[1].warning().is_some(), "an input device warns");
        assert_eq!(d[2].holder, Holder::Other("Lab".into()));
        assert!(dialog.allowed_unknown.is_none());
    }

    #[test]
    fn each_action_names_the_right_command_or_says_why_not() {
        let dialog = RemovableDevices::new(target(true), Ok(listed()), Ok(json!({"attached": []})));
        let [stick, keyboard, headset] =
            [&dialog.devices[0], &dialog.devices[1], &dialog.devices[2]];
        let Ok(Outcome::Run { id, arguments }) = dialog.connect(stick) else {
            panic!("connects");
        };
        assert_eq!(
            (id.as_str(), &arguments["port"]),
            ("vm.usb-attach", &json!("2-1"))
        );
        assert!(
            dialog
                .connect(keyboard)
                .unwrap_err()
                .contains("allow it first")
        );
        assert!(dialog.connect(headset).unwrap_err().contains("Lab has"));
        assert!(dialog.disconnect(stick).is_err(), "not this VM's");
        let Outcome::Run { id, arguments } = dialog.allow(keyboard) else {
            panic!("allows");
        };
        assert_eq!(id, "host.usb-allow");
        assert_eq!(
            arguments.get("serial"),
            None,
            "no serial: every such device"
        );
        let Ok(Outcome::Run { id, arguments }) = dialog.set_auto(stick, true) else {
            panic!("rule");
        };
        assert_eq!(id, "vm.usb-rule-add");
        assert_eq!(arguments["serial"], "4C53", "that one device");
        assert_eq!(arguments["label"], "Ultra Fit");
        let Ok(Outcome::Run { id, .. }) = dialog.set_auto(stick, false) else {
            panic!("rule");
        };
        assert_eq!(id, "vm.usb-rule-remove");

        let stopped = RemovableDevices::new(target(false), Ok(listed()), Ok(json!({})));
        assert!(
            stopped
                .connect(&stopped.devices[0])
                .unwrap_err()
                .contains("Start the VM")
        );
        let broken = RemovableDevices::new(target(true), Err("no backend".into()), Err("x".into()));
        assert!(broken.devices.is_empty());
        assert_eq!(broken.error.as_deref(), Some("no backend"));
    }

    #[test]
    fn the_status_line_names_devices_and_folders() {
        assert_eq!(status_line(None, None), None);
        assert_eq!(
            status_line(
                Some(&json!({"attached": []})),
                Some(&json!({"folders": []}))
            ),
            None
        );
        assert_eq!(
            status_line(
                Some(&json!({"attached": [{"name": "Ultra Fit"}, {"name": "Webcam"}]})),
                Some(&json!({"folders": [{"name": "docs"}]}))
            )
            .as_deref(),
            Some("USB: Ultra Fit, Webcam · Shared: docs")
        );
    }
}
