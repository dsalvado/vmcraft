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
    let keys: Vec<usize> = (0..entries.len()).collect();
    let source = keyed(&keys, |key: &usize| *key);
    let mut selection = Selection::single(picked);
    List::<usize>::new(name.to_owned())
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
    selection
        .lead
        .filter(|&key| key != picked && key < entries.len())
}
