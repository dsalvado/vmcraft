//! The main window: menus, toolbar, library, Home and VM tabs, status bar.
//!
//! [`Vmcraft`] holds the window's state and answers the three calls a craft app's driver
//! makes each frame ([`frame_input`](Vmcraft::frame_input), [`ui`](Vmcraft::ui),
//! [`output`](Vmcraft::output)). Every control runs a command; the backend runs the engine's,
//! this module runs the interface's own.

use craft::behavior::keyed;
use craft::behavior::{ColumnWidth, IconId};
use craft::menu::{ItemState, LayoutOptions, MenuBar, MenuBarUi, Target, apply_state};
use craft::theme::ControlSize;
use craft::theme::variant::{Emphasis, Tone, Variant};
use craft::ui::bars::{BarItem, BarItems, ItemDisplay};
use craft::ui::buttons::{Button, IconButton, SplitButton, SplitMenu};
use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, Entry};
use craft::ui::contract::{
    BodyCx, Gap, LeastHeight, Pad, Props as _, Revision, SaveKey, Scroll, Show as _,
    ShowCollection as _, ShowContainer as _, Tracked,
};
use craft::ui::display::{Divider, Icon, Shade, Text};
use craft::ui::layout::GridFit;
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::commands::{
    ClipItem, ClipboardHandle, CommandGate, CommandInput, CommandStates,
};
use craft::ui::runtime::env::{RootEnv, WindowKey};
use craft::ui::runtime::frame::{FrameInput, FrameOutput};
use craft::ui::runtime::toast::{self, Toast, ToastEnd, ToastId};
use craft::ui::shell::{AppShell, Slot, SlotSize, ViewportWindow, ViewportWindowKind};
use craft::ui::style::{GlyphRole, TypeRole};
use craft::ui::tabs::{Tab, TabStrip};
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Map, Value};

use crate::about::{About, BuildInfo};
use crate::backend::{Backend, HostClipboard, PathPicker, Pick, PickFor};
use crate::closing::{CloseHow, Closing};
use crate::commands::{CommandInfo, Commands, Context};
use crate::console_view::{ConsoleView, Polled, Scale};
use crate::device_bar::{self, DeviceBar};
use crate::serial_view::SerialView;

/// What a running VM's tab shows instead of its summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    /// Its screen.
    Console,
    /// Its serial port, as a terminal.
    Serial,
}
use crate::dialogs::{
    CloneForm, Confirm, MakeTemplate, Manager, Outcome, Rename, TakeSnapshot,
    Target as DialogTarget,
};
use crate::editor::NetworkEditor;
use crate::frame;
use crate::home;
use crate::library;
use crate::look;
use crate::menus;
use crate::network;
use crate::new_vm::NewVmForm;
use crate::settings::NetworkSettings;

/// How often the Network panel looks again while an adapter waits for an address, in
/// seconds.
const NETWORK_REFRESH: f64 = 5.0;
/// How often the console looks again whether the guest tools are in, to resize the guest.
const TOOLS_RECHECK: f64 = 10.0;
/// The note a copy leaves; notes starting so are never read as errors.
const COPIED_PREFIX: &str = "Copied ";
/// The note a long copy leaves.
const COPIED: &str = "Copied to the clipboard.";
/// Most problem cards followed at once.
const MAX_PROBLEM_CARDS: usize = 16;

/// How often the console asks again whether the guest has spice-vdagent, in seconds.
const CLIPBOARD_AGENT_REFRESH: f64 = 5.0;

/// The Network panel of the VM in front.
#[derive(Debug, Clone)]
struct NetworkPanel {
    bundle: String,
    /// What `vm.addresses` said, or why it couldn't be asked.
    report: Result<network::Report, String>,
    /// When it was read, on egui's clock; set on the first pass that shows it.
    read_at: Option<f64>,
}

/// The Guest tools panel: what `vm.tools` said about the VM in front.
struct ToolsPanel {
    bundle: String,
    report: Result<crate::tools::Report, String>,
    /// When it was read, on egui's clock; set on the first pass that shows it.
    read_at: Option<f64>,
}

/// The library's least width, in points.
const LIBRARY_WIDTH: f32 = 290.0;

/// A Home tile as shown: its command, its words, its picture, and why it can't run.
type ShownTile = (
    &'static str,
    (&'static str, &'static str),
    home::Picture,
    Option<String>,
);

/// The most the summary page's picture of the screen (its live copy of the console,
/// last screen or dark screen) spreads to, in points: the mockup's 560. A narrower
/// column gives it its own width.
const THUMBNAIL_WIDTH: f32 = 560.0;

/// A window showing one of the VM in front's other displays.
struct HeadWindow {
    view: ConsoleView,
    /// The user closed it; Open Console brings it back.
    closed: bool,
    /// Its window is full screen (Ctrl+Alt+Enter in it).
    full_screen: bool,
}

/// One VM, in the library or in a tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmTab {
    /// The VM's bundle folder.
    pub bundle: String,
    /// The name the tab shows.
    pub name: String,
    /// Running, when known.
    pub running: Option<bool>,
    /// Running in this backend's engine, not in another vmcraft process.
    pub here: bool,
    /// The bundle was there when the library was last read.
    pub present: bool,
    /// The preview's sample, not a real VM.
    pub sample: bool,
    /// A template, never started or changed.
    pub template: bool,
    /// Suspended, as far as known.
    pub suspended: bool,
    /// Moved to another host (M7.3), as far as known.
    pub moved: bool,
    /// Marked as a favorite: listed first in the library.
    pub favorite: bool,
    /// Paused (frozen in memory), as far as known.
    pub paused: bool,
}

impl VmTab {
    fn sample() -> Self {
        Self {
            bundle: "Sample.vmcraft".into(),
            name: "Sample VM".into(),
            running: Some(false),
            here: false,
            present: true,
            sample: true,
            template: false,
            suspended: false,
            moved: false,
            favorite: false,
            paused: false,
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
            here: entry.get("running_here").and_then(Value::as_bool) == Some(true),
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
            moved: false,
            favorite: entry
                .get("favorite")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            paused: false,
        })
    }
}

/// Which VMs the library lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LibraryFilter {
    #[default]
    All,
    Running,
    Favorites,
    Templates,
}

impl LibraryFilter {
    fn keeps(self, vm: &VmTab) -> bool {
        match self {
            Self::All => true,
            Self::Running => vm.running == Some(true),
            Self::Favorites => vm.favorite,
            Self::Templates => vm.template,
        }
    }
}

/// Whether `vm` matches the library's search text (its name or folder, case ignored).
fn matches_search(vm: &VmTab, search: &str) -> bool {
    let search = search.trim().to_lowercase();
    search.is_empty()
        || vm.name.to_lowercase().contains(&search)
        || vm.bundle.to_lowercase().contains(&search)
}

/// Where the open VM tabs are kept between launches (UI.20).
const TABS_KEY: SaveKey = SaveKey::new("ui_egui.tabs");
/// Where the kept tabs' last `vm.info` reads are kept between launches (UI.20).
const INFO_KEY: SaveKey = SaveKey::new("ui_egui.vm_info");
/// At most this many tabs come back.
const MAX_KEPT_TABS: usize = 64;

/// The VM tabs kept between launches: their bundles in order, and the one in front.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct KeptTabs {
    open: Vec<String>,
    shown: Option<String>,
}

