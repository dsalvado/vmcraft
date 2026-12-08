//! Command results for people: JSON objects as indented `key: value` lines.

use std::fmt::Write;

use serde_json::Value;

pub fn human(value: &Value) -> String {
    let mut text = String::new();
    match value {
        Value::Object(_) | Value::Array(_) => write_nested(&mut text, value, 0),
        scalar => {
            text.push_str(&scalar_text(scalar));
            text.push('\n');
        }
    }
    text
}

fn scalar_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "none".into(),
        Value::Array(items) if items.is_empty() => "none".into(),
        Value::Object(map) if map.is_empty() => "none".into(),
        other => other.to_string(),
    }
}

fn is_scalar(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => true,
    }
}

fn write_nested(text: &mut String, value: &Value, depth: usize) {
    let indent = "  ".repeat(depth);
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                if is_scalar(item) {
                    let _ = writeln!(text, "{indent}{key}: {}", scalar_text(item));
                } else {
                    let _ = writeln!(text, "{indent}{key}:");
                    write_nested(text, item, depth + 1);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                if is_scalar(item) {
                    let _ = writeln!(text, "{indent}- {}", scalar_text(item));
                } else {
                    let _ = writeln!(text, "{indent}-");
                    write_nested(text, item, depth + 1);
                }
            }
        }
        scalar => {
            let _ = writeln!(text, "{indent}{}", scalar_text(scalar));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nested_values_are_indented() {
        let value = json!({
            "name": "Test",
            "memory_mib": 2048,
            "iso": null,
            "disks": [],
            "cpu": {"count": 2},
            "nics": [{"model": "virtio-net"}],
            "files": ["vm.json"],
        });
        assert_eq!(
            human(&value),
            // serde_json keeps object keys sorted.
            "cpu:\n  count: 2\ndisks: none\nfiles:\n  - vm.json\niso: none\n\
             memory_mib: 2048\nname: Test\nnics:\n  -\n    model: virtio-net\n"
        );
        assert_eq!(human(&json!(true)), "true\n");
    }
}
