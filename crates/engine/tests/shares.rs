//! Shared folder commands: adding, removing and listing them.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use bundle::Bundle;
use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// A VM with no disk and a host with nothing installed, all in a temporary folder.
struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    vm: String,
}

impl Lab {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::empty(dir.path().join("run"));
        host.qemu_img = Some(PathBuf::from("/nonexistent/qemu-img"));
        host.qemu_version = Some((8, 2));
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        let mut lab = Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
            vm: String::new(),
        };
        let folder = lab.dir.path().to_owned();
        let created = lab
            .run(
                "vm.create",
                json!({"folder": folder, "name": "dev", "disk-gib": 0, "memory-mib": 256,
                       "cpus": 1, "cpu-model": "x86-64-v2"}),
            )
            .unwrap();
        lab.vm = created["bundle"].as_str().unwrap().to_owned();
        lab
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn names(&mut self) -> Vec<String> {
        let vm = self.vm.clone();
        self.run("vm.shares", json!({"bundle": vm})).unwrap()["folders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn folders_are_added_listed_and_removed() {
    let mut lab = Lab::new();
    let (vm, photos, code) = (lab.vm.clone(), lab.folder("My Photos"), lab.folder("code"));

    let added = lab
        .run("vm.share-add", json!({"bundle": vm, "host-path": photos}))
        .unwrap();
    assert_eq!(added["folders"][0]["name"], "My-Photos");
    assert_eq!(added["folders"][0]["guest_path"], "/mnt/shared/My-Photos");
    assert_eq!(added["folders"][0]["present"], true);
    assert_eq!(added["folders"][0]["read_only"], false);
    assert_eq!(added["virtiofsd"], false);
    assert!(
        added["suspend_blocked"]
            .as_str()
            .unwrap()
            .contains("shared folders")
    );

    lab.run(
        "vm.share-add",
        json!({"bundle": vm, "host-path": code, "name": "src", "read-only": true}),
    )
    .unwrap();
    assert_eq!(lab.names(), ["My-Photos", "src"]);
    let spec = Bundle::open(vm.as_ref()).unwrap().spec().clone();
    assert!(spec.shared_folders[1].read_only);
    assert_eq!(spec.shared_folders[1].host_path, code.to_str().unwrap());

    // Names are matched without case.
    let removed = lab
        .run(
            "vm.share-remove",
            json!({"bundle": vm, "name": "my-photos"}),
        )
        .unwrap();
    assert_eq!(removed["folders"].as_array().unwrap().len(), 1);
    lab.run("vm.share-remove", json!({"bundle": vm, "name": "src"}))
        .unwrap();
    let listed = lab.run("vm.shares", json!({"bundle": vm})).unwrap();
    assert_eq!(listed["folders"], json!([]));
    assert!(listed.get("suspend_blocked").is_none());
    // The folders themselves are untouched.
    assert!(photos.is_dir() && code.is_dir());
}

#[test]
fn bad_folders_and_names_are_refused_with_why() {
    let mut lab = Lab::new();
    let (vm, code) = (lab.vm.clone(), lab.folder("code"));
    let file = lab.dir.path().join("notes.txt");
    std::fs::write(&file, b"").unwrap();

    let refusal = |result: Result<Value, CommandError>| match result {
        Err(CommandError::Disabled(why)) => why,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let why = refusal(lab.run("vm.share-add", json!({"bundle": vm, "host-path": file})));
    assert!(why.contains("is not a folder"), "{why}");
    let why = refusal(lab.run(
        "vm.share-add",
        json!({"bundle": vm, "host-path": "/no/such/folder"}),
    ));
    assert!(why.contains("is not a folder"), "{why}");
    let why = refusal(lab.run(
        "vm.share-add",
        json!({"bundle": vm, "host-path": code, "name": "has space"}),
    ));
    assert!(why.contains("can't be a shared folder's name"), "{why}");

    lab.run(
        "vm.share-add",
        json!({"bundle": vm, "host-path": code, "name": "src"}),
    )
    .unwrap();
    let why = refusal(lab.run(
        "vm.share-add",
        json!({"bundle": vm, "host-path": code, "name": "SRC"}),
    ));
    assert!(why.contains("already shares"), "{why}");
    // Without a name, a free one is made.
    let added = lab
        .run("vm.share-add", json!({"bundle": vm, "host-path": code}))
        .unwrap();
    assert_eq!(added["folders"][1]["name"], "code");
    let again = lab
        .run("vm.share-add", json!({"bundle": vm, "host-path": code}))
        .unwrap();
    assert_eq!(again["folders"][2]["name"], "code-2");

    let why = refusal(lab.run("vm.share-remove", json!({"bundle": vm, "name": "nope"})));
    assert!(why.contains("no folder named"), "{why}");
}

#[test]
fn mounting_needs_a_running_vm_with_shared_folders() {
    let mut lab = Lab::new();
    let vm = lab.vm.clone();
    let refused = lab.run("vm.mount-shares", json!({"bundle": vm}));
    assert!(
        matches!(&refused, Err(CommandError::Disabled(why)) if why.contains("not running")),
        "{refused:?}"
    );
}

#[test]
fn templates_get_no_shared_folders_changed() {
    let mut lab = Lab::new();
    let (vm, code) = (lab.vm.clone(), lab.folder("code"));
    lab.run("vm.make-template", json!({"bundle": vm})).unwrap();
    let refused = lab.run("vm.share-add", json!({"bundle": vm, "host-path": code}));
    assert!(
        matches!(&refused, Err(CommandError::Disabled(why)) if why.contains("template")),
        "{refused:?}"
    );
}
