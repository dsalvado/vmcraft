//! Pictures of the window at 1400 x 900, rendered offscreen by craft's snapshot
//! renderer, to compare the layout with the mockup: the VM page, the VM menu open, Home,
//! and Settings on each of its pages. They are drawn in the window's own sizes
//! ([`Vmcraft::root_env`]). Ignored: it writes PNGs only when `VMCRAFT_SHOT_DIR` names a
//! folder, and it needs a wgpu adapter (a software one will do).
//!
//! ```sh
//! VMCRAFT_SHOT_DIR=/tmp/shots cargo test -p ui-egui --test layout_shots -- --ignored
//! ```
//!
//! `VMCRAFT_SHOT_ONLY=settings` takes only the pictures whose names hold it, and
//! `VMCRAFT_SHOT_HEIGHT=1600` draws a taller window, to see what scrolls below the fold.

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use craft::ui::testing::Fixture;
use craft::ui::testing::snapshot::{Renderer, layer_rects};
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

/// 1400 x 900, or as tall as `VMCRAFT_SHOT_HEIGHT` says.
fn room() -> Vec2 {
    let height = std::env::var("VMCRAFT_SHOT_HEIGHT")
        .ok()
        .and_then(|h| h.parse().ok())
        .unwrap_or(900.0);
    Vec2::new(1400.0, height)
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

struct Shots {
    dir: PathBuf,
    renderer: Renderer,
}

impl Shots {
    fn new() -> Option<Self> {
        let Some(dir) = std::env::var_os("VMCRAFT_SHOT_DIR") else {
            eprintln!("skipped: VMCRAFT_SHOT_DIR names no folder for the pictures");
            return None;
        };
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        Some(Self {
            dir,
            renderer: Renderer::new(),
        })
    }

    /// Draws `app` until it settles and saves the last frame as `name`.png.
    fn take(&mut self, app: &Rc<RefCell<Vmcraft>>, name: &str) {
        self.take_after(app, name, |_| {});
    }

    /// [`take`](Self::take), with `act` done on the settled window first (opening a menu).
    fn take_after(
        &mut self,
        app: &Rc<RefCell<Vmcraft>>,
        name: &str,
        act: impl FnOnce(&mut Fixture),
    ) {
        // VMCRAFT_SHOT_ONLY=settings takes only the pictures whose names hold it.
        if std::env::var("VMCRAFT_SHOT_ONLY").is_ok_and(|only| !name.contains(&only)) {
            return;
        }
        let input = app.borrow_mut().command_input();
        let shown = Rc::clone(app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        let root = app.borrow().root_env();
        fixture
            .root(root)
            .commands(input)
            .room(room())
            .record_paint()
            .idle(40);
        act(&mut fixture);
        fixture.idle(20);
        let layers: Vec<String> = layer_rects(fixture.ctx())
            .iter()
            .map(|r| {
                format!(
                    "{:.0} x {:.0} at {:.0},{:.0}",
                    r.width(),
                    r.height(),
                    r.min.x,
                    r.min.y
                )
            })
            .collect();
        let paint = fixture.take_paint().unwrap();
        let image = self.renderer.render(fixture.ctx(), paint).unwrap();
        self.renderer.finish();
        let path = self.dir.join(format!("{name}.png"));
        image.save(&path).unwrap();
        eprintln!("{name}: dialogs {layers:?}");
    }
}

fn pane(app: &Rc<RefCell<Vmcraft>>, page: usize, pane: Pane) {
    match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => {
            settings.page = page;
            settings.show_pane(pane);
        }
        other => panic!("Settings is open, not {other:?}"),
    }
}

#[test]
#[ignore = "writes pictures to VMCRAFT_SHOT_DIR"]
fn pictures_of_the_window() {
    let Some(mut shots) = Shots::new() else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let app = app(dir.path());
    shots.take(&app, "vm-page");
    shots.take_after(&app, "vm-menu", |fixture| {
        let menu = fixture.by_label("VM").expect("the VM menu");
        fixture.click(&menu).idle(10);
    });
    app.borrow_mut().fire("view.home");
    shots.take(&app, "home");
    app.borrow_mut().show_vm(0);
    app.borrow_mut().fire("vm.settings");
    for (name, page, which) in [
        ("settings-memory", HARDWARE, Pane::Memory),
        ("settings-processors", HARDWARE, Pane::Processors),
        ("settings-adapter", HARDWARE, Pane::Adapter(0)),
        ("settings-display", HARDWARE, Pane::Display),
        ("settings-usb", HARDWARE, Pane::Usb),
        ("settings-shares", OPTIONS, Pane::Shares),
        ("settings-general", OPTIONS, Pane::General),
        ("settings-power", OPTIONS, Pane::Power),
        ("settings-snapshots", OPTIONS, Pane::Snapshots),
        (
            "settings-resource-isolation",
            OPTIONS,
            Pane::ResourceIsolation,
        ),
        ("settings-guest-tools", OPTIONS, Pane::GuestTools),
        ("settings-autologin", OPTIONS, Pane::Autologin),
    ] {
        pane(&app, page, which);
        shots.take(&app, name);
    }
}
