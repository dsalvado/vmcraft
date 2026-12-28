//! Every command the interface shows, and whether each can run now.
//!
//! Two kinds of command reach the menus, the toolbar and the buttons:
//!
//! - **Backend commands**, which the engine's registry defines and the backend runs. The
//!   interface learns them from the backend's `describe` list, so their labels, shortcuts and
//!   implemented state come from one place.
//! - **Interface commands** ([`UI_COMMANDS`]): actions on the window itself (show the
//!   library, close a tab, About) or dialogs that collect arguments for backend commands.
//!
//! Every control is bound to one command id; `tests/bindings.rs` checks each id is one of
//! these. A command is enabled only when it is implemented and can run now; otherwise its
//! tooltip says why ("Not yet implemented (planned for M1)", "Select a VM first").

use std::collections::BTreeMap;

use craft::ui::runtime::commands::{
    AppCatalog, Binding, CommandDef, CommandState, CommandStates, Scope,
};
use serde_json::Value;

/// One command, from the backend's `describe` list or the interface's own table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandInfo {
    pub id: String,
    pub label: String,
    pub description: String,
    /// As written in the registry, such as `Ctrl+N`.
    pub shortcut: Option<String>,
    /// `None` when implemented; else the milestone it is planned for, such as `M1`.
    pub planned: Option<String>,
    /// The parameters that must be given.
    pub required: Vec<String>,
    /// Defined by the interface, not the backend.
    pub local: bool,
}

/// An interface command: `(id, label, description, shortcut, planned milestone)`.
type UiCommand = (
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
);

