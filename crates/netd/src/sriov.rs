//! SR-IOV network adapters for VMs (M8.8): a virtual function of a host adapter, given
//! to a VM whole, so its packets bypass the host's network stack.
//!
//! An administrator turns on an adapter's virtual functions (`sriov.enable`), only on
//! an adapter already allowed for bridged networks; the helper turns them on again
//! after a reboot. Then a VM starting takes a free one without a password
//! (`sriov.open`): the helper sets the VM adapter's MAC address on it, binds it to the
//! `vfio-pci` driver, gives the caller its IOMMU group's device (`/dev/vfio/<group>`),
//! and raises the caller's locked-memory limit to the VM's memory, which VFIO pins.
//! QEMU, started by the caller, inherits that limit and opens the device. When the VM
//! stops (`sriov.release`), or the helper finds the group open by no process any more
//! (a VFIO group opens only once at a time, so the helper tries opening it; it stays
//! readable by group root for that), the function goes back to its host driver and the
//! device back to root.
//!
//! A function is free when no VM holds it, no other driver of VMs has it (`vfio-pci`
//! already), it isn't up on the host, and it is alone in its IOMMU group, so a VM is
//! never given more than the one device. The helper loads no kernel module: without the
//! `vfio-pci` driver it says how to load it.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::names::parse_mac;
use crate::proto::Reply;
use crate::resctrl::check_vm;
use crate::system::{Program, Runner};

/// Virtual functions held at once.
const MAX_HELD: usize = 256;
/// Adapters whose virtual functions are kept on.
const MAX_ENABLED: usize = 16;
/// How long a function stays held before its VM's QEMU must have opened it.
pub const GRACE_SECONDS: u64 = 120;
/// The largest file read.
const MAX_FILE: u64 = 64 * 1024;
/// The most locked memory a caller is given, in MiB (16 TiB).
const MAX_MEMLOCK_MIB: u64 = 16 << 20;
/// The kernel's driver for devices given to VMs.
pub const VFIO_DRIVER: &str = "vfio-pci";

/// What the helper changes in the kernel, so tests can stand in for it.
pub trait Kernel: Send {
    /// Writes `value` to a sysfs file.
    fn write(&self, path: &Path, value: &str) -> std::io::Result<()>;
    /// Gives a group's device to user `uid` (mode 0660, group root, so the helper can
    /// still try opening it), or back to root (`0`, mode 0600).
    fn give(&self, path: &Path, uid: u32) -> std::io::Result<()>;
    /// Whether some process has a group's device open: it opens only once at a time.
    fn in_use(&self, path: &Path) -> bool;
    /// Raises process `pid`'s locked-memory limit to at least `bytes`.
    fn raise_memlock(&self, pid: u32, bytes: u64) -> Result<(), String>;
    /// Seconds since the Unix epoch.
    fn now(&self) -> u64;
}

/// The real kernel.
#[derive(Debug, Default)]
pub struct RealKernel;

impl Kernel for RealKernel {
    fn write(&self, path: &Path, value: &str) -> std::io::Result<()> {
        // sysfs files exist already: never create one.
        let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
        std::io::Write::write_all(&mut file, value.as_bytes())
    }

    fn give(&self, path: &Path, uid: u32) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
        // Root's first, so its mode is changed by its owner (no CAP_FOWNER).
        std::os::unix::fs::chown(path, Some(0), Some(0))?;
        let mode = if uid == 0 { 0o600 } else { 0o660 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
        if uid != 0 {
            std::os::unix::fs::chown(path, Some(uid), Some(0))?;
        }
        Ok(())
    }

    fn in_use(&self, path: &Path) -> bool {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
        {
            Ok(_) => false,
            Err(e) => e.raw_os_error() == Some(rustix::io::Errno::BUSY.raw_os_error()),
        }
    }

