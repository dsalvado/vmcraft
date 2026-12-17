//! Turning a command line into a registry command and its JSON arguments.
//!
//! Engine command `group.action` is `<group> <action>` here, each parameter is an
//! `--option`, and a command's required parameters may also be given in order without
//! their option names: `vm info My.vmcraft`. Relative paths are made absolute against
//! the current folder, because the engine only accepts absolute ones.

use std::path::Path;

use engine::commands::{Command, ParamKind, Registry};
use serde_json::{Map, Value};

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Invocation {
    /// Overall help, or one command's help by id.
    Help(Option<&'static str>),
    Version,
    /// Every command, with its parameters.
    Commands,
    Run {
        id: &'static str,
        arguments: Map<String, Value>,
    },
}

/// The parsed command line, plus `--json` (print results as JSON).
#[derive(Debug, Clone, PartialEq)]
pub struct CommandLine {
    pub invocation: Invocation,
    pub json: bool,
}

/// `verify <file>` is short for `release verify`, with SHA256SUMS and its signature
/// looked for beside the file.
pub const VERIFY_ALIAS: &str = "verify";

pub fn parse(registry: &Registry, args: &[String], cwd: &Path) -> Result<CommandLine, String> {
    let json = args.iter().any(|a| a == "--json");
    let args: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--json")
        .collect();
    let help_flag = args.iter().any(|a| matches!(*a, "-h" | "--help"));
    let invocation = match args.as_slice() {
        [] | ["help"] => Invocation::Help(None),
        ["-V" | "--version" | "version"] => Invocation::Version,
        ["commands"] => Invocation::Commands,
        ["help", group, action] => Invocation::Help(Some(find(registry, group, action)?.id)),
        ["help", ..] => return Err("usage: help <group> <action>".into()),
        [VERIFY_ALIAS, rest @ ..] => {
            let command = find(registry, "release", "verify")?;
            if help_flag {
                Invocation::Help(Some(command.id))
            } else {
                let mut arguments = arguments(command, rest, cwd)?;
                beside_file(&mut arguments);
                Invocation::Run {
                    id: command.id,
                    arguments,
                }
            }
        }
        _ if help_flag && args.len() <= 1 => Invocation::Help(None),
        [group, action, rest @ ..] if !action.starts_with('-') => {
            let command = find(registry, group, action)?;
            if help_flag {
                Invocation::Help(Some(command.id))
            } else {
                Invocation::Run {
                    id: command.id,
                    arguments: arguments(command, rest, cwd)?,
                }
            }
        }
        [group, ..] => {
            let actions = actions_in(registry, group);
            return Err(if actions.is_empty() {
                format!("unknown command {}", shown(group))
            } else {
                format!("{group} needs an action: {}", actions.join(", "))
            });
        }
    };
    Ok(CommandLine { invocation, json })
}

/// Text from the command line, shortened and quoted for an error message.
fn shown(text: &str) -> String {
    format!("{:?}", text.chars().take(64).collect::<String>())
}

fn find<'a>(registry: &'a Registry, group: &str, action: &str) -> Result<&'a Command, String> {
    registry.get(&format!("{group}.{action}")).ok_or_else(|| {
        match actions_in(registry, group).as_slice() {
            [] => format!("unknown command {}", shown(group)),
            actions => format!(
                "{group} has no action {}; it has {}",
                shown(action),
                actions.join(", ")
            ),
        }
    })
}

fn actions_in(registry: &Registry, group: &str) -> Vec<&'static str> {
    registry
        .commands()
        .iter()
        .filter_map(|c| {
            c.id.split_once('.')
                .filter(|(g, _)| *g == group)
                .map(|(_, action)| action)
        })
        .collect()
}

fn arguments(command: &Command, args: &[&str], cwd: &Path) -> Result<Map<String, Value>, String> {
    let mut values = Map::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (spec, text) = if let Some(option) = arg.strip_prefix("--") {
            let (name, inline) = match option.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (option, None),
            };
            let spec = command
                .params
                .iter()
                .find(|p| p.name == name)
                .ok_or_else(|| {
                    format!(
                        "{} has no option --{}",
                        command.id,
                        shown(name).trim_matches('"')
                    )
                })?;
            let text = match (inline, spec.kind) {
                (Some(value), _) => value,
                (None, ParamKind::Bool) => "true",
                (None, _) => args
                    .next()
                    .copied()
                    .ok_or_else(|| format!("--{name} needs a value"))?,
            };
            (spec, text)
        } else if arg.starts_with('-') && arg.len() > 1 {
            return Err(format!("unknown option {}", shown(arg)));
        } else {
            let spec = command
                .params
                .iter()
                .find(|p| p.required && !values.contains_key(p.name))
                .ok_or_else(|| format!("unexpected argument {}", shown(arg)))?;
            (spec, *arg)
        };
        if values.contains_key(spec.name) {
            return Err(format!("{} is given twice", spec.name));
        }
        values.insert(spec.name.into(), value(spec.name, spec.kind, text, cwd)?);
    }
    Ok(values)
}

