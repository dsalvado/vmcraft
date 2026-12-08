//! The engine: runs VMs and holds the command registry every front end uses.
//!
//! - [`commands`]: every user-visible action, with its parameters and enabled check.
//! - [`host`]: what this host offers (QEMU, swtpm, KVM, firmware, a runtime folder).
//! - [`firmware`]: UEFI firmware chosen through QEMU's firmware descriptors.
//! - [`cmdline`]: a VM spec turned into QEMU's command line.
//! - [`launcher`]: starting and stopping a VM.
//! - [`disk`]: creating disk images.
//! - [`library`]: the VMs the user has opened or made.

pub mod clone;
pub mod cmdline;
#[cfg(unix)]
pub mod commands;
pub mod delete;
pub mod disk;
pub mod firmware;
pub mod host;
#[cfg(unix)]
pub mod launcher;
pub mod library;
pub mod linked;
pub mod snapshot;
pub mod template;

#[cfg(unix)]
pub use engine_state::Engine;

#[cfg(unix)]
mod engine_state {
    use std::collections::HashMap;

    use uuid::Uuid;

    use crate::host::Host;
    use crate::launcher::RunningVm;

    /// The state commands run against: this host, and the VMs it is running.
    #[derive(Debug)]
    pub struct Engine {
        pub host: Host,
        running: HashMap<Uuid, RunningVm>,
    }

    impl Engine {
        pub fn new(host: Host) -> Self {
            Self {
                host,
                running: HashMap::new(),
            }
        }

        /// An engine with nothing installed and a runtime folder that is never made.
        pub fn for_tests() -> Self {
            Self::new(Host::empty(
                std::env::temp_dir().join("vmcraft-tests-unused"),
            ))
        }

        pub fn is_running(&self, id: &Uuid) -> bool {
            self.running.contains_key(id)
        }

        /// Whether another process (another `vmcraft` command) runs this VM. This engine
        /// can't control it: QMP serves one client, the process that started the VM.
        pub fn is_running_elsewhere(&self, id: &Uuid) -> bool {
            !self.is_running(id) && crate::launcher::is_owned_elsewhere(&self.host.runtime_root, id)
        }

        /// How many VMs this engine is running.
        pub fn running_count(&self) -> usize {
            self.running.len()
        }

        pub(crate) fn running_mut(&mut self, id: &Uuid) -> Option<&mut RunningVm> {
            self.running.get_mut(id)
        }

        pub(crate) fn insert_running(&mut self, id: Uuid, vm: RunningVm) {
            self.running.insert(id, vm);
        }

        pub(crate) fn take_running(&mut self, id: &Uuid) -> Option<RunningVm> {
            self.running.remove(id)
        }

        /// Asks every guest to shut down, waits up to `grace` for them, then powers off
        /// the rest. Used when the host agent stops.
        pub fn shut_down_all(&mut self, grace: std::time::Duration) {
            for vm in self.running.values_mut() {
                let _ = vm.request_shutdown();
            }
            let start = std::time::Instant::now();
            while !self.running.is_empty() && start.elapsed() < grace {
                std::thread::sleep(std::time::Duration::from_millis(200));
                self.reap_exited();
            }
            for (_, vm) in self.running.drain() {
                let _ = vm.power_off();
            }
        }

        /// Forgets VMs whose QEMU has exited (the guest shut down), returning their ids.
        pub fn reap_exited(&mut self) -> Vec<Uuid> {
            let exited: Vec<Uuid> = self
                .running
                .iter_mut()
                .filter_map(|(id, vm)| vm.has_exited().then_some(*id))
                .collect();
            for id in &exited {
                self.running.remove(id);
            }
            exited
        }
    }
}
