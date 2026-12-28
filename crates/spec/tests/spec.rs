//! Reading, writing and validating whole specs.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use serde_json::{Value, json};
use spec::{
    Arch, Autostart, DiskBus, Firmware, GuestFamily, HugePageSize, Isolation, MAX_SPEC_LEN,
    MachineType, NetworkAttachment, NicModel, Preset, Protocol, SPEC_VERSION, SpecError, SsdReport,
    VmSpec, is_share_name,
};

const V1_WINDOWS_11: &str = include_str!("data/v1-windows-11.json");
const V2_LINUX_SERVER: &str = include_str!("data/v2-linux-server.json");

fn example() -> Value {
    serde_json::from_str(V1_WINDOWS_11).unwrap()
}

/// Reads `example()` changed by `change`.
fn read_changed(change: impl FnOnce(&mut Value)) -> Result<VmSpec, SpecError> {
    let mut value = example();
    change(&mut value);
    VmSpec::from_json(&value.to_string())
}

fn problem_fields(result: Result<VmSpec, SpecError>) -> Vec<String> {
    match result {
        Err(SpecError::Invalid(problems)) => problems.into_iter().map(|p| p.field).collect(),
        other => panic!("expected validation problems, got {other:?}"),
    }
}

#[test]
fn a_v1_spec_reads_with_every_field() {
    let spec = VmSpec::from_json(V1_WINDOWS_11).unwrap();
    assert_eq!(spec.spec_version, SPEC_VERSION);
    assert_eq!(spec.name, "Windows 11 dev box");
    assert_eq!(spec.guest.family, GuestFamily::Windows);
    assert_eq!(spec.guest.variant.as_deref(), Some("windows-11"));
    assert_eq!(spec.arch, Arch::X86_64);
    assert_eq!(spec.machine.kind, MachineType::Q35);
    assert_eq!(spec.machine.version, "8.2");
    assert_eq!(spec.cpu.count, 4);
    assert_eq!(spec.memory_mib, 8192);
    assert_eq!(spec.firmware, Firmware::Uefi { secure_boot: true });
    assert!(spec.tpm);
    let disk = &spec.disks[0];
    assert_eq!(disk.file.as_str(), "disks/disk0.qcow2");
    assert_eq!(disk.bus, DiskBus::VirtioScsi);
    assert_eq!(disk.report_ssd, SsdReport::Automatic);
    assert_eq!(spec.cdroms[0].boot_order, Some(2));
    assert_eq!(spec.nics[0].model, NicModel::E1000e);
    assert_eq!(spec.nics[0].mac.to_string(), "52:54:00:3a:9c:01");
    assert_eq!(
        spec.nics[0].network,
        NetworkAttachment::Nat { forwards: vec![] }
    );
    assert_eq!(spec.isolation, Isolation::default());
}

#[test]
fn writing_and_reading_back_gives_the_same_spec() {
    let spec = VmSpec::from_json(V1_WINDOWS_11).unwrap();
    let written = spec.to_json().unwrap();
    assert!(written.ends_with('\n'));
    assert_eq!(VmSpec::from_json(&written).unwrap(), spec);
}

#[test]
fn optional_fields_take_their_defaults() {
    let spec = read_changed(|v| {
        let o = v.as_object_mut().unwrap();
        for key in ["tpm", "cdroms", "nics", "isolation"] {
            o.remove(key);
        }
        let disk = v["disks"][0].as_object_mut().unwrap();
        for key in ["report_ssd", "discard", "boot_order"] {
            disk.remove(key);
        }
    })
    .unwrap();
    assert!(!spec.tpm);
    assert!(spec.cdroms.is_empty() && spec.nics.is_empty());
    assert_eq!(spec.isolation, Isolation::default());
    assert_eq!(spec.disks[0].report_ssd, SsdReport::Automatic);
    assert!(spec.disks[0].discard, "TRIM is on by default");
    assert_eq!(spec.disks[0].boot_order, None);
    assert_eq!(spec.displays, 1, "one display unless asked");
}

