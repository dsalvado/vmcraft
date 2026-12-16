#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::ffi::OsString;
use std::path::PathBuf;

use craft_platform::logs::Filter;
use log::LevelFilter;

use super::*;

#[test]
fn the_folder_follows_the_xdg_state_folder_else_home() {
    let folder = folder_from(
        Some(OsString::from("/state")),
        Some(OsString::from("/home/a")),
    );
    assert_eq!(folder, Some(PathBuf::from("/state/vmcraft/logs")));
    let folder = folder_from(None, Some(OsString::from("/home/a")));
    assert_eq!(
        folder,
        Some(PathBuf::from("/home/a/.local/state/vmcraft/logs"))
    );
    // Relative values are ignored, as the XDG rules say.
    let folder = folder_from(
        Some(OsString::from("state")),
        Some(OsString::from("/home/a")),
    );
    assert_eq!(
        folder,
        Some(PathBuf::from("/home/a/.local/state/vmcraft/logs"))
    );
    assert_eq!(folder_from(None, Some(OsString::from("home"))), None);
    assert_eq!(folder_from(None, None), None);
}

#[test]
fn vmcraft_logs_at_debug_and_libraries_at_warning() {
    let filter = Filter::parse(&default_filter());
    for target in [
        "engine",
        "engine::launcher",
        "ui_egui::app",
        "vmcraft",
        "vmcraft_agent",
        "vmcraft_cli",
    ] {
        assert_eq!(filter.level_for(target), LevelFilter::Debug, "{target}");
    }
    for target in ["wgpu_core::device", "winit", "rustls::client", "egui"] {
        assert_eq!(filter.level_for(target), LevelFilter::Warn, "{target}");
    }
}

/// A crate added to the workspace and missing from [`CRATES`] would log only warnings.
#[test]
fn every_workspace_crate_logs_at_debug() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut missing = Vec::new();
    for folder in ["crates", "apps"] {
        for entry in std::fs::read_dir(root.join(folder)).unwrap() {
            let manifest = entry.unwrap().path().join("Cargo.toml");
            let Ok(text) = std::fs::read_to_string(&manifest) else {
                continue;
            };
            let name = text
                .lines()
                .find_map(|line| line.strip_prefix("name = \""))
                .and_then(|rest| rest.strip_suffix('"'))
                .unwrap()
                .replace('-', "_");
            // The programs' records carry their binary's name, `vmcraft*`.
            if folder == "apps" && name != "desktop" {
                continue;
            }
            if !CRATES.contains(&name.as_str()) {
                missing.push(name);
            }
        }
    }
    assert!(missing.is_empty(), "add to CRATES: {missing:?}");
}

#[test]
fn a_run_opened_and_never_closed_ended_unexpectedly() {
    let opened = "2026-12-15T10:00:00.000Z INFO  [main] logging: log opened: vmcraft 0.1.0\n";
    let closed = "2026-12-15T10:05:00.000Z INFO  [main] logging: log closed: vmcraft stopped after 5 min 00 s\n";
    let work = "2026-12-15T10:01:00.000Z DEBUG [main] engine: command vm.start\n";
    assert!(!ended_unexpectedly(opened, &format!("{work}{closed}")));
    assert!(ended_unexpectedly(opened, work));
    // A message quoting the words isn't the marker.
    assert!(ended_unexpectedly(
        opened,
        "INFO [main] engine: said log closed: no\n"
    ));
    // A log without the opening line (a filter that left it out, an older version) says
    // nothing.
    assert!(!ended_unexpectedly(work, work));
    assert!(!ended_unexpectedly("", ""));
}

