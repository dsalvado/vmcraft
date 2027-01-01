//! Unattended Windows installs (M5.4): the answers for a VM, from its spec, the user's
//! choices and this host (its locale and time zone, virtio-win), with the account's
//! password generated and kept only in the OS keyring.
//!
//! [`answer_files`] gives the files the answer disk holds: `autounattend.xml` and the
//! first-logon script. [`begin`] records an install in the VM's bundle (the choices, no
//! secrets), and [`answer_disk`] makes the disk from that record and the keyring at
//! each start while the install runs (M5.5).

use std::path::Path;

use bundle::Bundle;
use serde::{Deserialize, Serialize};
use spec::{DiskBus, Firmware, VmSpec};
use zeroize::Zeroizing;

use crate::host::Host;

#[derive(Debug, thiserror::Error)]
pub enum WindowsInstallError {
    #[error(transparent)]
    Secrets(#[from] secrets::SecretError),
    #[error("the answer file: {0}")]
    Answers(#[from] unattend::Error),
    #[error(
        "{0:?} can't be a Windows account name: use up to 20 letters, digits, ., _ and -, starting with a letter"
    )]
    User(String),
    #[error("this isn't a Windows VM")]
    NotWindows,
    #[error(transparent)]
    Bundle(#[from] bundle::BundleError),
    #[error("the install's record in the VM's folder is damaged: {0}")]
    Record(String),
    /// A record in a format this version doesn't read ([`vm_core::formats`]).
    #[error("{0}")]
    Format(String),
    #[error(
        "the Windows account's password isn't in this computer's keyring, so the install can't go on here"
    )]
    NoPassword,
    #[error("the product key isn't in this computer's keyring, so the install can't go on here")]
    NoProductKey,
    #[error("the answer disk: {0}")]
    Disk(#[from] seed::SeedError),
    #[error("the guest agent: {0}")]
    Agent(#[from] qmp::ga::GaError),
    #[error("{0}")]
    Generalize(String),
}

/// What the user chooses; everything else comes from the VM and this host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices {
    /// The edition's image name; by default the catalog OS's ([`default_edition`]).
    pub edition: Option<String>,
    /// The user's own product key, if any.
    pub product_key: Option<String>,
    /// The ISO is Microsoft's evaluation media: no product key is given.
    pub evaluation: bool,
    /// The account; by default the host user's name ([`default_user`]).
    pub user: Option<String>,
    /// Setup's language, one the ISO has; by default `en-US`.
    pub ui_language: Option<String>,
}

/// The answer file's name, which Setup looks for on every drive (in any case: the
/// answer disk's names are upper case).
pub const ANSWER_FILE: &str = "AUTOUNATTEND.XML";

/// The answer file's name for a generalized Windows' first start (a clone's): after
/// sysprep, Windows reads removable media's `Unattend.xml`, never `Autounattend.xml`,
/// which is only Setup's (windowsPE).
pub const OUT_OF_BOX_FILE: &str = "UNATTEND.XML";

/// The answer disk's volume label.
pub const ANSWER_LABEL: &str = "ANSWERS";

/// The drivers disk's volume label ([`drivers_disk`]).
pub const DRIVERS_LABEL: &str = "DRIVERS";

/// The first-logon script's name on the answer disk.
pub fn first_logon_name() -> String {
    format!(
        "{}_FIRST_LOGON.PS1",
        vm_core::branding::DIR_NAME
            .to_ascii_uppercase()
            .replace('-', "_")
    )
}

/// The guest folder the first-logon script writes its state to (`install-state`).
pub fn marker_folder() -> String {
    format!("C:\\ProgramData\\{}", vm_core::branding::DIR_NAME)
}

/// The edition installed when none is chosen, by catalog OS: the image names in
/// Microsoft's `install.wim`.
pub fn default_edition(variant: Option<&str>) -> &'static str {
    match variant {
        Some("windows-10") => "Windows 10 Pro",
        Some("windows-server-2025") => "Windows Server 2025 SERVERSTANDARD",
        Some("windows-server-2022") => "Windows Server 2022 SERVERSTANDARD",
        _ => "Windows 11 Pro",
    }
}

/// virtio-win's folders for a Windows not named: every one it has for x86, newest first.
/// Setup skips a path that isn't there.
const EVERY_VERSION: [&str; 6] = ["w11", "w10", "2k25", "2k22", "2k19", "2k16"];

