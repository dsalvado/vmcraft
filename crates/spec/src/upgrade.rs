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
fn step(from: u64, value: Value) -> Result<Value, SpecError> {
    match from {
        1 => Ok(v1_to_v2(value)),
        2 => Ok(v2_to_v3(value)),
        3 => Ok(v3_to_v4(value)),
        _ => Err(SpecError::UnknownVersion { found: from }),
    }
}

/// Version 2 names networks instead of host adapters. A version 1 bridged adapter (which
/// could never start: bridging came in version 2) named an optional host adapter; it
/// now names the host's network `bridged`, and the adapter name is dropped. Anything
/// else that isn't version 1's shape is left for reading to refuse.
fn v1_to_v2(mut value: Value) -> Value {
    if let Some(nics) = value.get_mut("nics").and_then(Value::as_array_mut) {
        for nic in nics {
            if let Some(network) = nic.get_mut("network")
                && network.get("mode").and_then(Value::as_str) == Some("bridged")
                && let Some(object) = network.as_object_mut()
            {
                object.remove("host_adapter");
                object.insert("network".into(), Value::String("bridged".into()));
            }
        }
    }
    if let Some(object) = value.as_object_mut() {
        object.insert("spec_version".into(), Value::from(2));
    }
    value
}

/// Version 3 adds autostart, shared folders and USB rules, all optional: a version 2
/// spec has none, so only the version changes.
fn v2_to_v3(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        object.insert("spec_version".into(), Value::from(3));
    }
    value
}

/// Version 4 turns the isolation preset's name into its settings (M8): `regular`, which
/// every version 3 spec had, becomes no settings at all (left out); `isolated`, which no
/// vmcraft made, becomes the Isolated preset. Anything else is left for reading to
/// refuse.
fn v3_to_v4(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        match object.get("isolation").and_then(Value::as_str) {
            Some("regular") => {
                object.remove("isolation");
            }
            Some("isolated") => {
                let preset =
                    serde_json::to_value(crate::Isolation::isolated()).unwrap_or(Value::Null);
                object.insert("isolation".into(), preset);
            }
            _ => {}
        }
        object.insert("spec_version".into(), Value::from(4));
    }
    value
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
    fn version_1_bridged_adapters_name_a_network() {
        let v1 = json!({"spec_version": 1, "nics": [
            {"id": "a", "network": {"mode": "bridged", "host_adapter": "enp3s0"}},
            {"id": "b", "network": {"mode": "bridged"}},
            {"id": "c", "network": {"mode": "nat"}},
            {"id": "d", "network": "odd"}
        ]});
        let v2 = to_current(v1).unwrap();
        assert_eq!(v2["spec_version"], SPEC_VERSION);
        assert_eq!(
            v2["nics"][0]["network"],
            json!({"mode": "bridged", "network": "bridged"})
        );
        assert_eq!(
            v2["nics"][1]["network"],
            json!({"mode": "bridged", "network": "bridged"})
        );
        assert_eq!(v2["nics"][2]["network"], json!({"mode": "nat"}));
        assert_eq!(v2["nics"][3]["network"], "odd");
    }

    #[test]
    fn version_2_gains_only_its_number() {
        let v2 = json!({"spec_version": 2, "name": "x", "nics": []});
        assert_eq!(
            to_current(v2),
            Ok(json!({"spec_version": 4, "name": "x", "nics": []}))
        );
    }

    #[test]
    fn version_3_presets_become_settings() {
        let regular = to_current(json!({"spec_version": 3, "isolation": "regular"})).unwrap();
        assert_eq!(regular, json!({"spec_version": 4}));
        let isolated = to_current(json!({"spec_version": 3, "isolation": "isolated"})).unwrap();
        assert_eq!(
            isolated["isolation"],
            json!({"dedicated_cores": true, "emulator_core": true, "numa_bind": true,
                   "huge_pages": "2m", "cache_share": true})
        );
        let odd = to_current(json!({"spec_version": 3, "isolation": "odd"})).unwrap();
        assert_eq!(odd["isolation"], "odd");
        let none = to_current(json!({"spec_version": 3})).unwrap();
        assert_eq!(none, json!({"spec_version": 4}));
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
