//! The log viewer (LOG.4): vmcraft's own log (Help > View vmcraft Log, the Home tab) or a
//! VM's (View VM Log on its page and above its console), in a window of its own.
//!
//! Entries come from `log.read` and `vm.log` a page at a time and are shown in a table:
//! time, level, source and the message's first line. The level reads in its colour with
//! its icon (errors red, warnings amber), debug and trace rows are dimmed, and the
//! selected entry's whole text shows under the table. Level filters, search words, the run
//! to show, Next Error, copying the selected entries and showing the log in the file
//! manager are all here; the window only asks the app to run the backend command.
//!
//! What the log holds is hostile text (a guest's output, a planted file): control
//! characters are dropped before anything is drawn.

use craft::behavior::{ColumnKey, ColumnWidth, Selection, keyed};
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::{Radio, RadioGroup};
use craft::ui::contract::{
    Bind, ColumnSpec, Gap, Props as _, Show as _, ShowCollection as _, ShowContainer as _,
};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{CellStatus, List, ListRow, RowInk};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Map, Value, json};

/// The most entries one page asks for.
pub const PAGE: u64 = 2000;

/// The longest message kept for drawing (the engine already caps it at 16 KiB).
const MAX_MESSAGE: usize = 16 * 1024;

/// The longest time, thread or source kept.
const MAX_FIELD: usize = 200;

const TIME: ColumnKey = ColumnKey::new("time");
const LEVEL: ColumnKey = ColumnKey::new("level");
const SOURCE: ColumnKey = ColumnKey::new("source");
const MESSAGE: ColumnKey = ColumnKey::new("message");

/// The levels a viewer can show down to, least severe last, with their words.
pub const LEVELS: [(&str, &str); 5] = [
    ("error", "Errors"),
    ("warn", "Warnings"),
    ("info", "Information"),
    ("debug", "Debug"),
    ("trace", "Everything"),
];

/// Whose log a viewer shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// vmcraft's own: `program` is `desktop`, `agent` or `cli`.
    App { program: String },
    /// A VM's, by its bundle.
    Vm { bundle: String, name: String },
}

impl Source {
    /// The window's title.
    pub fn title(&self) -> String {
        match self {
            Self::App { .. } => format!("{} Log", vm_core::branding::DISPLAY_NAME),
            Self::Vm { name, .. } => format!("Log of {name}"),
        }
    }

    /// Whether `other` is the same log, so opening it again shows the open window.
    pub fn same_log(&self, other: &Source) -> bool {
        match (self, other) {
            (Self::App { .. }, Self::App { .. }) => true,
            (Self::Vm { bundle: a, .. }, Self::Vm { bundle: b, .. }) => a == b,
            _ => false,
        }
    }
}

/// An entry's level, as the engine names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Level {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "error" => Some(Self::Error),
            "warn" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warn => "Warning",
            Self::Info => "Info",
            Self::Debug => "Debug",
            Self::Trace => "Trace",
        }
    }

    /// The level as the log writes it: `ERROR`, `WARN`, `INFO`, `DEBUG`, `TRACE`.
    pub fn tag(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }

    /// The colour the level reads in: errors red, warnings amber.
    pub fn tone(self) -> Tone {
        match self {
            Self::Error => Tone::Bad,
            Self::Warn => Tone::Warn,
            Self::Info => Tone::Info,
            Self::Debug | Self::Trace => Tone::Neutral,
        }
    }
}

/// One entry, as shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The line of the file it starts on: the key that keeps the selection.
    pub line: u64,
    /// As written: `2026-12-15T21:51:47.335Z`; empty for a line not in the log's format.
    pub time: String,
    /// `None` for a line not in the log's format.
    pub level: Option<Level>,
    pub thread: String,
    pub source: String,
    pub message: String,
}

impl Entry {
    /// The time of day the table shows: `21:51:47.335` (UTC).
    pub fn clock(&self) -> &str {
        self.time
            .split_once('T')
            .map_or(self.time.as_str(), |(_, time)| time.trim_end_matches('Z'))
    }

