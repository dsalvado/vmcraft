//! New Virtual Machine: a first form for `vm.create`.
//!
//! The VM's name and folder, its guest family, memory and processors, and how it
//! starts: an empty disk, an empty disk with an installer image in the CD/DVD drive, or
//! a copy of a disk image (such as a Linux cloud image). Only for a disk image is
//! cloud-init offered, and it is off until the user turns it on; the account name is
//! then the user's own unless changed. The defaults (the folder, the account name) come
//! from the backend's `host.info`, since a web build can't see the host's.
//!
//! For a Windows guest the form says which devices the VM gets: with virtio-win on the
//! host, virtio ones, their drivers in the tools drive for Setup's "Load driver";
//! without it, a SATA disk and an e1000e adapter, and why.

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

use crate::dialogs::Outcome;

/// The longest text kept from the backend.
const MAX_TEXT: usize = 500;

/// The guest families `vm.create` takes, with their names in the form.
pub const GUESTS: [(&str, &str); 4] = [
    ("linux", "Linux"),
    ("windows", "Windows"),
    ("bsd", "BSD"),
    ("other", "Other"),
];

/// How the VM starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// An empty disk, to install onto later.
    Empty,
    /// An empty disk and an installer image in the CD/DVD drive.
    Installer,
    /// A copy of a disk image, such as a Linux cloud image.
    DiskImage,
}

/// The New Virtual Machine form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewVmForm {
    pub name: String,
    pub folder: String,
    pub guest: String,
    pub memory_mib: String,
    pub cpus: String,
    pub disk_gib: String,
    pub source: Source,
    /// The installer image, or the disk image, by path on the host.
    pub image: String,
    pub tpm: bool,
    /// Give the VM a cloud-init seed: only with a disk image, and off by default.
    pub cloud_init: bool,
    /// The cloud-init account; blank is [`Self::default_user`].
    pub guest_user: String,
    /// The account name when none is given, as the backend reports it.
    pub default_user: String,
    /// The host's virtio-win version, if it has one.
    pub virtio_win: Option<String>,
    open: bool,
}

impl NewVmForm {
    /// The form, with the defaults from the backend's `host.info`.
    pub fn new(info: Result<Value, String>) -> Self {
        let info = info.unwrap_or(Value::Null);
        let text = |key: &str| -> String {
            info.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .chars()
                .take(MAX_TEXT)
                .collect()
        };
        Self {
            name: String::new(),
            folder: text("vm_folder"),
            guest: "linux".into(),
            memory_mib: "2048".into(),
            cpus: "2".into(),
            disk_gib: "64".into(),
            source: Source::Empty,
            image: String::new(),
            tpm: false,
            cloud_init: false,
            guest_user: String::new(),
            default_user: text("guest_user"),
            virtio_win: info
                .get("virtio_win")
                .and_then(|found| found.get("version"))
                .and_then(Value::as_str)
                .map(|version| version.chars().take(MAX_TEXT).collect()),
            open: true,
        }
    }

    /// Shows the form again, as it was: it found something to fix, or the backend
    /// refused it.
    pub fn reopen(&mut self) {
        self.open = true;
    }

