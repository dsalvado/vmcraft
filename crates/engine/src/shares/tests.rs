#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::rc::Rc;

use base64::Engine as _;

use super::*;
use crate::test_agent::agent;

fn folder(name: &str, read_only: bool) -> SharedFolder {
    SharedFolder {
        name: name.into(),
        host_path: format!("/home/me/{name}"),
        read_only,
    }
}

fn spec(family: &str, folders: Vec<SharedFolder>) -> VmSpec {
    let mut value: Value =
        serde_json::from_str(include_str!("../../../spec/tests/data/v1-windows-11.json")).unwrap();
    value["guest"]["family"] = json!(family);
    let mut spec = VmSpec::from_json(&value.to_string()).unwrap();
    spec.shared_folders = folders;
    spec
}

#[test]
fn the_list_has_a_line_per_folder() {
    assert_eq!(
        fw_cfg_list(&[folder("projects", false), folder("media", true)]),
        "projects rw\nmedia ro\n"
    );
    assert_eq!(fw_cfg_name(), "opt/vmcraft/shares");
}

#[test]
fn the_linux_script_reads_the_list_and_mounts_under_the_root() {
    let script = linux_script();
    assert!(!script.contains('@'), "placeholders left:\n{script}");
    assert!(script.contains("LIST=/sys/firmware/qemu_fw_cfg/by_name/opt/vmcraft/shares/raw"));
    assert!(script.contains("ROOT='/mnt/shared'"));
    assert!(script.contains("mount -t virtiofs"));
}

#[test]
fn the_linux_script_mounts_what_the_list_says() {
    // Run it with mount and friends replaced, on a list in a temporary folder.
    let dir = tempfile::tempdir().unwrap();
    let list = dir.path().join("list");
    std::fs::write(&list, "projects rw\nmedia ro\n-bad rw\nx;y rw\n").unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = dir.path().join("log");
    for program in ["mount", "modprobe"] {
        let path = bin.join(program);
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho {program} \"$@\" >>{}\n", log.display()),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let root = dir.path().join("shared");
    let script = linux_script()
        .replace(
            "LIST=/sys/firmware/qemu_fw_cfg/by_name/opt/vmcraft/shares/raw",
            &format!("LIST={}", list.display()),
        )
        .replace("ROOT='/mnt/shared'", &format!("ROOT='{}'", root.display()));
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let out = std::process::Command::new("/bin/sh")
        .args(["-c", &script])
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let ran = std::fs::read_to_string(&log).unwrap();
    let mounts: Vec<&str> = ran.lines().filter(|l| l.starts_with("mount")).collect();
    assert_eq!(
        mounts,
        [
            format!(
                "mount -t virtiofs -o rw projects {}/projects",
                root.display()
            ),
            format!("mount -t virtiofs -o ro media {}/media", root.display()),
        ]
    );
    assert!(root.join("projects").is_dir());
}

#[test]
fn default_names_come_from_the_folder_and_never_clash() {
    let taken = [folder("projects", false), folder("projects-2", false)];
    assert_eq!(
        default_name(Path::new("/home/me/My Photos"), &[]),
        "My-Photos"
    );
    assert_eq!(default_name(Path::new("/srv/.hidden"), &[]), "hidden");
    assert_eq!(default_name(Path::new("/"), &[]), "share");
    assert_eq!(
        default_name(Path::new("/x/Projects"), &taken),
        "Projects-3",
        "case doesn't make a name new"
    );
    let long = default_name(Path::new(&format!("/x/{}", "a".repeat(80))), &[]);
    assert!(spec::is_share_name(&long), "{long}");
    for name in ["My-Photos", "hidden", "share", "Projects-3"] {
        assert!(spec::is_share_name(name), "{name}");
    }
}

#[test]
fn the_windows_script_mounts_each_folder_once_through_winfsp() {
    let script = windows_script(&[folder("projects", false), folder("media", true)]);
    assert!(script.contains("foreach ($n in @('projects','media'))"));
    assert!(script.contains("launchctl-x64.exe"));
    assert!(script.contains("'vmcraft-' + $n"));
    assert!(script.contains(&format!("exit {NO_WINFSP}")));
}

#[test]
fn bsd_guests_are_told_to_mount_by_hand() {
    let why = mount_command(&spec("bsd", vec![folder("a", false)])).unwrap_err();
    assert!(why.contains("yourself"), "{why}");
}

/// A guest agent that runs the mount command, answering with `code` and `output`.
fn guest(
    code: i64,
    output: &str,
) -> (
    GuestAgent<crate::test_agent::Stream>,
    Rc<RefCell<Vec<Value>>>,
) {
    let ran = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&ran);
    let data = base64::engine::general_purpose::STANDARD.encode(output);
    let agent = agent(move |name, args| match name {
        "guest-exec" => {
            seen.borrow_mut().push(args.clone());
            json!({"return": {"pid": 7}})
        }
        "guest-exec-status" => {
            json!({"return": {"exited": true, "exitcode": code, "out-data": data}})
        }
        other => panic!("{other}"),
    });
    (agent, ran)
}

#[test]
fn mounting_runs_the_script_and_reports_its_output() {
    let (mut agent, ran) = guest(0, "mounted /mnt/shared/projects\n");
    let spec = spec("linux", vec![folder("projects", false)]);
    assert_eq!(
        mount(&mut agent, &spec).unwrap(),
        "mounted /mnt/shared/projects"
    );
    let ran = ran.borrow();
    assert_eq!(ran[0]["path"], "/bin/sh");
    assert_eq!(ran[0]["arg"][1], linux_script());
}

#[test]
fn a_windows_guest_without_winfsp_is_told_to_install_it() {
    let (mut agent, _) = guest(NO_WINFSP, "");
    let spec = spec("windows", vec![folder("projects", false)]);
    let (why, _) = mount(&mut agent, &spec).unwrap_err();
    assert!(why.contains("WinFsp isn't installed"), "{why}");
}

#[test]
fn a_failed_mount_keeps_the_guests_words() {
    let (mut agent, _) = guest(1, "mount: unknown filesystem type 'virtiofs'\x1b[0m");
    let spec = spec("linux", vec![folder("projects", false)]);
    let (why, output) = mount(&mut agent, &spec).unwrap_err();
    assert!(why.contains("code 1"), "{why}");
    assert_eq!(output, "mount: unknown filesystem type 'virtiofs'[0m");
}
