//! Finding UEFI firmware through QEMU's firmware descriptor files.
//!
//! Distributions install OVMF and AAVMF in different places under different names, so
//! paths are never hardcoded. QEMU defines JSON descriptor files for this
//! (`docs/interop/firmware.json`), installed in `/usr/share/qemu/firmware` and
//! overridable from `/etc/qemu/firmware` and `~/.config/qemu/firmware`; libvirt reads
//! the same files. A file in a later folder with the same name replaces an earlier one,
//! and an empty file hides it. Lower file names win, as the numeric prefixes intend.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use spec::Arch;

/// Descriptor files bigger than this are skipped; real ones are about 1 KiB.
const MAX_DESCRIPTOR_LEN: u64 = 64 * 1024;

/// One usable UEFI firmware build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Firmware {
    /// The descriptor's file name, such as `40-edk2-x86_64-secure-enrolled.json`.
    pub name: String,
    pub description: String,
    pub arch: Arch,
    /// Machine type globs it supports, such as `pc-q35-*`.
    pub machines: Vec<String>,
    /// The read-only firmware code.
    pub code: PathBuf,
    /// The template copied into a new VM's UEFI variables file.
    pub vars_template: PathBuf,
    pub features: Vec<String>,
}

impl Firmware {
    pub fn has(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }

    /// Secure Boot firmware needs SMM on, and its flash marked secure.
    pub fn requires_smm(&self) -> bool {
        self.has("requires-smm")
    }

    fn supports_machine(&self, machine: &str) -> bool {
        self.machines.iter().any(|glob| glob_matches(glob, machine))
    }
}

/// The folders searched, from lowest to highest precedence.
pub fn default_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/usr/share/qemu/firmware"),
        PathBuf::from("/etc/qemu/firmware"),
    ];
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    if let Some(config) = config {
        dirs.push(config.join("qemu/firmware"));
    }
    dirs
}

/// Reads every usable descriptor in `dirs` (lowest precedence first), sorted by file
/// name. Unreadable, oversized, malformed and non-UEFI descriptors are skipped.
pub fn load(dirs: &[PathBuf]) -> Vec<Firmware> {
    let mut by_name: BTreeMap<String, PathBuf> = BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".json") {
                by_name.insert(name, entry.path());
            }
        }
    }
    by_name
        .into_iter()
        .filter_map(|(name, path)| read_descriptor(&name, &path))
        .collect()
}

fn read_descriptor(name: &str, path: &Path) -> Option<Firmware> {
    let metadata = std::fs::metadata(path).ok()?;
    if metadata.len() == 0 || metadata.len() > MAX_DESCRIPTOR_LEN {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    parse_descriptor(name, &text)
}

/// Reads one descriptor; `None` if it isn't usable UEFI flash firmware.
pub fn parse_descriptor(name: &str, text: &str) -> Option<Firmware> {
    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    struct Wire {
        #[serde(default)]
        description: String,
        interface_types: Vec<String>,
        mapping: Mapping,
        targets: Vec<Target>,
        #[serde(default)]
        features: Vec<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    struct Mapping {
        device: String,
        executable: Option<FlashFile>,
        nvram_template: Option<FlashFile>,
    }
    #[derive(Deserialize)]
    struct FlashFile {
        filename: PathBuf,
        #[serde(default)]
        format: Option<String>,
    }
    #[derive(Deserialize)]
    struct Target {
        architecture: String,
        machines: Vec<String>,
    }

    let wire: Wire = serde_json::from_str(text).ok()?;
    if !wire.interface_types.iter().any(|t| t == "uefi") || wire.mapping.device != "flash" {
        return None;
    }
    let code = wire.mapping.executable?;
    let vars = wire.mapping.nvram_template?;
    let raw = |f: &FlashFile| f.format.as_deref().is_none_or(|format| format == "raw");
    if !raw(&code) || !raw(&vars) || !code.filename.is_absolute() || !vars.filename.is_absolute() {
        return None;
    }
    // Firmware built only for confidential computing can't boot an ordinary VM.
    if wire
        .features
        .iter()
        .any(|f| matches!(f.as_str(), "amd-sev-es" | "amd-sev-snp" | "intel-tdx"))
    {
        return None;
    }
    let target = wire.targets.into_iter().find_map(|t| {
        let arch = match t.architecture.as_str() {
            "x86_64" => Arch::X86_64,
            "aarch64" => Arch::Aarch64,
            _ => return None,
        };
        Some((arch, t.machines))
    })?;
    Some(Firmware {
        name: name.to_owned(),
        description: wire.description.chars().take(200).collect(),
        arch: target.0,
        machines: target.1,
        code: code.filename,
        vars_template: vars.filename,
        features: wire.features,
    })
}

/// The firmware for a VM: the first (by file name) for its architecture and machine
/// type, with Secure Boot and Microsoft's keys enrolled when `secure_boot` is on (as
/// Windows 11 needs), and without Secure Boot otherwise.
pub fn select<'a>(
    available: &'a [Firmware],
    arch: Arch,
    machine: &str,
    secure_boot: bool,
) -> Option<&'a Firmware> {
    available.iter().find(|f| {
        f.arch == arch
            && f.supports_machine(machine)
            && if secure_boot {
                f.has("secure-boot") && f.has("enrolled-keys")
            } else {
                !f.has("secure-boot")
            }
    })
}

