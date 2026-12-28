//! Running commands through the registry, as every front end does.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use engine::Engine;
use engine::commands::{Availability, CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

/// A made-up Windows setup code in the product key's shape.
const MADE_UP_CODE: &str = "ABCDE-FGHJK-LMNPQ-RSTVW-XYZ23";

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// An engine that knows a QEMU version but has no programs, so commands that only
/// write files can run anywhere.
fn offline_engine(dir: &TempDir) -> Engine {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    Engine::new(host)
}

fn create(registry: &Registry, engine: &mut Engine, dir: &TempDir, extra: Value) -> PathBuf {
    let mut arguments = args(json!({
        "folder": dir.path().to_str().unwrap(),
        "name": "Test VM",
        "disk-gib": 0,
    }));
    arguments.extend(args(extra));
    let created = registry.run(engine, "vm.create", &arguments).unwrap();
    PathBuf::from(created["bundle"].as_str().unwrap())
}

#[test]
fn create_writes_a_bundle_with_sensible_defaults() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(
        &registry,
        &mut engine,
        &dir,
        json!({"guest": "windows", "tpm": true,
        "firmware": "uefi-secure-boot", "iso": "/isos/win11.iso"}),
    );
    assert_eq!(bundle, dir.path().join("Test VM.vmcraft"));

    let info = registry
        .run(
            &mut engine,
            "vm.info",
            &args(json!({"bundle": bundle.to_str().unwrap()})),
        )
        .unwrap();
    let spec = &info["spec"];
    assert_eq!(info["running"], false);
    assert_eq!(spec["machine"], json!({"type": "q35", "version": "8.2"}));
    assert_eq!(spec["memory_mib"], 2048);
    assert_eq!(spec["cpu"], json!({"count": 2, "model": "host"}));
    assert_eq!(
        spec["firmware"],
        json!({"type": "uefi", "secure_boot": true})
    );
    assert_eq!(spec["tpm"], true);
    assert_eq!(spec["disks"], json!([]));
    assert_eq!(spec["cdroms"][0]["image"], "/isos/win11.iso");
    assert_eq!(
        spec["nics"][0]["model"], "e1000e",
        "Windows starts without virtio drivers"
    );
    assert!(
        spec["nics"][0]["mac"]
            .as_str()
            .unwrap()
            .starts_with("52:54:00:")
    );
}

#[test]
fn info_reports_each_disks_size() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let qemu_img = dir.path().join("qemu-img");
    std::fs::write(
        &qemu_img,
        "#!/bin/sh\nfor a; do file=$prev; prev=$a; done\n: > \"$file\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&qemu_img, std::fs::Permissions::from_mode(0o755)).unwrap();
    engine.host.qemu_img = Some(qemu_img);
    let made = registry
        .run(
            &mut engine,
            "vm.create",
            &args(json!({"folder": dir.path().to_str().unwrap(), "name": "Sized", "disk-gib": 32})),
        )
        .unwrap();
    let bundle = PathBuf::from(made["bundle"].as_str().unwrap());
    let info = |engine: &mut Engine| {
        registry
            .run(engine, "vm.info", &args(json!({"bundle": made["bundle"]})))
            .unwrap()
    };
    let disk = bundle.join("disks").join("disk0.qcow2");

    // A qcow2 disk: its size as the guest sees it, from the header.
    let mut header = vec![0_u8; 80];
    header[..4].copy_from_slice(b"QFI\xfb");
    header[4..8].copy_from_slice(&2_u32.to_be_bytes());
    header[24..32].copy_from_slice(&(32_u64 << 30).to_be_bytes());
    std::fs::write(&disk, &header).unwrap();
    assert_eq!(info(&mut engine)["disk_sizes"]["disk0"], 32_u64 << 30);

    // A raw disk: its length.
    std::fs::write(&disk, vec![0_u8; 4096]).unwrap();
    assert_eq!(info(&mut engine)["disk_sizes"]["disk0"], 4096);

    // A damaged or missing one: unknown, and the rest of the answer still comes.
    header[4..8].copy_from_slice(&9_u32.to_be_bytes());
    std::fs::write(&disk, &header).unwrap();
    assert_eq!(info(&mut engine)["disk_sizes"]["disk0"], Value::Null);
    std::fs::remove_file(&disk).unwrap();
    let answer = info(&mut engine);
    assert_eq!(answer["disk_sizes"]["disk0"], Value::Null);
    assert_eq!(answer["spec"]["name"], "Sized");
}

#[test]
fn readiness_lists_what_a_bare_computer_lacks_and_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    engine.host.vm_folder = dir.path().join("VMs");
    let said = registry
        .run(&mut engine, "host.readiness", &Map::new())
        .unwrap();
    // No QEMU, no KVM: not ready, and nothing was made.
    assert_eq!(said["ready"], false);
    assert!(!dir.path().join("VMs").exists());
    let items = said["items"].as_array().unwrap();
    let state = |id: &str| {
        items.iter().find(|item| item["id"] == id).unwrap()["state"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(state("qemu"), "missing");
    assert_eq!(state("qemu-img"), "missing");
    assert_eq!(state("kvm"), "missing");
    // The helper's socket is in the temp folder, so it can't answer: the setup fixes it.
    assert_eq!(state("network-helper"), "missing");
    assert!(
        said["setup_fixes"]
            .as_array()
            .unwrap()
            .contains(&json!("network-helper"))
    );
    for item in items {
        assert!(
            item["level"].is_string() && item["detail"].is_string(),
            "{item}"
        );
    }
    // The first-run screen: not seen yet, then seen, then asked for again.
    assert_eq!(said["first_run_done"], false);
    let mut done = |arguments: Value| {
        registry
            .run(&mut engine, "host.first-run-done", &args(arguments))
            .unwrap();
        registry
            .run(&mut engine, "host.readiness", &Map::new())
            .unwrap()["first_run_done"]
            .clone()
    };
    assert_eq!(done(json!({})), true);
    assert_eq!(done(json!({"done": false})), false);
}

#[test]
fn the_wizard_s_custom_choices_reach_the_spec() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    // A qemu-img that writes down what it was asked and makes the file.
    let qemu_img = dir.path().join("qemu-img");
    let asked = dir.path().join("asked");
    std::fs::write(
        &qemu_img,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\nfor a; do file=$prev; prev=$a; done\n: > \"$file\"\n",
            asked.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&qemu_img, std::fs::Permissions::from_mode(0o755)).unwrap();
    engine.host.qemu_img = Some(qemu_img);

    let bundle = create(
        &registry,
        &mut engine,
        &dir,
        json!({"disk-gib": 20, "cpus": 4, "cores-per-socket": 2, "disk-bus": "nvme",
               "allocate": true, "network": "disconnected"}),
    );
    let info = registry
        .run(
            &mut engine,
            "vm.info",
            &args(json!({"bundle": bundle.to_str().unwrap()})),
        )
        .unwrap();
    let spec = &info["spec"];
    assert_eq!(spec["cpu"]["count"], 4);
    assert_eq!(spec["cpu"]["cores_per_socket"], 2);
    assert_eq!(spec["disks"][0]["bus"], "nvme");
    assert_eq!(spec["nics"][0]["network"]["mode"], "disconnected", "{spec}");
    let asked = std::fs::read_to_string(&asked).unwrap();
    assert!(asked.contains("preallocation=falloc"), "{asked}");

    // Without allocate the disk grows as the guest fills it; NAT is the default.
    let mut arguments = args(
        json!({"folder": dir.path().to_str().unwrap(), "name": "Plain",
                                    "disk-gib": 20}),
    );
    let made = registry.run(&mut engine, "vm.create", &arguments).unwrap();
    let info = registry
        .run(
            &mut engine,
            "vm.info",
            &args(json!({"bundle": made["bundle"]})),
        )
        .unwrap();
    assert_eq!(info["spec"]["nics"][0]["network"]["mode"], "nat");
    assert_eq!(info["spec"]["disks"][0]["bus"], "virtio-scsi");

    // Cores that don't divide the processors, an unknown network, and allocating a
    // copied image are refused before anything is made.
    for (extra, name) in [
        (json!({"cpus": 3, "cores-per-socket": 2}), "Odd"),
        (json!({"network": "no-such-network"}), "Lost"),
        (
            json!({"allocate": true, "disk-image": "/images/cloud.qcow2"}),
            "Copied",
        ),
    ] {
        arguments = args(json!({"folder": dir.path().to_str().unwrap(), "name": name,
                                "disk-gib": 20}));
        arguments.extend(args(extra.clone()));
        assert!(
            registry.run(&mut engine, "vm.create", &arguments).is_err(),
            "{extra}"
        );
        assert!(
            !dir.path().join(format!("{name}.vmcraft")).exists(),
            "{extra}"
        );
    }
}

