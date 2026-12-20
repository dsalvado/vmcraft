//! Jobs in the status bar: long commands running in the background (M7.2).
//!
//! The window asks `job.list` how the jobs are going: every half second while one runs,
//! and every few seconds otherwise, so it also sees jobs started elsewhere (the command
//! line, another window). Running jobs show in the status bar with their progress and a
//! Cancel button. A job the window saw running that ends becomes a message for the user;
//! jobs that had ended before the window first looked are left alone.

use std::collections::HashSet;

use serde_json::{Map, Value};

use crate::backend::Backend;

/// How often running jobs are asked about, in seconds.
pub const POLL_RUNNING: f64 = 0.5;
/// How often the window looks for jobs when none runs, in seconds.
pub const POLL_IDLE: f64 = 5.0;
/// The most jobs listed by name in the status bar; the rest are counted.
pub const SHOWN: usize = 3;

/// A job, as the engine last told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRow {
    pub id: u64,
    pub label: String,
    /// `running`, `done`, `failed` or `cancelled`.
    pub state: String,
    pub phase: String,
    pub done: u64,
    pub total: Option<u64>,
}

impl JobRow {
    /// How far the current phase got, in whole percent, when its total is known.
    pub fn percent(&self) -> Option<u64> {
        let total = self.total.filter(|&total| total > 0)?;
        let done = u128::from(self.done.min(total));
        u64::try_from(done * 100 / u128::from(total)).ok()
    }

    /// The status bar's words for it: "Moving Debian: Copying disk0.qcow2, 45%".
    pub fn line(&self) -> String {
        let phase = if self.phase.is_empty() {
            String::new()
        } else {
            format!(": {}", self.phase)
        };
        match self.percent() {
            Some(percent) => format!("{}{phase}, {percent}%", self.label),
            None => format!("{}{phase}", self.label),
        }
    }

    fn from_json(entry: &Value) -> Option<Self> {
        let text = |key: &str| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect::<String>()
        };
        Some(Self {
            id: entry.get("id").and_then(Value::as_u64)?,
            label: text("label"),
            state: text("state"),
            phase: text("phase"),
            done: entry.get("done").and_then(Value::as_u64).unwrap_or(0),
            total: entry.get("total").and_then(Value::as_u64),
        })
    }
}

/// What the window knows of the jobs.
#[derive(Debug, Default)]
pub struct Jobs {
    /// The running jobs, oldest first.
    rows: Vec<JobRow>,
    /// Jobs seen running, or started by this window, whose end hasn't been told yet.
    watched: HashSet<u64>,
    /// When `job.list` was last asked, on egui's clock.
    polled: Option<f64>,
}

impl Jobs {
    /// The running jobs, oldest first.
    pub fn rows(&self) -> &[JobRow] {
        &self.rows
    }

    /// Whether any job runs.
    pub fn active(&self) -> bool {
        !self.rows.is_empty()
    }

    /// Seconds until the next look.
    pub fn every(&self) -> f64 {
        if self.active() {
            POLL_RUNNING
        } else {
            POLL_IDLE
        }
    }

    /// Looks again at the next poll: a command just started a job.
    pub fn look_soon(&mut self) {
        self.polled = None;
    }

    /// Follows job `id`, which this window just started, and looks at it at the next
    /// poll: its end is told even when it ends before that poll sees it running.
    pub fn watch(&mut self, id: u64) {
        self.watched.insert(id);
        self.look_soon();
    }

    /// Asks the engine how the jobs are going, if it's time (`now` on egui's clock);
    /// returns what to tell the user of the jobs that ended.
    pub fn poll(&mut self, backend: &mut dyn Backend, now: f64) -> Vec<String> {
        if self.polled.is_some_and(|at| now - at < self.every()) {
            return Vec::new();
        }
        self.polled = Some(now);
        // An agent that can't be reached says so in the status bar already.
        let Ok(listed) = backend.run("job.list", &Map::new()) else {
            return Vec::new();
        };
        let entries = listed
            .get("jobs")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut notes = Vec::new();
        let mut rows = Vec::new();
        for entry in entries {
            let Some(row) = JobRow::from_json(entry) else {
                continue;
            };
            if row.state == "running" {
                self.watched.insert(row.id);
                rows.push(row);
            } else if self.watched.remove(&row.id) {
                notes.push(ended(&row, entry));
            }
        }
        // A watched job the engine forgot (dismissed elsewhere, or the agent restarted).
        let known: HashSet<u64> = entries
            .iter()
            .filter_map(|entry| entry.get("id").and_then(Value::as_u64))
            .collect();
        self.watched.retain(|id| known.contains(id));
        self.rows = rows;
        notes
    }

    /// Cancels the job `id`; returns what to tell the user when the engine refused.
    pub fn cancel(&mut self, backend: &mut dyn Backend, id: u64) -> Option<String> {
        let mut arguments = Map::new();
        arguments.insert("id".into(), Value::from(id));
        self.look_soon();
        backend
            .run("job.cancel", &arguments)
            .err()
            .map(|error| format!("Couldn't cancel the job: {error}"))
    }
}

/// The message for a job that ended.
fn ended(row: &JobRow, entry: &Value) -> String {
    match row.state.as_str() {
        "done" => {
            let note = entry
                .get("result")
                .and_then(|result| result.get("note"))
                .and_then(Value::as_str);
            match note {
                Some(note) => format!("{} is done. {note}", row.label),
                None => format!("{} is done.", row.label),
            }
        }
        "failed" => {
            let why = entry
                .get("why")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            format!("{} failed: {why}", row.label)
        }
        "cancelled" => format!("{} was cancelled.", row.label),
        other => format!("{} ended ({other}).", row.label),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;
    use serde_json::json;

    /// An engine whose one job has ended already.
    struct Ended;

    impl Backend for Ended {
        fn describe(&mut self) -> Result<Value, String> {
            Ok(json!({}))
        }
        fn run(&mut self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
            Ok(json!({"jobs": [{"id": 7, "label": "Moving Desk", "state": "done"}]}))
        }
        fn place(&self) -> String {
            "this test".into()
        }
    }

    #[test]
    fn a_job_this_window_started_is_told_even_when_it_ends_before_the_first_look() {
        let mut unwatched = Jobs::default();
        assert!(unwatched.poll(&mut Ended, 0.0).is_empty());

        let mut jobs = Jobs::default();
        jobs.watch(7);
        assert_eq!(jobs.poll(&mut Ended, 0.0), ["Moving Desk is done."]);
        // Told once.
        jobs.look_soon();
        assert!(jobs.poll(&mut Ended, 1.0).is_empty());
    }
}
