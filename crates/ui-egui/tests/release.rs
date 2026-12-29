#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! M9.8: what a release build shows. Items planned after this release are hidden; an
//! item it shows but that isn't built yet names a task of this release still to do, in
//! `plan/execution-plan.md`. So a task marked done with its item unbuilt, or an item
//! left on a finished milestone, fails here rather than reaching a release as "Not yet
//! implemented".

use std::path::Path;

use engine::commands::Registry;
use ui_egui::commands::{self, CommandInfo, Commands};
use ui_egui::menus;

/// Every command the window knows: the engine's and its own.
fn all() -> Vec<CommandInfo> {
    let mut infos = CommandInfo::from_describe(&Registry::default().describe());
    infos.extend(CommandInfo::local());
    infos
}

fn plan() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plan/execution-plan.md");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The plan's row for `task`, such as `| M9.11 | ... |`.
fn row<'a>(plan: &'a str, task: &str) -> Option<&'a str> {
    let start = format!("| {task} |");
    plan.lines().find(|line| line.starts_with(&start))
}

/// Whether a plan row says its task is done ("Done 26 Dec 2026").
fn done(row: &str) -> bool {
    row.split("Done ").skip(1).any(|after| {
        let mut words = after.split_whitespace();
        let day = words.next().is_some_and(|d| d.parse::<u8>().is_ok());
        let month = words
            .next()
            .is_some_and(|m| m.len() == 3 && m.chars().all(|c| c.is_ascii_alphabetic()));
        let year = words
            .next()
            .is_some_and(|y| y.trim_end_matches(|c: char| !c.is_ascii_digit()).len() == 4);
        day && month && year
    })
}

#[test]
fn release_builds_show_unbuilt_items_only_for_tasks_still_to_do() {
    let plan = plan();
    let mut stale = Vec::new();
    for info in all() {
        let Some(planned) = info.planned.as_deref() else {
            continue;
        };
        if !commands::in_this_release(planned) {
            continue;
        }
        match row(&plan, planned) {
            Some(row) if !done(row) => {}
            Some(_) => stale.push(format!("{} (planned for {planned}, marked done)", info.id)),
            None => stale.push(format!(
                "{} (planned for {planned}, not a task of the plan; name one, or plan it after v1.0)",
                info.id
            )),
        }
    }
    assert!(
        stale.is_empty(),
        "a release build would show these as not yet implemented: {stale:?}"
    );
}

#[test]
fn release_builds_hide_what_comes_after_this_release() {
    let infos = all();
    let later: Vec<String> = infos
        .iter()
        .filter(|info| !info.in_this_release())
        .map(|info| info.id.clone())
        .collect();
    assert!(
        later.contains(&"host.add".to_owned()),
        "Add a Host is planned after v1.0: {later:?}"
    );
    let commands = Commands::new(infos);
    for id in &later {
        assert!(
            !menus::shown(&commands, id, false),
            "{id} shows in a release build"
        );
        assert!(
            menus::shown(&commands, id, true),
            "{id} hides from the preview"
        );
    }
    for id in menus::HOME {
        let shown = menus::shown(&commands, id, false);
        assert_eq!(shown, !later.iter().any(|l| l == id), "{id} on Home");
    }
}

#[test]
fn plans_are_read_as_this_release_or_later() {
    for plan in ["M1", "M9", "M9.11", "UI.2", "HW.3", "PERF.1", "v1.0"] {
        assert!(commands::in_this_release(plan), "{plan}");
    }
    for plan in [
        "M10",
        "M10.1",
        "v1.1",
        "v2.0",
        "after v1.0",
        "",
        "M",
        "UI",
        "XX.1",
    ] {
        assert!(!commands::in_this_release(plan), "{plan}");
    }
}

#[test]
fn done_marks_are_read_from_the_plan() {
    assert!(done(
        "| M9.7 | Boot time. Done 26 Dec 2026 (measured). | M9.4 |"
    ));
    assert!(done("| UI.2 | Library. Done 17 Dec 2026. |"));
    assert!(!done("| M9.11 | Docs: a user guide. | M9.4 |"));
    assert!(!done("| X | Done soon. |"));
    let plan = plan();
    assert!(done(row(&plan, "M9.6").unwrap()));
    // A task that waits on craft-libs, so stays open for now.
    assert!(!done(row(&plan, "M9.6c").unwrap()));
}
