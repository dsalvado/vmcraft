//! Edit > Preferences: settings of this computer rather than of one VM (M9.8).
//!
//! Three pages, each over commands the engine already has:
//! - **OS Images**: the folder downloaded OS images are kept in (`catalog.images`,
//!   `catalog.set-image-cache`), and each image moved to a backup folder, brought
//!   back or deleted (`catalog.archive-image`, `catalog.restore-image`,
//!   `catalog.remove-image`).
//! - **Guest Tools**: the virtio-win ISO Windows VMs get their drivers from
//!   (`host.info`'s `virtio_win`, `host.virtio-win`).
//! - **Isolation**: how much memory isolated VMs may hold in huge pages, and whether
//!   this computer's own programs are kept off their cores (`host.isolation`,
//!   `host.allow-huge-pages`, `host.keep-host-off-cores`); both ask for an
//!   administrator's password.
//!
//! Each action answers with one [`Outcome::Run`]; the window runs it and opens the
//! dialog again on the same page, read afresh.

use craft::behavior::keyed;
use craft::ui::buttons::Button;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{
    Bind, Entry, Gap, Props as _, Show as _, ShowCollection as _, ShowContainer as _,
};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, Help};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::patterns::form_dialogs::PathRow;
use craft::ui::pickers::Select;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use craft::ui::tabs::{Tab, TabStrip};
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Value, json};

use crate::backend::{Pick, PickFor};
use crate::dialogs::{Outcome, run};
use crate::look;
use crate::moves::size_text;
use crate::new_vm::clean_path;

/// The pages, in the order the tabs show them.
pub const IMAGES: usize = 0;
pub const TOOLS: usize = 1;
pub const ISOLATION: usize = 2;
const PAGES: [(usize, &str); 3] = [
    (IMAGES, "OS Images"),
    (TOOLS, "Guest Tools"),
    (ISOLATION, "Isolation"),
];

/// The longest text kept from a backend answer.
const MAX_TEXT: usize = 400;
/// The most images and OSes read from an answer.
const MAX_ROWS: usize = 256;
/// The most MiB of huge pages `host.allow-huge-pages` takes (64 TiB).
pub const MAX_HUGE_PAGES_MIB: u64 = 64 * 1024 * 1024;

/// A file dialog the window is asked to show: what for, its title and what it picks.
pub type Browse = (PickFor, &'static str, Pick);

const ISO_PICK: Pick = Pick::File {
    filter: "Disc images",
    extensions: &["iso"],
};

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

/// A downloaded OS image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRow {
    pub os: String,
    pub name: String,
    pub bytes: u64,
}

/// The virtio-win ISO this computer offers, or why there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtioWin {
    Found { path: String, version: String },
    Missing(String),
    Unknown,
}

#[derive(Debug, Clone)]
pub struct Preferences {
    pub page: usize,
    /// Where images are kept now.
    pub folder: String,
    /// The user chose it (else it is the default, in the cache folder).
    pub chosen: bool,
    /// A chosen folder that isn't there (a drive not connected).
    pub missing: bool,
    pub images: Vec<ImageRow>,
    pub total: u64,
    /// The folder typed or browsed to, for Use This Folder.
    pub new_folder: String,
    /// Move the images already downloaded along.
    pub move_images: bool,
    /// The backup folder for Move to Backup and Bring Back.
    pub backup: String,
    /// The catalog's OSes (id, name), for Bring Back.
    pub oses: Vec<(String, String)>,
    /// The OS whose image Bring Back brings back.
    pub restore_os: String,
    pub virtio_win: VirtioWin,
    pub virtio_path: String,
    /// MiB of huge pages isolated VMs may hold, as the helper says; `Err` says why it
    /// can't be known.
    pub huge_pages: Result<u64, String>,
    pub huge_pages_text: String,
    /// Whether host programs are kept off isolated VMs' cores; `Err` says why it can't
    /// be known.
    pub host_cores: Result<bool, String>,
    /// Answers that couldn't be read.
    pub errors: Vec<String>,
    browse: Option<Browse>,
    open: bool,
}

