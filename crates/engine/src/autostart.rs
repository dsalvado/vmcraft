//! Starting VMs with the host, in order.
//!
//! A VM whose spec has [`spec::Autostart`] is started by the host agent when the agent
//! starts: every library VM with it, lowest `order` first (then by name), each after its
//! delay, and when it asks, only after the one before has its guest agent answering. At
//! host shutdown the agent stops like any other time: every guest is asked to shut down,
//! and those still running after the grace time are powered off. No VM is suspended.
//!
//! [`plan`] reads the order from the library; [`run`] carries it out through a
//! [`Starter`], so the order and timing are tested without starting QEMU.

use std::path::PathBuf;
use std::time::Duration;

use bundle::Bundle;
use serde::Serialize;
use spec::Autostart;
use uuid::Uuid;

use crate::library::Library;

/// The longest wait for a VM's guest agent before going on to the next VM anyway.
pub const AGENT_WAIT_LIMIT: Duration = Duration::from_secs(600);

/// How often a wait checks whether the agent is stopping.
pub const TICK: Duration = Duration::from_millis(200);

/// A VM to start, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Planned {
    pub bundle: PathBuf,
    pub id: Uuid,
    pub name: String,
    pub order: u32,
    pub delay_secs: u32,
    pub wait_for_agent: bool,
}

/// A library VM with autostart that won't be started, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub bundle: PathBuf,
    pub name: String,
    pub why: String,
    /// The bundle couldn't be opened, so whether it starts with the host is unknown.
    #[serde(skip)]
    pub unopened: bool,
}

/// The library's autostart VMs in start order, and those that can't start.
pub fn plan(library: &Library) -> (Vec<Planned>, Vec<Skipped>) {
    let mut planned = Vec::new();
    let mut skipped = Vec::new();
    for entry in library.entries() {
        let bundle = match Bundle::open(&entry.bundle) {
            Ok(bundle) => bundle,
            Err(error) => {
                skipped.push(Skipped {
                    bundle: entry.bundle.clone(),
                    name: entry.name.clone(),
                    why: format!("its bundle can't be opened: {error}"),
                    unopened: true,
                });
                continue;
            }
        };
        let spec = bundle.spec();
        let Some(Autostart {
            order,
            delay_secs,
            wait_for_agent,
        }) = spec.autostart
        else {
            continue;
        };
        let why = if spec.id != entry.id {
            Some("the folder now holds another VM".to_owned())
        } else if spec.template {
            Some("it is a template".to_owned())
        } else if planned.iter().any(|p: &Planned| p.id == spec.id) {
            Some("the same VM is in the library twice".to_owned())
        } else {
            None
        };
        if let Some(why) = why {
            skipped.push(Skipped {
                bundle: entry.bundle.clone(),
                name: spec.name.clone(),
                why,
                unopened: false,
            });
            continue;
        }
        planned.push(Planned {
            bundle: entry.bundle.clone(),
            id: spec.id,
            name: spec.name.clone(),
            order,
            delay_secs,
            wait_for_agent,
        });
    }
    planned.sort_by(|a, b| {
        (a.order, a.name.to_lowercase(), a.id).cmp(&(b.order, b.name.to_lowercase(), b.id))
    });
    (planned, skipped)
}

/// What [`run`] starts VMs through: the host agent, or a fake in tests.
pub trait Starter {
    /// Whether the agent is stopping, so nothing more should start.
    fn stopping(&self) -> bool;
    /// Whether the VM runs already, here or in another process.
    fn running(&mut self, id: &Uuid) -> bool;
    /// Starts the VM (resuming it when suspended); its warnings, or why it failed.
    fn start(&mut self, vm: &Planned) -> Result<Vec<String>, String>;
    /// Whether the VM's guest agent answers; `None` when the VM no longer runs.
    fn agent_ready(&mut self, id: &Uuid) -> Option<bool>;
    /// Waits `time`.
    fn sleep(&mut self, time: Duration);
}

/// What happened to one planned VM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    Started {
        name: String,
        warnings: Vec<String>,
        /// When it was asked to wait: whether the guest agent answered in time.
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_ready: Option<bool>,
    },
    AlreadyRunning {
        name: String,
    },
    Failed {
        name: String,
        why: String,
    },
    /// The agent stopped before its turn.
    NotStarted {
        name: String,
    },
}

/// Starts `planned` in order. Stops early, leaving the rest, when the agent stops.
pub fn run(planned: &[Planned], starter: &mut dyn Starter) -> Vec<Outcome> {
    let mut outcomes = Vec::with_capacity(planned.len());
    for vm in planned {
        let name = vm.name.clone();
        if !wait(starter, Duration::from_secs(u64::from(vm.delay_secs))) {
            outcomes.push(Outcome::NotStarted { name });
            continue;
        }
        if starter.running(&vm.id) {
            outcomes.push(Outcome::AlreadyRunning { name });
            continue;
        }
        let warnings = match starter.start(vm) {
            Ok(warnings) => warnings,
            Err(why) => {
                outcomes.push(Outcome::Failed { name, why });
                continue;
            }
        };
        let agent_ready = vm.wait_for_agent.then(|| wait_for_agent(starter, &vm.id));
        outcomes.push(Outcome::Started {
            name,
            warnings,
            agent_ready,
        });
    }
    outcomes
}

/// Waits `time` in ticks; false when the agent began stopping.
fn wait(starter: &mut dyn Starter, time: Duration) -> bool {
    let mut left = time;
    loop {
        if starter.stopping() {
            return false;
        }
        if left.is_zero() {
            return true;
        }
        let step = left.min(TICK);
        starter.sleep(step);
        left = left.saturating_sub(step);
    }
}

/// Waits for the VM's guest agent, up to [`AGENT_WAIT_LIMIT`]; whether it answered.
/// Gives up at once when the VM stops or the agent begins stopping.
fn wait_for_agent(starter: &mut dyn Starter, id: &Uuid) -> bool {
    let mut waited = Duration::ZERO;
    while waited < AGENT_WAIT_LIMIT && !starter.stopping() {
        match starter.agent_ready(id) {
            Some(true) => return true,
            None => return false,
            Some(false) => {}
        }
        // Asking the agent takes a moment of its own; a second between asks is plenty.
        let step = Duration::from_secs(1);
        starter.sleep(step);
        waited += step;
    }
    false
}

#[cfg(test)]
mod tests;
