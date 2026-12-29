//! VMs made from cloud images: the imported disk, the cloud-init seed, the user's key
//! kept in the keyring (a private folder here, never the real keyring), and clones
//! getting seeds of their own.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use bundle::{Bundle, read_header};
use engine::Engine;
use engine::cloud_init;
use engine::commands::{CommandError, Registry};
use engine::host::{Host, Secrets};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Lab {
    dir: TempDir,
    registry: Registry,
    engine: Engine,
}

impl Lab {
    /// This host's programs when `real`, else none; every file the engine keeps is in
    /// a temporary folder, secrets included.
    fn new(real: bool) -> Self {
        let dir = TempDir::new().unwrap();
        let mut host = if real {
            Host::detect()
        } else {
            let mut host = Host::empty(dir.path().join("run"));
            host.qemu_img = Some(PathBuf::from("/nonexistent/qemu-img"));
            host.qemu_version = Some((8, 2));
            host
        };
        host.runtime_root = dir.path().join("run");
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host.secrets = Secrets::Folder(dir.path().join("secrets"));
        Self {
            dir,
            registry: Registry::default(),
            engine: Engine::new(host),
        }
    }

    fn run(&mut self, id: &str, arguments: Value) -> Result<Value, CommandError> {
        self.registry.run(&mut self.engine, id, &args(arguments))
    }

    fn create(&mut self, extra: Value) -> Result<PathBuf, CommandError> {
        let mut arguments = json!({"folder": self.dir.path(), "name": "Web Server",
                                   "disk-gib": 0, "memory-mib": 256, "cpus": 1,
                                   "cpu-model": "x86-64-v2", "firmware": "bios"});
        arguments.as_object_mut().unwrap().extend(args(extra));
        let created = self.run("vm.create", arguments)?;
        Ok(PathBuf::from(created["bundle"].as_str().unwrap()))
    }

