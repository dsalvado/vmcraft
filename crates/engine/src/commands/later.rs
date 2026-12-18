//! Commands the behaviour notes (`docs/behaviour/`) ask for that aren't written yet:
//! each is listed with the task that brings it (UI.2 to UI.9 in the execution plan),
//! so the window shows it greyed out with that reason and the CLI and MCP list it.

use super::Command;
use super::vm::planned;

pub fn commands() -> Vec<Command> {
    vec![
        // UI.9: Settings › Hardware extras.
        planned(
            "vm.disk-compact",
            "Compact Disk",
            "Gives the shut-down VM's unused disk space back to this computer.",
            "UI.9",
        ),
    ]
}