#[test]
fn displays_are_written_only_when_more_than_one_and_checked() {
    let spec = read_changed(|_| {}).unwrap();
    assert!(!spec.to_json().unwrap().contains("displays"));
    let two = read_changed(|v| v["displays"] = serde_json::json!(2)).unwrap();
    assert_eq!(two.displays, 2);
    assert!(two.to_json().unwrap().contains("\"displays\": 2"));
    for bad in [0, 5] {
        assert_eq!(
            problem_fields(read_changed(|v| v["displays"] = serde_json::json!(bad))),
            ["displays"]
        );
    }
    assert!(read_changed(|v| v["displays"] = serde_json::json!(300)).is_err());
}

#[test]
fn unknown_fields_are_refused_at_every_level() {
    for path in [
        "",
        "/machine",
        "/firmware",
        "/disks/0",
        "/nics/0/network",
        "/guest",
    ] {
        let result = read_changed(|v| {
            v.pointer_mut(path)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("surprise".into(), json!(1));
        });
        assert!(
            matches!(result, Err(SpecError::Shape(ref m)) if m.contains("surprise")),
            "{path:?}: {result:?}"
        );
    }
}

#[test]
fn unknown_fields_beside_empty_variants_are_refused() {
    for (field, value) in [
        ("firmware", json!({"type": "bios", "surprise": 1})),
        (
            "nics",
            json!([{"id": "net0", "model": "virtio-net", "mac": "52:54:00:00:00:01",
                         "network": {"mode": "disconnected", "surprise": 1}}]),
        ),
    ] {
        let result = read_changed(|v| v[field] = value);
        assert!(
            matches!(result, Err(SpecError::Shape(_))),
            "{field}: {result:?}"
        );
    }
}

#[test]
fn newer_specs_are_refused_with_a_clear_message() {
    let error = read_changed(|v| v["spec_version"] = json!(SPEC_VERSION + 1)).unwrap_err();
    assert_eq!(
        error,
        SpecError::NewerVersion {
            found: u64::from(SPEC_VERSION) + 1,
            supported: SPEC_VERSION
        }
    );
    assert!(error.to_string().contains(vm_core::formats::NEWER_WORDS));
}

#[test]
fn hostile_text_is_refused_without_crashing() {
    assert_eq!(
        VmSpec::from_json(&" ".repeat(MAX_SPEC_LEN + 1)),
        Err(SpecError::TooLarge)
    );
    assert!(matches!(
        VmSpec::from_json("{\"spec_version\": 1,"),
        Err(SpecError::Json { line: 1, .. })
    ));
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(matches!(
        VmSpec::from_json(&deep),
        Err(SpecError::Json { .. })
    ));
    assert_eq!(VmSpec::from_json("[]"), Err(SpecError::MissingVersion));
    for text in ["", "null", "\"\u{0}\"", "\u{feff}{}"] {
        assert!(VmSpec::from_json(text).is_err(), "{text:?}");
    }
}

