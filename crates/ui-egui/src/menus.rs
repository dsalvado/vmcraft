//! The menus and the toolbar: which command each item runs, in what order.
//!
//! Labels, shortcuts and enabled state come from the commands ([`crate::commands`]), so the
//! tables here list only ids. `tests/bindings.rs` checks every id is a known command.

use craft::menu::{CommandRef, ItemRole, MenuBar, MenuRole, Row, from_items};

use crate::commands::Commands;

/// The menus' titles, in order.
pub const TITLES: [&str; 5] = ["File", "Edit", "View", "VM", "Help"];

/// A separator in [`MENUS`].
const SEPARATOR: &str = "-";

/// Each menu's items, top to bottom; [`SEPARATOR`] separates groups. The layout adds Quit
/// to File and moves About and Preferences where the platform keeps them.
pub const MENUS: &[(&str, &[&str])] = &[
    (
        "File",
        &[
            "vm.create",
            "vm.open",
            "vm.import",
            "vm.import-ovf",
            SEPARATOR,
            "host.add",
            "vm.export-ovf",
            SEPARATOR,
            "file.close-tab",
        ],
    ),
    (
        "Edit",
        &[
            "edit.copy-ip",
            SEPARATOR,
            "edit.network-editor",
            "edit.preferences",
        ],
    ),
    (
        "View",
        &[
            "view.library",
            "view.home",
            SEPARATOR,
            "view.summary",
            "view.fit-console",
            "view.autofit-guest",
            "view.share-clipboard",
            "view.full-screen-console",
        ],
    ),
    (
        "VM",
        &[
            "vm.power-on",
            "vm.power-on-connect",
            "vm.suspend",
            "vm.resume",
            "vm.shut-down",
            "vm.power-off",
            "vm.restart",
            "vm.discard-state",
            SEPARATOR,
            "vm.connect",
            "edit.copy-ip",
            "vm.console",
            "vm.serial-console",
            "vm.send-ctrl-alt-del",
            SEPARATOR,
            "vm.snapshot",
            "vm.snapshot-manager",
            SEPARATOR,
            "vm.clone",
            "vm.make-template",
            "vm.generalize",
            "template.to-vm",
            "vm.move",
            "vm.move-back",
            "vm.install-tools",
            SEPARATOR,
            "vm.removable-devices",
            "vm.settings",
            "vm.verify",
            "vm.log",
            "vm.log-folder",
            SEPARATOR,
            "library.remove",
        ],
    ),
    (
        "Help",
        &["help.contents", "log.read", "log.folder", "help.about"],
    ),
];

/// The toolbar's commands by group.
pub const TOOLBAR: &[&[&str]] = &[
    &["vm.power-on", "vm.suspend", "vm.shut-down", "vm.restart"],
    &["vm.snapshot", "vm.snapshot-manager"],
    &["vm.connect", "vm.console", "vm.settings"],
];

/// The Home tab's buttons.
pub const HOME: &[&str] = &[
    "vm.create",
    "vm.open",
    "host.add",
    "edit.network-editor",
    "log.read",
];

/// The summary page's buttons.
pub const SUMMARY: &[&str] = &[
    "vm.power-on",
    "vm.shut-down",
    "vm.suspend",
    "vm.restart",
    "vm.snapshot",
    "vm.snapshot-manager",
    "vm.settings",
    "vm.log",
];

/// The buttons above a VM's console.
pub const CONSOLE: &[&str] = &[
    "view.summary",
    "view.full-screen-console",
    "view.fit-console",
    "view.autofit-guest",
    "vm.send-ctrl-alt-del",
    "vm.snapshot",
    "vm.serial-console",
    "vm.shut-down",
    "vm.restart",
    "vm.power-off",
    "vm.log",
];

/// The buttons above a VM's serial console.
pub const SERIAL: &[&str] = &[
    "view.summary",
    "vm.console",
    "vm.shut-down",
    "vm.restart",
    "vm.power-off",
    "vm.log",
];

/// The slim toolbar over a full-screen console.
pub const FULL_SCREEN: &[&str] = &[
    "view.full-screen-console",
    "vm.send-ctrl-alt-del",
    "vm.snapshot",
    "view.fit-console",
    "view.autofit-guest",
];

