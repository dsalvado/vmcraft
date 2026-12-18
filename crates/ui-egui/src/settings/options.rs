//! Settings › Options (UI.8): General (the guest OS), Power, Snapshots (when powering
//! off, automatic snapshots), Guest isolation (drag and drop), Guest tools (the
//! guest's clock), and Advanced (the firmware, where the VM's files are).

use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, Help};
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Value, json};

use super::{NetworkSettings, run, text};
use crate::dialogs::Outcome;
use crate::look;

/// The guest OS families, with how the pane names them.
const FAMILIES: &[(&str, &str)] = &[
    ("linux", "Linux"),
    ("windows", "Windows"),
    ("bsd", "BSD"),
    ("other", "Other"),
];

/// The firmware choices.
const FIRMWARE: &[(&str, &str)] = &[
    ("uefi", "UEFI"),
    ("uefi-secure-boot", "UEFI with Secure Boot"),
    ("bios", "BIOS"),
];

/// What happens at power off.
const POWER_OFF: &[(&str, &str)] = &[
    ("power-off", "Just power off"),
    ("revert", "Revert to the current snapshot"),
    ("snapshot", "Take a new snapshot"),
    ("ask", "Ask me"),
];

/// The options as the VM has them, and as the panes' fields say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptionsForm {
    pub family: String,
    pub variant: String,
    pub firmware: String,
    pub full_screen: bool,
    pub close_tab: bool,
    pub on_power_off: String,
    pub auto_on: bool,
    pub auto_hours: String,
    pub auto_keep: String,
    pub drag_and_drop: bool,
    pub time_sync: bool,
    /// The Windows account logged on automatically; empty when off.
    pub autologin: String,
    /// The password typed for it (never read back: it is only in the keyring).
    pub password: String,
    /// Some of the VM's disks are encrypted.
    pub encrypted: bool,
}

impl OptionsForm {
    /// Reads the options from a `vm.info` spec.
    pub fn read(spec: &Value) -> Self {
        let options = spec.get("options").cloned().unwrap_or(Value::Null);
        let flag = |key: &str| options.get(key).and_then(Value::as_bool) == Some(true);
        let guest = spec.get("guest").cloned().unwrap_or(Value::Null);
        let firmware = match spec.pointer("/firmware/type").and_then(Value::as_str) {
            Some("bios") => "bios",
            _ if spec
                .pointer("/firmware/secure_boot")
                .and_then(Value::as_bool)
                == Some(true) =>
            {
                "uefi-secure-boot"
            }
            _ => "uefi",
        };
        let auto = options.get("auto_snapshots");
        let number = |key: &str, default: u64| {
            auto.and_then(|a| a.get(key))
                .and_then(Value::as_u64)
                .unwrap_or(default)
                .to_string()
        };
        let on_power_off = options
            .get("on_power_off")
            .and_then(Value::as_str)
            .filter(|action| POWER_OFF.iter().any(|(value, _)| value == action))
            .unwrap_or("power-off");
        Self {
            family: match text(&guest, "family").as_str() {
                family @ ("windows" | "bsd" | "other") => family.to_owned(),
                _ => "linux".to_owned(),
            },
            variant: text(&guest, "variant"),
            firmware: firmware.to_owned(),
            full_screen: flag("full_screen_on_power_on"),
            close_tab: flag("close_on_power_off"),
            on_power_off: on_power_off.to_owned(),
            auto_on: auto.is_some(),
            auto_hours: number("every_hours", 24),
            auto_keep: number("keep", 3),
            drag_and_drop: !flag("no_drag_and_drop"),
            time_sync: flag("time_sync"),
            autologin: options
                .get("autologin")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .chars()
                .take(spec_max_account())
                .collect(),
            password: String::new(),
            encrypted: spec
                .get("disks")
                .and_then(Value::as_array)
                .is_some_and(|disks| {
                    disks
                        .iter()
                        .any(|disk| disk.get("encrypted").and_then(Value::as_bool) == Some(true))
                }),
        }
    }
}

/// The longest account name the backend takes.
const fn spec_max_account() -> usize {
    20
}

/// A whole number from `min` to `max` typed in `field`.
fn number(field: &str, what: &str, min: u32, max: u32) -> Result<u32, String> {
    field
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| format!("The {what} must be a whole number from {min} to {max}."))
}