/// virtio-win's folders for a Windows guest's drivers: its catalog OS's, else every one.
fn driver_versions(variant: Option<&str>) -> Vec<String> {
    let version = match variant {
        Some("windows-11") => "w11",
        Some("windows-10") => "w10",
        Some("windows-server-2025") => "2k25",
        Some("windows-server-2022") => "2k22",
        _ => return EVERY_VERSION.map(str::to_owned).to_vec(),
    };
    vec![version.to_owned()]
}

/// The drive letters the drivers' disk may get in WinPE: Setup's own media takes one
/// letter and an answer disk another, so it is among the next few.
const DRIVER_LETTERS: [char; 5] = ['D', 'E', 'F', 'G', 'H'];

/// Whether a disk is one Windows has no driver of its own for.
fn virtio_bus(bus: DiskBus) -> bool {
    matches!(bus, DiskBus::VirtioScsi | DiskBus::VirtioBlk)
}

/// The host user's name when Windows takes it, else the product's.
pub fn default_user() -> String {
    std::env::var("USER")
        .ok()
        .filter(|name| unattend::valid_user(name))
        .unwrap_or_else(|| vm_core::branding::DIR_NAME.to_owned())
}

/// This host's locale as a Windows language tag (`LC_ALL`, else `LANG`), else `en-US`.
pub fn host_locale() -> String {
    ["LC_ALL", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find_map(|posix| unattend::locale_from_posix(&posix))
        .unwrap_or_else(|| "en-US".to_owned())
}

/// This host's time zone as a Windows id: `TZ`, else `/etc/timezone`, else where
/// `/etc/localtime` points; `UTC` when none is known.
pub fn host_time_zone() -> String {
    host_time_zone_from(
        std::env::var("TZ").ok().as_deref(),
        Path::new("/etc/timezone"),
        Path::new("/etc/localtime"),
    )
}

pub(crate) fn host_time_zone_from(tz: Option<&str>, timezone: &Path, localtime: &Path) -> String {
    let from_file = || {
        std::fs::read_to_string(timezone)
            .ok()
            .map(|text| text.trim().to_owned())
    };
    let from_link = || {
        let target = std::fs::read_link(localtime).ok()?;
        let text = target.to_string_lossy().into_owned();
        text.split_once("zoneinfo/")
            .map(|(_, name)| name.to_owned())
    };
    [
        tz.map(|tz| tz.trim_start_matches(':').to_owned()),
        from_file(),
        from_link(),
    ]
    .into_iter()
    .flatten()
    .find_map(|iana| unattend::windows_zone(&iana))
    .unwrap_or("UTC")
    .to_owned()
}

/// The keyring entry holding VM `id`'s Windows password.
fn secret_name(spec: &VmSpec) -> String {
    password_name(&spec.id)
}

fn password_name(id: &uuid::Uuid) -> String {
    format!("windows-password-{id}")
}

/// The keyring entries a Windows install keeps for VM `id`: its password and product key.
pub(crate) fn secret_names(id: &uuid::Uuid) -> [String; 2] {
    [password_name(id), format!("windows-product-key-{id}")]
}

/// The keyring entry holding the product key the user gave for VM `id`.
fn product_key_name(spec: &VmSpec) -> String {
    let [_, key] = secret_names(&spec.id);
    key
}

/// Makes a new password for the VM's account and keeps it in the keyring.
pub fn new_password(host: &Host, spec: &VmSpec) -> Result<Zeroizing<String>, WindowsInstallError> {
    let password = unattend::generate_password()?;
    keep_password(host, spec, &password)?;
    Ok(password)
}

/// Keeps `password` in the keyring as the VM's Windows password.
fn keep_password(host: &Host, spec: &VmSpec, password: &str) -> Result<(), WindowsInstallError> {
    host.secrets.store()?.set(
        &secret_name(spec),
        &format!(
            "{} Windows account: {}",
            vm_core::branding::DISPLAY_NAME,
            spec.name
        ),
        password,
    )?;
    Ok(())
}

/// The VM's Windows password, if one was made.
pub fn password(
    host: &Host,
    spec: &VmSpec,
) -> Result<Option<Zeroizing<String>>, WindowsInstallError> {
    Ok(host.secrets.store()?.get(&secret_name(spec))?)
}

/// The answers for `spec`: the choices, this host's locale and time zone, the virtio
/// drivers' folders when the VM has virtio devices and this host has virtio-win, and
/// `password`.
pub fn answers(
    host: &Host,
    spec: &VmSpec,
    choices: &Choices,
    password: Zeroizing<String>,
) -> Result<unattend::Answers, WindowsInstallError> {
    if spec.guest.family != spec::GuestFamily::Windows {
        return Err(WindowsInstallError::NotWindows);
    }
    let variant = spec.guest.variant.as_deref();
    let user = choices.user.clone().unwrap_or_else(default_user);
    if !unattend::valid_user(&user) {
        return Err(WindowsInstallError::User(user));
    }
    // Any virtio disk: virtio-blk needs its driver as much as virtio-scsi (UI.24).
    let virtio = spec.disks.iter().any(|d| virtio_bus(d.bus));
    let drivers = (virtio && host.virtio_win.is_ok()).then(|| unattend::Drivers {
        versions: driver_versions(variant),
        // Storage (virtio-scsi and virtio-blk), network, balloon, serial (the agent).
        folders: ["vioscsi", "viostor", "NetKVM", "Balloon", "vioserial"]
            .map(str::to_owned)
            .to_vec(),
        letters: DRIVER_LETTERS.to_vec(),
    });
    Ok(unattend::Answers {
        arch: match spec.arch {
            spec::Arch::X86_64 => unattend::Arch::Amd64,
            spec::Arch::Aarch64 => unattend::Arch::Arm64,
        },
        firmware: match spec.firmware {
            Firmware::Bios {} => unattend::Firmware::Bios,
            Firmware::Uefi { .. } => unattend::Firmware::Uefi,
        },
        edition: choices
            .edition
            .clone()
            .unwrap_or_else(|| default_edition(variant).to_owned()),
        product_key: choices.product_key.clone(),
        evaluation: choices.evaluation,
        ui_language: choices
            .ui_language
            .clone()
            .unwrap_or_else(|| "en-US".to_owned()),
        locale: host_locale(),
        time_zone: host_time_zone(),
        computer_name: unattend::computer_name_for(&spec.name),
        user,
        password,
        drivers,
        first_logon: first_logon_name(),
        install: true,
        create_account: true,
    })
}

/// A file for the answer disk: its name and bytes.
pub type AnswerFile = (String, Zeroizing<Vec<u8>>);

/// The answer disk's files, by name: the answer file (it holds the password;
/// [`ANSWER_FILE`] for an install, [`OUT_OF_BOX_FILE`] for a generalized Windows' first
/// start) and the first-logon script.
pub fn answer_files(answers: &unattend::Answers) -> Result<Vec<AnswerFile>, WindowsInstallError> {
    let xml = unattend::autounattend(answers)?;
    let script = unattend::first_logon_script(crate::guest_tools::INSTALLER, &marker_folder())?;
    let name = if answers.install {
        ANSWER_FILE
    } else {
        OUT_OF_BOX_FILE
    };
    Ok(vec![
        (name.to_owned(), Zeroizing::new(xml.as_bytes().to_vec())),
        (
            answers.first_logon.clone(),
            Zeroizing::new(script.into_bytes()),
        ),
    ])
}

/// An unattended install in progress, as the VM's bundle records it
/// ([`bundle::INSTALL_FILE`]): the user's choices, with the account settled. The
/// password and any product key are only in the keyring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallState {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_language: Option<String>,
    pub user: String,
    /// Whether the user gave a product key (kept in the keyring).
    #[serde(default)]
    pub product_key: bool,
    /// Microsoft's evaluation media: the answers give no product key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub evaluation: bool,
    /// Whether the install's first boot has happened: only then does vmcraft press a
    /// key for Windows' "Press any key to boot from CD or DVD".
    #[serde(default)]
    pub first_boot_done: bool,
    /// The installer ISO, ejected when the install is finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installer: Option<String>,
    /// How the install ended, once the first-logon script said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    /// Whether the install was wrapped up ([`finish`]): no answer disk, the installer
    /// ejected. The record stays, to say how it went.
    #[serde(default)]
    pub finished: bool,
    /// A generalized Windows' first start (a clone's): only its specialize and
    /// out-of-box passes are answered ([`begin_out_of_box`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub out_of_box: bool,
    /// With `out_of_box`: the account is already in Windows (a template's, which sysprep
    /// kept), so it is logged on to, not created.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub existing_account: bool,
}

