//! Windows Setup answer files (M5.4), written without outside tools.
//!
//! [`autounattend`] writes the `autounattend.xml` Setup reads from any drive at start:
//!
//! - **windowsPE**: the languages, the virtio drivers' folders (so Setup sees a virtio
//!   disk without "Load driver"), the whole first disk wiped and partitioned (GPT for
//!   UEFI: EFI, MSR, Windows; MBR for BIOS: System, Windows), the edition picked by
//!   name, and the licence terms accepted. A product key is optional: without one, the
//!   edition's KMS client setup key Microsoft publishes is used where there is one, which
//!   installs but doesn't activate (the user activates with their own licence after).
//! - **specialize**: the computer name and time zone.
//! - **oobeSystem**: the out-of-box pages hidden, a local administrator account with the
//!   password given, one automatic logon, and at that logon the first-logon script
//!   ([`first_logon_script`]), found on whichever drive holds it.
//!
//! The first-logon script installs the guest tools from whichever drive holds them,
//! turns Remote Desktop and its firewall rule on, and writes its progress to a state
//! file the host reads through the guest agent.
//!
//! Every value is checked, then escaped: names are limited to characters Windows takes,
//! and anything that goes into the XML is escaped all the same.

pub mod zones;

use zeroize::Zeroizing;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("no random numbers: {0}")]
    Random(String),
}

/// How the VM boots, which decides the disk's layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Firmware {
    /// GPT: EFI system partition, MSR, Windows.
    Uefi,
    /// MBR: an active System partition, Windows.
    Bios,
}

/// The processor architecture, as Setup's components name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    Amd64,
    Arm64,
}

impl Arch {
    fn as_str(self) -> &'static str {
        match self {
            Self::Amd64 => "amd64",
            Self::Arm64 => "arm64",
        }
    }
}

/// Where Setup looks for drivers in WinPE: `<letter>:\<folder>\<version>\<arch>` for
/// each letter, version and folder (a path that isn't there is skipped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drivers {
    /// virtio-win's folders for this Windows: `w11`, `w10`, `2k25`, `2k22`, ...; several
    /// when the Windows isn't known, the best first.
    pub versions: Vec<String>,
    /// The driver folders: storage, network, balloon, serial.
    pub folders: Vec<String>,
    /// The drive letters the drivers' disk may get in WinPE.
    pub letters: Vec<char>,
}

/// Everything the answer file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answers {
    pub arch: Arch,
    pub firmware: Firmware,
    /// The edition, as its image's name in `install.wim` (`Windows 11 Pro`,
    /// `Windows Server 2025 SERVERSTANDARD`, ...).
    pub edition: String,
    /// The user's own product key; when `None`, [`generic_setup_code`]'s, if any.
    pub product_key: Option<String>,
    /// Microsoft's evaluation media: no product key at all. Evaluation editions take
    /// none, and Setup given one finds "No images are available".
    pub evaluation: bool,
    /// Setup's language: one the installation media has (`en-US` for most).
    pub ui_language: String,
    /// Formats and keyboard, such as the host's (`de-DE`).
    pub locale: String,
    /// A Windows time zone id ([`windows_zone`]).
    pub time_zone: String,
    /// See [`computer_name_for`].
    pub computer_name: String,
    /// The local administrator account ([`valid_user`]).
    pub user: String,
    pub password: Zeroizing<String>,
    pub drivers: Option<Drivers>,
    /// The first-logon script's file name on the answer disk.
    pub first_logon: String,
    /// Whether Setup installs Windows: the windowsPE pass (languages, drivers, wiping and
    /// partitioning the disk, the image, the licence). Off for a generalized Windows'
    /// first start (a clone's): only its specialize and out-of-box passes run, and the
    /// disk is never touched.
    pub install: bool,
    /// Whether the out-of-box pass creates the account. Off for a clone of a template
    /// whose account already exists (sysprep keeps local accounts): it only logs on.
    pub create_account: bool,
}

