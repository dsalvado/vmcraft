//! Keeping the host's own programs off isolated VMs' cores, through the helper
//! (`netd`, M8.9). Off by default: an administrator turns it on, and then each
//! isolated VM moves to a systemd scope of its own as it starts, while the host's
//! slices are limited to the cores no such VM holds.

use std::path::Path;

use netd::client::Client;
use netd::proto::Request;
use serde_json::Value;
use uuid::Uuid;

/// The helper's protocol that keeps the host off VMs' cores.
pub const HOST_CORES_PROTOCOL: u64 = 7;

fn connect(socket: &Path) -> Result<Client, String> {
    let mut client = Client::connect(socket).map_err(|e| e.to_string())?;
    let hello = client.call(&Request::Hello).map_err(|e| e.to_string())?;
    if hello.get("protocol").and_then(Value::as_u64).unwrap_or(0) < HOST_CORES_PROTOCOL {
        return Err(
            "the system components are too old to keep the host's programs off VMs' cores; install them again"
                .into(),
        );
    }
    Ok(client)
}

/// Whether it is on, the VMs kept apart, and the CPUs the host's programs have.
pub fn status(socket: &Path) -> Result<Value, String> {
    connect(socket)?
        .call(&Request::CoresStatus)
        .map_err(|e| e.to_string())
}

/// Turns it on or off; asks for an administrator's password (polkit, kept a few
/// minutes). Off gives the host every core back at once.
pub fn enable(socket: &Path, enabled: bool) -> Result<Value, String> {
    connect(socket)?
        .call(&Request::CoresEnable { enabled })
        .map_err(|e| e.to_string())
}

/// What a starting VM asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keep {
    pub vm: Uuid,
    /// QEMU first, then its helpers.
    pub pids: Vec<u32>,
    pub cpus: Vec<u32>,
    pub weight: Option<u32>,
    pub limit_percent: Option<u32>,
}

/// Keeps the host's programs off the VM's cores, when an administrator turned that on:
/// `Ok(None)` when it is off (or the helper predates it), `Ok(Some(reply))` once the VM
/// is in its scope and the host's slices are limited.
pub fn keep(socket: &Path, keep: Keep) -> Result<Option<Value>, String> {
    let Ok(mut client) = connect(socket) else {
        return Ok(None);
    };
    let on = client
        .call(&Request::CoresStatus)
        .ok()
        .and_then(|status| status.get("enabled").and_then(Value::as_bool))
        .unwrap_or(false);
    if !on {
        return Ok(None);
    }
    client
        .call(&Request::CoresKeep {
            vm: keep.vm.to_string(),
            pids: keep.pids,
            cpus: keep.cpus,
            weight: keep.weight,
            limit_percent: keep.limit_percent,
        })
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Gives the VM's cores back to the host's programs. Best effort: the helper also
/// notices a QEMU that ended.
pub fn release(socket: &Path, vm: Uuid) {
    let released = connect(socket).and_then(|mut client| {
        client
            .call(&Request::CoresRelease { vm: vm.to_string() })
            .map_err(|e| e.to_string())
    });
    if let Err(e) = released {
        log::debug!("VM {vm}'s cores not given back to the host: {e}");
    }
}
