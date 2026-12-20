#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

fn target() -> Target {
    Target {
        bundle: "/vms/Desk.vmcraft".into(),
        name: "Desk".into(),
        running: false,
        template: false,
    }
}

fn arguments(outcome: Result<Outcome, String>) -> (String, Map<String, Value>) {
    match outcome {
        Ok(Outcome::Run { id, arguments }) => (id, arguments),
        other => panic!("not a command: {other:?}"),
    }
}

#[test]
fn counts_and_families_read_as_words() {
    assert_eq!(counted(1, "disk"), "1 disk");
    assert_eq!(counted(0, "disk"), "0 disks");
    assert_eq!(family_words("linux"), "Linux");
    assert_eq!(family_words("Windows"), "Windows");
    assert_eq!(family_words("Plan 9"), "Plan 9");
}

#[test]
fn sizes_read_in_the_largest_unit() {
    assert_eq!(size_text(512), "512 bytes");
    assert_eq!(size_text(1536), "1.5 KB");
    assert_eq!(size_text(40 * 1024 * 1024 * 1024), "40 GB");
}

#[test]
fn move_out_needs_a_folder_and_a_choice_for_saved_state() {
    let mut form = MoveOut::new(target(), true, true, true);
    assert!(form.accept().unwrap_err().contains("folder"));
    form.picked("file:///media/usb");
    assert!(form.accept().unwrap_err().contains("suspended"));
    form.discard = true;
    form.flatten = false;
    let (id, args) = arguments(form.accept());
    assert_eq!(id, "vm.move");
    assert_eq!(args["folder"], "/media/usb");
    assert_eq!(args["linked"], "template");
    assert_eq!(args["discard-state"], true);

    let mut plain = MoveOut::new(target(), false, false, false);
    plain.folder = " '/media/usb' ".into();
    let (_, args) = arguments(plain.accept());
    assert_eq!(args["linked"], "flatten");
    assert_eq!(args["discard-state"], false);
    assert_eq!(args["folder"], "/media/usb");
}

#[test]
fn export_needs_a_folder() {
    let mut form = ExportOva::new(target(), true);
    assert!(form.accept().is_err());
    form.picked("/srv/out");
    let (id, args) = arguments(form.accept());
    assert_eq!(id, "vm.export-ovf");
    assert_eq!(args["bundle"], "/vms/Desk.vmcraft");
    assert_eq!(args["folder"], "/srv/out");
}

fn package() -> Value {
    json!({
        "vm": {"id": "x", "name": "Web"},
        "files": 7,
        "bytes": 3_000_000_000_u64,
        "origin": {"qemu": "11.2", "cpu": "Some CPU"},
        "networks": [
            {"name": "lab", "mode": "host-only", "defined": true, "here": null, "default": "create", "problem": null},
            {"name": "Shared NAT", "mode": "nat", "defined": true, "here": "nat", "default": "keep", "problem": null},
            {"name": "odd", "mode": "bridged", "defined": false, "here": "private", "default": null, "problem": "The network odd is private here."},
        ],
        "already_here": null,
        "cpu_model": "host",
        "best_baseline": "x86-64-v3",
        "rows": [
            {"item": "Firmware", "state": "ok", "detail": "BIOS, built into QEMU."},
            {"item": "TPM", "state": "blocks", "detail": "swtpm isn't installed here."},
        ],
        "starts": false,
    })
}