#[test]
fn windows_vms_get_virtio_devices_only_with_virtio_win() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    // A stand-in qemu-img that makes the file it is asked for.
    let qemu_img = dir.path().join("qemu-img");
    std::fs::write(
        &qemu_img,
        "#!/bin/sh\nfor a; do file=$prev; prev=$a; done\n: > \"$file\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&qemu_img, std::fs::Permissions::from_mode(0o755)).unwrap();
    engine.host.qemu_img = Some(qemu_img);
    let spec_of = |engine: &mut Engine, name: &str| {
        let made = registry
            .run(
                engine,
                "vm.create",
                &args(json!({"folder": dir.path().to_str().unwrap(), "name": name,
                             "guest": "windows", "disk-gib": 64})),
            )
            .unwrap();
        let info = registry
            .run(engine, "vm.info", &args(json!({"bundle": made["bundle"]})))
            .unwrap();
        (made, info["spec"].clone())
    };

    // Without virtio-win: devices Windows has drivers for, and why.
    let (made, spec) = spec_of(&mut engine, "Plain");
    assert_eq!(spec["disks"][0]["bus"], "sata", "{spec}");
    assert_eq!(spec["nics"][0]["model"], "e1000e");
    assert_eq!(spec.get("tools_at_start"), None, "written only when set");
    assert!(
        made["note"].as_str().unwrap().contains("no virtio-win"),
        "{made}"
    );

    // With it: virtio devices, and virtio-win in the tools drive at start.
    engine.host.virtio_win = Ok(engine::guest_tools::VirtioWin {
        path: dir.path().join("virtio-win.iso"),
        version: [0, 1, 285],
        installer: true,
    });
    let (made, spec) = spec_of(&mut engine, "Virtio");
    assert_eq!(spec["disks"][0]["bus"], "virtio-scsi", "{spec}");
    assert_eq!(spec["nics"][0]["model"], "virtio-net");
    assert_eq!(spec["tools_at_start"], true);
    assert_eq!(made.get("note"), None);

    // Other guests are as before, whatever the host has.
    let made = registry
        .run(
            &mut engine,
            "vm.create",
            &args(
                json!({"folder": dir.path().to_str().unwrap(), "name": "Linux",
                         "guest": "linux", "disk-gib": 8}),
            ),
        )
        .unwrap();
    let info = registry
        .run(
            &mut engine,
            "vm.info",
            &args(json!({"bundle": made["bundle"]})),
        )
        .unwrap();
    assert_eq!(info["spec"]["disks"][0]["bus"], "virtio-scsi");
    assert_eq!(info["spec"].get("tools_at_start"), None);
}

#[test]
fn virtio_devices_are_chosen_for_the_next_start() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let windows = create(&registry, &mut engine, &dir, json!({"guest": "windows"}));
    let vm = json!({"bundle": windows.to_str().unwrap()});
    let run = |engine: &mut Engine, arguments: Value| {
        registry.run(engine, "vm.use-virtio-devices", &args(arguments))
    };
    let spec = |engine: &mut Engine| {
        registry.run(engine, "vm.info", &args(vm.clone())).unwrap()["spec"].clone()
    };
    assert_eq!(
        run(&mut engine, vm.clone()).unwrap(),
        json!({"virtio_at_next_start": true})
    );
    let chosen = spec(&mut engine);
    assert_eq!(chosen["virtio_at_next_start"], true);
    assert_eq!(
        chosen["nics"][0]["model"], "e1000e",
        "not until the next start"
    );
    let mut back = vm.clone();
    back["on"] = json!(false);
    run(&mut engine, back).unwrap();
    assert_eq!(spec(&mut engine).get("virtio_at_next_start"), None);

    // A Linux VM has virtio devices already.
    let linux = create(
        &registry,
        &mut engine,
        &dir,
        json!({"guest": "linux", "name": "Linux"}),
    );
    let refused = run(&mut engine, json!({"bundle": linux.to_str().unwrap()})).unwrap_err();
    assert!(matches!(refused, CommandError::Disabled(_)), "{refused}");
}

#[test]
fn a_catalog_windows_vm_given_its_iso_installs_unattended() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let run = |engine: &mut Engine, extra: Value| {
        let mut arguments = args(json!({
            "folder": dir.path().to_str().unwrap(),
            "disk-gib": 0,
            "os": "windows-11",
        }));
        arguments.extend(args(extra));
        registry.run(engine, "vm.create", &arguments)
    };

    // No keyring: nothing is left behind, and the reason is given.
    let failed = run(
        &mut engine,
        json!({"name": "NoKeyring", "iso": "/isos/win11.iso"}),
    )
    .unwrap_err();
    assert!(matches!(failed, CommandError::Failed(_)));
    assert!(!dir.path().join("NoKeyring").exists());

    engine.host.secrets = engine::host::Secrets::Folder(dir.path().join("secrets"));
    let made = run(
        &mut engine,
        json!({"name": "Win", "iso": "/isos/win11.iso", "guest-user": "tester",
               "edition": "Windows 11 Enterprise"}),
    )
    .unwrap();
    assert_eq!(
        made["unattended"],
        json!({"user": "tester", "edition": "Windows 11 Enterprise",
               "password": "in your keyring"})
    );
    let bundle =
        bundle::Bundle::open(std::path::Path::new(made["bundle"].as_str().unwrap())).unwrap();
    let state = engine::windows_install::state(&bundle).unwrap().unwrap();
    assert_eq!(state.user, "tester");
    assert!(!state.first_boot_done);

    // Its status and password, then its end: off, so it is wrapped up at once.
    let mut on_bundle = |name: &str| {
        let arguments = args(json!({"bundle": made["bundle"]}));
        registry.run(&mut engine, name, &arguments)
    };
    let status = on_bundle("vm.install-status").unwrap();
    assert_eq!(status["state"], "not-started");
    assert_eq!(status["finished"], false);
    let password = on_bundle("vm.password").unwrap();
    assert_eq!(password["user"], "tester");
    assert_eq!(password["password"].as_str().unwrap().len(), 20);
    engine::windows_install::first_boot_done(&bundle).unwrap();
    assert_eq!(on_bundle("vm.install-status").unwrap()["state"], "stopped");
    engine::windows_install::record_outcome(
        &bundle,
        &engine::windows_install::Progress::Failed("the guest tools installer said 1603".into()),
    )
    .unwrap();
    let status = on_bundle("vm.install-status").unwrap();
    assert_eq!(
        (&status["state"], &status["finished"]),
        (&json!("failed"), &json!(true))
    );
    assert_eq!(status["why"], "the guest tools installer said 1603");
    let spec = on_bundle("vm.info").unwrap()["spec"].clone();
    assert!(spec["cdroms"][0].get("image").is_none(), "{spec}");

    // The user's own password is kept instead of a new one.
    let own = run(
        &mut engine,
        json!({"name": "Own", "iso": "/isos/win11.iso", "password": "My own pass 1!"}),
    )
    .unwrap();
    let shown = registry
        .run(
            &mut engine,
            "vm.password",
            &args(json!({"bundle": own["bundle"]})),
        )
        .unwrap();
    assert_eq!(shown["password"], "My own pass 1!");

    // Microsoft's evaluation media: recorded, and the answers give no product key.
    let eval = run(
        &mut engine,
        json!({"name": "Eval", "iso": "/isos/eval.iso", "evaluation": true}),
    )
    .unwrap();
    let eval =
        bundle::Bundle::open(std::path::Path::new(eval["bundle"].as_str().unwrap())).unwrap();
    let state = engine::windows_install::state(&eval).unwrap().unwrap();
    assert!(state.evaluation && !state.product_key);
    let disk = engine::windows_install::answer_disk(&engine.host, &eval, &state).unwrap();
    assert!(!disk.windows(12).any(|w| w == b"<ProductKey>"));
    assert!(disk.windows(9).any(|w| w == b"AcceptEul"));
    let both = run(
        &mut engine,
        json!({"name": "Both", "iso": "/isos/eval.iso", "evaluation": true,
               "product-key": MADE_UP_CODE}),
    )
    .unwrap_err();
    assert!(both.to_string().contains("not both"), "{both}");
    assert!(!dir.path().join("Both").exists());

    // Turned off, or no iso: no install. Its options alone are refused.
    let plain = run(
        &mut engine,
        json!({"name": "Plain", "iso": "/isos/win11.iso", "unattended": false}),
    )
    .unwrap();
    assert!(plain.get("unattended").is_none());
    let no_iso = run(&mut engine, json!({"name": "NoIso"})).unwrap();
    assert!(no_iso.get("unattended").is_none());
    for refused in [
        json!({"name": "A", "edition": "Windows 11 Pro"}),
        json!({"name": "B", "unattended": true}),
        json!({"name": "C", "iso": "/isos/win11.iso", "guest-user": "bad name!"}),
        json!({"name": "D", "os": "debian-13", "iso": "/isos/d.iso", "unattended": true}),
        json!({"name": "E", "password": "x"}),
    ] {
        assert!(run(&mut engine, refused.clone()).is_err(), "{refused}");
    }
}