    fn raise_memlock(&self, pid: u32, bytes: u64) -> Result<(), String> {
        let limits = read(&PathBuf::from(format!("/proc/{pid}/limits")))
            .ok_or_else(|| format!("no process {pid}"))?;
        let (soft, hard) = memlock_limits(&limits).ok_or("its limits can't be read")?;
        let raise = |limit: Option<u64>| limit.map(|l| l.max(bytes));
        let (new_soft, new_hard) = (raise(soft), raise(hard));
        if (new_soft, new_hard) == (soft, hard) {
            return Ok(());
        }
        let pid = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .ok_or_else(|| format!("no process {pid}"))?;
        rustix::process::prlimit(
            Some(pid),
            rustix::process::Resource::Memlock,
            rustix::process::Rlimit {
                current: new_soft,
                maximum: new_hard,
            },
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    fn now(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
}

/// The soft and hard locked-memory limits in `/proc/<pid>/limits`, `None` for
/// unlimited.
pub fn memlock_limits(limits: &str) -> Option<(Option<u64>, Option<u64>)> {
    let line = limits
        .lines()
        .find_map(|line| line.strip_prefix("Max locked memory"))?;
    let mut words = line.split_whitespace();
    let limit = |word: Option<&str>| match word? {
        "unlimited" => Some(None),
        number => number.parse().ok().map(Some),
    };
    Some((limit(words.next())?, limit(words.next())?))
}

/// One virtual function a VM holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Held {
    pub vm: String,
    /// The VM's adapter.
    pub nic: String,
    pub uid: u32,
    /// The host adapter it is a function of.
    pub adapter: String,
    /// Its number on that adapter (`virtfn<n>`).
    pub vf: u32,
    /// Its PCI address (`0000:03:10.2`).
    pub address: String,
    pub group: u32,
    /// When it was taken (seconds since the epoch).
    pub since: u64,
}

/// An adapter whose virtual functions an administrator turned on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enabled {
    pub adapter: String,
    pub count: u32,
}

/// What is kept across the helper's restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    #[serde(default)]
    pub enabled: Vec<Enabled>,
    #[serde(default)]
    pub held: Vec<Held>,
}

/// What a starting VM asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open<'a> {
    pub vm: &'a str,
    pub nic: &'a str,
    pub adapter: &'a str,
    pub mac: &'a str,
    /// The VM's memory and a margin, which VFIO pins.
    pub memlock_mib: u64,
}

/// Who asks: the user, and the process whose limit is raised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    pub uid: u32,
    pub pid: u32,
}

pub struct SrIov {
    sysfs: PathBuf,
    dev: PathBuf,
    /// Who owns a group's device when no VM has it (root).
    owner: u32,
    state: Option<PathBuf>,
    saved: Saved,
    kernel: Box<dyn Kernel>,
}

impl std::fmt::Debug for SrIov {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SrIov")
            .field("sysfs", &self.sysfs)
            .field("saved", &self.saved)
            .finish_non_exhaustive()
    }
}

type Outcome = Result<Value, Reply>;

/// A VM adapter's id as the spec has it: letters, digits, `-` and `_`, 1 to 32.
pub fn check_nic(nic: &str) -> Result<(), Reply> {
    let ok = (1..=32).contains(&nic.len())
        && nic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(Reply::invalid("not a network adapter id"))
    }
}

/// A PCI address as sysfs names devices: `0000:03:10.2`.
pub fn is_pci_address(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 12
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b':',
            10 => *b == b'.',
            11 => (b'0'..=b'7').contains(b),
            _ => b.is_ascii_hexdigit() && !b.is_ascii_uppercase(),
        })
}

impl SrIov {
    /// Reads the host under `sysfs` (`/sys`) and devices under `dev` (`/dev`); keeps
    /// its record at `state`.
    pub fn new(
        sysfs: PathBuf,
        dev: PathBuf,
        state: Option<PathBuf>,
        kernel: Box<dyn Kernel>,
    ) -> Self {
        let mut saved: Saved = state.as_deref().map(load).unwrap_or_default();
        saved.held.truncate(MAX_HELD);
        saved.enabled.truncate(MAX_ENABLED);
        Self {
            sysfs,
            dev,
            owner: 0,
            state,
            saved,
            kernel,
        }
    }

