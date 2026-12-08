//! Upgrading specs written by older versions of vmcraft.
//!
//! Each format change bumps [`SPEC_VERSION`] and adds one step here that turns version
//! N into N + 1, working on the raw JSON before it is read into [`crate::VmSpec`]. Steps
//! are never removed, so a spec from any earlier release can still be opened. Each step
//! gets a test with a real spec of the old version under `tests/data`.

use serde_json::Value;

use crate::{SPEC_VERSION, SpecError};

/// Brings a spec of any supported version up to [`SPEC_VERSION`].
pub(crate) fn to_current(mut value: Value) -> Result<Value, SpecError> {
    let found = value
        .get("spec_version")
        .ok_or(SpecError::MissingVersion)?
        .as_u64()
        .ok_or(SpecError::Shape(
            "spec_version must be a whole number".into(),
        ))?;
    if found == 0 {
        return Err(SpecError::UnknownVersion { found });
    }
    if found > u64::from(SPEC_VERSION) {
        return Err(SpecError::NewerVersion {
            found,
            supported: SPEC_VERSION,
        });
    }
    for from in found..u64::from(SPEC_VERSION) {
        value = step(from, value)?;
    }
    Ok(value)
}

/// Turns a spec of version `from` into version `from + 1`.
fn step(from: u64, _value: Value) -> Result<Value, SpecError> {
    // When version 2 exists, match on `from` here: `1 => Ok(v1_to_v2(value)),`
    Err(SpecError::UnknownVersion { found: from })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_current_version_passes_through() {
        let value = json!({ "spec_version": SPEC_VERSION, "name": "x" });
        assert_eq!(to_current(value.clone()), Ok(value));
    }

    #[test]
    fn missing_zero_and_odd_versions_are_refused() {
        assert_eq!(to_current(json!({})), Err(SpecError::MissingVersion));
        assert_eq!(
            to_current(json!({ "spec_version": 0 })),
            Err(SpecError::UnknownVersion { found: 0 })
        );
        for odd in [json!(-1), json!(1.5), json!("1"), json!(null)] {
            assert!(matches!(
                to_current(json!({ "spec_version": odd })),
                Err(SpecError::Shape(_))
            ));
        }
    }

    #[test]
    fn newer_versions_are_refused_with_both_numbers() {
        assert_eq!(
            to_current(json!({ "spec_version": 99 })),
            Err(SpecError::NewerVersion {
                found: 99,
                supported: SPEC_VERSION
            })
        );
    }
}
