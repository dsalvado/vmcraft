#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.

//! Upgrade paths (M9.5): samples of every earlier format, as earlier versions wrote
//! them (a VM folder per spec version, the library, the networks, this computer's
//! settings, a move package), open and upgrade cleanly; files from a newer version are
//! refused with one plain sentence and left as they are.
//!
//! The samples are in `tests/data/formats` and are never edited once committed (see
//! its README). `@HERE@` in them stands for the folder they are copied to.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use engine::jobs::State;
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use vm_core::formats::NEWER_WORDS;

const HERE: &str = "@HERE@";

fn samples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/formats")
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
}

impl Lab {
    /// A host with no QEMU, its files in a temporary folder.
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::empty(dir.path().join("run"));
        host.qemu_version = Some((8, 2));
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.settings = dir.path().join("config/host.json");
        host.logs = dir.path().join("logs");
        host.vm_folder = dir.path().join("vms");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
        }
    }

    /// A host whose files are the samples, as an earlier version left them.
    fn from_samples() -> Self {
        let lab = Self::new();
        let here = lab.dir.path().to_str().unwrap().to_owned();
        copy_samples(&samples(), lab.dir.path(), &here);
        for (sample, to) in [
            ("library-v1.json", &lab.engine.host.library),
            ("networks-v1.json", &lab.engine.host.networks),
            ("host-settings-unnumbered.json", &lab.engine.host.settings),
        ] {
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::rename(lab.dir.path().join(sample), to).unwrap();
        }
        lab
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn job(&mut self, started: &Value) -> Result<Value, String> {
        let id = started["job"].as_u64().unwrap();
        let job = self.engine.jobs().get(id).unwrap();
        let until = Instant::now() + Duration::from_secs(120);
        while matches!(job.state(), State::Running { .. }) {
            assert!(Instant::now() < until, "the job took too long");
            std::thread::sleep(Duration::from_millis(10));
        }
        self.engine.settle_jobs();
        match self.engine.jobs().get(id).unwrap().state() {
            State::Done(result) => Ok(result),
            State::Failed(why) => Err(why),
            other => panic!("the job ended {other:?}"),
        }
    }

    fn vm(&self, name: &str) -> PathBuf {
        self.dir.path().join("vms").join(format!("{name}.vmcraft"))
    }
}