#[test]
fn bad_values_are_reported_by_field() {
    type Change = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, Change)> = vec![
        ("name", Box::new(|v| v["name"] = json!("  "))),
        ("name", Box::new(|v| v["name"] = json!(" padded"))),
        ("name", Box::new(|v| v["name"] = json!("a".repeat(101)))),
        ("name", Box::new(|v| v["name"] = json!("tab\there"))),
        (
            "id",
            Box::new(|v| v["id"] = json!("00000000-0000-0000-0000-000000000000")),
        ),
        (
            "guest.variant",
            Box::new(|v| v["guest"]["variant"] = json!("Windows 11")),
        ),
        (
            "machine.type",
            Box::new(|v| v["machine"]["type"] = json!("virt")),
        ),
        (
            "machine.version",
            Box::new(|v| v["machine"]["version"] = json!("8")),
        ),
        (
            "machine.version",
            Box::new(|v| v["machine"]["version"] = json!("8.2.1")),
        ),
        ("cpu.count", Box::new(|v| v["cpu"]["count"] = json!(0))),
        ("cpu.count", Box::new(|v| v["cpu"]["count"] = json!(1025))),
        (
            "cpu.model",
            Box::new(|v| v["cpu"]["model"] = json!("host; rm -rf /")),
        ),
        ("memory_mib", Box::new(|v| v["memory_mib"] = json!(8))),
        (
            "disks[0].id",
            Box::new(|v| v["disks"][0]["id"] = json!("Disk 0")),
        ),
        (
            "cdroms[0].image",
            Box::new(|v| v["cdroms"][0]["image"] = json!("")),
        ),
        (
            "nics[0].network.network",
            Box::new(|v| v["nics"][0]["network"] = json!({"mode": "private", "network": "../x"})),
        ),
        (
            "nics[0].network.network",
            Box::new(|v| {
                v["nics"][0]["network"] = json!({"mode": "nat-network", "network": "Lab"})
            }),
        ),
    ];
    for (field, change) in cases {
        assert_eq!(problem_fields(read_changed(change)), [field], "{field}");
    }
}

#[test]
fn aarch64_needs_the_virt_machine_and_uefi() {
    let fields = problem_fields(read_changed(|v| {
        v["arch"] = json!("aarch64");
        v["firmware"] = json!({"type": "bios"});
    }));
    assert_eq!(fields, ["machine.type", "firmware"]);
}

#[test]
fn duplicate_ids_files_boot_orders_and_macs_are_refused() {
    let fields = problem_fields(read_changed(|v| {
        let disk = v["disks"][0].clone();
        v["disks"].as_array_mut().unwrap().push(disk);
        v["cdroms"][0]["id"] = json!("disk0");
        let nic = v["nics"][0].clone();
        v["nics"].as_array_mut().unwrap().push(nic);
    }));
    assert_eq!(
        fields,
        [
            "disks[1].id",
            "disks[1].file",
            "disks[1].boot_order",
            "cdroms[0].id",
            "nics[1].id",
            "nics[1].mac"
        ]
    );
}

#[test]
fn disk_files_that_leave_the_bundle_never_read() {
    for file in [
        "../outside.qcow2",
        "/etc/shadow",
        "disks/../../x",
        "C:/x.qcow2",
        "NUL",
    ] {
        let result = read_changed(|v| v["disks"][0]["file"] = json!(file));
        assert!(matches!(result, Err(SpecError::Shape(_))), "{file:?}");
    }
}

#[test]
fn bad_macs_never_read() {
    for mac in [
        "01:00:5e:00:00:01",
        "00:00:00:00:00:00",
        "52:54:00:3a:9c",
        "zz",
    ] {
        let result = read_changed(|v| v["nics"][0]["mac"] = json!(mac));
        assert!(matches!(result, Err(SpecError::Shape(_))), "{mac:?}");
    }
}

#[test]
fn an_invalid_spec_is_never_written() {
    let mut spec = VmSpec::from_json(V1_WINDOWS_11).unwrap();
    spec.memory_mib = 0;
    assert!(matches!(spec.to_json(), Err(SpecError::Invalid(_))));
}

#[test]
fn every_problem_is_reported_at_once() {
    let mut spec = VmSpec::from_json(V1_WINDOWS_11).unwrap();
    spec.name = String::new();
    spec.cpu.count = 0;
    spec.memory_mib = 0;
    assert_eq!(spec.problems().len(), 3);
    let message = spec.validate().unwrap_err().to_string();
    assert!(
        message.starts_with("the spec has 3 problem(s): name: "),
        "{message}"
    );
}

#[test]
fn ids_vmcraft_uses_itself_are_refused() {
    let fields = problem_fields(read_changed(|v| v["cdroms"][0]["id"] = json!("scsi0")));
    assert_eq!(fields, ["cdroms[0].id"]);
}