impl NetworkSettings {
    /// The General pane: the VM's name (renamed from the VM menu) and its guest OS.
    pub(super) fn general_section(
        &mut self,
        ui: &mut Ui,
        changeable: bool,
    ) -> Option<Result<Outcome, String>> {
        look::section(ui, "General");
        Field::new("Name").show(ui, |ui, _| Text::new(self.target.name.clone()).show(ui));
        Text::new("Rename the VM from the VM menu or the library.")
            .shade(Shade::Faint)
            .show(ui);
        let form = &mut self.options_wanted;
        RadioGroup::new("Guest OS", Bind::bound(&mut form.family)).show(ui, |ui, _| {
            for (value, words) in FAMILIES {
                Radio::new((*value).to_owned())
                    .label(*words)
                    .enabled(changeable)
                    .show(ui);
            }
        });
        Field::new("Version")
            .help(Help::Text(
                "Which OS, as the catalog names it (such as ubuntu-24.04 or windows-11); empty when none fits."
                    .into(),
            ))
            .show(ui, |ui, _| {
                TextField::new("Version", Bind::bound(&mut form.variant))
                    .enabled(changeable)
                    .show(ui)
            });
        let changed =
            form.family != self.options.family || form.variant.trim() != self.options.variant;
        let apply = Button::new("Apply")
            .enabled(changeable && changed)
            .show(ui)
            .clicked();
        Text::new("The guest OS decides the devices and tuning the VM starts with. It changes while the VM is shut down.")
            .shade(Shade::Faint)
            .show(ui);
        apply.then(|| self.set_guest_os())
    }

    /// What the General pane's Apply runs.
    pub fn set_guest_os(&self) -> Result<Outcome, String> {
        let form = &self.options_wanted;
        let mut arguments = json!({"bundle": self.target.bundle, "family": form.family});
        let variant = form.variant.trim();
        if !variant.is_empty()
            && let Some(object) = arguments.as_object_mut()
        {
            object.insert("variant".into(), json!(variant));
        }
        Ok(run("vm.set-guest-os", arguments))
    }

    /// The Power pane.
    pub(super) fn power_section(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let changeable = self.options_locked().is_ok();
        look::section(ui, "Power");
        let form = &mut self.options_wanted;
        Checkbox::new(Bind::bound(&mut form.full_screen))
            .label("Enter full screen after powering on")
            .enabled(changeable)
            .show(ui);
        Checkbox::new(Bind::bound(&mut form.close_tab))
            .label("Close the VM's tab after powering off or suspending")
            .enabled(changeable)
            .show(ui);
        let changed = form.full_screen != self.options.full_screen
            || form.close_tab != self.options.close_tab;
        let apply = Button::new("Apply")
            .enabled(changeable && changed)
            .show(ui)
            .clicked();
        apply.then(|| self.set_power())
    }

    /// What the Power pane's Apply runs.
    pub fn set_power(&self) -> Result<Outcome, String> {
        let form = &self.options_wanted;
        Ok(run(
            "vm.power-options",
            json!({"bundle": self.target.bundle, "full-screen": form.full_screen,
                   "close-tab": form.close_tab}),
        ))
    }

    /// The Snapshots pane: when powering off, and automatic snapshots.
    pub(super) fn snapshots_section(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let changeable = self.options_locked().is_ok();
        let mut answer = None;
        look::section(ui, "When powering off");
        let form = &mut self.options_wanted;
        RadioGroup::new("When powering off", Bind::bound(&mut form.on_power_off)).show(
            ui,
            |ui, _| {
                for (value, words) in POWER_OFF {
                    Radio::new((*value).to_owned())
                        .label(*words)
                        .enabled(changeable)
                        .show(ui);
                }
            },
        );
        if Button::new("Apply")
            .enabled(changeable && form.on_power_off != self.options.on_power_off)
            .show(ui)
            .clicked()
        {
            answer = Some(self.set_on_power_off());
        }
        look::section(ui, "Automatic snapshots");
        let form = &mut self.options_wanted;
        Checkbox::new(Bind::bound(&mut form.auto_on))
            .label("Take snapshots on a schedule while the VM runs")
            .enabled(changeable)
            .show(ui);
        if form.auto_on {
            Field::new("Every (hours)").show(ui, |ui, _| {
                TextField::new("Every (hours)", Bind::bound(&mut form.auto_hours))
                    .placeholder("24")
                    .enabled(changeable)
                    .show(ui)
            });
            Field::new("Keep the newest")
                .help(Help::Text(
                    "Older automatic snapshots are deleted; others are never touched.".into(),
                ))
                .show(ui, |ui, _| {
                    TextField::new("Keep the newest", Bind::bound(&mut form.auto_keep))
                        .placeholder("3")
                        .enabled(changeable)
                        .show(ui)
                });
        }
        let saved = &self.options;
        let changed = form.auto_on != saved.auto_on
            || (form.auto_on
                && (form.auto_hours.trim() != saved.auto_hours
                    || form.auto_keep.trim() != saved.auto_keep));
        if Button::new("Apply schedule")
            .enabled(changeable && changed)
            .show(ui)
            .clicked()
        {
            answer = Some(self.set_auto_snapshots());
        }
        Text::new("Automatic snapshots hold the disks only, and are taken while the VM runs on this computer.")
            .shade(Shade::Faint)
            .show(ui);
        answer
    }

