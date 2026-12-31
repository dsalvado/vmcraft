//! New Virtual Machine over a real engine: the form's defaults come from the host, a
//! request the engine refuses brings the form back as it was, and a made VM opens in
//! its tab.

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::rc::Rc;

use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::Engine;
use engine::commands::Registry;
use engine::host::Host;
use serde_json::{Map, Value};
use tempfile::TempDir;
use ui_egui::app::Open;
use ui_egui::backend::{Backend, PathPicker, Pick, PickFor};
use ui_egui::new_vm::{DiskChoice, Mode, NewVmForm, Page, Source, clean_path};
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

/// A window over an empty library; every file the engine keeps is in `dir`, and new
/// VMs go in `dir/run/vms` (the host's default folder there).
fn window(dir: &TempDir) -> Rc<RefCell<Vmcraft>> {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    Rc::new(RefCell::new(Vmcraft::new(
        Box::new(Local(Engine::new(host), Registry::default())),
        BuildInfo::UNKNOWN,
        false,
    )))
}

fn form(app: &Rc<RefCell<Vmcraft>>) -> NewVmForm {
    match app.borrow_mut().dialog() {
        Some(Open::NewVm(form)) => form.as_ref().clone(),
        other => panic!("New Virtual Machine is open, not {other:?}"),
    }
}

fn fill(app: &Rc<RefCell<Vmcraft>>, change: impl FnOnce(&mut NewVmForm)) {
    match app.borrow_mut().dialog() {
        Some(Open::NewVm(form)) => change(form),
        other => panic!("New Virtual Machine is open, not {other:?}"),
    }
}

/// Shows the window for a few frames, with every label in `labels` on screen.
fn shows(app: &Rc<RefCell<Vmcraft>>, labels: &[&str]) {
    let shown = Rc::clone(app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1200.0, 1600.0)).idle(30);
    for label in labels {
        assert!(fixture.by_label(label).is_some(), "{label} is shown");
    }
}

#[test]
fn a_vm_is_made_from_the_form() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.create");
    let opened = form(&app);
    assert_eq!(
        opened.folder,
        dir.path().join("run").join("vms").to_string_lossy()
    );
    assert!(!opened.cloud_init, "cloud-init is asked for, never assumed");
    assert!(
        opened.catalog.iter().any(|os| os.id == "debian-13"),
        "the catalog comes from the backend"
    );
    // This host has nothing installed: said on the first page.
    assert!(opened.host_notes().iter().any(|n| n.contains("swtpm")));
    shows(
        &app,
        &[
            "New Virtual Machine",
            "Typical (recommended)",
            "Custom (advanced)",
        ],
    );

    // Every page shows; Next moves on, and a page that isn't complete says why.
    fill(&app, |f| f.mode = Mode::Custom);
    for (page, labels) in [
        (
            Page::Install,
            &[
                "An installer disc image (ISO) on this computer",
                "A ready-made cloud image",
                "I'll install the operating system later",
            ][..],
        ),
        (
            Page::System,
            &["Windows", "Linux", "BSD", "Other", "Version"][..],
        ),
        (
            Page::Name,
            &["Virtual machine name", "Location", "Browse…"][..],
        ),
        (
            Page::Processors,
            &["Number of processors", "Cores per processor"][..],
        ),
        (Page::Memory, &["Memory for this VM (MiB)", "Memory"][..]),
        (Page::Isolation, &["Regular", "Isolated"][..]),
        (
            Page::Network,
            &[
                "Bridged",
                "NAT (recommended)",
                "Host-only",
                "Private",
                "No network connection",
            ][..],
        ),
        (
            Page::DiskType,
            &["VirtIO SCSI (recommended)", "VirtIO block", "NVMe", "SATA"][..],
        ),
        (
            Page::Disk,
            &[
                "Create a new virtual disk",
                "Use a copy of an existing disk image",
                "No disk",
            ][..],
        ),
        (
            Page::Capacity,
            &[
                "Maximum disk size (GiB)",
                "Allocate all of the disk's room now",
            ][..],
        ),
        (Page::Ready, &["Customize Hardware…"][..]),
    ] {
        fill(&app, |f| {
            f.mode = Mode::Custom;
            f.page = page;
        });
        shows(&app, labels);
    }

    // The Network page asks the app for this host's networks.
    assert!(form(&app).networks.is_some(), "network.list was read");

    // A catalog OS whose image isn't downloaded: the Operating System page reads the
    // progress through the app, and Finish says to download it first.
    fill(&app, |f| {
        f.source = Source::CloudImage;
        f.choose("debian-13");
        f.page = Page::System;
    });
    shows(&app, &["Version", "Download"]);
    assert_eq!(form(&app).download, None, "nothing is downloading");
    app.borrow_mut().accept_dialog();
    assert!(app.borrow().notes().iter().any(|n| n.contains("Download")));

    // A disk image that isn't there: refused, and the form comes back as it was.
    fill(&app, |f| {
        f.source = Source::Empty;
        f.choose("");
        f.name = "Cloud".into();
        f.disk = DiskChoice::Existing;
        f.disk_image = dir.path().join("missing.qcow2").to_string_lossy().into();
        f.cloud_init = true;
        f.guest_user = "tester".into();
    });
    app.borrow_mut().accept_dialog();
    let back = form(&app);
    assert_eq!(
        (back.name.as_str(), back.guest_user.as_str()),
        ("Cloud", "tester")
    );
    assert!(!app.borrow().notes().is_empty());

    // Without a disk, which needs no qemu-img: made, and shown in its tab.
    fill(&app, |f| {
        f.name = "Plain".into();
        f.source = Source::Installer;
        f.image = "/isos/live.iso".into();
        f.disk = DiskChoice::None;
    });
    app.borrow_mut().accept_dialog();
    let notes = app.borrow().notes().to_vec();
    assert!(app.borrow_mut().dialog().is_none(), "{notes:?}");
    let bundle = app.borrow().context().bundle.unwrap();
    assert!(bundle.starts_with(&*dir.path().join("run").join("vms").to_string_lossy()));
    assert!(
        !std::path::Path::new(&bundle).join("cloud-init").exists(),
        "no seed"
    );
}