/// The interface's own commands.
pub const UI_COMMANDS: &[UiCommand] = &[
    (
        "file.close-tab",
        "Close Tab",
        "Closes the VM's tab; the VM keeps running.",
        Some("Ctrl+W"),
        None,
    ),
    (
        "view.library",
        "Library",
        "Shows or hides the library of VMs.",
        Some("F9"),
        None,
    ),
    (
        "view.home",
        "Go to Home Tab",
        "Shows the Home tab.",
        None,
        None,
    ),
    (
        "view.summary",
        "Show Summary",
        "Shows the VM's summary page in its tab instead of its console.",
        None,
        None,
    ),
    (
        "view.fit-console",
        "Fit Console to Window",
        "Scales the VM's screen to fit its tab; off, it shows one guest pixel per screen pixel.",
        None,
        None,
    ),
    (
        "view.full-screen-console",
        "Full Screen Console",
        "Shows the VM's screen on the whole display, with a slim toolbar; again to go back.",
        Some("Ctrl+Alt+Enter"),
        None,
    ),
    (
        "view.autofit-guest",
        "Resize Guest to Window",
        "Asks the guest to change its screen size to fill the console, as the window's size changes, once its guest tools are in; until then the console scales the screen.",
        None,
        None,
    ),
    (
        "view.share-clipboard",
        "Share Clipboard",
        "Shares the clipboard's text with the VM in the console, both ways: what the guest copies can be pasted here, and what was copied here can be pasted in the guest. The guest needs spice-vdagent.",
        None,
        None,
    ),
    (
        "edit.copy-ip",
        "Copy IP Address",
        "Copies the VM's main IP address: one this computer reaches when it has one.",
        None,
        None,
    ),
    (
        "edit.network-editor",
        "Virtual Network Editor",
        "Adds and changes the named networks VMs attach to.",
        None,
        None,
    ),
    (
        "edit.preferences",
        "Preferences",
        "Changes how vmcraft looks and behaves.",
        Some("Ctrl+,"),
        None,
    ),
    (
        "vm.snapshot-manager",
        "Snapshot Manager",
        "Shows the VM's snapshots, to go back to one, delete it or clone it.",
        Some("Ctrl+M"),
        None,
    ),
    (
        "vm.resume",
        "Resume",
        "Starts the suspended VM where it was.",
        None,
        None,
    ),
    (
        "vm.settings",
        "Settings",
        "Changes the VM's hardware (network adapters, displays, sound, USB devices) and options (clipboard, starting with this computer, shared folders).",
        Some("Ctrl+D"),
        None,
    ),
    (
        "vm.removable-devices",
        "Removable Devices",
        "Shows this computer's USB devices: connect one to the running VM or give it back, allow it for VMs (an administrator's password, once), or have it connect automatically.",
        None,
        None,
    ),
    (
        "help.contents",
        "vmcraft Help",
        "Opens vmcraft's user guide in the web browser: getting started, the OS catalog, networks, shared folders and USB, moves and OVA, isolation, and troubleshooting.",
        Some("F1"),
        None,
    ),
    (
        "help.check-computer",
        "Check This Computer",
        "Shows what VMs need on this computer and what is missing, with how to fix each (the system setup fixes some with one password), then goes on to make a VM.",
        None,
        None,
    ),
    (
        "help.about",
        "About vmcraft",
        "Shows vmcraft's version, licence and credits.",
        None,
        None,
    ),
    // Planned from the behaviour notes (docs/behaviour/, tasks UI.4 and UI.6).
    (
        "file.new-window",
        "New Window",
        "Opens a second vmcraft window on the same library.",
        None,
        None,
    ),
    (
        "file.autostart",
        "Configure Auto Start VMs",
        "Chooses which VMs start with this computer, and in what order.",
        None,
        None,
    ),
    (
        "view.stretch-free",
        "Stretch Freely",
        "Stretches the VM's screen to fill its tab, without keeping its shape.",
        None,
        None,
    ),
    (
        "view.thumbnail-bar",
        "Thumbnail Bar",
        "Shows a strip along the bottom with a small picture of each open VM's screen (live for the VM in front); clicking one shows its tab.",
        None,
        None,
    ),
    (
        "view.toolbar",
        "Toolbar",
        "Shows or hides the toolbar.",
        None,
        None,
    ),
    (
        "view.status-bar",
        "Status Bar",
        "Shows or hides the status bar.",
        None,
        None,
    ),
    (
        "vm.grab-input",
        "Grab Input",
        "Sends the keyboard and mouse to the VM's console until Ctrl+Alt is pressed and released.",
        Some("Ctrl+G"),
        None,
    ),
    (
        "tabs.next",
        "Next Tab",
        "Shows the next tab, after the last going back to Home.",
        Some("Ctrl+Tab"),
        None,
    ),
    (
        "tabs.previous",
        "Previous Tab",
        "Shows the previous tab, before Home going round to the last.",
        Some("Ctrl+Shift+Tab"),
        None,
    ),
    // The Tabs menu's open tabs, by place; the menu shows each VM's name.
    (
        "tabs.show-1",
        "Tab 1",
        "Shows the first VM tab.",
        None,
        None,
    ),
    (
        "tabs.show-2",
        "Tab 2",
        "Shows the second VM tab.",
        None,
        None,
    ),
    (
        "tabs.show-3",
        "Tab 3",
        "Shows the third VM tab.",
        None,
        None,
    ),
    (
        "tabs.show-4",
        "Tab 4",
        "Shows the fourth VM tab.",
        None,
        None,
    ),
    (
        "tabs.show-5",
        "Tab 5",
        "Shows the fifth VM tab.",
        None,
        None,
    ),
    (
        "tabs.show-6",
        "Tab 6",
        "Shows the sixth VM tab.",
        None,
        None,
    ),
    (
        "tabs.show-7",
        "Tab 7",
        "Shows the seventh VM tab.",
        None,
        None,
    ),
    (
        "tabs.show-8",
        "Tab 8",
        "Shows the eighth VM tab.",
        None,
        None,
    ),
    (
        "tabs.show-9",
        "Tab 9",
        "Shows the ninth VM tab.",
        None,
        None,
    ),
];

/// The craft framework's own quit command, which the File menu shows.
pub const QUIT: &str = "window.quit";

/// What release this build is: items planned for a later release are hidden from release builds.
const LAST_MILESTONE_OF_THIS_RELEASE: u32 = 9;
/// This release, as plans name it (`v1.0`, without the `v`).
const THIS_RELEASE: &str = "1.0";

impl CommandInfo {
    /// The interface's own commands.
    pub fn local() -> Vec<CommandInfo> {
        UI_COMMANDS
            .iter()
            .map(|(id, label, description, shortcut, planned)| CommandInfo {
                id: (*id).into(),
                label: (*label).into(),
                description: (*description).into(),
                shortcut: shortcut.map(Into::into),
                planned: planned.map(Into::into),
                required: Vec::new(),
                local: true,
            })
            .collect()
    }