#[test]
fn the_previous_run_is_reported_only_when_it_was_never_closed() {
    let dir = tempfile::TempDir::new().unwrap();
    let current = dir.path().join("vmcraft.log");
    let previous = dir.path().join("vmcraft.1.log");
    std::fs::write(&previous, "x INFO  [main] logging: log opened: vmcraft\n").unwrap();
    let head = read_part(&previous, false).unwrap();
    let tail = read_part(&previous, true).unwrap();
    assert!(ended_unexpectedly(&head, &tail));
    // A long log: the opening line is only in its first part, the closing line in its last.
    let mut long = String::from("x INFO  [main] logging: log opened: vmcraft\n");
    long.push_str(&"x DEBUG [main] engine: work\n".repeat(5000));
    long.push_str("x INFO  [main] logging: log closed: vmcraft stopped after 6 s\n");
    std::fs::write(&previous, &long).unwrap();
    let head = read_part(&previous, false).unwrap();
    let tail = read_part(&previous, true).unwrap();
    assert!(head.len() < long.len() && tail.len() < long.len());
    assert!(!ended_unexpectedly(&head, &tail));
    // Writing beside another instance (`vmcraft-<pid>.log`) moved nothing: no note, no read.
    note_previous_run(dir.path(), &dir.path().join("vmcraft-42.log"), "vmcraft");
    note_previous_run(dir.path(), &current, "vmcraft");
    // A missing previous log is no problem.
    note_previous_run(dir.path(), &dir.path().join("other.log"), "other");
}

#[test]
fn running_times_read_naturally() {
    assert_eq!(running_time(6), "6 s");
    assert_eq!(running_time(245), "4 min 05 s");
    assert_eq!(running_time(3723), "1 h 02 min 03 s");
}

#[test]
fn host_facts_are_read_from_linux_files() {
    let release = "NAME=\"Ubuntu\"\nVERSION=\"24.04.3 LTS (Noble Numbat)\"\nPRETTY_NAME=\"Ubuntu 24.04.3 LTS\"\n";
    assert_eq!(
        host::os_name(release).as_deref(),
        Some("Ubuntu 24.04.3 LTS")
    );
    assert_eq!(
        host::os_name("NAME=Alpine\nVERSION=3.25\n").as_deref(),
        Some("Alpine 3.25")
    );
    assert_eq!(host::os_name("garbage"), None);

    let cpuinfo = "processor\t: 0\nmodel name\t: AMD Ryzen 9 7950X 16-Core Processor\nflags\t\t: fpu vme svm sse\n\n\
                   processor\t: 1\nmodel name\t: AMD Ryzen 9 7950X 16-Core Processor\nflags\t\t: fpu vme svm sse\n";
    let (model, threads, virtualization) = host::cpu(cpuinfo);
    assert_eq!(
        model.as_deref(),
        Some("AMD Ryzen 9 7950X 16-Core Processor")
    );
    assert_eq!(threads, 2);
    assert_eq!(virtualization, Some("AMD-V"));
    assert_eq!(
        host::cpu("processor : 0\nflags : fpu vmx\n").2,
        Some("VT-x")
    );
    assert_eq!(host::cpu("flags : fpu svmx\n").2, None);
    assert_eq!(host::cpu(""), (None, 0, None));

    assert_eq!(
        host::memory("MemTotal:       65642948 kB\nMemFree: 1 kB\n"),
        Some(65_642_948 * 1024)
    );
    assert_eq!(host::memory("MemTotal: lots\n"), None);
    assert_eq!(host::gibibytes(3 << 30), "3.0 GiB");

    let facts = host::Facts {
        os: Some("Ubuntu 24.04.3 LTS".into()),
        kernel: Some("6.8.0-90-generic".into()),
        cpu: Some("AMD Ryzen 9".into()),
        threads: 32,
        virtualization: Some("AMD-V"),
        kvm: true,
        memory: Some(64 << 30),
    };
    assert_eq!(
        facts.summary(),
        "Ubuntu 24.04.3 LTS, kernel 6.8.0-90-generic, AMD Ryzen 9 (32 threads, AMD-V), 64.0 GiB memory, KVM available"
    );
    assert!(host::Facts::default().summary().contains("unknown"));
    // This computer's own facts read without failing.
    let _ = host::Facts::read().summary();
}

#[cfg(unix)]
#[test]
fn the_logs_folder_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::TempDir::new().unwrap();
    let logs = dir.path().join("state/vmcraft/logs");
    make_private(&logs).unwrap();
    let mode = std::fs::metadata(&logs).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    // An existing folder open to others is closed.
    std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o755)).unwrap();
    make_private(&logs).unwrap();
    assert_eq!(
        std::fs::metadata(&logs).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn run_files_are_named_as_crafts_logger_names_them() {
    assert_eq!(file_name("vmcraft-agent", 0), "vmcraft-agent.log");
    assert_eq!(file_name("vmcraft-agent", 2), "vmcraft-agent.2.log");
    assert_eq!(EARLIER_RUNS, 2);
}
