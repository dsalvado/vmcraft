//! Host-only and shared NAT networks: a bridge on the host, made by the network helper,
//! that VMs join with taps of their own, and vmcraft's DHCP server on it.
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
//! - A bridged network has no bridge of vmcraft's: each adapter gets a macvtap on the
//!   host adapter the network names (or the one with the default route), which the
//!   helper makes with the adapter's MAC address and opens, handing the open device to
//!   this process for QEMU. The host adapter must be allowed once (an administrator's
//!   password); Wi-Fi adapters are refused. A macvtap's VM can't talk to this computer
//!   through it, only to the rest of the network. An adapter set to SR-IOV gets, on a
//!   fresh start, a virtual function of that host adapter instead, where one is free
//!   ([`crate::isolation::sr_iov`]); else its macvtap, with a warning saying why.
//! - A shared NAT network's bridge also shares the host's connection: the helper
//!   masquerades its subnet (asked once; it keeps that across reboots too), and DHCP
//!   names the host as router and the host's own upstream DNS servers.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Read;
use std::net::Ipv4Addr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use net::{Mode, Network, Networks, interfaces};
use netd::{Client, ClientError, Request};
use serde_json::Value;
use spec::{NetworkAttachment, VmSpec};
use switch::Dhcp;
use switch::tap::TapDhcp;

use crate::forwards::{Forwards, Guest};
use crate::host::{self, Host};
use crate::launcher::{AdapterDevices, LaunchError};
use crate::switches::LEASE_SECONDS;

#[derive(Debug, Default)]
pub struct Bridges {
    dhcp: HashMap<String, Running>,
    /// When the NAT networks' DNS servers were last read ([`Bridges::refresh_dns`]).
    dns_read: Option<Instant>,
}

#[derive(Debug)]
struct Running {
    server: TapDhcp,
    /// The DNS servers a NAT network's VMs are told; `None` on other networks.
    dns: Option<Vec<Ipv4Addr>>,
    _lock: File,
}

fn problem(text: impl Into<String>) -> LaunchError {
    LaunchError::Network(text.into())
}

fn helper_problem(error: &ClientError) -> LaunchError {
    match error {
        ClientError::NotRunning(_) => problem(
            "host-only and NAT networks need vmcraft's network helper, which isn't running; install the system components (host.setup)",
        ),
        other => problem(format!("the network helper: {other}")),
    }
}

/// How long a lease on a NAT network lasts. Short, so VMs hear of the host's new DNS
/// servers within half of it when the computer moves to another network.
const NAT_LEASE_SECONDS: u32 = 600;
/// How often the host's DNS servers are read again.
const DNS_EVERY: Duration = Duration::from_secs(10);

/// The first helper protocol that shares the host's connection (`nat.enable`).
const NAT_PROTOCOL: u64 = 2;
/// The first helper protocol with macvtaps (`macvtap.create`, `uplink.allow`).
const MACVTAP_PROTOCOL: u64 = 3;

/// Fails unless the helper speaks `protocol` or later.
pub(crate) fn require_protocol(
    client: &mut Client,
    protocol: u64,
    what: &str,
) -> Result<(), LaunchError> {
    let hello = client
        .call(&Request::Hello)
        .map_err(|e| helper_problem(&e))?;
    if hello.get("protocol").and_then(Value::as_u64).unwrap_or(0) < protocol {
        return Err(problem(format!(
            "the installed network helper is older than this vmcraft and can't {what}; install the system components again (host.setup)"
        )));
    }
    Ok(())
}

/// The adapter of the IPv4 default route with the lowest metric, from
/// `/proc/net/route`.
pub fn default_route_adapter(routes: &str) -> Option<String> {
    const UP_GATEWAY: u32 = 0x1 | 0x2;
    routes
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let adapter = *fields.first()?;
            let destination = *fields.get(1)?;
            let flags = u32::from_str_radix(fields.get(3)?, 16).ok()?;
            let metric = fields.get(6)?.parse::<u32>().ok()?;
            let mask = *fields.get(7)?;
            (destination == "00000000" && mask == "00000000" && flags & UP_GATEWAY == UP_GATEWAY)
                .then(|| (metric, adapter.to_owned()))
        })
        .min()
        .map(|(_, adapter)| adapter)
}

