#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use serde_json::json;

use super::*;
use crate::host::Secrets;

fn spec() -> VmSpec {
    VmSpec::from_json(include_str!("../../../spec/tests/data/v1-windows-11.json")).unwrap()
}

/// A host with nothing installed, its secrets in a temporary folder.
fn host(dir: &tempfile::TempDir) -> Host {
    let mut host = Host::empty(dir.path().join("run"));
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    host
}

#[test]
fn the_password_is_kept_only_in_the_keyring() {
    let dir = tempfile::tempdir().unwrap();
    let host = host(&dir);
    let spec = spec();
    assert_eq!(password(&host, &spec).unwrap(), None);
    let made = new_password(&host, &spec).unwrap();
    assert_eq!(
        password(&host, &spec).unwrap().map(|p| p.to_string()),
        Some(made.to_string())
    );
    // A second VM has its own.
    let mut other = spec.clone();
    other.id = uuid::Uuid::new_v4();
    assert_eq!(password(&host, &other).unwrap(), None);
}

#[test]
fn answers_come_from_the_vm_the_choices_and_this_host() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = host(&dir);
    let spec = spec();
    let choices = Choices {
        user: Some("tester".into()),
        ..Choices::default()
    };
    let password = Zeroizing::new("Pa55-word.x".to_owned());
    // Without virtio-win: no driver paths.
    let given = answers(&host, &spec, &choices, password.clone()).unwrap();
    assert_eq!(given.edition, "Windows 11 Pro");
    assert_eq!(given.user, "tester");
    assert_eq!(given.firmware, unattend::Firmware::Uefi);
    assert_eq!(given.drivers, None);
    assert!(unattend::valid_locale(&given.locale));

    // With it, and a virtio disk: Windows 11's folders.
    host.virtio_win = Ok(crate::guest_tools::VirtioWin {
        path: PathBuf::from("/isos/virtio-win.iso"),
        version: [0, 1, 285],
        installer: true,
    });
    let given = answers(&host, &spec, &choices, password.clone()).unwrap();
    let drivers = given.drivers.clone().unwrap();
    assert_eq!(drivers.versions, ["w11"]);
    assert!(drivers.folders.contains(&"vioscsi".to_owned()));

    let files = answer_files(&given).unwrap();
    assert_eq!(files[0].0, "AUTOUNATTEND.XML");
    let xml = String::from_utf8(files[0].1.to_vec()).unwrap();
    assert!(xml.contains("E:\\vioscsi\\w11\\amd64"));
    assert!(xml.contains("<Value>Pa55-word.x</Value>"));
    assert_eq!(files[1].0, first_logon_name());
    let script = String::from_utf8(files[1].1.to_vec()).unwrap();
    assert!(script.contains(crate::guest_tools::INSTALLER));
    assert!(script.contains(&marker_folder()));

    // Bad names are refused; Linux VMs get no answers.
    let bad = Choices {
        user: Some("Administrator".into()),
        ..Choices::default()
    };
    assert!(matches!(
        answers_for_error(&host, &spec, &bad),
        WindowsInstallError::User(_)
    ));
    let mut linux = spec.clone();
    linux.guest.family = spec::GuestFamily::Linux;
    assert!(matches!(
        answers_for_error(&host, &linux, &choices),
        WindowsInstallError::NotWindows
    ));
}

fn answers_for_error(host: &Host, spec: &VmSpec, choices: &Choices) -> WindowsInstallError {
    answers(host, spec, choices, Zeroizing::new("x".into())).unwrap_err()
}