/// The KMS client setup codes Microsoft publishes (learn.microsoft.com, "Key Management
/// Services (KMS) client activation and product keys", read 10 Dec 2026), by the image
/// name in `install.wim`. They install an edition without asking; they don't activate it.
const SETUP_CODES: &[(&str, &str)] = &[
    ("Windows 11 Pro", "W269N-WFGWX-YVC9B-4J6C9-T83GX"),
    ("Windows 11 Pro N", "MH37W-N47XK-V7XM9-C7227-GCQG9"),
    (
        "Windows 11 Pro for Workstations",
        "NRG8B-VKK3Q-CXVCJ-9G2XF-6Q84J",
    ),
    ("Windows 11 Pro Education", "6TP4R-GNPTD-KYYHQ-7B7DP-J447Y"),
    ("Windows 11 Education", "NW6C2-QMPVW-D7KKK-3GKT6-VCFB2"),
    ("Windows 11 Enterprise", "NPPR9-FWDCX-D2C8J-H872K-2YT43"),
    ("Windows 10 Pro", "W269N-WFGWX-YVC9B-4J6C9-T83GX"),
    ("Windows 10 Pro N", "MH37W-N47XK-V7XM9-C7227-GCQG9"),
    (
        "Windows 10 Pro for Workstations",
        "NRG8B-VKK3Q-CXVCJ-9G2XF-6Q84J",
    ),
    ("Windows 10 Pro Education", "6TP4R-GNPTD-KYYHQ-7B7DP-J447Y"),
    ("Windows 10 Education", "NW6C2-QMPVW-D7KKK-3GKT6-VCFB2"),
    ("Windows 10 Enterprise", "NPPR9-FWDCX-D2C8J-H872K-2YT43"),
    (
        "Windows 10 Enterprise LTSC 2021",
        "M7XTQ-FN8P6-TTKYV-9D4CC-J462D",
    ),
    (
        "Windows 10 Enterprise N LTSC 2021",
        "92NFX-8DJQP-P6BBQ-THF9C-7CG2H",
    ),
    (
        "Windows Server 2025 SERVERSTANDARD",
        "TVRH6-WHNXV-R9WG3-9XRFY-MY832",
    ),
    (
        "Windows Server 2025 SERVERSTANDARDCORE",
        "TVRH6-WHNXV-R9WG3-9XRFY-MY832",
    ),
    (
        "Windows Server 2025 SERVERDATACENTER",
        "D764K-2NDRG-47T6Q-P8T8W-YP6DF",
    ),
    (
        "Windows Server 2025 SERVERDATACENTERCORE",
        "D764K-2NDRG-47T6Q-P8T8W-YP6DF",
    ),
    (
        "Windows Server 2022 SERVERSTANDARD",
        "VDYBN-27WPP-V4HQT-9VMD4-VMK7H",
    ),
    (
        "Windows Server 2022 SERVERSTANDARDCORE",
        "VDYBN-27WPP-V4HQT-9VMD4-VMK7H",
    ),
    (
        "Windows Server 2022 SERVERDATACENTER",
        "WX4NM-KYWYW-QJJR4-XV3QB-6VM33",
    ),
    (
        "Windows Server 2022 SERVERDATACENTERCORE",
        "WX4NM-KYWYW-QJJR4-XV3QB-6VM33",
    ),
    (
        "Windows Server 2019 SERVERSTANDARD",
        "N69G4-B89J2-4G8F4-WWYCC-J464C",
    ),
    (
        "Windows Server 2019 SERVERSTANDARDCORE",
        "N69G4-B89J2-4G8F4-WWYCC-J464C",
    ),
    (
        "Windows Server 2019 SERVERDATACENTER",
        "WMDGN-G9PQG-XVVXX-R3X43-63DFG",
    ),
    (
        "Windows Server 2019 SERVERDATACENTERCORE",
        "WMDGN-G9PQG-XVVXX-R3X43-63DFG",
    ),
];

/// Microsoft's published setup code for `edition`, if it has one (Home has none).
pub fn generic_setup_code(edition: &str) -> Option<&'static str> {
    SETUP_CODES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(edition))
        .map(|&(_, code)| code)
}