/// What the console says while Autofit Guest waits for the guest tools.
pub const GUEST_KEEPS_SIZE: &str = "The console scales the VM's screen to fit. The guest takes the tab's size once its guest tools are running.";
/// The height kept under the console for the device bar.
const BAR_HEIGHT: f32 = 40.0;
/// The room the guest tools banner takes under the console.
const BANNER_HEIGHT: f32 = 44.0;
/// How wide each picture in the thumbnail bar is.
const THUMB_WIDTH: f32 = 160.0;
/// What the guest tools banner says.
const BANNER_TEXT: &str = "This VM doesn't have vmcraft's guest tools yet: they bring its drivers and the guest agent, which vmcraft uses to see its addresses and copy files in.";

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
    /// Whether the library's "This computer" shows its VMs.
    library_open: bool,
    states: Tracked<CommandStates>,
    /// The context the states were built for.
    states_for: Option<Context>,
    library_shown: bool,
    /// The VMs in the library, as the backend last listed them.
    library: Vec<VmTab>,
    /// Why the library couldn't be listed, if it couldn't.
    library_error: Option<String>,
    /// The library's search text.
    library_search: String,
    /// Which VMs the library lists.
    library_filter: LibraryFilter,
    picker: Option<Box<dyn PathPicker>>,
    /// Reads the host's clipboard, for the guest.
    host_clipboard: Option<Box<dyn HostClipboard>>,
    /// The host's clipboard was asked for its text, and hasn't answered yet.
    host_clipboard_asked: bool,
    /// The open VM tabs; the Home tab is always first and is not in the list.
    tabs: Vec<VmTab>,
    /// 0 for Home, else the VM tab at `selected - 1`.
    selected: usize,
    /// Messages for the user, shown as toasts on the next pass.
    notes: Vec<String>,
    /// The cards of known errors on screen, with the error's own text (M9.4).
    problem_cards: Vec<(ToastId, &'static vm_core::problems::Problem, String)>,
    /// Why the backend's command list couldn't be read, if it couldn't.
    backend_error: Option<String>,
    about: About,
    about_open: bool,
    /// The open log viewers: vmcraft's own and VMs' ([`crate::log_view`]).
    log_views: Vec<crate::log_view::LogViewer>,
    /// The console's device bar, for the VM whose console shows.
    device_bar: Option<DeviceBar>,
    /// The VM and CD/DVD drive the device bar asked a disc image for.
    bar_drive: Option<(String, String)>,
    /// Import VM Folder: the bundle folder picked, while the destination is asked.
    import_source: Option<String>,
    /// A folder to show in the file manager at the next frame.
    to_reveal: Option<String>,
    /// A page of the user guide to open in the browser at the next frame.
    to_open: Option<String>,
    /// The summary page's description as typed, for the VM in front.
    description: Option<DescriptionDraft>,
    /// The last screen of VMs whose console closed, newest last: the summary page shows
    /// it, dimmed, while the VM is off. Kept in memory only.
    last_screens: Vec<(String, egui::TextureHandle, [u32; 2])>,
    /// The dialog open over the window, if any.
    dialog: Option<Open>,
    /// Whether the window is on its way to closing, with VMs running.
    closing: Closing,
    /// The Snapshot Manager comes back when the dialog opened from it finishes.
    back_to_manager: bool,
    /// Whether the Virtual Network Editor comes back once the open dialog closes.
    back_to_editor: bool,
    /// The Network panel's report for the VM in front.
    network: Option<NetworkPanel>,
    /// The Guest tools panel's report for the VM in front.
    tools: Option<ToolsPanel>,
    /// `vm.info` of the VM in front, by bundle, for its device list; read again after
    /// a dialog changed something.
    hardware: Option<(String, Value)>,
    /// The last `vm.info` read for each VM, drawn at once when its page shows while
    /// the engine is asked again on the next frame (UI.20); kept between launches
    /// for the kept tabs.
    info_cache: std::collections::HashMap<String, Value>,
    /// A VM whose page drew from the cache and is read afresh on the next frame.
    info_due: Option<String>,
    /// The cache changed since it was last saved.
    info_changed: bool,
    /// The summary page's Compatibility section shows the needs that are met in full.
    compat_expanded: bool,
    /// The status bar's line about the VM in front's USB devices and shared folders.
    devices_line: Option<String>,
    /// Text to put on the clipboard on the next pass.
    to_copy: Vec<String>,
    /// What was last put on the clipboard.
    last_copied: Option<String>,
    /// A VM's console password to put on the clipboard on the next pass, by bundle: never
    /// shown or said, and forgotten by the engine once copied.
    /// The VM, its password, and whether vmcraft forgets it once copied (a console
    /// password, offered once; not a Windows account's, which stays kept).
    password_to_copy: Option<(String, zeroize::Zeroizing<String>, bool)>,
    /// The VMs whose console password was copied in this window, for the check mark.
    passwords_copied: std::collections::HashSet<String>,
    /// The console of the VM in front, while it runs.
    console: Option<ConsoleView>,
    /// The VM in front's other displays (heads past the first), each in a window of
    /// its own while its console page shows.
    heads: Vec<HeadWindow>,
    /// The VMs whose tabs show their console rather than their summary.
    consoles_shown: std::collections::BTreeMap<String, Page>,
    /// The serial console of the VM in front, once opened, while it runs.
    serial: Option<SerialView>,
    /// How consoles are scaled.
    scale: Scale,
    /// The guest is asked to follow the console's size.
    autofit: bool,
    /// The clipboard is shared with the guest in the console.
    share_clipboard: bool,
    /// Why the clipboard isn't shared with the VM in front, if it isn't (its bundle,
    /// the reason, and when it was asked, on the window's clock), for the console's hint.
    clipboard_agent: Option<(String, Option<&'static str>, f64)>,
    /// The console fills the display, and whether the window was told so.
    full_screen: bool,
    full_screen_applied: bool,
    /// The open tabs' VMs last seen running, to notice when they stop (UI.8).
    seen_running: std::collections::HashSet<String>,
    /// The VM tabs come back at launch and are kept as they change (the desktop app
    /// turns it on; UI.20). `None` until the first frame has restored them.
    remember_tabs: bool,
    tabs_restored: bool,
    tabs_kept: Option<KeptTabs>,
    /// Files dropped on a console, on their way into the guest.
    copies: crate::copies::Copies,
    /// VMs started with Power On and Connect, waiting for their guest to answer.
    connect_after: Vec<ConnectAfter>,
    /// Long commands running in the background, for the status bar.
    jobs: crate::jobs::Jobs,
    /// The thumbnail bar shows along the bottom.
    thumbnail_bar: bool,
    /// The toolbar and the status bar show.
    toolbar_shown: bool,
    status_bar_shown: bool,
    /// Opens another window of the app (New Window), where the app can.
    window_opener: Option<Box<dyn FnMut() -> Result<(), String>>>,
    /// The open tabs' names the menu bar lists in its Tabs menu.
    menu_tabs: Vec<String>,
    /// The VM whose screen Capture Screen saves, while its file dialog is open.
    screenshot_of: Option<String>,
    /// The VMs whose guest tools banner was put off with Remind Me Later, until the
    /// window closes.
    tools_later: std::collections::HashSet<String>,
}

/// How often Power On and Connect asks whether the guest answers, in seconds.
pub const CONNECT_EVERY: f64 = 2.0;
/// How long it waits for the guest, in seconds.
pub const CONNECT_WAIT: f64 = 300.0;

/// A VM started with Power On and Connect, waiting for its guest.
#[derive(Debug, Clone)]
struct ConnectAfter {
    bundle: String,
    name: String,
    /// When the window started waiting (its clock), set at the first look.
    since: Option<f64>,
    /// When it last asked.
    asked: Option<f64>,
}

/// A dialog open over the window ([`crate::dialogs`]).
#[derive(Debug, Clone)]
pub enum Open {
    Take(TakeSnapshot),
    Manager(Manager),
    Clone(CloneForm),
    Template(MakeTemplate),
    Rename(Rename),
    Scan(crate::dialogs::ScanResults),
    Confirm(Confirm),
    Choose(crate::dialogs::Choose),
    Settings(Box<NetworkSettings>),
    Editor(NetworkEditor),
    NewVm(Box<NewVmForm>),
    Devices(crate::devices::RemovableDevices),
    MoveOut(Box<crate::moves::MoveOut>),
    MoveIn(Box<crate::moves::MoveIn>),
    ImportOvf(Box<crate::moves::ImportOvf>),
    Export(Box<crate::moves::ExportOva>),
    FirstRun(Box<crate::first_run::FirstRun>),
    Problem(Box<crate::problem::ProblemView>),
    Preferences(Box<crate::preferences::Preferences>),
    StartOrder(Box<crate::start_order::StartOrder>),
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
            env: crate::look::sizes::root(),
            menu,
            laid_out: None,
            library_open: true,
            states: Tracked::default(),
            states_for: None,
            library_shown: true,
            library: Vec::new(),
            library_error: None,
            library_search: String::new(),
            library_filter: LibraryFilter::default(),
            picker: None,
            host_clipboard: None,
            host_clipboard_asked: false,
            tabs: Vec::new(),
            selected: 0,
            notes: Vec::new(),
            problem_cards: Vec::new(),
            backend_error,
            about: About::new(build),
            about_open: false,
            log_views: Vec::new(),
            device_bar: None,
            bar_drive: None,
            import_source: None,
            to_reveal: None,
            to_open: None,
            description: None,
            last_screens: Vec::new(),
            dialog: None,
            closing: Closing::No,
            back_to_manager: false,
            back_to_editor: false,
            network: None,
            tools: None,
            devices_line: None,
            to_copy: Vec::new(),
            last_copied: None,
            password_to_copy: None,
            passwords_copied: std::collections::HashSet::new(),
            console: None,
            heads: Vec::new(),
            consoles_shown: std::collections::BTreeMap::new(),
            serial: None,
            scale: Scale::Fit,
            autofit: true,
            share_clipboard: true,
            hardware: None,
            compat_expanded: false,
            clipboard_agent: None,
            full_screen: false,
            full_screen_applied: false,
            seen_running: std::collections::HashSet::new(),
            remember_tabs: false,
            info_cache: std::collections::HashMap::new(),
            info_due: None,
            info_changed: false,
            tabs_restored: false,
            tabs_kept: None,
            copies: crate::copies::Copies::default(),
            connect_after: Vec::new(),
            jobs: crate::jobs::Jobs::default(),
            thumbnail_bar: false,
            toolbar_shown: true,
            status_bar_shown: true,
            window_opener: None,
            menu_tabs: Vec::new(),
            screenshot_of: None,
            tools_later: std::collections::HashSet::new(),
        };
        app.refresh_library();
        app
    }

    /// Lets Open VM Bundle ask for a folder through `picker`.
    pub fn with_host_clipboard(mut self, clipboard: Box<dyn HostClipboard>) -> Self {
        self.host_clipboard = Some(clipboard);
        self
    }

    /// Lets New Window open another window of the app through `open`.
    pub fn with_window_opener(mut self, open: Box<dyn FnMut() -> Result<(), String>>) -> Self {
        self.window_opener = Some(open);
        self.states_for = None;
        self
    }

    /// Lets Open VM Bundle ask for a folder through `picker`.
    pub fn with_picker(mut self, picker: Box<dyn PathPicker>) -> Self {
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
        // Favorites first, each group in the library's own order.
        library.sort_by_key(|vm| !vm.favorite);
        // Open tabs follow their VM's newer name and state.
        for tab in &mut self.tabs {
            if let Some(listed) = library.iter().find(|vm| vm.bundle == tab.bundle) {
                let (suspended, paused) = (tab.suspended, tab.paused);
                *tab = listed.clone();
                tab.suspended = suspended;
                tab.paused = paused;
            }
        }
        self.library = library;
        self.states_for = None;
    }

    /// The VMs the library lists (before its search and filter), favorites first.
    pub fn library_vms(&self) -> &[VmTab] {
        &self.library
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
            favorite: current.is_some_and(|tab| tab.favorite),
            paused: current.is_some_and(|tab| tab.paused),
            suspended: current.is_some_and(|tab| tab.suspended),
            console_shown: current.is_some_and(|tab| self.shows_console(tab)),
            serial_shown: current.is_some_and(|tab| self.shows_serial(tab)),
            console_fit: self.scale == Scale::Fit,
            console_stretched: self.scale == Scale::Stretch,
            thumbnail_bar: self.thumbnail_bar,
            tab_count: self.tabs.len(),
            toolbar_shown: self.toolbar_shown,
            status_bar_shown: self.status_bar_shown,
            can_open_window: self.window_opener.is_some(),
            console_captured: self.captured(),
            full_screen: self.full_screen,
            console_autofit: self.autofit,
            clipboard_shared: self.share_clipboard,
        }
    }

    /// Whether a console (any display's) or the serial console has the keyboard.
    fn captured(&self) -> bool {
        self.console.as_ref().is_some_and(ConsoleView::captured)
            || self.heads.iter().any(|head| head.view.captured())
            || self.serial.as_ref().is_some_and(SerialView::captured)
    }

    /// The windows of the VM in front's other displays, open while they show.
    pub fn heads(&self) -> impl Iterator<Item = &ConsoleView> {
        self.heads
            .iter()
            .filter(|head| !head.closed)
            .map(|head| &head.view)
    }

    /// Whether `tab` shows its console: asked for, and the VM runs.
    fn shows_console(&self, tab: &VmTab) -> bool {
        self.shows(tab) == Some(Page::Console)
    }

    /// Whether `tab` shows its serial console: asked for, and the VM runs.
    fn shows_serial(&self, tab: &VmTab) -> bool {
        self.shows(tab) == Some(Page::Serial)
    }

    /// The console page `tab` shows instead of its summary, if any.
    fn shows(&self, tab: &VmTab) -> Option<Page> {
        if tab.running != Some(true) || tab.sample {
            return None;
        }
        self.consoles_shown.get(&tab.bundle).copied()
    }

    /// The serial console of the VM in front, if one is open.
    pub fn serial(&self) -> Option<&SerialView> {
        self.serial.as_ref()
    }

    /// The console of the VM in front, if one is open.
    pub fn console(&self) -> Option<&ConsoleView> {
        self.console.as_ref()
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

    /// Opens the log viewer of `source`, or brings it back to the log's end when it is
    /// open already.
    fn open_log(&mut self, source: crate::log_view::Source) {
        match self
            .log_views
            .iter_mut()
            .find(|view| view.source.same_log(&source))
        {
            Some(view) => {
                view.run = 0;
                view.offset = None;
                view.stale = true;
            }
            None => self.log_views.push(crate::log_view::LogViewer::new(source)),
        }
    }

    /// The open log viewers: each reads its log when it must, then shows.
    fn log_views(&mut self, ui: &mut Ui) {
        use crate::log_view::Action;
        let mut closed = Vec::new();
        for (at, view) in self.log_views.iter_mut().enumerate() {
            if view.stale {
                let (id, arguments) = view.request();
                view.load(self.backend.run(id, &arguments));
            }
            match view.show(ui) {
                Some(Action::Copy(text)) => {
                    let entries = text.lines().count();
                    let clipboard = ClipboardHandle::of(ui.ctx());
                    match clipboard.offer(&[ClipItem::Text(text.as_str().into())]) {
                        Ok(_) => self.notes.push(if entries == 1 {
                            "Copied the log entry.".to_owned()
                        } else {
                            format!("Copied {entries} lines of the log.")
                        }),
                        Err(error) => self.notes.push(format!("Couldn't copy: {error}")),
                    }
                }
                Some(Action::Reveal(file)) => {
                    craft::ui::runtime::open::request_open(
                        ui.ctx(),
                        craft::ui::runtime::open::OpenRequest::Reveal(file.into()),
                    );
                }
                Some(Action::Note(note)) => self.notes.push(note),
                Some(Action::Closed) => closed.push(at),
                None => {}
            }
        }
        for at in closed.into_iter().rev() {
            self.log_views.remove(at);
        }
    }

    /// The open log viewers, for tests.
    pub fn log_viewers(&self) -> &[crate::log_view::LogViewer] {
        &self.log_views
    }

    /// Copies `files` (dropped on the console of the VM in front) into its guest's drop
    /// folder, each in turn, through the guest agent; progress shows over the console.
    pub fn drop_files(&mut self, files: Vec<std::path::PathBuf>) {
        if files.is_empty() {
            return;
        }
        let Some(bundle) = self.current().map(|tab| tab.bundle.clone()) else {
            return;
        };
        let notes = self.copies.start(self.backend.as_mut(), &bundle, files);
        self.notes.extend(notes);
    }

    /// The copies into guests not finished yet.
    pub fn copies(&self) -> &[crate::copies::FileCopy] {
        self.copies.rows()
    }

    /// The jobs running in the background, as last asked.
    pub fn jobs(&self) -> &[crate::jobs::JobRow] {
        self.jobs.rows()
    }

    /// Asks how the jobs are going, when it's time; a job that ended is told to the user,
    /// and the library and the VM in front are read again, since a job may have changed
    /// them.
    fn poll_jobs(&mut self, ctx: &egui::Context) {
        if self.commands.get("job.list").is_none() {
            return;
        }
        let now = ctx.input(|input| input.time);
        let notes = self.jobs.poll(self.backend.as_mut(), now);
        if !notes.is_empty() {
            self.notes.extend(notes);
            self.refresh_library();
            self.refresh_status();
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(self.jobs.every()));
    }

    /// Power On and Connect: asks each VM waiting to be connected to whether its guest
    /// answers, when it's time; once it does, connects as Connect Now does. A VM that
    /// stopped, or didn't answer in [`CONNECT_WAIT`] seconds, is given up on, saying
    /// so.
    fn poll_connects(&mut self, ctx: &egui::Context) {
        if self.connect_after.is_empty() {
            return;
        }
        let now = ctx.input(|input| input.time);
        let waiting = std::mem::take(&mut self.connect_after);
        for mut vm in waiting {
            let since = *vm.since.get_or_insert(now);
            if vm.asked.is_some_and(|at| now - at < CONNECT_EVERY) {
                self.connect_after.push(vm);
                continue;
            }
            vm.asked = Some(now);
            let mut arguments = Map::new();
            arguments.insert("bundle".into(), Value::String(vm.bundle.clone()));
            match self.backend.run("vm.connect", &arguments) {
                Ok(answer) if answer.get("ready").and_then(Value::as_bool) == Some(true) => {
                    let context = Context {
                        bundle: Some(vm.bundle.clone()),
                        ..Context::default()
                    };
                    self.connect(&context);
                }
                Ok(answer) if now - since >= CONNECT_WAIT => {
                    let hint = answer
                        .get("hint")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let note = format!(
                        "{} didn't answer in {} minutes, so it wasn't connected to. {hint} Connect Now tries again.",
                        vm.name,
                        CONNECT_WAIT / 60.0
                    );
                    self.notes.push(note.chars().take(500).collect());
                }
                Ok(_) => self.connect_after.push(vm),
                Err(error) => self
                    .notes
                    .push(format!("{} wasn't connected to: {error}", vm.name)),
            }
        }
        if !self.connect_after.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(CONNECT_EVERY));
        }
    }

    /// The VMs Power On and Connect is waiting on, by name.
    pub fn connecting(&self) -> Vec<String> {
        self.connect_after
            .iter()
            .map(|vm| vm.name.clone())
            .collect()
    }

    /// Asks how the copies into guests are going, while any is unfinished.
    fn poll_copies(&mut self, ctx: &egui::Context) {
        if !self.copies.active() {
            return;
        }
        let now = ctx.input(|input| input.time);
        let notes = self.copies.poll(self.backend.as_mut(), now);
        self.notes.extend(notes);
        if self.copies.active() {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                crate::copies::POLL_EVERY,
            ));
        }
    }

    /// The line over a console saying how the copies into its guest go, with a button
    /// stopping them.
    fn copies_line(&mut self, ui: &mut Ui) {
        let Some(bundle) = self.console.as_ref().map(|view| view.bundle().to_owned()) else {
            return;
        };
        let Some(progress) = self.copies.progress(&bundle) else {
            return;
        };
        let mut cancel = false;
        Row::new().show(ui, |ui, _| {
            Text::new(progress.clone()).shade(Shade::Muted).show(ui);
            cancel = Button::new("Stop Copying").show(ui).clicked();
        });
        if cancel {
            let notes = self.copies.cancel(self.backend.as_mut(), &bundle);
            self.notes.extend(notes);
        }
    }

    /// What the window has told the user, oldest first.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// What was last put on the clipboard (Copy IP Address, the Network panel's Copy).
    pub fn last_copied(&self) -> Option<&str> {
        self.last_copied.as_deref()
    }

    /// The Network panel's report for the VM in front, if it could be read.
    pub fn network_report(&self) -> Option<&network::Report> {
        self.network
            .as_ref()
            .and_then(|panel| panel.report.as_ref().ok())
    }

    /// Reads the Network panel's report for the VM in front again.
    fn refresh_network(&mut self) {
        let Some(tab) = self.current().filter(|tab| !tab.sample && !tab.template) else {
            self.network = None;
            return;
        };
        if self.commands.get("vm.addresses").is_none() {
            self.network = None;
            return;
        }
        let bundle = tab.bundle.clone();
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle.clone()));
        let report = self
            .backend
            .run("vm.addresses", &arguments)
            .map(|value| network::read(&value));
        self.network = Some(NetworkPanel {
            bundle,
            report,
            read_at: None,
        });
    }

    /// The Guest tools panel's report for the VM in front, if it could be read.
    pub fn tools_report(&self) -> Option<&crate::tools::Report> {
        self.tools
            .as_ref()
            .and_then(|panel| panel.report.as_ref().ok())
    }

    /// Whether the guest of the VM in front follows a new screen size: only once its
    /// guest tools are in. A guest without them may switch its display to the size asked
    /// and keep drawing at the old one (the Linux text console does), losing its bottom.
    /// Until then the report is read again every [`TOOLS_RECHECK`] seconds.
    fn guest_follows_room(&mut self, ctx: &egui::Context) -> bool {
        let Some(bundle) = self.current().map(|tab| tab.bundle.clone()) else {
            return false;
        };
        let now = ctx.input(|input| input.time);
        if self.tools.as_ref().map(|panel| &panel.bundle) != Some(&bundle) {
            self.refresh_tools();
        }
        let follows = self
            .tools_report()
            .is_some_and(|report| report.state == "installed");
        if !follows && let Some(panel) = &mut self.tools {
            let read_at = *panel.read_at.get_or_insert(now);
            if now - read_at >= TOOLS_RECHECK {
                self.refresh_tools();
                if let Some(panel) = &mut self.tools {
                    panel.read_at = Some(now);
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(TOOLS_RECHECK));
        }
        follows
    }

    /// Reads the Guest tools panel's report for the VM in front again.
    fn refresh_tools(&mut self) {
        let Some(tab) = self.current().filter(|tab| !tab.sample && !tab.template) else {
            self.tools = None;
            return;
        };
        if self.commands.get("vm.tools").is_none() {
            self.tools = None;
            return;
        }
        let bundle = tab.bundle.clone();
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle.clone()));
        let report = self
            .backend
            .run("vm.tools", &arguments)
            .map(|value| crate::tools::read(&value));
        self.tools = Some(ToolsPanel {
            bundle,
            report,
            read_at: None,
        });
    }

    /// Install Guest Tools: puts the disk in and starts the installer, or says what to
    /// run in the guest.
    fn install_tools(&mut self, context: &Context) {
        let mut arguments = Map::new();
        if let Some(bundle) = &context.bundle {
            arguments.insert("bundle".into(), Value::String(bundle.clone()));
        }
        match self.backend.run("vm.install-tools", &arguments) {
            Ok(reply) => self.notes.push(crate::tools::started(&reply)),
            Err(error) => self.notes.push(error),
        }
        self.refresh_tools();
    }

    /// Copy IP Address: the VM's main address goes on the clipboard, or the user is told
    /// why there is none.
    fn copy_ip(&mut self) {
        self.refresh_network();
        match self.network.as_ref().map(|panel| &panel.report) {
            Some(Ok(report)) => match network::main_address(report) {
                Some(address) => self.to_copy.push(address),
                None => self.notes.push(network::no_address(report)),
            },
            Some(Err(error)) => self.notes.push(error.clone()),
            None => self.notes.push("Select a VM first.".into()),
        }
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
            Some(Open::NewVm(form)) => form.accept(),
            Some(Open::MoveOut(form)) => form.accept(),
            Some(Open::MoveIn(form)) => form.accept(),
            Some(Open::ImportOvf(form)) => form.accept(),
            Some(Open::Export(form)) => form.accept(),
            Some(Open::StartOrder(form)) => form.accept(),
            Some(Open::Template(form)) => Ok(form.accept()),
            Some(Open::Rename(form)) => Ok(form.accept()),
            Some(Open::Scan(form)) => Ok(form.accept()),
            Some(Open::Confirm(confirm)) => Ok(confirm.outcome.clone()),
            Some(Open::Choose(choose)) => Ok(choose
                .answers
                .first()
                .map_or(Outcome::Closed, |(_, outcome)| outcome.clone())),
            Some(
                Open::Manager(_)
                | Open::Settings(_)
                | Open::Editor(_)
                | Open::Devices(_)
                | Open::FirstRun(_)
                | Open::Problem(_)
                | Open::Preferences(_),
            )
            | None => return,
        };
        self.finish(outcome);
    }

    /// The status bar's line about the VM in front's USB devices and shared folders.
    pub fn devices_line(&self) -> Option<String> {
        self.devices_line.clone()
    }

    /// Answers the open dialog as one of its buttons would, for dialogs whose buttons
    /// each run a command (Settings).
    pub fn answer_dialog(&mut self, outcome: Result<Outcome, String>) {
        if self.dialog.is_some() {
            self.finish(outcome);
        }
    }

    /// Opens VM Settings over the VM in front, read afresh, showing adapter `adapter`.
    fn open_settings(&mut self, adapter: Option<String>, page: usize) {
        let Some(target) = self.target() else {
            return;
        };
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(target.bundle.clone()));
        let info = self.backend.run("vm.info", &arguments);
        let networks = self.backend.run("network.list", &Map::new());
        let setup = self.backend.run("host.setup-status", &Map::new());
        let shares = self.backend.run("vm.shares", &arguments);
        self.dialog = Some(Open::Settings(Box::new(
            NetworkSettings::new(target, info, networks, setup, adapter.as_deref())
                .with_shares(shares)
                .with_host_drives(self.backend.run("host.cdrom-drives", &Map::new()))
                .with_sound_devices(self.backend.run("host.sound-devices", &Map::new()))
                .with_isolation_host(self.backend.run("host.isolation", &Map::new()))
                .on_page(page)
                .browsable(self.picker.is_some()),
        )));
    }

    /// Opens Settings again as `shown` says (the adapter, the page and the pane), with
    /// the changes not applied yet in `before`; those `done` names were.
    fn reopen_settings(
        &mut self,
        shown: Option<(Option<String>, usize, Option<crate::settings::Pane>)>,
        before: Option<&NetworkSettings>,
        done: &[String],
    ) {
        let Some((adapter, page, pane)) = shown else {
            return;
        };
        self.open_settings(adapter, page);
        if let Some(Open::Settings(settings)) = &mut self.dialog {
            if let Some(pane) = pane {
                settings.show_pane(pane);
            }
            if let Some(before) = before {
                settings.keep_edits(before, done);
            }
        }
    }

    /// Whether the window may close now. With VMs running it stays open and asks what
    /// happens to them first; once answered it closes itself.
    pub fn close_requested(&mut self) -> bool {
        if self.closing == Closing::Now {
            return true;
        }
        self.refresh_library();
        let running = self.running_here();
        if running.is_empty() {
            return true;
        }
        if self.dialog.is_none() {
            let names: Vec<String> = running.into_iter().map(|vm| vm.name).collect();
            self.dialog = Some(Open::Choose(crate::closing::question(
                &names,
                self.backend.vms_outlive_window(),
                matches!(self.closing, Closing::Waiting { .. }),
            )));
        }
        false
    }

    /// Whether the window is on its way to closing.
    pub fn closing(&self) -> Closing {
        self.closing
    }

    /// The library's VMs that this backend runs.
    fn running_here(&self) -> Vec<VmTab> {
        self.library
            .iter()
            .filter(|vm| vm.running == Some(true) && vm.here && !vm.sample)
            .cloned()
            .collect()
    }

    /// Does with the running VMs what the user chose, then lets the window close. One
    /// that refuses (a VM that can't be suspended) keeps it open, with the reason shown.
    fn close_window(&mut self, how: CloseHow) {
        let command = match how {
            CloseHow::Stay => {
                self.closing = Closing::No;
                return;
            }
            CloseHow::Leave => {
                self.closing = Closing::Now;
                return;
            }
            CloseHow::Suspend => "vm.suspend",
            CloseHow::ShutDown => "vm.shut-down",
            CloseHow::PowerOff => "vm.power-off",
        };
        self.refresh_library();
        let mut all = true;
        for vm in self.running_here() {
            let mut arguments = Map::new();
            arguments.insert("bundle".into(), Value::String(vm.bundle));
            all &= self.run_with(command, &arguments).is_some();
        }
        self.closing = match (all, how) {
            (false, _) => Closing::No,
            (true, CloseHow::ShutDown) => {
                self.notes.push(
                    "The window closes once the VMs have shut down. Close it again to stop waiting."
                        .into(),
                );
                Closing::Waiting { looked: None }
            }
            (true, _) => Closing::Now,
        };
    }

    /// Closes the window once the VMs it waits for have stopped and no dialog is open
    /// (a VM may ask what to do with its disks when it stops).
    fn keep_closing(&mut self, ctx: &egui::Context) {
        if let Closing::Waiting { looked } = self.closing {
            let now = ctx.input(|input| input.time);
            if looked.is_none_or(|at| now - at >= crate::closing::LOOK_EVERY) {
                self.refresh_library();
                self.refresh_status();
                self.closing = if self.running_here().is_empty() {
                    Closing::Now
                } else {
                    Closing::Waiting { looked: Some(now) }
                };
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                crate::closing::LOOK_EVERY,
            ));
        }
        if self.closing == Closing::Now && self.dialog.is_none() {
            use craft::ui::runtime::windows::{WindowAction, WindowHost};
            WindowHost::of(ctx).act(egui::ViewportId::ROOT, WindowAction::Close);
        }
    }

    /// Opens Preferences on `page`, read afresh.
    fn open_preferences(&mut self, page: usize) {
        let images = self.backend.run("catalog.images", &Map::new());
        let catalog = self.backend.run("catalog.list", &Map::new());
        let info = self.backend.run("host.info", &Map::new());
        let isolation = self.backend.run("host.isolation", &Map::new());
        self.dialog = Some(Open::Preferences(Box::new(
            crate::preferences::Preferences::new(page, images, catalog, info, isolation),
        )));
    }

    /// Opens Configure Auto Start VMs, read afresh.
    fn open_start_order(&mut self) {
        let plan = self.backend.run("host.autostart", &Map::new());
        let library = self.backend.run("library.list", &Map::new());
        self.dialog = Some(Open::StartOrder(Box::new(
            crate::start_order::StartOrder::new(plan, library),
        )));
    }

    /// Opens Removable Devices over the VM in front, read afresh.
    fn open_devices(&mut self) {
        let Some(target) = self.target() else {
            return;
        };
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(target.bundle.clone()));
        let listed = self.backend.run("host.usb", &Map::new());
        let own = self.backend.run("vm.usb", &arguments);
        self.dialog = Some(Open::Devices(crate::devices::RemovableDevices::new(
            target, listed, own,
        )));
    }

    /// The status bar's line for the VM in front: its USB devices and shared folders.
    fn refresh_devices(&mut self) {
        self.devices_line = None;
        let Some(tab) = self.current().filter(|tab| !tab.sample && !tab.template) else {
            return;
        };
        let running = tab.running == Some(true);
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(tab.bundle.clone()));
        let usb = if running && self.commands.get("vm.usb").is_some() {
            self.backend.run("vm.usb", &arguments).ok()
        } else {
            None
        };
        let shares = if self.commands.get("vm.shares").is_some() {
            self.backend.run("vm.shares", &arguments).ok()
        } else {
            None
        };
        self.devices_line = crate::devices::status_line(usb.as_ref(), shares.as_ref());
    }

    /// Opens Set Up This Computer, read afresh.
    fn open_first_run(&mut self) {
        let readiness = self.backend.run("host.readiness", &Map::new());
        let setup = self.backend.run("host.setup-status", &Map::new());
        self.dialog = Some(Open::FirstRun(Box::new(crate::first_run::FirstRun::new(
            readiness, setup,
        ))));
    }

    /// Brings back the VM tabs open when the window last closed, and keeps them as they
    /// change (UI.20). The desktop app asks for it; tests and scripts don't.
    pub fn with_kept_tabs(mut self) -> Self {
        self.remember_tabs = true;
        self
    }

    /// Restores the kept tabs on the first frame (those whose VMs are still in the
    /// library, the one in front again in front), then saves them whenever they change.
    fn keep_tabs(&mut self, ctx: &egui::Context) {
        if !self.remember_tabs {
            return;
        }
        if !self.tabs_restored {
            self.tabs_restored = true;
            let kept: KeptTabs = craft::ui::runtime::memory::saved_value(ctx, &TABS_KEY);
            let cached: std::collections::HashMap<String, Value> =
                craft::ui::runtime::memory::saved_value(ctx, &INFO_KEY);
            for (bundle, info) in cached {
                if kept.open.contains(&bundle) && info.is_object() {
                    self.info_cache.entry(bundle).or_insert(info);
                }
            }
            let mut shown = None;
            for bundle in kept.open.iter().take(MAX_KEPT_TABS) {
                let Some(vm) = self.library.iter().find(|vm| &vm.bundle == bundle).cloned() else {
                    continue;
                };
                if !self.tabs.iter().any(|tab| tab.bundle == vm.bundle) {
                    self.tabs.push(vm);
                }
                if kept.shown.as_ref() == Some(bundle) {
                    shown = Some(self.tabs.len());
                }
            }
            if let Some(at) = shown {
                self.selected = at;
            }
            self.refresh_status();
        }
        let now = KeptTabs {
            open: self.tabs.iter().map(|tab| tab.bundle.clone()).collect(),
            shown: self.current().map(|tab| tab.bundle.clone()),
        };
        if self.tabs_kept.as_ref() != Some(&now) {
            craft::ui::runtime::memory::set_saved_value(ctx, &TABS_KEY, now.clone());
            self.tabs_kept = Some(now);
            self.info_changed = true;
        }
        // The last reads of the kept tabs' VMs, for their pages at the next launch.
        if std::mem::take(&mut self.info_changed) {
            let kept: std::collections::HashMap<String, Value> = self
                .tabs
                .iter()
                .filter_map(|tab| {
                    self.info_cache
                        .get(&tab.bundle)
                        .map(|info| (tab.bundle.clone(), info.clone()))
                })
                .collect();
            craft::ui::runtime::memory::set_saved_value(ctx, &INFO_KEY, kept);
        }
    }

    /// Opens Set Up This Computer at launch when it wasn't seen yet, or while something
    /// VMs need is missing (M9.3). The desktop app asks for it; tests and scripts don't.
    pub fn with_first_run(mut self) -> Self {
        if self.commands.get("host.readiness").is_some()
            && let Ok(readiness) = self.backend.run("host.readiness", &Map::new())
            && crate::first_run::FirstRun::wanted(&readiness)
        {
            self.open_first_run();
        }
        self
    }

    /// Does what Set Up This Computer asked: the setup (then the screen again, read
    /// afresh), reading again, or marking it seen and going on.
    fn first_run_next(&mut self, next: crate::first_run::Next) {
        use crate::first_run::Next;
        match next {
            Next::Setup => {
                self.run_with("host.setup", &Map::new());
                self.open_first_run();
            }
            Next::CheckAgain => self.open_first_run(),
            Next::MakeNetworks => {
                self.run_with("network.make-defaults", &Map::new());
                self.open_first_run();
            }
            Next::CreateVm | Next::Later => {
                // Quietly: a note saying "done" would only be noise.
                if self.commands.get("host.first-run-done").is_some()
                    && let Err(why) = self.backend.run("host.first-run-done", &Map::new())
                {
                    self.notes.push(why);
                }
                if next == Next::CreateVm {
                    self.open_new_vm();
                }
            }
        }
    }

    /// Opens the New Virtual Machine wizard, read afresh.
    fn open_new_vm(&mut self) {
        self.back_to_manager = false;
        self.back_to_editor = false;
        let info = self.backend.run("host.info", &Map::new());
        let catalog = self.backend.run("catalog.list", &Map::new());
        self.dialog = Some(Open::NewVm(Box::new(
            NewVmForm::new(info, catalog).browsable(self.picker.is_some()),
        )));
    }

    /// Opens the Virtual Network Editor, read afresh, showing network `select`.
    fn open_editor(&mut self, select: Option<&str>) {
        let networks = self.backend.run("network.list", &Map::new());
        let adapters = self.backend.run("host.adapters", &Map::new());
        let setup = self.backend.run("host.setup-status", &Map::new());
        self.dialog = Some(Open::Editor(NetworkEditor::new(
            networks, adapters, setup, select,
        )));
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
        // Whatever the dialog did may have changed the VM: read its devices again.
        self.hardware = None;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(why) => {
                self.notes.push(why);
                match &mut self.dialog {
                    Some(Open::Clone(form)) => form.reopen(),
                    Some(Open::NewVm(form)) => form.reopen(),
                    Some(Open::MoveOut(form)) => form.reopen(),
                    Some(Open::MoveIn(form)) => form.reopen(),
                    Some(Open::ImportOvf(form)) => form.reopen(),
                    Some(Open::Export(form)) => form.reopen(),
                    _ => {}
                }
                return;
            }
        };
        // Settings comes back after each of its commands, on the same page, pane and
        // adapter.
        let back_to_settings = match &self.dialog {
            Some(Open::Settings(settings)) => Some((
                settings.current().map(|a| a.id.clone()),
                settings.page,
                settings.pane(),
            )),
            _ => None,
        };
        let before = match &self.dialog {
            Some(Open::Settings(settings)) => Some(settings.clone()),
            _ => None,
        };
        // So does the network editor, on the network it showed; a failed command
        // brings it back as it was, with what was typed.
        let from_editor = std::mem::take(&mut self.back_to_editor);
        let editor = match &self.dialog {
            Some(Open::Editor(editor)) => Some(editor.clone()),
            _ => None,
        };
        let new_vm = match &self.dialog {
            Some(Open::NewVm(form)) => Some(form.clone()),
            _ => None,
        };
        let customize = new_vm.as_ref().is_some_and(|form| form.customize);
        // The move and interchange forms come back as they were when the backend
        // refuses what they asked.
        let move_form = match &self.dialog {
            Some(
                form @ (Open::MoveOut(_) | Open::MoveIn(_) | Open::ImportOvf(_) | Open::Export(_)),
            ) => Some(form.clone()),
            _ => None,
        };
        // Removable Devices comes back after each of its commands, read afresh; so does
        // Preferences, on the same page.
        let back_to_devices = matches!(self.dialog, Some(Open::Devices(_)));
        let back_to_preferences = match &self.dialog {
            Some(Open::Preferences(preferences)) => Some(preferences.page),
            _ => None,
        };
        // Configure Auto Start VMs comes back, read afresh, when a change was refused.
        let from_start_order = matches!(self.dialog, Some(Open::StartOrder(_)));
        let back_to_editor = match &editor {
            Some(editor) => Some(editor.reselect()),
            None => from_editor.then_some(None),
        };
        self.dialog = None;
        let from_manager = std::mem::take(&mut self.back_to_manager);
        let target = self.target();
        match (outcome, target) {
            (Outcome::Run { id, arguments }, _) => {
                // A bridged network the wizard makes first, on the adapter chosen in it.
                let mut new_vm = new_vm;
                let bridge = new_vm.as_ref().and_then(|form| form.bridge_to_make());
                if id == "vm.create"
                    && let Some(bridge) = bridge
                {
                    let made = self.run_with("network.create", &bridge);
                    let name = bridge.get("name").and_then(Value::as_str);
                    match (made, new_vm.as_mut(), name) {
                        (Some(_), Some(form), Some(name)) => form.bridge_made(name),
                        (_, Some(form), _) => {
                            // Not made: the wizard comes back as it was.
                            let mut form = form.clone();
                            form.reopen();
                            self.dialog = Some(Open::NewVm(form));
                            return;
                        }
                        _ => {}
                    }
                }
                let made = self.run_with(&id, &arguments);
                if id == "vm.delete"
                    && made.is_some()
                    && let Some(bundle) = arguments.get("bundle").and_then(Value::as_str)
                {
                    self.forget_vm(bundle);
                }
                if back_to_settings.is_some() {
                    let done: Vec<String> = made
                        .iter()
                        .map(|_| crate::settings::edit_key(&id, &arguments))
                        .collect();
                    self.reopen_settings(back_to_settings, before.as_deref(), &done);
                } else if back_to_devices {
                    self.open_devices();
                } else if let Some(page) = back_to_preferences {
                    self.open_preferences(page);
                } else if let Some(select) = back_to_editor {
                    match (made, editor) {
                        (None, Some(mut editor)) => {
                            editor.reopen();
                            self.dialog = Some(Open::Editor(editor));
                        }
                        _ => self.open_editor(select.as_deref()),
                    }
                } else if from_manager {
                    self.open_manager();
                } else if let (None, Some(mut form)) = (&made, move_form) {
                    reopen_move_form(&mut form);
                    self.dialog = Some(form);
                } else if let (None, Some(mut form)) = (&made, new_vm) {
                    // The backend refused it: the form comes back as it was.
                    form.reopen();
                    self.dialog = Some(Open::NewVm(form));
                } else if matches!(id.as_str(), "vm.clone" | "vm.create")
                    && let Some(bundle) = made
                        .as_ref()
                        .and_then(|m| m.get("bundle"))
                        .and_then(Value::as_str)
                    && let Some(at) = self.library.iter().position(|vm| vm.bundle == bundle)
                {
                    self.show_vm(at);
                    // Customize Hardware: the new VM's Settings, on its Hardware page.
                    if customize {
                        self.open_settings(None, crate::settings::HARDWARE);
                    }
                }
            }
            (Outcome::FirstRun(next), _) => self.first_run_next(next),
            (Outcome::Problem(next), _) => self.problem_next(next, None),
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
            (Outcome::AddToLibrary { bundles }, _) => self.add_found(&bundles),
            (Outcome::ApplyAll { commands }, _) => {
                let mut done = Vec::new();
                let count = commands.len();
                for (id, arguments) in commands {
                    if self.run_with(&id, &arguments).is_none() {
                        break;
                    }
                    done.push(crate::settings::edit_key(&id, &arguments));
                }
                // One was refused: Settings comes back with what is left.
                if done.len() < count {
                    if from_start_order {
                        self.open_start_order();
                    } else {
                        self.reopen_settings(back_to_settings, before.as_deref(), &done);
                    }
                }
            }
            (Outcome::CloseWindow(how), _) => self.close_window(how),
            (Outcome::DeleteNetwork { name }, _) => {
                self.back_to_editor = true;
                self.dialog = Some(Open::Confirm(Confirm::new(
                    format!("Delete network {name}?"),
                    "VMs can no longer be connected to it. No VM uses it now.".into(),
                    "Delete",
                    Outcome::Run {
                        id: "network.delete".into(),
                        arguments: Map::from_iter([("name".to_owned(), Value::String(name))]),
                    },
                )));
            }
            (Outcome::Closed, _) if from_manager => self.open_manager(),
            (Outcome::Closed, _) if from_editor => self.open_editor(None),
            _ => {}
        }
        self.states_for = None;
    }

    /// Shows the open dialog and acts on its answer.
    fn dialogs(&mut self, ui: &mut Ui) {
        self.keep_closing(ui.ctx());
        let answer = match &mut self.dialog {
            None => return,
            Some(Open::Take(dialog)) => dialog.show(ui).map(Ok),
            Some(Open::Manager(dialog)) => dialog.show(ui).map(Ok),
            Some(Open::Clone(dialog)) => dialog.show(ui),
            Some(Open::Template(dialog)) => dialog.show(ui).map(Ok),
            Some(Open::Rename(dialog)) => dialog.show(ui).map(Ok),
            Some(Open::Scan(dialog)) => dialog.show(ui).map(Ok),
            Some(Open::Confirm(dialog)) => dialog.show(ui).map(Ok),
            Some(Open::Choose(dialog)) => dialog.show(ui).map(Ok),
            Some(Open::Settings(dialog)) => {
                let answer = dialog.show(ui);
                if let Some(purpose) = dialog.take_browse()
                    && let Some(picker) = &mut self.picker
                {
                    match purpose {
                        PickFor::DiskImage => picker.ask(
                            purpose,
                            "Disk Image",
                            Pick::File {
                                filter: "Disk images",
                                extensions: &["qcow2", "img", "raw"],
                            },
                        ),
                        PickFor::CdromImage => picker.ask(
                            purpose,
                            "Disc Image",
                            Pick::File {
                                filter: "Disc images",
                                extensions: &["iso"],
                            },
                        ),
                        _ => picker.ask(PickFor::ShareFolder, "Folder to Share", Pick::Folder),
                    }
                }
                answer
            }
            Some(Open::Editor(dialog)) => dialog.show(ui),
            Some(Open::Devices(dialog)) => dialog.show(ui),
            Some(Open::Preferences(dialog)) => {
                let answer = dialog.show(ui);
                ask_picker(&mut self.picker, dialog.take_browse());
                answer
            }
            Some(Open::StartOrder(dialog)) => dialog.show(ui),
            Some(Open::FirstRun(dialog)) => {
                let answer = dialog.show(ui);
                if let Some(command) = dialog.take_copy() {
                    self.to_copy.push(command);
                }
                if let Some(page) = dialog.take_open() {
                    self.to_open = Some(page);
                }
                answer
            }
            Some(Open::Problem(dialog)) => {
                let answer = dialog.show(ui);
                if let Some(details) = dialog.take_copy() {
                    self.to_copy.push(details);
                }
                if let Some(page) = dialog.take_help() {
                    self.to_open = Some(page);
                }
                answer
            }
            Some(Open::MoveOut(dialog)) => {
                let answer = dialog.show(ui);
                ask_picker(&mut self.picker, dialog.take_browse());
                answer
            }
            Some(Open::Export(dialog)) => {
                let answer = dialog.show(ui);
                ask_picker(&mut self.picker, dialog.take_browse());
                answer
            }
            Some(Open::MoveIn(dialog)) => {
                let answer = dialog.show(ui);
                ask_picker(&mut self.picker, dialog.take_browse());
                if let Some((id, arguments)) = dialog.take_request() {
                    dialog.answer(self.backend.run(&id, &arguments));
                }
                answer
            }
            Some(Open::ImportOvf(dialog)) => {
                let answer = dialog.show(ui);
                ask_picker(&mut self.picker, dialog.take_browse());
                if let Some((id, arguments)) = dialog.take_request() {
                    dialog.answer(self.backend.run(&id, &arguments));
                }
                answer
            }
            Some(Open::NewVm(dialog)) => {
                let answer = dialog.show(ui);
                // The wizard's own requests: a download and its progress.
                if let Some((id, arguments)) = dialog.take_request() {
                    let result = self.backend.run(&id, &arguments);
                    dialog.answer(&id, result);
                }
                if let Some((purpose, title, pick)) = dialog.take_browse()
                    && let Some(picker) = &mut self.picker
                {
                    picker.ask(purpose, title, pick);
                }
                answer
            }
        };
        if let Some(answer) = answer {
            self.finish(answer);
        }
    }

    /// Lists the open tabs in the Tabs menu: the menu bar is made again when they change.
    fn sync_menu_tabs(&mut self) {
        let names: Vec<String> = self
            .tabs
            .iter()
            .take(crate::commands::MAX_TABS_LISTED)
            .map(|tab| tab.name.clone())
            .collect();
        if names != self.menu_tabs {
            self.menu = Tracked::new(menus::menu_bar_with_tabs(
                &self.commands,
                self.preview,
                &names,
            ));
            self.menu_tabs = names;
            self.states_for = None;
        }
    }

    /// The root values every frame is drawn in (vmcraft's own sizes among them), for tests
    /// that draw the window in a fixture of their own.
    pub fn root_env(&self) -> RootEnv {
        self.env.clone()
    }

    /// What the runtime reads before each pass: the commands, and their state now.
    pub fn frame_input(&mut self) -> FrameInput {
        let input = self.command_input();
        FrameInput::new(self.env.clone()).commands(input)
    }

    /// The commands' catalog (labels, icons, shortcuts) and their state now, as the
    /// driver hands them to the runtime each pass; tests give it to their fixture.
    pub fn command_input(&mut self) -> CommandInput {
        self.sync_menu_tabs();
        let context = self.context();
        if self.states_for.as_ref() != Some(&context) {
            self.states = Tracked::new(self.commands.states(&context));
            let commands = &self.commands;
            apply_state(&mut self.menu, |command| {
                let enabled = commands.state(&command.id, &context).is_ok();
                let checked = crate::commands::checked(&command.id, &context);
                ItemState::default().enabled(enabled).checked(checked)
            });
            self.states_for = Some(context);
        }
        let mut input = CommandInput::new().states(&self.states);
        if self.captured() {
            // The guest has the keyboard: no shortcut of the window's fires.
            input = input.gate(CommandGate::new(true, |captured: &bool, _| !*captured));
        }
        if let Some(catalog) = self.commands.catalog() {
            input = input.catalog(catalog);
        }
        input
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
            "view.summary" => {
                if let Some(bundle) = &context.bundle {
                    self.consoles_shown.remove(bundle);
                    if let Some(serial) = &mut self.serial {
                        serial.release_input();
                    }
                }
            }
            "view.fit-console" => {
                self.scale = match self.scale {
                    Scale::Fit => Scale::Actual,
                    Scale::Actual | Scale::Stretch => Scale::Fit,
                };
            }
            "view.stretch-free" => {
                self.scale = match self.scale {
                    Scale::Stretch => Scale::Fit,
                    Scale::Fit | Scale::Actual => Scale::Stretch,
                };
            }
            "view.thumbnail-bar" => self.thumbnail_bar = !self.thumbnail_bar,
            "view.toolbar" => self.toolbar_shown = !self.toolbar_shown,
            "view.status-bar" => self.status_bar_shown = !self.status_bar_shown,
            "tabs.next" | "tabs.previous" => {
                let count = self.tabs.len() + 1;
                self.selected = if id == "tabs.next" {
                    (self.selected + 1) % count
                } else {
                    (self.selected + count - 1) % count
                };
                self.refresh_status();
            }
            _ if id.starts_with("tabs.show-") => {
                if let Some(n) = crate::commands::tab_number(id).filter(|n| *n <= self.tabs.len()) {
                    self.selected = n;
                    self.refresh_status();
                }
            }
            "file.new-window" => {
                if let Some(open) = &mut self.window_opener
                    && let Err(why) = open()
                {
                    self.notes
                        .push(format!("A new window couldn't be opened: {why}"));
                }
            }
            "vm.grab-input" => {
                if let Some(view) = &mut self.console {
                    view.grab_input();
                }
            }
            "vm.scan" => {
                if let Some(picker) = &mut self.picker {
                    picker.ask(
                        PickFor::ScanFolder,
                        "Folder to Scan for Virtual Machines",
                        Pick::Folder,
                    );
                }
            }
            "vm.upgrade-machine" => {
                if let Some(target) = self.target() {
                    let mut arguments = Map::new();
                    arguments.insert("bundle".into(), Value::String(target.bundle));
                    self.back_to_manager = false;
                    self.dialog = Some(Open::Confirm(Confirm::new(
                        format!("Upgrade {}'s machine version?", target.name),
                        "The VM moves to this QEMU's newest machine version: newer virtual hardware, and from 10.1 a clipboard Suspend keeps. The guest may find new devices at its next start, and the VM may no longer start on hosts with an older QEMU.".into(),
                        "Upgrade",
                        Outcome::Run {
                            id: "vm.upgrade-machine".into(),
                            arguments,
                        },
                    )));
                }
            }
            "vm.screenshot" => {
                let target = self.target();
                if let (Some(picker), Some(target)) = (&mut self.picker, target) {
                    self.screenshot_of = Some(target.bundle);
                    picker.ask(
                        PickFor::Screenshot,
                        "Save the Screen As",
                        Pick::Save {
                            filter: "PNG pictures",
                            extensions: &["png"],
                            name: screenshot_name(&target.name),
                        },
                    );
                }
            }
            "vm.console" => self.open_console(&context),
            "vm.serial-console" => self.open_page(&context, "vm.serial-console", Page::Serial),
            "view.full-screen-console" => self.full_screen = !self.full_screen,
            "view.autofit-guest" => self.autofit = !self.autofit,
            "view.share-clipboard" => {
                self.share_clipboard = !self.share_clipboard;
                if let Some(view) = &mut self.console {
                    view.share_clipboard(self.share_clipboard);
                }
            }
            "file.close-tab" => self.close_tab(self.selected),
            "help.about" => self.about_open = true,
            "help.contents" => self.to_open = Some(vm_core::guide::contents()),
            "log.read" => self.open_log(crate::log_view::Source::App {
                program: "desktop".into(),
            }),
            "vm.log" => {
                if let Some(target) = self.target() {
                    self.open_log(crate::log_view::Source::Vm {
                        bundle: target.bundle,
                        name: target.name,
                    });
                }
            }
            "vm.move" => self.open_move_out(),
            "vm.export-ovf" => {
                if let Some(target) = self.target() {
                    let can_browse = self.picker.is_some();
                    self.dialog = Some(Open::Export(Box::new(crate::moves::ExportOva::new(
                        target, can_browse,
                    ))));
                }
            }
            "vm.move-in" => {
                let networks = self
                    .backend
                    .run("network.list", &Map::new())
                    .unwrap_or(Value::Null);
                let can_browse = self.picker.is_some();
                self.dialog = Some(Open::MoveIn(Box::new(crate::moves::MoveIn::new(
                    &networks, can_browse,
                ))));
                if let Some(picker) = &mut self.picker {
                    picker.ask(
                        PickFor::Package,
                        "Package to Move In",
                        crate::moves::PACKAGE_PICK,
                    );
                }
            }
            "vm.import-ovf" | "vm.import-vmx" => {
                let can_browse = self.picker.is_some();
                self.dialog = Some(Open::ImportOvf(Box::new(crate::moves::ImportOvf::new(
                    can_browse,
                ))));
                if let Some(picker) = &mut self.picker {
                    picker.ask(
                        PickFor::ImportOvfSource,
                        "VM to Import",
                        crate::moves::OVF_PICK,
                    );
                }
            }
            "vm.import" => {
                if let Some(picker) = &mut self.picker {
                    self.import_source = None;
                    picker.ask(
                        PickFor::ImportSource,
                        "VM Folder to Import (on a drive or a share)",
                        Pick::Folder,
                    );
                }
            }
            "vm.verify" => self.check_files(&context),
            "vm.revert-current" => {
                if let Some(target) = self.target() {
                    let mut arguments = Map::new();
                    arguments.insert("bundle".into(), Value::String(target.bundle));
                    self.dialog = Some(Open::Confirm(Confirm::new(
                        format!("Revert {} to its snapshot?", target.name),
                        "The VM goes back to its current snapshot: its disks, settings and firmware as they were then. What it did since is lost, and a running VM is powered off first. Its description stays.".into(),
                        "Revert",
                        Outcome::Run {
                            id: "vm.revert-current".into(),
                            arguments,
                        },
                    )));
                }
            }
            "vm.generalize" => {
                if let Some(target) = self.target() {
                    let mut arguments = Map::new();
                    arguments.insert("bundle".into(), Value::String(target.bundle));
                    self.dialog = Some(Open::Confirm(Confirm::new(
                        format!("Generalize {}?", target.name),
                        "Windows runs sysprep and shuts down. Make it a template then: each clone gets its own computer name and an answered first start. This VM itself starts with Windows' first-start questions afterwards.".into(),
                        "Generalize",
                        Outcome::Run {
                            id: "vm.generalize".into(),
                            arguments,
                        },
                    )));
                }
            }
            "log.folder" | "vm.log-folder" | "vm.open-folder" => self.reveal_folder(id, &context),
            "vm.rename" => {
                if let Some(target) = self.target() {
                    self.back_to_manager = false;
                    self.dialog = Some(Open::Rename(Rename::new(target)));
                }
            }
            "vm.delete" => {
                if let Some(target) = self.target() {
                    let mut arguments = Map::new();
                    arguments.insert("bundle".into(), Value::String(target.bundle.clone()));
                    self.back_to_manager = false;
                    self.dialog = Some(Open::Confirm(Confirm::new(
                        format!("Delete {} from the disk?", target.name),
                        format!(
                            "This deletes the VM's folder, {}, with everything in it: its disks, snapshots, firmware state, settings and logs, and the passwords vmcraft keeps for it. It can't be undone.",
                            target.bundle
                        ),
                        "Delete",
                        Outcome::Run {
                            id: "vm.delete".into(),
                            arguments,
                        },
                    )));
                }
            }
            "vm.open" => {
                if let Some(picker) = &mut self.picker {
                    picker.ask(PickFor::OpenBundle, "Open VM Bundle", Pick::Folder);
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
            "vm.settings" => self.open_settings(None, crate::settings::HARDWARE),
            "vm.removable-devices" => {
                self.back_to_manager = false;
                self.open_devices();
            }
            "vm.create" => self.open_new_vm(),
            "edit.preferences" => {
                self.back_to_manager = false;
                self.back_to_editor = false;
                self.open_preferences(crate::preferences::IMAGES);
            }
            "file.autostart" => {
                self.back_to_manager = false;
                self.back_to_editor = false;
                self.open_start_order();
            }
            "help.check-computer" => {
                self.back_to_manager = false;
                self.back_to_editor = false;
                self.open_first_run();
            }
            "edit.network-editor" => {
                self.back_to_manager = false;
                self.back_to_editor = false;
                self.open_editor(None);
            }
            "vm.connect" => self.connect(&context),
            "vm.addresses" => self.refresh_network(),
            "vm.tools" => self.refresh_tools(),
            "vm.install-tools" => self.install_tools(&context),
            "vm.use-virtio-devices" => {
                self.run_backend(id, &context);
                self.refresh_tools();
            }
            "edit.copy-ip" => self.copy_ip(),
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

    /// Open Console: checks the VM has a display, then shows it in the VM's tab.
    fn open_console(&mut self, context: &Context) {
        // Open Console brings back the other displays' windows the user closed.
        for head in &mut self.heads {
            head.closed = false;
        }
        self.open_page(context, "vm.console", Page::Console);
    }

    /// Runs engine command `id` (which checks the VM can show `page`), then shows `page`
    /// in the VM's tab.
    fn open_page(&mut self, context: &Context, id: &str, page: Page) {
        let Some(bundle) = &context.bundle else {
            return;
        };
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle.clone()));
        match self.backend.run(id, &arguments) {
            Ok(_) => {
                self.consoles_shown.insert(bundle.clone(), page);
            }
            Err(error) => self.notes.push(error),
        }
    }

    fn run_backend(&mut self, id: &str, context: &Context) {
        let mut arguments = Map::new();
        if let Some(bundle) = &context.bundle {
            arguments.insert("bundle".into(), Value::String(bundle.clone()));
        }
        let done = self.run_with(id, &arguments).is_some();
        // Power On and Connect: connect once the guest answers.
        if done
            && id == "vm.power-on-connect"
            && let Some(bundle) = &context.bundle
        {
            let name = self
                .library
                .iter()
                .find(|vm| &vm.bundle == bundle)
                .map_or_else(|| "The VM".to_owned(), |vm| vm.name.clone());
            self.connect_after.retain(|vm| &vm.bundle != bundle);
            self.notes.push(format!(
                "{name} is starting: it is connected to once its guest answers."
            ));
            self.connect_after.push(ConnectAfter {
                bundle: bundle.clone(),
                name,
                since: None,
                asked: None,
            });
        }
        if done && id == "library.remove" {
            self.close_tab(self.selected);
            self.refresh_library();
        }
        // A VM started here shows its console, as it boots.
        if done
            && matches!(
                id,
                "vm.power-on" | "vm.power-on-connect" | "vm.power-on-firmware"
            )
            && let Some(bundle) = &context.bundle
        {
            self.consoles_shown.insert(bundle.clone(), Page::Console);
            if self
                .vm_options(bundle)
                .is_some_and(|options| options.full_screen)
            {
                self.full_screen = true;
            }
        }
    }

    /// The options (Settings › Options) of the VM at `bundle`, read afresh.
    fn vm_options(&mut self, bundle: &str) -> Option<crate::settings::OptionsForm> {
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle.to_owned()));
        let info = self.backend.run("vm.info", &arguments).ok()?;
        Some(crate::settings::OptionsForm::read(info.get("spec")?))
    }

    /// Notices the open tabs' VMs that stopped since they were seen running, and does
    /// what their options say ([`Self::stopped_here`]).
    fn notice_stops(&mut self) {
        let stopped: Vec<String> = self
            .tabs
            .iter()
            .filter(|tab| tab.running == Some(false) && self.seen_running.contains(&tab.bundle))
            .map(|tab| tab.bundle.clone())
            .collect();
        self.seen_running = self
            .tabs
            .iter()
            .filter(|tab| tab.running == Some(true))
            .map(|tab| tab.bundle.clone())
            .collect();
        for bundle in stopped {
            self.stopped_here(&bundle);
        }
    }

    /// The VM at `bundle` stopped (or was suspended) while it was seen running: closes
    /// its tab when its options say so, and asks what to do with its disks when they say
    /// "Ask me".
    fn stopped_here(&mut self, bundle: &str) {
        let Some(options) = self.vm_options(bundle) else {
            return;
        };
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle.to_owned()));
        let suspended = self
            .backend
            .run("vm.status", &arguments)
            .ok()
            .and_then(|status| {
                status
                    .get("state")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            == Some("suspended".to_owned());
        let Some(index) = self.tabs.iter().position(|tab| tab.bundle == bundle) else {
            return;
        };
        let index = index + 1;
        if !suspended && options.on_power_off == "ask" && self.dialog.is_none() {
            let name = self
                .tabs
                .get(index.saturating_sub(1))
                .map_or_else(|| "The VM".to_owned(), |tab| tab.name.clone());
            let run = |id: &str| {
                let mut arguments = Map::new();
                arguments.insert("bundle".into(), Value::String(bundle.to_owned()));
                Outcome::Run {
                    id: id.into(),
                    arguments,
                }
            };
            self.dialog = Some(Open::Choose(crate::dialogs::Choose::new(
                "Powered Off".into(),
                format!(
                    "{name} was powered off. Revert it to its current snapshot (losing the changes since), keep the changes in a new snapshot, or just leave it as it is?"
                ),
                vec![
                    ("Revert to Snapshot".into(), run("vm.revert-current")),
                    ("Take Snapshot".into(), run("vm.snapshot")),
                    ("Just Power Off".into(), Outcome::Closed),
                ],
            )));
        }
        if options.close_tab {
            self.close_tab(index);
        }
    }

    /// Runs backend command `id` with `arguments`, tells the user how it went (and what
    /// it warned about), and reads the library and the VM's state again.
    fn run_with(&mut self, id: &str, arguments: &Map<String, Value>) -> Option<Value> {
        let result = self.backend.run(id, arguments);
        let done = match result {
            Ok(done) => {
                let label = self.commands.get(id).map_or(id, |info| info.label.as_str());
                if let Some(job) = done.get("job") {
                    // A long command runs on as a job: the status bar follows it, and
                    // says when it is done, however soon that is.
                    self.notes.push(format!(
                        "{label}: started. The status bar shows how far it got."
                    ));
                    match job.as_u64() {
                        Some(id) => self.jobs.watch(id),
                        None => self.jobs.look_soon(),
                    }
                } else {
                    self.notes.push(format!("{label}: done."));
                }
                for key in ["warning", "memory_skipped", "note"] {
                    if let Some(text) = done.get(key).and_then(Value::as_str) {
                        self.notes.push(text.chars().take(500).collect());
                    }
                }
                let warnings = done.get("warnings").and_then(Value::as_array);
                for text in warnings.into_iter().flatten().take(8) {
                    if let Some(text) = text.as_str() {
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
            Err(error) => {
                // Not a bundle: a VM another program keeps (a `.vmx` folder) opens in the
                // import form, as File › Open opens one in that program.
                let mut probe = Map::new();
                probe.insert("source".into(), Value::String(folder.to_owned()));
                match self.backend.run("vm.vmx-info", &probe) {
                    Err(why) if why.contains("holds no .vmx file") => self.notes.push(error),
                    read => {
                        let can_browse = self.picker.is_some();
                        let mut form = crate::moves::ImportOvf::for_source(can_browse, folder);
                        let _ = form.take_request();
                        form.answer(read);
                        self.dialog = Some(Open::ImportOvf(Box::new(form)));
                    }
                }
            }
        }
    }

    /// Takes the file and folder dialogs' answers, each to what asked for it.
    fn poll_picker(&mut self) {
        let answers = self
            .picker
            .as_mut()
            .map(|picker| picker.poll())
            .unwrap_or_default();
        for (purpose, answer) in answers {
            match answer {
                Ok(Some(path)) => match (purpose, &mut self.dialog) {
                    (PickFor::OpenBundle, _) => self.open_bundle(&path),
                    (PickFor::WizardImage | PickFor::WizardFolder, Some(Open::NewVm(form))) => {
                        form.picked(purpose, &path)
                    }
                    (PickFor::ShareFolder, Some(Open::Settings(settings))) => {
                        settings.picked_share_folder(&path);
                    }
                    (PickFor::CdromImage, Some(Open::Settings(settings))) if settings.adding => {
                        settings.picked_add_image(&path);
                    }
                    (PickFor::CdromImage, Some(Open::Settings(settings))) => {
                        settings.picked_cdrom_image(&path);
                    }
                    (PickFor::DiskImage, Some(Open::Settings(settings))) => {
                        settings.picked_add_image(&path);
                    }
                    (PickFor::BarImage, _) => self.bar_picked(&path),
                    (PickFor::MoveFolder, Some(Open::MoveOut(form))) => form.picked(&path),
                    (PickFor::ExportFolder, Some(Open::Export(form))) => form.picked(&path),
                    (PickFor::Package | PickFor::MoveInFolder, Some(Open::MoveIn(form))) => {
                        form.picked(purpose, &path)
                    }
                    (
                        PickFor::ImportOvfSource | PickFor::ImportOvfFolder,
                        Some(Open::ImportOvf(form)),
                    ) => form.picked(purpose, &path),
                    (PickFor::ImportSource, _) => {
                        self.import_source = Some(path);
                        if let Some(picker) = &mut self.picker {
                            picker.ask(
                                PickFor::ImportDestination,
                                "Folder to Copy the VM Into",
                                Pick::Folder,
                            );
                        }
                    }
                    (PickFor::ImportDestination, _) => self.import_into(&path),
                    (PickFor::Screenshot, _) => self.save_screen(&path),
                    (PickFor::ScanFolder, _) => self.scan(&path),
                    (
                        PickFor::ImageFolder | PickFor::BackupFolder | PickFor::VirtioWinIso,
                        Some(Open::Preferences(preferences)),
                    ) => preferences.picked(purpose, &path),
                    // The dialog that asked was closed meanwhile.
                    _ => {}
                },
                Ok(None) => {}
                Err(why) => self
                    .notes
                    .push(format!("The file dialog couldn't be shown: {why}")),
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
        let state = status
            .as_ref()
            .and_then(|status| status.get("state").and_then(Value::as_str));
        // A paused VM's QEMU still runs it: QMP's own `running` is off only while paused.
        let paused = state == Some("paused");
        let running = status
            .as_ref()
            .and_then(|status| status.get("running").and_then(Value::as_bool))
            .map(|running| running || paused);
        let suspended = status
            .as_ref()
            .and_then(|status| status.get("state").and_then(Value::as_str))
            == Some("suspended");
        let moved = status
            .as_ref()
            .and_then(|status| status.get("state").and_then(Value::as_str))
            == Some("moved");
        if let Some(tab) = self.tabs.get_mut(at) {
            tab.running = running;
            tab.paused = paused;
            tab.suspended = suspended;
            tab.moved = moved;
        }
        self.refresh_network();
        self.refresh_tools();
        self.refresh_devices();
        self.states_for = None;
        self.notice_stops();
    }

    /// Closes the tab and forgets what the window kept of the VM at `bundle`, deleted.
    fn forget_vm(&mut self, bundle: &str) {
        if let Some(at) = self.tabs.iter().position(|tab| tab.bundle == bundle) {
            self.close_tab(at + 1);
        }
        self.consoles_shown.remove(bundle);
        self.last_screens.retain(|(shown, _, _)| shown != bundle);
        self.passwords_copied.remove(bundle);
        self.refresh_status();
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

    /// Posts the notes as toasts: a known error as a card with what happened, why,
    /// what to do, Fix and Details (M9.4); anything else as it is. Then acts on the
    /// cards' actions taken since.
    fn post_notes(&mut self, ctx: &egui::Context) {
        for note in std::mem::take(&mut self.notes) {
            let problem = if note.starts_with(COPIED_PREFIX) {
                None
            } else {
                vm_core::problems::explain(&note)
            };
            match problem {
                Some(problem) => {
                    let id = toast::post(ctx, &WindowKey::main(), crate::problem::toast(problem));
                    self.problem_cards.push((id, problem, note));
                    if self.problem_cards.len() > MAX_PROBLEM_CARDS {
                        self.problem_cards.remove(0);
                    }
                }
                None => {
                    toast::post(ctx, &WindowKey::main(), Toast::new(note));
                }
            }
        }
        let mut taken = Vec::new();
        self.problem_cards
            .retain(|(id, problem, detail)| match toast::end(ctx, *id) {
                None => true,
                Some(ToastEnd::Action(index)) => {
                    taken.push((
                        crate::problem::card_action(problem, index),
                        *problem,
                        detail.clone(),
                    ));
                    false
                }
                Some(_) => false,
            });
        for (next, problem, detail) in taken {
            self.problem_next(next, Some((problem, detail)));
        }
    }

    /// Acts on a problem's card or dialog: runs the fix, or opens the details.
    fn problem_next(
        &mut self,
        next: crate::problem::Next,
        card: Option<(&'static vm_core::problems::Problem, String)>,
    ) {
        match next {
            crate::problem::Next::Fix(command) => self.fire(command),
            crate::problem::Next::Details => {
                if let Some((problem, detail)) = card {
                    self.dialog = Some(Open::Problem(Box::new(crate::problem::ProblemView::new(
                        problem, &detail,
                    ))));
                }
            }
            crate::problem::Next::Close => {}
        }
    }

    /// Shows the window.
    pub fn ui(&mut self, ui: &mut Ui) {
        self.keep_tabs(ui.ctx());
        self.read_due_info(ui.ctx());
        self.sync_menu_tabs();
        self.poll_picker();
        if let Some(folder) = self.to_reveal.take() {
            craft::ui::runtime::open::request_open(
                ui.ctx(),
                craft::ui::runtime::open::OpenRequest::Reveal(folder.into()),
            );
        }
        if let Some(page) = self.to_open.take() {
            craft::ui::runtime::open::request_open(
                ui.ctx(),
                craft::ui::runtime::open::OpenRequest::url(page, true),
            );
        }
        for text in std::mem::take(&mut self.to_copy) {
            let clipboard = ClipboardHandle::of(ui.ctx());
            match clipboard.offer(&[ClipItem::Text(text.as_str().into())]) {
                Ok(_) => {
                    // A long copy (a problem's details) is named, not quoted.
                    self.notes.push(if text.len() > 80 || text.contains('\n') {
                        COPIED.to_owned()
                    } else {
                        format!("Copied {text}")
                    });
                    self.last_copied = Some(text);
                }
                Err(error) => self.notes.push(format!("Couldn't copy: {error}")),
            }
        }
        self.copy_password(ui.ctx());
        self.poll_copies(ui.ctx());
        self.poll_jobs(ui.ctx());
        self.poll_connects(ui.ctx());
        self.post_notes(ui.ctx());
        if !(self.full_screen && self.full_screen_ui(ui)) {
            self.full_screen = false;
            // UI.10a: the window, and every menu and dialog opened from it, in the
            // mockup's look.
            Stack::new()
                .theme(crate::look::theme::scope())
                .show(ui, |ui, _| self.shell(ui));
        }
        let now = ui.input(|input| input.time);
        self.sync_heads(ui.ctx(), now);
        self.head_windows(ui);
        if self.full_screen != self.full_screen_applied {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.full_screen));
            self.full_screen_applied = self.full_screen;
            self.states_for = None;
        }
        // The dialogs, log viewers and About open in layers of their own: they take the
        // window's look too.
        Stack::new()
            .theme(crate::look::theme::scope())
            .show(ui, |ui, _| {
                if self.about_open {
                    let mut open = true;
                    self.about.show(ui, &mut open);
                    self.about_open = open;
                }
                self.log_views(ui);
                self.dialogs(ui);
            });
    }

    /// Whether the window is full screen.
    pub fn is_full_screen(&self) -> bool {
        self.full_screen
    }

    /// The console alone, filling the display, under a slim toolbar; `false` (drawing
    /// nothing) when the VM in front shows no console any more.
    fn full_screen_ui(&mut self, ui: &mut Ui) -> bool {
        let now = ui.input(|input| input.time);
        self.sync_console(ui.ctx(), now);
        if !self.current().is_some_and(|tab| self.shows_console(tab)) {
            return false;
        }
        let scale = self.scale;
        let autofit = self.autofit && self.guest_follows_room(ui.ctx());
        let mut toggle = false;
        let mut dropped = Vec::new();
        Stack::new().pad(Pad::Regular).show(ui, |ui, _| {
            Row::new().wrap(true).show(ui, |ui, _| {
                for id in menus::FULL_SCREEN {
                    if menus::shown(&self.commands, id, self.preview) {
                        Button::command(*id).show(ui);
                    }
                }
                if let Some(hint) = self.console.as_ref().and_then(ConsoleView::hint) {
                    Text::new(hint).shade(Shade::Muted).show(ui);
                }
            });
            self.copies_line(ui);
            if let Some(view) = &mut self.console {
                view.show(ui, scale, autofit);
                toggle = view.take_full_screen();
                dropped = view.take_dropped();
            }
        });
        self.drop_files(dropped);
        self.offer_host_clipboard(ui.ctx());
        if toggle {
            self.fire("view.full-screen-console");
        }
        true
    }

    /// The window: menus, toolbar, library, tabs and status bar.
    fn shell(&mut self, ui: &mut Ui) {
        AppShell::new(WindowKey::main())
            .top(
                Slot::new("menu").size(SlotSize::TitleBar),
                |_| None,
                |ui, _, app: &mut Vmcraft| app.menu_ui(ui),
            )
            .start(
                Slot::new("library")
                    .size(SlotSize::Content)
                    .visible(self.library_shown),
                |_| None,
                |ui, _, app: &mut Vmcraft| app.library(ui),
            )
            .bottom(
                Slot::new("thumbnails")
                    .size(SlotSize::Content)
                    .visible(self.thumbnail_bar),
                |_| None,
                |ui, _, app: &mut Vmcraft| app.thumbnails(ui),
            )
            .status(
                self.status_bar_shown,
                |_| None,
                |ui, _, app: &mut Vmcraft| app.status(ui),
            )
            .body_label("vmcraft")
            .body(|ui, cx, app: &mut Vmcraft| app.body(ui, cx))
            .show(ui, self);
    }

    /// The top row: vmcraft's mark, the menus and, unless hidden, the toolbar.
    fn menu_ui(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            ui.add_space(EDGE_MARGIN);
            Icon::new(frame::mark()).show(ui);
            MenuBarUi::new(self.menu_bar()).show(ui);
            if self.toolbar_shown {
                Divider::vertical().show(ui);
                self.toolbar(ui);
            }
        });
    }

    /// The menu bar, laid out again only when the menus changed.
    fn menu_bar(&mut self) -> &Tracked<MenuBar> {
        let revision = self.menu.revision();
        if self
            .laid_out
            .as_ref()
            .is_some_and(|(laid, _)| *laid != revision)
        {
            self.laid_out = None;
        }
        let menu = &self.menu;
        &self
            .laid_out
            .get_or_insert_with(|| {
                let options = LayoutOptions::new(vm_core::branding::DISPLAY_NAME);
                let bar = craft::menu::layout(menu, Target::current(), &options).bar;
                (revision, Tracked::new(bar))
            })
            .1
    }

    /// The toolbar, in the menus' row: the power button with its options, the icon buttons
    /// and, at the far end, Connect now.
    fn toolbar(&mut self, ui: &mut Ui) {
        let context = self.context();
        let enabled = |id: &str| self.commands.state(id, &context).is_ok();
        let face = if context.running == Some(true) {
            "vm.suspend"
        } else {
            "vm.power-on"
        };
        let entries: Vec<Entry<usize>> = menus::TOOLBAR_POWER
            .iter()
            .enumerate()
            .filter(|(_, id)| menus::shown(&self.commands, id, self.preview))
            .map(|(at, id)| {
                let label = self
                    .commands
                    .get(id)
                    .map_or_else(|| (*id).to_owned(), |info| info.label.clone());
                Entry::new(at, label).enabled(enabled(id))
            })
            .collect();
        let power = SplitButton::command(face, SplitMenu::Entries(&entries))
            .icon(frame::power(face, enabled(face)))
            .icon_only()
            .arrow_label("Power options")
            .glyphs(GlyphRole::Tool)
            .show(ui);
        let chosen = power
            .chosen
            .and_then(|at| menus::TOOLBAR_POWER.get(at).copied());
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
        // The toolbar's icons at a tool strip's size (`size.icon.md`), larger than the
        // small buttons' glyph the title bar would give them (UI.14).
        BarItems::new(items).glyphs(GlyphRole::Tool).show(ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let end = menus::TOOLBAR_END
                .iter()
                .filter(|id| menus::shown(&self.commands, id, self.preview))
                .map(|id| BarItem::new(*id).display(ItemDisplay::IconText))
                .collect();
            BarItems::new(end).glyphs(GlyphRole::Tool).show(ui);
        });
        if let Some(id) = chosen {
            self.fire(id);
        }
    }

    fn library(&mut self, ui: &mut Ui) {
        let shown = self.current().map(|tab| tab.bundle.clone());
        // The library's positions of the VMs listed, after the search and the filter.
        let listed: Vec<usize> = self
            .library
            .iter()
            .enumerate()
            .filter(|(_, vm)| {
                self.library_filter.keeps(vm) && matches_search(vm, &self.library_search)
            })
            .map(|(at, _)| at)
            .collect();
        let rows: Vec<library::Row> = listed
            .iter()
            .filter_map(|&at| self.library.get(at))
            .map(|vm| {
                let (icon, state) = match (vm.present, vm.running) {
                    (false, _) => (library::RowIcon::Named("warning"), Some("missing")),
                    _ if vm.template => (library::RowIcon::Named("layers"), Some("template")),
                    (true, running) => (
                        library::RowIcon::Vm {
                            running: running == Some(true),
                        },
                        None,
                    ),
                };
                let value = match (state, vm.favorite) {
                    (Some(state), true) => Some(format!("favorite, {state}")),
                    (None, true) => Some("favorite".to_owned()),
                    (state, false) => state.map(str::to_owned),
                };
                library::Row {
                    icon,
                    name: vm.name.clone(),
                    value,
                }
            })
            .collect();
        let picked = shown.and_then(|bundle| {
            listed
                .iter()
                .position(|&at| self.library.get(at).is_some_and(|vm| vm.bundle == bundle))
        });
        let filters = [
            Entry::new(LibraryFilter::All, "All"),
            Entry::new(LibraryFilter::Running, "Running"),
            Entry::new(LibraryFilter::Favorites, "Favorites"),
            Entry::new(LibraryFilter::Templates, "Templates"),
        ];
        let mut opened = None;
        let mut menu = None;
        let mut close = false;
        let room = egui::vec2(LIBRARY_WIDTH, ui.available_height());
        let layout = egui::Layout::top_down(egui::Align::Min);
        // The pane is the window's grey, as the behaviour notes have it; the search box and
        // the tree stand on it in white.
        let pane = egui::Rect::from_min_size(ui.cursor().min, room);
        ui.painter().rect_filled(pane, 0.0, library::PANE);
        ui.allocate_ui_with_layout(room, layout, |ui| {
            ui.set_width(LIBRARY_WIDTH);
            Stack::new()
                .pad(Pad::Control)
                .gap(Gap::Tight)
                .show(ui, |ui, _| {
                    ui.horizontal(|ui| {
                        Text::new("Library").show(ui);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if IconButton::new(IconSpec::svg(IconId::new("close")))
                                .label("Close the library")
                                .show(ui)
                                .clicked()
                            {
                                close = true;
                            }
                        });
                    });
                    if let Some(error) = &self.library_error {
                        Text::new(error.clone()).shade(Shade::Muted).show(ui);
                        return;
                    }
                    if self.library.is_empty() {
                        Text::new("No VMs yet").shade(Shade::Muted).show(ui);
                        return;
                    }
                    TextField::search("Search the library", Bind::bound(&mut self.library_search))
                        .placeholder("Type here to search")
                        .sizing(craft::ui::contract::Sizing::FillWidth)
                        .show(ui);
                    Segmented::new("Show", Bind::bound(&mut self.library_filter), &filters)
                        .show(ui);
                    if rows.is_empty() {
                        Text::new("No VM matches").shade(Shade::Muted).show(ui);
                        return;
                    }
                    let list =
                        library::tree(ui, "This computer", &rows, picked, &mut self.library_open);
                    opened = list.picked.and_then(|at| listed.get(at).copied());
                    if let Some(at) = list.menu.and_then(|at| listed.get(at).copied()) {
                        menu = Some(at);
                        let commands = &self.commands;
                        let preview = self.preview;
                        let _ = Menu::context("VM", &list.response).show(ui, |ui, _| {
                            let groups = menus::LIBRARY_MENU.iter().map(|group| {
                                group
                                    .iter()
                                    .filter(|id| menus::shown(commands, id, preview))
                                    .collect::<Vec<_>>()
                            });
                            let groups: Vec<_> = groups.filter(|group| !group.is_empty()).collect();
                            for (n, group) in groups.iter().enumerate() {
                                if n > 0 {
                                    Divider::horizontal().show(ui);
                                }
                                for id in group {
                                    MenuItem::command(**id).show(ui);
                                }
                            }
                        });
                    }
                });
        });
        if close {
            self.fire("view.library");
        }
        // A right-click shows the VM, so the menu's commands act on it.
        if let Some(at) = menu
            && self.library.get(at).map(|vm| &vm.bundle) != self.current().map(|tab| &tab.bundle)
        {
            self.show_vm(at);
        } else if let Some(at) = opened {
            self.show_vm(at);
        }
    }

    fn status(&mut self, ui: &mut Ui) {
        let text = match &self.backend_error {
            Some(error) => format!("Commands unavailable: {error}"),
            None => format!("Commands run in: {}", self.backend.place()),
        };
        let build = self.about.build().short();
        let devices = self.devices_line.clone();
        let jobs = self.jobs.rows().to_vec();
        let mut cancel = None;
        let hint = self
            .current()
            .filter(|tab| self.shows_console(tab))
            .and(self.console.as_ref())
            .and_then(ConsoleView::hint);
        ui.horizontal(|ui| {
            ui.add_space(EDGE_MARGIN);
            Row::new().show(ui, |ui, _| {
                if let Some(hint) = hint {
                    Text::new(hint).show(ui);
                }
                Text::new(text.clone()).shade(Shade::Muted).show(ui);
                for job in jobs.iter().take(crate::jobs::SHOWN) {
                    Text::new(job.line()).show(ui);
                    if Button::new("Cancel").show(ui).clicked() {
                        cancel = Some(job.id);
                    }
                }
                if jobs.len() > crate::jobs::SHOWN {
                    let more = jobs.len() - crate::jobs::SHOWN;
                    Text::new(format!("and {more} more"))
                        .shade(Shade::Muted)
                        .show(ui);
                }
                if let Some(devices) = &devices {
                    Text::new(devices.clone()).show(ui);
                }
                Text::new(build.clone()).shade(Shade::Faint).show(ui);
            });
        });
        if let Some(id) = cancel
            && let Some(note) = self.jobs.cancel(self.backend.as_mut(), id)
        {
            self.notes.push(note);
        }
    }

    /// Keeps a console open for the VM in front while it runs, and takes what came in.
    fn sync_console(&mut self, ctx: &egui::Context, now: f64) {
        let wanted = self
            .current()
            .filter(|tab| tab.running == Some(true) && !tab.sample && !tab.template)
            .map(|tab| tab.bundle.clone());
        let Some(bundle) = wanted else {
            self.keep_last_screen();
            self.console = None;
            return;
        };
        let stale = match &self.console {
            Some(view) => view.bundle() != bundle || view.due_for_retry(now),
            None => true,
        };
        if stale {
            self.keep_last_screen();
            self.console = Some(ConsoleView::open(self.backend.as_mut(), &bundle, ctx, now));
        }
        let Some(view) = &mut self.console else {
            return;
        };
        view.share_clipboard(self.share_clipboard);
        if view.poll(ctx, now) == Polled::Closed {
            // Often the VM stopped: its state says whether to try again.
            self.refresh_status();
        }
        if self
            .console
            .as_ref()
            .and_then(ConsoleView::failure)
            .is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_secs(3));
        }
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut BodyCx<'_>) {
        // The shell measures its regions in an invisible sizing pass on their first
        // frames. The body fills whatever room it gets, so it only claims that room
        // there: drawing the page too would put its widgets' ids on the screen twice
        // in one frame (egui's red "ID clash" warnings, UI.20).
        if ui.is_sizing_pass() {
            ui.allocate_space(ui.available_size());
            return;
        }
        let keys: Vec<usize> = (0..=self.tabs.len()).collect();
        let source = keyed(&keys, |key: &usize| *key);
        let titles: Vec<String> = std::iter::once("Home".to_owned())
            .chain(self.tabs.iter().map(|tab| tab.name.clone()))
            .collect();
        let shown = self.selected;
        // UI.15: the tabs as folder tabs, so a change of tab is plain to see. Their
        // grey goes under the strip (this shape, set once the strip says where the tabs
        // are), their outlines and the accent over it.
        let backs = ui.painter().add(egui::Shape::Noop);
        let mut strip = None;
        Stack::new()
            .theme(look::theme::tabs_scope())
            .fill_width()
            .show(ui, |ui, _| {
                strip = Some(TabStrip::new("VMs").shown(shown).show_items(
                    ui,
                    &source,
                    &mut |key, _| {
                        let title = titles.get(*key).cloned().unwrap_or_default();
                        Tab::new(title).closable(*key != 0)
                    },
                ));
            });
        let Some(out) = strip else {
            return;
        };
        let tab_rects = out.tab_rects.clone();
        // The page starts right under the strip.
        let foot = ui.available_rect_before_wrap().top();
        look::tabs::backs(ui.painter(), backs, &tab_rects, &shown, foot);
        if let Some(accent) = look::theme::accent_solid() {
            look::tabs::edges(ui.painter(), &tab_rects, &shown, foot, accent);
        }
        let shown_rect = tab_rects
            .iter()
            .find(|(key, _)| *key == shown)
            .map(|(_, rect)| *rect);
        let (picked, closed) = look::tab_picked(out);
        if let Some(key) = picked.filter(|key| *key != shown) {
            self.selected = key;
            self.refresh_status();
        }
        for key in closed {
            self.close_tab(key);
        }
        let now = ui.input(|input| input.time);
        self.sync_console(ui.ctx(), now);
        self.sync_serial(ui.ctx());
        let tab = self.current().cloned();
        let page = tab.as_ref().and_then(|tab| self.shows(tab));
        // Only the page shown takes the keyboard.
        if page != Some(Page::Console)
            && let Some(view) = &mut self.console
        {
            view.release_input();
        }
        if page != Some(Page::Serial)
            && let Some(view) = &mut self.serial
        {
            view.release_input();
        }
        if page.is_none() {
            let sheet = ui.available_rect_before_wrap();
            home::page(ui.painter(), sheet);
            if let Some(tab) = shown_rect {
                look::tabs::join(ui.painter(), sheet, tab);
            }
        }
        match (tab, page) {
            (None, _) => self.home(ui),
            (Some(_), Some(Page::Console)) => self.console_page(ui),
            (Some(_), Some(Page::Serial)) => self.serial_page(ui),
            (Some(tab), None) => self.summary(ui, &tab),
        }
    }

    /// Keeps a console open for each of the VM in front's other displays while its
    /// console page shows, as QEMU lists them, and takes what came in.
    fn sync_heads(&mut self, ctx: &egui::Context, now: f64) {
        let shown = self
            .current()
            .filter(|tab| self.shows_console(tab))
            .map(|tab| tab.bundle.clone());
        let wanted: Vec<u32> = match (&shown, &self.console) {
            (Some(bundle), Some(view)) if view.bundle() == bundle => view
                .consoles()
                .iter()
                .copied()
                .filter(|id| *id != view.head())
                .collect(),
            _ => Vec::new(),
        };
        let bundle = shown.unwrap_or_default();
        self.heads
            .retain(|head| head.view.bundle() == bundle && wanted.contains(&head.view.head()));
        for id in wanted {
            if !self.heads.iter().any(|head| head.view.head() == id) {
                let view = ConsoleView::open_head(self.backend.as_mut(), &bundle, id, ctx, now);
                self.heads.push(HeadWindow {
                    view,
                    closed: false,
                    full_screen: false,
                });
            }
        }
        for head in &mut self.heads {
            if head.closed {
                continue;
            }
            if head.view.due_for_retry(now) {
                let id = head.view.head();
                head.view = ConsoleView::open_head(self.backend.as_mut(), &bundle, id, ctx, now);
            }
            // Only the first display shares the clipboard.
            head.view.share_clipboard(false);
            head.view.poll(ctx, now);
        }
    }

    /// Draws each of the other displays in a window of its own.
    fn head_windows(&mut self, ui: &mut Ui) {
        let Some(name) = self.current().map(|tab| tab.name.clone()) else {
            return;
        };
        let (scale, autofit) = (self.scale, self.autofit);
        let mut dropped = Vec::new();
        for (at, head) in self.heads.iter_mut().enumerate() {
            if head.closed {
                continue;
            }
            let title = format!("{name}: Display {}", at + 2);
            let key = SaveKey::named(format!("console.display.{}", head.view.head()));
            let full_screen = &mut head.full_screen;
            let view = &mut head.view;
            let shown = ViewportWindow::new(title)
                .kind(ViewportWindowKind::App)
                .remember(key)
                .overlay(|overlay| {
                    overlay
                        .size(egui::Vec2::new(800.0, 600.0))
                        .min_size(egui::Vec2::new(320.0, 240.0))
                })
                .show(ui, |ui, _| {
                    Stack::new().pad(Pad::Regular).show(ui, |ui, _| {
                        if let Some(why) = view.failure() {
                            Text::new(why.to_owned()).shade(Shade::Muted).show(ui);
                        } else if view.size().is_none() {
                            Text::new("The guest hasn't drawn on this display yet.")
                                .shade(Shade::Muted)
                                .show(ui);
                        }
                        view.show(ui, scale, autofit);
                        dropped.extend(view.take_dropped());
                    });
                    // Ctrl+Alt+Enter in this display's window: full screen for this
                    // window alone (where it is a window of its own).
                    if view.take_full_screen() && ui.ctx().viewport_id() != egui::ViewportId::ROOT {
                        *full_screen = !*full_screen;
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::Fullscreen(*full_screen));
                    }
                });
            if shown.close_requested.is_some() {
                head.closed = true;
                head.full_screen = false;
                head.view.release_input();
            }
        }
        self.drop_files(dropped);
    }

    /// Keeps the serial console of the VM in front open while it runs, once its serial
    /// page was shown, and reads what came in.
    fn sync_serial(&mut self, ctx: &egui::Context) {
        let current = self
            .current()
            .filter(|tab| tab.running == Some(true) && !tab.sample)
            .map(|tab| (tab.bundle.clone(), self.shows_serial(tab)));
        let keep = match (&self.serial, &current) {
            (Some(view), Some((bundle, _))) => view.bundle() == bundle,
            _ => false,
        };
        if !keep {
            self.serial = None;
        }
        if let Some((bundle, true)) = current
            && self.serial.is_none()
        {
            self.serial = Some(SerialView::open(self.backend.as_mut(), &bundle, ctx));
        }
        let closed = self.serial.as_mut().is_some_and(SerialView::poll);
        if closed {
            // Often the VM stopped: its state says what the tab shows next.
            self.refresh_status();
        }
    }

    /// The VM's tab showing its serial console, with a row of buttons above it.
    fn serial_page(&mut self, ui: &mut Ui) {
        Row::new().wrap(true).show(ui, |ui, _| {
            for id in menus::SERIAL {
                if menus::shown(&self.commands, id, self.preview) {
                    Button::command(*id).show(ui);
                }
            }
        });
        match &mut self.serial {
            Some(view) => {
                match view.closed() {
                    Some(why) => Text::new(format!("No serial console: {why}"))
                        .shade(Shade::Muted)
                        .show(ui),
                    None => Text::new(view.hint()).shade(Shade::Muted).show(ui),
                };
                view.show(ui);
            }
            None => {
                Text::new("Opening the serial console…")
                    .shade(Shade::Muted)
                    .show(ui);
            }
        }
    }

    /// Asks for the host's clipboard text when the console has just taken the keyboard,
    /// and offers it to the guest once it comes, a frame or more later: the read never
    /// holds the window up.
    fn offer_host_clipboard(&mut self, ctx: &egui::Context) {
        let Some(clipboard) = self.host_clipboard.as_mut() else {
            return;
        };
        if let Some(view) = &mut self.console
            && view.take_capture_started()
        {
            clipboard.ask_text();
            self.host_clipboard_asked = true;
        }
        if !self.host_clipboard_asked {
            return;
        }
        match clipboard.take_text() {
            Some(answer) => {
                self.host_clipboard_asked = false;
                if let (Some(text), Some(view)) = (answer, &mut self.console) {
                    view.offer_host_text(text);
                }
            }
            None => ctx.request_repaint_after(std::time::Duration::from_millis(50)),
        }
    }

    /// Why copy and paste with the VM in front won't work, while the clipboard is
    /// shared: QEMU refused it, or the guest has no spice-vdagent (asked again every
    /// few seconds until it has).
    fn clipboard_hint(&mut self, ctx: &egui::Context) -> Option<&'static str> {
        if !self.share_clipboard {
            return None;
        }
        let view = self.console.as_ref().filter(|view| view.size().is_some())?;
        if let Some(why) = view.clipboard_refused() {
            return Some(why);
        }
        let bundle = view.bundle().to_owned();
        let now = ctx.input(|input| input.time);
        let stale = match &self.clipboard_agent {
            Some((asked, why, at)) => {
                *asked != bundle || (why.is_some() && now - at >= CLIPBOARD_AGENT_REFRESH)
            }
            None => true,
        };
        if stale {
            let mut arguments = Map::new();
            arguments.insert("bundle".into(), Value::String(bundle.clone()));
            let status = self.backend.run("vm.status", &arguments).ok();
            let said = |key: &str| {
                status
                    .as_ref()
                    .and_then(|status| status.get(key).and_then(Value::as_bool))
            };
            // A backend that doesn't say gets no hint.
            let why = match (said("clipboard"), said("clipboard_agent")) {
                (Some(false), _) => Some(
                    "Clipboard sharing is off for this VM: turn it on in its Settings while it is shut down.",
                ),
                (_, Some(false)) => {
                    Some("Copy and paste with this VM need spice-vdagent running in the guest.")
                }
                _ => None,
            };
            self.clipboard_agent = Some((bundle, why, now));
        }
        let why = self.clipboard_agent.as_ref().and_then(|(_, why, _)| *why);
        if why.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(CLIPBOARD_AGENT_REFRESH));
        }
        why
    }

    /// The VM's tab showing its console, with a row of buttons above it.
    fn console_page(&mut self, ui: &mut Ui) {
        Row::new().wrap(true).show(ui, |ui, _| {
            for id in menus::CONSOLE {
                if menus::shown(&self.commands, id, self.preview) {
                    Button::command(*id).show(ui);
                }
            }
        });
        let scale = self.scale;
        let follows = self.autofit && scale == Scale::Fit && self.guest_follows_room(ui.ctx());
        if self.autofit
            && let Some(why) = self.console.as_ref().and_then(ConsoleView::fit_refused)
        {
            Text::new(why).shade(Shade::Faint).show(ui);
        } else if self.autofit && scale == Scale::Fit && !follows && self.console.is_some() {
            Text::new(GUEST_KEEPS_SIZE).shade(Shade::Faint).show(ui);
        }
        if let Some(why) = self.clipboard_hint(ui.ctx()) {
            Text::new(why).shade(Shade::Faint).show(ui);
        }
        self.copies_line(ui);
        let autofit = follows;
        let mut toggle = false;
        let banner = self.tools_banner_due();
        // The console fills what the device bar (and the tools banner) leave.
        let below = BAR_HEIGHT + if banner { BANNER_HEIGHT } else { 0.0 };
        let room = ui.available_size() - egui::vec2(0.0, below);
        let mut dropped = Vec::new();
        ui.allocate_ui(room.max(egui::Vec2::ZERO), |ui| match &mut self.console {
            Some(view) => {
                view.show(ui, scale, autofit);
                toggle = view.take_full_screen();
                dropped = view.take_dropped();
            }
            None => {
                Text::new("Opening the console…")
                    .shade(Shade::Muted)
                    .show(ui);
            }
        });
        self.drop_files(dropped);
        if banner && let Some(id) = self.tools_banner(ui) {
            self.answer_tools_banner(id);
        }
        self.device_bar(ui);
        self.offer_host_clipboard(ui.ctx());
        if toggle {
            self.fire("view.full-screen-console");
        }
    }

    /// The device bar under the console of the VM in front: read again when due, and
    /// its actions run.
    fn device_bar(&mut self, ui: &mut Ui) {
        let Some(bundle) = self.current().map(|tab| tab.bundle.clone()) else {
            return;
        };
        if self
            .device_bar
            .as_ref()
            .is_none_or(|bar| bar.bundle() != bundle)
        {
            self.device_bar = Some(DeviceBar::new(&bundle));
        }
        let now = ui.input(|input| input.time);
        if let Some(bar) = &mut self.device_bar
            && bar.due(now)
        {
            let answer = self.backend.run("vm.device-status", &bar.arguments());
            bar.load(answer, now);
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(device_bar::POLL_SECS));
        let action = self.device_bar.as_mut().and_then(|bar| bar.show(ui));
        match action {
            Some(device_bar::Action::Run { id, arguments }) => {
                self.run_with(id, &arguments);
                if let Some(bar) = &mut self.device_bar {
                    bar.refresh();
                }
            }
            Some(device_bar::Action::Fire(id)) => self.fire(id),
            Some(device_bar::Action::PickImage(drive)) => {
                if let Some(picker) = &mut self.picker {
                    self.bar_drive = Some((bundle, drive));
                    picker.ask(
                        PickFor::BarImage,
                        "Disc Image",
                        Pick::File {
                            filter: "Disc images",
                            extensions: &["iso"],
                        },
                    );
                } else {
                    self.notes
                        .push("Choose the disc image in the VM's settings.".into());
                }
            }
            None => {}
        }
    }

    /// Puts the disc image picked for the device bar in its drive.
    fn bar_picked(&mut self, path: &str) {
        let Some((bundle, drive)) = self.bar_drive.take() else {
            return;
        };
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle));
        arguments.insert("drive".into(), Value::String(drive));
        arguments.insert("image".into(), Value::String(path.to_owned()));
        self.run_with("vm.cdrom", &arguments);
        if let Some(bar) = &mut self.device_bar {
            bar.refresh();
        }
    }

    /// Starts moving the VM Move to Another Host was chosen for into a package in
    /// `folder`. The job shows in the status bar; a linked clone is flattened.
    /// Import VM Folder, once both folders are picked: copies the bundle and shows it.
    fn import_into(&mut self, destination: &str) {
        let Some(source) = self.import_source.take() else {
            return;
        };
        let mut arguments = Map::new();
        arguments.insert("source".into(), Value::String(source));
        arguments.insert("destination".into(), Value::String(destination.to_owned()));
        let Some(imported) = self.run_with("vm.import", &arguments) else {
            return;
        };
        let bundle = imported.get("bundle").and_then(Value::as_str);
        if let Some(at) = bundle.and_then(|b| self.library.iter().position(|vm| vm.bundle == b)) {
            self.show_vm(at);
        }
    }

    /// Check Files: says what was checked, or what is wrong.
    fn check_files(&mut self, context: &Context) {
        let Some(bundle) = &context.bundle else {
            return;
        };
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle.clone()));
        match self.backend.run("vm.verify", &arguments) {
            Ok(checked) => {
                let listed = |key: &str| {
                    checked
                        .get(key)
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len)
                };
                let (files, templates) = (listed("files"), listed("templates"));
                let snapshots = checked
                    .get("snapshots")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let mut note = format!(
                    "The VM's files are all there and readable: {files} files, {snapshots} snapshots"
                );
                if templates > 0 {
                    note.push_str(", and the template it is a linked clone of");
                }
                note.push('.');
                self.notes.push(note);
                if let Some(repaired) = checked.get("repaired").and_then(Value::as_str) {
                    self.notes.push(repaired.to_owned());
                }
            }
            Err(error) => self.notes.push(error),
        }
    }

    /// Open Log Folder (vmcraft's or the VM's): shows it in the file manager.
    fn reveal_folder(&mut self, id: &str, context: &Context) {
        let mut arguments = Map::new();
        if matches!(id, "vm.log-folder" | "vm.open-folder") {
            let Some(bundle) = &context.bundle else {
                return;
            };
            arguments.insert("bundle".into(), Value::String(bundle.clone()));
        }
        match self.backend.run(id, &arguments) {
            Ok(found) => {
                let folder = found
                    .get("folder")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if found.get("exists").and_then(Value::as_bool) == Some(true) {
                    self.to_reveal = Some(folder.to_owned());
                } else {
                    self.notes.push(format!(
                        "There are no logs yet: {folder} is made at the first start."
                    ));
                }
            }
            Err(error) => self.notes.push(error),
        }
    }

    /// Move to Another Host over the VM in front: whether it is a linked clone (one of
    /// its disks stands on a template's) is read from its settings.
    fn open_move_out(&mut self) {
        let Some(target) = self.target() else {
            return;
        };
        let suspended = self.current().is_some_and(|tab| tab.suspended);
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(target.bundle.clone()));
        let linked = self
            .backend
            .run("vm.info", &arguments)
            .ok()
            .and_then(|info| {
                info.get("spec")
                    .and_then(|spec| spec.get("disks"))
                    .and_then(Value::as_array)
                    .map(|disks| {
                        disks
                            .iter()
                            .any(|disk| disk.get("base").is_some_and(|base| !base.is_null()))
                    })
            })
            .unwrap_or(false);
        let can_browse = self.picker.is_some();
        self.dialog = Some(Open::MoveOut(Box::new(crate::moves::MoveOut::new(
            target, linked, suspended, can_browse,
        ))));
    }

    /// The device bar under the console, once the console has shown.
    pub fn device_bar_state(&mut self) -> Option<&mut DeviceBar> {
        self.device_bar.as_mut()
    }

    /// The Home tab: the name over its rule, the four tiles, and the VMs running now.
    fn home(&mut self, ui: &mut Ui) {
        let context = self.context();
        let tiles: Vec<ShownTile> = home::TILES
            .iter()
            .filter(|(id, ..)| menus::shown(&self.commands, id, self.preview))
            .map(|(id, first, second, picture)| {
                let why = self.commands.state(id, &context).err();
                (*id, (*first, *second), *picture, why)
            })
            .collect();
        let running: Vec<(usize, String)> = self
            .library
            .iter()
            .enumerate()
            .filter(|(_, vm)| vm.running == Some(true) && !vm.sample)
            .map(|(at, vm)| (at, vm.name.clone()))
            .collect();
        let version = self.about.build().version;
        let mut fired = None;
        let mut opened = None;
        let mut connect = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(44.0);
                let width = ui.available_width().min(home::COLUMN);
                home::heading(ui, vm_core::branding::DISPLAY_NAME, version, width);
                ui.add_space(30.0);
                // As many tiles to a row as fit, the rows centred.
                let room = ui.available_width();
                let per_row = (((room + home::TILE_GAP) / (150.0 + home::TILE_GAP)) as usize)
                    .clamp(1, tiles.len().max(1));
                for row in tiles.chunks(per_row) {
                    let used = row.len() as f32 * (150.0 + home::TILE_GAP) - home::TILE_GAP;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = home::TILE_GAP;
                        ui.add_space(((room - used) / 2.0).max(0.0));
                        for (id, lines, picture, why) in row {
                            if home::tile(ui, *lines, *picture, why.as_deref()).clicked() {
                                fired = Some(*id);
                            }
                        }
                    });
                    ui.add_space(home::TILE_GAP);
                }
                ui.add_space(10.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(width);
                        look::section(ui, "Running now");
                        if running.is_empty() {
                            Text::new("No VM is running.").shade(Shade::Muted).show(ui);
                        }
                        let link = Variant::look(Emphasis::Ghost, Tone::Accent);
                        for (at, name) in &running {
                            Row::new().gap(Gap::Item).show(ui, |ui, _| {
                                if Button::new(name.clone()).variant(link).show(ui).clicked() {
                                    opened = Some(*at);
                                }
                                Text::new("Running").shade(Shade::Muted).show(ui);
                                if Button::new("Connect Now").show(ui).clicked() {
                                    connect = Some(*at);
                                }
                            });
                        }
                    },
                );
            });
        });
        if let Some(id) = fired {
            self.fire(id);
        }
        if let Some(at) = opened {
            self.show_vm(at);
        }
        if let Some(at) = connect {
            self.show_vm(at);
            self.fire("vm.connect");
        }
    }

    fn summary(&mut self, ui: &mut Ui, tab: &VmTab) {
        let buttons = if tab.moved {
            menus::SUMMARY_MOVED
        } else if tab.template {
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
            _ if tab.moved => "Moved to another host: take the move back to use it here",
            (true, _, _) => "Template: clone it to make VMs from it",
            (_, true, _) => "Suspended",
            _ if tab.paused => "Paused: Pause again lets it run on",
            (_, _, Some(true)) => "Running",
            (_, _, Some(false)) => "Powered off",
            (_, _, None) => "State unknown",
        };
        let mut open_console = false;
        let mut tools_action = None;
        let mut copy_password = None;
        let mut open_device = None;
        let mut save_description = false;
        let mut change_isolation = false;
        let info = self.hardware_of(&tab.bundle);
        let devices = crate::hardware::devices(&info);
        // What this computer gives the VM (M7.7): a VM that moved away runs elsewhere.
        let needs = if tab.moved || tab.sample {
            Vec::new()
        } else {
            info.get("compatibility")
                .map(crate::compat_view::needs)
                .unwrap_or_default()
        };
        let mut compat_fire = None;
        let mut compat_expanded = self.compat_expanded;
        let mut details = vec![("State".to_owned(), state.to_owned())];
        details.extend(crate::hardware::details(&info, &tab.bundle));
        details.extend(crate::hardware::history(&info));
        self.sync_description(tab, &info);
        let describable = tab.sample || self.commands.state("vm.describe", &self.context()).is_ok();
        let running = tab.running == Some(true);
        let last_screen = if running {
            None
        } else {
            self.last_screens
                .iter()
                .find(|(bundle, ..)| *bundle == tab.bundle)
                .map(|(_, texture, size)| (texture.clone(), *size))
        };
        let link = Variant::look(Emphasis::Ghost, Tone::Accent);
        let context = self.context();
        Stack::new()
            .pad(Pad::Page)
            .scroll(Scroll::vertical())
            .gap(Gap::Stack)
            .show(ui, |ui, _| {
                Row::new().gap(Gap::Item).show(ui, |ui, _| {
                    Icon::new(library::vm_icon(running)).show(ui);
                    vm_name(ui, &tab.name);
                });
                // Two equal columns, split here rather than by craft's grid: the grid
                // lays its cells out more than once on its first frame to choose an
                // arrangement, which puts the sections' ids at two places in one
                // frame (egui's red "ID clash" warnings, UI.20).
                let gap = Gap::Section.points(ui);
                let column = ((ui.available_width() - gap) / 2.0).max(0.0);
                let spacing = ui.spacing().item_spacing;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let half = |ui: &mut Ui, body: &mut dyn FnMut(&mut Ui)| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(column, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.spacing_mut().item_spacing = spacing;
                                ui.set_width(column);
                                body(ui);
                            },
                        );
                    };
                    half(ui, &mut |ui| {
                        Stack::new().gap(Gap::Stack).fill_width().show(ui, |ui, _| {
                            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                                // Only what can run now, each with its icon, as the
                                // mockup lists them.
                                for id in &ids {
                                    if !tab.sample && self.commands.state(id, &context).is_err() {
                                        continue;
                                    }
                                    let mut action = Button::command(*id).variant(link);
                                    if let Some(icon) = frame::action(id) {
                                        action = action.icon(icon);
                                    }
                                    action.show(ui);
                                }
                            });
                            look::collapsible(ui, "summary-devices", "Devices", |ui| {
                                // As the mockup: rows 23 px apart, the names
                                // left-aligned in a column of their own.
                                Grid::new(DEVICE_COLUMNS)
                                    .gap(Gap::None)
                                    .fit(GridFit::Fixed)
                                    .fill_width()
                                    .show(ui, |ui, _| {
                                        for (at, device) in devices.iter().enumerate() {
                                            Icon::new(IconSpec::svg(IconId::new(device.icon)))
                                                .show(ui);
                                            let name = Row::new()
                                                .least_height(LeastHeight::Points(
                                                    DEVICE_ROW_HEIGHT,
                                                ))
                                                .show(ui, |ui, _| {
                                                    Button::new(device.label.clone())
                                                        .variant(Variant::look(
                                                            Emphasis::Ghost,
                                                            Tone::Neutral,
                                                        ))
                                                        .size(ControlSize::Sm)
                                                        .show(ui)
                                                        .clicked()
                                                });
                                            if name.inner == Some(true) {
                                                open_device = Some(at);
                                            }
                                            Text::new(device.value.clone())
                                                .shade(Shade::Muted)
                                                .show(ui);
                                        }
                                    });
                            });
                            look::collapsible(ui, "summary-description", "Description", |ui| {
                                let Some(draft) = &mut self.description else {
                                    return;
                                };
                                if describable {
                                    let edit = TextField::new(
                                        "Description text",
                                        Bind::bound(&mut draft.text),
                                    )
                                    .lines(4)
                                    .placeholder(DESCRIPTION_HINT)
                                    .show(ui);
                                    save_description = edit.text_lost_focus;
                                } else if draft.text.is_empty() {
                                    Text::new("No description.").shade(Shade::Muted).show(ui);
                                } else {
                                    Text::new(draft.text.clone()).show(ui);
                                }
                            });
                            copy_password = self.password_panel(ui, &info, &tab.bundle);
                        });
                    });
                    ui.add_space(gap);
                    half(ui, &mut |ui| {
                        Stack::new().gap(Gap::Stack).fill_width().show(ui, |ui, _| {
                            if !needs.is_empty() {
                                crate::compat_view::banner(ui, &needs, "This VM");
                            }
                            let screen_width = ui.available_width().min(THUMBNAIL_WIDTH);
                            let thumbnail = self.console.as_ref().filter(|view| {
                                view.bundle() == tab.bundle && view.size().is_some()
                            });
                            if let Some(view) = thumbnail {
                                if view.thumbnail(ui, screen_width) {
                                    open_console = true;
                                }
                                Text::new(LIVE_HINT).shade(Shade::Muted).show(ui);
                            } else if let Some((texture, size)) = &last_screen {
                                last_screen_ui(ui, texture, *size, screen_width);
                            } else {
                                home::dark_screen(ui, screen_width, state);
                            }
                            look::collapsible(
                                ui,
                                "summary-details",
                                "Virtual machine details",
                                |ui| {
                                    Grid::new(DETAIL_COLUMNS)
                                        .gap(Gap::Item)
                                        .fit(GridFit::Fixed)
                                        .fill_width()
                                        .show(ui, |ui, _| {
                                            for (name, value) in &details {
                                                Text::new(name.clone()).show(ui);
                                                Text::new(value.clone())
                                                    .shade(Shade::Muted)
                                                    .show(ui);
                                            }
                                        });
                                    // Opens Settings at Resource isolation (M8.11).
                                    if !tab.sample
                                        && info.get("isolation").is_some()
                                        && Button::new("Change isolation…")
                                            .variant(link)
                                            .show(ui)
                                            .clicked()
                                    {
                                        change_isolation = true;
                                    }
                                },
                            );
                            if !needs.is_empty() {
                                let shown =
                                    crate::compat_view::section(ui, &needs, &mut compat_expanded);
                                compat_fire = shown.fire;
                            }
                            if let Some(copy) = self.network_panel(ui) {
                                self.to_copy.push(copy);
                            }
                            if running && let Some(id) = self.tools_panel(ui) {
                                tools_action = Some(id);
                            }
                        });
                    });
                });
            });
        self.compat_expanded = compat_expanded;
        if let Some(id) = compat_fire {
            self.fire(id);
        }
        if open_console {
            self.fire("vm.console");
        }
        if let Some(id) = tools_action {
            self.fire(id);
        }
        if let Some(forget) = copy_password {
            self.ask_password(&tab.bundle, forget);
        }
        if save_description && !tab.sample {
            self.save_description();
        }
        if let Some(at) = open_device {
            self.open_device_settings(devices.get(at).map(|d| d.icon), at);
        }
        if change_isolation {
            self.open_isolation_settings();
        }
    }

    /// Opens Settings at Resource isolation, for the VM page's Change Isolation link.
    fn open_isolation_settings(&mut self) {
        if let Err(reason) = self.commands.state("vm.settings", &self.context()) {
            self.notes.push(reason);
            return;
        }
        self.open_settings(None, crate::settings::OPTIONS);
        if let Some(Open::Settings(dialog)) = &mut self.dialog {
            dialog.show_pane(crate::settings::Pane::ResourceIsolation);
        }
    }

    /// Keeps the description typed on the summary page in step with the VM in front:
    /// read again when another VM comes in front, or when it changed elsewhere and
    /// nothing is being typed.
    fn sync_description(&mut self, tab: &VmTab, info: &Value) {
        let stored = crate::hardware::description(info);
        match &mut self.description {
            Some(draft) if draft.bundle == tab.bundle => {
                if draft.text == draft.saved && draft.saved != stored && !info.is_null() {
                    draft.text = stored.clone();
                    draft.saved = stored;
                }
            }
            _ => {
                self.description = Some(DescriptionDraft {
                    bundle: tab.bundle.clone(),
                    text: stored.clone(),
                    saved: stored,
                });
            }
        }
    }

    /// Saves the description typed, when it changed (Edit Description).
    fn save_description(&mut self) {
        let Some(draft) = &self.description else {
            return;
        };
        if draft.text == draft.saved {
            return;
        }
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(draft.bundle.clone()));
        arguments.insert("description".into(), Value::String(draft.text.clone()));
        match self.backend.run("vm.describe", &arguments) {
            Ok(_) => {
                if let Some(draft) = &mut self.description {
                    draft.saved = draft.text.clone();
                }
                self.hardware = None;
            }
            Err(error) => self.notes.push(error),
        }
    }

    /// Opens Settings at the summary page's device line `at`: its entry on the Hardware
    /// page, or the shared folders on the Options page.
    fn open_device_settings(&mut self, icon: Option<&str>, at: usize) {
        if let Err(reason) = self.commands.state("vm.settings", &self.context()) {
            self.notes.push(reason);
            return;
        }
        let folders = icon == Some("folder");
        self.open_settings(
            None,
            if folders {
                crate::settings::OPTIONS
            } else {
                crate::settings::HARDWARE
            },
        );
        if let Some(Open::Settings(dialog)) = &mut self.dialog {
            if folders {
                dialog.show_pane(crate::settings::Pane::Shares);
            } else {
                dialog.show_entry(at);
            }
        }
    }

    /// Keeps the open console's last picture for its VM, the newest few only.
    fn keep_last_screen(&mut self) {
        let Some(view) = &self.console else {
            return;
        };
        let Some((texture, size)) = view.last_picture() else {
            return;
        };
        let bundle = view.bundle().to_owned();
        self.last_screens.retain(|(kept, ..)| *kept != bundle);
        self.last_screens.push((bundle, texture, size));
        let excess = self.last_screens.len().saturating_sub(LAST_SCREENS);
        self.last_screens.drain(..excess).for_each(drop);
    }

    /// The sign-in panel of a VM vmcraft made a password for: a cloud image's console
    /// account (Console Sign-in, the password offered once) or an unattended Windows
    /// install's account (Windows Sign-in, kept for automatic sign-in and Remote
    /// Desktop, UI.23). When Copy Password was pressed, whether to forget it after.
    fn password_panel(&self, ui: &mut Ui, info: &Value, bundle: &str) -> Option<bool> {
        let report = info.get("password").filter(|report| report.is_object())?;
        let windows = report.get("kind").and_then(Value::as_str) == Some("windows");
        let user: String = report
            .get("user")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .chars()
            .take(64)
            .collect();
        let available = report.get("available").and_then(Value::as_bool) == Some(true);
        let error = report.get("error").and_then(Value::as_str).map(|e| {
            let e: String = e.chars().take(200).collect();
            format!("The keyring couldn't be read: {e}")
        });
        // A Windows password stays kept, so it can be copied again.
        let copied = !windows && self.passwords_copied.contains(bundle);
        let mut pressed = false;
        look::section(
            ui,
            if windows {
                "Windows Sign-in"
            } else {
                "Console Sign-in"
            },
        );
        Grid::new(DETAIL_COLUMNS)
            .gap(Gap::Item)
            .fit(GridFit::Fixed)
            .fill_width()
            .show(ui, |ui, _| {
                Text::new("Account").show(ui);
                Text::new(user.clone()).shade(Shade::Muted).show(ui);
                Text::new("Password").show(ui);
                if copied {
                    Row::new().show(ui, |ui, _| {
                        Icon::new(IconSpec::svg(IconId::new("check")))
                            .tone(craft::theme::variant::Tone::Good)
                            .label("Copied")
                            .show(ui);
                        Text::new("Copied").show(ui);
                    });
                } else if available {
                    Row::new().show(ui, |ui, _| {
                        Text::new("••••••••••••").shade(Shade::Muted).show(ui);
                        pressed = Button::new("Copy Password")
                            .icon(IconSpec::svg(IconId::new("copy")))
                            .show(ui)
                            .clicked();
                    });
                } else {
                    Text::new("No longer kept").shade(Shade::Muted).show(ui);
                }
            });
        let note = if windows {
            Some(if available {
                "Kept in your keyring: Remote Desktop (Connect now) asks for it, and automatic sign-in uses it."
            } else {
                "Your keyring no longer has it. Change it in Windows if you've lost it."
            })
        } else if copied {
            Some(PASSWORD_COPIED)
        } else if available {
            Some(
                "Offered once: copy it into your password manager. vmcraft forgets it as soon as it is copied.",
            )
        } else if error.is_none() {
            Some(
                "It was offered once and is wherever you stored it. To set a new one, sign in with Connect now and run passwd.",
            )
        } else {
            None
        };
        if let Some(note) = note {
            Text::new(note).shade(Shade::Muted).show(ui);
        }
        if let Some(error) = error {
            Text::new(error).shade(Shade::Muted).show(ui);
        }
        pressed.then_some(!windows)
    }

    /// Reads the VM's password from the engine, to copy on the next pass, and then
    /// forget when `forget`.
    fn ask_password(&mut self, bundle: &str, forget: bool) {
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle.to_owned()));
        match self.backend.run("vm.password", &arguments) {
            Ok(answer) => match answer.get("password").and_then(Value::as_str) {
                Some(password) => {
                    self.password_to_copy = Some((
                        bundle.to_owned(),
                        zeroize::Zeroizing::new(password.to_owned()),
                        forget,
                    ));
                }
                None => self.notes.push("The engine gave no password.".into()),
            },
            Err(error) => self
                .notes
                .push(format!("Couldn't copy the password: {error}")),
        }
    }

    /// Puts the console password asked for on the clipboard, then has the engine forget
    /// it: it is offered once. Nothing is forgotten when the copy fails.
    fn copy_password(&mut self, ctx: &egui::Context) {
        let Some((bundle, password, forget)) = self.password_to_copy.take() else {
            return;
        };
        let clipboard = ClipboardHandle::of(ctx);
        if let Err(error) = clipboard.offer(&[ClipItem::Text(password.as_str().into())]) {
            self.notes.push(format!(
                "Couldn't copy the password: {error}. It is still kept."
            ));
            return;
        }
        drop(password);
        if !forget {
            self.notes
                .push("Password copied. It stays in your keyring.".into());
            return;
        }
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle.clone()));
        match self.backend.run("vm.forget-password", &arguments) {
            Ok(_) => self.notes.push(PASSWORD_COPIED.into()),
            Err(error) => self.notes.push(format!(
                "Password copied; store it in your password manager now. vmcraft couldn't forget it: {error}"
            )),
        }
        self.passwords_copied.insert(bundle);
        // The panel reads the keyring's state again.
        self.hardware = None;
    }
}