#[test]
fn next_and_back_move_through_the_pages() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.create");
    let shown = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1200.0, 1600.0)).idle(10);
    assert!(
        fixture.by_label("Back").is_none(),
        "nothing before the first page"
    );
    let next = fixture.by_label("Next").unwrap();
    fixture.click(&next).idle(4);
    assert_eq!(form(&app).page, Page::Install);
    let back = fixture.by_label("Back").unwrap();
    fixture.click(&back).idle(4);
    assert_eq!(form(&app).page, Page::Welcome);

    // An incomplete page stays, saying why: an ISO without its path.
    fill(&app, |f| {
        f.choose("");
        f.source = Source::Installer;
    });
    // A second apart, so clicks on the same spot aren't a double click.
    fixture.advance(1.0).idle(4);
    let next = fixture.by_label("Next").unwrap();
    fixture.click(&next).idle(4);
    assert_eq!(form(&app).page, Page::Install);
    fixture.advance(1.0).idle(4);
    let next = fixture.by_label("Next").unwrap();
    fixture.click(&next).idle(4);
    assert_eq!(form(&app).page, Page::Install);
    // Said in a toast (each frame turns the window's notes into toasts).
    assert!(
        fixture
            .texts()
            .iter()
            .any(|t| t.text.contains("Give the ISO's path")),
        "the reason is shown"
    );
    let cancel = fixture.by_label("Cancel").unwrap();
    fixture.click(&cancel).idle(4);
    assert!(app.borrow_mut().dialog().is_none());
}

/// What the picker answers: what for, and a path, a cancel, or why no dialog showed.
type Answer = (PickFor, Result<Option<String>, String>);

/// A picker that records what it was asked and answers with what `answers` holds.
#[derive(Clone, Default)]
struct Picker {
    asked: Rc<RefCell<Vec<(PickFor, Pick)>>>,
    answers: Rc<RefCell<Vec<Answer>>>,
}