#[test]
fn a_v2_spec_reads_with_every_network_mode() {
    let spec = VmSpec::from_json(V2_LINUX_SERVER).unwrap();
    let networks: Vec<&NetworkAttachment> = spec.nics.iter().map(|n| &n.network).collect();
    let NetworkAttachment::Nat { forwards } = networks[0] else {
        panic!("{:?}", networks[0]);
    };
    assert_eq!(forwards.len(), 2);
    assert_eq!(forwards[0].protocol, Protocol::Tcp);
    assert_eq!(
        forwards[0].host_address.to_string(),
        "127.0.0.1",
        "the default"
    );
    assert_eq!((forwards[0].host_port, forwards[0].guest_port), (2222, 22));
    assert_eq!(forwards[1].host_address.to_string(), "0.0.0.0");
    let named: Vec<Option<&str>> = networks.iter().map(|n| n.network()).collect();
    assert_eq!(
        named,
        [
            None,
            Some("lab-nat"),
            Some("office"),
            Some("host"),
            Some("cluster"),
            None
        ]
    );
    let written = spec.to_json().unwrap();
    assert_eq!(VmSpec::from_json(&written).unwrap(), spec);
}

#[test]
fn port_forwards_are_checked() {
    let forward =
        |port: u16, host: u16| json!({"protocol": "tcp", "host_port": host, "guest_port": port});
    let fields = problem_fields(read_changed(|v| {
        v["nics"][0]["network"] = json!({"mode": "nat", "forwards": [forward(22, 2222), forward(80, 2222), forward(0, 8080)]});
    }));
    assert_eq!(
        fields,
        ["nics[0].network.forwards[1]", "nics[0].network.forwards[2]"]
    );
    let many: Vec<Value> = (1..=65).map(|n| forward(22, n)).collect();
    let fields = problem_fields(read_changed(|v| {
        v["nics"][0]["network"] = json!({"mode": "nat", "forwards": many});
    }));
    assert_eq!(fields, ["nics[0].network.forwards"]);
    // The same port over UDP, or on another address, is another forward.
    assert!(
        read_changed(|v| {
            v["nics"][0]["network"] = json!({"mode": "nat", "forwards": [
                forward(53, 5353),
                {"protocol": "udp", "host_port": 5353, "guest_port": 53},
                {"protocol": "tcp", "host_address": "::1", "host_port": 5353, "guest_port": 53}
            ]});
        })
        .is_ok()
    );
}

#[test]
fn virtio_devices_replace_plain_ones_when_chosen() {
    let mut spec = VmSpec::from_json(V1_WINDOWS_11).unwrap();
    assert!(spec.has_plain_devices(), "VGA and an e1000e adapter");
    let mac = spec.nics[0].mac;
    spec.virtio_at_next_start = true;
    let text = spec.to_json().unwrap();
    assert!(text.contains("virtio_at_next_start"));
    assert!(!text.contains("\"virtio_gpu\""), "written only when set");
    spec.switch_to_virtio();
    assert!(spec.virtio_gpu && !spec.virtio_at_next_start);
    assert_eq!(spec.nics[0].model, NicModel::VirtioNet);
    assert_eq!(spec.nics[0].mac, mac);
    assert!(!spec.has_plain_devices());
    let back = VmSpec::from_json(&spec.to_json().unwrap()).unwrap();
    assert_eq!(back, spec);

    // Linux guests have virtio-vga already: only the e1000e adapter is plain.
    let mut linux = VmSpec::from_json(V2_LINUX_SERVER).unwrap();
    assert!(linux.has_plain_devices());
    linux.switch_to_virtio();
    assert!(!linux.virtio_gpu, "virtio-vga already");
    assert!(!linux.has_plain_devices());
}

#[test]
fn graphics_3d_are_written_only_when_on() {
    let mut spec = VmSpec::from_json(V2_LINUX_SERVER).unwrap();
    assert!(!spec.graphics_3d);
    assert!(!spec.to_json().unwrap().contains("graphics_3d"));
    spec.graphics_3d = true;
    let back = VmSpec::from_json(&spec.to_json().unwrap()).unwrap();
    assert_eq!(back, spec);
}