/// How an unattended install ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Outcome {
    Done,
    Failed { why: String },
}

/// Where an unattended install is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// Recorded, never started.
    NotStarted,
    /// Started before, off now, not yet done: powering on goes on with it.
    Stopped,
    /// Windows Setup is running (the guest has no agent yet).
    Setup,
    /// Windows is up, the first-logon script hasn't said where it is.
    FirstLogon,
    /// The first-logon script is installing the guest tools.
    Tools,
    /// It is turning Remote Desktop on.
    RemoteDesktop,
    Done,
    Failed(String),
    /// Can't be told: why.
    Unknown(String),
}

impl Progress {
    /// The state's word in `vm.install-status`.
    pub fn word(&self) -> &'static str {
        match self {
            Progress::NotStarted => "not-started",
            Progress::Stopped => "stopped",
            Progress::Setup => "setup",
            Progress::FirstLogon => "first-logon",
            Progress::Tools => "tools",
            Progress::RemoteDesktop => "remote-desktop",
            Progress::Done => "done",
            Progress::Failed(_) => "failed",
            Progress::Unknown(_) => "unknown",
        }
    }

    /// A sentence for people.
    pub fn hint(&self) -> String {
        match self {
            Progress::NotStarted => "Power the VM on to start the install.".into(),
            Progress::Stopped => {
                "The install isn't finished: power the VM on to go on with it.".into()
            }
            Progress::Setup => "Windows Setup is running; the VM restarts a few times.".into(),
            Progress::FirstLogon => "Windows is starting for the first time.".into(),
            Progress::Tools => "Installing the guest tools.".into(),
            Progress::RemoteDesktop => "Turning Remote Desktop on.".into(),
            Progress::Done => "Windows is installed.".into(),
            Progress::Failed(why) => format!("The install's last step failed: {why}."),
            Progress::Unknown(why) => why.clone(),
        }
    }

    fn of(outcome: &Outcome) -> Progress {
        match outcome {
            Outcome::Done => Progress::Done,
            Outcome::Failed { why } => Progress::Failed(why.clone()),
        }
    }
}

