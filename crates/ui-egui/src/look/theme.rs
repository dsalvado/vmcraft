//! The window's own theme (UI.10a, decided 18 Dec 2026): the mockup's look in craft's
//! theme format, scoped over the whole window, so craft-libs stays as it is. Light
//! greys with white bars and lists, blue selection, 2-pixel corners and flat edges.

use std::sync::{Arc, OnceLock};

use craft::theme::ThemeDef;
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

#[cfg(test)]
mod tests {
    #[test]
    fn the_theme_parses_cleanly() {
        let parsed = craft::theme::format::parse(super::FILE.as_bytes());
        assert!(parsed.is_ok(), "{:?}", parsed.err());
        assert!(super::def().is_some());
    }
}
