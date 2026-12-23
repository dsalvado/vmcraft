//! Changes typed or picked in Settings and not applied yet: what they are, the question
//! asked when Settings closes with some, and keeping them when Settings is read afresh
//! after one pane's Apply.

use craft::ui::contract::{Bind, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::Text;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::Ui;
use serde_json::{Map, Value};

use super::{AddForm, HARDWARE, NetworkSettings, OPTIONS, Pane};
use crate::dialogs::Outcome;

/// A change not applied yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    /// What changed, for the question.
    pub what: String,
    /// The command it is for ([`edit_key`]).
    pub key: String,
    /// Where it is made.
    pub pane: Pane,
    /// What applying it runs, or what is wrong with it.
    pub run: Result<Outcome, String>,
}

/// What names a change: the command that applies it, with the adapter for a network
/// adapter's. An Eject isn't the disc typed for the drive.
pub fn edit_key(id: &str, arguments: &Map<String, Value>) -> String {
    let argument = |key: &str| arguments.get(key).and_then(Value::as_str);
    match id {
        "vm.network" => format!("{id} {}", argument("adapter").unwrap_or_default()),
        "vm.cdrom" if argument("image").is_none() => format!("{id} eject"),
        _ => id.to_owned(),
    }
}

/// `items` as "Memory, Power and Firmware".
fn listed(items: &[&str]) -> String {
    match items.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

impl NetworkSettings {
    pub(super) fn memory_changed(&self) -> bool {
        self.memory_mib
            .is_some_and(|mib| self.memory_text.trim() != mib.to_string())
    }

    pub(super) fn cpus_changed(&self) -> bool {
        self.cpus
            .is_some_and(|count| self.cpus_text.trim() != count.to_string())
            || self.cpu_model_wanted != self.cpu_model
            || self.cpu_extras_wanted != self.cpu_extras
    }

    pub(super) fn sound_devices_changed(&self) -> bool {
        self.sound.as_ref().is_some_and(|saved| {
            self.sound_output_wanted != saved.output_device
                || self.sound_input_wanted != saved.input_device
        })
    }

    pub(super) fn autostart_changed(&self) -> bool {
        self.autostart_on != self.autostart.on
            || (self.autostart_on
                && (self.autostart_order.trim() != self.autostart.order.to_string()
                    || self.autostart_delay.trim() != self.autostart.delay_secs.to_string()
                    || self.autostart_wait != self.autostart.wait_for_agent))
    }

    pub(super) fn guest_os_changed(&self) -> bool {
        let (now, wanted) = (&self.options, &self.options_wanted);
        wanted.family != now.family || wanted.variant.trim() != now.variant
    }

    pub(super) fn power_changed(&self) -> bool {
        let (now, wanted) = (&self.options, &self.options_wanted);
        wanted.full_screen != now.full_screen || wanted.close_tab != now.close_tab
    }

    pub(super) fn auto_snapshots_changed(&self) -> bool {
        let (now, wanted) = (&self.options, &self.options_wanted);
        wanted.auto_on != now.auto_on
            || (wanted.auto_on
                && (wanted.auto_hours.trim() != now.auto_hours
                    || wanted.auto_keep.trim() != now.auto_keep))
    }

    /// The network picked for each adapter whose pick differs from what it is on, the
    /// adapter shown included: its index and the pick.
    fn network_picks(&self) -> Vec<(usize, String)> {
        self.adapters
            .iter()
            .enumerate()
            .filter_map(|(at, adapter)| {
                let pick = if at == self.adapter {
                    Some(&self.chosen)
                } else {
                    self.picks.get(&adapter.id)
                };
                pick.filter(|pick| **pick != adapter.attached)
                    .map(|pick| (at, pick.clone()))
            })
            .collect()
    }

    /// Shows adapter `at` in the network pane, keeping what was picked for the one
    /// shown before.
    pub(super) fn switch_adapter(&mut self, at: usize) {
        if at == self.adapter {
            return;
        }
        if let Some(before) = self.current().map(|a| a.id.clone()) {
            self.picks.insert(before, self.chosen.clone());
        }
        self.adapter = at;
        self.chosen = self
            .current()
            .map(|a| {
                self.picks
                    .get(&a.id)
                    .cloned()
                    .unwrap_or_else(|| a.attached.clone())
            })
            .unwrap_or_default();
    }

    /// The changes not applied yet, in the order applying them runs.
    pub fn edits(&self) -> Vec<Edit> {
        let mut edits = Vec::new();
        let mut add = |what: &str, key: &str, pane: Pane, run: Result<Outcome, String>| {
            edits.push(Edit {
                what: what.to_owned(),
                key: key.to_owned(),
                pane,
                run,
            });
        };
        // The hardware changes only while the VM is shut down.
        if self.locked.is_none() {
            if self.memory_changed() {
                add("Memory", "vm.set-memory", Pane::Memory, self.set_memory());
            }
            if self.cpus_changed() {
                add(
                    "Processors",
                    "vm.set-cpus",
                    Pane::Processors,
                    self.set_cpus(),
                );
            }
            if self.sound_devices_changed() {
                let run = self.set_sound_devices();
                add("Sound devices", "vm.sound-devices", Pane::Sound, run);
            }
            if self.usb_version_wanted != self.usb_version {
                let run = self.set_usb_version();
                add("USB version", "vm.set-usb-version", Pane::Usb, run);
            }
            for (at, pick) in self.network_picks() {
                if let Some(adapter) = self.adapters.get(at) {
                    let key = format!("vm.network {}", adapter.id);
                    let run = self.connect_to(adapter, &pick);
                    let what = format!("Network adapter {}", adapter.id);
                    add(&what, &key, Pane::Adapter(at), run);
                }
            }
            if self.guest_os_changed() {
                let run = self.set_guest_os();
                add("Guest OS", "vm.set-guest-os", Pane::General, run);
            }
            if self.isolation_changed() {
                let run = self.set_isolation();
                add(
                    "Resource isolation",
                    "vm.isolation",
                    Pane::ResourceIsolation,
                    run,
                );
            }
            if self.options_wanted.firmware != self.options.firmware {
                let run = self.set_firmware();
                add("Firmware", "vm.set-firmware", Pane::Advanced, run);
            }
        }
        if self.options_locked().is_ok() {
            if self.power_changed() {
                add("Power", "vm.power-options", Pane::Power, self.set_power());
            }
            if self.options_wanted.on_power_off != self.options.on_power_off {
                let run = self.set_on_power_off();
                let key = "vm.snapshot-on-power-off";
                add("When powering off", key, Pane::Snapshots, run);
            }
            if self.auto_snapshots_changed() {
                let run = self.set_auto_snapshots();
                let key = "vm.auto-snapshots";
                add("Automatic snapshots", key, Pane::Snapshots, run);
            }
            if self.autostart_changed() {
                let run = self.set_autostart();
                let what = "Start with this computer";
                add(what, "vm.autostart", Pane::Autostart, run);
            }
            if self.target.running
                && self.options.family == "windows"
                && !self.options_wanted.autologin.trim().is_empty()
                && (self.options_wanted.autologin.trim() != self.options.autologin
                    || !self.options_wanted.password.is_empty())
            {
                let run = self.set_autologin();
                add("Autologin", "vm.autologin", Pane::Autologin, run);
            }
            if !self.cdrom_path.trim().is_empty() && self.cdroms.get(self.drive_at).is_some() {
                let run = self.put_in(self.drive_at);
                add(
                    "The disc image",
                    "vm.cdrom",
                    Pane::Cdrom(self.drive_at),
                    run,
                );
            }
        }
        if self.locked.is_none() {
            if !self.host_port.trim().is_empty() || !self.guest_port.trim().is_empty() {
                let run = self.add_forward();
                let pane = Pane::Adapter(self.adapter);
                add("The new port forward", "vm.forward-add", pane, run);
            }
            if !self.share_path.trim().is_empty() {
                let run = self.add_share();
                add("The new shared folder", "vm.share-add", Pane::Shares, run);
            }
            if !self.grow_text.trim().is_empty() && self.disks.get(self.disk_at).is_some() {
                let run = self.grow_disk(self.disk_at);
                add(
                    "The disk's new size",
                    "vm.disk-grow",
                    Pane::Disk(self.disk_at),
                    run,
                );
            }
            // Last: a copied disk image goes on as a job, which refuses other changes.
            if self.adding && self.add != AddForm::default() {
                let run = self.add_device();
                let key = match self.add.kind.as_str() {
                    "cdrom" => "vm.cdrom-add",
                    "nic" => "vm.nic-add",
                    _ => "vm.disk-add",
                };
                add("The new hardware", key, Pane::Add, run);
            }
        }
        edits
    }

    /// Settings was closed: whether it may, or asks about its changes first.
    pub(super) fn close(&mut self) -> Option<Result<Outcome, String>> {
        if self.edits().is_empty() {
            return Some(Ok(Outcome::Closed));
        }
        self.asking = true;
        self.open = true;
        None
    }

    /// Whether Settings was closed with changes and asks what to do with them.
    pub fn is_asking(&self) -> bool {
        self.asking
    }

    /// Applies every change, then closes. One that can't be applied as it is brings its
    /// pane back, with why.
    pub fn apply_all(&mut self) -> Result<Outcome, String> {
        self.asking = false;
        let mut commands = Vec::new();
        for edit in self.edits() {
            match edit.run {
                Ok(Outcome::Run { id, arguments }) => commands.push((id, arguments)),
                Ok(_) => {}
                Err(why) => {
                    self.go_to(edit.pane);
                    return Err(why);
                }
            }
        }
        Ok(Outcome::ApplyAll { commands })
    }

    /// Shows `pane`, on whichever page has it.
    fn go_to(&mut self, pane: Pane) {
        for page in [self.page, HARDWARE, OPTIONS] {
            self.page = page;
            if self.panes().iter().any(|(listed, _)| *listed == pane) {
                self.show_pane(pane);
                return;
            }
        }
    }

    /// The question asked over changes not applied yet. Closing it goes back to them.
    pub(super) fn ask_about_edits(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let edits = self.edits();
        let what: Vec<&str> = edits.iter().map(|edit| edit.what.as_str()).collect();
        let message = format!(
            "These changes to {} are not applied yet: {}.",
            self.target.name,
            listed(&what)
        );
        let mut open = true;
        // An id of its own: under Settings' it would count as Settings still open, and
        // take no focus, so Enter and Escape would go nowhere.
        let shown = ui
            .push_id("apply-changes", |ui| {
                Dialog::prompt("Apply Your Changes?")
                    .opened(Bind::bound(&mut open))
                    .buttons([
                        FooterButton::new("Apply", DialogRole::Accept),
                        FooterButton::new("Don't Apply", DialogRole::Other),
                        FooterButton::new("Keep Editing", DialogRole::Cancel),
                    ])
                    .show(ui, |ui, _| {
                        Text::new(message.clone()).show(ui);
                    })
            })
            .inner;
        match (shown.output.picked, shown.output.closed) {
            (Some(0), _) => Some(self.apply_all()),
            (Some(1), _) => Some(Ok(Outcome::Closed)),
            (_, Some(_)) => {
                self.asking = false;
                None
            }
            _ => None,
        }
    }

    /// Takes over the changes `before` still had, after Settings was read afresh, but
    /// for those `done` names ([`edit_key`]).
    pub fn keep_edits(&mut self, before: &Self, done: &[String]) {
        let from = &before.options_wanted;
        for edit in before.edits() {
            if done.contains(&edit.key) {
                continue;
            }
            match edit.key.as_str() {
                "vm.set-memory" => self.memory_text.clone_from(&before.memory_text),
                "vm.set-cpus" => {
                    self.cpus_text.clone_from(&before.cpus_text);
                    self.cpu_model_wanted.clone_from(&before.cpu_model_wanted);
                    self.cpu_extras_wanted = before.cpu_extras_wanted.clone();
                }
                "vm.sound-devices" => {
                    self.sound_output_wanted
                        .clone_from(&before.sound_output_wanted);
                    self.sound_input_wanted
                        .clone_from(&before.sound_input_wanted);
                }
                "vm.set-usb-version" => {
                    self.usb_version_wanted
                        .clone_from(&before.usb_version_wanted);
                }
                "vm.set-guest-os" => {
                    self.options_wanted.family.clone_from(&from.family);
                    self.options_wanted.variant.clone_from(&from.variant);
                }
                "vm.isolation" => self.isolation_wanted = before.isolation_wanted.clone(),
                "vm.set-firmware" => self.options_wanted.firmware.clone_from(&from.firmware),
                "vm.power-options" => {
                    self.options_wanted.full_screen = from.full_screen;
                    self.options_wanted.close_tab = from.close_tab;
                }
                "vm.snapshot-on-power-off" => self
                    .options_wanted
                    .on_power_off
                    .clone_from(&from.on_power_off),
                "vm.auto-snapshots" => {
                    self.options_wanted.auto_on = from.auto_on;
                    self.options_wanted.auto_hours.clone_from(&from.auto_hours);
                    self.options_wanted.auto_keep.clone_from(&from.auto_keep);
                }
                "vm.autostart" => {
                    self.autostart_on = before.autostart_on;
                    self.autostart_order.clone_from(&before.autostart_order);
                    self.autostart_delay.clone_from(&before.autostart_delay);
                    self.autostart_wait = before.autostart_wait;
                }
                "vm.autologin" => {
                    self.options_wanted.autologin.clone_from(&from.autologin);
                    self.options_wanted.password.clone_from(&from.password);
                }
                // Only while it is the same drive or disk still.
                "vm.cdrom"
                    if self.cdroms.get(before.drive_at).map(|d| &d.id)
                        == before.cdroms.get(before.drive_at).map(|d| &d.id) =>
                {
                    self.cdrom_path.clone_from(&before.cdrom_path);
                    self.drive_at = before.drive_at;
                }
                "vm.disk-grow"
                    if self.disks.get(before.disk_at).map(|d| &d.id)
                        == before.disks.get(before.disk_at).map(|d| &d.id) =>
                {
                    self.grow_text.clone_from(&before.grow_text);
                    self.disk_at = before.disk_at;
                }
                "vm.forward-add"
                    if self.current().map(|a| &a.id) == before.current().map(|a| &a.id) =>
                {
                    self.host_port.clone_from(&before.host_port);
                    self.guest_port.clone_from(&before.guest_port);
                    self.udp = before.udp;
                }
                "vm.share-add" => {
                    self.share_path.clone_from(&before.share_path);
                    self.share_name.clone_from(&before.share_name);
                    self.share_read_only = before.share_read_only;
                }
                "vm.cdrom-add" | "vm.nic-add" | "vm.disk-add" => {
                    self.adding = true;
                    self.add = before.add.clone();
                }
                _ => {}
            }
        }
        for (at, pick) in before.network_picks() {
            let Some(id) = before.adapters.get(at).map(|a| a.id.clone()) else {
                continue;
            };
            if done.contains(&format!("vm.network {id}")) {
                continue;
            }
            if self.current().is_some_and(|a| a.id == id) {
                self.chosen = pick;
            } else {
                self.picks.insert(id, pick);
            }
        }
    }
}
