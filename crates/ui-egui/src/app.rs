//! The main window: menus, toolbar, library, Home and VM tabs, status bar.
//!
//! [`Vmcraft`] holds the window's state and answers the three calls a craft app's driver
//! makes each frame ([`frame_input`](Vmcraft::frame_input), [`ui`](Vmcraft::ui),
//! [`output`](Vmcraft::output)). Every control runs a command; the backend runs the engine's,
//! this module runs the interface's own.

use craft::behavior::keyed;
use craft::menu::{ItemState, LayoutOptions, MenuBar, MenuBarUi, Target, apply_state};
use craft::ui::bars::{BarItem, BarItems, ItemDisplay};
use craft::ui::buttons::Button;
use craft::ui::contract::{
    BodyCx, Gap, Pad, Revision, Show as _, ShowCollection as _, ShowContainer as _, Tracked,
};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::runtime::commands::{CommandInput, CommandStates};
use craft::ui::runtime::env::{RootEnv, WindowKey};
use craft::ui::runtime::frame::{FrameInput, FrameOutput};
use craft::ui::runtime::toast::{self, Toast};
use craft::ui::shell::{AppShell, Slot, SlotSize};
use craft::ui::style::TypeRole;
use craft::ui::tabs::{Tab, TabStrip};
use egui::Ui;
use serde_json::{Map, Value};

use crate::about::{About, BuildInfo};
use crate::backend::{Backend, FolderPicker};
use crate::commands::{CommandInfo, Commands, Context};
use crate::dialogs::{
    CloneForm, Confirm, MakeTemplate, Manager, Outcome, TakeSnapshot, Target as DialogTarget,
};
use crate::menus;

/// The library's least width, in points.
const LIBRARY_WIDTH: f32 = 220.0;

/// One VM, in the library or in a tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmTab {
    /// The VM's bundle folder.
    pub bundle: String,
    /// The name the tab shows.
    pub name: String,
    /// Running, when known.
    pub running: Option<bool>,
    /// The bundle was there when the library was last read.
    pub present: bool,
    /// The preview's sample, not a real VM.
    pub sample: bool,
    /// A template, never started or changed.
    pub template: bool,
    /// Suspended, as far as known.
    pub suspended: bool,
}

impl VmTab {
    fn sample() -> Self {
        Self {
            bundle: "Sample.vmcraft".into(),
            name: "Sample VM".into(),
            running: Some(false),
            present: true,
            sample: true,
            template: false,
            suspended: false,
        }
    }

    /// One entry of `library.list`, if it can be read.
    fn from_list(entry: &Value) -> Option<Self> {
        let text = |name: &str| {
            entry
                .get(name)
                .and_then(Value::as_str)
                .map(|t| t.chars().take(4096).collect::<String>())
        };
        Some(Self {
            bundle: text("bundle")?,
            name: text("name")?,
            running: entry.get("running").and_then(Value::as_bool),
            present: entry
                .get("present")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            sample: false,
            template: entry
                .get("template")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            suspended: false,
        })
    }
}

/// The main window's state.
pub struct Vmcraft {
    backend: Box<dyn Backend>,
    commands: Commands,
    /// Shows items planned for later releases (development builds with the preview flag).
    preview: bool,
    env: RootEnv,
    menu: Tracked<MenuBar>,
    /// The menu bar laid out for this platform, and the revision of `menu` it was laid out from.
    laid_out: Option<(Revision, Tracked<MenuBar>)>,
    states: Tracked<CommandStates>,
    /// The context the states were built for.
    states_for: Option<Context>,
    library_shown: bool,
    /// The VMs in the library, as the backend last listed them.
    library: Vec<VmTab>,
    /// Why the library couldn't be listed, if it couldn't.
    library_error: Option<String>,
    picker: Option<Box<dyn FolderPicker>>,
    /// The open VM tabs; the Home tab is always first and is not in the list.
    tabs: Vec<VmTab>,
    /// 0 for Home, else the VM tab at `selected - 1`.
    selected: usize,
    /// Messages for the user, shown as toasts on the next pass.
    notes: Vec<String>,
    /// Why the backend's command list couldn't be read, if it couldn't.
    backend_error: Option<String>,
    about: About,
    about_open: bool,
    /// The dialog open over the window, if any.
    dialog: Option<Open>,
    /// The Snapshot Manager comes back when the dialog opened from it finishes.
    back_to_manager: bool,
}

