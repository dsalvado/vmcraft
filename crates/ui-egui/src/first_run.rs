//! Set Up This Computer (M9.3): the screen the desktop app opens at its first launch,
//! and again while something VMs need is missing; Help > Check This Computer opens it
//! any time.
//!
//! Built from `host.readiness` (every item, its level, state and fix) and
//! `host.setup-status` (what the system setup installs, explained before the
//! administrator's password is asked for). What the setup fixes is fixed with one
//! password; packages are named, with the command for this computer's distribution
//! (Copy) and the others', a link to the guide, and the publisher's download page where
//! there's no package (UI.17); commands come with a Copy button; the rest says what to
//! do. Then straight to the New Virtual Machine wizard.

use craft::behavior::IconId;
use craft::theme::variant::{Emphasis, Tone, Variant};
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Icon, Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use craft::ui::primitives::IconSpec;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use egui::Ui;
use serde_json::Value;
use vm_core::branding::DISPLAY_NAME;

use crate::dialogs::Outcome;

/// Most items read from one answer; the engine sends about a dozen.
const MAX_ITEMS: usize = 32;
/// Most install commands read for one part.
const MAX_FAMILIES: usize = 8;
/// Longest text kept from one field.
const MAX_TEXT: usize = 600;
/// The screen's width: one column, as a wizard page.
const WIDTH: f32 = 640.0;
/// How tall the list may grow before it scrolls.
const LIST_HEIGHT: f32 = 380.0;

/// How much an item matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Required,
    Recommended,
    Optional,
}

/// What was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ok,
    Low,
    Missing,
}

/// How a missing item gets fixed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    None,
    /// The system setup fixes it.
    Setup,
    /// A package to install.
    Install(Install),
    /// A command to run, then what else to do.
    Command {
        command: String,
        then: String,
    },
    /// Something only the user can do.
    Manual(String),
    /// The default networks, made with no password (UI.19).
    Networks,
}

/// How to install a missing part.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Install {
    /// Its package on Ubuntu and Debian.
    pub package: String,
    /// The command for each family of distributions: its id (`debian`, `fedora`,
    /// `suse`), the distributions it is for, and the command.
    pub commands: Vec<(String, String, String)>,
    /// The guide's section on getting the parts.
    pub guide: Option<String>,
    /// The publisher's download page, where no distribution packages it.
    pub download: Option<String>,
}

impl Install {
    /// The command for `family`, if it has one.
    pub fn command_for(&self, family: Option<&str>) -> Option<&str> {
        let family = family?;
        self.commands
            .iter()
            .find(|(id, _, _)| id == family)
            .map(|(_, _, command)| command.as_str())
    }
}

/// One thing checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub id: String,
    pub title: String,
    pub level: Level,
    pub state: State,
    pub detail: String,
    pub needed_for: String,
    pub fix: Fix,
}

/// What the screen asks the window to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Run the system setup (one administrator's password), then show the screen again.
    Setup,
    /// Read everything again.
    CheckAgain,
    /// Make the default networks, then show the screen again.
    MakeNetworks,
    /// Mark the screen seen and open the New Virtual Machine wizard.
    CreateVm,
    /// Mark the screen seen and close it.
    Later,
}

/// The screen, read from the backend's answers.
#[derive(Debug, Clone)]
pub struct FirstRun {
    pub checks: Vec<Check>,
    /// Whether nothing required is missing.
    pub ready: bool,
    /// Whether the system setup can run here, or why not.
    pub can_set_up: bool,
    pub why_not: Option<String>,
    /// What the setup installs: its title and what it is for.
    pub setup_explained: Vec<(String, String)>,
    pub error: Option<String>,
    /// This computer's family of distributions (`debian`, `fedora`, `suse`), if known.
    pub family: Option<String>,
    /// A command whose Copy was pressed, for the window to put on the clipboard.
    to_copy: Option<String>,
    /// A web page a link asked for, for the window to open.
    to_open: Option<String>,
    open: bool,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|t| t.chars().take(MAX_TEXT).collect())
}

/// A web address from an answer: only `https://` ones are kept.
fn web_page(value: &Value, key: &str) -> Option<String> {
    text(value, key).filter(|url| url.starts_with("https://") && !url.contains(char::is_whitespace))
}

