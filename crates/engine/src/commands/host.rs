//! Commands about this host.

use serde_json::json;

use super::{Command, Implementation, Output, Params, always};
use crate::Engine;

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "host.info",
            label: "Host Information",
            description: "Lists what this host offers: QEMU, swtpm, KVM and UEFI firmware.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(info),
        },
        Command {
            id: "host.add",
            label: "Add a Host",
            description: "Adds another host's agent by its address and fingerprint, to manage its VMs here.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Planned("M7"),
        },
    ]
}

fn info(engine: &mut Engine, _params: &Params) -> Output {
    let host = &engine.host;
    Ok(json!({
        "qemu_x86_64": host.qemu_x86_64,
        "qemu_aarch64": host.qemu_aarch64,
        "qemu_img": host.qemu_img,
        "qemu_version": host.qemu_version.map(|(major, minor)| format!("{major}.{minor}")),
        "swtpm": host.swtpm,
        "kvm": host.kvm,
        "firmware": host.firmware.iter().map(|f| json!({
            "name": f.name,
            "description": f.description,
            "secure_boot": f.has("secure-boot"),
            "microsoft_keys": f.has("enrolled-keys"),
        })).collect::<Vec<_>>(),
        "running_vms": engine.running_count(),
    }))
}
