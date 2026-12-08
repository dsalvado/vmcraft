//! Linked clones: thin overlays on a template's disks, found through the library.
//!
//! The data checks hand `qemu-io` each chain whole (`engine::disk::chain_json`), as
//! vmcraft does, since a linked clone's images name their template only by a marker.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bundle::{Bundle, read_header, template_marker};
use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::disk::chain_json;
use engine::host::Host;
use engine::linked::full_chains;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
    template: PathBuf,
}

impl Lab {
    /// A template with one 1 GiB disk: 0x11 in slot 0, written before its one snapshot
    /// (kept, so the template's disk is a chain), and 0x22 in slot 1 after it.
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let registry = Registry::default();
        let mut host = Host::detect();
        host.runtime_root = dir.path().join("run");
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        let mut engine = Engine::new(host);
        let created = registry
            .run(
                &mut engine,
                "vm.create",
                &args(json!({"folder": dir.path(), "name": "Gold", "disk-gib": 1,
                    "memory-mib": 256, "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"})),
            )
            .unwrap();
        let template = PathBuf::from(created["bundle"].as_str().unwrap());
        let mut lab = Self {
            dir,
            registry,
            engine,
            template,
        };
        write(&lab.chain(&lab.template.clone()), 0, 0x11);
        lab.run("vm.snapshot", &lab.template.clone(), json!({}))
            .unwrap();
        write(&lab.chain(&lab.template.clone()), 1, 0x22);
        lab.run("vm.make-template", &lab.template.clone(), json!({}))
            .unwrap();
        lab
    }

    fn run(&mut self, id: &str, bundle: &Path, extra: Value) -> Result<Value, CommandError> {
        let mut arguments = args(json!({"bundle": bundle}));
        arguments.extend(args(extra));
        self.registry.run(&mut self.engine, id, &arguments)
    }

    fn linked(&mut self, name: &str) -> PathBuf {
        let template = self.template.clone();
        let made = self
            .run("vm.clone", &template, json!({"linked": true, "name": name}))
            .unwrap();
        assert_eq!(made["linked"], true);
        PathBuf::from(made["bundle"].as_str().unwrap())
    }

    /// Disk 0's whole chain, as vmcraft hands it to QEMU.
    fn chain(&self, bundle: &Path) -> Vec<PathBuf> {
        let bundle = Bundle::open(bundle).unwrap();
        full_chains(&bundle, &self.engine.host.library).unwrap()[0].clone()
    }
}

/// Writes 64 KiB of `pattern` at `slot` × 64 KiB into the top of `chain`.
fn write(chain: &[PathBuf], slot: u32, pattern: u8) {
    assert!(qemu_io(
        chain,
        &format!("write -P {pattern} {}k 64k", slot * 64)
    ));
}

/// Whether `chain` reads `pattern` at `slot`.
fn reads(chain: &[PathBuf], slot: u32, pattern: u8) -> bool {
    qemu_io(chain, &format!("read -P {pattern} {}k 64k", slot * 64))
}

fn qemu_io(chain: &[PathBuf], command: &str) -> bool {
    let out = Command::new("qemu-io")
        .args(["-c", command])
        .arg(chain_json(chain).unwrap())
        .output()
        .unwrap();
    out.status.success() && !String::from_utf8_lossy(&out.stdout).contains("verification failed")
}