/// A command-line word as the JSON the engine expects. Ranges and choices are left to
/// the engine's own check, so every front end reports them the same way.
fn value(name: &str, kind: ParamKind, text: &str, cwd: &Path) -> Result<Value, String> {
    match kind {
        ParamKind::Integer { .. } => text
            .parse::<u64>()
            .map(Value::from)
            .map_err(|_| format!("{name} must be a whole number")),
        ParamKind::Bool => match text {
            "true" | "yes" | "on" => Ok(Value::Bool(true)),
            "false" | "no" | "off" => Ok(Value::Bool(false)),
            _ => Err(format!("{name} must be true or false")),
        },
        ParamKind::Path if text.is_empty() => Err(format!("{name} is empty")),
        // Joined and tidied (no `.` parts); `..` is kept, as it may cross a symlink.
        ParamKind::Path => cwd
            .join(text)
            .components()
            .collect::<std::path::PathBuf>()
            .to_str()
            .map(|p| Value::String(p.to_owned()))
            .ok_or_else(|| format!("{name} is not valid UTF-8")),
        ParamKind::Text { .. } | ParamKind::Paragraph { .. } | ParamKind::Choice(_) => {
            Ok(Value::String(text.to_owned()))
        }
    }
}

/// Fills in `sums` and `signature` from the file's folder when they are not given.
fn beside_file(arguments: &mut Map<String, Value>) {
    let Some(folder) = arguments
        .get("file")
        .and_then(Value::as_str)
        .and_then(|f| Path::new(f).parent())
        .map(Path::to_path_buf)
    else {
        return;
    };
    for (name, file) in [("sums", "SHA256SUMS"), ("signature", "SHA256SUMS.sig")] {
        if !arguments.contains_key(name)
            && let Some(path) = folder.join(file).to_str()
        {
            arguments.insert(name.into(), Value::String(path.to_owned()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse_words(words: &str) -> Result<CommandLine, String> {
        let args: Vec<String> = words.split_whitespace().map(String::from).collect();
        parse(&Registry::default(), &args, Path::new("/work"))
    }

    fn run(words: &str) -> (&'static str, Value) {
        match parse_words(words).unwrap().invocation {
            Invocation::Run { id, arguments } => (id, Value::Object(arguments)),
            other => panic!("{words}: expected a command, got {other:?}"),
        }
    }

    #[test]
    fn help_version_and_commands() {
        for words in ["", "help", "-h", "--help"] {
            assert_eq!(
                parse_words(words).unwrap().invocation,
                Invocation::Help(None)
            );
        }
        for words in [
            "help vm create",
            "vm create --help",
            "vm create -h --name x",
        ] {
            assert_eq!(
                parse_words(words).unwrap().invocation,
                Invocation::Help(Some("vm.create"))
            );
        }
        assert_eq!(
            parse_words("verify --help").unwrap().invocation,
            Invocation::Help(Some("release.verify"))
        );
        assert_eq!(
            parse_words("--version").unwrap().invocation,
            Invocation::Version
        );
        let commands = parse_words("commands --json").unwrap();
        assert_eq!(commands.invocation, Invocation::Commands);
        assert!(commands.json);
    }

    #[test]
    fn options_positionals_and_relative_paths() {
        assert_eq!(
            run("vm create vms Test --memory-mib 4096 --tpm --firmware=bios --iso /i/x.iso"),
            (
                "vm.create",
                json!({"folder": "/work/vms", "name": "Test", "memory-mib": 4096, "tpm": true,
                    "firmware": "bios", "iso": "/i/x.iso"})
            )
        );
        assert_eq!(
            run("vm create --name Test --tpm=false --folder /vms"),
            (
                "vm.create",
                json!({"folder": "/vms", "name": "Test", "tpm": false})
            )
        );
        assert_eq!(
            run("vm info ./My.vmcraft --json"),
            ("vm.info", json!({"bundle": "/work/My.vmcraft"}))
        );
        assert_eq!(run("host info"), ("host.info", json!({})));
    }

    #[test]
    fn verify_looks_beside_the_file() {
        assert_eq!(
            run("verify dl/vmcraft.AppImage"),
            (
                "release.verify",
                json!({"file": "/work/dl/vmcraft.AppImage", "sums": "/work/dl/SHA256SUMS",
                    "signature": "/work/dl/SHA256SUMS.sig"})
            )
        );
        assert_eq!(
            run("verify x --sums /s/SUMS").1.get("sums").cloned(),
            Some(json!("/s/SUMS"))
        );
    }

    #[test]
    fn mistakes_are_explained() {
        let error = |words| parse_words(words).unwrap_err();
        assert_eq!(error("frobnicate"), "unknown command \"frobnicate\"");
        assert!(error("vm").starts_with("vm needs an action: create, import,"));
        assert!(error("vm explode").starts_with("vm has no action \"explode\"; it has create,"));
        assert_eq!(
            error("vm info --colour red"),
            "vm.info has no option --colour"
        );
        assert_eq!(
            error("vm create /a --memory-mib"),
            "--memory-mib needs a value"
        );
        assert_eq!(
            error("vm create /a b --memory-mib lots"),
            "memory-mib must be a whole number"
        );
        assert_eq!(
            error("vm create /a b --tpm=maybe"),
            "tpm must be true or false"
        );
        assert_eq!(error("vm info a b"), "unexpected argument \"b\"");
        assert_eq!(error("vm info a --bundle b"), "bundle is given twice");
        assert_eq!(error("vm info -x"), "unknown option \"-x\"");
        assert_eq!(error("help vm"), "usage: help <group> <action>");
    }
}