/// A dialog open over the window ([`crate::dialogs`]).
#[derive(Debug, Clone)]
pub enum Open {
    Take(TakeSnapshot),
    Manager(Manager),
    Clone(CloneForm),
    Template(MakeTemplate),
    Confirm(Confirm),
}

impl Vmcraft {
    /// The window over `backend`. With `preview`, items planned for later releases show
    /// (disabled) and the library holds a sample VM.
    pub fn new(mut backend: Box<dyn Backend>, build: BuildInfo, preview: bool) -> Self {
        let (described, backend_error) = match backend.describe() {
            Ok(value) => (CommandInfo::from_describe(&value), None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let commands = Commands::new(described);
        let menu = Tracked::new(menus::menu_bar(&commands, preview));
        let mut app = Self {
            backend,
            commands,
            preview,
            env: RootEnv::default(),
            menu,
            laid_out: None,
            states: Tracked::default(),
            states_for: None,
            library_shown: true,
            library: Vec::new(),
            library_error: None,
            picker: None,
            tabs: Vec::new(),
            selected: 0,
            notes: Vec::new(),
            backend_error,
            about: About::new(build),
            about_open: false,
            dialog: None,
            back_to_manager: false,
        };
        app.refresh_library();
        app
    }

    /// Lets Open VM Bundle ask for a folder through `picker`.
    pub fn with_picker(mut self, picker: Box<dyn FolderPicker>) -> Self {
        self.picker = Some(picker);
        self.states_for = None;
        self
    }

    /// Reads the library from the backend again; the preview adds its sample.
    fn refresh_library(&mut self) {
        let mut library = Vec::new();
        self.library_error = None;
        if self.commands.get("library.list").is_some() {
            match self.backend.run("library.list", &Map::new()) {
                Ok(listed) => {
                    let vms = listed.get("vms").and_then(Value::as_array);
                    library.extend(vms.into_iter().flatten().filter_map(VmTab::from_list));
                }
                Err(error) => self.library_error = Some(error),
            }
        }
        if self.preview {
            library.push(VmTab::sample());
        }
        // Open tabs follow their VM's newer name and state.
        for tab in &mut self.tabs {
            if let Some(listed) = library.iter().find(|vm| vm.bundle == tab.bundle) {
                let suspended = tab.suspended;
                *tab = listed.clone();
                tab.suspended = suspended;
            }
        }
        self.library = library;
        self.states_for = None;
    }

    pub fn commands(&self) -> &Commands {
        &self.commands
    }

    /// The VM tab in front, if any.
    fn current(&self) -> Option<&VmTab> {
        self.selected
            .checked_sub(1)
            .and_then(|at| self.tabs.get(at))
    }

    pub fn context(&self) -> Context {
        let current = self.current();
        Context {
            bundle: current.map(|tab| tab.bundle.clone()),
            running: current.and_then(|tab| tab.running),
            sample: current.is_some_and(|tab| tab.sample),
            library_shown: self.library_shown,
            can_pick: self.picker.is_some(),
            template: current.is_some_and(|tab| tab.template),
            suspended: current.is_some_and(|tab| tab.suspended),
        }
    }

    /// The VM in front, for a dialog about it.
    fn target(&self) -> Option<DialogTarget> {
        self.current().map(|tab| DialogTarget {
            bundle: tab.bundle.clone(),
            name: tab.name.clone(),
            running: tab.running == Some(true),
            template: tab.template,
        })
    }

    /// What the window has told the user, oldest first.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// The dialog open over the window, for a script or a test to fill in.
    pub fn dialog(&mut self) -> Option<&mut Open> {
        self.dialog.as_mut()
    }

    /// Answers the open dialog as its OK button would.
    pub fn accept_dialog(&mut self) {
        let outcome = match &self.dialog {
            Some(Open::Take(take)) => Ok(take.accept()),
            Some(Open::Clone(form)) => form.accept(),
            Some(Open::Template(form)) => Ok(form.accept()),
            Some(Open::Confirm(confirm)) => Ok(confirm.outcome.clone()),
            Some(Open::Manager(_)) | None => return,
        };
        self.finish(outcome);
    }

    /// Answers the Snapshot Manager as its buttons would.
    pub fn manager_action(&mut self, outcome: Outcome) {
        if matches!(self.dialog, Some(Open::Manager(_))) {
            self.finish(Ok(outcome));
        }
    }

    /// Opens the Snapshot Manager over the VM in front, listing its snapshots afresh.
    fn open_manager(&mut self) {
        let Some(target) = self.target() else {
            return;
        };
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(target.bundle.clone()));
        let listed = self.backend.run("snapshot.list", &arguments);
        self.dialog = Some(Open::Manager(Manager::new(target, listed)));
    }

    /// Acts on what a dialog answered: runs its command, opens the next dialog, or brings
    /// the Snapshot Manager back. A form that can't run yet stays open, saying why.
    fn finish(&mut self, outcome: Result<Outcome, String>) {
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(why) => {
                self.notes.push(why);
                if let Some(Open::Clone(form)) = &mut self.dialog {
                    form.reopen();
                }
                return;
            }
        };
        self.dialog = None;
        let from_manager = std::mem::take(&mut self.back_to_manager);
        let target = self.target();
        match (outcome, target) {
            (Outcome::Run { id, arguments }, _) => {
                let made = self.run_with(&id, &arguments);
                if from_manager {
                    self.open_manager();
                } else if id == "vm.clone"
                    && let Some(bundle) = made
                        .as_ref()
                        .and_then(|m| m.get("bundle"))
                        .and_then(Value::as_str)
                    && let Some(at) = self.library.iter().position(|vm| vm.bundle == bundle)
                {
                    self.show_vm(at);
                }
            }
            (Outcome::Take, Some(target)) => {
                self.back_to_manager = true;
                self.dialog = Some(Open::Take(TakeSnapshot::new(target)));
            }
            (Outcome::Clone { id, name }, Some(target)) => {
                self.back_to_manager = true;
                self.dialog = Some(Open::Clone(CloneForm::new(target, Some((id, name)))));
            }
            (Outcome::Revert { id, name }, Some(target)) => {
                self.back_to_manager = true;
                let then = if target.running {
                    " The VM is powered off first; if the snapshot saved its memory, it runs again from there."
                } else {
                    ""
                };
                self.dialog = Some(Open::Confirm(Confirm::new(
                    format!("Revert to {name}?"),
                    format!(
                        "{} goes back to its disks, settings and firmware state at {name}. What it has now is lost.{then}",
                        target.name
                    ),
                    "Revert",
                    Outcome::Run {
                        id: "snapshot.revert".into(),
                        arguments: snapshot_arguments(&target.bundle, &id),
                    },
                )));
            }
            (Outcome::Delete { id, name }, Some(target)) => {
                self.back_to_manager = true;
                self.dialog = Some(Open::Confirm(Confirm::new(
                    format!("Delete {name}?"),
                    "Its space is freed. Snapshots taken after it, and the VM's current state, keep everything they have.".into(),
                    "Delete",
                    Outcome::Run {
                        id: "snapshot.delete".into(),
                        arguments: snapshot_arguments(&target.bundle, &id),
                    },
                )));
            }
            (Outcome::Closed, _) if from_manager => self.open_manager(),
            _ => {}
        }
        self.states_for = None;
    }

