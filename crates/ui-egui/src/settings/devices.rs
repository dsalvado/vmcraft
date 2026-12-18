//! Settings › Hardware's device editing (HW.5): Add Hardware (a hard disk, a CD/DVD
//! drive or a network adapter), Remove for the device shown, and the hard disk's pane
//! (Expand, and removing it with or without its image).

use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, Help};
use craft::ui::layout_components::Row;
use craft::ui::patterns::form_dialogs::PathRow;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Value, json};

use super::{NetworkSettings, Pane, run, text};
use crate::dialogs::Outcome;
use crate::look;

const GIB: u64 = 1024 * 1024 * 1024;

/// The kinds of device Add Hardware makes, with what each is.
const KINDS: &[(&str, &str, &str)] = &[
    (
        "disk",
        "Hard disk",
        "A new empty disk, or a copy of a disk image on this computer.",
    ),
    (
        "cdrom",
        "CD/DVD drive",
        "A drive for disc images, optionally with one in it.",
    ),
    (
        "nic",
        "Network adapter",
        "An adapter on the VM's own NAT or one of this computer's networks.",
    ),
];

const BUSES: &[(&str, &str)] = &[
    ("", "As the first disk"),
    ("virtio-scsi", "SCSI (virtio)"),
    ("virtio-blk", "virtio-blk"),
    ("nvme", "NVMe"),
    ("sata", "SATA"),
];

/// One of the VM's disks, as `vm.info` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskRow {
    pub id: String,
    pub file: String,
    pub size_bytes: Option<u64>,
    pub encrypted: bool,
}

/// The VM's disks from `vm.info`.
pub fn disks(info: &Value) -> Vec<DiskRow> {
    info.pointer("/spec/disks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(64)
        .map(|disk| {
            let id = text(disk, "id");
            DiskRow {
                size_bytes: info
                    .get("disk_sizes")
                    .and_then(|sizes| sizes.get(&id))
                    .and_then(Value::as_u64),
                file: text(disk, "file"),
                encrypted: disk.get("encrypted").and_then(Value::as_bool) == Some(true),
                id,
            }
        })
        .collect()
}

/// Add Hardware's fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddForm {
    /// `disk`, `cdrom` or `nic`.
    pub kind: String,
    /// A new disk's size in GiB.
    pub size_gib: String,
    /// A disk image to copy, or a disc image to put in; empty for none.
    pub image: String,
    /// A disk's bus; empty for the first disk's.
    pub bus: String,
    /// What an adapter connects to, as `vm.nic-add` takes it.
    pub network: String,
}

impl Default for AddForm {
    fn default() -> Self {
        Self {
            kind: "disk".into(),
            size_gib: "16".into(),
            image: String::new(),
            bus: String::new(),
            network: "nat".into(),
        }
    }
}

impl NetworkSettings {
    /// Starts Add Hardware: its pane is listed last and shown.
    pub fn start_adding(&mut self) {
        self.adding = true;
        self.add = AddForm::default();
        if let Some(at) = self.panes().iter().position(|(pane, _)| *pane == Pane::Add) {
            self.entry = at;
        }
    }

