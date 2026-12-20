//! New Virtual Machine: a wizard for `vm.create`, Typical or Custom.
//!
//! 1. **Kind**: Typical (the operating system's defaults) or Custom (the hardware page
//!    too, and the edition and product key for Windows). What this computer lacks is
//!    said here, up front: no qemu-img, no virtio-win, no swtpm.
//! 2. **Operating system**: the catalog (`catalog.list`), searchable, by family; or one
//!    that isn't in it, by guest family.
//! 3. **Install from**: a catalog OS's cloud image (downloaded here with progress, through
//!    the backend's `catalog.download`), or an ISO on this computer (a Windows installer;
//!    for Linux and BSD a live or installer ISO, which may run without a disk); for an OS
//!    outside the catalog, an empty disk, an installer image or a disk image.
//! 4. **Account**: for a cloud image (cloud-init) or a Windows ISO (an unattended
//!    install), the account's name; for Windows a generated password or the user's own.
//! 5. **Hardware** (Custom only): memory, processors, disk, TPM.
//! 6. **Summary**: the name and folder, and what will happen.
//!
//! The defaults (the folder, the account name) come from the backend's `host.info`,
//! since a web build can't see the host's. The form never calls the backend itself: it
//! asks the app to ([`NewVmForm::take_request`]) and is given the answer
//! ([`NewVmForm::answer`]).

use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::Entry;
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Progress, Shade, Text};
use craft::ui::layout_components::Stack;
use craft::ui::pickers::Select;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use craft::ui::form::{Field, Help};
use craft::ui::patterns::form_dialogs::PathRow;

use crate::backend::{Pick, PickFor};
use crate::dialogs::Outcome;

/// The width of the band over each wizard page that holds its title and step.
const WIZARD_BAND: f32 = 540.0;

/// The longest text kept from the backend.
const MAX_TEXT: usize = 500;
/// The most machine versions the Compatibility choice lists.
const MAX_MACHINES: usize = 64;

/// The most catalog entries kept from the backend.
const MAX_OSES: usize = 500;

/// Seconds between `catalog.downloads` reads while an image downloads.
const POLL_EVERY: f64 = 1.0;

/// The guest families `vm.create` takes, with their names in the form.
pub const GUESTS: [(&str, &str); 4] = [
    ("linux", "Linux"),
    ("windows", "Windows"),
    ("bsd", "BSD"),
    ("other", "Other"),
];

/// Typical uses the operating system's defaults; Custom asks about the hardware too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    Typical,
    Custom,
}

/// The wizard's pages, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Kind,
    System,
    Source,
    Account,
    Hardware,
    Summary,
}

/// How the VM starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// The catalog OS's cloud image, downloaded by vmcraft.
    CloudImage,
    /// An ISO on this computer in the CD/DVD drive, with an empty disk (or none).
    Installer,
    /// An empty disk, to install onto later.
    Empty,
    /// A copy of a disk image, such as a Linux cloud image.
    DiskImage,
}

/// A catalog entry, as `catalog.list` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogOs {
    pub id: String,
    pub name: String,
    /// `linux`, `windows`, `bsd` or `other`.
    pub family: String,
    pub cpus: u64,
    pub memory_mib: u64,
    pub disk_gib: u64,
    pub tpm: bool,
    /// Whether it has a cloud image vmcraft downloads.
    pub cloud_image: bool,
    /// Whether that image is downloaded.
    pub cached: bool,
}

impl CatalogOs {
    fn from_json(entry: &Value) -> Option<Self> {
        let text = |key: &str| -> Option<String> {
            entry
                .get(key)
                .and_then(Value::as_str)
                .map(|t| t.chars().take(MAX_TEXT).collect())
        };
        let defaults = entry.get("defaults")?;
        let number = |key: &str| defaults.get(key).and_then(Value::as_u64).unwrap_or(0);
        Some(Self {
            id: text("id")?,
            name: text("name")?,
            family: text("family")?,
            cpus: number("cpus"),
            memory_mib: number("memory-mib"),
            disk_gib: number("disk-gib"),
            tpm: defaults
                .get("tpm")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            cloud_image: entry.get("cloud_image").is_some_and(|c| !c.is_null()),
            cached: entry.get("cached").is_some_and(|c| !c.is_null()),
        })
    }

    fn windows(&self) -> bool {
        self.family == "windows"
    }
}

/// A download in progress, as `catalog.downloads` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadView {
    pub os: String,
    /// `checking`, `downloading`, `verifying`, `unpacking`, `done`, `failed` or
    /// `cancelled`.
    pub state: String,
    pub done: u64,
    pub total: Option<u64>,
    pub why: Option<String>,
}

impl DownloadView {
    fn from_json(entry: &Value) -> Option<Self> {
        let text = |key: &str| -> Option<String> {
            entry
                .get(key)
                .and_then(Value::as_str)
                .map(|t| t.chars().take(MAX_TEXT).collect())
        };
        Some(Self {
            os: text("os")?,
            state: text("state")?,
            done: entry.get("done").and_then(Value::as_u64).unwrap_or(0),
            total: entry.get("total").and_then(Value::as_u64),
            why: text("why"),
        })
    }

    /// Whether it is still going.
    pub fn running(&self) -> bool {
        matches!(
            self.state.as_str(),
            "checking" | "downloading" | "verifying" | "unpacking"
        )
    }

