//! M6.9: USB devices for VMs from end to end, inside a throwaway VM, so nothing on this
//! computer is installed or given away.
//!
//! An outer Debian 13 VM (its "generic" cloud image in `VMCRAFT_TEST_NESTED_IMAGE`:
//! the "genericcloud" one's kernel has no USB; vmcraft's binaries need its C library) gets QEMU and polkit from Debian, vmcraft's system
//! helper installed as root (`vmcraft-netd install`) and the agent as a systemd user
//! service of an ordinary user (`vmcraft-agent --install-service`). Root allows QEMU's
//! emulated USB stick (46f4:0001) for VMs; the user makes an inner VM with a rule that
//! connects it automatically and starts it. Then the test plugs an emulated stick into
//! the outer VM over QMP: the agent hears the kernel, the helper opens the device, and
//! the inner VM's QEMU takes it. Disconnecting, connecting by hand and unplugging follow.
//!
//! Needs QEMU, ssh, scp, the internet (Debian's packages) and a few minutes.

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
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use bundle::Bundle;
use engine::Engine;
use engine::cloud_init;
use engine::commands::Registry;
use engine::host::{Host, Secrets};
use engine::launcher::{self, RunningVm};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

/// QEMU's emulated USB stick: vendor and product ids, and what it calls itself.
const STICK_VENDOR: &str = "46f4";
const STICK_PRODUCT: &str = "0001";
const STICK_NAME: &str = "QEMU USB HARDDRIVE";

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

struct Outer {
    dir: TempDir,
    vm: Option<RunningVm>,
    port: u16,
}

impl Drop for Outer {
    fn drop(&mut self) {
        if let Some(vm) = self.vm.take() {
            let _ = vm.power_off();
        }
    }
}

