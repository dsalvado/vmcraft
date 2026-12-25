//! Creating, opening, checking and importing real bundle folders.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::fs;
use std::path::Path;

use bundle::{Bundle, BundleError, Qcow2Error, SPEC_FILE, folder_name_for, import};
use serde_json::{Value, json};
use spec::{SpecError, VmSpec};
use tempfile::TempDir;

const SPEC: &str = include_str!("../../spec/tests/data/v1-windows-11.json");
const PLAIN: &[u8] = include_bytes!("data/plain-v3.qcow2");
const BACKING_RELATIVE: &[u8] = include_bytes!("data/backing-relative.qcow2");
const BACKING_ABSOLUTE: &[u8] = include_bytes!("data/backing-absolute.qcow2");
const BACKING_DOTDOT: &[u8] = include_bytes!("data/backing-dotdot.qcow2");
const EXTERNAL_DATA: &[u8] = include_bytes!("data/external-data.qcow2");
const RAW: &[u8] = include_bytes!("data/raw.img");

fn spec_with(change: impl FnOnce(&mut Value)) -> VmSpec {
    let mut value: Value = serde_json::from_str(SPEC).unwrap();
    change(&mut value);
    VmSpec::from_json(&value.to_string()).unwrap()
}

fn spec() -> VmSpec {
    spec_with(|_| {})
}

/// A new bundle in a temporary folder, with `disk` as its disk image.
fn bundle_with_disk(disk: &[u8]) -> (TempDir, Bundle) {
    let dir = TempDir::new().unwrap();
    let bundle = Bundle::create(&dir.path().join("vm.vmcraft"), spec()).unwrap();
    fs::write(bundle.root().join("disks/disk0.qcow2"), disk).unwrap();
    (dir, bundle)
}

fn names(files: &[spec::BundlePath]) -> Vec<&str> {
    files.iter().map(|f| f.as_str()).collect()
}

#[test]
fn create_lays_out_the_folder_and_open_reads_it_back() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("vm.vmcraft");
    let created = Bundle::create(&root, spec()).unwrap();
    assert!(root.join(SPEC_FILE).is_file());
    assert!(root.join("disks").is_dir());
    assert!(
        root.join("nvram").is_dir(),
        "UEFI VMs get a folder for their variables"
    );
    assert!(
        root.join("tpm").is_dir(),
        "VMs with a TPM get a state folder"
    );
    assert!(!root.join("vm.json.tmp").exists());
    assert_eq!(Bundle::open(&root).unwrap(), created);
}

#[test]
fn bios_vms_without_tpm_get_no_extra_folders() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("vm.vmcraft");
    let bundle = Bundle::create(
        &root,
        spec_with(|v| {
            v["firmware"] = json!({"type": "bios"});
            v["tpm"] = json!(false);
        }),
    )
    .unwrap();
    assert!(!root.join("nvram").exists() && !root.join("tpm").exists());
    assert_eq!(bundle.uefi_vars_path(), None);
    assert_eq!(bundle.tpm_dir(), None);
}

#[test]
fn create_never_reuses_a_folder() {
    let dir = TempDir::new().unwrap();
    assert_eq!(
        Bundle::create(dir.path(), spec()),
        Err(BundleError::AlreadyExists(dir.path().to_path_buf()))
    );
}

#[test]
fn a_folder_without_a_spec_is_not_a_bundle() {
    let dir = TempDir::new().unwrap();
    assert_eq!(
        Bundle::open(dir.path()),
        Err(BundleError::NotABundle(dir.path().to_path_buf()))
    );
}

#[test]
fn an_oversized_spec_is_refused_without_reading_it_all() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join(SPEC_FILE),
        " ".repeat(spec::MAX_SPEC_LEN + 10),
    )
    .unwrap();
    assert_eq!(
        Bundle::open(dir.path()),
        Err(BundleError::Spec(SpecError::TooLarge))
    );
}

