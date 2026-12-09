//! Host-only networks: a bridge on the host, made by the network helper, that VMs join
//! with taps of their own, and vmcraft's DHCP server on it.
//!
//! - The bridge (`net::interfaces::bridge`) has the subnet's first address, so the
//!   host can reach the VMs. The helper keeps it across reboots, so only making it the
//!   first time asks for an administrator's password.
//! - Each adapter gets a tap owned by this user (`net::interfaces::adapter_tap`), made
//!   or remade on every start, which QEMU opens by name.
//! - With DHCP on, this process serves it through a tap of its own
//!   (`net::interfaces::dhcp_tap`), answering as the subnet's last host address. A
//!   lock file stops a second vmcraft process serving the same network; the server
//!   runs until this process ends.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use net::{Mode, Network, Networks, interfaces};
use netd::{Client, ClientError, Request};
use serde_json::Value;
use spec::{NetworkAttachment, VmSpec};
use switch::Dhcp;
use switch::tap::TapDhcp;

use crate::host::{self, Host};
use crate::launcher::LaunchError;
use crate::switches::LEASE_SECONDS;

#[derive(Debug, Default)]
pub struct Bridges {
    dhcp: HashMap<String, Running>,
}

#[derive(Debug)]
struct Running {
    server: TapDhcp,
    _lock: File,
}

fn problem(text: impl Into<String>) -> LaunchError {
    LaunchError::Network(text.into())
}

fn helper_problem(error: &ClientError) -> LaunchError {
    match error {
        ClientError::NotRunning(_) => problem(
            "host-only networks need vmcraft's network helper, which isn't running; install the system components (host.setup)",
        ),
        other => problem(format!("the network helper: {other}")),
    }
}

/// The host-only networks `spec`'s adapters are on, each with its adapters' ids.
pub fn host_only_networks(spec: &VmSpec) -> BTreeMap<String, Vec<String>> {
    let mut networks: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for nic in &spec.nics {
        if let NetworkAttachment::HostOnly { network } = &nic.network {
            networks
                .entry(network.clone())
                .or_default()
                .push(nic.id.clone());
        }
    }
    networks
}

/// vmcraft's interfaces, by name: the kind and, for taps, the owner.
fn interfaces_now(
    client: &mut Client,
) -> Result<HashMap<String, (String, Option<u64>)>, LaunchError> {
    let listed = client
        .call(&Request::List)
        .map_err(|e| helper_problem(&e))?;
    let entries = listed
        .get("interfaces")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(entries
        .iter()
        .filter_map(|entry| {
            let name = entry.get("name")?.as_str()?.to_owned();
            let kind = entry.get("kind")?.as_str()?.to_owned();
            let owner = entry.get("owner").and_then(Value::as_u64);
            Some((name, (kind, owner)))
        })
        .collect())
}

impl Bridges {
    /// Makes sure each host-only network `spec` uses has its bridge, its DHCP server
    /// when the network has DHCP, and a fresh tap for each of the VM's adapters on it.
    pub fn ensure(&mut self, host: &Host, spec: &VmSpec) -> Result<(), LaunchError> {
        let wanted = host_only_networks(spec);
        if wanted.is_empty() {
            return Ok(());
        }
        let registry = Networks::load(&host.networks).map_err(|e| problem(e.to_string()))?;
        // Every network is checked before the helper is asked for anything.
        let mut checked = Vec::new();
        for (name, adapters) in wanted {
            let network = registry.get(&name).ok_or_else(|| {
                problem(format!(
                    "the network \"{name}\" doesn't exist on this host; create it, or connect the adapter to another network"
                ))
            })?;
            if network.mode != Mode::HostOnly {
                return Err(problem(format!(
                    "\"{name}\" is a {} network, but the adapter is set to host-only; connect the adapter again to pick up its mode",
                    network.mode.as_str()
                )));
            }
            let subnet = network.subnet.ok_or_else(|| {
                problem(format!("the host-only network \"{name}\" has no subnet"))
            })?;
            checked.push((name, adapters, network, subnet));
        }
        let mut client = Client::connect(&host.netd_socket).map_err(|e| helper_problem(&e))?;
        let uid = u64::from(nix::unistd::getuid().as_raw());
        for (name, adapters, network, subnet) in checked {
            let bridge = interfaces::bridge(&name);
            let mut present = interfaces_now(&mut client)?;
            match present.get(&bridge).map(|(kind, _)| kind.as_str()) {
                Some("bridge") => {}
                Some(_) => {
                    return Err(problem(format!(
                        "{bridge}, the bridge for \"{name}\", exists but isn't a bridge"
                    )));
                }
                None => {
                    client
                        .call(&Request::BridgeCreate {
                            name: bridge.clone(),
                            address: Some(format!("{}/{}", subnet.host(), subnet.prefix())),
                        })
                        .map_err(|e| helper_problem(&e))?;
                }
            }
            if network.dhcp && !self.dhcp.contains_key(&name) {
                self.start_dhcp(host, network, &bridge, &mut client, &present, uid)?;
                present = interfaces_now(&mut client)?;
            }
            for adapter in adapters {
                let tap = interfaces::adapter_tap(&spec.id, &adapter);
                fresh_tap(&mut client, &present, &tap, &bridge, uid)?;
            }
        }
        Ok(())
    }

