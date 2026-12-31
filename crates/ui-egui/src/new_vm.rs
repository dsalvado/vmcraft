//! New Virtual Machine: a wizard for `vm.create`, Typical or Custom, laid out page by page
//! as the behaviour notes describe the reference wizard (UI.12, `docs/behaviour/
//! new-vm-wizard.md`), in vmcraft's own words and look.
//!
//! Typical: **Welcome** (Typical or Custom), **Install from** (an ISO, a ready-made cloud
//! image, or later), **Operating system** (a family, then a version from the catalog),
//! **Account** (for a cloud image or an unattended Windows install), **Name and
//! location**, **Disk size**, **Ready**. Custom adds **Compatibility** after Welcome
//! (when this QEMU offers older machine versions), then **Processors**, **Memory**,
//! **Resource isolation**, **Network**, **Disk type**, **Disk** (new, a copy of an
//! existing image, or none) and **Disk file**. Typical always makes a Regular VM.
//!
//! What this computer lacks is said up front: no qemu-img, no virtio-win, no swtpm.
//! The defaults (the folder, the account name, this computer's processors and memory)
//! come from the backend's `host.info`, since a web build can't see the host's. The
//! form never calls the backend itself: it asks the app to
//! ([`NewVmForm::take_request`]) and is given the answer ([`NewVmForm::answer`]).

use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use crate::backend::{Pick, PickFor};
use crate::dialogs::Outcome;

mod pages;

/// The longest text kept from the backend.
const MAX_TEXT: usize = 500;
/// The most machine versions the Compatibility choice lists.
const MAX_MACHINES: usize = 64;

/// The most catalog entries kept from the backend.
const MAX_OSES: usize = 500;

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
    Welcome,
    Compatibility,
    Install,
    System,
    Account,
    Name,
    Processors,
    Memory,
    Isolation,
    Network,
    DiskType,
    Disk,
    Capacity,
    DiskFile,
    Ready,
}

impl Page {
    /// The page's title and the question it asks, for the band over it.
    pub fn heading(self) -> (&'static str, &'static str) {
        match self {
            Self::Welcome => ("New Virtual Machine", "What kind of setup do you want?"),
            Self::Compatibility => (
                "Compatibility",
                "Which QEMU versions should this VM start on?",
            ),
            Self::Install => (
                "Installing the Operating System",
                "A VM needs an operating system, as any computer does. Where does it come from?",
            ),
            Self::System => (
                "Operating System",
                "Which operating system will this VM run?",
            ),
            Self::Account => ("Account", "Who signs in to the new system?"),
            Self::Name => (
                "Name and Location",
                "What should the VM be called, and where should it be kept?",
            ),
            Self::Processors => ("Processors", "How many processors should this VM have?"),
            Self::Memory => ("Memory", "How much memory should this VM have?"),
            Self::Isolation => (
                "Resource Isolation",
                "How should this VM share this computer?",
            ),
            Self::Network => ("Network", "How should this VM connect to a network?"),
            Self::DiskType => ("Disk Type", "How should the disk connect to the VM?"),
            Self::Disk => ("Disk", "Which disk should this VM start with?"),
            Self::Capacity => ("Disk Size", "How large should the disk be?"),
            Self::DiskFile => ("Disk File", "Where will the disk be kept?"),
            Self::Ready => (
                "Ready to Create",
                "Check the settings, then choose Finish to make the VM.",
            ),
        }
    }
}

/// Where the operating system comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// The catalog OS's cloud image, downloaded here: already installed.
    CloudImage,
    /// An ISO on this computer in the CD/DVD drive.
    Installer,
    /// Nothing yet: the OS is installed later.
    Empty,
}

/// The VM's first disk (Custom's Disk page; a live ISO's "no disk" in Typical).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiskChoice {
    /// A new, empty disk.
    New,
    /// A copy of a disk image on this computer, such as a Linux cloud image.
    Existing,
    /// No disk, for a live ISO.
    None,
}

/// The network kinds of the Network page, with their words: what the adapter joins.
/// The longest network name `network.create` takes.
const NETWORK_NAME_MAX: usize = 32;
/// The shared NAT network Set Up This Computer makes (UI.19).
const SHARED_NAT: &str = "shared-nat";
/// The longest adapter name Linux gives (and `network.create` takes).
const ADAPTER_NAME_MAX: usize = 15;

pub const NETWORK_KINDS: [(&str, &str, &str); 5] = [
    (
        "bridged",
        "Bridged",
        "The VM joins your network as a computer of its own, with an address of its own there.",
    ),
    (
        "nat",
        "NAT (recommended)",
        "The VM shares this computer's connection and address. Nothing outside reaches it unless you forward a port.",
    ),
    (
        "host-only",
        "Host-only",
        "The VM and this computer reach each other on a network of their own, with no way out.",
    ),
    (
        "private",
        "Private",
        "Only the VMs on the same private network reach each other.",
    ),
    (
        "none",
        "No network connection",
        "The VM gets an adapter that isn't connected; connect it later in Settings.",
    ),
];

