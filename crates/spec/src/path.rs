//! Paths inside a VM bundle.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The longest bundle path accepted, in bytes.
const MAX_LEN: usize = 255;
/// The most folders deep a bundle path may go.
const MAX_DEPTH: usize = 4;

/// A file's path inside a VM bundle, such as `disks/disk0.qcow2`.
///
/// Bundles come from other hosts and other people, so a path must never lead outside
/// the bundle folder: it is relative, uses `/` between parts, and has no empty, `.` or
/// `..` parts. Because bundles also move to Windows and macOS hosts, it avoids
/// characters and names those systems refuse (`\`, `:`, `*`, `?`, `"`, `<`, `>`, `|`,
/// control characters, `CON`, `NUL`, `COM1` and the like, and parts ending in a dot or
/// space).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BundlePath(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BundlePathError {
    #[error("the path is empty")]
    Empty,
    #[error("the path is longer than {MAX_LEN} bytes")]
    TooLong,
    #[error("the path is more than {MAX_DEPTH} levels deep")]
    TooDeep,
    #[error(
        "the path must stay inside the bundle: no leading '/', and no empty, '.' or '..' parts"
    )]
    LeavesBundle,
    #[error("the path has a character that isn't allowed in file names on every host: {0:?}")]
    BadCharacter(char),
    #[error("{0:?} is a reserved file name on Windows")]
    Reserved(String),
    #[error("a path part can't end with a dot or a space")]
    TrailingDotOrSpace,
}

impl BundlePath {
    pub fn new(text: &str) -> Result<Self, BundlePathError> {
        if text.is_empty() {
            return Err(BundlePathError::Empty);
        }
        if text.len() > MAX_LEN {
            return Err(BundlePathError::TooLong);
        }
        if let Some(c) = text
            .chars()
            .find(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            return Err(BundlePathError::BadCharacter(c));
        }
        let parts: Vec<&str> = text.split('/').collect();
        if parts.len() > MAX_DEPTH {
            return Err(BundlePathError::TooDeep);
        }
        for part in parts {
            if part.is_empty() || part == "." || part == ".." {
                return Err(BundlePathError::LeavesBundle);
            }
            if part.ends_with('.') || part.ends_with(' ') {
                return Err(BundlePathError::TrailingDotOrSpace);
            }
            if is_reserved_on_windows(part) {
                return Err(BundlePathError::Reserved(part.to_owned()));
            }
        }
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The path's parts, in order.
    pub fn parts(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }
}

/// `CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9` and `LPT1`–`LPT9`, in any case and with any
/// extension, can't be used as file names on Windows.
fn is_reserved_on_windows(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        _ => {
            let (prefix, digit) = stem.split_at_checked(3).unwrap_or(("", ""));
            matches!(prefix, "COM" | "LPT")
                && digit.len() == 1
                && digit.bytes().all(|b| (b'1'..=b'9').contains(&b))
        }
    }
}

impl fmt::Display for BundlePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for BundlePath {
    type Error = BundlePathError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::new(&text)
    }
}

impl From<BundlePath> for String {
    fn from(path: BundlePath) -> Self {
        path.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normal_paths() {
        for text in [
            "disk0.qcow2",
            "disks/disk0.qcow2",
            "a/b/c/d.qcow2",
            "My disk.qcow2",
        ] {
            assert_eq!(BundlePath::new(text).unwrap().as_str(), text);
        }
    }

    #[test]
    fn refuses_paths_that_leave_the_bundle() {
        for text in [
            "/etc/passwd",
            "../disk.qcow2",
            "disks/../../x",
            "./disk.qcow2",
            "disks//disk.qcow2",
            "disks/",
            "..",
        ] {
            assert_eq!(
                BundlePath::new(text),
                Err(BundlePathError::LeavesBundle),
                "{text:?}"
            );
        }
    }

    #[test]
    fn refuses_characters_other_hosts_refuse() {
        for (text, c) in [
            ("C:/disk.qcow2", ':'),
            ("disks\\disk.qcow2", '\\'),
            ("disk?.qcow2", '?'),
            ("disk\0.qcow2", '\0'),
            ("disk\n.qcow2", '\n'),
        ] {
            assert_eq!(BundlePath::new(text), Err(BundlePathError::BadCharacter(c)));
        }
    }

    #[test]
    fn refuses_windows_reserved_names_and_endings() {
        for text in ["CON", "nul.qcow2", "disks/com1.qcow2", "Lpt9"] {
            assert!(
                matches!(BundlePath::new(text), Err(BundlePathError::Reserved(_))),
                "{text:?}"
            );
        }
        for text in ["COM0", "COM10", "CONSOLE.qcow2", "lpt"] {
            assert!(BundlePath::new(text).is_ok(), "{text:?}");
        }
        assert_eq!(
            BundlePath::new("disk."),
            Err(BundlePathError::TrailingDotOrSpace)
        );
        assert_eq!(
            BundlePath::new("disks /a"),
            Err(BundlePathError::TrailingDotOrSpace)
        );
    }

    #[test]
    fn refuses_empty_long_and_deep_paths() {
        assert_eq!(BundlePath::new(""), Err(BundlePathError::Empty));
        assert_eq!(
            BundlePath::new(&"a".repeat(256)),
            Err(BundlePathError::TooLong)
        );
        assert_eq!(BundlePath::new("a/b/c/d/e"), Err(BundlePathError::TooDeep));
    }
}