/// The description field's hint while it is empty.
const DESCRIPTION_HINT: &str = "Type here to enter a description of this virtual machine.";

/// Said under a running VM's live screen on the summary page.
const LIVE_HINT: &str = "Running: click the screen to open the console";

/// How many VMs' last screens are kept.
const LAST_SCREENS: usize = 8;

/// The description typed on the summary page, and the one last saved.
struct DescriptionDraft {
    bundle: String,
    text: String,
    saved: String,
}

/// The suggested file name for a picture of `vm`'s screen: its name, with characters
/// file systems refuse replaced.
fn screenshot_name(vm: &str) -> String {
    let name: String = vm
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    let name = name.trim().trim_start_matches('.');
    if name.is_empty() {
        "screen.png".into()
    } else {
        format!("{name}.png")
    }
}

impl Vmcraft {
    /// Scan for Virtual Machines' answer: looks in `folder` and shows what it found.
    fn scan(&mut self, folder: &str) {
        let mut arguments = Map::new();
        arguments.insert("folder".into(), Value::String(folder.to_owned()));
        match self.backend.run("vm.scan", &arguments) {
            Ok(scanned) => {
                self.back_to_manager = false;
                self.dialog = Some(Open::Scan(crate::dialogs::ScanResults::read(&scanned)));
            }
            Err(error) => self.notes.push(error),
        }
    }