fn install(fix: &Value) -> Option<Install> {
    let commands = fix
        .get("commands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_FAMILIES)
        .filter_map(|line| {
            Some((
                text(line, "family")?,
                text(line, "systems")?,
                text(line, "command")?,
            ))
        })
        .collect();
    Some(Install {
        package: text(fix, "package")?,
        commands,
        guide: web_page(fix, "guide"),
        download: web_page(fix, "download"),
    })
}

fn check(item: &Value) -> Option<Check> {
    let level = match item.get("level").and_then(Value::as_str)? {
        "required" => Level::Required,
        "recommended" => Level::Recommended,
        "optional" => Level::Optional,
        _ => return None,
    };
    let state = match item.get("state").and_then(Value::as_str)? {
        "ok" => State::Ok,
        "low" => State::Low,
        "missing" => State::Missing,
        _ => return None,
    };
    let fix = item.get("fix").filter(|fix| !fix.is_null());
    let fix = match fix.and_then(|f| f.get("kind")).and_then(Value::as_str) {
        None => Fix::None,
        Some("setup") => Fix::Setup,
        Some("install") => Fix::Install(fix.and_then(install)?),
        Some("command") => Fix::Command {
            command: fix.and_then(|f| text(f, "command"))?,
            then: fix.and_then(|f| text(f, "then")).unwrap_or_default(),
        },
        Some("manual") => Fix::Manual(fix.and_then(|f| text(f, "what"))?),
        Some("networks") => Fix::Networks,
        Some(_) => return None,
    };
    Some(Check {
        id: text(item, "id")?,
        title: text(item, "title")?,
        level,
        state,
        detail: text(item, "detail").unwrap_or_default(),
        needed_for: text(item, "needed_for").unwrap_or_default(),
        fix,
    })
}

impl FirstRun {
    /// The screen from `host.readiness` and `host.setup-status`.
    pub fn new(readiness: Result<Value, String>, setup: Result<Value, String>) -> Self {
        let family = readiness
            .as_ref()
            .ok()
            .and_then(|answer| text(answer, "family"));
        let (checks, ready, can_set_up, why_not, error) = match &readiness {
            Ok(answer) => {
                let mut checks: Vec<Check> = answer
                    .get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .take(MAX_ITEMS)
                    .filter_map(check)
                    .collect();
                checks.sort_by_key(|check| check.level);
                (
                    checks,
                    answer.get("ready").and_then(Value::as_bool) == Some(true),
                    answer.get("can_set_up").and_then(Value::as_bool) == Some(true),
                    text(answer, "why_not"),
                    None,
                )
            }
            Err(why) => (Vec::new(), false, false, None, Some(why.clone())),
        };
        let setup_explained = setup
            .ok()
            .as_ref()
            .and_then(|answer| answer.get("items"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_ITEMS)
            .filter_map(|item| Some((text(item, "title")?, text(item, "explanation")?)))
            .collect();
        Self {
            checks,
            ready,
            can_set_up,
            why_not,
            setup_explained,
            error,
            family,
            to_copy: None,
            to_open: None,
            open: true,
        }
    }

    /// Whether the screen opens at launch: before it was seen, and while something
    /// required is missing.
    pub fn wanted(readiness: &Value) -> bool {
        readiness.get("first_run_done").and_then(Value::as_bool) != Some(true)
            || readiness.get("ready").and_then(Value::as_bool) != Some(true)
    }

    /// The items not ok, most important first.
    pub fn to_fix(&self) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(|check| check.state != State::Ok)
    }

    /// The items the system setup fixes.
    pub fn by_setup(&self) -> Vec<&Check> {
        self.to_fix()
            .filter(|check| check.fix == Fix::Setup)
            .collect()
    }

    /// A command whose Copy was pressed.
    pub fn take_copy(&mut self) -> Option<String> {
        self.to_copy.take()
    }

    /// A web page a link asked for.
    pub fn take_open(&mut self) -> Option<String> {
        self.to_open.take()
    }

    /// The line under the title.
    pub fn verdict(&self) -> (Tone, String) {
        let missing = self.to_fix().count();
        if self.error.is_some() {
            return (Tone::Bad, "This computer couldn't be checked.".into());
        }
        if !self.ready {
            let required = self
                .to_fix()
                .filter(|check| check.level == Level::Required)
                .count();
            let missing = if required == 1 {
                "1 thing they need is missing".to_owned()
            } else {
                format!("{required} things they need are missing")
            };
            return (Tone::Bad, format!("VMs can't run here yet: {missing}."));
        }
        match missing {
            0 => (Tone::Good, "This computer has everything VMs need.".into()),
            1 => (
                Tone::Good,
                "VMs can run here. One more thing is worth setting up.".into(),
            ),
            n => (
                Tone::Good,
                format!("VMs can run here. {n} more things are worth setting up."),
            ),
        }
    }

    /// Draws the screen; an answer when a button was pressed.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let mut next: Option<Next> = None;
        let mut open = self.open;
        let buttons = [
            FooterButton::new("Create a Virtual Machine…", DialogRole::Accept).enabled(self.ready),
            FooterButton::new("Check Again", DialogRole::Other),
            FooterButton::new("Later", DialogRole::Cancel),
        ];
        let (tone, verdict) = self.verdict();
        let by_setup: Vec<Check> = self.by_setup().into_iter().cloned().collect();
        let others: Vec<Check> = self
            .to_fix()
            .filter(|check| check.fix != Fix::Setup)
            .cloned()
            .collect();
        let met: Vec<Check> = self
            .checks
            .iter()
            .filter(|check| check.state == State::Ok)
            .cloned()
            .collect();
        let mut asked = Asked::default();
        let family = self.family.clone();
        let family = family.as_deref();
        let shown = Dialog::new("Set Up This Computer")
            .opened(Bind::bound(&mut open))
            .buttons(buttons)
            .show(ui, |ui, _| {
                ui.set_width(WIDTH);
                ui.set_max_width(WIDTH);
                Stack::new().gap(Gap::Stack).fill_width().show(ui, |ui, _| {
                    Text::new(format!(
                        "{DISPLAY_NAME} checked what VMs need on this computer."
                    ))
                    .show(ui);
                    let _ = Notice::new(tone, verdict.clone())
                        .layout(NoticeLayout::Bar)
                        .show(ui);
                    if let Some(error) = &self.error {
                        Text::new(error.clone()).shade(Shade::Muted).show(ui);
                    }
                    egui::ScrollArea::vertical()
                        .max_height(LIST_HEIGHT)
                        .auto_shrink([true, true])
                        .show(ui, |ui| {
                            Stack::new().gap(Gap::Stack).fill_width().show(ui, |ui, _| {
                                // What blocks VMs first, then what one password fixes,
                                // then the rest.
                                asked = std::mem::take(&mut asked).or(other_part(
                                    ui,
                                    &others,
                                    &[Level::Required],
                                    family,
                                ));
                                if !by_setup.is_empty() {
                                    next = next.or(self.setup_part(ui, &by_setup));
                                }
                                asked = std::mem::take(&mut asked).or(other_part(
                                    ui,
                                    &others,
                                    &[Level::Recommended, Level::Optional],
                                    family,
                                ));
                                if !met.is_empty() {
                                    met_part(ui, &met);
                                }
                            });
                        });
                });
            });
        self.open = open;
        if asked.copy.is_some() {
            self.to_copy = asked.copy;
        }
        if asked.page.is_some() {
            self.to_open = asked.page;
        }
        if asked.networks {
            next = next.or(Some(Next::MakeNetworks));
        }
        let next = next.or(match (shown.output.picked, shown.output.closed) {
            (Some(0), _) => Some(Next::CreateVm),
            (Some(1), _) => Some(Next::CheckAgain),
            (Some(_), _) | (_, Some(_)) => Some(Next::Later),
            _ => None,
        });
        next.map(|next| Ok(Outcome::FirstRun(next)))
    }

    /// What one setup fixes: each item, what the setup installs, and the button.
    fn setup_part(&self, ui: &mut Ui, fixes: &[Check]) -> Option<Next> {
        let mut next = None;
        Stack::new().gap(Gap::Item).fill_width().show(ui, |ui, _| {
            Text::new("Fixed with one password")
                .role(TypeRole::Label)
                .tone(Tone::Warn)
                .show(ui);
            for check in fixes {
                let _ = Notice::new(
                    tone_of(check),
                    format!("{} Needed for: {}", check.detail, check.needed_for),
                )
                .layout(NoticeLayout::Inline)
                .title(check.title.clone())
                .show(ui);
            }
            Text::new("The setup asks for an administrator's password once and installs:")
                .shade(Shade::Muted)
                .show(ui);
            for (title, explanation) in &self.setup_explained {
                Text::new(format!("{title}: {explanation}"))
                    .shade(Shade::Faint)
                    .show(ui);
            }
            if let Some(why) = self.why_not.as_ref().filter(|_| !self.can_set_up) {
                Text::new(why.clone()).shade(Shade::Muted).show(ui);
            }
            if Button::new("Fix with One Password…")
                .enabled(self.can_set_up)
                .show(ui)
                .clicked()
            {
                next = Some(Next::Setup);
            }
        });
        next
    }
}

