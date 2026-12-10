//! The tools drive on real QEMU: VMs start with it empty (Windows VMs made with
//! virtio-win start with it in), and `vm.tools-disk` puts guest tools (virtio-win, or
//! the Linux and BSD disk) in and takes them out while the VM runs. Needs QEMU, so the test is ignored by default; CI's `qemu` job runs it.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bundle::Bundle;
use engine::guest_tools::VirtioWin;
use engine::host::Host;
use serde_json::{Value, json};
use spec::VmSpec;
use tempfile::TempDir;

const SPEC: &str = include_str!("../../spec/tests/data/v1-windows-11.json");

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn guest_tools_go_in_and_out_of_a_running_vm() {
    let dir = TempDir::new().unwrap();
    // A diskless VM sitting in SeaBIOS, with a CD/DVD drive of its own.
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    value["memory_mib"] = json!(256);
    value["cpu"] = json!({"count": 1, "model": "max"});
    value["cdroms"] = json!([{"id": "cd0"}]);
    value["disks"] = json!([]);
    value["firmware"] = json!({"type": "bios"});
    value["tpm"] = json!(false);
    let spec = VmSpec::from_json(&value.to_string()).unwrap();
    let bundle = Bundle::create(&dir.path().join("Tools.vmcraft"), spec).unwrap();

    // A stand-in for virtio-win: QEMU only needs a readable image.
    let iso = dir.path().join("virtio-win.iso");
    std::fs::write(
        &iso,
        seed::iso::image("TOOLS", &[("README", b"tools")]).unwrap(),
    )
    .unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.virtio_win = Ok(VirtioWin {
        path: iso.clone(),
        version: [0, 1, 285],
        installer: true,
    });
    let mut engine = engine::Engine::new(host);
    let registry = engine::commands::Registry::default();
    let run = |engine: &mut engine::Engine, id: &str, arguments: Value| {
        registry.run(engine, id, arguments.as_object().unwrap())
    };
    let vm = json!({"bundle": bundle.root()});
    let with = |disk: &str| json!({"bundle": bundle.root(), "disk": disk});

    assert!(
        run(&mut engine, "vm.tools-disk", vm.clone()).is_err(),
        "not running"
    );
    run(&mut engine, "vm.power-on", vm.clone()).unwrap();
    let said = run(&mut engine, "vm.tools-disk", vm.clone()).unwrap();
    assert_eq!(said, json!({"tools_disk": null}), "empty at start");

    // No OS, so no guest agent: the tools are missing, and the status says so too.
    let said = run(&mut engine, "vm.tools", vm.clone()).unwrap();
    assert_eq!(said["state"], "missing", "{said}");
    let status = run(&mut engine, "vm.status", vm.clone()).unwrap();
    assert_eq!(status["tools"], "missing", "{status}");

    // Installing without a guest agent: virtio-win goes in (a Windows VM), and the
    // reply says what to run in the guest.
    let said = run(&mut engine, "vm.install-tools", vm.clone()).unwrap();
    assert_eq!(said["install"], "by-hand", "{said}");
    assert_eq!(said["tools_disk"], json!(iso));
    assert!(
        said["instructions"]
            .as_str()
            .unwrap()
            .contains("virtio-win-guest-tools.exe")
    );
    let said = run(&mut engine, "vm.tools-disk", vm.clone()).unwrap();
    assert_eq!(said, json!({"tools_disk": iso}));

    let said = run(&mut engine, "vm.tools-disk", with("virtio-win")).unwrap();
    assert_eq!(said, json!({"tools_disk": iso}));
    // In again: replaced, not refused.
    let said = run(&mut engine, "vm.tools-disk", with("virtio-win")).unwrap();
    assert_eq!(said, json!({"tools_disk": iso}));
    let said = run(&mut engine, "vm.tools-disk", with("none")).unwrap();
    assert_eq!(said, json!({"tools_disk": null}));
    let said = run(&mut engine, "vm.tools-disk", with("none")).unwrap();
    assert_eq!(
        said,
        json!({"tools_disk": null}),
        "emptying an empty drive is fine"
    );

    // The Linux and BSD tools disk, built into the runtime folder.
    let said = run(&mut engine, "vm.tools-disk", with("linux")).unwrap();
    let linux = said["tools_disk"].as_str().unwrap();
    assert!(linux.starts_with(dir.path().join("run").to_str().unwrap()));
    let volume = iso::read(&mut std::fs::File::open(linux).unwrap()).unwrap();
    assert!(volume.entry("install.sh").is_some());
    let said = run(&mut engine, "vm.tools-disk", with("virtio-win")).unwrap();
    assert_eq!(
        said,
        json!({"tools_disk": iso}),
        "one disk replaces the other"
    );

    // Without virtio-win on the host, it says why.
    engine.host.virtio_win = Err("No virtio-win ISO was found.".into());
    let refused = run(&mut engine, "vm.tools-disk", with("virtio-win"))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("No virtio-win"), "{refused}");
    run(&mut engine, "vm.power-off", vm.clone()).unwrap();
    let said = run(&mut engine, "vm.tools", vm.clone()).unwrap();
    assert_eq!(said["state"], "unknown", "{said}");

    // A Windows VM made with virtio-win on the host starts with it in the tools drive.
    let mut reopened = Bundle::open(bundle.root()).unwrap();
    let mut spec = reopened.spec().clone();
    spec.tools_at_start = true;
    reopened.save_spec(spec).unwrap();
    // Without virtio-win here, it starts anyway and says why.
    let started = run(&mut engine, "vm.power-on", vm.clone()).unwrap();
    let warnings = started["warnings"].to_string();
    assert!(warnings.contains("isn't in the tools drive"), "{started}");
    let said = run(&mut engine, "vm.tools-disk", vm.clone()).unwrap();
    assert_eq!(said, json!({"tools_disk": null}));
    run(&mut engine, "vm.power-off", vm.clone()).unwrap();

    engine.host.virtio_win = Ok(VirtioWin {
        path: iso.clone(),
        version: [0, 1, 285],
        installer: true,
    });
    let started = run(&mut engine, "vm.power-on", vm.clone()).unwrap();
    assert_eq!(started.get("warnings"), None, "{started}");
    let said = run(&mut engine, "vm.tools-disk", vm.clone()).unwrap();
    assert_eq!(said, json!({"tools_disk": iso}), "in from the start");
    // No guest agent, so the tools aren't seen and the VM keeps starting with them.
    let said = run(&mut engine, "vm.tools", vm.clone()).unwrap();
    assert_eq!(said["state"], "missing", "{said}");
    assert!(Bundle::open(bundle.root()).unwrap().spec().tools_at_start);

    // Virtio devices chosen while it runs take over at the next start, not before.
    let mut choose = vm.clone();
    choose["on"] = json!(true);
    run(&mut engine, "vm.use-virtio-devices", choose).unwrap();
    let spec = Bundle::open(bundle.root()).unwrap().spec().clone();
    assert!(spec.virtio_at_next_start && !spec.virtio_gpu);
    run(&mut engine, "vm.power-off", vm.clone()).unwrap();
    run(&mut engine, "vm.power-on", vm.clone()).unwrap();
    let spec = Bundle::open(bundle.root()).unwrap().spec().clone();
    assert!(spec.virtio_gpu && !spec.virtio_at_next_start);
    assert_eq!(spec.nics[0].model, spec::NicModel::VirtioNet);
    let status = run(&mut engine, "vm.status", vm.clone()).unwrap();
    assert_eq!(status["running"], true, "{status}");
    run(&mut engine, "vm.power-off", vm).unwrap();
}