/// The host adapter bridged network `network` uses: its own, or the default route's.
pub fn uplink_of(network: &Network) -> Result<String, LaunchError> {
    if let Some(adapter) = &network.host_adapter {
        return Ok(adapter.clone());
    }
    let mut routes = String::new();
    let _ = File::open("/proc/net/route")
        .and_then(|file| file.take(256 * 1024).read_to_string(&mut routes));
    default_route_adapter(&routes).ok_or_else(|| {
        problem(format!(
            "the bridged network \"{}\" uses the adapter with the default route, and this computer has none; choose an adapter for it",
            network.name
        ))
    })
}

/// Makes a macvtap for each of `spec`'s adapters on a bridged network and returns
/// their open devices, for QEMU, with warnings that don't stop the start. With
/// `functions` (a fresh start), adapters set to SR-IOV get a virtual function instead
/// where the helper has one free.
pub fn attach_bridged(
    host: &Host,
    spec: &VmSpec,
    functions: bool,
) -> Result<(AdapterDevices, Vec<String>), LaunchError> {
    let wanted: Vec<(&str, &spec::Nic)> = spec
        .nics
        .iter()
        .filter_map(|nic| match &nic.network {
            NetworkAttachment::Bridged { network } => Some((network.as_str(), nic)),
            _ => None,
        })
        .collect();
    if wanted.is_empty() {
        return Ok((AdapterDevices::default(), Vec::new()));
    }
    let registry = Networks::load(&host.networks).map_err(|e| problem(e.to_string()))?;
    let sysfs = netd::system::Interfaces::new("/sys");
    // Every network is checked before the helper is asked for anything.
    let mut checked = Vec::new();
    for (name, nic) in wanted {
        let network = registry.get(name).ok_or_else(|| {
            problem(format!(
                "the network \"{name}\" doesn't exist on this host; create it, or connect the adapter to another network"
            ))
        })?;
        if network.mode != Mode::Bridged {
            return Err(problem(format!(
                "\"{name}\" is a {} network, but the adapter is set to bridged; connect the adapter again to pick up its mode",
                network.mode.as_str()
            )));
        }
        let uplink = uplink_of(network)?;
        if let Some(why) = sysfs.uplink_problem(&uplink) {
            return Err(problem(format!(
                "the bridged network \"{name}\" can't be used: {why}"
            )));
        }
        checked.push((uplink, nic));
    }
    let mut client = Client::connect(&host.netd_socket).map_err(|e| helper_problem(&e))?;
    require_protocol(&mut client, MACVTAP_PROTOCOL, "bridge VMs")?;
    let mut allowed: Vec<String> = client
        .call(&Request::List)
        .map_err(|e| helper_problem(&e))?
        .get("uplinks")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut devices = AdapterDevices::default();
    let mut warnings = Vec::new();
    let wants_functions = functions && checked.iter().any(|(_, nic)| nic.sr_iov);
    let helper_has_functions = wants_functions
        && crate::isolation::sr_iov::protocol(&mut client)
            >= crate::isolation::sr_iov::SR_IOV_PROTOCOL;
    let mut held = crate::isolation::sr_iov::Functions::new(host.netd_socket.clone(), spec.id);
    for (uplink, nic) in checked {
        // Allowing an adapter asks for an administrator's password, once.
        if !allowed.contains(&uplink) {
            client
                .call(&Request::UplinkAllow {
                    adapter: uplink.clone(),
                })
                .map_err(|e| helper_problem(&e))?;
            allowed.push(uplink.clone());
        }
        if functions && nic.sr_iov {
            let function = if helper_has_functions {
                crate::isolation::sr_iov::open(&mut client, spec.id, nic, &uplink, spec.memory_mib)
            } else {
                Err("the installed network helper is older than this vmcraft; install the system components again (host.setup)".into())
            };
            match function {
                Ok(function) => {
                    held.push(function);
                    continue;
                }
                Err(why) => warnings.push(format!(
                    "Adapter {} uses its bridged network instead of a virtual function of {uplink}: {why}",
                    nic.id
                )),
            }
        }
        let (_, device) = client
            .call_with_device(&Request::MacvtapCreate {
                name: interfaces::adapter_macvtap(&spec.id, &nic.id),
                adapter: uplink,
                mac: nic.mac.to_string(),
            })
            .map_err(|e| helper_problem(&e))?;
        let device = device
            .ok_or_else(|| problem(format!("the network helper sent no device for {}", nic.id)))?;
        devices.fds.push((nic.id.clone(), device));
    }
    if !held.is_empty() {
        devices.functions = Some(held);
    }
    Ok((devices, warnings))
}

