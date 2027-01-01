//! A real unattended Windows install (M5.9), from end to end: a VM made from the
//! catalog's Windows entry with the ISO in `VMCRAFT_TEST_WINDOWS_ISO` and the virtio-win
//! ISO in `VMCRAFT_TEST_VIRTIO_WIN` installs with nothing asked, to a desktop with the
//! guest tools installed and Remote Desktop answering through Connect now. Then it is
//! generalized, made a template, and a linked clone starts with its own name and the
//! same account, Remote Desktop answering again.
//!
//! Optional: `VMCRAFT_TEST_KEEP` (keep a failed run's folder), `VMCRAFT_TEST_WINDOWS_OS` (the catalog entry, `windows-11` by default) and
//! `VMCRAFT_TEST_WINDOWS_EDITION` (the `install.wim` image name; else the catalog's) and
//! `VMCRAFT_TEST_WINDOWS_EVALUATION` (set for Microsoft's evaluation media: no key).
//! Each step's time is printed (run with `--nocapture`), for the polish bar.
//!
//! Everything is in a temporary folder: the keyring is a folder there, and the ISOs are
//! only read.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    dir: Option<TempDir>,
    registry: Registry,
    engine: Engine,
    started: Instant,
    running: Vec<PathBuf>,
}

impl Lab {
    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn ok(&mut self, id: &str, arguments: Value) -> Value {
        match self.run(id, arguments) {
            Ok(said) => said,
            Err(e) => panic!("{id}: {e}"),
        }
    }

    fn say(&self, what: &str) {
        let at = self.started.elapsed().as_secs();
        eprintln!("[{:>3}:{:02}] {what}", at / 60, at % 60);
    }

    fn power_on(&mut self, vm: &Path) {
        self.ok("vm.power-on", json!({"bundle": vm}));
        self.running.push(vm.to_path_buf());
    }

    /// Follows `vm.install-status` until done, saying each new state; fails on
    /// `failed` or after `limit`.
    fn install(&mut self, vm: &Path, limit: Duration) -> Value {
        let end = Instant::now() + limit;
        let mut last = String::new();
        loop {
            let said = self.ok("vm.install-status", json!({"bundle": vm}));
            let state = said["state"].as_str().unwrap_or("?").to_owned();
            if state != last {
                self.say(&format!("install: {state} ({})", said["hint"]));
                last.clone_from(&state);
            }
            match state.as_str() {
                "done" => return said,
                "failed" => panic!("the install failed: {said}"),
                _ => {}
            }
            assert!(Instant::now() < end, "not installed in time: {said}");
            std::thread::sleep(Duration::from_secs(10));
        }
    }