#[test]
fn an_os_from_the_catalog_fills_what_isnt_given() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let listed = registry
        .run(&mut engine, "catalog.list", &Map::new())
        .unwrap();
    let oses = listed["oses"].as_array().unwrap();
    assert!(oses.iter().any(|os| os["id"] == "windows-11"));

    let spec_of = |engine: &mut Engine, bundle: &PathBuf| {
        registry
            .run(engine, "vm.info", &args(json!({"bundle": bundle})))
            .unwrap()["spec"]
            .clone()
    };
    // The catalog's defaults, but the disk size given (no qemu-img here).
    let windows = create(
        &registry,
        &mut engine,
        &dir,
        json!({"name": "Win", "os": "windows-11", "memory-mib": 6144}),
    );
    let spec = spec_of(&mut engine, &windows);
    assert_eq!(
        spec["guest"],
        json!({"family": "windows", "variant": "windows-11"})
    );
    assert_eq!(spec["cpu"]["count"], 4);
    assert_eq!(spec["memory_mib"], 6144, "given, so kept");
    assert_eq!(spec["tpm"], true);
    assert_eq!(
        spec["firmware"],
        json!({"type": "uefi", "secure_boot": true})
    );
    assert_eq!(spec["disks"], json!([]), "disk-gib 0 was given");

    // A Linux entry from a live ISO (from its cloud image, it needs downloading first;
    // tests/cloud_init.rs covers that): its own defaults.
    let debian = create(
        &registry,
        &mut engine,
        &dir,
        json!({"name": "Deb", "os": "debian-13", "iso": "/isos/debian-live.iso"}),
    );
    let spec = spec_of(&mut engine, &debian);
    assert_eq!(
        spec["guest"],
        json!({"family": "linux", "variant": "debian-13"})
    );
    assert_eq!(spec["memory_mib"], 2048);
    assert_eq!(spec["tpm"], false);

    let refused = registry
        .run(
            &mut engine,
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "X", "os": "windows-95"})),
        )
        .unwrap_err();
    assert!(
        matches!(&refused, CommandError::BadArguments(problems) if problems[0].contains("catalog")),
        "{refused:?}"
    );
    assert!(!dir.path().join("X.vmcraft").exists());
}

#[test]
fn two_vms_get_different_ids_and_macs() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let a = create(&registry, &mut engine, &dir, json!({"name": "A"}));
    let b = create(&registry, &mut engine, &dir, json!({"name": "B"}));
    let spec = |path: &PathBuf| {
        let mut engine = Engine::for_tests();
        registry
            .run(
                &mut engine,
                "vm.info",
                &args(json!({"bundle": path.to_str().unwrap()})),
            )
            .unwrap()["spec"]
            .clone()
    };
    let (a, b) = (spec(&a), spec(&b));
    assert_ne!(a["id"], b["id"]);
    assert_ne!(a["nics"][0]["mac"], b["nics"][0]["mac"]);
}

#[test]
fn create_needs_qemu_and_leaves_nothing_when_it_fails() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = Engine::new(Host::empty(dir.path().join("run")));
    let result = registry.run(
        &mut engine,
        "vm.create",
        &args(json!({"folder": dir.path().to_str().unwrap(), "name": "X"})),
    );
    assert_eq!(
        result,
        Err(CommandError::Failed("QEMU is not installed".into()))
    );

    // QEMU known, but no qemu-img to make the disk: the half-made bundle is removed.
    let mut engine = offline_engine(&dir);
    let result = registry.run(
        &mut engine,
        "vm.create",
        &args(json!({"folder": dir.path().to_str().unwrap(), "name": "X", "disk-gib": 1})),
    );
    assert_eq!(
        result,
        Err(CommandError::Failed("qemu-img is not installed".into()))
    );
    assert!(!dir.path().join("X.vmcraft").exists());
}

#[test]
fn arguments_are_checked_before_anything_runs() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let result = registry.run(
        &mut engine,
        "vm.create",
        &args(
            json!({"folder": "relative", "memory-mib": 1, "firmware": "coreboot", "extra": true}),
        ),
    );
    let Err(CommandError::BadArguments(problems)) = result else {
        panic!("expected argument problems, got {result:?}");
    };
    assert_eq!(problems.len(), 5, "{problems:?}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn stopped_vms_can_be_checked_but_not_powered_off() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let arguments = args(json!({"bundle": bundle.to_str().unwrap()}));

    assert_eq!(
        registry.run(&mut engine, "vm.status", &arguments).unwrap(),
        json!({"state": "stopped", "running": false})
    );
    assert_eq!(
        registry.run(&mut engine, "vm.verify", &arguments).unwrap(),
        json!({"files": ["vm.json"], "snapshots": 0})
    );
    assert_eq!(
        registry.availability(&engine, "vm.power-on", &arguments),
        Availability::Enabled
    );
    for id in ["vm.power-off", "vm.shut-down", "vm.restart"] {
        assert_eq!(
            registry.availability(&engine, id, &arguments),
            Availability::Disabled("The VM is not running.".into())
        );
        assert_eq!(
            registry.run(&mut engine, id, &arguments),
            Err(CommandError::Disabled("The VM is not running.".into()))
        );
    }
}

#[test]
fn import_copies_a_bundle() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let source = create(&registry, &mut engine, &dir, json!({}));
    let destination = dir.path().join("elsewhere");
    std::fs::create_dir(&destination).unwrap();
    let imported = registry
        .run(
            &mut engine,
            "vm.import",
            &args(json!({"source": source.to_str().unwrap(), "destination": destination.to_str().unwrap()})),
        )
        .unwrap();
    assert_eq!(
        imported["bundle"],
        json!(destination.join("Test VM.vmcraft"))
    );
}

#[test]
fn release_verify_refuses_files_not_signed_by_the_release_key() {
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../release-verify/tests/data");
    let registry = Registry::default();
    let mut engine = Engine::for_tests();
    let result = registry.run(
        &mut engine,
        "release.verify",
        &args(json!({
            "file": format!("{data}/hello.txt"),
            "sums": format!("{data}/SHA256SUMS"),
            "signature": format!("{data}/SHA256SUMS.sig"),
        })),
    );
    // Those files were signed with a throwaway test key, not the release key.
    assert!(
        matches!(&result, Err(CommandError::Failed(m)) if m.contains("signature does not match")),
        "{result:?}"
    );
}

#[test]
fn host_info_reports_whats_missing() {
    let registry = Registry::default();
    let mut engine = Engine::for_tests();
    let info = registry.run(&mut engine, "host.info", &Map::new()).unwrap();
    assert_eq!(info["qemu_x86_64"], Value::Null);
    assert_eq!(info["kvm"], false);
    assert_eq!(info["running_vms"], 0);
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_vm_runs_from_creation_to_power_off_through_commands() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    let mut engine = Engine::new(host);
    let bundle = create(
        &registry,
        &mut engine,
        &dir,
        json!({"disk-gib": 1, "memory-mib": 256, "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"}),
    );
    let arguments = args(json!({"bundle": bundle.to_str().unwrap()}));

    registry
        .run(&mut engine, "vm.power-on", &arguments)
        .unwrap();
    assert_eq!(engine.running_count(), 1);
    assert_eq!(
        registry.availability(&engine, "vm.power-on", &arguments),
        Availability::Disabled("The VM is already running.".into())
    );
    let status = registry.run(&mut engine, "vm.status", &arguments).unwrap();
    assert_eq!(
        status,
        json!({"state": "running", "running": true, "guest_agent": false,
                "clipboard": info_clipboard_on(&registry, &mut engine, &arguments),
                "clipboard_agent": false, "tools": "missing"})
    );
    assert_eq!(
        registry.availability(&engine, "vm.snapshot", &arguments),
        Availability::Enabled
    );

    // Another process (here, another engine) sees it running but can't control it.
    let mut other = Engine::new(Host::empty(dir.path().join("run")));
    assert_eq!(
        registry.run(&mut other, "vm.status", &arguments).unwrap(),
        json!({"state": "elsewhere", "running": true})
    );
    for id in ["vm.power-on", "vm.power-off"] {
        assert!(matches!(
            registry.availability(&other, id, &arguments),
            Availability::Disabled(reason) if reason.contains("another vmcraft process")
        ));
    }

    registry
        .run(&mut engine, "vm.shut-down", &arguments)
        .unwrap();
    registry
        .run(&mut engine, "vm.power-off", &arguments)
        .unwrap();
    assert_eq!(engine.running_count(), 0);
    assert_eq!(
        registry.run(&mut engine, "vm.status", &arguments).unwrap()["state"],
        "stopped"
    );
    // A snapshot, then the VM starts again on its new overlay.
    let taken = registry
        .run(&mut engine, "vm.snapshot", &arguments)
        .unwrap();
    assert_eq!(taken["snapshot"]["name"], "Snapshot 1");
    registry
        .run(&mut engine, "vm.power-on", &arguments)
        .unwrap();
    registry
        .run(&mut engine, "vm.power-off", &arguments)
        .unwrap();
}

