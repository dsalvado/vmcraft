//! Installing the guest tools through the guest agent (`vm.install-tools`, M4.5).
//!
//! With the tools disk in the tools drive, the installer runs in the guest through
//! `guest-exec` and is followed with `guest-exec-status` on a thread of its own, so no
//! command waits on the guest ([`Installs`]). Windows guests run
//! `virtio-win-guest-tools.exe /install /quiet /norestart` from whichever drive holds
//! it; Linux and BSD guests mount the disk by its label, copy `install.sh` out, and run
//! it (under `systemd-run` where there is systemd, so the agent restarting can't stop it).
//!
//! The installers update the guest agent itself, so the agent may go away mid-run: the
//! follower then waits for it to come back and reports that it restarted, and
//! `vm.tools` reads what is in place afresh. Everything from the guest is hostile: exit
//! codes are numbers or nothing, and only a short, cleaned tail of the output is kept.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use qmp::ga::{GaError, GuestAgent, Timed};
use serde_json::{Value, json};
use uuid::Uuid;

/// The longest tail of the installer's output kept, in characters.
const MAX_OUTPUT: usize = 1500;

/// Exit codes of the Linux and BSD wrapper, before `install.sh` runs.
const NO_DISK: i64 = 91;
const NO_MOUNT: i64 = 92;
const NO_COPY: i64 = 93;
/// Exit code of the Windows command when no drive holds the installer.
const NO_INSTALLER: i64 = 94;
/// Windows Installer's "done, restart to finish" codes.
const RESTART_CODES: &[i64] = &[3010, 1641];

/// How a follower paces itself; tests make it quick.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// Between `guest-exec-status` calls.
    pub poll: Duration,
    /// The longest an install may run.
    pub limit: Duration,
    /// How long to wait for the agent to come back after it went away.
    pub reconnect: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(1),
            limit: Duration::from_secs(30 * 60),
            reconnect: Duration::from_secs(3 * 60),
        }
    }
}

/// What to run in the guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub path: String,
    pub args: Vec<String>,
    pub windows: bool,
}

/// The installer for a Windows guest: virtio-win's, from the first drive that has it.
pub fn windows_plan() -> Plan {
    let installer = crate::guest_tools::INSTALLER;
    let script = format!(
        "$d = Get-PSDrive -PSProvider FileSystem | Where-Object {{ Test-Path -LiteralPath ($_.Root + '{installer}') }} | Select-Object -First 1; \
         if (-not $d) {{ exit {NO_INSTALLER} }}; \
         $p = Start-Process -FilePath ($d.Root + '{installer}') -ArgumentList '/install','/quiet','/norestart' -Wait -PassThru; \
         exit $p.ExitCode"
    );
    Plan {
        path: "powershell.exe".into(),
        args: vec![
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-ExecutionPolicy".into(),
            "Bypass".into(),
            "-Command".into(),
            script,
        ],
        windows: true,
    }
}

/// The installer for a Linux or BSD guest: mount the tools disk by its label (Linux's
/// `/dev/disk/by-label`, FreeBSD's `/dev/iso9660`), copy `install.sh` out so the disk
/// can be let go, and run it.
pub fn unix_plan() -> Plan {
    unix_plan_waiting(DISK_WAIT)
}

/// How long the wrapper waits, in seconds, for the guest to name the disk just put in:
/// udev makes the label's link a few seconds after the medium appears.
const DISK_WAIT: u32 = 15;

