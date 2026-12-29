//! Commands on the host's named networks ([`net::Networks`]) and on which network a VM's
//! adapter uses.
//!
//! Networks are host-wide; a VM's spec names them. Deleting a network is refused while
//! a VM in the library uses it. Changes reach a running VM's network the next time the
//! VM starts.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use bundle::Bundle;
use net::{Mode, Network, NetworkError, Networks, Subnet};
use serde_json::{Map, Value, json};
use spec::{NetworkAttachment, PortForward, Protocol};

use super::vm::{ELSEWHERE, not_template, open_repaired, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::library::Library;

const NAME: ParamSpec = ParamSpec::required(
    "name",
    ParamKind::Text { max_len: 32 },
    "The network's name: lowercase letters, digits and '-', such as lab-nat.",
);
const MODES: &[&str] = &["nat", "host-only", "private", "bridged"];
const SUBNET: ParamSpec = ParamSpec::optional(
    "subnet",
    ParamKind::Text { max_len: 18 },
    "A private IPv4 subnet such as 192.168.100.0/24 (/16 to /29). NAT and host-only networks get a free /24 when none is given; private networks may have none. `none` removes a private network's subnet.",
);
const DHCP: ParamSpec = ParamSpec::optional(
    "dhcp",
    ParamKind::Bool,
    "Whether vmcraft hands out addresses on the network. On by default when it has a subnet.",
);
const ADAPTER: ParamSpec = ParamSpec::optional(
    "adapter",
    ParamKind::Text { max_len: 15 },
    "For a bridged network, the host adapter to bridge to, such as enp3s0. `auto` uses the one with the default route when the VM starts.",
);

const CREATE_PARAMS: &[ParamSpec] = &[
    NAME,
    ParamSpec::required(
        "mode",
        ParamKind::Choice(MODES),
        "nat: VMs reach the internet and see each other. host-only: VMs and this computer only. private: only the VMs on it. bridged: VMs join the host adapter's network.",
    ),
    SUBNET,
    DHCP,
    ADAPTER,
];
const EDIT_PARAMS: &[ParamSpec] = &[NAME, SUBNET, DHCP, ADAPTER];

const ATTACH_PARAMS: &[ParamSpec] = &[
    ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder."),
    ParamSpec::required(
        "network",
        ParamKind::Text { max_len: 32 },
        "`nat` for the VM's own NAT, `disconnected` to unplug the adapter, or the name of one of this host's networks.",
    ),
    ParamSpec::optional(
        "adapter",
        ParamKind::Text { max_len: 32 },
        "The VM's network adapter, by id (such as net0). The first one when not given.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "network.make-defaults",
            label: "Make Default Networks",
            description: "Adds the default networks a new computer gets: a host-only network (VMs and this computer) and a shared NAT network (VMs reach the internet and see each other), each with its own subnet and DHCP. Skips a kind this host already has a network of. Needs no password: the networks are only recorded, and made when a VM first uses one.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(make_defaults_command),
        },
        Command {
            id: "network.list",
            label: "Networks",
            description: "Lists this host's networks, with the VMs in the library that use each.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(list),
        },
        Command {
            id: "network.create",
            label: "New Network",
            description: "Adds a named network to this host for VM adapters to use.",
            shortcut: None,
            params: CREATE_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(create),
        },
        Command {
            id: "network.edit",
            label: "Edit Network",
            description: "Changes a network's subnet, DHCP or host adapter. VMs on it see the change the next time they start.",
            shortcut: None,
            params: EDIT_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(edit),
        },
        Command {
            id: "network.delete",
            label: "Delete Network",
            description: "Removes a network from this host. Refused while a VM in the library uses it.",
            shortcut: None,
            params: &[NAME],
            enabled: always,
            implementation: Implementation::Ready(delete),
        },
        Command {
            id: "vm.network",
            label: "Connect Adapter",
            description: "Connects one of the shut-down VM's network adapters to its own NAT, to one of this host's networks, or to nothing.",
            shortcut: None,
            params: ATTACH_PARAMS,
            enabled: when_changeable,
            implementation: Implementation::Ready(attach),
        },
        Command {
            id: "vm.forward-add",
            label: "Add Port Forward",
            description: "Forwards a port on this computer to a port in the shut-down VM, through one of its NAT adapters. It listens on 127.0.0.1 (this computer only) unless another host address is given.",
            shortcut: None,
            params: FORWARD_ADD_PARAMS,
            enabled: when_changeable,
            implementation: Implementation::Ready(forward_add),
        },
        Command {
            id: "vm.forward-remove",
            label: "Remove Port Forward",
            description: "Removes a port forward from one of the shut-down VM's NAT adapters.",
            shortcut: None,
            params: FORWARD_REMOVE_PARAMS,
            enabled: when_changeable,
            implementation: Implementation::Ready(forward_remove),
        },
    ]
}