const V3_LINUX_WORKSTATION: &str = include_str!("data/v3-linux-workstation.json");

#[test]
fn a_v3_spec_reads_autostart_shared_folders_and_usb() {
    let spec = VmSpec::from_json(V3_LINUX_WORKSTATION).unwrap();
    assert_eq!(
        spec.autostart,
        Some(Autostart {
            order: 2,
            delay_secs: 30,
            wait_for_agent: true
        })
    );
    assert_eq!(spec.shared_folders.len(), 2);
    assert_eq!(spec.shared_folders[0].name, "projects");
    assert!(!spec.shared_folders[0].read_only);
    assert!(spec.shared_folders[1].read_only);
    assert_eq!(
        (spec.usb[0].vendor.as_str(), spec.usb[0].product.as_str()),
        ("046d", "c52b")
    );
    assert!(spec.usb[0].auto_connect && !spec.usb[1].auto_connect);
    assert_eq!(spec.usb[1].serial.as_deref(), Some("4C530001231020115142"));
    // Written back the same.
    let again = VmSpec::from_json(&spec.to_json().unwrap()).unwrap();
    assert_eq!(again, spec);
}

#[test]
fn older_specs_have_no_autostart_shared_folders_or_usb_and_write_none() {
    for text in [V1_WINDOWS_11, V2_LINUX_SERVER] {
        let spec = VmSpec::from_json(text).unwrap();
        assert_eq!(spec.spec_version, SPEC_VERSION);
        assert!(spec.autostart.is_none() && spec.shared_folders.is_empty() && spec.usb.is_empty());
        let written = spec.to_json().unwrap();
        for field in ["autostart", "shared_folders", "\"usb\""] {
            assert!(!written.contains(field), "{field} in {written}");
        }
    }
}

#[test]
fn autostart_is_bounded_and_never_on_a_template() {
    let fields = problem_fields(read_changed(|v| {
        v["autostart"] = json!({"order": 1000, "delay_secs": 3601});
        v["template"] = json!(true);
    }));
    assert_eq!(
        fields,
        ["autostart.order", "autostart.delay_secs", "autostart"]
    );
    let spec = read_changed(|v| v["autostart"] = json!({})).unwrap();
    assert_eq!(
        spec.autostart,
        Some(Autostart {
            order: 0,
            delay_secs: 0,
            wait_for_agent: false
        })
    );
    assert!(read_changed(|v| v["autostart"] = json!({"when": "boot"})).is_err());
}

#[test]
fn shared_folders_need_good_names_and_absolute_paths() {
    let folder = |name: &str, path: &str| json!({"name": name, "host_path": path});
    let fields = problem_fields(read_changed(|v| {
        v["shared_folders"] = json!([
            folder("ok", "/srv/ok"),
            folder("OK", "/srv/other"),
            folder("-dash", "/srv/a"),
            folder("has space", "/srv/b"),
            folder(&"n".repeat(33), "/srv/c"),
            folder("rel", "relative/path"),
            folder("up", "/srv/../etc"),
            folder("ctl", "/srv/a\nb"),
            folder("win", "C:\\Users\\someone\\Shared"),
            folder("win2", "C:relative"),
        ]);
    }));
    assert_eq!(
        fields,
        [
            "shared_folders[1].name",
            "shared_folders[2].name",
            "shared_folders[3].name",
            "shared_folders[4].name",
            "shared_folders[5].host_path",
            "shared_folders[6].host_path",
            "shared_folders[7].host_path",
            "shared_folders[9].host_path",
        ]
    );
    let many: Vec<Value> = (0..17).map(|i| folder(&format!("f{i}"), "/srv")).collect();
    assert_eq!(
        problem_fields(read_changed(|v| v["shared_folders"] = json!(many))),
        ["shared_folders"]
    );
    assert!(is_share_name("Media_RO") && !is_share_name("_x") && !is_share_name(""));
}