    /// The message's first line, for the table.
    pub fn first_line(&self) -> &str {
        self.message.lines().next().unwrap_or_default()
    }

    /// The entry as it reads in the log, for copying.
    pub fn text(&self) -> String {
        match self.level {
            Some(level) => format!(
                "{} {:<5} [{}] {}: {}",
                self.time,
                level.tag(),
                self.thread,
                self.source,
                self.message
            ),
            None => self.message.clone(),
        }
    }
}

/// A page of a log, as `log.read` or `vm.log` gave it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loaded {
    pub entries: Vec<Entry>,
    /// The log file, for Open Folder.
    pub file: String,
    pub exists: bool,
    /// Its start was left out (a log over 32 MiB).
    pub cut: bool,
    /// The runs there are: 0 the latest.
    pub runs: Vec<u64>,
    /// How many entries match the filters, and where this page starts among them.
    pub total: u64,
    pub offset: u64,
    /// Errors, warnings, information, debug, trace and other lines in the whole log.
    pub counts: [u64; 6],
}

/// `text` without control characters (but its line breaks and tabs), at most `limit` bytes.
fn clean(text: &str, limit: usize) -> String {
    let mut kept = String::new();
    for c in text.chars() {
        if c.is_control() && c != '\n' && c != '\t' {
            continue;
        }
        if kept.len() + c.len_utf8() > limit {
            kept.push('…');
            break;
        }
        kept.push(c);
    }
    kept
}

fn text(value: &Value, key: &str, limit: usize) -> String {
    clean(
        value.get(key).and_then(Value::as_str).unwrap_or_default(),
        limit,
    )
}