const FORWARD_BUNDLE: ParamSpec =
    ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");
const FORWARD_ADAPTER: ParamSpec = ParamSpec::optional(
    "adapter",
    ParamKind::Text { max_len: 32 },
    "The VM's NAT adapter, by id (such as net0). The first NAT adapter when not given.",
);
const PROTOCOL: ParamSpec = ParamSpec::with_default(
    "protocol",
    ParamKind::Choice(&["tcp", "udp"]),
    "tcp",
    "The protocol forwarded.",
);
const HOST_PORT: ParamSpec = ParamSpec::required(
    "host-port",
    ParamKind::Integer { min: 1, max: 65535 },
    "The port on this computer.",
);
const HOST_ADDRESS: ParamSpec = ParamSpec::optional(
    "host-address",
    ParamKind::Text { max_len: 45 },
    "The address on this computer it listens on: 127.0.0.1 by default (this computer only); 0.0.0.0 lets other computers in too.",
);
const FORWARD_ADD_PARAMS: &[ParamSpec] = &[
    FORWARD_BUNDLE,
    HOST_PORT,
    ParamSpec::required(
        "guest-port",
        ParamKind::Integer { min: 1, max: 65535 },
        "The port in the VM.",
    ),
    PROTOCOL,
    HOST_ADDRESS,
    FORWARD_ADAPTER,
];
const FORWARD_REMOVE_PARAMS: &[ParamSpec] = &[
    FORWARD_BUNDLE,
    HOST_PORT,
    PROTOCOL,
    ParamSpec::optional(
        "host-address",
        ParamKind::Text { max_len: 45 },
        "The forward's host address, when two forwards use the same port on different addresses.",
    ),
    FORWARD_ADAPTER,
];

/// Shut down (not suspended, not running anywhere) and not a template.
pub(super) fn when_changeable(
    engine: &Engine,
    arguments: &Map<String, Value>,
) -> Result<(), String> {
    not_template(arguments)?;
    match vm_id(arguments) {
        Some(id) if engine.is_running(&id) => return Err("Shut the VM down first.".into()),
        Some(id) if engine.is_running_elsewhere(&id) => return Err(ELSEWHERE.into()),
        _ => {}
    }
    let suspended = arguments
        .get("bundle")
        .and_then(Value::as_str)
        .and_then(|path| Bundle::open(Path::new(path)).ok())
        .is_some_and(|b| matches!(b.suspended(), Ok(Some(_))));
    if suspended {
        return Err(
            "The VM is suspended: resume it and shut it down, or discard its saved state, first."
                .into(),
        );
    }
    Ok(())
}

/// A refusal the user can act on (a bad name or subnet, a clash) is shown as one; a file
/// that can't be read or written is a failure.
/// The default networks (UI.19): the name each kind gets when free, and the kind.
pub const DEFAULTS: [(&str, Mode); 2] = [("host-only", Mode::HostOnly), ("shared-nat", Mode::Nat)];

/// The default network kinds the registry at `path` has no network of.
pub fn missing_defaults(path: &std::path::Path) -> Vec<Mode> {
    let Ok(networks) = Networks::load(path) else {
        return Vec::new();
    };
    DEFAULTS
        .iter()
        .map(|(_, mode)| *mode)
        .filter(|mode| networks.list().iter().all(|n| n.mode != *mode))
        .collect()
}