/// The summary page's buttons for a suspended VM.
pub const SUMMARY_SUSPENDED: &[&str] = &[
    "vm.resume",
    "vm.discard-state",
    "vm.snapshot-manager",
    "vm.settings",
];

/// The summary page's buttons for a VM that moved to another host.
pub const SUMMARY_MOVED: &[&str] = &["vm.move-back", "vm.log"];

/// The summary page's buttons for a template.
pub const SUMMARY_TEMPLATE: &[&str] = &["vm.clone", "template.to-vm", "vm.snapshot-manager"];

/// Every command id a control is bound to.
pub fn bound_ids() -> impl Iterator<Item = &'static str> {
    let menus = MENUS
        .iter()
        .flat_map(|(_, items)| items.iter().copied())
        .filter(|id| *id != SEPARATOR);
    let toolbar = TOOLBAR.iter().flat_map(|group| group.iter().copied());
    menus
        .chain(toolbar)
        .chain(HOME.iter().copied())
        .chain(SUMMARY.iter().copied())
        .chain(SUMMARY_SUSPENDED.iter().copied())
        .chain(SUMMARY_TEMPLATE.iter().copied())
        .chain(SUMMARY_MOVED.iter().copied())
        .chain(CONSOLE.iter().copied())
        .chain(FULL_SCREEN.iter().copied())
        .chain(SERIAL.iter().copied())
}

/// Whether a build of this kind shows `id`: release builds leave out commands planned for a
/// later release, development builds show everything, disabled.
pub fn shown(commands: &Commands, id: &str, preview: bool) -> bool {
    commands
        .get(id)
        .is_some_and(|info| preview || info.in_this_release())
}

/// The menu bar over `commands`. Items whose command is unknown or not shown are left out,
/// and so is a separator with nothing after it.
pub fn menu_bar(commands: &Commands, preview: bool) -> MenuBar {
    let mut rows = Vec::new();
    for (title, items) in MENUS {
        let mut separate = false;
        let mut any = false;
        for id in *items {
            if *id == SEPARATOR {
                separate = any;
                continue;
            }
            let Some(info) = commands.get(id).filter(|_| shown(commands, id, preview)) else {
                continue;
            };
            if separate {
                rows.push(Row::separator(&[title]));
                separate = false;
            }
            rows.push(Row::new(
                &[title],
                CommandRef::new(*id),
                info.label.as_str(),
            ));
            any = true;
        }
    }
    let mut bar = from_items(&TITLES, &rows);
    bar.tag_menu("File", MenuRole::File);
    bar.tag_menu("Edit", MenuRole::Edit);
    bar.tag_menu("View", MenuRole::View);
    bar.tag_menu("Help", MenuRole::Help);
    bar.tag_item(&CommandRef::new("help.about"), ItemRole::About);
    bar.tag_item(&CommandRef::new("edit.preferences"), ItemRole::Settings);
    bar
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::CommandInfo;

    #[test]
    fn every_menu_has_a_title() {
        for (title, _) in MENUS {
            assert!(TITLES.contains(title), "{title}");
        }
    }

    #[test]
    fn the_bar_holds_the_interface_commands() {
        let commands = Commands::new(Vec::new());
        let bar = menu_bar(&commands, false);
        let ids: Vec<String> = bar
            .items()
            .iter()
            .map(|item| item.command.id.clone())
            .collect();
        assert!(ids.iter().any(|id| id == "view.library"));
        assert!(ids.iter().any(|id| id == "help.about"));
        assert!(
            !ids.iter().any(|id| id == "vm.power-on"),
            "backend commands come from the backend"
        );
    }

    #[test]
    fn later_releases_show_only_in_preview() {
        let later = CommandInfo {
            id: "vm.power-on".into(),
            label: "Power On".into(),
            description: String::new(),
            shortcut: None,
            planned: Some("M12".into()),
            required: Vec::new(),
            local: false,
        };
        let commands = Commands::new(vec![later]);
        assert!(!shown(&commands, "vm.power-on", false));
        assert!(shown(&commands, "vm.power-on", true));
    }
}
