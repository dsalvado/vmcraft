//! The wizard's pages, drawn (UI.12): a white band over each page with its title, the
//! question it asks and the step, then the page's choices in titled group boxes, all
//! in a window that keeps its size from page to page. The Welcome page has a panel of
//! vmcraft's own down its left side instead of the band.

use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Entry, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Progress, Shade, Text};
use craft::ui::form::{Field, Help};
use craft::ui::layout_components::Stack;
use craft::ui::patterns::form_dialogs::PathRow;
use craft::ui::pickers::Select;
use craft::ui::sections::{DialogRole, FooterButton, GroupBox};
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::Ui;

use super::{
    CatalogOs, DISK_BUSES, DISK_PICK, DiskChoice, FitRow, GUESTS, ISO_PICK, IsolationFit, Mode,
    NETWORK_KINDS, NewVmForm, Page, Source,
};
use crate::backend::{Pick, PickFor};
use crate::dialogs::Outcome;

/// The width of every page, the band over it included.
const WIZARD_BAND: f32 = 540.0;
/// The height of a page under its band: the window keeps its size as pages change.
const PAGE_HEIGHT: f32 = 390.0;
/// The Welcome page's panel.
const ART_WIDTH: f32 = 168.0;
const ART_HEIGHT: f32 = 450.0;
/// A group box's inside, the page's width less its frame.
const GROUP_WIDTH: f32 = WIZARD_BAND - 20.0;
/// Each sharing card's width: two side by side across the page.
const CARD_WIDTH: f32 = 236.0;
/// Seconds between `catalog.downloads` reads while an image downloads.
const POLL_EVERY: f64 = 1.0;
/// The Processors page's choices.
const SOCKETS: [u64; 4] = [1, 2, 3, 4];
const CORES: [u64; 15] = [1, 2, 3, 4, 5, 6, 8, 10, 12, 16, 20, 24, 32, 48, 64];

const fn rgb(r: u8, g: u8, b: u8) -> egui::Color32 {
    egui::Color32::from_rgb(r, g, b)
}

/// The blue of a chosen card and of the VM's cores.
const BLUE: egui::Color32 = rgb(0x0a, 0x64, 0xc8);

