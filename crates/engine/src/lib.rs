//! The engine: runs VMs and holds the command registry every front end uses.
//!
//! - [`commands`]: every user-visible action, with its parameters and enabled check.
//! - [`host`]: what this host offers (QEMU, swtpm, KVM, firmware, a runtime folder).
//! - [`firmware`]: UEFI firmware chosen through QEMU's firmware descriptors.
//! - [`guest_tools`]: the guest tools this host can offer (the virtio-win ISO).
//! - [`cmdline`]: a VM spec turned into QEMU's command line.
//! - [`launcher`]: starting and stopping a VM.
//! - [`disk`]: creating disk images.
//! - [`library`]: the VMs the user has opened or made.
//! - [`switches`]: the switches of private networks.
//! - [`bridges`]: host-only and shared NAT networks' bridges, taps and DHCP.
//! - [`forwards`]: port forwards into VMs on shared NAT networks.
//! - [`default_network`]: the network new VMs join when none is chosen.
//! - [`autostart`]: starting VMs with the host, in order.
//! - [`virtiofs`]: shared folders' virtiofsd.
//! - [`transfer`]: files copied into a running guest (drag-and-drop on the console).
//! - [`jobs`]: long commands running in the background, with progress and cancel.

pub mod addresses;
pub mod autologin;
pub mod autostart;
#[cfg(target_os = "linux")]
pub mod bridges;
pub mod catalog;
pub mod clock;
pub mod clone;
pub mod cloud_init;
pub mod cmdline;
#[cfg(unix)]
pub mod commands;
pub mod compat;
pub mod connect;
#[cfg(unix)]
pub mod default_network;
pub mod delete;
pub mod disk;
pub mod download;
pub mod encryption;
pub mod export_ova;
pub mod firmware;
#[cfg(target_os = "linux")]
pub mod forwards;
pub mod guest_tools;
pub mod host;
pub mod host_sound;
pub mod image_cache;
pub mod import_ovf;
pub mod import_vmx;
pub mod isolation;
pub mod jobs;
#[cfg(unix)]
pub mod launcher;
pub mod library;
pub mod linked;
pub mod move_in;
pub mod move_out;
pub mod problems;
pub mod readiness;
pub mod shares;
pub mod snapshot;
#[cfg(unix)]
pub mod switches;
pub mod template;
#[cfg(test)]
mod test_agent;
pub mod tools_install;
pub mod tools_status;
#[cfg(unix)]
pub mod transfer;
pub mod usb_access;
pub mod usb_attach;
pub mod virtiofs;
pub mod vm_log;
pub mod windows_install;

#[cfg(unix)]
pub use engine_state::Engine;

#[cfg(unix)]
mod engine_state {
    use std::collections::{HashMap, HashSet};

    use spec::VmSpec;
    use uuid::Uuid;

    use crate::host::Host;
    use crate::launcher::{LaunchError, RunningVm};
    use crate::switches::Switches;

    /// How long jobs get to clean up after being cancelled when the engine shuts down.
    const JOB_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

    /// The state commands run against: this host, and the VMs it is running.
    #[derive(Debug)]
    pub struct Engine {
        pub host: Host,
        running: HashMap<Uuid, RunningVm>,
        switches: Switches,
        #[cfg(target_os = "linux")]
        bridges: crate::bridges::Bridges,
        /// Files being copied into running guests, and those copied lately.
        transfers: crate::transfer::Transfers,
        /// Guest tools being installed, and each VM's latest install.
        installs: crate::tools_install::Installs,
        /// Catalog images being downloaded, and each OS's latest download.
        downloads: crate::download::Downloads,
        /// What downloads go through: HTTPS, or a fake in tests.
        fetch: std::sync::Arc<dyn crate::download::Fetch>,
        /// Long commands running in the background ([`crate::jobs`]).
        jobs: crate::jobs::Jobs,
        /// The periodic look at the running VMs' options ([`crate::commands::options`]).
        housekeeping: crate::commands::options::Housekeeping,
        /// Huge pages to give back for VMs that stopped, until their QEMU has freed
        /// them or a minute has passed ([`crate::isolation::give_back`]).
        pages_due: Vec<(crate::isolation::Pages, Uuid, std::time::Instant)>,
    }