#[test]
fn save_spec_replaces_it_but_keeps_the_id() {
    let (_dir, mut bundle) = bundle_with_disk(PLAIN);
    let mut renamed = bundle.spec().clone();
    renamed.name = "Renamed".into();
    bundle.save_spec(renamed).unwrap();
    assert_eq!(Bundle::open(bundle.root()).unwrap().spec().name, "Renamed");

    let mut other = bundle.spec().clone();
    other.id = uuid_from(7);
    assert_eq!(bundle.save_spec(other), Err(BundleError::IdChanged));
    assert_eq!(bundle.spec().name, "Renamed");
}

fn uuid_from(n: u8) -> uuid::Uuid {
    uuid::Uuid::from_bytes([n; 16])
}

#[test]
fn verify_lists_every_file_the_vm_uses() {
    let (_dir, bundle) = bundle_with_disk(PLAIN);
    fs::write(bundle.root().join("nvram/uefi-vars.fd"), b"vars").unwrap();
    fs::write(bundle.root().join("tpm/tpm2-00.permall"), b"state").unwrap();
    fs::write(bundle.root().join("notes.txt"), b"not part of the VM").unwrap();
    assert_eq!(
        names(&bundle.verify_files().unwrap()),
        [
            "vm.json",
            "disks/disk0.qcow2",
            "nvram/uefi-vars.fd",
            "tpm/tpm2-00.permall"
        ]
    );
}

#[test]
fn a_cloud_init_seed_is_kept_private_checked_and_listed() {
    let (_dir, bundle) = bundle_with_disk(PLAIN);
    assert_eq!(bundle.seed_path().unwrap(), None);
    assert_eq!(bundle.seed_config().unwrap(), None);
    bundle.write_seed(b"iso", "{}").unwrap();
    bundle.write_seed(b"iso2", "{\"a\":1}").unwrap();
    let seed = bundle.seed_path().unwrap().unwrap();
    assert_eq!(fs::read(&seed).unwrap(), b"iso2");
    assert_eq!(bundle.seed_config().unwrap().as_deref(), Some("{\"a\":1}"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&seed), 0o600);
        assert_eq!(mode(&bundle.root().join("cloud-init")), 0o700);
    }
    let files = bundle.verify_files().unwrap();
    assert!(names(&files).ends_with(&["cloud-init/seed.iso", "cloud-init/config.json"]));

    // A seed that is a link to another file is refused.
    #[cfg(unix)]
    {
        fs::remove_file(&seed).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", &seed).unwrap();
        assert!(bundle.verify_files().is_err());
        assert!(bundle.seed_path().is_err());
    }
}

#[test]
fn an_install_record_is_kept_private_listed_and_removed() {
    let (_dir, bundle) = bundle_with_disk(PLAIN);
    assert_eq!(bundle.install_state().unwrap(), None);
    bundle.remove_install_state().unwrap();
    bundle.write_install_state("{\"a\":1}").unwrap();
    assert_eq!(
        bundle.install_state().unwrap().as_deref(),
        Some("{\"a\":1}")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&bundle.root().join("install/windows.json")), 0o600);
        assert_eq!(mode(&bundle.root().join("install")), 0o700);
    }
    let files = bundle.verify_files().unwrap();
    assert!(names(&files).ends_with(&["install/windows.json"]));
    bundle.remove_install_state().unwrap();
    assert_eq!(bundle.install_state().unwrap(), None);
    assert!(!names(&bundle.verify_files().unwrap()).contains(&"install/windows.json"));

    // The generalize record, the same way.
    assert_eq!(bundle.generalize_state().unwrap(), None);
    bundle.write_generalize_state("{}").unwrap();
    assert_eq!(bundle.generalize_state().unwrap().as_deref(), Some("{}"));
    assert!(names(&bundle.verify_files().unwrap()).ends_with(&["install/generalize.json"]));
    bundle.remove_generalize_state().unwrap();
    bundle.remove_generalize_state().unwrap();
    assert_eq!(bundle.generalize_state().unwrap(), None);
}