/// `*` matches any run of characters; nothing else is special.
fn glob_matches(glob: &str, text: &str) -> bool {
    let mut parts = glob.split('*');
    let Some(first) = parts.next() else {
        return false;
    };
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = rest.get(at.saturating_add(part.len())..).unwrap_or(""),
            None => return false,
        }
    }
    rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> Vec<Firmware> {
        load(&[PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/firmware"
        ))])
    }

    #[test]
    fn reads_the_descriptors_a_distribution_installs() {
        let names: Vec<String> = fixtures().into_iter().map(|f| f.name).collect();
        assert_eq!(
            names,
            [
                "40-edk2-x86_64-secure-enrolled.json",
                "50-edk2-x86_64-secure.json",
                // 60-edk2-x86_64-amdsev.json is skipped: it boots confidential VMs only.
                "60-edk2-x86_64.json"
            ]
        );
    }

    #[test]
    fn secure_boot_picks_firmware_with_microsofts_keys() {
        let all = fixtures();
        let firmware = select(&all, Arch::X86_64, "pc-q35-8.2", true).unwrap();
        assert_eq!(firmware.name, "40-edk2-x86_64-secure-enrolled.json");
        assert!(firmware.requires_smm());
        assert_eq!(
            firmware.code,
            Path::new("/usr/share/OVMF/OVMF_CODE_4M.ms.fd")
        );
    }

    #[test]
    fn plain_uefi_picks_firmware_without_secure_boot() {
        let all = fixtures();
        let firmware = select(&all, Arch::X86_64, "pc-q35-8.2", false).unwrap();
        assert!(!firmware.has("secure-boot"));
        assert!(!firmware.requires_smm());
    }

    #[test]
    fn nothing_matches_a_missing_architecture() {
        assert_eq!(select(&fixtures(), Arch::Aarch64, "virt-8.2", false), None);
    }

    #[test]
    fn later_folders_override_and_empty_files_hide() {
        let base = tempfile::TempDir::new().unwrap();
        let system = base.path().join("system");
        let user = base.path().join("user");
        std::fs::create_dir_all(&system).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        let descriptor = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/firmware/60-edk2-x86_64.json"
        ))
        .unwrap();
        std::fs::write(system.join("60-a.json"), &descriptor).unwrap();
        std::fs::write(system.join("70-b.json"), &descriptor).unwrap();
        std::fs::write(user.join("60-a.json"), "").unwrap();
        std::fs::write(user.join("80-c.json"), "not json").unwrap();
        let names: Vec<String> = load(&[system, user]).into_iter().map(|f| f.name).collect();
        assert_eq!(names, ["70-b.json"]);
    }

    #[test]
    fn unusable_descriptors_are_skipped() {
        for text in [
            "",
            "{}",
            r#"{"interface-types": ["bios"], "mapping": {"device": "flash"}, "targets": []}"#,
            r#"{"interface-types": ["uefi"], "mapping": {"device": "memory"}, "targets": []}"#,
            r#"{"interface-types": ["uefi"], "mapping": {"device": "flash",
                "executable": {"filename": "relative.fd"}, "nvram-template": {"filename": "/v.fd"}},
                "targets": [{"architecture": "x86_64", "machines": ["*"]}]}"#,
            r#"{"interface-types": ["uefi"], "mapping": {"device": "flash",
                "executable": {"filename": "/c.fd", "format": "qcow2"}, "nvram-template": {"filename": "/v.fd"}},
                "targets": [{"architecture": "x86_64", "machines": ["*"]}]}"#,
            r#"{"interface-types": ["uefi"], "mapping": {"device": "flash",
                "executable": {"filename": "/c.fd"}, "nvram-template": {"filename": "/v.fd"}},
                "targets": [{"architecture": "riscv64", "machines": ["*"]}]}"#,
        ] {
            assert_eq!(parse_descriptor("x.json", text), None, "{text}");
        }
    }

    #[test]
    fn globs_match_machine_types() {
        assert!(glob_matches("pc-q35-*", "pc-q35-8.2"));
        assert!(glob_matches("*", "anything"));
        assert!(glob_matches("virt", "virt"));
        assert!(glob_matches("a*b*c", "a-x-b-y-c"));
        assert!(!glob_matches("pc-q35-*", "pc-i440fx-8.2"));
        assert!(!glob_matches("virt", "virt-8.2"));
        assert!(!glob_matches("a*b*c", "a-c-b"));
    }
}