#[test]
fn the_host_time_zone_is_read_from_tz_the_file_or_the_link() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("timezone");
    let link = dir.path().join("localtime");
    let none = dir.path().join("none");
    assert_eq!(
        host_time_zone_from(Some(":Europe/Berlin"), &none, &none),
        "W. Europe Standard Time"
    );
    std::fs::write(&file, "Asia/Kolkata\n").unwrap();
    assert_eq!(
        host_time_zone_from(None, &file, &none),
        "India Standard Time"
    );
    std::os::unix::fs::symlink("/usr/share/zoneinfo/America/New_York", &link).unwrap();
    assert_eq!(
        host_time_zone_from(None, &none, &link),
        "Eastern Standard Time"
    );
    // Something unknown first falls through to what is known.
    assert_eq!(
        host_time_zone_from(Some("Mars/Base"), &none, &link),
        "Eastern Standard Time"
    );
    assert_eq!(host_time_zone_from(None, &none, &none), "UTC");
}

#[test]
fn editions_and_driver_folders_follow_the_catalog() {
    assert_eq!(default_edition(Some("windows-10")), "Windows 10 Pro");
    assert_eq!(
        default_edition(Some("windows-server-2025")),
        "Windows Server 2025 SERVERSTANDARD"
    );
    assert_eq!(default_edition(None), "Windows 11 Pro");
    assert_eq!(driver_versions(Some("windows-server-2022")), ["2k22"]);
    assert_eq!(driver_versions(None).len(), EVERY_VERSION.len());
    // Every Windows catalog entry has a published setup code for its default edition.
    for os in crate::catalog::CATALOG {
        if os.family == spec::GuestFamily::Windows {
            assert!(
                unattend::generic_setup_code(default_edition(Some(os.id))).is_some(),
                "{}",
                os.id
            );
        }
    }
}

#[test]
fn an_install_is_recorded_without_secrets_and_its_disk_made_from_the_keyring() {
    let dir = tempfile::tempdir().unwrap();
    let host = host(&dir);
    let bundle = Bundle::create(&dir.path().join("vm"), spec()).unwrap();
    assert_eq!(state(&bundle).unwrap(), None);

    let choices = Choices {
        user: Some("tester".into()),
        product_key: Some("ABCDE-FGHIJ-KLMNO-PQRST-UVWXY".into()),
        ..Choices::default()
    };
    let begun = begin(&host, &bundle, &choices, None).unwrap();
    assert_eq!(state(&bundle).unwrap().as_ref(), Some(&begun));
    assert_eq!(begun.user, "tester");
    assert!(begun.product_key && !begun.first_boot_done);
    assert_eq!(edition_for(bundle.spec(), &begun), "Windows 11 Pro");
    let record = bundle.install_state().unwrap().unwrap();
    let password = password(&host, bundle.spec()).unwrap().unwrap();
    assert!(!record.contains(password.as_str()));
    assert!(!record.contains("ABCDE"));

    // The disk holds both files, the password and the key.
    let disk = answer_disk(&host, &bundle, &begun).unwrap();
    let find = |needle: &[u8]| disk.windows(needle.len()).any(|w| w == needle);
    assert!(find(ANSWER_FILE.as_bytes()));
    assert!(find(first_logon_name().as_bytes()));
    assert!(find(
        format!("<Value>{}</Value>", password.as_str()).as_bytes()
    ));
    assert!(find(b"ABCDE-FGHIJ-KLMNO-PQRST-UVWXY"));

    first_boot_done(&bundle).unwrap();
    assert!(state(&bundle).unwrap().unwrap().first_boot_done);

    // Another computer's keyring has no password: no disk, and why.
    let elsewhere = tempfile::tempdir().unwrap();
    assert!(matches!(
        answer_disk(&self::host(&elsewhere), &bundle, &begun),
        Err(WindowsInstallError::NoPassword)
    ));

    // A damaged or newer record is refused.
    bundle
        .write_install_state("{\"version\": 2, \"user\": \"a\"}")
        .unwrap();
    let Err(WindowsInstallError::Format(why)) = state(&bundle) else {
        panic!("a newer install record was read");
    };
    assert!(why.contains(vm_core::formats::NEWER_WORDS), "{why}");
    bundle.write_install_state("{").unwrap();
    assert!(matches!(
        state(&bundle),
        Err(WindowsInstallError::Record(_))
    ));
}