/// The guest file the first-logon script writes its state to.
pub fn marker_path() -> String {
    format!("{}\\install-state", marker_folder())
}

/// The most of the marker that is read.
const MAX_MARKER: usize = 512;

/// The progress the first-logon script's marker gives; `None` when it says nothing
/// known.
pub fn parse_marker(bytes: &[u8]) -> Option<Progress> {
    // Windows PowerShell writes the system's ANSI code page; a later one may add a
    // UTF-8 byte order mark.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).ok()?.trim();
    match text {
        "tools" => Some(Progress::Tools),
        "remote-desktop" => Some(Progress::RemoteDesktop),
        "done" => Some(Progress::Done),
        _ => {
            let why = text.strip_prefix("failed: ")?;
            let why: String = why.chars().filter(|c| !c.is_control()).take(200).collect();
            Some(Progress::Failed(why))
        }
    }
}

/// Where the running install is, from the guest's marker, read through its agent.
pub fn read_progress<S: qmp::ga::Timed>(agent: &mut qmp::ga::GuestAgent<S>) -> Progress {
    crate::tools_status::read_small(agent, &marker_path(), MAX_MARKER)
        .and_then(|bytes| parse_marker(&bytes))
        .unwrap_or(Progress::FirstLogon)
}

/// Where the install `state` is when the VM isn't running.
pub fn progress_when_off(state: &InstallState) -> Progress {
    match (&state.outcome, state.first_boot_done) {
        (Some(outcome), _) => Progress::of(outcome),
        (None, false) => Progress::NotStarted,
        (None, true) => Progress::Stopped,
    }
}

/// Records how the install ended, from `progress` (done or failed); other progress
/// changes nothing.
pub fn record_outcome(bundle: &Bundle, progress: &Progress) -> Result<(), WindowsInstallError> {
    let outcome = match progress {
        Progress::Done => Outcome::Done,
        Progress::Failed(why) => Outcome::Failed { why: why.clone() },
        _ => return Ok(()),
    };
    if let Some(mut state) = state(bundle)?
        && state.outcome.is_none()
    {
        state.outcome = Some(outcome);
        write_state(bundle, &state)?;
    }
    Ok(())
}