    /// What When Powering Off's Apply runs.
    pub fn set_on_power_off(&self) -> Result<Outcome, String> {
        Ok(run(
            "vm.snapshot-on-power-off",
            json!({"bundle": self.target.bundle, "action": self.options_wanted.on_power_off}),
        ))
    }

    /// What Apply Schedule runs.
    pub fn set_auto_snapshots(&self) -> Result<Outcome, String> {
        let form = &self.options_wanted;
        if !form.auto_on {
            return Ok(run(
                "vm.auto-snapshots",
                json!({"bundle": self.target.bundle, "every-hours": 0}),
            ));
        }
        let hours = number(&form.auto_hours, "interval", 1, 720)?;
        let keep = number(&form.auto_keep, "number to keep", 1, 100)?;
        Ok(run(
            "vm.auto-snapshots",
            json!({"bundle": self.target.bundle, "every-hours": hours, "keep": keep}),
        ))
    }

    /// The Guest isolation pane: drag and drop (the clipboard has its own pane).
    pub(super) fn isolation_section(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let changeable = self.options_locked().is_ok();
        look::section(ui, "Guest isolation");
        let before = self.options_wanted.drag_and_drop;
        Checkbox::new(Bind::bound(&mut self.options_wanted.drag_and_drop))
            .label("Copy files dropped on the console into the guest")
            .enabled(changeable)
            .show(ui);
        Text::new("Dropped files go to the guest through its guest agent, into its drop folder.")
            .shade(Shade::Faint)
            .show(ui);
        (self.options_wanted.drag_and_drop != before).then(|| self.set_drag_and_drop())
    }

    /// What the drag and drop checkbox runs.
    pub fn set_drag_and_drop(&self) -> Result<Outcome, String> {
        Ok(run(
            "vm.drag-and-drop",
            json!({"bundle": self.target.bundle, "on": self.options_wanted.drag_and_drop}),
        ))
    }

    /// The Guest tools pane: the guest's clock.
    pub(super) fn guest_tools_section(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let changeable = self.options_locked().is_ok();
        look::section(ui, "Guest tools");
        let before = self.options_wanted.time_sync;
        Checkbox::new(Bind::bound(&mut self.options_wanted.time_sync))
            .label("Synchronize the guest's time with this computer")
            .enabled(changeable)
            .show(ui);
        Text::new("Through the guest agent: at each start and resume, and every ten minutes. vmcraft never updates the guest tools by itself; Install Guest Tools in the VM menu does.")
            .shade(Shade::Faint)
            .show(ui);
        (self.options_wanted.time_sync != before).then(|| self.set_time_sync())
    }

    /// What the time sync checkbox runs.
    pub fn set_time_sync(&self) -> Result<Outcome, String> {
        Ok(run(
            "vm.time-sync",
            json!({"bundle": self.target.bundle, "on": self.options_wanted.time_sync}),
        ))
    }

    /// The Autologin pane (Windows guests): set in the running guest.
    pub(super) fn autologin_section(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        let running = self.target.running && self.options_locked().is_ok();
        look::section(ui, "Autologin");
        let state = if self.options.autologin.is_empty() {
            "Off: Windows asks for an account at each start.".to_owned()
        } else {
            format!(
                "On: Windows logs on as {} at each start.",
                self.options.autologin
            )
        };
        Text::new(state).show(ui);
        if !running {
            Text::new(
                "Start the VM to change this: it is set inside Windows, through the guest agent.",
            )
            .shade(Shade::Muted)
            .show(ui);
        }
        let form = &mut self.options_wanted;
        Field::new("Account").show(ui, |ui, _| {
            TextField::new("Account", Bind::bound(&mut form.autologin))
                .enabled(running)
                .show(ui)
        });
        Field::new("Password")
            .help(Help::Text(
                "Kept only in your keyring. Leave empty to use the one kept for this VM (its unattended install's, or the last given).".into(),
            ))
            .show(ui, |ui, _| {
                TextField::new("Password", Bind::bound(&mut form.password))
                    .masked()
                    .enabled(running)
                    .show(ui)
            });
        let typed = !form.autologin.trim().is_empty();
        if Button::new("Turn On")
            .enabled(running && typed)
            .show(ui)
            .clicked()
        {
            answer = Some(self.set_autologin());
        }
        if Button::new("Turn Off")
            .enabled(running && !self.options.autologin.is_empty())
            .show(ui)
            .clicked()
        {
            answer = Some(Ok(run(
                "vm.autologin",
                json!({"bundle": self.target.bundle}),
            )));
        }
        Text::new("Anyone who can start the VM then reaches the account's desktop. Windows keeps the password as its own LSA secret, never as plain text.")
            .shade(Shade::Faint)
            .show(ui);
        answer
    }

