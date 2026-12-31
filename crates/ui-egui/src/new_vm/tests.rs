#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use super::*;

/// A made-up Windows setup code in the product key's shape.
const MADE_UP_CODE: &str = "ABCDE-FGHJK-LMNPQ-RSTVW-XYZ23";

fn catalog() -> Value {
    let os = |id: &str, name: &str, family: &str, tpm: bool, cloud: bool, cached: bool| {
        json!({
            "id": id, "name": name, "family": family,
            "defaults": {"cpus": 4, "memory-mib": 4096, "disk-gib": 80, "tpm": tpm},
            "cloud_image": if cloud { json!({"url": "https://example.org/x.qcow2"}) } else { Value::Null },
            "cached": if cached { json!("/cache/x.qcow2") } else { Value::Null },
        })
    };
    json!({"oses": [
        os("debian-13", "Debian 13", "linux", false, true, false),
        os("fedora-45", "Fedora 45", "linux", false, true, true),
        os("windows-11", "Windows 11", "windows", true, false, false),
        os("freebsd-15", "FreeBSD 15", "bsd", false, true, false),
    ]})
}

fn info() -> Value {
    json!({"vm_folder": "/home/someone/vmcraft", "guest_user": "someone",
           "swtpm": "/usr/bin/swtpm", "qemu_img": "/usr/bin/qemu-img",
           "virtio_win": {"version": "0.1.285"}})
}

fn form() -> NewVmForm {
    NewVmForm::new(Ok(info()), Ok(catalog()))
}

fn arguments(form: &NewVmForm) -> Map<String, Value> {
    match form.accept() {
        Ok(Outcome::Run { id, arguments }) if id == "vm.create" => arguments,
        other => panic!("vm.create, not {other:?}"),
    }
}

#[test]
fn defaults_come_from_the_host_and_the_catalog() {
    let form = form();
    assert_eq!(form.folder, "/home/someone/vmcraft");
    assert_eq!(form.default_user, "someone");
    assert_eq!(form.catalog.len(), 4);
    assert_eq!(form.page, Page::Welcome);
    assert!(form.host_notes().is_empty(), "{:?}", form.host_notes());
    let fedora = form.catalog.iter().find(|os| os.id == "fedora-45").unwrap();
    assert!(fedora.cloud_image && fedora.cached);
    assert!(!form.cloud_init, "nothing assumed before an OS is chosen");

    // What the host lacks is said up front.
    let bare = NewVmForm::new(Ok(json!({})), Err("down".into()));
    let notes = bare.host_notes().join(" ");
    for lacking in ["qemu-img", "virtio-win", "swtpm", "down"] {
        assert!(notes.contains(lacking), "{notes}");
    }
}

#[test]
fn typical_skips_the_hardware_pages_and_custom_has_them() {
    let mut form = form();
    assert_eq!(
        form.pages(),
        [
            Page::Welcome,
            Page::Install,
            Page::System,
            Page::Name,
            Page::Capacity,
            Page::Ready
        ]
    );
    form.mode = Mode::Custom;
    assert_eq!(
        form.pages(),
        [
            Page::Welcome,
            Page::Install,
            Page::System,
            Page::Name,
            Page::Processors,
            Page::Memory,
            Page::Isolation,
            Page::Network,
            Page::DiskType,
            Page::Disk,
            Page::Capacity,
            Page::DiskFile,
            Page::Ready
        ]
    );
    // No disk: no disk size or file; a cloud image: no Disk page, and an Account page.
    form.disk = DiskChoice::None;
    assert!(!form.pages().contains(&Page::Capacity) && !form.pages().contains(&Page::DiskFile));
    form.source = Source::CloudImage;
    let pages = form.pages();
    assert!(pages.contains(&Page::Account) && pages.contains(&Page::Capacity));
    assert!(!pages.contains(&Page::Disk));
    form.go_next().unwrap();
    assert_eq!(form.page, Page::Install);
    form.back();
    form.back();
    assert_eq!(form.page, Page::Welcome, "no page before the first");
}