    /// The backend's commands, from its `describe` list. Entries that can't be read are skipped.
    pub fn from_describe(described: &Value) -> Vec<CommandInfo> {
        let text = |entry: &Value, name: &str| {
            entry
                .get(name)
                .and_then(Value::as_str)
                .map(|t| t.chars().take(200).collect::<String>())
        };
        described
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let required = entry
                    .get("params")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|p| p.get("required").and_then(Value::as_bool) == Some(true))
                    .filter_map(|p| text(p, "name"))
                    .collect();
                Some(CommandInfo {
                    id: text(entry, "id")?,
                    label: text(entry, "label")?,
                    description: text(entry, "description").unwrap_or_default(),
                    shortcut: text(entry, "shortcut"),
                    planned: text(entry, "planned"),
                    required,
                    local: false,
                })
            })
            .collect()
    }

    /// Whether a release build of this version shows it: planned for this release or done.
    pub fn in_this_release(&self) -> bool {
        self.planned.as_deref().is_none_or(in_this_release)
    }
}

/// Whether something planned for `plan` belongs to this release: a milestone up to
/// [`LAST_MILESTONE_OF_THIS_RELEASE`] or one of its tasks (`M9`, `M9.11`), this
/// release itself, or a task of a group outside the milestones (`UI.2`, `HW.3`,
/// `PERF.1`), which are this release's work too. Later releases (`v1.1`) and "after
/// v1.0" are not.
pub fn in_this_release(plan: &str) -> bool {
    if let Some(milestone) = plan.strip_prefix('M') {
        let number = milestone.split_once('.').map_or(milestone, |(n, _)| n);
        return number
            .parse::<u32>()
            .is_ok_and(|n| n <= LAST_MILESTONE_OF_THIS_RELEASE);
    }
    if let Some(release) = plan.strip_prefix('v') {
        return release == THIS_RELEASE;
    }
    plan.split_once('.')
        .is_some_and(|(group, n)| ["UI", "HW", "PERF"].contains(&group) && n.parse::<u32>().is_ok())
}

/// The registry's shortcut in the keymap's terms: `Ctrl` is the platform's command key
/// (⌘ on macOS, Ctrl elsewhere), except beside Alt, where it stays Control.
fn binding(shortcut: &str) -> Option<Binding> {
    // Ctrl+Tab is Ctrl+Tab on every platform (Cmd+Tab switches apps on macOS).
    let text = if shortcut.contains("Alt") || shortcut.contains("Tab") {
        shortcut.to_owned()
    } else {
        shortcut.replace("Ctrl+", "Cmd+")
    };
    Binding::parse(&text).ok()
}

/// What the interface knows about the selected VM.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    /// The selected VM's bundle, if a VM tab is in front.
    pub bundle: Option<String>,
    /// Whether that VM runs, when known.
    pub running: Option<bool>,
    /// The selected VM is the preview's sample, not a real VM.
    pub sample: bool,
    /// Library shown.
    pub library_shown: bool,
    /// The app can ask for a folder (Open VM Bundle).
    pub can_pick: bool,
    /// The selected VM is a template.
    pub template: bool,
    /// The selected VM is suspended.
    pub suspended: bool,
    /// The selected VM is marked as a favorite.
    pub favorite: bool,
    /// The selected VM is paused (frozen in memory).
    pub paused: bool,
    /// The selected VM's tab shows its console.
    pub console_shown: bool,
    /// The console is fitted to its tab (rather than shown at its own size).
    pub console_fit: bool,
    /// The console holds the keyboard and pointer.
    pub console_captured: bool,
    /// The selected VM's tab shows its serial console.
    pub serial_shown: bool,
    /// The console fills the display.
    pub full_screen: bool,
    /// The guest is asked to follow the console's size.
    pub console_autofit: bool,
    /// The clipboard is shared with the guest.
    pub clipboard_shared: bool,
    /// The console is stretched to fill its tab (Stretch Freely).
    pub console_stretched: bool,
    /// The thumbnail bar shows.
    pub thumbnail_bar: bool,
    /// How many VM tabs are open.
    pub tab_count: usize,
    /// The toolbar shows.
    pub toolbar_shown: bool,
    /// The status bar shows.
    pub status_bar_shown: bool,
    /// The app can open another window of itself.
    pub can_open_window: bool,
}