    /// Shows the open dialog and acts on its answer.
    fn dialogs(&mut self, ui: &mut Ui) {
        let answer = match &mut self.dialog {
            None => return,
            Some(Open::Take(dialog)) => dialog.show(ui).map(Ok),
            Some(Open::Manager(dialog)) => dialog.show(ui).map(Ok),
            Some(Open::Clone(dialog)) => dialog.show(ui),
            Some(Open::Template(dialog)) => dialog.show(ui).map(Ok),
            Some(Open::Confirm(dialog)) => dialog.show(ui).map(Ok),
        };
        if let Some(answer) = answer {
            self.finish(answer);
        }
    }

    /// What the runtime reads before each pass: the commands, and their state now.
    pub fn frame_input(&mut self) -> FrameInput {
        let context = self.context();
        if self.states_for.as_ref() != Some(&context) {
            self.states = Tracked::new(self.commands.states(&context));
            let commands = &self.commands;
            apply_state(&mut self.menu, |command| {
                let enabled = commands.state(&command.id, &context).is_ok();
                let checked = (command.id == "view.library").then_some(context.library_shown);
                ItemState::default().enabled(enabled).checked(checked)
            });
            self.states_for = Some(context);
        }
        let mut input = CommandInput::new().states(&self.states);
        if let Some(catalog) = self.commands.catalog() {
            input = input.catalog(catalog);
        }
        FrameInput::new(self.env.clone()).commands(input)
    }

