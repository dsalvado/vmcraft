//! The host agent as a systemd user service, so it starts with the computer (starting
//! the VMs set to, [`crate::autostart`]) and is stopped at host shutdown, which shuts
//! every running guest down cleanly.
//!
//! The unit sends SIGTERM to the agent only (`KillMode=mixed`). QEMU stops at once on
//! a SIGTERM of its own, so letting systemd signal the whole group would pull the plug
//! on every guest; the agent instead presses each guest's power button, waits for them,
//! and powers off only those still running at the end of its grace time. systemd's stop
//! timeout is longer than that, and kills whatever is left after it.
//!
//! `Delegate=yes` gives the agent its own cgroup tree, where each VM gets a group with
//! its CPU weight and limit ([`engine::isolation::cgroup`]).
//!
//! Only writes the unit file; `vmcraft-agent --install-service` also runs
//! `systemctl --user` to enable it and `loginctl enable-linger`, so the service runs
//! from boot, without anyone logged in, until the computer shuts down.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use vm_core::branding::{AGENT_SERVICE, DISPLAY_NAME, REPOSITORY};

/// systemd's stop timeout for the agent: its grace time for guests, and time to power
/// off the rest.
pub fn stop_timeout(grace: Duration) -> Duration {
    grace + Duration::from_secs(30)
}

/// The unit's file name, `vmcraft-agent.service`.
pub fn unit_name() -> String {
    format!("{AGENT_SERVICE}.service")
}

/// Where the unit goes: `$XDG_CONFIG_HOME/systemd/user`, else `~/.config/systemd/user`.
pub fn unit_path(config_home: &Path) -> PathBuf {
    config_home.join("systemd").join("user").join(unit_name())
}

/// The user's config folder: `$XDG_CONFIG_HOME`, else `~/.config`; `None` without
/// either.
pub fn config_home() -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config")))
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ServiceError {
    #[error("the agent's path must be absolute: {0}")]
    Relative(String),
    #[error("the agent's path can't go in a systemd unit (not UTF-8, or a control character)")]
    Unwritable,
    #[error("{path}: {why}")]
    Io { path: String, why: String },
}

/// `program` quoted for `ExecStart=`: in double quotes, with `\` and `"` escaped, and
/// `%` and `$` doubled so systemd expands nothing.
fn quoted(program: &Path) -> Result<String, ServiceError> {
    let text = program.to_str().ok_or(ServiceError::Unwritable)?;
    if !program.is_absolute() {
        return Err(ServiceError::Relative(text.to_owned()));
    }
    if text.chars().any(char::is_control) {
        return Err(ServiceError::Unwritable);
    }
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '$' => out.push_str("$$"),
            c => out.push(c),
        }
    }
    out.push('"');
    Ok(out)
}

/// The unit that runs `program` (the agent, absolute), giving guests `grace` to shut
/// down when it stops.
pub fn unit(program: &Path, grace: Duration) -> Result<String, ServiceError> {
    let exec = quoted(program)?;
    let grace_secs = grace.as_secs();
    let timeout = stop_timeout(grace).as_secs();
    Ok(format!(
        "# Written by {AGENT_SERVICE} --install-service; --remove-service takes it away.\n\
         [Unit]\n\
         Description={DISPLAY_NAME} host agent (runs your virtual machines)\n\
         Documentation={REPOSITORY}\n\
         \n\
         [Service]\n\
         Type=exec\n\
         ExecStart={exec}\n\
         # SIGTERM goes to the agent only: it shuts every guest down cleanly, waiting up\n\
         # to {grace_secs} s, then powers off those still running. QEMU would stop at once.\n\
         KillMode=mixed\n\
         TimeoutStopSec={timeout}\n\
         # The agent's own cgroup tree: each VM in a group of its own, with its CPU\n\
         # weight and limit.\n\
         Delegate=yes\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    ))
}

/// Writes the unit for `program` under `config_home`, replacing one there.
pub fn write_unit(
    config_home: &Path,
    program: &Path,
    grace: Duration,
) -> Result<PathBuf, ServiceError> {
    let text = unit(program, grace)?;
    let path = unit_path(config_home);
    let io = |e: std::io::Error| ServiceError::Io {
        path: path.display().to_string(),
        why: e.to_string(),
    };
    let folder = path.parent().unwrap_or(config_home);
    std::fs::create_dir_all(folder).map_err(io)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".agent-unit-")
        .tempfile_in(folder)
        .map_err(io)?;
    temporary.write_all(text.as_bytes()).map_err(io)?;
    temporary.as_file().sync_all().map_err(io)?;
    temporary.persist(&path).map_err(|e| io(e.error))?;
    Ok(path)
}

/// Removes the unit under `config_home`; true when there was one.
pub fn remove_unit(config_home: &Path) -> Result<bool, ServiceError> {
    let path = unit_path(config_home);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(ServiceError::Io {
            path: path.display().to_string(),
            why: e.to_string(),
        }),
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    const GRACE: Duration = Duration::from_secs(60);

    #[test]
    fn the_unit_stops_the_agent_alone_with_time_for_the_guests() {
        let text = unit(Path::new("/opt/vmcraft/vmcraft-agent"), GRACE).unwrap();
        assert!(text.contains("ExecStart=\"/opt/vmcraft/vmcraft-agent\"\n"));
        assert!(text.contains("\nKillMode=mixed\n"), "{text}");
        assert!(text.contains("\nDelegate=yes\n"), "{text}");
        assert!(text.contains("\nTimeoutStopSec=90\n"), "{text}");
        assert!(text.contains("\nWantedBy=default.target\n"));
    }

    #[test]
    fn the_program_path_is_quoted_so_systemd_expands_nothing() {
        let text = unit(Path::new("/home/a b/50% \"x\" $HOME\\y/agent"), GRACE).unwrap();
        assert!(
            text.contains(r#"ExecStart="/home/a b/50%% \"x\" $$HOME\\y/agent""#),
            "{text}"
        );
    }

    #[test]
    fn unusable_paths_are_refused() {
        assert!(matches!(
            unit(Path::new("vmcraft-agent"), GRACE),
            Err(ServiceError::Relative(_))
        ));
        assert_eq!(
            unit(Path::new("/tmp/a\nExecStartPre=/bin/evil"), GRACE),
            Err(ServiceError::Unwritable)
        );
    }

    #[test]
    fn the_unit_is_written_and_removed_under_the_config_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_unit(dir.path(), Path::new("/usr/bin/vmcraft-agent"), GRACE).unwrap();
        assert_eq!(path, dir.path().join("systemd/user/vmcraft-agent.service"));
        // Written again: replaced, not added to.
        write_unit(dir.path(), Path::new("/usr/bin/vmcraft-agent"), GRACE).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("[Service]").count(), 1);
        assert!(remove_unit(dir.path()).unwrap());
        assert!(!remove_unit(dir.path()).unwrap());
    }
}
