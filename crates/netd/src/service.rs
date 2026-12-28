//! What the helper does with each request: check it, ask polkit, then run fixed steps.
//!
//! A request is checked before polkit is asked, so a malformed one never prompts for a
//! password. Changes run one at a time.
//!
//! The helper keeps the list of bridges it made, with whether each shares the host's
//! connection (NAT), and writes vmcraft's firewall table from that list
//! ([`crate::firewall`]) whenever it changes, so the table always matches the bridges.

use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use serde_json::{Value, json};
use vm_core::branding::{APP_ID, NETWORK_HELPER};

use crate::firewall;

use crate::names::{HostAddress, is_adapter_name, is_ours, parse_mac};
use crate::proto::{PROTOCOL, Reply, Request, UsbId};
use crate::system::{DevDevices, Devices, Interfaces, Kind, Program, Runner, UsbNode, owner_alias};

/// Bridges vmcraft keeps at once.
pub const MAX_BRIDGES: usize = 64;
/// Taps and macvtaps one user keeps at once.
pub const MAX_TAPS_PER_USER: usize = 256;
/// Host adapters VMs may be bridged onto.
pub const MAX_UPLINKS: usize = 16;
/// USB devices (or kinds of device) VMs may be given.
pub const MAX_USB_ALLOWED: usize = 64;

/// The process asking, as the kernel reports it on the socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    pub pid: u32,
    pub uid: u32,
    /// When the process started, in clock ticks since boot (`/proc/<pid>/stat`), so
    /// polkit can tell it from a later process given the same pid.
    pub start_time: u64,
}

/// The polkit actions the helper checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Making and removing one's own taps and macvtaps: what starting a VM needs.
    Attach,
    /// Bridges, NAT and which adapters may be bridged onto: changing the host's
    /// networks.
    Configure,
    /// Opening an allowed USB device for a VM.
    UsbAttach,
    /// Which USB devices VMs may be given.
    UsbConfigure,
    /// Reserving and giving back huge pages, and cache and bandwidth groups, for
    /// isolated VMs, within what an administrator allowed.
    IsolationReserve,
    /// How much memory vmcraft may hold in huge pages, and whether VMs may have cache
    /// and bandwidth shares.
    IsolationConfigure,
}

impl Action {
    pub const ALL: [Self; 6] = [
        Self::Attach,
        Self::Configure,
        Self::UsbAttach,
        Self::UsbConfigure,
        Self::IsolationReserve,
        Self::IsolationConfigure,
    ];

    /// The polkit action id, such as `io.github.dsalvado.vmcraft.network.attach`.
    pub fn id(self) -> String {
        let name = match self {
            Self::Attach => "network.attach",
            Self::Configure => "network.configure",
            Self::UsbAttach => "usb.attach",
            Self::UsbConfigure => "usb.configure",
            Self::IsolationReserve => "isolation.reserve",
            Self::IsolationConfigure => "isolation.configure",
        };
        format!("{APP_ID}.{name}")
    }
}

/// Decides whether a peer may do an action: polkit, in the real helper.
pub trait Authority: Send + Sync {
    fn allows(&self, peer: &Peer, action: Action) -> Result<bool, String>;
}

pub struct Service {
    runner: Box<dyn Runner>,
    authority: Box<dyn Authority>,
    interfaces: Interfaces,
    /// Where the bridges are listed, so they are made again after a restart.
    state: Option<PathBuf>,
    /// The bridges the helper made; holding the lock is also what makes changes run
    /// one at a time.
    bridges: Mutex<Vec<SavedBridge>>,
    /// Whether vmcraft's firewall table may exist, so a host without NAT networks
    /// never needs nft.
    firewall_on: AtomicBool,
    /// The host adapters VMs may be bridged onto; taken after `bridges`.
    uplinks: Mutex<Vec<String>>,
    /// The USB devices VMs may be given; taken after `bridges`.
    usb: Mutex<Vec<UsbId>>,
    /// Where USB devices are read (`/sys`).
    sysfs: PathBuf,
    /// Huge pages vmcraft reserved; taken after `bridges`.
    huge_pages: Mutex<crate::hugepages::HugePages>,
    resctrl: Mutex<crate::resctrl::Resctrl>,
    host_cores: Mutex<crate::hostcores::HostCores>,
    /// SR-IOV virtual functions given to VMs; taken after `bridges` and `uplinks`.
    sriov: Mutex<crate::sriov::SrIov>,
    devices: Box<dyn Devices>,
}

/// The longest bridge list read back.
const MAX_STATE: u64 = 64 * 1024;

/// A bridge the helper keeps, as saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedBridge {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    /// Shares the host's connection (a shared NAT network).
    #[serde(default, skip_serializing_if = "is_false")]
    nat: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference.
fn is_false(value: &bool) -> bool {
    !*value
}

impl SavedBridge {
    fn firewall(&self) -> firewall::Bridge {
        firewall::Bridge {
            name: self.name.clone(),
            address: self.address.as_deref().and_then(HostAddress::parse),
            nat: self.nat,
        }
    }
}

/// The saved bridges at `path`, skipping any that fail the checks a request gets.
fn load_bridges(path: &Path) -> Vec<SavedBridge> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut text = Vec::new();
    if file.take(MAX_STATE + 1).read_to_end(&mut text).is_err() || text.len() as u64 > MAX_STATE {
        return Vec::new();
    }
    let saved: Vec<SavedBridge> = serde_json::from_slice(&text).unwrap_or_default();
    saved
        .into_iter()
        .filter(|bridge| {
            is_ours(&bridge.name)
                && bridge
                    .address
                    .as_deref()
                    .is_none_or(|a| HostAddress::parse(a).is_some())
        })
        .take(MAX_BRIDGES)
        .collect()
}

/// Where the allowed adapters are kept: beside the bridges.
fn uplinks_path(bridges: &Path) -> PathBuf {
    bridges.with_file_name("uplinks.json")
}

fn load_uplinks(path: &Path) -> Vec<String> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut text = Vec::new();
    if file.take(MAX_STATE + 1).read_to_end(&mut text).is_err() || text.len() as u64 > MAX_STATE {
        return Vec::new();
    }
    let saved: Vec<String> = serde_json::from_slice(&text).unwrap_or_default();
    saved
        .into_iter()
        .filter(|name| is_adapter_name(name))
        .take(MAX_UPLINKS)
        .collect()
}

/// Where the allowed USB devices are kept: beside the bridges.
fn usb_path(bridges: &Path) -> PathBuf {
    bridges.with_file_name("usb.json")
}

fn load_usb(path: &Path) -> Vec<UsbId> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut text = Vec::new();
    if file.take(MAX_STATE + 1).read_to_end(&mut text).is_err() || text.len() as u64 > MAX_STATE {
        return Vec::new();
    }
    let saved: Vec<UsbId> = serde_json::from_slice(&text).unwrap_or_default();
    saved
        .into_iter()
        .filter(UsbId::is_valid)
        .map(|id| id.normalized())
        .take(MAX_USB_ALLOWED)
        .collect()
}

fn save_bridges(path: &Path, bridges: &[SavedBridge]) -> std::io::Result<()> {
    save_json(path, bridges)
}

pub(crate) fn save_json(path: &Path, value: &(impl Serialize + ?Sized)) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    let temporary = path.with_extension("json.new");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(&text)?;
    file.sync_all()?;
    std::fs::rename(&temporary, path)
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("interfaces", &self.interfaces)
            .finish_non_exhaustive()
    }
}

fn action_of(request: &Request) -> Option<Action> {
    match request {
        Request::Hello
        | Request::List
        | Request::HugePagesStatus
        | Request::CacheStatus
        | Request::CoresStatus
        | Request::SrIovStatus => None,
        Request::HugePagesReserve { .. }
        | Request::HugePagesRelease { .. }
        | Request::CacheJoin { .. }
        | Request::CacheLeave { .. }
        | Request::CoresKeep { .. }
        | Request::CoresRelease { .. }
        | Request::SrIovOpen { .. }
        | Request::SrIovLink { .. }
        | Request::SrIovRelease { .. } => Some(Action::IsolationReserve),
        Request::HugePagesAllow { .. }
        | Request::CacheAllow { .. }
        | Request::CoresEnable { .. } => Some(Action::IsolationConfigure),
        Request::TapCreate { .. }
        | Request::TapDelete { .. }
        | Request::MacvtapCreate { .. }
        | Request::MacvtapDelete { .. }
        | Request::NatStatus => Some(Action::Attach),
        Request::UsbOpen { .. } => Some(Action::UsbAttach),
        Request::UsbAllow(_) | Request::UsbForget(_) => Some(Action::UsbConfigure),
        Request::BridgeCreate { .. }
        | Request::BridgeDelete { .. }
        | Request::NatEnable { .. }
        | Request::NatDisable { .. }
        | Request::UplinkAllow { .. }
        | Request::UplinkForget { .. }
        | Request::SrIovEnable { .. } => Some(Action::Configure),
    }
}