/// What the user does themselves: packages, commands and manual steps, for each of
/// `levels`. A command to copy and a page to open, when one was asked for.
fn other_part(ui: &mut Ui, checks: &[Check], levels: &[Level], family: Option<&str>) -> Asked {
    let mut asked = Asked::default();
    for &level in levels {
        let title = match level {
            Level::Required => "Needed",
            Level::Recommended => "Recommended",
            Level::Optional => "Optional",
        };
        let rows: Vec<&Check> = checks.iter().filter(|c| c.level == level).collect();
        if rows.is_empty() {
            continue;
        }
        Stack::new().gap(Gap::Item).fill_width().show(ui, |ui, _| {
            let tone = match level {
                Level::Required => Tone::Bad,
                Level::Recommended => Tone::Warn,
                Level::Optional => Tone::Info,
            };
            Text::new(title).role(TypeRole::Label).tone(tone).show(ui);
            for check in &rows {
                ui.push_id(&check.id, |ui| {
                    asked = std::mem::take(&mut asked).or(other_row(ui, check, family));
                });
            }
        });
    }
    asked
}

/// One thing the user does: what's wrong and how to fix it, with the install commands
/// and links for a package.
fn other_row(ui: &mut Ui, check: &Check, family: Option<&str>) -> Asked {
    let mut asked = Asked::default();
    let here = match &check.fix {
        Fix::Install(install) => install.command_for(family),
        _ => None,
    };
    let how = match &check.fix {
        Fix::Install(install) => match (here, &install.download) {
            (Some(command), _) => format!("Install it with: {command}"),
            (None, Some(_)) => format!(
                "{DISPLAY_NAME} doesn't download it: get it from its publisher's page, then choose it in Edit \u{203a} Preferences."
            ),
            (None, None) => format!(
                "Install {} from your distribution's packages (craft-launcher installs it too).",
                install.package
            ),
        },
        Fix::Command { command, then } => format!("Run {command}. {then}"),
        Fix::Manual(what) => what.clone(),
        Fix::Networks => format!(
            "{DISPLAY_NAME} makes them now, with no password: they are only recorded, and made when a VM first uses one."
        ),
        Fix::None | Fix::Setup => String::new(),
    };
    let mut notice = Notice::new(
        tone_of(check),
        format!("{} Needed for: {}\n{how}", check.detail, check.needed_for),
    )
    .layout(NoticeLayout::Inline)
    .title(check.title.clone());
    let to_copy = match &check.fix {
        Fix::Command { command, .. } => Some(command.clone()),
        Fix::Install(_) => here.map(str::to_owned),
        _ => None,
    };
    if to_copy.is_some() {
        notice = notice.action(NoticeAction::new("Copy Command"));
    } else if check.fix == Fix::Networks {
        notice = notice.action(NoticeAction::new("Make Networks"));
    }
    if notice.show(ui).action.is_some() {
        asked.networks = check.fix == Fix::Networks;
        asked.copy = to_copy;
    }
    if let Fix::Install(install) = &check.fix {
        // The other distributions' commands, under this computer's.
        let others: Vec<&(String, String, String)> = install
            .commands
            .iter()
            .filter(|(id, _, _)| Some(id.as_str()) != family || here.is_none())
            .collect();
        for (_, systems, command) in others {
            Text::new(format!("On {systems}: {command}"))
                .shade(Shade::Muted)
                .show(ui);
        }
        let link = Variant::look(Emphasis::Ghost, Tone::Accent);
        Row::new().gap(Gap::Item).wrap(true).show(ui, |ui, _| {
            if let Some(download) = &install.download
                && Button::new("Download Page")
                    .variant(link)
                    .show(ui)
                    .clicked()
            {
                asked.page = Some(download.clone());
            }
            if let Some(guide) = &install.guide
                && Button::new("How to Get It")
                    .variant(link)
                    .show(ui)
                    .clicked()
            {
                asked.page = Some(guide.clone());
            }
        });
    }
    asked
}

