//! What the helper reads and runs on the host: `ip`, `nft` and `sysctl`, and the network
//! interfaces in sysfs.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::names::is_ours;

/// The programs the helper runs, and nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    Ip,
    Nft,
    Sysctl,
}

impl Program {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ip => "ip",
            Self::Nft => "nft",
            Self::Sysctl => "sysctl",
        }
    }
}

/// Runs a program with fixed arguments, returning its output or its error message.
pub trait Runner: Send + Sync {
    fn run(&self, program: Program, args: &[String]) -> Result<String, String>;
    /// Runs a program with `input` on its standard input (`nft -f -`).
    fn run_input(&self, program: Program, args: &[String], input: &str) -> Result<String, String>;
}

/// The folders searched for the programs. A root service never uses `PATH`.
pub const SYSTEM_DIRS: &[&str] = &["/usr/sbin", "/sbin", "/usr/bin", "/bin"];

/// How much of a program's output is kept.
const MAX_OUTPUT: u64 = 64 * 1024;

/// Runs the system's own `ip` and `nft`, with no shell and an empty environment.
#[derive(Debug, Default)]
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, program: Program, args: &[String]) -> Result<String, String> {
        run_system(program, args, None)
    }

    fn run_input(&self, program: Program, args: &[String], input: &str) -> Result<String, String> {
        run_system(program, args, Some(input))
    }
}

fn run_system(program: Program, args: &[String], input: Option<&str>) -> Result<String, String> {
    {
        let path = SYSTEM_DIRS
            .iter()
            .map(|dir| Path::new(dir).join(program.name()))
            .find(|path| path.is_file())
            .ok_or_else(|| format!("{} is not installed", program.name()))?;
        let mut child = Command::new(&path)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .env("LC_ALL", "C")
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("can't run {}: {e}", program.name()))?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            // The input is small (a ruleset), and nft reads all of it before writing.
            let _ = stdin.write_all(input.as_bytes());
        }
        let mut output = String::new();
        let mut errors = String::new();
        if let Some(stdout) = child.stdout.take() {
            let _ = stdout.take(MAX_OUTPUT).read_to_string(&mut output);
        }
        if let Some(stderr) = child.stderr.take() {
            let _ = stderr.take(MAX_OUTPUT).read_to_string(&mut errors);
        }
        let status = child
            .wait()
            .map_err(|e| format!("{} didn't finish: {e}", program.name()))?;
        if status.success() {
            Ok(output)
        } else {
            let errors = errors.trim();
            Err(if errors.is_empty() {
                format!("{} failed ({status})", program.name())
            } else {
                format!("{}: {errors}", program.name())
            })
        }
    }
}

/// `IFF_TAP` in a tun device's flags.
const IFF_TAP: u32 = 0x0002;

/// The host's network interfaces, as sysfs shows them under `root` (`/sys` normally;
/// tests use a folder of their own).
#[derive(Debug, Clone)]
pub struct Interfaces {
    root: PathBuf,
}

/// One of vmcraft's interfaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Bridge,
    Tap { owner: Option<u32> },
    Other,
}

impl Interfaces {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.join("class").join("net").join(name)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.dir(name).exists()
    }

    /// What interface `name` is, if it exists.
    pub fn kind(&self, name: &str) -> Option<Kind> {
        let dir = self.dir(name);
        if !dir.exists() {
            return None;
        }
        if dir.join("bridge").is_dir() {
            return Some(Kind::Bridge);
        }
        let flags = read_small(&dir.join("tun_flags"))
            .and_then(|text| u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok());
        match flags {
            Some(flags) if flags & IFF_TAP != 0 => {
                // The kernel writes -1 when the tap has no owner.
                let owner =
                    read_small(&dir.join("owner")).and_then(|text| text.trim().parse::<u32>().ok());
                Some(Kind::Tap { owner })
            }
            _ => Some(Kind::Other),
        }
    }

    /// vmcraft's interfaces (by name prefix), sorted.
    pub fn ours(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.root.join("class").join("net")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| is_ours(name))
            .collect();
        names.sort();
        names
    }
}

fn read_small(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(64).read_to_string(&mut text).ok()?;
    Some(text)
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A sysfs-like folder with a bridge, taps and a foreign interface.
    pub(crate) fn fake_sysfs(dir: &Path) {
        let net = dir.join("class").join("net");
        std::fs::create_dir_all(net.join("vmcbr-lab").join("bridge")).unwrap();
        for (name, owner) in [("vmct-a", "1000"), ("vmct-b", "1001"), ("vmct-c", "-1")] {
            std::fs::create_dir_all(net.join(name)).unwrap();
            std::fs::write(net.join(name).join("tun_flags"), "0x1802\n").unwrap();
            std::fs::write(net.join(name).join("owner"), format!("{owner}\n")).unwrap();
        }
        std::fs::create_dir_all(net.join("vmctun")).unwrap();
        std::fs::write(net.join("vmctun").join("tun_flags"), "0x1001\n").unwrap();
        std::fs::create_dir_all(net.join("eth0")).unwrap();
    }

    #[test]
    fn kinds_and_owners_are_read() {
        let dir = tempfile::TempDir::new().unwrap();
        fake_sysfs(dir.path());
        let interfaces = Interfaces::new(dir.path());
        assert_eq!(interfaces.kind("vmcbr-lab"), Some(Kind::Bridge));
        assert_eq!(
            interfaces.kind("vmct-a"),
            Some(Kind::Tap { owner: Some(1000) })
        );
        assert_eq!(interfaces.kind("vmct-c"), Some(Kind::Tap { owner: None }));
        assert_eq!(
            interfaces.kind("vmctun"),
            Some(Kind::Other),
            "a tun, not a tap"
        );
        assert_eq!(interfaces.kind("eth0"), Some(Kind::Other));
        assert_eq!(interfaces.kind("vmct-z"), None);
        assert_eq!(
            interfaces.ours(),
            ["vmcbr-lab", "vmct-a", "vmct-b", "vmct-c", "vmctun"]
        );
    }

    #[test]
    fn missing_programs_are_reported() {
        // `ip` exists on Linux hosts, so try running it with a bad argument instead.
        let error = SystemRunner
            .run(Program::Ip, &["no-such-object".into()])
            .unwrap_err();
        assert!(error.starts_with("ip"), "{error}");
    }
}