    /// Asks Connect now until Remote Desktop answers.
    fn remote_desktop(&mut self, vm: &Path, user: &str) -> Value {
        let end = Instant::now() + Duration::from_secs(300);
        loop {
            match self.run("vm.connect", json!({"bundle": vm})) {
                Ok(said) if said["ready"] == true => {
                    assert_eq!(said["protocol"], "rdp", "{said}");
                    assert_eq!(said["user"], user, "{said}");
                    return said;
                }
                Ok(said) => assert!(Instant::now() < end, "no Remote Desktop: {said}"),
                Err(CommandError::Failed(why)) if why.contains("no Remote Desktop client") => {
                    // The guest answered; this computer just has no client to give.
                    return json!({"ready": true, "client": false});
                }
                Err(e) => panic!("vm.connect: {e}"),
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    }

    /// Waits for `vm` to be off (sysprep shuts it down).
    fn until_off(&mut self, vm: &Path, limit: Duration) {
        let end = Instant::now() + limit;
        loop {
            let said = self.ok("vm.status", json!({"bundle": vm}));
            if said["running"] != true {
                self.running.retain(|r| r != vm);
                return;
            }
            let generalize = self.ok("vm.install-status", json!({"bundle": vm}));
            assert_ne!(generalize["generalize"]["state"], "failed", "{generalize}");
            assert!(Instant::now() < end, "still running: {said}");
            std::thread::sleep(Duration::from_secs(10));
        }
    }
}

impl Lab {
    /// This host's programs with `virtio` as virtio-win, everything else (library,
    /// secrets, VMs) in a temporary folder.
    fn new(virtio: &Path) -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = Host::detect();
        // Nothing of the user's: every file in the temporary folder.
        host.runtime_root = dir.path().join("run");
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.settings = dir.path().join("settings.json");
        host.image_cache = dir.path().join("images");
        host.image_cache_default = dir.path().join("images");
        host.image_cache_chosen = false;
        host.vm_folder = dir.path().join("vms");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        host.virtio_win = engine::guest_tools::inspect(virtio);
        assert!(host.virtio_win.is_ok(), "{:?}", host.virtio_win);
        Lab {
            dir: Some(dir),
            registry: Registry::default(),
            engine: Engine::new(host),
            started: Instant::now(),
            running: Vec::new(),
        }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        for vm in std::mem::take(&mut self.running) {
            let _ = self.run("vm.power-off", json!({"bundle": vm}));
        }
        // VMCRAFT_TEST_KEEP: a failed run's folder (disks, logs) is kept to look at.
        if std::thread::panicking()
            && std::env::var_os("VMCRAFT_TEST_KEEP").is_some()
            && let Some(dir) = self.dir.take()
        {
            eprintln!("kept: {}", dir.keep().display());
        }
    }
}

#[test]
#[ignore = "needs QEMU, a Windows ISO in VMCRAFT_TEST_WINDOWS_ISO and virtio-win in VMCRAFT_TEST_VIRTIO_WIN; takes about an hour; run with --ignored"]
fn windows_installs_unattended_then_clones() {
    let (Some(iso), Some(virtio)) = (
        std::env::var_os("VMCRAFT_TEST_WINDOWS_ISO").map(PathBuf::from),
        std::env::var_os("VMCRAFT_TEST_VIRTIO_WIN").map(PathBuf::from),
    ) else {
        eprintln!("VMCRAFT_TEST_WINDOWS_ISO or VMCRAFT_TEST_VIRTIO_WIN is not set: skipped");
        return;
    };
    let os = std::env::var("VMCRAFT_TEST_WINDOWS_OS").unwrap_or_else(|_| "windows-11".into());
    let mut lab = Lab::new(&virtio);
    let folder = lab.dir.as_ref().unwrap().path().to_path_buf();

    let mut create = json!({"folder": folder, "name": "Win Test", "os": os, "iso": iso,
                            "guest-user": "tester", "disk-gib": 40});
    if let Ok(edition) = std::env::var("VMCRAFT_TEST_WINDOWS_EDITION") {
        create["edition"] = json!(edition);
    }
    if std::env::var_os("VMCRAFT_TEST_WINDOWS_EVALUATION").is_some() {
        create["evaluation"] = json!(true);
    }
    let made = lab.ok("vm.create", create);
    let gold = PathBuf::from(made["bundle"].as_str().unwrap());
    lab.say(&format!("made: {made}"));
    lab.power_on(&gold);
    let done = lab.install(&gold, Duration::from_secs(90 * 60));
    let installed = lab.started.elapsed();
    lab.say(&format!(
        "installed in {} min: {done}",
        installed.as_secs() / 60
    ));

    // Windows' tools are virtio-win's: the guest agent and the drivers.
    let tools = lab.ok("vm.tools", json!({"bundle": gold}));
    assert_eq!(tools["state"], "installed", "{tools}");
    assert!(tools["agent_version"].is_string(), "{tools}");
    assert!(
        tools["drivers"].as_array().is_some_and(|d| !d.is_empty()),
        "{tools}"
    );
    let connect = lab.remote_desktop(&gold, "tester");
    lab.say(&format!("Remote Desktop: {connect}"));
    let password = lab.ok("vm.password", json!({"bundle": gold}));
    assert_eq!(password["user"], "tester", "{password}");
    assert!(password["password"].as_str().is_some_and(|p| p.len() >= 12));

    // Install once, clone many.
    let generalize = lab.ok("vm.generalize", json!({"bundle": gold}));
    lab.say(&format!("generalize: {generalize}"));
    lab.until_off(&gold, Duration::from_secs(30 * 60));
    let status = lab.ok("vm.install-status", json!({"bundle": gold}));
    assert_eq!(status["generalize"]["state"], "done", "{status}");
    assert_eq!(status["finished"], true, "{status}");
    lab.say("generalized and off");
    let template = lab.ok("vm.make-template", json!({"bundle": gold}));
    assert_eq!(template["generalized"], true, "{template}");

    let cloned = lab.ok(
        "vm.clone",
        json!({"bundle": gold, "name": "Win Desk", "linked": true}),
    );
    assert_eq!(cloned["first_start"]["user"], "tester", "{cloned}");
    let desk = PathBuf::from(cloned["bundle"].as_str().unwrap());
    lab.power_on(&desk);
    let done = lab.install(&desk, Duration::from_secs(30 * 60));
    lab.say(&format!("the clone is ready: {done}"));
    let tools = lab.ok("vm.tools", json!({"bundle": desk}));
    assert_eq!(tools["state"], "installed", "{tools}");
    lab.remote_desktop(&desk, "tester");
    lab.say(&format!(
        "done; the install itself took {} min",
        installed.as_secs() / 60
    ));
}

/// Runs `program` with `args` in the guest through its agent, waits up to `limit`, and
/// gives its exit code and output.
fn guest_run(lab: &Lab, vm: &Path, program: &str, args: &[&str], limit: Duration) -> (i64, String) {
    use base64::Engine as _;
    let id = bundle::Bundle::open(vm).unwrap().spec().id;
    let socket = lab
        .engine
        .host
        .runtime_root
        .join(id.to_string())
        .join(engine::launcher::AGENT_SOCKET);
    let mut agent = qmp::ga::GuestAgent::connect_unix(&socket, Duration::from_secs(10)).unwrap();
    let started = agent
        .execute(
            "guest-exec",
            &json!({"path": program, "arg": args, "capture-output": true}),
        )
        .unwrap();
    let pid = started["pid"].as_i64().unwrap();
    let end = Instant::now() + limit;
    loop {
        let status = agent
            .execute("guest-exec-status", &json!({"pid": pid}))
            .unwrap();
        if status["exited"] == true {
            let out = status["out-data"]
                .as_str()
                .map(|d| {
                    String::from_utf8_lossy(
                        &base64::engine::general_purpose::STANDARD.decode(d).unwrap(),
                    )
                    .into_owned()
                })
                .unwrap_or_default();
            return (status["exitcode"].as_i64().unwrap_or(-1), out);
        }
        assert!(Instant::now() < end, "{program} still running");
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// M6.4 on Windows: a folder shared before the install is mounted on a drive letter by
/// `vm.mount-shares` once WinFsp is in the guest (the MSI in `VMCRAFT_TEST_WINFSP`,
/// copied in and installed by the test, as a user would; vmcraft never downloads it),
/// and read and written from both sides. Before WinFsp, it says to install it.
#[test]
#[ignore = "needs QEMU, virtiofsd, a Windows ISO in VMCRAFT_TEST_WINDOWS_ISO, virtio-win in VMCRAFT_TEST_VIRTIO_WIN and a WinFsp MSI in VMCRAFT_TEST_WINFSP; run with --ignored"]
fn windows_mounts_shared_folders_through_winfsp() {
    let (Some(iso), Some(virtio), Some(winfsp)) = (
        std::env::var_os("VMCRAFT_TEST_WINDOWS_ISO").map(PathBuf::from),
        std::env::var_os("VMCRAFT_TEST_VIRTIO_WIN").map(PathBuf::from),
        std::env::var_os("VMCRAFT_TEST_WINFSP").map(PathBuf::from),
    ) else {
        eprintln!(
            "VMCRAFT_TEST_WINDOWS_ISO, VMCRAFT_TEST_VIRTIO_WIN or VMCRAFT_TEST_WINFSP is not set: skipped"
        );
        return;
    };
    let mut lab = Lab::new(&virtio);
    if let Some(program) = std::env::var_os("VMCRAFT_TEST_VIRTIOFSD") {
        lab.engine.host.virtiofsd = Some(PathBuf::from(program));
    }
    if lab.engine.host.virtiofsd.is_none() {
        eprintln!("virtiofsd is not installed (or set VMCRAFT_TEST_VIRTIOFSD): skipped");
        return;
    }
    let folder = lab.dir.as_ref().unwrap().path().to_path_buf();
    let share = folder.join("projects");
    std::fs::create_dir(&share).unwrap();
    std::fs::write(share.join("hello.txt"), b"from-the-host").unwrap();

    let os = std::env::var("VMCRAFT_TEST_WINDOWS_OS").unwrap_or_else(|_| "windows-11".into());
    let mut create = json!({"folder": folder, "name": "Win Share", "os": os, "iso": iso,
                            "guest-user": "tester", "disk-gib": 40});
    if let Ok(edition) = std::env::var("VMCRAFT_TEST_WINDOWS_EDITION") {
        create["edition"] = json!(edition);
    }
    if std::env::var_os("VMCRAFT_TEST_WINDOWS_EVALUATION").is_some() {
        create["evaluation"] = json!(true);
    }
    let made = lab.ok("vm.create", create);
    let vm = PathBuf::from(made["bundle"].as_str().unwrap());
    lab.ok("vm.share-add", json!({"bundle": vm, "host-path": share}));
    lab.power_on(&vm);
    lab.install(&vm, Duration::from_secs(90 * 60));
    lab.say("installed");

    // No WinFsp yet: said so.
    match lab.run("vm.mount-shares", json!({"bundle": vm})) {
        Err(CommandError::Failed(why)) => {
            assert!(why.contains("WinFsp isn't installed"), "{why}");
        }
        other => panic!("expected WinFsp to be missing: {other:?}"),
    }

    // WinFsp in, as a user would install it.
    lab.ok("vm.drop-file", json!({"bundle": vm, "file": winfsp}));
    let end = Instant::now() + Duration::from_secs(300);
    let msi = loop {
        let said = lab.ok("vm.transfers", json!({"bundle": vm}));
        let copy = said["transfers"][0].clone();
        match copy["state"].as_str() {
            Some("done") => break copy["guest_path"].as_str().unwrap().to_owned(),
            Some("failed") => panic!("{copy}"),
            _ => {}
        }
        assert!(Instant::now() < end, "not copied: {copy}");
        std::thread::sleep(Duration::from_secs(2));
    };
    let (code, out) = guest_run(
        &lab,
        &vm,
        "msiexec.exe",
        &["/i", &msi, "/qn", "/norestart"],
        Duration::from_secs(600),
    );
    assert_eq!(code, 0, "WinFsp's installer: {out}");
    lab.say("WinFsp installed");

    let mounted = lab.ok("vm.mount-shares", json!({"bundle": vm}));
    lab.say(&format!("mounted: {mounted}"));
    let output = mounted["output"].as_str().unwrap();
    let letter = output
        .split("mounted projects on ")
        .nth(1)
        .and_then(|rest| rest.get(..2))
        .unwrap_or_else(|| panic!("no drive letter in {output:?}"))
        .to_owned();
    // Mounted already: a second time changes nothing.
    let again = lab.ok("vm.mount-shares", json!({"bundle": vm}));
    assert_eq!(again["output"], "", "{again}");

    let hello = format!("{letter}\\hello.txt");
    let (code, out) = guest_run(
        &lab,
        &vm,
        "cmd.exe",
        &["/c", "type", &hello],
        Duration::from_secs(60),
    );
    assert_eq!((code, out.trim()), (0, "from-the-host"));
    let back = format!("{letter}\\back.txt");
    let (code, out) = guest_run(
        &lab,
        &vm,
        "powershell.exe",
        &[
            "-NoProfile",
            "-Command",
            &format!("Set-Content -LiteralPath '{back}' -Value 'from-windows' -NoNewline"),
        ],
        Duration::from_secs(60),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        std::fs::read_to_string(share.join("back.txt")).unwrap(),
        "from-windows"
    );
    lab.say("read and written from Windows");
}

/// [`guest_run`], or `None` while the guest agent doesn't answer (during a restart).
fn try_guest_run(lab: &Lab, vm: &Path, script: &str) -> Option<(i64, String)> {
    use base64::Engine as _;
    let id = bundle::Bundle::open(vm).ok()?.spec().id;
    let socket = lab
        .engine
        .host
        .runtime_root
        .join(id.to_string())
        .join(engine::launcher::AGENT_SOCKET);
    let mut agent = qmp::ga::GuestAgent::connect_unix(&socket, Duration::from_secs(10)).ok()?;
    let started = agent
        .execute(
            "guest-exec",
            &json!({"path": "powershell.exe", "arg": ["-NoProfile", "-Command", script],
                    "capture-output": true}),
        )
        .ok()?;
    let pid = started["pid"].as_i64()?;
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        let status = agent
            .execute("guest-exec-status", &json!({"pid": pid}))
            .ok()?;
        if status["exited"] == true {
            let out = status["out-data"]
                .as_str()
                .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
                .map(|d| String::from_utf8_lossy(&d).into_owned())
                .unwrap_or_default();
            return Some((status["exitcode"].as_i64().unwrap_or(-1), out));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    None
}

/// UI.8 on Windows: Autologin, with the unattended install's password from the keyring,
/// sets Winlogon (the password as the LSA secret, nothing in plain text, the script
/// gone), and after a restart the account's desktop starts with nobody typing. Off
/// turns it off; an account Windows hasn't is refused.
#[test]
#[ignore = "needs QEMU, a Windows ISO in VMCRAFT_TEST_WINDOWS_ISO and virtio-win in VMCRAFT_TEST_VIRTIO_WIN; run with --ignored"]
fn windows_logs_on_by_itself() {
    let (Some(iso), Some(virtio)) = (
        std::env::var_os("VMCRAFT_TEST_WINDOWS_ISO").map(PathBuf::from),
        std::env::var_os("VMCRAFT_TEST_VIRTIO_WIN").map(PathBuf::from),
    ) else {
        eprintln!("VMCRAFT_TEST_WINDOWS_ISO or VMCRAFT_TEST_VIRTIO_WIN is not set: skipped");
        return;
    };
    let mut lab = Lab::new(&virtio);
    let folder = lab.dir.as_ref().unwrap().path().to_path_buf();
    let os = std::env::var("VMCRAFT_TEST_WINDOWS_OS").unwrap_or_else(|_| "windows-11".into());
    let mut create = json!({"folder": folder, "name": "Win Logon", "os": os, "iso": iso,
                            "guest-user": "tester", "disk-gib": 40});
    if let Ok(edition) = std::env::var("VMCRAFT_TEST_WINDOWS_EDITION") {
        create["edition"] = json!(edition);
    }
    if std::env::var_os("VMCRAFT_TEST_WINDOWS_EVALUATION").is_some() {
        create["evaluation"] = json!(true);
    }
    let made = lab.ok("vm.create", create);
    let vm = PathBuf::from(made["bundle"].as_str().unwrap());
    lab.power_on(&vm);
    lab.install(&vm, Duration::from_secs(90 * 60));
    lab.say("installed");

    match lab.run(
        "vm.autologin",
        json!({"bundle": vm, "account": "nobody", "password": "x"}),
    ) {
        Err(CommandError::Failed(why)) => assert!(why.contains("no account"), "{why}"),
        other => panic!("an unknown account is refused: {other:?}"),
    }
    let said = lab.ok("vm.autologin", json!({"bundle": vm, "account": "tester"}));
    assert_eq!(said["account"], "tester");
    lab.say("autologin on");
    let winlogon =
        r"$w = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'; ";
    let (code, out) = try_guest_run(
        &lab,
        &vm,
        &format!(
            "{winlogon}\"$($w.AutoAdminLogon)|$($w.DefaultUserName)|$($null -eq $w.DefaultPassword)|$(Test-Path C:\\Windows\\Temp\\*-autologin.ps1)\""
        ),
    )
    .unwrap();
    assert_eq!((code, out.trim()), (0, "1|tester|True|False"));

    let boot = "(Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToString('o')";
    let (_, before) = try_guest_run(&lab, &vm, boot).unwrap();
    // A restart from inside Windows, as its Start menu does.
    let (code, out) = try_guest_run(&lab, &vm, "shutdown.exe /r /t 5").unwrap();
    assert_eq!(code, 0, "{out}");
    let end = Instant::now() + Duration::from_secs(15 * 60);
    loop {
        let seen = try_guest_run(
            &lab,
            &vm,
            &format!(
                "{boot} + '|' + ((Get-Process explorer -IncludeUserName -ErrorAction SilentlyContinue | ForEach-Object UserName) -join ',')"
            ),
        );
        if let Some((0, out)) = &seen
            && let Some((booted, users)) = out.trim().split_once('|')
            && booted != before.trim()
            && users.contains("tester")
        {
            lab.say(&format!("logged on by itself after the restart: {users}"));
            break;
        }
        assert!(Instant::now() < end, "no automatic logon: {seen:?}");
        std::thread::sleep(Duration::from_secs(10));
    }

    let said = lab.ok("vm.autologin", json!({"bundle": vm}));
    assert_eq!(said["account"], Value::Null);
    let (code, out) =
        try_guest_run(&lab, &vm, &format!("{winlogon}\"$($w.AutoAdminLogon)\"")).unwrap();
    assert_eq!((code, out.trim()), (0, "0"));
    let spec: Value =
        serde_json::from_str(&std::fs::read_to_string(vm.join("vm.json")).unwrap()).unwrap();
    assert!(spec.pointer("/options/autologin").is_none(), "{spec}");
    lab.say("autologin off");
}

/// A VNC connection to a running VM, for pressing Setup's keys as a person would.
struct Keys {
    stream: std::os::unix::net::UnixStream,
    client: rfb::Client,
}

impl Keys {
    fn open(lab: &mut Lab, vm: &Path) -> Self {
        let stream = lab.engine.open_vnc(vm).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut keys = Keys {
            stream,
            client: rfb::Client::new(),
        };
        let end = Instant::now() + Duration::from_secs(30);
        while !(keys.client.ready() && keys.client.extended_keys()) {
            assert!(Instant::now() < end, "no VNC session: {:?}", keys.client);
            keys.pump(Duration::from_millis(200));
        }
        keys
    }

    /// Sends what is waiting and reads the server for `time`.
    fn pump(&mut self, time: Duration) {
        use std::io::{Read as _, Write as _};
        let end = Instant::now() + time;
        let mut buffer = vec![0; 1 << 16];
        loop {
            self.stream.write_all(&self.client.take_output()).unwrap();
            match self.stream.read(&mut buffer) {
                Ok(0) => panic!("QEMU closed the VNC connection"),
                Ok(n) => self.client.feed(&buffer[..n]).unwrap(),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => panic!("{e}"),
            }
            let _ = self.client.take_events();
            if Instant::now() >= end {
                return;
            }
        }
    }

    /// Presses and releases the keys `qnums`, held together in order.
    fn press(&mut self, qnums: &[u32]) {
        for &key in qnums {
            assert!(self.client.key(key, true));
            self.pump(Duration::from_millis(60));
        }
        for &key in qnums.iter().rev() {
            assert!(self.client.key(key, false));
            self.pump(Duration::from_millis(60));
        }
    }

    /// Waits until the screen stays the same for 3 s, at most `limit`.
    fn settle(&mut self, limit: Duration) {
        let end = Instant::now() + limit;
        let mut last = Vec::new();
        let mut since = Instant::now();
        while Instant::now() < end {
            self.pump(Duration::from_millis(500));
            let now = self.client.framebuffer().to_vec();
            if now != last {
                last = now;
                since = Instant::now();
            } else if since.elapsed() >= Duration::from_secs(3) {
                return;
            }
        }
    }

    /// Waits until Setup's window is up: the middle of the screen white, not the blue
    /// of "Setup is starting".
    fn setup_window(&mut self, limit: Duration) {
        let end = Instant::now() + limit;
        loop {
            self.pump(Duration::from_secs(1));
            let (width, height) = self.client.size();
            let middle = usize::try_from((height / 2 * width + width / 2) * 4).unwrap();
            let pixel = self.client.framebuffer().get(middle..middle + 3);
            if pixel.is_some_and(|rgb| rgb.iter().all(|&c| c > 0xe0)) {
                return self.settle(Duration::from_secs(30));
            }
            assert!(Instant::now() < end, "no Setup window");
        }
    }

    /// Presses `qnums` and waits for the next page to be drawn, at most `limit`.
    fn next_page(&mut self, qnums: &[u32], limit: Duration) {
        let before = self.client.framebuffer().to_vec();
        self.press(qnums);
        let end = Instant::now() + limit;
        while self.client.framebuffer() == before.as_slice() {
            assert!(
                Instant::now() < end,
                "the page didn't change after {qnums:x?}"
            );
            self.pump(Duration::from_millis(500));
        }
        // Past any "Setup is starting" between pages.
        self.setup_window(limit);
    }
}

/// XT key numbers, as QEMU's extended key events take them.
const ENTER: u32 = 0x1c;
const ALT: u32 = 0x38;
const SPACE: u32 = 0x39;
const KEY_C: u32 = 0x2e;
const KEY_I: u32 = 0x17;
const KEY_N: u32 = 0x31;

/// UI.24: Windows installed by hand onto a VirtIO disk. The VM starts with the drivers
/// disk, Setup is taken through its pages with the keys a person presses, and it finds
/// the disk by itself, with no "Load driver": it partitions it and installs. With
/// `VMCRAFT_TEST_SHOTS` set to a folder, a picture of each page is saved there.
#[test]
#[ignore = "needs QEMU, a Windows ISO in VMCRAFT_TEST_WINDOWS_ISO and virtio-win in VMCRAFT_TEST_VIRTIO_WIN; run with --ignored"]
fn windows_setup_lists_a_virtio_disk_without_load_driver() {
    let (Some(iso), Some(virtio)) = (
        std::env::var_os("VMCRAFT_TEST_WINDOWS_ISO").map(PathBuf::from),
        std::env::var_os("VMCRAFT_TEST_VIRTIO_WIN").map(PathBuf::from),
    ) else {
        eprintln!("VMCRAFT_TEST_WINDOWS_ISO or VMCRAFT_TEST_VIRTIO_WIN is not set: skipped");
        return;
    };
    let shots = std::env::var_os("VMCRAFT_TEST_SHOTS").map(PathBuf::from);
    let mut lab = Lab::new(&virtio);
    let folder = lab.dir.as_ref().unwrap().path().to_path_buf();
    let os = std::env::var("VMCRAFT_TEST_WINDOWS_OS").unwrap_or_else(|_| "windows-11".into());
    let made = lab.ok(
        "vm.create",
        json!({"folder": folder, "name": "Win By Hand", "os": os, "iso": iso,
               "unattended": false, "disk-gib": 40}),
    );
    let vm = PathBuf::from(made["bundle"].as_str().unwrap());
    let spec: Value =
        serde_json::from_str(&std::fs::read_to_string(vm.join("vm.json")).unwrap()).unwrap();
    assert_eq!(spec["disks"][0]["bus"], "virtio-scsi", "{spec}");
    let disk = vm.join("disks/disk0.qcow2");
    assert_eq!(bundle::is_unpartitioned(&disk), Ok(true));
    lab.power_on(&vm);
    let id = spec["id"].as_str().unwrap();
    let answers = lab.engine.host.runtime_root.join(id).join("answers.iso");
    assert!(answers.exists(), "no drivers disk at {}", answers.display());
    lab.say("started with the drivers disk");

    let mut keys = Keys::open(&mut lab, &vm);
    let shot = |lab: &mut Lab, name: &str| {
        if let Some(dir) = &shots {
            let path = dir.join(format!("{name}.png"));
            let _ = lab.run("vm.screenshot", json!({"bundle": vm, "path": path}));
        }
    };
    // "Press any key to boot from CD or DVD": Enter for a while.
    for _ in 0..30 {
        keys.press(&[ENTER]);
        keys.pump(Duration::from_millis(400));
    }
    keys.setup_window(Duration::from_secs(300));
    shot(&mut lab, "1-language");
    let page = Duration::from_secs(120);
    keys.next_page(&[ALT, KEY_N], page); // Next
    shot(&mut lab, "2-install-now");
    keys.next_page(&[ALT, KEY_I], page); // Install now
    shot(&mut lab, "3-edition");
    keys.next_page(&[ALT, KEY_N], page); // the first edition
    shot(&mut lab, "4-licence");
    keys.press(&[SPACE]); // I accept (the box has the focus)
    keys.next_page(&[ALT, KEY_N], page);
    shot(&mut lab, "5-type");
    keys.next_page(&[ALT, KEY_C], page); // Custom: Windows only
    shot(&mut lab, "6-disk");
    // The disk page: with the drivers loaded, the disk is listed and chosen, and Next
    // installs onto it. Without them the list is empty and Next does nothing.
    keys.press(&[ALT, KEY_N]);
    let end = Instant::now() + Duration::from_secs(10 * 60);
    while bundle::is_unpartitioned(&disk) == Ok(true) {
        keys.pump(Duration::from_secs(5));
        if Instant::now() >= end {
            shot(&mut lab, "7-stuck");
            panic!("Setup didn't partition the VirtIO disk");
        }
    }
    lab.say("Setup partitioned the VirtIO disk");
    keys.pump(Duration::from_secs(20));
    shot(&mut lab, "7-installing");
}
