#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use serde_json::json;

use super::*;

fn readiness(ready: bool, done: bool) -> Value {
    json!({
        "ready": ready,
        "first_run_done": done,
        "can_set_up": true,
        "family": "fedora",
        "why_not": null,
        "setup_fixes": ["network-helper"],
        "items": [
            {"id": "space", "title": "Free space for VMs", "level": "recommended",
             "state": "low", "detail": "3.0 GiB free in /home/someone/VMs.",
             "needed_for": "Disks of new VMs.",
             "fix": {"kind": "manual", "what": "Free some space."}},
            {"id": "kvm", "title": "Hardware virtualization (KVM)", "level": "required",
             "state": if ready { "ok" } else { "missing" },
             "detail": "/dev/kvm is there, but you aren't in the group allowed to open it.",
             "needed_for": "Running VMs at full speed.",
             "fix": if ready { Value::Null } else {
                 json!({"kind": "command", "command": "sudo usermod -aG kvm someone",
                        "then": "Sign out and in again."}) }},
            {"id": "network-helper", "title": "Network helper", "level": "recommended",
             "state": "missing", "detail": "It isn't answering: no such file.",
             "needed_for": "Shared NAT networks.", "fix": {"kind": "setup"}},
            {"id": "virtiofsd", "title": "Shared folders (virtiofsd)", "level": "optional",
             "state": "missing", "detail": "virtiofsd wasn't found.",
             "needed_for": "Sharing folders.", "fix": {"kind": "install", "package": "virtiofsd",
                     "commands": [
                         {"family": "debian", "systems": "Ubuntu and Debian",
                          "command": "sudo apt install virtiofsd"},
                         {"family": "fedora", "systems": "Fedora",
                          "command": "sudo dnf install virtiofsd"}],
                     "guide": "https://example.org/guide#parts",
                     "download": null}},
            {"id": "qemu", "title": "QEMU", "level": "required", "state": "ok",
             "detail": "QEMU 8.2.", "needed_for": "Running every VM.", "fix": null},
        ],
    })
}

fn setup() -> Value {
    json!({"items": [{"id": "network-helper", "title": "Network helper",
                      "explanation": "A small program."}]})
}

#[test]
fn the_items_are_read_most_important_first() {
    let screen = FirstRun::new(Ok(readiness(false, false)), Ok(setup()));
    let ids: Vec<&str> = screen.checks.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["kvm", "qemu", "space", "network-helper", "virtiofsd"]);
    assert_eq!(
        screen.checks[0].fix,
        Fix::Command {
            command: "sudo usermod -aG kvm someone".into(),
            then: "Sign out and in again.".into()
        }
    );
    let Fix::Install(install) = &screen.checks[4].fix else {
        panic!("virtiofsd is installed");
    };
    assert_eq!(install.package, "virtiofsd");
    assert_eq!(install.commands.len(), 2);
    assert_eq!(
        install.guide.as_deref(),
        Some("https://example.org/guide#parts")
    );
    assert_eq!(install.download, None);
    assert_eq!(screen.family.as_deref(), Some("fedora"));
    assert_eq!(
        install.command_for(screen.family.as_deref()),
        Some("sudo dnf install virtiofsd")
    );
    assert_eq!(install.command_for(Some("suse")), None);
    assert_eq!(install.command_for(None), None);
    assert_eq!(screen.checks[1].fix, Fix::None);
    let by_setup: Vec<&str> = screen.by_setup().iter().map(|c| c.id.as_str()).collect();
    assert_eq!(by_setup, ["network-helper"]);
    assert_eq!(
        screen.setup_explained,
        [("Network helper".to_owned(), "A small program.".to_owned())]
    );
    assert_eq!(screen.to_fix().count(), 4);
}

#[test]
fn the_verdict_says_whether_vms_can_run() {
    let blocked = FirstRun::new(Ok(readiness(false, false)), Ok(setup()));
    assert_eq!(
        blocked.verdict(),
        (
            Tone::Bad,
            "VMs can't run here yet: 1 thing they need is missing.".into()
        )
    );
    let ready = FirstRun::new(Ok(readiness(true, false)), Ok(setup()));
    assert_eq!(
        ready.verdict(),
        (
            Tone::Good,
            "VMs can run here. 3 more things are worth setting up.".into()
        )
    );
    let broken = FirstRun::new(Err("the engine is gone".into()), Err("no".into()));
    assert_eq!(broken.verdict().0, Tone::Bad);
    assert!(broken.checks.is_empty() && !broken.ready);
}

#[test]
fn it_opens_at_launch_until_seen_and_while_something_required_is_missing() {
    assert!(FirstRun::wanted(&readiness(true, false)));
    assert!(FirstRun::wanted(&readiness(false, true)));
    assert!(!FirstRun::wanted(&readiness(true, true)));
    assert!(FirstRun::wanted(&json!({})));
}

#[test]
fn hostile_answers_are_bounded_and_odd_items_left_out() {
    let long = "x".repeat(100_000);
    let mut items = vec![
        json!({"id": "a", "title": long, "level": "required", "state": "ok"}),
        json!({"id": "b", "title": "B", "level": "urgent", "state": "ok"}),
        json!({"id": "c", "title": "C", "level": "optional", "state": "gone"}),
        json!({"id": "d", "title": "D", "level": "optional", "state": "missing",
               "fix": {"kind": "teleport"}}),
        json!({"id": "e", "title": "E", "level": "optional", "state": "missing",
               "fix": {"kind": "install"}}),
        json!({"id": "f", "title": "F", "level": "optional", "state": "missing",
               "fix": {"kind": "install", "package": "p",
                       "guide": "javascript:alert(1)", "download": "http://plain.example",
                       "commands": (0..50).map(|n| json!({"family": format!("f{n}"),
                           "systems": "S", "command": "c"})).collect::<Vec<_>>()}}),
        json!("not an object"),
    ];
    items.extend(
        (0..100).map(
            |n| json!({"id": format!("x{n}"), "title": "X", "level": "optional", "state": "ok"}),
        ),
    );
    let screen = FirstRun::new(Ok(json!({"ready": "yes", "items": items})), Ok(json!(7)));
    assert_eq!(screen.checks[0].title.chars().count(), MAX_TEXT);
    assert!(
        screen
            .checks
            .iter()
            .all(|c| !["b", "c", "d", "e"].contains(&c.id.as_str()))
    );
    assert!(screen.checks.len() <= MAX_ITEMS);
    let f = screen.checks.iter().find(|c| c.id == "f").unwrap();
    let Fix::Install(install) = &f.fix else {
        panic!("f is an install");
    };
    assert_eq!(install.guide, None, "only https pages are opened");
    assert_eq!(install.download, None, "only https pages are opened");
    assert_eq!(install.commands.len(), MAX_FAMILIES);
    assert!(!screen.ready, "only true is ready");
    assert!(screen.setup_explained.is_empty());
}