#[test]
fn a_catalog_cloud_image_is_downloaded_here_then_made() {
    let mut form = form();
    form.source = Source::CloudImage;
    form.choose("debian-13");
    assert_eq!(
        (form.source, form.cloud_init, form.name.as_str()),
        (Source::CloudImage, true, "Debian 13")
    );
    assert_eq!(
        (form.memory_mib.as_str(), form.disk_gib.as_str()),
        ("4096", "80")
    );
    form.page = Page::System;
    assert!(form.check(Page::System).unwrap_err().contains("Download"));
    assert!(form.watching());

    // The Download button asks for it; the progress comes back from the app.
    form.ask("catalog.download");
    let (id, sent) = form.take_request().unwrap();
    assert_eq!(
        (id.as_str(), &sent["os"]),
        ("catalog.download", &json!("debian-13"))
    );
    assert!(form.take_request().is_none(), "asked once");
    form.answer(
        "catalog.downloads",
        Ok(json!({"downloads": [
            {"os": "fedora-45", "state": "done"},
            {"os": "debian-13", "state": "downloading", "done": 50 << 20, "total": 200 << 20},
        ]})),
    );
    let download = form.download.clone().unwrap();
    assert_eq!(download.fraction(), Some(0.25));
    assert!(download.sentence().contains("50 of 200 MiB"));
    form.answer(
        "catalog.downloads",
        Ok(json!({"downloads": [{"os": "debian-13", "state": "done", "path": "/c/d"}]})),
    );
    assert!(form.chosen().unwrap().cached);
    assert!(!form.watching());
    form.check(Page::System).unwrap();

    let sent = arguments(&form);
    assert_eq!(sent["os"], "debian-13");
    assert_eq!(sent["cloud-init"], true);
    assert!(!sent.contains_key("guest") && !sent.contains_key("iso"));
    assert!(!sent.contains_key("guest-user"), "the host's own name");
    form.guest_user = "tester".into();
    assert_eq!(arguments(&form)["guest-user"], "tester");
    // Turned off: said, since the catalog turns it on by default.
    form.cloud_init = false;
    let sent = arguments(&form);
    assert_eq!(sent["cloud-init"], false);
    assert!(!sent.contains_key("guest-user"));
}

#[test]
fn a_failed_download_is_said() {
    let mut form = form();
    form.source = Source::CloudImage;
    form.choose("freebsd-15");
    form.answer("catalog.download", Err("no network".into()));
    let download = form.download.clone().unwrap();
    assert!(!download.running());
    assert!(download.sentence().contains("no network"));
    // Another OS's progress isn't taken for this one's.
    form.answer(
        "catalog.download",
        Ok(json!({"os": "debian-13", "state": "downloading"})),
    );
    assert_eq!(form.download.unwrap().os, "freebsd-15");
}

#[test]
fn a_linux_live_iso_can_run_without_a_disk() {
    let mut form = form();
    form.source = Source::Installer;
    form.choose("debian-13");
    assert!(form.check(Page::Install).unwrap_err().contains("ISO"));
    form.image = "/isos/debian-live.iso".into();
    form.disk = DiskChoice::None;
    let sent = arguments(&form);
    assert_eq!(
        (&sent["iso"], &sent["disk-gib"]),
        (&json!("/isos/debian-live.iso"), &json!(0))
    );
    assert!(!sent.contains_key("cloud-init") || sent["cloud-init"] == false);
    assert!(form.summary().join(" ").contains("with no disk"));
    assert!(!form.pages().contains(&Page::Capacity));
    assert!(!form.sets_up_account());
}

