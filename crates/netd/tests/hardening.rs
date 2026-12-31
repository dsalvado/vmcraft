//! Property tests (M9.6): the helper runs as root and anyone on the computer can write
//! to its socket. Any request, well formed or not, is answered; one that needs a
//! permission runs nothing unless polkit allowed it; and whatever is run gets arguments
//! without line breaks or NULs. The service reads a fake sysfs in a temporary folder and
//! runs no program: its runner only records.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{BufReader, Cursor};
use std::os::fd::OwnedFd;
use std::sync::Mutex;

use netd::system::{Devices, Program, Runner, TapDevice, UsbNode};
use netd::{Action, Authority, Peer, Reply, Request, Service};
use proptest::prelude::*;
use serde_json::{Map, Value};
use tempfile::TempDir;

/// What would have run: each program and its arguments.
type Ran = std::sync::Arc<Mutex<Vec<(Program, Vec<String>)>>>;

/// Records what would run.
#[derive(Default)]
struct Recorder(Ran);

impl Runner for Recorder {
    fn run(&self, program: Program, args: &[String]) -> Result<String, String> {
        self.0.lock().unwrap().push((program, args.to_vec()));
        Ok(String::new())
    }

    fn run_input(&self, program: Program, args: &[String], _: &str) -> Result<String, String> {
        self.run(program, args)
    }
}

/// Answers every question the same way, and remembers what was asked.
struct Answer(bool, std::sync::Arc<Mutex<Vec<Action>>>);

impl Authority for Answer {
    fn allows(&self, _: &Peer, action: Action) -> Result<bool, String> {
        self.1.lock().unwrap().push(action);
        Ok(self.0)
    }
}

/// Opens nothing.
struct NoDevices;

impl Devices for NoDevices {
    fn open(&self, _: &TapDevice) -> std::io::Result<OwnedFd> {
        Err(std::io::Error::other("no devices in this test"))
    }

    fn open_usb(&self, _: &UsbNode) -> std::io::Result<OwnedFd> {
        Err(std::io::Error::other("no devices in this test"))
    }
}

struct Lab {
    _dir: TempDir,
    service: Service,
    ran: Ran,
    asked: std::sync::Arc<Mutex<Vec<Action>>>,
}

fn lab(allow: bool) -> Lab {
    let dir = TempDir::new().unwrap();
    let recorder = Recorder::default();
    let ran = std::sync::Arc::clone(&recorder.0);
    let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
    let service = Service::new(
        Box::new(recorder),
        Box::new(Answer(allow, std::sync::Arc::clone(&asked))),
        dir.path(),
    )
    .with_devices(Box::new(NoDevices));
    Lab {
        _dir: dir,
        service,
        ran,
        asked,
    }
}

const PEER: Peer = Peer {
    pid: 1,
    uid: 1000,
    start_time: 1,
};

fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => proptest::sample::select(&["vmcb-lab", "vmct-1a2b", "vmcm-1", "eth0", "web"][..])
            .prop_map(str::to_owned),
        // Names that pass the checks, and ones that try to be options, other
        // interfaces, extra lines or paths.
        3 => proptest::sample::select(&[
            "vmcb-lab", "vmct-1a2b", "vmcm-1", "vmcv-1", "eth0", "enp3s0", "-rf", "lo",
            "vmcb-x\nflush ruleset", "../../etc", "52:54:00:12:34:56", "10.9.0.1/24",
            "1-2", "1-2.3", "1234", "abcd", "nic0", "web",
        ][..])
        .prop_map(str::to_owned),
        1 => "\\PC{0,24}",
    ]
}

fn numbers() -> impl Strategy<Value = Vec<u32>> {
    // This test's own process among them sometimes, as a VM's QEMU would be the caller's.
    proptest::collection::vec(
        prop_oneof![Just(std::process::id()), 0_u32..64, any::<u32>()],
        0..4,
    )
}

fn usb_id() -> impl Strategy<Value = netd::UsbId> {
    (text(), text(), proptest::option::of(text())).prop_map(|(vendor, product, serial)| {
        netd::UsbId {
            vendor,
            product,
            serial,
        }
    })
}

fn small() -> impl Strategy<Value = u64> {
    prop_oneof![0_u64..4096, Just(2048), Just(1_048_576), any::<u64>()]
}