impl PathPicker for Picker {
    fn ask(&mut self, purpose: PickFor, _title: &str, pick: Pick) {
        self.asked.borrow_mut().push((purpose, pick));
    }
    fn poll(&mut self) -> Vec<Answer> {
        std::mem::take(&mut self.answers.borrow_mut())
    }
}

#[test]
fn browse_picks_the_iso_with_the_systems_dialog() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    let picker = Picker::default();
    let app = Rc::new(RefCell::new(
        Vmcraft::new(
            Box::new(Local(Engine::new(host), Registry::default())),
            BuildInfo::UNKNOWN,
            false,
        )
        .with_picker(Box::new(picker.clone())),
    ));
    app.borrow_mut().fire("vm.create");
    fill(&app, |f| {
        f.page = Page::Install;
        f.source = Source::Installer;
    });
    {
        let shown = Rc::clone(&app);
        let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
        fixture.room(Vec2::new(1200.0, 1600.0)).idle(30);
        assert!(
            fixture.by_label("ISO image").is_some(),
            "the field is labelled"
        );
        let browse = fixture.by_label("Browse…").expect("a Browse button");
        fixture.click(&browse);
    }
    let asked = picker.asked.borrow().clone();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].0, PickFor::WizardImage);
    assert!(
        matches!(asked[0].1, Pick::File { extensions, .. } if extensions.contains(&"iso")),
        "{asked:?}"
    );

    // The answer goes into the field, cleaned of what a file manager adds.
    picker.answers.borrow_mut().push((
        PickFor::WizardImage,
        Ok(Some("file:///home/me/My%20ISOs/alpine.iso".into())),
    ));
    shows(&app, &["ISO image"]);
    assert_eq!(form(&app).image, "/home/me/My ISOs/alpine.iso");

    // A cancel changes nothing.
    picker
        .answers
        .borrow_mut()
        .push((PickFor::WizardImage, Ok(None)));
    shows(&app, &["ISO image"]);
    assert_eq!(form(&app).image, "/home/me/My ISOs/alpine.iso");
}

#[test]
fn pasted_paths_are_cleaned_up() {
    for (pasted, path) in [
        ("  /isos/a.iso \n", "/isos/a.iso"),
        ("'/isos/my file.iso'", "/isos/my file.iso"),
        ("\"/isos/my file.iso\"", "/isos/my file.iso"),
        ("file:///isos/my%20file.iso", "/isos/my file.iso"),
        ("file://localhost/isos/a.iso", "/isos/a.iso"),
        ("file:///isos/%E2%9C%93.iso", "/isos/✓.iso"),
        // Bad escapes stay as they are; a bad decoding keeps the text.
        ("file:///isos/100%.iso", "/isos/100%.iso"),
        ("file:///isos/%FF.iso", "/isos/%FF.iso"),
        ("/plain/path.iso", "/plain/path.iso"),
        ("'", "'"),
        ("", ""),
    ] {
        assert_eq!(clean_path(pasted), path, "{pasted:?}");
    }
}

#[test]
fn customize_hardware_makes_the_vm_then_opens_its_settings() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.create");
    fill(&app, |f| {
        f.mode = Mode::Custom;
        f.source = Source::Installer;
        f.image = "/isos/live.iso".into();
        f.disk = DiskChoice::None;
        f.name = "Tuned".into();
        f.page = Page::Ready;
    });
    let shown = Rc::clone(&app);
    let mut fixture = Fixture::new(move |ui| shown.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1200.0, 1600.0)).idle(10);
    assert!(
        fixture.by_label("Finish").is_some(),
        "the last page finishes"
    );
    let customize = fixture.by_label("Customize Hardware…").unwrap();
    fixture.click(&customize).idle(6);
    let notes = app.borrow().notes().to_vec();
    assert!(
        matches!(app.borrow_mut().dialog(), Some(Open::Settings(_))),
        "{notes:?}"
    );
    let bundle = app.borrow().context().bundle.unwrap();
    assert!(bundle.ends_with("Tuned.vmcraft"), "{bundle}");
}

