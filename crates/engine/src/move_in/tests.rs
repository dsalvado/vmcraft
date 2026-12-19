#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use serde_json::json;

use super::*;

fn network(value: serde_json::Value) -> Network {
    serde_json::from_value(value).unwrap()
}

fn lab() -> Network {
    network(json!({"name": "lab", "mode": "host-only", "subnet": "10.9.8.0/24", "dhcp": true}))
}

#[test]
fn actions_read_as_name_equals_action() {
    let actions = parse_actions("lab=create, office=to:lan,dmz=disconnect,home=keep").unwrap();
    assert_eq!(actions["lab"], Action::Create);
    assert_eq!(actions["office"], Action::To("lan".into()));
    assert_eq!(actions["dmz"], Action::Disconnect);
    assert_eq!(actions["home"], Action::Keep);
    assert!(parse_actions("").unwrap().is_empty());
    for bad in ["lab", "lab=make", "lab=to:Bad Name", "lab=keep,lab=create"] {
        assert!(parse_actions(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_network_left_out_is_kept_when_it_matches_else_made() {
    let mut here = Networks::default();
    here.add(lab()).unwrap();
    assert_eq!(
        default_action("lab", Some(Mode::HostOnly), Some(&lab()), &here).unwrap(),
        Action::Keep
    );
    // Here with another mode: the caller must choose.
    let why = default_action("lab", Some(Mode::Private), None, &here).unwrap_err();
    assert!(why.contains("host-only here"), "{why}");
    // Missing: made when the package defines it, else the caller must choose.
    let empty = Networks::default();
    assert_eq!(
        default_action("lab", Some(Mode::HostOnly), Some(&lab()), &empty).unwrap(),
        Action::Create
    );
    assert!(default_action("lab", Some(Mode::HostOnly), None, &empty).is_err());
}

#[test]
fn chosen_actions_are_checked_against_this_host() {
    let mut here = Networks::default();
    here.add(lab()).unwrap();
    let empty = Networks::default();
    assert!(check_action("lab", &Action::Keep, None, &here).is_ok());
    assert!(check_action("lab", &Action::Keep, None, &empty).is_err());
    assert!(check_action("lab", &Action::Create, Some(&lab()), &here).is_err());
    assert!(check_action("lab", &Action::Create, None, &empty).is_err());
    assert!(check_action("lab", &Action::Create, Some(&lab()), &empty).is_ok());
    assert!(check_action("x", &Action::To("lab".into()), None, &here).is_ok());
    assert!(check_action("x", &Action::To("lab".into()), None, &empty).is_err());
    assert!(check_action("x", &Action::Disconnect, None, &empty).is_ok());
}

#[test]
fn adapters_follow_the_mode_of_their_network_here() {
    let mut here = Networks::default();
    here.add(lab()).unwrap();
    here.add(network(json!({"name": "lan", "mode": "bridged"})))
        .unwrap();
    assert_eq!(
        attachment("lab", &Action::Keep, &here),
        Some(NetworkAttachment::HostOnly {
            network: "lab".into()
        })
    );
    assert_eq!(
        attachment("office", &Action::To("lan".into()), &here),
        Some(NetworkAttachment::Bridged {
            network: "lan".into()
        })
    );
    assert_eq!(
        attachment("office", &Action::Disconnect, &here),
        Some(NetworkAttachment::Disconnected {})
    );
    assert_eq!(attachment("gone", &Action::Keep, &here), None);
}

#[test]
fn a_bridged_network_drops_a_host_adapter_this_computer_lacks() {
    let dir = tempfile::TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("class/net/eth0")).unwrap();
    let on =
        |adapter: &str| network(json!({"name": "lan", "mode": "bridged", "host_adapter": adapter}));
    let (kept, dropped) = for_this_host(&on("eth0"), dir.path());
    assert_eq!(
        (kept.host_adapter.as_deref(), dropped),
        (Some("eth0"), false)
    );
    let (made, dropped) = for_this_host(&on("enp9s0"), dir.path());
    assert_eq!((made.host_adapter, dropped), (None, true));
}