#[test]
fn windows_installs_unattended_with_a_made_or_own_password() {
    let mut form = form();
    form.source = Source::Installer;
    form.choose("windows-11");
    assert_eq!(
        (form.source, form.unattended, form.tpm),
        (Source::Installer, true, true)
    );
    assert!(form.pages().contains(&Page::Account));
    form.image = "/isos/win11.iso".into();
    let sent = arguments(&form);
    assert_eq!(
        (&sent["iso"], &sent["unattended"], &sent["tpm"]),
        (&json!("/isos/win11.iso"), &json!(true), &json!(true))
    );
    assert!(!sent.contains_key("password"), "made by vmcraft");
    assert!(form.summary().join(" ").contains("keyring"));

    form.own_password = true;
    assert!(form.check(Page::Account).unwrap_err().contains("password"));
    form.password = Secret(Zeroizing::new("My own pass 1!".into()));
    assert_eq!(arguments(&form)["password"], "My own pass 1!");
    assert_eq!(format!("{:?}", form.password), "\"***\"");
    assert!(!format!("{form:?}").contains("My own pass"));

    // Edition and key only in Custom.
    form.edition = "Windows 11 Enterprise".into();
    assert!(!arguments(&form).contains_key("edition"));
    form.mode = Mode::Custom;
    assert_eq!(arguments(&form)["edition"], "Windows 11 Enterprise");

    // Evaluation media: said, and no key is sent even if one was typed.
    form.product_key = MADE_UP_CODE.into();
    form.evaluation = true;
    let sent = arguments(&form);
    assert_eq!(sent["evaluation"], true);
    assert!(!sent.contains_key("product-key"));
    form.evaluation = false;
    assert_eq!(arguments(&form)["product-key"], MADE_UP_CODE);
    form.product_key.clear();

    // Turned off: Setup asks its questions.
    form.unattended = false;
    let sent = arguments(&form);
    assert_eq!(sent["unattended"], false);
    assert!(!sent.contains_key("password") && !sent.contains_key("edition"));
    form.evaluation = true;
    assert!(!arguments(&form).contains_key("evaluation"));
    form.evaluation = false;
    assert!(form.windows_note().unwrap().contains("Load driver"));

    // Without swtpm, Windows 11 can't be chosen.
    let mut bare = NewVmForm::new(Ok(json!({"qemu_img": "/q"})), Ok(catalog()));
    bare.choose("windows-11");
    assert!(bare.check(Page::System).unwrap_err().contains("swtpm"));
}

#[test]
fn another_os_starts_as_before() {
    let mut form = form();
    form.name = "Mine".into();
    form.choose("");
    assert_eq!(form.source, Source::Empty);
    assert_eq!(
        arguments(&form),
        *json!({"name": "Mine", "folder": "/home/someone/vmcraft", "guest": "linux",
                "memory-mib": 2048, "cpus": 2, "disk-gib": 64})
        .as_object()
        .unwrap()
    );
    // Custom's Disk page: a copy of an existing image.
    form.mode = Mode::Custom;
    form.disk = DiskChoice::Existing;
    assert!(form.accept().unwrap_err().contains("disk image"));
    form.disk_image = "/images/debian.qcow2".into();
    form.cloud_init = true;
    let sent = arguments(&form);
    assert_eq!(
        (&sent["disk-image"], &sent["cloud-init"]),
        (&json!("/images/debian.qcow2"), &json!(true))
    );
    form.guest = "windows".into();
    assert!(!arguments(&form).contains_key("cloud-init"));
    form.memory_mib = "lots".into();
    assert!(form.accept().unwrap_err().contains("memory"));
    form.memory_mib = "2048".into();
    form.name = " ".into();
    assert!(form.accept().unwrap_err().contains("name"));
}

#[test]
fn choosing_another_os_renames_only_a_name_it_gave() {
    let mut form = form();
    form.choose("debian-13");
    form.choose("fedora-45");
    assert_eq!(form.name, "Fedora 45");
    form.name = "My box".into();
    form.choose("debian-13");
    assert_eq!(form.name, "My box");
}

