//! Command parameters: their specs, and checked access to the arguments.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// The longest text or path argument accepted.
const MAX_TEXT: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    /// Text up to `max_len` characters, without control characters.
    Text {
        max_len: usize,
    },
    /// Text of several lines up to `max_len` characters: new lines and tabs, but no
    /// other control characters.
    Paragraph {
        max_len: usize,
    },
    /// An absolute path on the host where the engine runs.
    Path,
    /// A whole number in `min..=max`.
    Integer {
        min: u64,
        max: u64,
    },
    Bool,
    /// One of the listed words.
    Choice(&'static [&'static str]),
}

#[derive(Debug, Clone, Copy)]
pub struct ParamSpec {
    /// kebab-case, as in `--memory-mib` on the CLI.
    pub name: &'static str,
    pub kind: ParamKind,
    pub required: bool,
    /// The default, written as on a command line, for documentation and checks.
    pub default: Option<&'static str>,
    pub doc: &'static str,
}

impl ParamSpec {
    pub const fn required(name: &'static str, kind: ParamKind, doc: &'static str) -> Self {
        Self {
            name,
            kind,
            required: true,
            default: None,
            doc,
        }
    }

    pub const fn optional(name: &'static str, kind: ParamKind, doc: &'static str) -> Self {
        Self {
            name,
            kind,
            required: false,
            default: None,
            doc,
        }
    }

    pub const fn with_default(
        name: &'static str,
        kind: ParamKind,
        default: &'static str,
        doc: &'static str,
    ) -> Self {
        Self {
            name,
            kind,
            required: false,
            default: Some(default),
            doc,
        }
    }

    pub fn describe(&self) -> Value {
        let kind = match self.kind {
            ParamKind::Text { max_len } => json!({"type": "text", "max_len": max_len}),
            ParamKind::Paragraph { max_len } => json!({"type": "paragraph", "max_len": max_len}),
            ParamKind::Path => json!({"type": "path"}),
            ParamKind::Integer { min, max } => json!({"type": "integer", "min": min, "max": max}),
            ParamKind::Bool => json!({"type": "bool"}),
            ParamKind::Choice(choices) => json!({"type": "choice", "choices": choices}),
        };
        json!({
            "name": self.name,
            "kind": kind,
            "required": self.required,
            "default": self.default,
            "doc": self.doc,
        })
    }
}

impl ParamKind {
    /// Checks one argument's value.
    pub fn check(&self, name: &str, value: &Value) -> Result<(), String> {
        let ok = match (self, value) {
            (Self::Text { max_len }, Value::String(text)) => {
                text.chars().count() <= *max_len && !text.chars().any(char::is_control)
            }
            (Self::Paragraph { max_len }, Value::String(text)) => {
                text.chars().count() <= *max_len
                    && !text
                        .chars()
                        .any(|c| c.is_control() && c != '\n' && c != '\t')
            }
            (Self::Path, Value::String(text)) => {
                !text.is_empty()
                    && text.len() <= MAX_TEXT
                    && !text.contains('\0')
                    && Path::new(text).is_absolute()
            }
            (Self::Integer { min, max }, Value::Number(n)) => {
                n.as_u64().is_some_and(|n| (*min..=*max).contains(&n))
            }
            (Self::Bool, Value::Bool(_)) => true,
            (Self::Choice(choices), Value::String(text)) => choices.contains(&text.as_str()),
            _ => false,
        };
        if ok {
            Ok(())
        } else {
            Err(format!("{name} must be {}", self.expected()))
        }
    }

    fn expected(&self) -> String {
        match self {
            Self::Text { max_len } => format!("text of at most {max_len} characters"),
            Self::Paragraph { max_len } => {
                format!("text of at most {max_len} characters, on one or more lines")
            }
            Self::Path => "an absolute path".into(),
            Self::Integer { min, max } => format!("a whole number from {min} to {max}"),
            Self::Bool => "true or false".into(),
            Self::Choice(choices) => format!("one of {}", choices.join(", ")),
        }
    }

    /// A default written as on a command line, as JSON.
    pub fn parse_default(&self, text: &str) -> Value {
        match self {
            Self::Integer { .. } => text.parse::<u64>().map_or(Value::Null, Value::from),
            Self::Bool => match text {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => Value::Null,
            },
            _ => Value::String(text.to_owned()),
        }
    }
}

/// Arguments checked against a command's parameter specs.
#[derive(Debug, Clone)]
pub struct Params {
    values: Map<String, Value>,
    /// The arguments the caller gave, as opposed to defaults filled in.
    given: Vec<String>,
}

