//! Where the interface's commands run.
//!
//! The interface never runs the engine itself: it sends every action through a [`Backend`].
//! The desktop app's backend is the host agent (or an engine in its own process when no
//! agent runs); the web build's will be the host agent's REST API. This module knows
//! nothing of the engine, so it builds for the web.

use serde_json::{Map, Value};

/// Runs the engine's commands for the interface.
pub trait Backend {
    /// Every command the backend offers, in the form of the engine registry's `describe`.
    fn describe(&mut self) -> Result<Value, String>;

    /// Runs command `id` with `arguments`, returning its result or a message for the user.
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String>;

    /// Where the commands run, for the status bar: "Host agent", "This app".
    fn place(&self) -> String;
}

/// A backend with no commands, for the interface's tests and a host it can't reach.
#[derive(Debug, Default)]
pub struct Offline;

impl Backend for Offline {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(Value::Array(Vec::new()))
    }

    fn run(&mut self, _id: &str, _arguments: &Map<String, Value>) -> Result<Value, String> {
        Err("No backend is connected.".into())
    }

    fn place(&self) -> String {
        "Not connected".into()
    }
}