/// Adds a network of each default kind the registry at `path` has none of, named
/// after its kind (numbered when the name is taken); the networks added.
pub fn make_defaults(path: &std::path::Path) -> Result<Vec<Network>, NetworkError> {
    Networks::update(path, |networks| {
        let mut made = Vec::new();
        for (name, mode) in DEFAULTS {
            if networks.list().iter().any(|n| n.mode == mode) {
                continue;
            }
            let Some(name) = std::iter::once(name.to_owned())
                .chain((2..100).map(|n| format!("{name}-{n}")))
                .find(|candidate| networks.get(candidate).is_none())
            else {
                continue;
            };
            let network = Network {
                name,
                mode,
                subnet: Some(networks.free_subnet()?),
                dhcp: true,
                host_adapter: None,
            };
            networks.add(network.clone())?;
            made.push(network);
        }
        Ok(made)
    })
}

fn make_defaults_command(engine: &mut Engine, _params: &Params) -> Output {
    let made = make_defaults(&engine.host.networks).map_err(refusal)?;
    let names: Vec<&str> = made.iter().map(|n| n.name.as_str()).collect();
    Ok(json!({
        "made": made.iter().map(|n| describe(n, &[])).collect::<Vec<_>>(),
        "note": if names.is_empty() {
            "This computer already has a host-only and a NAT network.".to_owned()
        } else {
            format!("Made {}.", names.join(" and "))
        },
    }))
}

fn refusal(error: NetworkError) -> CommandError {
    match error {
        NetworkError::Io { .. }
        | NetworkError::TooLarge { .. }
        | NetworkError::Unreadable { .. }
        | NetworkError::Newer { .. } => CommandError::failed(error),
        other => CommandError::Disabled(other.to_string()),
    }
}

/// Why `adapter` can't carry bridged VMs, when it is on this computer now (a missing
/// one may be plugged in later, so it is checked again at start).
fn adapter_problem(adapter: &str) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let sysfs = netd::system::Interfaces::new("/sys");
        if sysfs.exists(adapter) {
            return sysfs.uplink_problem(adapter);
        }
    }
    let _ = adapter;
    None
}

fn check_adapter(adapter: Option<&String>) -> Result<(), CommandError> {
    match adapter.and_then(|adapter| adapter_problem(adapter)) {
        Some(problem) => Err(CommandError::Disabled(format!("{problem}."))),
        None => Ok(()),
    }
}

/// What a bridged network's VMs can't do, shown with it.
const BRIDGED_NOTE: &str = "VMs on a bridged network reach the rest of the network, but not this computer: their connection (macvtap) doesn't pass traffic between a VM and its own host. Add a host-only adapter to reach them from here.";

fn describe(network: &Network, users: &[User]) -> Value {
    let bridged = network.mode == Mode::Bridged;
    json!({
        "name": network.name,
        "mode": network.mode.as_str(),
        "subnet": network.subnet.map(|s| s.to_string()),
        "host_address": network.subnet.map(|s| s.host().to_string()),
        "dhcp": network.dhcp,
        "host_adapter": network.host_adapter,
        "host_reaches_vms": !bridged,
        "note": bridged.then_some(BRIDGED_NOTE),
        "used_by": users
            .iter()
            .filter(|u| u.network == network.name)
            .map(|u| json!({"name": u.vm, "bundle": u.bundle, "adapter": u.adapter}))
            .collect::<Vec<_>>(),
    })
}

/// A VM adapter attached to a named network.
struct User {
    network: String,
    vm: String,
    bundle: PathBuf,
    adapter: String,
}