/// What a row of [`other_part`] was asked for.
#[derive(Debug, Default)]
struct Asked {
    /// A command to copy.
    copy: Option<String>,
    /// A web page to open.
    page: Option<String>,
    /// Make the default networks.
    networks: bool,
}

impl Asked {
    /// The first of each that was asked for.
    fn or(self, other: Asked) -> Asked {
        Asked {
            copy: self.copy.or(other.copy),
            page: self.page.or(other.page),
            networks: self.networks || other.networks,
        }
    }
}

/// The items already in place, one line each.
fn met_part(ui: &mut Ui, checks: &[Check]) {
    Stack::new().gap(Gap::Item).fill_width().show(ui, |ui, _| {
        Text::new(format!("In place ({})", checks.len()))
            .role(TypeRole::Label)
            .tone(Tone::Good)
            .show(ui);
        for check in checks {
            Row::new().wrap(true).show(ui, |ui, _| {
                Icon::new(IconSpec::svg(IconId::new("check")))
                    .tone(Tone::Good)
                    .label("In place")
                    .show(ui);
                Text::new(format!("{}: {}", check.title, check.detail))
                    .shade(Shade::Muted)
                    .show(ui);
            });
        }
    });
}

fn tone_of(check: &Check) -> Tone {
    match (check.level, check.state) {
        (_, State::Ok) => Tone::Good,
        (Level::Required, _) => Tone::Bad,
        (Level::Recommended, _) => Tone::Warn,
        (Level::Optional, _) => Tone::Info,
    }
}

#[cfg(test)]
mod tests;
