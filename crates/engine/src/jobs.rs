//! Jobs: long commands (moves, imports, OVA export and import) that run in the
//! background (M7.2).
//!
//! A job command checks its arguments under the engine as any command does, then hands
//! its work to [`Jobs::start`] and returns at once with the job's id. The work runs on a
//! thread of its own, without the engine, so other commands go on meanwhile; it reports
//! a phase and how far it got through a [`Ticket`], and stops when the ticket says it was
//! cancelled. When it needs the engine at the end (to add a VM to the library, say), it
//! returns a [`Finish`] step, which runs under the engine the next time the engine is
//! used ([`crate::Engine::settle_jobs`], called before each command and by the host
//! agent's reaper).
//!
//! While a job runs on a VM, commands that would change that VM are refused
//! ([`Jobs::busy`]); commands that only read it still work. Finished jobs are kept until
//! dismissed (`job.dismiss`), at most [`KEEP_FINISHED`] of them, so a window that
//! wasn't open can still tell the user how a job ended.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Finished jobs kept for front ends to report; older ones are forgotten.
pub const KEEP_FINISHED: usize = 32;
/// Jobs running at once; more are refused.
pub const MAX_RUNNING: usize = 8;

/// What a job's work does under the engine when it is through.
pub type Finish = Box<dyn FnOnce(&mut crate::Engine) -> Result<Value, String> + Send>;

/// What a job's work ends with.
pub enum Outcome {
    /// Done; this is its result.
    Done(Value),
    /// Done, but the last step needs the engine.
    Finish(Finish),
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Done(value) => f.debug_tuple("Done").field(value).finish(),
            Self::Finish(_) => f.write_str("Finish(..)"),
        }
    }
}

/// A job's work: runs on its own thread, told how to report through the ticket.
pub type Work = Box<dyn FnOnce(&Ticket) -> Result<Outcome, String> + Send>;

/// Where a job is.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Running {
        /// What it is doing now, such as "Copying disk0.qcow2".
        phase: String,
        done: u64,
        /// The amount `done` counts towards, when known.
        total: Option<u64>,
    },
    /// The work is through; its last step waits for the engine.
    Finishing,
    Done(Value),
    Failed(String),
    Cancelled,
}

impl State {
    pub fn finished(&self) -> bool {
        matches!(self, Self::Done(_) | Self::Failed(_) | Self::Cancelled)
    }
}

/// One job.
pub struct Job {
    id: u64,
    /// The command that started it, such as `vm.move`.
    command: String,
    /// What it does, for people: "Moving Debian".
    label: String,
    /// The VM bundle it works on, canonical, if any.
    bundle: Option<PathBuf>,
    state: Mutex<State>,
    cancel: AtomicBool,
    /// The work's last step, waiting for the engine.
    finish: Mutex<Option<Finish>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Job")
            .field("id", &self.id)
            .field("command", &self.command)
            .field("label", &self.label)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Job {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn bundle(&self) -> Option<&Path> {
        self.bundle.as_deref()
    }

    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    /// Asks the work to stop. It stops at its next check of the ticket, cleaning up what
    /// it made; the job is cancelled from now on, whatever the work still does.
    pub fn cancel(&self) {
        let mut state = lock(&self.state);
        let mut finish = lock(&self.finish);
        // A last step already running under the engine is let finish: it is short, and
        // what it did would otherwise be reported as not done.
        if state.finished() || (*state == State::Finishing && finish.is_none()) {
            return;
        }
        self.cancel.store(true, Ordering::SeqCst);
        *state = State::Cancelled;
        log::info!("job {} cancelled: {}", self.id, self.label);
        // A last step not taken yet never runs.
        finish.take();
    }

    /// Whether the work's thread has ended.
    fn idle(&self) -> bool {
        lock(&self.thread)
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
    }

    pub(crate) fn set(&self, next: State) {
        let mut state = lock(&self.state);
        // A cancelled job stays cancelled, whatever its thread was doing.
        if *state != State::Cancelled {
            match &next {
                State::Done(_) => log::info!("job {} done: {}", self.id, self.label),
                State::Failed(why) => {
                    log::warn!("job {} failed: {}: {why}", self.id, self.label);
                    crate::problems::note(&self.label, why);
                }
                _ => {}
            }
            *state = next;
        }
    }

    pub fn to_json(&self) -> Value {
        let mut report = json!({
            "id": self.id,
            "command": self.command,
            "label": self.label,
            "bundle": self.bundle,
        });
        let fields = match self.state() {
            State::Running { phase, done, total } => json!({
                "state": "running", "phase": phase, "done": done, "total": total
            }),
            State::Finishing => json!({"state": "running", "phase": "Finishing"}),
            State::Done(result) => json!({"state": "done", "result": result}),
            State::Failed(why) => match crate::problems::explained(&why) {
                Some(problem) => json!({"state": "failed", "why": why, "problem": problem}),
                None => json!({"state": "failed", "why": why}),
            },
            State::Cancelled => json!({"state": "cancelled"}),
        };
        if let (Some(report), Some(fields)) = (report.as_object_mut(), fields.as_object()) {
            report.extend(fields.clone());
        }
        report
    }
}

/// What a job's work reports through.
#[derive(Debug)]
pub struct Ticket {
    job: Arc<Job>,
}

impl Ticket {
    /// Whether the job was cancelled: the work should clean up and return.
    pub fn cancelled(&self) -> bool {
        self.job.cancel.load(Ordering::SeqCst)
    }