/// IANA names CLDR still lists under an older name.
const RENAMED: &[(&str, &str)] = &[
    ("America/Argentina/Buenos_Aires", "America/Buenos_Aires"),
    ("America/Indiana/Indianapolis", "America/Indianapolis"),
    ("America/Kentucky/Louisville", "America/Louisville"),
    ("America/Nuuk", "America/Godthab"),
    ("Asia/Ho_Chi_Minh", "Asia/Saigon"),
    ("Asia/Kathmandu", "Asia/Katmandu"),
    ("Asia/Kolkata", "Asia/Calcutta"),
    ("Asia/Yangon", "Asia/Rangoon"),
    ("Atlantic/Faroe", "Atlantic/Faeroe"),
    ("Europe/Kyiv", "Europe/Kiev"),
    ("Pacific/Kanton", "Pacific/Enderbury"),
    ("UTC", "Etc/UTC"),
];

/// The Windows time zone id for an IANA name (`Europe/Berlin`: `W. Europe Standard
/// Time`), from CLDR's table.
pub fn windows_zone(iana: &str) -> Option<&'static str> {
    let name = RENAMED
        .iter()
        .find(|(new, _)| *new == iana)
        .map_or(iana, |&(_, old)| old);
    zones::ZONES
        .binary_search_by(|(key, _)| (*key).cmp(name))
        .ok()
        .and_then(|at| zones::ZONES.get(at))
        .map(|&(_, windows)| windows)
}

fn valid_zone(id: &str) -> bool {
    zones::ZONES.iter().any(|&(_, windows)| windows == id)
}

/// A language tag Windows takes: `en-US`, `sr-Latn-RS`.
pub fn valid_locale(tag: &str) -> bool {
    let parts: Vec<&str> = tag.split('-').collect();
    let language =
        |p: &str| (2..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_lowercase());
    let script = |p: &str| {
        p.len() == 4
            && p.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
            && p.bytes().skip(1).all(|b| b.is_ascii_lowercase())
    };
    let region = |p: &str| p.len() == 2 && p.bytes().all(|b| b.is_ascii_uppercase());
    match parts.as_slice() {
        [l, r] => language(l) && region(r),
        [l, s, r] => language(l) && script(s) && region(r),
        _ => false,
    }
}

/// A POSIX locale (`de_DE.UTF-8`, `en_US`) as a Windows language tag (`de-DE`).
pub fn locale_from_posix(posix: &str) -> Option<String> {
    let base = posix.split(['.', '@']).next().unwrap_or_default();
    let tag = base.replace('_', "-");
    valid_locale(&tag).then_some(tag)
}

/// Names Windows keeps for itself.
const RESERVED_USERS: &[&str] = &[
    "administrator",
    "guest",
    "defaultaccount",
    "wdagutilityaccount",
    "system",
    "everyone",
];

/// Whether `name` can be the local account: 1 to 20 characters, a letter first, then
/// letters, digits, `.`, `_` or `-`; not one Windows keeps for itself.
pub fn valid_user(name: &str) -> bool {
    let mut bytes = name.bytes();
    (1..=20).contains(&name.len())
        && bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !name.ends_with('.')
        && !RESERVED_USERS.contains(&name.to_ascii_lowercase().as_str())
}

