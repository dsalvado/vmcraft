//! The host's details for logs: OS, kernel, processor, memory and KVM, read from the files
//! Linux publishes them in. Values that can't be read are `unknown`, never an error.

use std::path::Path;

/// What a log says about the host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// The distribution's name and version (`Ubuntu 24.04.3 LTS`).
    pub os: Option<String>,
    /// The kernel's release (`6.8.0-90-generic`).
    pub kernel: Option<String>,
    /// The processor's model name.
    pub cpu: Option<String>,
    /// Logical processors.
    pub threads: usize,
    /// The hardware virtualization the processor offers: `VT-x`, `AMD-V`, or `None` without.
    pub virtualization: Option<&'static str>,
    /// Whether `/dev/kvm` is there.
    pub kvm: bool,
    /// Installed memory, in bytes.
    pub memory: Option<u64>,
}

impl Facts {
    /// The facts of this computer.
    pub fn read() -> Self {
        let text = |path: &str| std::fs::read_to_string(path).ok();
        let cpuinfo = text("/proc/cpuinfo").unwrap_or_default();
        let (cpu, threads, virtualization) = cpu(&cpuinfo);
        Self {
            os: text("/etc/os-release").and_then(|text| os_name(&text)),
            kernel: text("/proc/sys/kernel/osrelease").map(|text| text.trim().to_owned()),
            cpu,
            threads,
            virtualization,
            kvm: Path::new("/dev/kvm").exists(),
            memory: text("/proc/meminfo").and_then(|text| memory(&text)),
        }
    }

    /// One line: `Ubuntu 24.04.3 LTS, kernel 6.8.0-90-generic, AMD Ryzen 9 7950X (32 threads,
    /// AMD-V), 62.6 GiB memory, KVM available`.
    pub fn summary(&self) -> String {
        let unknown = |value: &Option<String>| value.clone().unwrap_or_else(|| "unknown".into());
        let virtualization = self.virtualization.unwrap_or("no hardware virtualization");
        let memory = self.memory.map_or_else(|| "unknown".into(), gibibytes);
        format!(
            "{}, kernel {}, {} ({} threads, {virtualization}), {memory} memory, KVM {}",
            unknown(&self.os),
            unknown(&self.kernel),
            unknown(&self.cpu),
            self.threads,
            if self.kvm {
                "available"
            } else {
                "not available"
            },
        )
    }
}

/// `62.6 GiB`.
pub fn gibibytes(bytes: u64) -> String {
    // Display only: the precision lost converting to f64 doesn't show in one decimal.
    #[allow(clippy::cast_precision_loss)]
    let gib = bytes as f64 / f64::from(1u32 << 30);
    format!("{gib:.1} GiB")
}

/// `PRETTY_NAME` from os-release, unquoted; else `NAME` and `VERSION`.
pub fn os_name(text: &str) -> Option<String> {
    let field = |key: &str| {
        text.lines().find_map(|line| {
            let value = line.strip_prefix(key)?.strip_prefix('=')?.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            (!value.is_empty()).then(|| value.to_owned())
        })
    };
    field("PRETTY_NAME").or_else(|| match (field("NAME"), field("VERSION")) {
        (Some(name), Some(version)) => Some(format!("{name} {version}")),
        (name, _) => name,
    })
}

/// The model name, the count of logical processors and the virtualization flag, from
/// `/proc/cpuinfo`.
pub fn cpu(text: &str) -> (Option<String>, usize, Option<&'static str>) {
    let value = |line: &str, key: &str| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then(|| value.trim().to_owned())
    };
    let model = text
        .lines()
        .find_map(|line| value(line, "model name"))
        .filter(|model| !model.is_empty());
    let threads = text
        .lines()
        .filter(|line| value(line, "processor").is_some())
        .count();
    let flags = text
        .lines()
        .find_map(|line| value(line, "flags"))
        .unwrap_or_default();
    let has = |flag: &str| flags.split_whitespace().any(|f| f == flag);
    let virtualization = if has("vmx") {
        Some("VT-x")
    } else if has("svm") {
        Some("AMD-V")
    } else {
        None
    };
    (model, threads, virtualization)
}

/// `MemTotal` from `/proc/meminfo`, in bytes.
pub fn memory(text: &str) -> Option<u64> {
    let line = text.lines().find(|line| line.starts_with("MemTotal:"))?;
    let kib: u64 = line
        .trim_start_matches("MemTotal:")
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    kib.checked_mul(1024)
}