#[test]
fn the_library_keeps_the_vms_made_and_opened() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let list = |engine: &mut Engine| {
        registry.run(engine, "library.list", &Map::new()).unwrap()["vms"].clone()
    };
    assert_eq!(list(&mut engine), json!([]));

    // Made VMs join the library.
    let a = create(&registry, &mut engine, &dir, json!({"name": "A"}));
    let vms = list(&mut engine);
    assert_eq!(vms.as_array().unwrap().len(), 1);
    assert_eq!(vms[0]["name"], "A");
    assert_eq!(
        (vms[0]["present"].as_bool(), vms[0]["running"].as_bool()),
        (Some(true), Some(false))
    );

    // Opening it again, by another spelling of its path, adds nothing.
    let other_spelling = dir.path().join(".").join("A.vmcraft");
    let opened = registry
        .run(
            &mut engine,
            "vm.open",
            &args(json!({"bundle": other_spelling})),
        )
        .unwrap();
    assert_eq!(opened["added"], false);
    assert_eq!(opened["name"], "A");
    assert_eq!(list(&mut engine).as_array().unwrap().len(), 1);

    // Removed, it can be opened back; the files never move.
    registry
        .run(&mut engine, "library.remove", &args(json!({"bundle": a})))
        .unwrap();
    assert_eq!(list(&mut engine), json!([]));
    assert!(a.is_dir(), "the bundle is still there");
    assert_eq!(
        registry.run(&mut engine, "library.remove", &args(json!({"bundle": a}))),
        Err(CommandError::Disabled(
            "That VM is not in the library.".into()
        ))
    );
    let opened = registry
        .run(&mut engine, "vm.open", &args(json!({"bundle": a})))
        .unwrap();
    assert_eq!(opened["added"], true);

    // A bundle that went away stays listed, marked missing.
    std::fs::remove_dir_all(&a).unwrap();
    let vms = list(&mut engine);
    assert_eq!(vms[0]["present"], false);
    assert_eq!(vms[0]["name"], "A", "the name kept in the library");
}

#[test]
fn only_real_bundles_can_be_opened() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let empty = dir.path().join("Empty.vmcraft");
    std::fs::create_dir(&empty).unwrap();
    for bundle in [empty, dir.path().join("Missing.vmcraft")] {
        let result = registry.run(&mut engine, "vm.open", &args(json!({"bundle": bundle})));
        assert!(matches!(result, Err(CommandError::Failed(_))), "{result:?}");
    }
    let relative = registry.run(
        &mut engine,
        "vm.open",
        &args(json!({"bundle": "A.vmcraft"})),
    );
    assert!(matches!(relative, Err(CommandError::BadArguments(_))));
    assert_eq!(
        registry
            .run(&mut engine, "library.list", &Map::new())
            .unwrap()["vms"],
        json!([])
    );
}

#[test]
fn an_unreadable_library_fails_open_but_not_create() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    std::fs::create_dir_all(dir.path().join("run")).unwrap();
    std::fs::write(&engine.host.library, "not json").unwrap();
    let created = registry
        .run(
            &mut engine,
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "A", "disk-gib": 0})),
        )
        .unwrap();
    assert_eq!(created["in_library"], false, "the VM is made anyway");
    assert!(
        created["library_error"]
            .as_str()
            .unwrap()
            .contains("left as it is")
    );
    let opened = registry.run(
        &mut engine,
        "vm.open",
        &args(json!({"bundle": created["bundle"]})),
    );
    assert!(matches!(opened, Err(CommandError::Failed(_))));
    assert_eq!(
        std::fs::read_to_string(&engine.host.library).unwrap(),
        "not json"
    );
}

#[test]
fn clipboard_sharing_is_asked_for_where_it_stops_memory_being_saved() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let arguments = args(json!({"bundle": bundle.to_str().unwrap()}));
    let info = registry.run(&mut engine, "vm.info", &arguments).unwrap();
    assert_eq!(info["spec"]["machine"]["version"], "8.2");
    assert_eq!(
        info["clipboard"],
        json!({"on": false, "always": false, "blocks_saving": false})
    );
    let on = args(json!({"bundle": bundle.to_str().unwrap(), "on": true}));
    assert_eq!(
        registry.run(&mut engine, "vm.clipboard", &on).unwrap(),
        json!({"on": true, "always": false, "blocks_saving": true})
    );
    let opened = bundle::Bundle::open(&bundle).unwrap();
    assert!(opened.spec().clipboard);
    let why = engine::snapshot::memory_blocker(opened.spec(), Some((8, 2))).unwrap();
    assert!(why.contains("Clipboard sharing is on"), "{why}");
    let off = args(json!({"bundle": bundle.to_str().unwrap(), "on": false}));
    registry.run(&mut engine, "vm.clipboard", &off).unwrap();
    let opened = bundle::Bundle::open(&bundle).unwrap();
    assert!(!opened.spec().clipboard);
    assert_eq!(
        engine::snapshot::memory_blocker(opened.spec(), Some((8, 2))),
        None
    );

    // Machine version 10.1 always shares it, and still saves memory.
    let newer = TempDir::new().unwrap();
    let mut host = Host::empty(newer.path().join("run"));
    host.qemu_version = Some((10, 1));
    let mut engine = Engine::new(host);
    let bundle = create(&registry, &mut engine, &newer, json!({}));
    let info = registry
        .run(
            &mut engine,
            "vm.info",
            &args(json!({"bundle": bundle.to_str().unwrap()})),
        )
        .unwrap();
    assert_eq!(
        info["clipboard"],
        json!({"on": true, "always": true, "blocks_saving": false})
    );
    let off = args(json!({"bundle": bundle.to_str().unwrap(), "on": false}));
    assert!(matches!(
        registry.run(&mut engine, "vm.clipboard", &off),
        Err(CommandError::Disabled(why)) if why.contains("always shares")
    ));
}

/// Whether the VM has clipboard sharing, as `vm.info` says (it follows the machine
/// version, so the host's QEMU).
fn info_clipboard_on(
    registry: &Registry,
    engine: &mut Engine,
    arguments: &Map<String, Value>,
) -> bool {
    registry.run(engine, "vm.info", arguments).unwrap()["clipboard"]["on"]
        .as_bool()
        .unwrap()
}

#[test]
fn the_microphone_is_off_until_turned_on() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let arguments = args(json!({"bundle": bundle.to_str().unwrap()}));
    let info = registry.run(&mut engine, "vm.info", &arguments).unwrap();
    assert_eq!(
        info["sound"],
        json!({"output": "none", "microphone": false,
               "output_device": null, "input_device": null})
    );
    assert_eq!(
        info["spec"].get("microphone"),
        None,
        "unset fields stay out"
    );
    let on = args(json!({"bundle": bundle.to_str().unwrap(), "on": true}));
    assert_eq!(
        registry.run(&mut engine, "vm.microphone", &on).unwrap(),
        json!({"microphone": true})
    );
    let info = registry.run(&mut engine, "vm.info", &arguments).unwrap();
    assert_eq!(info["sound"]["microphone"], true);
    assert_eq!(info["spec"]["microphone"], true);
}