/// Wraps up an install that ended, while the VM is off and not suspended (a resume
/// needs the devices it was saved with): the installer ISO is ejected and the answer
/// disk is no longer made. Says whether it did.
pub fn finish(host: &Host, bundle: &mut Bundle) -> Result<bool, WindowsInstallError> {
    let Some(mut state) = state(bundle)? else {
        return Ok(false);
    };
    if state.outcome.is_none() || state.finished || bundle.suspended()?.is_some() {
        return Ok(false);
    }
    let _lock = bundle.lock()?;
    if let Some(installer) = &state.installer {
        let mut spec = bundle.spec().clone();
        let mut ejected = false;
        for cdrom in &mut spec.cdroms {
            if cdrom.image.as_ref() == Some(installer) {
                cdrom.image = None;
                ejected = true;
            }
        }
        if ejected {
            bundle.save_spec(spec)?;
        }
    }
    // Windows keeps the product key it was installed with: the keyring needn't.
    if state.product_key {
        host.secrets
            .store()?
            .remove(&product_key_name(bundle.spec()))?;
    }
    state.finished = true;
    write_state(bundle, &state)?;
    Ok(true)
}

/// A Windows VM's generalizing, as its bundle records it ([`bundle::GENERALIZE_FILE`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneralizeState {
    pub version: u32,
    /// The account its clones get.
    pub user: String,
    /// Whether that account is in Windows already, with the password in the keyring
    /// (an unattended install's): clones log on to it with that password. Otherwise
    /// their first start creates it, with a new password each.
    #[serde(default)]
    pub existing_account: bool,
    pub step: GeneralizeStep,
}

/// Where generalizing is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case", deny_unknown_fields)]
pub enum GeneralizeStep {
    /// sysprep runs in the guest, as process `pid`; it shuts the VM down when done.
    Running { pid: i64 },
    /// sysprep stopped with an error, and the VM still runs.
    Failed { why: String },
    /// The VM shut down after sysprep: its clones answer Windows' first questions.
    Done,
}

impl GeneralizeStep {
    pub fn word(&self) -> &'static str {
        match self {
            GeneralizeStep::Running { .. } => "running",
            GeneralizeStep::Failed { .. } => "failed",
            GeneralizeStep::Done => "done",
        }
    }
}

/// sysprep's own success marker and error log, in the guest.
const SYSPREP_SUCCEEDED: &str = "C:\\Windows\\System32\\Sysprep\\Sysprep_succeeded.tag";
const SYSPREP_ERRORS: &str = "C:\\Windows\\System32\\Sysprep\\Panther\\setuperr.log";

/// The most of sysprep's error log read.
const MAX_SYSPREP_LOG: usize = 2048;

/// What generalizing runs in the guest: the answer files Setup kept (or Windows would
/// give every clone the template's name and account) and the install's marker are
/// deleted, then sysprep generalizes Windows and shuts it down. It exits 0 when sysprep
/// succeeded, else sysprep's code (or 1).
pub fn generalize_script() -> String {
    let marker = marker_path();
    format!(
        "$ErrorActionPreference = 'Continue'; \
         Remove-Item -Force -ErrorAction SilentlyContinue -LiteralPath \
         'C:\\Windows\\Panther\\unattend.xml','C:\\Windows\\Panther\\Unattend\\unattend.xml',\
         'C:\\Windows\\Panther\\autounattend.xml','{marker}','{SYSPREP_SUCCEEDED}'; \
         $p = Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\\Sysprep\\sysprep.exe') \
         -ArgumentList '/generalize','/oobe','/shutdown','/quiet' -Wait -PassThru; \
         if (Test-Path -LiteralPath '{SYSPREP_SUCCEEDED}') {{ exit 0 }}; \
         if ($p.ExitCode) {{ exit $p.ExitCode }} else {{ exit 1 }}"
    )
}

const GENERALIZE_VERSION: u32 = 1;

/// The VM's generalize record, if it has one.
pub fn generalize_state(bundle: &Bundle) -> Result<Option<GeneralizeState>, WindowsInstallError> {
    let Some(text) = bundle.generalize_state()? else {
        return Ok(None);
    };
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| WindowsInstallError::Record(e.to_string()))?;
    vm_core::formats::check_json(
        "The VM's generalize record",
        &value,
        "version",
        None,
        GENERALIZE_VERSION,
    )
    .map_err(WindowsInstallError::Format)?;
    let state: GeneralizeState =
        serde_json::from_value(value).map_err(|e| WindowsInstallError::Record(e.to_string()))?;
    Ok(Some(state))
}

