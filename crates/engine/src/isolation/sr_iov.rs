//! SR-IOV network adapters through the helper (`netd`, M8.8).
//!
//! An adapter on a bridged network set to SR-IOV gets, on a fresh start, a free
//! virtual function of the network's host adapter instead of a macvtap: the helper
//! binds it to `vfio-pci` with the adapter's MAC address and gives this user its IOMMU
//! group, and QEMU gets it whole (`-device vfio-pci`). Where none can be had (no free
//! function, none turned on, the helper too old, a resumed or reverted VM, whose saved
//! state has the bridged adapter), the adapter uses its bridged network as usual and
//! the start says why. While a VM has a function, it can't be suspended or have
//! snapshots with memory: the generic `vfio-pci` driver can't save a device's state.

use std::path::{Path, PathBuf};

use netd::client::Client;
use netd::proto::Request;
use serde_json::Value;
use uuid::Uuid;

/// The helper's protocol with SR-IOV.
pub const SR_IOV_PROTOCOL: u64 = 8;
/// What VFIO may pin beyond the VM's memory (firmware, device memory), in MiB.
pub const MEMLOCK_MARGIN_MIB: u64 = 1024;

fn too_old() -> String {
    "the system components are too old to give VMs SR-IOV virtual functions; install them again (host.setup)".into()
}

fn connect(socket: &Path) -> Result<Client, String> {
    let mut client = Client::connect(socket).map_err(|e| e.to_string())?;
    if protocol(&mut client) < SR_IOV_PROTOCOL {
        return Err(too_old());
    }
    Ok(client)
}

/// The helper's protocol version, 0 when it can't say.
pub fn protocol(client: &mut Client) -> u64 {
    client
        .call(&Request::Hello)
        .ok()
        .and_then(|hello| hello.get("protocol").and_then(Value::as_u64))
        .unwrap_or(0)
}

/// The adapters VMs may be bridged onto that have virtual functions: how many are on,
/// free and held, and whether the `vfio-pci` driver is loaded.
pub fn status(socket: &Path) -> Result<Value, String> {
    connect(socket)?
        .call(&Request::SrIovStatus)
        .map_err(|e| e.to_string())
}

/// Turns on `count` virtual functions of `adapter` (0: off), again after each reboot;
/// asks for an administrator's password.
pub fn enable(socket: &Path, adapter: &str, count: u32) -> Result<Value, String> {
    connect(socket)?
        .call(&Request::SrIovEnable {
            adapter: adapter.to_owned(),
            count,
        })
        .map_err(|e| e.to_string())
}

/// A virtual function an adapter of a starting VM has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    /// The VM's adapter.
    pub nic: String,
    /// The host adapter it is a function of.
    pub adapter: String,
    /// Its PCI address, which QEMU is given.
    pub address: String,
}

/// The virtual functions a VM holds; given back to the host when dropped.
#[derive(Debug)]
pub struct Functions {
    socket: PathBuf,
    vm: Uuid,
    list: Vec<Function>,
}

impl Functions {
    pub fn new(socket: PathBuf, vm: Uuid) -> Self {
        Self {
            socket,
            vm,
            list: Vec::new(),
        }
    }

    pub fn push(&mut self, function: Function) {
        self.list.push(function);
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn list(&self) -> &[Function] {
        &self.list
    }

    /// The function adapter `nic` has, if it has one.
    pub fn get(&self, nic: &str) -> Option<&Function> {
        self.list.iter().find(|function| function.nic == nic)
    }

    /// Plugs adapter `nic`'s cable in or pulls it out, through its function's link.
    pub fn link(&self, nic: &str, up: bool) -> Result<(), String> {
        connect(&self.socket)?
            .call(&Request::SrIovLink {
                vm: self.vm.to_string(),
                nic: nic.to_owned(),
                up,
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

impl Drop for Functions {
    fn drop(&mut self) {
        if !self.list.is_empty() {
            release(&self.socket, self.vm);
        }
    }
}

/// Asks for a free virtual function of `adapter` for VM `vm`'s adapter `nic`, which has
/// `memory_mib` of memory.
pub fn open(
    client: &mut Client,
    vm: Uuid,
    nic: &spec::Nic,
    adapter: &str,
    memory_mib: u64,
) -> Result<Function, String> {
    let reply = client
        .call(&Request::SrIovOpen {
            vm: vm.to_string(),
            nic: nic.id.clone(),
            adapter: adapter.to_owned(),
            mac: nic.mac.to_string(),
            memlock_mib: memory_mib.saturating_add(MEMLOCK_MARGIN_MIB),
        })
        .map_err(|e| e.to_string())?;
    let address = reply
        .get("address")
        .and_then(Value::as_str)
        .filter(|address| netd::sriov::is_pci_address(address))
        .ok_or("the helper named no PCI address")?;
    Ok(Function {
        nic: nic.id.clone(),
        adapter: adapter.to_owned(),
        address: address.to_owned(),
    })
}

/// Gives VM `vm`'s virtual functions back to the host. Best effort: the helper also
/// gives back a function no process has open.
pub fn release(socket: &Path, vm: Uuid) {
    let released = connect(socket).and_then(|mut client| {
        client
            .call(&Request::SrIovRelease { vm: vm.to_string() })
            .map_err(|e| e.to_string())
    });
    if let Err(e) = released {
        log::debug!("VM {vm}'s virtual functions not given back yet: {e}");
    }
}

/// Why running VM `id` can't save its memory, if it has virtual functions.
pub fn memory_blocker(engine: &crate::Engine, id: &Uuid) -> Option<String> {
    let functions = engine.running(id)?.functions()?;
    let names: Vec<String> = functions
        .list()
        .iter()
        .map(|f| format!("{} on {}", f.nic, f.adapter))
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "The VM has network adapters on SR-IOV virtual functions ({}), whose state is in the host's network card, outside the VM. Shut the VM down instead.",
            names.join(", ")
        )
    })
}
