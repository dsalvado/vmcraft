//! The user guide (M9.11) stays in step with the app: every page the app knows is in
//! `docs/guide/`, every problem the error messages explain has its section in the
//! troubleshooting page (the heading the Details dialog's Help opens), and every link
//! between the guide's pages leads to a page and a heading that are there.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use vm_core::guide;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn folder() -> PathBuf {
    root().join("docs/guide")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The headings of a Markdown file, outside code blocks.
fn headings(text: &str) -> Vec<String> {
    let mut fenced = false;
    let mut found = Vec::new();
    for line in text.lines() {
        if line.starts_with("```") {
            fenced = !fenced;
        } else if !fenced && line.starts_with('#') {
            found.push(line.trim_start_matches('#').trim().to_owned());
        }
    }
    found
}

/// The anchor GitHub gives a heading: lower case, spaces as hyphens, other punctuation
/// dropped.
fn slug(heading: &str) -> String {
    heading
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

/// The relative links of a Markdown file: `](target)`, without web addresses.
fn links(text: &str) -> Vec<String> {
    text.split("](")
        .skip(1)
        .filter_map(|rest| rest.split(')').next())
        .filter(|target| !target.contains("://") && !target.starts_with("mailto:"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_page_is_there_and_listed_in_the_contents() {
    let contents = read(&folder().join("README.md"));
    for (page, _) in guide::PAGES {
        assert!(
            folder().join(page).is_file(),
            "docs/guide/{page} is missing"
        );
        if *page != "README.md" {
            assert!(
                contents.contains(&format!("]({page})")),
                "the contents link to {page}"
            );
        }
    }
    let listed: HashSet<&str> = guide::PAGES.iter().map(|(page, _)| *page).collect();
    for entry in std::fs::read_dir(folder()).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        assert!(
            listed.contains(name.as_str()),
            "docs/guide/{name} isn't in guide::PAGES"
        );
    }
}

#[test]
fn every_problem_has_its_section() {
    let page = read(&folder().join(guide::TROUBLESHOOTING));
    let anchors: Vec<String> = headings(&page).iter().map(|h| slug(h)).collect();
    for problem in vm_core::problems::known() {
        let count = anchors.iter().filter(|a| *a == problem.code).count();
        assert_eq!(count, 1, "one `### {}` section", problem.code);
        assert!(
            page.contains(&format!("### {}\n\n**{}**", problem.code, problem.what)),
            "the section on {} starts with what happened, as the card says it",
            problem.code
        );
        assert!(problem.help().ends_with(&format!("#{}", problem.code)));
    }
}

#[test]
fn links_between_pages_lead_somewhere() {
    for (page, _) in guide::PAGES {
        let path = folder().join(page);
        for link in links(&read(&path)) {
            let (file, anchor) = link.split_once('#').unwrap_or((link.as_str(), ""));
            let target = if file.is_empty() {
                path.clone()
            } else {
                folder().join(file)
            };
            assert!(
                target.is_file(),
                "{page} links to {link}, which isn't there"
            );
            if !anchor.is_empty() {
                let text = read(&target);
                assert!(
                    headings(&text).iter().any(|h| slug(h) == anchor),
                    "{page} links to {link}, but there is no such heading"
                );
            }
        }
    }
}

#[test]
fn the_readme_points_to_the_guide() {
    assert!(read(&root().join("README.md")).contains("](docs/guide/README.md)"));
}