    /// Adds the VMs a scan found and the user chose to the library.
    fn add_found(&mut self, bundles: &[String]) {
        let mut added = 0;
        for bundle in bundles {
            let mut arguments = Map::new();
            arguments.insert("bundle".into(), Value::String(bundle.clone()));
            match self.backend.run("vm.open", &arguments) {
                Ok(_) => added += 1,
                Err(error) => self.notes.push(format!("{bundle}: {error}")),
            }
        }
        if added > 0 {
            self.notes.push(match added {
                1 => "Added 1 VM to the library.".to_owned(),
                n => format!("Added {n} VMs to the library."),
            });
        }
        self.refresh_library();
    }

    /// Capture Screen's answer: saves the VM's screen to `path`.
    fn save_screen(&mut self, path: &str) {
        let Some(bundle) = self.screenshot_of.take() else {
            return;
        };
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle));
        arguments.insert("path".into(), Value::String(path.to_owned()));
        if self.run_with("vm.screenshot", &arguments).is_some() {
            self.notes.push(format!("Saved the screen to {path}."));
        }
    }

    /// Whether the console of the VM in front shows the guest tools banner: the tools
    /// are missing or out of date, and the user hasn't put the banner off.
    fn tools_banner_due(&mut self) -> bool {
        let Some(tab) = self.current().cloned() else {
            return false;
        };
        if tab.sample
            || tab.template
            || self.tools_later.contains(&tab.bundle)
            || !menus::shown(&self.commands, "vm.install-tools", self.preview)
        {
            return false;
        }
        if self.tools.as_ref().map(|panel| &panel.bundle) != Some(&tab.bundle) {
            self.refresh_tools();
        }
        let wanted = self.tools.as_ref().is_some_and(|panel| {
            panel.report.as_ref().is_ok_and(|report| {
                matches!(report.state.as_str(), "missing" | "outdated") && !report.installing()
            })
        });
        if !wanted {
            return false;
        }
        let info = self.hardware_of(&tab.bundle);
        let off = info
            .pointer("/spec/tools_reminder_off")
            .and_then(Value::as_bool);
        off == Some(false) || (off.is_none() && !info.is_null())
    }

    /// The guest tools banner under the console; returns the button pressed.
    fn tools_banner(&mut self, ui: &mut Ui) -> Option<&'static str> {
        let mut pressed = None;
        Row::new().wrap(true).show(ui, |ui, _| {
            Icon::new(IconSpec::svg(IconId::new("info"))).show(ui);
            Text::new(BANNER_TEXT).show(ui);
            if Button::new("Install Tools").show(ui).clicked() {
                pressed = Some("vm.install-tools");
            }
            if Button::new("Remind Me Later").show(ui).clicked() {
                pressed = Some("later");
            }
            if Button::new("Never Remind Me").show(ui).clicked() {
                pressed = Some("vm.tools-reminder");
            }
        });
        pressed
    }

    /// Does what a guest tools banner button asked.
    fn answer_tools_banner(&mut self, id: &str) {
        let Some(bundle) = self.current().map(|tab| tab.bundle.clone()) else {
            return;
        };
        match id {
            "later" => {
                self.tools_later.insert(bundle);
            }
            "vm.tools-reminder" => {
                let mut arguments = Map::new();
                arguments.insert("bundle".into(), Value::String(bundle));
                if self.run_with(id, &arguments).is_some() {
                    self.notes.push(
                        "The console won't suggest the guest tools for this VM again; Install Guest Tools in the VM menu still installs them.".into(),
                    );
                }
                self.hardware = None;
            }
            _ => self.fire(id),
        }
    }

    /// The thumbnail bar: a small picture of each open VM's screen with its name, live
    /// for the VM in front; clicking one shows its tab.
    fn thumbnails(&mut self, ui: &mut Ui) {
        let mut picked = None;
        Row::new().wrap(true).show(ui, |ui, _| {
            if self.tabs.is_empty() {
                Text::new("Open a VM to see its screen here.")
                    .shade(Shade::Muted)
                    .show(ui);
            }
            for (at, tab) in self.tabs.iter().enumerate() {
                Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                    let live = self
                        .console
                        .as_ref()
                        .filter(|view| view.bundle() == tab.bundle && view.size().is_some());
                    let clicked = match live {
                        Some(view) => view.thumbnail(ui, THUMB_WIDTH),
                        None => {
                            let kept = self
                                .last_screens
                                .iter()
                                .find(|(bundle, ..)| *bundle == tab.bundle);
                            thumb_ui(ui, kept.map(|(_, texture, size)| (texture, *size)))
                        }
                    };
                    if clicked {
                        picked = Some(at + 1);
                    }
                    if Button::new(tab.name.clone())
                        .variant(Variant::look(Emphasis::Ghost, Tone::Accent))
                        .show(ui)
                        .clicked()
                    {
                        picked = Some(at + 1);
                    }
                });
            }
        });
        if let Some(at) = picked {
            self.selected = at;
            self.refresh_status();
        }
    }
}