    /// Gives groups' devices back to `uid` instead of root (tests).
    pub fn with_owner(mut self, uid: u32) -> Self {
        self.owner = uid;
        self
    }

    fn save(&self) -> bool {
        self.state
            .as_deref()
            .is_none_or(|path| crate::service::save_json(path, &self.saved).is_ok())
    }

    /// At the helper's start: functions whose VMs ended meanwhile go back to the host,
    /// and adapters' virtual functions are turned on again after a reboot.
    pub fn restore_at_start(&mut self, runner: &dyn Runner) {
        let held = std::mem::take(&mut self.saved.held);
        for function in held {
            if self.group_open(&function) {
                self.saved.held.push(function);
            } else {
                self.give_back(runner, &function);
            }
        }
        for enabled in self.saved.enabled.clone() {
            let device = self.adapter_device(&enabled.adapter);
            if read_number(&device.join("sriov_numvfs")) == Some(0) && enabled.count > 0 {
                let turned_on = self
                    .kernel
                    .write(&device.join("sriov_numvfs"), &enabled.count.to_string());
                if let Err(e) = turned_on {
                    eprintln!(
                        "couldn't turn on {}'s virtual functions again: {e}",
                        enabled.adapter
                    );
                }
            }
        }
        self.save();
    }

    fn adapter_device(&self, adapter: &str) -> PathBuf {
        self.sysfs.join("class/net").join(adapter).join("device")
    }

    fn pci_device(&self, address: &str) -> PathBuf {
        self.sysfs.join("bus/pci/devices").join(address)
    }