/// The disk buses of the Disk Type page: value, name and what each gives.
pub const DISK_BUSES: [(&str, &str, &str); 4] = [
    (
        "virtio-scsi",
        "VirtIO SCSI",
        "Fast; tells the guest it's on an SSD and frees the room the guest deletes.",
    ),
    (
        "virtio-blk",
        "VirtIO block",
        "The fastest for heavy disk work, but can't tell the guest it's on an SSD.",
    ),
    (
        "nvme",
        "NVMe",
        "An NVMe drive, which current systems have drivers for.",
    ),
    (
        "sata",
        "SATA",
        "Every system has drivers for it; the slowest of the four.",
    ),
];

/// A network of this host, as `network.list` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkView {
    pub name: String,
    /// `nat`, `host-only`, `private` or `bridged`.
    pub mode: String,
}

/// One of this computer's network adapters, as `host.adapters` lists it (UI.18).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterView {
    pub name: String,
    /// Why it can't carry bridged VMs (Wi-Fi, not Ethernet), if it can't.
    pub problem: Option<String>,
    /// It has the default route: the one people mean by "my network".
    pub default_route: bool,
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
    /// The least memory it runs in, from the catalog; 0 when not said.
    pub min_memory_mib: u64,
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
            min_memory_mib: entry
                .get("min_memory_mib")
                .and_then(Value::as_u64)
                .unwrap_or(0),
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
    /// The processors in all: [`Self::sockets`] × [`Self::cores`] once Processors is
    /// visited.
    pub cpus: String,
    /// Custom's Processors page: virtual processors (sockets) and cores in each.
    pub sockets: String,
    pub cores: String,
    pub disk_gib: String,
    pub source: Source,
    /// The installer ISO, by path on the host.
    pub image: String,
    /// The first disk: new, a copy of [`Self::disk_image`], or none.
    pub disk: DiskChoice,
    pub disk_image: String,
    /// Reserve the new disk's whole size now.
    pub allocate: bool,
    /// Custom: the first disk's bus (`virtio-scsi` and so on); blank is the engine's
    /// default for the guest.
    pub disk_bus: String,
    /// Custom's Network page: a kind of [`NETWORK_KINDS`], and for every kind but `none`
    /// the network by name (blank with `nat`: the VM's own NAT).
    pub network_kind: String,
    pub network: String,
    /// This host's networks, once `network.list` answered.
    pub networks: Option<Vec<NetworkView>>,
    pub networks_error: Option<String>,
    /// Bridged with no bridged network yet: this computer's adapters, once
    /// `host.adapters` answered, and the one the new network goes on (UI.18).
    pub adapters: Option<Vec<AdapterView>>,
    pub adapters_error: Option<String>,
    pub bridge_adapter: String,
    /// Whether VMs on a shared NAT network reach outside this computer, once
    /// `host.setup-status` answered: the helper runs and says no other firewall drops
    /// what they send out. A shared NAT network is the default only then (PERF.7).
    pub nat_open: Option<bool>,
    /// The shared NAT default was applied (once, so a choice of the VM's own NAT stays).
    pub nat_defaulted: bool,
    /// This computer's logical processors (0 when unknown) and memory.
    pub threads: u64,
    pub host_memory_mib: Option<u64>,
    /// Customize Hardware was chosen: once made, the VM's Settings open.
    pub customize: bool,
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
    /// How the VM shares this computer: `regular` or `isolated` (M8.11).
    pub sharing: String,
    /// What Isolated gives a VM of these processors and memory here, from
    /// `host.isolation-fit`, and for which (processors, memory) it was asked.
    pub fit: Option<IsolationFit>,
    fit_for: Option<(u64, u64)>,
}

/// One isolation setting in the wizard's preview: given (or a note), or not here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FitRow {
    pub item: String,
    /// `ok`, `note`, `off` or `blocks`.
    pub state: String,
    pub detail: String,
}

impl FitRow {
    /// Whether the VM gets the setting here.
    pub fn given(&self) -> bool {
        matches!(self.state.as_str(), "ok" | "note")
    }
}

/// What Isolated gives a new VM on this computer (`host.isolation-fit`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IsolationFit {
    /// `isolated`, `partially-isolated` or `regular` (nothing can be given here).
    pub preset: String,
    pub label: String,
    pub rows: Vec<FitRow>,
    pub cores_total: u64,
    pub cores_vm: u64,
    pub emulator_core: bool,
    pub cores_left: u64,
    /// The backend couldn't say.
    pub error: Option<String>,
}

