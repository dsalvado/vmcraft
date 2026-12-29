#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::os::unix::fs::PermissionsExt as _;

use tempfile::TempDir;

use super::*;

const SECTOR: usize = 2048;

fn both32(value: u32) -> Vec<u8> {
    [value.to_le_bytes(), value.to_be_bytes()].concat()
}

fn record(extent: u32, folder: bool, name: &[u8]) -> Vec<u8> {
    let mut out = vec![0_u8; 33];
    out[2..10].copy_from_slice(&both32(extent));
    out[10..18].copy_from_slice(&both32(SECTOR as u32));
    out[25] = if folder { 2 } else { 0 };
    out[32] = name.len() as u8;
    out.extend_from_slice(name);
    if out.len() % 2 == 1 {
        out.push(0);
    }
    out[0] = out.len() as u8;
    out
}

/// A small ISO labelled `label` whose top folder holds `names` (folders end with `/`).
fn iso_image(label: &str, names: &[&str]) -> Vec<u8> {
    let mut out = vec![0_u8; 20 * SECTOR];
    let pvd = 16 * SECTOR;
    out[pvd] = 1;
    out[pvd + 1..pvd + 6].copy_from_slice(b"CD001");
    out[pvd + 6] = 1;
    let mut padded = label.as_bytes().to_vec();
    padded.resize(32, b' ');
    out[pvd + 40..pvd + 72].copy_from_slice(&padded);
    out[pvd + 80..pvd + 88].copy_from_slice(&both32(20));
    out[pvd + 128..pvd + 132].copy_from_slice(&[0, 8, 8, 0]);
    out[pvd + 156..pvd + 190].copy_from_slice(&record(18, true, &[0]));
    out[17 * SECTOR] = 255;
    out[17 * SECTOR + 1..17 * SECTOR + 6].copy_from_slice(b"CD001");
    let mut folder = record(18, true, &[0]);
    folder.extend(record(18, true, &[1]));
    for name in names {
        let (name, is_folder) = match name.strip_suffix('/') {
            Some(name) => (name, true),
            None => (*name, false),
        };
        folder.extend(record(19, is_folder, name.as_bytes()));
    }
    out[18 * SECTOR..18 * SECTOR + folder.len()].copy_from_slice(&folder);
    out
}

const FULL: &[&str] = &["NetKVM/", "vioscsi/", "viostor/", INSTALLER];

fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn the_version_is_read_from_the_label() {
    assert_eq!(version_of("virtio-win-0.1.285"), Some([0, 1, 285]));
    assert_eq!(version_of("virtio-win-1.20.3"), Some([1, 20, 3]));
    for bad in [
        "virtio-win-0.1",
        "virtio-win-0.1.285.1",
        "virtio-win-0.1.x",
        "virtio-win-0.1.",
        "virtio-win-0.1.+5",
        "virtio-win-0.1.1234567",
        "cidata",
        "",
    ] {
        assert_eq!(version_of(bad), None, "{bad}");
    }
}

#[test]
fn a_virtio_win_iso_is_recognised_and_others_are_refused() {
    let dir = TempDir::new().unwrap();
    let good = write(dir.path(), "a.iso", &iso_image("virtio-win-0.1.285", FULL));
    let found = inspect(&good).unwrap();
    assert_eq!(found.version, [0, 1, 285]);
    assert_eq!(found.version_text(), "0.1.285");
    assert!(found.installer);
    assert_eq!(
        found.to_json(),
        json!({"path": good, "version": "0.1.285", "installer": true})
    );

    let old = write(
        dir.path(),
        "old.iso",
        &iso_image("virtio-win-0.1.141", &["NetKVM/", "vioscsi/"]),
    );
    assert!(!inspect(&old).unwrap().installer);

    let refused = |name: &str, bytes: &[u8], expected: &str| {
        let path = write(dir.path(), name, bytes);
        let why = inspect(&path).unwrap_err();
        assert!(why.contains(expected), "{name}: {why}");
    };
    refused(
        "label.iso",
        &iso_image("UBUNTU 24.04", FULL),
        "not a virtio-win version",
    );
    refused(
        "nonet.iso",
        &iso_image("virtio-win-0.1.285", &["vioscsi/", INSTALLER]),
        "no NetKVM drivers",
    );
    refused(
        "file.iso",
        &iso_image("virtio-win-0.1.285", &["NetKVM", "vioscsi/"]),
        "no NetKVM drivers",
    );
    refused("garbage.iso", &[7; 100_000], "isn't an ISO 9660 image");
    refused("empty.iso", &[], "ends early");
    assert!(inspect(dir.path()).is_err(), "a folder");
    assert!(inspect(&dir.path().join("missing.iso")).is_err());
}