/// Every adapter of every VM in the library that names a network. Bundles that don't
/// open are skipped: they can't start anyway, and are checked again when they do.
fn users(engine: &Engine) -> Result<Vec<User>, CommandError> {
    let library = Library::load(&engine.host.library).map_err(CommandError::failed)?;
    let mut users = Vec::new();
    for entry in library.entries() {
        let Ok(bundle) = Bundle::open(&entry.bundle) else {
            continue;
        };
        for nic in &bundle.spec().nics {
            if let Some(network) = nic.network.network() {
                users.push(User {
                    network: network.to_owned(),
                    vm: bundle.spec().name.clone(),
                    bundle: entry.bundle.clone(),
                    adapter: nic.id.clone(),
                });
            }
        }
    }
    Ok(users)
}

fn list(engine: &mut Engine, _params: &Params) -> Output {
    let networks = Networks::load(&engine.host.networks).map_err(CommandError::failed)?;
    let users = users(engine)?;
    Ok(json!({
        "networks": networks.list().iter().map(|n| describe(n, &users)).collect::<Vec<_>>(),
    }))
}

/// The `subnet` argument: `Some(None)` for `none`, `None` when not given.
fn subnet_argument(params: &Params) -> Result<Option<Option<Subnet>>, CommandError> {
    match params.text("subnet") {
        None => Ok(None),
        Some("none") => Ok(Some(None)),
        Some(text) => text
            .parse()
            .map(|s| Some(Some(s)))
            .map_err(|e: NetworkError| CommandError::Disabled(e.to_string())),
    }
}

/// The `adapter` argument: `Some(None)` for `auto`, `None` when not given.
fn adapter_argument(params: &Params) -> Option<Option<String>> {
    params
        .text("adapter")
        .map(|text| (text != "auto").then(|| text.to_owned()))
}

fn create(engine: &mut Engine, params: &Params) -> Output {
    let name = params.text("name").unwrap_or_default().to_owned();
    let mode = params
        .text("mode")
        .and_then(Mode::parse)
        .ok_or_else(|| CommandError::Failed("mode is required".into()))?;
    let subnet = subnet_argument(params)?.flatten();
    let host_adapter = adapter_argument(params).flatten();
    check_adapter(host_adapter.as_ref())?;
    let created = Networks::update(&engine.host.networks, |networks| {
        let subnet = match (subnet, mode) {
            (Some(subnet), _) => Some(subnet),
            (None, Mode::Nat | Mode::HostOnly) => Some(networks.free_subnet()?),
            (None, Mode::Private | Mode::Bridged) => None,
        };
        let network = Network {
            name,
            mode,
            subnet,
            dhcp: params.flag("dhcp").unwrap_or(subnet.is_some()),
            host_adapter,
        };
        networks.add(network.clone())?;
        Ok(network)
    })
    .map_err(refusal)?;
    Ok(describe(&created, &[]))
}

fn edit(engine: &mut Engine, params: &Params) -> Output {
    let name = params.text("name").unwrap_or_default().to_owned();
    let subnet = subnet_argument(params)?;
    let adapter = adapter_argument(params);
    check_adapter(adapter.as_ref().and_then(Option::as_ref))?;
    let dhcp = params.flag("dhcp");
    let mut before = None;
    let changed = Networks::update(&engine.host.networks, |networks| {
        let mut network = networks
            .get(&name)
            .cloned()
            .ok_or_else(|| NetworkError::NotFound(name.clone()))?;
        before = Some(network.clone());
        if let Some(subnet) = subnet {
            network.subnet = subnet;
            if subnet.is_none() {
                network.dhcp = false;
            }
        }
        if let Some(dhcp) = dhcp {
            network.dhcp = dhcp;
        }
        if let Some(adapter) = adapter {
            network.host_adapter = adapter;
        }
        networks.replace(network.clone())?;
        Ok(network)
    })
    .map_err(refusal)?;
    let warning = before.and_then(|before| apply_change(engine, &before, Some(&changed)));
    let users = users(engine)?;
    let mut result = describe(&changed, &users);
    if let (Some(warning), Some(object)) = (warning, result.as_object_mut()) {
        object.insert("warning".into(), json!(warning));
    }
    Ok(result)
}

