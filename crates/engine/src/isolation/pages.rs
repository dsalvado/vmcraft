//! Huge pages through the helper (`netd`, M8.5): reserving what an isolated VM lacks at
//! start, and giving back what vmcraft added once its VMs stop.

use std::path::Path;

use netd::client::{Client, ClientError};
use netd::proto::Request;
use serde_json::Value;

/// The helper's protocol that has huge pages.
pub const HUGE_PAGES_PROTOCOL: u64 = 5;

fn connect(socket: &Path) -> Result<Client, String> {
    let mut client = Client::connect(socket).map_err(|e| e.to_string())?;
    let hello = client.call(&Request::Hello).map_err(|e| e.to_string())?;
    if hello.get("protocol").and_then(Value::as_u64).unwrap_or(0) < HUGE_PAGES_PROTOCOL {
        return Err(
            "the system components are too old to reserve huge pages; install them again".into(),
        );
    }
    Ok(client)
}

/// How many MiB vmcraft may hold in huge pages it reserves, and has.
pub fn status(socket: &Path) -> Result<Value, String> {
    connect(socket)?
        .call(&Request::HugePagesStatus)
        .map_err(|e| e.to_string())
}

/// Lets vmcraft hold up to `mib` MiB in huge pages; asks for an administrator's
/// password (polkit, kept a few minutes).
pub fn allow(socket: &Path, mib: u64) -> Result<Value, String> {
    connect(socket)?
        .call(&Request::HugePagesAllow { mib })
        .map_err(|e| e.to_string())
}

/// Adds `count` pages of `size_kib` to the pool (a node's when given), raising the
/// allowance first when it is too small, which asks for an administrator's password.
/// Returns how many the kernel added.
pub fn reserve(socket: &Path, size_kib: u64, node: Option<u32>, count: u64) -> Result<u64, String> {
    let mut client = connect(socket)?;
    let request = Request::HugePagesReserve {
        size_kib,
        node,
        count,
    };
    let reply = match client.call(&request) {
        Err(ClientError::Denied(_)) => {
            // Not allowed enough: ask for what this VM needs on top of what is held.
            let held = client
                .call(&Request::HugePagesStatus)
                .ok()
                .and_then(|status| status.get("added_mib").and_then(Value::as_u64))
                .unwrap_or(0);
            let mib = held.saturating_add(count.saturating_mul(size_kib) / 1024);
            client
                .call(&Request::HugePagesAllow { mib })
                .map_err(|e| format!("an administrator didn't allow it: {e}"))?;
            client.call(&request)
        }
        other => other,
    }
    .map_err(|e| e.to_string())?;
    Ok(reply.get("added").and_then(Value::as_u64).unwrap_or(0))
}

/// Gives back the pages vmcraft added to the pool beyond `keep`. Returns how many went
/// back and how many beyond `keep` are still in use.
pub fn release(
    socket: &Path,
    size_kib: u64,
    node: Option<u32>,
    keep: u64,
) -> Result<(u64, u64), String> {
    let reply = connect(socket)?
        .call(&Request::HugePagesRelease {
            size_kib,
            node,
            keep,
        })
        .map_err(|e| e.to_string())?;
    let number = |key: &str| reply.get(key).and_then(Value::as_u64).unwrap_or(0);
    Ok((number("released"), number("left")))
}