#[test]
fn verify_refuses_a_backing_file_no_snapshot_explains() {
    // Inside the bundle, but the VM has no snapshots, so its disk can't have a base.
    let (_dir, bundle) = bundle_with_disk(BACKING_RELATIVE);
    fs::write(bundle.root().join("disks/base.qcow2"), PLAIN).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::UnexpectedBacking {
            path: "disks/disk0.qcow2".into(),
            backing: "base.qcow2".into()
        })
    );
}

#[test]
fn verify_refuses_disks_that_reach_outside_the_bundle() {
    for (image, backing) in [
        (BACKING_ABSOLUTE, "/etc/hostname"),
        (BACKING_DOTDOT, "../../outside.qcow2"),
    ] {
        let (_dir, bundle) = bundle_with_disk(image);
        assert_eq!(
            bundle.verify_files(),
            Err(BundleError::BackingOutside {
                path: "disks/disk0.qcow2".into(),
                backing: backing.into()
            })
        );
    }
    let (_dir, bundle) = bundle_with_disk(EXTERNAL_DATA);
    assert!(matches!(
        bundle.verify_files(),
        Err(BundleError::Disk {
            error: Qcow2Error::ExternalData,
            ..
        })
    ));
}

#[test]
fn verify_refuses_non_qcow2_disks_and_missing_disks() {
    let (_dir, bundle) = bundle_with_disk(RAW);
    assert!(matches!(
        bundle.verify_files(),
        Err(BundleError::Disk {
            error: Qcow2Error::NotQcow2,
            ..
        })
    ));
    fs::remove_file(bundle.root().join("disks/disk0.qcow2")).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::Missing("disks/disk0.qcow2".into()))
    );
}

#[test]
fn verify_refuses_a_backing_chain_that_loops() {
    // An image whose backing file is itself.
    let mut looped = BACKING_RELATIVE.to_vec();
    let at = looped.windows(10).position(|w| w == b"base.qcow2").unwrap();
    looped[at..at + 10].copy_from_slice(b"loop.qcow2");
    let dir = TempDir::new().unwrap();
    let bundle = Bundle::create(
        &dir.path().join("vm.vmcraft"),
        spec_with(|v| v["disks"][0]["file"] = json!("disks/loop.qcow2")),
    )
    .unwrap();
    fs::write(bundle.root().join("disks/loop.qcow2"), &looped).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::UnexpectedBacking {
            path: "disks/loop.qcow2".into(),
            backing: "loop.qcow2".into()
        })
    );
}

#[test]
fn verify_refuses_folders_and_odd_files_in_tpm() {
    let (_dir, bundle) = bundle_with_disk(PLAIN);
    fs::create_dir(bundle.root().join("tpm/nested")).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::NotAFile("tpm/nested".into()))
    );
}

#[cfg(unix)]
mod links {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_linked_disk_is_refused() {
        let (dir, bundle) = bundle_with_disk(PLAIN);
        let outside = dir.path().join("outside.qcow2");
        fs::write(&outside, PLAIN).unwrap();
        fs::remove_file(bundle.root().join("disks/disk0.qcow2")).unwrap();
        symlink(&outside, bundle.root().join("disks/disk0.qcow2")).unwrap();
        assert_eq!(
            bundle.verify_files(),
            Err(BundleError::Link("disks/disk0.qcow2".into()))
        );
    }

    #[test]
    fn a_linked_folder_is_refused() {
        let (dir, bundle) = bundle_with_disk(PLAIN);
        let elsewhere = dir.path().join("elsewhere");
        fs::rename(bundle.root().join("disks"), &elsewhere).unwrap();
        symlink(&elsewhere, bundle.root().join("disks")).unwrap();
        assert_eq!(
            bundle.verify_files(),
            Err(BundleError::Link("disks".into()))
        );
    }