#[test]
fn displays_are_set_where_the_display_device_has_heads() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let linux = create(&registry, &mut engine, &dir, json!({"name": "Linux"}));
    let arguments = args(json!({"bundle": linux.to_str().unwrap()}));
    let info = registry.run(&mut engine, "vm.info", &arguments).unwrap();
    assert_eq!(
        info["display"],
        json!({"heads": 1, "multihead": true, "max": 4,
            "graphics_3d": {"on": false, "guest_can": true, "why_not": "QEMU isn't installed."}})
    );
    let three = args(json!({"bundle": linux.to_str().unwrap(), "count": 3}));
    assert_eq!(
        registry.run(&mut engine, "vm.displays", &three).unwrap(),
        json!({"displays": 3})
    );
    let info = registry.run(&mut engine, "vm.info", &arguments).unwrap();
    assert_eq!(info["display"]["heads"], 3);
    assert_eq!(info["spec"]["displays"], 3);
    let five = args(json!({"bundle": linux.to_str().unwrap(), "count": 5}));
    assert!(registry.run(&mut engine, "vm.displays", &five).is_err());

    // Windows has the standard VGA: one head.
    let windows = create(
        &registry,
        &mut engine,
        &dir,
        json!({"name": "Windows", "guest": "windows"}),
    );
    let two = args(json!({"bundle": windows.to_str().unwrap(), "count": 2}));
    let refused = registry
        .run(&mut engine, "vm.displays", &two)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("standard VGA"), "{refused}");
    let one = args(json!({"bundle": windows.to_str().unwrap(), "count": 1}));
    registry.run(&mut engine, "vm.displays", &one).unwrap();
    let info = registry
        .run(
            &mut engine,
            "vm.info",
            &args(json!({"bundle": windows.to_str().unwrap()})),
        )
        .unwrap();
    assert_eq!(
        info["display"],
        json!({"heads": 1, "multihead": false, "max": 4,
            "graphics_3d": {"on": false, "guest_can": false, "why_not": "QEMU isn't installed."}})
    );
}

#[test]
fn graphics_3d_are_for_linux_guests_and_stop_memory_from_being_saved() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let linux = create(&registry, &mut engine, &dir, json!({"name": "Linux"}));
    let on = args(json!({"bundle": linux.to_str().unwrap(), "on": true}));
    assert_eq!(
        registry.run(&mut engine, "vm.graphics-3d", &on).unwrap(),
        json!({"graphics_3d": true})
    );
    let blocker = || {
        engine::snapshot::memory_blocker(
            bundle::Bundle::open(&linux).unwrap().spec(),
            Some((11, 2)),
        )
    };
    assert!(blocker().unwrap().contains("3D graphics"));
    let off = args(json!({"bundle": linux.to_str().unwrap(), "on": false}));
    registry.run(&mut engine, "vm.graphics-3d", &off).unwrap();
    assert!(blocker().is_none_or(|why| !why.contains("3D")));

    let windows = create(
        &registry,
        &mut engine,
        &dir,
        json!({"name": "Windows", "guest": "windows"}),
    );
    let on = args(json!({"bundle": windows.to_str().unwrap(), "on": true}));
    let refused = registry
        .run(&mut engine, "vm.graphics-3d", &on)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("Linux guest"), "{refused}");
}

#[test]
fn a_stopped_vms_tools_are_unknown_and_status_doesnt_say() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let linux = create(&registry, &mut engine, &dir, json!({"name": "Linux"}));
    let vm = args(json!({"bundle": linux.to_str().unwrap()}));
    let said = registry.run(&mut engine, "vm.tools", &vm).unwrap();
    assert_eq!(
        said,
        json!({"state": "unknown", "why": "The VM is not running."})
    );
    let refresh = args(json!({"bundle": linux.to_str().unwrap(), "refresh": true}));
    assert_eq!(
        registry.run(&mut engine, "vm.tools", &refresh).unwrap(),
        said
    );
    let status = registry.run(&mut engine, "vm.status", &vm).unwrap();
    assert!(status.get("tools").is_none(), "{status}");
}

#[test]
fn files_go_into_a_running_vm_only_and_unknown_copies_cant_be_stopped() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let linux = create(&registry, &mut engine, &dir, json!({"name": "Linux"}));
    let bundle = linux.to_str().unwrap();
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "hello").unwrap();

    let drop = args(json!({"bundle": bundle, "file": file.to_str().unwrap()}));
    let refused = registry
        .run(&mut engine, "vm.drop-file", &drop)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("not running"), "{refused}");
    let escaping = args(json!({"bundle": bundle, "file": file.to_str().unwrap(),
                               "folder": "/tmp/../etc"}));
    assert!(
        registry
            .run(&mut engine, "vm.drop-file", &escaping)
            .is_err()
    );

    let listed = registry
        .run(
            &mut engine,
            "vm.transfers",
            &args(json!({"bundle": bundle})),
        )
        .unwrap();
    assert_eq!(
        listed,
        json!({"transfers": [],
               "folder": format!("/var/tmp/{}-drop", vm_core::branding::DIR_NAME)})
    );
    let cancel = args(json!({"bundle": bundle, "id": 7}));
    let refused = registry
        .run(&mut engine, "vm.cancel-transfer", &cancel)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("No copy 7"), "{refused}");
}

#[test]
fn a_vm_without_an_unattended_install_says_so() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    engine.host.secrets = engine::host::Secrets::Folder(dir.path().join("secrets"));
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let arguments = args(json!({"bundle": bundle}));
    let status = registry
        .run(&mut engine, "vm.install-status", &arguments)
        .unwrap();
    assert_eq!(status["state"], "none");
    assert!(
        registry
            .run(&mut engine, "vm.password", &arguments)
            .is_err()
    );
}

#[test]
fn a_description_is_kept_on_several_lines_and_checked() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let bundle = bundle.to_str().unwrap();
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": bundle}));
        a.extend(args(extra));
        a
    };
    let info = registry
        .run(&mut engine, "vm.info", &on(json!({})))
        .unwrap();
    assert!(info["spec"].get("description").is_none(), "none until set");

    let notes = "Rust work.\n\tSnapshot before kernel updates.";
    registry
        .run(
            &mut engine,
            "vm.describe",
            &on(json!({"description": notes})),
        )
        .unwrap();
    let info = registry
        .run(&mut engine, "vm.info", &on(json!({})))
        .unwrap();
    assert_eq!(info["spec"]["description"], notes);

    for bad in ["bell\u{7}", &"x".repeat(4097)] {
        let refused = registry.run(&mut engine, "vm.describe", &on(json!({"description": bad})));
        assert!(
            matches!(refused, Err(CommandError::BadArguments(_))),
            "{refused:?}"
        );
    }
    registry
        .run(&mut engine, "vm.describe", &on(json!({"description": ""})))
        .unwrap();
    let info = registry
        .run(&mut engine, "vm.info", &on(json!({})))
        .unwrap();
    assert!(
        info["spec"].get("description").is_none(),
        "empty removes it"
    );
}

#[test]
fn info_says_when_the_vm_was_made_and_last_started() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let info = registry
        .run(
            &mut engine,
            "vm.info",
            &args(json!({"bundle": bundle.to_str().unwrap()})),
        )
        .unwrap();
    // Filesystems without birth times give null; ext4, btrfs and tmpfs have them.
    let made = &info["dates"]["created"];
    assert!(
        made.is_null() || made.as_u64().unwrap() > 1_700_000_000,
        "{made}"
    );
    assert!(info["dates"]["last_started"].is_null());
    assert_eq!(info["dates"]["started"], false, "never started");
}

#[test]
fn revert_to_snapshot_needs_a_snapshot() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let arguments = args(json!({"bundle": bundle.to_str().unwrap()}));
    match registry.availability(&engine, "vm.revert-current", &arguments) {
        Availability::Disabled(why) => assert!(why.contains("no snapshot"), "{why}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn rename_changes_the_spec_and_the_library_but_not_the_folder() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    engine.host.library = dir.path().join("library.json");
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": bundle.to_str().unwrap()}));
        a.extend(args(extra));
        a
    };
    registry
        .run(&mut engine, "vm.rename", &on(json!({"name": "Build box"})))
        .unwrap();
    let info = registry
        .run(&mut engine, "vm.info", &on(json!({})))
        .unwrap();
    assert_eq!(info["spec"]["name"], "Build box");
    assert!(bundle.is_dir(), "the folder keeps its name");
    let library = std::fs::read_to_string(dir.path().join("library.json")).unwrap();
    assert!(library.contains("Build box"), "{library}");
    for bad in ["", " padded "] {
        let refused = registry.run(&mut engine, "vm.rename", &on(json!({"name": bad})));
        assert!(
            matches!(refused, Err(CommandError::BadArguments(_))),
            "{bad:?}: {refused:?}"
        );
    }
}

#[test]
fn favorites_are_marked_and_kept_when_a_vm_is_added_again() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    engine.host.library = dir.path().join("library.json");
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = args(json!({"bundle": bundle.to_str().unwrap()}));
    let marked = registry.run(&mut engine, "library.favorite", &on).unwrap();
    assert_eq!(marked["favorite"], true, "it changes by default");
    registry.run(&mut engine, "vm.open", &on).unwrap();
    let listed = registry
        .run(&mut engine, "library.list", &Map::new())
        .unwrap();
    assert_eq!(listed["vms"][0]["favorite"], true);
    let mut off = on.clone();
    off.insert("on".into(), json!(false));
    registry.run(&mut engine, "library.favorite", &off).unwrap();
    let listed = registry
        .run(&mut engine, "library.list", &Map::new())
        .unwrap();
    assert_eq!(listed["vms"][0]["favorite"], false);
}