#[test]
fn usb_rules_need_hex_ids_and_are_unique() {
    let fields = problem_fields(read_changed(|v| {
        v["usb"] = json!([
            {"vendor": "046d", "product": "c52b"},
            {"vendor": "046D", "product": "c52b"},
            {"vendor": "46d", "product": "zzzz"},
            {"vendor": "046d", "product": "c52b"},
            {"vendor": "046d", "product": "c52b", "serial": "has space"},
            {"vendor": "046d", "product": "c52b", "serial": "ABC"},
            {"vendor": "0781", "product": "5581", "label": " "},
        ]);
    }));
    assert_eq!(
        fields,
        [
            "usb[1].vendor",
            "usb[2].vendor",
            "usb[2].product",
            "usb[3]",
            "usb[4].serial",
            "usb[6].label",
        ]
    );
    assert!(read_changed(|v| v["usb"] = json!([{"vendor": "046d"}])).is_err());
}

#[test]
fn a_usb_rule_matches_its_device_and_serial() {
    let rule = |serial: Option<&str>| spec::UsbRule {
        vendor: "046d".into(),
        product: "0a64".into(),
        serial: serial.map(Into::into),
        label: None,
        auto_connect: false,
    };
    assert!(rule(None).matches("046D", "0a64", None));
    assert!(rule(None).matches("046d", "0a64", Some("A1")));
    assert!(!rule(None).matches("046d", "0a65", None));
    assert!(rule(Some("A1")).matches("046d", "0a64", Some("A1")));
    assert!(!rule(Some("A1")).matches("046d", "0a64", Some("B2")));
    assert!(!rule(Some("A1")).matches("046d", "0a64", None));
}

const V4_ISOLATED_DATABASE: &str = include_str!("data/v4-isolated-database.json");

#[test]
fn a_v4_spec_reads_isolation_disk_limits_and_sr_iov() {
    let spec = VmSpec::from_json(V4_ISOLATED_DATABASE).unwrap();
    assert_eq!(
        spec.isolation.preset(),
        Preset::Isolated,
        "a weight doesn't count"
    );
    assert_eq!(spec.isolation.cpu_weight, Some(400));
    assert_eq!(spec.isolation.huge_pages, Some(HugePageSize::M2));
    assert_eq!(spec.disks[0].limits, None);
    let limits = spec.disks[1].limits.unwrap();
    assert_eq!((limits.iops, limits.mib_per_sec), (Some(5000), Some(200)));
    assert!(spec.nics[0].sr_iov);
    let again = VmSpec::from_json(&spec.to_json().unwrap()).unwrap();
    assert_eq!(again, spec);
}

#[test]
fn a_v3_spec_becomes_regular_and_writes_no_isolation() {
    let spec = VmSpec::from_json(V3_LINUX_WORKSTATION).unwrap();
    assert_eq!(spec.isolation, Isolation::default());
    let written = spec.to_json().unwrap();
    for field in ["isolation", "limits", "sr_iov"] {
        assert!(!written.contains(field), "{field} in {written}");
    }
    let isolated = V3_LINUX_WORKSTATION.replace("\"regular\"", "\"isolated\"");
    let spec = VmSpec::from_json(&isolated).unwrap();
    assert_eq!(spec.isolation, Isolation::isolated());
}