impl NewVmForm {
    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        self.ask_now(ui);
        let pages = self.pages();
        let at = pages.iter().position(|p| *p == self.page).unwrap_or(0);
        let last = self.page == Page::Ready;
        let first = at == 0;
        let mut buttons = Vec::new();
        if !first {
            buttons.push(FooterButton::new("Back", DialogRole::Other));
        }
        buttons.push(FooterButton::new(
            if last { "Finish" } else { "Next" },
            DialogRole::Accept,
        ));
        buttons.push(FooterButton::new("Cancel", DialogRole::Cancel));
        let mut open = self.open;
        let page = self.page;
        let (title, question) = page.heading();
        let step = format!("Step {} of {}", at + 1, pages.len());
        let mut customize = false;
        // One title for every page: the dialog stays the same window as pages change.
        let shown = Dialog::new("New Virtual Machine")
            .opened(Bind::bound(&mut open))
            .buttons(buttons)
            .show(ui, |ui, _| {
                if page == Page::Welcome {
                    ui.horizontal_top(|ui| {
                        welcome_art(ui);
                        ui.vertical(|ui| {
                            ui.set_width(WIZARD_BAND - ART_WIDTH);
                            ui.set_min_height(ART_HEIGHT);
                            ui.add_space(8.0);
                            self.welcome_page(ui, &step);
                        });
                    });
                    return;
                }
                band(ui, title, question, &step);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.set_width(WIZARD_BAND);
                    ui.set_min_height(PAGE_HEIGHT);
                    Stack::new()
                        .gap(Gap::Stack)
                        .fill_width()
                        .show(ui, |ui, _| match page {
                            Page::Welcome => {}
                            Page::Compatibility => self.compatibility_page(ui),
                            Page::Install => self.install_page(ui),
                            Page::System => self.system_page(ui),
                            Page::Account => self.account_page(ui),
                            Page::Name => self.name_page(ui),
                            Page::Processors => self.processors_page(ui),
                            Page::Memory => self.memory_page(ui),
                            Page::Isolation => self.sharing_part(ui),
                            Page::Network => self.network_page(ui),
                            Page::DiskType => self.disk_type_page(ui),
                            Page::Disk => self.disk_page(ui),
                            Page::Capacity => self.capacity_page(ui),
                            Page::DiskFile => self.disk_file_page(ui),
                            Page::Ready => customize = self.ready_page(ui),
                        });
                });
            });
        self.open = open;
        if customize {
            // Made as it is, then its Settings open (`Self::customize`).
            self.customize = true;
            return Some(self.accept());
        }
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
                    self.customize = false;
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

    /// What the page being shown needs from the backend: what Isolated gives, this
    /// host's networks, a download's progress.
    fn ask_now(&mut self, ui: &Ui) {
        if self.mode == Mode::Custom {
            self.ask_fit();
        }
        // The networks and the helper's state, read at once on every page: a new VM's
        // NAT is the shared NAT network when there is one (PERF.7).
        if self.networks.is_none() && self.request.is_none() {
            self.request = Some(("network.list".to_owned(), serde_json::Map::new()));
        }
        if self.nat_open.is_none() && self.request.is_none() {
            self.request = Some(("host.setup-status".to_owned(), serde_json::Map::new()));
        }
        // Bridged with no bridged network yet: this computer's adapters, to make one on.
        if self.page == Page::Network
            && self.makes_bridge()
            && self.adapters.is_none()
            && self.request.is_none()
        {
            self.request = Some(("host.adapters".to_owned(), serde_json::Map::new()));
        }
        if self.page == Page::DiskType && self.disk_bus.is_empty() {
            self.disk_bus = self.recommended_bus().to_owned();
        }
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
    }

    fn welcome_page(&mut self, ui: &mut Ui, step: &str) {
        Text::new("Make a New Virtual Machine")
            .role(TypeRole::Title)
            .show(ui);
        Text::new(step.to_owned()).shade(Shade::Muted).show(ui);
        ui.add_space(12.0);
        Text::new("What kind of setup do you want?").show(ui);
        ui.add_space(4.0);
        RadioGroup::new("Kind of setup", Bind::bound(&mut self.mode)).show(ui, |ui, _| {
            Radio::new(Mode::Typical)
                .label("Typical (recommended)")
                .show(ui);
            detail(ui, "A VM with the operating system's recommended settings, in a few steps.");
            Radio::new(Mode::Custom)
                .label("Custom (advanced)")
                .show(ui);
            detail(ui, "Choose the processors, memory, network, disk type and the oldest QEMU the VM starts on, and keep it isolated from other VMs.");
        });
        ui.add_space(8.0);
        for note in self.host_notes() {
            Text::new(note).shade(Shade::Faint).show(ui);
        }
    }

    fn compatibility_page(&mut self, ui: &mut Ui) {
        let entries: Vec<Entry<String>> = self
            .machine_versions
            .iter()
            .map(|version| Entry::new(version.clone(), self.machine_words(version)))
            .collect();
        GroupBox::new("Machine version", None).show(ui, |ui, _| {
            ui.set_min_width(GROUP_WIDTH);
            Select::new(
                "Compatibility",
                Bind::bound(&mut self.machine_version),
                &entries,
            )
            .show(ui);
            Text::new("A newer QEMU runs older VMs, never the reverse: choose an older version to keep the VM usable on computers with an older QEMU. Clipboard sharing with Suspend needs 10.1 or newer.")
                .shade(Shade::Faint)
                .show(ui);
        });
    }

    fn install_page(&mut self, ui: &mut Ui) {
        let has_cloud = self.catalog.iter().any(|os| os.cloud_image);
        GroupBox::new("Install from", None).show(ui, |ui, _| {
            ui.set_min_width(GROUP_WIDTH);
            RadioGroup::new("Install from", Bind::bound(&mut self.source)).show(ui, |ui, _| {
                Radio::new(Source::Installer)
                    .label("An installer disc image (ISO) on this computer")
                    .show(ui);
                detail(ui, "Booted from the VM's CD/DVD drive. Windows is never downloaded here: bring your own ISO.");
                Radio::new(Source::CloudImage)
                    .label("A ready-made cloud image")
                    .enabled(has_cloud)
                    .show(ui);
                detail(ui, "Linux and BSD, already installed by their publishers: downloaded and checked here, set up by cloud-init, running in seconds.");
                Radio::new(Source::Empty)
                    .label("I'll install the operating system later")
                    .show(ui);
                detail(ui, "The VM starts with an empty disk.");
            });
        });
        if self.source == Source::CloudImage {
            self.cloud_init = true;
        }
        if self.source != Source::Installer {
            return;
        }
        let can_browse = self.can_browse;
        let shown = Field::new("ISO image")
            .help(Help::Text("Browse for it, or paste its path.".into()))
            .show(ui, |ui, _| {
                let mut row = PathRow::new("ISO image", Bind::bound(&mut self.image))
                    .placeholder("/home/me/Downloads/installer.iso");
                if !can_browse {
                    row = row.browse_reason("This window can't show file dialogs: type the path.");
                }
                row.show(ui)
            });
        if shown.inner.is_some_and(|row| row.browse) {
            self.browse = Some((PickFor::WizardImage, "Choose an ISO Image", ISO_PICK));
        }
        if self.guest != "windows" {
            let mut live = self.disk == DiskChoice::None;
            Checkbox::new(Bind::bound(&mut live))
                .label("A live ISO, which runs without a disk")
                .show(ui);
            if live != (self.disk == DiskChoice::None) {
                self.disk = if live {
                    DiskChoice::None
                } else {
                    DiskChoice::New
                };
            }
        }
    }

    fn system_page(&mut self, ui: &mut Ui) {
        let cloud = self.source == Source::CloudImage;
        let fits = |os: &CatalogOs| !cloud || os.cloud_image;
        // A cloud image needs a catalog OS that has one: the first of the family.
        if cloud && self.chosen().is_none_or(|os| !os.cloud_image) {
            let first = self
                .catalog
                .iter()
                .find(|os| os.cloud_image && os.family == self.guest)
                .or_else(|| self.catalog.iter().find(|os| os.cloud_image))
                .map(|os| os.id.clone());
            if let Some(id) = first {
                self.choose(&id);
            }
        }
        let mut family = self.guest.clone();
        GroupBox::new("Guest operating system", None).show(ui, |ui, _| {
            ui.set_min_width(GROUP_WIDTH);
            RadioGroup::new("Guest operating system", Bind::bound(&mut family)).show(
                ui,
                |ui, _| {
                    for (value, label) in GUESTS {
                        let offered = !cloud
                            || self
                                .catalog
                                .iter()
                                .any(|os| os.family == value && os.cloud_image);
                        Radio::new(value.to_owned())
                            .label(label)
                            .enabled(offered)
                            .show(ui);
                    }
                },
            );
        });
        if family != self.guest {
            let first = self
                .catalog
                .iter()
                .find(|os| os.family == family && fits(os))
                .map(|os| os.id.clone())
                .unwrap_or_default();
            self.choose(&first);
            self.guest.clone_from(&family);
            if family == "windows" && self.disk == DiskChoice::None {
                self.disk = DiskChoice::New;
            }
        }
        let label = GUESTS
            .iter()
            .find(|(value, _)| *value == self.guest)
            .map_or("Other", |(_, label)| label);
        let mut entries: Vec<Entry<String>> = self
            .catalog
            .iter()
            .filter(|os| os.family == self.guest && fits(os))
            .map(|os| Entry::new(os.id.clone(), os.name.clone()))
            .collect();
        if !cloud {
            entries.push(Entry::new(String::new(), format!("Other {label}")));
        }
        let mut picked = self.os.clone();
        GroupBox::new("Version", None).show(ui, |ui, _| {
            ui.set_min_width(GROUP_WIDTH);
            Select::new("Version", Bind::bound(&mut picked), &entries)
                .sizing(craft::ui::contract::Sizing::FillWidth)
                .show(ui);
        });
        if picked != self.os {
            let family = self.guest.clone();
            self.choose(&picked);
            if picked.is_empty() {
                self.guest = family;
            }
        }
        if cloud {
            let chosen = self.chosen().cloned();
            self.download_part(ui, chosen.as_ref());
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
        if self.source == Source::CloudImage {
            Checkbox::new(Bind::bound(&mut self.cloud_init))
                .label("Set up with cloud-init (an account, your SSH key, the guest tools)")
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
        if !self.sets_up_account() {
            Text::new("No account is set up here: you make one while installing.")
                .shade(Shade::Faint)
                .show(ui);
            if let Some(note) = self.windows_note() {
                Text::new(note).shade(Shade::Faint).show(ui);
            }
            return;
        }
        GroupBox::new("Account", None).show(ui, |ui, _| {
            ui.set_min_width(GROUP_WIDTH);
            Field::new("Account name").show(ui, |ui, _| {
                TextField::new("Account name", Bind::bound(&mut self.guest_user))
                    .placeholder(default_user.clone())
                    .show(ui)
            });
            if !self.windows_unattended() {
                Text::new("Your vmcraft SSH key logs in to it; Connect Now uses it. For the console, vmcraft makes a password and offers it once on the VM's page, to copy into your password manager.")
                    .shade(Shade::Faint)
                    .show(ui);
                return;
            }
            RadioGroup::new("Password", Bind::bound(&mut self.own_password)).show(ui, |ui, _| {
                Radio::new(false)
                    .label("Make one for me")
                    .show(ui);
                detail(ui, "Kept in your keyring; Show Windows Password gives it.");
                Radio::new(true).label("Use my own").show(ui);
            });
            if self.own_password {
                Field::new("Password").show(ui, |ui, _| {
                    TextField::new("Password", Bind::bound(&mut self.password.0))
                        .masked()
                        .show(ui)
                });
            }
            if self.mode == Mode::Custom {
                Field::new("Edition").show(ui, |ui, _| {
                    TextField::new("Edition", Bind::bound(&mut self.edition))
                        .placeholder("As the ISO names it, such as Windows 11 Pro")
                        .show(ui)
                });
                if !self.evaluation {
                    Field::new("Product key").show(ui, |ui, _| {
                        TextField::new("Product key", Bind::bound(&mut self.product_key))
                            .placeholder("Blank: installs without activating")
                            .show(ui)
                    });
                }
                Field::new("Setup language").show(ui, |ui, _| {
                    TextField::new("Setup language", Bind::bound(&mut self.ui_language))
                        .placeholder("en-US")
                        .show(ui)
                });
            }
        });
        if let Some(note) = self.windows_note() {
            Text::new(note).shade(Shade::Faint).show(ui);
        }
    }

    fn name_page(&mut self, ui: &mut Ui) {
        Field::new("Virtual machine name").show(ui, |ui, _| {
            TextField::new("Virtual machine name", Bind::bound(&mut self.name))
                .placeholder("Debian 13, Windows 11 and so on")
                .show(ui)
        });
        let can_browse = self.can_browse;
        let shown = Field::new("Location").show(ui, |ui, _| {
            let mut row = PathRow::new("Location", Bind::bound(&mut self.folder));
            if !can_browse {
                row = row.browse_reason("This window can't show file dialogs: type the path.");
            }
            row.show(ui)
        });
        if shown.inner.is_some_and(|row| row.browse) {
            self.browse = Some((PickFor::WizardFolder, "Folder for the VM", Pick::Folder));
        }
        Text::new("The VM gets a folder of its own inside this one, holding its disks, snapshots and settings.")
            .shade(Shade::Faint)
            .show(ui);
    }

    fn processors_page(&mut self, ui: &mut Ui) {
        let choices = |offered: &[u64], current: &str, most: u64| -> Vec<Entry<String>> {
            let mut values: Vec<u64> = offered
                .iter()
                .copied()
                .filter(|n| most == 0 || *n <= most)
                .collect();
            if let Ok(now) = current.trim().parse::<u64>()
                && !values.contains(&now)
            {
                values.push(now);
                values.sort_unstable();
            }
            values
                .into_iter()
                .map(|n| Entry::new(n.to_string(), n.to_string()))
                .collect()
        };
        let sockets = choices(&SOCKETS, &self.sockets, 0);
        let cores = choices(&CORES, &self.cores, self.threads);
        let before = (self.sockets.clone(), self.cores.clone());
        GroupBox::new("Processors", None).show(ui, |ui, _| {
            ui.set_min_width(GROUP_WIDTH);
            egui::Grid::new("wizard-processors")
                .num_columns(2)
                .min_col_width(170.0)
                .spacing([16.0, 8.0])
                .show(ui, |ui| {
                    Text::new("Number of processors").show(ui);
                    Select::new(
                        "Number of processors",
                        Bind::bound(&mut self.sockets),
                        &sockets,
                    )
                    .show(ui);
                    ui.end_row();
                    Text::new("Cores per processor").show(ui);
                    Select::new("Cores per processor", Bind::bound(&mut self.cores), &cores)
                        .show(ui);
                    ui.end_row();
                    Text::new("Total processor cores").show(ui);
                    Text::new(self.cpus.trim().to_owned()).show(ui);
                    ui.end_row();
                });
        });
        if (self.sockets.clone(), self.cores.clone()) != before {
            self.processors_changed();
        }
        let total = self.cpus.trim().parse::<u64>().unwrap_or(0);
        if self.threads > 0 {
            Text::new(if total > self.threads {
                format!(
                    "This computer has {} logical processors: give the VM at most that.",
                    self.threads
                )
            } else {
                format!("This computer has {} logical processors.", self.threads)
            })
            .shade(Shade::Faint)
            .show(ui);
        }
        Text::new("Most systems need only one processor with several cores; some Windows editions use at most two processors.")
            .shade(Shade::Faint)
            .show(ui);
    }

    fn memory_page(&mut self, ui: &mut Ui) {
        Text::new("Choose the memory this VM gets. It must be a multiple of 4 MiB.").show(ui);
        Field::new("Memory for this VM (MiB)").show(ui, |ui, _| {
            TextField::new(
                "Memory for this VM (MiB)",
                Bind::bound(&mut self.memory_mib),
            )
            .show(ui)
        });
        self.memory_guide().slider(ui, &mut self.memory_mib, true);
    }

    fn network_page(&mut self, ui: &mut Ui) {
        let before = self.network_kind.clone();
        GroupBox::new("Network connection", None).show(ui, |ui, _| {
            ui.set_min_width(GROUP_WIDTH);
            RadioGroup::new("Network connection", Bind::bound(&mut self.network_kind)).show(
                ui,
                |ui, _| {
                    for (kind, name, words) in NETWORK_KINDS {
                        Radio::new(kind.to_owned()).label(name).show(ui);
                        detail(ui, words);
                    }
                },
            );
        });
        if self.network_kind != before {
            self.network = if self.network_kind == "nat" {
                self.shared_nat().unwrap_or_default()
            } else {
                self.networks_of_kind()
                    .first()
                    .map(|network| network.name.clone())
                    .unwrap_or_default()
            };
        }
        if self.network_kind == "none" {
            return;
        }
        let Some(_) = &self.networks else {
            Text::new("Reading this computer's networks…")
                .shade(Shade::Muted)
                .show(ui);
            return;
        };
        let mut entries: Vec<Entry<String>> = Vec::new();
        if self.network_kind == "nat" {
            entries.push(Entry::new(String::new(), "This VM's own NAT".to_owned()));
        }
        entries.extend(
            self.networks_of_kind()
                .into_iter()
                .map(|network| Entry::new(network.name.clone(), network.name.clone())),
        );
        if self.makes_bridge() {
            self.bridge_part(ui);
        } else if entries.is_empty() {
            Text::new(format!(
                "No {} network is set up yet: make one in Edit › Virtual Network Editor, or choose another kind.",
                self.kind_name().to_lowercase()
            ))
            .shade(Shade::Faint)
            .show(ui);
        } else {
            Field::new("Network").show(ui, |ui, _| {
                Select::new("Network", Bind::bound(&mut self.network), &entries).show(ui)
            });
        }
        if let Some(why) = &self.networks_error {
            Text::new(format!("This computer's networks couldn't be read: {why}"))
                .shade(Shade::Faint)
                .show(ui);
        }
    }

    /// Bridged on a computer with no bridged network: the adapter to bridge to, the
    /// network made at Finish (UI.18).
    fn bridge_part(&mut self, ui: &mut Ui) {
        let Some(adapters) = self.adapters.clone() else {
            Text::new("Reading this computer's network adapters…")
                .shade(Shade::Muted)
                .show(ui);
            return;
        };
        let entries: Vec<Entry<String>> = adapters
            .iter()
            .filter(|adapter| adapter.problem.is_none())
            .map(|adapter| {
                let label = if adapter.default_route {
                    format!("{} (this computer's connection)", adapter.name)
                } else {
                    adapter.name.clone()
                };
                Entry::new(adapter.name.clone(), label)
            })
            .collect();
        if entries.is_empty() {
            Text::new(
                "None of this computer's adapters can carry bridged VMs. Choose NAT to reach your network through this computer.",
            )
            .shade(Shade::Faint)
            .show(ui);
        } else {
            Text::new(
                "No bridged network is set up yet. Choose the adapter to bridge to: the network is made when you finish.",
            )
            .shade(Shade::Muted)
            .show(ui);
            Field::new("Bridge to").show(ui, |ui, _| {
                Select::new("Bridge to", Bind::bound(&mut self.bridge_adapter), &entries).show(ui)
            });
        }
        for adapter in adapters.iter().filter(|adapter| adapter.problem.is_some()) {
            if let Some(problem) = &adapter.problem {
                Text::new(format!("{} can't be bridged: {problem}", adapter.name))
                    .shade(Shade::Faint)
                    .show(ui);
            }
        }
        if let Some(why) = &self.adapters_error {
            Text::new(format!("This computer's adapters couldn't be read: {why}"))
                .shade(Shade::Faint)
                .show(ui);
        }
    }

    fn disk_type_page(&mut self, ui: &mut Ui) {
        let recommended = self.recommended_bus();
        GroupBox::new("Virtual disk type", None).show(ui, |ui, _| {
            ui.set_min_width(GROUP_WIDTH);
            RadioGroup::new("Virtual disk type", Bind::bound(&mut self.disk_bus)).show(
                ui,
                |ui, _| {
                    for (value, name, words) in DISK_BUSES {
                        Radio::new(value.to_owned())
                            .label(if value == recommended {
                                format!("{name} (recommended)")
                            } else {
                                name.to_owned()
                            })
                            .show(ui);
                        detail(ui, words);
                    }
                },
            );
        });
        if self.guest == "windows" {
            Text::new(if self.virtio_win.is_some() {
                "Windows has no VirtIO drivers of its own: Setup is given virtio-win's, which this computer has, so it lists a VirtIO disk without Load driver, also when you install Windows yourself. NVMe and SATA need no drivers."
            } else {
                "Windows has no VirtIO drivers of its own, and this computer has no virtio-win ISO: NVMe and SATA work without them."
            })
            .shade(Shade::Faint)
            .show(ui);
        }
    }

    fn disk_page(&mut self, ui: &mut Ui) {
        let windows = self.guest == "windows";
        GroupBox::new("Disk", None).show(ui, |ui, _| {
            ui.set_min_width(GROUP_WIDTH);
            RadioGroup::new("Disk", Bind::bound(&mut self.disk)).show(ui, |ui, _| {
                Radio::new(DiskChoice::New)
                    .label("Create a new virtual disk")
                    .show(ui);
                detail(ui, "A file in the VM's folder that the guest sees as a whole disk; it moves and copies with the VM.");
                Radio::new(DiskChoice::Existing)
                    .label("Use a copy of an existing disk image")
                    .show(ui);
                detail(ui, "A qcow2 or raw image on this computer, such as a Linux cloud image. It's copied into the VM and grown to the next page's size; the original stays as it is.");
                Radio::new(DiskChoice::None)
                    .label("No disk")
                    .enabled(!windows)
                    .show(ui);
                detail(ui, "For a live ISO that runs without being installed.");
            });
        });
        if self.disk != DiskChoice::Existing {
            return;
        }
        let can_browse = self.can_browse;
        let shown = Field::new("Disk image")
            .help(Help::Text("Browse for it, or paste its path.".into()))
            .show(ui, |ui, _| {
                let mut row = PathRow::new("Disk image", Bind::bound(&mut self.disk_image))
                    .placeholder("/home/me/Downloads/disk.qcow2");
                if !can_browse {
                    row = row.browse_reason("This window can't show file dialogs: type the path.");
                }
                row.show(ui)
            });
        if shown.inner.is_some_and(|row| row.browse) {
            self.browse = Some((PickFor::WizardImage, "Choose a Disk Image", DISK_PICK));
        }
        if self.cloud_init_blocker().is_none() {
            Checkbox::new(Bind::bound(&mut self.cloud_init))
                .label("Set up with cloud-init: an account your vmcraft SSH key logs in to, for Connect Now")
                .show(ui);
            if self.cloud_init {
                let placeholder = if self.default_user.is_empty() {
                    "your user name".to_owned()
                } else {
                    self.default_user.clone()
                };
                TextField::new("Account name", Bind::bound(&mut self.guest_user))
                    .placeholder(placeholder)
                    .show(ui);
            }
        }
    }

    fn capacity_page(&mut self, ui: &mut Ui) {
        Field::new("Maximum disk size (GiB)").show(ui, |ui, _| {
            TextField::new("Maximum disk size (GiB)", Bind::bound(&mut self.disk_gib)).show(ui)
        });
        if let Some(os) = self.chosen() {
            Text::new(format!("Recommended for {}: {} GiB", os.name, os.disk_gib))
                .shade(Shade::Faint)
                .show(ui);
        }
        if self.source == Source::CloudImage {
            Text::new("The cloud image is copied into the VM and grown to this size.")
                .shade(Shade::Faint)
                .show(ui);
        } else if self.disk == DiskChoice::Existing {
            Text::new("The copy is grown to this size when it's smaller.")
                .shade(Shade::Faint)
                .show(ui);
        }
        if !self.allocatable() {
            return;
        }
        ui.add_space(6.0);
        Checkbox::new(Bind::bound(&mut self.allocate))
            .label("Allocate all of the disk's room now")
            .show(ui);
        Text::new("Taking the whole size now means the guest never finds this computer's disk full, and writing can be a little faster, but the room is used at once. Otherwise the disk starts small and grows as the guest fills it.")
            .shade(Shade::Faint)
            .show(ui);
    }

    fn disk_file_page(&mut self, ui: &mut Ui) {
        let name = if self.name.trim().is_empty() {
            "vm"
        } else {
            self.name.trim()
        };
        let path = format!(
            "{}/{name}.{}/disks/disk0.qcow2",
            self.folder.trim().trim_end_matches('/'),
            vm_core::branding::BUNDLE_EXTENSION
        );
        GroupBox::new("Disk file", None).show(ui, |ui, _| {
            ui.set_min_width(GROUP_WIDTH);
            Text::new(format!(
                "A {} GiB disk is made in the VM's own folder, as one qcow2 file:",
                self.disk_gib.trim()
            ))
            .show(ui);
            egui::Frame::new()
                .fill(egui::Color32::WHITE)
                .stroke(egui::Stroke::new(1.0, rgb(0xc8, 0xc8, 0xc8)))
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    Text::new(path.clone()).show(ui);
                });
            Text::new("It stays with the VM: moving, copying or exporting the VM takes it along.")
                .shade(Shade::Faint)
                .show(ui);
        });
    }

    /// The Ready page; true when Customize Hardware was pressed.
    fn ready_page(&mut self, ui: &mut Ui) -> bool {
        Text::new("The VM will be made with these settings:").show(ui);
        egui::Frame::new()
            .fill(egui::Color32::WHITE)
            .stroke(egui::Stroke::new(1.0, rgb(0xc8, 0xc8, 0xc8)))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        egui::Grid::new("wizard-ready")
                            .num_columns(2)
                            .min_col_width(130.0)
                            .spacing([12.0, 3.0])
                            .show(ui, |ui| {
                                for (label, value) in self.ready_rows() {
                                    Text::new(format!("{label}:")).shade(Shade::Muted).show(ui);
                                    // Long paths wrap rather than widen the window.
                                    ui.vertical(|ui| {
                                        ui.set_max_width(WIZARD_BAND - 180.0);
                                        Text::new(value).show(ui);
                                    });
                                    ui.end_row();
                                }
                            });
                        // What else happens, under the table.
                        ui.add_space(6.0);
                        for note in self.notes() {
                            Text::new(note).shade(Shade::Faint).show(ui);
                        }
                    });
            });
        Button::new("Customize Hardware…")
            .tooltip("Make the VM now and open its Settings, to change any of its hardware before it starts.")
            .show(ui)
            .clicked()
    }

    /// Regular or Isolated, as two cards with what each gains and costs, and what this
    /// computer gives an isolated VM (M8.11).
    fn sharing_part(&mut self, ui: &mut Ui) {
        let fit = self.fit.clone();
        let partially = fit
            .as_ref()
            .is_some_and(|fit| fit.error.is_none() && fit.partial());
        let isolated = self.isolated();
        let cost = fit.as_ref().filter(|fit| fit.error.is_none()).map_or_else(
            || "Holds its cores and all its memory while it runs, used or not.".to_owned(),
            IsolationFit::cost,
        );
        RadioGroup::new("How it shares this computer", Bind::bound(&mut self.sharing)).show(
            ui,
            |ui, _| {
                ui.horizontal_top(|ui| {
                    card(ui, !isolated, |ui| {
                        Radio::new("regular".to_owned()).label("Regular").show(ui);
                        Text::new("Shares processors and memory with other VMs and this computer's programs.")
                            .show(ui);
                        gains_costs(
                            ui,
                            "Starts anywhere, any time. Unused memory goes back to the computer. Suspend and move work as usual.",
                            "A busy neighbour can slow it, now and then.",
                        );
                    });
                    card(ui, isolated, |ui| {
                        Radio::new("isolated".to_owned())
                            .label(if partially {
                                "Isolated (partially, here)"
                            } else {
                                "Isolated"
                            })
                            .show(ui);
                        Text::new("Cores and memory of its own, so busy neighbours can't slow it.")
                            .show(ui);
                        gains_costs(
                            ui,
                            "Steady speed for timing-sensitive work: audio, trading, tests, real-time.",
                            &cost,
                        );
                    });
                });
            },
        );
        if !self.isolated() {
            return;
        }
        let Some(fit) = fit else {
            Text::new("Asking what this computer gives it…")
                .shade(Shade::Muted)
                .show(ui);
            return;
        };
        if let Some(why) = &fit.error {
            Text::new(format!(
                "This computer couldn't say what it gives an isolated VM: {why}"
            ))
            .shade(Shade::Muted)
            .show(ui);
            return;
        }
        Text::new("What this computer gives it")
            .role(TypeRole::Label)
            .show(ui);
        ui.horizontal_wrapped(|ui| {
            for row in &fit.rows {
                chip(ui, row);
            }
        });
        for row in fit.rows.iter().filter(|row| !row.given()) {
            Text::new(format!("{}: {}", row.item, row.detail))
                .shade(Shade::Faint)
                .show(ui);
        }
        if fit.cores_total > 0 {
            Text::new(format!("Cores while it runs: {}", fit.remain()))
                .role(TypeRole::Label)
                .show(ui);
            core_bar(ui, &fit);
        }
    }
}

