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
//!
//! A deb or rpm package carries the unit for every user under `/usr/lib/systemd/user`
//! ([`package_unit`]); `--install-service` then only turns it on. From an AppImage,
//! the unit runs the image's file with the agent's name as its first word, which the
//! image's `AppRun` reads, since the folder the image is mounted at changes each run.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use vm_core::branding::{AGENT_SERVICE, DISPLAY_NAME, INSTALL_DIR, REPOSITORY};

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

/// Where a deb or rpm package puts the unit, for every user.
pub fn packaged_unit_path() -> PathBuf {
    Path::new("/usr/lib/systemd/user").join(unit_name())
}

/// Where a package installs the agent itself.
pub fn packaged_program() -> PathBuf {
    Path::new(INSTALL_DIR).join("bin").join(AGENT_SERVICE)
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

/// Who writes the unit, for its first line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// `--install-service`, for one user.
    Command,
    /// A deb or rpm package, for every user.
    Package,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ServiceError {
    #[error("the agent's path must be absolute: {0}")]
    Relative(String),
    #[error("the agent's path can't go in a systemd unit (not UTF-8, or a control character)")]
    Unwritable,
    #[error("an argument for the agent can't go in a systemd unit: {0:?}")]
    Argument(String),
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
    unit_with(program, &[], Origin::Command, grace)
}

/// The unit a package carries, running the agent where the package installs it.
pub fn package_unit(grace: Duration) -> Result<String, ServiceError> {
    unit_with(&packaged_program(), &[], Origin::Package, grace)
}

/// The unit that runs `program` with `args` (plain words: letters, digits and `-`).
pub fn unit_with(
    program: &Path,
    args: &[&str],
    origin: Origin,
    grace: Duration,
) -> Result<String, ServiceError> {
    let mut exec = quoted(program)?;
    for arg in args {
        if arg.is_empty() || !arg.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(ServiceError::Argument((*arg).to_owned()));
        }
        exec.push(' ');
        exec.push_str(arg);
    }
    let first = match origin {
        Origin::Command => {
            format!(
                "# Written by {AGENT_SERVICE} --install-service; --remove-service takes it away."
            )
        }
        Origin::Package => format!(
            "# Installed by the {DISPLAY_NAME} package for every user; {AGENT_SERVICE} --install-service\n\
             # turns it on for yours, --remove-service turns it off."
        ),
    };
    let grace_secs = grace.as_secs();
    let timeout = stop_timeout(grace).as_secs();
    Ok(format!(
        "{first}\n\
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
    args: &[&str],
    grace: Duration,
) -> Result<PathBuf, ServiceError> {
    let text = unit_with(program, args, Origin::Command, grace)?;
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
    fn an_appimage_s_unit_names_the_agent_after_the_image() {
        let text = unit_with(
            Path::new("/home/a/Apps/vm.AppImage"),
            &["vmcraft-agent"],
            Origin::Command,
            GRACE,
        )
        .unwrap();
        assert!(
            text.contains("\nExecStart=\"/home/a/Apps/vm.AppImage\" vmcraft-agent\n"),
            "{text}"
        );
        for bad in ["", "a b", "$HOME", "x;y", "%h"] {
            assert_eq!(
                unit_with(Path::new("/a"), &[bad], Origin::Command, GRACE),
                Err(ServiceError::Argument(bad.into()))
            );
        }
    }

    #[test]
    fn the_package_s_unit_runs_the_installed_agent() {
        let text = package_unit(GRACE).unwrap();
        assert!(
            text.starts_with("# Installed by the vmcraft package"),
            "{text}"
        );
        assert!(
            text.contains("\nExecStart=\"/opt/vmcraft/bin/vmcraft-agent\"\n"),
            "{text}"
        );
        assert!(text.contains("\nKillMode=mixed\n"));
        assert_eq!(
            packaged_unit_path(),
            Path::new("/usr/lib/systemd/user/vmcraft-agent.service")
        );
    }

    #[test]
    fn the_unit_is_written_and_removed_under_the_config_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_unit(dir.path(), Path::new("/usr/bin/vmcraft-agent"), &[], GRACE).unwrap();
        assert_eq!(path, dir.path().join("systemd/user/vmcraft-agent.service"));
        // Written again: replaced, not added to.
        write_unit(dir.path(), Path::new("/usr/bin/vmcraft-agent"), &[], GRACE).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("[Service]").count(), 1);
        assert!(remove_unit(dir.path()).unwrap());
        assert!(!remove_unit(dir.path()).unwrap());
    }
}
