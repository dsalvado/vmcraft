//! Shared folders in the guest: how they are listed to it, and mounted.
//!
//! QEMU's side is in [`crate::virtiofs`] (one virtiofsd per folder) and
//! [`crate::cmdline`] (a `vhost-user-fs-pci` device each, tagged with the folder's name).
//!
//! - Linux guests: the folder list goes into QEMU's firmware configuration
//!   ([`fw_cfg_name`], one `<name> rw|ro` a line), which the guest reads at every boot.
//!   The guest tools install [`linux_script`] as a boot service that mounts each folder
//!   at `/mnt/shared/<name>`; `vm.mount-shares` runs the same script now, through the
//!   guest agent.
//! - Windows guests: virtio-win's virtiofs driver mounts each folder on a drive letter
//!   through WinFsp, which the user installs in the guest (decided 12 Dec 2026: vmcraft
//!   never downloads it). `vm.mount-shares` registers virtio-win's `virtiofs.exe` with
//!   WinFsp's launcher and starts one instance per folder ([`windows_script`]); without
//!   WinFsp it says so.
//! - BSD guests: not mounted by vmcraft yet.
//!
//! Folder names are checked by the spec ([`spec::is_share_name`]: letters, digits, `-`
//! and `_`), so they go into these scripts as they are.

use std::path::Path;
use std::time::{Duration, Instant};

use qmp::ga::{GaError, GuestAgent, Timed};
use serde_json::{Value, json};
use spec::{SharedFolder, VmSpec};

/// Where Linux guests mount shared folders, each in a folder of its name.
pub const MOUNT_ROOT: &str = "/mnt/shared";

/// How long mounting may take in the guest.
pub const MOUNT_TIMEOUT: Duration = Duration::from_secs(30);

/// Exit codes of the Windows script.
const NO_WINFSP: i64 = 95;
const NO_VIOFS: i64 = 96;
const NO_LETTER: i64 = 97;
const NOT_STARTED: i64 = 98;

/// The longest tail of the guest's output kept, in characters.
const MAX_OUTPUT: usize = 1000;

const MOUNT_SCRIPT: &str = include_str!("shares/mount.sh");

/// The fw_cfg item holding the folder list: `opt/<DIR_NAME>/shares` (fw_cfg names of
/// your own start with `opt/`).
pub fn fw_cfg_name() -> String {
    format!("opt/{}/shares", vm_core::branding::DIR_NAME)
}

/// The folder list as the guest reads it: `<name> rw|ro`, one a line.
pub fn fw_cfg_list(folders: &[SharedFolder]) -> String {
    folders
        .iter()
        .map(|f| format!("{} {}\n", f.name, if f.read_only { "ro" } else { "rw" }))
        .collect()
}

/// The Linux guests' mount script ([`MOUNT_ROOT`], [`fw_cfg_name`]).
pub fn linux_script() -> String {
    MOUNT_SCRIPT
        .replace("@NAME@", vm_core::branding::DIR_NAME)
        .replace("@ROOT@", MOUNT_ROOT)
        .replace("@LIST@", &fw_cfg_name())
}

/// The name a folder gets when none is given: its own name with anything but letters,
/// digits, `-` and `_` made `-`, shortened, and numbered past names already taken.
pub fn default_name(host_path: &Path, taken: &[SharedFolder]) -> String {
    let own: String = host_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let own = own.trim_start_matches(['-', '_']);
    let base: String = if own.is_empty() { "share" } else { own }
        .chars()
        .take(28)
        .collect();
    let free = |name: &str| !taken.iter().any(|f| f.name.eq_ignore_ascii_case(name));
    if free(&base) {
        return base;
    }
    (2..=spec::MAX_SHARED_FOLDERS + 1)
        .map(|n| format!("{base}-{n}"))
        .find(|name| free(name))
        .unwrap_or(base)
}

/// The Windows script that mounts `folders` through WinFsp, each on the highest free
/// drive letter, as `virtiofs` instances named `<DIR_NAME>-<name>`.
pub fn windows_script(folders: &[SharedFolder]) -> String {
    let names: Vec<String> = folders.iter().map(|f| format!("'{}'", f.name)).collect();
    let prefix = vm_core::branding::DIR_NAME;
    format!(
        "$w = Join-Path ${{env:ProgramFiles(x86)}} 'WinFsp\\bin'; \
         $lc = Join-Path $w 'launchctl-x64.exe'; \
         if (-not (Test-Path -LiteralPath $lc)) {{ exit {NO_WINFSP} }}; \
         $v = Join-Path $env:ProgramFiles 'Virtio-Win\\VioFS\\virtiofs.exe'; \
         if (-not (Test-Path -LiteralPath $v)) {{ exit {NO_VIOFS} }}; \
         & (Join-Path $w 'fsreg.bat') virtiofs $v '-t %1 -m %2' | Out-Null; \
         $running = (& $lc list) -join \"`n\"; \
         $used = @((Get-PSDrive -PSProvider FileSystem).Name); \
         $status = 0; \
         foreach ($n in @({names})) {{ \
           $i = '{prefix}-' + $n; \
           if ($running -match ('virtiofs ' + [regex]::Escape($i) + '\\b')) {{ continue }}; \
           $l = [char[]](90..68) | Where-Object {{ $used -notcontains [string]$_ }} | Select-Object -First 1; \
           if (-not $l) {{ $status = {NO_LETTER}; break }}; \
           & $lc start virtiofs $i $n ([string]$l + ':') | Out-Null; \
           if ($LASTEXITCODE -ne 0) {{ $status = {NOT_STARTED} }} else {{ 'mounted ' + $n + ' on ' + $l + ':'; $used += [string]$l }} \
         }}; \
         exit $status",
        names = names.join(",")
    )
}