#[test]
fn the_chosen_iso_wins_else_the_newest_installed() {
    let dir = TempDir::new().unwrap();
    let system = dir.path().join("system");
    std::fs::create_dir(&system).unwrap();
    write(
        &system,
        "virtio-win-0.1.240.iso",
        &iso_image("virtio-win-0.1.240", FULL),
    );
    write(
        &system,
        "virtio-win.iso",
        &iso_image("virtio-win-0.1.285", FULL),
    );
    write(&system, "virtio-win-broken.iso", b"nothing");
    // Not named like virtio-win: never looked at.
    write(&system, "other.iso", &iso_image("virtio-win-9.9.9", FULL));
    let dirs = vec![dir.path().join("absent"), system.clone()];

    let found = find(None, &dirs).unwrap();
    assert_eq!(found.version, [0, 1, 285]);
    assert_eq!(found.path, system.join("virtio-win.iso"));

    let chosen = write(
        dir.path(),
        "mine.iso",
        &iso_image("virtio-win-0.1.100", FULL),
    );
    assert_eq!(find(Some(&chosen), &dirs).unwrap().version, [0, 1, 100]);
    let broken = system.join("virtio-win-broken.iso");
    let why = find(Some(&broken), &dirs).unwrap_err();
    assert!(
        why.contains("chosen") && why.contains("can't be used"),
        "{why}"
    );

    let why = find(None, &[dir.path().join("absent")]).unwrap_err();
    assert!(why.contains("No virtio-win ISO was found"), "{why}");
}

#[test]
fn host_settings_are_private_and_read_as_hostile() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config").join(SETTINGS_FILE);
    assert_eq!(HostSettings::load(&path).unwrap(), HostSettings::default());

    let settings = HostSettings {
        virtio_win: Some(PathBuf::from("/isos/virtio-win.iso")),
        image_cache: Some(PathBuf::from("/backup/images")),
        first_run_done: true,
    };
    settings.save(&path).unwrap();
    assert_eq!(HostSettings::load(&path).unwrap(), settings);
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    HostSettings::default().save(&path).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{\n  \"version\": 1\n}\n"
    );
    // Written before it carried a number: format 1.
    std::fs::write(&path, r#"{"first_run_done": true}"#).unwrap();
    assert!(HostSettings::load(&path).unwrap().first_run_done);

    for bad in [
        r#"{"virtio_win": "relative.iso"}"#,
        r#"{"image_cache": "images"}"#,
        r#"{"virtio_win": 7}"#,
        r#"{"something_else": true}"#,
        "not json",
    ] {
        std::fs::write(&path, bad).unwrap();
        assert!(HostSettings::load(&path).is_err(), "{bad}");
    }
    let mut large = String::from(r#"{"virtio_win": "/"#);
    large.push_str(&"a".repeat(70_000));
    large.push_str(r#""}"#);
    std::fs::write(&path, large).unwrap();
    assert!(HostSettings::load(&path).unwrap_err().contains("too large"));
}

/// The real virtio-win ISO in `VMCRAFT_TEST_VIRTIO_WIN`, if one is given.
#[test]
#[ignore = "needs a virtio-win ISO in VMCRAFT_TEST_VIRTIO_WIN; run with --ignored"]
fn a_real_virtio_win_iso_is_read() {
    let Some(path) = std::env::var_os("VMCRAFT_TEST_VIRTIO_WIN") else {
        eprintln!("VMCRAFT_TEST_VIRTIO_WIN is not set: skipped");
        return;
    };
    let found = inspect(Path::new(&path)).unwrap();
    assert_eq!(found.version[0], 0);
    assert!(found.installer, "{found:?}");
}

#[test]
fn the_iso_is_chosen_checked_reported_and_given_back() {
    use crate::Engine;
    use crate::commands::Registry;
    use crate::host::Host;

    let dir = TempDir::new().unwrap();
    let system = dir.path().join("system");
    std::fs::create_dir(&system).unwrap();
    write(
        &system,
        "virtio-win.iso",
        &iso_image("virtio-win-0.1.240", FULL),
    );
    let mut host = Host::empty(dir.path().join("run"));
    host.virtio_win_dirs = vec![system.clone()];
    host.find_virtio_win();
    let mut engine = Engine::new(host);
    let registry = Registry::default();
    let run = |engine: &mut Engine, id: &str, arguments: Value| {
        registry.run(engine, id, arguments.as_object().unwrap())
    };

    let info = run(&mut engine, "host.info", json!({})).unwrap();
    assert_eq!(info["virtio_win"]["version"], "0.1.240");

    let mine = write(
        dir.path(),
        "mine.iso",
        &iso_image("virtio-win-0.1.285", FULL),
    );
    let chosen = run(&mut engine, "host.virtio-win", json!({"path": mine})).unwrap();
    assert_eq!(
        chosen,
        json!({"path": mine, "version": "0.1.285", "installer": true})
    );
    let settings = HostSettings::load(&engine.host.settings).unwrap();
    assert_eq!(settings.virtio_win.as_deref(), Some(mine.as_path()));

    // Something else is refused, and the choice stays.
    let other = write(dir.path(), "other.iso", &iso_image("UBUNTU", FULL));
    let refused = run(&mut engine, "host.virtio-win", json!({"path": other}))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("not a virtio-win version"), "{refused}");
    assert!(
        run(
            &mut engine,
            "host.virtio-win",
            json!({"path": "relative.iso"})
        )
        .is_err()
    );
    let info = run(&mut engine, "host.info", json!({})).unwrap();
    assert_eq!(info["virtio_win"]["version"], "0.1.285");

    // The chosen ISO gone: said, until the host's own is chosen again.
    std::fs::remove_file(&mine).unwrap();
    engine.host.find_virtio_win();
    let info = run(&mut engine, "host.info", json!({})).unwrap();
    let missing = info["virtio_win"]["missing"].as_str().unwrap();
    assert!(missing.contains("chosen"), "{missing}");

    // A damaged settings file doesn't stop going back.
    std::fs::write(&engine.host.settings, "damaged").unwrap();
    let back = run(&mut engine, "host.virtio-win", json!({})).unwrap();
    assert_eq!(back["version"], "0.1.240");
    assert_eq!(
        HostSettings::load(&engine.host.settings).unwrap(),
        HostSettings::default()
    );

    std::fs::remove_file(system.join("virtio-win.iso")).unwrap();
    let none = run(&mut engine, "host.virtio-win", json!({})).unwrap();
    assert!(none["missing"].as_str().unwrap().contains("craft-launcher"));
}

#[test]
fn the_install_script_is_filled_in_and_parses() {
    let script = install_script();
    assert!(
        !script.contains("@NAME@") && !script.contains("@VERSION@"),
        "every placeholder is filled in"
    );
    assert!(script.contains(&format!("VERSION='{TOOLS_VERSION}'")));
    assert!(script.contains("SPDX-License-Identifier: MIT OR Apache-2.0"));
    // The name goes into single quotes, a label and paths: keep it plain.
    assert!(
        vm_core::branding::DIR_NAME
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    );
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("install.sh");
    std::fs::write(&path, &script).unwrap();
    for shell in ["/bin/sh", "/bin/dash", "/bin/bash"] {
        if Path::new(shell).exists() {
            let status = std::process::Command::new(shell)
                .arg("-n")
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success(), "{shell} -n");
        }
    }
}