/// The bridged networks (host-only and shared NAT) `spec`'s adapters are on, each with
/// the mode the adapters expect and their ids.
pub fn bridge_networks(spec: &VmSpec) -> BTreeMap<String, (Mode, Vec<String>)> {
    let mut networks: BTreeMap<String, (Mode, Vec<String>)> = BTreeMap::new();
    for nic in &spec.nics {
        let (network, mode) = match &nic.network {
            NetworkAttachment::HostOnly { network } => (network, Mode::HostOnly),
            NetworkAttachment::NatNetwork { network, .. } => (network, Mode::Nat),
            _ => continue,
        };
        networks
            .entry(network.clone())
            .or_insert_with(|| (mode, Vec::new()))
            .1
            .push(nic.id.clone());
    }
    networks
}

/// One of vmcraft's interfaces, as the helper lists it.
#[derive(Debug)]
struct Present {
    kind: String,
    owner: Option<u64>,
    nat: bool,
}

/// vmcraft's interfaces, by name.
fn interfaces_now(client: &mut Client) -> Result<HashMap<String, Present>, LaunchError> {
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
            let nat = entry.get("nat").and_then(Value::as_bool) == Some(true);
            Some((name, Present { kind, owner, nat }))
        })
        .collect())
}

/// The upstream DNS servers in a `resolv.conf`, leaving out loopback ones (a local
/// stub such as systemd-resolved's isn't reachable from a VM).
pub fn upstream_dns(resolv_conf: &str) -> Vec<Ipv4Addr> {
    let mut servers = Vec::new();
    for line in resolv_conf.lines() {
        let mut words = line.split_whitespace();
        if words.next() != Some("nameserver") {
            continue;
        }
        if let Some(Ok(address)) = words.next().map(str::parse::<Ipv4Addr>)
            && !address.is_loopback()
            && !address.is_unspecified()
            && !servers.contains(&address)
        {
            servers.push(address);
        }
    }
    servers.truncate(3);
    servers
}

/// The host's upstream DNS servers: systemd-resolved's list when it runs, otherwise
/// `/etc/resolv.conf`.
pub(crate) fn host_dns() -> Vec<Ipv4Addr> {
    for path in ["/run/systemd/resolve/resolv.conf", "/etc/resolv.conf"] {
        let mut text = String::new();
        let read = std::fs::File::open(path)
            .and_then(|file| file.take(64 * 1024).read_to_string(&mut text));
        if read.is_ok() {
            let servers = upstream_dns(&text);
            if !servers.is_empty() {
                return servers;
            }
        }
    }
    Vec::new()
}

