//! Every control is bound to a known command: one of the interface's own, or one the engine's
//! registry defines. A control bound to a misspelt or removed id fails here, not in the app.

use std::collections::HashSet;

use engine::commands::Registry;
use ui_egui::commands::{CommandInfo, Commands, UI_COMMANDS};
use ui_egui::menus;

fn engine_ids() -> HashSet<String> {
    Registry::default()
        .commands()
        .iter()
        .map(|command| command.id.to_owned())
        .collect()
}

#[test]
fn every_control_runs_a_known_command() {
    let engine = engine_ids();
    let local: HashSet<&str> = UI_COMMANDS.iter().map(|(id, ..)| *id).collect();
    let unknown: Vec<&str> = menus::bound_ids()
        .filter(|id| !local.contains(id) && !engine.contains(*id))
        .collect();
    assert!(
        unknown.is_empty(),
        "controls bound to unknown commands: {unknown:?}"
    );
}

/// M9.4: a problem's Fix runs a command the window knows.
#[test]
fn every_problem_fix_runs_a_known_command() {
    let engine = engine_ids();
    let local: HashSet<&str> = UI_COMMANDS.iter().map(|(id, ..)| *id).collect();
    let unknown: Vec<&str> = vm_core::problems::known()
        .filter_map(|problem| problem.fix)
        .map(|fix| fix.command)
        .filter(|id| !local.contains(id) && !engine.contains(*id))
        .collect();
    assert!(
        unknown.is_empty(),
        "fixes run unknown commands: {unknown:?}"
    );
}

#[test]
fn interface_and_engine_ids_never_collide() {
    let engine = engine_ids();
    let both: Vec<&str> = UI_COMMANDS
        .iter()
        .map(|(id, ..)| *id)
        .filter(|id| engine.contains(*id))
        .collect();
    assert!(both.is_empty(), "defined twice: {both:?}");
}

#[test]
fn every_engine_command_reaches_the_keymap() {
    let described = CommandInfo::from_describe(&Registry::default().describe());
    assert_eq!(
        described.len(),
        engine_ids().len(),
        "every described command is read"
    );
    let commands = Commands::new(described);
    let catalog = commands.catalog();
    assert!(
        catalog.is_some(),
        "the catalog rejects a command definition"
    );
    for (id, ..) in UI_COMMANDS {
        assert!(commands.get(id).is_some(), "{id}");
    }
}

#[test]
fn only_add_a_host_hides_from_a_release_build() {
    // Planned items of v1.0 show disabled with their task; Add a Host, planned after
    // v1.0 (M9.8), is the only control a release build hides.
    let commands = Commands::new(CommandInfo::from_describe(&Registry::default().describe()));
    let mut hidden: Vec<&str> = menus::bound_ids()
        .filter(|id| !menus::shown(&commands, id, false))
        .collect();
    hidden.sort_unstable();
    hidden.dedup();
    assert_eq!(hidden, ["host.add"], "hidden from a release build");
}
