//! Small pieces of the window's look that several places share: a section title with a
//! rule under it, and a list with one entry picked (the library, Settings' device
//! list), each entry with an icon and, optionally, a value at its end.

use craft::behavior::{IconId, Selection, keyed};
use craft::ui::contract::{Bind, Gap, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::display::{Divider, Text};
use craft::ui::layout_components::Stack;
use craft::ui::list::{List, ListRow};
use craft::ui::primitives::IconSpec;
use craft::ui::style::TypeRole;
use egui::Ui;

pub mod theme;

/// A section's title with a rule under it.
pub fn section(ui: &mut Ui, title: &str) {
    Stack::new().gap(Gap::Tight).fill_width().show(ui, |ui, _| {
        Text::new(title.to_owned()).role(TypeRole::Title).show(ui);
        Divider::horizontal().show(ui);
    });
}

/// One entry of a [`pick_list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The icon's name in the craft catalogue.
    pub icon: &'static str,
    pub label: String,
    /// Shown at the entry's end, muted ("4 GiB").
    pub value: Option<String>,
}

impl Entry {
    pub fn new(icon: &'static str, label: impl Into<String>) -> Self {
        Self {
            icon,
            label: label.into(),
            value: None,
        }
    }

    #[must_use]
    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }
}

/// A list named `name` (for assistive technology) of `entries`, with `picked` picked.
/// Returns the entry picked instead, when the user picked another.
pub fn pick_list(ui: &mut Ui, name: &str, entries: &[Entry], picked: usize) -> Option<usize> {
    pick_list_with_menu(ui, name, entries, picked).picked
}

/// What a [`pick_list_with_menu`] did this pass.
pub struct Picked {
    /// The entry picked instead, when the user picked another.
    pub picked: Option<usize>,
    /// The entry whose context menu is open (right-click, Shift+F10 or the Menu key).
    pub menu: Option<usize>,
    /// The list's response, for the context menu to hang from.
    pub response: egui::Response,
}

/// A [`pick_list`] that also says which entry asked for its context menu.
pub fn pick_list_with_menu(ui: &mut Ui, name: &str, entries: &[Entry], picked: usize) -> Picked {
    let keys: Vec<usize> = (0..entries.len()).collect();
    let source = keyed(&keys, |key: &usize| *key);
    let mut selection = Selection::single(picked);
    let shown = List::<usize>::new(name.to_owned())
        .natural_height(true)
        .selection(Bind::bound(&mut selection))
        .show_items(ui, &source, &mut |key, icx| {
            let Some(entry) = entries.get(*key) else {
                return ListRow::new(String::new());
            };
            let mut row = ListRow::new(entry.label.clone())
                .state(icx.row.clone())
                .icon(IconSpec::svg(IconId::new(entry.icon)));
            if let Some(value) = &entry.value {
                row = row.trailing_named(value.clone(), value.clone());
            }
            row
        });
    Picked {
        picked: selection
            .lead
            .filter(|&key| key != picked && key < entries.len()),
        menu: shown
            .menu
            .map(|request| request.key)
            .filter(|&key| key < entries.len()),
        response: shown.response,
    }
}
