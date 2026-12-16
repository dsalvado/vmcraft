#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::ffi::OsString;

use serde_json::json;

use super::*;

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn each_start_moves_the_earlier_runs_up_and_keeps_three() {
    let dir = tempfile::tempdir().unwrap();
    for run in 1..=6 {
        let mut log = VmLog::open(dir.path());
        log.write(Level::Info, Source::Vmcraft, &format!("run {run}"));
    }
    let logs = dir.path().join(bundle::LOGS_DIR);
    assert!(read(&logs.join("vm.log")).contains("run 6"));
    assert!(read(&logs.join("vm.1.log")).contains("run 5"));
    assert!(read(&logs.join("vm.3.log")).contains("run 3"));
    assert!(!logs.join("vm.4.log").exists());
    let mut names: Vec<String> = std::fs::read_dir(&logs)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["vm.1.log", "vm.2.log", "vm.3.log", "vm.log"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&logs), 0o700);
        assert_eq!(mode(&logs.join("vm.log")), 0o600);
    }
}

#[test]
fn lines_have_the_programs_log_format_and_their_source() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = VmLog::open(dir.path());
    log.write(Level::Warn, Source::Program("qemu"), "warning: one\ntwo");
    log.write_at(
        event_time(1_765_000_000, 250_000),
        Level::Info,
        Source::Event,
        "STOP",
    );
    // A guest's escape sequences are shown, not run in a terminal reading the log.
    log.write(Level::Info, Source::Command, "a\u{1b}[2Jb");
    let text = read(log.path().unwrap());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "{text}");
    assert!(
        lines[0].ends_with(" WARN  [vm] qemu: warning: one"),
        "{}",
        lines[0]
    );
    assert!(lines[1].ends_with(" WARN  [vm] qemu: two"));
    assert!(
        lines[2].starts_with("2025-12-06T05:46:40.250Z INFO  [vm] event: STOP"),
        "{}",
        lines[2]
    );
    assert!(lines[3].ends_with("command: a?[2Jb"));
}

#[test]
fn a_log_stops_at_its_size_cap_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = VmLog::open(dir.path());
    let line = "x".repeat(3000);
    for _ in 0..4000 {
        log.write(Level::Info, Source::Event, &line);
    }
    let path = log.path().unwrap().to_path_buf();
    let len = std::fs::metadata(&path).unwrap().len();
    assert!(len <= MAX_BYTES + 1024, "{len}");
    assert!(
        read(&path)
            .trim_end()
            .ends_with("the log is full: nothing more is written for this run")
    );
    // A log that can't be written makes no trouble.
    let mut none = VmLog::none();
    none.write(Level::Error, Source::Vmcraft, "nowhere");
    assert!(none.path().is_none());
    // A folder that can't be made is a log that writes nothing.
    let file = dir.path().join("a-file");
    std::fs::write(&file, b"").unwrap();
    assert!(VmLog::open(&file).path().is_none());
}

#[test]
fn secrets_in_qemus_options_are_hidden() {
    assert_eq!(
        hide_secrets("secret,id=s0,data=hunter2,format=raw"),
        "secret,id=s0,data=[hidden],format=raw"
    );
    assert_eq!(
        hide_secrets("vnc=unix:/run/v.sock,password=on,password-secret=s0"),
        "vnc=unix:/run/v.sock,password=[hidden],password-secret=[hidden]"
    );
    // A literal comma (written twice) stays inside its value.
    assert_eq!(
        hide_secrets("file=/a,,b.qcow2,key=abc"),
        "file=/a,,b.qcow2,key=[hidden]"
    );
    // Ordinary options are left alone: `data` only hides in a secret object.
    assert_eq!(
        hide_secrets("memory-backend-memfd,id=mem,size=4G"),
        "memory-backend-memfd,id=mem,size=4G"
    );
    assert_eq!(hide_secrets("driver=x,data=1"), "driver=x,data=1");

    let line = command_line(
        Path::new("/usr/bin/qemu-system-x86_64"),
        &[
            OsString::from("-name"),
            OsString::from("My VM"),
            OsString::from("-object"),
            OsString::from("secret,id=s,data=topsecret"),
        ],
    );
    assert_eq!(
        line,
        "/usr/bin/qemu-system-x86_64 -name 'My VM' -object secret,id=s,data=[hidden]"
    );
    assert!(!line.contains("topsecret"));
}