    /// Starts a new phase, with `total` to count towards if known.
    pub fn phase(&self, phase: impl Into<String>, total: Option<u64>) {
        self.job.set(State::Running {
            phase: phase.into(),
            done: 0,
            total,
        });
    }

    /// How far the current phase got. Returns `false` once the job is cancelled, so it
    /// can be the progress callback of [`package::write`] and the like.
    pub fn progress(&self, done: u64) -> bool {
        let mut state = lock(&self.job.state);
        if let State::Running { done: at, .. } = &mut *state {
            *at = done;
        }
        !self.cancelled()
    }
}

/// Every job: those running, and the latest finished ones.
#[derive(Debug, Clone, Default)]
pub struct Jobs {
    all: Arc<Mutex<Vec<Arc<Job>>>>,
    next: Arc<AtomicU64>,
}

impl Jobs {
    /// Starts `work` as a job of `command`, labelled `label` for people, on the VM at
    /// `bundle` if any. Refused when that VM already has a job running, or when
    /// [`MAX_RUNNING`] jobs run.
    pub fn start(
        &self,
        command: &str,
        label: impl Into<String>,
        bundle: Option<&Path>,
        work: Work,
    ) -> Result<Arc<Job>, String> {
        let bundle = bundle.map(canonical);
        let mut all = lock(&self.all);
        if let Some(bundle) = &bundle
            && let Some(busy) = all
                .iter()
                .find(|job| !job.state().finished() && job.bundle.as_ref() == Some(bundle))
        {
            return Err(format!("{} is still running on this VM.", busy.label));
        }
        if all.iter().filter(|job| !job.state().finished()).count() >= MAX_RUNNING {
            return Err(format!(
                "{MAX_RUNNING} jobs are running already; wait for one to finish."
            ));
        }
        let job = Arc::new(Job {
            id: self.next.fetch_add(1, Ordering::SeqCst) + 1,
            command: command.chars().take(100).collect(),
            label: label.into(),
            bundle,
            state: Mutex::new(State::Running {
                phase: "Starting".into(),
                done: 0,
                total: None,
            }),
            cancel: AtomicBool::new(false),
            finish: Mutex::new(None),
            thread: Mutex::new(None),
        });
        log::info!("job {} started: {} ({})", job.id, job.label, job.command);
        all.push(Arc::clone(&job));
        forget_old(&mut all);
        drop(all);

        let ticket = Ticket {
            job: Arc::clone(&job),
        };
        let spawned = std::thread::Builder::new()
            .name("job".into())
            .spawn(move || {
                let job = Arc::clone(&ticket.job);
                match work(&ticket) {
                    _ if ticket.cancelled() => {}
                    Ok(Outcome::Done(result)) => job.set(State::Done(result)),
                    Ok(Outcome::Finish(finish)) => {
                        // Under the state's lock, so a cancel can't slip in between.
                        let mut state = lock(&job.state);
                        if *state != State::Cancelled {
                            *lock(&job.finish) = Some(finish);
                            *state = State::Finishing;
                        }
                    }
                    Err(why) => job.set(State::Failed(why)),
                }
            });
        match spawned {
            Ok(handle) => *lock(&job.thread) = Some(handle),
            Err(e) => job.set(State::Failed(format!("couldn't start a thread: {e}"))),
        }
        Ok(job)
    }

    /// The job with `id`.
    pub fn get(&self, id: u64) -> Option<Arc<Job>> {
        lock(&self.all).iter().find(|job| job.id == id).cloned()
    }

    /// Every job, oldest first.
    pub fn all(&self) -> Vec<Arc<Job>> {
        lock(&self.all).clone()
    }

    /// The job running on the VM at `bundle`, if any.
    pub fn busy(&self, bundle: &Path) -> Option<Arc<Job>> {
        let bundle = canonical(bundle);
        lock(&self.all)
            .iter()
            .find(|job| !job.state().finished() && job.bundle.as_ref() == Some(&bundle))
            .cloned()
    }

    /// Forgets a finished job. Refused while it runs.
    pub fn dismiss(&self, id: u64) -> Result<(), String> {
        let mut all = lock(&self.all);
        let at = all
            .iter()
            .position(|job| job.id == id)
            .ok_or_else(|| format!("there is no job {id}"))?;
        if all.get(at).is_some_and(|job| !job.state().finished()) {
            return Err("the job is still running; cancel it first".into());
        }
        all.remove(at);
        Ok(())
    }

    /// Takes the last steps waiting for the engine, with their jobs.
    pub(crate) fn take_finishes(&self) -> Vec<(Arc<Job>, Finish)> {
        lock(&self.all)
            .iter()
            .filter_map(|job| {
                let finish = lock(&job.finish).take()?;
                Some((Arc::clone(job), finish))
            })
            .collect()
    }

    /// Cancels every job and waits up to `grace` for their work to stop, so nothing is
    /// left half written when the agent or app quits.
    pub fn cancel_all(&self, grace: Duration) {
        let all = self.all();
        for job in &all {
            job.cancel();
        }
        let until = Instant::now() + grace;
        while Instant::now() < until && !all.iter().all(|job| job.idle()) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether every job's work has ended. For tests.
    pub fn idle(&self) -> bool {
        self.all().iter().all(|job| job.idle())
    }
}

/// Drops the oldest finished jobs beyond [`KEEP_FINISHED`].
fn forget_old(all: &mut Vec<Arc<Job>>) {
    let mut finished = all.iter().filter(|job| job.state().finished()).count();
    all.retain(|job| {
        if finished > KEEP_FINISHED && job.state().finished() {
            finished -= 1;
            false
        } else {
            true
        }
    });
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests;
