//! What this build is, and the About dialog that shows it.

use craft::ui::contract::{Bind, Show as _};
use craft::ui::display::Text;
use craft::ui::patterns::form_dialogs::{AboutAppTab, AboutDialog, AboutInfo, AboutLink, Credits};
use egui::Ui;
use vm_core::branding;

/// The build's details, recorded by the desktop app's build script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildInfo {
    /// The workspace version, such as `0.1.0`.
    pub version: &'static str,
    /// The git commit, 12 hex digits, with `-dirty` for uncommitted changes; `unknown` without git.
    pub commit: &'static str,
    /// When it was built, in UTC.
    pub time: &'static str,
    /// The Cargo profile: `debug` or `release`.
    pub profile: &'static str,
    /// The target triple.
    pub target: &'static str,
    /// The compiler's version line.
    pub rustc: &'static str,
}

impl BuildInfo {
    /// A build that recorded nothing, for tests and the web build until it has its own script.
    pub const UNKNOWN: BuildInfo = BuildInfo {
        version: env!("CARGO_PKG_VERSION"),
        commit: "unknown",
        time: "unknown",
        profile: "unknown",
        target: "unknown",
        rustc: "unknown",
    };

    /// The short form the status bar shows: `vmcraft 0.1.0 (1a2b3c4d5e6f-dirty)`.
    pub fn short(&self) -> String {
        format!(
            "{} {} ({})",
            branding::DISPLAY_NAME,
            self.version,
            self.commit
        )
    }

    /// The System tab's lines, `(name, value)`.
    pub fn lines(&self) -> [(&'static str, &'static str); 6] {
        [
            ("Version", self.version),
            ("Commit", self.commit),
            ("Built", self.time),
            ("Profile", self.profile),
            ("Target", self.target),
            ("Compiler", self.rustc),
        ]
    }

    /// The System tab's text, one `name: value` line each, as copied into a bug report.
    pub fn report(&self) -> String {
        self.lines()
            .iter()
            .map(|(name, value)| format!("{name}: {value}"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// The About dialog's content, built once.
pub struct About {
    info: AboutInfo,
    credits: Credits,
    build: BuildInfo,
}

impl About {
    pub fn new(build: BuildInfo) -> Self {
        let info = AboutInfo::new(
            branding::DISPLAY_NAME,
            "Virtual machines on QEMU. Licensed MIT OR Apache-2.0.",
            format!("Version {} ({})", build.version, build.commit),
        )
        .links([AboutLink::new("Source code", branding::REPOSITORY)]);
        Self {
            info,
            credits: Credits::new(Vec::new(), Vec::new(), 0),
            build,
        }
    }

    pub fn build(&self) -> &BuildInfo {
        &self.build
    }

    /// Shows the dialog while `open` holds.
    pub fn show(&self, ui: &mut Ui, open: &mut bool) {
        let build = self.build.clone();
        let mut tabs = [AboutAppTab::new("system", "System", move |ui| {
            for (name, value) in build.lines() {
                Text::new(format!("{name}: {value}")).show(ui);
            }
        })];
        let _ = AboutDialog::new(&self.info, &self.credits)
            .opened(Bind::bound(open))
            .app_tabs(&mut tabs)
            .open_links(true)
            .show(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_names_every_detail() {
        let build = BuildInfo {
            commit: "1a2b3c4d5e6f-dirty",
            profile: "debug",
            ..BuildInfo::UNKNOWN
        };
        assert_eq!(
            build.short(),
            format!("vmcraft {} (1a2b3c4d5e6f-dirty)", env!("CARGO_PKG_VERSION"))
        );
        let report = build.report();
        assert!(report.contains("Commit: 1a2b3c4d5e6f-dirty"));
        assert!(report.contains("Profile: debug"));
        assert_eq!(report.lines().count(), 6);
    }
}
