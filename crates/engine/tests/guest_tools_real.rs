//! The guest tools in a real guest (M4.9): a Debian cloud image gets the Linux tools disk,
//! its `install.sh` is run as the by-hand instructions say, and then:
//!
//! - the tools are seen `installed` at vmcraft's version;
//! - Install Guest Tools runs the installer again through the guest agent;
//! - a file dropped on the VM arrives whole through the agent (M3.9's real copy);
//! - after a suspend, the guest's clock is the host's again (M4.8).
//!
//! The clipboard isn't tested here: it needs spice-vdagent in a desktop session, and a
//! cloud image has none.
//!
//! Needs QEMU, ssh, the image in `VMCRAFT_TEST_CLOUD_IMAGE`, and the internet through the
//! VM's NAT (the script installs qemu-guest-agent with apt); without it, it is skipped.
//! Everything is installed in the throwaway guest, never on this computer.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bundle::Bundle;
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
    root: PathBuf,
    port: u16,
}

impl Lab {
    fn run(&mut self, id: &str, extra: Value) -> Result<Value, CommandError> {
        let mut arguments = args(json!({"bundle": self.root}));
        arguments.extend(args(extra));
        self.registry.run(&mut self.engine, id, &arguments)
    }

    /// Runs `command` in the guest over SSH, checking the host key vmcraft made. A
    /// failed connection (ssh's 255: on a slow runner QEMU's forward can accept before
    /// sshd answers, and resets) is tried again for up to a minute.
    fn ssh(&self, command: &str) -> Output {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let output = self.ssh_once(command);
            if output.status.code() != Some(255) || Instant::now() > end {
                return output;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    fn ssh_once(&self, command: &str) -> Output {
        Command::new("ssh")
            .arg("-F")
            .arg("/dev/null")
            .arg("-i")
            .arg(self.dir.path().join("secrets").join(cloud_init::USER_KEY))
            .args(["-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes"])
            .args(["-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=5"])
            .arg("-o")
            .arg(format!(
                "UserKnownHostsFile={}",
                self.dir.path().join("known_hosts").display()
            ))
            .args(["-p", &self.port.to_string(), "tester@127.0.0.1", command])
            .output()
            .unwrap()
    }

    /// `command`'s output, which must succeed.
    fn ssh_ok(&self, command: &str) -> String {
        let output = self.ssh(command);
        assert!(
            output.status.success(),
            "{command}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// Asks `id` until `done` says its reply is the one awaited, for up to `limit`.
    fn until(
        &mut self,
        id: &str,
        limit: Duration,
        done: impl Fn(&Value) -> bool,
    ) -> Result<Value, Value> {
        let end = Instant::now() + limit;
        loop {
            let said = self.run(id, json!({})).unwrap();
            if done(&said) {
                return Ok(said);
            }
            if Instant::now() > end {
                return Err(said);
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = self.run("vm.power-off", json!({}));
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A running Debian cloud image with an SSH forward, logged in to once; `None` when
/// the image isn't given.
fn boot() -> Option<Lab> {
    boot_as(false)
}

/// [`boot`]; with `catalog`, the image is put in a temporary image cache as the
/// catalog's Debian 12 (it must be Debian 12's genericcloud image) and the VM is made
/// from the catalog, as the New VM form will.
fn boot_as(catalog: bool) -> Option<Lab> {
    boot_with(catalog, |_| {})
}

/// [`boot_as`], with `before` changing the VM before its first start.
fn boot_with(catalog: bool, before: impl FnOnce(&mut Lab)) -> Option<Lab> {
    let image = PathBuf::from(std::env::var_os("VMCRAFT_TEST_CLOUD_IMAGE")?);
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    if let Some(program) = std::env::var_os("VMCRAFT_TEST_VIRTIOFSD") {
        host.virtiofsd = Some(PathBuf::from(program));
    }
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    // Never the real image cache or settings.
    host.image_cache = dir.path().join("images");
    host.image_cache_default = host.image_cache.clone();
    host.image_cache_chosen = false;
    host.settings = dir.path().join("settings.json");
    let arguments = if catalog {
        let os = engine::catalog::find("debian-12").unwrap();
        let name = os.cloud_image.unwrap().file_name();
        assert_eq!(image.file_name().unwrap().to_str(), Some(name));
        let folder = host.image_cache.join(os.id);
        fs::create_dir_all(&folder).unwrap();
        std::os::unix::fs::symlink(&image, folder.join(name)).unwrap();
        let hash = {
            use sha2::Digest as _;
            sha2::Sha512::digest(fs::read(&image).unwrap())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        fs::write(
            folder.join(format!("{name}.verified")),
            format!("sha512:{hash}\n"),
        )
        .unwrap();
        json!({"folder": dir.path(), "name": "Catalog Test", "os": "debian-12",
               "disk-gib": 4, "memory-mib": 1024, "guest-user": "tester"})
    } else {
        json!({"folder": dir.path(), "name": "Tools Test",
               "disk-image": image, "disk-gib": 4,
               "memory-mib": 1024, "cpus": 2, "cpu-model": "host",
               "firmware": "bios", "cloud-init": true, "guest-user": "tester"})
    };
    let mut engine = Engine::new(host);
    let registry = Registry::default();
    let created = registry
        .run(&mut engine, "vm.create", &args(arguments))
        .unwrap();
    let root = PathBuf::from(created["bundle"].as_str().unwrap());
    let port = free_port();
    let mut lab = Lab {
        dir,
        registry,
        engine,
        root,
        port,
    };
    lab.run(
        "vm.forward-add",
        json!({"host-port": port, "guest-port": 22}),
    )
    .unwrap();
    let config = cloud_init::config_of(&Bundle::open(&lab.root).unwrap())
        .unwrap()
        .unwrap();
    fs::write(
        lab.dir.path().join("known_hosts"),
        format!("[127.0.0.1]:{port} {}\n", config.host_key),
    )
    .unwrap();
    before(&mut lab);
    lab.run("vm.power-on", json!({})).unwrap();
    lab.until_ssh();
    Some(lab)
}

impl Lab {
    /// Waits up to 5 minutes for an SSH login, the guest's host key checked.
    fn until_ssh(&self) {
        let end = Instant::now() + Duration::from_secs(300);
        loop {
            let output = self.ssh_once("true");
            if output.status.success() {
                break;
            }
            let said = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(
                !said.contains("Host key verification failed"),
                "the guest's host key must be the one vmcraft made: {said}"
            );
            assert!(Instant::now() < end, "no SSH login in 5 minutes: {said}");
            std::thread::sleep(Duration::from_secs(3));
        }
    }
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

#[test]
#[ignore = "needs QEMU, ssh, a cloud image in VMCRAFT_TEST_CLOUD_IMAGE and the internet; run with --ignored"]
fn the_linux_tools_install_and_work_in_a_real_guest() {
    let Some(mut lab) = boot() else {
        eprintln!("VMCRAFT_TEST_CLOUD_IMAGE is not set: skipped");
        return;
    };
    // The cloud image has no guest agent: the tools are missing.
    let said = lab.run("vm.tools", json!({})).unwrap();
    assert_eq!(said["state"], "missing", "{said}");
    if !lab
        .ssh("getent hosts deb.debian.org >/dev/null")
        .status
        .success()
    {
        eprintln!("the guest can't reach deb.debian.org through its NAT: skipped");
        return;
    }

    // Install Guest Tools without an agent: the disk goes in, and the instructions,
    // run as they are given, install the tools.
    let said = lab.run("vm.install-tools", json!({})).unwrap();
    assert_eq!(said["install"], "by-hand", "{said}");
    let instructions = said["instructions"].as_str().unwrap();
    let command = instructions
        .split_once("as root: ")
        .map(|(_, command)| command)
        .unwrap_or_else(|| panic!("{instructions}"));
    // As a person would be, a few seconds after the disk goes in: udev names it.
    lab.ssh_ok(&format!(
        "for i in $(seq 15); do [ -e /dev/disk/by-label/{} ] && break; sleep 1; done",
        engine::guest_tools::unix_tools_label()
    ));
    lab.ssh_ok(&format!("sudo -n sh -c '{command}'"));

    let tools = lab
        .until("vm.tools", Duration::from_secs(120), |said| {
            said["state"] == "installed"
        })
        .unwrap_or_else(|said| panic!("never installed: {said}"));
    assert_eq!(
        tools["tools_version"],
        engine::guest_tools::TOOLS_VERSION,
        "{tools}"
    );
    assert!(tools["agent_version"].is_string(), "{tools}");
    let status = lab.run("vm.status", json!({})).unwrap();
    assert_eq!(
        (&status["guest_agent"], &status["tools"]),
        (&json!(true), &json!("installed"))
    );

    // With the agent: Install Guest Tools runs the installer itself, and follows it
    // through the agent's restart. The drive is emptied first, so the installer waits
    // for the disk going back in to be named.
    lab.run("vm.tools-disk", json!({"disk": "none"})).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let said = lab.run("vm.install-tools", json!({})).unwrap();
    assert_eq!(said["install"], "started", "{said}");
    let followed = lab
        .until("vm.tools", Duration::from_secs(600), |said| {
            !matches!(said["install"]["state"].as_str(), Some("running"))
        })
        .unwrap_or_else(|said| panic!("never finished: {said}"));
    assert!(
        matches!(
            followed["install"]["state"].as_str(),
            Some("done" | "agent-restarted")
        ),
        "{followed}"
    );
    lab.until("vm.tools", Duration::from_secs(60), |said| {
        said["state"] == "installed"
    })
    .unwrap_or_else(|said| panic!("not installed after the second run: {said}"));

    // A file dropped on the VM arrives whole through the agent.
    let file = lab.dir.path().join("dropped.bin");
    let bytes: Vec<u8> = (0..300_000u32).map(|n| (n * 7 % 251) as u8).collect();
    fs::write(&file, &bytes).unwrap();
    let said = lab.run("vm.drop-file", json!({"file": file})).unwrap();
    assert!(said.get("id").is_some(), "{said}");
    let copied = lab
        .until("vm.transfers", Duration::from_secs(120), |said| {
            said["transfers"].as_array().is_some_and(|copies| {
                copies
                    .iter()
                    .any(|c| c["state"] != "waiting" && c["state"] != "copying")
            })
        })
        .unwrap_or_else(|said| panic!("the copy never finished: {said}"));
    let copy = &copied["transfers"][0];
    assert_eq!(copy["state"], "done", "{copied}");
    let guest_path = copy["guest_path"].as_str().unwrap();
    let sum = lab.ssh_ok(&format!("sudo -n sha256sum '{guest_path}'"));
    let ours = Command::new("sha256sum").arg(&file).output().unwrap();
    assert_eq!(
        sum.split_whitespace().next(),
        String::from_utf8_lossy(&ours.stdout)
            .split_whitespace()
            .next()
    );

    // Suspended for a while and resumed: the guest wakes with its old time, and the
    // engine sets it to the host's.
    lab.run("vm.suspend", json!({})).unwrap();
    std::thread::sleep(Duration::from_secs(20));
    let resumed = lab.run("vm.power-on", json!({})).unwrap();
    assert_eq!(resumed["resumed"], true);
    lab.until("vm.status", Duration::from_secs(70), |said| {
        said["clock"]["state"] != "setting"
    })
    .and_then(|said| {
        if said["clock"]["state"] == "set" {
            Ok(said)
        } else {
            Err(said)
        }
    })
    .unwrap_or_else(|said| panic!("the clock wasn't set: {said}"));
    let before = now_secs();
    let guest: f64 = lab.ssh_ok("date +%s.%N").parse().unwrap();
    let after = now_secs();
    assert!(
        guest > before - 3.0 && guest < after + 3.0,
        "the guest's clock is {:.1} s off",
        guest - (before + after) / 2.0
    );
}

/// M5.3: a VM made from the catalog's Debian 12 installs the tools at its first boot,
/// with nothing asked of the user: the badge reads `installed` at vmcraft's version.
#[test]
#[ignore = "needs QEMU, ssh, Debian 12's cloud image in VMCRAFT_TEST_CLOUD_IMAGE and the internet; run with --ignored"]
fn a_catalog_vm_installs_its_tools_at_first_boot() {
    let Some(mut lab) = boot_as(true) else {
        eprintln!("VMCRAFT_TEST_CLOUD_IMAGE is not set: skipped");
        return;
    };
    // The package install starts the guest agent before the tools write their marker,
    // so "installed" comes first without a version: wait for both.
    let tools = lab.until("vm.tools", Duration::from_secs(600), |said| {
        said["state"] == "installed" && said["tools_version"].is_string()
    });
    let tools = match tools {
        Ok(tools) => tools,
        Err(_)
            if !lab
                .ssh("getent hosts deb.debian.org >/dev/null")
                .status
                .success() =>
        {
            eprintln!("the guest can't reach deb.debian.org through its NAT: skipped");
            return;
        }
        Err(said) => {
            let log = lab.ssh("sudo -n tail -n 30 /var/log/cloud-init-output.log");
            panic!(
                "never installed: {said}\n{}",
                String::from_utf8_lossy(&log.stdout)
            );
        }
    };
    assert_eq!(
        tools["tools_version"],
        engine::guest_tools::TOOLS_VERSION,
        "{tools}"
    );
    // The installer deleted itself.
    lab.ssh_ok("test ! -e /var/tmp/guest-tools-install.sh");
    // The catalog's defaults: UEFI, as Debian 12 is listed.
    let spec = Bundle::open(&lab.root).unwrap();
    assert_eq!(spec.spec().guest.variant.as_deref(), Some("debian-12"));
}

/// M6.4: a folder shared with a catalog Debian VM before its first boot is mounted by
/// the guest tools, installed at that boot, at /mnt/shared/<name>; read and written
/// from both sides; mounted again by their boot service after a restart; and
/// `vm.mount-shares` leaves it as it is. Needs virtiofsd (or `VMCRAFT_TEST_VIRTIOFSD`).
#[test]
#[ignore = "needs QEMU, virtiofsd, ssh, Debian 12's cloud image in VMCRAFT_TEST_CLOUD_IMAGE and the internet; run with --ignored"]
fn a_shared_folder_is_mounted_by_the_tools_at_every_boot() {
    if Host::detect().virtiofsd.is_none() && std::env::var_os("VMCRAFT_TEST_VIRTIOFSD").is_none() {
        eprintln!("virtiofsd is not installed (or set VMCRAFT_TEST_VIRTIOFSD): skipped");
        return;
    }
    let Some(mut lab) = boot_with(true, |lab| {
        let share = lab.dir.path().join("projects");
        fs::create_dir(&share).unwrap();
        fs::write(share.join("hello.txt"), b"from-the-host\n").unwrap();
        let added = lab
            .run("vm.share-add", json!({"host-path": share}))
            .unwrap();
        assert_eq!(added["folders"][0]["name"], "projects");
    }) else {
        eprintln!("VMCRAFT_TEST_CLOUD_IMAGE is not set: skipped");
        return;
    };
    let share = lab.dir.path().join("projects");
    lab.until("vm.tools", Duration::from_secs(600), |said| {
        said["state"] == "installed"
    })
    .unwrap_or_else(|said| panic!("never installed: {said}"));

    assert_eq!(
        lab.ssh_ok("cat /mnt/shared/projects/hello.txt"),
        "from-the-host"
    );
    lab.ssh_ok("echo from-the-guest | sudo -n tee /mnt/shared/projects/back.txt >/dev/null");
    assert_eq!(
        fs::read_to_string(share.join("back.txt")).unwrap(),
        "from-the-guest\n"
    );
    // Mounted already: mounting again changes nothing.
    let mounted = lab.run("vm.mount-shares", json!({})).unwrap();
    assert_eq!(mounted["mounted"], true, "{mounted}");
    assert_eq!(
        lab.ssh_ok("grep -c ' /mnt/shared/projects virtiofs ' /proc/mounts"),
        "1"
    );

    // After a restart, the boot service mounts it again.
    let _ = lab.ssh("sudo -n systemctl reboot");
    std::thread::sleep(Duration::from_secs(10));
    lab.until_ssh();
    let end = Instant::now() + Duration::from_secs(60);
    while !lab
        .ssh("test -e /mnt/shared/projects/back.txt")
        .status
        .success()
    {
        assert!(Instant::now() < end, "not mounted again after the restart");
        std::thread::sleep(Duration::from_secs(2));
    }
    assert_eq!(
        lab.ssh_ok("systemctl is-enabled vmcraft-shares.service"),
        "enabled"
    );
}

/// A lab whose image cache is the folder in `VMCRAFT_TEST_IMAGE_CACHE` (kept between
/// runs), with catalog entry `os` downloaded into it (verified as `catalog.download`
/// always does) and a VM made from it and started; `None` when the folder isn't given.
/// The download is given `limit`; what was fetched is kept, so a later run resumes.
fn from_catalog(os: &str, name: &str, memory_mib: u32, limit: Duration) -> Option<Lab> {
    let Some(cache) = std::env::var_os("VMCRAFT_TEST_IMAGE_CACHE").map(PathBuf::from) else {
        eprintln!("VMCRAFT_TEST_IMAGE_CACHE is not set: skipped");
        return None;
    };
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    host.image_cache = cache.clone();
    host.image_cache_default = cache;
    host.image_cache_chosen = false;
    host.settings = dir.path().join("settings.json");
    let mut engine = Engine::new(host);
    let registry = Registry::default();
    let started = Instant::now();
    registry
        .run(&mut engine, "catalog.download", &args(json!({"os": os})))
        .unwrap();
    let end = Instant::now() + limit;
    loop {
        let all = registry
            .run(&mut engine, "catalog.downloads", &args(json!({})))
            .unwrap();
        let state = all["downloads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["os"] == os)
            .cloned()
            .unwrap();
        match state["state"].as_str() {
            Some("done") => break,
            Some("failed" | "cancelled") => panic!("{state}"),
            _ => {}
        }
        assert!(Instant::now() < end, "not downloaded in time: {state}");
        std::thread::sleep(Duration::from_secs(5));
    }
    eprintln!(
        "{os}: downloaded and verified in {} s",
        started.elapsed().as_secs()
    );
    let created = registry
        .run(
            &mut engine,
            "vm.create",
            &args(
                json!({"folder": dir.path(), "name": name, "os": os, "disk-gib": 8,
                         "memory-mib": memory_mib, "guest-user": "tester"}),
            ),
        )
        .unwrap();
    assert_eq!(created["tools"], "at-first-boot");
    let root = PathBuf::from(created["bundle"].as_str().unwrap());
    let mut lab = Lab {
        dir,
        registry,
        engine,
        root,
        port: 0,
    };
    lab.run("vm.power-on", json!({})).unwrap();
    Some(lab)
}

/// Waits for the tools badge to read `installed` at vmcraft's version. `install.sh` starts
/// the guest agent before it writes its marker, so the agent can answer a moment before
/// the tools disk's version is there: wait for both.
fn until_installed(lab: &mut Lab, limit: Duration) {
    let tools = lab
        .until("vm.tools", limit, |said| {
            said["state"] == "installed" && said["tools_version"].is_string()
        })
        .unwrap_or_else(|said| panic!("never installed: {said}"));
    assert_eq!(
        tools["tools_version"],
        engine::guest_tools::TOOLS_VERSION,
        "{tools}"
    );
}

/// M5.9: the catalog's Debian 12, from end to end as the New VM wizard does it: its
/// cloud image downloaded (checked against Debian's SHA-512 list) into the image cache
/// in `VMCRAFT_TEST_IMAGE_CACHE`, a VM made from it, and the tools installed at its first
/// boot, watched through the guest agent, until the badge reads `installed`.
#[test]
#[ignore = "needs QEMU, the internet and an image cache folder in VMCRAFT_TEST_IMAGE_CACHE; run with --ignored"]
fn a_downloaded_catalog_debian_vm_installs_its_tools() {
    let Some(mut lab) = from_catalog(
        "debian-12",
        "Debian Test",
        1024,
        Duration::from_secs(30 * 60),
    ) else {
        return;
    };
    until_installed(&mut lab, Duration::from_secs(600));
}

/// M5.3 on FreeBSD, from end to end: the catalog's FreeBSD 15.1 image is downloaded
/// (xz, unpacked) into the image cache, a VM is made from it, and nuageinit runs the
/// tools installer at its first boot (pkg, the guest agent over virtio-console), until
/// the badge reads `installed`. Watched through the guest agent alone: FreeBSD's base
/// system has no sudo for SSH.
#[test]
#[ignore = "needs QEMU, the internet and an image cache folder in VMCRAFT_TEST_IMAGE_CACHE; run with --ignored"]
fn a_catalog_freebsd_vm_installs_its_tools_at_first_boot() {
    // FreeBSD's server can be slow (about 120 KB/s from some places: 1.5 hours for
    // its 634 MB).
    let Some(mut lab) = from_catalog(
        "freebsd-15.1",
        "FreeBSD Test",
        2048,
        Duration::from_secs(2 * 60 * 60),
    ) else {
        return;
    };
    until_installed(&mut lab, Duration::from_secs(900));
}
