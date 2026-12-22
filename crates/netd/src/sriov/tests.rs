#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::*;

const VM: &str = "6f1b8f0e-5a7c-4c3e-9d2b-1a2b3c4d5e6f";
const OTHER_VM: &str = "11111111-2222-3333-4444-555555555555";
const ADAPTER: &str = "ens1f0";
/// The free function: number 2, alone in group 42.
const FREE: &str = "0000:03:10.2";

/// What the fake kernel was asked to do.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn push(&self, line: String) {
        self.0.lock().unwrap().push(line);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// Writes sysfs files of a fake tree and plays the kernel's part: probing binds a
/// device to the driver its override names (else its host driver, `iavf`), and
/// unbinding removes its driver link.
struct FakeKernel {
    sys: PathBuf,
    proc: PathBuf,
    log: Log,
    clock: Arc<AtomicU64>,
}

impl Kernel for FakeKernel {
    fn write(&self, path: &Path, value: &str) -> std::io::Result<()> {
        let short = path
            .strip_prefix(&self.sys)
            .unwrap_or(path)
            .display()
            .to_string();
        self.log.push(format!("write {short} {}", value.trim()));
        if short == "bus/pci/drivers_probe" {
            let device = self.sys.join("bus/pci/devices").join(value);
            let wanted = fs::read_to_string(device.join("driver_override")).unwrap();
            let driver = match wanted.trim() {
                "" | "(null)" => "iavf",
                other => other,
            };
            let _ = fs::remove_file(device.join("driver"));
            symlink(
                self.sys.join("bus/pci/drivers").join(driver),
                device.join("driver"),
            )?;
            return Ok(());
        }
        if short.ends_with("/driver/unbind") {
            let device = self.sys.join("bus/pci/devices").join(value);
            return fs::remove_file(device.join("driver"));
        }
        fs::write(path, value)
    }

    fn give(&self, path: &Path, uid: u32) -> std::io::Result<()> {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        self.log.push(format!("give vfio/{name} {uid}"));
        Ok(())
    }

    /// Open when a process of the fake /proc has a descriptor on it.
    fn in_use(&self, path: &Path) -> bool {
        let Ok(processes) = fs::read_dir(&self.proc) else {
            return false;
        };
        processes.filter_map(Result::ok).any(|process| {
            fs::read_dir(process.path().join("fd")).is_ok_and(|fds| {
                fds.filter_map(Result::ok)
                    .any(|fd| fs::read_link(fd.path()).is_ok_and(|target| target == path))
            })
        })
    }

    fn raise_memlock(&self, pid: u32, bytes: u64) -> Result<(), String> {
        self.log.push(format!("memlock {pid} {}", bytes >> 20));
        Ok(())
    }

    fn now(&self) -> u64 {
        self.clock.load(Ordering::Relaxed)
    }
}

/// Records the programs run.
#[derive(Clone, Default)]
struct Ran(Log);

impl Runner for Ran {
    fn run(&self, program: Program, args: &[String]) -> Result<String, String> {
        self.0
            .push(format!("{} {}", program.name(), args.join(" ")));
        Ok(String::new())
    }

    fn run_input(&self, program: Program, args: &[String], _: &str) -> Result<String, String> {
        self.run(program, args)
    }
}

struct Lab {
    dir: tempfile::TempDir,
    kernel: Log,
    ran: Ran,
    clock: Arc<AtomicU64>,
    uid: u32,
}

impl Lab {
    fn sys(&self) -> PathBuf {
        self.dir.path().join("sys")
    }

    fn sriov(&self) -> SrIov {
        SrIov::new(
            self.sys(),
            self.dir.path().join("dev"),
            Some(self.dir.path().join("state/sriov.json")),
            Box::new(FakeKernel {
                sys: self.sys(),
                proc: self.dir.path().join("proc"),
                log: self.kernel.clone(),
                clock: self.clock.clone(),
            }),
        )
        .with_owner(4000)
    }

    fn driver(&self, address: &str) -> Option<String> {
        let link = fs::read_link(
            self.sys()
                .join("bus/pci/devices")
                .join(address)
                .join("driver"),
        );
        link.ok()
            .map(|target| target.file_name().unwrap().to_string_lossy().into_owned())
    }

