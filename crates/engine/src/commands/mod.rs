//! The command registry: every user-visible action, in one list.
//!
//! The Craft suite rule is "everything is a command". Each action the UI, CLI, JSON
//! control channel, MCP server or REST API offers is a [`Command`] here, with an id,
//! label, shortcut, documented parameters, an enabled check and tests. Front ends never
//! implement actions themselves; they look commands up, show their state, and run them.
//!
//! Commands take a JSON object of arguments and return JSON. Arguments are checked
//! against the parameter specs before anything runs ([`Params::check`]), because they
//! may come from a remote client. Commands never ask questions or open dialogs: every
//! input arrives as a parameter.
//!
//! A command that isn't written yet is still listed, with the milestone it is planned
//! for, so the UI shell can show it greyed out and the CLI and MCP can list it.

mod autostart;
mod catalog;
pub mod cdrom;
mod clone;
mod devices;
mod disks;
mod encrypt;
pub mod hardware;
mod host;
pub(crate) mod isolation;
mod jobs;
mod later;
mod library;
mod logs;
mod machine;
mod moves;
pub(crate) mod network;
mod nics;
pub(crate) mod options;
mod organize;
mod params;
mod release;
mod screen;
mod shares;
mod snapshot;
mod template;
mod usb;
mod vm;

use serde_json::{Map, Value, json};

use crate::Engine;

pub use params::{ParamKind, ParamSpec, Params};

/// What a command returns.
pub type Output = Result<Value, CommandError>;

/// Runs a command.
pub type RunFn = fn(&mut Engine, &Params) -> Output;

/// Whether a command can run now, given the engine's state and the arguments known so
/// far (for example the selected VM). `Err` carries the reason shown to people.
pub type EnabledFn = fn(&Engine, &Map<String, Value>) -> Result<(), String>;

/// Whether a command is written yet.
#[derive(Clone, Copy)]
pub enum Implementation {
    Ready(RunFn),
    /// Not written yet; the milestone it is planned for, such as `M1`.
    Planned(&'static str),
}

/// One user-visible action.
#[derive(Clone, Copy)]
pub struct Command {
    /// Stable id, `group.action` in lowercase with `-`, such as `vm.power-on`.
    pub id: &'static str,
    /// Short label for menus and buttons, such as `Power On`.
    pub label: &'static str,
    /// One or two sentences for tooltips, `--help` and MCP tool descriptions.
    pub description: &'static str,
    /// Keyboard shortcut, such as `Ctrl+N`.
    pub shortcut: Option<&'static str>,
    pub params: &'static [ParamSpec],
    pub enabled: EnabledFn,
    pub implementation: Implementation,
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Command")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Always enabled.
pub fn always(_: &Engine, _: &Map<String, Value>) -> Result<(), String> {
    Ok(())
}

/// Whether a command can run, for front ends to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    Enabled,
    /// Written, but not possible now; the reason is shown as the tooltip.
    Disabled(String),
    /// Not written yet; shown as "Not yet implemented" (planned for the milestone).
    NotImplemented {
        planned: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error("there is no command {0:?}")]
    Unknown(String),
    #[error("{id} is not implemented yet (planned for {planned})")]
    NotImplemented { id: String, planned: String },
    #[error("{0}")]
    Disabled(String),
    #[error("invalid arguments: {}", .0.join("; "))]
    BadArguments(Vec<String>),
    #[error("{0}")]
    Failed(String),
}

impl CommandError {
    pub fn failed(error: impl std::fmt::Display) -> Self {
        Self::Failed(error.to_string())
    }
}

/// Every command, in menu order within each group.
pub fn all() -> Vec<Command> {
    let mut commands = Vec::new();
    commands.extend(vm::commands());
    commands.extend(cdrom::commands());
    commands.extend(devices::commands());
    commands.extend(hardware::commands());
    commands.extend(isolation::commands());
    commands.extend(moves::commands());
    commands.extend(later::commands());
    commands.extend(organize::commands());
    commands.extend(machine::commands());
    commands.extend(options::commands());
    commands.extend(encrypt::commands());
    commands.extend(disks::commands());
    commands.extend(nics::commands());
    commands.extend(screen::commands());
    commands.extend(snapshot::commands());
    commands.extend(template::commands());
    commands.extend(clone::commands());
    commands.extend(network::commands());
    commands.extend(shares::commands());
    commands.extend(usb::commands());
    commands.extend(autostart::commands());
    commands.extend(jobs::commands());
    commands.extend(library::commands());
    commands.extend(host::commands());
    commands.extend(logs::commands());
    commands.extend(catalog::commands());
    commands.extend(release::commands());
    commands
}

/// Commands that only read a VM, so they still run while a job works on it. Every
/// other command naming a VM's `bundle` waits for the job.
pub const READS_ONLY: &[&str] = &[
    "vm.info",
    "vm.verify",
    "vm.status",
    "vm.addresses",
    "vm.shares",
    "vm.usb",
    "vm.transfers",
    "vm.install-status",
    "snapshot.list",
    "vm.log",
    "vm.log-folder",
    "vm.open-folder",
    "vm.cdrom-status",
    "vm.device-status",
    "vm.screenshot",
    "vm.compatibility",
    "vm.ovf-info",
    "vm.vmx-info",
];

/// Refuses command `id` when it would change the VM a job is working on.
fn busy(engine: &Engine, id: &str, arguments: &Map<String, Value>) -> Result<(), String> {
    if id.starts_with("job.") || READS_ONLY.contains(&id) {
        return Ok(());
    }
    let Some(bundle) = arguments.get("bundle").and_then(Value::as_str) else {
        return Ok(());
    };
    match engine.jobs().busy(std::path::Path::new(bundle)) {
        Some(job) => Err(format!(
            "{} is in progress on this VM; wait for it to finish or cancel it.",
            job.label()
        )),
        None => Ok(()),
    }
}

/// The commands, looked up by id.
#[derive(Debug)]
pub struct Registry {
    commands: Vec<Command>,
}

impl Default for Registry {
    fn default() -> Self {
        Self { commands: all() }
    }
}

impl Registry {
    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    pub fn get(&self, id: &str) -> Option<&Command> {
        self.commands.iter().find(|c| c.id == id)
    }