/// Whether `name` can be a computer name: 1 to 15 letters, digits or `-`, not all digits,
/// not starting or ending with `-`.
pub fn valid_computer_name(name: &str) -> bool {
    (1..=15).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !name.bytes().all(|b| b.is_ascii_digit())
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// A computer name from a VM name: letters, digits and `-`, at most 15, in upper case
/// as Windows shows them; `WINDOWS` when nothing is left.
pub fn computer_name_for(vm_name: &str) -> String {
    let mut name = String::new();
    for c in vm_name.chars() {
        if c.is_ascii_alphanumeric() {
            name.push(c.to_ascii_uppercase());
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    let name: String = name.chars().take(15).collect();
    let name = name.trim_end_matches('-');
    if valid_computer_name(name) {
        name.to_owned()
    } else {
        "WINDOWS".to_owned()
    }
}

fn valid_product_key(key: &str) -> bool {
    let groups: Vec<&str> = key.split('-').collect();
    groups.len() == 5
        && groups.iter().all(|g| {
            g.len() == 5
                && g.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
}

/// Characters a generated password is made of: no look-alikes (0 O 1 l I), and none
/// that a shell, cmd or XML treats specially.
const PASSWORD_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789-_.@#";
const PASSWORD_LEN: usize = 20;

/// A new random password of 20 characters, with upper and lower case letters, a digit
/// and a symbol, as Windows' complexity rules want.
pub fn generate_password() -> Result<Zeroizing<String>, Error> {
    loop {
        let mut password = Zeroizing::new(String::with_capacity(PASSWORD_LEN));
        let mut random = Zeroizing::new([0_u8; 64]);
        getrandom::fill(random.as_mut()).map_err(|e| Error::Random(e.to_string()))?;
        // Rejection sampling keeps every character equally likely.
        let limit = 256 - 256 % PASSWORD_CHARS.len();
        for &byte in random.iter() {
            if password.len() == PASSWORD_LEN {
                break;
            }
            if usize::from(byte) < limit
                && let Some(&c) = PASSWORD_CHARS.get(usize::from(byte) % PASSWORD_CHARS.len())
            {
                password.push(char::from(c));
            }
        }
        let has = |f: fn(&u8) -> bool| password.as_bytes().iter().any(f);
        if password.len() == PASSWORD_LEN
            && has(u8::is_ascii_uppercase)
            && has(u8::is_ascii_lowercase)
            && has(u8::is_ascii_digit)
            && has(|b| !b.is_ascii_alphanumeric())
        {
            return Ok(password);
        }
    }
}

fn valid_password(password: &str) -> bool {
    (1..=127).contains(&password.len()) && password.chars().all(|c| !c.is_control())
}

/// A plain value for a file name or a Windows path: letters, digits, `\`, `:`, `.`, `_`,
/// `-` and spaces (none that PowerShell's single quotes or XML treat specially).
fn valid_plain(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 200
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'\\' | b':' | b'.' | b'_' | b'-' | b' ')
        })
}

/// `text` escaped for XML text and attribute values.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

impl Answers {
    fn check(&self) -> Result<(), Error> {
        let edition_ok = !self.edition.is_empty()
            && self.edition.len() <= 100
            && self.edition.chars().all(|c| !c.is_control());
        if !edition_ok {
            return Err(Error::Invalid("edition"));
        }
        if self
            .product_key
            .as_deref()
            .is_some_and(|key| !valid_product_key(key))
        {
            return Err(Error::Invalid("product key"));
        }
        if !valid_locale(&self.ui_language) {
            return Err(Error::Invalid("Setup language"));
        }
        if !valid_locale(&self.locale) {
            return Err(Error::Invalid("locale"));
        }
        if !valid_zone(&self.time_zone) {
            return Err(Error::Invalid("time zone"));
        }
        if !valid_computer_name(&self.computer_name) {
            return Err(Error::Invalid("computer name"));
        }
        if !valid_user(&self.user) {
            return Err(Error::Invalid("account name"));
        }
        if !valid_password(&self.password) {
            return Err(Error::Invalid("password"));
        }
        if let Some(drivers) = &self.drivers {
            drivers.check()?;
        }
        if !valid_plain(&self.first_logon) || self.first_logon.contains(['\\', ':']) {
            return Err(Error::Invalid("first-logon script name"));
        }
        Ok(())
    }
}

impl Drivers {
    fn check(&self) -> Result<(), Error> {
        let plain = |f: &String| valid_plain(f) && !f.contains([':', '\\']);
        let ok = !self.versions.is_empty()
            && self.versions.iter().all(plain)
            && !self.folders.is_empty()
            && self.folders.iter().all(plain)
            && !self.letters.is_empty()
            && self.letters.iter().all(char::is_ascii_uppercase);
        if ok {
            Ok(())
        } else {
            Err(Error::Invalid("driver paths"))
        }
    }
}

/// A component's opening tag.
fn component(out: &mut String, name: &str, arch: Arch) {
    out.push_str(&format!(
        "    <component name=\"{name}\" processorArchitecture=\"{}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n",
        arch.as_str()
    ));
}

fn element(out: &mut String, indent: usize, name: &str, value: &str) {
    out.push_str(&format!(
        "{}<{name}>{}</{name}>\n",
        " ".repeat(indent),
        escape(value)
    ));
}

fn locales(out: &mut String, answers: &Answers) {
    element(out, 6, "InputLocale", &answers.locale);
    element(out, 6, "SystemLocale", &answers.locale);
    element(out, 6, "UILanguage", &answers.ui_language);
    element(out, 6, "UserLocale", &answers.locale);
}

fn password(out: &mut String, indent: usize, password: &str) {
    secret(out, indent, "Password", password);
}

/// `<tag>` holding `password` as plain text (Setup hides it once read).
fn secret(out: &mut String, indent: usize, tag: &str, password: &str) {
    let pad = " ".repeat(indent);
    out.push_str(&format!("{pad}<{tag}>\n"));
    element(out, indent + 2, "Value", password);
    element(out, indent + 2, "PlainText", "true");
    out.push_str(&format!("{pad}</{tag}>\n"));
}

/// The longest first-logon command line Windows runs: it runs them from the `RunOnce`
/// key, which silently skips a command line of 260 characters or more.
pub const MAX_LOGON_COMMAND: usize = 259;

/// The command the first logon runs: PowerShell, finding the drive that holds the
/// script and running it. Kept under [`MAX_LOGON_COMMAND`]; the script's name (letters,
/// digits, `.`, `_`, `-`) needs no quoting.
pub fn first_logon_command(script: &str) -> Result<String, Error> {
    if !valid_plain(script) || script.contains(['\\', ':', ' ']) {
        return Err(Error::Invalid("first-logon script name"));
    }
    let command = format!(
        "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command \"Get-PSDrive -PSProvider FileSystem|ForEach-Object{{$s=$_.Root+'{script}';if(Test-Path -LiteralPath $s){{& $s}}}}\""
    );
    if command.len() > MAX_LOGON_COMMAND {
        return Err(Error::Invalid("first-logon script name (too long)"));
    }
    Ok(command)
}

/// The answer file.
pub fn autounattend(answers: &Answers) -> Result<Zeroizing<String>, Error> {
    answers.check()?;
    let mut out = Zeroizing::new(String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">\n",
    ));

    if answers.install {
        windows_pe(&mut out, answers)?;
    }
    specialize_and_oobe(&mut out, answers)?;
    Ok(out)
}

/// An answer file that only tells Setup where the drivers are, for a Windows installed by
/// hand (UI.24): Setup loads them as it starts, so a virtio disk is listed without "Load
/// driver", and asks every other question itself. It holds no secret.
pub fn drivers_only(arch: Arch, drivers: &Drivers) -> Result<String, Error> {
    drivers.check()?;
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">\n",
    );
    out.push_str("  <settings pass=\"windowsPE\">\n");
    driver_paths(&mut out, arch, drivers);
    out.push_str("  </settings>\n</unattend>\n");
    Ok(out)
}