/// A choice's description, under it and in from its circle, as wide as the page lets.
fn detail(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(26.0);
        ui.vertical(|ui| {
            Text::new(text.to_owned()).shade(Shade::Muted).show(ui);
        });
    });
}

/// The band over a page: its title, the step at the right, and its question below.
fn band(ui: &mut Ui, title: &str, question: &str, step: &str) {
    egui::Frame::new()
        .fill(egui::Color32::WHITE)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(WIZARD_BAND - 24.0);
            ui.horizontal(|ui| {
                Text::new(title.to_owned()).role(TypeRole::Title).show(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    Text::new(step.to_owned()).shade(Shade::Muted).show(ui);
                });
            });
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    Text::new(question.to_owned()).show(ui);
                });
            });
        });
    let rule = ui.available_rect_before_wrap();
    ui.painter().hline(
        rule.left()..=rule.left() + WIZARD_BAND,
        rule.top(),
        egui::Stroke::new(1.0, rgb(0xc8, 0xc8, 0xc8)),
    );
}

/// The Welcome page's panel: vmcraft's own, drawn here: its name over a deep blue,
/// and three screens stacked one in front of another, for the VMs it keeps.
fn welcome_art(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ART_WIDTH, ART_HEIGHT), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, rgb(0x0b, 0x35, 0x62));
    painter.text(
        rect.left_top() + egui::vec2(16.0, 20.0),
        egui::Align2::LEFT_TOP,
        vm_core::branding::DISPLAY_NAME,
        egui::FontId::proportional(24.0),
        egui::Color32::WHITE,
    );
    painter.text(
        rect.left_top() + egui::vec2(16.0, 52.0),
        egui::Align2::LEFT_TOP,
        "Virtual machines",
        egui::FontId::proportional(13.0),
        rgb(0xbf, 0xd6, 0xf2),
    );
    let screens = [
        rgb(0x1f, 0x5c, 0x9e),
        rgb(0x3d, 0x7f, 0xc4),
        rgb(0x7f, 0xb0, 0xe8),
    ];
    for (at, color) in screens.into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let step = at as f32 * 20.0;
        let screen = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 18.0 + step, rect.bottom() - 170.0 + step),
            egui::vec2(96.0, 64.0),
        );
        painter.rect_filled(screen, 3.0, color);
        painter.rect_filled(
            screen.shrink2(egui::vec2(6.0, 6.0)),
            1.0,
            rgb(0x0b, 0x35, 0x62).gamma_multiply(0.55),
        );
    }
    // The front screen's stand.
    let front = egui::pos2(
        rect.left() + 18.0 + 40.0 + 48.0,
        rect.bottom() - 170.0 + 40.0 + 64.0,
    );
    painter.line_segment(
        [front, front + egui::vec2(0.0, 10.0)],
        egui::Stroke::new(3.0, screens[2]),
    );
    painter.line_segment(
        [
            front + egui::vec2(-16.0, 11.0),
            front + egui::vec2(16.0, 11.0),
        ],
        egui::Stroke::new(3.0, screens[2]),
    );
}

