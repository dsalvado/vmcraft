//! The helper's protocol: one JSON object a line each way, over its Unix socket.
//!
//! `{"op": "tap.create", "name": "vmct-lab-0", "bridge": "vmcbr-lab"}` is answered with
//! `{"status": "ok", "result": {...}}`, or `{"status": "denied" | "invalid" | "failed",
//! "message": "..."}`. Who asks is never part of a request: the helper reads the
//! caller's user and process from the socket itself.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The protocol version `hello` reports.
pub const PROTOCOL: u32 = 9;
/// The longest request line.
pub const MAX_REQUEST: usize = 4096;
/// The longest reply line a client reads.
pub const MAX_REPLY: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub enum Request {
    /// The helper's version; needs no permission.
    #[serde(rename = "hello")]
    Hello,
    /// vmcraft's bridges and taps; needs no permission.
    #[serde(rename = "list")]
    List,
    /// Other firewalls whose forward chains drop what VMs on NAT networks send out
    /// (`blocked_by`), and don't accept it from vmcraft's bridges; needs no
    /// permission (protocol 9).
    #[serde(rename = "forward.status")]
    ForwardStatus,
    /// A bridge, with a host address if given, brought up.
    #[serde(rename = "bridge.create")]
    BridgeCreate {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<String>,
    },
    #[serde(rename = "bridge.delete")]
    BridgeDelete { name: String },
    /// A persistent tap owned by the caller, on a bridge if given, brought up.
    #[serde(rename = "tap.create")]
    TapCreate {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bridge: Option<String>,
    },
    /// One of the caller's own taps.
    #[serde(rename = "tap.delete")]
    TapDelete { name: String },
    /// Shares the host's connection with one of vmcraft's bridges (shared NAT): its
    /// subnet is masqueraded on the way out, and IP forwarding is turned on.
    #[serde(rename = "nat.enable")]
    NatEnable { name: String },
    /// The bridge stops being forwarded; it stays as a host-only bridge.
    #[serde(rename = "nat.disable")]
    NatDisable { name: String },
    /// Lets VMs be bridged onto one of the host's adapters (kept across restarts).
    #[serde(rename = "uplink.allow")]
    UplinkAllow { adapter: String },
    #[serde(rename = "uplink.forget")]
    UplinkForget { adapter: String },
    /// A macvtap owned by the caller on an allowed adapter, with the VM adapter's MAC
    /// address, brought up. The reply carries its open device (`SCM_RIGHTS`), which
    /// QEMU is given: nobody else can open it.
    #[serde(rename = "macvtap.create")]
    MacvtapCreate {
        name: String,
        adapter: String,
        mac: String,
    },
    /// One of the caller's own macvtaps.
    #[serde(rename = "macvtap.delete")]
    MacvtapDelete { name: String },
    /// Lets VMs be given the USB devices with these ids, and this serial number if
    /// given (kept across restarts).
    #[serde(rename = "usb.allow")]
    UsbAllow(UsbId),
    #[serde(rename = "usb.forget")]
    UsbForget(UsbId),
    /// The allowed USB device plugged in at `port` (`1-4.2`, as sysfs names it), opened.
    /// The reply carries the open device (`SCM_RIGHTS`), which QEMU is given.
    #[serde(rename = "usb.open")]
    UsbOpen { port: String },
    /// How many MiB vmcraft may hold in huge pages it reserved, and has; needs no
    /// permission.
    #[serde(rename = "hugepages.status")]
    HugePagesStatus,
    /// Lets vmcraft hold up to `mib` MiB in huge pages it reserves (kept across
    /// restarts; 0: none more).
    #[serde(rename = "hugepages.allow")]
    HugePagesAllow { mib: u64 },
    /// Adds `count` huge pages of `size_kib` to the host's pool, or a NUMA node's,
    /// within what is allowed.
    #[serde(rename = "hugepages.reserve")]
    HugePagesReserve {
        size_kib: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node: Option<u32>,
        count: u64,
    },
    /// Gives back the pages vmcraft added to the pool beyond `keep`, what its running
    /// VMs still hold from it.
    #[serde(rename = "hugepages.release")]
    HugePagesRelease {
        size_kib: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node: Option<u32>,
        keep: u64,
    },
    /// Whether VMs may have cache and bandwidth shares, and the groups; needs no
    /// permission.
    #[serde(rename = "cache.status")]
    CacheStatus,
    /// Lets VMs have cache and bandwidth shares, or not (kept across restarts).
    #[serde(rename = "cache.allow")]
    CacheAllow { allowed: bool },
    /// Gives VM `vm` a group with a share for `cores` of the host's `host_cores`, and
    /// puts the caller's processes `pids` (QEMU and its helpers), with every thread
    /// they have, in it.
    #[serde(rename = "cache.join")]
    CacheJoin {
        vm: String,
        cores: u32,
        host_cores: u32,
        pids: Vec<u32>,
    },
    /// Removes VM `vm`'s group, one of the caller's.
    #[serde(rename = "cache.leave")]
    CacheLeave { vm: String },
    /// Whether the host's programs are kept off isolated VMs' cores, and which VMs;
    /// needs no permission.
    #[serde(rename = "cores.status")]
    CoresStatus,
    /// Turns keeping the host's programs off isolated VMs' cores on or off (kept across
    /// restarts); off lifts the limits now.
    #[serde(rename = "cores.enable")]
    CoresEnable { enabled: bool },
    /// Moves VM `vm`'s processes (the caller's, QEMU first) to a systemd scope of their
    /// own allowed `cpus`, with its CPU weight and limit, and limits the host's slices
    /// to the CPUs no such VM holds.
    #[serde(rename = "cores.keep")]
    CoresKeep {
        vm: String,
        pids: Vec<u32>,
        cpus: Vec<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weight: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit_percent: Option<u32>,
    },
    /// Gives VM `vm`'s CPUs back to the host's programs.
    #[serde(rename = "cores.release")]
    CoresRelease { vm: String },
    /// The SR-IOV adapters VMs may be bridged onto, with their virtual functions on,
    /// free and held; needs no permission.
    #[serde(rename = "sriov.status")]
    SrIovStatus,
    /// Turns on `count` virtual functions of an adapter allowed for bridging (0: off),
    /// again after each reboot.
    #[serde(rename = "sriov.enable")]
    SrIovEnable { adapter: String, count: u32 },
    /// Gives VM `vm`'s adapter `nic` a free virtual function of `adapter` with its MAC
    /// address: bound to `vfio-pci`, its IOMMU group's device given to the caller, and
    /// the caller's locked-memory limit raised to `memlock_mib`.
    #[serde(rename = "sriov.open")]
    SrIovOpen {
        vm: String,
        nic: String,
        adapter: String,
        mac: String,
        memlock_mib: u64,
    },
    /// Plugs the cable of VM `vm`'s adapter `nic`, a virtual function, in or out.
    #[serde(rename = "sriov.link")]
    SrIovLink { vm: String, nic: String, up: bool },
    /// Gives VM `vm`'s virtual functions back to the host.
    #[serde(rename = "sriov.release")]
    SrIovRelease { vm: String },
}