    /// Whether `id` can run now with `arguments`.
    pub fn availability(
        &self,
        engine: &Engine,
        id: &str,
        arguments: &Map<String, Value>,
    ) -> Availability {
        match self.get(id) {
            None => Availability::Disabled(format!("there is no command {id:?}")),
            Some(Command {
                implementation: Implementation::Planned(planned),
                ..
            }) => Availability::NotImplemented {
                planned: (*planned).into(),
            },
            Some(command) => match busy(engine, command.id, arguments)
                .and_then(|()| moves::moved_away(command.id, arguments))
                .and_then(|()| (command.enabled)(engine, arguments))
            {
                Ok(()) => Availability::Enabled,
                Err(reason) => Availability::Disabled(reason),
            },
        }
    }

    /// Checks the arguments, then runs the command.
    ///
    /// Jobs whose work is through get their last step first ([`Engine::settle_jobs`]),
    /// and a command that would change a VM a job is working on is refused.
    pub fn run(&self, engine: &mut Engine, id: &str, arguments: &Map<String, Value>) -> Output {
        let started = std::time::Instant::now();
        let result = self.run_unlogged(engine, id, arguments);
        let took = started.elapsed().as_millis();
        let call = logged_call(id, arguments);
        match &result {
            // The window polls these every few seconds: at debug level they'd bury the rest.
            Ok(_) if polled(id) => log::trace!("{call}: done in {took} ms"),
            Ok(_) => log::debug!("{call}: done in {took} ms"),
            // The user asked for something that can't be done now: worth a line, not a warning.
            Err(
                error @ (CommandError::Unknown(_)
                | CommandError::NotImplemented { .. }
                | CommandError::BadArguments(_)
                | CommandError::Disabled(_)),
            ) => log::info!("{call}: refused: {error}"),
            Err(error) => {
                log::warn!("{call}: failed after {took} ms: {error}");
                crate::problems::note(id, &error.to_string());
            }
        }
        // The VM's own log has the commands run on it while it runs (not the polled
        // reads), so its story is in one place.
        if let Some(bundle) = arguments.get("bundle").and_then(Value::as_str)
            && !(result.is_ok() && polled(id))
        {
            let (level, words) = match &result {
                Ok(_) => (log::Level::Info, "done".to_owned()),
                Err(error) => (log::Level::Warn, format!("failed: {error}")),
            };
            engine.log_to_vm(
                std::path::Path::new(bundle),
                level,
                crate::vm_log::Source::Command,
                &format!("{call}: {words}"),
            );
        }
        result
    }

