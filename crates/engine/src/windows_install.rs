//! Unattended Windows installs (M5.4): the answers for a VM, from its spec, the user's
//! choices and this host (its locale and time zone, virtio-win), with the account's
//! password generated and kept only in the OS keyring.
//!
//! [`answer_files`] gives the files the answer disk holds (M5.5 puts them on it):
//! `autounattend.xml` and the first-logon script.

use std::path::Path;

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
}

/// What the user chooses; everything else comes from the VM and this host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices {
    /// The edition's image name; by default the catalog OS's ([`default_edition`]).
    pub edition: Option<String>,
    /// The user's own product key, if any.
    pub product_key: Option<String>,
    /// The account; by default the host user's name ([`default_user`]).
    pub user: Option<String>,
    /// Setup's language, one the ISO has; by default `en-US`.
    pub ui_language: Option<String>,
}

/// The answer file's name, which Setup looks for on every drive.
pub const ANSWER_FILE: &str = "autounattend.xml";

/// The first-logon script's name on the answer disk.
pub fn first_logon_name() -> String {
    format!("{}-first-logon.ps1", vm_core::branding::DIR_NAME)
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

/// virtio-win's folder for a catalog OS's drivers.
fn driver_version(variant: Option<&str>) -> &'static str {
    match variant {
        Some("windows-10") => "w10",
        Some("windows-server-2025") => "2k25",
        Some("windows-server-2022") => "2k22",
        _ => "w11",
    }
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
    format!("windows-password-{}", spec.id)
}

/// Makes a new password for the VM's account and keeps it in the keyring.
pub fn new_password(host: &Host, spec: &VmSpec) -> Result<Zeroizing<String>, WindowsInstallError> {
    let password = unattend::generate_password()?;
    host.secrets.store()?.set(
        &secret_name(spec),
        &format!(
            "{} Windows account: {}",
            vm_core::branding::DISPLAY_NAME,
            spec.name
        ),
        &password,
    )?;
    Ok(password)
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
    let virtio = spec.disks.iter().any(|d| d.bus == DiskBus::VirtioScsi);
    let drivers = (virtio && host.virtio_win.is_ok()).then(|| unattend::Drivers {
        version: driver_version(variant).to_owned(),
        // Storage (virtio-scsi and virtio-blk), network, balloon, serial (the agent).
        folders: ["vioscsi", "viostor", "NetKVM", "Balloon", "vioserial"]
            .map(str::to_owned)
            .to_vec(),
        // Setup's own media takes one letter and the answer disk another: the
        // drivers' disk is among the next few.
        letters: vec!['D', 'E', 'F', 'G', 'H'],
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
    })
}

/// A file for the answer disk: its name and bytes.
pub type AnswerFile = (String, Zeroizing<Vec<u8>>);

/// The answer disk's files, by name: `autounattend.xml` (it holds the password) and the
/// first-logon script.
pub fn answer_files(answers: &unattend::Answers) -> Result<Vec<AnswerFile>, WindowsInstallError> {
    let xml = unattend::autounattend(answers)?;
    let script = unattend::first_logon_script(crate::guest_tools::INSTALLER, &marker_folder())?;
    Ok(vec![
        (
            ANSWER_FILE.to_owned(),
            Zeroizing::new(xml.as_bytes().to_vec()),
        ),
        (
            answers.first_logon.clone(),
            Zeroizing::new(script.into_bytes()),
        ),
    ])
}

#[cfg(test)]
mod tests;
