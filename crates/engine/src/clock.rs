//! The guest's clock after its memory comes back (M4.8). A VM resumed from suspend, or
//! reverted to a snapshot with memory, wakes with the time it had when the memory was
//! saved. The engine then sets the guest's clock to the host's through the guest agent
//! (`guest-set-time`), best effort, on a thread of its own so nothing waits on the
//! guest. [`ClockSync`] says how it went; `vm.status` reports a failure.
//!
//! Each attempt opens a fresh connection (QEMU serves one agent client at a time), and
//! the host's time is read just before the command goes, so a slow connection doesn't
//! leave the guest behind.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use qmp::ga::{GaError, GuestAgent, Timed};
use serde_json::{Value, json};

/// How the attempts are paced.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// Between attempts while the agent doesn't answer.
    pub retry: Duration,
    /// How long to keep trying.
    pub limit: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            retry: Duration::from_secs(2),
            limit: Duration::from_secs(60),
        }
    }
}

/// Where the clock stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Still trying.
    Setting,
    /// The guest's clock is the host's.
    Set,
    /// It couldn't be set, and why.
    Failed(String),
}

/// A clock being set, shared with its thread.
#[derive(Debug, Clone)]
pub struct ClockSync(Arc<Mutex<State>>);

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ClockSync {
    /// Starts setting the guest's clock on a thread of its own. It stops early once
    /// `alive` says the VM is gone.
    pub fn start<S, C, A>(connect: C, alive: A, pace: Pace) -> Self
    where
        S: Timed,
        C: Fn() -> Result<GuestAgent<S>, GaError> + Send + 'static,
        A: Fn() -> bool + Send + 'static,
    {
        let shared = Arc::new(Mutex::new(State::Setting));
        let state = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("clock".into())
            .spawn(move || {
                let end = set_clock(&connect, &alive, pace);
                *lock(&state) = end;
            });
        if let Err(e) = spawned {
            *lock(&shared) = State::Failed(format!("couldn't start a thread: {e}"));
        }
        Self(shared)
    }

    pub fn state(&self) -> State {
        lock(&self.0).clone()
    }

    /// For `vm.status`: `{"state": "setting" | "set" | "failed", "why"}`.
    pub fn to_json(&self) -> Value {
        match self.state() {
            State::Setting => json!({"state": "setting"}),
            State::Set => json!({"state": "set"}),
            State::Failed(why) => json!({"state": "failed", "why": format!(
                "The guest's clock wasn't set after its memory was restored, so it may be behind: {why}."
            )}),
        }
    }
}

/// The host's time in nanoseconds since 1970, as `guest-set-time` takes it.
fn now_ns() -> Option<i64> {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(since.as_nanos()).ok()
}

fn set_clock<S, C, A>(connect: &C, alive: &A, pace: Pace) -> State
where
    S: Timed,
    C: Fn() -> Result<GuestAgent<S>, GaError>,
    A: Fn() -> bool,
{
    let end = Instant::now() + pace.limit;
    loop {
        let tried = connect().and_then(|mut agent| {
            let time = now_ns()
                .ok_or_else(|| GaError::Protocol("the host's clock is before 1970".into()))?;
            agent.execute("guest-set-time", &json!({"time": time}))
        });
        match tried {
            Ok(_) => return State::Set,
            // The agent answered and refused: trying again won't help.
            Err(GaError::Command { desc, .. }) => {
                let desc: String = desc.chars().filter(|c| !c.is_control()).take(300).collect();
                return State::Failed(format!("the guest agent refused: {desc}"));
            }
            Err(_) if !alive() => {
                return State::Failed("the VM stopped".into());
            }
            Err(error) => {
                if Instant::now() + pace.retry > end {
                    return State::Failed(format!("{error}"));
                }
                std::thread::sleep(pace.retry);
            }
        }
    }
}

#[cfg(test)]
mod tests;