#[test]
fn move_in_reads_the_package_before_it_runs() {
    let mut form = MoveIn::new(
        &json!({"networks": [{"name": "Shared NAT"}, {"name": "dev"}]}),
        true,
    );
    assert!(form.accept().unwrap_err().contains("package"));
    form.picked(PickFor::Package, "/media/usb/Web.vmcraftpkg");
    let (id, args) = form.take_request().unwrap();
    assert_eq!(id, "vm.compatibility");
    assert_eq!(args["package"], "/media/usb/Web.vmcraftpkg");
    assert!(form.take_request().is_none());
    assert!(form.accept().unwrap_err().contains("Read the package"));

    form.answer(Ok(package()));
    assert_eq!(form.needs.len(), 2);
    assert_eq!(form.networks.len(), 3);
    assert_eq!(form.networks[2].action, "disconnect");
    let (id, args) = arguments(form.accept());
    assert_eq!(id, "vm.move-in");
    assert_eq!(
        args["networks"],
        "lab=create,Shared NAT=keep,odd=disconnect"
    );
    assert!(args.get("cpu-model").is_none());
    assert!(args.get("folder").is_none());
    assert!(args.get("replace").is_none());

    form.cpu = "x86-64-v3".into();
    form.networks[0].action = "to:dev".into();
    form.picked(PickFor::MoveInFolder, "/vms");
    let (_, args) = arguments(form.accept());
    assert_eq!(args["cpu-model"], "x86-64-v3");
    assert_eq!(args["folder"], "/vms");
    assert!(
        args["networks"]
            .as_str()
            .unwrap()
            .starts_with("lab=to:dev,")
    );

    // Another package in the field: it must be read first.
    form.package = "/elsewhere.vmcraftpkg".into();
    assert!(form.accept().is_err());
}

#[test]
fn a_copy_already_here_is_replaced_only_when_asked() {
    let mut form = MoveIn::new(&json!({}), false);
    form.package = "/p.vmcraftpkg".into();
    let mut described = package();
    described["already_here"] = json!({"bundle": "/vms/Web.vmcraft", "moved_away": true});
    form.answer(Ok(described));
    assert!(form.accept().unwrap_err().contains("replace"));
    form.replace = true;
    let (_, args) = arguments(form.accept());
    assert_eq!(args["replace"], true);
}

#[test]
fn network_choices_offer_what_fits() {
    let network = |here: Option<&str>, defined| NetworkChoice {
        name: "lab".into(),
        mode: Some("host-only".into()),
        here: here.map(str::to_owned),
        defined,
        problem: None,
        action: "create".into(),
    };
    let here = vec!["lab".to_owned(), "Shared NAT".to_owned()];
    let actions = |n: NetworkChoice| -> Vec<String> {
        n.entries(&here).into_iter().map(|(a, _)| a).collect()
    };
    assert_eq!(
        actions(network(Some("host-only"), true)),
        ["keep", "to:Shared NAT", "disconnect"]
    );
    assert_eq!(
        actions(network(None, true)),
        ["create", "to:Shared NAT", "disconnect"]
    );
    assert_eq!(
        actions(network(None, false)),
        ["to:Shared NAT", "disconnect"]
    );
}

#[test]
fn an_import_reads_the_file_again_when_a_choice_changes_it() {
    let mut form = ImportOvf::new(true);
    assert!(form.accept().is_err());
    form.picked(PickFor::ImportOvfSource, "/dl/appliance.ova");
    let (id, args) = form.take_request().unwrap();
    assert_eq!(id, "vm.ovf-info");
    assert_eq!(args["devices"], "compatible");
    assert_eq!(args["keep-macs"], false);
    assert!(args.get("guest").is_none());
    form.answer(Ok(json!({
        "name": "Appliance", "guest": "Linux", "cpus": 2, "memory_mib": 2048,
        "disks": 1, "disk_bytes": 1u64 << 34, "adapters": 1,
        "rows": [{"item": "Sound card", "state": "off", "detail": "Left out."}],
    })));
    assert_eq!(form.name, "Appliance");
    assert_eq!(form.needs.len(), 1);

    form.virtio = true;
    form.guest = "linux".into();
    form.name = "My appliance".into();
    let (id, args) = arguments(form.accept());
    assert_eq!(id, "vm.import-ovf");
    assert_eq!(args["devices"], "virtio");
    assert_eq!(args["guest"], "linux");
    assert_eq!(args["name"], "My appliance");
    assert_eq!(args["source"], "/dl/appliance.ova");

    // A failed reading of another file stops OK.
    form.picked(PickFor::ImportOvfSource, "/dl/other.ova");
    assert!(form.name.is_empty());
    form.answer(Err("not an OVA".into()));
    assert!(form.accept().is_err());
}