impl Params {
    /// Checks every argument; collects every problem rather than stopping at the first.
    pub fn check(specs: &[ParamSpec], arguments: &Map<String, Value>) -> Result<Self, Vec<String>> {
        let mut problems = Vec::new();
        for name in arguments.keys() {
            if !specs.iter().any(|s| s.name == name) {
                problems.push(format!(
                    "unknown argument {:?}",
                    name.chars().take(64).collect::<String>()
                ));
            }
        }
        let mut values = Map::new();
        let mut given = Vec::new();
        for spec in specs {
            match arguments.get(spec.name) {
                Some(value) => match spec.kind.check(spec.name, value) {
                    Ok(()) => {
                        given.push(spec.name.to_owned());
                        values.insert(spec.name.into(), value.clone());
                    }
                    Err(problem) => problems.push(problem),
                },
                None if spec.required => problems.push(format!("{} is required", spec.name)),
                None => {
                    if let Some(default) = spec.default {
                        values.insert(spec.name.into(), spec.kind.parse_default(default));
                    }
                }
            }
        }
        if problems.is_empty() {
            Ok(Self { values, given })
        } else {
            Err(problems)
        }
    }

    /// Whether the caller gave `name`, rather than it taking its default.
    pub fn given(&self, name: &str) -> bool {
        self.given.iter().any(|given| given == name)
    }

    /// The checked values, with defaults filled in.
    pub fn values(&self) -> &Map<String, Value> {
        &self.values
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        self.values.get(name).and_then(Value::as_str)
    }

    pub fn path(&self, name: &str) -> Option<PathBuf> {
        self.text(name).map(PathBuf::from)
    }

    pub fn integer(&self, name: &str) -> Option<u64> {
        self.values.get(name).and_then(Value::as_u64)
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        self.values.get(name).and_then(Value::as_bool)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPECS: &[ParamSpec] = &[
        ParamSpec::required("folder", ParamKind::Path, "Where."),
        ParamSpec::with_default(
            "memory-mib",
            ParamKind::Integer { min: 16, max: 1024 },
            "512",
            "Memory.",
        ),
        ParamSpec::optional("tpm", ParamKind::Bool, "TPM."),
        ParamSpec::with_default(
            "firmware",
            ParamKind::Choice(&["bios", "uefi"]),
            "uefi",
            "Firmware.",
        ),
        ParamSpec::optional("name", ParamKind::Text { max_len: 5 }, "Name."),
    ];

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn good_arguments_are_kept_and_defaults_filled() {
        let params = Params::check(SPECS, &args(json!({"folder": "/vms", "tpm": true}))).unwrap();
        assert_eq!(params.path("folder"), Some(PathBuf::from("/vms")));
        assert_eq!(params.integer("memory-mib"), Some(512));
        assert_eq!(params.flag("tpm"), Some(true));
        assert_eq!(params.text("firmware"), Some("uefi"));
        assert_eq!(params.text("name"), None);
    }

    #[test]
    fn every_problem_is_reported() {
        let problems = Params::check(
            SPECS,
            &args(json!({
                "memory-mib": 5000,
                "tpm": "yes",
                "firmware": "coreboot",
                "name": "far too long",
                "surprise": 1
            })),
        )
        .unwrap_err();
        assert_eq!(problems.len(), 6, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|p| p.contains("unknown argument \"surprise\""))
        );
        assert!(problems.iter().any(|p| p == "folder is required"));
    }

    #[test]
    fn paths_must_be_absolute_and_clean() {
        for bad in [
            json!("relative/path"),
            json!(""),
            json!("/a\u{0}b"),
            json!(5),
        ] {
            assert!(ParamKind::Path.check("p", &bad).is_err(), "{bad}");
        }
        assert!(ParamKind::Path.check("p", &json!("/ok/path")).is_ok());
    }

    #[test]
    fn numbers_must_be_whole_and_in_range() {
        let kind = ParamKind::Integer { min: 1, max: 10 };
        for bad in [json!(0), json!(11), json!(-1), json!(2.5), json!("3")] {
            assert!(kind.check("n", &bad).is_err(), "{bad}");
        }
        assert!(kind.check("n", &json!(10)).is_ok());
    }

    #[test]
    fn text_refuses_control_characters() {
        let kind = ParamKind::Text { max_len: 100 };
        assert!(kind.check("t", &json!("line\nbreak")).is_err());
        assert!(kind.check("t", &json!("fine, really")).is_ok());
    }
}