/// Runs `install.sh --dry-run` and `options` with only stand-ins for `commands` on the
/// path (each does nothing; `uname` says `os`), giving its exit code and output.
fn dry_run(os: &str, commands: &[&str], options: &[&str]) -> (i32, String) {
    let dir = TempDir::new().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let stand_in = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    stand_in("uname", &format!("echo {os}"));
    for command in commands {
        stand_in(command, "exit 0");
    }
    let script = dir.path().join("install.sh");
    std::fs::write(&script, install_script()).unwrap();
    let output = std::process::Command::new("/bin/sh")
        .arg(&script)
        .arg("--dry-run")
        .args(options)
        .env_clear()
        .env("PATH", &bin)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    (output.status.code().unwrap_or(-1), text)
}

#[test]
fn the_install_script_uses_the_guests_own_package_manager() {
    let name = vm_core::branding::DIR_NAME;
    let marker = format!("+ write {TOOLS_VERSION} to /var/lib/{name}/tools-version");
    let cases: &[(&[&str], &[&str])] = &[
        (
            &["apt-get", "dnf", "systemctl"],
            &[
                "+ apt-get update",
                "+ apt-get install -y qemu-guest-agent spice-vdagent",
                "+ systemctl restart qemu-guest-agent",
                "+ systemctl enable --now spice-vdagentd.socket",
            ],
        ),
        (
            &["dnf", "yum", "systemctl"],
            &["+ dnf install -y qemu-guest-agent spice-vdagent"],
        ),
        (
            &["yum", "systemctl"],
            &["+ yum install -y qemu-guest-agent spice-vdagent"],
        ),
        (
            &["zypper", "systemctl"],
            &["+ zypper --non-interactive install qemu-guest-agent spice-vdagent"],
        ),
        (
            &["pacman", "systemctl"],
            &["+ pacman -Sy --noconfirm --needed qemu-guest-agent spice-vdagent"],
        ),
        (
            &["apk", "rc-update", "rc-service"],
            &[
                "+ apk add qemu-guest-agent spice-vdagent",
                "+ rc-update add qemu-guest-agent default",
                "+ rc-service qemu-guest-agent restart",
            ],
        ),
    ];
    for (commands, expected) in cases {
        let (code, out) = dry_run("Linux", commands, &["--vdagent"]);
        assert_eq!(code, 0, "{commands:?}: {out}");
        for line in *expected {
            assert!(
                out.lines().any(|l| l == *line),
                "{commands:?}: {line}\n{out}"
            );
        }
        assert!(out.lines().any(|l| l == marker), "{out}");
        assert!(out.contains(&format!("version {TOOLS_VERSION} is installed")));
    }
    // Only the first manager found is used.
    let (_, out) = dry_run("Linux", &["apt-get", "dnf", "systemctl"], &["--vdagent"]);
    assert!(!out.contains("dnf"), "{out}");

    // Without a desktop (or when told), spice-vdagent is left out.
    let (code, out) = dry_run("Linux", &["dnf", "systemctl"], &["--no-vdagent"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.lines()
            .any(|l| l == "+ dnf install -y qemu-guest-agent")
    );
    assert!(!out.contains("spice"), "{out}");

    // FreeBSD: pkg, rc.conf and the virtio console module; no spice-vdagent package.
    let (code, out) = dry_run("FreeBSD", &["pkg", "sysrc", "service"], &["--vdagent"]);
    assert_eq!(code, 0, "{out}");
    for line in [
        "+ pkg install -y qemu-guest-agent",
        "+ sysrc qemu_guest_agent_enable=YES",
        "+ sysrc -f /boot/loader.conf virtio_console_load=YES",
        "+ service qemu-guest-agent restart",
    ] {
        assert!(out.lines().any(|l| l == line), "{line}\n{out}");
    }
    assert!(out.contains("spice-vdagent has no FreeBSD package"));
    assert!(
        out.contains(&format!("/var/db/{name}/tools-version")),
        "{out}"
    );
}

#[test]
fn the_install_script_says_what_it_cant_do() {
    let (code, out) = dry_run("Linux", &[], &["--no-vdagent"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("no known package manager"), "{out}");
    assert!(!out.contains("tools-version"), "no marker after a failure");

    let (code, out) = dry_run("FreeBSD", &[], &[]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("pkg bootstrap"), "{out}");

    let (code, out) = dry_run("Linux", &["dnf"], &["--bogus"]);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("unknown option --bogus"), "{out}");

    // A real run needs root.
    let root = std::process::Command::new("id").arg("-u").output().unwrap();
    if root.stdout != b"0\n" {
        let dir = TempDir::new().unwrap();
        let script = dir.path().join("install.sh");
        std::fs::write(&script, install_script()).unwrap();
        let output = std::process::Command::new("/bin/sh")
            .arg(&script)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("run it as root"));
    }
}

