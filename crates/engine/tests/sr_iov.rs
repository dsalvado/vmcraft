//! SR-IOV virtual functions through the helper (M8.8), with a real helper on a socket
//! over a fake sysfs and /dev, whose kernel writes and programs are only recorded (the
//! fake plays the kernel's part in binding drivers): nothing on the host changes.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use engine::Engine;
use engine::commands::{CommandError, Registry};
use engine::host::Host;
use engine::isolation::sr_iov::{self, Functions, MEMLOCK_MARGIN_MIB};
use netd::proto::Request;
use netd::sriov::{Kernel, VFIO_DRIVER};
use netd::system::{Program, Runner};
use netd::{Action, Authority, Client, Peer, Service};
use serde_json::json;
use tempfile::TempDir;
use uuid::Uuid;

const ADAPTER: &str = "ens1f0";

struct Admin;

impl Authority for Admin {
    fn allows(&self, _: &Peer, _: Action) -> Result<bool, String> {
        Ok(true)
    }
}

#[derive(Clone, Default)]
struct Record(Arc<Mutex<Vec<String>>>);

impl Record {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl Runner for Record {
    fn run(&self, program: Program, args: &[String]) -> Result<String, String> {
        self.0
            .lock()
            .unwrap()
            .push(format!("{} {}", program.name(), args.join(" ")));
        Ok(String::new())
    }

    fn run_input(&self, program: Program, args: &[String], _: &str) -> Result<String, String> {
        self.run(program, args)
    }
}

/// Writes the fake tree and binds drivers as the kernel would.
struct FakeKernel {
    sys: PathBuf,
    log: Record,
}

impl Kernel for FakeKernel {
    fn write(&self, path: &Path, value: &str) -> std::io::Result<()> {
        let short = path
            .strip_prefix(&self.sys)
            .unwrap_or(path)
            .display()
            .to_string();
        if short == "bus/pci/drivers_probe" {
            let device = self.sys.join("bus/pci/devices").join(value);
            let wanted = fs::read_to_string(device.join("driver_override")).unwrap();
            let driver = if wanted.trim() == VFIO_DRIVER {
                VFIO_DRIVER
            } else {
                "iavf"
            };
            let _ = fs::remove_file(device.join("driver"));
            return symlink(
                self.sys.join("bus/pci/drivers").join(driver),
                device.join("driver"),
            );
        }
        if short.ends_with("/driver/unbind") {
            return fs::remove_file(self.sys.join("bus/pci/devices").join(value).join("driver"));
        }
        fs::write(path, value)
    }

    fn give(&self, path: &Path, uid: u32) -> std::io::Result<()> {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        self.log
            .0
            .lock()
            .unwrap()
            .push(format!("give vfio/{name} {uid}"));
        Ok(())
    }

    fn in_use(&self, _: &Path) -> bool {
        true
    }

    fn raise_memlock(&self, _: u32, bytes: u64) -> Result<(), String> {
        self.log
            .0
            .lock()
            .unwrap()
            .push(format!("memlock {} MiB", bytes >> 20));
        Ok(())
    }