fn write_generalize(bundle: &Bundle, state: &GeneralizeState) -> Result<(), WindowsInstallError> {
    let text = serde_json::to_string_pretty(state)
        .map_err(|e| WindowsInstallError::Record(e.to_string()))?;
    bundle.write_generalize_state(&text)?;
    Ok(())
}

/// Starts generalizing the running Windows VM in `bundle` through its guest agent;
/// its clones will get account `user` (by default the install's, else the host
/// user's name).
pub fn start_generalize<S: qmp::ga::Timed>(
    host: &Host,
    agent: &mut qmp::ga::GuestAgent<S>,
    bundle: &Bundle,
    user: Option<&str>,
) -> Result<GeneralizeState, WindowsInstallError> {
    if bundle.spec().guest.family != spec::GuestFamily::Windows {
        return Err(WindowsInstallError::NotWindows);
    }
    // The install's account, when vmcraft knows its password.
    let known = match state(bundle)? {
        Some(install) if password(host, bundle.spec())?.is_some() => Some(install.user),
        _ => None,
    };
    let user = match (user, &known) {
        (Some(user), _) => user.to_owned(),
        (None, Some(known)) => known.clone(),
        (None, None) => default_user(),
    };
    let existing_account = known.as_deref() == Some(user.as_str());
    if !unattend::valid_user(&user) {
        return Err(WindowsInstallError::User(user));
    }
    let reply = agent.execute(
        "guest-exec",
        &serde_json::json!({
            "path": "powershell.exe",
            "arg": ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                    "-Command", generalize_script()],
            "capture-output": false,
        }),
    )?;
    let pid = reply
        .get("pid")
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| {
            WindowsInstallError::Generalize(
                "the guest agent answered guest-exec with something unexpected".into(),
            )
        })?;
    let state = GeneralizeState {
        version: GENERALIZE_VERSION,
        user,
        existing_account,
        step: GeneralizeStep::Running { pid },
    };
    write_generalize(bundle, &state)?;
    Ok(state)
}

/// Follows generalizing while the VM runs: sysprep stopping with an error is
/// recorded, with the start of its error log.
pub fn follow_generalize<S: qmp::ga::Timed>(
    agent: &mut qmp::ga::GuestAgent<S>,
    bundle: &Bundle,
) -> Result<Option<GeneralizeState>, WindowsInstallError> {
    let Some(mut state) = generalize_state(bundle)? else {
        return Ok(None);
    };
    let GeneralizeStep::Running { pid } = state.step else {
        return Ok(Some(state));
    };
    let status = agent.execute("guest-exec-status", &serde_json::json!({"pid": pid}))?;
    let exited = status.get("exited").and_then(serde_json::Value::as_bool) == Some(true);
    let code = status.get("exitcode").and_then(serde_json::Value::as_i64);
    if exited && code != Some(0) {
        let log = crate::tools_status::read_small(agent, SYSPREP_ERRORS, MAX_SYSPREP_LOG)
            .map(|bytes| {
                String::from_utf8_lossy(&bytes)
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\n')
                    .collect::<String>()
                    .trim()
                    .to_owned()
            })
            .filter(|log| !log.is_empty());
        let why = match (code, log) {
            (_, Some(log)) => format!("sysprep failed; its error log begins: {log}"),
            (Some(code), None) => format!("sysprep failed with code {code}"),
            (None, None) => "sysprep failed".to_owned(),
        };
        state.step = GeneralizeStep::Failed { why };
        write_generalize(bundle, &state)?;
    }
    Ok(Some(state))
}

/// The VM is off: generalizing that was running is done (sysprep shut it down).
pub fn generalize_stopped(bundle: &Bundle) -> Result<Option<GeneralizeState>, WindowsInstallError> {
    let Some(mut state) = generalize_state(bundle)? else {
        return Ok(None);
    };
    if matches!(state.step, GeneralizeStep::Running { .. }) {
        state.step = GeneralizeStep::Done;
        write_generalize(bundle, &state)?;
    }
    Ok(Some(state))
}