#[test]
fn a_bad_choice_records_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let host = host(&dir);
    let bundle = Bundle::create(&dir.path().join("vm"), spec()).unwrap();
    let choices = Choices {
        user: Some("bad name!".into()),
        ..Choices::default()
    };
    assert!(begin(&host, &bundle, &choices, None).is_err());
    assert_eq!(state(&bundle).unwrap(), None);
    assert_eq!(password(&host, bundle.spec()).unwrap(), None);
}

#[test]
fn the_first_logon_marker_gives_the_progress() {
    assert_eq!(parse_marker(b"tools\r\n"), Some(Progress::Tools));
    assert_eq!(parse_marker(b"\xEF\xBB\xBFdone\r\n"), Some(Progress::Done));
    assert_eq!(
        parse_marker(b"remote-desktop"),
        Some(Progress::RemoteDesktop)
    );
    assert_eq!(
        parse_marker(b"failed: the guest tools installer said 1603\r\n"),
        Some(Progress::Failed(
            "the guest tools installer said 1603".into()
        ))
    );
    // Control characters are dropped, and the reason is cut short.
    let long = format!("failed: a\x1b[31m{}", "x".repeat(500));
    let Some(Progress::Failed(why)) = parse_marker(long.as_bytes()) else {
        panic!()
    };
    assert!(!why.contains('\x1b') && why.chars().count() == 200);
    assert_eq!(parse_marker(b"something else"), None);
    assert_eq!(parse_marker(b"\xFF\xFE"), None);

    // Read through the guest agent; no marker yet is the first logon.
    let wanted = marker_path();
    assert_eq!(wanted, format!("{}\\install-state", marker_folder()));
    let mut agent = crate::test_agent::agent(move |name, args| match name {
        "guest-file-open" if args["path"] == wanted.as_str() => json!({"return": 7}),
        "guest-file-read" => json!({"return": {"count": 4, "buf-b64": "ZG9uZQ==", "eof": true}}),
        "guest-file-close" => json!({"return": {}}),
        other => panic!("{other}"),
    });
    assert_eq!(read_progress(&mut agent), Progress::Done);
    let mut agent = crate::test_agent::agent(
        |_, _| json!({"error": {"class": "GenericError", "desc": "not found"}}),
    );
    assert_eq!(read_progress(&mut agent), Progress::FirstLogon);
}

#[test]
fn an_ended_install_is_recorded_then_finished_once() {
    let dir = tempfile::tempdir().unwrap();
    let host = host(&dir);
    let mut with_iso = spec();
    with_iso.cdroms[0].image = Some("/isos/win11.iso".into());
    let mut bundle = Bundle::create(&dir.path().join("vm"), with_iso).unwrap();
    let choices = Choices {
        user: Some("tester".into()),
        ..Choices::default()
    };
    let begun = begin(&host, &bundle, &choices, None).unwrap();
    assert_eq!(begun.installer.as_deref(), Some("/isos/win11.iso"));
    assert_eq!(progress_when_off(&begun), Progress::NotStarted);
    // Nothing to finish before it ends.
    assert!(!finish(&host, &mut bundle).unwrap());
    first_boot_done(&bundle).unwrap();
    assert_eq!(
        progress_when_off(&state(&bundle).unwrap().unwrap()),
        Progress::Stopped
    );

    // Progress that isn't an end records nothing; the first end is kept.
    record_outcome(&bundle, &Progress::Tools).unwrap();
    assert_eq!(state(&bundle).unwrap().unwrap().outcome, None);
    record_outcome(&bundle, &Progress::Done).unwrap();
    record_outcome(&bundle, &Progress::Failed("later".into())).unwrap();
    let ended = state(&bundle).unwrap().unwrap();
    assert_eq!(ended.outcome, Some(Outcome::Done));
    assert_eq!(progress_when_off(&ended), Progress::Done);

    assert!(finish(&host, &mut bundle).unwrap());
    assert!(state(&bundle).unwrap().unwrap().finished);
    assert_eq!(
        bundle.spec().cdroms[0].image,
        None,
        "the installer is ejected"
    );
    assert!(!finish(&host, &mut bundle).unwrap(), "once");
    let reopened = Bundle::open(bundle.root()).unwrap();
    assert_eq!(reopened.spec().cdroms[0].image, None);
}

