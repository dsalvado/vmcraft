//! Network adapters (HW.3): adding one to a shut-down VM (model, a MAC made or given,
//! and what it connects to) and removing one.

use serde_json::{Value, json};
use spec::{MacAddress, Nic, NicModel, VmSpec};

use super::vm::open_repaired;
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params};
use crate::Engine;

/// The most network adapters a VM takes.
pub const MAX_NICS: usize = 8;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const ADD_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "network",
        ParamKind::Text { max_len: 64 },
        "What it connects to: nat (its own NAT, the default), disconnected, or one of this host's networks by name (network.list).",
    ),
    ParamSpec::optional(
        "model",
        ParamKind::Choice(&["virtio-net", "e1000e"]),
        "The adapter the guest sees. Default: as the VM's first adapter, else virtio-net.",
    ),
    ParamSpec::optional(
        "mac",
        ParamKind::Text { max_len: 17 },
        "Its MAC address, such as 52:54:00:12:34:56 (a unicast address no other adapter of the VM has). Default: a new one.",
    ),
];

const REMOVE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "adapter",
        ParamKind::Text { max_len: 64 },
        "The adapter's id, such as net1.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.nic-add",
            label: "Add Network Adapter",
            description: "Adds a network adapter to the shut-down VM, on its own NAT or one of this host's networks.",
            shortcut: None,
            params: ADD_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(add),
        },
        Command {
            id: "vm.nic-remove",
            label: "Remove Network Adapter",
            description: "Removes a network adapter, with its port forwards, from the shut-down VM.",
            shortcut: None,
            params: REMOVE_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(remove),
        },
    ]
}

/// The first `netN` id no adapter of the VM has.
fn free_id(spec: &VmSpec) -> String {
    (0..)
        .map(|n| format!("net{n}"))
        .find(|id| !spec.nics.iter().any(|nic| &nic.id == id))
        .unwrap_or_else(|| "net".into())
}

/// A new locally administered MAC in QEMU's range, which no adapter of `spec` has.
fn new_mac(spec: &VmSpec) -> Result<MacAddress, CommandError> {
    for _ in 0..64 {
        let mut tail = [0_u8; 3];
        getrandom::fill(&mut tail).map_err(|e| CommandError::Failed(e.to_string()))?;
        let [a, b, c] = tail;
        let mac = MacAddress::new([0x52, 0x54, 0x00, a, b, c]).map_err(CommandError::failed)?;
        if !spec.nics.iter().any(|nic| nic.mac == mac) {
            return Ok(mac);
        }
    }
    Err(CommandError::Failed("no free MAC address".into()))
}

fn add(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    if spec.nics.len() >= MAX_NICS {
        return Err(CommandError::Disabled(format!(
            "A VM has at most {MAX_NICS} network adapters."
        )));
    }
    let network =
        super::network::attachment(engine, params.text("network").unwrap_or("nat"), None)?;
    let mac = match params.text("mac") {
        Some(text) => {
            let mac: MacAddress = text.parse().map_err(|e: spec::MacError| {
                CommandError::BadArguments(vec![format!("mac: {e}")])
            })?;
            if spec.nics.iter().any(|nic| nic.mac == mac) {
                return Err(CommandError::BadArguments(vec![format!(
                    "Another adapter of the VM has the MAC {mac}."
                )]));
            }
            mac
        }
        None => new_mac(&spec)?,
    };
    let model = match params.text("model") {
        Some("e1000e") => NicModel::E1000e,
        Some(_) => NicModel::VirtioNet,
        None => spec
            .nics
            .first()
            .map_or(NicModel::VirtioNet, |nic| nic.model),
    };
    let id = free_id(&spec);
    spec.nics.push(Nic {
        id: id.clone(),
        model,
        mac,
        network,
        connect_at_power_on: true,
        sr_iov: false,
    });
    spec.validate()
        .map_err(|e| CommandError::BadArguments(vec![e.to_string()]))?;
    bundle
        .save_spec(spec.clone())
        .map_err(CommandError::failed)?;
    log::info!("VM {}: network adapter {id} added", spec.name);
    Ok(json!({"added": id, "adapters": adapters(&spec)}))
}

fn remove(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let id = params.text("adapter").unwrap_or_default();
    let mut spec = bundle.spec().clone();
    let before = spec.nics.len();
    spec.nics.retain(|nic| nic.id != id);
    if spec.nics.len() == before {
        return Err(CommandError::Disabled(format!(
            "The VM has no network adapter {id:?}."
        )));
    }
    bundle
        .save_spec(spec.clone())
        .map_err(CommandError::failed)?;
    log::info!("VM {}: network adapter {id} removed", spec.name);
    Ok(json!({"removed": id, "adapters": adapters(&spec)}))
}

fn adapters(spec: &VmSpec) -> Value {
    json!(
        spec.nics
            .iter()
            .map(
                |nic| json!({"id": nic.id, "model": nic.model, "mac": nic.mac.to_string(),
                              "network": nic.network})
            )
            .collect::<Vec<_>>()
    )
}
