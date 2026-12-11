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
    assert_eq!(drivers.version, "w11");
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
    assert_eq!(driver_version(Some("windows-server-2022")), "2k22");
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
    assert!(matches!(
        state(&bundle),
        Err(WindowsInstallError::Record(_))
    ));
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
    assert!(!finish(&mut bundle).unwrap());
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

    assert!(finish(&mut bundle).unwrap());
    assert!(state(&bundle).unwrap().unwrap().finished);
    assert_eq!(
        bundle.spec().cdroms[0].image,
        None,
        "the installer is ejected"
    );
    assert!(!finish(&mut bundle).unwrap(), "once");
    let reopened = Bundle::open(bundle.root()).unwrap();
    assert_eq!(reopened.spec().cdroms[0].image, None);
}
