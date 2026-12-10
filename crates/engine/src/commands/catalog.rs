//! Commands about the OS catalog.

use super::{Command, Implementation, Output, Params, always};
use crate::Engine;

pub fn commands() -> Vec<Command> {
    vec![Command {
        id: "catalog.list",
        label: "Operating Systems",
        description: "Lists the operating systems the New VM form offers: each with its id (vm.create's os), name, family, defaults (processors, memory, disk, firmware, TPM) and sources: cloud-image (the publisher's image, downloaded and verified) and iso (a live or installer ISO on this computer; for Windows, the only one).",
        shortcut: None,
        params: &[],
        enabled: always,
        implementation: Implementation::Ready(list),
    }]
}

fn list(_: &mut Engine, _: &Params) -> Output {
    Ok(crate::catalog::to_json())
}