    impl Engine {
        pub fn new(host: Host) -> Self {
            Self {
                host,
                running: HashMap::new(),
                switches: Switches::default(),
                #[cfg(target_os = "linux")]
                bridges: crate::bridges::Bridges::default(),
                transfers: crate::transfer::Transfers::default(),
                installs: crate::tools_install::Installs::default(),
                downloads: crate::download::Downloads::default(),
                fetch: std::sync::Arc::new(crate::download::Https::default()),
                jobs: crate::jobs::Jobs::default(),
                housekeeping: crate::commands::options::Housekeeping::default(),
                pages_due: Vec::new(),
            }
        }

        /// Notes that `vm` stopped, or is stopping: the huge pages it held go back once
        /// its QEMU has freed them.
        fn pages_freed(&mut self, id: Uuid, vm: &RunningVm) {
            if let Some(pages) = vm.hold().and_then(|hold| hold.huge_pages) {
                self.pages_due.push((pages, id, std::time::Instant::now()));
            }
        }

        /// Gives back what stopped VMs' huge pages vmcraft added, asking again while
        /// their QEMU still holds them, for a minute at most.
        fn give_back_pages(&mut self) {
            if self.pages_due.is_empty() {
                return;
            }
            let due = std::mem::take(&mut self.pages_due);
            for (pages, id, since) in due {
                let again = crate::isolation::give_back(&self.host, pages, id);
                if again && since.elapsed() < std::time::Duration::from_secs(60) {
                    self.pages_due.push((pages, id, since));
                }
            }
        }

        /// Whether the periodic look at the running VMs is due; if so, it starts now.
        pub(crate) fn tick_due(&mut self, every: std::time::Duration) -> bool {
            self.housekeeping.tick_due(every)
        }

        /// Whether VM `id`'s clock is due to be set again.
        pub(crate) fn clock_due(&self, id: Uuid, every: std::time::Duration) -> bool {
            self.housekeeping.clock_due(id, every)
        }

        /// Notes that VM `id`'s clock was just set.
        pub(crate) fn clock_set(&mut self, id: Uuid) {
            self.housekeeping.clock_set(id);
        }

        /// The VMs running here, with their folders.
        pub(crate) fn running_roots(&self) -> Vec<(Uuid, std::path::PathBuf)> {
            self.running
                .iter()
                .map(|(id, vm)| (*id, vm.root().to_owned()))
                .collect()
        }

        /// Catalog image downloads ([`crate::download`]).
        pub fn downloads(&self) -> &crate::download::Downloads {
            &self.downloads
        }

        /// What downloads go through.
        pub fn fetch(&self) -> std::sync::Arc<dyn crate::download::Fetch> {
            std::sync::Arc::clone(&self.fetch)
        }

        /// Sends downloads through `fetch` instead: for tests, which never reach the
        /// internet.
        pub fn set_fetch(&mut self, fetch: std::sync::Arc<dyn crate::download::Fetch>) {
            self.fetch = fetch;
        }

        /// Long commands running in the background ([`crate::jobs`]).
        pub fn jobs(&self) -> &crate::jobs::Jobs {
            &self.jobs
        }

        /// Runs the last steps of jobs whose work is through and needs the engine
        /// ([`crate::jobs::Outcome::Finish`]). Called before every command and by the
        /// host agent's reaper.
        pub fn settle_jobs(&mut self) {
            for (job, finish) in self.jobs.take_finishes() {
                let end = match finish(self) {
                    Ok(result) => crate::jobs::State::Done(result),
                    Err(why) => crate::jobs::State::Failed(why),
                };
                job.set(end);
            }
        }

        /// Guest tools installs ([`crate::tools_install`]).
        pub fn installs(&self) -> &crate::tools_install::Installs {
            &self.installs
        }