/// Copies the samples in `from` into `to`, with `@HERE@` in JSON files made `here`.
fn copy_samples(from: &Path, to: &Path, here: &str) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_samples(&path, &target, here);
        } else if path.extension().is_some_and(|e| e == "json") {
            let text = fs::read_to_string(&path).unwrap();
            fs::write(&target, text.replace(HERE, here)).unwrap();
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

fn json_at(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// Writes the samples of today's formats into `VMCRAFT_WRITE_SAMPLES`, a folder: run
/// once when a format changes, then review and commit the new files beside the old.
#[test]
#[ignore = "writes format samples into VMCRAFT_WRITE_SAMPLES; run with --ignored"]
fn write_todays_samples() {
    let Some(out) = std::env::var_os("VMCRAFT_WRITE_SAMPLES") else {
        eprintln!("VMCRAFT_WRITE_SAMPLES is unset: skipped");
        return;
    };
    let out = PathBuf::from(out);
    fs::create_dir_all(&out).unwrap();
    let mut lab = Lab::new();
    lab.run(
        "network.create",
        json!({"name": "lab", "mode": "host-only"}),
    )
    .unwrap();
    let folder = lab.dir.path().join("vms");
    let made = lab
        .run(
            "vm.create",
            json!({"folder": folder, "name": "Web Server", "disk-gib": 0, "memory-mib": 256, "cpus": 1,
                   "cpu-model": "x86-64-v2", "firmware": "bios"}),
        )
        .unwrap();
    let vm = PathBuf::from(made["bundle"].as_str().unwrap());
    lab.run("vm.network", json!({"bundle": vm, "network": "lab"}))
        .unwrap();
    lab.run("host.first-run-done", json!({})).unwrap();
    let here = lab.dir.path().to_str().unwrap().to_owned();
    for (from, name) in [
        (&lab.engine.host.library, "library"),
        (&lab.engine.host.networks, "networks"),
        (&lab.engine.host.settings, "host-settings"),
    ] {
        let text = fs::read_to_string(from).unwrap().replace(&here, HERE);
        let version = serde_json::from_str::<Value>(&text).unwrap()["version"].clone();
        fs::write(out.join(format!("{name}-v{version}.json")), text).unwrap();
    }
    let away = lab.dir.path().join("away");
    fs::create_dir(&away).unwrap();
    let started = lab
        .run("vm.move", json!({"bundle": vm, "folder": away}))
        .unwrap();
    let moved = lab.job(&started).unwrap();
    let package = PathBuf::from(moved["package"].as_str().unwrap());
    let format = package::peek(&package).unwrap().format;
    fs::copy(&package, out.join(format!("move-v{format}.vmcraftpkg"))).unwrap();
}

/// The names in `library.list`'s answer.
fn listed_names(listed: &Value) -> Vec<String> {
    listed["vms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|vm| vm["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn samples_of_every_earlier_format_open_and_upgrade() {
    let mut lab = Lab::from_samples();

    // The library of format 1 lists every VM, the favorite kept.
    let listed = lab.run("library.list", json!({})).unwrap();
    let mut names = listed_names(&listed);
    names.sort();
    assert_eq!(
        names,
        ["Linux server", "Linux workstation", "Windows 11 dev box"],
        "{listed}"
    );

    // A VM folder of each earlier spec version opens as the current spec; reading it
    // leaves the file as it was, and the first change writes the current version.
    for (name, version) in [
        ("Windows 11 dev box", 1),
        ("Linux server", 2),
        ("Linux workstation", 3),
    ] {
        let vm = lab.vm(name);
        let info = lab.run("vm.info", json!({"bundle": vm})).unwrap();
        assert_eq!(info["spec"]["name"], name, "{info}");
        assert_eq!(
            info["spec"]["spec_version"],
            json!(spec::SPEC_VERSION),
            "{name}"
        );
        let snapshots = lab.run("snapshot.list", json!({"bundle": vm})).unwrap();
        assert_eq!(snapshots["snapshots"], json!([]), "{name}: {snapshots}");
        assert_eq!(
            json_at(&vm.join("vm.json"))["spec_version"],
            version,
            "{name}"
        );

        let renamed = format!("{name} (upgraded)");
        lab.run("vm.rename", json!({"bundle": vm, "name": renamed}))
            .unwrap();
        let written = json_at(&vm.join("vm.json"));
        assert_eq!(written["spec_version"], json!(spec::SPEC_VERSION), "{name}");
        assert_eq!(written["name"], renamed);
        let again = lab.run("vm.info", json!({"bundle": vm})).unwrap();
        assert_eq!(again["spec"]["name"], renamed);
    }
    let library = json_at(&lab.engine.host.library);
    assert_eq!(library["version"], 1);
    assert_eq!(
        listed_names(&lab.run("library.list", json!({})).unwrap()).len(),
        3
    );

    // The networks of format 1 are all there, and one more is added beside them.
    let networks = lab.run("network.list", json!({})).unwrap();
    let names: Vec<&str> = networks["networks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    for name in ["lab-nat", "office", "host", "cluster"] {
        assert!(names.contains(&name), "{name}: {networks}");
    }
    lab.run("network.create", json!({"name": "new", "mode": "private"}))
        .unwrap();
    let written = json_at(&lab.engine.host.networks);
    assert_eq!(written["version"], 1);
    assert_eq!(written["networks"].as_array().unwrap().len(), 5);

    // This computer's settings from before they carried a number: read as format 1,
    // and written with it, keeping what was chosen.
    let readiness = lab.run("host.readiness", json!({})).unwrap();
    assert_eq!(readiness["first_run_done"], true, "{readiness}");
    lab.run("host.first-run-done", json!({"done": false}))
        .unwrap();
    let settings = json_at(&lab.engine.host.settings);
    assert_eq!(settings["version"], 1);
    assert_eq!(settings["first_run_done"], Value::Null, "{settings}");
    assert_eq!(
        settings["image_cache"],
        json!(lab.dir.path().join("images")),
        "{settings}"
    );
    // And the sample of format 1 itself.
    fs::copy(
        samples().join("host-settings-v1.json"),
        &lab.engine.host.settings,
    )
    .unwrap();
    let readiness = lab.run("host.readiness", json!({})).unwrap();
    assert_eq!(readiness["first_run_done"], true, "{readiness}");
}

#[test]
fn the_first_move_package_format_still_moves_in() {
    let mut lab = Lab::new();
    let package = samples().join("move-v1.vmcraftpkg");
    let described = lab
        .run("vm.compatibility", json!({"package": package}))
        .unwrap();
    assert_eq!(described["vm"]["name"], "Web Server", "{described}");
    assert_eq!(described["networks"][0]["name"], "lab");
    let started = lab
        .run(
            "vm.move-in",
            json!({"package": package, "folder": lab.dir.path().join("vms")}),
        )
        .unwrap();
    let result = lab.job(&started).unwrap();
    let bundle = PathBuf::from(result["bundle"].as_str().unwrap());
    assert_eq!(result["created_networks"], json!(["lab"]));
    let info = lab.run("vm.info", json!({"bundle": bundle})).unwrap();
    assert_eq!(info["spec"]["name"], "Web Server");
    assert_eq!(
        info["spec"]["nics"][0]["network"]["network"], "lab",
        "{info}"
    );
}

/// `text` with its format number in `field` made `format`, and a field no version
/// has yet, as a newer version might write it.
fn from_later(text: &str, field: &str, format: u64) -> String {
    let mut value: Value = serde_json::from_str(text).unwrap();
    value[field] = json!(format);
    value["added_later"] = json!({"by": "a newer version"});
    serde_json::to_string_pretty(&value).unwrap()
}

/// Checks `error` is the one plain refusal of a newer file.
fn says_newer(error: &str) {
    assert!(error.contains(NEWER_WORDS), "{error}");
    assert!(error.contains(vm_core::branding::DISPLAY_NAME), "{error}");
    assert_eq!(
        vm_core::problems::explain(error).map(|p| p.code),
        Some("newer-file"),
        "{error}"
    );
}

#[test]
fn files_from_a_newer_version_are_refused_plainly_and_kept() {
    let mut lab = Lab::from_samples();

    // A VM's settings.
    let vm = lab.vm("Linux server");
    let spec = vm.join("vm.json");
    let newer = from_later(&fs::read_to_string(&spec).unwrap(), "spec_version", 99);
    fs::write(&spec, &newer).unwrap();
    says_newer(
        &lab.run("vm.info", json!({"bundle": vm}))
            .unwrap_err()
            .to_string(),
    );
    says_newer(
        &lab.run("vm.rename", json!({"bundle": vm, "name": "Other"}))
            .unwrap_err()
            .to_string(),
    );
    assert_eq!(fs::read_to_string(&spec).unwrap(), newer);

    // A VM's snapshot list.
    let vm = lab.vm("Linux workstation");
    let tree = vm.join("snapshots.json");
    let newer = from_later(&fs::read_to_string(&tree).unwrap(), "version", 2);
    fs::write(&tree, &newer).unwrap();
    says_newer(
        &lab.run("snapshot.list", json!({"bundle": vm}))
            .unwrap_err()
            .to_string(),
    );
    assert_eq!(fs::read_to_string(&tree).unwrap(), newer);

    // The networks: neither read nor replaced by a new one.
    let path = lab.engine.host.networks.clone();
    let newer = from_later(&fs::read_to_string(&path).unwrap(), "version", 2);
    fs::write(&path, &newer).unwrap();
    says_newer(&lab.run("network.list", json!({})).unwrap_err().to_string());
    says_newer(
        &lab.run("network.create", json!({"name": "more", "mode": "private"}))
            .unwrap_err()
            .to_string(),
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), newer);

    // This computer's settings: kept, where a damaged file would be replaced.
    let path = lab.engine.host.settings.clone();
    let newer = from_later(&fs::read_to_string(&path).unwrap(), "version", 2);
    fs::write(&path, &newer).unwrap();
    says_newer(
        &lab.run("host.first-run-done", json!({}))
            .unwrap_err()
            .to_string(),
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), newer);
    fs::write(&path, "{ damaged").unwrap();
    lab.run("host.first-run-done", json!({})).unwrap();
    assert_eq!(json_at(&path)["first_run_done"], true);

    // The library: neither read nor replaced.
    let path = lab.engine.host.library.clone();
    let newer = from_later(&fs::read_to_string(&path).unwrap(), "version", 2);
    fs::write(&path, &newer).unwrap();
    says_newer(&lab.run("library.list", json!({})).unwrap_err().to_string());
    assert_eq!(fs::read_to_string(&path).unwrap(), newer);

    // A move package of a newer format is refused before anything is unpacked.
    let mut bytes = fs::read(samples().join("move-v1.vmcraftpkg")).unwrap();
    let at = bytes
        .windows(br#""format": 1"#.len())
        .position(|w| w == br#""format": 1"#)
        .unwrap();
    bytes[at + br#""format": "#.len()] = b'9';
    let package = lab.dir.path().join("newer.vmcraftpkg");
    fs::write(&package, &bytes).unwrap();
    says_newer(
        &lab.run("vm.compatibility", json!({"package": package}))
            .unwrap_err()
            .to_string(),
    );
    let folder = lab.dir.path().join("arrived");
    let refused = match lab.run("vm.move-in", json!({"package": package, "folder": folder})) {
        Err(error) => error.to_string(),
        Ok(started) => lab.job(&started).unwrap_err(),
    };
    says_newer(&refused);
    assert!(!folder.join("Web Server.vmcraft").exists());
}

#[test]
fn a_vm_folders_records_from_a_newer_version_are_refused_plainly() {
    let lab = Lab::from_samples();
    let vm = lab.vm("Windows 11 dev box");
    let bundle = bundle::Bundle::open(&vm).unwrap();
    let newer = r#"{"version": 2, "added_later": [1, 2]}"#;

    fs::write(vm.join("moved.json"), newer).unwrap();
    says_newer(&bundle.moved_away().unwrap_err().to_string());
    fs::remove_file(vm.join("moved.json")).unwrap();

    fs::create_dir_all(vm.join("suspend")).unwrap();
    fs::write(vm.join("suspend/info.json"), newer).unwrap();
    says_newer(&bundle.suspended().unwrap_err().to_string());
    fs::remove_dir_all(vm.join("suspend")).unwrap();

    fs::write(vm.join(engine::linked::CLONES_FILE), newer).unwrap();
    says_newer(
        &engine::linked::recorded_clones(&bundle)
            .unwrap_err()
            .to_string(),
    );
    assert_eq!(
        fs::read_to_string(vm.join(engine::linked::CLONES_FILE)).unwrap(),
        newer
    );
}
