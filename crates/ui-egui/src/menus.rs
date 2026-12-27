//! The menus and the toolbar: which command each item runs, in what order.
//!
//! Labels, shortcuts and enabled state come from the commands ([`crate::commands`]), so the
//! tables here list only ids. `tests/bindings.rs` checks every id is a known command.

use craft::menu::{CommandRef, ItemRole, MenuBar, MenuRole, Row, from_items};

use crate::commands::Commands;

/// The menus' titles, in order.
pub const TITLES: [&str; 6] = ["File", "Edit", "View", "VM", "Tabs", "Help"];

/// A separator in [`MENUS`].
const SEPARATOR: &str = "-";

/// Each menu's items, top to bottom; [`SEPARATOR`] separates groups. An item written
/// `Submenu/id` goes in that submenu, where it first appears (`Submenu/-` separates
/// groups inside it). The layout adds Quit to File and moves About and Preferences where
/// the platform keeps them.
pub const MENUS: &[(&str, &[&str])] = &[
    (
        "File",
        &[
            "vm.create",
            "file.new-window",
            "vm.open",
            "vm.scan",
            "vm.import",
            "vm.import-ovf",
            "vm.import-vmx",
            "vm.move-in",
            "file.autostart",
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
            "view.full-screen-console",
            SEPARATOR,
            "view.library",
            "view.thumbnail-bar",
            "view.toolbar",
            "view.status-bar",
            SEPARATOR,
            "view.summary",
            "view.fit-console",
            "view.stretch-free",
            "view.autofit-guest",
            "view.share-clipboard",
        ],
    ),
    (
        "VM",
        &[
            // As the reference product (docs/behaviour/menus.md): Power, Snapshot and
            // Manage are submenus; the guest's power items come before the hardware's.
            "Power/vm.power-on",
            "Power/vm.power-on-connect",
            "Power/vm.shut-down",
            "Power/vm.suspend",
            "Power/vm.restart",
            "Power/-",
            "Power/vm.power-off",
            "Power/vm.reset",
            "Power/vm.power-on-firmware",
            "Power/-",
            "Power/vm.resume",
            "Power/vm.discard-state",
            "vm.removable-devices",
            "vm.pause",
            SEPARATOR,
            "vm.send-ctrl-alt-del",
            "vm.grab-input",
            SEPARATOR,
            "vm.connect",
            "edit.copy-ip",
            "vm.console",
            "vm.serial-console",
            SEPARATOR,
            "Snapshot/vm.snapshot",
            "Snapshot/vm.revert-current",
            "Snapshot/vm.snapshot-manager",
            "vm.screenshot",
            SEPARATOR,
            "Manage/vm.upgrade-machine",
            "Manage/vm.clone",
            "Manage/vm.make-template",
            "Manage/vm.generalize",
            "Manage/template.to-vm",
            "Manage/vm.rename",
            "Manage/-",
            "Manage/vm.move",
            "Manage/vm.move-back",
            "Manage/-",
            "Manage/vm.verify",
            "Manage/vm.log",
            "Manage/vm.log-folder",
            "Manage/vm.open-folder",
            "Manage/-",
            "Manage/library.favorite",
            "Manage/library.remove",
            "Manage/vm.delete",
            "vm.install-tools",
            SEPARATOR,
            "vm.settings",
        ],
    ),
    (
        "Tabs",
        &["view.home", SEPARATOR, "tabs.next", "tabs.previous"],
    ),
    (
        "Help",
        &[
            "help.contents",
            "help.check-computer",
            "log.read",
            "log.folder",
            "help.about",
        ],
    ),
];

/// The power button's commands: the first two are its face (Power On, or Suspend while the
/// VM runs), and all of them are its arrow's menu.
pub const TOOLBAR_POWER: &[&str] = &[
    "vm.power-on",
    "vm.power-on-firmware",
    "vm.shut-down",
    "vm.suspend",
    "vm.restart",
    "vm.power-off",
    "vm.reset",
];

/// The toolbar's icon buttons after the power button, by group.
pub const TOOLBAR: &[&[&str]] = &[
    &["vm.send-ctrl-alt-del"],
    &["vm.snapshot", "vm.revert-current", "vm.snapshot-manager"],
    &[
        "view.library",
        "view.thumbnail-bar",
        "view.full-screen-console",
    ],
    &["vm.console"],
    &["view.stretch-free"],
];

