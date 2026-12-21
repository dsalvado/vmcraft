//! Cache and memory-bandwidth shares through the helper (`netd`, M8.7): a group of the
//! VM's own at start, removed when it stops.

use std::path::Path;

use netd::client::{Client, ClientError};
use netd::proto::Request;
use serde_json::Value;
use uuid::Uuid;

/// The helper's protocol that has cache shares.
pub const CACHE_PROTOCOL: u64 = 6;

fn connect(socket: &Path) -> Result<Client, String> {
    let mut client = Client::connect(socket).map_err(|e| e.to_string())?;
    let hello = client.call(&Request::Hello).map_err(|e| e.to_string())?;
    if hello.get("protocol").and_then(Value::as_u64).unwrap_or(0) < CACHE_PROTOCOL {
        return Err(
            "the system components are too old to give VMs cache shares; install them again".into(),
        );
    }
    Ok(client)
}

/// Whether VMs may have shares, what the processor offers, and the groups.
pub fn status(socket: &Path) -> Result<Value, String> {
    connect(socket)?
        .call(&Request::CacheStatus)
        .map_err(|e| e.to_string())
}

/// Lets VMs have shares, or not; asks for an administrator's password (polkit, kept a
/// few minutes).
pub fn allow(socket: &Path, allowed: bool) -> Result<Value, String> {
    connect(socket)?
        .call(&Request::CacheAllow { allowed })
        .map_err(|e| e.to_string())
}

/// Gives VM `vm` a group with a share for `cores` of the host's `host_cores`, with the
/// processes `pids` (QEMU and its helpers) in it. When shares aren't allowed yet, asks
/// for an administrator's password first. Returns the helper's reply: the group, its
/// cache mask and bandwidth cap.
pub fn join(
    socket: &Path,
    vm: Uuid,
    cores: u32,
    host_cores: u32,
    pids: Vec<u32>,
) -> Result<Value, String> {
    let mut client = connect(socket)?;
    let request = Request::CacheJoin {
        vm: vm.to_string(),
        cores,
        host_cores,
        pids,
    };
    match client.call(&request) {
        Err(ClientError::Denied(why)) => {
            let allowed = client
                .call(&Request::CacheStatus)
                .ok()
                .and_then(|status| status.get("allowed").and_then(Value::as_bool))
                .unwrap_or(false);
            if allowed {
                return Err(why);
            }
            client
                .call(&Request::CacheAllow { allowed: true })
                .map_err(|e| format!("an administrator didn't allow it: {e}"))?;
            client.call(&request)
        }
        other => other,
    }
    .map_err(|e| e.to_string())
}

/// Removes VM `vm`'s group. Best effort: the helper also removes groups whose
/// processes are gone.
pub fn leave(socket: &Path, vm: Uuid) {
    let left = connect(socket).and_then(|mut client| {
        client
            .call(&Request::CacheLeave { vm: vm.to_string() })
            .map_err(|e| e.to_string())
    });
    if let Err(e) = left {
        log::debug!("VM {vm}'s cache group not removed: {e}");
    }
}