    #[test]
    fn a_linked_spec_is_refused() {
        let dir = TempDir::new().unwrap();
        let real = dir.path().join("real.json");
        fs::write(&real, SPEC).unwrap();
        symlink(&real, dir.path().join(SPEC_FILE)).unwrap();
        assert_eq!(
            Bundle::open(dir.path()),
            Err(BundleError::Link(SPEC_FILE.into()))
        );
    }

    #[test]
    fn import_never_copies_through_a_link() {
        let (dir, bundle) = bundle_with_disk(PLAIN);
        let secret = dir.path().join("secret");
        fs::write(&secret, b"host secret").unwrap();
        symlink(&secret, bundle.root().join("tpm/tpm2-00.permall")).unwrap();
        let destination = TempDir::new().unwrap();
        assert!(matches!(
            import(bundle.root(), destination.path(), "copy.vmcraft"),
            Err(BundleError::Link(_))
        ));
        assert_eq!(fs::read_dir(destination.path()).unwrap().count(), 0);
    }
}

#[test]
fn import_copies_only_the_vms_files() {
    let (_dir, bundle) = bundle_with_disk(PLAIN);
    fs::write(bundle.root().join("tpm/tpm2-00.permall"), b"state").unwrap();
    fs::write(bundle.root().join("notes.txt"), b"stays behind").unwrap();
    let destination = TempDir::new().unwrap();

    let copy = import(bundle.root(), destination.path(), "Copy.vmcraft").unwrap();

    let root = destination.path().join("Copy.vmcraft");
    assert_eq!(copy.root(), root);
    assert_eq!(copy.spec(), bundle.spec());
    assert_eq!(fs::read(root.join("disks/disk0.qcow2")).unwrap(), PLAIN);
    assert_eq!(
        fs::read(root.join("tpm/tpm2-00.permall")).unwrap(),
        b"state"
    );
    assert!(!root.join("notes.txt").exists());
    assert_eq!(entries(destination.path()), ["Copy.vmcraft"]);
}

#[test]
fn import_refuses_folder_names_that_leave_the_destination() {
    let (_dir, bundle) = bundle_with_disk(PLAIN);
    let destination = TempDir::new().unwrap();
    for name in ["", "..", "../escape", "a/b", "/tmp/x", "CON"] {
        assert_eq!(
            import(bundle.root(), destination.path(), name),
            Err(BundleError::BadFolderName(name.into())),
            "{name:?}"
        );
    }
    assert!(entries(destination.path()).is_empty());
}

#[test]
fn import_never_overwrites() {
    let (_dir, bundle) = bundle_with_disk(PLAIN);
    let destination = TempDir::new().unwrap();
    fs::create_dir(destination.path().join("taken")).unwrap();
    assert_eq!(
        import(bundle.root(), destination.path(), "taken"),
        Err(BundleError::AlreadyExists(destination.path().join("taken")))
    );
}

#[test]
fn a_failed_import_leaves_nothing_behind() {
    let (_dir, bundle) = bundle_with_disk(BACKING_ABSOLUTE);
    let destination = TempDir::new().unwrap();
    assert!(matches!(
        import(bundle.root(), destination.path(), "x.vmcraft"),
        Err(BundleError::BackingOutside { .. })
    ));
    assert!(entries(destination.path()).is_empty());
}

