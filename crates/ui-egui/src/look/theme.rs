//! The window's own theme (UI.10a, decided 18 Dec 2026): the mockup's look in craft's
//! theme format, scoped over the whole window, so craft-libs stays as it is. Light
//! greys with white bars and lists, blue selection, 2-pixel corners and flat edges.

use std::sync::{Arc, OnceLock};

use craft::theme::{Appearance, Contrast, Mode, Size, TextSize, ThemeDef};
use craft::ui::runtime::env::ThemeScope;

/// The theme file, kept beside this module.
const FILE: &str = include_str!("theme.json");

/// The parsed theme; `None` if the file doesn't parse, and then the window keeps the
/// suite's theme (a test catches that).
pub fn def() -> Option<Arc<ThemeDef>> {
    static DEF: OnceLock<Option<Arc<ThemeDef>>> = OnceLock::new();
    DEF.get_or_init(|| {
        craft::theme::format::parse(FILE.as_bytes())
            .ok()
            .map(|file| Arc::new(file.theme))
    })
    .clone()
}

/// The scope the window draws in.
pub fn scope() -> ThemeScope {
    match def() {
        Some(def) => ThemeScope::new().theme(def),
        None => ThemeScope::new(),
    }
}

/// The colour the theme gives accent text (`accent.text`: section titles in the accent
/// tone), for the few things egui draws itself in it (the VM page's title). The theme is
/// light only and its colours don't depend on the size set, so it is resolved once.
pub fn accent_text() -> Option<egui::Color32> {
    static COLOR: OnceLock<Option<egui::Color32>> = OnceLock::new();
    *COLOR.get_or_init(|| {
        let def = def()?;
        let appearance = Appearance {
            mode: Mode::Light,
            contrast: Contrast::Standard,
            size: Size::default(),
            text_size: TextSize::default(),
            reduced_motion: false,
        };
        let [r, g, b, a] = craft::theme::resolve(&def, appearance, None)
            .tokens
            .color
            .accent
            .text
            .0;
        Some(egui::Color32::from_rgba_unmultiplied(r, g, b, a))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_theme_parses_cleanly() {
        let parsed = craft::theme::format::parse(super::FILE.as_bytes());
        assert!(parsed.is_ok(), "{:?}", parsed.err());
        assert!(super::def().is_some());
        assert!(super::accent_text().is_some());
    }
}
