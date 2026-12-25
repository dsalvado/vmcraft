//! Reading logs (LOG.3): the programs' own logs and each VM's, as entries the log viewer
//! shows, with a level filter, a search and pages.

use std::path::{Path, PathBuf};

use logging::read::{self, Entry, Level, Query};
use serde_json::{Value, json};

use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::vm_log;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

/// The programs that write a log, as `program` names them.
const PROGRAMS: &[&str] = &["desktop", "agent", "cli"];

const LEVELS: &[&str] = &["error", "warn", "info", "debug", "trace"];

/// The most entries one page gives.
const MAX_LIMIT: u64 = 5000;

const LEVEL: ParamSpec = ParamSpec::with_default(
    "level",
    ParamKind::Choice(LEVELS),
    "trace",
    "The least severe level given: error, warn (warnings and errors), info, debug or trace (everything). Lines not in the log's format are always given.",
);
const SEARCH: ParamSpec = ParamSpec::optional(
    "search",
    ParamKind::Text { max_len: 200 },
    "Words an entry's time, thread, source or message must hold, case ignored.",
);
const OFFSET: ParamSpec = ParamSpec::optional(
    "offset",
    ParamKind::Integer {
        min: 0,
        max: 100_000_000,
    },
    "The first matching entry to give, from 0. Without it, the last page.",
);
const LIMIT: ParamSpec = ParamSpec::with_default(
    "limit",
    ParamKind::Integer {
        min: 1,
        max: MAX_LIMIT,
    },
    "1000",
    "The most entries to give.",
);

const READ_PARAMS: &[ParamSpec] = &[
    ParamSpec::with_default(
        "program",
        ParamKind::Choice(PROGRAMS),
        "desktop",
        "Whose log: desktop (the app), agent (the host agent, which runs the VMs when the app uses it) or cli (commands run from the command line).",
    ),
    ParamSpec::with_default(
        "run",
        ParamKind::Integer {
            min: 0,
            max: logging::EARLIER_RUNS as u64,
        },
        "0",
        "Which run: 0 the latest (or current), 1 the one before, and so on.",
    ),
    LEVEL,
    SEARCH,
    OFFSET,
    LIMIT,
];

const VM_READ_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::with_default(
        "run",
        ParamKind::Integer {
            min: 0,
            max: vm_log::KEEP as u64,
        },
        "0",
        "Which run: 0 the latest (or current), 1 the start before, and so on.",
    ),
    LEVEL,
    SEARCH,
    OFFSET,
    LIMIT,
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "log.read",
            label: "View vmcraft Log",
            description: "Reads vmcraft's own log (the app's, the host agent's or the command line's), latest run or an earlier one: entries with time, level, thread, source and message, filtered by level and search words, a page at a time, with how many of each level the log has.",
            shortcut: None,
            params: READ_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(read_app),
        },
        Command {
            id: "log.folder",
            label: "Open Log Folder",
            description: "Gives the folder holding vmcraft's own logs and crash logs.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(app_folder),
        },
        Command {
            id: "vm.log",
            label: "View VM Log",
            description: "Reads the VM's log, of its latest start or an earlier one: the host and devices it started with, QEMU's events, the commands run on it, its programs' error output and how it ended, as entries filtered by level and search words, a page at a time.",
            shortcut: None,
            params: VM_READ_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(read_vm),
        },
        Command {
            id: "log.unmapped-errors",
            label: "Unmapped Errors",
            description: "Gives the raw errors (from QEMU, QMP or the system) this process met that have no plain explanation yet: the total and each message's count. Counted on this computer only, never sent anywhere.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(unmapped_errors),
        },
        Command {
            id: "vm.log-folder",
            label: "Open VM Log Folder",
            description: "Gives the folder in the VM's bundle holding its logs.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(vm_folder),
        },
    ]
}

fn unmapped_errors(_engine: &mut Engine, _params: &Params) -> Output {
    let (total, list) = crate::problems::counts();
    let errors: Vec<Value> = list
        .into_iter()
        .map(|(message, count)| json!({"message": message, "count": count}))
        .collect();
    Ok(json!({"total": total, "errors": errors}))
}

fn app_folder(engine: &mut Engine, _params: &Params) -> Output {
    Ok(folder_json(&engine.host.logs))
}

fn vm_folder(_engine: &mut Engine, params: &Params) -> Output {
    let bundle = super::vm::open(params)?;
    Ok(folder_json(&bundle.logs_dir()))
}

fn folder_json(folder: &Path) -> Value {
    json!({"folder": folder, "exists": folder.is_dir()})
}

fn read_app(engine: &mut Engine, params: &Params) -> Output {
    let stem = match params.text("program").unwrap_or("desktop") {
        "agent" => format!("{}-agent", vm_core::branding::DIR_NAME),
        "cli" => format!("{}-cli", vm_core::branding::DIR_NAME),
        _ => vm_core::branding::DIR_NAME.to_owned(),
    };
    let folder = engine.host.logs.clone();
    let runs = (0..=logging::EARLIER_RUNS)
        .map(|run| folder.join(logging::file_name(&stem, run)))
        .collect();
    page(runs, params)
}

fn read_vm(_engine: &mut Engine, params: &Params) -> Output {
    let folder = super::vm::open(params)?.logs_dir();
    let runs = (0..=vm_log::KEEP)
        .map(|run| folder.join(vm_log::file_name(run)))
        .collect();
    page(runs, params)
}

/// The page `params` asks for of run `run` among `runs` (latest first).
fn page(runs: Vec<PathBuf>, params: &Params) -> Output {
    let run = params
        .integer("run")
        .and_then(|run| usize::try_from(run).ok())
        .unwrap_or(0);
    let path = runs
        .get(run)
        .ok_or_else(|| CommandError::Failed(format!("there is no run {run}")))?;
    let present: Vec<usize> = runs
        .iter()
        .enumerate()
        .filter(|(_, path)| path.is_file())
        .map(|(run, _)| run)
        .collect();
    let log = match read::read(path) {
        Ok(log) => Some(log),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(CommandError::Failed(format!("{}: {e}", path.display()))),
    };
    let query = Query {
        level: params.text("level").and_then(level),
        search: params.text("search").map(str::to_owned),
        offset: params
            .integer("offset")
            .and_then(|offset| usize::try_from(offset).ok()),
        limit: params
            .integer("limit")
            .and_then(|limit| usize::try_from(limit).ok())
            .unwrap_or(1000),
    };
    let log = log.unwrap_or_default();
    let page = read::select(&log, &query);
    let [error, warn, info, debug, trace, other] = page.counts;
    Ok(json!({
        "file": path,
        "run": run,
        "runs": present,
        "exists": present.contains(&run),
        "cut": log.cut,
        "total": page.total,
        "offset": page.offset,
        "counts": {"error": error, "warn": warn, "info": info, "debug": debug, "trace": trace, "other": other},
        "entries": page.entries.iter().map(entry_json).collect::<Vec<_>>(),
    }))
}

fn level(name: &str) -> Option<Level> {
    match name {
        "error" => Some(Level::Error),
        "warn" => Some(Level::Warn),
        "info" => Some(Level::Info),
        "debug" => Some(Level::Debug),
        "trace" => Some(Level::Trace),
        _ => None,
    }
}

fn entry_json(entry: &Entry) -> Value {
    json!({
        "line": entry.line,
        "time": entry.time,
        "level": entry.level.map(read::level_name),
        "thread": entry.thread,
        "source": entry.source,
        "message": entry.message,
    })
}