fn number(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

impl Loaded {
    /// Reads the backend's answer; whatever can't be read is left out.
    pub fn from_answer(answer: &Value) -> Self {
        let counts = answer.get("counts").cloned().unwrap_or(Value::Null);
        let count = |key: &str| number(&counts, key);
        Self {
            entries: answer
                .get("entries")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(usize::try_from(PAGE).unwrap_or(usize::MAX))
                .map(|entry| Entry {
                    line: number(entry, "line"),
                    time: text(entry, "time", MAX_FIELD),
                    level: entry
                        .get("level")
                        .and_then(Value::as_str)
                        .and_then(Level::parse),
                    thread: text(entry, "thread", MAX_FIELD),
                    source: text(entry, "source", MAX_FIELD),
                    message: text(entry, "message", MAX_MESSAGE),
                })
                .collect(),
            file: text(answer, "file", 4096),
            exists: answer.get("exists").and_then(Value::as_bool) == Some(true),
            cut: answer.get("cut").and_then(Value::as_bool) == Some(true),
            runs: answer
                .get("runs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(8)
                .filter_map(Value::as_u64)
                .collect(),
            total: number(answer, "total"),
            offset: number(answer, "offset"),
            counts: [
                count("error"),
                count("warn"),
                count("info"),
                count("debug"),
                count("trace"),
                count("other"),
            ],
        }
    }

    /// The line under the controls: how many errors and warnings, and which entries show.
    pub fn summary(&self) -> String {
        if !self.exists {
            return "There is no log for this run yet.".into();
        }
        let [errors, warnings, ..] = self.counts;
        let plural = |n: u64, one: &str, many: &str| {
            if n == 1 {
                format!("1 {one}")
            } else {
                format!("{n} {many}")
            }
        };
        let mut parts = vec![
            plural(errors, "error", "errors"),
            plural(warnings, "warning", "warnings"),
        ];
        let shown = self.entries.len() as u64;
        if shown < self.total {
            parts.push(format!(
                "entries {} to {} of {} shown",
                self.offset + 1,
                self.offset + shown,
                self.total
            ));
        } else {
            parts.push(plural(self.total, "entry shown", "entries shown"));
        }
        if self.cut {
            parts.push("the start of a very long log is left out".into());
        }
        parts.join(", ")
    }
}

/// What a viewer asks the window to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Put this text on the clipboard.
    Copy(String),
    /// Show this file (or folder) in the file manager.
    Reveal(String),
    /// Tell the user.
    Note(String),
    Closed,
}

/// One log's window.
#[derive(Debug, Clone, PartialEq)]
pub struct LogViewer {
    pub source: Source,
    /// The run shown: 0 the latest.
    pub run: u64,
    /// The least severe level shown (`LEVELS`' names).
    pub level: String,
    pub search: String,
    /// The first matching entry shown; `None` shows the last page.
    pub offset: Option<u64>,
    pub loaded: Loaded,
    /// Why the log couldn't be read.
    pub error: Option<String>,
    /// The selected entries, by line.
    pub selection: Selection<u64>,
    /// An entry to scroll to, once.
    reveal: Option<u64>,
    /// The log must be read again before it is drawn.
    pub stale: bool,
    open: bool,
}

impl LogViewer {
    pub fn new(source: Source) -> Self {
        Self {
            source,
            run: 0,
            level: "trace".into(),
            search: String::new(),
            offset: None,
            loaded: Loaded::default(),
            error: None,
            selection: Selection::default(),
            reveal: None,
            stale: true,
            open: true,
        }
    }

    /// The backend command that reads the page the viewer wants, with its arguments.
    pub fn request(&self) -> (&'static str, Map<String, Value>) {
        let mut arguments = Map::new();
        let id = match &self.source {
            Source::App { program } => {
                arguments.insert("program".into(), json!(program));
                "log.read"
            }
            Source::Vm { bundle, .. } => {
                arguments.insert("bundle".into(), json!(bundle));
                "vm.log"
            }
        };
        arguments.insert("run".into(), json!(self.run));
        arguments.insert("level".into(), json!(self.level));
        arguments.insert("limit".into(), json!(PAGE));
        let words = self.search.trim();
        if !words.is_empty() {
            arguments.insert(
                "search".into(),
                json!(words.chars().take(200).collect::<String>()),
            );
        }
        if let Some(offset) = self.offset {
            arguments.insert("offset".into(), json!(offset));
        }
        (id, arguments)
    }

    /// Takes the backend's answer to [`Self::request`].
    pub fn load(&mut self, answer: Result<Value, String>) {
        self.stale = false;
        match answer {
            Ok(answer) => {
                self.loaded = Loaded::from_answer(&answer);
                self.error = None;
                let lines: Vec<u64> = self.loaded.entries.iter().map(|e| e.line).collect();
                self.selection.items.retain(|line| lines.contains(line));
                if self
                    .selection
                    .lead
                    .is_some_and(|lead| !lines.contains(&lead))
                {
                    self.selection.lead = None;
                }
                // The last page opens at its end, where the latest entries are.
                if self.offset.is_none() && self.selection.items.is_empty() {
                    self.reveal = lines.last().copied();
                }
            }
            Err(error) => {
                self.loaded = Loaded::default();
                self.error = Some(clean(&error, 500));
            }
        }
    }

    /// The entry selected last, whose whole text shows under the table.
    pub fn lead(&self) -> Option<&Entry> {
        let lead = self
            .selection
            .lead
            .or_else(|| self.selection.items.last().copied())?;
        self.loaded.entries.iter().find(|entry| entry.line == lead)
    }

    /// Selects the next error after the selected entry (from the top after the last), and
    /// scrolls to it. `Err` says why there is none on this page.
    pub fn next_error(&mut self) -> Result<u64, String> {
        let errors: Vec<u64> = self
            .loaded
            .entries
            .iter()
            .filter(|entry| entry.level == Some(Level::Error))
            .map(|entry| entry.line)
            .collect();
        let after = self.selection.lead.unwrap_or(0);
        let next = errors
            .iter()
            .find(|&&line| line > after)
            .or_else(|| errors.first())
            .copied()
            .ok_or_else(|| {
                if self.loaded.counts[0] > 0 {
                    "No error among the entries shown: show more levels, clear the search or see the other entries.".to_owned()
                } else {
                    "This log has no errors.".to_owned()
                }
            })?;
        self.selection = Selection::single(next);
        self.reveal = Some(next);
        Ok(next)
    }

    /// The selected entries' text, in the log's order, one line each (a message's further
    /// lines follow it).
    pub fn copied(&self) -> String {
        self.loaded
            .entries
            .iter()
            .filter(|entry| self.selection.contains(&entry.line))
            .map(Entry::text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Shows the earlier (`earlier`) or the later page of matching entries.
    pub fn turn_page(&mut self, earlier: bool) {
        let shown = self.loaded.entries.len() as u64;
        let at = self.loaded.offset;
        self.offset = if earlier {
            Some(at.saturating_sub(PAGE))
        } else if at + shown + PAGE >= self.loaded.total {
            // The last page again: it follows the log's end.
            None
        } else {
            Some(at + shown)
        };
        self.stale = true;
    }

    /// Shows the window. `Some` asks the app for something.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Action> {
        let mut action = None;
        let mut open = self.open;
        let before = (self.run, self.level.clone(), self.search.clone());
        let mut program = match &self.source {
            Source::App { program } => Some(program.clone()),
            Source::Vm { .. } => None,
        };
        let shown = Dialog::new(self.source.title())
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .modeless()
            .buttons([FooterButton::new("Close", DialogRole::Cancel)])
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Stack).show(ui, |ui, _| {
                    if let Some(program) = &mut program {
                        RadioGroup::new("Program", Bind::bound(program)).show(ui, |ui, _| {
                            Row::new().wrap(true).show(ui, |ui, _| {
                                for (value, label) in [
                                    ("desktop", "This app"),
                                    ("agent", "Host agent (runs the VMs)"),
                                    ("cli", "Command line"),
                                ] {
                                    Radio::new(value.to_owned()).label(label).show(ui);
                                }
                            });
                        });
                    }
                    RadioGroup::new("Show", Bind::bound(&mut self.level)).show(ui, |ui, _| {
                        Row::new().wrap(true).show(ui, |ui, _| {
                            for (value, label) in LEVELS {
                                Radio::new(value.to_owned()).label(label).show(ui);
                            }
                        });
                    });
                    let mut choices = self.loaded.runs.clone();
                    if !choices.contains(&self.run) {
                        choices.push(self.run);
                        choices.sort_unstable();
                    }
                    if choices.len() > 1 {
                        RadioGroup::new("Run", Bind::bound(&mut self.run)).show(ui, |ui, _| {
                            Row::new().wrap(true).show(ui, |ui, _| {
                                for &run in &choices {
                                    let label = match run {
                                        0 => "Latest run".to_owned(),
                                        1 => "The run before".to_owned(),
                                        n => format!("{n} runs before"),
                                    };
                                    Radio::new(run).label(label).show(ui);
                                }
                            });
                        });
                    }
                    Row::new().wrap(true).show(ui, |ui, _| {
                        TextField::new("Search", Bind::bound(&mut self.search)).show(ui);
                        if Button::new("Next Error").show(ui).clicked()
                            && let Err(why) = self.next_error()
                        {
                            action = Some(Action::Note(why));
                        }
                        if Button::new("Copy")
                            .enabled(!self.selection.items.is_empty())
                            .show(ui)
                            .clicked()
                        {
                            action = Some(Action::Copy(self.copied()));
                        }
                        if Button::new("Refresh").show(ui).clicked() {
                            self.stale = true;
                        }
                        if Button::new("Open Folder")
                            .enabled(!self.loaded.file.is_empty())
                            .show(ui)
                            .clicked()
                        {
                            action = Some(Action::Reveal(self.loaded.file.clone()));
                        }
                    });
                    match &self.error {
                        Some(error) => {
                            Text::new(format!("The log can't be read: {error}"))
                                .shade(Shade::Muted)
                                .show(ui);
                        }
                        None => {
                            Text::new(self.loaded.summary())
                                .shade(Shade::Muted)
                                .show(ui);
                        }
                    }
                    let shown = self.loaded.entries.len() as u64;
                    if shown < self.loaded.total {
                        Row::new().wrap(true).show(ui, |ui, _| {
                            if Button::new("Earlier Entries")
                                .enabled(self.loaded.offset > 0)
                                .show(ui)
                                .clicked()
                            {
                                self.turn_page(true);
                            }
                            if Button::new("Later Entries")
                                .enabled(self.loaded.offset + shown < self.loaded.total)
                                .show(ui)
                                .clicked()
                            {
                                self.turn_page(false);
                            }
                        });
                    }
                    self.table(ui);
                    if let Some(entry) = self.lead() {
                        let heading = match entry.level {
                            Some(level) => format!(
                                "{} at {} from {} (line {})",
                                level.word(),
                                entry.time,
                                entry.source,
                                entry.line
                            ),
                            None => format!("Line {}", entry.line),
                        };
                        let message = entry.message.clone();
                        Text::new(heading).role(TypeRole::Label).show(ui);
                        Text::new(message).role(TypeRole::Mono).show(ui);
                    }
                });
            });
        if let (Source::App { program: now }, Some(chosen)) = (&mut self.source, program)
            && *now != chosen
        {
            *now = chosen;
            self.run = 0;
            self.offset = None;
            self.selection = Selection::default();
            self.stale = true;
        }
        if before != (self.run, self.level.clone(), self.search.clone()) {
            // Another view of the log: from its end again.
            self.offset = None;
            self.stale = true;
        }
        self.open = open;
        if action.is_some() {
            return action;
        }
        (shown.output.closed.is_some() || !self.open).then_some(Action::Closed)
    }

    /// The entries' table.
    fn table(&mut self, ui: &mut Ui) {
        let entries = &self.loaded.entries;
        let lines: Vec<u64> = entries.iter().map(|entry| entry.line).collect();
        let source = keyed(&lines, |line: &u64| *line);
        let columns = vec![
            ColumnSpec::new(TIME, "Time (UTC)", ColumnWidth::Fixed(100.0)),
            ColumnSpec::new(LEVEL, "Level", ColumnWidth::Fixed(96.0)),
            ColumnSpec::new(SOURCE, "Source", ColumnWidth::Fixed(150.0)),
            ColumnSpec::new(MESSAGE, "Message", ColumnWidth::fill(1.0)),
        ];
        let empty = if self.loaded.exists {
            "No entries match."
        } else {
            "No log yet."
        };
        let height = (ui.available_height() - 160.0).clamp(160.0, 520.0);
        ui.allocate_ui(egui::vec2(ui.available_width().max(720.0), height), |ui| {
            let mut list = List::<u64>::new("Log entries")
                .columns(columns)
                .selection(Bind::bound(&mut self.selection))
                .empty(empty);
            if let Some(line) = self.reveal.take() {
                list = list.reveal(line);
            }
            list.show_items(ui, &source, &mut |line, icx| {
                let Some(entry) = entries.iter().find(|entry| entry.line == *line) else {
                    return ListRow::new(String::new());
                };
                let mut row = ListRow::new(entry.first_line().to_owned())
                    .cells(icx.cells())
                    .state(icx.row.clone())
                    .cell(TIME, entry.clock().to_owned())
                    .cell(SOURCE, entry.source.clone())
                    .cell(MESSAGE, entry.first_line().to_owned());
                match entry.level {
                    Some(level @ (Level::Error | Level::Warn)) => {
                        row = row.cell_status(LEVEL, CellStatus::new(level.tone(), level.word()));
                    }
                    Some(level @ (Level::Debug | Level::Trace)) => {
                        row = row.cell(LEVEL, level.word()).ink(RowInk::Dimmed);
                    }
                    Some(level) => row = row.cell(LEVEL, level.word()),
                    None => row = row.cell(LEVEL, "—"),
                }
                row
            });
        });
    }
}

#[cfg(test)]
mod tests;