    /// Runs the commands the user chose this frame.
    pub fn output(&mut self, output: FrameOutput) {
        for fired in output.fired {
            self.fire(&fired.command.id);
        }
    }

    /// Runs command `id`, if it can run now; otherwise tells the user why not.
    pub fn fire(&mut self, id: &str) {
        let context = self.context();
        if let Err(reason) = self.commands.state(id, &context) {
            self.notes.push(reason);
            return;
        }
        match id {
            "view.library" => self.library_shown = !self.library_shown,
            "view.home" => self.selected = 0,
            "file.close-tab" => self.close_tab(self.selected),
            "help.about" => self.about_open = true,
            "vm.open" => {
                if let Some(picker) = &mut self.picker {
                    picker.ask("Open VM Bundle");
                }
            }
            "vm.snapshot" | "vm.snapshot-manager" | "vm.clone" | "vm.make-template" => {
                self.back_to_manager = false;
                self.dialog = match (id, self.target()) {
                    ("vm.snapshot", Some(target)) => Some(Open::Take(TakeSnapshot::new(target))),
                    ("vm.clone", Some(target)) => Some(Open::Clone(CloneForm::new(target, None))),
                    ("vm.make-template", Some(target)) => {
                        Some(Open::Template(MakeTemplate::new(target)))
                    }
                    _ => None,
                };
                if id == "vm.snapshot-manager" {
                    self.open_manager();
                }
            }
            "vm.resume" => self.run_backend("vm.power-on", &context),
            "vm.connect" => self.connect(&context),
            _ if self.commands.get(id).is_some_and(|info| !info.local) => {
                self.run_backend(id, &context)
            }
            _ => self.notes.push(format!("{id} is not handled yet.")),
        }
        self.states_for = None;
    }

    /// Connect Now: opens the terminal (or Remote Desktop client) once the guest
    /// answers, and otherwise says what it is waiting for.
    fn connect(&mut self, context: &Context) {
        let mut arguments = Map::new();
        if let Some(bundle) = &context.bundle {
            arguments.insert("bundle".into(), Value::String(bundle.clone()));
        }
        arguments.insert("terminal".into(), Value::Bool(true));
        match self.backend.run("vm.connect", &arguments) {
            Ok(result) => {
                let text = |key: &str| result.get(key).and_then(Value::as_str).unwrap_or_default();
                let note = if result.get("ready").and_then(Value::as_bool) == Some(true) {
                    format!("Connected: {}", text("command_line"))
                } else {
                    text("hint").to_owned()
                };
                self.notes.push(note.chars().take(500).collect());
            }
            Err(error) => self.notes.push(error),
        }
    }