impl IsolationFit {
    fn from_json(answer: &Value) -> Self {
        let text = |value: &Value, key: &str| -> String {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .chars()
                .take(MAX_TEXT)
                .collect()
        };
        let number = |key: &str| answer.get(key).and_then(Value::as_u64).unwrap_or(0);
        Self {
            preset: text(answer, "preset"),
            label: text(answer, "label"),
            rows: answer
                .get("rows")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .take(16)
                        .map(|row| FitRow {
                            item: text(row, "item"),
                            state: text(row, "state"),
                            detail: text(row, "detail"),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            cores_total: number("cores_total").min(4096),
            cores_vm: number("cores_vm").min(4096),
            emulator_core: answer.get("emulator_core").and_then(Value::as_bool) == Some(true),
            cores_left: number("cores_left").min(4096),
            error: None,
        }
    }

    /// Whether this computer lacks some of Isolated's settings.
    pub fn partial(&self) -> bool {
        self.preset != "isolated"
    }

    /// The cores the VM would hold, QEMU's included.
    fn held(&self) -> u64 {
        self.cores_vm + u64::from(self.emulator_core)
    }

    /// What Isolated costs here, for its card.
    pub fn cost(&self) -> String {
        if self.cores_vm > 0 {
            format!(
                "Holds {} of this computer's {} cores and all its memory while it runs, used or not; other isolated VMs wait for what's left.",
                self.held(),
                self.cores_total
            )
        } else {
            "Holds all its memory while it runs, used or not.".to_owned()
        }
    }

    /// What remains for the rest of the computer, under the core bar.
    pub fn remain(&self) -> String {
        if self.cores_vm > 0 {
            format!(
                "{} of {} cores remain for this computer and other VMs",
                self.cores_left, self.cores_total
            )
        } else {
            format!("All {} cores stay shared", self.cores_total)
        }
    }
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
            page: Page::Welcome,
            catalog: oses,
            catalog_error,
            search: String::new(),
            os: String::new(),
            name: String::new(),
            folder: text("vm_folder"),
            guest: "linux".into(),
            memory_mib: "2048".into(),
            cpus: "2".into(),
            sockets: "1".into(),
            cores: "2".into(),
            disk_gib: "64".into(),
            source: Source::Empty,
            image: String::new(),
            disk: DiskChoice::New,
            disk_image: String::new(),
            allocate: false,
            disk_bus: String::new(),
            network_kind: "nat".into(),
            network: String::new(),
            networks: None,
            networks_error: None,
            adapters: None,
            adapters_error: None,
            bridge_adapter: String::new(),
            nat_open: None,
            nat_defaulted: false,
            threads: info
                .get("threads")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(4096),
            host_memory_mib: info.get("memory_mib").and_then(Value::as_u64),
            customize: false,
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
            sharing: "regular".into(),
            fit: None,
            fit_for: None,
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
            PickFor::WizardImage if self.page == Page::Disk => self.disk_image = clean_path(path),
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
            | PickFor::ScanFolder
            | PickFor::ImageFolder
            | PickFor::BackupFolder
            | PickFor::VirtioWinIso => {}
        }
    }

    pub fn choose(&mut self, id: &str) {
        let previous = self.chosen().map(|os| os.name.clone());
        self.os = id.to_owned();
        self.download = None;
        self.last_poll = None;
        let Some(os) = self.chosen().cloned() else {
            if self.source == Source::CloudImage {
                self.source = Source::Empty;
            }
            self.cloud_init = false;
            self.unattended = false;
            return;
        };
        self.guest = os.family.clone();
        self.memory_mib = os.memory_mib.to_string();
        self.cpus = os.cpus.to_string();
        self.sockets = "1".into();
        self.cores = os.cpus.to_string();
        self.disk_gib = os.disk_gib.to_string();
        self.tpm = os.tpm;
        // The Install page's choice stays where this OS has it; a cloud image is the
        // way in for one that has one and was given no ISO.
        if !os.cloud_image && self.source == Source::CloudImage {
            self.source = Source::Installer;
        }
        if os.windows() && self.disk == DiskChoice::None {
            self.disk = DiskChoice::New;
        }
        self.cloud_init = self.source == Source::CloudImage;
        self.unattended = os.windows();
        if self.name.trim().is_empty() || previous.as_deref() == Some(self.name.trim()) {
            self.name = os.name.clone();
        }
    }

    /// The pages this run of the wizard has: Custom's hardware pages only in Custom,
    /// the disk's only with a disk.
    pub fn pages(&self) -> Vec<Page> {
        let custom = self.mode == Mode::Custom;
        let mut pages = vec![Page::Welcome];
        if custom && self.machine_versions.len() > 1 {
            pages.push(Page::Compatibility);
        }
        pages.extend([Page::Install, Page::System]);
        if self.has_account_page() {
            pages.push(Page::Account);
        }
        pages.push(Page::Name);
        if custom {
            pages.extend([
                Page::Processors,
                Page::Memory,
                Page::Isolation,
                Page::Network,
                Page::DiskType,
            ]);
            if self.source != Source::CloudImage {
                pages.push(Page::Disk);
            }
        }
        if self.has_disk() {
            pages.push(Page::Capacity);
            if custom {
                pages.push(Page::DiskFile);
            }
        }
        pages.push(Page::Ready);
        pages
    }

