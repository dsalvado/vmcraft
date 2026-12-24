//! The isolation interface (M8.11) over a real engine on a fake laptop-like host (4
//! cores of 2 threads, 2 MiB pages, no cache shares): the New VM wizard's Regular and
//! Isolated cards with what this computer gives, Settings › Resource isolation, and the
//! VM page's Isolation line with its link to that pane. Nothing on the host changes.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::fs;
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
use ui_egui::dialogs::Outcome;
use ui_egui::new_vm::{Mode, NewVmForm, Page};
use ui_egui::settings::{NetworkSettings, OPTIONS, Pane};
use ui_egui::{BuildInfo, Vmcraft};

struct Local(Engine, Registry);

impl Backend for Local {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.1.describe())
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        self.1
            .run(&mut self.0, id, arguments)
            .map_err(|e| e.to_string())
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

fn put(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A window over a diskless VM "Lab" with 2 processors on the fake laptop.
fn window(dir: &TempDir) -> Rc<RefCell<Vmcraft>> {
    let sysfs = dir.path().join("sys");
    put(&sysfs, "devices/system/cpu/online", "0-7\n");
    for t in 0..8u32 {
        let core = t % 4;
        put(
            &sysfs,
            &format!("devices/system/cpu/cpu{t}/topology/thread_siblings_list"),
            &format!("{core},{}\n", core + 4),
        );
    }
    let pool = "kernel/mm/hugepages/hugepages-2048kB";
    put(&sysfs, &format!("{pool}/nr_hugepages"), "0\n");
    put(&sysfs, &format!("{pool}/free_hugepages"), "0\n");
    let mut host = Host::empty(dir.path().join("run"));
    host.sysfs = sysfs;
    host.procfs = dir.path().join("proc");
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    host.logs = dir.path().join("logs");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    fs::create_dir_all(&host.runtime_root).unwrap();
    let mut local = Local(Engine::new(host), Registry::default());
    local
        .run(
            "vm.create",
            json!({"folder": dir.path(), "name": "Lab", "disk-gib": 0, "memory-mib": 256})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let app = Rc::new(RefCell::new(Vmcraft::new(
        Box::new(local),
        BuildInfo::UNKNOWN,
        false,
    )));
    app.borrow_mut().show_vm(0);
    app
}

fn spec(app: &Rc<RefCell<Vmcraft>>) -> Value {
    let bundle = app.borrow().context().bundle.unwrap();
    let text = fs::read_to_string(Path::new(&bundle).join("vm.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn shown(app: &Rc<RefCell<Vmcraft>>) -> Fixture {
    let input = app.borrow_mut().command_input();
    let shown = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture
        .commands(input)
        .room(Vec2::new(1400.0, 1600.0))
        .idle(20);
    fixture
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.by_label(words).is_some() || fixture.texts().iter().any(|t| t.text.contains(words))
}

fn wizard(app: &Rc<RefCell<Vmcraft>>, change: impl FnOnce(&mut NewVmForm)) -> NewVmForm {
    match app.borrow_mut().dialog() {
        Some(Open::NewVm(form)) => {
            change(form);
            form.as_ref().clone()
        }
        other => panic!("New Virtual Machine is open, not {other:?}"),
    }
}

fn act(
    app: &Rc<RefCell<Vmcraft>>,
    change: impl FnOnce(&mut NetworkSettings),
    act: impl FnOnce(&NetworkSettings) -> Result<Outcome, String>,
) {
    let answer = match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => {
            change(settings);
            act(settings)
        }
        other => panic!("Settings is open, not {other:?}"),
    };
    app.borrow_mut().answer_dialog(answer);
}

fn settings(app: &Rc<RefCell<Vmcraft>>) -> NetworkSettings {
    match app.borrow_mut().dialog() {
        Some(Open::Settings(settings)) => (**settings).clone(),
        other => panic!("Settings is open, not {other:?}"),
    }
}

#[test]
fn the_wizard_shows_both_cards_and_what_isolated_gets_here() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.create");
    // Custom's Resource Isolation page; Typical always makes a Regular VM.
    wizard(&app, |form| {
        form.mode = Mode::Custom;
        form.page = Page::Isolation;
    });
    let fixture = shown(&app);
    for words in [
        "Resource Isolation",
        "Regular",
        "Isolated",
        "Gains",
        "Costs",
    ] {
        assert!(shows(&fixture, words), "{words}: {:?}", fixture.texts());
    }
    assert!(
        !shows(&fixture, "What this computer gives it"),
        "only for Isolated"
    );
    drop(fixture);

    wizard(&app, |form| form.sharing = "isolated".into());
    let fixture = shown(&app);
    let form = wizard(&app, |_| {});
    let fit = form.fit.clone().expect("the backend was asked");
    assert_eq!(fit.preset, "partially-isolated", "{fit:?}");
    for words in [
        "Isolated (partially, here)",
        "What this computer gives it",
        "✓ Dedicated cores",
        "– Cache and memory bandwidth",
        "2 of 4 cores remain for this computer and other VMs",
    ] {
        assert!(shows(&fixture, words), "{words}: {:?}", fixture.texts());
    }
    // The cards side by side, nothing cut.
    let at = |words: &str| {
        fixture
            .texts()
            .iter()
            .find(|t| t.text == words)
            .unwrap_or_else(|| panic!("{words}"))
            .rect
    };
    let (regular, isolated) = (at("Regular"), at("Isolated (partially, here)"));
    assert!(
        (regular.top() - isolated.top()).abs() < 2.0,
        "{regular:?} {isolated:?}"
    );
    assert!(isolated.left() > regular.right());
    assert!(fixture.texts().iter().all(|t| !t.elided));
}

#[test]
fn resource_isolation_sets_the_weight_and_the_isolated_preset() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.settings");
    act(&app, |s| s.page = OPTIONS, |_| Err("nothing to run".into()));
    let listed: Vec<(String, String)> = settings(&app)
        .panes()
        .iter()
        .map(|(_, e)| (e.label.clone(), e.value.clone().unwrap_or_default()))
        .collect();
    assert!(
        listed.contains(&("Resource isolation".into(), "Regular".into())),
        "{listed:?}"
    );
    assert!(listed.iter().any(|(l, _)| l == "Guest isolation"), "kept");
    match app.borrow_mut().dialog() {
        Some(Open::Settings(s)) => s.show_pane(Pane::ResourceIsolation),
        other => panic!("Settings is open, not {other:?}"),
    }
    let fixture = shown(&app);
    for words in [
        "How it shares this computer",
        "Dedicated cores",
        "A core for QEMU's own work",
        "Memory near its cores",
        "Huge pages",
        "Cache and memory bandwidth",
        "CPU weight",
        "CPU limit (%)",
        "Allow (MiB)",
    ] {
        assert!(shows(&fixture, words), "{words}: {:?}", fixture.texts());
    }
    drop(fixture);
    // The cache share isn't on this computer: Isolated leaves it off.
    assert!(!settings(&app).isolation_wanted.cache_share);

    act(
        &app,
        |s| s.isolation_wanted.cpu_weight = "200".into(),
        NetworkSettings::set_isolation,
    );
    assert_eq!(spec(&app)["isolation"]["cpu_weight"], 200);

    act(
        &app,
        |s| s.isolation_wanted.preset = "isolated".into(),
        NetworkSettings::set_isolation,
    );
    let isolation = spec(&app)["isolation"].clone();
    assert_eq!(isolation["dedicated_cores"], true, "{isolation}");
    assert_eq!(isolation["huge_pages"], "2m", "{isolation}");
    assert!(isolation.get("cache_share").is_none(), "{isolation}");
    assert_eq!(isolation["cpu_weight"], 200, "the weight stays");
    let back = settings(&app);
    assert!(
        back.panes()
            .iter()
            .any(|(_, e)| e.label == "Resource isolation"
                && e.value.as_deref() == Some("Partially isolated")),
        "the list says what it is now"
    );
    assert!(!back.isolation_changed(), "nothing left to apply");

    // Back to Regular: the isolated settings are kept to come back to.
    act(
        &app,
        |s| s.isolation_wanted.preset = "regular".into(),
        NetworkSettings::set_isolation,
    );
    let isolation = spec(&app)["isolation"].clone();
    assert_eq!(isolation["saved"]["dedicated_cores"], true, "{isolation}");
}

#[test]
fn the_vm_page_says_its_isolation_and_opens_the_pane() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    let mut fixture = shown(&app);
    assert!(
        shows(
            &fixture,
            "Regular · shares processors and memory with other VMs."
        ),
        "{:?}",
        fixture.texts()
    );
    let link = fixture
        .by_label("Change isolation…")
        .expect("the Change isolation link");
    fixture.click(&link).idle(3);
    let open = settings(&app);
    assert_eq!(open.page, OPTIONS);
    assert_eq!(open.pane(), Some(Pane::ResourceIsolation));
}