/// The place of the tab a `tabs.show-N` command shows, counting VM tabs from 1.
pub fn tab_number(id: &str) -> Option<usize> {
    id.strip_prefix("tabs.show-")?
        .parse()
        .ok()
        .filter(|n| (1..=MAX_TABS_LISTED).contains(n))
}

/// How many open tabs the Tabs menu lists.
pub const MAX_TABS_LISTED: usize = 9;

/// Whether toggle `id` is on, for the toggles; `None` for other commands.
pub fn checked(id: &str, context: &Context) -> Option<bool> {
    match id {
        "view.library" => Some(context.library_shown),
        "view.fit-console" => Some(context.console_fit),
        "view.autofit-guest" => Some(context.console_autofit),
        "view.share-clipboard" => Some(context.clipboard_shared),
        "view.full-screen-console" => Some(context.full_screen),
        "library.favorite" => Some(context.favorite),
        "vm.pause" => Some(context.paused),
        "view.stretch-free" => Some(context.console_stretched),
        "view.thumbnail-bar" => Some(context.thumbnail_bar),
        "view.toolbar" => Some(context.toolbar_shown),
        "view.status-bar" => Some(context.status_bar_shown),
        _ => None,
    }
}

/// Why a template refuses a command.
const TEMPLATE: &str = "This VM is a template: clone it, or convert it back to a VM, first.";

/// The commands, by id, in the order the backend and the interface list them.
#[derive(Debug, Clone, Default)]
pub struct Commands {
    by_id: BTreeMap<String, CommandInfo>,
    /// Bumped whenever the set changes, for the keymap.
    generation: u64,
}

impl Commands {
    pub fn new(backend: Vec<CommandInfo>) -> Self {
        let mut by_id = BTreeMap::new();
        for info in CommandInfo::local().into_iter().chain(backend) {
            by_id.entry(info.id.clone()).or_insert(info);
        }
        Self {
            by_id,
            generation: 1,
        }
    }

    pub fn get(&self, id: &str) -> Option<&CommandInfo> {
        self.by_id.get(id)
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.by_id.keys().map(String::as_str)
    }

    /// The catalog the keymap, menus and toolbar resolve labels, icons and shortcuts from.
    pub fn catalog(&self) -> Option<AppCatalog> {
        let defs = self
            .by_id
            .values()
            .map(|info| {
                let mut def = CommandDef::new(info.id.as_str(), info.label.as_str(), Scope::app());
                if let Some(icon) = icon(&info.id) {
                    def = def.with_icon(icon);
                }
                if let Some(binding) = info.shortcut.as_deref().and_then(binding) {
                    def = def.with_default(binding);
                }
                if checked(&info.id, &Context::default()).is_some() {
                    def = def.toggle();
                }
                def
            })
            .collect();
        AppCatalog::new(defs, self.generation).ok()
    }