#[test]
fn events_get_levels_and_qemus_times() {
    assert_eq!(
        event("GUEST_PANICKED", &json!({"action": "pause"})).0,
        Level::Error
    );
    assert_eq!(event("BLOCK_IO_ERROR", &json!({})).0, Level::Error);
    assert_eq!(event("RTC_CHANGE", &json!({"offset": 1})).0, Level::Debug);
    let (level, text) = event(
        "SHUTDOWN",
        &json!({"guest": true, "reason": "guest-shutdown"}),
    );
    assert_eq!(level, Level::Info);
    assert_eq!(text, r#"SHUTDOWN {"guest":true,"reason":"guest-shutdown"}"#);
    assert_eq!(event("STOP", &serde_json::Value::Null).1, "STOP");
    assert_eq!(event("RESUME", &json!({})).1, "RESUME");
    // A hostile name is cut short.
    assert_eq!(
        event(&"X".repeat(5000), &serde_json::Value::Null).1.len(),
        100
    );

    assert_eq!(
        event_time(10, 5),
        UNIX_EPOCH + Duration::from_secs(10) + Duration::from_micros(5)
    );
    // Nonsense times are now.
    let now = SystemTime::now();
    for (s, us) in [(-1, 0), (10, -1), (10, 2_000_000)] {
        assert!(event_time(s, us) >= now);
    }
}

#[cfg(unix)]
#[test]
fn how_qemu_ended_is_said_plainly() {
    use std::os::unix::process::ExitStatusExt;
    let exited = |code: i32| std::process::ExitStatus::from_raw(code << 8);
    let signalled = |signal: i32| std::process::ExitStatus::from_raw(signal);
    assert_eq!(
        ending(Some(exited(0)), false),
        (Level::Info, "QEMU exited normally (status 0)".into())
    );
    assert_eq!(ending(Some(exited(1)), true).0, Level::Error);
    let (level, words) = ending(Some(signalled(11)), true);
    assert_eq!(level, Level::Error);
    assert!(words.contains("SIGSEGV"), "{words}");
    let (level, words) = ending(Some(signalled(9)), true);
    assert_eq!(level, Level::Warn);
    assert!(words.contains("powered off, or killed"), "{words}");
    assert!(!words.contains("outside"), "{words}");
    // A signal vmcraft didn't send: killed from outside.
    let (level, words) = ending(Some(signalled(9)), false);
    assert_eq!(level, Level::Error);
    assert!(words.contains("something outside ended it"), "{words}");
    assert_eq!(ending(None, true).0, Level::Warn);
}

#[test]
fn helper_output_is_read_from_its_end_with_levels() {
    assert_eq!(
        output_level("qemu-system-x86_64: warning: host doesn't support"),
        Level::Warn
    );
    assert_eq!(
        output_level("qemu-system-x86_64: -drive x: Could not open 'a'"),
        Level::Error
    );
    assert_eq!(
        output_level("char device redirected to /dev/pts/3"),
        Level::Info
    );

    let dir = tempfile::tempdir().unwrap();
    let short = dir.path().join("short.log");
    std::fs::write(&short, "one\ntwo\n").unwrap();
    assert_eq!(tail(&short).unwrap(), "one\ntwo\n");
    let empty = dir.path().join("empty.log");
    std::fs::write(&empty, "").unwrap();
    assert_eq!(tail(&empty), None);
    assert_eq!(tail(&dir.path().join("missing.log")), None);
    let long = dir.path().join("long.log");
    let mut text = String::new();
    for n in 0..20_000 {
        text.push_str(&format!("line {n}\n"));
    }
    std::fs::write(&long, &text).unwrap();
    let end = tail(&long).unwrap();
    assert!(end.starts_with("(earlier output left out)\nline "));
    assert!(end.ends_with("line 19999\n"));
    assert!(end.len() as u64 <= HELPER_TAIL + 30);
}

#[test]
fn sizes_read_naturally() {
    assert_eq!(size(40 << 30), "40.0 GiB");
    assert_eq!(size(512 << 20), "512.0 MiB");
    assert_eq!(size(1536), "1.5 KiB");
    assert_eq!(size(7), "7 bytes");
}

#[test]
fn the_header_names_the_host_qemu_and_every_device() {
    let dir = tempfile::tempdir().unwrap();
    let spec = spec::VmSpec::from_json(include_str!("../../../spec/tests/data/v1-windows-11.json"))
        .unwrap();
    let bundle = bundle::Bundle::create(&dir.path().join("vm"), spec).unwrap();
    let mut host = crate::host::Host::empty(dir.path().join("run"));
    host.qemu_version = Some((10, 1));
    let args = [
        OsString::from("-object"),
        OsString::from("secret,id=pw,data=letmein"),
    ];
    let disks = bundle.spec().disks.len();
    // Each disk a qcow2 image of 32 GiB, by its header.
    let mut image = vec![0_u8; 80];
    image[..4].copy_from_slice(b"QFI\xfb");
    image[4..8].copy_from_slice(&2_u32.to_be_bytes());
    image[24..32].copy_from_slice(&(32_u64 << 30).to_be_bytes());
    for disk in &bundle.spec().disks {
        let path = bundle.path_of(&disk.file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &image).unwrap();
    }
    let mut log = VmLog::open(bundle.root());
    header(
        &mut log,
        &Start {
            bundle: &bundle,
            host: &host,
            qemu: Path::new("/usr/bin/qemu-system-x86_64"),
            args: &args,
            incoming: false,
            firmware: None,
            disk_ssd: &vec![true; disks],
            accel: crate::cmdline::Accel::Kvm,
        },
    );
    let text = read(log.path().unwrap());
    for words in [
        "vmcraft: VM ",
        "vmcraft: vmcraft ",
        "vmcraft: host: ",
        "QEMU: /usr/bin/qemu-system-x86_64, version 10.1, accelerator KVM",
        "machine: q35 ",
        "guest windows",
        "processors: ",
        "firmware: UEFI, secure boot on; TPM: on (swtpm)",
        "(qcow2, 32.0 GiB, ",
        "reported as an SSD",
        "network adapter ",
        ", MAC ",
        "DEBUG [vm] vmcraft: command line: /usr/bin/qemu-system-x86_64 -object secret,id=pw,data=[hidden]",
    ] {
        assert!(text.contains(words), "no {words:?} in\n{text}");
    }
    assert!(!text.contains("letmein"));
    // The log is no bundle content.
    let files = bundle.verify_files().unwrap();
    assert!(
        files
            .iter()
            .all(|f| !f.as_str().starts_with(bundle::LOGS_DIR))
    );
}
