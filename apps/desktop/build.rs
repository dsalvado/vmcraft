//! Records what this build is, for the status bar and Help › About:
//!
//! - `VMCRAFT_COMMIT`: the git commit (12 hex digits), with `-dirty` when tracked files have
//!   uncommitted changes; `unknown` without git on the `PATH` or a `.git` folder.
//! - `VMCRAFT_BUILD_TIME`: UTC, from `SOURCE_DATE_EPOCH` when set (reproducible releases),
//!   otherwise now.
//! - `VMCRAFT_PROFILE`, `VMCRAFT_TARGET`, `VMCRAFT_RUSTC`: the Cargo profile, the target
//!   triple and the compiler's version line.
//!
//! The build never fails over these: a value it can't find is `unknown`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const UNKNOWN: &str = "unknown";

fn main() {
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_default();
    let root = manifest
        .ancestors()
        .nth(2)
        .unwrap_or(&manifest)
        .to_path_buf();
    watch_git(&root);
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");

    set("VMCRAFT_COMMIT", &commit(&root));
    set("VMCRAFT_BUILD_TIME", &build_time());
    set("VMCRAFT_PROFILE", &env_or_unknown("PROFILE"));
    set("VMCRAFT_TARGET", &env_or_unknown("TARGET"));
    set("VMCRAFT_RUSTC", &rustc_version());
}

fn set(name: &str, value: &str) {
    // A value is one line: a newline would end the directive.
    let value: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    println!("cargo:rustc-env={name}={value}");
}

fn env_or_unknown(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| UNKNOWN.into())
}

/// Runs a program and returns its trimmed output, or `None` if it can't run or fails.
fn output(program: &str, args: &[&str], dir: &Path) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Rebuilds when the checked-out commit or the index (staged changes) moves.
fn watch_git(root: &Path) {
    let git = root.join(".git");
    if !git.is_dir() {
        return;
    }
    for file in ["HEAD", "index"] {
        println!("cargo:rerun-if-changed={}", git.join(file).display());
    }
    if let Some(head) = output("git", &["symbolic-ref", "-q", "HEAD"], root) {
        println!("cargo:rerun-if-changed={}", git.join(head).display());
    }
}

fn commit(root: &Path) -> String {
    if !root.join(".git").exists() {
        return UNKNOWN.into();
    }
    let Some(hash) =
        output("git", &["rev-parse", "--short=12", "HEAD"], root).filter(|h| !h.is_empty())
    else {
        return UNKNOWN.into();
    };
    let dirty = output(
        "git",
        &["status", "--porcelain", "--untracked-files=no"],
        root,
    )
    .is_some_and(|s| !s.is_empty());
    if dirty { format!("{hash}-dirty") } else { hash }
}

fn rustc_version() -> String {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    output(&rustc, &["--version"], Path::new(".")).unwrap_or_else(|| UNKNOWN.into())
}

fn build_time() -> String {
    let seconds = match std::env::var("SOURCE_DATE_EPOCH") {
        Ok(text) => text.trim().parse::<i64>().ok(),
        Err(_) => SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_secs()).ok()),
    };
    seconds.map_or_else(|| UNKNOWN.into(), utc)
}

/// `seconds` since 1970 as `YYYY-MM-DD HH:MM:SS UTC`.
fn utc(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// The proleptic Gregorian date `days` after 1970-01-01 (Howard Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}
