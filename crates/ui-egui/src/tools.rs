//! The summary page's Guest tools panel: what `vm.tools` says, read into a badge, the
//! action it offers (Install or Update Guest Tools) and an install's progress.

use serde_json::Value;

/// The longest text kept from a report.
const MAX_TEXT: usize = 2000;

/// An install the engine is following.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    /// `running`, `done`, `agent-restarted` or `failed`.
    pub state: String,
    /// What to tell the user.
    pub text: String,
}

/// What `vm.tools` said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// `missing`, `outdated`, `installed` or `unknown`.
    pub state: String,
    pub why: Option<String>,
    pub install: Option<Install>,
    /// Virtio devices: `offered` once the drivers are in, `pending` once chosen.
    pub virtio: Option<String>,
}

/// What the panel says when it offers virtio devices.
pub const VIRTIO_OFFER: &str = "The virtio drivers are in: the VM can have a virtio display, which resizes with the window, and a faster virtio network adapter, from its next start.";
/// What it says once they are chosen.
pub const VIRTIO_PENDING: &str = "Virtio devices from the next start: shut the VM down and start it again (a suspended VM resumes with the devices it has).";

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|t| t.chars().take(MAX_TEXT).collect())
}

/// Reads a `vm.tools` reply.
pub fn read(value: &Value) -> Report {
    let install = value.get("install").map(|install| {
        let state = text(install, "state").unwrap_or_default();
        let why = text(install, "why").unwrap_or_default();
        let text = match state.as_str() {
            "running" => "Installing the guest tools in the guest…".to_owned(),
            "done" if install.get("restart_needed").and_then(Value::as_bool) == Some(true) => {
                "The guest tools are installed: restart the guest to finish.".to_owned()
            }
            "done" => "The guest tools are installed.".to_owned(),
            _ => why,
        };
        Install { state, text }
    });
    Report {
        state: text(value, "state").unwrap_or_else(|| "unknown".into()),
        why: text(value, "why"),
        install,
        virtio: text(value, "virtio_devices"),
    }
}

impl Report {
    /// The badge: "Guest tools: installed".
    pub fn badge(&self) -> String {
        let state = match self.state.as_str() {
            "missing" => "not installed",
            "outdated" => "out of date",
            "installed" => "installed",
            _ => "unknown",
        };
        format!("Guest tools: {state}")
    }

    /// Whether an install is running.
    pub fn installing(&self) -> bool {
        self.install
            .as_ref()
            .is_some_and(|install| install.state == "running")
    }

    /// The button the panel offers, if any: none while installing, when installed, or
    /// when it can't be told (the VM isn't running).
    pub fn action(&self) -> Option<&'static str> {
        if self.installing() {
            return None;
        }
        match self.state.as_str() {
            "missing" => Some("Install Guest Tools"),
            "outdated" => Some("Update Guest Tools"),
            _ => None,
        }
    }

    /// Whether the panel should read the report again soon: an install runs, or the
    /// tools aren't seen yet (the guest may still be starting its agent).
    pub fn watch(&self) -> bool {
        self.installing() || matches!(self.state.as_str(), "missing" | "unknown")
    }
}

/// What to tell the user after `vm.install-tools`.
pub fn started(reply: &Value) -> String {
    match text(reply, "install").as_deref() {
        Some("started") => "Installing the guest tools in the guest…".into(),
        _ => format!(
            "The guest tools disk is in the VM. {}",
            text(reply, "instructions").unwrap_or_default()
        ),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use serde_json::json;

    #[test]
    fn reports_become_a_badge_an_action_and_progress() {
        let missing = read(&json!({"state": "missing", "why": "No agent."}));
        assert_eq!(missing.badge(), "Guest tools: not installed");
        assert_eq!(missing.action(), Some("Install Guest Tools"));
        assert!(missing.watch());

        let outdated = read(&json!({"state": "outdated"}));
        assert_eq!(outdated.action(), Some("Update Guest Tools"));
        assert!(!outdated.watch());

        let installed = read(&json!({"state": "installed"}));
        assert_eq!(installed.badge(), "Guest tools: installed");
        assert_eq!(installed.action(), None);

        let running = read(&json!({"state": "missing", "install": {"state": "running"}}));
        assert!(running.installing());
        assert_eq!(running.action(), None, "no second install");
        assert!(running.watch());

        let restart = read(
            &json!({"state": "installed", "install": {"state": "done", "restart_needed": true}}),
        );
        assert!(restart.install.unwrap().text.contains("restart"));
        let failed =
            read(&json!({"state": "missing", "install": {"state": "failed", "why": "No disk."}}));
        assert_eq!(failed.install.as_ref().unwrap().text, "No disk.");
        assert_eq!(failed.action(), Some("Install Guest Tools"), "try again");

        let odd = read(&json!({"state": 7, "why": "x".repeat(5000)}));
        assert_eq!(odd.badge(), "Guest tools: unknown");
        assert_eq!(odd.why.unwrap().len(), MAX_TEXT);
    }

    #[test]
    fn virtio_devices_are_read() {
        let offered = read(&json!({"state": "installed", "virtio_devices": "offered"}));
        assert_eq!(offered.virtio.as_deref(), Some("offered"));
        assert_eq!(read(&json!({"state": "installed"})).virtio, None);
    }

    #[test]
    fn starting_says_what_happens_next() {
        assert!(started(&json!({"install": "started"})).contains("Installing"));
        let by_hand = started(&json!({"install": "by-hand", "instructions": "Run it."}));
        assert!(by_hand.ends_with("Run it."), "{by_hand}");
    }
}