#[test]
fn generalizing_runs_sysprep_after_deleting_the_kept_answers() {
    let script = generalize_script();
    for part in [
        "C:\\Windows\\Panther\\unattend.xml",
        "C:\\Windows\\Panther\\autounattend.xml",
        "install-state",
        "'/generalize','/oobe','/shutdown','/quiet'",
        "Sysprep_succeeded.tag",
    ] {
        assert!(script.contains(part), "{part}: {script}");
    }

    let dir = tempfile::tempdir().unwrap();
    let host = host(&dir);
    let bundle = Bundle::create(&dir.path().join("vm"), spec()).unwrap();
    let choices = Choices {
        user: Some("tester".into()),
        ..Choices::default()
    };
    begin(&host, &bundle, &choices, None).unwrap();
    let ran = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = std::rc::Rc::clone(&ran);
    let mut agent = crate::test_agent::agent(move |name, args| {
        seen.borrow_mut().push(name.to_owned());
        match name {
            "guest-exec" => {
                assert_eq!(args["path"], "powershell.exe");
                json!({"return": {"pid": 42}})
            }
            other => panic!("{other}"),
        }
    });
    // The install's account, whose password vmcraft has: clones log on to it.
    let started = start_generalize(&host, &mut agent, &bundle, None).unwrap();
    assert_eq!(started.user, "tester");
    assert!(started.existing_account);
    assert_eq!(started.step, GeneralizeStep::Running { pid: 42 });
    assert_eq!(generalize_state(&bundle).unwrap().as_ref(), Some(&started));
    assert_eq!(*ran.borrow(), ["guest-exec"]);
    // Another account is made new in each clone.
    let other = start_generalize(&host, &mut agent, &bundle, Some("someone")).unwrap();
    assert!(!other.existing_account);
    assert!(start_generalize(&host, &mut agent, &bundle, Some("bad name!")).is_err());

    // Still running, then failed with its log.
    let mut running = crate::test_agent::agent(|name, _| match name {
        "guest-exec-status" => json!({"return": {"exited": false}}),
        other => panic!("{other}"),
    });
    let followed = follow_generalize(&mut running, &bundle).unwrap().unwrap();
    assert_eq!(followed.step.word(), "running");
    let mut failed = crate::test_agent::agent(|name, _| match name {
        "guest-exec-status" => json!({"return": {"exited": true, "exitcode": 1}}),
        "guest-file-open" => json!({"return": 5}),
        // "Error: Sysprep\x07 failed\n", with a bell to drop.
        "guest-file-read" => {
            json!({"return": {"count": 22, "buf-b64": "RXJyb3I6IFN5c3ByZXAHIGZhaWxlZAo=", "eof": true}})
        }
        "guest-file-close" => json!({"return": {}}),
        other => panic!("{other}"),
    });
    let followed = follow_generalize(&mut failed, &bundle).unwrap().unwrap();
    let GeneralizeStep::Failed { why } = &followed.step else {
        panic!("{followed:?}")
    };
    assert!(why.contains("Error: Sysprep failed"), "{why}");
    assert_eq!(generalized(&bundle).unwrap(), None);

    // Off while running: done.
    start_generalize(&host, &mut agent, &bundle, None).unwrap();
    assert_eq!(
        generalize_stopped(&bundle).unwrap().unwrap().step,
        GeneralizeStep::Done
    );
    assert!(generalized(&bundle).unwrap().is_some());
}

