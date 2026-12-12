//! The host agent starting VMs with the host ([`engine::autostart`]).
//!
//! The VMs start through the same `vm.power-on` command a person would run, one at a
//! time; the engine's lock is held only while each starts or is asked about, so
//! commands from front ends go on between.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use engine::autostart::{Outcome, Planned, Starter, plan, run};
use engine::library::Library;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::Server;

/// Starts the library's autostart VMs in order, until done or `stop` is set. Reports
/// the plan's problems and each VM's outcome through `log`.
pub fn start_all(server: &Arc<Server>, stop: &AtomicBool, log: &mut dyn FnMut(String)) {
    let library_path = server.engine().host.library.clone();
    let library = match Library::load(&library_path) {
        Ok(library) => library,
        Err(error) => {
            log(format!("no VM starts with the host: {error}"));
            return;
        }
    };
    let (planned, skipped) = plan(&library);
    for problem in skipped.iter().filter(|s| !s.unopened) {
        log(format!(
            "{} doesn't start with the host: {}",
            problem.name, problem.why
        ));
    }
    if planned.is_empty() {
        return;
    }
    log(format!("starting {} VM(s) with the host", planned.len()));
    let mut starter = AgentStarter { server, stop };
    for outcome in run(&planned, &mut starter) {
        log(describe(&outcome));
    }
}

fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Started {
            name,
            warnings,
            agent_ready,
        } => {
            let mut line = format!("started {name}");
            if *agent_ready == Some(false) {
                line.push_str(" (its guest agent didn't answer in time; went on)");
            }
            for warning in warnings {
                line.push_str("; ");
                line.push_str(warning);
            }
            line
        }
        Outcome::AlreadyRunning { name } => format!("{name} is already running"),
        Outcome::Failed { name, why } => format!("{name} didn't start: {why}"),
        Outcome::NotStarted { name } => format!("{name} wasn't started: the agent is stopping"),
    }
}

struct AgentStarter<'a> {
    server: &'a Arc<Server>,
    stop: &'a AtomicBool,
}

impl Starter for AgentStarter<'_> {
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn running(&mut self, id: &Uuid) -> bool {
        let engine = self.server.engine();
        engine.is_running(id) || engine.is_running_elsewhere(id)
    }

    fn start(&mut self, vm: &Planned) -> Result<Vec<String>, String> {
        let path = vm
            .bundle
            .to_str()
            .ok_or("its folder's name isn't valid UTF-8")?;
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), Value::String(path.to_owned()));
        let result = self
            .server
            .run("vm.power-on", &arguments)
            .map_err(|e| e.to_string())?;
        Ok(result
            .get("warnings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect())
    }

    fn agent_ready(&mut self, id: &Uuid) -> Option<bool> {
        self.server.engine().guest_agent_ready(id)
    }

    fn sleep(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}