#[test]
fn custom_can_make_a_vm_for_an_older_qemu() {
    let mut with_machines = info();
    with_machines["machine_versions"] = json!(["11.2", "10.1", "8.2", "bad;one"]);
    with_machines["deprecated_machines"] = json!(["8.2"]);
    let mut form = NewVmForm::new(Ok(with_machines), Ok(catalog()));
    assert_eq!(form.machine_versions, ["11.2", "10.1", "8.2"]);
    assert_eq!(
        form.machine_version, "11.2",
        "this QEMU's newest by default"
    );
    assert_eq!(
        form.machine_words("11.2"),
        "QEMU 11.2 and newer (this computer's)"
    );
    assert_eq!(
        form.machine_words("8.2"),
        "QEMU 8.2 and newer (deprecated by this QEMU)"
    );
    assert_eq!(form.machine_words("10.1"), "QEMU 10.1 and newer");
    form.name = "Mine".into();
    form.choose("");
    assert!(!arguments(&form).contains_key("machine-version"));

    form.machine_version = "8.2".into();
    assert!(
        !arguments(&form).contains_key("machine-version"),
        "Typical always takes the newest"
    );
    form.mode = Mode::Custom;
    assert_eq!(arguments(&form)["machine-version"], "8.2");
    assert!(
        form.summary()
            .iter()
            .any(|line| line.contains("QEMU 8.2 and newer")),
        "{:?}",
        form.summary()
    );
    form.machine_version = "11.2".into();
    assert!(!arguments(&form).contains_key("machine-version"));
    // An older host's form, or one that lists nothing, sends nothing either.
    assert!(self::form().machine_versions.is_empty());
}

#[test]
fn isolated_asks_what_this_computer_gives_and_makes_it_partially() {
    let mut form = form();
    assert!(!form.isolated(), "Regular by default");
    form.ask_fit();
    assert!(form.take_request().is_none(), "nothing asked for Regular");
    form.sharing = "isolated".into();
    form.ask_fit();
    let (id, asked) = form.take_request().unwrap();
    assert_eq!(id, "host.isolation-fit");
    assert_eq!(asked["cpus"], 2);
    form.ask_fit();
    assert!(form.take_request().is_none(), "asked once per size");
    form.answer(
        "host.isolation-fit",
        Ok(json!({
            "preset": "partially-isolated", "label": "Partially isolated",
            "rows": [
                {"item": "Dedicated cores", "state": "ok", "detail": "2 of 4."},
                {"item": "Cache and memory bandwidth", "state": "off", "detail": "Not here."},
            ],
            "cores_total": 4, "cores_vm": 1, "emulator_core": true, "cores_left": 2,
        })),
    );
    let fit = form.fit.clone().unwrap();
    assert!(fit.partial());
    assert_eq!(
        fit.remain(),
        "2 of 4 cores remain for this computer and other VMs"
    );
    assert!(
        fit.cost().contains("Holds 2 of this computer's 4 cores"),
        "{}",
        fit.cost()
    );
    assert_eq!(
        form.isolation_summary(),
        "Partially isolated: everything but cache and memory bandwidth, which this computer can't give."
    );
    // A new size asks again.
    form.cpus = "4".into();
    form.ask_fit();
    assert_eq!(form.take_request().unwrap().1["cpus"], 4);

    form.name = "Mine".into();
    form.choose("");
    assert!(
        !arguments(&form).contains_key("isolation"),
        "Typical always makes a Regular VM"
    );
    form.mode = Mode::Custom;
    let made = arguments(&form);
    assert_eq!(made["isolation"], "isolated");
    assert_eq!(made["partial"], true);
}