    /// A process of this user's with the free function's group open, as QEMU has.
    fn qemu_opens_the_group(&self) {
        let fd = self.dir.path().join("proc/4242/fd");
        fs::create_dir_all(&fd).unwrap();
        symlink(self.dir.path().join("dev/vfio/42"), fd.join("17")).unwrap();
    }
}

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A card with four functions on: 0 up on the host, 1 sharing its IOMMU group, 2 free,
/// 3 given to a VM by something else (already `vfio-pci`).
fn lab() -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let sys = dir.path().join("sys");
    let card = sys.join("class/net").join(ADAPTER).join("device");
    put(&card.join("sriov_totalvfs"), "8\n");
    put(&card.join("sriov_numvfs"), "4\n");
    fs::create_dir_all(sys.join("bus/pci/drivers/iavf")).unwrap();
    fs::create_dir_all(sys.join("bus/pci/drivers").join(VFIO_DRIVER)).unwrap();
    put(&sys.join("bus/pci/drivers_probe"), "");
    for (vf, group, driver) in [
        (0, 40, "iavf"),
        (1, 41, "iavf"),
        (2, 42, "iavf"),
        (3, 43, VFIO_DRIVER),
    ] {
        let address = format!("0000:03:10.{vf}");
        let device = sys.join("bus/pci/devices").join(&address);
        put(&device.join("driver_override"), "(null)\n");
        symlink(
            sys.join("bus/pci/drivers").join(driver),
            device.join("driver"),
        )
        .unwrap();
        let group_dir = sys.join("kernel/iommu_groups").join(group.to_string());
        put(&group_dir.join("devices").join(&address), "");
        symlink(&group_dir, device.join("iommu_group")).unwrap();
        symlink(&device, card.join(format!("virtfn{vf}"))).unwrap();
        put(&dir.path().join("dev/vfio").join(group.to_string()), "");
    }
    put(
        &sys.join("bus/pci/devices/0000:03:10.0/net/ens1f0v0/flags"),
        "0x1003\n",
    );
    put(&sys.join("kernel/iommu_groups/41/devices/0000:03:00.1"), "");
    fs::create_dir_all(dir.path().join("proc")).unwrap();
    let uid = fs::metadata(dir.path()).unwrap().uid();
    Lab {
        dir,
        kernel: Log::default(),
        ran: Ran::default(),
        clock: Arc::new(AtomicU64::new(1_000)),
        uid,
    }
}

fn uplinks() -> Vec<String> {
    vec![ADAPTER.to_owned()]
}

fn open<'a>(nic: &'a str) -> Open<'a> {
    Open {
        vm: VM,
        nic,
        adapter: ADAPTER,
        mac: "52:54:00:AB:CD:EF",
        memlock_mib: 3072,
    }
}

fn message(reply: &Reply) -> &str {
    match reply {
        Reply::Denied { message } | Reply::Invalid { message } | Reply::Failed { message } => {
            message
        }
        Reply::Ok { .. } => "ok",
    }
}

#[test]
fn a_vm_gets_the_free_function_with_its_mac_and_gives_it_back() {
    let lab = lab();
    let mut sriov = lab.sriov();
    let caller = Caller {
        uid: lab.uid,
        pid: 777,
    };
    let status = sriov.status(&uplinks());
    assert_eq!(status["adapters"][0]["free"], 1, "{status}");
    assert_eq!(status["adapters"][0]["enabled"], 4);
    assert_eq!(status["vfio"], true);

    let given = sriov
        .open(&lab.ran, &uplinks(), caller, &open("net0"))
        .unwrap();
    assert_eq!(given["address"], FREE);
    assert_eq!(given["vf"], 2);
    assert_eq!(given["group"], 42);
    assert_eq!(lab.driver(FREE).as_deref(), Some(VFIO_DRIVER));
    assert_eq!(
        lab.ran.0.take(),
        [
            "ip link set dev ens1f0 vf 2 mac 52:54:00:ab:cd:ef",
            "ip link set dev ens1f0 vf 2 state auto",
        ]
    );
    let kernel = lab.kernel.take();
    assert_eq!(
        kernel,
        [
            format!("write bus/pci/devices/{FREE}/driver_override vfio-pci"),
            format!("write bus/pci/devices/{FREE}/driver/unbind {FREE}"),
            format!("write bus/pci/drivers_probe {FREE}"),
            format!("give vfio/42 {}", lab.uid),
            "memlock 777 3072".to_owned(),
        ]
    );
    // The others stay as they were: up on the host, sharing a group, someone else's.
    assert_eq!(lab.driver("0000:03:10.0").as_deref(), Some("iavf"));
    assert_eq!(lab.driver("0000:03:10.1").as_deref(), Some("iavf"));
    let status = sriov.status(&uplinks());
    assert_eq!(status["adapters"][0]["free"], 0);
    assert_eq!(status["adapters"][0]["held"][0]["nic"], "net0");

    // A second adapter finds none free.
    let none = sriov
        .open(&lab.ran, &uplinks(), caller, &open("net1"))
        .unwrap_err();
    assert!(
        message(&none).contains("no virtual function of ens1f0 is free"),
        "{none:?}"
    );

    // Kept across a restart of the helper while QEMU has it open.
    lab.qemu_opens_the_group();
    let mut again = lab.sriov();
    again.restore_at_start(&lab.ran);
    assert_eq!(again.status(&uplinks())["adapters"][0]["held"][0]["vm"], VM);

    let released = again.release(&lab.ran, lab.uid, VM).unwrap();
    assert_eq!(released["released"], 1);
    assert_eq!(lab.driver(FREE).as_deref(), Some("iavf"));
    assert_eq!(
        lab.kernel.take(),
        [
            format!("write bus/pci/devices/{FREE}/driver/unbind {FREE}"),
            format!("write bus/pci/devices/{FREE}/driver_override "),
            format!("write bus/pci/drivers_probe {FREE}"),
            "give vfio/42 4000".to_owned(),
        ]
    );
    assert!(
        lab.ran
            .0
            .take()
            .contains(&"ip link set dev ens1f0 vf 2 state auto".to_owned())
    );
    assert_eq!(again.status(&uplinks())["adapters"][0]["free"], 1);
}