    /// Why cloud-init can't be chosen now, if it can't.
    pub fn cloud_init_blocker(&self) -> Option<&'static str> {
        if self.source != Source::DiskImage {
            Some("cloud-init sets up VMs made from a disk image, such as a Linux cloud image.")
        } else if self.guest == "windows" {
            Some("cloud-init is for Linux and BSD guests, not Windows.")
        } else {
            None
        }
    }

    /// For a Windows guest, the devices it gets and why.
    pub fn windows_note(&self) -> Option<String> {
        if self.guest != "windows" {
            return None;
        }
        Some(match &self.virtio_win {
            Some(version) => format!(
                "The VM gets a virtio disk and network adapter, with virtio-win {version} in its tools drive: in Windows Setup, choose Load driver and pick the vioscsi folder to see the disk, then NetKVM for the network."
            ),
            None => "This computer has no virtio-win ISO, so the VM gets a SATA disk and an e1000e network adapter, which Windows has drivers for. Install virtio-win with craft-launcher for the faster virtio devices.".into(),
        })
    }

    /// What Create runs, or why it can't run yet.
    pub fn accept(&self) -> Result<Outcome, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Give the VM a name.".into());
        }
        let folder = self.folder.trim();
        if folder.is_empty() {
            return Err("Choose the folder to put the VM in.".into());
        }
        let number = |text: &str, what: &str| {
            text.trim()
                .parse::<u64>()
                .map_err(|_| format!("The {what} must be a whole number."))
        };
        let memory = number(&self.memory_mib, "memory (MiB)")?;
        let cpus = number(&self.cpus, "number of processors")?;
        let disk = number(&self.disk_gib, "disk size (GiB)")?;
        let image = self.image.trim();
        let mut arguments = Map::new();
        arguments.insert("name".into(), json!(name));
        arguments.insert("folder".into(), json!(folder));
        arguments.insert("guest".into(), json!(self.guest));
        arguments.insert("memory-mib".into(), json!(memory));
        arguments.insert("cpus".into(), json!(cpus));
        arguments.insert("disk-gib".into(), json!(disk));
        if self.tpm {
            arguments.insert("tpm".into(), json!(true));
        }
        match self.source {
            Source::Empty => {}
            Source::Installer if image.is_empty() => {
                return Err("Give the installer image (an .iso file).".into());
            }
            Source::Installer => {
                arguments.insert("iso".into(), json!(image));
            }
            Source::DiskImage if image.is_empty() => {
                return Err("Give the disk image (a .qcow2 or .img file).".into());
            }
            Source::DiskImage => {
                arguments.insert("disk-image".into(), json!(image));
            }
        }
        if self.cloud_init && self.cloud_init_blocker().is_none() {
            arguments.insert("cloud-init".into(), json!(true));
            let user = self.guest_user.trim();
            if !user.is_empty() {
                arguments.insert("guest-user".into(), json!(user));
            }
        }
        Ok(Outcome::Run {
            id: "vm.create".into(),
            arguments,
        })
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let blocker = self.cloud_init_blocker();
        let default_user = if self.default_user.is_empty() {
            "your user name".to_owned()
        } else {
            self.default_user.clone()
        };
        let mut open = self.open;
        let shown = Dialog::new("New Virtual Machine")
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons([
                FooterButton::new("Create", DialogRole::Accept),
                FooterButton::new("Cancel", DialogRole::Cancel),
            ])
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    TextField::new("Name", Bind::bound(&mut self.name))
                        .placeholder("Debian 12, Windows 11 and so on")
                        .show(ui);
                    TextField::new("Folder", Bind::bound(&mut self.folder)).show(ui);
                    RadioGroup::new("Guest operating system", Bind::bound(&mut self.guest)).show(
                        ui,
                        |ui, _| {
                            for (value, label) in GUESTS {
                                Radio::new(value.to_owned()).label(label).show(ui);
                            }
                        },
                    );
                    if let Some(note) = self.windows_note() {
                        Text::new(note).shade(Shade::Faint).show(ui);
                    }
                    TextField::new("Memory (MiB)", Bind::bound(&mut self.memory_mib)).show(ui);
                    TextField::new("Processors", Bind::bound(&mut self.cpus)).show(ui);
                    TextField::new("Disk size (GiB)", Bind::bound(&mut self.disk_gib)).show(ui);
                    Checkbox::new(Bind::bound(&mut self.tpm))
                        .label("TPM 2.0 (Windows 11 needs one)")
                        .show(ui);
                    Text::new("Start from").role(TypeRole::Label).show(ui);
                    RadioGroup::new("Start from", Bind::bound(&mut self.source)).show(
                        ui,
                        |ui, _| {
                            Radio::new(Source::Empty)
                                .label("An empty disk")
                                .detail("Install an operating system later.")
                                .show(ui);
                            Radio::new(Source::Installer)
                                .label("An installer image")
                                .detail("An empty disk, with the image in the CD/DVD drive.")
                                .show(ui);
                            Radio::new(Source::DiskImage)
                                .label("A disk image")
                                .detail("A copy of a qcow2 or raw image, such as a Linux cloud image, grown to the disk size.")
                                .show(ui);
                        },
                    );
                    if self.source != Source::Empty {
                        TextField::new("Image", Bind::bound(&mut self.image))
                            .placeholder("The image's path on the host")
                            .show(ui);
                    }
                    match blocker {
                        None => {
                            Checkbox::new(Bind::bound(&mut self.cloud_init))
                                .label("Set up with cloud-init: an account your vmcraft SSH key logs in to, for Connect Now")
                                .show(ui);
                            if self.cloud_init {
                                TextField::new("Account name", Bind::bound(&mut self.guest_user))
                                    .placeholder(default_user.clone())
                                    .show(ui);
                            }
                        }
                        Some(why) => {
                            Text::new(why).shade(Shade::Faint).show(ui);
                        }
                    }
                });
            });
        self.open = open;
        match (shown.output.picked, shown.output.closed) {
            (Some(0), _) => Some(self.accept()),
            (_, Some(_)) => Some(Ok(Outcome::Closed)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

    use super::*;

    fn form() -> NewVmForm {
        NewVmForm::new(Ok(
            json!({"vm_folder": "/home/someone/vmcraft", "guest_user": "someone"}),
        ))
    }

    fn arguments(form: &NewVmForm) -> Map<String, Value> {
        match form.accept() {
            Ok(Outcome::Run { id, arguments }) if id == "vm.create" => arguments,
            other => panic!("vm.create, not {other:?}"),
        }
    }

    #[test]
    fn defaults_come_from_the_host_and_cloud_init_starts_off() {
        let form = form();
        assert_eq!(form.folder, "/home/someone/vmcraft");
        assert_eq!(form.default_user, "someone");
        assert!(!form.cloud_init);
        assert!(form.accept().unwrap_err().contains("name"));
        assert_eq!(NewVmForm::new(Err("down".into())).folder, "");
    }

    #[test]
    fn create_sends_what_was_filled_in() {
        let mut form = form();
        form.name = " Debian ".into();
        assert_eq!(
            arguments(&form),
            *json!({"name": "Debian", "folder": "/home/someone/vmcraft", "guest": "linux",
                    "memory-mib": 2048, "cpus": 2, "disk-gib": 64})
            .as_object()
            .unwrap()
        );
        form.source = Source::Installer;
        assert!(form.accept().unwrap_err().contains("installer"));
        form.image = "/isos/debian.iso".into();
        assert_eq!(arguments(&form)["iso"], "/isos/debian.iso");
        form.memory_mib = "lots".into();
        assert!(form.accept().unwrap_err().contains("memory"));
    }

    #[test]
    fn windows_guests_are_told_which_devices_they_get() {
        let mut form = form();
        assert_eq!(form.windows_note(), None);
        form.guest = "windows".into();
        assert!(
            form.windows_note()
                .unwrap()
                .contains("SATA disk and an e1000e")
        );
        let mut form = NewVmForm::new(Ok(json!({"virtio_win": {"version": "0.1.285"}})));
        form.guest = "windows".into();
        let note = form.windows_note().unwrap();
        assert!(
            note.contains("virtio-win 0.1.285") && note.contains("Load driver"),
            "{note}"
        );
        let missing = NewVmForm::new(Ok(json!({"virtio_win": {"missing": "None."}})));
        assert_eq!(missing.virtio_win, None);
    }

    #[test]
    fn cloud_init_is_asked_for_only_with_a_disk_image() {
        let mut form = form();
        form.name = "Cloud".into();
        form.cloud_init = true;
        form.image = "/images/debian.qcow2".into();
        assert!(form.cloud_init_blocker().is_some());
        assert!(
            !arguments(&form).contains_key("cloud-init"),
            "no disk image"
        );
        form.source = Source::DiskImage;
        let sent = arguments(&form);
        assert_eq!(
            (&sent["disk-image"], &sent["cloud-init"]),
            (&json!("/images/debian.qcow2"), &json!(true))
        );
        assert!(!sent.contains_key("guest-user"), "the host's own name");
        form.guest_user = "tester".into();
        assert_eq!(arguments(&form)["guest-user"], "tester");
        form.guest = "windows".into();
        assert!(!arguments(&form).contains_key("cloud-init"));
        form.guest = "linux".into();
        form.cloud_init = false;
        let plain = arguments(&form);
        assert!(!plain.contains_key("cloud-init") && !plain.contains_key("guest-user"));
    }
}
