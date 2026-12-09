//! Files dropped on a console, on their way into the guest.
//!
//! Each dropped file goes to the engine as `vm.drop-file`, which copies it on a thread
//! of its own through the guest agent. The window keeps a row per copy and asks
//! `vm.transfers` how far they got, every half second while any is unfinished; a copy
//! that finishes or fails becomes a message for the user.

use std::path::PathBuf;

use serde_json::{Map, Value};

use crate::backend::Backend;

/// How often unfinished copies are asked about, in seconds.
pub const POLL_EVERY: f64 = 0.5;

/// One copy into a guest, as the engine last told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCopy {
    pub bundle: String,
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub done: u64,
    /// `waiting`, `copying`, `done` or `failed`.
    pub state: String,
}

impl FileCopy {
    /// How much of the file is in the guest, in whole percent.
    pub fn percent(&self) -> u64 {
        if self.size == 0 {
            return 100;
        }
        let done = u128::from(self.done.min(self.size));
        u64::try_from(done * 100 / u128::from(self.size)).unwrap_or(100)
    }
}

/// The copies the window started and hasn't heard the end of.
#[derive(Debug, Default)]
pub struct Copies {
    rows: Vec<FileCopy>,
    /// When the engine was last asked, on egui's clock.
    polled: Option<f64>,
}

fn arguments(bundle: &str) -> Map<String, Value> {
    let mut arguments = Map::new();
    arguments.insert("bundle".into(), Value::String(bundle.to_owned()));
    arguments
}

impl Copies {
    /// The copies not finished yet, oldest first.
    pub fn rows(&self) -> &[FileCopy] {
        &self.rows
    }

    /// Whether any copy is unfinished.
    pub fn active(&self) -> bool {
        !self.rows.is_empty()
    }

    /// Starts copying `files` into the VM at `bundle`; returns what to tell the user.
    pub fn start(
        &mut self,
        backend: &mut dyn Backend,
        bundle: &str,
        files: Vec<PathBuf>,
    ) -> Vec<String> {
        let mut notes = Vec::new();
        for file in files {
            let mut arguments = arguments(bundle);
            arguments.insert(
                "file".into(),
                Value::String(file.to_string_lossy().into_owned()),
            );
            let name = file
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            match backend.run("vm.drop-file", &arguments) {
                Ok(started) => {
                    let Some(id) = started.get("id").and_then(Value::as_u64) else {
                        notes.push(format!("Couldn't copy {name}: the engine gave no copy."));
                        continue;
                    };
                    let text = |key: &str| started.get(key).and_then(Value::as_str);
                    self.rows.push(FileCopy {
                        bundle: bundle.to_owned(),
                        id,
                        name: text("name").map_or(name, str::to_owned),
                        size: started.get("size").and_then(Value::as_u64).unwrap_or(0),
                        done: 0,
                        state: "waiting".into(),
                    });
                    // Ask soon: a small file may be done by the next poll.
                    self.polled = None;
                }
                Err(error) => notes.push(format!("Couldn't copy {name} into the guest: {error}")),
            }
        }
        notes
    }

    /// Asks the engine how the copies are going, if it's time (`now` on egui's clock);
    /// returns what to tell the user of the copies that ended.
    pub fn poll(&mut self, backend: &mut dyn Backend, now: f64) -> Vec<String> {
        if self.rows.is_empty() || self.polled.is_some_and(|at| now - at < POLL_EVERY) {
            return Vec::new();
        }
        self.polled = Some(now);
        let mut bundles: Vec<String> = self.rows.iter().map(|row| row.bundle.clone()).collect();
        bundles.sort();
        bundles.dedup();
        let mut notes = Vec::new();
        for bundle in bundles {
            let told = backend.run("vm.transfers", &arguments(&bundle));
            let listed = told
                .as_ref()
                .ok()
                .and_then(|told| told.get("transfers"))
                .and_then(Value::as_array);
            for row in self.rows.iter_mut().filter(|row| row.bundle == bundle) {
                let Some(listed) = listed else {
                    let why = told.as_ref().err().cloned().unwrap_or_default();
                    notes.push(format!("Copying {} stopped: {why}", row.name));
                    row.state = "failed".into();
                    continue;
                };
                let Some(entry) = listed
                    .iter()
                    .find(|entry| entry.get("id").and_then(Value::as_u64) == Some(row.id))
                else {
                    notes.push(format!(
                        "Copying {} stopped: the engine no longer knows of it.",
                        row.name
                    ));
                    row.state = "failed".into();
                    continue;
                };
                let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default();
                row.done = entry
                    .get("done")
                    .and_then(Value::as_u64)
                    .unwrap_or(row.done);
                row.state = text("state").to_owned();
                match row.state.as_str() {
                    "done" => notes.push(format!(
                        "Copied {} to {} in the guest.",
                        row.name,
                        text("guest_path")
                    )),
                    "failed" => notes.push(text("error").to_owned()),
                    _ => {}
                }
            }
        }
        self.rows
            .retain(|row| row.state == "waiting" || row.state == "copying");
        notes
    }

    /// What the copies into the VM at `bundle` are doing, for a line over its console.
    pub fn progress(&self, bundle: &str) -> Option<String> {
        let rows: Vec<&FileCopy> = self
            .rows
            .iter()
            .filter(|row| row.bundle == bundle)
            .collect();
        let copying = rows.iter().find(|row| row.state == "copying");
        let waiting = rows.iter().filter(|row| row.state == "waiting").count();
        match (copying, waiting) {
            (None, 0) => None,
            (None, 1) => Some("1 file waiting to be copied into the guest".into()),
            (None, n) => Some(format!("{n} files waiting to be copied into the guest")),
            (Some(row), 0) => Some(format!(
                "Copying {} into the guest: {}%",
                row.name,
                row.percent()
            )),
            (Some(row), n) => Some(format!(
                "Copying {} into the guest: {}% ({n} more waiting)",
                row.name,
                row.percent()
            )),
        }
    }

    /// Stops every unfinished copy into the VM at `bundle`; returns what to tell the
    /// user when the engine refused.
    pub fn cancel(&mut self, backend: &mut dyn Backend, bundle: &str) -> Vec<String> {
        let mut notes = Vec::new();
        for row in self.rows.iter().filter(|row| row.bundle == bundle) {
            let mut arguments = arguments(bundle);
            arguments.insert("id".into(), Value::from(row.id));
            if let Err(error) = backend.run("vm.cancel-transfer", &arguments) {
                notes.push(error);
            }
        }
        self.polled = None;
        notes
    }
}