#[test]
fn isolated_can_t_go_on_where_nothing_can_be_given() {
    let mut form = form();
    form.mode = Mode::Custom;
    form.page = Page::Isolation;
    form.sharing = "isolated".into();
    form.answer(
        "host.isolation-fit",
        Ok(json!({"preset": "regular", "rows": []})),
    );
    assert!(form.go_next().is_err());
    form.sharing = "regular".into();
    assert!(form.go_next().is_ok());
}

#[test]
fn custom_s_processors_network_and_disk_reach_vm_create() {
    let mut with_host = info();
    with_host["threads"] = json!(8);
    with_host["memory_mib"] = json!(16384);
    let mut form = NewVmForm::new(Ok(with_host), Ok(catalog()));
    form.mode = Mode::Custom;
    form.name = "Mine".into();
    form.source = Source::Installer;
    form.image = "/isos/debian.iso".into();
    form.choose("debian-13");
    assert_eq!((form.sockets.as_str(), form.cores.as_str()), ("1", "4"));
    assert_eq!(form.threads, 8);

    // Two processors of three cores: six in all, sent as cores per socket.
    form.sockets = "2".into();
    form.cores = "3".into();
    form.processors_changed();
    assert_eq!(form.cpus, "6");
    let sent = arguments(&form);
    assert_eq!(
        (&sent["cpus"], &sent["cores-per-socket"]),
        (&json!(6), &json!(3))
    );
    assert!(!sent.contains_key("network") && !sent.contains_key("disk-bus"));

    // The memory slider's marks: the OS's and this computer's.
    let guide = form.memory_guide();
    assert_eq!(
        (guide.recommended, guide.host, guide.most_recommended),
        (Some(4096), Some(16384), Some(8192))
    );

    // A bridged network needs one chosen; network.list gives them.
    form.network_kind = "bridged".into();
    assert!(
        form.check(Page::Network)
            .unwrap_err()
            .contains("bridged network")
    );
    form.answer(
        "network.list",
        Ok(json!({"networks": [{"name": "lan", "mode": "bridged"},
                               {"name": "lab", "mode": "host-only"}]})),
    );
    assert_eq!(form.networks_of_kind().len(), 1);
    form.network = "lan".into();
    form.check(Page::Network).unwrap();
    assert_eq!(arguments(&form)["network"], "lan");
    form.network_kind = "none".into();
    assert_eq!(arguments(&form)["network"], "disconnected");

    // The disk's bus, and its room taken now.
    form.disk_bus = "nvme".into();
    form.allocate = true;
    let sent = arguments(&form);
    assert_eq!(
        (&sent["disk-bus"], &sent["allocate"]),
        (&json!("nvme"), &json!(true))
    );
    let rows = form.ready_rows();
    let row = |name: &str| {
        rows.iter()
            .find(|(label, _)| *label == name)
            .map(|(_, value)| value.clone())
            .unwrap()
    };
    assert_eq!(row("Hard disk"), "80 GiB, NVMe, all its room taken now");
    assert_eq!(row("Network adapter"), "Not connected");
    assert_eq!(row("Processors"), "6 (2 processors with 3 cores each)");
    assert_eq!(row("Install from"), "/isos/debian.iso");
    // Only a new, empty disk is allocated now; Typical sends none of Custom's choices.
    form.disk = DiskChoice::Existing;
    form.disk_image = "/images/a.qcow2".into();
    assert!(!arguments(&form).contains_key("allocate"));
    form.disk = DiskChoice::New;
    form.mode = Mode::Typical;
    let sent = arguments(&form);
    for key in ["network", "disk-bus", "cores-per-socket"] {
        assert!(!sent.contains_key(key), "{key}");
    }
    assert_eq!(
        sent["allocate"], true,
        "Typical's Disk Size page has it too"
    );
}