/// UI.18: Bridged on a computer with no bridged network asks for the adapter in the
/// wizard, and Finish makes the network, then the VM on it. The adapters are this
/// computer's own, read from sysfs (nothing on the host changes: the network is only
/// recorded in the test's folder).
#[test]
fn bridged_makes_its_network_on_the_adapter_chosen_in_the_wizard() {
    let dir = TempDir::new().unwrap();
    let app = window(&dir);
    app.borrow_mut().fire("vm.create");
    fill(&app, |f| {
        f.mode = Mode::Custom;
        f.source = Source::Installer;
        f.image = "/isos/live.iso".into();
        f.disk = DiskChoice::None;
        f.name = "Bridged".into();
        f.network_kind = "bridged".into();
        f.page = Page::Network;
    });
    // The page reads the networks, then the adapters.
    shows(&app, &[]);
    let shown = form(&app);
    assert!(
        shown.makes_bridge(),
        "no bridged network in the test's folder"
    );
    assert!(shown.adapters.is_some(), "the adapters were read");
    let Some(adapter) = shown.bridgeable().first().map(|a| a.name.clone()) else {
        eprintln!("skipping the rest: this computer has no adapter that can bridge");
        assert!(shown.check(Page::Network).is_err());
        return;
    };
    shows(&app, &["Bridge to"]);
    fill(&app, |f| {
        f.bridge_adapter = adapter.clone();
        f.page = Page::Ready;
    });
    let name = form(&app).new_bridge_name().unwrap();
    app.borrow_mut().accept_dialog();
    let notes = app.borrow().notes().to_vec();
    assert!(app.borrow_mut().dialog().is_none(), "{notes:?}");

    let networks = std::fs::read_to_string(dir.path().join("networks.json")).unwrap();
    assert!(
        networks.contains(&name) && networks.contains(&adapter),
        "{networks}"
    );
    let bundle = app.borrow().context().bundle.unwrap();
    let spec = std::fs::read_to_string(std::path::Path::new(&bundle).join("vm.json")).unwrap();
    assert!(spec.contains(&name), "the VM is on {name}: {spec}");
}

/// A stand-in for the network helper: its hello says protocol 9, and `forward.status`
/// finds no firewall in the way, so `host.setup-status` says shared NAT reaches out.
fn fake_helper(socket: &std::path::Path) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|read| read > 0) {
                let reply: &[u8] = if line.contains("forward.status") {
                    b"{\"status\":\"ok\",\"result\":{\"blocked_by\":[]}}\n"
                } else {
                    b"{\"status\":\"ok\",\"result\":{\"version\":\"0\",\"protocol\":9}}\n"
                };
                if stream.write_all(reply).is_err() {
                    break;
                }
                line.clear();
            }
        }
    });
}

#[test]
fn typical_puts_a_new_vm_on_the_shared_nat_network() {
    let dir = TempDir::new().unwrap();
    // What Set Up This Computer makes (UI.19), and a helper that answers.
    let mut host = Host::empty(dir.path().join("run"));
    host.networks = dir.path().join("networks.json");
    Registry::default()
        .run(&mut Engine::new(host), "network.make-defaults", &Map::new())
        .unwrap();
    fake_helper(&dir.path().join("netd.sock"));
    let app = window(&dir);
    app.borrow_mut().fire("vm.create");
    fill(&app, |f| {
        f.source = Source::Installer;
        f.image = "/isos/live.iso".into();
        f.disk = DiskChoice::None;
        f.name = "Shared".into();
        f.page = Page::Ready;
    });
    // The wizard reads the networks and the helper's state on its own.
    shows(&app, &[]);
    let shown = form(&app);
    assert_eq!(shown.shared_nat().as_deref(), Some("shared-nat"));
    assert!(
        shown
            .ready_rows()
            .contains(&("Network adapter", "NAT (shared-nat)".to_owned()))
    );
    app.borrow_mut().accept_dialog();
    let notes = app.borrow().notes().to_vec();
    assert!(app.borrow_mut().dialog().is_none(), "{notes:?}");
    let bundle = app.borrow().context().bundle.unwrap();
    let spec = std::fs::read_to_string(std::path::Path::new(&bundle).join("vm.json")).unwrap();
    assert!(
        spec.contains("\"shared-nat\""),
        "the VM is on shared-nat: {spec}"
    );
}