/// The toolbar's buttons at its far end, with their labels.
pub const TOOLBAR_END: &[&str] = &["vm.connect"];

/// The Home tab's tiles (`home::TILES`, which gives their words and pictures).
pub const HOME: &[&str] = &["vm.create", "vm.open", "edit.network-editor", "host.add"];

/// The summary page's buttons.
pub const SUMMARY: &[&str] = &[
    "vm.power-on",
    "vm.power-on-connect",
    "vm.shut-down",
    "vm.suspend",
    "vm.restart",
    "vm.connect",
    "vm.snapshot",
    "vm.revert-current",
    "vm.snapshot-manager",
    "vm.settings",
    "vm.upgrade-machine",
    "vm.log",
];

/// The buttons above a VM's console.
pub const CONSOLE: &[&str] = &[
    "view.summary",
    "view.full-screen-console",
    "view.fit-console",
    "view.stretch-free",
    "view.autofit-guest",
    "vm.send-ctrl-alt-del",
    "vm.grab-input",
    "vm.screenshot",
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

/// The library's context menu on a VM, by group: the VM menu's everyday items.
pub const LIBRARY_MENU: &[&[&str]] = &[
    &["vm.power-on", "vm.shut-down", "vm.suspend", "vm.restart"],
    &["vm.connect", "vm.console"],
    &["vm.snapshot", "vm.revert-current", "vm.snapshot-manager"],
    &["vm.rename", "vm.clone", "vm.move"],
    &["vm.settings", "vm.open-folder"],
    &["library.favorite", "library.remove", "vm.delete"],
];

/// The summary page's buttons for a template.
pub const SUMMARY_TEMPLATE: &[&str] = &["vm.clone", "template.to-vm", "vm.snapshot-manager"];

/// Every command id a control is bound to.
pub fn bound_ids() -> impl Iterator<Item = &'static str> {
    let menus = MENUS
        .iter()
        .flat_map(|(_, items)| items.iter().copied())
        .map(|item| split(item).1)
        .filter(|id| *id != SEPARATOR);
    let toolbar = TOOLBAR
        .iter()
        .flat_map(|group| group.iter().copied())
        .chain(TOOLBAR_POWER.iter().copied())
        .chain(TOOLBAR_END.iter().copied());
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
        .chain(LIBRARY_MENU.iter().flat_map(|group| group.iter().copied()))
}

/// A menu item's submenu, if it has one, and its command id (or [`SEPARATOR`]).
pub fn split(item: &str) -> (Option<&str>, &str) {
    match item.split_once('/') {
        Some((submenu, id)) => (Some(submenu), id),
        None => (None, item),
    }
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
    menu_bar_with_tabs(commands, preview, &[])
}

