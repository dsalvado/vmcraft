//! Install once, clone many (M5.8): a generalized Windows VM made a template, and its
//! linked clones' answered first start. Needs qemu-img, so the test is ignored by
//! default; QEMU and Windows themselves aren't needed (M5.9 runs a real install).

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;

use bundle::Bundle;
use engine::Engine;
use engine::commands::Registry;
use engine::host::{Host, Secrets};
use engine::windows_install as w;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn a_generalized_windows_template_gives_answered_clones() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    // Nothing of the user's: every file in the temporary folder.
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.settings = dir.path().join("settings.json");
    host.image_cache = dir.path().join("images");
    host.image_cache_default = dir.path().join("images");
    host.image_cache_chosen = false;
    host.vm_folder = dir.path().join("vms");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    assert!(host.qemu_img.is_some(), "qemu-img is installed");
    let registry = Registry::default();
    let mut engine = Engine::new(host);
    let run = |engine: &mut Engine, id: &str, arguments: Value| {
        registry.run(engine, id, &args(arguments)).unwrap()
    };

    let made = run(
        &mut engine,
        "vm.create",
        json!({"folder": dir.path(), "name": "Win Gold", "os": "windows-11",
               "iso": "/isos/win11.iso", "guest-user": "tester", "disk-gib": 1}),
    );
    let gold = Path::new(made["bundle"].as_str().unwrap()).to_path_buf();
    let bundle = Bundle::open(&gold).unwrap();
    // Installed, then generalized: sysprep ran and shut it down.
    w::record_outcome(&bundle, &w::Progress::Done).unwrap();
    bundle
        .write_generalize_state(
            &json!({"version": 1, "user": "tester", "existing_account": true,
                    "step": {"state": "running", "pid": 7}})
            .to_string(),
        )
        .unwrap();
    let status = run(&mut engine, "vm.install-status", json!({"bundle": gold}));
    assert_eq!(status["generalize"]["state"], "done", "{status}");
    assert_eq!(status["finished"], true, "the install was wrapped up");

    let template = run(&mut engine, "vm.make-template", json!({"bundle": gold}));
    assert_eq!(template["generalized"], true, "{template}");
    assert!(template.get("note").is_none());

    // Each linked clone gets its own answers: its name, the template's account.
    let gold_spec = Bundle::open(&gold).unwrap().spec().clone();
    let gold_password = w::password(&engine.host, &gold_spec).unwrap().unwrap();
    for name in ["Desk 1", "Desk 2"] {
        let cloned = run(
            &mut engine,
            "vm.clone",
            json!({"bundle": gold, "name": name, "linked": true}),
        );
        assert_eq!(cloned["first_start"]["user"], "tester", "{cloned}");
        let clone = Bundle::open(Path::new(cloned["bundle"].as_str().unwrap())).unwrap();
        let state = w::state(&clone).unwrap().unwrap();
        assert!(state.out_of_box && state.existing_account && state.first_boot_done);
        assert_eq!(
            w::password(&engine.host, clone.spec())
                .unwrap()
                .unwrap()
                .as_str(),
            gold_password.as_str()
        );
        let disk = w::answer_disk(&engine.host, &clone, &state).unwrap();
        let computer = format!(
            "<ComputerName>{}</ComputerName>",
            name.to_uppercase().replace(' ', "-")
        );
        assert!(
            disk.windows(computer.len())
                .any(|w| w == computer.as_bytes())
        );
        assert!(!disk.windows(9).any(|w| w == b"windowsPE"));
        // Its first start installs nothing: no edition is claimed for it.
        let status = run(
            &mut engine,
            "vm.install-status",
            json!({"bundle": cloned["bundle"]}),
        );
        assert_eq!(status["user"], "tester", "{status}");
        assert!(status.get("edition").is_none(), "{status}");
    }
    // The template stays generalized for the next clones.
    let gold_bundle = Bundle::open(&gold).unwrap();
    assert!(w::generalized(&gold_bundle).unwrap().is_some());
}