    fn start_dhcp(
        &mut self,
        host: &Host,
        network: &Network,
        bridge: &str,
        client: &mut Client,
        present: &HashMap<String, (String, Option<u64>)>,
        uid: u64,
    ) -> Result<(), LaunchError> {
        let Some(subnet) = network.subnet else {
            return Ok(());
        };
        let name = &network.name;
        let dir = host.switch_dir();
        for folder in [host.runtime_root.as_path(), dir.as_path()] {
            host::ensure_private_dir(folder).map_err(|e| io(folder, &e))?;
        }
        let lock_path = dir.join(format!("{name}.dhcp.lock"));
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|e| io(&lock_path, &e))?;
        match lock.try_lock() {
            Ok(()) => {}
            // Another vmcraft process serves this network.
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Error(e)) => return Err(io(&lock_path, &e)),
        }
        let tap = interfaces::dhcp_tap(name);
        fresh_tap(client, present, &tap, bridge, uid)?;
        let config = dhcp::Config::new(
            subnet.address(),
            subnet.prefix(),
            subnet.last_host(),
            None,
            Vec::new(),
            LEASE_SECONDS,
        )
        .map_err(|e| problem(format!("the network \"{name}\" can't have DHCP: {e}")))?
        // The host has the first address; no router, so a VM's other adapters keep
        // their default route.
        .with_reserved(&[subnet.host()]);
        let server = TapDhcp::start(
            &tap,
            Dhcp {
                config,
                leases: Some(host.leases_path(name)),
            },
        )
        .map_err(|e| problem(format!("can't serve DHCP on {tap}: {e}")))?;
        self.dhcp.insert(
            name.clone(),
            Running {
                server,
                _lock: lock,
            },
        );
        Ok(())
    }

    /// Stops network `name`'s DHCP server, if this process runs it, so the next start
    /// serves the network's current settings.
    pub fn stop(&mut self, name: &str) {
        self.dhcp.remove(name);
    }

    /// Stops every DHCP server.
    pub fn stop_all(&mut self) {
        self.dhcp.clear();
    }

    /// The networks this process serves DHCP on.
    pub fn serving(&self) -> Vec<&str> {
        self.dhcp.keys().map(String::as_str).collect()
    }

    /// The DHCP leases this process gave on network `name`.
    pub fn leases(&self, name: &str) -> Option<Vec<dhcp::LeaseRecord>> {
        self.dhcp.get(name).map(|running| running.server.leases())
    }
}

/// Removes network `name`'s bridge, which the helper would otherwise keep making at
/// every boot. Returns a warning when it couldn't (the helper refused or isn't there
/// although a bridge may exist).
pub fn retire_bridge(host: &Host, name: &str) -> Option<String> {
    let bridge = interfaces::bridge(name);
    // No helper: it can't have made a bridge that is still kept.
    let mut client = Client::connect(&host.netd_socket).ok()?;
    match client.call(&Request::BridgeDelete {
        name: bridge.clone(),
    }) {
        Ok(_) | Err(ClientError::Invalid(_)) => None,
        Err(e) => Some(format!(
            "The network's bridge {bridge} is still on this computer: {e}"
        )),
    }
}

/// Makes `tap` on `bridge` for this user, first removing an old one of that name (left
/// from an earlier start, perhaps on another bridge).
fn fresh_tap(
    client: &mut Client,
    present: &HashMap<String, (String, Option<u64>)>,
    tap: &str,
    bridge: &str,
    uid: u64,
) -> Result<(), LaunchError> {
    match present.get(tap) {
        None => {}
        Some((kind, owner)) if kind == "tap" && *owner == Some(uid) => {
            client
                .call(&Request::TapDelete {
                    name: tap.to_owned(),
                })
                .map_err(|e| helper_problem(&e))?;
        }
        Some(_) => {
            return Err(problem(format!(
                "{tap} exists and belongs to another user or isn't a tap"
            )));
        }
    }
    client
        .call(&Request::TapCreate {
            name: tap.to_owned(),
            bridge: Some(bridge.to_owned()),
        })
        .map_err(|e| helper_problem(&e))?;
    Ok(())
}

fn io(path: &Path, error: &std::io::Error) -> LaunchError {
    LaunchError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}