    /// Whether `id` can run now, and if not, why.
    pub fn state(&self, id: &str, context: &Context) -> Result<(), String> {
        let Some(info) = self.get(id) else {
            return Err("This command is not available.".into());
        };
        if let Some(milestone) = &info.planned {
            return Err(format!("Not yet implemented (planned for {milestone})."));
        }
        if id == "vm.open" {
            // The app asks for the folder itself, so the bundle parameter needs no VM.
            return if context.can_pick {
                Ok(())
            } else {
                Err("Not in this app yet; use `vmcraft-cli vm open <folder>`.".into())
            };
        }
        if id == "vm.import" {
            // The app asks for both folders itself.
            return if context.can_pick {
                Ok(())
            } else {
                Err("Not in this app yet; use `vmcraft-cli vm import`.".into())
            };
        }
        if id == "vm.create" {
            // The app asks for its parameters in the New Virtual Machine form.
            return Ok(());
        }
        if id == "vm.describe" {
            // The summary page's Description field is its form.
            if context.bundle.is_none() {
                return Err("Select a VM first.".into());
            }
            if context.sample {
                return Err("This is the preview's sample VM, not a real one.".into());
            }
            return Ok(());
        }
        if id == "vm.rename" {
            // The app asks for the new name in its Rename dialog.
            if context.bundle.is_none() {
                return Err("Select a VM first.".into());
            }
            if context.sample {
                return Err("This is the preview's sample VM, not a real one.".into());
            }
            return Ok(());
        }
        if id == "vm.scan" {
            // The app asks for the folder itself.
            return if context.can_pick {
                Ok(())
            } else {
                Err("Not in this app yet; use `vmcraft-cli vm scan <folder>`.".into())
            };
        }
        if id == "vm.screenshot" {
            // The app asks where the picture goes; the engine checks the VM runs.
            if context.bundle.is_none() {
                return Err("Select a VM first.".into());
            }
            if context.sample {
                return Err("This is the preview's sample VM, not a real one.".into());
            }
            if context.running != Some(true) {
                return Err("The VM is not running.".into());
            }
            if !context.can_pick {
                return Err("Not in this app yet; use `vmcraft-cli vm screenshot`.".into());
            }
            return Ok(());
        }
        if id == "vm.move" || id == "vm.export-ovf" {
            // The app asks for the folder in its form; the engine checks the VM.
            if context.bundle.is_none() {
                return Err("Select a VM first.".into());
            }
            if context.sample {
                return Err("This is the preview's sample VM, not a real one.".into());
            }
            if context.running == Some(true) {
                return Err("Shut the VM down first.".into());
            }
            return Ok(());
        }
        if id == "vm.move-in" || id == "vm.import-ovf" || id == "vm.import-vmx" {
            // The app asks for the file and the choices in its form.
            return Ok(());
        }
        if info.local {
            return match id {
                "file.close-tab" if context.bundle.is_none() => Err("No VM tab is open.".into()),
                "view.full-screen-console" if !context.console_shown && !context.full_screen => {
                    Err("Open the VM's console first.".into())
                }
                "file.new-window" if !context.can_open_window => {
                    Err("This app can't open another window; open vmcraft again instead.".into())
                }
                "tabs.next" | "tabs.previous" if context.tab_count == 0 => {
                    Err("No VM tab is open.".into())
                }
                _ if id.starts_with("tabs.show-") => match tab_number(id) {
                    Some(n) if n <= context.tab_count => Ok(()),
                    _ => Err("No such tab is open.".into()),
                },
                "vm.grab-input" if !context.console_shown => {
                    Err("Open the VM's console first.".into())
                }
                "view.summary" if !context.console_shown && !context.serial_shown => {
                    Err("The VM's tab shows its summary already.".into())
                }
                "vm.snapshot-manager" | "vm.resume" | "vm.settings" | "vm.removable-devices"
                    if context.bundle.is_none() =>
                {
                    Err("Select a VM first.".into())
                }
                "vm.snapshot-manager" | "vm.resume" | "vm.settings" | "vm.removable-devices"
                    if context.sample =>
                {
                    Err("This is the preview's sample VM, not a real one.".into())
                }
                "vm.resume" if !context.suspended => Err("The VM is not suspended.".into()),
                "edit.copy-ip" if context.bundle.is_none() => Err("Select a VM first.".into()),
                "edit.copy-ip" if context.sample => {
                    Err("This is the preview's sample VM, not a real one.".into())
                }
                "edit.copy-ip" if context.running != Some(true) => {
                    Err("The VM is not running, so it has no address.".into())
                }
                _ => Ok(()),
            };
        }
        let needs_vm = info.required.iter().any(|p| p == "bundle");
        let needs_form = info.required.iter().any(|p| p != "bundle");
        if needs_form {
            let cli = info.id.replace('.', " ");
            return Err(format!("Not yet in the app; use `vmcraft-cli {cli}`."));
        }
        if needs_vm {
            if context.bundle.is_none() {
                return Err("Select a VM first.".into());
            }
            if context.sample {
                return Err("This is the preview's sample VM, not a real one.".into());
            }
            let running = context.running == Some(true);
            let why = match id {
                "vm.power-on" | "vm.power-on-firmware" if running => {
                    Some("The VM is already running.")
                }
                "vm.power-on-firmware" if context.suspended => Some(
                    "The VM is suspended: Power On resumes it where it was, or Discard Saved State lets it start afresh.",
                ),
                "vm.shut-down"
                | "vm.power-off"
                | "vm.suspend"
                | "vm.connect"
                | "vm.console"
                | "vm.send-ctrl-alt-del"
                | "vm.serial-console"
                | "vm.install-tools"
                | "vm.pause"
                | "vm.reset"
                | "vm.restart"
                    if context.running == Some(false) =>
                {
                    Some("The VM is not running.")
                }
                "vm.power-on"
                | "vm.power-on-firmware"
                | "vm.snapshot"
                | "vm.suspend"
                | "vm.revert-current"
                    if context.template =>
                {
                    Some(TEMPLATE)
                }
                "vm.discard-state" if !context.suspended => Some("The VM is not suspended."),
                "vm.make-template" if context.template => Some("The VM is already a template."),
                "vm.make-template" | "vm.delete" | "vm.upgrade-machine" if running => {
                    Some("Shut the VM down first.")
                }
                "template.to-vm" if !context.template => Some("The VM is not a template."),
                _ => None,
            };
            if let Some(why) = why {
                return Err(why.into());
            }
        }
        Ok(())
    }