#[test]
fn new_bundles_are_named_after_the_vm() {
    assert_eq!(folder_name_for(&spec().name), "Windows 11 dev box.vmcraft");
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_suspended_vm_keeps_its_saved_state_until_discarded() {
    use bundle::{SUSPEND_INFO_FILE, SuspendInfo};
    let (_dir, bundle) = bundle_with_disk(PLAIN);
    assert_eq!(bundle.suspended(), Ok(None));
    let memory = bundle.prepare_suspend().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(memory.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "guest memory is this user's only");
    }
    let info = SuspendInfo {
        version: SuspendInfo::VERSION,
        saved: 1_765_000_000,
        qemu: (8, 2),
        devices: 2,
        hyperv: 1,
    };
    // Not complete until QEMU has written the memory.
    assert!(matches!(
        bundle.save_suspended(&info),
        Err(BundleError::Missing(_))
    ));
    fs::write(&memory, b"ram").unwrap();
    bundle.save_suspended(&info).unwrap();
    assert_eq!(bundle.suspended(), Ok(Some(info)));
    // A record from before Hyper-V sets were kept ran with the first one.
    let record = bundle.root().join(SUSPEND_INFO_FILE);
    let saved = fs::read_to_string(&record).unwrap();
    fs::write(
        &record,
        r#"{"version":1,"saved":5,"qemu":[8,2],"devices":2}"#,
    )
    .unwrap();
    assert_eq!(bundle.suspended().unwrap().unwrap().hyperv, 1);
    fs::write(&record, saved).unwrap();
    let files = bundle.verify_files().unwrap();
    assert!(names(&files).ends_with(&["suspend/info.json", "suspend/memory.state"]));
    assert!(matches!(
        bundle.prepare_suspend(),
        Err(BundleError::AlreadyExists(_))
    ));

    // A copy carries the saved state.
    let destination = TempDir::new().unwrap();
    let copy = import(bundle.root(), destination.path(), "Copy.vmcraft").unwrap();
    assert!(copy.suspended().unwrap().is_some());

    fs::remove_file(&memory).unwrap();
    assert_eq!(
        bundle.verify_files(),
        Err(BundleError::Missing("suspend/memory.state".into()))
    );
    bundle.discard_suspended().unwrap();
    assert_eq!(bundle.suspended(), Ok(None));
    assert!(!bundle.root().join(SUSPEND_INFO_FILE).exists());
    bundle.discard_suspended().unwrap();
}

#[test]
fn a_memory_file_without_its_record_does_not_count() {
    let (_dir, bundle) = bundle_with_disk(PLAIN);
    let memory = bundle.prepare_suspend().unwrap();
    fs::write(&memory, b"half written").unwrap();
    assert_eq!(bundle.suspended(), Ok(None));
    assert!(!names(&bundle.verify_files().unwrap()).contains(&"suspend/memory.state"));
    // A new suspend starts from nothing.
    bundle.prepare_suspend().unwrap();
    assert!(!memory.exists());
}

#[test]
fn a_bad_suspend_record_is_refused() {
    let (_dir, bundle) = bundle_with_disk(PLAIN);
    fs::create_dir_all(bundle.root().join("suspend")).unwrap();
    fs::write(bundle.root().join("suspend/memory.state"), b"ram").unwrap();
    for text in [
        "not json",
        "{\"version\": 1, \"saved\": 0, \"qemu\": [8, 2], \"extra\": 1}",
    ] {
        fs::write(bundle.root().join("suspend/info.json"), text).unwrap();
        assert!(
            matches!(bundle.suspended(), Err(BundleError::SuspendInfo(_))),
            "{text}"
        );
        assert!(bundle.verify_files().is_err());
    }
    // One from a newer version is refused before its fields are read, and says so.
    let newer = "{\"version\": 2, \"saved\": \"later\", \"more\": []}";
    fs::write(bundle.root().join("suspend/info.json"), newer).unwrap();
    let Err(BundleError::Format(why)) = bundle.suspended() else {
        panic!("a newer suspend record was read");
    };
    assert!(why.contains(vm_core::formats::NEWER_WORDS), "{why}");
    assert!(bundle.verify_files().is_err());
}

#[test]
fn a_suspend_record_from_before_device_layouts_is_layout_1() {
    let info: bundle::SuspendInfo =
        serde_json::from_str(r#"{"version": 1, "saved": 5, "qemu": [8, 2]}"#).unwrap();
    assert_eq!(info.devices, 1);
}