fn request() -> impl Strategy<Value = Request> {
    prop_oneof![
        Just(Request::Hello),
        Just(Request::List),
        (text(), proptest::option::of(text()))
            .prop_map(|(name, address)| Request::BridgeCreate { name, address }),
        text().prop_map(|name| Request::BridgeDelete { name }),
        (text(), proptest::option::of(text()))
            .prop_map(|(name, bridge)| Request::TapCreate { name, bridge }),
        text().prop_map(|name| Request::TapDelete { name }),
        text().prop_map(|name| Request::NatEnable { name }),
        text().prop_map(|name| Request::NatDisable { name }),
        text().prop_map(|adapter| Request::UplinkAllow { adapter }),
        text().prop_map(|adapter| Request::UplinkForget { adapter }),
        (text(), text(), text()).prop_map(|(name, adapter, mac)| Request::MacvtapCreate {
            name,
            adapter,
            mac
        }),
        text().prop_map(|name| Request::MacvtapDelete { name }),
        usb_id().prop_map(Request::UsbAllow),
        usb_id().prop_map(Request::UsbForget),
        text().prop_map(|port| Request::UsbOpen { port }),
        Just(Request::HugePagesStatus),
        small().prop_map(|mib| Request::HugePagesAllow { mib }),
        (small(), proptest::option::of(0_u32..4), small()).prop_map(|(size_kib, node, count)| {
            Request::HugePagesReserve {
                size_kib,
                node,
                count,
            }
        }),
        (small(), proptest::option::of(0_u32..4), small()).prop_map(|(size_kib, node, keep)| {
            Request::HugePagesRelease {
                size_kib,
                node,
                keep,
            }
        }),
        Just(Request::CacheStatus),
        any::<bool>().prop_map(|allowed| Request::CacheAllow { allowed }),
        (text(), 0_u32..64, 0_u32..64, numbers()).prop_map(|(vm, cores, host_cores, pids)| {
            Request::CacheJoin {
                vm,
                cores,
                host_cores,
                pids,
            }
        }),
        text().prop_map(|vm| Request::CacheLeave { vm }),
        Just(Request::CoresStatus),
        any::<bool>().prop_map(|enabled| Request::CoresEnable { enabled }),
        (
            text(),
            numbers(),
            numbers(),
            proptest::option::of(any::<u32>()),
            proptest::option::of(0_u32..200)
        )
            .prop_map(
                |(vm, pids, cpus, weight, limit_percent)| Request::CoresKeep {
                    vm,
                    pids,
                    cpus,
                    weight,
                    limit_percent,
                }
            ),
        text().prop_map(|vm| Request::CoresRelease { vm }),
        Just(Request::SrIovStatus),
        Just(Request::ForwardStatus),
        (text(), 0_u32..300).prop_map(|(adapter, count)| Request::SrIovEnable { adapter, count }),
        (text(), text(), text(), text(), small()).prop_map(
            |(vm, nic, adapter, mac, memlock_mib)| Request::SrIovOpen {
                vm,
                nic,
                adapter,
                mac,
                memlock_mib,
            }
        ),
        (text(), text(), any::<bool>()).prop_map(|(vm, nic, up)| Request::SrIovLink {
            vm,
            nic,
            up
        }),
        text().prop_map(|vm| Request::SrIovRelease { vm }),
    ]
}

/// Whether `request` is one that needs no permission.
fn open_to_all(request: &Request) -> bool {
    matches!(
        request,
        Request::Hello
            | Request::List
            | Request::ForwardStatus
            | Request::HugePagesStatus
            | Request::CacheStatus
            | Request::CoresStatus
            | Request::SrIovStatus
    )
}

/// The one program a request open to all may run: `forward.status` lists the firewall
/// with fixed arguments, nothing from the request, and answers only chain names.
fn reads_only(request: &Request, ran: &[(Program, Vec<String>)]) -> bool {
    matches!(request, Request::ForwardStatus)
        && ran
            .iter()
            .all(|(program, args)| *program == Program::Nft && *args == ["-j", "list", "ruleset"])
}

fn clean(ran: &[(Program, Vec<String>)]) -> bool {
    ran.iter()
        .flat_map(|(_, args)| args.iter())
        .all(|arg| !arg.contains(['\n', '\r', '\0']))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1500))]

    #[test]
    fn without_permission_nothing_runs(request in request()) {
        let lab = lab(false);
        let reply = lab.service.handle(&PEER, &request);
        {
            let ran = lab.ran.lock().unwrap();
            prop_assert!(ran.is_empty() || reads_only(&request, &ran), "{request:?} ran {:?}", *ran);
        }
        if !open_to_all(&request) {
            prop_assert!(!matches!(reply, Reply::Ok { .. }), "{request:?} was done without permission");
        }
        if matches!(reply, Reply::Ok { .. }) {
            prop_assert!(lab.asked.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn with_permission_only_clean_arguments_run(request in request()) {
        let lab = lab(true);
        let _ = lab.service.handle_with_device(&PEER, &request);
        let ran = lab.ran.lock().unwrap();
        prop_assert!(clean(&ran), "{request:?} ran {:?}", *ran);
        if !ran.is_empty() && !reads_only(&request, &ran) {
            prop_assert!(!lab.asked.lock().unwrap().is_empty(), "{request:?} ran without asking");
        }
    }

    #[test]
    fn requests_travel_as_json_unchanged(request in request()) {
        let line = serde_json::to_vec(&request).unwrap();
        let back: Request = serde_json::from_slice(&line).unwrap();
        prop_assert_eq!(back, request);
    }

    #[test]
    fn any_json_request_is_read_or_refused(
        op in proptest::sample::select(&["hello", "tap.create", "usb.allow", "cores.keep", "sriov.open", "x"][..]),
        fields in proptest::collection::btree_map("[a-z_]{1,12}", any::<u32>(), 0..5),
    ) {
        let mut map: Map<String, Value> = fields.into_iter().map(|(k, v)| (k, Value::from(v))).collect();
        map.insert("op".into(), Value::from(op));
        if let Ok(request) = serde_json::from_value::<Request>(Value::Object(map)) {
            let _ = lab(false).service.handle(&PEER, &request);
        }
    }

    #[test]
    fn any_line_is_read_capped(bytes in proptest::collection::vec(any::<u8>(), 0..3000),
                               limit in 1_usize..500) {
        let mut reader = BufReader::with_capacity(8, Cursor::new(bytes));
        for _ in 0..3000 {
            match netd::server::read_line(&mut reader, limit) {
                Ok(Some(line)) => {
                    prop_assert!(line.len() <= limit);
                    let _ = serde_json::from_slice::<Request>(&line);
                }
                Ok(None) | Err(_) => break,
            }
        }
    }
}