#[test]
fn a_clone_of_a_generalized_windows_gets_its_first_start_answered() {
    let dir = tempfile::tempdir().unwrap();
    let host = host(&dir);
    let template = Bundle::create(&dir.path().join("template"), spec()).unwrap();
    let choices = Choices {
        user: Some("tester".into()),
        ..Choices::default()
    };
    begin(&host, &template, &choices, None).unwrap();
    let template_password = password(&host, template.spec()).unwrap().unwrap();
    let source = GeneralizeState {
        version: 1,
        user: "tester".into(),
        existing_account: true,
        step: GeneralizeStep::Done,
    };
    let mut clone_spec = spec();
    clone_spec.id = uuid::Uuid::new_v4();
    clone_spec.name = "Clone of Win".into();
    let clone = Bundle::create(&dir.path().join("clone"), clone_spec).unwrap();

    // The template's account: logged on to with its password, never made again.
    let state = begin_out_of_box(&host, &clone, (template.spec(), &source)).unwrap();
    assert!(state.out_of_box && state.existing_account && state.first_boot_done);
    assert_eq!(state.installer, None);
    let kept = password(&host, clone.spec()).unwrap().unwrap();
    assert_eq!(kept.as_str(), template_password.as_str());
    let disk = answer_disk(&host, &clone, &state).unwrap();
    let has = |needle: &str| disk.windows(needle.len()).any(|w| w == needle.as_bytes());
    assert!(!has("windowsPE") && !has("WillWipeDisk") && !has("LocalAccount"));
    assert!(has("oobeSystem") && has("<ComputerName>CLONE-OF-WIN</ComputerName>"));
    // After sysprep Windows reads removable media's Unattend.xml, not Autounattend.xml.
    assert!(has(OUT_OF_BOX_FILE) && !has(ANSWER_FILE));

    // A new account: made, with a new password.
    let fresh = GeneralizeState {
        existing_account: false,
        user: "someone".into(),
        ..source.clone()
    };
    let state = begin_out_of_box(&host, &clone, (template.spec(), &fresh)).unwrap();
    assert!(!state.existing_account);
    let disk = answer_disk(&host, &clone, &state).unwrap();
    let has = |needle: &str| disk.windows(needle.len()).any(|w| w == needle.as_bytes());
    assert!(has("LocalAccount") && has("<Name>someone</Name>"));
    assert_ne!(
        password(&host, clone.spec()).unwrap().unwrap().as_str(),
        template_password.as_str()
    );

    // The template's password missing from this keyring: no answers.
    let elsewhere = tempfile::tempdir().unwrap();
    assert!(matches!(
        begin_out_of_box(&self::host(&elsewhere), &clone, (template.spec(), &source)),
        Err(WindowsInstallError::NoPassword)
    ));
}

#[test]
fn finishing_removes_the_product_key_from_the_keyring() {
    let dir = tempfile::tempdir().unwrap();
    let host = host(&dir);
    let mut bundle = Bundle::create(&dir.path().join("vm"), spec()).unwrap();
    let choices = Choices {
        user: Some("tester".into()),
        product_key: Some("ABCDE-FGHIJ-KLMNO-PQRST-UVWXY".into()),
        ..Choices::default()
    };
    begin(&host, &bundle, &choices, None).unwrap();
    let key_name = product_key_name(bundle.spec());
    assert!(
        host.secrets
            .store()
            .unwrap()
            .get(&key_name)
            .unwrap()
            .is_some()
    );
    record_outcome(&bundle, &Progress::Done).unwrap();
    assert!(finish(&host, &mut bundle).unwrap());
    assert!(
        host.secrets
            .store()
            .unwrap()
            .get(&key_name)
            .unwrap()
            .is_none()
    );
    // The password stays, for Connect Now.
    assert!(password(&host, bundle.spec()).unwrap().is_some());
}

/// An empty qcow2 image, as `qemu-img create` writes one.
const BLANK_QCOW2: &[u8] = include_bytes!("../../../bundle/tests/data/plain-v3.qcow2");

