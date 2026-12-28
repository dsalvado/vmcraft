//! The window's own theme (UI.10a, decided 18 Dec 2026): the mockup's look in craft's
//! theme format, scoped over the whole window, so craft-libs stays as it is. Light
//! greys with white bars and lists, blue selection, 2-pixel corners and flat edges.

use std::sync::{Arc, OnceLock};

use craft::theme::{
    Appearance, ColorToken, ColorTokens, Contrast, Mode, Rgba, Size, TextSize, ThemeDef,
};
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

/// The scope the VM tabs draw in (UI.15): the window's theme with the panel colour
/// white, so the tab shown takes the page's white and joins the page under it, as the
/// mockup's folder tabs do. craft fills the shown tab with `surface.panel`, the grey
/// the rest of the window uses.
pub fn tabs_scope() -> ThemeScope {
    static DEF: OnceLock<Option<Arc<ThemeDef>>> = OnceLock::new();
    let def = DEF.get_or_init(|| {
        let mut def = def()?.as_ref().clone();
        let panel = ColorToken::from_path("surface.panel")?;
        def.pins
            .light
            .colors
            .insert(panel, Rgba([0xff, 0xff, 0xff, 0xff]));
        Some(Arc::new(def))
    });
    match def {
        Some(def) => ThemeScope::new().theme(Arc::clone(def)),
        None => scope(),
    }
}

/// A colour of the theme, resolved in light mode at the standard contrast, for the few
/// things egui draws itself in it. The theme is light only and its colours don't depend
/// on the size set.
fn light(pick: fn(&ColorTokens) -> Rgba) -> Option<egui::Color32> {
    let def = def()?;
    let appearance = Appearance {
        mode: Mode::Light,
        contrast: Contrast::Standard,
        size: Size::default(),
        text_size: TextSize::default(),
        reduced_motion: false,
    };
    let [r, g, b, a] = pick(&craft::theme::resolve(&def, appearance, None).tokens.color).0;
    Some(egui::Color32::from_rgba_unmultiplied(r, g, b, a))
}

/// The colour the theme gives accent text (`accent.text`: section titles in the accent
/// tone), for the VM page's title.
pub fn accent_text() -> Option<egui::Color32> {
    static COLOR: OnceLock<Option<egui::Color32>> = OnceLock::new();
    *COLOR.get_or_init(|| light(|c| c.accent.text))
}

/// The theme's solid accent (`accent.solid`: the selection's blue), for the bar over the
/// VM tab shown.
pub fn accent_solid() -> Option<egui::Color32> {
    static COLOR: OnceLock<Option<egui::Color32>> = OnceLock::new();
    *COLOR.get_or_init(|| light(|c| c.accent.solid))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_theme_parses_cleanly() {
        let parsed = craft::theme::format::parse(super::FILE.as_bytes());
        assert!(parsed.is_ok(), "{:?}", parsed.err());
        assert!(super::def().is_some());
        assert!(super::accent_text().is_some());
        assert!(super::accent_solid().is_some());
    }
}