    /// Whether the Account page is in the wizard: a cloud image, or a Windows ISO.
    pub fn has_account_page(&self) -> bool {
        self.source == Source::CloudImage
            || (self.guest == "windows" && self.source == Source::Installer)
    }

    /// Whether the VM gets a disk: a cloud image always does.
    pub fn has_disk(&self) -> bool {
        self.source == Source::CloudImage || self.disk != DiskChoice::None
    }

    /// The disk bus recommended for this guest: SATA for Windows without virtio-win.
    pub fn recommended_bus(&self) -> &'static str {
        if self.guest == "windows" && self.virtio_win.is_none() {
            "sata"
        } else {
            "virtio-scsi"
        }
    }

    /// The bus the disk will have.
    pub fn bus(&self) -> &str {
        if self.mode == Mode::Custom && !self.disk_bus.is_empty() {
            &self.disk_bus
        } else {
            self.recommended_bus()
        }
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
        } else if self.source != Source::CloudImage && self.disk != DiskChoice::Existing {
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
            Page::Welcome | Page::Compatibility | Page::DiskType | Page::DiskFile => Ok(()),
            Page::Isolation => match &self.fit {
                Some(fit) if self.isolated() && fit.error.is_none() && fit.preset == "regular" => {
                    Err("This computer can give an isolated VM none of its settings: choose Regular.".into())
                }
                _ => Ok(()),
            },
            Page::Install => match self.source {
                Source::Installer if clean_path(&self.image).is_empty() => {
                    Err("Give the ISO's path on this computer.".into())
                }
                _ => Ok(()),
            },
            Page::System => match self.chosen() {
                Some(os) if os.tpm && !self.swtpm => Err(format!(
                    "{} needs a TPM, which needs swtpm: install it with craft-launcher.",
                    os.name
                )),
                Some(os) if self.source == Source::CloudImage && !os.cloud_image => Err(format!(
                    "{} has no ready-made cloud image: go Back and install it from an ISO.",
                    os.name
                )),
                Some(os) if self.source == Source::CloudImage && !os.cached => Err(format!(
                    "Download {}'s image first, or go Back and install from an ISO.",
                    os.name
                )),
                Some(_) => Ok(()),
                None if !self.os.is_empty() => Err("Choose an operating system.".into()),
                None if self.source == Source::CloudImage => {
                    Err("Choose an operating system with a ready-made cloud image.".into())
                }
                None => Ok(()),
            },
            Page::Account => {
                if self.windows_unattended() && self.own_password && self.password.0.is_empty() {
                    return Err("Type the password, or let vmcraft make one.".into());
                }
                Ok(())
            }
            Page::Name => {
                if self.name.trim().is_empty() {
                    return Err("Give the VM a name.".into());
                }
                if self.folder.trim().is_empty() {
                    return Err("Choose the folder to put the VM in.".into());
                }
                Ok(())
            }
            Page::Processors | Page::Memory => {
                self.numbers()?;
                Ok(())
            }
            Page::Network => {
                if self.makes_bridge() {
                    if self.adapters.is_none() {
                        return Err("Reading this computer's network adapters…".into());
                    }
                    if self.new_bridge_name().is_none() {
                        return Err(if self.bridgeable().is_empty() {
                            "None of this computer's adapters can carry bridged VMs: choose another kind.".into()
                        } else {
                            "Choose the adapter to bridge to.".into()
                        });
                    }
                    return Ok(());
                }
                let named = !matches!(self.network_kind.as_str(), "nat" | "none");
                if named && self.network.trim().is_empty() {
                    return Err(format!(
                        "Choose the {} network, or make one in Edit › Virtual Network Editor.",
                        self.kind_name().to_lowercase()
                    ));
                }
                Ok(())
            }
            Page::Disk => {
                if self.disk == DiskChoice::Existing && clean_path(&self.disk_image).is_empty() {
                    return Err("Give the disk image (a .qcow2 or .img file).".into());
                }
                if self.disk == DiskChoice::None && self.guest == "windows" {
                    return Err("Windows needs a disk to install on.".into());
                }
                Ok(())
            }
            Page::Capacity => {
                let (_, _, disk) = self.numbers()?;
                if self.has_disk() && disk == 0 {
                    return Err("The disk needs at least 1 GiB.".into());
                }
                if self.has_disk() && !self.qemu_img {
                    return Err(
                        "qemu-img isn't installed, so the VM can't have a disk: install QEMU with craft-launcher."
                            .into(),
                    );
                }
                Ok(())
            }
            Page::Ready => Ok(()),
        }
    }

    /// The Network page's kind, in words.
    pub fn kind_name(&self) -> &'static str {
        NETWORK_KINDS
            .iter()
            .find(|(kind, _, _)| *kind == self.network_kind)
            .map_or("NAT", |(kind, name, _)| match *kind {
                "nat" => "NAT",
                _ => name,
            })
    }

    /// The shared NAT network new VMs get by default (PERF.7): faster than a VM's own
    /// NAT (a tap with vhost-net), and this computer reaches the VM on it directly.
    /// Only where VMs on it reach out (no other firewall drops it), and the default
    /// network (`shared-nat`) first, else the first NAT network.
    pub fn shared_nat(&self) -> Option<String> {
        if self.nat_open != Some(true) {
            return None;
        }
        let nat: Vec<&NetworkView> = self
            .networks
            .iter()
            .flatten()
            .filter(|network| network.mode == "nat")
            .collect();
        nat.iter()
            .find(|network| network.name == SHARED_NAT)
            .or_else(|| nat.first())
            .map(|network| network.name.clone())
    }

    /// Once the networks and the helper's state are known, a VM still on its own NAT
    /// moves to the shared NAT network, once.
    fn default_nat(&mut self) {
        if self.nat_defaulted || self.networks.is_none() || self.nat_open.is_none() {
            return;
        }
        self.nat_defaulted = true;
        if self.network_kind == "nat"
            && self.network.trim().is_empty()
            && let Some(name) = self.shared_nat()
        {
            self.network = name;
        }
    }

    /// What `vm.create`'s `network` gets, when not its own NAT.
    pub fn network_argument(&self) -> Option<String> {
        match self.network_kind.as_str() {
            "none" => Some("disconnected".into()),
            _ if self.network.trim().is_empty() => self.new_bridge_name(),
            _ => Some(self.network.trim().to_owned()),
        }
    }

    /// Bridged chosen on a computer with no bridged network yet: the wizard makes one
    /// at Finish, on an adapter chosen here (UI.18).
    pub fn makes_bridge(&self) -> bool {
        self.mode == Mode::Custom
            && self.network_kind == "bridged"
            && self.networks.is_some()
            && self.networks_of_kind().is_empty()
    }

    /// The adapters that can carry bridged VMs.
    pub fn bridgeable(&self) -> Vec<&AdapterView> {
        self.adapters
            .iter()
            .flatten()
            .filter(|adapter| adapter.problem.is_none())
            .collect()
    }

    /// The new bridged network's name, when one is made: `bridged-<adapter>`, with a
    /// number when that name is taken.
    pub fn new_bridge_name(&self) -> Option<String> {
        if !self.makes_bridge() {
            return None;
        }
        let adapter = self
            .bridgeable()
            .into_iter()
            .find(|adapter| adapter.name == self.bridge_adapter)?;
        let cleaned: String = adapter
            .name
            .chars()
            .map(|c| {
                let c = c.to_ascii_lowercase();
                if c.is_ascii_lowercase() || c.is_ascii_digit() {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let base: String = format!("bridged-{}", cleaned.trim_matches('-'))
            .chars()
            .take(NETWORK_NAME_MAX - 3)
            .collect();
        let taken = |name: &str| self.networks.iter().flatten().any(|n| n.name == name);
        std::iter::once(base.clone())
            .chain((2..100).map(|n| format!("{base}-{n}")))
            .find(|name| !taken(name))
    }

    /// The bridged network to make before the VM, as `network.create` takes it.
    pub fn bridge_to_make(&self) -> Option<Map<String, Value>> {
        let name = self.new_bridge_name()?;
        Some(Map::from_iter([
            ("name".to_owned(), json!(name)),
            ("mode".to_owned(), json!("bridged")),
            ("adapter".to_owned(), json!(self.bridge_adapter)),
        ]))
    }

    /// The bridged network was made: the form now uses it like any other, so a VM the
    /// backend then refuses doesn't make it twice.
    pub fn bridge_made(&mut self, name: &str) {
        self.networks
            .get_or_insert_with(Vec::new)
            .push(NetworkView {
                name: name.to_owned(),
                mode: "bridged".into(),
            });
        self.network = name.to_owned();
    }

    /// The networks of the Network page's kind.
    pub fn networks_of_kind(&self) -> Vec<&NetworkView> {
        self.networks
            .iter()
            .flatten()
            .filter(|network| network.mode == self.network_kind)
            .collect()
    }

    fn numbers(&self) -> Result<(u64, u64, u64), String> {
        let number = |text: &str, what: &str| {
            text.trim()
                .parse::<u64>()
                .map_err(|_| format!("The {what} must be a whole number."))
        };
        let cpus = number(&self.cpus, "number of processors")?;
        if cpus == 0 {
            return Err("The VM needs at least one processor.".into());
        }
        Ok((
            number(&self.memory_mib, "memory (MiB)")?,
            cpus,
            number(&self.disk_gib, "disk size (GiB)")?,
        ))
    }

    /// Custom with more than one virtual processor: the cores in each.
    pub fn cores_per_socket(&self) -> Option<u64> {
        let sockets = self.sockets.trim().parse::<u64>().ok()?;
        let cores = self.cores.trim().parse::<u64>().ok()?;
        let cpus = self.cpus.trim().parse::<u64>().ok()?;
        (self.mode == Mode::Custom && sockets > 1 && sockets.saturating_mul(cores) == cpus)
            .then_some(cores)
    }

    /// The Processors page wrote sockets or cores: the total follows.
    pub fn processors_changed(&mut self) {
        let sockets = self.sockets.trim().parse::<u64>().unwrap_or(1).max(1);
        let cores = self.cores.trim().parse::<u64>().unwrap_or(1).max(1);
        self.cpus = sockets.saturating_mul(cores).to_string();
    }

    /// The memory slider's guide: the OS's minimum and recommendation, this computer's
    /// memory and the most it should give.
    pub fn memory_guide(&self) -> crate::settings::MemoryGuide {
        let (recommended, minimum) = match self.chosen() {
            Some(os) => (
                Some(os.memory_mib).filter(|mib| *mib > 0),
                Some(os.min_memory_mib).filter(|mib| *mib > 0),
            ),
            None => match self.guest.as_str() {
                "windows" => (Some(4096), Some(2048)),
                "linux" | "bsd" => (Some(2048), Some(512)),
                _ => (None, None),
            },
        };
        crate::settings::MemoryGuide {
            minimum,
            recommended,
            host: self.host_memory_mib,
            most_recommended: self.host_memory_mib.map(|mib| mib / 2),
        }
    }

    /// What Create runs, or why it can't run yet.
    pub fn accept(&self) -> Result<Outcome, String> {
        for page in self.pages() {
            self.check(page)?;
        }
        let (memory, cpus, disk) = self.numbers()?;
        let custom = self.mode == Mode::Custom;
        let image = clean_path(&self.image);
        let image = image.as_str();
        let disk_image = clean_path(&self.disk_image);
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
        if let Some(cores) = self.cores_per_socket() {
            arguments.insert("cores-per-socket".into(), json!(cores));
        }
        arguments.insert(
            "disk-gib".into(),
            json!(if self.has_disk() { disk } else { 0 }),
        );
        if self.has_disk() {
            if custom && !self.disk_bus.is_empty() {
                arguments.insert("disk-bus".into(), json!(self.disk_bus));
            }
            if self.allocate && self.allocatable() {
                arguments.insert("allocate".into(), json!(true));
            }
        }
        if custom && let Some(network) = self.network_argument() {
            arguments.insert("network".into(), json!(network));
        } else if !custom && let Some(network) = self.shared_nat() {
            // Typical keeps none of Custom's choices: the shared NAT network when there
            // is one (PERF.7), else the VM's own NAT.
            arguments.insert("network".into(), json!(network));
        }
        if self.tpm {
            arguments.insert("tpm".into(), json!(true));
        }
        if let Some(version) = self.older_machine() {
            arguments.insert("machine-version".into(), json!(version));
        }
        if self.source == Source::Installer {
            arguments.insert("iso".into(), json!(image));
        }
        if self.source != Source::CloudImage && self.disk == DiskChoice::Existing {
            arguments.insert("disk-image".into(), json!(disk_image));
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
        if custom && self.isolated() {
            arguments.insert("isolation".into(), json!("isolated"));
            // What this computer can never give is dropped, as the first page showed.
            arguments.insert("partial".into(), json!(true));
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

    /// Whether the disk can be allocated now: only a new, empty one.
    pub fn allocatable(&self) -> bool {
        self.source != Source::CloudImage && self.disk == DiskChoice::New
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

    /// The operating system, in words.
    fn system_name(&self) -> String {
        match self.chosen() {
            Some(os) => os.name.clone(),
            None => GUESTS
                .iter()
                .find(|(value, _)| *value == self.guest)
                .map_or("Other", |(_, label)| label)
                .to_owned(),
        }
    }

    /// The account's name: the one typed, else this computer's user's.
    fn user(&self) -> &str {
        if self.guest_user.trim().is_empty() {
            self.default_user.as_str()
        } else {
            self.guest_user.trim()
        }
    }

    /// The Ready page's table: each setting with what it will be.
    pub fn ready_rows(&self) -> Vec<(&'static str, String)> {
        let mut rows = vec![
            ("Name", self.name.trim().to_owned()),
            ("Location", self.folder.trim().to_owned()),
        ];
        if let Some(newest) = self.machine_versions.first() {
            let version = self.older_machine().unwrap_or(newest);
            rows.push(("Compatibility", format!("QEMU {version} and newer")));
        }
        rows.push(("Operating system", self.system_name()));
        rows.push((
            "Install from",
            match self.source {
                Source::CloudImage => "The downloaded cloud image (no installer)".into(),
                Source::Installer => clean_path(&self.image),
                Source::Empty if self.disk == DiskChoice::Existing => {
                    format!("A copy of {}", clean_path(&self.disk_image))
                }
                Source::Empty => "Later, onto an empty disk".into(),
            },
        ));
        if self.sets_up_account() {
            rows.push((
                "Account",
                if self.windows_unattended() {
                    format!("{}, made by an unattended install", self.user())
                } else {
                    format!("{}, made by cloud-init", self.user())
                },
            ));
        }
        rows.push(("Hard disk", self.disk_words()));
        rows.push((
            "Memory",
            match self.memory_mib.trim().parse::<u64>() {
                Ok(mib) => crate::hardware::memory_words(mib),
                Err(_) => self.memory_mib.trim().to_owned(),
            },
        ));
        rows.push((
            "Processors",
            match self.cores_per_socket() {
                Some(cores) => format!(
                    "{} ({} processors with {cores} cores each)",
                    self.cpus.trim(),
                    self.sockets.trim()
                ),
                None => self.cpus.trim().to_owned(),
            },
        ));
        rows.push(("Network adapter", self.network_words()));
        rows.push((
            "Isolation",
            if self.mode == Mode::Custom && self.isolated() {
                match &self.fit {
                    Some(fit) if fit.error.is_none() && !fit.label.is_empty() => fit.label.clone(),
                    _ => "Isolated".into(),
                }
            } else {
                "Regular".into()
            },
        ));
        let mut others = vec!["CD/DVD", "USB controller"];
        if self.tpm {
            others.push("TPM 2.0");
        }
        rows.push(("Other devices", others.join(", ")));
        rows
    }

    /// The Hard disk row.
    fn disk_words(&self) -> String {
        if !self.has_disk() {
            return "None".into();
        }
        let bus = DISK_BUSES
            .iter()
            .find(|(value, _, _)| *value == self.bus())
            .map_or("VirtIO SCSI", |(_, name, _)| name);
        let room = if self.allocate && self.allocatable() {
            "all its room taken now"
        } else {
            "grows as it fills"
        };
        format!("{} GiB, {bus}, {room}", self.disk_gib.trim())
    }

    /// The Network adapter row.
    fn network_words(&self) -> String {
        if self.mode != Mode::Custom {
            return self
                .shared_nat()
                .map_or_else(|| "NAT".into(), |name| format!("NAT ({name})"));
        }
        if self.network.trim().is_empty()
            && let Some(name) = self.new_bridge_name()
        {
            return format!("Bridged ({name}, new, on {})", self.bridge_adapter);
        }
        match (self.network_kind.as_str(), self.network.trim()) {
            ("none", _) => "Not connected".into(),
            ("nat", "") => "NAT".into(),
            (_, name) => format!("{} ({name})", self.kind_name()),
        }
    }

    /// What else will happen, under the Ready page's table.
    pub fn notes(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.network.trim().is_empty()
            && let Some(name) = self.new_bridge_name()
        {
            lines.push(format!(
                "Makes the bridged network {name} on {}. The VM's first start on it asks for an administrator's password once, unless that adapter is allowed already.",
                self.bridge_adapter
            ));
        }
        let shared = if self.mode == Mode::Custom {
            (self.network_kind == "nat" && !self.network.trim().is_empty())
                .then(|| self.network.trim().to_owned())
        } else {
            self.shared_nat()
        };
        if let Some(name) = shared {
            lines.push(format!(
                "Connects to the NAT network {name}: faster than the VM's own NAT, and this computer reaches the VM directly. For port forwards, choose This VM's own NAT in Custom. If no VM has run on it yet, the first start asks for an administrator's password once, to make it on this computer."
            ));
        }
        if self.source == Source::Installer && !self.has_disk() {
            lines.push(format!("Boots {} with no disk.", clean_path(&self.image)));
        }
        if self.source == Source::CloudImage {
            lines.push(
                "The cloud image is copied into the VM: it's already installed, so no installer runs."
                    .into(),
            );
        }
        if self.windows_unattended() {
            lines.push(format!(
                "Windows installs by itself: the account {} with {}, this computer's language and time zone, then the guest tools and Remote Desktop at the first logon.",
                self.user(),
                if self.own_password {
                    "your password"
                } else {
                    "a new password kept in your keyring"
                }
            ));
        } else if self.cloud_init && self.cloud_init_blocker().is_none() {
            lines.push(format!(
                "cloud-init sets up the account {} for your vmcraft SSH key{}.",
                self.user(),
                if self.source == Source::CloudImage {
                    ", and the guest tools at the first boot"
                } else {
                    ""
                }
            ));
        }
        if self.mode == Mode::Custom && self.isolated() {
            lines.push(self.isolation_summary());
        }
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

    /// The Ready page in lines: its table's rows, then its notes.
    pub fn summary(&self) -> Vec<String> {
        self.ready_rows()
            .into_iter()
            .map(|(label, value)| format!("{label}: {value}"))
            .chain(self.notes())
            .collect()
    }

    /// A backend command the form wants run, once: the app runs it and hands the
    /// answer to [`Self::answer`].
    pub fn take_request(&mut self) -> Option<(String, Map<String, Value>)> {
        self.request.take()
    }

    /// The backend's answer to the form's request `id`.
    pub fn answer(&mut self, id: &str, answer: Result<Value, String>) {
        if id == "network.list" {
            match answer {
                Ok(listed) => {
                    let text = |network: &Value, key: &str| -> Option<String> {
                        network
                            .get(key)
                            .and_then(Value::as_str)
                            .map(|t| t.chars().take(64).collect())
                    };
                    self.networks = Some(
                        listed
                            .get("networks")
                            .and_then(Value::as_array)
                            .map(|all| {
                                all.iter()
                                    .take(256)
                                    .filter_map(|network| {
                                        Some(NetworkView {
                                            name: text(network, "name")?,
                                            mode: text(network, "mode")?,
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                    );
                }
                Err(why) => {
                    self.networks = Some(Vec::new());
                    self.networks_error = Some(why.chars().take(MAX_TEXT).collect());
                }
            }
            self.default_nat();
            return;
        }
        if id == "host.setup-status" {
            // Open only when the helper runs and could say nothing blocks it: an older
            // helper says nothing, and VMs then keep their own NAT.
            self.nat_open = Some(answer.ok().is_some_and(|status| {
                status
                    .pointer("/network_helper/running")
                    .and_then(Value::as_bool)
                    == Some(true)
                    && status
                        .pointer("/network_helper/forwarding_blocked_by")
                        .and_then(Value::as_array)
                        .is_some_and(Vec::is_empty)
            }));
            self.default_nat();
            return;
        }
        if id == "host.adapters" {
            match answer {
                Ok(listed) => {
                    let text = |adapter: &Value, key: &str| -> Option<String> {
                        adapter
                            .get(key)
                            .and_then(Value::as_str)
                            .map(|t| t.chars().take(MAX_TEXT).collect())
                    };
                    let adapters: Vec<AdapterView> = listed
                        .get("adapters")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .take(64)
                        .filter_map(|adapter| {
                            Some(AdapterView {
                                name: text(adapter, "name")?
                                    .chars()
                                    .take(ADAPTER_NAME_MAX)
                                    .collect(),
                                problem: text(adapter, "problem"),
                                default_route: adapter
                                    .get("default_route")
                                    .and_then(Value::as_bool)
                                    == Some(true),
                            })
                        })
                        .collect();
                    // The adapter with the default route, when it can bridge.
                    let usable = || adapters.iter().filter(|a| a.problem.is_none());
                    self.bridge_adapter = usable()
                        .find(|a| a.default_route)
                        .or_else(|| usable().next())
                        .map(|a| a.name.clone())
                        .unwrap_or_default();
                    self.adapters = Some(adapters);
                }
                Err(why) => {
                    self.adapters = Some(Vec::new());
                    self.adapters_error = Some(why.chars().take(MAX_TEXT).collect());
                }
            }
            return;
        }
        if id == "host.isolation-fit" {
            self.fit = Some(match answer {
                Ok(answer) => IsolationFit::from_json(&answer),
                Err(why) => IsolationFit {
                    error: Some(why.chars().take(MAX_TEXT).collect()),
                    ..IsolationFit::default()
                },
            });
            return;
        }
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

    /// Whether Isolated is chosen.
    pub fn isolated(&self) -> bool {
        self.sharing == "isolated"
    }

    /// The processors and memory typed, when both are whole numbers.
    fn sized(&self) -> Option<(u64, u64)> {
        let cpus = self.cpus.trim().parse::<u64>().ok()?;
        let memory = self.memory_mib.trim().parse::<u64>().ok()?;
        Some((cpus, memory))
    }

    /// Asks what Isolated gives a VM of the size typed, when it isn't known yet.
    fn ask_fit(&mut self) {
        if !self.isolated() || self.request.is_some() {
            return;
        }
        let Some(size) = self.sized() else {
            return;
        };
        if self.fit_for == Some(size) {
            return;
        }
        self.fit_for = Some(size);
        let mut arguments = Map::new();
        arguments.insert("cpus".into(), json!(size.0));
        arguments.insert("memory-mib".into(), json!(size.1));
        self.request = Some(("host.isolation-fit".to_owned(), arguments));
    }

    /// The Summary page's line about isolation.
    pub fn isolation_summary(&self) -> String {
        match &self.fit {
            Some(fit) if fit.error.is_none() && fit.partial() => {
                let lacking: Vec<String> = fit
                    .rows
                    .iter()
                    .filter(|row| !row.given())
                    .map(|row| row.item.to_lowercase())
                    .collect();
                if fit.preset == "regular" {
                    "Isolated, but this computer can give it none of the settings: it runs as Regular.".to_owned()
                } else {
                    format!(
                        "Partially isolated: everything but {}, which this computer can't give.",
                        lacking.join(", ")
                    )
                }
            }
            _ => "Isolated: cores and memory of its own while it runs.".to_owned(),
        }
    }

    /// Whether the chosen OS's image is to be downloaded, and should be watched.
    fn watching(&self) -> bool {
        self.page == Page::System
            && self.source == Source::CloudImage
            && self.chosen().is_some_and(|os| !os.cached)
            && self.download.as_ref().is_none_or(DownloadView::running)
    }
}

#[cfg(test)]
mod tests;
