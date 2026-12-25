//! The files the product keeps (a VM's settings and records, the library, the
//! networks, this computer's settings, move packages) carry a format number. Older
//! formats are read and upgraded; a file from a newer version is refused with one
//! sentence, the same everywhere, and left as it is (M9.5).

use crate::branding::DISPLAY_NAME;

/// Words every refusal of a newer file holds, so it is recognised wherever it is
/// shown ([`crate::problems`] reads it as its own problem).
pub const NEWER_WORDS: &str = "was saved by a newer version of";

/// Why `what` (such as "The VM's settings"), saved in format `found`, isn't read by
/// this version, which reads up to `reads`.
pub fn newer(what: &str, found: u64, reads: u32) -> String {
    format!(
        "{what} {NEWER_WORDS} {DISPLAY_NAME} (format {found}; this version reads up to {reads}). Update {DISPLAY_NAME} to open it; nothing was changed."
    )
}

/// Why `what` with format `found`, which no version ever wrote, isn't read.
pub fn unknown(what: &str, found: u64) -> String {
    format!(
        "{what} has format {found}, which no version of {DISPLAY_NAME} wrote: it may be damaged. Nothing was changed."
    )
}

/// Why `what` with no format number isn't read.
pub fn unnumbered(what: &str) -> String {
    format!("{what} has no format number: it may be damaged. Nothing was changed.")
}

/// Checks the format number `found` of `what` against `current`, the one this
/// version writes: formats 1 to `current` are read (older ones upgraded by the
/// caller), anything else is refused with a sentence to show.
pub fn check(what: &str, found: Option<u64>, current: u32) -> Result<u64, String> {
    match found {
        None => Err(unnumbered(what)),
        Some(0) => Err(unknown(what, 0)),
        Some(found) if found > u64::from(current) => Err(newer(what, found, current)),
        Some(found) => Ok(found),
    }
}

/// Checks the format number in `field` of the JSON file read as `value`, as
/// [`check`] does, before the rest of the file is read into its type: a newer file's
/// new or changed fields never get in the way of saying it is newer. `missing` is the
/// format of files written before they carried a number.
pub fn check_json(
    what: &str,
    value: &serde_json::Value,
    field: &str,
    missing: Option<u64>,
    current: u32,
) -> Result<u64, String> {
    let found = match value.get(field) {
        None => missing,
        Some(number) => Some(number.as_u64().ok_or_else(|| unnumbered(what))?),
    };
    check(what, found, current)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn current_and_older_formats_are_read_and_others_refused_plainly() {
        assert_eq!(check("The library", Some(1), 1), Ok(1));
        assert_eq!(check("The VM's settings", Some(2), 4), Ok(2));
        let newer = check("The library", Some(7), 1).unwrap_err();
        assert!(newer.contains(NEWER_WORDS), "{newer}");
        assert!(
            newer.contains(DISPLAY_NAME) && newer.contains("format 7"),
            "{newer}"
        );
        assert!(
            newer.contains("reads up to 1") && newer.ends_with('.'),
            "{newer}"
        );
        let zero = check("The library", Some(0), 1).unwrap_err();
        assert!(
            zero.contains("no version") && !zero.contains(NEWER_WORDS),
            "{zero}"
        );
        assert!(
            check("The library", None, 1)
                .unwrap_err()
                .contains("no format")
        );
        assert!(
            check("The library", Some(u64::MAX), 1)
                .unwrap_err()
                .contains(NEWER_WORDS)
        );
    }

    #[test]
    fn the_number_is_read_before_the_rest_of_the_file() {
        use serde_json::json;
        let newer = json!({"version": 3, "a_field_from_later": {"shape": [1]}});
        let refused = check_json("The library", &newer, "version", None, 1).unwrap_err();
        assert!(refused.contains(NEWER_WORDS), "{refused}");
        assert_eq!(
            check_json("Settings", &json!({}), "version", Some(1), 1),
            Ok(1)
        );
        assert!(check_json("Settings", &json!({}), "version", None, 1).is_err());
        for odd in [
            json!({"version": "2"}),
            json!({"version": -1}),
            json!({"version": 1.5}),
        ] {
            assert!(check_json("Settings", &odd, "version", Some(1), 1).is_err());
        }
        assert!(check_json("Settings", &json!([1]), "version", None, 1).is_err());
    }
}
