//! The main window, drawn headless: what it shows with no backend, and Help › About.

use craft::ui::testing::Fixture;
use egui::Vec2;
use ui_egui::backend::Offline;
use ui_egui::{BuildInfo, Vmcraft};

const BUILD: BuildInfo = BuildInfo {
    commit: "1a2b3c4d5e6f",
    ..BuildInfo::UNKNOWN
};

fn window(about: bool) -> Fixture {
    let mut app = Vmcraft::new(Box::new(Offline), BUILD, false);
    if about {
        app.fire("help.about");
    }
    let mut fixture = Fixture::new(move |ui| app.ui(ui));
    fixture.room(Vec2::new(1200.0, 800.0)).idle(30);
    fixture
}

#[test]
fn the_window_shows_its_parts() {
    let fixture = window(false);
    for label in ["Home", "Library", "No VMs yet"] {
        assert!(fixture.by_label(label).is_some(), "{label}");
    }
    let status = format!("vmcraft {} (1a2b3c4d5e6f)", env!("CARGO_PKG_VERSION"));
    assert!(
        fixture.by_label(&status).is_some(),
        "the status bar shows the build"
    );
    assert!(fixture.by_label("System").is_none(), "About is closed");
}

#[test]
fn about_has_a_system_tab() {
    let fixture = window(true);
    assert!(fixture.by_label("System").is_some(), "the System tab");
}