#[test]
fn windows_without_virtio_win_is_offered_sata() {
    let mut bare = NewVmForm::new(Ok(json!({"qemu_img": "/q", "swtpm": "/s"})), Ok(catalog()));
    bare.source = Source::Installer;
    bare.choose("windows-11");
    assert_eq!(bare.recommended_bus(), "sata");
    assert_eq!(form().recommended_bus(), "virtio-scsi");
    // Windows can't go without a disk.
    bare.mode = Mode::Custom;
    bare.disk = DiskChoice::None;
    assert!(bare.check(Page::Disk).unwrap_err().contains("disk"));
}

/// A Custom form on the Network page with Bridged chosen, on a computer whose only
/// networks are `taken`.
fn bridging(taken: &[(&str, &str)]) -> NewVmForm {
    let mut form = form();
    form.mode = Mode::Custom;
    form.name = "Mine".into();
    form.source = Source::Installer;
    form.image = "/isos/debian.iso".into();
    form.choose("debian-13");
    form.network_kind = "bridged".into();
    let networks: Vec<Value> = taken
        .iter()
        .map(|(name, mode)| json!({"name": name, "mode": mode}))
        .collect();
    form.answer("network.list", Ok(json!({ "networks": networks })));
    form
}

#[test]
fn bridged_with_no_bridged_network_picks_an_adapter_and_makes_one() {
    let mut form = bridging(&[("lab", "host-only")]);
    assert!(form.makes_bridge());
    assert!(form.check(Page::Network).unwrap_err().contains("adapters"));

    // The default route's adapter is chosen when it can bridge; Wi-Fi can't.
    form.answer(
        "host.adapters",
        Ok(json!({"adapters": [
            {"name": "wlp2s0", "usable": false, "problem": "It's a Wi-Fi adapter.",
             "default_route": false},
            {"name": "enp3s0", "usable": true, "problem": null, "default_route": true},
            {"name": "enp4s0", "usable": true, "problem": null, "default_route": false},
        ]})),
    );
    assert_eq!(form.bridge_adapter, "enp3s0");
    let names: Vec<&str> = form.bridgeable().iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["enp3s0", "enp4s0"]);
    form.check(Page::Network).unwrap();

    form.bridge_adapter = "enp4s0".into();
    let bridge = form.bridge_to_make().unwrap();
    assert_eq!(bridge["name"], "bridged-enp4s0");
    assert_eq!(bridge["mode"], "bridged");
    assert_eq!(bridge["adapter"], "enp4s0");
    assert_eq!(arguments(&form)["network"], "bridged-enp4s0");
    assert!(
        form.notes()
            .iter()
            .any(|n| n.contains("bridged network bridged-enp4s0"))
    );

    // Wi-Fi isn't taken, even when typed in.
    form.bridge_adapter = "wlp2s0".into();
    assert!(form.bridge_to_make().is_none());
    assert!(
        form.check(Page::Network)
            .unwrap_err()
            .contains("Choose the adapter")
    );

    // Once made, the form uses it as any other network: a refused VM doesn't make it
    // twice.
    form.bridge_adapter = "enp3s0".into();
    form.bridge_made("bridged-enp3s0");
    assert!(!form.makes_bridge());
    assert!(form.bridge_to_make().is_none());
    assert_eq!(arguments(&form)["network"], "bridged-enp3s0");
}

#[test]
fn the_new_bridge_s_name_is_free_and_clean() {
    let mut form = bridging(&[("bridged-enp3s0", "nat"), ("bridged-enp3s0-2", "private")]);
    form.answer(
        "host.adapters",
        Ok(json!({"adapters": [
            {"name": "enp3s0", "problem": null, "default_route": true},
            {"name": "Eth.0_X", "problem": null, "default_route": false},
        ]})),
    );
    assert_eq!(form.new_bridge_name().as_deref(), Some("bridged-enp3s0-3"));
    form.bridge_adapter = "Eth.0_X".into();
    assert_eq!(form.new_bridge_name().as_deref(), Some("bridged-eth-0-x"));
}