#[test]
fn starting_again_gives_back_the_adapters_last_function_first() {
    let lab = lab();
    let mut sriov = lab.sriov();
    let caller = Caller {
        uid: lab.uid,
        pid: 777,
    };
    sriov
        .open(&lab.ran, &uplinks(), caller, &open("net0"))
        .unwrap();
    let again = sriov
        .open(&lab.ran, &uplinks(), caller, &open("net0"))
        .unwrap();
    assert_eq!(again["address"], FREE);
    assert_eq!(
        sriov.status(&uplinks())["adapters"][0]["held"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_cable_is_pulled_through_the_functions_link_state() {
    let lab = lab();
    let mut sriov = lab.sriov();
    let caller = Caller {
        uid: lab.uid,
        pid: 777,
    };
    sriov
        .open(&lab.ran, &uplinks(), caller, &open("net0"))
        .unwrap();
    lab.ran.0.take();
    sriov.link(&lab.ran, lab.uid, VM, "net0", false).unwrap();
    sriov.link(&lab.ran, lab.uid, VM, "net0", true).unwrap();
    assert_eq!(
        lab.ran.0.take(),
        [
            "ip link set dev ens1f0 vf 2 state disable",
            "ip link set dev ens1f0 vf 2 state auto",
        ]
    );
    // Someone else's, or an adapter without one, is refused.
    assert!(
        sriov
            .link(&lab.ran, lab.uid + 1, VM, "net0", false)
            .is_err()
    );
    assert!(sriov.link(&lab.ran, lab.uid, VM, "net1", false).is_err());
    assert!(
        sriov
            .link(&lab.ran, lab.uid, VM, "net0; reboot", false)
            .is_err()
    );
    assert!(lab.ran.0.take().is_empty());
}

#[test]
fn a_function_no_process_opened_goes_back_after_its_grace_time() {
    let lab = lab();
    let mut sriov = lab.sriov();
    let caller = Caller {
        uid: lab.uid,
        pid: 777,
    };
    sriov
        .open(&lab.ran, &uplinks(), caller, &open("net0"))
        .unwrap();
    lab.clock.fetch_add(GRACE_SECONDS - 1, Ordering::Relaxed);
    sriov.prune(&lab.ran);
    assert_eq!(
        lab.driver(FREE).as_deref(),
        Some(VFIO_DRIVER),
        "still starting"
    );
    lab.clock.fetch_add(2, Ordering::Relaxed);
    sriov.prune(&lab.ran);
    assert_eq!(
        lab.driver(FREE).as_deref(),
        Some("iavf"),
        "QEMU never opened it"
    );

    // With QEMU holding the group, it stays however long it runs.
    sriov
        .open(&lab.ran, &uplinks(), caller, &open("net0"))
        .unwrap();
    lab.qemu_opens_the_group();
    lab.clock.fetch_add(10 * GRACE_SECONDS, Ordering::Relaxed);
    sriov.prune(&lab.ran);
    assert_eq!(lab.driver(FREE).as_deref(), Some(VFIO_DRIVER));
}

#[test]
fn bad_requests_and_other_users_vms_are_refused() {
    let lab = lab();
    let mut sriov = lab.sriov();
    let caller = Caller {
        uid: lab.uid,
        pid: 777,
    };
    let bad = [
        Open {
            vm: "../etc",
            ..open("net0")
        },
        Open {
            nic: "net/0",
            ..open("net0")
        },
        Open {
            mac: "01:00:5e:00:00:01",
            ..open("net0")
        },
        Open {
            mac: "52:54:00:ab:cd",
            ..open("net0")
        },
        Open {
            memlock_mib: 0,
            ..open("net0")
        },
        Open {
            adapter: "eno1",
            ..open("net0")
        },
    ];
    for request in &bad {
        let refused = sriov
            .open(&lab.ran, &uplinks(), caller, request)
            .unwrap_err();
        assert!(
            matches!(refused, Reply::Invalid { .. }),
            "{request:?}: {refused:?}"
        );
    }
    assert!(lab.ran.0.take().is_empty());
    assert!(lab.kernel.take().is_empty());

    sriov
        .open(&lab.ran, &uplinks(), caller, &open("net0"))
        .unwrap();
    let theirs = Caller {
        uid: lab.uid + 1,
        pid: 778,
    };
    let refused = sriov
        .open(&lab.ran, &uplinks(), theirs, &open("net1"))
        .unwrap_err();
    assert!(matches!(refused, Reply::Denied { .. }), "{refused:?}");
    let refused = sriov.release(&lab.ran, lab.uid + 1, VM).unwrap_err();
    assert!(matches!(refused, Reply::Denied { .. }), "{refused:?}");
    assert_eq!(
        sriov.release(&lab.ran, lab.uid, OTHER_VM).unwrap()["released"],
        0
    );
}

#[test]
fn without_the_vfio_driver_the_step_is_named() {
    let lab = lab();
    fs::remove_dir(lab.sys().join("bus/pci/drivers").join(VFIO_DRIVER)).unwrap();
    let mut sriov = lab.sriov();
    let caller = Caller {
        uid: lab.uid,
        pid: 777,
    };
    let refused = sriov
        .open(&lab.ran, &uplinks(), caller, &open("net0"))
        .unwrap_err();
    assert!(
        message(&refused).contains("modprobe vfio-pci"),
        "{refused:?}"
    );
    assert_eq!(sriov.status(&uplinks())["vfio"], false);
}

#[test]
fn turning_functions_on_changes_the_count_from_zero_and_again_after_a_reboot() {
    let lab = lab();
    let mut sriov = lab.sriov();
    let numvfs = lab
        .sys()
        .join("class/net")
        .join(ADAPTER)
        .join("device/sriov_numvfs");
    sriov.enable(&uplinks(), ADAPTER, 6).unwrap();
    assert_eq!(
        lab.kernel.take(),
        [
            "write class/net/ens1f0/device/sriov_numvfs 0",
            "write class/net/ens1f0/device/sriov_numvfs 6",
        ]
    );
    assert!(sriov.enable(&uplinks(), ADAPTER, 9).is_err(), "8 at most");
    assert!(
        sriov.enable(&[], ADAPTER, 2).is_err(),
        "not allowed for bridging"
    );

    // After a reboot the kernel has none on: the helper turns them on again.
    fs::write(&numvfs, "0\n").unwrap();
    let mut again = lab.sriov();
    again.restore_at_start(&lab.ran);
    assert_eq!(fs::read_to_string(&numvfs).unwrap(), "6");

    // Not while a VM holds one.
    fs::write(&numvfs, "4\n").unwrap();
    let caller = Caller {
        uid: lab.uid,
        pid: 777,
    };
    again
        .open(&lab.ran, &uplinks(), caller, &open("net0"))
        .unwrap();
    let refused = again.enable(&uplinks(), ADAPTER, 2).unwrap_err();
    assert!(message(&refused).contains("shut them down"), "{refused:?}");
    again.release(&lab.ran, lab.uid, VM).unwrap();
    again.enable(&uplinks(), ADAPTER, 0).unwrap();
    assert_eq!(fs::read_to_string(&numvfs).unwrap(), "0");
}

#[test]
fn limits_and_addresses_are_read_strictly() {
    let limits = "Limit                     Soft Limit           Hard Limit           Units\nMax locked memory         8388608              8388608              bytes\n";
    assert_eq!(
        memlock_limits(limits),
        Some((Some(8_388_608), Some(8_388_608)))
    );
    let unlimited = "Max locked memory         65536                unlimited            bytes\n";
    assert_eq!(memlock_limits(unlimited), Some((Some(65_536), None)));
    assert_eq!(memlock_limits("Max locked memory  lots  bytes\n"), None);
    assert!(is_pci_address("0000:03:10.2"));
    for bad in [
        "0000:03:10.8",
        "0000:03:10",
        "../../../etc",
        "0000:03:1G.0",
        "0000:03:10.2x",
        "0000:0A:10.2",
    ] {
        assert!(!is_pci_address(bad), "{bad}");
    }
}