/// What the helper said in `field` of `host.isolation`'s answer, or why it couldn't.
fn helper_field<'a>(isolation: &'a Value, field: &str) -> Result<&'a Value, String> {
    match isolation.get(field) {
        Some(value) if value.get("unknown").is_some() => Err(text(value, "unknown")),
        Some(value) => Ok(value),
        None => Err("The answer didn't say.".into()),
    }
}

impl Preferences {
    /// The dialog on `page`, from `catalog.images`, `catalog.list`, `host.info` and
    /// `host.isolation`.
    pub fn new(
        page: usize,
        images: Result<Value, String>,
        catalog: Result<Value, String>,
        info: Result<Value, String>,
        isolation: Result<Value, String>,
    ) -> Self {
        let mut errors = Vec::new();
        let mut read = |answer: Result<Value, String>| match answer {
            Ok(value) => value,
            Err(error) => {
                errors.push(error.chars().take(MAX_TEXT).collect());
                Value::Null
            }
        };
        let images = read(images);
        let catalog = read(catalog);
        let info = read(info);
        let isolation_answer = read(isolation);
        let rows: Vec<ImageRow> = images
            .get("images")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_ROWS)
            .map(|image| ImageRow {
                os: text(image, "os"),
                name: text(image, "name"),
                bytes: image.get("bytes").and_then(Value::as_u64).unwrap_or(0),
            })
            .collect();
        let oses: Vec<(String, String)> = catalog
            .get("oses")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_ROWS)
            .map(|os| (text(os, "id"), text(os, "name")))
            .filter(|(id, _)| !id.is_empty())
            .collect();
        let virtio_win = match info.get("virtio_win") {
            Some(found) if found.get("missing").is_some() => {
                VirtioWin::Missing(text(found, "missing"))
            }
            Some(found) if found.get("path").is_some() => VirtioWin::Found {
                path: text(found, "path"),
                version: text(found, "version"),
            },
            _ => VirtioWin::Unknown,
        };
        let huge_pages = helper_field(&isolation_answer, "huge_pages_allowance").map(|status| {
            status
                .get("allowed_mib")
                .and_then(Value::as_u64)
                .unwrap_or(0)
        });
        let host_cores = helper_field(&isolation_answer, "host_cores").map(|status| {
            status
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        });
        let folder = text(&images, "folder");
        let chosen = images.get("chosen").and_then(Value::as_bool) == Some(true);
        Self {
            page: if PAGES.iter().any(|(p, _)| *p == page) {
                page
            } else {
                IMAGES
            },
            missing: images.get("available").and_then(Value::as_bool) == Some(false),
            new_folder: folder.clone(),
            folder,
            chosen,
            total: rows.iter().map(|image| image.bytes).sum(),
            images: rows,
            move_images: true,
            backup: String::new(),
            restore_os: oses.first().map(|(id, _)| id.clone()).unwrap_or_default(),
            oses,
            virtio_path: match &virtio_win {
                VirtioWin::Found { path, .. } => path.clone(),
                _ => String::new(),
            },
            virtio_win,
            huge_pages_text: huge_pages.as_ref().map(u64::to_string).unwrap_or_default(),
            huge_pages,
            host_cores,
            errors,
            browse: None,
            open: true,
        }
    }

    pub fn reopen(&mut self) {
        self.open = true;
    }

    /// The file dialog asked for, once.
    pub fn take_browse(&mut self) -> Option<Browse> {
        self.browse.take()
    }

    /// The file dialog's answer.
    pub fn picked(&mut self, purpose: PickFor, path: &str) {
        match purpose {
            PickFor::ImageFolder => self.new_folder = clean_path(path),
            PickFor::BackupFolder => self.backup = clean_path(path),
            PickFor::VirtioWinIso => self.virtio_path = clean_path(path),
            _ => {}
        }
    }

    /// Keeps images in the folder typed, moving those downloaded when asked.
    pub fn use_folder(&self) -> Result<Outcome, String> {
        let folder = self.new_folder.trim();
        if !folder.starts_with('/') {
            return Err("Give the image folder's full path, starting with /.".into());
        }
        if folder == self.folder && !self.missing {
            return Err("Images are kept in that folder already.".into());
        }
        Ok(run(
            "catalog.set-image-cache",
            json!({"folder": folder, "move": self.move_images}),
        ))
    }

    /// Goes back to the default folder.
    pub fn default_folder(&self) -> Result<Outcome, String> {
        if !self.chosen {
            return Err("Images are kept in the default folder already.".into());
        }
        Ok(run(
            "catalog.set-image-cache",
            json!({"move": self.move_images}),
        ))
    }

    fn backup_folder(&self) -> Result<&str, String> {
        let folder = self.backup.trim();
        if folder.starts_with('/') {
            Ok(folder)
        } else {
            Err("Choose a backup folder first (its full path, starting with /).".into())
        }
    }

    /// Moves `image` to the backup folder.
    pub fn archive(&self, image: &ImageRow) -> Result<Outcome, String> {
        let folder = self.backup_folder()?;
        Ok(run(
            "catalog.archive-image",
            json!({"os": image.os, "folder": folder}),
        ))
    }

    /// Brings the chosen OS's image back from the backup folder.
    pub fn restore(&self) -> Result<Outcome, String> {
        let folder = self.backup_folder()?;
        if self.restore_os.is_empty() {
            return Err("Choose the OS whose image to bring back.".into());
        }
        Ok(run(
            "catalog.restore-image",
            json!({"os": self.restore_os, "folder": folder}),
        ))
    }

    /// Deletes `image`; it downloads again when next needed.
    pub fn delete(&self, image: &ImageRow) -> Outcome {
        run("catalog.remove-image", json!({"os": image.os}))
    }

    /// Uses the virtio-win ISO typed or browsed to.
    pub fn use_virtio_win(&self) -> Result<Outcome, String> {
        let path = self.virtio_path.trim();
        if !path.starts_with('/') {
            return Err("Give the virtio-win ISO's full path, starting with /.".into());
        }
        Ok(run("host.virtio-win", json!({"path": path})))
    }

    /// Goes back to the virtio-win ISO installed on this computer.
    pub fn installed_virtio_win(&self) -> Outcome {
        run("host.virtio-win", json!({}))
    }

    /// Sets how many MiB of huge pages isolated VMs may hold.
    pub fn allow_huge_pages(&self) -> Result<Outcome, String> {
        let mib = self
            .huge_pages_text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|mib| *mib <= MAX_HUGE_PAGES_MIB)
            .ok_or_else(|| {
                format!("Give the memory in MiB, a whole number from 0 to {MAX_HUGE_PAGES_MIB}.")
            })?;
        if self.huge_pages.as_ref().ok() == Some(&mib) {
            return Err(format!("Isolated VMs may hold {mib} MiB already."));
        }
        Ok(run("host.allow-huge-pages", json!({"mib": mib})))
    }

    /// Turns keeping this computer's programs off isolated VMs' cores on or off.
    pub fn keep_host_off_cores(&self, enabled: bool) -> Outcome {
        run("host.keep-host-off-cores", json!({"enabled": enabled}))
    }

    /// Shows the dialog: `Ok(Outcome::Run)` asks the window to run a command and open
    /// the dialog again; `Ok(Outcome::Closed)` closes it; `Err` is a message.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut answer: Option<Result<Outcome, String>> = None;
        let mut open = self.open;
        let mut picked_page = None;
        let shown = Dialog::new("Preferences")
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons([FooterButton::new("Close", DialogRole::Cancel)])
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    let keys: Vec<usize> = PAGES.iter().map(|(page, _)| *page).collect();
                    let source = keyed(&keys, |key: &usize| *key);
                    let out = TabStrip::new("Preferences pages")
                        .shown(self.page)
                        .show_items(ui, &source, &mut |key, _| {
                            let name = PAGES
                                .iter()
                                .find(|(page, _)| page == key)
                                .map_or("", |(_, name)| *name);
                            Tab::new(name).closable(false)
                        });
                    picked_page = look::tab_picked(out).0.filter(|page| *page != self.page);
                    for error in &self.errors {
                        Text::new(error.clone()).shade(Shade::Muted).show(ui);
                    }
                    answer = match self.page {
                        TOOLS => self.tools_page(ui),
                        ISOLATION => self.isolation_page(ui),
                        _ => self.images_page(ui),
                    };
                });
            });
        self.open = open;
        if let Some(page) = picked_page {
            self.page = page;
        }
        if answer.is_some() {
            return answer;
        }
        shown.output.closed.map(|_| Ok(Outcome::Closed))
    }

    fn images_page(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        Text::new("Downloaded OS images")
            .role(TypeRole::Title)
            .show(ui);
        let kept = if self.chosen {
            format!("Kept in {}.", self.folder)
        } else {
            format!("Kept in {} (the default).", self.folder)
        };
        Text::new(kept).show(ui);
        if self.missing {
            Text::new("That folder isn't there now (a drive not connected?): downloads stop until it is, or until another folder is chosen.")
                .shade(Shade::Muted)
                .show(ui);
        }
        Text::new("VMs never use these files: making a VM copies its image. Moving or deleting them leaves every VM as it is.")
            .shade(Shade::Faint)
            .show(ui);
        if path_field(
            ui,
            "Image folder",
            "Such as a folder on a larger or external disk; made when missing.",
            &mut self.new_folder,
        ) {
            self.browse = Some((PickFor::ImageFolder, "Folder for OS Images", Pick::Folder));
        }
        Checkbox::new(Bind::bound(&mut self.move_images))
            .label("Move the images already downloaded there too")
            .show(ui);
        Row::new().wrap(true).show(ui, |ui, _| {
            if Button::new("Use This Folder").show(ui).clicked() {
                answer = Some(self.use_folder());
            }
            if Button::new("Use the Default Folder")
                .enabled(self.chosen)
                .show(ui)
                .clicked()
            {
                answer = Some(self.default_folder());
            }
        });
        Text::new(format!(
            "{} downloaded, {} in all",
            match self.images.len() {
                1 => "1 image".to_owned(),
                n => format!("{n} images"),
            },
            size_text(self.total)
        ))
        .role(TypeRole::Label)
        .show(ui);
        if path_field(
            ui,
            "Backup folder",
            "Where Move to Backup puts an image, and Bring Back takes it from: such as an external disk.",
            &mut self.backup,
        ) {
            self.browse = Some((PickFor::BackupFolder, "Backup Folder", Pick::Folder));
        }
        for image in self.images.clone() {
            Row::new().wrap(true).show(ui, |ui, _| {
                Text::new(format!("{} ({})", image.name, size_text(image.bytes))).show(ui);
                if Button::new(format!("Move {} to Backup", image.name))
                    .show(ui)
                    .clicked()
                {
                    answer = Some(self.archive(&image));
                }
                if Button::new(format!("Delete {}", image.name))
                    .show(ui)
                    .clicked()
                {
                    answer = Some(Ok(self.delete(&image)));
                }
            });
        }
        if !self.oses.is_empty() {
            let entries: Vec<Entry<String>> = self
                .oses
                .iter()
                .map(|(id, name)| Entry::new(id.clone(), name.clone()))
                .collect();
            Row::new().wrap(true).show(ui, |ui, _| {
                Select::new(
                    "Image to bring back",
                    Bind::bound(&mut self.restore_os),
                    &entries,
                )
                .show(ui);
                if Button::new("Bring Back").show(ui).clicked() {
                    answer = Some(self.restore());
                }
            });
            Text::new("An image brought back is checked against the checksum it was downloaded with first.")
                .shade(Shade::Faint)
                .show(ui);
        }
        answer
    }

    fn tools_page(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        Text::new("virtio-win").role(TypeRole::Title).show(ui);
        let now = match &self.virtio_win {
            VirtioWin::Found { path, version } => {
                format!("Windows VMs get {version}, from {path}.")
            }
            VirtioWin::Missing(why) => format!("There is none: {why}"),
            VirtioWin::Unknown => "Whether there is one couldn't be read.".to_owned(),
        };
        Text::new(now).show(ui);
        Text::new("The drivers, guest agent and clipboard agent Windows guests need. craft-launcher installs one; another can be chosen, such as a newer release.")
            .shade(Shade::Faint)
            .show(ui);
        if path_field(
            ui,
            "virtio-win ISO",
            "It is checked to be a virtio-win ISO before it is used.",
            &mut self.virtio_path,
        ) {
            self.browse = Some((PickFor::VirtioWinIso, "virtio-win ISO", ISO_PICK));
        }
        Row::new().wrap(true).show(ui, |ui, _| {
            if Button::new("Use This ISO").show(ui).clicked() {
                answer = Some(self.use_virtio_win());
            }
            if Button::new("Use the Installed One").show(ui).clicked() {
                answer = Some(Ok(self.installed_virtio_win()));
            }
        });
        answer
    }

    fn isolation_page(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut answer = None;
        Text::new("Isolated VMs").role(TypeRole::Title).show(ui);
        Text::new("Settings this computer gives VMs made with the Isolated preset. Each change asks for an administrator's password.")
            .shade(Shade::Faint)
            .show(ui);
        Text::new("Huge pages").role(TypeRole::Label).show(ui);
        match &self.huge_pages {
            Ok(mib) => {
                Text::new(format!(
                    "Isolated VMs may hold {mib} MiB in huge pages, reserved as each starts and given back when it stops."
                ))
                .show(ui);
                Row::new().wrap(true).show(ui, |ui, _| {
                    TextField::new("Memory (MiB)", Bind::bound(&mut self.huge_pages_text)).show(ui);
                    if Button::new("Allow").show(ui).clicked() {
                        answer = Some(self.allow_huge_pages());
                    }
                });
            }
            Err(why) => {
                Text::new(format!("Can't be set here: {why}"))
                    .shade(Shade::Muted)
                    .show(ui);
            }
        }
        Text::new("This computer's own programs")
            .role(TypeRole::Label)
            .show(ui);
        match self.host_cores {
            Ok(on) => {
                let mut keep = on;
                Checkbox::new(Bind::bound(&mut keep))
                    .label("Keep this computer's programs off the cores isolated VMs hold")
                    .show(ui);
                if keep != on {
                    answer = Some(Ok(self.keep_host_off_cores(keep)));
                }
                Text::new("While an isolated VM runs, this computer's services and sessions use only the other cores; turning it off gives every core back at once.")
                    .shade(Shade::Faint)
                    .show(ui);
            }
            Err(ref why) => {
                Text::new(format!("Can't be set here: {why}"))
                    .shade(Shade::Muted)
                    .show(ui);
            }
        }
        answer
    }
}

