//! The window's own sizes (UI.14, 27 Dec 2026): craft's size overrides, read from
//! `sizes.json` beside this module and given to every frame through the root env, so
//! the window is as dense as the mockup without changing craft-libs. Library rows are
//! 19 pixels, menu rows 22, Settings' lists 21 and body text 12.5. (The toolbar's larger
//! icons come from its glyph role, not from here: see `Vmcraft::toolbar`.)

use std::sync::{Arc, OnceLock};

use craft::theme::AppSizes;
use craft::ui::runtime::env::RootEnv;

/// The size file, kept beside this module.
const FILE: &str = include_str!("sizes.json");

/// The parsed overrides; craft's own sizes if the file doesn't parse (logged, and a test
/// catches it).
pub fn sizes() -> Arc<AppSizes> {
    static SIZES: OnceLock<Arc<AppSizes>> = OnceLock::new();
    Arc::clone(SIZES.get_or_init(|| Arc::new(AppSizes::parse_or_default(FILE.as_bytes()))))
}

/// The root env the window draws in: craft's, with vmcraft's sizes.
pub fn root() -> RootEnv {
    let mut env = RootEnv::default();
    env.sizes = sizes();
    env
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_sizes_parse_cleanly() {
        let parsed = craft::theme::AppSizes::parse(super::FILE.as_bytes());
        assert!(parsed.is_ok(), "{:?}", parsed.err());
        assert!(!super::sizes().is_empty());
    }
}