/// What a changed or deleted network leaves on the host: its DHCP server stops (unless
/// a running VM uses it; the change then applies once they stop), and a host-only or
/// NAT network's kept bridge (with its NAT) goes when the subnet changes or the network is deleted.
/// Returns a warning when the bridge couldn't be removed.
fn apply_change(engine: &mut Engine, before: &Network, after: Option<&Network>) -> Option<String> {
    if !matches!(before.mode, Mode::HostOnly | Mode::Nat) || engine.network_in_use(&before.name) {
        return None;
    }
    let settings_changed =
        after.is_none_or(|after| after.subnet != before.subnet || after.dhcp != before.dhcp);
    if !settings_changed {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        engine.bridges_mut().stop(&before.name);
        if after.is_none_or(|after| after.subnet != before.subnet) {
            return crate::bridges::retire_bridge(&engine.host, &before.name);
        }
    }
    None
}

fn delete(engine: &mut Engine, params: &Params) -> Output {
    let name = params.text("name").unwrap_or_default().to_owned();
    let users = users(engine)?;
    let using: Vec<&User> = users.iter().filter(|u| u.network == name).collect();
    if let Some(first) = using.first() {
        let more = match using.len() {
            1 => String::new(),
            n => format!(" and {} other adapter(s)", n.saturating_sub(1)),
        };
        return Err(CommandError::Disabled(format!(
            "{} ({}){more} uses the network {name}; connect it elsewhere first.",
            first.vm, first.adapter
        )));
    }
    let removed = Networks::update(&engine.host.networks, |networks| networks.remove(&name))
        .map_err(refusal)?;
    let mut result = json!({"deleted": removed.name});
    if let (Some(warning), Some(object)) =
        (apply_change(engine, &removed, None), result.as_object_mut())
    {
        object.insert("warning".into(), json!(warning));
    }
    Ok(result)
}

/// What `wanted` connects an adapter to: `nat` (its own NAT, keeping the forwards
/// `current` has), `disconnected`, or one of this host's networks by name.
pub(super) fn attachment(
    engine: &Engine,
    wanted: &str,
    current: Option<&NetworkAttachment>,
) -> Result<NetworkAttachment, CommandError> {
    Ok(match (wanted, current) {
        // Its own NAT again keeps its port forwards.
        ("nat", Some(NetworkAttachment::Nat { forwards })) => NetworkAttachment::Nat {
            forwards: forwards.clone(),
        },
        ("nat", _) => NetworkAttachment::Nat {
            forwards: Vec::new(),
        },
        ("disconnected", _) => NetworkAttachment::Disconnected {},
        (name, _) => {
            let networks = Networks::load(&engine.host.networks).map_err(CommandError::failed)?;
            let network = networks.get(name).ok_or_else(|| {
                CommandError::Disabled(format!(
                    "This host has no network named {name}; see network.list."
                ))
            })?;
            network.mode.attachment(network.name.clone())
        }
    })
}

fn attach(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let wanted = params.text("network").unwrap_or_default();
    let nic = match params.text("adapter") {
        Some(id) => spec.nics.iter_mut().find(|n| n.id == id).ok_or_else(|| {
            CommandError::Disabled(format!("The VM has no network adapter {id}."))
        })?,
        None => spec
            .nics
            .first_mut()
            .ok_or_else(|| CommandError::Disabled("The VM has no network adapter.".into()))?,
    };
    nic.network = attachment(engine, wanted, Some(&nic.network))?;
    let adapter = nic.id.clone();
    let attached = nic.network.clone();
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    Ok(json!({"adapter": adapter, "network": attached}))
}