/// What `vm.mount-shares` runs in the guest of `spec`: program and arguments.
pub fn mount_command(spec: &VmSpec) -> Result<(String, Vec<String>), String> {
    match spec.guest.family {
        spec::GuestFamily::Linux => Ok((
            "/bin/sh".into(),
            vec!["-c".into(), linux_script()],
        )),
        spec::GuestFamily::Windows => Ok((
            "powershell.exe".into(),
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-Command".into(),
                windows_script(&spec.shared_folders),
            ],
        )),
        _ => Err("vmcraft doesn't mount shared folders in this guest yet; mount them by name (virtiofs) yourself.".into()),
    }
}

/// What the exit code of the mount command means, for a guest of `windows` or not.
fn outcome(code: i64, windows: bool) -> Result<(), String> {
    match code {
        0 => Ok(()),
        NO_WINFSP if windows => Err(
            "WinFsp isn't installed in the guest. Install it (winfsp.dev), then mount again; virtio-win's virtiofs driver needs it.".into(),
        ),
        NO_VIOFS if windows => Err(
            "virtio-win's virtiofs service isn't installed in the guest: install the guest tools first (vm.install-tools).".into(),
        ),
        NO_LETTER if windows => Err("No drive letter is free in the guest.".into()),
        NOT_STARTED if windows => {
            Err("WinFsp couldn't start virtiofs for a folder; see the output.".into())
        }
        code if windows => Err(format!("The mount command stopped with code {code}.")),
        code => Err(format!(
            "Mounting stopped with code {code}: a folder couldn't be mounted (see the output; the guest's kernel needs virtiofs)."
        )),
    }
}

/// Runs the mount command for `spec` through `agent` and waits for it, up to
/// [`MOUNT_TIMEOUT`]; the guest's output, or why it failed with that output.
pub fn mount<S: Timed>(
    agent: &mut GuestAgent<S>,
    spec: &VmSpec,
) -> Result<String, (String, String)> {
    let (path, args) = mount_command(spec).map_err(|why| (why, String::new()))?;
    let windows = spec.guest.family == spec::GuestFamily::Windows;
    let started = agent
        .execute(
            "guest-exec",
            &json!({"path": path, "arg": args, "capture-output": true}),
        )
        .map_err(|e| (refused(&e), String::new()))?;
    let pid = started.get("pid").and_then(Value::as_i64).ok_or_else(|| {
        (
            "The guest agent answered guest-exec with something unexpected.".to_owned(),
            String::new(),
        )
    })?;
    let deadline = Instant::now() + MOUNT_TIMEOUT;
    loop {
        let status = agent
            .execute("guest-exec-status", &json!({"pid": pid}))
            .map_err(|e| (refused(&e), String::new()))?;
        if status.get("exited").and_then(Value::as_bool) == Some(true) {
            let output = output_of(&status);
            return match status.get("exitcode").and_then(Value::as_i64) {
                Some(code) => match outcome(code, windows) {
                    Ok(()) => Ok(output),
                    Err(why) => Err((why, output)),
                },
                None => Err(("The mount command was stopped by a signal.".into(), output)),
            };
        }
        if Instant::now() > deadline {
            return Err((
                format!(
                    "Mounting was still going after {} s.",
                    MOUNT_TIMEOUT.as_secs()
                ),
                String::new(),
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn refused(error: &GaError) -> String {
    match error {
        GaError::Command { desc, .. } => {
            format!("The guest agent won't run the mount command ({desc}).")
        }
        other => format!("The guest agent didn't answer: {other}."),
    }
}

/// The guest's output and errors, decoded and cleaned: printable characters only, the
/// last [`MAX_OUTPUT`] kept.
fn output_of(status: &Value) -> String {
    use base64::Engine as _;
    let mut text = String::new();
    for field in ["out-data", "err-data"] {
        let Some(data) = status.get(field).and_then(Value::as_str) else {
            continue;
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
            continue;
        };
        if !text.is_empty() {
            text.push('\n');
        }
        text.extend(
            String::from_utf8_lossy(&bytes)
                .chars()
                .filter(|c| *c == '\n' || !c.is_control()),
        );
    }
    let text = text.trim();
    let count = text.chars().count();
    text.chars()
        .skip(count.saturating_sub(MAX_OUTPUT))
        .collect()
}

#[cfg(test)]
mod tests;