#[test]
fn isolation_settings_are_checked() {
    let fields = |isolation: Value| problem_fields(read_changed(|v| v["isolation"] = isolation));
    assert_eq!(
        fields(json!({"emulator_core": true, "cache_share": true})),
        ["isolation.emulator_core", "isolation.cache_share"]
    );
    assert_eq!(fields(json!({"cpu_weight": 0})), ["isolation.cpu_weight"]);
    assert_eq!(
        fields(json!({"cpu_weight": 10001})),
        ["isolation.cpu_weight"]
    );
    // The example has 4 virtual CPUs: at most 400%.
    assert_eq!(
        fields(json!({"cpu_limit_percent": 401})),
        ["isolation.cpu_limit_percent"]
    );
    assert_eq!(
        fields(json!({"dedicated_cores": true, "cpu_limit_percent": 100})),
        ["isolation.cpu_limit_percent"]
    );
    assert!(read_changed(|v| v["isolation"] = json!({"cpu_limit_percent": 400})).is_ok());
    // 8192 MiB is eight 1 GiB pages, but not 8193.
    assert!(read_changed(|v| v["isolation"] = json!({"huge_pages": "1g"})).is_ok());
    assert_eq!(
        problem_fields(read_changed(|v| {
            v["isolation"] = json!({"huge_pages": "1g"});
            v["memory_mib"] = json!(8193);
        })),
        ["isolation.huge_pages"]
    );
    assert!(read_changed(|v| v["isolation"] = json!({"huge_pages": "4k"})).is_err());
    assert!(read_changed(|v| v["isolation"] = json!({"pinned": [1, 2]})).is_err());
    assert_eq!(
        fields(json!({"dedicated_cores": true, "saved": {"numa_bind": true}})),
        ["isolation.saved"]
    );
    assert_eq!(
        fields(json!({"saved": {"cpu_weight": 0, "saved": {"numa_bind": true}}})),
        ["isolation.saved.saved", "isolation.saved.cpu_weight"]
    );
}

#[test]
fn disk_limits_and_sr_iov_are_checked() {
    let fields = problem_fields(read_changed(|v| {
        v["disks"][0]["limits"] = json!({});
        v["nics"][0]["sr_iov"] = json!(true);
    }));
    assert_eq!(fields, ["disks[0].limits", "nics[0].sr_iov"]);
    let fields = problem_fields(read_changed(|v| {
        v["disks"][0]["limits"] = json!({"iops": 0, "mib_per_sec": 1_000_001});
    }));
    assert_eq!(
        fields,
        ["disks[0].limits.iops", "disks[0].limits.mib_per_sec"]
    );
}

#[test]
fn switching_between_regular_and_isolated_keeps_the_settings() {
    let mut isolation = Isolation {
        huge_pages: Some(HugePageSize::G1),
        cpu_weight: Some(50),
        ..Isolation::isolated()
    };
    assert_eq!(isolation.preset(), Preset::Custom);
    let custom = isolation.clone();
    isolation.to_regular();
    assert_eq!(isolation.preset(), Preset::Regular);
    assert!(!isolation.reserves());
    assert_eq!(isolation.cpu_weight, Some(50), "the weight stays");
    assert_eq!(
        isolation.saved.as_ref().unwrap().huge_pages,
        Some(HugePageSize::G1)
    );
    isolation.to_regular();
    assert!(
        isolation.saved.is_some(),
        "already Regular: nothing changes"
    );
    isolation.to_isolated();
    assert_eq!(isolation, custom, "the saved settings come back");
    let mut fresh = Isolation::default();
    fresh.to_isolated();
    assert_eq!(fresh, Isolation::isolated());
    assert!(fresh.reserves());
}

#[test]
fn isolated_without_some_of_its_settings_is_partially_isolated() {
    let partial = Isolation {
        cache_share: false,
        cpu_weight: Some(200),
        ..Isolation::isolated()
    };
    assert_eq!(partial.preset(), Preset::Partial);
    assert_eq!(partial.preset().label(), "Partially isolated");
    let cores_only = Isolation {
        dedicated_cores: true,
        ..Isolation::default()
    };
    assert_eq!(cores_only.preset(), Preset::Partial);
    // Without dedicated cores, or with something Isolated doesn't have, it is Custom.
    let pages_only = Isolation {
        huge_pages: Some(HugePageSize::M2),
        ..Isolation::default()
    };
    assert_eq!(pages_only.preset(), Preset::Custom);
    let big_pages = Isolation {
        huge_pages: Some(HugePageSize::G1),
        cache_share: false,
        ..Isolation::isolated()
    };
    assert_eq!(big_pages.preset(), Preset::Custom);
    // Switching to Regular and back keeps it partial.
    let mut switched = partial.clone();
    switched.to_regular();
    switched.to_isolated();
    assert_eq!(switched, partial);
}
