//! The window's own sizes (UI.14) and its folder tabs (UI.15): library rows 19 pixels apart, menu rows 22, Settings'
//! lists 21, and nothing cut short by them: no text elided or clipped on Home, the VM
//! page, the VM menu and Settings, in a window tall enough that nothing scrolls.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::Engine;
use engine::commands::Registry;
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use ui_egui::app::Open;
use ui_egui::backend::Backend;
use ui_egui::settings::{HARDWARE, OPTIONS, Pane};
use ui_egui::{BuildInfo, Vmcraft};

struct Local {
    engine: Engine,
    registry: Registry,
}

impl Backend for Local {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.registry.describe())
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        self.registry
            .run(&mut self.engine, id, arguments)
            .map_err(|e| e.to_string())
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

fn app(dir: &Path) -> Rc<RefCell<Vmcraft>> {
    let mut host = Host::empty(dir.join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.join("library.json");
    host.networks = dir.join("networks.json");
    host.netd_socket = dir.join("netd.sock");
    host.secrets = Secrets::Folder(dir.join("secrets"));
    host.logs = dir.join("logs");
    host.qemu_img = Some("/bin/false".into());
    let mut local = Local {
        engine: Engine::new(host),
        registry: Registry::default(),
    };
    let args = json!({"folder": dir, "name": "Fedora Build Server", "disk-gib": 0, "memory-mib": 4096, "cpus": 2});
    local.run("vm.create", args.as_object().unwrap()).unwrap();
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(local),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    app
}

/// The window drawn in its own sizes, 1400 wide and tall enough that the VM page doesn't
/// scroll.
fn fixture(app: &Rc<RefCell<Vmcraft>>) -> Fixture {
    let input = app.borrow_mut().command_input();
    let root = app.borrow().root_env();
    let shown = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture
        .root(root)
        .commands(input)
        .room(Vec2::new(1400.0, 1600.0))
        .idle(20);
    fixture
}

/// Every text the last frame drew that the layout elided or its clip cut: `where` names
/// the view in the message.
fn assert_nothing_cut(fixture: &Fixture, view: &str) {
    let cut: Vec<String> = fixture
        .texts()
        .iter()
        .filter(|t| !t.text.trim().is_empty())
        // Text wholly outside its clip isn't drawn at all (a hidden page); text partly
        // outside it is cut.
        .filter(|t| {
            t.elided || (t.clip.intersects(t.rect) && !t.clip.expand(0.5).contains_rect(t.rect))
        })
        .map(|t| {
            format!(
                "{:?} at {:?} under {:?}, elided {}",
                t.text, t.rect, t.clip, t.elided
            )
        })
        .collect();
    assert!(cut.is_empty(), "{view}: {cut:#?}");
}

/// The distance between the tops of the rows labelled `first` and `second`.
fn gap(fixture: &Fixture, first: &str, second: &str) -> f32 {
    let top = |label: &str| {
        fixture
            .by_label(label)
            .unwrap_or_else(|| panic!("a row labelled {label}"))
            .rect
            .top()
    };
    top(second) - top(first)
}

#[test]
fn the_sizes_reach_the_window() {
    let dir = TempDir::new().unwrap();
    let app = app(dir.path());
    assert!(!app.borrow().root_env().sizes.is_empty());
    let fixture = fixture(&app);
    // The library: the host's row, then the VM's.
    assert_eq!(gap(&fixture, "This computer", "Fedora Build Server"), 19.0);
    assert_nothing_cut(&fixture, "the VM page");
}

#[test]
fn the_vm_menu_has_22_pixel_rows_and_nothing_cut() {
    let dir = TempDir::new().unwrap();
    let app = app(dir.path());
    let mut fixture = fixture(&app);
    let menu = fixture.by_label("VM").expect("the VM menu");
    fixture.click(&menu).idle(10);
    assert_eq!(gap(&fixture, "Power", "Removable Devices"), 22.0);
    assert_nothing_cut(&fixture, "the VM menu");
}

#[test]
fn home_has_nothing_cut() {
    let dir = TempDir::new().unwrap();
    let app = app(dir.path());
    app.borrow_mut().fire("view.home");
    let fixture = fixture(&app);
    assert_nothing_cut(&fixture, "Home");
}

#[test]
fn settings_lists_have_21_pixel_rows_and_nothing_cut() {
    let dir = TempDir::new().unwrap();
    let app = app(dir.path());
    app.borrow_mut().fire("vm.settings");
    for (view, page, pane, rows) in [
        ("Hardware", HARDWARE, Pane::Memory, ("Memory", "Processors")),
        ("Options", OPTIONS, Pane::General, ("General", "Power")),
    ] {
        match app.borrow_mut().dialog() {
            Some(Open::Settings(settings)) => {
                settings.page = page;
                settings.show_pane(pane);
            }
            other => panic!("Settings is open, not {other:?}"),
        }
        let fixture = fixture(&app);
        assert_eq!(gap(&fixture, rows.0, rows.1), 21.0, "{view}");
        assert_nothing_cut(&fixture, view);
    }
}

/// The fills of the rectangles the next frame paints.
fn fills(fixture: &mut Fixture) -> Vec<(egui::Rect, egui::Color32)> {
    fixture
        .frame_shapes()
        .into_iter()
        .filter_map(|shape| match shape {
            egui::Shape::Rect(rect) => Some((rect.rect, rect.fill)),
            _ => None,
        })
        .collect()
}

/// Where the strip drew the tab titled `title`: its title's text, above the page.
fn tab_title(fixture: &Fixture, title: &str) -> egui::Rect {
    fixture
        .texts()
        .iter()
        .find(|t| t.text == title && t.rect.top() < 70.0)
        .unwrap_or_else(|| panic!("the tab {title}: {:?}", fixture.texts()))
        .rect
}

/// Whether a rectangle of `fill` lies under the title `text`, behind it.
fn behind(painted: &[(egui::Rect, egui::Color32)], fill: egui::Color32, text: egui::Rect) -> bool {
    painted
        .iter()
        .any(|(rect, c)| *c == fill && rect.contains(text.center()))
}

/// Whether a thin rectangle of `fill` runs along the top of the tab titled at `text`.
fn bar_over(
    painted: &[(egui::Rect, egui::Color32)],
    fill: egui::Color32,
    text: egui::Rect,
) -> bool {
    painted.iter().any(|(rect, c)| {
        *c == fill
            && rect.height() <= 3.0
            && rect.bottom() <= text.top()
            && rect.top() >= text.top() - 16.0
            && rect.left() <= text.center().x
            && rect.right() >= text.center().x
    })
}

#[test]
fn the_tab_shown_is_marked_and_the_others_grey() {
    // UI.15: the tab shown carries the accent along its top; the others stand grey.
    let dir = TempDir::new().unwrap();
    let app = app(dir.path());
    let accent = ui_egui::look::theme::accent_solid().unwrap();
    let grey = ui_egui::look::tabs::IDLE;
    for (shown, other) in [
        ("Fedora Build Server", "Home"),
        ("Home", "Fedora Build Server"),
    ] {
        if shown == "Home" {
            app.borrow_mut().fire("view.home");
        }
        let mut drawn = fixture(&app);
        let (on, off) = (tab_title(&drawn, shown), tab_title(&drawn, other));
        let painted = fills(&mut drawn);
        assert!(
            bar_over(&painted, accent, on),
            "{shown}, shown, has the accent bar"
        );
        assert!(
            !bar_over(&painted, accent, off),
            "{other}, not shown, has none"
        );
        assert!(behind(&painted, grey, off), "{other}, not shown, is grey");
        assert!(!behind(&painted, grey, on), "{shown}, shown, isn't grey");
    }
}
