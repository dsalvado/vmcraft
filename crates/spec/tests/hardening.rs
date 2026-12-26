//! Property tests (M9.6): a spec comes from bundles moved from other hosts, so it is
//! hostile. Edited samples of every version are read or refused, never a panic; what is
//! read is valid and writes back to the same spec; and no bundle path ever leaves its
//! bundle.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use proptest::prelude::*;
use serde_json::Value;
use spec::{BundlePath, VmSpec};

const SAMPLES: [&str; 4] = [
    include_str!("data/v1-windows-11.json"),
    include_str!("data/v2-linux-server.json"),
    include_str!("data/v3-linux-workstation.json"),
    include_str!("data/v4-isolated-database.json"),
];

/// Hostile values to put anywhere in a spec.
fn odd_value() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        prop_oneof![
            Just("../../etc/passwd"),
            Just("/etc/passwd"),
            Just("disks/../../x"),
            Just("disks//x"),
            Just("C:\\x"),
            Just(""),
            Just("ff:ff:ff:ff:ff:ff"),
            Just("01:00:5e:00:00:01"),
        ]
        .prop_map(Value::from),
        "\\PC{0,20}".prop_map(Value::from),
        Just(Value::Array(Vec::new())),
        Just(Value::Object(serde_json::Map::new())),
    ]
}

/// Every place in `value`, as a list of steps from the top.
fn places(value: &Value, here: &mut Vec<Step>, out: &mut Vec<Vec<Step>>) {
    out.push(here.clone());
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                here.push(Step::Key(key.clone()));
                places(child, here, out);
                here.pop();
            }
        }
        Value::Array(list) => {
            for (n, child) in list.iter().enumerate() {
                here.push(Step::Index(n));
                places(child, here, out);
                here.pop();
            }
        }
        _ => {}
    }
}

#[derive(Clone, Debug)]
enum Step {
    Key(String),
    Index(usize),
}

fn at<'a>(value: &'a mut Value, steps: &[Step]) -> Option<&'a mut Value> {
    let mut here = value;
    for step in steps {
        here = match step {
            Step::Key(key) => here.get_mut(key)?,
            Step::Index(n) => here.get_mut(*n)?,
        };
    }
    Some(here)
}

/// How a spec is spoiled at one place.
#[derive(Clone, Debug)]
enum Change {
    Set(Value),
    Remove,
    AddField(String, Value),
}

fn change() -> impl Strategy<Value = Change> {
    prop_oneof![
        4 => odd_value().prop_map(Change::Set),
        2 => Just(Change::Remove),
        1 => ("[a-z_]{1,10}", odd_value()).prop_map(|(k, v)| Change::AddField(k, v)),
    ]
}

fn apply(value: &mut Value, steps: &[Step], change: &Change) {
    match change {
        Change::Set(new) => {
            if let Some(slot) = at(value, steps) {
                *slot = new.clone();
            }
        }
        Change::Remove => {
            if let Some((last, parent)) = steps.split_last() {
                match (at(value, parent), last) {
                    (Some(Value::Object(map)), Step::Key(key)) => {
                        map.remove(key);
                    }
                    (Some(Value::Array(list)), Step::Index(n)) if *n < list.len() => {
                        list.remove(*n);
                    }
                    _ => {}
                }
            }
        }
        Change::AddField(key, new) => {
            if let Some(Value::Object(map)) = at(value, steps) {
                map.insert(key.clone(), new.clone());
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn edited_specs_are_read_valid_or_refused(
        sample in 0_usize..SAMPLES.len(),
        edits in proptest::collection::vec((any::<proptest::sample::Index>(), change()), 1..4),
    ) {
        let mut value: Value = serde_json::from_str(SAMPLES[sample]).unwrap();
        for (place, change) in edits {
            let mut all = Vec::new();
            places(&value, &mut Vec::new(), &mut all);
            let steps = place.get(&all).clone();
            apply(&mut value, &steps, &change);
        }
        let text = value.to_string();
        if let Ok(spec) = VmSpec::from_json(&text) {
            prop_assert!(spec.validate().is_ok());
            for disk in &spec.disks {
                prop_assert!(BundlePath::new(disk.file.as_str()).is_ok());
            }
            // What was read writes back as itself.
            let written = spec.to_json().unwrap();
            let again = VmSpec::from_json(&written).unwrap();
            prop_assert_eq!(again.to_json().unwrap(), written);
        }
    }

    #[test]
    fn any_text_is_a_spec_or_refused(text in "\\PC{0,300}") {
        let _ = VmSpec::from_json(&text);
    }

    #[test]
    fn bundle_paths_never_leave_the_bundle(text in prop_oneof![
        "\\PC{0,40}",
        "((\\.\\.|\\.|[a-z0-9._-]{0,6}|C:|\\\\)/){0,5}[a-z0-9.]{0,6}",
    ]) {
        if let Ok(path) = BundlePath::new(&text) {
            let parts: Vec<&str> = path.parts().collect();
            prop_assert!(!parts.is_empty());
            for part in parts {
                prop_assert!(!part.is_empty() && part != "." && part != "..", "{:?}", text);
                prop_assert!(!part.contains(['/', '\\', '\0']), "{:?}", text);
            }
            let joined = std::path::Path::new("/bundle").join(path.as_str());
            prop_assert!(joined.starts_with("/bundle"));
            prop_assert!(joined
                .components()
                .all(|c| !matches!(c, std::path::Component::ParentDir)));
        }
    }
}