/// The component listing `drivers`' folders.
fn driver_paths(out: &mut String, arch: Arch, drivers: &Drivers) {
    component(out, "Microsoft-Windows-PnpCustomizationsWinPE", arch);
    out.push_str("      <DriverPaths>\n");
    let mut key = 0;
    for letter in &drivers.letters {
        for version in &drivers.versions {
            for folder in &drivers.folders {
                key += 1;
                out.push_str(&format!(
                    "        <PathAndCredentials wcm:action=\"add\" wcm:keyValue=\"{key}\">\n"
                ));
                element(
                    out,
                    10,
                    "Path",
                    &format!("{letter}:\\{folder}\\{version}\\{}", arch.as_str()),
                );
                out.push_str("        </PathAndCredentials>\n");
            }
        }
    }
    out.push_str("      </DriverPaths>\n    </component>\n");
}

/// The windowsPE pass: languages, drivers, the disk, the image, the licence.
fn windows_pe(out: &mut String, answers: &Answers) -> Result<(), Error> {
    let arch = answers.arch;
    out.push_str("  <settings pass=\"windowsPE\">\n");
    component(out, "Microsoft-Windows-International-Core-WinPE", arch);
    out.push_str("      <SetupUILanguage>\n");
    element(out, 8, "UILanguage", &answers.ui_language);
    out.push_str("      </SetupUILanguage>\n");
    locales(out, answers);
    out.push_str("    </component>\n");
    if let Some(drivers) = &answers.drivers {
        driver_paths(out, arch, drivers);
    }
    component(out, "Microsoft-Windows-Setup", arch);
    let (partitions, windows_partition): (&[(&str, Option<u32>)], u32) = match answers.firmware {
        Firmware::Uefi => (
            &[("EFI", Some(100)), ("MSR", Some(16)), ("Primary", None)],
            3,
        ),
        Firmware::Bios => (&[("Primary", Some(100)), ("Primary", None)], 2),
    };
    out.push_str(
        "      <DiskConfiguration>\n        <Disk wcm:action=\"add\">\n          <DiskID>0</DiskID>\n          <WillWipeDisk>true</WillWipeDisk>\n          <CreatePartitions>\n",
    );
    for (order, (kind, size)) in (1..).zip(partitions.iter()) {
        out.push_str("            <CreatePartition wcm:action=\"add\">\n");
        element(out, 14, "Order", &order.to_string());
        element(out, 14, "Type", kind);
        match size {
            Some(mib) => element(out, 14, "Size", &mib.to_string()),
            None => element(out, 14, "Extend", "true"),
        }
        out.push_str("            </CreatePartition>\n");
    }
    out.push_str("          </CreatePartitions>\n          <ModifyPartitions>\n");
    // The system partition, then Windows' (the MSR is never formatted).
    let system = match answers.firmware {
        Firmware::Uefi => [("1", "FAT32", "System", None)],
        Firmware::Bios => [("1", "NTFS", "System", Some(true))],
    };
    let windows = windows_partition.to_string();
    let modify = [system[0], (windows.as_str(), "NTFS", "Windows", None)];
    for (order, (id, format, label, active)) in (1..).zip(modify) {
        out.push_str("            <ModifyPartition wcm:action=\"add\">\n");
        element(out, 14, "Order", &order.to_string());
        element(out, 14, "PartitionID", id);
        element(out, 14, "Format", format);
        element(out, 14, "Label", label);
        if label == "Windows" {
            element(out, 14, "Letter", "C");
        }
        if active == Some(true) {
            element(out, 14, "Active", "true");
        }
        out.push_str("            </ModifyPartition>\n");
    }
    out.push_str("          </ModifyPartitions>\n        </Disk>\n      </DiskConfiguration>\n");
    out.push_str("      <ImageInstall>\n        <OSImage>\n          <InstallFrom>\n            <MetaData wcm:action=\"add\">\n");
    element(out, 14, "Key", "/IMAGE/NAME");
    element(out, 14, "Value", &answers.edition);
    out.push_str("            </MetaData>\n          </InstallFrom>\n          <InstallTo>\n");
    element(out, 12, "DiskID", "0");
    element(out, 12, "PartitionID", &windows);
    out.push_str("          </InstallTo>\n        </OSImage>\n      </ImageInstall>\n");
    out.push_str("      <UserData>\n");
    // Without a key (evaluation media, which take none, or Home) the element is left
    // out: an empty one, or one for another edition, leaves Setup with "No images are
    // available".
    if let Some(code) = answers
        .product_key
        .as_deref()
        .or_else(|| generic_setup_code(&answers.edition))
        .filter(|code| !code.is_empty() && !answers.evaluation)
    {
        out.push_str("        <ProductKey>\n");
        element(out, 10, "Key", code);
        element(out, 10, "WillShowUI", "OnError");
        out.push_str("        </ProductKey>\n");
    }
    element(out, 8, "AcceptEula", "true");
    out.push_str("      </UserData>\n    </component>\n  </settings>\n");
    Ok(())
}