#[test]
fn no_adapter_that_can_bridge_says_so() {
    let mut form = bridging(&[]);
    form.answer(
        "host.adapters",
        Ok(json!({"adapters": [{"name": "wlp2s0", "problem": "Wi-Fi.", "default_route": true}]})),
    );
    assert_eq!(form.bridge_adapter, "");
    assert!(
        form.check(Page::Network)
            .unwrap_err()
            .contains("None of this computer's adapters")
    );
    let mut broken = bridging(&[]);
    broken.answer("host.adapters", Err("no sysfs".into()));
    assert_eq!(broken.adapters_error.as_deref(), Some("no sysfs"));
    assert!(broken.check(Page::Network).is_err());
    // An existing bridged network is chosen as before: nothing is made.
    let mut lan = bridging(&[("lan", "bridged")]);
    assert!(!lan.makes_bridge());
    lan.network = "lan".into();
    assert!(lan.bridge_to_make().is_none());
}

/// A form for Debian from an ISO, with these networks and the helper running or not.
fn with_networks(networks: Value, helper: Result<Value, String>) -> NewVmForm {
    let mut form = form();
    form.name = "Mine".into();
    form.source = Source::Installer;
    form.image = "/isos/debian.iso".into();
    form.choose("debian-13");
    form.answer("network.list", Ok(json!({ "networks": networks })));
    form.answer("host.setup-status", helper);
    form
}

fn running(on: bool) -> Result<Value, String> {
    Ok(json!({"network_helper": {"running": on, "forwarding_blocked_by": []}}))
}

#[test]
fn new_vms_get_the_shared_nat_network_when_there_is_one() {
    let networks = json!([
        {"name": "lab", "mode": "host-only"},
        {"name": "office", "mode": "nat"},
        {"name": "shared-nat", "mode": "nat"},
    ]);
    // Typical: the default network made by Set Up This Computer, said on the Ready page.
    let form = with_networks(networks.clone(), running(true));
    assert_eq!(arguments(&form)["network"], "shared-nat");
    assert!(
        form.ready_rows()
            .contains(&("Network adapter", "NAT (shared-nat)".to_owned()))
    );
    assert!(
        form.notes()
            .iter()
            .any(|n| n.contains("faster than the VM's own NAT"))
    );

    // Custom starts on it too, and keeps the VM's own NAT once chosen.
    let mut form = with_networks(networks.clone(), running(true));
    form.mode = Mode::Custom;
    assert_eq!(form.network, "shared-nat");
    form.network = String::new();
    form.answer("network.list", Ok(json!({ "networks": networks })));
    assert!(
        !arguments(&form).contains_key("network"),
        "the VM's own NAT"
    );
    assert!(!form.notes().iter().any(|n| n.contains("faster")));

    // Another NAT network when the default isn't there.
    let form = with_networks(json!([{"name": "office", "mode": "nat"}]), running(true));
    assert_eq!(arguments(&form)["network"], "office");
}

#[test]
fn the_vm_s_own_nat_stays_without_a_shared_one_or_the_helper() {
    let shared = json!([{"name": "shared-nat", "mode": "nat"}]);
    for (networks, helper) in [
        (json!([{"name": "lab", "mode": "host-only"}]), running(true)),
        (shared.clone(), running(false)),
        (shared.clone(), Ok(json!({}))),
        // A firewall drops what the VMs would send out, or an older helper can't say.
        (
            shared.clone(),
            Ok(json!({"network_helper": {"running": true,
                      "forwarding_blocked_by": ["ip filter FORWARD"]}})),
        ),
        (
            shared.clone(),
            Ok(json!({"network_helper": {"running": true, "forwarding_blocked_by": null}})),
        ),
        (shared, Err("no agent".to_owned())),
    ] {
        let form = with_networks(networks, helper);
        assert!(!arguments(&form).contains_key("network"));
        assert!(
            form.ready_rows()
                .contains(&("Network adapter", "NAT".to_owned()))
        );
    }
}
