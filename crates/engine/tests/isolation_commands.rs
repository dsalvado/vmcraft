//! The isolation commands (M8.10): presets and single settings checked against a fake
//! host (4 cores of 2 threads, 2 MiB pages, no cache shares), Partially isolated VMs,
//! the compatibility rows, disk limits and SR-IOV. Nothing on the host changes.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn put(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    vm: String,
}

impl Lab {
    /// A VM with `cpus` virtual CPUs and no disk on a laptop-like fake host.
    fn new(cpus: u32) -> Self {
        let dir = TempDir::new().unwrap();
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
        host.qemu_img = Some(PathBuf::from("/nonexistent/qemu-img"));
        host.qemu_version = Some((8, 2));
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.logs = dir.path().join("logs");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        fs::create_dir_all(&host.runtime_root).unwrap();
        let mut lab = Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
            vm: String::new(),
        };
        let created = lab.create(json!({"name": "dev", "cpus": cpus})).unwrap();
        lab.vm = created["bundle"].as_str().unwrap().to_owned();
        lab
    }

    fn create(&mut self, extra: Value) -> Result<Value, CommandError> {
        let mut arguments = json!({"folder": self.dir.path(), "disk-gib": 0, "memory-mib": 256});
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        self.run("vm.create", arguments)
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn isolation(&mut self, extra: Value) -> Result<Value, CommandError> {
        let mut arguments = json!({"bundle": self.vm});
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        self.run("vm.isolation", arguments)
    }

    fn spec(&self) -> spec::VmSpec {
        bundle::Bundle::open(Path::new(&self.vm))
            .unwrap()
            .spec()
            .clone()
    }
}

fn refusal(result: Result<Value, CommandError>) -> String {
    match result {
        Err(CommandError::Disabled(why)) => why,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn row<'a>(rows: &'a Value, item: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row["item"] == item)
        .unwrap_or_else(|| panic!("no {item} row in {rows}"))
}

#[test]
fn isolated_is_refused_where_a_feature_is_missing_and_partial_keeps_the_rest() {
    let mut lab = Lab::new(2);
    let why = refusal(lab.isolation(json!({"preset": "isolated"})));
    assert!(why.contains("Cache and memory bandwidth"), "{why}");
    assert!(why.contains("partial"), "{why}");
    assert_eq!(
        lab.spec().isolation.preset(),
        spec::Preset::Regular,
        "nothing saved"
    );

    let done = lab
        .isolation(json!({"preset": "isolated", "partial": true}))
        .unwrap();
    assert_eq!(done["preset"], "partially-isolated");
    assert_eq!(done["label"], "Partially isolated");
    assert_eq!(done["dropped"], json!(["Cache and memory bandwidth"]));
    assert_eq!(row(&done["rows"], "Dedicated cores")["state"], "ok");
    assert_eq!(row(&done["rows"], "Huge pages")["state"], "note");
    let isolation = lab.spec().isolation;
    assert!(isolation.dedicated_cores && isolation.emulator_core && !isolation.cache_share);

    let info = lab.run("vm.info", json!({"bundle": lab.vm})).unwrap();
    assert_eq!(info["isolation_label"], "Partially isolated");
    assert_eq!(info["isolation_held"], Value::Null, "not running");
    let compat = lab
        .run("vm.compatibility", json!({"bundle": lab.vm}))
        .unwrap();
    assert_eq!(
        row(&compat["rows"], "Memory near its cores")["state"],
        "note"
    );
    assert_eq!(row(&compat["rows"], "Dedicated cores")["state"], "ok");
}

#[test]
fn regular_and_back_keeps_the_partial_settings() {
    let mut lab = Lab::new(2);
    lab.isolation(json!({"preset": "isolated", "partial": true, "cpu-weight": 300}))
        .unwrap();
    let partial = lab.spec().isolation;
    let done = lab.isolation(json!({"preset": "regular"})).unwrap();
    assert_eq!(done["preset"], "regular");
    let regular = lab.spec().isolation;
    assert!(!regular.reserves());
    assert_eq!(regular.cpu_weight, Some(300), "the weight stays");
    assert!(regular.saved.is_some());
    lab.isolation(json!({"preset": "isolated"})).unwrap();
    assert_eq!(
        lab.spec().isolation,
        partial,
        "the partial settings come back"
    );
}

#[test]
fn single_settings_are_checked() {
    let mut lab = Lab::new(8);
    // Eight threads need all four cores, and one stays with the host.
    let why = refusal(lab.isolation(json!({"dedicated-cores": true})));
    assert!(why.contains("Dedicated cores"), "{why}");
    let why = refusal(lab.isolation(json!({"huge-pages": "1g"})));
    assert!(why.contains("1 GiB"), "{why}");
    lab.isolation(json!({"cpu-weight": 50, "cpu-limit-percent": 250}))
        .unwrap();
    let isolation = lab.spec().isolation;
    assert_eq!(
        (isolation.cpu_weight, isolation.cpu_limit_percent),
        (Some(50), Some(250))
    );
    lab.isolation(json!({"cpu-weight": 0, "cpu-limit-percent": 0}))
        .unwrap();
    assert!(lab.spec().isolation.is_default(), "0 removes them");
}