    fn run_unlogged(
        &self,
        engine: &mut Engine,
        id: &str,
        arguments: &Map<String, Value>,
    ) -> Output {
        engine.settle_jobs();
        let command = self
            .get(id)
            .ok_or_else(|| CommandError::Unknown(id.chars().take(100).collect()))?;
        let run = match command.implementation {
            Implementation::Ready(run) => run,
            Implementation::Planned(planned) => {
                return Err(CommandError::NotImplemented {
                    id: command.id.into(),
                    planned: (*planned).into(),
                });
            }
        };
        let params =
            Params::check(command.params, arguments).map_err(CommandError::BadArguments)?;
        busy(engine, command.id, arguments).map_err(CommandError::Disabled)?;
        moves::moved_away(command.id, arguments).map_err(CommandError::Disabled)?;
        (command.enabled)(engine, arguments).map_err(CommandError::Disabled)?;
        run(engine, &params)
    }

    /// Every command's description as JSON, for `--help`, MCP tool lists and the API.
    pub fn describe(&self) -> Value {
        Value::Array(
            self.commands
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "label": c.label,
                        "description": c.description,
                        "shortcut": c.shortcut,
                        "implemented": matches!(c.implementation, Implementation::Ready(_)),
                        "planned": match c.implementation {
                            Implementation::Planned(m) => Some(m),
                            Implementation::Ready(_) => None,
                        },
                        "params": c.params.iter().map(ParamSpec::describe).collect::<Vec<_>>(),
                    })
                })
                .collect(),
        )
    }
}

/// Commands that only read, which windows and scripts poll: logged at trace level when
/// they succeed. Their failures are logged like any other.
pub fn polled(id: &str) -> bool {
    READS_ONLY.contains(&id)
        || id.starts_with("log.")
        || id.ends_with(".list")
        || id.ends_with("-status")
        || id.ends_with(".status")
        || id == "host.info"
        || id == "host.isolation"
        || id == "host.readiness"
}