#[test]
fn delete_removes_the_folder_the_library_entry_and_the_passwords() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    engine.host.library = dir.path().join("library.json");
    engine.host.secrets = engine::host::Secrets::Folder(dir.path().join("secrets"));
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = args(json!({"bundle": bundle.to_str().unwrap()}));
    let id = registry.run(&mut engine, "vm.info", &on).unwrap()["spec"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let store = engine.host.secrets.store().unwrap();
    store
        .set(&format!("console-password-{id}"), "test", "not-a-real-one")
        .unwrap();
    let folder = registry.run(&mut engine, "vm.open-folder", &on).unwrap();
    assert_eq!(folder["folder"], bundle.to_str().unwrap());

    registry.run(&mut engine, "vm.delete", &on).unwrap();
    assert!(!bundle.exists(), "the folder is gone");
    let listed = registry
        .run(&mut engine, "library.list", &Map::new())
        .unwrap();
    assert_eq!(listed["vms"], json!([]));
    assert!(
        store
            .get(&format!("console-password-{id}"))
            .unwrap()
            .is_none()
    );
    let again = registry.run(&mut engine, "vm.delete", &on);
    assert!(again.is_err(), "nothing left to delete");
}

#[cfg(unix)]
#[test]
fn delete_never_follows_a_link_to_the_folder() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    engine.host.library = dir.path().join("library.json");
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let link = dir.path().join("link.vmcraft");
    std::os::unix::fs::symlink(&bundle, &link).unwrap();
    let refused = registry.run(
        &mut engine,
        "vm.delete",
        &args(json!({"bundle": link.to_str().unwrap()})),
    );
    assert!(refused.is_err(), "{refused:?}");
    assert!(bundle.join("vm.json").is_file(), "the real folder stays");
}

#[test]
fn never_remind_me_is_kept_in_the_spec_until_asked_again() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": bundle.to_str().unwrap()}));
        a.extend(args(extra));
        a
    };
    let off = |engine: &mut Engine| {
        registry.run(engine, "vm.info", &on(json!({}))).unwrap()["spec"]["tools_reminder_off"]
            .clone()
    };
    assert_eq!(off(&mut engine), Value::Null, "written only when set");
    registry
        .run(&mut engine, "vm.tools-reminder", &on(json!({})))
        .unwrap();
    assert_eq!(off(&mut engine), json!(true));
    registry
        .run(
            &mut engine,
            "vm.tools-reminder",
            &on(json!({"remind": true})),
        )
        .unwrap();
    assert_eq!(off(&mut engine), Value::Null);
}

#[test]
fn capture_screen_needs_a_running_vm_here() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let refused = registry.run(
        &mut engine,
        "vm.screenshot",
        &args(json!({"bundle": bundle, "path": dir.path().join("shot.png")})),
    );
    assert!(
        matches!(refused, Err(CommandError::Disabled(_))),
        "{refused:?}"
    );
}

#[test]
fn a_scan_finds_bundles_and_says_which_are_in_the_library() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    engine.host.library = dir.path().join("library.json");
    let vms = dir.path().join("vms");
    let inner = vms.join("team/web");
    std::fs::create_dir_all(&inner).unwrap();
    create(
        &registry,
        &mut engine,
        &dir,
        json!({"folder": vms, "name": "Listed"}),
    );
    let found = create(
        &registry,
        &mut engine,
        &dir,
        json!({"folder": inner, "name": "Found"}),
    );
    // New VMs join the library; this one was made elsewhere, so it leaves it.
    registry
        .run(
            &mut engine,
            "library.remove",
            &args(json!({"bundle": found})),
        )
        .unwrap();
    // A folder that only looks like a bundle is left out.
    std::fs::create_dir_all(vms.join("broken")).unwrap();
    std::fs::write(vms.join("broken/vm.json"), "not a spec").unwrap();

    let scanned = registry
        .run(&mut engine, "vm.scan", &args(json!({"folder": vms})))
        .unwrap();
    assert_eq!(scanned["complete"], json!(true));
    let vms = scanned["vms"].as_array().unwrap();
    assert_eq!(vms.len(), 2, "{scanned}");
    let by_name = |name: &str| vms.iter().find(|vm| vm["name"] == name).unwrap();
    assert_eq!(by_name("Listed")["in_library"], json!(true));
    assert_eq!(by_name("Found")["in_library"], json!(false));
    assert_eq!(
        by_name("Found")["bundle"],
        json!(std::fs::canonicalize(found).unwrap())
    );
    let refused = registry.run(
        &mut engine,
        "vm.scan",
        &args(json!({"folder": dir.path().join("missing")})),
    );
    assert!(matches!(refused, Err(CommandError::BadArguments(_))));
}

#[test]
fn upgrade_machine_moves_an_older_vm_to_this_qemus_newest() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = args(json!({"bundle": bundle}));
    let refused = registry.run(&mut engine, "vm.upgrade-machine", &on);
    assert!(
        matches!(&refused, Err(CommandError::Disabled(why)) if why.contains("already has")),
        "{refused:?}"
    );
    // Made by an older QEMU.
    let mut opened = bundle::Bundle::open(&bundle).unwrap();
    {
        let _lock = opened.lock().unwrap();
        let mut spec = opened.spec().clone();
        spec.machine.version = "7.2".into();
        opened.save_spec(spec).unwrap();
    }
    assert!(matches!(
        registry.availability(&engine, "vm.upgrade-machine", &on),
        engine::commands::Availability::Enabled
    ));
    let upgraded = registry
        .run(&mut engine, "vm.upgrade-machine", &on)
        .unwrap();
    assert_eq!(upgraded, json!({"from": "7.2", "to": "8.2"}));
    let info = registry.run(&mut engine, "vm.info", &on).unwrap();
    assert_eq!(info["spec"]["machine"]["version"], "8.2");
}

#[test]
fn options_are_kept_in_the_spec_and_checked() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": bundle.to_str().unwrap()}));
        a.extend(args(extra));
        a
    };
    let run = |engine: &mut Engine, id: &str, extra: Value| registry.run(engine, id, &on(extra));
    run(
        &mut engine,
        "vm.power-options",
        json!({"full-screen": true}),
    )
    .unwrap();
    run(
        &mut engine,
        "vm.snapshot-on-power-off",
        json!({"action": "revert"}),
    )
    .unwrap();
    run(
        &mut engine,
        "vm.auto-snapshots",
        json!({"every-hours": 6, "keep": 4}),
    )
    .unwrap();
    run(&mut engine, "vm.drag-and-drop", json!({"on": false})).unwrap();
    run(&mut engine, "vm.time-sync", json!({"on": true})).unwrap();
    let options = run(&mut engine, "vm.info", json!({})).unwrap()["spec"]["options"].clone();
    assert_eq!(
        options,
        json!({"full_screen_on_power_on": true, "on_power_off": "revert",
               "auto_snapshots": {"every_hours": 6, "keep": 4},
               "no_drag_and_drop": true, "time_sync": true})
    );
    // Out of range is refused, before anything is written.
    assert!(
        run(
            &mut engine,
            "vm.auto-snapshots",
            json!({"every-hours": 721})
        )
        .is_err()
    );
    assert!(
        run(
            &mut engine,
            "vm.auto-snapshots",
            json!({"every-hours": 1, "keep": 0})
        )
        .is_err()
    );
    // Back to the defaults: nothing is written.
    run(
        &mut engine,
        "vm.power-options",
        json!({"full-screen": false}),
    )
    .unwrap();
    run(
        &mut engine,
        "vm.snapshot-on-power-off",
        json!({"action": "power-off"}),
    )
    .unwrap();
    run(&mut engine, "vm.auto-snapshots", json!({"every-hours": 0})).unwrap();
    run(&mut engine, "vm.drag-and-drop", json!({"on": true})).unwrap();
    run(&mut engine, "vm.time-sync", json!({"on": false})).unwrap();
    let spec = std::fs::read_to_string(bundle.join("vm.json")).unwrap();
    assert!(!spec.contains("options"), "{spec}");
}