fn check_name(name: &str) -> Result<(), Reply> {
    if is_ours(name) {
        Ok(())
    } else {
        Err(Reply::invalid(format!(
            "{:?} is not a vmcraft interface name",
            name.chars().take(32).collect::<String>()
        )))
    }
}

fn check_adapter(name: &str) -> Result<(), Reply> {
    if is_adapter_name(name) {
        Ok(())
    } else {
        Err(Reply::invalid(format!(
            "{:?} is not a host adapter name",
            name.chars().take(32).collect::<String>()
        )))
    }
}

/// Checks a request on its own, before anyone is asked about it.
fn check(request: &Request) -> Result<(), Reply> {
    match request {
        Request::Hello
        | Request::List
        | Request::HugePagesStatus
        | Request::HugePagesAllow { .. }
        | Request::CacheStatus
        | Request::CacheAllow { .. }
        | Request::CoresStatus
        | Request::CoresEnable { .. }
        | Request::NatStatus
        | Request::SrIovStatus => Ok(()),
        Request::SrIovEnable { adapter, .. } => check_adapter(adapter),
        Request::SrIovOpen {
            vm,
            nic,
            adapter,
            mac,
            ..
        } => {
            crate::resctrl::check_vm(vm)?;
            crate::sriov::check_nic(nic)?;
            check_adapter(adapter)?;
            parse_mac(mac)
                .map(|_| ())
                .ok_or_else(|| Reply::invalid("the MAC address must be a unicast address"))
        }
        Request::SrIovLink { vm, nic, .. } => {
            crate::resctrl::check_vm(vm)?;
            crate::sriov::check_nic(nic)
        }
        Request::SrIovRelease { vm } => crate::resctrl::check_vm(vm),
        Request::CacheJoin { vm, .. }
        | Request::CacheLeave { vm }
        | Request::CoresKeep { vm, .. }
        | Request::CoresRelease { vm } => crate::resctrl::check_vm(vm),
        Request::HugePagesReserve { size_kib, node, .. }
        | Request::HugePagesRelease { size_kib, node, .. } => {
            crate::hugepages::check(*size_kib, *node)
        }
        Request::BridgeCreate { name, address } => {
            check_name(name)?;
            match address {
                Some(address) if HostAddress::parse(address).is_none() => Err(Reply::invalid(
                    "the bridge's address must be a private IPv4 host address with a /16 to /30 prefix",
                )),
                _ => Ok(()),
            }
        }
        Request::BridgeDelete { name }
        | Request::TapDelete { name }
        | Request::NatEnable { name }
        | Request::NatDisable { name }
        | Request::MacvtapDelete { name } => check_name(name),
        Request::UplinkAllow { adapter } | Request::UplinkForget { adapter } => {
            check_adapter(adapter)
        }
        Request::MacvtapCreate { name, adapter, mac } => {
            check_name(name)?;
            check_adapter(adapter)?;
            parse_mac(mac)
                .map(|_| ())
                .ok_or_else(|| Reply::invalid("the MAC address must be a unicast address"))
        }
        Request::TapCreate { name, bridge } => {
            check_name(name)?;
            bridge.as_deref().map_or(Ok(()), check_name)
        }
        Request::UsbAllow(id) | Request::UsbForget(id) => {
            if id.is_valid() {
                Ok(())
            } else {
                Err(Reply::invalid(
                    "USB ids are four hex digits each, and a serial number is printable ASCII without spaces",
                ))
            }
        }
        Request::UsbOpen { port } => {
            if usb::is_device_name(port) {
                Ok(())
            } else {
                Err(Reply::invalid(format!(
                    "{:?} is not a USB port name",
                    port.chars().take(32).collect::<String>()
                )))
            }
        }
    }
}

type Outcome = Result<Value, Reply>;

impl Service {
    /// A service running `runner`'s programs, asking `authority`, and reading the
    /// interfaces under `sysfs` (`/sys`).
    pub fn new(
        runner: Box<dyn Runner>,
        authority: Box<dyn Authority>,
        sysfs: impl Into<std::path::PathBuf>,
    ) -> Self {
        let sysfs = sysfs.into();
        Self {
            runner,
            authority,
            interfaces: Interfaces::new(sysfs.clone()),
            usb: Mutex::new(Vec::new()),
            huge_pages: Mutex::new(crate::hugepages::HugePages::new(
                sysfs.clone(),
                None,
                String::new(),
            )),
            resctrl: Mutex::new(crate::resctrl::Resctrl::new(
                sysfs.join("fs/resctrl"),
                PathBuf::from("/proc"),
                None,
            )),
            host_cores: Mutex::new(crate::hostcores::HostCores::new(
                sysfs.clone(),
                PathBuf::from("/proc"),
                None,
            )),
            sriov: Mutex::new(crate::sriov::SrIov::new(
                sysfs.clone(),
                PathBuf::from("/dev"),
                None,
                Box::new(crate::sriov::RealKernel),
            )),
            sysfs,
            state: None,
            bridges: Mutex::new(Vec::new()),
            firewall_on: AtomicBool::new(false),
            uplinks: Mutex::new(Vec::new()),
            devices: Box::new(DevDevices::default()),
        }
    }

    /// Keeps the list of bridges at `path` (`/var/lib/vmcraft-netd/bridges.json`).
    pub fn with_state(mut self, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        self.bridges = Mutex::new(load_bridges(&path));
        self.uplinks = Mutex::new(load_uplinks(&uplinks_path(&path)));
        self.usb = Mutex::new(load_usb(&usb_path(&path)));
        self.huge_pages = Mutex::new(crate::hugepages::HugePages::new(
            self.sysfs.clone(),
            Some(path.with_file_name("hugepages.json")),
            crate::hugepages::boot_id(),
        ));
        let mut resctrl = crate::resctrl::Resctrl::new(
            self.sysfs.join("fs/resctrl"),
            PathBuf::from("/proc"),
            Some(path.with_file_name("resctrl.json")),
        );
        resctrl.tidy();
        self.resctrl = Mutex::new(resctrl);
        let mut host_cores = crate::hostcores::HostCores::new(
            self.sysfs.clone(),
            PathBuf::from("/proc"),
            Some(path.with_file_name("hostcores.json")),
        );
        host_cores.restore_at_start(&*self.runner);
        self.host_cores = Mutex::new(host_cores);
        let mut sriov = crate::sriov::SrIov::new(
            self.sysfs.clone(),
            PathBuf::from("/dev"),
            Some(path.with_file_name("sriov.json")),
            Box::new(crate::sriov::RealKernel),
        );
        sriov.restore_at_start(&*self.runner);
        self.sriov = Mutex::new(sriov);
        self.state = Some(path);
        self
    }

    /// Reads processes from `procfs` instead of `/proc`, and resctrl from `sysfs`'s
    /// `fs/resctrl` (tests), with no record.
    pub fn with_procfs(mut self, procfs: impl Into<PathBuf>) -> Self {
        let procfs = procfs.into();
        self.resctrl = Mutex::new(crate::resctrl::Resctrl::new(
            self.sysfs.join("fs/resctrl"),
            procfs.clone(),
            None,
        ));
        self.host_cores = Mutex::new(crate::hostcores::HostCores::new(
            self.sysfs.clone(),
            procfs,
            None,
        ));
        self
    }

    fn host_cores(&self) -> std::sync::MutexGuard<'_, crate::hostcores::HostCores> {
        self.host_cores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Gives VMs SR-IOV virtual functions through `kernel`, with groups' devices under
    /// `dev` given back to `owner` (tests: a fake tree, nothing changes on the host).
    pub fn with_sriov(
        mut self,
        dev: impl Into<PathBuf>,
        kernel: Box<dyn crate::sriov::Kernel>,
        owner: u32,
    ) -> Self {
        self.sriov = Mutex::new(
            crate::sriov::SrIov::new(self.sysfs.clone(), dev.into(), None, kernel)
                .with_owner(owner),
        );
        self
    }

    fn sriov(&self) -> std::sync::MutexGuard<'_, crate::sriov::SrIov> {
        self.sriov.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Between requests: VMs whose QEMU ended give their cores, and their virtual
    /// functions, back to the host.
    pub fn tick(&self) {
        self.host_cores().tick(&*self.runner);
        self.sriov().prune(&*self.runner);
    }