    /// What Turn On runs.
    pub fn set_autologin(&self) -> Result<Outcome, String> {
        let form = &self.options_wanted;
        let account = form.autologin.trim();
        if account.is_empty() {
            return Err("Type the Windows account to log on as.".into());
        }
        let mut arguments = json!({"bundle": self.target.bundle, "account": account});
        if !form.password.is_empty()
            && let Some(object) = arguments.as_object_mut()
        {
            object.insert("password".into(), json!(form.password));
        }
        Ok(run("vm.autologin", arguments))
    }

    /// The Encryption pane: encrypt the shut-down VM's disks, or take it off.
    pub(super) fn encryption_section(
        &mut self,
        ui: &mut Ui,
        changeable: bool,
    ) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        look::section(ui, "Encryption");
        let encrypted = self.options.encrypted;
        Text::new(if encrypted {
            "The VM's disks are encrypted. Their key is in your keyring."
        } else {
            "The VM's disks aren't encrypted."
        })
        .show(ui);
        if !changeable {
            Text::new("Shut the VM down to change this.")
                .shade(Shade::Muted)
                .show(ui);
        }
        if encrypted {
            if Button::new("Remove Encryption")
                .enabled(changeable)
                .show(ui)
                .clicked()
            {
                answer = Some(self.set_encryption(false));
            }
        } else if Button::new("Encrypt")
            .enabled(changeable)
            .show(ui)
            .clicked()
        {
            answer = Some(self.set_encryption(true));
        }
        Text::new("The disks are encrypted with a random key kept only in your keyring: if it is lost, the disks can't be read. While encrypted, the VM can't be suspended, snapshotted, cloned, made a template or moved. Encrypting takes a while for large disks; it runs as a job.")
            .shade(Shade::Faint)
            .show(ui);
        answer
    }

    /// What Encrypt (`on`) or Remove Encryption runs.
    pub fn set_encryption(&self, on: bool) -> Result<Outcome, String> {
        let id = if on { "vm.encrypt" } else { "vm.decrypt" };
        Ok(run(id, json!({"bundle": self.target.bundle})))
    }

    /// The Advanced pane: the firmware, and where the VM's files are.
    pub(super) fn advanced_section(
        &mut self,
        ui: &mut Ui,
        changeable: bool,
    ) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        look::section(ui, "Firmware");
        RadioGroup::new("Firmware", Bind::bound(&mut self.options_wanted.firmware)).show(
            ui,
            |ui, _| {
                for (value, words) in FIRMWARE {
                    Radio::new((*value).to_owned())
                        .label(*words)
                        .enabled(changeable)
                        .show(ui);
                }
            },
        );
        Text::new("Changing the firmware may stop the guest from booting: a system installed for UEFI doesn't start on BIOS, and the other way round. The UEFI boot entries and Secure Boot keys start afresh.")
            .shade(Shade::Muted)
            .show(ui);
        if Button::new("Change Firmware")
            .enabled(changeable && self.options_wanted.firmware != self.options.firmware)
            .show(ui)
            .clicked()
        {
            answer = Some(self.set_firmware());
        }
        look::section(ui, "Files");
        Field::new("The VM's folder")
            .show(ui, |ui, _| Text::new(self.target.bundle.clone()).show(ui));
        Text::new("Its settings (vm.json), disks, snapshots, firmware state and logs (Logs/) are all in this folder; Open VM Folder in the VM menu shows it.")
            .shade(Shade::Faint)
            .show(ui);
        answer
    }

    /// What Change Firmware runs.
    pub fn set_firmware(&self) -> Result<Outcome, String> {
        Ok(run(
            "vm.set-firmware",
            json!({"bundle": self.target.bundle, "firmware": self.options_wanted.firmware}),
        ))
    }
}