#[test]
fn guest_os_and_firmware_change_while_shut_down() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": bundle.to_str().unwrap()}));
        a.extend(args(extra));
        a
    };
    let changed = registry
        .run(
            &mut engine,
            "vm.set-guest-os",
            &on(json!({"family": "windows", "variant": "windows-11"})),
        )
        .unwrap();
    assert_eq!(
        changed["guest"],
        json!({"family": "windows", "variant": "windows-11"})
    );
    assert!(
        registry
            .run(
                &mut engine,
                "vm.set-guest-os",
                &on(json!({"family": "linux", "variant": "Not An Id"}))
            )
            .is_err(),
        "variants are catalog ids"
    );
    // UEFI by default; the variables go when the firmware changes.
    let vars = bundle.join("nvram/uefi-vars.fd");
    std::fs::create_dir_all(vars.parent().unwrap()).unwrap();
    std::fs::write(&vars, b"vars").unwrap();
    let same = registry
        .run(
            &mut engine,
            "vm.set-firmware",
            &on(json!({"firmware": "uefi"})),
        )
        .unwrap();
    assert_eq!(same["changed"], json!(false));
    assert!(vars.exists(), "nothing changed, so the variables stay");
    registry
        .run(
            &mut engine,
            "vm.set-firmware",
            &on(json!({"firmware": "uefi-secure-boot"})),
        )
        .unwrap();
    assert!(!vars.exists(), "Secure Boot's variables start afresh");
    registry
        .run(
            &mut engine,
            "vm.set-firmware",
            &on(json!({"firmware": "bios"})),
        )
        .unwrap();
    let info = registry
        .run(&mut engine, "vm.info", &on(json!({})))
        .unwrap();
    assert_eq!(info["spec"]["firmware"], json!({"type": "bios"}));
}

/// Autologin is for Windows guests, needs a password it can find, and is set in the
/// running guest: offline, each refusal says why.
#[test]
fn autologin_says_what_it_needs() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    engine.host.secrets = engine::host::Secrets::Folder(dir.path().join("secrets"));
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": bundle.to_str().unwrap()}));
        a.extend(args(extra));
        a
    };
    let why = |result: Result<Value, CommandError>| match result {
        Err(CommandError::Disabled(why) | CommandError::Failed(why)) => why,
        Err(CommandError::BadArguments(whys)) => whys.join(" "),
        other => panic!("expected a refusal, got {other:?}"),
    };
    let linux = why(registry.run(
        &mut engine,
        "vm.autologin",
        &on(json!({"account": "tester", "password": "pw"})),
    ));
    assert!(linux.contains("Windows guests"), "{linux}");
    registry
        .run(
            &mut engine,
            "vm.set-guest-os",
            &on(json!({"family": "windows"})),
        )
        .unwrap();
    let no_password = why(registry.run(
        &mut engine,
        "vm.autologin",
        &on(json!({"account": "tester"})),
    ));
    assert!(
        no_password.contains("Give the account's password"),
        "{no_password}"
    );
    let bad = why(registry.run(
        &mut engine,
        "vm.autologin",
        &on(json!({"account": "a/b", "password": "pw"})),
    ));
    assert!(!bad.is_empty());
    let stopped = why(registry.run(
        &mut engine,
        "vm.autologin",
        &on(json!({"account": "tester", "password": "pw"})),
    ));
    assert!(stopped.contains("Start the VM first"), "{stopped}");
    let spec: Value =
        serde_json::from_str(&std::fs::read_to_string(bundle.join("vm.json")).unwrap()).unwrap();
    assert!(
        spec.pointer("/options/autologin").is_none(),
        "nothing recorded: {spec}"
    );
}

/// Encrypting is refused, with why, for a VM without disks or with automatic snapshots
/// on, and removing it for a VM that isn't encrypted; nothing is kept in the keyring.
#[test]
fn encrypting_says_what_it_needs() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    engine.host.secrets = engine::host::Secrets::Folder(dir.path().join("secrets"));
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = args(json!({"bundle": bundle.to_str().unwrap()}));
    let why = |result: Result<Value, CommandError>| match result {
        Err(CommandError::Disabled(why)) => why,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let none = why(registry.run(&mut engine, "vm.encrypt", &on));
    assert!(none.contains("no disks"), "{none}");
    let mut auto = on.clone();
    auto.extend(args(json!({"every-hours": 4})));
    registry
        .run(&mut engine, "vm.auto-snapshots", &auto)
        .unwrap();
    let busy = why(registry.run(&mut engine, "vm.encrypt", &on));
    assert!(busy.contains("automatic snapshots"), "{busy}");
    let plain = why(registry.run(&mut engine, "vm.decrypt", &on));
    assert!(plain.contains("aren't encrypted"), "{plain}");
    let secrets = dir.path().join("secrets");
    assert!(
        !secrets.exists() || std::fs::read_dir(&secrets).unwrap().next().is_none(),
        "no key kept"
    );
}

/// Disk commands say what they need: a size or an image, a disk that exists, and
/// qemu-img; a refused add leaves the spec as it was.
#[test]
fn disk_commands_say_what_they_need() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": bundle.to_str().unwrap()}));
        a.extend(args(extra));
        a
    };
    let why = |result: Result<Value, CommandError>| match result {
        Err(CommandError::Disabled(why)) => why,
        Err(CommandError::BadArguments(whys)) => whys.join(" "),
        other => panic!("expected a refusal, got {other:?}"),
    };
    let before = std::fs::read_to_string(bundle.join("vm.json")).unwrap();
    let no_size = why(registry.run(&mut engine, "vm.disk-add", &on(json!({}))));
    assert!(no_size.contains("size"), "{no_size}");
    let no_tool = why(registry.run(&mut engine, "vm.disk-add", &on(json!({"size-gib": 1}))));
    assert!(no_tool.contains("qemu-img"), "{no_tool}");
    assert_eq!(
        std::fs::read_to_string(bundle.join("vm.json")).unwrap(),
        before
    );
    // Compact (UI.9) needs qemu-img before anything else.
    let no_tool = why(registry.run(&mut engine, "vm.disk-compact", &on(json!({}))));
    assert!(no_tool.contains("qemu-img"), "{no_tool}");
    for (id, extra) in [
        ("vm.disk-remove", json!({"disk": "disk7"})),
        ("vm.disk-grow", json!({"disk": "disk7", "size-gib": 2})),
    ] {
        let none = why(registry.run(&mut engine, id, &on(extra)));
        assert!(none.contains("no disk"), "{id}: {none}");
    }
}

/// Network adapters are added (own NAT by default, a host network by name, a MAC made
/// or given) and removed while the VM is shut down; bad requests say why.
#[test]
fn network_adapters_are_added_and_removed() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": bundle.to_str().unwrap()}));
        a.extend(args(extra));
        a
    };
    let why = |result: Result<Value, CommandError>| match result {
        Err(CommandError::Disabled(why)) => why,
        Err(CommandError::BadArguments(whys)) => whys.join(" "),
        other => panic!("expected a refusal, got {other:?}"),
    };
    registry
        .run(
            &mut engine,
            "network.create",
            &args(json!({"name": "lab", "mode": "private"})),
        )
        .unwrap();
    let added = registry
        .run(&mut engine, "vm.nic-add", &on(json!({})))
        .unwrap();
    assert_eq!(added["added"], "net1");
    assert_eq!(added["adapters"][1]["network"]["mode"], "nat");
    assert_ne!(added["adapters"][1]["mac"], added["adapters"][0]["mac"]);
    let added = registry
        .run(
            &mut engine,
            "vm.nic-add",
            &on(json!({"network": "lab", "model": "e1000e", "mac": "52:54:00:aa:bb:cc"})),
        )
        .unwrap();
    assert_eq!(added["added"], "net2");
    let net2 = &added["adapters"][2];
    assert_eq!(net2["mac"], "52:54:00:aa:bb:cc");
    assert_eq!(net2["model"], "e1000e");
    assert_eq!(net2["network"]["network"], "lab");
    let same = why(registry.run(
        &mut engine,
        "vm.nic-add",
        &on(json!({"mac": "52:54:00:AA:BB:CC"})),
    ));
    assert!(same.contains("Another adapter"), "{same}");
    let bad = why(registry.run(
        &mut engine,
        "vm.nic-add",
        &on(json!({"mac": "01:00:5e:00:00:01"})),
    ));
    assert!(bad.contains("mac"), "{bad}");
    let nowhere = why(registry.run(&mut engine, "vm.nic-add", &on(json!({"network": "nope"}))));
    assert!(nowhere.contains("no network named nope"), "{nowhere}");
    let disconnected = registry
        .run(
            &mut engine,
            "vm.nic-add",
            &on(json!({"network": "disconnected"})),
        )
        .unwrap();
    assert_eq!(
        disconnected["adapters"][3]["network"]["mode"],
        "disconnected"
    );

    let removed = registry
        .run(
            &mut engine,
            "vm.nic-remove",
            &on(json!({"adapter": "net1"})),
        )
        .unwrap();
    assert_eq!(removed["adapters"].as_array().unwrap().len(), 3);
    let none = why(registry.run(
        &mut engine,
        "vm.nic-remove",
        &on(json!({"adapter": "net1"})),
    ));
    assert!(none.contains("no network adapter"), "{none}");
    // The free id is used again.
    let again = registry
        .run(&mut engine, "vm.nic-add", &on(json!({})))
        .unwrap();
    assert_eq!(again["added"], "net1");
}

