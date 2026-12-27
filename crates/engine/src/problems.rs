//! Raw errors no rule knows yet (M9.4).
//!
//! When a command or a job fails with a message that looks like a raw error from
//! outside (QEMU, QMP, the system) and [`vm_core::problems`] has no rule for it, the
//! engine logs it and counts it here, in this process only: nothing leaves the
//! computer. The counts show what the table of plain words still lacks.
//!
//! The real tests set `VMCRAFT_TEST_UNMAPPED` to a file: each unmapped message is
//! added to it as a line, and the test run fails when the file isn't empty.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Mutex, PoisonError};

use vm_core::problems;

/// The setting naming the file the real tests collect unmapped errors in.
pub const TEST_FILE: &str = "VMCRAFT_TEST_UNMAPPED";

/// How much of a message is kept as its key.
const KEY_CHARS: usize = 160;
/// How many different messages are counted; the rest add to the total only.
const MAX_KEYS: usize = 200;

#[derive(Default)]
struct Counts {
    total: u64,
    by_message: BTreeMap<String, u64>,
}

static COUNTS: Mutex<Counts> = Mutex::new(Counts {
    total: 0,
    by_message: BTreeMap::new(),
});

/// Logs and counts `message` when it is a raw error no rule knows; `from` says what
/// failed (a command id or a job's label). Returns whether it was unmapped.
pub fn note(from: &str, message: &str) -> bool {
    if !problems::unmapped(message) {
        return false;
    }
    let key: String = message
        .chars()
        .take(KEY_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    {
        let mut counts = COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
        counts.total = counts.total.saturating_add(1);
        let known = counts.by_message.contains_key(&key);
        if known || counts.by_message.len() < MAX_KEYS {
            let count = counts.by_message.entry(key.clone()).or_default();
            *count = count.saturating_add(1);
        }
    }
    log::warn!("unmapped error from {from}: {key}");
    if let Some(file) = std::env::var_os(TEST_FILE) {
        let line = format!("{from}: {key}\n");
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .and_then(|mut f| f.write_all(line.as_bytes()));
        if let Err(e) = written {
            log::warn!("couldn't add to the unmapped errors' file: {e}");
        }
    }
    true
}

/// The plain explanation of `message` as JSON, for the API's error replies and
/// failed jobs: `{code, what, why, todo, fix: {command, label}, help}`, where `help` is
/// the user guide's section on it.
pub fn explained(message: &str) -> Option<serde_json::Value> {
    problems::explain(message).map(|p| {
        serde_json::json!({
            "code": p.code,
            "what": p.what,
            "why": p.why,
            "todo": p.todo,
            "fix": p.fix.map(|f| serde_json::json!({"command": f.command, "label": f.label})),
            "help": p.help(),
        })
    })
}

/// The unmapped errors seen by this process: the total and each message's count,
/// most frequent first.
pub fn counts() -> (u64, Vec<(String, u64)>) {
    let counts = COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut list: Vec<(String, u64)> = counts
        .by_message
        .iter()
        .map(|(message, count)| (message.clone(), *count))
        .collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    (counts.total, list)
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

    #[test]
    fn only_raw_errors_no_rule_knows_are_counted() {
        let before = counts().0;
        assert!(!note("vm.power-on", "the VM is already running"));
        assert!(!note("vm.power-on", "QEMU did not answer in time"));
        let odd = "QEMU refused device_add: Bus 'pcie.9' not found (GenericError)";
        assert!(note("vm.usb-connect", odd));
        assert!(note("vm.usb-connect", odd));
        let (total, list) = counts();
        assert!(total >= before + 2);
        assert!(list.iter().any(|(m, n)| m == odd && *n >= 2));
    }
}