    fn user_public_key(&self) -> String {
        cloud_init::user_public_key(&self.engine.host).unwrap()
    }
}

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_seed_gets_the_users_key_and_a_host_key_of_its_own() {
    let mut lab = Lab::new(false);
    let root = lab
        .create(json!({"cloud-init": true, "guest-user": "tester"}))
        .unwrap();
    let bundle = Bundle::open(&root).unwrap();
    let seed = bundle.seed_path().unwrap().unwrap();
    assert_eq!(
        mode(&seed),
        0o600,
        "the seed holds the guest's private host key"
    );
    let image = fs::read(&seed).unwrap();
    assert_eq!(&image[0x8001..0x8006], b"CD001");

    let config = cloud_init::config_of(&bundle).unwrap().unwrap();
    assert_eq!(config.user, "tester");
    assert_eq!(config.hostname, "web-server");
    // The user's key was made once and is in the store, never in the bundle.
    let public = lab.user_public_key();
    assert_eq!(config.authorized_keys, vec![public.clone()]);
    let stored = Secrets::Folder(lab.dir.path().join("secrets"))
        .store()
        .unwrap()
        .get(cloud_init::USER_KEY)
        .unwrap()
        .unwrap();
    assert!(stored.starts_with(concat!("-----BEGIN OPENSSH PRIVATE", " KEY-----")));
    // The third base64 line holds the key's secret half (the first ones are a header
    // and the public key, the same in every such key file).
    let secret_line = stored.lines().nth(3).unwrap();
    for entry in walk(&root) {
        let bytes = fs::read(&entry).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(secret_line), "{}", entry.display());
    }

    // A second VM: the same user key, another host key.
    let other = lab
        .create(json!({"name": "Second", "cloud-init": true}))
        .unwrap();
    let other = cloud_init::config_of(&Bundle::open(&other).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(other.authorized_keys, vec![public]);
    assert_ne!(other.host_key, config.host_key);
    assert_eq!(other.user, cloud_init::default_guest_user());
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[test]
fn bad_requests_are_refused_and_leave_nothing_behind() {
    let mut lab = Lab::new(false);
    let windows = lab.create(json!({"guest": "windows", "cloud-init": true}));
    assert!(
        windows.unwrap_err().to_string().contains("not Windows"),
        "Windows guests get no seed"
    );
    for user in ["root", "Tester", "a b"] {
        assert!(
            lab.create(json!({"cloud-init": true, "guest-user": user}))
                .is_err(),
            "{user}"
        );
    }
    let alone = lab.create(json!({"guest-user": "tester"})).unwrap_err();
    assert!(alone.to_string().contains("give cloud-init"), "{alone}");
    // No VM without a seed asks for the keyring.
    let plain = lab.create(json!({})).unwrap();
    assert!(Bundle::open(&plain).unwrap().seed_path().unwrap().is_none());
    assert!(!lab.dir.path().join("secrets").exists());
    // A failure removes the half-made bundle: here, a keyring that isn't there.
    lab.engine.host.secrets = Secrets::Unavailable;
    let error = lab
        .create(json!({"name": "Locked", "cloud-init": true}))
        .unwrap_err();
    assert!(error.to_string().contains("keyring"), "{error}");
    assert!(!lab.dir.path().join("Locked").exists());
}

#[test]
fn a_clone_gets_a_new_host_key_and_instance() {
    let mut lab = Lab::new(false);
    let source = lab.create(json!({"cloud-init": true})).unwrap();
    let cloned = lab
        .run("vm.clone", json!({"bundle": source, "name": "Copy 2"}))
        .unwrap();
    let clone = Bundle::open(Path::new(cloned["bundle"].as_str().unwrap())).unwrap();
    let from = cloud_init::config_of(&Bundle::open(&source).unwrap())
        .unwrap()
        .unwrap();
    let to = cloud_init::config_of(&clone).unwrap().unwrap();
    assert_eq!(to.user, from.user);
    assert_eq!(to.authorized_keys, from.authorized_keys);
    assert_ne!(to.host_key, from.host_key);
    assert_eq!(to.hostname, "copy-2");
    let image = fs::read(clone.seed_path().unwrap().unwrap()).unwrap();
    let id = clone.spec().id.to_string();
    assert!(
        image.windows(id.len()).any(|w| w == id.as_bytes()),
        "the clone's id is its instance id"
    );
}

/// Imports through this host's qemu-img, when installed.
#[test]
fn a_disk_image_is_copied_and_grown() {
    let mut lab = Lab::new(true);
    if lab.engine.host.qemu_img.is_none() || lab.engine.host.qemu_version.is_none() {
        return;
    }
    let raw = lab.dir.path().join("cloud.img");
    fs::write(&raw, vec![0_u8; 1 << 20]).unwrap();
    let root = lab
        .create(json!({"disk-image": raw, "disk-gib": 1}))
        .unwrap();
    let bundle = Bundle::open(&root).unwrap();
    let disk = bundle.path_of(&bundle.spec().disks[0].file);
    let header = read_header(&disk).unwrap();
    assert_eq!(header.size, 1 << 30);
    assert!(header.backing_file.is_none());
    assert!(raw.is_file(), "the source is left as it was");
    assert!(
        bundle.seed_path().unwrap().is_none(),
        "cloud-init is asked for, never assumed"
    );

    // Formats vmcraft doesn't import are refused, not read as raw disks.
    let vmdk = lab.dir.path().join("disk.vmdk");
    fs::write(&vmdk, b"KDMV\x01\0\0\0").unwrap();
    let error = lab
        .create(json!({"name": "Other", "disk-image": vmdk}))
        .unwrap_err();
    assert!(error.to_string().contains("VMDK"), "{error}");
    assert!(!lab.dir.path().join("Other").exists());
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Boots a real cloud image (path in `VMCRAFT_TEST_CLOUD_IMAGE`, such as Debian's
/// genericcloud qcow2) and logs in over SSH with the user's key, verifying the host key
/// vmcraft gave the guest.
#[test]
#[ignore = "needs QEMU, ssh and a cloud image in VMCRAFT_TEST_CLOUD_IMAGE; run with --ignored"]
fn a_cloud_image_boots_and_lets_the_user_in_over_ssh() {
    let Some(image) = std::env::var_os("VMCRAFT_TEST_CLOUD_IMAGE") else {
        eprintln!("VMCRAFT_TEST_CLOUD_IMAGE is not set: skipped");
        return;
    };
    let mut lab = Lab::new(true);
    let root = lab
        .create(json!({"disk-image": PathBuf::from(image), "disk-gib": 4,
                       "memory-mib": 1024, "cpu-model": "host", "cloud-init": true,
                       "guest-user": "tester"}))
        .unwrap();
    let port = free_port();
    lab.run(
        "vm.forward-add",
        json!({"bundle": root, "host-port": port, "guest-port": 22}),
    )
    .unwrap();
    let config = cloud_init::config_of(&Bundle::open(&root).unwrap())
        .unwrap()
        .unwrap();
    let known_hosts = lab.dir.path().join("known_hosts");
    fs::write(
        &known_hosts,
        format!("[127.0.0.1]:{port} {}\n", config.host_key),
    )
    .unwrap();
    let key = lab.dir.path().join("secrets").join(cloud_init::USER_KEY);
    assert_eq!(mode(&key), 0o600);

    lab.run("vm.power-on", json!({"bundle": root})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut last = String::new();
    let logged_in = loop {
        let output = Command::new("ssh")
            .arg("-F")
            .arg("/dev/null")
            .arg("-i")
            .arg(&key)
            .args(["-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes"])
            .args(["-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=5"])
            .arg("-o")
            .arg(format!("UserKnownHostsFile={}", known_hosts.display()))
            .args(["-p", &port.to_string(), "tester@127.0.0.1"])
            .args(["sudo", "-n", "cat", "/etc/hostname"])
            .output()
            .unwrap();
        if output.status.success() {
            break String::from_utf8_lossy(&output.stdout).trim().to_owned();
        }
        last = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(
            !last.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
                && !last.contains("Host key verification failed"),
            "the guest's host key must be the one vmcraft made: {last}"
        );
        if Instant::now() > deadline {
            break String::new();
        }
        std::thread::sleep(Duration::from_secs(3));
    };
    let _ = lab.run("vm.power-off", json!({"bundle": root}));
    assert_eq!(
        logged_in, "web-server",
        "no SSH login within 5 minutes: {last}"
    );
}

/// Connect now on a VM with only its own NAT and no forwards: vmcraft makes a forward,
/// lends the keyring's key to its own ssh-agent, pins the host key, and the command it
/// gives logs in.
#[test]
#[ignore = "needs QEMU, ssh and a cloud image in VMCRAFT_TEST_CLOUD_IMAGE; run with --ignored"]
fn connect_now_logs_in_through_a_forward_it_makes() {
    let Some(image) = std::env::var_os("VMCRAFT_TEST_CLOUD_IMAGE") else {
        eprintln!("VMCRAFT_TEST_CLOUD_IMAGE is not set: skipped");
        return;
    };
    let mut lab = Lab::new(true);
    let root = lab
        .create(json!({"disk-image": PathBuf::from(image), "disk-gib": 4,
                       "memory-mib": 1024, "cpu-model": "host", "cloud-init": true,
                       "guest-user": "tester"}))
        .unwrap();
    let stopped = lab.run("vm.connect", json!({"bundle": root})).unwrap_err();
    assert!(stopped.to_string().contains("not running"), "{stopped}");
    lab.run("vm.power-on", json!({"bundle": root})).unwrap();

    let deadline = Instant::now() + Duration::from_secs(300);
    let mut forward = None;
    let connected = loop {
        let result = lab.run("vm.connect", json!({"bundle": root})).unwrap();
        assert_eq!(result["protocol"], "ssh");
        assert_eq!(result["adapter"], "net0");
        assert_eq!(result["host"], "127.0.0.1");
        // The forward is made once and kept while the VM runs.
        match forward {
            None => {
                assert_eq!(result["via"], "new-forward");
                forward = Some(result["port"].clone());
            }
            Some(ref port) => {
                assert_eq!(result["via"], "forward");
                assert_eq!(&result["port"], port);
            }
        }
        if result["ready"] == true || Instant::now() > deadline {
            break result;
        }
        std::thread::sleep(Duration::from_secs(3));
    };
    assert_eq!(connected["ready"], true, "{connected}");
    assert_eq!(connected["host_key"], "pinned");
    assert_eq!(connected["user"], "tester");
    assert_eq!(
        connected["opened"], false,
        "programmatic calls open nothing"
    );

    let command: Vec<String> = connected["command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_owned())
        .collect();
    let output = Command::new(&command[0])
        .args([
            "-F",
            "/dev/null",
            "-o",
            "BatchMode=yes",
            "-o",
            "IdentityFile=none",
        ])
        .args(&command[1..])
        .args(["sudo", "-n", "cat", "/etc/hostname"])
        .output()
        .unwrap();
    let _ = lab.run("vm.power-off", json!({"bundle": root}));
    let agent_pid = fs::read_to_string(lab.engine.host.runtime_root.join("ssh-agent.pid"));
    if let Ok(pid) = &agent_pid {
        let _ = Command::new("kill").arg(pid.trim()).status();
    }
    assert!(agent_pid.is_ok(), "vmcraft's agent records its pid");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "web-server");
}

/// The serial console of a booting cloud image: the kernel and getty write to COM1, and
/// what is typed there reaches the guest.
#[test]
#[ignore = "needs QEMU and a cloud image in VMCRAFT_TEST_CLOUD_IMAGE; run with --ignored"]
fn a_cloud_image_shows_its_login_on_the_serial_console() {
    use std::io::{Read as _, Write as _};

    let Some(image) = std::env::var_os("VMCRAFT_TEST_CLOUD_IMAGE") else {
        eprintln!("VMCRAFT_TEST_CLOUD_IMAGE is not set: skipped");
        return;
    };
    let mut lab = Lab::new(true);
    let root = lab
        .create(json!({"disk-image": PathBuf::from(image), "disk-gib": 4,
                       "memory-mib": 1024, "cpu-model": "host", "cloud-init": true,
                       "guest-user": "tester"}))
        .unwrap();
    let password = lab.run("vm.password", json!({"bundle": root})).unwrap()["password"]
        .as_str()
        .unwrap()
        .to_owned();
    lab.run("vm.power-on", json!({"bundle": root})).unwrap();
    lab.run("vm.serial-console", json!({"bundle": root}))
        .unwrap();
    let mut serial = lab.engine.open_serial(&root).unwrap();
    serial
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut seen = Vec::new();
    let mut buffer = [0_u8; 4096];
    // Reads until `want` shows after `from`, pressing Enter when the port is quiet.
    let mut wait_for = |serial: &mut std::os::unix::net::UnixStream,
                        seen: &mut Vec<u8>,
                        from: usize,
                        want: &[&str],
                        enter: bool|
     -> Option<usize> {
        loop {
            match serial.read(&mut buffer) {
                Ok(0) => return None,
                Ok(n) => seen.extend_from_slice(&buffer[..n]),
                Err(_) if enter => {
                    let _ = serial.write_all(b"\r");
                }
                Err(_) => {}
            }
            let text = String::from_utf8_lossy(seen.get(from..).unwrap_or_default());
            if let Some(found) = want.iter().position(|w| text.contains(w)) {
                return Some(found);
            }
            if Instant::now() > deadline {
                return None;
            }
        }
    };
    let shown = wait_for(&mut serial, &mut seen, 0, &["login:"], true).is_some();

    // The account's console password, made by vmcraft and set through the seed's hash,
    // logs in at the console. cloud-init may still be making the account at the first
    // prompt, so a refusal is tried again.
    let mut logged_in = false;
    for _ in 0..10 {
        if !shown {
            break;
        }
        let from = seen.len();
        serial.write_all(b"tester\r").unwrap();
        if wait_for(&mut serial, &mut seen, from, &["Password:"], false).is_none() {
            break;
        }
        let from = seen.len();
        serial
            .write_all(format!("{password}\r").as_bytes())
            .unwrap();
        // The account's shell may be sh, whose prompt is a bare `$ `.
        match wait_for(
            &mut serial,
            &mut seen,
            from,
            &["incorrect", "tester@", "$ "],
            false,
        ) {
            Some(1 | 2) => {
                let from = seen.len();
                serial.write_all(b"echo logged-in-$((6*7))\r").unwrap();
                logged_in =
                    wait_for(&mut serial, &mut seen, from, &["logged-in-42"], false).is_some();
                break;
            }
            Some(_) => {
                let from = seen.len();
                let _ = wait_for(&mut serial, &mut seen, from, &["login:"], true);
            }
            None => break,
        }
    }
    let _ = lab.run("vm.power-off", json!({"bundle": root}));
    let tail: String = String::from_utf8_lossy(&seen)
        .chars()
        .rev()
        .take(2000)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    assert!(
        shown,
        "no login prompt on the serial port within 5 minutes:\n{tail}"
    );
    assert!(
        String::from_utf8_lossy(&seen).contains("Linux"),
        "the kernel's messages came too"
    );
    assert!(logged_in, "the console password didn't log in:\n{tail}");
    assert!(
        !String::from_utf8_lossy(&seen).contains(&password),
        "the password is never echoed"
    );
}

/// A Linux OS from the catalog starts from its downloaded image, with cloud-init on and
/// the guest tools installed at the first boot; an ISO instead means no seed. Imports
/// through this host's qemu-img, when installed.
#[test]
fn a_catalog_os_starts_from_its_downloaded_image() {
    use sha2::Digest as _;
    let mut lab = Lab::new(true);
    let Some(qemu_img) = lab.engine.host.qemu_img.clone() else {
        return;
    };
    if lab.engine.host.qemu_version.is_none() {
        return;
    }
    // Never the real image cache or settings.
    let cache = lab.dir.path().join("images");
    lab.engine.host.image_cache = cache.clone();
    lab.engine.host.image_cache_default = cache.clone();
    lab.engine.host.image_cache_chosen = false;
    lab.engine.host.settings = lab.dir.path().join("settings.json");
    let os = engine::catalog::find("debian-13").unwrap();
    let create = |lab: &mut Lab, extra: Value| {
        let mut arguments = json!({"folder": lab.dir.path(), "os": "debian-13",
                                   "memory-mib": 256, "cpus": 1});
        arguments.as_object_mut().unwrap().extend(args(extra));
        lab.run("vm.create", arguments)
    };

    // Not downloaded yet: says how to get it, and leaves nothing behind.
    let missing = create(&mut lab, json!({"name": "Early"})).unwrap_err();
    assert!(
        missing.to_string().contains("isn't downloaded yet")
            && missing.to_string().contains("catalog.download"),
        "{missing}"
    );
    assert!(!lab.dir.path().join("Early").exists());

    // Downloaded (here: a small qcow2 and its record, as a download leaves them).
    let folder = cache.join(os.id);
    fs::create_dir_all(&folder).unwrap();
    let image = folder.join(os.cloud_image.unwrap().file_name());
    let made = Command::new(&qemu_img)
        .args(["create", "-q", "-f", "qcow2"])
        .arg(&image)
        .arg("64M")
        .status()
        .unwrap();
    assert!(made.success());
    let hash: String = sha2::Sha512::digest(fs::read(&image).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    fs::write(
        folder.join(format!(
            "{}.verified",
            image.file_name().unwrap().to_string_lossy()
        )),
        format!("sha512:{hash}\n"),
    )
    .unwrap();
    assert_eq!(engine::download::cached(os, &cache), Some(image.clone()));

    let created = create(&mut lab, json!({"name": "Debian", "guest-user": "tester"})).unwrap();
    assert_eq!(created["image"], json!(image));
    assert_eq!(created["tools"], "at-first-boot");
    let root = PathBuf::from(created["bundle"].as_str().unwrap());
    let bundle = Bundle::open(&root).unwrap();
    assert_eq!(bundle.spec().guest.variant.as_deref(), Some("debian-13"));
    // The catalog's 20 GiB, from the image.
    let disk = bundle.path_of(&bundle.spec().disks[0].file);
    assert_eq!(read_header(&disk).unwrap().size, 20 << 30);
    let config = cloud_init::config_of(&bundle).unwrap().unwrap();
    assert!(config.install_tools);
    assert_eq!(config.user, "tester");
    let seed = fs::read(bundle.seed_path().unwrap().unwrap()).unwrap();
    for wanted in [
        "runcmd:",
        "/var/tmp/guest-tools-install.sh",
        "encoding: b64",
    ] {
        assert!(
            seed.windows(wanted.len()).any(|w| w == wanted.as_bytes()),
            "{wanted}"
        );
    }
    assert!(image.is_file(), "the cached image stays for the next VM");

    // A clone doesn't install them again.
    let cloned = lab
        .run("vm.clone", json!({"bundle": root, "name": "Debian 2"}))
        .unwrap();
    let clone = Bundle::open(Path::new(cloned["bundle"].as_str().unwrap())).unwrap();
    assert!(
        !cloud_init::config_of(&clone)
            .unwrap()
            .unwrap()
            .install_tools
    );

    // cloud-init turned off: no seed, no tools.
    let plain = create(&mut lab, json!({"name": "Plain", "cloud-init": false})).unwrap();
    assert!(plain.get("tools").is_none());
    let plain = Bundle::open(Path::new(plain["bundle"].as_str().unwrap())).unwrap();
    assert!(plain.seed_path().unwrap().is_none());

    // From a live ISO instead: no image, no seed, and a disk only when asked.
    let iso = lab.dir.path().join("live.iso");
    fs::write(&iso, b"").unwrap();
    let live = create(&mut lab, json!({"name": "Live", "iso": iso, "disk-gib": 0})).unwrap();
    assert!(live.get("image").is_none());
    let live = Bundle::open(Path::new(live["bundle"].as_str().unwrap())).unwrap();
    assert!(live.seed_path().unwrap().is_none());
    assert!(live.spec().disks.is_empty());
    assert_eq!(live.spec().cdroms[0].image.as_deref(), iso.to_str());
}

/// A live ISO (path in `VMCRAFT_TEST_LIVE_ISO`, such as Alpine's small virt ISO) boots
/// from the CD/DVD drive of a VM with no disk at all (M5.3's ISO path), to a login
/// prompt on the serial console. The ISO is only read.
#[test]
#[ignore = "needs QEMU and a live ISO with a serial console in VMCRAFT_TEST_LIVE_ISO; run with --ignored"]
fn a_live_iso_boots_without_a_disk() {
    use std::io::{Read as _, Write as _};

    let Some(iso) = std::env::var_os("VMCRAFT_TEST_LIVE_ISO").map(PathBuf::from) else {
        eprintln!("VMCRAFT_TEST_LIVE_ISO is not set: skipped");
        return;
    };
    let mut lab = Lab::new(true);
    let created = lab
        .run(
            "vm.create",
            json!({"folder": lab.dir.path(), "name": "Live", "guest": "linux", "iso": iso,
                   "disk-gib": 0, "memory-mib": 512, "cpus": 1}),
        )
        .unwrap();
    let root = PathBuf::from(created["bundle"].as_str().unwrap());
    let bundle = Bundle::open(&root).unwrap();
    assert!(bundle.spec().disks.is_empty());
    assert!(bundle.seed_path().unwrap().is_none());
    lab.run("vm.power-on", json!({"bundle": root})).unwrap();
    let mut serial = lab.engine.open_serial(&root).unwrap();
    serial
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut seen = Vec::new();
    let mut buffer = [0_u8; 4096];
    let shown = loop {
        match serial.read(&mut buffer) {
            Ok(0) => break false,
            Ok(n) => seen.extend_from_slice(&buffer[..n]),
            Err(_) => {
                let _ = serial.write_all(b"\r");
            }
        }
        if String::from_utf8_lossy(&seen).contains("login:") {
            break true;
        }
        if Instant::now() > deadline {
            break false;
        }
    };
    let _ = lab.run("vm.power-off", json!({"bundle": root}));
    let text = String::from_utf8_lossy(&seen);
    let tail: String = text
        .chars()
        .skip(text.chars().count().saturating_sub(2000))
        .collect();
    assert!(shown, "no login prompt from the live ISO:\n{tail}");
}

#[test]
fn a_console_password_is_offered_once_and_only_its_hash_is_in_the_bundle() {
    let mut lab = Lab::new(false);
    let root = lab
        .create(json!({"cloud-init": true, "guest-user": "tester"}))
        .unwrap();
    let bundle = Bundle::open(&root).unwrap();
    assert!(
        cloud_init::config_of(&bundle)
            .unwrap()
            .unwrap()
            .console_password
    );

    // The keyring has it; the info says so without giving it.
    let info = lab.run("vm.info", json!({"bundle": root})).unwrap();
    assert_eq!(
        info["password"],
        json!({"kind": "console", "user": "tester", "available": true, "error": null})
    );
    let shown = lab.run("vm.password", json!({"bundle": root})).unwrap();
    assert_eq!(shown["user"], "tester");
    let password = shown["password"].as_str().unwrap().to_owned();
    assert_eq!(password.len(), 20);

    // The seed has the hash of exactly that password, and no file has the password.
    let image = fs::read(bundle.seed_path().unwrap().unwrap()).unwrap();
    let text = String::from_utf8_lossy(&image);
    let at = text.find("passwd: \"$6$").unwrap() + "passwd: \"".len();
    let hash = &text[at..at + text[at..].find('"').unwrap()];
    let salt = hash.split('$').nth(2).unwrap();
    assert_eq!(seed::crypt::sha512_crypt(password.as_bytes(), salt), hash);
    assert!(text.contains("lock_passwd: false"));
    for entry in walk(&root) {
        let bytes = fs::read(&entry).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(&password),
            "{}",
            entry.display()
        );
    }

    // A clone shares the disk's password, so it gets the keyring entry too, and its
    // seed leaves the password as it is.
    let cloned = lab
        .run("vm.clone", json!({"bundle": root, "name": "Copy"}))
        .unwrap();
    let clone = PathBuf::from(cloned["bundle"].as_str().unwrap());
    assert_eq!(
        lab.run("vm.password", json!({"bundle": clone})).unwrap()["password"],
        password.as_str()
    );
    let clone_seed = fs::read(Bundle::open(&clone).unwrap().seed_path().unwrap().unwrap()).unwrap();
    let clone_text = String::from_utf8_lossy(&clone_seed);
    assert!(clone_text.contains("lock_passwd: false"));
    assert!(!clone_text.contains("passwd: \""));

    // Once copied, it is forgotten: offered only this once.
    lab.run("vm.forget-password", json!({"bundle": root}))
        .unwrap();
    let info = lab.run("vm.info", json!({"bundle": root})).unwrap();
    assert_eq!(info["password"]["available"], false);
    let gone = lab
        .run("vm.password", json!({"bundle": root}))
        .unwrap_err()
        .to_string();
    assert!(gone.contains("offered once"), "{gone}");
    // The clone's copy is its own.
    assert!(lab.run("vm.password", json!({"bundle": clone})).is_ok());
}

#[test]
fn without_a_console_password_the_account_is_locked() {
    let mut lab = Lab::new(false);
    let root = lab
        .create(json!({"cloud-init": true, "console-password": false}))
        .unwrap();
    let bundle = Bundle::open(&root).unwrap();
    let image = fs::read(bundle.seed_path().unwrap().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&image).contains("lock_passwd: true"));
    let info = lab.run("vm.info", json!({"bundle": root})).unwrap();
    assert_eq!(info["password"], Value::Null);
    let error = lab
        .run("vm.password", json!({"bundle": root}))
        .unwrap_err()
        .to_string();
    assert!(error.contains("SSH key"), "{error}");
    assert!(
        lab.run("vm.forget-password", json!({"bundle": root}))
            .is_err()
    );
    // A VM without cloud-init has no password either.
    let plain = lab.create(json!({"name": "Plain"})).unwrap();
    assert_eq!(
        lab.run("vm.info", json!({"bundle": plain})).unwrap()["password"],
        Value::Null
    );
}