/// A path field with Browse; returns whether Browse was pressed.
fn path_field(ui: &mut Ui, label: &str, help: &str, path: &mut String) -> bool {
    let shown = Field::new(label.to_owned())
        .help(Help::Text(help.to_owned().into()))
        .show(ui, |ui, _| {
            PathRow::new(label.to_owned(), Bind::bound(path)).show(ui)
        });
    shown.inner.is_some_and(|row| row.browse)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

    use super::*;

    fn images() -> Value {
        json!({"folder": "/home/u/.cache/vm/images", "chosen": false, "available": true,
               "images": [{"os": "debian-12", "name": "Debian 12\u{1b}[31m", "path": "/x", "bytes": 400_000_000_u64},
                          {"os": "alpine-3", "name": "Alpine 3", "path": "/y", "bytes": 60_000_000_u64}],
               "bytes": 460_000_000_u64})
    }

    fn catalog() -> Value {
        json!({"oses": [{"id": "debian-12", "name": "Debian 12"}, {"id": "", "name": "No id"}]})
    }

    fn info() -> Value {
        json!({"virtio_win": {"path": "/usr/share/virtio-win/virtio-win.iso", "version": "0.1.285", "installer": true}})
    }

    fn isolation() -> Value {
        json!({"huge_pages_allowance": {"allowed_mib": 2048, "added_mib": 0},
               "host_cores": {"unknown": "the system helper isn't running"}})
    }

    fn preferences() -> Preferences {
        Preferences::new(
            IMAGES,
            Ok(images()),
            Ok(catalog()),
            Ok(info()),
            Ok(isolation()),
        )
    }

    fn command(outcome: Result<Outcome, String>) -> (String, Value) {
        match outcome.unwrap() {
            Outcome::Run { id, arguments } => (id, Value::Object(arguments)),
            _ => panic!("expected a command"),
        }
    }

    #[test]
    fn answers_are_read_and_cleaned() {
        let p = preferences();
        assert_eq!(p.images.len(), 2);
        assert_eq!(p.images[0].name, "Debian 12[31m");
        assert_eq!(p.total, 460_000_000);
        assert_eq!(p.oses, vec![("debian-12".into(), "Debian 12".into())]);
        assert_eq!(p.restore_os, "debian-12");
        assert_eq!(
            p.virtio_win,
            VirtioWin::Found {
                path: "/usr/share/virtio-win/virtio-win.iso".into(),
                version: "0.1.285".into()
            }
        );
        assert_eq!(p.huge_pages, Ok(2048));
        assert_eq!(p.huge_pages_text, "2048");
        assert_eq!(p.host_cores, Err("the system helper isn't running".into()));
        assert!(p.errors.is_empty());
    }

    #[test]
    fn failed_answers_are_said_and_the_rest_still_read() {
        let p = Preferences::new(
            9,
            Err("no images".into()),
            Ok(catalog()),
            Ok(json!({"virtio_win": {"missing": "not installed"}})),
            Err("no helper".into()),
        );
        assert_eq!(p.page, IMAGES);
        assert_eq!(
            p.errors,
            vec!["no images".to_owned(), "no helper".to_owned()]
        );
        assert_eq!(p.virtio_win, VirtioWin::Missing("not installed".into()));
        assert!(p.huge_pages.is_err());
        assert!(p.images.is_empty());
    }

    #[test]
    fn the_image_folder_is_checked_before_it_is_asked_for() {
        let mut p = preferences();
        assert!(p.use_folder().unwrap_err().contains("already"));
        assert!(
            p.default_folder()
                .unwrap_err()
                .contains("default folder already")
        );
        p.new_folder = "relative/images".into();
        assert!(p.use_folder().unwrap_err().contains("full path"));
        p.picked(PickFor::ImageFolder, "/mnt/big/images");
        p.move_images = false;
        assert_eq!(
            command(p.use_folder()),
            (
                "catalog.set-image-cache".into(),
                json!({"folder": "/mnt/big/images", "move": false})
            )
        );
        p.chosen = true;
        assert_eq!(
            command(p.default_folder()),
            ("catalog.set-image-cache".into(), json!({"move": false}))
        );
    }

    #[test]
    fn backups_need_a_backup_folder() {
        let mut p = preferences();
        let image = p.images[0].clone();
        assert!(p.archive(&image).unwrap_err().contains("backup folder"));
        assert!(p.restore().unwrap_err().contains("backup folder"));
        p.picked(PickFor::BackupFolder, "/media/usb/backup");
        assert_eq!(
            command(p.archive(&image)),
            (
                "catalog.archive-image".into(),
                json!({"os": "debian-12", "folder": "/media/usb/backup"})
            )
        );
        assert_eq!(
            command(p.restore()),
            (
                "catalog.restore-image".into(),
                json!({"os": "debian-12", "folder": "/media/usb/backup"})
            )
        );
        assert_eq!(
            command(Ok(p.delete(&image))),
            ("catalog.remove-image".into(), json!({"os": "debian-12"}))
        );
    }

    #[test]
    fn virtio_win_and_isolation_commands() {
        let mut p = preferences();
        p.virtio_path = "virtio.iso".into();
        assert!(p.use_virtio_win().unwrap_err().contains("full path"));
        p.picked(PickFor::VirtioWinIso, "/isos/virtio-win-0.1.290.iso");
        assert_eq!(
            command(p.use_virtio_win()),
            (
                "host.virtio-win".into(),
                json!({"path": "/isos/virtio-win-0.1.290.iso"})
            )
        );
        assert_eq!(
            command(Ok(p.installed_virtio_win())),
            ("host.virtio-win".into(), json!({}))
        );
        assert!(p.allow_huge_pages().unwrap_err().contains("already"));
        p.huge_pages_text = "lots".into();
        assert!(p.allow_huge_pages().unwrap_err().contains("whole number"));
        p.huge_pages_text = (MAX_HUGE_PAGES_MIB + 1).to_string();
        assert!(p.allow_huge_pages().is_err());
        p.huge_pages_text = " 4096 ".into();
        assert_eq!(
            command(p.allow_huge_pages()),
            ("host.allow-huge-pages".into(), json!({"mib": 4096}))
        );
        assert_eq!(
            command(Ok(p.keep_host_off_cores(true))),
            ("host.keep-host-off-cores".into(), json!({"enabled": true}))
        );
    }
}