/// How a command call is logged: its id and its arguments' names, never their values,
/// which can be passwords, keys or the user's paths (`vm.create (name, folder, iso)`).
pub fn logged_call(id: &str, arguments: &Map<String, Value>) -> String {
    let id: String = id.chars().take(100).collect();
    if arguments.is_empty() {
        return format!("command {id}");
    }
    let names: Vec<String> = arguments
        .keys()
        .take(32)
        .map(|name| name.chars().take(40).collect())
        .collect();
    format!("command {id} ({})", names.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polled_reads_are_quiet_and_changes_are_not() {
        for id in [
            "job.list",
            "library.list",
            "vm.status",
            "vm.info",
            "host.setup-status",
            "snapshot.list",
        ] {
            assert!(polled(id), "{id}");
        }
        for id in [
            "vm.power-on",
            "vm.create",
            "vm.forget-password",
            "snapshot.take",
            "job.cancel",
        ] {
            assert!(!polled(id), "{id}");
        }
    }

    #[test]
    fn a_logged_call_names_its_arguments_and_never_their_values() {
        let serial = "VK7JG-NPHTM-C97JM-9MPGT-3V66T";
        let mut arguments = json!({"bundle": "/home/a/Win.vmcraft", "password": "hunter2-secret"});
        arguments["product-key"] = json!(serial);
        let line = logged_call("vm.create", arguments.as_object().unwrap());
        assert_eq!(line, "command vm.create (bundle, password, product-key)");
        for value in ["VK7JG", "hunter2", "/home/a"] {
            assert!(!line.contains(value), "{line}");
        }
        assert_eq!(logged_call("host.info", &Map::new()), "command host.info");
        // Hostile ids and names are cut short.
        let long = "x".repeat(10_000);
        let mut many = Map::new();
        for n in 0..1000 {
            many.insert(format!("{long}{n}"), Value::Null);
        }
        assert!(logged_call(&long, &many).len() < 100 + 32 * 42 + 20);
    }
    use std::collections::HashSet;

    fn is_kebab(text: &str) -> bool {
        !text.is_empty()
            && !text.starts_with('-')
            && !text.ends_with('-')
            && text
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }

    #[test]
    fn every_command_is_well_formed() {
        let mut ids = HashSet::new();
        let mut shortcuts = HashSet::new();
        for command in all() {
            let id = command.id;
            assert!(ids.insert(id), "{id} is listed twice");
            let parts: Vec<&str> = id.split('.').collect();
            assert!(
                parts.len() == 2 && parts.iter().all(|p| is_kebab(p)),
                "{id} must be group.action in lowercase kebab-case"
            );
            assert!(
                !command.label.is_empty() && command.label.len() <= 40,
                "{id} label"
            );
            assert!(
                command.description.ends_with('.'),
                "{id} description is a sentence"
            );
            if let Some(shortcut) = command.shortcut {
                assert!(is_shortcut(shortcut), "{id} shortcut {shortcut:?}");
                assert!(shortcuts.insert(shortcut), "{shortcut} is used twice");
            }
            let mut names = HashSet::new();
            for param in command.params {
                assert!(is_kebab(param.name), "{id} param {}", param.name);
                assert!(names.insert(param.name), "{id} repeats {}", param.name);
                assert!(param.doc.ends_with('.'), "{id} {} doc", param.name);
                if let Some(default) = param.default {
                    assert!(
                        !param.required,
                        "{id} {} is required but has a default",
                        param.name
                    );
                    let mut arguments = Map::new();
                    arguments.insert(param.name.into(), param.kind.parse_default(default));
                    assert!(
                        param
                            .kind
                            .check(
                                param.name,
                                arguments.get(param.name).unwrap_or(&Value::Null)
                            )
                            .is_ok(),
                        "{id} {} default {default:?} is invalid",
                        param.name
                    );
                }
            }
            if let Implementation::Planned(milestone) = command.implementation {
                // A milestone (M7) or one of its tasks (M9.11), a release (v1.1), after
                // the first release ("after v1.0") or a task of a group outside the
                // milestones (UI.2, HW.3, PERF.1).
                let task = milestone.split_once('.').is_some_and(|(group, n)| {
                    ["UI", "HW", "PERF"].contains(&group) && n.parse::<u32>().is_ok()
                });
                assert!(
                    milestone.starts_with('M')
                        || milestone.starts_with('v')
                        || milestone == "after v1.0"
                        || task,
                    "{id} planned for {milestone}"
                );
            }
        }
    }

    fn is_shortcut(text: &str) -> bool {
        let mut parts: Vec<&str> = text.split('+').collect();
        let Some(key) = parts.pop() else {
            return false;
        };
        let key_ok = (key.len() == 1
            && key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
            || matches!(key, "Enter" | "Delete" | "Escape" | "Tab" | "Space")
            || (key.starts_with('F')
                && key[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)));
        key_ok && parts.iter().all(|m| matches!(*m, "Ctrl" | "Shift" | "Alt"))
    }

    #[test]
    fn unknown_and_planned_commands_say_so() {
        let registry = Registry::default();
        let mut engine = Engine::for_tests();
        assert_eq!(
            registry.run(&mut engine, "vm.explode", &Map::new()),
            Err(CommandError::Unknown("vm.explode".into()))
        );
        let planned = registry
            .commands()
            .iter()
            .find(|c| matches!(c.implementation, Implementation::Planned(_)))
            .unwrap();
        assert!(matches!(
            registry.availability(&engine, planned.id, &Map::new()),
            Availability::NotImplemented { .. }
        ));
        assert!(matches!(
            registry.run(&mut engine, planned.id, &Map::new()),
            Err(CommandError::NotImplemented { .. })
        ));
    }

    #[test]
    fn describe_lists_every_command() {
        let registry = Registry::default();
        let described = registry.describe();
        let list = described.as_array().unwrap();
        assert_eq!(list.len(), registry.commands().len());
        let create = list.iter().find(|c| c["id"] == "vm.create").unwrap();
        assert_eq!(create["implemented"], true);
        assert!(
            create["params"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "folder")
        );
    }
}