/// The VM's generalize record when it is generalized (off since sysprep ran).
pub fn generalized(bundle: &Bundle) -> Result<Option<GeneralizeState>, WindowsInstallError> {
    Ok(generalize_state(bundle)?.filter(|s| s.step == GeneralizeStep::Done))
}

/// Gives `clone`, made from the generalized Windows VM `source` (its spec and record),
/// answers for its first start: its own computer name (from its name), the account
/// (the source's, logged on to with its password, or a new one with a new password),
/// kept in the keyring for the clone, and the first-logon script. No key presses:
/// Windows starts from the disk. `clone` may be `source` itself, starting again.
pub fn begin_out_of_box(
    host: &Host,
    clone: &Bundle,
    source: (&VmSpec, &GeneralizeState),
) -> Result<InstallState, WindowsInstallError> {
    let (source_spec, source) = source;
    let spec = clone.spec();
    let choices = Choices {
        user: Some(source.user.clone()),
        ..Choices::default()
    };
    let password = if source.existing_account {
        password(host, source_spec)?.ok_or(WindowsInstallError::NoPassword)?
    } else {
        unattend::generate_password()?
    };
    let mut given = answers(host, spec, &choices, password.clone())?;
    given.install = false;
    given.create_account = !source.existing_account;
    answer_files(&given)?;
    keep_password(host, spec, &password)?;
    let state = InstallState {
        version: STATE_VERSION,
        edition: None,
        ui_language: None,
        user: source.user.clone(),
        product_key: false,
        evaluation: false,
        first_boot_done: true,
        installer: None,
        outcome: None,
        finished: false,
        out_of_box: true,
        existing_account: source.existing_account,
    };
    write_state(clone, &state)?;
    Ok(state)
}

const STATE_VERSION: u32 = 1;

impl InstallState {
    fn choices(&self, product_key: Option<String>) -> Choices {
        Choices {
            edition: self.edition.clone(),
            product_key,
            evaluation: self.evaluation,
            user: Some(self.user.clone()),
            ui_language: self.ui_language.clone(),
        }
    }
}

/// Starts an unattended install for the VM in `bundle`: checks the answers can be
/// written, keeps the account's password (`own`, the user's, else a new one) and any
/// product key in the keyring, and records the install in the bundle.
pub fn begin(
    host: &Host,
    bundle: &Bundle,
    choices: &Choices,
    own: Option<Zeroizing<String>>,
) -> Result<InstallState, WindowsInstallError> {
    let spec = bundle.spec();
    let user = choices.user.clone().unwrap_or_else(default_user);
    let settled = Choices {
        user: Some(user.clone()),
        ..choices.clone()
    };
    // Checks every answer before anything is kept.
    let password = match own {
        Some(own) => own,
        None => unattend::generate_password()?,
    };
    answer_files(&answers(host, spec, &settled, password.clone())?)?;
    keep_password(host, spec, &password)?;
    if let Some(key) = &choices.product_key {
        host.secrets.store()?.set(
            &product_key_name(spec),
            &format!(
                "{} Windows product key: {}",
                vm_core::branding::DISPLAY_NAME,
                spec.name
            ),
            key,
        )?;
    }
    let state = InstallState {
        version: STATE_VERSION,
        edition: choices.edition.clone(),
        ui_language: choices.ui_language.clone(),
        user,
        product_key: choices.product_key.is_some(),
        evaluation: choices.evaluation,
        first_boot_done: false,
        installer: spec.cdroms.iter().find_map(|cdrom| cdrom.image.clone()),
        outcome: None,
        finished: false,
        out_of_box: false,
        existing_account: false,
    };
    write_state(bundle, &state)?;
    Ok(state)
}

/// The edition install `state` puts on the VM `spec`.
pub fn edition_for(spec: &VmSpec, state: &InstallState) -> String {
    state
        .edition
        .clone()
        .unwrap_or_else(|| default_edition(spec.guest.variant.as_deref()).to_owned())
}

/// The install in progress for the VM in `bundle`, if any.
pub fn state(bundle: &Bundle) -> Result<Option<InstallState>, WindowsInstallError> {
    let Some(text) = bundle.install_state()? else {
        return Ok(None);
    };
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| WindowsInstallError::Record(e.to_string()))?;
    vm_core::formats::check_json(
        "The VM's install record",
        &value,
        "version",
        None,
        STATE_VERSION,
    )
    .map_err(WindowsInstallError::Format)?;
    let state: InstallState =
        serde_json::from_value(value).map_err(|e| WindowsInstallError::Record(e.to_string()))?;
    Ok(Some(state))
}

