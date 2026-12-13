//! Commands on jobs: long commands running in the background ([`crate::jobs`]).
//!
//! A job command (such as `vm.move`) returns `{"job": <id>, ...}` at once; front ends
//! follow it with `job.list`, stop it with `job.cancel`, and clear a finished one away
//! with `job.dismiss`.

use serde_json::{Value, json};

use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;

const ID: ParamSpec = ParamSpec::required(
    "id",
    ParamKind::Integer {
        min: 1,
        max: u64::MAX,
    },
    "The job's id, as its command or job.list gave it.",
);

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "job.list",
            label: "Jobs",
            description: "Lists the jobs (long commands running in the background) with their phase and progress, and the latest finished ones with their result or why they failed.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(list),
        },
        Command {
            id: "job.cancel",
            label: "Cancel Job",
            description: "Stops a running job; what it made so far is removed.",
            shortcut: None,
            params: &[ID],
            enabled: always,
            implementation: Implementation::Ready(cancel),
        },
        Command {
            id: "job.dismiss",
            label: "Dismiss Job",
            description: "Clears a finished job from the list.",
            shortcut: None,
            params: &[ID],
            enabled: always,
            implementation: Implementation::Ready(dismiss),
        },
    ]
}

fn list(engine: &mut Engine, _: &Params) -> Output {
    let jobs: Vec<Value> = engine
        .jobs()
        .all()
        .iter()
        .map(|job| job.to_json())
        .collect();
    Ok(json!({ "jobs": jobs }))
}

fn job(engine: &Engine, params: &Params) -> Result<std::sync::Arc<crate::jobs::Job>, CommandError> {
    let id = params.integer("id").unwrap_or(0);
    engine
        .jobs()
        .get(id)
        .ok_or_else(|| CommandError::Failed(format!("there is no job {id}")))
}

fn cancel(engine: &mut Engine, params: &Params) -> Output {
    let job = job(engine, params)?;
    job.cancel();
    Ok(job.to_json())
}

fn dismiss(engine: &mut Engine, params: &Params) -> Output {
    let id = params.integer("id").unwrap_or(0);
    engine.jobs().dismiss(id).map_err(CommandError::Failed)?;
    Ok(json!({ "dismissed": id }))
}