impl Bridges {
    /// Makes sure each host-only or shared NAT network `spec` uses has its bridge (with
    /// NAT as the network's mode says), its DHCP server when the network has DHCP, and
    /// a fresh tap for each of the VM's adapters on it. Returns warnings, such as
    /// another firewall that may stop a NAT network reaching out.
    pub fn ensure(&mut self, host: &Host, spec: &VmSpec) -> Result<Vec<String>, LaunchError> {
        let wanted = bridge_networks(spec);
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let registry = Networks::load(&host.networks).map_err(|e| problem(e.to_string()))?;
        // Every network is checked before the helper is asked for anything.
        let mut checked = Vec::new();
        for (name, (mode, adapters)) in wanted {
            let network = registry.get(&name).ok_or_else(|| {
                problem(format!(
                    "the network \"{name}\" doesn't exist on this host; create it, or connect the adapter to another network"
                ))
            })?;
            if network.mode != mode {
                return Err(problem(format!(
                    "\"{name}\" is a {} network, but the adapter is set to {}; connect the adapter again to pick up its mode",
                    network.mode.as_str(),
                    mode.as_str()
                )));
            }
            let subnet = network.subnet.ok_or_else(|| {
                problem(format!(
                    "the {} network \"{name}\" has no subnet",
                    mode.as_str()
                ))
            })?;
            checked.push((name, adapters, network, subnet));
        }
        let mut client = Client::connect(&host.netd_socket).map_err(|e| helper_problem(&e))?;
        if checked
            .iter()
            .any(|(_, _, network, _)| network.mode == Mode::Nat)
        {
            require_protocol(&mut client, NAT_PROTOCOL, "share the host's connection")?;
        }
        let uid = u64::from(nix::unistd::getuid().as_raw());
        let mut warnings = Vec::new();
        for (name, adapters, network, subnet) in checked {
            let bridge = interfaces::bridge(&name);
            let mut present = interfaces_now(&mut client)?;
            match present.get(&bridge).map(|p| p.kind.as_str()) {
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
            let nat = network.mode == Mode::Nat;
            // Only a change asks the helper (and so perhaps for a password). A bridge
            // just made has no NAT yet.
            let was_nat = present.get(&bridge).is_some_and(|p| p.nat);
            if was_nat != nat {
                let request = if nat {
                    Request::NatEnable {
                        name: bridge.clone(),
                    }
                } else {
                    Request::NatDisable {
                        name: bridge.clone(),
                    }
                };
                let result = client.call(&request).map_err(|e| helper_problem(&e))?;
                warnings.extend(blocked_warning(&name, &result));
            } else if nat && let Ok(status) = client.call(&Request::NatStatus) {
                // A firewall set up since NAT was turned on. An older helper can't say.
                warnings.extend(blocked_warning(&name, &status));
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
        Ok(warnings)
    }

    fn start_dhcp(
        &mut self,
        host: &Host,
        network: &Network,
        bridge: &str,
        client: &mut Client,
        present: &HashMap<String, Present>,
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
        // On a host-only network, no router, so a VM's other adapters keep their default
        // route. On a NAT network the host (the first address) routes, and the VMs use
        // the host's own DNS servers.
        let (router, dns) = if network.mode == Mode::Nat {
            (Some(subnet.host()), Some(host_dns()))
        } else {
            (None, None)
        };
        let config = dhcp::Config::new(
            subnet.address(),
            subnet.prefix(),
            subnet.last_host(),
            router,
            dns.clone().unwrap_or_default(),
            if network.mode == Mode::Nat {
                NAT_LEASE_SECONDS
            } else {
                LEASE_SECONDS
            },
        )
        .map_err(|e| problem(format!("the network \"{name}\" can't have DHCP: {e}")))?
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
                dns,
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

    /// Reads the host's DNS servers again, now and then, and tells the NAT networks'
    /// VMs when they changed (the computer joined another network or a VPN).
    pub fn refresh_dns(&mut self) {
        // Only NAT networks have DNS servers to keep up.
        if !self.dhcp.values().any(|running| running.dns.is_some())
            || self.dns_read.is_some_and(|at| at.elapsed() < DNS_EVERY)
        {
            return;
        }
        self.dns_read = Some(Instant::now());
        let now = host_dns();
        // None while the computer is between networks: the old ones may come back.
        if now.is_empty() {
            return;
        }
        for running in self.dhcp.values_mut() {
            if running.dns.as_ref().is_some_and(|dns| *dns != now) {
                running.server.set_dns(now.clone());
                running.dns = Some(now.clone());
            }
        }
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

/// Takes the host ports of `spec`'s forwards on shared NAT networks and leads each to
/// its adapter's guest ([`crate::forwards`]). Adapters on the VM's own NAT leave theirs
/// to QEMU.
pub fn forward_ports(host: &Host, spec: &VmSpec) -> Result<Forwards, LaunchError> {
    let mut forwards = Forwards::default();
    let wanted: Vec<(&spec::Nic, &str)> = spec
        .nics
        .iter()
        .filter_map(|nic| match &nic.network {
            NetworkAttachment::NatNetwork { network, forwards } if !forwards.is_empty() => {
                Some((nic, network.as_str()))
            }
            _ => None,
        })
        .collect();
    if wanted.is_empty() {
        return Ok(forwards);
    }
    let registry = Networks::load(&host.networks).map_err(|e| problem(e.to_string()))?;
    for (nic, name) in wanted {
        let subnet = registry
            .get(name)
            .and_then(|network| network.subnet)
            .ok_or_else(|| problem(format!("the NAT network \"{name}\" has no subnet")))?;
        for forward in nic.network.forwards() {
            let guest = Guest {
                mac: nic.mac.to_string(),
                subnet,
                leases: host.leases_path(name),
            };
            forwards.add(*forward, guest).map_err(problem)?;
        }
    }
    Ok(forwards)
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
    present: &HashMap<String, Present>,
    tap: &str,
    bridge: &str,
    uid: u64,
) -> Result<(), LaunchError> {
    match present.get(tap) {
        None => {}
        Some(p) if p.kind == "tap" && p.owner == Some(uid) => {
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

/// A warning naming the other firewalls' chains the helper found dropping forwarded
/// traffic, from its `nat.enable` result.
fn blocked_warning(network: &str, result: &Value) -> Option<String> {
    let chains: Vec<&str> = result
        .get("blocked_by")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_str)
        .take(8)
        .collect();
    if chains.is_empty() {
        return None;
    }
    Some(format!(
        "Another firewall on this computer drops forwarded traffic ({}), so VMs on \"{network}\" may not reach outside it. Allow forwarding for vmcraft's bridges (vmcb-*) in that firewall.",
        chains.join(", ")
    ))
}

fn io(path: &Path, error: &std::io::Error) -> LaunchError {
    LaunchError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn upstream_dns_skips_local_stubs_and_repeats() {
        let text = "# resolv.conf\nnameserver 127.0.0.53\nnameserver 192.168.1.1\n\
                    nameserver   192.168.1.1\nnameserver fe80::1\nnameserver 0.0.0.0\n\
                    search lan\nnameserver 9.9.9.9 extra\nnameserver 1.1.1.1\nnameserver 8.8.8.8\n";
        assert_eq!(
            upstream_dns(text),
            [
                Ipv4Addr::new(192, 168, 1, 1),
                Ipv4Addr::new(9, 9, 9, 9),
                Ipv4Addr::new(1, 1, 1, 1)
            ]
        );
        assert!(upstream_dns("nameserver 127.0.0.53\n").is_empty());
    }

    #[test]
    fn the_default_route_with_the_lowest_metric_is_found() {
        let routes = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
            wlp2s0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
            enp3s0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
            enp3s0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n\
            tun0\t00000000\t00000000\t0001\t0\t0\t50\t00000000\t0\t0\t0\n";
        assert_eq!(default_route_adapter(routes).as_deref(), Some("enp3s0"));
        assert_eq!(default_route_adapter("Iface\n"), None);
        assert_eq!(default_route_adapter(""), None);
    }

    #[test]
    fn other_firewalls_are_named_in_the_warning() {
        let result = json!({"blocked_by": ["ip filter FORWARD"]});
        let warning = blocked_warning("lab", &result).unwrap();
        assert!(warning.contains("ip filter FORWARD"), "{warning}");
        assert!(blocked_warning("lab", &json!({"blocked_by": []})).is_none());
        assert!(blocked_warning("lab", &json!({})).is_none());
    }
}