#[test]
fn the_unix_tools_disk_holds_the_script_and_is_written_once() {
    let image = unix_tools_image().unwrap();
    assert_eq!(
        image,
        unix_tools_image().unwrap(),
        "the same bytes every time"
    );
    let volume = iso::read(&mut std::io::Cursor::new(&image)).unwrap();
    assert_eq!(volume.label, unix_tools_label());
    let names: Vec<&str> = volume.root.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["INSTALL.SH", "README.TXT", "VERSION"]);
    assert_eq!(
        volume.entry("install.sh").unwrap().size as usize,
        install_script().len()
    );

    let dir = TempDir::new().unwrap();
    let run = dir.path().join("run");
    let path = write_unix_tools(&run).unwrap();
    assert!(path.starts_with(run.join("tools")));
    assert_eq!(std::fs::read(&path).unwrap(), image);
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&run.join("tools")), 0o700);
    assert_eq!(mode(&path), 0o600);
    // Damaged, it is written again; unchanged, it is left alone.
    std::fs::write(&path, b"damaged").unwrap();
    assert_eq!(write_unix_tools(&run).unwrap(), path);
    assert_eq!(std::fs::read(&path).unwrap(), image);
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    write_unix_tools(&run).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before
    );
}

#[test]
fn a_virtio_win_iso_in_a_vm_s_drives_is_found() {
    let dir = TempDir::new().unwrap();
    let windows = write(
        dir.path(),
        "Win11.iso",
        &iso_image("CCCOMA_X64FRE", &["sources/"]),
    );
    let old = write(
        dir.path(),
        "old.iso",
        &iso_image("virtio-win-0.1.240", FULL),
    );
    let new = write(
        dir.path(),
        "new.iso",
        &iso_image("virtio-win-0.1.285", FULL),
    );
    let missing = dir.path().join("gone.iso");
    let found = newest_of([
        windows.as_path(),
        old.as_path(),
        missing.as_path(),
        new.as_path(),
    ])
    .unwrap();
    assert_eq!((found.path, found.version), (new, [0, 1, 285]));
    assert_eq!(newest_of([windows.as_path(), missing.as_path()]), None);
    assert_eq!(newest_of([]), None);
}