    fn sentence(&self) -> String {
        let mib = |bytes: u64| bytes / (1024 * 1024);
        match self.state.as_str() {
            "checking" => "Checking the publisher's checksums…".into(),
            "downloading" => match self.total {
                Some(total) => format!("Downloading: {} of {} MiB", mib(self.done), mib(total)),
                None => format!("Downloading: {} MiB", mib(self.done)),
            },
            "verifying" => "Verifying the image…".into(),
            "unpacking" => "Unpacking the image…".into(),
            "done" => "Downloaded and verified.".into(),
            "cancelled" => "The download was cancelled.".into(),
            _ => format!(
                "The download failed: {}",
                self.why.as_deref().unwrap_or("no reason given")
            ),
        }
    }

    fn fraction(&self) -> Option<f32> {
        match (self.state.as_str(), self.total) {
            ("downloading", Some(total)) if total > 0 => {
                #[allow(clippy::cast_precision_loss)]
                let fraction = self.done as f32 / total as f32;
                Some(fraction)
            }
            _ => None,
        }
    }
}

/// A password typed into the form: wiped when dropped, never printed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(pub Zeroizing<String>);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() { "\"\"" } else { "\"***\"" })
    }
}

/// The New Virtual Machine wizard.
#[derive(Debug, Clone, PartialEq)]
pub struct NewVmForm {
    pub mode: Mode,
    pub page: Page,
    pub catalog: Vec<CatalogOs>,
    /// Why the catalog couldn't be read, if it couldn't.
    pub catalog_error: Option<String>,
    pub search: String,
    /// The catalog OS chosen, by id; empty for one outside the catalog.
    pub os: String,
    pub name: String,
    pub folder: String,
    pub guest: String,
    pub memory_mib: String,
    pub cpus: String,
    pub disk_gib: String,
    pub source: Source,
    /// The installer image, or the disk image, by path on the host.
    pub image: String,
    /// A live ISO: no disk.
    pub no_disk: bool,
    pub tpm: bool,
    /// Give the VM a cloud-init seed: on for a catalog cloud image, asked for with a
    /// disk image.
    pub cloud_init: bool,
    /// Install Windows from the ISO without questions.
    pub unattended: bool,
    /// The account; blank is [`Self::default_user`].
    pub guest_user: String,
    /// The account name when none is given, as the backend reports it.
    pub default_user: String,
    /// Windows: the user's own password instead of a generated one.
    pub own_password: bool,
    pub password: Secret,
    /// Windows, Custom: the edition (blank: the catalog's), product key and Setup's
    /// language.
    pub edition: String,
    pub product_key: String,
    pub ui_language: String,
    /// Windows unattended: the ISO is Microsoft's evaluation media, which takes no
    /// product key.
    pub evaluation: bool,
    /// The host's virtio-win version, if it has one.
    pub virtio_win: Option<String>,
    /// Whether the host has swtpm (a TPM for Windows 11), and qemu-img (disks).
    pub swtpm: bool,
    pub qemu_img: bool,
    /// The machine versions this QEMU offers, newest first, as `host.info` lists them,
    /// and those it marks deprecated.
    pub machine_versions: Vec<String>,
    pub deprecated_machines: Vec<String>,
    /// Custom: the machine version chosen (the oldest QEMU the VM starts on); blank or
    /// the first of [`Self::machine_versions`] is this QEMU's newest.
    pub machine_version: String,
    /// The download of the chosen OS's image, as last read.
    pub download: Option<DownloadView>,
    request: Option<(String, Map<String, Value>)>,
    last_poll: Option<f64>,
    open: bool,
    /// The window can show file dialogs (the desktop app; not the web build).
    can_browse: bool,
    /// Browse was pressed: what the window is asked to pick.
    browse: Option<(PickFor, &'static str, Pick)>,
}

/// What the Browse button of the image field picks: an installer ISO.
const ISO_PICK: Pick = Pick::File {
    filter: "Disc images",
    extensions: &["iso", "img"],
};

/// What the Browse button of the image field picks: a disk image.
const DISK_PICK: Pick = Pick::File {
    filter: "Disk images",
    extensions: &["qcow2", "img", "raw"],
};

/// A path as pasted or typed, cleaned up: blanks around it, quotes a file manager or
/// a shell put around it, and a `file://` URI's prefix and percent-escapes, so a path
/// copied from a file manager works as well as one typed.
pub fn clean_path(text: &str) -> String {
    let mut path = text.trim();
    for quote in ['"', '\'', '`'] {
        if path.len() >= 2 && path.starts_with(quote) && path.ends_with(quote) {
            path = path.get(1..path.len() - 1).unwrap_or(path).trim();
        }
    }
    let Some(rest) = path.strip_prefix("file://") else {
        return path.to_owned();
    };
    // `file://host/path`: only the local host's, `file:///path` or `file://localhost/path`.
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let hex = |i: usize| bytes.get(i).and_then(|b| char::from(*b).to_digit(16));
        match (byte, hex(at + 1), hex(at + 2)) {
            (b'%', Some(high), Some(low)) => {
                decoded.push(u8::try_from(high * 16 + low).unwrap_or(b'?'));
                at += 3;
            }
            _ => {
                decoded.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8(decoded).unwrap_or_else(|_| rest.to_owned())
}

impl NewVmForm {
    /// The wizard, with the defaults from the backend's `host.info` and its catalog
    /// from `catalog.list`.
    pub fn new(info: Result<Value, String>, catalog: Result<Value, String>) -> Self {
        let info = info.unwrap_or(Value::Null);
        let text = |key: &str| -> String {
            info.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .chars()
                .take(MAX_TEXT)
                .collect()
        };
        let present = |key: &str| info.get(key).is_some_and(|v| !v.is_null());
        let versions = |key: &str| -> Vec<String> {
            info.get(key)
                .and_then(Value::as_array)
                .map(|listed| {
                    listed
                        .iter()
                        .take(MAX_MACHINES)
                        .filter_map(Value::as_str)
                        .filter(|version| {
                            version.len() <= 8
                                && version.chars().all(|c| c.is_ascii_digit() || c == '.')
                        })
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        let machine_versions = versions("machine_versions");
        let (oses, catalog_error) = match catalog {
            Ok(listed) => (
                listed
                    .get("oses")
                    .and_then(Value::as_array)
                    .map(|oses| {
                        oses.iter()
                            .take(MAX_OSES)
                            .filter_map(CatalogOs::from_json)
                            .collect()
                    })
                    .unwrap_or_default(),
                None,
            ),
            Err(why) => (Vec::new(), Some(why.chars().take(MAX_TEXT).collect())),
        };
        Self {
            mode: Mode::Typical,
            page: Page::Kind,
            catalog: oses,
            catalog_error,
            search: String::new(),
            os: String::new(),
            name: String::new(),
            folder: text("vm_folder"),
            guest: "linux".into(),
            memory_mib: "2048".into(),
            cpus: "2".into(),
            disk_gib: "64".into(),
            source: Source::Empty,
            image: String::new(),
            no_disk: false,
            tpm: false,
            cloud_init: false,
            unattended: false,
            guest_user: String::new(),
            default_user: text("guest_user"),
            own_password: false,
            password: Secret::default(),
            edition: String::new(),
            product_key: String::new(),
            evaluation: false,
            ui_language: String::new(),
            virtio_win: info
                .get("virtio_win")
                .and_then(|found| found.get("version"))
                .and_then(Value::as_str)
                .map(|version| version.chars().take(MAX_TEXT).collect()),
            swtpm: present("swtpm"),
            qemu_img: present("qemu_img"),
            machine_version: machine_versions.first().cloned().unwrap_or_default(),
            machine_versions,
            deprecated_machines: versions("deprecated_machines"),
            download: None,
            request: None,
            last_poll: None,
            open: true,
            can_browse: false,
            browse: None,
        }
    }

    /// Shows the form again, as it was: it found something to fix, or the backend
    /// refused it.
    pub fn reopen(&mut self) {
        self.open = true;
    }

    /// The catalog OS chosen, if one is.
    pub fn chosen(&self) -> Option<&CatalogOs> {
        self.catalog.iter().find(|os| os.id == self.os)
    }

    /// Chooses catalog OS `id` (empty: one outside the catalog), with its defaults.
    /// Lets the image and folder fields' Browse buttons ask the window for a file
    /// dialog (the desktop app has one; the web build doesn't).
    #[must_use]
    pub fn browsable(mut self, can: bool) -> Self {
        self.can_browse = can;
        self
    }

    /// What Browse asked the window to pick, once: what for, the dialog's title and
    /// the kind of path.
    pub fn take_browse(&mut self) -> Option<(PickFor, &'static str, Pick)> {
        self.browse.take()
    }

    /// The path a file dialog picked for `purpose`.
    pub fn picked(&mut self, purpose: PickFor, path: &str) {
        match purpose {
            PickFor::WizardImage => self.image = clean_path(path),
            PickFor::WizardFolder => self.folder = clean_path(path),
            PickFor::OpenBundle
            | PickFor::ShareFolder
            | PickFor::CdromImage
            | PickFor::DiskImage
            | PickFor::BarImage
            | PickFor::MoveFolder
            | PickFor::ExportFolder
            | PickFor::Package
            | PickFor::MoveInFolder
            | PickFor::ImportOvfSource
            | PickFor::ImportOvfFolder
            | PickFor::ImportSource
            | PickFor::ImportDestination
            | PickFor::Screenshot
            | PickFor::ScanFolder => {}
        }
    }

    pub fn choose(&mut self, id: &str) {
        let previous = self.chosen().map(|os| os.name.clone());
        self.os = id.to_owned();
        self.download = None;
        self.last_poll = None;
        let Some(os) = self.chosen().cloned() else {
            self.source = Source::Empty;
            self.cloud_init = false;
            self.unattended = false;
            return;
        };
        self.guest = os.family.clone();
        self.memory_mib = os.memory_mib.to_string();
        self.cpus = os.cpus.to_string();
        self.disk_gib = os.disk_gib.to_string();
        self.tpm = os.tpm;
        self.no_disk = false;
        self.source = if os.cloud_image {
            Source::CloudImage
        } else {
            Source::Installer
        };
        self.cloud_init = self.source == Source::CloudImage;
        self.unattended = os.windows();
        if self.name.trim().is_empty() || previous.as_deref() == Some(self.name.trim()) {
            self.name = os.name.clone();
        }
    }

    /// The pages this run of the wizard has: Hardware only in Custom.
    pub fn pages(&self) -> Vec<Page> {
        let mut pages = vec![Page::Kind, Page::System, Page::Source, Page::Account];
        if self.mode == Mode::Custom {
            pages.push(Page::Hardware);
        }
        pages.push(Page::Summary);
        pages
    }

    fn step(&mut self, by: isize) {
        let pages = self.pages();
        let at = pages.iter().position(|p| *p == self.page).unwrap_or(0);
        let next = at
            .saturating_add_signed(by)
            .min(pages.len().saturating_sub(1));
        if let Some(page) = pages.get(next) {
            self.page = *page;
        }
    }

    /// Goes to the next page, if this one is complete; else says what's missing.
    pub fn go_next(&mut self) -> Result<(), String> {
        self.check(self.page)?;
        self.step(1);
        Ok(())
    }

    pub fn back(&mut self) {
        self.step(-1);
    }

    /// What this computer lacks, said on the first page.
    pub fn host_notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if !self.qemu_img {
            notes.push("qemu-img isn't installed, so only VMs without a disk can be made. Install QEMU with craft-launcher.".to_owned());
        }
        if self.virtio_win.is_none() {
            notes.push("There's no virtio-win ISO, so Windows VMs get a SATA disk and an e1000e network adapter, and their guest tools can't be installed. Install virtio-win with craft-launcher.".to_owned());
        }
        if !self.swtpm {
            notes.push("swtpm isn't installed, so VMs get no TPM, and Windows 11 can't be installed. Install it with craft-launcher.".to_owned());
        }
        if let Some(why) = &self.catalog_error {
            notes.push(format!("The OS catalog couldn't be read: {why}"));
        }
        notes
    }

    /// Why cloud-init can't be chosen now, if it can't.
    pub fn cloud_init_blocker(&self) -> Option<&'static str> {
        if self.guest == "windows" {
            Some("cloud-init is for Linux and BSD guests, not Windows.")
        } else if !matches!(self.source, Source::DiskImage | Source::CloudImage) {
            Some("cloud-init sets up VMs made from a disk image, such as a Linux cloud image.")
        } else {
            None
        }
    }

    /// Whether the install is a Windows one vmcraft answers.
    fn windows_unattended(&self) -> bool {
        self.guest == "windows" && self.source == Source::Installer && self.unattended
    }

    /// Whether the Account page sets up an account.
    pub fn sets_up_account(&self) -> bool {
        self.windows_unattended() || (self.cloud_init && self.cloud_init_blocker().is_none())
    }

    /// For a Windows guest, the devices it gets and why.
    pub fn windows_note(&self) -> Option<String> {
        if self.guest != "windows" {
            return None;
        }
        Some(match &self.virtio_win {
            Some(version) if self.windows_unattended() => format!(
                "The VM gets a virtio disk and network adapter; Setup loads their drivers from virtio-win {version} by itself."
            ),
            Some(version) => format!(
                "The VM gets a virtio disk and network adapter, with virtio-win {version} in its tools drive: in Windows Setup, choose Load driver and pick the vioscsi folder to see the disk, then NetKVM for the network."
            ),
            None => "This computer has no virtio-win ISO, so the VM gets a SATA disk and an e1000e network adapter, which Windows has drivers for. Install virtio-win with craft-launcher for the faster virtio devices.".into(),
        })
    }

    /// Why page `page` can't be left yet, if it can't.
    pub fn check(&self, page: Page) -> Result<(), String> {
        match page {
            Page::Kind => Ok(()),
            Page::System => match self.chosen() {
                Some(os) if os.tpm && !self.swtpm => Err(format!(
                    "{} needs a TPM, which needs swtpm: install it with craft-launcher.",
                    os.name
                )),
                Some(_) => Ok(()),
                None if !self.os.is_empty() => Err("Choose an operating system.".into()),
                None => Ok(()),
            },
            Page::Source => match self.source {
                Source::CloudImage => {
                    let os = self.chosen().ok_or("Choose an operating system first.")?;
                    if !os.cached {
                        return Err(format!(
                            "Download {}'s image first, or install from an ISO.",
                            os.name
                        ));
                    }
                    Ok(())
                }
                Source::Installer if clean_path(&self.image).is_empty() => {
                    Err("Give the ISO's path on this computer.".into())
                }
                Source::DiskImage if clean_path(&self.image).is_empty() => {
                    Err("Give the disk image (a .qcow2 or .img file).".into())
                }
                _ if !self.qemu_img && !self.no_disk && self.disk_gib.trim() != "0" => Err(
                    "qemu-img isn't installed, so the VM can't have a disk: choose a live ISO without one.".into(),
                ),
                _ => Ok(()),
            },
            Page::Account => {
                if self.windows_unattended() && self.own_password && self.password.0.is_empty() {
                    return Err("Type the password, or let vmcraft make one.".into());
                }
                Ok(())
            }
            Page::Hardware => {
                self.numbers()?;
                Ok(())
            }
            Page::Summary => {
                if self.name.trim().is_empty() {
                    return Err("Give the VM a name.".into());
                }
                if self.folder.trim().is_empty() {
                    return Err("Choose the folder to put the VM in.".into());
                }
                Ok(())
            }
        }
    }

    fn numbers(&self) -> Result<(u64, u64, u64), String> {
        let number = |text: &str, what: &str| {
            text.trim()
                .parse::<u64>()
                .map_err(|_| format!("The {what} must be a whole number."))
        };
        Ok((
            number(&self.memory_mib, "memory (MiB)")?,
            number(&self.cpus, "number of processors")?,
            number(&self.disk_gib, "disk size (GiB)")?,
        ))
    }

    /// What Create runs, or why it can't run yet.
    pub fn accept(&self) -> Result<Outcome, String> {
        for page in self.pages() {
            self.check(page)?;
        }
        let (memory, cpus, disk) = self.numbers()?;
        let image = clean_path(&self.image);
        let image = image.as_str();
        let mut arguments = Map::new();
        arguments.insert("name".into(), json!(self.name.trim()));
        arguments.insert("folder".into(), json!(self.folder.trim()));
        match self.chosen() {
            Some(os) => {
                arguments.insert("os".into(), json!(os.id));
            }
            None => {
                arguments.insert("guest".into(), json!(self.guest));
            }
        }
        arguments.insert("memory-mib".into(), json!(memory));
        arguments.insert("cpus".into(), json!(cpus));
        let no_disk = self.no_disk && self.source == Source::Installer && self.guest != "windows";
        arguments.insert("disk-gib".into(), json!(if no_disk { 0 } else { disk }));
        if self.tpm {
            arguments.insert("tpm".into(), json!(true));
        }
        if let Some(version) = self.older_machine() {
            arguments.insert("machine-version".into(), json!(version));
        }
        match self.source {
            Source::CloudImage | Source::Empty => {}
            Source::Installer => {
                arguments.insert("iso".into(), json!(image));
            }
            Source::DiskImage => {
                arguments.insert("disk-image".into(), json!(image));
            }
        }
        let user = self.guest_user.trim();
        let cloud_init = self.cloud_init && self.cloud_init_blocker().is_none();
        if self.chosen().is_some_and(|os| os.cloud_image) || cloud_init {
            // Said either way, since a catalog image turns it on by default.
            arguments.insert("cloud-init".into(), json!(cloud_init));
        }
        if self.guest == "windows" && self.source == Source::Installer {
            arguments.insert("unattended".into(), json!(self.unattended));
        }
        if self.sets_up_account() && !user.is_empty() {
            arguments.insert("guest-user".into(), json!(user));
        }
        if self.windows_unattended() {
            if self.own_password {
                arguments.insert("password".into(), json!(self.password.0.as_str()));
            }
            if self.evaluation {
                arguments.insert("evaluation".into(), json!(true));
            }
            if self.mode == Mode::Custom {
                // Evaluation media take no key.
                let key = if self.evaluation {
                    String::new()
                } else {
                    self.product_key.clone()
                };
                for (key, value) in [
                    ("edition", &self.edition),
                    ("product-key", &key),
                    ("ui-language", &self.ui_language),
                ] {
                    if !value.trim().is_empty() {
                        arguments.insert(key.into(), json!(value.trim()));
                    }
                }
            }
        }
        Ok(Outcome::Run {
            id: "vm.create".into(),
            arguments,
        })
    }

    /// Custom: the machine version chosen when it isn't this QEMU's newest.
    pub fn older_machine(&self) -> Option<&str> {
        let newest = self.machine_versions.first()?;
        (self.mode == Mode::Custom
            && !self.machine_version.is_empty()
            && self.machine_version != *newest
            && self.machine_versions.contains(&self.machine_version))
        .then_some(self.machine_version.as_str())
    }

    /// What the Compatibility choice says for machine version `version`.
    pub fn machine_words(&self, version: &str) -> String {
        if self
            .machine_versions
            .first()
            .is_some_and(|newest| newest == version)
        {
            format!("QEMU {version} and newer (this computer's)")
        } else if self.deprecated_machines.iter().any(|old| old == version) {
            format!("QEMU {version} and newer (deprecated by this QEMU)")
        } else {
            format!("QEMU {version} and newer")
        }
    }

    /// What will happen, for the Summary page.
    pub fn summary(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let system = match self.chosen() {
            Some(os) => os.name.clone(),
            None => GUESTS
                .iter()
                .find(|(value, _)| *value == self.guest)
                .map_or("Other", |(_, label)| label)
                .to_owned(),
        };
        lines.push(format!("Operating system: {system}"));
        lines.push(match self.source {
            Source::CloudImage => {
                "Starts from the downloaded cloud image, copied into the VM: already installed, so no installer runs.".into()
            }
            Source::Installer if self.no_disk && self.guest != "windows" => {
                format!("Boots {} with no disk.", clean_path(&self.image))
            }
            Source::Installer => format!("Boots {} in the CD/DVD drive.", clean_path(&self.image)),
            Source::Empty => "Starts with an empty disk.".into(),
            Source::DiskImage => format!("Starts from a copy of {}.", clean_path(&self.image)),
        });
        let user = if self.guest_user.trim().is_empty() {
            self.default_user.as_str()
        } else {
            self.guest_user.trim()
        };
        if self.windows_unattended() {
            lines.push(format!(
                "Windows installs by itself: the account {user} with {}, this computer's language and time zone, then the guest tools and Remote Desktop at the first logon.",
                if self.own_password {
                    "your password"
                } else {
                    "a new password kept in your keyring"
                }
            ));
        } else if self.cloud_init && self.cloud_init_blocker().is_none() {
            lines.push(format!(
                "cloud-init sets up the account {user} for your vmcraft SSH key{}.",
                if self.source == Source::CloudImage {
                    ", and the guest tools at the first boot"
                } else {
                    ""
                }
            ));
        }
        lines.push(format!(
            "{} MiB of memory, {} processors{}{}.",
            self.memory_mib.trim(),
            self.cpus.trim(),
            if self.no_disk && self.source == Source::Installer && self.guest != "windows" {
                String::new()
            } else {
                format!(", a {} GiB disk", self.disk_gib.trim())
            },
            if self.tpm { ", a TPM" } else { "" }
        ));
        if let Some(version) = self.older_machine() {
            lines.push(format!(
                "Machine version {version}: the VM starts on QEMU {version} and newer."
            ));
        }
        if let Some(note) = self.windows_note() {
            lines.push(note);
        }
        lines
    }

    /// A backend command the form wants run, once: the app runs it and hands the
    /// answer to [`Self::answer`].
    pub fn take_request(&mut self) -> Option<(String, Map<String, Value>)> {
        self.request.take()
    }

    /// The backend's answer to the form's request `id`.
    pub fn answer(&mut self, id: &str, answer: Result<Value, String>) {
        let answer = match answer {
            Ok(answer) => answer,
            Err(why) => {
                if id != "catalog.downloads" {
                    self.download = Some(DownloadView {
                        os: self.os.clone(),
                        state: "failed".into(),
                        done: 0,
                        total: None,
                        why: Some(why.chars().take(MAX_TEXT).collect()),
                    });
                }
                return;
            }
        };
        let found = match id {
            "catalog.download" | "catalog.cancel-download" => DownloadView::from_json(&answer),
            "catalog.downloads" => {
                answer
                    .get("downloads")
                    .and_then(Value::as_array)
                    .and_then(|all| {
                        all.iter()
                            .filter_map(DownloadView::from_json)
                            .find(|d| d.os == self.os)
                    })
            }
            _ => None,
        };
        if let Some(found) = found.filter(|d| d.os == self.os) {
            if found.state == "done" {
                let os = self.os.clone();
                if let Some(entry) = self.catalog.iter_mut().find(|e| e.id == os) {
                    entry.cached = true;
                }
            }
            self.download = Some(found);
        }
    }

    fn ask(&mut self, id: &str) {
        let mut arguments = Map::new();
        arguments.insert("os".into(), json!(self.os));
        if id == "catalog.downloads" {
            arguments.clear();
        }
        self.request = Some((id.to_owned(), arguments));
    }

    /// Whether the chosen OS's image is to be downloaded, and should be watched.
    fn watching(&self) -> bool {
        self.page == Page::Source
            && self.source == Source::CloudImage
            && self.chosen().is_some_and(|os| !os.cached)
            && self.download.as_ref().is_none_or(DownloadView::running)
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        // While an image downloads, read its progress every second.
        if self.watching() && self.request.is_none() {
            let now = ui.input(|i| i.time);
            if self.last_poll.is_none_or(|then| now - then >= POLL_EVERY) {
                self.last_poll = Some(now);
                self.ask("catalog.downloads");
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(POLL_EVERY));
        }
        let last = self.page == Page::Summary;
        let first = self.page == Page::Kind;
        let mut buttons = Vec::new();
        if !first {
            buttons.push(FooterButton::new("Back", DialogRole::Other));
        }
        buttons.push(FooterButton::new(
            if last { "Create" } else { "Next" },
            DialogRole::Accept,
        ));
        buttons.push(FooterButton::new("Cancel", DialogRole::Cancel));
        let mut open = self.open;
        let heading = match self.page {
            Page::Kind => "Kind of setup",
            Page::System => "Operating system",
            Page::Source => "Install from",
            Page::Account => "Account",
            Page::Hardware => "Hardware",
            Page::Summary => "Summary",
        };
        let pages = self.pages();
        let step = format!(
            "Step {} of {}",
            pages.iter().position(|p| *p == self.page).unwrap_or(0) + 1,
            pages.len()
        );
        // One title for every page: the dialog stays the same window as pages change.
        let shown = Dialog::new("New Virtual Machine")
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons(buttons)
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    // The page's title and step in a white band, as the mockup's wizard.
                    egui::Frame::new()
                        .fill(egui::Color32::WHITE)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_min_width(WIZARD_BAND);
                            Text::new(heading).role(TypeRole::Title).show(ui);
                            Text::new(step.clone()).shade(Shade::Muted).show(ui);
                        });
                    match self.page {
                        Page::Kind => self.kind_page(ui),
                        Page::System => self.system_page(ui),
                        Page::Source => self.source_page(ui),
                        Page::Account => self.account_page(ui),
                        Page::Hardware => self.hardware_page(ui),
                        Page::Summary => self.summary_page(ui),
                    }
                });
            });
        self.open = open;
        let back = usize::from(!first);
        match (shown.output.picked, shown.output.closed) {
            // Picking a footer button closes the dialog: Back and Next keep it open.
            (Some(0), _) if !first => {
                self.back();
                self.open = true;
                None
            }
            (Some(at), _) if at == back => {
                if last {
                    Some(self.accept())
                } else {
                    self.open = true;
                    self.go_next().err().map(Err)
                }
            }
            (Some(_), _) | (_, Some(_)) => Some(Ok(Outcome::Closed)),
            _ => None,
        }
    }

    fn kind_page(&mut self, ui: &mut Ui) {
        RadioGroup::new("Kind of setup", Bind::bound(&mut self.mode)).show(ui, |ui, _| {
            Radio::new(Mode::Typical)
                .label("Typical")
                .detail("The operating system's recommended memory, processors and disk.")
                .show(ui);
            Radio::new(Mode::Custom)
                .label("Custom")
                .detail("Choose the hardware too, and for Windows the edition and product key.")
                .show(ui);
        });
        for note in self.host_notes() {
            Text::new(note).shade(Shade::Faint).show(ui);
        }
    }

    fn system_page(&mut self, ui: &mut Ui) {
        TextField::search("Search", Bind::bound(&mut self.search))
            .placeholder("Debian, Windows 11, FreeBSD…")
            .show(ui);
        let query = self.search.trim().to_lowercase();
        let mut picked = self.os.clone();
        RadioGroup::new("Operating system", Bind::bound(&mut picked)).show(ui, |ui, _| {
            for (family, heading) in GUESTS {
                let matching: Vec<&CatalogOs> = self
                    .catalog
                    .iter()
                    .filter(|os| os.family == family)
                    .filter(|os| {
                        query.is_empty()
                            || os.name.to_lowercase().contains(&query)
                            || os.id.contains(&query)
                    })
                    .collect();
                if matching.is_empty() {
                    continue;
                }
                Text::new(heading).role(TypeRole::Label).show(ui);
                for os in matching {
                    Radio::new(os.id.clone())
                        .label(os.name.clone())
                        .detail(if os.cloud_image {
                            if os.cached {
                                "Cloud image downloaded, or an ISO"
                            } else {
                                "Cloud image (downloaded here), or an ISO"
                            }
                        } else {
                            "From an ISO on this computer"
                        })
                        .show(ui);
                }
            }
            Text::new("Not in the list").role(TypeRole::Label).show(ui);
            Radio::new(String::new())
                .label("Another operating system")
                .show(ui);
        });
        if picked != self.os {
            self.choose(&picked);
        }
        if self.os.is_empty() {
            RadioGroup::new("Guest operating system", Bind::bound(&mut self.guest)).show(
                ui,
                |ui, _| {
                    for (value, label) in GUESTS {
                        Radio::new(value.to_owned()).label(label).show(ui);
                    }
                },
            );
        }
        if let Some(os) = self.chosen()
            && os.tpm
            && !self.swtpm
        {
            Text::new(format!(
                "{} needs a TPM, and this computer has no swtpm to give it one.",
                os.name
            ))
            .shade(Shade::Faint)
            .show(ui);
        }
    }

    fn source_page(&mut self, ui: &mut Ui) {
        let chosen = self.chosen().cloned();
        RadioGroup::new("Install from", Bind::bound(&mut self.source)).show(ui, |ui, _| {
            match &chosen {
                Some(os) => {
                    if os.cloud_image {
                        Radio::new(Source::CloudImage)
                            .label("The ready-made cloud image (no installer)")
                            .detail("Already installed by the publisher, so it starts in seconds: cloud-init sets up your account at the first boot, and the guest tools. Downloaded and verified.")
                            .show(ui);
                    }
                    Radio::new(Source::Installer)
                        .label(if os.windows() {
                            "A Windows ISO on this computer"
                        } else {
                            "A live or installer ISO on this computer"
                        })
                        .detail(if os.windows() {
                            "vmcraft never downloads Windows: bring your own ISO."
                        } else {
                            "Booted from the CD/DVD drive; you install with its own installer."
                        })
                        .show(ui);
                }
                None => {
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
                }
            }
        });
        match self.source {
            Source::CloudImage => self.download_part(ui, chosen.as_ref()),
            Source::Installer | Source::DiskImage => {
                let (label, title, pick, placeholder) = if self.source == Source::Installer {
                    (
                        "ISO image",
                        "Choose an ISO Image",
                        ISO_PICK,
                        "/home/me/Downloads/installer.iso",
                    )
                } else {
                    (
                        "Disk image",
                        "Choose a Disk Image",
                        DISK_PICK,
                        "/home/me/Downloads/disk.qcow2",
                    )
                };
                let can_browse = self.can_browse;
                let shown = Field::new(label)
                    .help(Help::Text("Browse for it, or paste its path.".into()))
                    .show(ui, |ui, _| {
                        let mut row = PathRow::new(label, Bind::bound(&mut self.image))
                            .placeholder(placeholder);
                        if !can_browse {
                            row = row.browse_reason(
                                "This window can't show file dialogs: type the path.",
                            );
                        }
                        row.show(ui)
                    });
                if shown.inner.is_some_and(|row| row.browse) {
                    self.browse = Some((PickFor::WizardImage, title, pick));
                }
            }
            Source::Empty => {}
        }
        if self.source == Source::Installer && self.guest != "windows" {
            Checkbox::new(Bind::bound(&mut self.no_disk))
                .label("A live ISO: no disk")
                .show(ui);
        }
        if self.guest == "windows" && self.source == Source::Installer {
            Checkbox::new(Bind::bound(&mut self.unattended))
                .label("Install Windows by itself (unattended)")
                .show(ui);
            if self.unattended {
                Checkbox::new(Bind::bound(&mut self.evaluation))
                    .label("Microsoft's evaluation ISO (takes no product key)")
                    .show(ui);
            }
        }
        if let Some(note) = self.windows_note() {
            Text::new(note).shade(Shade::Faint).show(ui);
        }
    }

    fn download_part(&mut self, ui: &mut Ui, os: Option<&CatalogOs>) {
        let Some(os) = os else {
            return;
        };
        if os.cached {
            Text::new(format!("{}'s image is downloaded and verified.", os.name))
                .shade(Shade::Faint)
                .show(ui);
            return;
        }
        match self.download.clone() {
            Some(download) if download.running() => {
                match download.fraction() {
                    Some(fraction) => Progress::new(fraction).show(ui),
                    None => Progress::indeterminate().show(ui),
                };
                Text::new(download.sentence()).show(ui);
                if Button::new("Cancel Download").show(ui).clicked() {
                    self.ask("catalog.cancel-download");
                }
            }
            other => {
                if let Some(download) = other {
                    Text::new(download.sentence()).shade(Shade::Faint).show(ui);
                }
                Text::new(format!(
                    "{}'s image isn't downloaded yet. It comes from the publisher's own site and is checked against their published checksums.",
                    os.name
                ))
                .shade(Shade::Faint)
                .show(ui);
                if Button::new("Download").show(ui).clicked() {
                    self.ask("catalog.download");
                }
            }
        }
    }

    fn account_page(&mut self, ui: &mut Ui) {
        let default_user = if self.default_user.is_empty() {
            "your user name".to_owned()
        } else {
            self.default_user.clone()
        };
        if self.cloud_init_blocker().is_none() && self.source == Source::DiskImage {
            Checkbox::new(Bind::bound(&mut self.cloud_init))
                .label("Set up with cloud-init: an account your vmcraft SSH key logs in to, for Connect Now")
                .show(ui);
        }
        if self.source == Source::CloudImage {
            Checkbox::new(Bind::bound(&mut self.cloud_init))
                .label("Set up with cloud-init (an account, your SSH key, the guest tools)")
                .show(ui);
        }
        if !self.sets_up_account() {
            Text::new("No account is set up here: you make one while installing.")
                .shade(Shade::Faint)
                .show(ui);
            return;
        }
        TextField::new("Account name", Bind::bound(&mut self.guest_user))
            .placeholder(default_user)
            .show(ui);
        if self.windows_unattended() {
            RadioGroup::new("Password", Bind::bound(&mut self.own_password)).show(ui, |ui, _| {
                Radio::new(false)
                    .label("Make one for me")
                    .detail("Kept in your keyring; Show Windows Password gives it.")
                    .show(ui);
                Radio::new(true).label("Use my own").show(ui);
            });
            if self.own_password {
                TextField::new("Password", Bind::bound(&mut self.password.0))
                    .masked()
                    .show(ui);
            }
            if self.mode == Mode::Custom {
                TextField::new("Edition", Bind::bound(&mut self.edition))
                    .placeholder("As the ISO names it, such as Windows 11 Pro")
                    .show(ui);
                if !self.evaluation {
                    TextField::new("Product key", Bind::bound(&mut self.product_key))
                        .placeholder("Blank: installs without activating")
                        .show(ui);
                }
                TextField::new("Setup language", Bind::bound(&mut self.ui_language))
                    .placeholder("en-US")
                    .show(ui);
            }
        } else {
            Text::new("Your vmcraft SSH key logs in to it; Connect Now uses it. For the console, vmcraft makes a password and offers it once on the VM's page, to copy into your password manager.")
                .shade(Shade::Faint)
                .show(ui);
        }
    }

    fn hardware_page(&mut self, ui: &mut Ui) {
        let memory = self
            .memory_mib
            .trim()
            .parse::<u64>()
            .map(crate::hardware::memory_words)
            .unwrap_or_else(|_| "a number of MiB".into());
        Field::new("Memory (MiB)")
            .help(Help::Text(
                format!("System memory for the VM: {memory}. 1024 MiB is 1 GiB.").into(),
            ))
            .show(ui, |ui, _| {
                TextField::new("Memory (MiB)", Bind::bound(&mut self.memory_mib)).show(ui)
            });
        Field::new("Processors")
            .help(Help::Text("Virtual CPUs the VM gets.".into()))
            .show(ui, |ui, _| {
                TextField::new("Processors", Bind::bound(&mut self.cpus)).show(ui)
            });
        Field::new("Hard disk (GiB)")
            .help(Help::Text(
                "The size of the VM's disk. It takes room on this computer only as the guest fills it."
                    .into(),
            ))
            .show(ui, |ui, _| {
                TextField::new("Hard disk (GiB)", Bind::bound(&mut self.disk_gib)).show(ui)
            });
        if self.swtpm {
            Checkbox::new(Bind::bound(&mut self.tpm))
                .label("TPM 2.0 (Windows 11 needs one)")
                .show(ui);
        }
        if self.machine_versions.len() > 1 {
            let entries: Vec<Entry<String>> = self
                .machine_versions
                .iter()
                .map(|version| Entry::new(version.clone(), self.machine_words(version)))
                .collect();
            Field::new("Compatibility")
                .help(Help::Text(
                    "The oldest QEMU the VM will start on. A newer QEMU runs older VMs, never the reverse: choose an older version to keep the VM usable on computers with an older QEMU. Clipboard sharing with Suspend needs 10.1 or newer."
                        .into(),
                ))
                .show(ui, |ui, _| {
                    Select::new("Compatibility", Bind::bound(&mut self.machine_version), &entries)
                        .show(ui)
                });
        }
    }

    fn summary_page(&mut self, ui: &mut Ui) {
        Field::new("Name").show(ui, |ui, _| {
            TextField::new("Name", Bind::bound(&mut self.name))
                .placeholder("Debian 12, Windows 11 and so on")
                .show(ui)
        });
        let can_browse = self.can_browse;
        let shown = Field::new("Folder")
            .help(Help::Text(
                "The VM's own folder is made in this one.".into(),
            ))
            .show(ui, |ui, _| {
                let mut row = PathRow::new("Folder", Bind::bound(&mut self.folder));
                if !can_browse {
                    row = row.browse_reason("This window can't show file dialogs: type the path.");
                }
                row.show(ui)
            });
        if shown.inner.is_some_and(|row| row.browse) {
            self.browse = Some((PickFor::WizardFolder, "Folder for the VM", Pick::Folder));
        }
        for line in self.summary() {
            Text::new(line).show(ui);
        }
    }
}

#[cfg(test)]
mod tests;