/// The specialize pass (the computer's name and time zone) and the out-of-box one.
fn specialize_and_oobe(out: &mut String, answers: &Answers) -> Result<(), Error> {
    let arch = answers.arch;
    // specialize: the computer's name and time zone.
    out.push_str("  <settings pass=\"specialize\">\n");
    component(out, "Microsoft-Windows-Shell-Setup", arch);
    element(out, 6, "ComputerName", &answers.computer_name);
    element(out, 6, "TimeZone", &answers.time_zone);
    out.push_str("    </component>\n  </settings>\n");

    // oobeSystem: no questions, the account, one logon that runs the script.
    out.push_str("  <settings pass=\"oobeSystem\">\n");
    component(out, "Microsoft-Windows-International-Core", arch);
    locales(out, answers);
    out.push_str("    </component>\n");
    component(out, "Microsoft-Windows-Shell-Setup", arch);
    out.push_str("      <OOBE>\n");
    for page in [
        "HideEULAPage",
        "HideOEMRegistrationScreen",
        "HideOnlineAccountScreens",
        "HideWirelessSetupInOOBE",
    ] {
        element(out, 8, page, "true");
    }
    element(out, 8, "ProtectYourPC", "3");
    out.push_str("      </OOBE>\n");
    // The built-in Administrator gets the account's password too: Windows Server asks
    // for one at every out-of-box start (a generalized clone's as well) unless given
    // it, and client Windows keeps that account turned off.
    out.push_str("      <UserAccounts>\n");
    secret(out, 8, "AdministratorPassword", &answers.password);
    if answers.create_account {
        out.push_str("        <LocalAccounts>\n          <LocalAccount wcm:action=\"add\">\n");
        element(out, 12, "Name", &answers.user);
        element(out, 12, "Group", "Administrators");
        password(out, 12, &answers.password);
        out.push_str("          </LocalAccount>\n        </LocalAccounts>\n");
    }
    out.push_str("      </UserAccounts>\n");
    out.push_str("      <AutoLogon>\n");
    element(out, 8, "Enabled", "true");
    element(out, 8, "LogonCount", "1");
    element(out, 8, "Username", &answers.user);
    password(out, 8, &answers.password);
    out.push_str("      </AutoLogon>\n      <FirstLogonCommands>\n        <SynchronousCommand wcm:action=\"add\">\n");
    element(out, 10, "Order", "1");
    element(
        out,
        10,
        "CommandLine",
        &first_logon_command(&answers.first_logon)?,
    );
    element(out, 10, "Description", "Guest tools and Remote Desktop");
    out.push_str("        </SynchronousCommand>\n      </FirstLogonCommands>\n    </component>\n  </settings>\n</unattend>\n");
    Ok(())
}