/// Connect at Power On (UI.9) is kept per CD/DVD drive and adapter, written only when
/// off; this computer's drives are listed from sysfs, and a drive not listed is refused.
#[test]
fn connect_at_power_on_and_host_drives() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": bundle.to_str().unwrap()}));
        a.extend(args(extra));
        a
    };
    let spec = || -> Value {
        serde_json::from_str(&std::fs::read_to_string(bundle.join("vm.json")).unwrap()).unwrap()
    };
    for device in ["cd0", "net0"] {
        registry
            .run(
                &mut engine,
                "vm.connect-at-power-on",
                &on(json!({"device": device, "connected": false})),
            )
            .unwrap();
    }
    assert_eq!(spec()["cdroms"][0]["connect_at_power_on"], false);
    assert_eq!(spec()["nics"][0]["connect_at_power_on"], false);
    registry
        .run(
            &mut engine,
            "vm.connect-at-power-on",
            &on(json!({"device": "net0", "connected": true})),
        )
        .unwrap();
    assert!(
        spec()["nics"][0].get("connect_at_power_on").is_none(),
        "on is the default, not written"
    );
    assert!(matches!(
        registry.run(
            &mut engine,
            "vm.connect-at-power-on",
            &on(json!({"device": "disk0", "connected": false})),
        ),
        Err(CommandError::Disabled(_))
    ));

    // This computer's drives, from a made-up sysfs.
    let sys = dir.path().join("sys-block");
    for (name, model) in [("sr1", "DVD-RW"), ("sr0", "BD-ROM"), ("sda", "Disk")] {
        std::fs::create_dir_all(sys.join(name).join("device")).unwrap();
        std::fs::write(
            sys.join(name).join("device").join("model"),
            format!("{model}  \n"),
        )
        .unwrap();
    }
    std::fs::write(sys.join("sr0").join("device").join("vendor"), "ACME\n").unwrap();
    let drives = engine::commands::cdrom::host_drives(&sys);
    assert_eq!(
        drives,
        [
            json!({"path": "/dev/sr0", "name": "sr0", "model": "ACME BD-ROM"}),
            json!({"path": "/dev/sr1", "name": "sr1", "model": "DVD-RW"}),
        ]
    );
    let refused = registry.run(
        &mut engine,
        "vm.cdrom",
        &on(json!({"host-drive": "/dev/sda"})),
    );
    assert!(matches!(refused, Err(CommandError::Disabled(why)) if why.contains("not one of")));
    assert!(matches!(
        registry.run(
            &mut engine,
            "vm.cdrom",
            &on(json!({"host-drive": "/dev/sr9", "image": "/tmp/a.iso"})),
        ),
        Err(CommandError::BadArguments(_))
    ));
}

/// The USB version and the sound devices (UI.9) are kept in the spec; bad names are
/// refused, and default goes back to the system's.
#[test]
fn usb_version_and_sound_devices_are_kept() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut engine = offline_engine(&dir);
    let bundle = create(&registry, &mut engine, &dir, json!({}));
    let on = |extra: Value| {
        let mut a = args(json!({"bundle": bundle.to_str().unwrap()}));
        a.extend(args(extra));
        a
    };
    let spec = || -> Value {
        serde_json::from_str(&std::fs::read_to_string(bundle.join("vm.json")).unwrap()).unwrap()
    };
    registry
        .run(
            &mut engine,
            "vm.set-usb-version",
            &on(json!({"version": "2.0"})),
        )
        .unwrap();
    assert_eq!(spec()["usb_version"], "usb2");
    let info = registry
        .run(&mut engine, "vm.info", &on(json!({})))
        .unwrap();
    assert_eq!(info["usb_version"], "2.0");
    registry
        .run(
            &mut engine,
            "vm.set-usb-version",
            &on(json!({"version": "3"})),
        )
        .unwrap();
    assert!(
        spec().get("usb_version").is_none(),
        "the default isn't written"
    );

    registry
        .run(
            &mut engine,
            "vm.sound-devices",
            &on(json!({"output": "alsa_output.pci-0000_00_1f.3.analog-stereo"})),
        )
        .unwrap();
    assert_eq!(
        spec()["sound_output"],
        "alsa_output.pci-0000_00_1f.3.analog-stereo"
    );
    assert!(matches!(
        registry.run(
            &mut engine,
            "vm.sound-devices",
            &on(json!({"input": "bad,name=x"})),
        ),
        Err(CommandError::BadArguments(_))
    ));
    registry
        .run(
            &mut engine,
            "vm.sound-devices",
            &on(json!({"output": "default"})),
        )
        .unwrap();
    assert!(spec().get("sound_output").is_none());
    // Listing never fails: without pactl it says why.
    let listed = registry
        .run(&mut engine, "host.sound-devices", &Map::new())
        .unwrap();
    assert!(listed["outputs"].is_array());
}

/// An engine whose QEMU is `version` and offers `machines` (newest first), the first
/// of `deprecated` marked so.
fn engine_with_qemu(
    dir: &TempDir,
    version: (u32, u32),
    machines: &[(u32, u32)],
    deprecated: &[(u32, u32)],
) -> Engine {
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some(version);
    host.machine_versions = machines.to_vec();
    host.deprecated_machines = deprecated.to_vec();
    Engine::new(host)
}

#[test]
fn new_vms_can_be_made_for_an_older_qemu_and_newer_ones_dont_start() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::default();
    let mut newer = engine_with_qemu(&dir, (11, 2), &[(11, 2), (10, 1), (8, 2)], &[(8, 2)]);
    let info = registry.run(&mut newer, "host.info", &Map::new()).unwrap();
    assert_eq!(info["machine_versions"], json!(["11.2", "10.1", "8.2"]));
    assert_eq!(info["deprecated_machines"], json!(["8.2"]));

    let spec_version = |bundle: &PathBuf, engine: &mut Engine| {
        let arguments = args(json!({"bundle": bundle.to_str().unwrap()}));
        registry.run(engine, "vm.info", &arguments).unwrap()
    };
    let newest = create(&registry, &mut newer, &dir, json!({"name": "Newest"}));
    let made = spec_version(&newest, &mut newer);
    assert_eq!(made["spec"]["machine"]["version"], "11.2");
    assert_eq!(made["machine_note"], Value::Null);

    let older = create(
        &registry,
        &mut newer,
        &dir,
        json!({"name": "Older", "machine-version": "8.2"}),
    );
    let made = spec_version(&older, &mut newer);
    assert_eq!(made["spec"]["machine"]["version"], "8.2");
    let note = made["machine_note"].as_str().unwrap();
    assert!(note.contains("deprecated"), "{note}");

    let mut arguments = args(json!({
        "folder": dir.path().to_str().unwrap(),
        "name": "Unknown",
        "disk-gib": 0,
        "machine-version": "9.0",
    }));
    let refused = registry.run(&mut newer, "vm.create", &arguments);
    assert!(
        matches!(&refused, Err(CommandError::BadArguments(why)) if why[0].contains("11.2, 10.1, 8.2")),
        "{refused:?}"
    );
    arguments.insert("machine-version".into(), json!("eleven"));
    assert!(registry.run(&mut newer, "vm.create", &arguments).is_err());
    assert!(!dir.path().join("Unknown.vmcraft").exists());

    // The same VMs on a computer with QEMU 8.2: the older one starts, the newer one
    // says why it can't.
    let mut old = engine_with_qemu(&dir, (8, 2), &[(8, 2)], &[]);
    let on = |bundle: &PathBuf| args(json!({"bundle": bundle.to_str().unwrap()}));
    assert_eq!(
        registry.availability(&old, "vm.power-on", &on(&older)),
        Availability::Enabled
    );
    let Availability::Disabled(why) = registry.availability(&old, "vm.power-on", &on(&newest))
    else {
        panic!("a VM newer than QEMU can be started");
    };
    assert!(why.contains("machine version 11.2"), "{why}");
    assert!(why.contains("QEMU (8.2)"), "{why}");
    assert!(matches!(
        registry.run(&mut old, "vm.power-on", &on(&newest)),
        Err(CommandError::Disabled(_))
    ));
    let made = spec_version(&newest, &mut old);
    assert_eq!(made["machine_note"].as_str(), Some(why.as_str()));
    assert_eq!(spec_version(&older, &mut old)["machine_note"], Value::Null);
}