/// The forwards of the VM's NAT adapter `adapter` (or its first NAT adapter), with the
/// adapter's id, for `change` to edit; the spec is saved when `change` succeeds.
fn change_forwards(
    engine: &Engine,
    params: &Params,
    change: impl FnOnce(&mut Vec<PortForward>) -> Result<Value, CommandError>,
) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let wanted = params.text("adapter");
    let nic = spec
        .nics
        .iter_mut()
        .find(|nic| match wanted {
            Some(id) => nic.id == id,
            None => matches!(nic.network, NetworkAttachment::Nat { .. }),
        })
        .ok_or_else(|| match wanted {
            Some(id) => CommandError::Disabled(format!("The VM has no network adapter {id}.")),
            None => CommandError::Disabled(
                "The VM has no NAT adapter; port forwards belong to its own NAT.".into(),
            ),
        })?;
    let adapter = nic.id.clone();
    let NetworkAttachment::Nat { forwards } = &mut nic.network else {
        return Err(CommandError::Disabled(format!(
            "The adapter {adapter} isn't on the VM's own NAT; port forwards belong to NAT adapters."
        )));
    };
    let mut result = change(forwards)?;
    let after = forwards.clone();
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    if let Some(object) = result.as_object_mut() {
        object.insert("adapter".into(), json!(adapter));
        object.insert("forwards".into(), json!(after));
    }
    Ok(result)
}

fn protocol(params: &Params) -> Protocol {
    match params.text("protocol") {
        Some("udp") => Protocol::Udp,
        _ => Protocol::Tcp,
    }
}

fn port(params: &Params, name: &str) -> Result<u16, CommandError> {
    params
        .integer(name)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| CommandError::Failed(format!("{name} is required")))
}

fn host_address(params: &Params) -> Result<Option<IpAddr>, CommandError> {
    params
        .text("host-address")
        .map(|text| {
            text.parse()
                .map_err(|_| CommandError::Disabled(format!("{text:?} is not an IP address.")))
        })
        .transpose()
}

/// The lowest port a user may listen on (`net.ipv4.ip_unprivileged_port_start`);
/// 1024 when it can't be read.
fn first_unprivileged_port() -> u16 {
    std::fs::read_to_string("/proc/sys/net/ipv4/ip_unprivileged_port_start")
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(1024)
}

fn forward_add(engine: &mut Engine, params: &Params) -> Output {
    let forward = PortForward {
        protocol: protocol(params),
        host_address: host_address(params)?.unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
        host_port: port(params, "host-port")?,
        guest_port: port(params, "guest-port")?,
    };
    if forward.host_address.is_ipv6() {
        return Err(CommandError::Disabled(
            "Port forwards listen on IPv4 addresses for now, such as 127.0.0.1 or 0.0.0.0.".into(),
        ));
    }
    let lowest = first_unprivileged_port();
    if forward.host_port < lowest {
        return Err(CommandError::Disabled(format!(
            "Ports below {lowest} need root on this host; pick {lowest} or above."
        )));
    }
    change_forwards(engine, params, |forwards| {
        let clash = forwards.iter().any(|f| {
            f.protocol == forward.protocol
                && f.host_port == forward.host_port
                && f.host_address == forward.host_address
        });
        if clash {
            return Err(CommandError::Disabled(format!(
                "The adapter already forwards {} port {}.",
                params.text("protocol").unwrap_or("tcp"),
                forward.host_port
            )));
        }
        if forwards.len() >= spec::MAX_FORWARDS {
            return Err(CommandError::Disabled(format!(
                "An adapter has at most {} port forwards.",
                spec::MAX_FORWARDS
            )));
        }
        forwards.push(forward);
        Ok(json!({"added": forward}))
    })
}

fn forward_remove(engine: &mut Engine, params: &Params) -> Output {
    let protocol = protocol(params);
    let host_port = port(params, "host-port")?;
    let address = host_address(params)?;
    change_forwards(engine, params, |forwards| {
        let matching: Vec<PortForward> = forwards
            .iter()
            .filter(|f| {
                f.protocol == protocol
                    && f.host_port == host_port
                    && address.is_none_or(|a| f.host_address == a)
            })
            .copied()
            .collect();
        match matching.as_slice() {
            [] => Err(CommandError::Disabled(format!(
                "The adapter has no {} forward on port {host_port}.",
                params.text("protocol").unwrap_or("tcp")
            ))),
            [one] => {
                forwards.retain(|f| f != one);
                Ok(json!({"removed": one}))
            }
            _ => Err(CommandError::Disabled(format!(
                "More than one forward uses port {host_port}; give host-address too."
            ))),
        }
    })
}