    /// The Add and Remove buttons under the device list.
    pub(super) fn list_buttons(
        &mut self,
        ui: &mut Ui,
        changeable: bool,
    ) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        let removable = self.removable();
        Row::new().wrap(true).show(ui, |ui, _| {
            if Button::new("Add Hardware…")
                .enabled(changeable && !self.adding)
                .show(ui)
                .clicked()
            {
                self.start_adding();
            }
            if Button::new("Remove")
                .enabled(changeable && removable)
                .show(ui)
                .clicked()
            {
                answer = Some(self.remove_shown());
            }
        });
        answer
    }

    /// Whether the device shown can be removed.
    fn removable(&self) -> bool {
        matches!(
            self.pane(),
            Some(Pane::Disk(_) | Pane::Cdrom(_) | Pane::Adapter(_))
        )
    }

    /// What Remove runs for the device shown: a disk keeps its image unless its pane's
    /// checkbox says otherwise.
    pub fn remove_shown(&self) -> Result<Outcome, String> {
        match self.pane() {
            Some(Pane::Disk(at)) => self.remove_disk(at),
            Some(Pane::Cdrom(_)) => self.remove_cdrom(),
            Some(Pane::Adapter(at)) => {
                let adapter = self
                    .adapters
                    .get(at)
                    .ok_or("The adapter is gone; close Settings and open it again.")?;
                Ok(run(
                    "vm.nic-remove",
                    json!({"bundle": self.target.bundle, "adapter": adapter.id}),
                ))
            }
            _ => Err("Pick a disk, CD/DVD drive or network adapter to remove.".into()),
        }
    }

    /// What removing disk `at` runs.
    pub fn remove_disk(&self, at: usize) -> Result<Outcome, String> {
        let disk = self
            .disks
            .get(at)
            .ok_or("The disk is gone; close Settings and open it again.")?;
        Ok(run(
            "vm.disk-remove",
            json!({"bundle": self.target.bundle, "disk": disk.id,
                   "delete-file": self.delete_image}),
        ))
    }

    /// What Expand runs for disk `at`, to the size typed.
    pub fn grow_disk(&self, at: usize) -> Result<Outcome, String> {
        let disk = self
            .disks
            .get(at)
            .ok_or("The disk is gone; close Settings and open it again.")?;
        let gib = whole_gib(&self.grow_text)?;
        if let Some(now) = disk.size_bytes
            && gib.saturating_mul(GIB) <= now
        {
            return Err(format!(
                "The disk is {} GiB already: give a larger size (disks never shrink).",
                now.div_ceil(GIB)
            ));
        }
        Ok(run(
            "vm.disk-grow",
            json!({"bundle": self.target.bundle, "disk": disk.id, "size-gib": gib}),
        ))
    }

    /// Compacts the disk at `at` (UI.9), as a job.
    pub fn compact_disk(&self, at: usize) -> Result<Outcome, String> {
        let disk = self
            .disks
            .get(at)
            .ok_or("The disk is gone; close Settings and open it again.")?;
        Ok(run(
            "vm.disk-compact",
            json!({"bundle": self.target.bundle, "disk": disk.id}),
        ))
    }

    /// The hard disk shown: its image, size, Expand, Compact, and Remove with its image.
    pub(super) fn disk_section(
        &mut self,
        ui: &mut Ui,
        at: usize,
        changeable: bool,
    ) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        let disk = self.disks.get(at)?.clone();
        look::section(ui, &format!("Hard disk {}", disk.id));
        Field::new("Image").show(ui, |ui, _| Text::new(disk.file.clone()).show(ui));
        let size = disk
            .size_bytes
            .map_or_else(|| "Unknown".to_owned(), crate::hardware::bytes_words);
        Field::new("Size").show(ui, |ui, _| Text::new(size.clone()).show(ui));
        if disk.encrypted {
            Text::new("Encrypted (Settings › Options › Encryption).")
                .shade(Shade::Muted)
                .show(ui);
        }
        look::section(ui, "Expand");
        Field::new("New size (GiB)")
            .help(Help::Text(
                "Disks only grow. The guest then grows its own partitions.".into(),
            ))
            .show(ui, |ui, _| {
                TextField::new("New size (GiB)", Bind::bound(&mut self.grow_text))
                    .placeholder("64")
                    .enabled(changeable)
                    .show(ui)
            });
        if Button::new("Expand")
            .enabled(changeable && !self.grow_text.trim().is_empty())
            .show(ui)
            .clicked()
        {
            answer = Some(self.grow_disk(at));
        }
        look::section(ui, "Compact");
        Text::new("Gives the disk's unused space back to this computer. The guest frees the most when it trims, or fills its free space with zeros first.")
            .shade(Shade::Faint)
            .show(ui);
        if Button::new("Compact")
            .enabled(changeable)
            .show(ui)
            .clicked()
        {
            answer = Some(self.compact_disk(at));
        }
        look::section(ui, "Remove");
        Checkbox::new(Bind::bound(&mut self.delete_image))
            .label("Also delete the disk's image (images a snapshot needs stay)")
            .enabled(changeable)
            .show(ui);
        if Button::new("Remove Disk")
            .enabled(changeable)
            .show(ui)
            .clicked()
        {
            answer = Some(self.remove_disk(at));
        }
        answer
    }

    /// Add Hardware: the kind, then its fields.
    pub(super) fn add_section(
        &mut self,
        ui: &mut Ui,
        changeable: bool,
    ) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        look::section(ui, "Add Hardware");
        RadioGroup::new("Kind of device", Bind::bound(&mut self.add.kind)).show(ui, |ui, _| {
            for (value, words, _) in KINDS {
                Radio::new((*value).to_owned())
                    .label(*words)
                    .enabled(changeable)
                    .show(ui);
            }
        });
        let about = KINDS
            .iter()
            .find(|(value, _, _)| *value == self.add.kind)
            .map_or("", |(_, _, about)| about);
        Text::new(about).shade(Shade::Muted).show(ui);
        match self.add.kind.as_str() {
            "disk" => {
                Field::new("Size (GiB)").show(ui, |ui, _| {
                    TextField::new("Size (GiB)", Bind::bound(&mut self.add.size_gib))
                        .placeholder("16")
                        .enabled(changeable)
                        .show(ui)
                });
                self.image_row(ui, "Disk image to copy (optional)", "/home/me/disk.qcow2");
                RadioGroup::new("Bus", Bind::bound(&mut self.add.bus)).show(ui, |ui, _| {
                    for (value, words) in BUSES {
                        Radio::new((*value).to_owned())
                            .label(*words)
                            .enabled(changeable)
                            .show(ui);
                    }
                });
            }
            "cdrom" => {
                self.image_row(ui, "Disc image (optional)", "/home/me/Downloads/disc.iso");
            }
            _ => {
                let mut choices: Vec<(String, String)> = vec![
                    ("nat".into(), "The VM's own NAT".into()),
                    ("disconnected".into(), "Not connected".into()),
                ];
                choices.extend(
                    self.choices
                        .iter()
                        .filter(|c| {
                            !c.value.is_empty()
                                && c.blocked.is_none()
                                && c.value != "nat"
                                && c.value != "disconnected"
                        })
                        .map(|c| (c.value.clone(), c.label.clone())),
                );
                RadioGroup::new("Connected to", Bind::bound(&mut self.add.network)).show(
                    ui,
                    |ui, _| {
                        for (value, words) in &choices {
                            Radio::new(value.clone())
                                .label(words.clone())
                                .enabled(changeable)
                                .show(ui);
                        }
                    },
                );
            }
        }
        Row::new().wrap(true).show(ui, |ui, _| {
            if Button::new("Add").enabled(changeable).show(ui).clicked() {
                answer = Some(self.add_device());
            }
            if Button::new("Cancel").show(ui).clicked() {
                self.adding = false;
                self.entry = 0;
            }
        });
        answer
    }

    fn image_row(&mut self, ui: &mut Ui, label: &str, placeholder: &str) {
        let can_browse = self.can_browse;
        let shown = Field::new(label.to_owned()).show(ui, |ui, _| {
            let mut row = PathRow::new(label.to_owned(), Bind::bound(&mut self.add.image))
                .placeholder(placeholder.to_owned());
            if !can_browse {
                row = row.browse_reason("This window can't show file dialogs: type the path.");
            }
            row.show(ui)
        });
        if shown.inner.is_some_and(|row| row.browse) {
            self.browse = Some(if self.add.kind == "disk" {
                crate::backend::PickFor::DiskImage
            } else {
                crate::backend::PickFor::CdromImage
            });
        }
    }

    /// The image a file dialog picked for Add Hardware.
    pub fn picked_add_image(&mut self, path: &str) {
        self.add.image = crate::new_vm::clean_path(path);
    }

    /// What Add runs, from Add Hardware's fields.
    pub fn add_device(&self) -> Result<Outcome, String> {
        let bundle = &self.target.bundle;
        let image = self.add.image.trim();
        match self.add.kind.as_str() {
            "disk" => {
                let mut arguments = serde_json::Map::new();
                arguments.insert("bundle".into(), json!(bundle));
                let size = self.add.size_gib.trim();
                if !size.is_empty() {
                    arguments.insert("size-gib".into(), json!(whole_gib(size)?));
                } else if image.is_empty() {
                    return Err("Give the new disk's size, or an image to copy.".into());
                }
                if !image.is_empty() {
                    arguments.insert("image".into(), json!(image));
                }
                if !self.add.bus.is_empty() {
                    arguments.insert("bus".into(), json!(self.add.bus));
                }
                Ok(run("vm.disk-add", serde_json::Value::Object(arguments)))
            }
            "cdrom" => {
                let mut arguments = serde_json::Map::new();
                arguments.insert("bundle".into(), json!(bundle));
                if !image.is_empty() {
                    arguments.insert("image".into(), json!(image));
                }
                Ok(run("vm.cdrom-add", serde_json::Value::Object(arguments)))
            }
            _ => Ok(run(
                "vm.nic-add",
                json!({"bundle": bundle, "network": self.add.network}),
            )),
        }
    }
}

/// A whole number of GiB from 1 to 65536.
fn whole_gib(field: &str) -> Result<u64, String> {
    field
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|n| (1..=65536).contains(n))
        .ok_or_else(|| "The size must be a whole number of GiB, from 1 to 65536.".into())
}