/// A thumbnail of a VM with no live console: its last screen dimmed, or a dark box;
/// returns whether it was clicked.
fn thumb_ui(ui: &mut Ui, kept: Option<(&egui::TextureHandle, [u32; 2])>) -> bool {
    let height = THUMB_WIDTH * 3.0 / 4.0;
    let size = match kept {
        Some((_, [w, h])) if w > 0 && h > 0 => {
            egui::Vec2::new(THUMB_WIDTH, THUMB_WIDTH * h as f32 / w as f32)
        }
        _ => egui::Vec2::new(THUMB_WIDTH, height),
    };
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    match kept {
        Some((texture, _)) => {
            let whole = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0));
            ui.painter()
                .image(texture.id(), rect, whole, egui::Color32::from_gray(110));
        }
        None => {
            ui.painter()
                .rect_filled(rect, 2.0, egui::Color32::from_gray(30));
        }
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// The VM page's title: the VM's name at 22 points in the interface face's regular
/// weight and the accent blue, as the mockup has it. craft's type roles have no 22-point
/// regular one (an app sets a role's size, not its weight), so the name is egui's own
/// label in craft's Inter (decided 27 Dec 2026).
fn vm_name(ui: &mut Ui, name: &str) {
    let color = look::theme::accent_text().unwrap_or(ui.visuals().hyperlink_color);
    ui.add(egui::Label::new(
        egui::RichText::new(name)
            .font(egui::FontId::proportional(VM_NAME_SIZE))
            .color(color),
    ));
}