fn top(bundle: &Path) -> PathBuf {
    let opened = Bundle::open(bundle).unwrap();
    bundle.join(opened.spec().disks[0].file.as_str())
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn a_linked_clone_reads_the_template_and_writes_only_its_own_layer() {
    let mut lab = Lab::new();
    let template_files: Vec<(PathBuf, Vec<u8>)> = lab
        .chain(&lab.template.clone())
        .into_iter()
        .map(|f| {
            let bytes = fs::read(&f).unwrap();
            (f, bytes)
        })
        .collect();
    let clone = lab.linked("Thin");
    let opened = Bundle::open(&clone).unwrap();
    let template_id = Bundle::open(&lab.template).unwrap().spec().id;
    let base = opened.spec().disks[0].base.clone().unwrap();
    assert_eq!(base.template, template_id);
    assert_eq!(
        read_header(&top(&clone)).unwrap().backing_file,
        Some(template_marker(&base)),
        "named by the marker, never by path"
    );
    assert_eq!(fs::read_dir(clone.join("disks")).unwrap().count(), 1);
    let checked = lab.run("vm.verify", &clone, json!({})).unwrap();
    assert_eq!(checked["templates"], json!([template_id]));

    let chain = lab.chain(&clone);
    assert_eq!(chain.len(), 3, "its layer, then the template's two");
    assert!(reads(&chain, 0, 0x11) && reads(&chain, 1, 0x22));
    write(&chain, 2, 0x33);
    assert!(reads(&chain, 2, 0x33));
    for (file, bytes) in &template_files {
        assert_eq!(
            &fs::read(file).unwrap(),
            bytes,
            "the template never changes"
        );
    }

    // Header-following tools fail on the marker instead of reading something else.
    let out = Command::new("qemu-io")
        .args(["-f", "qcow2", "-c", "read 0 64k"])
        .arg(top(&clone))
        .output()
        .unwrap();
    assert!(!out.status.success());

    // A full clone of the linked clone stands alone with everything.
    let full = lab
        .run("vm.clone", &clone, json!({"name": "Solid"}))
        .unwrap();
    let full = PathBuf::from(full["bundle"].as_str().unwrap());
    assert_eq!(read_header(&top(&full)).unwrap().backing_file, None);
    assert!(Bundle::open(&full).unwrap().spec().disks[0].base.is_none());
    let solid = vec![top(&full)];
    assert!(reads(&solid, 0, 0x11) && reads(&solid, 1, 0x22) && reads(&solid, 2, 0x33));
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn snapshots_of_a_linked_clone_merge_down_to_the_template() {
    let mut lab = Lab::new();
    let clone = lab.linked("Thin");
    write(&lab.chain(&clone), 2, 0x33);
    let first = lab.run("vm.snapshot", &clone, json!({})).unwrap()["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    write(&lab.chain(&clone), 3, 0x44);
    let second = lab.run("vm.snapshot", &clone, json!({})).unwrap()["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    write(&lab.chain(&clone), 4, 0x55);
    let all = [(0, 0x11), (1, 0x22), (2, 0x33), (3, 0x44), (4, 0x55)];

    // The first, whose image lies on the template: its changes go into the second's.
    lab.run("snapshot.delete", &clone, json!({"snapshot": first}))
        .unwrap();
    let chain = lab.chain(&clone);
    for (slot, pattern) in all {
        assert!(reads(&chain, slot, pattern), "slot {slot}");
    }
    let base = Bundle::open(&clone).unwrap().spec().disks[0]
        .base
        .clone()
        .unwrap();
    let second_image = chain[1].clone();
    assert_eq!(
        read_header(&second_image).unwrap().backing_file,
        Some(template_marker(&base))
    );
    lab.run("vm.verify", &clone, json!({})).unwrap();

    // Then the second, the VM's current one: its changes go into the VM's own image.
    lab.run("snapshot.delete", &clone, json!({"snapshot": second}))
        .unwrap();
    let chain = lab.chain(&clone);
    assert_eq!(chain.len(), 3);
    for (slot, pattern) in all {
        assert!(reads(&chain, slot, pattern), "slot {slot}");
    }
    assert_eq!(
        read_header(&top(&clone)).unwrap().backing_file,
        Some(template_marker(&base))
    );
    lab.run("vm.verify", &clone, json!({})).unwrap();
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn an_interrupted_linked_deletion_is_finished() {
    let mut lab = Lab::new();
    let clone = lab.linked("Thin");
    write(&lab.chain(&clone), 2, 0x33);
    let first = lab.run("vm.snapshot", &clone, json!({})).unwrap()["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    write(&lab.chain(&clone), 3, 0x44);

    // Deleting the first, stopped after the merge and before the rename: the VM's image
    // stores a json: name.
    let opened = Bundle::open(&clone).unwrap();
    let lock = opened.lock().unwrap();
    opened.begin_delete(&lock, first.parse().unwrap()).unwrap();
    let old = lab.chain(&clone);
    let new: Vec<PathBuf> = old[2..].to_vec();
    engine::disk::rebase_explicit(lab.engine.host.qemu_img.as_deref().unwrap(), &old, &new)
        .unwrap();
    assert!(
        read_header(&top(&clone))
            .unwrap()
            .backing_file
            .unwrap()
            .starts_with("json:")
    );
    drop(lock);

    let checked = lab.run("vm.verify", &clone, json!({})).unwrap();
    assert_eq!(
        checked["repaired"],
        "An interrupted snapshot deletion was finished."
    );
    let base = Bundle::open(&clone).unwrap().spec().disks[0]
        .base
        .clone()
        .unwrap();
    assert_eq!(
        read_header(&top(&clone)).unwrap().backing_file,
        Some(template_marker(&base))
    );
    let chain = lab.chain(&clone);
    for (slot, pattern) in [(0, 0x11), (1, 0x22), (2, 0x33), (3, 0x44)] {
        assert!(reads(&chain, slot, pattern), "slot {slot}");
    }
}

#[test]
#[ignore = "needs qemu-img and qemu-io; run with --ignored"]
fn a_template_with_linked_clones_stays_a_template() {
    let mut lab = Lab::new();
    let template = lab.template.clone();
    let clone = lab.linked("Thin");

    let why = match lab.run("template.to-vm", &template, json!({})) {
        Err(CommandError::Disabled(why)) => why,
        other => panic!("{other:?}"),
    };
    assert!(why.contains("1 linked clone"), "{why}");

    // A linked clone becomes a template only flattened.
    assert!(matches!(
        lab.run("vm.make-template", &clone, json!({})),
        Err(CommandError::Disabled(why)) if why.contains("flattened")
    ));
    write(&lab.chain(&clone), 2, 0x33);
    lab.run("vm.make-template", &clone, json!({"flatten": true}))
        .unwrap();
    let flat = Bundle::open(&clone).unwrap();
    assert!(flat.spec().disks[0].base.is_none());
    let image = vec![top(&clone)];
    assert!(reads(&image, 0, 0x11) && reads(&image, 2, 0x33));

    // No longer built on the template, so it can go back to being a VM.
    let back = lab.run("template.to-vm", &template, json!({})).unwrap();
    assert_eq!(back["clones_not_found"], 0);
    assert!(!template.join("clones.json").exists());
}

#[test]
#[ignore = "needs qemu-img; run with --ignored"]
fn a_clone_whose_template_is_gone_says_so() {
    let mut lab = Lab::new();
    let template = lab.template.clone();
    let clone = lab.linked("Thin");
    lab.registry
        .run(
            &mut lab.engine,
            "library.remove",
            &args(json!({"bundle": template})),
        )
        .unwrap();
    let why = match lab.run("vm.verify", &clone, json!({})) {
        Err(CommandError::Failed(why)) => why,
        other => panic!("{other:?}"),
    };
    assert!(why.contains("not in the library"), "{why}");
    assert!(matches!(
        lab.run("vm.power-on", &clone, json!({})),
        Err(CommandError::Failed(why)) if why.contains("not in the library")
    ));
    // Back in the library, it works again.
    lab.run("vm.open", &template, json!({})).unwrap();
    lab.run("vm.verify", &clone, json!({})).unwrap();

    // A clone deleted by hand no longer holds the template.
    fs::remove_dir_all(&clone).unwrap();
    let back = lab.run("template.to-vm", &template, json!({})).unwrap();
    assert_eq!(back["clones_not_found"], 1);
    let _ = lab.dir.path();
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn a_linked_clone_runs_and_takes_snapshots() {
    let mut lab = Lab::new();
    let first = lab.linked("One");
    let second = lab.linked("Two");
    // Two clones of one template run at once: its images are read-only to both.
    lab.run("vm.power-on", &first, json!({})).unwrap();
    lab.run("vm.power-on", &second, json!({})).unwrap();
    let taken = lab
        .run("vm.snapshot", &first, json!({"memory": false}))
        .unwrap();
    assert!(taken.get("warning").is_none(), "{taken}");
    assert_eq!(
        lab.run("vm.status", &first, json!({})).unwrap()["state"],
        "running"
    );
    lab.run("vm.power-off", &first, json!({})).unwrap();
    lab.run("vm.power-off", &second, json!({})).unwrap();
    lab.run("vm.verify", &first, json!({})).unwrap();
    let chain = lab.chain(&first);
    assert_eq!(chain.len(), 4, "its own two layers, then the template's");
    assert!(reads(&chain, 0, 0x11) && reads(&chain, 1, 0x22));
}