/// The first-logon script: installs the guest tools (`installer`, found on any drive,
/// run with `/install /quiet /norestart`), turns Remote Desktop and its firewall rule on,
/// and writes where it is to `<marker>\install-state`: `tools`, `remote-desktop`, then
/// `done`, or `failed: <why>`.
pub fn first_logon_script(installer: &str, marker: &str) -> Result<String, Error> {
    if !valid_plain(installer) || installer.contains(['\\', ':']) {
        return Err(Error::Invalid("installer name"));
    }
    if !valid_plain(marker) {
        return Err(Error::Invalid("marker folder"));
    }
    Ok(format!(
        "# Run once at the first logon of an unattended install.\r\n\
         $ErrorActionPreference = 'Continue'\r\n\
         $marker = '{marker}'\r\n\
         New-Item -ItemType Directory -Force -Path $marker | Out-Null\r\n\
         function Set-State($state) {{ Set-Content -LiteralPath (Join-Path $marker 'install-state') -Value $state }}\r\n\
         Set-State 'tools'\r\n\
         $code = 0\r\n\
         $d = Get-PSDrive -PSProvider FileSystem | Where-Object {{ Test-Path -LiteralPath ($_.Root + '{installer}') }} | Select-Object -First 1\r\n\
         if ($d) {{\r\n\
         \x20   $p = Start-Process -FilePath ($d.Root + '{installer}') -ArgumentList '/install','/quiet','/norestart' -Wait -PassThru\r\n\
         \x20   $code = $p.ExitCode\r\n\
         }}\r\n\
         Set-State 'remote-desktop'\r\n\
         Set-ItemProperty -Path 'HKLM:\\System\\CurrentControlSet\\Control\\Terminal Server' -Name fDenyTSConnections -Value 0\r\n\
         Enable-NetFirewallRule -Group '@FirewallAPI.dll,-28752'\r\n\
         # 3010: installed, a restart finishes it.\r\n\
         if ($code -ne 0 -and $code -ne 3010) {{ Set-State \"failed: the guest tools installer said $code\" }} else {{ Set-State 'done' }}\r\n"
    ))
}

#[cfg(test)]
mod tests;
