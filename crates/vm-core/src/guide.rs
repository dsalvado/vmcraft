//! The user guide (M9.11): its pages, kept in the repository's `docs/guide/` folder and
//! installed with the packages, and the web addresses the app opens them at.
//!
//! Help › vmcraft Help opens [`contents`]; an error's Details dialog opens its
//! problem's section of the troubleshooting page ([`problem`]), whose heading is the
//! problem's code. `tests/guide.rs` checks every page is there, every problem has its
//! section and every link between pages leads somewhere.

use crate::branding;

/// The guide's pages, as files in `docs/guide/`, with their titles, in reading order.
pub const PAGES: &[(&str, &str)] = &[
    ("README.md", "Contents"),
    ("getting-started.md", "Getting started"),
    ("os-catalog.md", "The OS catalog"),
    ("networks.md", "Networks"),
    (
        "shared-folders-and-usb.md",
        "Shared folders and USB devices",
    ),
    ("moves-and-ova.md", "Moving VMs, OVA and other VM software"),
    ("isolation.md", "Resource isolation"),
    ("troubleshooting.md", "Troubleshooting"),
    ("known-issues.md", "Known issues"),
];

/// The troubleshooting page, which has a section for each problem code.
pub const TROUBLESHOOTING: &str = "troubleshooting.md";

/// Where the guide's pages are read on the web.
pub fn url(page: &str) -> String {
    format!("{}/blob/main/docs/guide/{page}", branding::REPOSITORY)
}

/// The guide's contents page.
pub fn contents() -> String {
    url("README.md")
}

/// The troubleshooting section for a problem's code.
pub fn problem(code: &str) -> String {
    format!("{}#{code}", url(TROUBLESHOOTING))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_name_the_page_and_the_section() {
        assert!(contents().starts_with(branding::REPOSITORY));
        assert!(contents().ends_with("/docs/guide/README.md"));
        assert!(problem("disk-full").ends_with("/docs/guide/troubleshooting.md#disk-full"));
    }
}