// UI.24: a Windows installed by hand onto a blank virtio disk gets the drivers disk;
// anything else starts as before.
#[test]
fn only_a_windows_being_installed_on_a_virtio_disk_gets_the_drivers_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = host(&dir);
    host.virtio_win = Ok(crate::guest_tools::VirtioWin {
        path: PathBuf::from("/isos/virtio-win.iso"),
        version: [0, 1, 285],
        installer: true,
    });
    let mut count = 0;
    let mut wants = |change: &dyn Fn(&mut VmSpec), written: bool| {
        let mut spec = spec();
        spec.id = uuid::Uuid::new_v4();
        spec.tools_at_start = true;
        change(&mut spec);
        count += 1;
        let bundle = Bundle::create(&dir.path().join(format!("vm{count}")), spec).unwrap();
        if let Some(first) = bundle.spec().disks.first() {
            let path = bundle.path_of(&first.file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut bytes = BLANK_QCOW2.to_vec();
            if written {
                // Setup's partition table: the image's one L1 entry (at 12288, 4 KiB
                // clusters) to an L2 table at 16384, its first entry to a cluster at
                // 20480 whose first sector ends in the boot signature.
                bytes.resize(24576, 0);
                bytes[12288..12296].copy_from_slice(&((1_u64 << 63) | 16384).to_be_bytes());
                bytes[16384..16392].copy_from_slice(&((1_u64 << 63) | 20480).to_be_bytes());
                bytes[20990..20992].copy_from_slice(&[0x55, 0xaa]);
            }
            std::fs::write(path, bytes).unwrap();
        }
        wants_drivers_disk(&host, &bundle)
    };
    assert!(
        wants(&|_| {}, false),
        "virtio-scsi, installer in, disk blank"
    );
    assert!(wants(&|s| s.disks[0].bus = DiskBus::VirtioBlk, false));
    assert!(!wants(&|_| {}, true), "Setup has partitioned the disk");
    assert!(
        !wants(&|s| s.disks[0].bus = DiskBus::Nvme, false),
        "Windows has NVMe's driver"
    );
    assert!(!wants(&|s| s.disks[0].bus = DiskBus::Sata, false));
    assert!(
        !wants(&|s| s.cdroms[0].image = None, false),
        "nothing to install from"
    );
    assert!(!wants(&|s| s.cdroms[0].boot_order = None, false));
    assert!(
        !wants(&|s| s.tools_at_start = false, false),
        "no virtio-win for the VM"
    );
    assert!(!wants(&|s| s.disks.clear(), false));
    assert!(
        !wants(&|s| s.guest.family = spec::GuestFamily::Linux, false),
        "Linux has virtio drivers"
    );
    // A second disk doesn't matter: the first one, by boot order, is Windows'.
    assert!(!wants(
        &|s| {
            let mut data = s.disks[0].clone();
            data.id = "disk1".into();
            data.file = spec::BundlePath::new("disks/disk1.qcow2").unwrap();
            data.boot_order = None;
            s.disks[0].bus = DiskBus::Sata;
            s.disks.push(data);
        },
        false
    ));
}

#[test]
fn the_drivers_disk_holds_only_the_driver_paths() {
    let image = drivers_disk(&spec()).unwrap();
    let volume = iso::read(&mut std::io::Cursor::new(&image)).unwrap();
    assert_eq!(volume.label, DRIVERS_LABEL);
    assert_eq!(volume.root.len(), 1);
    assert!(volume.entry(ANSWER_FILE).is_some());
    let text = String::from_utf8_lossy(&image);
    assert!(text.contains("E:\\viostor\\w11\\amd64"));
    assert!(!text.contains("DiskConfiguration"));
    assert!(!text.contains("Password"));
    // A Windows the catalog doesn't name gets every version's folders.
    let mut unnamed = spec();
    unnamed.guest.variant = None;
    let text = String::from_utf8_lossy(&drivers_disk(&unnamed).unwrap()).into_owned();
    assert!(text.contains("D:\\vioscsi\\2k16\\amd64"));
    assert!(text.contains("D:\\vioscsi\\w10\\amd64"));
}