/// One of the sharing cards: a white panel, outlined in blue when chosen.
fn card(ui: &mut Ui, chosen: bool, add: impl FnOnce(&mut Ui)) {
    let (fill, stroke) = if chosen {
        (rgb(0xee, 0xf4, 0xfc), egui::Stroke::new(2.0, BLUE))
    } else {
        (
            egui::Color32::WHITE,
            egui::Stroke::new(1.0, rgb(0xd9, 0xd9, 0xd9)),
        )
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(2.0)
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(CARD_WIDTH);
            ui.vertical(add);
        });
}

/// A card's Gains and Costs.
fn gains_costs(ui: &mut Ui, gains: &str, costs: &str) {
    Text::new("Gains").role(TypeRole::Label).show(ui);
    Text::new(gains.to_owned()).shade(Shade::Muted).show(ui);
    Text::new("Costs").role(TypeRole::Label).show(ui);
    Text::new(costs.to_owned()).shade(Shade::Muted).show(ui);
}

/// A setting as a chip: ✓ given, – not here.
fn chip(ui: &mut Ui, row: &FitRow) {
    let (mark, fill, ink, edge) = if row.given() {
        (
            "✓",
            rgb(0xec, 0xf6, 0xee),
            rgb(0x1f, 0x6b, 0x30),
            rgb(0xc6, 0xe2, 0xcc),
        )
    } else {
        (
            "–",
            rgb(0xf3, 0xf3, 0xf3),
            rgb(0x6a, 0x6a, 0x6a),
            rgb(0xdd, 0xdd, 0xdd),
        )
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, edge))
        .corner_radius(2.0)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(format!("{mark} {}", row.item)).color(ink));
        });
}

/// The computer's cores: the VM's in blue, QEMU's lighter, the rest grey.
fn core_bar(ui: &mut Ui, fit: &IsolationFit) {
    let total = usize::try_from(fit.cores_total.min(256)).unwrap_or(0);
    let vm = usize::try_from(fit.cores_vm).unwrap_or(0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for at in 0..total {
            let color = if at < vm {
                BLUE
            } else if at == vm && fit.emulator_core {
                rgb(0x7f, 0xa9, 0xdc)
            } else {
                rgb(0xd9, 0xd9, 0xd9)
            };
            let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 12.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 2.0, color);
        }
    });
    Text::new("Blue: this VM · light blue: QEMU's own work · grey: this computer and other VMs")
        .shade(Shade::Faint)
        .show(ui);
}