impl Outer {
    fn ssh_options(&self, command: &mut Command) {
        command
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
            ));
    }

    fn ssh_once(&self, command: &str) -> Output {
        let mut ssh = Command::new("ssh");
        self.ssh_options(&mut ssh);
        ssh.args(["-p", &self.port.to_string(), "tester@127.0.0.1", command])
            .output()
            .unwrap()
    }

    /// `command` in the guest, tried again while ssh itself fails (255).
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

    /// `vmcraft-cli <words> --json` in the guest, as the user (through the agent).
    fn cli(&self, words: &str) -> Value {
        let out = self.ssh_ok(&format!("vmcraft-cli {words} --json"));
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{words}: {e}: {out}"))
    }

    fn copy_in(&self, files: &[PathBuf]) {
        let mut scp = Command::new("scp");
        self.ssh_options(&mut scp);
        scp.args(["-q", "-P", &self.port.to_string()]);
        scp.args(files);
        scp.arg("tester@127.0.0.1:");
        let status = scp.status().unwrap();
        assert!(status.success(), "scp failed");
    }

    fn qmp(&mut self, name: &str, arguments: Value) -> Value {
        self.vm
            .as_mut()
            .unwrap()
            .qmp()
            .execute_raw(name, arguments)
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    /// What the agent and the helper logged, for a failure's message.
    fn logs(&self) -> String {
        let output = self.ssh(
            "journalctl --user -u vmcraft-agent --no-pager -n 40; sudo -n journalctl -u vmcraft-netd --no-pager -n 20",
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Asks `vm usb` until `done` holds, for up to a minute.
    fn until_usb(&self, bundle: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let said = self.cli(&format!("vm usb '{bundle}'"));
            if done(&said) {
                return said;
            }
            if Instant::now() > end {
                let devices = self.ssh("vmcraft-cli host usb --json; ls /sys/bus/usb/devices");
                panic!(
                    "{what}: {said}\n{}\n{}",
                    String::from_utf8_lossy(&devices.stdout),
                    self.logs()
                );
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The outer VM, started and logged in to; `None` without its image.
fn outer() -> Option<Outer> {
    let image = PathBuf::from(std::env::var_os("VMCRAFT_TEST_NESTED_IMAGE")?);
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.secrets = Secrets::Folder(dir.path().join("secrets"));
    host.image_cache = dir.path().join("images");
    host.image_cache_default = host.image_cache.clone();
    host.image_cache_chosen = false;
    host.settings = dir.path().join("settings.json");
    host.vm_folder = dir.path().join("vms");
    host.virtiofsd = None;
    let mut engine = Engine::new(host);
    let registry = Registry::default();
    let created = registry
        .run(
            &mut engine,
            "vm.create",
            &args(json!({"folder": dir.path(), "name": "USB Lab",
                         "disk-image": image, "disk-gib": 10,
                         "memory-mib": 3072, "cpus": 2, "cpu-model": "host",
                         "firmware": "bios", "cloud-init": true, "guest-user": "tester"})),
        )
        .unwrap();
    let root = PathBuf::from(created["bundle"].as_str().unwrap());
    let port = free_port();
    registry
        .run(
            &mut engine,
            "vm.forward-add",
            &args(json!({"bundle": root, "host-port": port, "guest-port": 22})),
        )
        .unwrap();
    let bundle = Bundle::open(&root).unwrap();
    let config = cloud_init::config_of(&bundle).unwrap().unwrap();
    fs::write(
        dir.path().join("known_hosts"),
        format!("[127.0.0.1]:{port} {}\n", config.host_key),
    )
    .unwrap();
    // Started here rather than with vm.power-on, so the test holds its QMP connection
    // and can plug devices in.
    let vm = launcher::start(&bundle, &engine.host).unwrap();
    let outer = Outer {
        dir,
        vm: Some(vm),
        port,
    };
    let end = Instant::now() + Duration::from_secs(300);
    while !outer.ssh_once("true").status.success() {
        assert!(Instant::now() < end, "no SSH login in 5 minutes");
        std::thread::sleep(Duration::from_secs(3));
    }
    Some(outer)
}

/// Builds vmcraft's helper, agent and CLI, and returns copies without debug info.
fn binaries(into: &Path) -> Vec<PathBuf> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let names = ["vmcraft-netd", "vmcraft-agent", "vmcraft-cli"];
    let mut build = Command::new(cargo);
    build.current_dir(&workspace).arg("build");
    for name in names {
        build.args(["--bin", name]);
    }
    assert!(build.status().unwrap().success(), "cargo build failed");
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| workspace.join("target"), PathBuf::from)
        .join("debug");
    names
        .iter()
        .map(|name| {
            let copy = into.join(name);
            let stripped = Command::new("strip")
                .arg("--strip-debug")
                .arg("-o")
                .arg(&copy)
                .arg(target.join(name))
                .status()
                .is_ok_and(|s| s.success());
            if !stripped {
                fs::copy(target.join(name), &copy).unwrap();
            }
            copy
        })
        .collect()
}

#[test]
#[ignore = "needs QEMU, ssh, Debian 13's generic cloud image in VMCRAFT_TEST_NESTED_IMAGE and the internet; run with --ignored"]
fn a_usb_device_reaches_a_vm_through_the_helper_inside_a_throwaway_vm() {
    let Some(mut outer) = outer() else {
        eprintln!("VMCRAFT_TEST_NESTED_IMAGE is not set: skipped");
        return;
    };
    let started = Instant::now();

    // Debian's QEMU and polkit, then vmcraft: the helper as root, the agent as the user.
    let files = binaries(outer.dir.path());
    outer.copy_in(&files);
    outer.ssh_ok(
        "set -e; export DEBIAN_FRONTEND=noninteractive; \
         sudo -En apt-get update -q >/dev/null; \
         sudo -En apt-get install -y -q --no-install-recommends qemu-system-x86 qemu-utils \
           seabios ipxe-qemu polkitd >/dev/null; \
         sudo -n install -m 755 vmcraft-netd vmcraft-agent vmcraft-cli /usr/local/bin/; \
         sudo -n vmcraft-netd install; \
         sudo -n usermod -aG kvm tester; \
         sudo -n loginctl enable-linger tester",
    );
    eprintln!(
        "packages and vmcraft installed in {} s",
        started.elapsed().as_secs()
    );
    // A new login, in the kvm group, installs the agent's user service.
    outer.ssh_ok("vmcraft-agent --install-service");
    let end = Instant::now() + Duration::from_secs(30);
    while !outer
        .ssh("systemctl --user is-active --quiet vmcraft-agent")
        .status
        .success()
    {
        assert!(
            Instant::now() < end,
            "the agent never ran:\n{}",
            outer.logs()
        );
        std::thread::sleep(Duration::from_secs(1));
    }

    // Root allows QEMU's stick for VMs (polkit's usb.configure; root needs no password).
    let allowed = outer.ssh_ok(&format!(
        "sudo -n vmcraft-cli host usb-allow --vendor {STICK_VENDOR} --product {STICK_PRODUCT} --json"
    ));
    assert!(allowed.contains(STICK_VENDOR), "{allowed}");

    // The user's inner VM, with a rule connecting the stick automatically.
    let created = outer.cli(
        "vm create --folder /home/tester --name Inner --disk-gib 1 --memory-mib 128 \
         --cpus 1 --cpu-model x86-64-v2 --firmware bios",
    );
    let bundle = created["bundle"].as_str().unwrap().to_owned();
    outer.cli(&format!(
        "vm usb-rule-add '{bundle}' --vendor {STICK_VENDOR} --product {STICK_PRODUCT}"
    ));
    let on = outer.cli(&format!("vm power-on '{bundle}'"));
    assert!(on.get("pid").is_some(), "{on}");

    // Plugged into the outer VM while the inner one runs: the agent connects it. The
    // storage drivers are unloaded first, so the kernel loads usb-storage only when the
    // stick appears and binds it late: the agent must wait for that (`usb::settled`), or
    // usb-storage would bind after QEMU opened the stick (seen once in five runs).
    outer.ssh("sudo -n modprobe -r uas usb_storage");
    let stick = outer.dir.path().join("stick.img");
    fs::write(&stick, vec![0_u8; 16 << 20]).unwrap();
    outer.qmp(
        "blockdev-add",
        json!({"driver": "raw", "node-name": "stick",
               "file": {"driver": "file", "filename": stick}}),
    );
    outer.qmp(
        "device_add",
        json!({"driver": "usb-storage", "id": "stick", "drive": "stick",
               "bus": "usb_ctl.0", "serial": "VMCRAFT01"}),
    );
    let said = outer.until_usb(&bundle, "the stick was never connected", |said| {
        said["attached"]
            .as_array()
            .is_some_and(|a| a.iter().any(|d| d["vendor"] == STICK_VENDOR))
    });
    let device = said["attached"][0].clone();
    assert_eq!(device["product"], STICK_PRODUCT, "{said}");
    assert!(
        device["name"].as_str().unwrap().contains(STICK_NAME),
        "{said}"
    );
    let port = device["port"].as_str().unwrap().to_owned();
    let listed = outer.cli("host usb");
    let entry = listed["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["port"] == port.as_str())
        .unwrap()
        .clone();
    assert_eq!(entry["vm"]["name"], "Inner", "{listed}");
    assert_eq!(entry["allowed"], true, "{listed}");
    // The outer guest's kernel let go of it: its interface is not usb-storage's any more.
    // (Seen 12 Dec 2026: no driver at all while the inner VM sits in SeaBIOS; usbfs once
    // the inner side claims the interface.)
    let read_driver = || {
        outer.ssh_ok(&format!(
            "basename \"$(readlink /sys/bus/usb/devices/{port}:1.0/driver)\" 2>/dev/null; true"
        ))
    };
    let waited = Instant::now();
    let mut driver = read_driver();
    while driver != "usbfs" && waited.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_secs(1));
        driver = read_driver();
    }
    eprintln!("the stick's interface driver in the outer guest: {driver:?}");
    if driver == "usb-storage" {
        let seen = outer.ssh(
            "sudo -n dmesg | tail -40; journalctl --user -u vmcraft-agent --no-pager -o short-precise -n 30",
        );
        eprintln!("{}", String::from_utf8_lossy(&seen.stdout));
    }
    assert_ne!(driver, "usb-storage");

    // Given back, then connected by hand.
    let detached = outer.cli(&format!("vm usb-detach '{bundle}' --port {port}"));
    assert_eq!(detached["attached"], json!([]), "{detached}");
    let attached = outer.cli(&format!("vm usb-attach '{bundle}' --port {port}"));
    assert_eq!(attached["attached"][0]["port"], port.as_str(), "{attached}");

    // Unplugged: the inner VM lets it go.
    outer.qmp("device_del", json!({"id": "stick"}));
    outer.until_usb(&bundle, "the unplugged stick stayed", |said| {
        said["attached"] == json!([])
    });

    outer.cli(&format!("vm power-off '{bundle}'"));
    eprintln!("done in {} s", started.elapsed().as_secs());
}