    fn now(&self) -> u64 {
        1_000
    }
}

struct Lab {
    dir: TempDir,
    host: Host,
    ran: Record,
    kernel: Record,
    stop: Arc<AtomicBool>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Lab {
    fn sys(&self) -> PathBuf {
        self.dir.path().join("sys")
    }

    fn driver(&self, vf: u32) -> String {
        let link = self
            .sys()
            .join(format!("bus/pci/devices/0000:03:10.{vf}/driver"));
        fs::read_link(link)
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    fn client(&self) -> Client {
        Client::connect(&self.host.netd_socket).unwrap()
    }
}

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A wired card with 8 virtual functions, none on yet; two appear when turned on.
fn lab() -> Lab {
    let dir = TempDir::new().unwrap();
    let sys = dir.path().join("sys");
    let card = sys.join("class/net").join(ADAPTER);
    put(&card.join("type"), "1\n");
    put(&card.join("device/sriov_totalvfs"), "8\n");
    put(&card.join("device/sriov_numvfs"), "0\n");
    fs::create_dir_all(sys.join("bus/pci/drivers/iavf")).unwrap();
    fs::create_dir_all(sys.join("bus/pci/drivers").join(VFIO_DRIVER)).unwrap();
    put(&sys.join("bus/pci/drivers_probe"), "");
    for vf in 0..2 {
        let address = format!("0000:03:10.{vf}");
        let device = sys.join("bus/pci/devices").join(&address);
        put(&device.join("driver_override"), "(null)\n");
        symlink(sys.join("bus/pci/drivers/iavf"), device.join("driver")).unwrap();
        let group = sys.join(format!("kernel/iommu_groups/{}", 50 + vf));
        put(&group.join("devices").join(&address), "");
        symlink(&group, device.join("iommu_group")).unwrap();
        symlink(&device, card.join(format!("device/virtfn{vf}"))).unwrap();
        put(&dir.path().join(format!("dev/vfio/{}", 50 + vf)), "");
    }
    let socket = dir.path().join("netd.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let ran = Record::default();
    let kernel = Record::default();
    let me = fs::metadata(dir.path()).unwrap().uid();
    let service = Arc::new(
        Service::new(Box::new(ran.clone()), Box::new(Admin), &sys).with_sriov(
            dir.path().join("dev"),
            Box::new(FakeKernel {
                sys: sys.clone(),
                log: kernel.clone(),
            }),
            me,
        ),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = Arc::clone(&stop);
    std::thread::spawn(move || {
        netd::server::serve(&listener, &service, Path::new("/proc"), &stopping);
    });
    let mut host = Host::empty(dir.path().join("run"));
    host.library = dir.path().join("library.json");
    host.netd_socket = socket;
    Lab {
        dir,
        host,
        ran,
        kernel,
        stop,
    }
}

fn nic() -> spec::Nic {
    spec::Nic {
        id: "net0".into(),
        model: spec::NicModel::VirtioNet,
        mac: "52:54:00:12:34:56".parse().unwrap(),
        network: spec::NetworkAttachment::Bridged {
            network: "office".into(),
        },
        connect_at_power_on: true,
        sr_iov: true,
    }
}

#[test]
fn an_administrator_turns_functions_on_and_a_vm_adapter_holds_one_until_it_goes() {
    let lab = lab();
    let mut engine = Engine::new(lab.host.clone());
    let registry = Registry::default();
    let enable = json!({"adapter": ADAPTER, "count": 2});
    // Only on an adapter VMs may be bridged onto.
    let refused = registry
        .run(
            &mut engine,
            "host.sr-iov-enable",
            enable.as_object().unwrap(),
        )
        .unwrap_err();
    assert!(
        matches!(&refused, CommandError::Failed(why) if why.contains("uplink.allow")),
        "{refused:?}"
    );
    lab.client()
        .call(&Request::UplinkAllow {
            adapter: ADAPTER.into(),
        })
        .unwrap();
    registry
        .run(
            &mut engine,
            "host.sr-iov-enable",
            enable.as_object().unwrap(),
        )
        .unwrap();
    let numvfs = lab
        .sys()
        .join("class/net")
        .join(ADAPTER)
        .join("device/sriov_numvfs");
    assert_eq!(fs::read_to_string(&numvfs).unwrap(), "2");

    let report = registry
        .run(&mut engine, "host.isolation", &serde_json::Map::new())
        .unwrap();
    let cards = &report["virtual_functions"]["adapters"];
    assert_eq!(cards[0]["adapter"], ADAPTER, "{report}");
    assert_eq!(cards[0]["free"], 2);
    assert_eq!(report["virtual_functions"]["vfio"], true);

    // A starting VM's adapter takes the first free one, with its MAC address.
    let vm = Uuid::new_v4();
    let function = sr_iov::open(&mut lab.client(), vm, &nic(), ADAPTER, 2048).unwrap();
    assert_eq!(function.address, "0000:03:10.0");
    assert_eq!(lab.driver(0), VFIO_DRIVER);
    assert_eq!(
        lab.ran.take(),
        [
            "ip link set dev ens1f0 vf 0 mac 52:54:00:12:34:56",
            "ip link set dev ens1f0 vf 0 state auto",
        ]
    );
    let me = fs::metadata(lab.dir.path()).unwrap().uid();
    assert_eq!(
        lab.kernel.take(),
        [
            format!("give vfio/50 {me}"),
            format!("memlock {} MiB", 2048 + MEMLOCK_MARGIN_MIB),
        ]
    );

    // Its cable goes through the card's link state.
    let mut held = Functions::new(lab.host.netd_socket.clone(), vm);
    held.push(function);
    held.link("net0", false).unwrap();
    assert_eq!(
        lab.ran.take(),
        ["ip link set dev ens1f0 vf 0 state disable"]
    );

    // Turning the functions off waits for the VM.
    let off = json!({"adapter": ADAPTER, "count": 0});
    let busy = registry
        .run(&mut engine, "host.sr-iov-enable", off.as_object().unwrap())
        .unwrap_err();
    assert!(
        matches!(&busy, CommandError::Failed(why) if why.contains("shut them down")),
        "{busy:?}"
    );

    // When the VM goes, so does its hold: the function is the host's again.
    drop(held);
    assert_eq!(lab.driver(0), "iavf");
    assert!(lab.kernel.take().contains(&format!("give vfio/50 {me}")));
    registry
        .run(&mut engine, "host.sr-iov-enable", off.as_object().unwrap())
        .unwrap();
    assert_eq!(fs::read_to_string(&numvfs).unwrap(), "0");
}

#[test]
fn without_the_helper_the_report_says_so_and_nothing_is_held() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.netd_socket = dir.path().join("no-helper.sock");
    let mut engine = Engine::new(host.clone());
    let report = Registry::default()
        .run(&mut engine, "host.isolation", &serde_json::Map::new())
        .unwrap();
    assert!(
        report["virtual_functions"]["unknown"].is_string(),
        "{report}"
    );
    assert!(sr_iov::status(&host.netd_socket).is_err());
    let bad = json!({"adapter": "../eth0", "count": 1});
    let refused = Registry::default()
        .run(&mut engine, "host.sr-iov-enable", bad.as_object().unwrap())
        .unwrap_err();
    assert!(
        matches!(refused, CommandError::BadArguments(_)),
        "{refused:?}"
    );
}