/// [`unix_plan`], waiting `wait` seconds at most for the disk.
fn unix_plan_waiting(wait: u32) -> Plan {
    let label = crate::guest_tools::unix_tools_label();
    let name = vm_core::branding::DIR_NAME;
    let script = format!(
        "n=0; while :; do dev=/dev/disk/by-label/{label}; [ -e \"$dev\" ] || dev=/dev/iso9660/{label}; \
         [ -e \"$dev\" ] && break; [ $n -ge {wait} ] && exit {NO_DISK}; n=$((n+1)); sleep 1; done; \
         d=$(mktemp -d) || exit {NO_MOUNT}; \
         mount -o ro \"$dev\" \"$d\" 2>/dev/null || mount -t cd9660 -o ro \"$dev\" \"$d\" || {{ rmdir \"$d\"; exit {NO_MOUNT}; }}; \
         cp \"$d/install.sh\" /var/tmp/{name}-tools-install.sh; s=$?; umount \"$d\"; rmdir \"$d\"; \
         [ $s = 0 ] || exit {NO_COPY}; \
         if command -v systemd-run >/dev/null 2>&1 && [ -d /run/systemd/system ]; then \
         exec systemd-run --wait --collect --quiet --unit={name}-tools-install sh /var/tmp/{name}-tools-install.sh; fi; \
         exec sh /var/tmp/{name}-tools-install.sh"
    );
    Plan {
        path: "/bin/sh".into(),
        args: vec!["-c".into(), script],
        windows: false,
    }
}

/// Where an install is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Running,
    /// Finished well; `true` when the guest must restart to finish.
    Done(bool),
    /// The guest agent went away and came back: the installer replaced it.
    AgentRestarted,
    Failed(String),
}

/// One install, as the follower updates it.
#[derive(Debug)]
pub struct Install {
    state: Mutex<State>,
    /// The tail of the installer's output.
    output: Mutex<String>,
    /// Whether `vm.tools` has seen it finish.
    noticed: AtomicBool,
}

impl Install {
    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    fn set(&self, state: State, output: String) {
        *lock(&self.output) = output;
        *lock(&self.state) = state;
    }

    pub fn finished(&self) -> bool {
        self.state() != State::Running
    }

    /// `true` once, the first time it is asked after the install finished: what the
    /// guest has in place must then be read again.
    pub fn newly_finished(&self) -> bool {
        self.finished() && !self.noticed.swap(true, Ordering::SeqCst)
    }

