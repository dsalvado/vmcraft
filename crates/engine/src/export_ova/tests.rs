#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

#[test]
fn file_names_inside_the_ova_are_plain_ascii() {
    assert_eq!(stem_of("Web server"), "Web-server");
    assert_eq!(stem_of("Año 2026: «prod»"), "Ao-2026-prod");
    assert_eq!(stem_of("../../etc"), "etc");
    assert_eq!(stem_of("…"), "vm");
    assert_eq!(stem_of(&"x".repeat(200)).len(), 60);
    for name in ["Web server", "../../etc", "…", "a/b\\c"] {
        assert!(ovf::plain_name(&format!("{}-disk1.vmdk", stem_of(name))));
    }
}

#[test]
fn the_guest_os_is_named_as_other_programs_know_it() {
    let mut spec =
        VmSpec::from_json(include_str!("../../../spec/tests/data/v1-windows-11.json")).unwrap();
    spec.guest.variant = Some("windows-11".into());
    assert_eq!(os_of(&spec).vbox_type, "Windows11_64");
    spec.guest.variant = Some("windows-server-2019".into());
    assert_eq!(os_of(&spec).vmw_type, "windows2019srv_64Guest");
    spec.guest.variant = None;
    assert_eq!(os_of(&spec).vbox_type, "Windows10_64");
    spec.guest = spec::GuestOs {
        family: GuestFamily::Linux,
        variant: Some("debian-13".into()),
    };
    let os = os_of(&spec);
    assert_eq!((os.cim_id, os.vbox_type.as_str()), (96, "Debian_64"));
    spec.guest.variant = None;
    assert_eq!(os_of(&spec).vmw_type, "otherLinux64Guest");
    spec.guest.family = GuestFamily::Bsd;
    assert_eq!(os_of(&spec).vbox_type, "FreeBSD_64");

    // Each reads back as its family through the import's own reading.
    for family in [GuestFamily::Windows, GuestFamily::Linux, GuestFamily::Bsd] {
        spec.guest = spec::GuestOs {
            family,
            variant: None,
        };
        let os = os_of(&spec);
        let envelope = ovf::Envelope {
            os_id: Some(os.cim_id),
            os_type: Some(os.vmw_type),
            os_description: Some(os.description),
            ..Default::default()
        };
        assert_eq!(crate::import_ovf::guest_of(&envelope), Some(family));
    }
}
