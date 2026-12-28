//! The network new VMs join when none is chosen: the shared NAT network the system
//! setup makes, which is much faster than a VM's own NAT, wherever it works.
//!
//! A VM's own NAT runs inside QEMU and needs nothing from the computer. A shared NAT
//! network needs the network helper, one administrator's password to make its bridge,
//! and a host firewall that lets it through. The setup (`host.setup`) makes it with the
//! password it asks for anyway, and [`ready`] checks it before each new VM is made, so
//! making or starting a VM never asks for a password it didn't before, and a computer
//! where the fast network can't work keeps the VM's own NAT, with the reason said.

use std::net::Ipv4Addr;

use net::{Mode, Network, Networks, Subnet};

use crate::guest_tools::HostSettings;
use crate::host::Host;

/// The network's name; a number follows it when another user of this computer has one.
const NAME: &str = "shared-nat";
/// How many names are tried.
const NAMES: u32 = 32;

/// Why new VMs get their own NAT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotReady {
    /// The setup hasn't made the network, or it is gone; the setup makes it.
    SetUp(String),
    /// It is there, but something on this computer stops it working.
    Blocked(String),
}

impl NotReady {
    pub fn why(&self) -> &str {
        match self {
            Self::SetUp(why) | Self::Blocked(why) => why,
        }
    }
}

/// The networks this computer is on, from `/proc/net/route` (`routes`, its text),
/// leaving out vmcraft's own bridges and default routes: each a network and its mask.
fn host_networks(routes: &str) -> Vec<(u32, u32)> {
    // Little-endian hexadecimal, as the kernel prints addresses.
    let number = |text: &str| u32::from_str_radix(text, 16).ok().map(u32::swap_bytes);
    routes
        .lines()
        .skip(1)
        .take(4096)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let ours = fields
                .first()?
                .starts_with(vm_core::branding::INTERFACE_PREFIX);
            let mask = number(fields.get(7)?)?;
            (!ours && mask != 0).then_some((number(fields.get(1)?)?, mask))
        })
        .collect()
}

/// Whether `subnet` shares addresses with one of `networks`.
fn overlaps(subnet: Subnet, networks: &[(u32, u32)]) -> bool {
    let own_mask = u32::MAX
        .checked_shl(32_u32.saturating_sub(u32::from(subnet.prefix())))
        .unwrap_or(0);
    let own = u32::from(subnet.address());
    networks
        .iter()
        .any(|(network, mask)| (own ^ network) & own_mask & mask == 0)
}

fn routes() -> String {
    use std::io::Read as _;
    let mut text = String::new();
    let _ = std::fs::File::open("/proc/net/route")
        .and_then(|file| file.take(256 * 1024).read_to_string(&mut text));
    text
}

/// The first /24 from 192.168.100.0 up that no network of `here` nor of this computer
/// (`taken`) uses.
fn free_subnet(here: &Networks, taken: &[(u32, u32)]) -> Option<Subnet> {
    (100..=254_u8)
        .filter_map(|third| Subnet::new(Ipv4Addr::new(192, 168, third, 0), 24).ok())
        .find(|candidate| {
            !overlaps(*candidate, taken)
                && !here
                    .list()
                    .iter()
                    .filter_map(|network| network.subnet)
                    .any(|used| used.overlaps(*candidate))
        })
}

/// The network the settings name, when the registry still has it as the setup made it.
fn chosen(host: &Host) -> Option<Network> {
    let name = HostSettings::load(&host.settings).ok()?.default_network?;
    let networks = Networks::load(&host.networks).ok()?;
    networks
        .get(&name)
        .filter(|network| network.mode == Mode::Nat && network.dhcp)
        .cloned()
}

