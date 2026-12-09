//! The helper's protocol: one JSON object a line each way, over its Unix socket.
//!
//! `{"op": "tap.create", "name": "vmct-lab-0", "bridge": "vmcbr-lab"}` is answered with
//! `{"status": "ok", "result": {...}}`, or `{"status": "denied" | "invalid" | "failed",
//! "message": "..."}`. Who asks is never part of a request: the helper reads the
//! caller's user and process from the socket itself.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The protocol version `hello` reports.
pub const PROTOCOL: u32 = 3;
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