    pub fn to_json(&self) -> Value {
        let output = lock(&self.output).clone();
        let output = (!output.is_empty()).then_some(output);
        match self.state() {
            State::Running => json!({"state": "running"}),
            State::Done(restart) => {
                json!({"state": "done", "restart_needed": restart, "output": output})
            }
            State::AgentRestarted => json!({"state": "agent-restarted",
                "why": "The guest agent restarted while the tools were installed (the installer updates it); what is in place is read again.",
                "output": output}),
            State::Failed(why) => json!({"state": "failed", "why": why, "output": output}),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The engine's installs: each VM's latest.
#[derive(Debug, Clone, Default)]
pub struct Installs(Arc<Mutex<HashMap<Uuid, Arc<Install>>>>);

impl Installs {
    /// The VM's latest install, if any.
    pub fn of(&self, vm: &Uuid) -> Option<Arc<Install>> {
        lock(&self.0).get(vm).cloned()
    }

    /// Forgets the VM's install (it stopped).
    pub fn forget(&self, vm: &Uuid) {
        lock(&self.0).remove(vm);
    }

    /// Starts `plan` in the VM on a thread of its own; refused while one runs there.
    pub fn start<S, C>(
        &self,
        vm: Uuid,
        plan: Plan,
        connect: C,
        pace: Pace,
    ) -> Result<Arc<Install>, String>
    where
        S: Timed + 'static,
        C: Fn() -> Result<GuestAgent<S>, GaError> + Send + 'static,
    {
        let mut installs = lock(&self.0);
        if installs.get(&vm).is_some_and(|install| !install.finished()) {
            return Err("The guest tools are already being installed in this VM.".into());
        }
        let install = Arc::new(Install {
            state: Mutex::new(State::Running),
            output: Mutex::new(String::new()),
            noticed: AtomicBool::new(false),
        });
        installs.insert(vm, Arc::clone(&install));
        drop(installs);
        let follower = Arc::clone(&install);
        std::thread::Builder::new()
            .name("tools-install".into())
            .spawn(move || {
                let (state, output) = follow(&connect, &plan, pace);
                follower.set(state, output);
            })
            .map_err(|e| format!("can't start the install: {e}"))?;
        Ok(install)
    }
}

/// The last [`MAX_OUTPUT`] characters of the base64 output in `status[key]`, cleaned.
fn output_tail(status: &Value, key: &str) -> String {
    let Some(encoded) = status.get(key).and_then(Value::as_str) else {
        return String::new();
    };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let cleaned: Vec<char> = text
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect();
    let start = cleaned.len().saturating_sub(MAX_OUTPUT);
    cleaned
        .get(start..)
        .unwrap_or_default()
        .iter()
        .collect::<String>()
        .trim()
        .to_owned()
}

/// What an exit code means.
pub fn outcome(code: i64, windows: bool) -> State {
    let label = crate::guest_tools::unix_tools_label();
    match code {
        0 => State::Done(false),
        code if windows && RESTART_CODES.contains(&code) => State::Done(true),
        NO_INSTALLER if windows => State::Failed(format!(
            "No drive in the guest holds {}: the tools disk may not be seen yet.",
            crate::guest_tools::INSTALLER
        )),
        NO_DISK if !windows => State::Failed(format!(
            "The guest doesn't see the tools disk ({label}) yet."
        )),
        NO_MOUNT if !windows => State::Failed("The guest couldn't mount the tools disk.".into()),
        NO_COPY if !windows => {
            State::Failed("The guest couldn't copy install.sh off the tools disk.".into())
        }
        code if windows => State::Failed(format!("The installer stopped with code {code}.")),
        code => State::Failed(format!(
            "install.sh stopped with code {code}; its messages are in the guest's journal (journalctl -u {}-tools-install) or above.",
            vm_core::branding::DIR_NAME
        )),
    }
}

/// Runs `plan` and follows it to the end.
fn follow<S: Timed>(
    connect: &dyn Fn() -> Result<GuestAgent<S>, GaError>,
    plan: &Plan,
    pace: Pace,
) -> (State, String) {
    let refused = |e: &GaError| match e {
        GaError::Command { desc, .. } => format!(
            "The guest agent won't run the installer ({desc}); run it in the guest yourself."
        ),
        other => format!("The guest agent didn't answer: {other}."),
    };
    // One connection per call: QEMU serves one guest agent client at a time, and the
    // engine's own calls (vm.tools, addresses) need their turn during a long install.
    let started = connect().and_then(|mut agent| {
        agent.execute(
            "guest-exec",
            &json!({"path": plan.path, "arg": plan.args, "capture-output": true}),
        )
    });
    let pid = match started.map(|reply| reply.get("pid").and_then(Value::as_i64)) {
        Ok(Some(pid)) => pid,
        Ok(None) => {
            return (
                State::Failed(
                    "The guest agent answered guest-exec with something unexpected.".into(),
                ),
                String::new(),
            );
        }
        Err(e) => return (State::Failed(refused(&e)), String::new()),
    };
    let deadline = Instant::now() + pace.limit;
    let mut lost_since: Option<Instant> = None;
    loop {
        std::thread::sleep(pace.poll);
        if Instant::now() > deadline {
            return (
                State::Failed("The installer was still running after 30 minutes.".into()),
                String::new(),
            );
        }
        let status = connect()
            .and_then(|mut agent| agent.execute("guest-exec-status", &json!({"pid": pid})));
        match status {
            Ok(status) if status.get("exited").and_then(Value::as_bool) == Some(true) => {
                let mut output = output_tail(&status, "out-data");
                let errors = output_tail(&status, "err-data");
                if !errors.is_empty() {
                    if !output.is_empty() {
                        output.push('\n');
                    }
                    output.push_str(&errors);
                }
                let state = match status.get("exitcode").and_then(Value::as_i64) {
                    Some(code) => outcome(code, plan.windows),
                    None => State::Failed("The installer was stopped by a signal.".into()),
                };
                return (state, output);
            }
            Ok(_) => lost_since = None,
            // An agent that answers but doesn't know the process is a new one: the
            // installer replaced it.
            Err(GaError::Command { .. }) => return (State::AgentRestarted, String::new()),
            // No agent: it is being replaced. Wait for it to return.
            Err(_) => {
                let since = *lost_since.get_or_insert_with(Instant::now);
                if since.elapsed() > pace.reconnect {
                    return (
                        State::Failed(
                            "The guest agent went away during the install and hasn't come back."
                                .into(),
                        ),
                        String::new(),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