    /// Every command's state this frame.
    pub fn states(&self, context: &Context) -> CommandStates {
        let mut states = CommandStates::new();
        for info in self.by_id.values() {
            let state = match self.state(&info.id, context) {
                Ok(()) => CommandState::new()
                    .enabled(true)
                    .hint(info.description.as_str()),
                Err(reason) => CommandState::new().enabled(false).hint(reason),
            };
            let state = match checked(&info.id, context) {
                Some(on) => state.checked(on),
                None => state,
            };
            states.set(info.id.as_str(), state);
        }
        states
    }
}

/// The catalogue icon a command shows on the toolbar and the Home page.
pub fn icon(id: &str) -> Option<&'static str> {
    Some(match id {
        "vm.create" => "plus",
        "vm.open" => "folder_open",
        "vm.import-ovf" | "vm.import-vmx" => "import",
        "vm.export-ovf" => "export",
        "host.add" => "monitor",
        "vm.power-on" => "play",
        "vm.suspend" => "pause",
        "vm.shut-down" => "square",
        "vm.power-off" => "ban",
        "vm.restart" => "refresh",
        "vm.snapshot" => "camera",
        "vm.snapshot-manager" => "clock",
        "vm.resume" => "play",
        "vm.connect" | "vm.power-on-connect" => "link",
        "vm.send-ctrl-alt-del" => "keyboard",
        "vm.serial-console" => "code",
        "vm.console" => "app_window",
        "view.full-screen-console" => "scan",
        "vm.revert-current" => "undo_2",
        "view.library" => "panel_left",
        "view.thumbnail-bar" => "film",
        "view.stretch-free" => "maximize_2",
        "vm.settings" | "edit.preferences" => "settings",
        "edit.copy-ip" => "copy",
        "edit.network-editor" => "network",
        "view.home" => "home",
        "view.summary" => "info",
        "view.fit-console" => "scan",
        "view.autofit-guest" => "monitor",
        "view.share-clipboard" => "copy",
        "help.about" | "help.contents" => "info",
        "help.check-computer" => "check",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn described() -> Value {
        json!([
            {"id": "vm.create", "label": "New Virtual Machine", "description": "Creates.", "shortcut": "Ctrl+N",
             "planned": null, "params": [{"name": "folder", "required": true}, {"name": "name", "required": true}]},
            {"id": "vm.power-on", "label": "Power On", "description": "Starts.", "shortcut": "Ctrl+B",
             "planned": null, "params": [{"name": "bundle", "required": true}]},
            {"id": "vm.suspend", "label": "Suspend", "description": "Saves.", "shortcut": null,
             "planned": "M1", "params": [{"name": "bundle", "required": true}]},
            {"id": "vm.later", "label": "Later", "description": "Later.", "planned": "M10", "params": []},
            {"id": "vm.retitle", "label": "Retitle", "description": "Retitles.", "planned": null,
             "params": [{"name": "bundle", "required": true}, {"name": "name", "required": true}]},
            {"broken": true},
        ])
    }

    fn commands() -> Commands {
        Commands::new(CommandInfo::from_describe(&described()))
    }

    #[test]
    fn backend_commands_are_read_from_describe() {
        let infos = CommandInfo::from_describe(&described());
        assert_eq!(infos.len(), 5, "the unreadable entry is skipped");
        let create = &infos[0];
        assert_eq!(create.required, ["folder", "name"]);
        assert_eq!(create.shortcut.as_deref(), Some("Ctrl+N"));
        assert!(!create.local);
    }

    #[test]
    fn states_say_why_a_command_is_off() {
        let commands = commands();
        let none = Context::default();
        let vm = Context {
            bundle: Some("/vms/A.vmcraft".into()),
            running: Some(false),
            ..Context::default()
        };
        let running = Context {
            running: Some(true),
            ..vm.clone()
        };
        assert_eq!(
            commands.state("vm.suspend", &vm),
            Err("Not yet implemented (planned for M1).".into())
        );
        assert_eq!(
            commands.state("vm.power-on", &none),
            Err("Select a VM first.".into())
        );
        assert_eq!(commands.state("vm.power-on", &vm), Ok(()));
        assert_eq!(
            commands.state("vm.power-on", &running),
            Err("The VM is already running.".into())
        );
        assert_eq!(
            commands.state("vm.create", &none),
            Ok(()),
            "the app has a form"
        );
        assert_eq!(
            commands.state("vm.retitle", &vm),
            Err("Not yet in the app; use `vmcraft-cli vm retitle`.".into())
        );
        let sample = Context {
            sample: true,
            ..vm.clone()
        };
        assert!(commands.state("vm.power-on", &sample).is_err());
        assert_eq!(commands.state("view.library", &none), Ok(()));
        assert_eq!(
            commands.state("file.close-tab", &none),
            Err("No VM tab is open.".into())
        );
        assert_eq!(commands.state("file.close-tab", &vm), Ok(()));
        assert!(commands.state("no.such", &none).is_err());
    }

    #[test]
    fn later_releases_are_hidden_from_this_one() {
        let commands = commands();
        let shown = |id: &str| commands.get(id).is_some_and(CommandInfo::in_this_release);
        assert!(shown("vm.power-on"));
        assert!(shown("vm.suspend"));
        assert!(!shown("vm.later"));
    }

    #[test]
    fn every_command_reaches_the_keymap() {
        let commands = commands();
        let catalog = commands.catalog().unwrap();
        assert_eq!(catalog.defs().len(), commands.ids().count());
        for (_, _, _, shortcut, _) in UI_COMMANDS {
            if let Some(shortcut) = shortcut {
                assert!(binding(shortcut).is_some(), "{shortcut} does not parse");
            }
        }
        assert!(binding("Ctrl+Shift+C").is_some());
    }

    #[test]
    fn pause_reset_and_power_on_to_firmware_follow_the_vm_state() {
        let on_vm = |id: &str| CommandInfo {
            id: id.into(),
            label: id.into(),
            description: String::new(),
            shortcut: None,
            planned: None,
            required: vec!["bundle".into()],
            local: false,
        };
        let commands = Commands::new(
            ["vm.pause", "vm.reset", "vm.restart", "vm.power-on-firmware"]
                .into_iter()
                .map(on_vm)
                .collect(),
        );
        let off = Context {
            bundle: Some("/vms/A.vmcraft".into()),
            running: Some(false),
            ..Context::default()
        };
        let running = Context {
            running: Some(true),
            ..off.clone()
        };
        let suspended = Context {
            suspended: true,
            ..off.clone()
        };
        for id in ["vm.pause", "vm.reset", "vm.restart"] {
            assert_eq!(
                commands.state(id, &off),
                Err("The VM is not running.".into())
            );
            assert_eq!(commands.state(id, &running), Ok(()));
        }
        assert_eq!(commands.state("vm.power-on-firmware", &off), Ok(()));
        assert_eq!(
            commands.state("vm.power-on-firmware", &running),
            Err("The VM is already running.".into())
        );
        assert!(commands.state("vm.power-on-firmware", &suspended).is_err());
        let paused = Context {
            paused: true,
            ..running.clone()
        };
        assert_eq!(checked("vm.pause", &paused), Some(true));
        assert_eq!(checked("vm.pause", &running), Some(false));
    }
}