/// The menu bar, with the Tabs menu listing `tabs` (the open VM tabs' names, the first
/// [`crate::commands::MAX_TABS_LISTED`]) after its own items.
pub fn menu_bar_with_tabs(commands: &Commands, preview: bool, tabs: &[String]) -> MenuBar {
    let mut rows = Vec::new();
    for (title, items) in MENUS {
        // For the menu (None) and each submenu: a separator is owed, and anything shown.
        let mut levels: Vec<(Option<&str>, bool, bool)> = Vec::new();
        for item in *items {
            let (submenu, id) = split(item);
            let at = match levels.iter().position(|(level, ..)| *level == submenu) {
                Some(at) => at,
                None => {
                    levels.push((submenu, false, false));
                    levels.len() - 1
                }
            };
            let path: Vec<&str> = std::iter::once(*title).chain(submenu).collect();
            let Some((_, separate, any)) = levels.get_mut(at) else {
                continue;
            };
            if id == SEPARATOR {
                *separate = *any;
                continue;
            }
            let Some(info) = commands.get(id).filter(|_| shown(commands, id, preview)) else {
                continue;
            };
            if *separate {
                rows.push(Row::separator(&path));
                *separate = false;
            }
            rows.push(Row::new(&path, CommandRef::new(id), info.label.as_str()));
            *any = true;
        }
        if *title == "Tabs" && !tabs.is_empty() {
            rows.push(Row::separator(&[title]));
            for (n, name) in tabs
                .iter()
                .take(crate::commands::MAX_TABS_LISTED)
                .enumerate()
            {
                let id = format!("tabs.show-{}", n + 1);
                rows.push(Row::new(&[title], CommandRef::new(id), name.as_str()));
            }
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
    fn the_tabs_menu_lists_the_open_tabs() {
        let commands = Commands::new(Vec::new());
        let names: Vec<String> = (1..=12).map(|n| format!("VM {n}")).collect();
        let bar = menu_bar_with_tabs(&commands, false, &names);
        let listed: Vec<(String, String)> = bar
            .items()
            .iter()
            .filter(|item| item.command.id.starts_with("tabs.show-"))
            .map(|item| (item.command.id.clone(), item.label.to_string()))
            .collect();
        assert_eq!(listed.len(), crate::commands::MAX_TABS_LISTED);
        assert_eq!(
            listed.first(),
            Some(&("tabs.show-1".to_owned(), "VM 1".to_owned()))
        );
        assert!(
            !menu_bar(&commands, false)
                .items()
                .iter()
                .any(|item| item.command.id.starts_with("tabs.show-"))
        );
    }

    #[test]
    fn the_vm_menu_has_power_snapshot_and_manage_submenus() {
        use craft::menu::Node;
        let info = |id: &str| CommandInfo {
            id: id.into(),
            label: id.into(),
            description: String::new(),
            shortcut: None,
            planned: None,
            required: Vec::new(),
            local: false,
        };
        let ids = [
            "vm.power-on",
            "vm.shut-down",
            "vm.power-off",
            "vm.snapshot",
            "vm.clone",
            "vm.delete",
            "vm.pause",
            "vm.settings",
        ];
        let commands = Commands::new(ids.iter().map(|id| info(id)).collect());
        let bar = menu_bar(&commands, false);
        let vm = bar.menus.iter().find(|menu| menu.title == "VM").unwrap();
        let submenu = |name: &str| -> Vec<String> {
            vm.children
                .iter()
                .find_map(|node| match node {
                    Node::Submenu {
                        label, children, ..
                    } if label == name => Some(children),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no {name} submenu"))
                .iter()
                .map(|node| match node {
                    Node::Item(item) => item.command.id.clone(),
                    Node::Separator => "-".into(),
                    Node::Submenu { label, .. } => label.clone(),
                    _ => String::new(),
                })
                .collect()
        };
        // The guest's power items, then the hardware's; Resume is the window's own.
        assert_eq!(
            submenu("Power"),
            [
                "vm.power-on",
                "vm.shut-down",
                "-",
                "vm.power-off",
                "-",
                "vm.resume"
            ]
        );
        assert_eq!(submenu("Snapshot"), ["vm.snapshot", "vm.snapshot-manager"]);
        assert_eq!(submenu("Manage"), ["vm.clone", "-", "vm.delete"]);
        let top: Vec<String> = vm
            .children
            .iter()
            .filter_map(|node| match node {
                Node::Item(item) => Some(item.command.id.clone()),
                _ => None,
            })
            .collect();
        let at = |id: &str| top.iter().position(|t| t == id);
        assert!(at("vm.pause") < at("vm.settings"), "{top:?}");
        assert!(
            at("vm.pause").is_some() && at("vm.power-on").is_none(),
            "{top:?}"
        );
        assert!(bound_ids().any(|id| id == "vm.reset"));
        assert!(!bound_ids().any(|id| id.contains('/')));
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

    #[test]
    fn task_groups_outside_the_milestones_show_greyed_out_in_releases() {
        let ui = CommandInfo {
            id: "vm.rename".into(),
            label: "Rename".into(),
            description: String::new(),
            shortcut: None,
            planned: Some("UI.2".into()),
            required: Vec::new(),
            local: false,
        };
        let commands = Commands::new(vec![ui]);
        assert!(shown(&commands, "vm.rename", false));
        let context = crate::commands::Context::default();
        assert_eq!(
            commands.state("vm.rename", &context),
            Err("Not yet implemented (planned for UI.2).".into())
        );
    }
}