/// The space before the window's mark and the status bar's text, as the mockup's
/// 8-point padding.
const EDGE_MARGIN: f32 = 8.0;

/// How large the VM page's title is, in points.
const VM_NAME_SIZE: f32 = 22.0;

/// A powered-off VM's last screen, `width` wide and dimmed, with a line saying what it
/// is.
fn last_screen_ui(ui: &mut Ui, texture: &egui::TextureHandle, size: [u32; 2], width: f32) {
    let [w, h] = size.map(|n| n as f32);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let size = egui::Vec2::new(width, width * h / w);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let whole = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0));
    ui.painter()
        .image(texture.id(), rect, whole, egui::Color32::from_gray(110));
    Text::new("Powered off: its screen when it last ran")
        .shade(Shade::Muted)
        .show(ui);
}

/// Said when a console password was copied.
const PASSWORD_COPIED: &str = "Password copied. Store it in your password manager now: this was a one-time offer, and vmcraft no longer keeps it.";

/// A device line: its icon, what it is, what it has.
const DEVICE_COLUMNS: &[ColumnWidth] = &[
    // The 15-point icon and the gap after it.
    ColumnWidth::Fixed(21.0),
    ColumnWidth::Fixed(150.0),
    ColumnWidth::fill(1.0),
];
/// How far apart the device lines are.
const DEVICE_ROW_HEIGHT: f32 = 23.0;
/// A detail line: its name and value.
const DETAIL_COLUMNS: &[ColumnWidth] = &[ColumnWidth::Content, ColumnWidth::fill(1.0)];