#[test]
fn no_setting_left_is_refused_even_with_partial() {
    let mut lab = Lab::new(8);
    let why = refusal(lab.isolation(json!({"dedicated-cores": true, "partial": true})));
    assert!(why.contains("any of its isolation settings"), "{why}");
}

#[test]
fn a_new_vm_can_be_made_partially_isolated() {
    let mut lab = Lab::new(1);
    let why = refusal(lab.create(json!({"name": "full", "isolation": "isolated"})));
    assert!(why.contains("Cache and memory bandwidth"), "{why}");
    let made = lab
        .create(json!({"name": "part", "isolation": "isolated", "partial": true}))
        .unwrap();
    assert_eq!(made["isolation"]["label"], "Partially isolated");
    assert_eq!(
        made["isolation"]["dropped"],
        json!(["Cache and memory bandwidth"])
    );
    let regular = lab.create(json!({"name": "plain"})).unwrap();
    assert!(regular.get("isolation").is_none());
}

#[test]
fn disk_limits_and_sr_iov_are_set_on_their_devices() {
    let mut lab = Lab::new(1);
    // vm.create made no disk: give the spec one.
    let mut bundle = bundle::Bundle::open(Path::new(&lab.vm)).unwrap();
    let mut spec = bundle.spec().clone();
    spec.disks.push(
        serde_json::from_value(json!({"id": "disk0", "file": "disk0.qcow2", "bus": "virtio-blk"}))
            .unwrap(),
    );
    bundle.save_spec(spec).unwrap();

    let done = lab
        .run(
            "vm.set-disk-limits",
            json!({"bundle": lab.vm, "disk": "disk0", "iops": 500}),
        )
        .unwrap();
    assert_eq!(
        (done["iops"].clone(), done["mib_per_sec"].clone()),
        (json!(500), Value::Null)
    );
    lab.run(
        "vm.set-disk-limits",
        json!({"bundle": lab.vm, "disk": "disk0", "mib-per-sec": 40}),
    )
    .unwrap();
    let limits = lab.spec().disks[0].limits.unwrap();
    assert_eq!((limits.iops, limits.mib_per_sec), (Some(500), Some(40)));
    let compat = lab
        .run("vm.compatibility", json!({"bundle": lab.vm}))
        .unwrap();
    assert_eq!(row(&compat["rows"], "Disk limits")["state"], "ok");
    lab.run(
        "vm.set-disk-limits",
        json!({"bundle": lab.vm, "disk": "disk0", "iops": 0, "mib-per-sec": 0}),
    )
    .unwrap();
    assert_eq!(lab.spec().disks[0].limits, None);
    let why = refusal(lab.run(
        "vm.set-disk-limits",
        json!({"bundle": lab.vm, "disk": "disk9", "iops": 1}),
    ));
    assert!(why.contains("disk9"), "{why}");

    let nic = lab.spec().nics[0].id.clone();
    let why = refusal(lab.run(
        "vm.set-sr-iov",
        json!({"bundle": lab.vm, "nic": nic, "on": true}),
    ));
    assert!(why.contains("bridged"), "{why}");
}

#[test]
fn the_new_vm_wizard_s_preview_says_what_isolated_gives_here() {
    let mut lab = Lab::new(2);
    let fit = lab
        .run("host.isolation-fit", json!({"cpus": 2, "memory-mib": 512}))
        .unwrap();
    assert_eq!(fit["preset"], "partially-isolated");
    assert_eq!(fit["label"], "Partially isolated");
    assert_eq!(
        (
            &fit["cores_total"],
            &fit["cores_vm"],
            &fit["emulator_core"],
            &fit["cores_left"]
        ),
        (&json!(4), &json!(1), &json!(true), &json!(2))
    );
    let rows = fit["rows"].as_array().unwrap();
    let state = |item: &str| {
        rows.iter()
            .find(|row| row["item"] == item)
            .map(|row| row["state"].clone())
            .unwrap()
    };
    assert_eq!(state("Dedicated cores"), "ok");
    assert_eq!(state("Cache and memory bandwidth"), "off");
    assert_eq!(fit["dropped"], json!(["Cache and memory bandwidth"]));
    // More processors than cores: none can be dedicated, and the rest stays.
    let fit = lab.run("host.isolation-fit", json!({"cpus": 8})).unwrap();
    assert_eq!(fit["cores_vm"], 0);
    assert_eq!(fit["cores_left"], 4);
}
