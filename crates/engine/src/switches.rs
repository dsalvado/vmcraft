//! The switches of private networks, run inside this process (the host agent, normally).
//!
//! A network's switch starts when the first VM on it starts, and stops once no adapter
//! is connected and none of this process's VMs uses it. Its socket is
//! `<runtime folder>/networks/<name>.sock`, and `<name>.lock` beside it is held while a
//! process runs the switch, so a second vmcraft process (a CLI run without the agent)
//! uses the running switch instead of starting another.
//!
//! A network's settings (subnet, DHCP) are read when its switch starts: a change made
//! while VMs use the network applies once they have all stopped.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use net::{Mode, Networks};
use spec::{NetworkAttachment, VmSpec};
use switch::{Dhcp, Switch};

use crate::host::{self, Host};
use crate::launcher::LaunchError;

/// How long a DHCP lease lasts. Guests renew at half of it.
pub const LEASE_SECONDS: u32 = 3600;

#[derive(Debug, Default)]
pub struct Switches {
    running: HashMap<String, Running>,
}

#[derive(Debug)]
struct Running {
    switch: Switch,
    _lock: File,
}

/// The private networks `spec`'s adapters are on.
pub fn private_networks(spec: &VmSpec) -> BTreeSet<String> {
    spec.nics
        .iter()
        .filter_map(|nic| match &nic.network {
            NetworkAttachment::Private { network } => Some(network.clone()),
            _ => None,
        })
        .collect()
}

fn problem(text: String) -> LaunchError {
    LaunchError::Network(text)
}

impl Switches {
    /// Makes sure every private network `spec` uses has a switch, this process's or
    /// another's, checking each against the host's network registry.
    pub fn ensure(&mut self, host: &Host, spec: &VmSpec) -> Result<(), LaunchError> {
        let wanted = private_networks(spec);
        if wanted.is_empty() {
            return Ok(());
        }
        let registry = Networks::load(&host.networks).map_err(|e| problem(e.to_string()))?;
        for name in wanted {
            let network = registry.get(&name).ok_or_else(|| {
                problem(format!(
                    "the network \"{name}\" doesn't exist on this host; create it, or connect the adapter to another network"
                ))
            })?;
            if network.mode != Mode::Private {
                return Err(problem(format!(
                    "\"{name}\" is a {} network, but the adapter is set to private; connect the adapter again to pick up its mode",
                    network.mode.as_str()
                )));
            }
            if self.running.contains_key(&name) {
                continue;
            }
            let dir = host.switch_dir();
            for folder in [host.runtime_root.as_path(), dir.as_path()] {
                host::ensure_private_dir(folder).map_err(|e| io(folder, &e))?;
            }
            let lock_path = dir.join(format!("{name}.lock"));
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&lock_path)
                .map_err(|e| io(&lock_path, &e))?;
            match lock.try_lock() {
                Ok(()) => {}
                // Another vmcraft process runs this network's switch.
                Err(TryLockError::WouldBlock) => continue,
                Err(TryLockError::Error(e)) => return Err(io(&lock_path, &e)),
            }
            let dhcp = match network.subnet {
                Some(subnet) if network.dhcp => Some(Dhcp {
                    config: dhcp::Config::new(
                        subnet.address(),
                        subnet.prefix(),
                        subnet.host(),
                        None,
                        Vec::new(),
                        LEASE_SECONDS,
                    )
                    .map_err(|e| problem(format!("the network \"{name}\" can't have DHCP: {e}")))?,
                    leases: Some(host.leases_path(&name)),
                }),
                _ => None,
            };
            let socket = host.switch_socket(&name);
            let switch = Switch::start(&socket, dhcp).map_err(|e| io(&socket, &e))?;
            self.running.insert(
                name,
                Running {
                    switch,
                    _lock: lock,
                },
            );
        }
        Ok(())
    }

    /// Stops switches with no adapter connected whose network isn't in `in_use`.
    pub fn stop_idle(&mut self, in_use: &HashSet<String>) {
        self.running
            .retain(|name, running| in_use.contains(name) || running.switch.ports() > 0);
    }

    /// Stops every switch.
    pub fn stop_all(&mut self) {
        self.running.clear();
    }

    /// The networks whose switch this process runs.
    pub fn names(&self) -> Vec<&str> {
        self.running.keys().map(String::as_str).collect()
    }

    /// Network `name`'s switch, if this process runs it.
    pub fn get(&self, name: &str) -> Option<&Switch> {
        self.running.get(name).map(|running| &running.switch)
    }
}

fn io(path: &Path, error: &std::io::Error) -> LaunchError {
    LaunchError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}