/// USB devices an administrator allowed: by vendor and product id (four hex digits
/// each), and serial number when given (then only that one device).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsbId {
    pub vendor: String,
    pub product: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
}

impl UsbId {
    /// The longest serial number taken.
    pub const MAX_SERIAL: usize = 126;

    /// Whether the ids are four hex digits each and the serial, if any, is printable
    /// ASCII without spaces, as sysfs serials are kept ([`usb::Device::serial`]).
    pub fn is_valid(&self) -> bool {
        let id = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit());
        id(&self.vendor)
            && id(&self.product)
            && self.serial.as_deref().is_none_or(|s| {
                !s.is_empty()
                    && s.len() <= Self::MAX_SERIAL
                    && s.bytes().all(|b| b.is_ascii_graphic())
            })
    }

    /// The same ids lowercased, as sysfs gives them.
    pub fn normalized(&self) -> Self {
        Self {
            vendor: self.vendor.to_ascii_lowercase(),
            product: self.product.to_ascii_lowercase(),
            serial: self.serial.clone(),
        }
    }

    /// Whether `device` is one of the devices these ids allow.
    pub fn matches(&self, device: &usb::Device) -> bool {
        self.vendor.eq_ignore_ascii_case(&device.vendor)
            && self.product.eq_ignore_ascii_case(&device.product)
            && self
                .serial
                .as_deref()
                .is_none_or(|serial| device.serial.as_deref() == Some(serial))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Reply {
    Ok {
        result: Value,
    },
    /// polkit said no, or couldn't be asked.
    Denied {
        message: String,
    },
    /// The request itself is wrong: malformed, or about something not vmcraft's.
    Invalid {
        message: String,
    },
    /// Allowed and valid, but the system refused.
    Failed {
        message: String,
    },
}

impl Reply {
    pub fn denied(message: impl Into<String>) -> Self {
        Self::Denied {
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn requests_read_and_write_as_documented() {
        let request: Request = serde_json::from_str(
            r#"{"op": "tap.create", "name": "vmct-0", "bridge": "vmcbr-lab"}"#,
        )
        .unwrap();
        assert_eq!(
            request,
            Request::TapCreate {
                name: "vmct-0".into(),
                bridge: Some("vmcbr-lab".into())
            }
        );
        assert_eq!(
            serde_json::to_string(&Request::Hello).unwrap(),
            r#"{"op":"hello"}"#
        );
    }

    #[test]
    fn unknown_operations_and_fields_are_refused() {
        for bad in [
            r#"{"op": "link.delete", "name": "eth0"}"#,
            r#"{"op": "tap.create", "name": "vmct-0", "user": 0}"#,
            r#"{"op": "bridge.delete"}"#,
            r#"{"name": "vmcbr"}"#,
            r#"[]"#,
        ] {
            assert!(serde_json::from_str::<Request>(bad).is_err(), "{bad}");
        }
    }
}