fn write_state(bundle: &Bundle, state: &InstallState) -> Result<(), WindowsInstallError> {
    let text = serde_json::to_string_pretty(state)
        .map_err(|e| WindowsInstallError::Record(e.to_string()))?;
    bundle.write_install_state(&text)?;
    Ok(())
}

/// Records that the install's first boot has happened, so later starts press no keys.
pub fn first_boot_done(bundle: &Bundle) -> Result<(), WindowsInstallError> {
    if let Some(mut state) = state(bundle)?
        && !state.first_boot_done
    {
        state.first_boot_done = true;
        write_state(bundle, &state)?;
    }
    Ok(())
}

/// The answer disk for the install `state` of the VM in `bundle`: an ISO holding the
/// answer file and the first-logon script, from the record and the keyring. It holds
/// the password, so it is written only to the VM's private runtime folder.
pub fn answer_disk(
    host: &Host,
    bundle: &Bundle,
    state: &InstallState,
) -> Result<Zeroizing<Vec<u8>>, WindowsInstallError> {
    let spec = bundle.spec();
    let password = password(host, spec)?.ok_or(WindowsInstallError::NoPassword)?;
    let product_key = if state.product_key {
        let key = host
            .secrets
            .store()?
            .get(&product_key_name(spec))?
            .ok_or(WindowsInstallError::NoProductKey)?;
        Some(key.as_str().to_owned())
    } else {
        None
    };
    let mut given = answers(host, spec, &state.choices(product_key), password)?;
    given.install = !state.out_of_box;
    given.create_account = !state.existing_account;
    let files = answer_files(&given)?;
    let listed: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    Ok(Zeroizing::new(seed::iso::image(ANSWER_LABEL, &listed)?))
}

/// Whether a fresh start of `spec` gets the drivers disk (UI.24): a Windows on x86
/// being installed by hand onto a virtio disk (the launcher asks only when no unattended
/// install runs, whose answer disk lists the drivers): a CD/DVD drive to boot from with an image in
/// it, virtio-win for the VM (the host's, put in the tools drive at start, or one in its
/// own drives), and its first disk a virtio one with no partition table yet. Once Setup
/// has partitioned that disk, later starts go without it.
pub fn wants_drivers_disk(host: &Host, bundle: &Bundle) -> bool {
    let spec = bundle.spec();
    if spec.guest.family != spec::GuestFamily::Windows || spec.arch != spec::Arch::X86_64 {
        return false;
    }
    let installer = spec
        .cdroms
        .iter()
        .any(|cdrom| cdrom.image.is_some() && cdrom.boot_order.is_some());
    let Some(first) = spec
        .disks
        .iter()
        .min_by_key(|disk| disk.boot_order.unwrap_or(u32::MAX))
    else {
        return false;
    };
    if !installer || !virtio_bus(first.bus) {
        return false;
    }
    let virtio_win = (spec.tools_at_start && host.virtio_win.is_ok())
        || crate::guest_tools::newest_of(
            spec.cdroms
                .iter()
                .filter_map(|cdrom| cdrom.image.as_deref())
                .map(Path::new),
        )
        .is_some();
    virtio_win && bundle::is_unpartitioned(&bundle.path_of(&first.file)).unwrap_or(false)
}

/// The drivers disk for `spec`: an ISO whose `autounattend.xml` only tells Setup where
/// virtio-win's storage and network drivers are ([`unattend::drivers_only`]), so the
/// virtio disk is listed without "Load driver" and Setup asks everything else. It holds
/// no secret.
pub fn drivers_disk(spec: &VmSpec) -> Result<Vec<u8>, WindowsInstallError> {
    let drivers = unattend::Drivers {
        versions: driver_versions(spec.guest.variant.as_deref()),
        folders: ["vioscsi", "viostor", "NetKVM"].map(str::to_owned).to_vec(),
        letters: DRIVER_LETTERS.to_vec(),
    };
    let xml = unattend::drivers_only(unattend::Arch::Amd64, &drivers)?;
    Ok(seed::iso::image(
        DRIVERS_LABEL,
        &[(ANSWER_FILE, xml.as_bytes())],
    )?)
}

#[cfg(test)]
mod tests;