        /// Files being copied into running guests ([`crate::transfer`]).
        pub fn transfers(&self) -> &crate::transfer::Transfers {
            &self.transfers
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

        /// The process id of the QEMU running VM `id` in this engine.
        pub fn qemu_pid(&self, id: &Uuid) -> Option<u32> {
            self.running.get(id).map(crate::launcher::RunningVm::pid)
        }

        /// Whether another process (another `vmcraft` command) runs this VM. This engine
        /// can't control it: QMP serves one client, the process that started the VM.
        pub fn is_running_elsewhere(&self, id: &Uuid) -> bool {
            !self.is_running(id) && crate::launcher::is_owned_elsewhere(&self.host.runtime_root, id)
        }

        /// Whether the guest agent of a VM this engine runs has connected; `None` when
        /// the engine doesn't run it (any more). For autostart's wait
        /// ([`crate::autostart`]).
        pub fn guest_agent_ready(&mut self, id: &Uuid) -> Option<bool> {
            let vm = self.running.get_mut(id)?;
            if vm.has_exited() {
                return None;
            }
            Some(vm.agent_connected().unwrap_or(false))
        }

        /// The VMs this engine is running, in no particular order.
        pub fn running_ids(&self) -> Vec<Uuid> {
            self.running.keys().copied().collect()
        }

        /// How many VMs this engine is running.
        pub fn running_count(&self) -> usize {
            self.running.len()
        }

        /// Starts the switches of the private networks `spec` uses, if not running.
        /// Call before starting the VM.
        /// Returns warnings that don't stop the VM (such as a firewall that may block
        /// a NAT network) and the open devices of its bridged adapters, which QEMU must
        /// be given ([`crate::launcher::start_with`]).
        pub fn prepare_networks(
            &mut self,
            spec: &VmSpec,
        ) -> Result<crate::launcher::Prepared, LaunchError> {
            self.prepare(spec, false)
        }

        /// [`Engine::prepare_networks`] for a fresh start, not from a saved state:
        /// adapters set to SR-IOV also get a virtual function where one is free
        /// ([`crate::isolation::sr_iov`]).
        pub fn prepare_fresh_start(
            &mut self,
            spec: &VmSpec,
        ) -> Result<crate::launcher::Prepared, LaunchError> {
            self.prepare(spec, true)
        }

        #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
        fn prepare(
            &mut self,
            spec: &VmSpec,
            functions: bool,
        ) -> Result<crate::launcher::Prepared, LaunchError> {
            self.switches.ensure(&self.host, spec)?;
            #[cfg(target_os = "linux")]
            {
                let mut warnings = self.bridges.ensure(&self.host, spec)?;
                let (devices, more) = crate::bridges::attach_bridged(&self.host, spec, functions)?;
                warnings.extend(more);
                let mut devices = devices;
                devices.forwards = crate::bridges::forward_ports(&self.host, spec)?;
                Ok(crate::launcher::Prepared { warnings, devices })
            }
            #[cfg(not(target_os = "linux"))]
            Ok(crate::launcher::Prepared::default())
        }

        /// Whether a VM this engine runs has an adapter on network `name`.
        pub fn network_in_use(&self, name: &str) -> bool {
            self.running
                .values()
                .any(|vm| vm.networks().iter().any(|n| n == name))
        }

        /// Host-only and NAT networks' DHCP servers this engine runs.
        #[cfg(target_os = "linux")]
        pub fn bridges(&self) -> &crate::bridges::Bridges {
            &self.bridges
        }

        #[cfg(target_os = "linux")]
        pub(crate) fn bridges_mut(&mut self) -> &mut crate::bridges::Bridges {
            &mut self.bridges
        }

        /// The private networks' switches this engine runs.
        pub fn switches(&self) -> &Switches {
            &self.switches
        }

        /// A connection to the serial port of the VM at `bundle`, which this engine runs
        /// ([`RunningVm::open_serial`]).
        #[cfg(unix)]
        pub fn open_serial(
            &mut self,
            bundle: &std::path::Path,
        ) -> Result<std::os::unix::net::UnixStream, LaunchError> {
            let id = bundle::Bundle::open(bundle)?.spec().id;
            if self.is_running_elsewhere(&id) {
                return Err(LaunchError::RunningElsewhere);
            }
            self.running_mut(&id)
                .ok_or(LaunchError::NotRunning)?
                .open_serial()
        }

        /// A connection to the VNC server of the VM at `bundle`, which this engine runs
        /// ([`RunningVm::open_vnc`]).
        #[cfg(unix)]
        pub fn open_vnc(
            &mut self,
            bundle: &std::path::Path,
        ) -> Result<std::os::unix::net::UnixStream, LaunchError> {
            let id = bundle::Bundle::open(bundle)?.spec().id;
            if self.is_running_elsewhere(&id) {
                return Err(LaunchError::RunningElsewhere);
            }
            self.running_mut(&id)
                .ok_or(LaunchError::NotRunning)?
                .open_vnc()
        }

        /// A new D-Bus connection to the display of the VM at `bundle`, which this
        /// engine runs ([`RunningVm::open_display`]). For the console: front ends in
        /// this process take it directly, others through the host agent.
        #[cfg(unix)]
        pub fn open_display(
            &mut self,
            bundle: &std::path::Path,
        ) -> Result<std::os::unix::net::UnixStream, LaunchError> {
            let id = bundle::Bundle::open(bundle)?.spec().id;
            if self.is_running_elsewhere(&id) {
                return Err(LaunchError::RunningElsewhere);
            }
            self.running_mut(&id)
                .ok_or(LaunchError::NotRunning)?
                .open_display()
        }

        pub(crate) fn running(&self, id: &Uuid) -> Option<&RunningVm> {
            self.running.get(id)
        }

        pub(crate) fn running_mut(&mut self, id: &Uuid) -> Option<&mut RunningVm> {
            self.running.get_mut(id)
        }

        pub(crate) fn insert_running(&mut self, id: Uuid, vm: RunningVm) {
            log::info!("VM {id} is running ({})", vm.runtime_dir().display());
            self.running.insert(id, vm);
        }

        /// Writes `text` to the log of the running VM whose folder is `bundle`, if one
        /// runs in this engine.
        pub fn log_to_vm(
            &mut self,
            bundle: &std::path::Path,
            level: log::Level,
            source: crate::vm_log::Source,
            text: &str,
        ) {
            let wanted = std::fs::canonicalize(bundle).ok();
            if let Some(vm) = self.running.values_mut().find(|vm| {
                let root = std::fs::canonicalize(vm.root()).ok();
                root.is_some() && root == wanted
            }) {
                vm.log(level, source, text);
            }
        }

        pub(crate) fn take_running(&mut self, id: &Uuid) -> Option<RunningVm> {
            let vm = self.running.remove(id)?;
            self.pages_freed(*id, &vm);
            Some(vm)
        }

        /// Cancels every job (waiting a little for their work to clean up), then asks
        /// every guest to shut down, waits up to `grace` for them, and powers off the
        /// rest. Used when the host agent stops.
        pub fn shut_down_all(&mut self, grace: std::time::Duration) {
            self.jobs.cancel_all(JOB_GRACE);
            for vm in self.running.values_mut() {
                let _ = vm.request_shutdown();
            }
            let start = std::time::Instant::now();
            while !self.running.is_empty() && start.elapsed() < grace {
                std::thread::sleep(std::time::Duration::from_millis(200));
                self.reap_exited();
            }
            let rest: Vec<(Uuid, RunningVm)> = self.running.drain().collect();
            for (id, vm) in rest {
                self.pages_freed(id, &vm);
                let _ = vm.power_off();
            }
            self.give_back_pages();
            self.switches.stop_all();
            #[cfg(target_os = "linux")]
            self.bridges.stop_all();
        }

        /// Forgets VMs whose QEMU has exited (the guest shut down), returning their ids,
        /// stops switches nothing uses any more, and settles finished jobs.
        pub fn reap_exited(&mut self) -> Vec<Uuid> {
            // Each running VM's log follows its events between commands, and an
            // isolated VM's new threads join its pinning.
            for vm in self.running.values_mut() {
                vm.record_events();
                vm.repin(&self.host.procfs);
            }
            let exited: Vec<Uuid> = self
                .running
                .iter_mut()
                .filter_map(|(id, vm)| vm.has_exited().then_some(*id))
                .collect();
            let mut stopped = Vec::new();
            for id in &exited {
                log::info!("VM {id} stopped: its QEMU exited");
                if let Some(vm) = self.running.remove(id) {
                    stopped.push(vm.root().to_owned());
                    self.pages_freed(*id, &vm);
                }
                self.housekeeping.forget(id);
            }
            let in_use: HashSet<String> = self
                .running
                .values()
                .flat_map(|vm| vm.networks().iter().cloned())
                .collect();
            self.switches.stop_idle(&in_use);
            #[cfg(target_os = "linux")]
            self.bridges.refresh_dns();
            self.give_back_pages();
            self.settle_jobs();
            // What the stopped VMs' options ask for, then the running VMs' schedule.
            for root in stopped {
                crate::commands::options::after_stop(self, &root);
            }
            crate::commands::options::tick(self);
            exited
        }
    }
}
