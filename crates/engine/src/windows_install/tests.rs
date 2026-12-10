#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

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
    assert_eq!(files[0].0, "autounattend.xml");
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