impl Vmcraft {
    /// `vm.info` of the VM at `bundle`, read once and kept until a dialog changes
    /// something or another VM comes in front; `Null` when it couldn't be read.
    fn hardware_of(&mut self, bundle: &str) -> Value {
        if let Some((read, info)) = &self.hardware
            && read == bundle
        {
            return info.clone();
        }
        // What was read last time, at once; the engine is asked on the next frame.
        if let Some(cached) = self.info_cache.get(bundle) {
            self.info_due = Some(bundle.to_owned());
            return cached.clone();
        }
        self.read_hardware(bundle)
    }

    /// Reads `vm.info` (with the snapshots and the compatibility summary) of the VM
    /// at `bundle` from the engine, for its page and the cache.
    fn read_hardware(&mut self, bundle: &str) -> Value {
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(bundle.to_owned()));
        let mut info = self
            .backend
            .run("vm.info", &arguments)
            .unwrap_or(Value::Null);
        if let Some(object) = info.as_object_mut()
            && let Ok(snapshots) = self.backend.run("snapshot.list", &arguments)
        {
            object.insert("snapshot_list".into(), snapshots);
        }
        if let Some(object) = info.as_object_mut()
            && let Ok(compatibility) = self.backend.run("vm.compatibility", &arguments)
        {
            object.insert("compatibility".into(), compatibility);
        }
        // An engine that can't answer yet leaves the last answer on the page.
        if info.is_null()
            && let Some(cached) = self.info_cache.get(bundle)
        {
            info = cached.clone();
        } else if !info.is_null() {
            self.info_cache.insert(bundle.to_owned(), info.clone());
            self.info_changed = true;
        }
        self.hardware = Some((bundle.to_owned(), info.clone()));
        info
    }

    /// Reads afresh the VM whose page last drew from the cache, and asks for a frame
    /// to show it.
    fn read_due_info(&mut self, ctx: &egui::Context) {
        if let Some(bundle) = self.info_due.take() {
            self.read_hardware(&bundle);
            ctx.request_repaint();
        }
    }

    /// The Guest tools panel: the badge, why, an install's progress, and Install or
    /// Update Guest Tools when that is what the VM needs. While the tools aren't seen
    /// yet or an install runs, it looks again every few seconds. Once the virtio drivers
    /// are in, it offers Use Virtio Devices, or says they come at the next start.
    /// Returns the command a button asked for.
    fn tools_panel(&mut self, ui: &mut Ui) -> Option<&'static str> {
        let now = ui.input(|input| input.time);
        let bundle = self.current().map(|tab| tab.bundle.clone());
        if self.tools.as_ref().map(|panel| &panel.bundle) != bundle.as_ref() {
            self.refresh_tools();
        }
        let panel = self.tools.as_mut()?;
        let read_at = *panel.read_at.get_or_insert(now);
        let watch = panel.report.as_ref().is_ok_and(crate::tools::Report::watch);
        if watch {
            if now - read_at >= NETWORK_REFRESH {
                self.refresh_tools();
                if let Some(panel) = &mut self.tools {
                    panel.read_at = Some(now);
                }
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(NETWORK_REFRESH));
        }
        let panel = self.tools.as_ref()?;
        let mut pressed = None;
        look::section(ui, "Guest tools");
        match &panel.report {
            Err(error) => {
                Text::new(error.clone()).shade(Shade::Muted).show(ui);
            }
            Ok(report) => {
                Text::new(report.badge()).role(TypeRole::Label).show(ui);
                if let Some(why) = &report.why {
                    Text::new(why.clone()).shade(Shade::Muted).show(ui);
                }
                if let Some(install) = &report.install
                    && !install.text.is_empty()
                {
                    Text::new(install.text.clone()).show(ui);
                }
                if let Some(label) = report.action()
                    && menus::shown(&self.commands, "vm.install-tools", self.preview)
                    && Button::new(label).show(ui).clicked()
                {
                    pressed = Some("vm.install-tools");
                }
                match report.virtio.as_deref() {
                    Some("offered")
                        if menus::shown(&self.commands, "vm.use-virtio-devices", self.preview) =>
                    {
                        Text::new(crate::tools::VIRTIO_OFFER)
                            .shade(Shade::Muted)
                            .show(ui);
                        if Button::new("Use Virtio Devices").show(ui).clicked() {
                            pressed = Some("vm.use-virtio-devices");
                        }
                    }
                    Some("pending") => {
                        Text::new(crate::tools::VIRTIO_PENDING)
                            .shade(Shade::Muted)
                            .show(ui);
                    }
                    _ => {}
                }
            }
        }
        pressed
    }

    /// The Network panel: each adapter's network, state, addresses and forwards, with
    /// Copy buttons, Connect Now and Refresh. Returns text a Copy button asked for.
    /// While an adapter of the running VM waits for an address, it looks again every
    /// few seconds.
    fn network_panel(&mut self, ui: &mut Ui) -> Option<String> {
        let now = ui.input(|input| input.time);
        let bundle = self.current().map(|tab| tab.bundle.clone());
        if self.network.as_ref().map(|panel| &panel.bundle) != bundle.as_ref() {
            self.refresh_network();
        }
        let panel = self.network.as_mut()?;
        let read_at = *panel.read_at.get_or_insert(now);
        let waiting = panel.report.as_ref().is_ok_and(network::Report::waiting);
        if waiting {
            if now - read_at >= NETWORK_REFRESH {
                self.refresh_network();
                if let Some(panel) = &mut self.network {
                    panel.read_at = Some(now);
                }
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(NETWORK_REFRESH));
        }
        let panel = self.network.as_ref()?;
        let mut copy = None;
        look::section(ui, "Network");
        match &panel.report {
            Err(error) => {
                Text::new(error.clone()).shade(Shade::Muted).show(ui);
            }
            Ok(report) => {
                if report.adapters.is_empty() {
                    Text::new("No network adapters.")
                        .shade(Shade::Muted)
                        .show(ui);
                }
                for adapter in &report.adapters {
                    Text::new(format!("{}: {}", adapter.id, adapter.title))
                        .role(TypeRole::Label)
                        .show(ui);
                    if adapter.state == "stopped" {
                        Text::new("Addresses show while the VM runs.")
                            .shade(Shade::Faint)
                            .show(ui);
                    }
                    for found in &adapter.addresses {
                        Row::new().show(ui, |ui, _| {
                            Text::new(format!("{} (from {})", found.address, found.source))
                                .show(ui);
                            if Button::new("Copy").show(ui).clicked() {
                                copy = Some(found.address.clone());
                            }
                        });
                    }
                    for forward in &adapter.forwards {
                        Row::new().show(ui, |ui, _| {
                            Text::new(forward.text.clone()).show(ui);
                            if let Some(ssh) = &forward.ssh
                                && Button::new("Copy ssh command").show(ui).clicked()
                            {
                                copy = Some(ssh.clone());
                            }
                        });
                    }
                    if let Some(hint) = &adapter.hint {
                        Text::new(hint.clone()).shade(Shade::Muted).show(ui);
                    }
                }
            }
        }
        Row::new().wrap(true).show(ui, |ui, _| {
            for id in ["vm.connect", "edit.copy-ip"] {
                if menus::shown(&self.commands, id, self.preview) {
                    Button::command(id).show(ui);
                }
            }
            Button::new("Refresh").command("vm.addresses").show(ui);
        });
        copy
    }
}

/// Asks the picker for what a form's Browse button wants, when the window has one.
fn ask_picker(picker: &mut Option<Box<dyn PathPicker>>, browse: Option<crate::moves::Browse>) {
    if let (Some(picker), Some((purpose, title, pick))) = (picker, browse) {
        picker.ask(purpose, title, pick);
    }
}

/// Shows a move or interchange form again, as it was.
fn reopen_move_form(form: &mut Open) {
    match form {
        Open::MoveOut(form) => form.reopen(),
        Open::MoveIn(form) => form.reopen(),
        Open::ImportOvf(form) => form.reopen(),
        Open::Export(form) => form.reopen(),
        _ => {}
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