    fn run_backend(&mut self, id: &str, context: &Context) {
        let mut arguments = Map::new();
        if let Some(bundle) = &context.bundle {
            arguments.insert("bundle".into(), Value::String(bundle.clone()));
        }
        if self.run_with(id, &arguments).is_some() && id == "library.remove" {
            self.close_tab(self.selected);
            self.refresh_library();
        }
    }

    /// Runs backend command `id` with `arguments`, tells the user how it went (and what
    /// it warned about), and reads the library and the VM's state again.
    fn run_with(&mut self, id: &str, arguments: &Map<String, Value>) -> Option<Value> {
        let result = self.backend.run(id, arguments);
        let done = match result {
            Ok(done) => {
                let label = self.commands.get(id).map_or(id, |info| info.label.as_str());
                self.notes.push(format!("{label}: done."));
                for key in ["warning", "memory_skipped"] {
                    if let Some(text) = done.get(key).and_then(Value::as_str) {
                        self.notes.push(text.chars().take(500).collect());
                    }
                }
                Some(done)
            }
            Err(error) => {
                self.notes.push(error);
                None
            }
        };
        self.refresh_library();
        self.refresh_status();
        done
    }

    /// Adds the bundle at `folder` to the library and shows its tab.
    fn open_bundle(&mut self, folder: &str) {
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(folder.to_owned()));
        match self.backend.run("vm.open", &arguments) {
            Ok(opened) => {
                self.refresh_library();
                let bundle = opened
                    .get("bundle")
                    .and_then(Value::as_str)
                    .unwrap_or(folder);
                match self.library.iter().position(|vm| vm.bundle == bundle) {
                    Some(at) => self.show_vm(at),
                    None => self
                        .notes
                        .push("The VM was opened, but the library doesn't list it.".into()),
                }
            }
            Err(error) => self.notes.push(error),
        }
    }

    /// Takes the folder dialog's answers.
    fn poll_picker(&mut self) {
        let answers = self
            .picker
            .as_mut()
            .map(|picker| picker.poll())
            .unwrap_or_default();
        for answer in answers {
            match answer {
                Ok(Some(folder)) => self.open_bundle(&folder),
                Ok(None) => {}
                Err(why) => self
                    .notes
                    .push(format!("The folder dialog couldn't be shown: {why}")),
            }
        }
    }

    /// Asks the backend whether the VM in front runs.
    fn refresh_status(&mut self) {
        let Some(at) = self.selected.checked_sub(1) else {
            return;
        };
        let Some(tab) = self.tabs.get(at).filter(|tab| !tab.sample) else {
            return;
        };
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(tab.bundle.clone()));
        let status = self.backend.run("vm.status", &arguments).ok();
        let running = status
            .as_ref()
            .and_then(|status| status.get("running").and_then(Value::as_bool));
        let suspended = status
            .as_ref()
            .and_then(|status| status.get("state").and_then(Value::as_str))
            == Some("suspended");
        if let Some(tab) = self.tabs.get_mut(at) {
            tab.running = running;
            tab.suspended = suspended;
        }
        self.states_for = None;
    }

    /// Closes tab `index` (0 is Home, which stays).
    fn close_tab(&mut self, index: usize) {
        let Some(at) = index.checked_sub(1) else {
            return;
        };
        if at < self.tabs.len() {
            self.tabs.remove(at);
            if self.selected > at {
                self.selected -= 1;
            }
            self.selected = self.selected.min(self.tabs.len());
        }
    }

    /// Shows the tab of the VM at `index` in the library, opening one if needed.
    pub fn show_vm(&mut self, index: usize) {
        let Some(vm) = self.library.get(index).cloned() else {
            return;
        };
        if !vm.present {
            self.notes.push(format!(
                "{} is no longer at {}. Remove it from the library, or move it back.",
                vm.name, vm.bundle
            ));
        }
        let at = match self.tabs.iter().position(|tab| tab.bundle == vm.bundle) {
            Some(at) => at,
            None => {
                self.tabs.push(vm);
                self.tabs.len() - 1
            }
        };
        self.selected = at + 1;
        self.refresh_status();
    }

    /// Shows the window.
    pub fn ui(&mut self, ui: &mut Ui) {
        self.poll_picker();
        for note in std::mem::take(&mut self.notes) {
            toast::post(ui.ctx(), &WindowKey::main(), Toast::new(note));
        }
        AppShell::new(WindowKey::main())
            .top(
                Slot::new("menu").size(SlotSize::TitleBar),
                |_| None,
                |ui, _, app: &mut Vmcraft| app.menu_ui(ui),
            )
            .options_bar(true, |_| None, |ui, _, app: &mut Vmcraft| app.toolbar(ui))
            .start(
                Slot::new("library")
                    .size(SlotSize::Content)
                    .visible(self.library_shown),
                |_| None,
                |ui, _, app: &mut Vmcraft| app.library(ui),
            )
            .status(true, |_| None, |ui, _, app: &mut Vmcraft| app.status(ui))
            .body_label("vmcraft")
            .body(|ui, cx, app: &mut Vmcraft| app.body(ui, cx))
            .show(ui, self);
        if self.about_open {
            let mut open = true;
            self.about.show(ui, &mut open);
            self.about_open = open;
        }
        self.dialogs(ui);
    }

    fn menu_ui(&mut self, ui: &mut Ui) {
        let revision = self.menu.revision();
        let bar = match &self.laid_out {
            Some((laid, bar)) if *laid == revision => bar,
            _ => {
                let options = LayoutOptions::new(vm_core::branding::DISPLAY_NAME);
                let bar =
                    Tracked::new(craft::menu::layout(&self.menu, Target::current(), &options).bar);
                &self.laid_out.insert((revision, bar)).1
            }
        };
        MenuBarUi::new(bar).show(ui);
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let items = menus::TOOLBAR
            .iter()
            .enumerate()
            .flat_map(|(section, group)| group.iter().map(move |id| (section, *id)))
            .filter(|(_, id)| menus::shown(&self.commands, id, self.preview))
            .map(|(section, id)| {
                BarItem::new(id)
                    .section(u16::try_from(section).unwrap_or(0))
                    .display(ItemDisplay::Icon)
            })
            .collect();
        BarItems::new(items).show(ui);
    }

    fn library(&mut self, ui: &mut Ui) {
        let mut opened = None;
        ui.set_min_width(LIBRARY_WIDTH);
        Stack::new().pad(Pad::Regular).show(ui, |ui, _| {
            Text::new("Library").role(TypeRole::Title).show(ui);
            if let Some(error) = &self.library_error {
                Text::new(error.clone()).shade(Shade::Muted).show(ui);
            } else if self.library.is_empty() {
                Text::new("No VMs yet").shade(Shade::Muted).show(ui);
            }
            for (at, vm) in self.library.iter().enumerate() {
                let label = match (vm.present, vm.running) {
                    (false, _) => format!("{} (missing)", vm.name),
                    (true, Some(true)) => format!("{} (running)", vm.name),
                    _ if vm.template => format!("{} (template)", vm.name),
                    _ => vm.name.clone(),
                };
                if Button::new(label).show(ui).clicked() {
                    opened = Some(at);
                }
            }
        });
        if let Some(at) = opened {
            self.show_vm(at);
        }
    }

    fn status(&mut self, ui: &mut Ui) {
        let text = match &self.backend_error {
            Some(error) => format!("Commands unavailable: {error}"),
            None => format!("Commands run in: {}", self.backend.place()),
        };
        let build = self.about.build().short();
        Row::new().show(ui, |ui, _| {
            Text::new(text.clone()).shade(Shade::Muted).show(ui);
            Text::new(build.clone()).shade(Shade::Faint).show(ui);
        });
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut BodyCx<'_>) {
        let keys: Vec<usize> = (0..=self.tabs.len()).collect();
        let source = keyed(&keys, |key: &usize| *key);
        let titles: Vec<String> = std::iter::once("Home".to_owned())
            .chain(self.tabs.iter().map(|tab| tab.name.clone()))
            .collect();
        let shown = self.selected;
        let out = TabStrip::new("VMs")
            .shown(shown)
            .show_items(ui, &source, &mut |key, _| {
                let title = titles.get(*key).cloned().unwrap_or_default();
                Tab::new(title).closable(*key != 0)
            });
        if let Some(key) = out.picked {
            self.selected = key;
            self.refresh_status();
        }
        for key in out.closed {
            self.close_tab(key);
        }
        match self.current().cloned() {
            None => self.home(ui),
            Some(tab) => self.summary(ui, &tab),
        }
    }

    fn home(&mut self, ui: &mut Ui) {
        let ids: Vec<&str> = menus::HOME
            .iter()
            .copied()
            .filter(|id| menus::shown(&self.commands, id, self.preview))
            .collect();
        Stack::new()
            .pad(Pad::Page)
            .gap(Gap::Stack)
            .show(ui, |ui, _| {
                Text::new(vm_core::branding::DISPLAY_NAME)
                    .role(TypeRole::Display)
                    .show(ui);
                Text::new("Create a VM, open one, or connect to another host.")
                    .shade(Shade::Muted)
                    .show(ui);
                Row::new().wrap(true).show(ui, |ui, _| {
                    for id in &ids {
                        Button::command(*id).show(ui);
                    }
                });
            });
    }

    fn summary(&mut self, ui: &mut Ui, tab: &VmTab) {
        let buttons = if tab.template {
            menus::SUMMARY_TEMPLATE
        } else if tab.suspended {
            menus::SUMMARY_SUSPENDED
        } else {
            menus::SUMMARY
        };
        let ids: Vec<&str> = buttons
            .iter()
            .copied()
            .filter(|id| menus::shown(&self.commands, id, self.preview))
            .collect();
        let state = match (tab.template, tab.suspended, tab.running) {
            (true, _, _) => "Template: clone it to make VMs from it",
            (_, true, _) => "Suspended",
            (_, _, Some(true)) => "Running",
            (_, _, Some(false)) => "Powered off",
            (_, _, None) => "State unknown",
        };
        Stack::new()
            .pad(Pad::Page)
            .gap(Gap::Stack)
            .show(ui, |ui, _| {
                Text::new(tab.name.clone()).role(TypeRole::Heading).show(ui);
                Text::new(state).shade(Shade::Muted).show(ui);
                Row::new().wrap(true).show(ui, |ui, _| {
                    for id in &ids {
                        Button::command(*id).show(ui);
                    }
                });
                Text::new("Devices").role(TypeRole::Title).show(ui);
                Text::new("The device list comes with VM settings (M1).")
                    .shade(Shade::Faint)
                    .show(ui);
                Text::new("Details").role(TypeRole::Title).show(ui);
                Text::new(format!("Bundle: {}", tab.bundle)).show(ui);
            });
    }
}

/// The arguments of a command on snapshot `id` of the VM in `bundle`.
fn snapshot_arguments(bundle: &str, id: &str) -> Map<String, Value> {
    let mut arguments = Map::new();
    arguments.insert("bundle".into(), Value::String(bundle.into()));
    arguments.insert("snapshot".into(), Value::String(id.into()));
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Offline;

    #[test]
    fn interface_commands_run_without_a_backend() {
        let mut app = Vmcraft::new(Box::new(Offline), BuildInfo::UNKNOWN, false);
        assert!(app.library_shown);
        app.fire("view.library");
        assert!(!app.library_shown);
        app.fire("help.about");
        assert!(app.about_open);
        app.fire("vm.power-on");
        assert_eq!(
            app.notes.last().map(String::as_str),
            Some("This command is not available.")
        );
    }

    #[test]
    fn the_preview_sample_cannot_run_commands() {
        let mut app = Vmcraft::new(Box::new(Offline), BuildInfo::UNKNOWN, true);
        app.show_vm(0);
        assert!(app.context().sample);
        app.fire("file.close-tab");
        assert!(app.tabs.is_empty());
        assert_eq!(app.selected, 0);
    }
}