    fn resctrl(&self) -> std::sync::MutexGuard<'_, crate::resctrl::Resctrl> {
        self.resctrl.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn huge_pages(&self) -> std::sync::MutexGuard<'_, crate::hugepages::HugePages> {
        self.huge_pages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens macvtaps' devices with `devices` instead of from `/dev`.
    pub fn with_devices(mut self, devices: Box<dyn Devices>) -> Self {
        self.devices = devices;
        self
    }

    fn uplinks(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.uplinks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn usb_allowed(&self) -> std::sync::MutexGuard<'_, Vec<UsbId>> {
        self.usb.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<SavedBridge>> {
        self.bridges.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes again the saved bridges that are missing (after a reboot), returning a
    /// problem for each that couldn't be made.
    /// and loads the firewall table again, returning a problem for each thing that
    /// couldn't be done.
    pub fn restore(&self) -> Vec<String> {
        let bridges = self.lock();
        let mut problems: Vec<String> = bridges
            .iter()
            .filter(|bridge| !self.interfaces.exists(&bridge.name))
            .filter_map(|bridge| {
                let address = bridge.address.as_deref().and_then(HostAddress::parse);
                self.make_bridge(&bridge.name, address)
                    .err()
                    .map(|reply| format!("{}: {reply:?}", bridge.name))
            })
            .collect();
        if bridges.iter().any(|bridge| bridge.nat)
            && let Err(reply) = self.load_firewall(&bridges)
        {
            problems.push(format!("the firewall table: {reply:?}"));
        }
        problems
    }

    /// Saves `bridges`. A list that can't be saved costs the bridges after a reboot
    /// only, so it is reported, not fatal.
    fn save(&self, bridges: &[SavedBridge]) -> bool {
        self.state
            .as_deref()
            .is_none_or(|path| save_bridges(path, bridges).is_ok())
    }

    /// Writes the firewall table for `bridges`, turning IP forwarding on when one of
    /// them has NAT. Returns the other firewalls' chains that may still drop the
    /// forwarded traffic.
    fn load_firewall(&self, bridges: &[SavedBridge]) -> Result<Vec<String>, Reply> {
        let nat = bridges.iter().any(|bridge| bridge.nat);
        if !nat && !self.firewall_on.load(Ordering::SeqCst) {
            return Ok(Vec::new());
        }
        if nat {
            self.run(Program::Sysctl, &["-w", "net.ipv4.ip_forward=1"])?;
        }
        let wanted: Vec<firewall::Bridge> = if nat {
            bridges.iter().map(SavedBridge::firewall).collect()
        } else {
            Vec::new()
        };
        self.runner
            .run_input(
                Program::Nft,
                &["-f".into(), "-".into()],
                &firewall::ruleset(&wanted),
            )
            .map_err(Reply::failed)?;
        // IP forwarding stays on: something else on the host may rely on it now.
        self.firewall_on.store(nat, Ordering::SeqCst);
        if !nat {
            return Ok(Vec::new());
        }
        Ok(self.blocking().unwrap_or_default())
    }

    /// The other firewalls' chains that drop forwarded traffic now.
    fn blocking(&self) -> Result<Vec<String>, Reply> {
        self.run(Program::Nft, &["-j", "list", "chains"])
            .map(|listing| firewall::blocking_chains(&listing))
    }

    fn nat_status(&self) -> Outcome {
        Ok(json!({"blocked_by": self.blocking()?}))
    }

    /// Loads the firewall after a bridge came or went, when NAT is in use: a problem
    /// there doesn't undo the bridge, so it is reported in the result.
    fn refresh_firewall(&self, bridges: &[SavedBridge]) -> Option<String> {
        self.load_firewall(bridges).err().map(|reply| match reply {
            Reply::Failed { message } | Reply::Invalid { message } | Reply::Denied { message } => {
                message
            }
            Reply::Ok { .. } => String::new(),
        })
    }

    /// The answer to `request` from `peer`.
    pub fn handle(&self, peer: &Peer, request: &Request) -> Reply {
        self.handle_with_device(peer, request).0
    }

    /// The answer to `request` from `peer`, with the open device that goes with it
    /// (a new macvtap's).
    pub fn handle_with_device(&self, peer: &Peer, request: &Request) -> (Reply, Option<OwnedFd>) {
        let mut device = None;
        let reply = self.answer(peer, request, &mut device);
        // A device goes only with a success.
        let device = matches!(reply, Reply::Ok { .. })
            .then_some(device)
            .flatten();
        (reply, device)
    }

    fn answer(&self, peer: &Peer, request: &Request, device: &mut Option<OwnedFd>) -> Reply {
        if let Err(reply) = check(request) {
            return reply;
        }
        if let Some(action) = action_of(request) {
            match self.authority.allows(peer, action) {
                Ok(true) => {}
                Ok(false) => {
                    return Reply::Denied {
                        message: format!("not authorized ({})", action.id()),
                    };
                }
                Err(e) => {
                    return Reply::Denied {
                        message: format!("couldn't check authorization: {e}"),
                    };
                }
            }
        }
        let mut bridges = self.lock();
        let outcome = match request {
            Request::Hello => Ok(json!({
                "helper": NETWORK_HELPER,
                "version": env!("CARGO_PKG_VERSION"),
                "protocol": PROTOCOL,
            })),
            Request::List => Ok(self.list(&bridges)),
            Request::BridgeCreate { name, address } => self.bridge_create(
                &mut bridges,
                name,
                address.as_deref().and_then(HostAddress::parse),
            ),
            Request::BridgeDelete { name } => self.bridge_delete(&mut bridges, name),
            Request::TapCreate { name, bridge } => self.tap_create(peer, name, bridge.as_deref()),
            Request::TapDelete { name } => self.tap_delete(peer, name),
            Request::NatEnable { name } => self.set_nat(&mut bridges, name, true),
            Request::NatDisable { name } => self.set_nat(&mut bridges, name, false),
            Request::NatStatus => self.nat_status(),
            Request::UplinkAllow { adapter } => self.uplink_allow(adapter),
            Request::UplinkForget { adapter } => self.uplink_forget(adapter),
            Request::MacvtapCreate { name, adapter, mac } => self
                .macvtap_create(peer, name, adapter, mac)
                .map(|(result, fd)| {
                    *device = Some(fd);
                    result
                }),
            Request::MacvtapDelete { name } => self.macvtap_delete(peer, name),
            Request::UsbAllow(id) => self.usb_allow(id),
            Request::UsbForget(id) => self.usb_forget(id),
            Request::UsbOpen { port } => self.usb_open(port).map(|(result, fd)| {
                *device = Some(fd);
                result
            }),
            Request::HugePagesStatus => Ok(self.huge_pages().status()),
            Request::HugePagesAllow { mib } => self.huge_pages().allow(*mib),
            Request::HugePagesReserve {
                size_kib,
                node,
                count,
            } => self.huge_pages().reserve(*size_kib, *node, *count),
            Request::HugePagesRelease {
                size_kib,
                node,
                keep,
            } => self.huge_pages().release(*size_kib, *node, *keep),
            Request::CacheStatus => Ok(self.resctrl().status()),
            Request::CacheAllow { allowed } => Ok(self.resctrl().allow(*allowed)),
            Request::CacheJoin {
                vm,
                cores,
                host_cores,
                pids,
            } => self.resctrl().join(peer.uid, vm, *cores, *host_cores, pids),
            Request::CacheLeave { vm } => self.resctrl().leave(peer.uid, vm),
            Request::CoresStatus => Ok(self.host_cores().status()),
            Request::CoresEnable { enabled } => self.host_cores().enable(&*self.runner, *enabled),
            Request::CoresKeep {
                vm,
                pids,
                cpus,
                weight,
                limit_percent,
            } => self.host_cores().keep(
                &*self.runner,
                peer.uid,
                &crate::hostcores::Keep {
                    vm,
                    pids,
                    cpus,
                    weight: *weight,
                    limit_percent: *limit_percent,
                },
            ),
            Request::CoresRelease { vm } => self.host_cores().release(&*self.runner, peer.uid, vm),
            Request::SrIovStatus => Ok(self.sriov().status(&self.uplinks().clone())),
            Request::SrIovEnable { adapter, count } => {
                let uplinks = self.uplinks().clone();
                self.sriov().enable(&uplinks, adapter, *count)
            }
            Request::SrIovOpen {
                vm,
                nic,
                adapter,
                mac,
                memlock_mib,
            } => {
                let uplinks = self.uplinks().clone();
                self.sriov().open(
                    &*self.runner,
                    &uplinks,
                    crate::sriov::Caller {
                        uid: peer.uid,
                        pid: peer.pid,
                    },
                    &crate::sriov::Open {
                        vm,
                        nic,
                        adapter,
                        mac,
                        memlock_mib: *memlock_mib,
                    },
                )
            }
            Request::SrIovLink { vm, nic, up } => {
                self.sriov().link(&*self.runner, peer.uid, vm, nic, *up)
            }
            Request::SrIovRelease { vm } => self.sriov().release(&*self.runner, peer.uid, vm),
        };
        outcome.map_or_else(|reply| reply, |result| Reply::Ok { result })
    }

    fn run(&self, program: Program, args: &[&str]) -> Result<String, Reply> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        self.runner.run(program, &args).map_err(Reply::failed)
    }

    /// Runs `steps` after `name` was made; if one fails, removes `name` again.
    fn finish(&self, name: &str, steps: &[Vec<&str>]) -> Result<(), Reply> {
        for step in steps {
            if let Err(error) = self.run(Program::Ip, step) {
                let _ = self.run(Program::Ip, &["link", "del", "dev", name]);
                return Err(error);
            }
        }
        Ok(())
    }

    fn list(&self, bridges: &[SavedBridge]) -> Value {
        let interfaces: Vec<Value> = self
            .interfaces
            .ours()
            .into_iter()
            .map(|name| match self.interfaces.kind(&name) {
                Some(Kind::Bridge) => {
                    let nat = bridges.iter().any(|b| b.name == name && b.nat);
                    json!({"name": name, "kind": "bridge", "nat": nat})
                }
                Some(Kind::Tap { owner }) => json!({"name": name, "kind": "tap", "owner": owner}),
                Some(Kind::Macvtap { owner }) => {
                    json!({"name": name, "kind": "macvtap", "owner": owner})
                }
                _ => json!({"name": name, "kind": "other"}),
            })
            .collect();
        json!({
            "interfaces": interfaces,
            "uplinks": *self.uplinks(),
            "usb": *self.usb_allowed(),
        })
    }

    fn count(&self, matches: impl Fn(&Kind) -> bool) -> usize {
        self.interfaces
            .ours()
            .iter()
            .filter(|name| {
                self.interfaces
                    .kind(name)
                    .is_some_and(|kind| matches(&kind))
            })
            .count()
    }

    fn bridge_create(
        &self,
        bridges: &mut Vec<SavedBridge>,
        name: &str,
        address: Option<HostAddress>,
    ) -> Outcome {
        self.make_bridge(name, address)?;
        bridges.retain(|bridge| bridge.name != name);
        bridges.push(SavedBridge {
            name: name.to_owned(),
            address: address.map(|a| a.to_string()),
            nat: false,
        });
        let kept = self.save(bridges);
        // A new bridge is shut off from the NAT bridges.
        let firewall = self.refresh_firewall(bridges);
        Ok(json!({
            "name": name,
            "address": address.map(|a| a.to_string()),
            "kept": kept,
            "firewall_problem": firewall,
        }))
    }

    fn make_bridge(&self, name: &str, address: Option<HostAddress>) -> Result<(), Reply> {
        if self.interfaces.exists(name) {
            return Err(Reply::failed(format!("{name} already exists")));
        }
        if self.count(|kind| *kind == Kind::Bridge) >= MAX_BRIDGES {
            return Err(Reply::failed(format!(
                "vmcraft has {MAX_BRIDGES} bridges already"
            )));
        }
        self.run(
            Program::Ip,
            &["link", "add", "name", name, "type", "bridge"],
        )?;
        let address = address.map(|a| a.to_string());
        let mut steps = Vec::new();
        if let Some(address) = &address {
            steps.push(vec!["addr", "add", address.as_str(), "dev", name]);
        }
        steps.push(vec!["link", "set", "dev", name, "up"]);
        self.finish(name, &steps)
    }

    fn bridge_delete(&self, bridges: &mut Vec<SavedBridge>, name: &str) -> Outcome {
        match self.interfaces.kind(name) {
            Some(Kind::Bridge) => {
                self.run(Program::Ip, &["link", "del", "dev", name])?;
            }
            Some(_) => return Err(Reply::invalid(format!("{name} is not a bridge"))),
            // Gone already (not yet made again after a reboot): only forget it.
            None if bridges.iter().any(|bridge| bridge.name == name) => {}
            None => return Err(Reply::invalid(format!("{name} doesn't exist"))),
        }
        bridges.retain(|bridge| bridge.name != name);
        self.save(bridges);
        let firewall = self.refresh_firewall(bridges);
        Ok(json!({"name": name, "firewall_problem": firewall}))
    }

    fn set_nat(&self, bridges: &mut [SavedBridge], name: &str, nat: bool) -> Outcome {
        let Some(index) = bridges.iter().position(|bridge| bridge.name == name) else {
            return Err(Reply::invalid(format!(
                "{name} isn't a bridge vmcraft made"
            )));
        };
        let mut wanted = bridges.to_vec();
        if let Some(bridge) = wanted.get_mut(index) {
            if nat && bridge.address.is_none() {
                return Err(Reply::invalid(format!(
                    "{name} has no host address, so it can't share the host's connection"
                )));
            }
            bridge.nat = nat;
        }
        // The flag changes only once the table matches it.
        let blocked_by = self.load_firewall(&wanted)?;
        bridges.clone_from_slice(&wanted);
        let kept = self.save(bridges);
        Ok(json!({"name": name, "nat": nat, "kept": kept, "blocked_by": blocked_by}))
    }

    fn tap_create(&self, peer: &Peer, name: &str, bridge: Option<&str>) -> Outcome {
        if self.interfaces.exists(name) {
            return Err(Reply::failed(format!("{name} already exists")));
        }
        if let Some(bridge) = bridge
            && self.interfaces.kind(bridge) != Some(Kind::Bridge)
        {
            return Err(Reply::invalid(format!("{bridge} is not a vmcraft bridge")));
        }
        if self.owned_by(peer) >= MAX_TAPS_PER_USER {
            return Err(Reply::failed(format!(
                "you have {MAX_TAPS_PER_USER} vmcraft taps already"
            )));
        }
        let uid = peer.uid.to_string();
        self.run(
            Program::Ip,
            &["tuntap", "add", "dev", name, "mode", "tap", "user", &uid],
        )?;
        let mut steps = Vec::new();
        if let Some(bridge) = bridge {
            steps.push(vec!["link", "set", "dev", name, "master", bridge]);
        }
        steps.push(vec!["link", "set", "dev", name, "up"]);
        self.finish(name, &steps)?;
        Ok(json!({"name": name, "owner": peer.uid, "bridge": bridge}))
    }

    /// The taps and macvtaps `peer` owns.
    fn owned_by(&self, peer: &Peer) -> usize {
        self.count(|kind| match kind {
            Kind::Tap { owner } | Kind::Macvtap { owner } => *owner == Some(peer.uid),
            _ => false,
        })
    }

    fn uplink_allow(&self, adapter: &str) -> Outcome {
        if let Some(problem) = self.interfaces.uplink_problem(adapter) {
            return Err(Reply::invalid(problem));
        }
        let mut uplinks = self.uplinks();
        if !uplinks.iter().any(|a| a == adapter) {
            if uplinks.len() >= MAX_UPLINKS {
                return Err(Reply::failed(format!(
                    "VMs may be bridged onto {MAX_UPLINKS} adapters at most"
                )));
            }
            uplinks.push(adapter.to_owned());
        }
        let kept = self.save_uplinks(&uplinks);
        Ok(json!({"adapter": adapter, "kept": kept}))
    }

    /// Macvtaps already on the adapter stay until their VMs stop using them.
    fn uplink_forget(&self, adapter: &str) -> Outcome {
        let mut uplinks = self.uplinks();
        uplinks.retain(|a| a != adapter);
        let kept = self.save_uplinks(&uplinks);
        Ok(json!({"adapter": adapter, "kept": kept}))
    }

    fn save_uplinks(&self, uplinks: &[String]) -> bool {
        self.state
            .as_deref()
            .is_none_or(|path| save_json(&uplinks_path(path), &uplinks).is_ok())
    }

    fn usb_allow(&self, id: &UsbId) -> Outcome {
        let id = id.normalized();
        let mut allowed = self.usb_allowed();
        if !allowed.contains(&id) {
            if allowed.len() >= MAX_USB_ALLOWED {
                return Err(Reply::failed(format!(
                    "{MAX_USB_ALLOWED} USB devices may be allowed at most; forget one first"
                )));
            }
            allowed.push(id.clone());
        }
        let kept = self.save_usb(&allowed);
        Ok(json!({"usb": id, "kept": kept}))
    }

    /// Devices already open stay with their VMs until they are detached.
    fn usb_forget(&self, id: &UsbId) -> Outcome {
        let id = id.normalized();
        let mut allowed = self.usb_allowed();
        allowed.retain(|a| *a != id);
        let kept = self.save_usb(&allowed);
        Ok(json!({"usb": id, "kept": kept}))
    }

    fn save_usb(&self, allowed: &[UsbId]) -> bool {
        self.state
            .as_deref()
            .is_none_or(|path| save_json(&usb_path(path), &allowed).is_ok())
    }

    /// Opens the device at `port` when an allowed id matches it. Its ids are read here,
    /// as root, never taken from the caller; the node opened must be the device sysfs
    /// names, and the device must still be the same one after it is open (one unplugged
    /// and another plugged in meanwhile is refused).
    fn usb_open(&self, port: &str) -> Result<(Value, OwnedFd), Reply> {
        let read = || {
            usb::at(&self.sysfs, port)
                .zip(usb::device_numbers(&self.sysfs, port))
                .ok_or_else(|| {
                    Reply::invalid(format!(
                        "there's no USB device a VM can be given at port {port} (nothing, or a hub)"
                    ))
                })
        };
        let (device, (major, minor)) = read()?;
        if !self.usb_allowed().iter().any(|id| id.matches(&device)) {
            return Err(Reply::invalid(format!(
                "VMs may not be given the USB device {}:{} yet; an administrator allows it once (usb.allow)",
                device.vendor, device.product
            )));
        }
        let node = UsbNode {
            bus: device.bus,
            address: device.address,
            major,
            minor,
        };
        let fd = self
            .devices
            .open_usb(&node)
            .map_err(|e| Reply::failed(format!("can't open the USB device at port {port}: {e}")))?;
        match read() {
            Ok(again) if again == (device.clone(), (major, minor)) => {}
            _ => {
                return Err(Reply::failed(format!(
                    "the USB device at port {port} changed while it was opened; try again"
                )));
            }
        }
        Ok((
            json!({
                "port": port,
                "bus": device.bus,
                "address": device.address,
                "vendor": device.vendor,
                "product": device.product,
            }),
            fd,
        ))
    }

    fn macvtap_create(
        &self,
        peer: &Peer,
        name: &str,
        adapter: &str,
        mac: &str,
    ) -> Result<(Value, OwnedFd), Reply> {
        if !self.uplinks().iter().any(|a| a == adapter) {
            return Err(Reply::invalid(format!(
                "VMs may not be bridged onto {adapter} yet; an administrator allows it once (uplink.allow)"
            )));
        }
        if let Some(problem) = self.interfaces.uplink_problem(adapter) {
            return Err(Reply::invalid(problem));
        }
        // One left from the VM's last start is made afresh.
        match self.interfaces.kind(name) {
            None => {}
            Some(Kind::Macvtap { owner }) if owner == Some(peer.uid) || peer.uid == 0 => {
                self.run(Program::Ip, &["link", "del", "dev", name])?;
            }
            Some(_) => return Err(Reply::failed(format!("{name} already exists"))),
        }
        if self.owned_by(peer) >= MAX_TAPS_PER_USER {
            return Err(Reply::failed(format!(
                "you have {MAX_TAPS_PER_USER} vmcraft taps already"
            )));
        }
        self.run(
            Program::Ip,
            &[
                "link", "add", "link", adapter, "name", name, "address", mac, "type", "macvtap",
                "mode", "bridge",
            ],
        )?;
        let alias = owner_alias(peer.uid);
        self.finish(
            name,
            &[
                vec!["link", "set", "dev", name, "alias", alias.as_str()],
                vec!["link", "set", "dev", name, "up"],
            ],
        )?;
        let opened = self
            .interfaces
            .tap_device(name)
            .ok_or_else(|| "sysfs lists no device for it".to_owned())
            .and_then(|device| self.devices.open(&device).map_err(|e| e.to_string()));
        match opened {
            Ok(fd) => Ok((
                json!({"name": name, "owner": peer.uid, "adapter": adapter}),
                fd,
            )),
            Err(e) => {
                let _ = self.run(Program::Ip, &["link", "del", "dev", name]);
                Err(Reply::failed(format!("can't open {name}'s device: {e}")))
            }
        }
    }

    fn macvtap_delete(&self, peer: &Peer, name: &str) -> Outcome {
        match self.interfaces.kind(name) {
            Some(Kind::Macvtap { owner }) if owner == Some(peer.uid) || peer.uid == 0 => {}
            Some(Kind::Macvtap { .. }) => {
                return Err(Reply::Denied {
                    message: format!("{name} belongs to another user"),
                });
            }
            Some(_) => return Err(Reply::invalid(format!("{name} is not a macvtap"))),
            None => return Err(Reply::invalid(format!("{name} doesn't exist"))),
        }
        self.run(Program::Ip, &["link", "del", "dev", name])?;
        Ok(json!({"name": name}))
    }

    fn tap_delete(&self, peer: &Peer, name: &str) -> Outcome {
        match self.interfaces.kind(name) {
            Some(Kind::Tap { owner }) if owner == Some(peer.uid) || peer.uid == 0 => {}
            Some(Kind::Tap { .. }) => {
                return Err(Reply::Denied {
                    message: format!("{name} belongs to another user"),
                });
            }
            Some(_) => return Err(Reply::invalid(format!("{name} is not a tap"))),
            None => return Err(Reply::invalid(format!("{name} doesn't exist"))),
        }
        self.run(Program::Ip, &["link", "del", "dev", name])?;
        Ok(json!({"name": name}))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::system::tests::fake_sysfs;

    /// Records what would run, failing any step that contains `fail_on`.
    #[derive(Debug, Default, Clone)]
    pub(crate) struct Recorder {
        pub(crate) ran: Arc<Mutex<Vec<String>>>,
        pub(crate) fail_on: Option<&'static str>,
        pub(crate) output: String,
        /// What was given on standard input, in order.
        pub(crate) inputs: Arc<Mutex<Vec<String>>>,
    }

    impl Runner for Recorder {
        fn run(&self, program: Program, args: &[String]) -> Result<String, String> {
            let line = format!("{} {}", program.name(), args.join(" "));
            self.ran.lock().unwrap().push(line.clone());
            match self.fail_on {
                Some(text) if line.contains(text) => Err(format!("{line}: refused")),
                _ => Ok(self.output.clone()),
            }
        }

        fn run_input(
            &self,
            program: Program,
            args: &[String],
            input: &str,
        ) -> Result<String, String> {
            self.inputs.lock().unwrap().push(input.to_owned());
            self.run(program, args)
        }
    }

    /// Allows the actions listed.
    pub(crate) struct Allow(pub(crate) Vec<Action>);

    impl Authority for Allow {
        fn allows(&self, _peer: &Peer, action: Action) -> Result<bool, String> {
            Ok(self.0.contains(&action))
        }
    }

    pub(crate) const USER: Peer = Peer {
        pid: 4242,
        uid: 1000,
        start_time: 99,
    };

    fn service(recorder: &Recorder, allow: Vec<Action>) -> (tempfile::TempDir, Service) {
        let dir = tempfile::TempDir::new().unwrap();
        fake_sysfs(dir.path());
        let service = Service::new(
            Box::new(recorder.clone()),
            Box::new(Allow(allow)),
            dir.path(),
        );
        (dir, service)
    }

    fn ran(recorder: &Recorder) -> Vec<String> {
        recorder.ran.lock().unwrap().clone()
    }

    #[test]
    fn a_bridge_is_made_with_its_address_and_brought_up() {
        let recorder = Recorder::default();
        let (_dir, service) = service(&recorder, vec![Action::Configure]);
        let reply = service.handle(
            &USER,
            &Request::BridgeCreate {
                name: "vmcbr-new".into(),
                address: Some("10.9.0.1/24".into()),
            },
        );
        assert!(matches!(reply, Reply::Ok { .. }), "{reply:?}");
        assert_eq!(
            ran(&recorder),
            [
                "ip link add name vmcbr-new type bridge",
                "ip addr add 10.9.0.1/24 dev vmcbr-new",
                "ip link set dev vmcbr-new up",
            ]
        );
    }

    #[test]
    fn a_failed_step_removes_what_was_made() {
        let recorder = Recorder {
            fail_on: Some("master"),
            ..Recorder::default()
        };
        let (_dir, service) = service(&recorder, vec![Action::Attach]);
        let reply = service.handle(
            &USER,
            &Request::TapCreate {
                name: "vmct-new".into(),
                bridge: Some("vmcbr-lab".into()),
            },
        );
        assert!(matches!(reply, Reply::Failed { .. }), "{reply:?}");
        assert_eq!(
            ran(&recorder),
            [
                "ip tuntap add dev vmct-new mode tap user 1000",
                "ip link set dev vmct-new master vmcbr-lab",
                "ip link del dev vmct-new",
            ]
        );
    }

    #[test]
    fn taps_belong_to_the_caller_from_the_socket() {
        let recorder = Recorder::default();
        let (_dir, service) = service(&recorder, vec![Action::Attach]);
        assert!(matches!(
            service.handle(
                &USER,
                &Request::TapDelete {
                    name: "vmct-a".into()
                }
            ),
            Reply::Ok { .. }
        ));
        for (name, expected) in [("vmct-b", "another user"), ("vmct-c", "another user")] {
            match service.handle(&USER, &Request::TapDelete { name: name.into() }) {
                Reply::Denied { message } => assert!(message.contains(expected), "{message}"),
                other => panic!("{other:?}"),
            }
        }
        let root = Peer { uid: 0, ..USER };
        assert!(matches!(
            service.handle(
                &root,
                &Request::TapDelete {
                    name: "vmct-b".into()
                }
            ),
            Reply::Ok { .. }
        ));
        assert_eq!(
            ran(&recorder),
            ["ip link del dev vmct-a", "ip link del dev vmct-b"]
        );
    }

    #[test]
    fn only_vmcraft_interfaces_of_the_right_kind_are_touched() {
        let recorder = Recorder::default();
        let (_dir, service) = service(&recorder, Action::ALL.to_vec());
        let invalid = [
            Request::BridgeDelete {
                name: "eth0".into(),
            },
            Request::BridgeDelete {
                name: "vmct-a".into(),
            },
            Request::TapDelete {
                name: "vmcbr-lab".into(),
            },
            Request::TapDelete {
                name: "vmctun".into(),
            },
            Request::TapDelete {
                name: "vmct-gone".into(),
            },
            Request::TapCreate {
                name: "vmct-x".into(),
                bridge: Some("vmct-a".into()),
            },
            Request::TapCreate {
                name: "vmct-x".into(),
                bridge: Some("docker0".into()),
            },
            Request::BridgeCreate {
                name: "virbr0".into(),
                address: None,
            },
            Request::BridgeCreate {
                name: "vmcbr-x".into(),
                address: Some("1.2.3.4/24".into()),
            },
        ];
        for request in invalid {
            let reply = service.handle(&USER, &request);
            assert!(
                matches!(reply, Reply::Invalid { .. }),
                "{request:?}: {reply:?}"
            );
        }
        for request in [
            Request::BridgeCreate {
                name: "vmcbr-lab".into(),
                address: None,
            },
            Request::TapCreate {
                name: "vmct-a".into(),
                bridge: None,
            },
        ] {
            assert!(matches!(
                service.handle(&USER, &request),
                Reply::Failed { .. }
            ));
        }
        assert!(ran(&recorder).is_empty(), "nothing ran");
    }

    #[test]
    fn polkit_decides_and_is_not_asked_about_bad_requests() {
        struct Counting(Arc<Mutex<Vec<Action>>>);
        impl Authority for Counting {
            fn allows(&self, _: &Peer, action: Action) -> Result<bool, String> {
                self.0.lock().unwrap().push(action);
                Ok(action == Action::Attach)
            }
        }
        let asked = Arc::new(Mutex::new(Vec::new()));
        let dir = tempfile::TempDir::new().unwrap();
        fake_sysfs(dir.path());
        let recorder = Recorder::default();
        let service = Service::new(
            Box::new(recorder.clone()),
            Box::new(Counting(Arc::clone(&asked))),
            dir.path(),
        );
        assert!(matches!(
            service.handle(&USER, &Request::Hello),
            Reply::Ok { .. }
        ));
        assert!(matches!(
            service.handle(&USER, &Request::List),
            Reply::Ok { .. }
        ));
        assert!(matches!(
            service.handle(
                &USER,
                &Request::NatEnable {
                    name: "vmcbr-lab".into()
                }
            ),
            Reply::Denied { .. }
        ));
        assert!(matches!(
            service.handle(
                &USER,
                &Request::TapDelete {
                    name: "eth0".into()
                }
            ),
            Reply::Invalid { .. }
        ));
        assert_eq!(*asked.lock().unwrap(), [Action::Configure]);
        assert!(ran(&recorder).is_empty());
    }

    #[test]
    fn an_authority_that_fails_means_no() {
        struct Broken;
        impl Authority for Broken {
            fn allows(&self, _: &Peer, _: Action) -> Result<bool, String> {
                Err("no system bus".into())
            }
        }
        let service = Service::new(
            Box::new(Recorder::default()),
            Box::new(Broken),
            "/nonexistent",
        );
        match service.handle(
            &USER,
            &Request::NatDisable {
                name: "vmcb-x".into(),
            },
        ) {
            Reply::Denied { message } => assert!(message.contains("no system bus")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn nat_loads_the_whole_table_and_turns_forwarding_on() {
        let recorder = Recorder::default();
        let (dir, service) = service(&recorder, vec![Action::Configure, Action::Attach]);
        let state = dir.path().join("bridges.json");
        let service = service.with_state(&state);
        let create = |name: &str, address: Option<&str>| {
            service.handle(
                &USER,
                &Request::BridgeCreate {
                    name: name.into(),
                    address: address.map(Into::into),
                },
            )
        };
        assert!(matches!(
            create("vmcb-n", Some("10.8.0.1/24")),
            Reply::Ok { .. }
        ));
        assert!(matches!(
            create("vmcb-h", Some("10.9.0.1/24")),
            Reply::Ok { .. }
        ));
        assert!(matches!(create("vmcb-bare", None), Reply::Ok { .. }));
        // Host-only bridges alone never need nft.
        assert!(!ran(&recorder).iter().any(|line| line.starts_with("nft")));
        recorder.ran.lock().unwrap().clear();

        let enable = |name: &str| service.handle(&USER, &Request::NatEnable { name: name.into() });
        let Reply::Ok { result } = enable("vmcb-n") else {
            panic!()
        };
        assert_eq!(result["nat"], true);
        assert_eq!(result["blocked_by"], json!([]));
        assert_eq!(
            ran(&recorder),
            [
                "sysctl -w net.ipv4.ip_forward=1",
                "nft -f -",
                "nft -j list chains",
            ]
        );
        let Reply::Ok { result: status } = service.handle(&USER, &Request::NatStatus) else {
            panic!()
        };
        assert_eq!(status, json!({"blocked_by": []}));
        let table = recorder.inputs.lock().unwrap().last().cloned().unwrap();
        assert!(table.contains("ip saddr 10.8.0.0/24 oifname != \"vmcb-n\" masquerade"));
        assert!(table.contains("iifname \"vmcb-h\" drop"), "{table}");
        assert!(
            std::fs::read_to_string(&state)
                .unwrap()
                .contains("\"nat\": true")
        );
        let Reply::Ok { result } = service.handle(&USER, &Request::List) else {
            panic!()
        };
        let listed = result["interfaces"].as_array().unwrap();
        assert!(
            !listed.iter().any(|i| i["name"] == "vmcb-n"),
            "not in the fake sysfs"
        );

        // A bridge without an address, or one vmcraft didn't make, can't have NAT.
        for name in ["vmcb-bare", "vmcbr-lab"] {
            assert!(matches!(enable(name), Reply::Invalid { .. }), "{name}");
        }

        // Deleting the NAT bridge's neighbour reloads the table without it.
        recorder.ran.lock().unwrap().clear();
        service.handle(
            &USER,
            &Request::BridgeDelete {
                name: "vmcb-h".into(),
            },
        );
        let table = recorder.inputs.lock().unwrap().last().cloned().unwrap();
        assert!(!table.contains("vmcb-h"));

        // Turning the last NAT off removes the table; forwarding is left alone.
        recorder.ran.lock().unwrap().clear();
        service.handle(
            &USER,
            &Request::NatDisable {
                name: "vmcb-n".into(),
            },
        );
        assert_eq!(ran(&recorder), ["nft -f -"]);
        let table = recorder.inputs.lock().unwrap().last().cloned().unwrap();
        assert_eq!(table, "table inet vmcraft\ndelete table inet vmcraft\n");
        assert!(!std::fs::read_to_string(&state).unwrap().contains("nat"));
    }

    #[test]
    fn a_table_that_fails_to_load_leaves_nat_off() {
        let recorder = Recorder {
            fail_on: Some("nft -f"),
            ..Recorder::default()
        };
        let (dir, service) = service(&recorder, vec![Action::Configure]);
        let service = service.with_state(dir.path().join("bridges.json"));
        service.handle(
            &USER,
            &Request::BridgeCreate {
                name: "vmcb-n".into(),
                address: Some("10.8.0.1/24".into()),
            },
        );
        assert!(matches!(
            service.handle(
                &USER,
                &Request::NatEnable {
                    name: "vmcb-n".into()
                }
            ),
            Reply::Failed { .. }
        ));
        // Restoring finds no NAT bridge, so it doesn't try the table again.
        recorder.ran.lock().unwrap().clear();
        let _ = service.restore();
        assert!(!ran(&recorder).iter().any(|line| line.starts_with("nft")));
    }

    #[test]
    fn nat_comes_back_after_a_restart() {
        let recorder = Recorder::default();
        let (dir, service) = service(&recorder, vec![]);
        let state = dir.path().join("bridges.json");
        std::fs::write(
            &state,
            r#"[{"name": "vmcb-n", "address": "10.8.0.1/24", "nat": true}]"#,
        )
        .unwrap();
        let service = service.with_state(&state);
        assert!(service.restore().is_empty());
        assert_eq!(
            ran(&recorder),
            [
                "ip link add name vmcb-n type bridge",
                "ip addr add 10.8.0.1/24 dev vmcb-n",
                "ip link set dev vmcb-n up",
                "sysctl -w net.ipv4.ip_forward=1",
                "nft -f -",
                "nft -j list chains",
            ]
        );
    }

    #[test]
    fn listing_shows_our_interfaces_and_owners() {
        let (_dir, service) = service(&Recorder::default(), vec![]);
        let Reply::Ok { result } = service.handle(&USER, &Request::List) else {
            panic!()
        };
        assert_eq!(
            result["interfaces"][0],
            json!({"name": "vmcbr-lab", "kind": "bridge", "nat": false})
        );
        assert_eq!(
            result["interfaces"][1],
            json!({"name": "vmct-a", "kind": "tap", "owner": 1000})
        );
        assert_eq!(result["interfaces"].as_array().unwrap().len(), 6);
        assert_eq!(
            result["interfaces"][5],
            json!({"name": "vmcv-m", "kind": "macvtap", "owner": 1000})
        );
        assert_eq!(result["uplinks"], json!([]));
    }

    #[test]
    fn bridges_are_kept_and_made_again_after_a_restart() {
        let recorder = Recorder::default();
        let (dir, service) = service(&recorder, vec![Action::Configure]);
        let state = dir.path().join("state").join("bridges.json");
        let service = service.with_state(&state);
        let reply = service.handle(
            &USER,
            &Request::BridgeCreate {
                name: "vmcb-new".into(),
                address: Some("10.9.0.1/24".into()),
            },
        );
        let Reply::Ok { result } = reply else {
            panic!("{reply:?}")
        };
        assert_eq!(result["kept"], true);
        assert_eq!(
            serde_json::from_str::<Value>(&std::fs::read_to_string(&state).unwrap()).unwrap(),
            json!([{"name": "vmcb-new", "address": "10.9.0.1/24"}])
        );

        // After a reboot the bridge is gone (the fake sysfs never had it): the helper
        // makes it again when it starts.
        recorder.ran.lock().unwrap().clear();
        assert!(service.restore().is_empty());
        assert_eq!(
            ran(&recorder),
            [
                "ip link add name vmcb-new type bridge",
                "ip addr add 10.9.0.1/24 dev vmcb-new",
                "ip link set dev vmcb-new up",
            ]
        );
        // Deleting it while it is still missing only forgets it.
        recorder.ran.lock().unwrap().clear();
        let reply = service.handle(
            &USER,
            &Request::BridgeDelete {
                name: "vmcb-new".into(),
            },
        );
        assert!(matches!(reply, Reply::Ok { .. }), "{reply:?}");
        assert!(ran(&recorder).is_empty());
        assert!(service.restore().is_empty());
        assert!(ran(&recorder).is_empty(), "nothing left to make");
    }

    #[test]
    fn a_damaged_or_hostile_bridge_list_is_ignored() {
        let recorder = Recorder::default();
        let (dir, _) = service(&recorder, vec![]);
        let state = dir.path().join("bridges.json");
        for text in [
            "not json".to_owned(),
            r#"[{"name": "eth0"}, {"name": "vmcb-x", "address": "8.8.8.8/24"}, {"name": "vmcb-y", "extra": 1}]"#.to_owned(),
            format!("[{}]", vec![r#"{"name":"vmcb-z"}"#; 20_000].join(",")),
        ] {
            std::fs::write(&state, text).unwrap();
            let service = Service::new(
                Box::new(recorder.clone()),
                Box::new(Allow(vec![])),
                dir.path(),
            )
            .with_state(&state);
            assert!(service.restore().is_empty());
        }
        assert!(ran(&recorder).is_empty());
    }

    /// A USB device at `port` under the fake sysfs at `dir`.
    fn usb_device(dir: &Path, port: &str, ids: (&str, &str), serial: Option<&str>, class: &str) {
        let folder = dir.join("bus/usb/devices").join(port);
        std::fs::create_dir_all(&folder).unwrap();
        let bus = port.split('-').next().unwrap();
        for (file, value) in [
            ("busnum", bus),
            ("devnum", "7"),
            ("idVendor", ids.0),
            ("idProduct", ids.1),
            ("bDeviceClass", class),
            ("speed", "480"),
            ("dev", "189:6"),
        ] {
            std::fs::write(folder.join(file), format!("{value}\n")).unwrap();
        }
        if let Some(serial) = serial {
            std::fs::write(folder.join("serial"), serial).unwrap();
        }
    }

    fn usb_id(vendor: &str, product: &str, serial: Option<&str>) -> UsbId {
        UsbId {
            vendor: vendor.into(),
            product: product.into(),
            serial: serial.map(str::to_owned),
        }
    }

    #[test]
    fn usb_devices_need_to_be_allowed_and_come_with_their_device() {
        let recorder = Recorder::default();
        let (dir, service) = service(&recorder, Action::ALL.to_vec());
        usb_device(dir.path(), "1-2", ("abcd", "1234"), Some("SN1"), "00");
        usb_device(dir.path(), "1-3", ("05e3", "0610"), None, "09");
        let node = dir.path().join("device");
        std::fs::write(&node, "").unwrap();
        let state = dir.path().join("state").join("bridges.json");
        let service = service
            .with_state(&state)
            .with_devices(Box::new(crate::system::tests::FileDevices(node)));
        let open =
            |port: &str| service.handle_with_device(&USER, &Request::UsbOpen { port: port.into() });

        let (reply, device) = open("1-2");
        assert!(
            matches!(&reply, Reply::Invalid { message } if message.contains("usb.allow")),
            "not allowed yet: {reply:?}"
        );
        assert!(device.is_none());

        // Another device's serial number allows nothing here.
        let allow = |id: UsbId| service.handle(&USER, &Request::UsbAllow(id));
        assert!(matches!(
            allow(usb_id("abcd", "1234", Some("SN2"))),
            Reply::Ok { .. }
        ));
        assert!(open("1-2").1.is_none());

        let reply = allow(usb_id("ABCD", "1234", None));
        assert!(matches!(reply, Reply::Ok { .. }), "{reply:?}");
        let (reply, device) = open("1-2");
        let Reply::Ok { result } = reply else {
            panic!("{reply:?}")
        };
        assert!(device.is_some());
        assert_eq!(
            result,
            json!({"port": "1-2", "bus": 1, "address": 7, "vendor": "abcd", "product": "1234"})
        );
        assert_eq!(
            serde_json::from_str::<Value>(
                &std::fs::read_to_string(state.with_file_name("usb.json")).unwrap()
            )
            .unwrap(),
            json!([
                {"vendor": "abcd", "product": "1234", "serial": "SN2"},
                {"vendor": "abcd", "product": "1234"},
            ])
        );
        let Reply::Ok { result } = service.handle(&USER, &Request::List) else {
            panic!()
        };
        assert_eq!(result["usb"].as_array().unwrap().len(), 2);

        // A hub, an empty port and names that aren't ports.
        for port in ["1-3", "1-9"] {
            assert!(matches!(open(port).0, Reply::Invalid { .. }), "{port}");
        }
        for port in ["../1-2", "1-2/dev", "usb1", ""] {
            let (reply, device) = open(port);
            assert!(matches!(reply, Reply::Invalid { .. }), "{port}");
            assert!(device.is_none());
        }
        for bad in [
            usb_id("abc", "1234", None),
            usb_id("abcd", "12345", None),
            usb_id("abcd", "1234", Some("has space")),
            usb_id("abcd", "1234", Some("")),
        ] {
            assert!(
                matches!(allow(bad.clone()), Reply::Invalid { .. }),
                "{bad:?}"
            );
        }

        // Forgetting: the device isn't given any more, and the list is kept so.
        for id in [
            usb_id("abcd", "1234", None),
            usb_id("abcd", "1234", Some("SN2")),
        ] {
            assert!(matches!(
                service.handle(&USER, &Request::UsbForget(id)),
                Reply::Ok { .. }
            ));
        }
        assert!(open("1-2").1.is_none());
        let again = Service::new(
            Box::new(recorder.clone()),
            Box::new(Allow(Action::ALL.to_vec())),
            dir.path(),
        )
        .with_state(&state);
        assert!(again.usb_allowed().is_empty());
        assert!(ran(&recorder).is_empty(), "nothing is run for USB");
    }

    #[test]
    fn usb_needs_its_own_permissions() {
        let recorder = Recorder::default();
        let (dir, service) = service(&recorder, vec![Action::Attach, Action::Configure]);
        usb_device(dir.path(), "1-2", ("abcd", "1234"), None, "00");
        let reply = service.handle(&USER, &Request::UsbAllow(usb_id("abcd", "1234", None)));
        assert!(matches!(&reply, Reply::Denied { message } if message.contains("usb.configure")));
        let reply = service.handle(&USER, &Request::UsbOpen { port: "1-2".into() });
        assert!(matches!(&reply, Reply::Denied { message } if message.contains("usb.attach")));
        assert!(service.usb_allowed().is_empty());
    }

    /// Plugs another device in at the port while the node is opened.
    struct Replugged(PathBuf, PathBuf);

    impl Devices for Replugged {
        fn open(&self, _: &crate::system::TapDevice) -> std::io::Result<OwnedFd> {
            Err(std::io::Error::other("not a macvtap test"))
        }

        fn open_usb(&self, _: &UsbNode) -> std::io::Result<OwnedFd> {
            std::fs::write(self.1.join("devnum"), "8\n")?;
            std::fs::File::open(&self.0).map(OwnedFd::from)
        }
    }

    #[test]
    fn a_usb_device_replugged_while_opened_is_refused() {
        let recorder = Recorder::default();
        let (dir, service) = service(&recorder, Action::ALL.to_vec());
        usb_device(dir.path(), "2-1", ("abcd", "1234"), None, "00");
        let node = dir.path().join("device");
        std::fs::write(&node, "").unwrap();
        let service = service.with_devices(Box::new(Replugged(
            node,
            dir.path().join("bus/usb/devices/2-1"),
        )));
        service.handle(&USER, &Request::UsbAllow(usb_id("abcd", "1234", None)));
        let (reply, device) =
            service.handle_with_device(&USER, &Request::UsbOpen { port: "2-1".into() });
        assert!(
            matches!(&reply, Reply::Failed { message } if message.contains("changed")),
            "{reply:?}"
        );
        assert!(device.is_none());
    }

    #[test]
    fn saved_usb_ids_are_checked_when_read() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("usb.json");
        std::fs::write(
            &path,
            r#"[{"vendor": "ABCD", "product": "1234"}, {"vendor": "zz", "product": "1234"},
                {"vendor": "abcd", "product": "1234", "serial": "a b"}]"#,
        )
        .unwrap();
        assert_eq!(load_usb(&path), [usb_id("abcd", "1234", None)]);
        std::fs::write(
            &path,
            r#"[{"vendor": "abcd", "product": "1234", "user": 0}]"#,
        )
        .unwrap();
        assert!(load_usb(&path).is_empty(), "unknown fields");
    }

    #[test]
    fn macvtaps_need_an_allowed_adapter_and_come_with_their_device() {
        let recorder = Recorder::default();
        let (dir, service) = service(&recorder, Action::ALL.to_vec());
        let device = dir.path().join("device");
        std::fs::write(&device, "").unwrap();
        let state = dir.path().join("state").join("bridges.json");
        let service = service
            .with_state(&state)
            .with_devices(Box::new(crate::system::tests::FileDevices(device)));
        let create = |peer: &Peer, adapter: &str| {
            service.handle_with_device(
                peer,
                &Request::MacvtapCreate {
                    name: "vmcv-m".into(),
                    adapter: adapter.into(),
                    mac: "52:54:00:12:34:56".into(),
                },
            )
        };
        let (reply, device) = create(&USER, "eth0");
        assert!(
            matches!(reply, Reply::Invalid { .. }),
            "not allowed yet: {reply:?}"
        );
        assert!(device.is_none());

        let allow = |adapter: &str| {
            service.handle(
                &USER,
                &Request::UplinkAllow {
                    adapter: adapter.into(),
                },
            )
        };
        assert!(matches!(allow("eth0"), Reply::Ok { .. }));
        assert!(matches!(allow("eth9"), Reply::Invalid { .. }), "missing");
        assert!(matches!(allow("vmcv-m"), Reply::Invalid { .. }), "ours");
        assert_eq!(
            std::fs::read_to_string(state.with_file_name("uplinks.json")).unwrap(),
            "[\n  \"eth0\"\n]"
        );

        let (reply, device) = create(&USER, "eth0");
        assert!(matches!(reply, Reply::Ok { .. }), "{reply:?}");
        assert!(device.is_some());
        assert_eq!(
            ran(&recorder),
            [
                "ip link del dev vmcv-m",
                "ip link add link eth0 name vmcv-m address 52:54:00:12:34:56 type macvtap mode bridge",
                "ip link set dev vmcv-m alias vmcraft uid=1000",
                "ip link set dev vmcv-m up",
            ]
        );

        // Another user's macvtap is neither replaced nor deleted.
        recorder.ran.lock().unwrap().clear();
        let other = Peer { uid: 1001, ..USER };
        let (reply, device) = create(&other, "eth0");
        assert!(matches!(reply, Reply::Failed { .. }), "{reply:?}");
        assert!(device.is_none());
        assert!(matches!(
            service.handle(
                &other,
                &Request::MacvtapDelete {
                    name: "vmcv-m".into()
                }
            ),
            Reply::Denied { .. }
        ));
        assert!(ran(&recorder).is_empty());

        // Forgetting the adapter stops new macvtaps on it; it is kept across restarts.
        assert!(matches!(
            service.handle(
                &USER,
                &Request::UplinkForget {
                    adapter: "eth0".into()
                }
            ),
            Reply::Ok { .. }
        ));
        assert!(matches!(create(&USER, "eth0").0, Reply::Invalid { .. }));
    }

    #[test]
    fn a_device_that_cant_be_opened_removes_the_macvtap() {
        let recorder = Recorder::default();
        let (dir, service) = service(&recorder, Action::ALL.to_vec());
        let service = service.with_devices(Box::new(crate::system::tests::FileDevices(
            dir.path().join("missing"),
        )));
        service.handle(
            &USER,
            &Request::UplinkAllow {
                adapter: "eth0".into(),
            },
        );
        let (reply, device) = service.handle_with_device(
            &USER,
            &Request::MacvtapCreate {
                name: "vmcv-m".into(),
                adapter: "eth0".into(),
                mac: "52:54:00:12:34:56".into(),
            },
        );
        assert!(matches!(reply, Reply::Failed { .. }), "{reply:?}");
        assert!(device.is_none());
        assert_eq!(ran(&recorder).last().unwrap(), "ip link del dev vmcv-m");
    }

    #[test]
    fn bad_macvtap_requests_are_refused_before_polkit() {
        let (_dir, service) = service(&Recorder::default(), vec![]);
        for request in [
            Request::MacvtapCreate {
                name: "eth0".into(),
                adapter: "eth0".into(),
                mac: "52:54:00:12:34:56".into(),
            },
            Request::MacvtapCreate {
                name: "vmcv-x".into(),
                adapter: "vmcb-x".into(),
                mac: "52:54:00:12:34:56".into(),
            },
            Request::MacvtapCreate {
                name: "vmcv-x".into(),
                adapter: "eth0".into(),
                mac: "ff:ff:ff:ff:ff:ff".into(),
            },
            Request::UplinkAllow {
                adapter: "../x".into(),
            },
        ] {
            assert!(
                matches!(service.handle(&USER, &request), Reply::Invalid { .. }),
                "{request:?}"
            );
        }
    }

    #[test]
    fn action_ids_carry_the_app_id() {
        assert_eq!(Action::Attach.id(), format!("{APP_ID}.network.attach"));
    }
}