    /// The adapter's virtual functions: their numbers and PCI addresses.
    fn functions(&self, adapter: &str) -> Vec<(u32, String)> {
        let Ok(entries) = std::fs::read_dir(self.adapter_device(adapter)) else {
            return Vec::new();
        };
        let mut functions: Vec<(u32, String)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let vf = name.strip_prefix("virtfn")?.parse().ok()?;
                let target = std::fs::read_link(entry.path()).ok()?;
                let address = target.file_name()?.to_str()?.to_owned();
                is_pci_address(&address).then_some((vf, address))
            })
            .collect();
        functions.sort_unstable();
        functions.truncate(4096);
        functions
    }

    /// The driver a PCI device is bound to.
    fn driver(&self, address: &str) -> Option<String> {
        let target = std::fs::read_link(self.pci_device(address).join("driver")).ok()?;
        Some(target.file_name()?.to_str()?.to_owned())
    }

    fn group_of(&self, address: &str) -> Option<u32> {
        let target = std::fs::read_link(self.pci_device(address).join("iommu_group")).ok()?;
        target.file_name()?.to_str()?.parse().ok()
    }

    /// Whether `address` is the only device of IOMMU group `group`.
    fn alone_in(&self, group: u32, address: &str) -> bool {
        let folder = self
            .sysfs
            .join("kernel/iommu_groups")
            .join(group.to_string())
            .join("devices");
        let Ok(entries) = std::fs::read_dir(folder) else {
            return false;
        };
        let names: Vec<String> = entries
            .filter_map(Result::ok)
            .take(64)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names == [address]
    }

    /// Whether one of the device's network interfaces is up on the host.
    fn up_on_host(&self, address: &str) -> bool {
        let Ok(entries) = std::fs::read_dir(self.pci_device(address).join("net")) else {
            return false;
        };
        entries.filter_map(Result::ok).take(16).any(|entry| {
            read(&entry.path().join("flags"))
                .and_then(|flags| {
                    u64::from_str_radix(flags.trim().trim_start_matches("0x"), 16).ok()
                })
                .is_some_and(|flags| flags & 1 == 1)
        })
    }

    fn group_device(&self, group: u32) -> PathBuf {
        self.dev.join("vfio").join(group.to_string())
    }

    /// Whether a process (the VM's QEMU) has its group's device open.
    fn group_open(&self, held: &Held) -> bool {
        self.kernel.in_use(&self.group_device(held.group))
    }

    /// The adapters allowed for bridging that have virtual functions, with what is on,
    /// free and held.
    pub fn status(&self, uplinks: &[String]) -> Value {
        let adapters: Vec<Value> = uplinks
            .iter()
            .filter_map(|adapter| {
                let device = self.adapter_device(adapter);
                let total = read_number(&device.join("sriov_totalvfs")).filter(|t| *t > 0)?;
                let functions = self.functions(adapter);
                let held: Vec<Value> = self
                    .saved
                    .held
                    .iter()
                    .filter(|h| h.adapter == *adapter)
                    .map(|h| json!({"vm": h.vm, "nic": h.nic, "vf": h.vf, "address": h.address}))
                    .collect();
                let free = functions
                    .iter()
                    .filter(|(_, address)| self.free(address).is_some())
                    .count();
                Some(json!({
                    "adapter": adapter,
                    "total": total,
                    "enabled": read_number(&device.join("sriov_numvfs")).unwrap_or(0),
                    "free": free,
                    "held": held,
                }))
            })
            .collect();
        json!({
            "adapters": adapters,
            "vfio": self.vfio_loaded(),
        })
    }

    fn vfio_loaded(&self) -> bool {
        self.sysfs
            .join("bus/pci/drivers")
            .join(VFIO_DRIVER)
            .is_dir()
    }

    /// The function's IOMMU group when a VM may be given it.
    fn free(&self, address: &str) -> Option<u32> {
        if self.saved.held.iter().any(|h| h.address == address)
            || self.driver(address).as_deref() == Some(VFIO_DRIVER)
            || self.up_on_host(address)
        {
            return None;
        }
        let group = self.group_of(address)?;
        self.alone_in(group, address).then_some(group)
    }

    /// Turns on `count` virtual functions of `adapter` (0: off), kept across reboots.
    pub fn enable(&mut self, uplinks: &[String], adapter: &str, count: u32) -> Outcome {
        if !uplinks.iter().any(|a| a == adapter) {
            return Err(Reply::invalid(format!(
                "VMs may not be bridged onto {adapter} yet; an administrator allows it first (uplink.allow)"
            )));
        }
        let device = self.adapter_device(adapter);
        let total = read_number(&device.join("sriov_totalvfs")).unwrap_or(0);
        if total == 0 {
            return Err(Reply::invalid(format!(
                "{adapter} has no SR-IOV virtual functions"
            )));
        }
        if u64::from(count) > total {
            return Err(Reply::invalid(format!(
                "{adapter} has {total} virtual functions at most"
            )));
        }
        if self.saved.held.iter().any(|h| h.adapter == adapter) {
            return Err(Reply::failed(format!(
                "VMs are using {adapter}'s virtual functions; shut them down first"
            )));
        }
        let numvfs = device.join("sriov_numvfs");
        let now = read_number(&numvfs).unwrap_or(0);
        if now != u64::from(count) {
            // The kernel changes the number only from 0.
            if now != 0 {
                self.write(&numvfs, "0")?;
            }
            if count > 0 {
                self.write(&numvfs, &count.to_string())?;
            }
        }
        self.saved.enabled.retain(|e| e.adapter != adapter);
        if count > 0 {
            if self.saved.enabled.len() >= MAX_ENABLED {
                return Err(Reply::failed("too many adapters have virtual functions on"));
            }
            self.saved.enabled.push(Enabled {
                adapter: adapter.to_owned(),
                count,
            });
        }
        Ok(json!({"adapter": adapter, "count": count, "kept": self.save()}))
    }

    fn write(&self, path: &Path, value: &str) -> Result<(), Reply> {
        self.kernel
            .write(path, value)
            .map_err(|e| Reply::failed(format!("the kernel refused {}: {e}", path.display())))
    }

    /// Gives VM `open.vm`'s adapter a free virtual function of `open.adapter`.
    pub fn open(
        &mut self,
        runner: &dyn Runner,
        uplinks: &[String],
        caller: Caller,
        open: &Open<'_>,
    ) -> Outcome {
        check_vm(open.vm)?;
        check_nic(open.nic)?;
        let mac = parse_mac(open.mac)
            .ok_or_else(|| Reply::invalid("not a unicast MAC address"))?
            .map(|b| format!("{b:02x}"))
            .join(":");
        if open.memlock_mib == 0 || open.memlock_mib > MAX_MEMLOCK_MIB {
            return Err(Reply::invalid("the VM's memory is out of range"));
        }
        if !uplinks.iter().any(|a| a == open.adapter) {
            return Err(Reply::invalid(format!(
                "VMs may not be bridged onto {} yet; an administrator allows it first (uplink.allow)",
                open.adapter
            )));
        }
        self.prune(runner);
        if self
            .saved
            .held
            .iter()
            .any(|h| h.vm == open.vm && h.uid != caller.uid && caller.uid != 0)
        {
            return Err(Reply::denied("that VM is another user's"));
        }
        // One left from this adapter's last start goes back first.
        if let Some(index) = self
            .saved
            .held
            .iter()
            .position(|h| h.vm == open.vm && h.nic == open.nic)
        {
            let old = self.saved.held.remove(index);
            self.give_back(runner, &old);
        }
        if self.saved.held.len() >= MAX_HELD {
            return Err(Reply::failed("too many virtual functions are held"));
        }
        if !self.vfio_loaded() {
            return Err(Reply::failed(format!(
                "the {VFIO_DRIVER} driver isn't loaded; an administrator loads it (sudo modprobe {VFIO_DRIVER}, and adds it to /etc/modules-load.d to keep it)"
            )));
        }
        let functions = self.functions(open.adapter);
        let Some((vf, address, group)) = functions
            .iter()
            .find_map(|(vf, address)| Some((*vf, address.clone(), self.free(address)?)))
        else {
            return Err(Reply::failed(format!(
                "no virtual function of {} is free ({} on)",
                open.adapter,
                functions.len()
            )));
        };
        let vf_text = vf.to_string();
        let ip = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            runner.run(Program::Ip, &args).map_err(Reply::failed)
        };
        ip(&[
            "link",
            "set",
            "dev",
            open.adapter,
            "vf",
            &vf_text,
            "mac",
            &mac,
        ])?;
        ip(&[
            "link",
            "set",
            "dev",
            open.adapter,
            "vf",
            &vf_text,
            "state",
            "auto",
        ])?;
        self.bind(&address)?;
        let device = self.group_device(group);
        let given = self
            .kernel
            .give(&device, caller.uid)
            .map_err(|e| format!("can't give {} to the VM: {e}", device.display()))
            .and_then(|()| {
                self.kernel
                    .raise_memlock(caller.pid, open.memlock_mib.saturating_mul(1 << 20))
                    .map_err(|e| format!("can't let the VM lock its memory: {e}"))
            });
        let held = Held {
            vm: open.vm.to_owned(),
            nic: open.nic.to_owned(),
            uid: caller.uid,
            adapter: open.adapter.to_owned(),
            vf,
            address: address.clone(),
            group,
            since: self.kernel.now(),
        };
        if let Err(why) = given {
            self.give_back(runner, &held);
            return Err(Reply::failed(why));
        }
        self.saved.held.push(held);
        self.save();
        Ok(json!({
            "adapter": open.adapter,
            "vf": vf,
            "address": address,
            "group": group,
            "device": device,
        }))
    }

    /// Binds the function to `vfio-pci`, from its host driver.
    fn bind(&self, address: &str) -> Result<(), Reply> {
        let device = self.pci_device(address);
        self.write(&device.join("driver_override"), VFIO_DRIVER)?;
        let bound = (|| {
            if self.driver(address).is_some() {
                self.write(&device.join("driver").join("unbind"), address)?;
            }
            self.write(&self.sysfs.join("bus/pci/drivers_probe"), address)?;
            if self.driver(address).as_deref() == Some(VFIO_DRIVER) {
                Ok(())
            } else {
                Err(Reply::failed(format!(
                    "{address} didn't take the {VFIO_DRIVER} driver"
                )))
            }
        })();
        if bound.is_err() {
            self.unbind(address);
        }
        bound
    }

    /// Gives the function back to its host driver.
    fn unbind(&self, address: &str) {
        let device = self.pci_device(address);
        if self.driver(address).as_deref() == Some(VFIO_DRIVER) {
            let _ = self
                .kernel
                .write(&device.join("driver").join("unbind"), address);
        }
        let _ = self.kernel.write(&device.join("driver_override"), "\n");
        let _ = self
            .kernel
            .write(&self.sysfs.join("bus/pci/drivers_probe"), address);
    }

    fn give_back(&self, runner: &dyn Runner, held: &Held) {
        self.unbind(&held.address);
        let _ = self.kernel.give(&self.group_device(held.group), self.owner);
        let args: Vec<String> = [
            "link",
            "set",
            "dev",
            &held.adapter,
            "vf",
            &held.vf.to_string(),
            "state",
            "auto",
        ]
        .iter()
        .map(|a| (*a).to_owned())
        .collect();
        let _ = runner.run(Program::Ip, &args);
    }

    /// Plugs VM `vm`'s adapter `nic`'s cable in (`up`) or pulls it out.
    pub fn link(&self, runner: &dyn Runner, uid: u32, vm: &str, nic: &str, up: bool) -> Outcome {
        check_vm(vm)?;
        check_nic(nic)?;
        let held = self
            .saved
            .held
            .iter()
            .find(|h| h.vm == vm && h.nic == nic && (h.uid == uid || uid == 0))
            .ok_or_else(|| Reply::invalid("that adapter holds no virtual function of yours"))?;
        let state = if up { "auto" } else { "disable" };
        let args: Vec<String> = [
            "link",
            "set",
            "dev",
            &held.adapter,
            "vf",
            &held.vf.to_string(),
            "state",
            state,
        ]
        .iter()
        .map(|a| (*a).to_owned())
        .collect();
        runner.run(Program::Ip, &args).map_err(Reply::failed)?;
        Ok(json!({"vm": vm, "nic": nic, "up": up}))
    }

    /// Gives VM `vm`'s virtual functions back to the host.
    pub fn release(&mut self, runner: &dyn Runner, uid: u32, vm: &str) -> Outcome {
        check_vm(vm)?;
        if self
            .saved
            .held
            .iter()
            .any(|h| h.vm == vm && h.uid != uid && uid != 0)
        {
            return Err(Reply::denied("that VM is another user's"));
        }
        let (gone, kept): (Vec<Held>, Vec<Held>) = std::mem::take(&mut self.saved.held)
            .into_iter()
            .partition(|h| h.vm == vm);
        self.saved.held = kept;
        for held in &gone {
            self.give_back(runner, held);
        }
        self.save();
        Ok(json!({"vm": vm, "released": gone.len()}))
    }

    /// Functions held past their grace time whose group no process has open go back.
    pub fn prune(&mut self, runner: &dyn Runner) {
        if self.saved.held.is_empty() {
            return;
        }
        let now = self.kernel.now();
        let held = std::mem::take(&mut self.saved.held);
        let mut changed = false;
        for function in held {
            if now.saturating_sub(function.since) < GRACE_SECONDS || self.group_open(&function) {
                self.saved.held.push(function);
            } else {
                self.give_back(runner, &function);
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }
}

fn read(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(MAX_FILE).read_to_string(&mut text).ok()?;
    Some(text)
}

fn read_number(path: &Path) -> Option<u64> {
    read(path)?.trim().parse().ok()
}

fn load(path: &Path) -> Saved {
    let Ok(file) = std::fs::File::open(path) else {
        return Saved::default();
    };
    let mut text = Vec::new();
    if file.take(MAX_FILE + 1).read_to_end(&mut text).is_err() || text.len() as u64 > MAX_FILE {
        return Saved::default();
    }
    serde_json::from_slice(&text).unwrap_or_default()
}

#[cfg(test)]
mod tests;