/// The network new VMs join, checked to work now, or why they get their own NAT.
/// Asks for no password and changes nothing.
#[cfg(target_os = "linux")]
pub fn ready(host: &Host) -> Result<String, NotReady> {
    use netd::{Client, Request};
    use serde_json::Value;

    let set_up = |why: &str| NotReady::SetUp(why.to_owned());
    let missing = "The fast shared network isn't set up on this computer yet.";
    let network = chosen(host).ok_or_else(|| set_up(missing))?;
    let subnet = network.subnet.ok_or_else(|| set_up(missing))?;
    let mut client = Client::connect(&host.netd_socket).map_err(|e| {
        NotReady::SetUp(format!(
            "The fast shared network needs the network helper: {e}."
        ))
    })?;
    crate::bridges::require_protocol(&mut client, NAT_STATUS_PROTOCOL, "check the shared network")
        .map_err(|e| NotReady::SetUp(format!("{e}.")))?;
    if !shares(&mut client, &network.name) {
        return Err(set_up(missing));
    }
    let status = client
        .call(&Request::NatStatus)
        .map_err(|e| NotReady::Blocked(format!("The shared network couldn't be checked: {e}.")))?;
    let blocked: Vec<&str> = status
        .get("blocked_by")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(8)
        .collect();
    if !blocked.is_empty() {
        return Err(NotReady::Blocked(format!(
            "Another firewall on this computer drops the shared network's traffic ({}).",
            blocked.join(", ")
        )));
    }
    if overlaps(subnet, &host_networks(&routes())) {
        return Err(NotReady::Blocked(format!(
            "This computer is on a network that uses the shared network's addresses ({subnet})."
        )));
    }
    if crate::bridges::host_dns().is_empty() {
        return Err(NotReady::Blocked(
            "This computer's DNS servers aren't ones VMs on the shared network can reach.".into(),
        ));
    }
    Ok(network.name)
}

#[cfg(not(target_os = "linux"))]
pub fn ready(_host: &Host) -> Result<String, NotReady> {
    Err(NotReady::Blocked(
        "Shared networks are for Linux hosts for now.".into(),
    ))
}

/// The first helper protocol with `nat.status`.
#[cfg(target_os = "linux")]
const NAT_STATUS_PROTOCOL: u64 = 9;

/// Whether the helper has network `name`'s bridge, sharing the host's connection.
#[cfg(target_os = "linux")]
fn shares(client: &mut netd::Client, name: &str) -> bool {
    use serde_json::Value;

    let bridge = net::interfaces::bridge(name);
    client.call(&netd::Request::List).is_ok_and(|listed| {
        listed
            .get("interfaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|entry| {
                entry.get("name").and_then(Value::as_str) == Some(bridge.as_str())
                    && entry.get("nat").and_then(Value::as_bool) == Some(true)
            })
    })
}

/// The network the setup is to make: the one there was, else a new one whose name and
/// subnet nothing here uses. `None` when none is free or the networks can't be read.
#[cfg(target_os = "linux")]
pub fn plan(host: &Host) -> Option<Network> {
    if let Some(network) = chosen(host) {
        return Some(network);
    }
    let here = Networks::load(&host.networks).ok()?;
    // Bridges are the whole computer's: one of the same name is another user's.
    let sysfs = host.sysfs.join("class/net");
    let name = (1..=NAMES)
        .map(|n| match n {
            1 => NAME.to_owned(),
            n => format!("{NAME}-{n}"),
        })
        .find(|name| {
            here.get(name).is_none() && !sysfs.join(net::interfaces::bridge(name)).exists()
        })?;
    // Another user's bridge is a network this computer is on, but `host_networks`
    // leaves vmcraft's out, so all routes count here.
    let taken = host_networks(&routes().replace(vm_core::branding::INTERFACE_PREFIX, "other"));
    let network = Network {
        name,
        mode: Mode::Nat,
        subnet: Some(free_subnet(&here, &taken)?),
        dhcp: true,
        host_adapter: None,
    };
    network.check().is_ok().then_some(network)
}

/// After the setup: when the helper made `network`, adds it to this user's networks and
/// makes it the one new VMs join.
#[cfg(target_os = "linux")]
pub fn adopt(host: &Host, network: &Network) -> Result<(), String> {
    let mut client = netd::Client::connect(&host.netd_socket).map_err(|e| e.to_string())?;
    if !shares(&mut client, &network.name) {
        return Err("the network helper didn't make it".into());
    }
    Networks::update(&host.networks, |networks| {
        if networks.get(&network.name).is_none() {
            networks.add(network.clone())?;
        }
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    let mut settings = HostSettings::load_to_change(&host.settings)?;
    settings.default_network = Some(network.name.clone());
    settings.save(&host.settings)
}

#[cfg(test)]
#[path = "default_network/tests.rs"]
mod tests;
