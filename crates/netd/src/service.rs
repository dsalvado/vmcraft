//! What the helper does with each request: check it, ask polkit, then run fixed steps.
//!
//! A request is checked before polkit is asked, so a malformed one never prompts for a
//! password. Changes run one at a time.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use serde_json::{Value, json};
use vm_core::branding::{APP_ID, DIR_NAME, NETWORK_HELPER};

use crate::names::{HostAddress, is_ours};
use crate::proto::{PROTOCOL, Reply, Request};
use crate::system::{Interfaces, Kind, Program, Runner};

/// Bridges vmcraft keeps at once.
pub const MAX_BRIDGES: usize = 64;
/// Taps one user keeps at once.
pub const MAX_TAPS_PER_USER: usize = 256;

/// The process asking, as the kernel reports it on the socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    pub pid: u32,
    pub uid: u32,
    /// When the process started, in clock ticks since boot (`/proc/<pid>/stat`), so
    /// polkit can tell it from a later process given the same pid.
    pub start_time: u64,
}

/// The polkit actions the helper checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Making and removing one's own taps: what starting a VM needs.
    Attach,
    /// Bridges and the firewall table: changing the host's networks.
    Configure,
}

impl Action {
    pub const ALL: [Self; 2] = [Self::Attach, Self::Configure];

    /// The polkit action id, such as `io.github.dsalvado.vmcraft.network.attach`.
    pub fn id(self) -> String {
        let name = match self {
            Self::Attach => "attach",
            Self::Configure => "configure",
        };
        format!("{APP_ID}.network.{name}")
    }
}

/// Decides whether a peer may do an action: polkit, in the real helper.
pub trait Authority: Send + Sync {
    fn allows(&self, peer: &Peer, action: Action) -> Result<bool, String>;
}

pub struct Service {
    runner: Box<dyn Runner>,
    authority: Box<dyn Authority>,
    interfaces: Interfaces,
    /// Where the bridges are listed, so they are made again after a restart.
    state: Option<PathBuf>,
    changing: Mutex<()>,
}

/// The longest bridge list read back.
const MAX_STATE: u64 = 64 * 1024;

/// A bridge the helper keeps, as saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedBridge {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<String>,
}

/// The saved bridges at `path`, skipping any that fail the checks a request gets.
fn load_bridges(path: &Path) -> Vec<SavedBridge> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut text = Vec::new();
    if file.take(MAX_STATE + 1).read_to_end(&mut text).is_err() || text.len() as u64 > MAX_STATE {
        return Vec::new();
    }
    let saved: Vec<SavedBridge> = serde_json::from_slice(&text).unwrap_or_default();
    saved
        .into_iter()
        .filter(|bridge| {
            is_ours(&bridge.name)
                && bridge
                    .address
                    .as_deref()
                    .is_none_or(|a| HostAddress::parse(a).is_some())
        })
        .take(MAX_BRIDGES)
        .collect()
}

fn save_bridges(path: &Path, bridges: &[SavedBridge]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_vec_pretty(bridges).map_err(std::io::Error::other)?;
    let temporary = path.with_extension("json.new");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(&text)?;
    file.sync_all()?;
    std::fs::rename(&temporary, path)
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("interfaces", &self.interfaces)
            .finish_non_exhaustive()
    }
}

fn action_of(request: &Request) -> Option<Action> {
    match request {
        Request::Hello | Request::List => None,
        Request::TapCreate { .. } | Request::TapDelete { .. } => Some(Action::Attach),
        Request::BridgeCreate { .. }
        | Request::BridgeDelete { .. }
        | Request::FirewallCreate
        | Request::FirewallDelete => Some(Action::Configure),
    }
}

fn check_name(name: &str) -> Result<(), Reply> {
    if is_ours(name) {
        Ok(())
    } else {
        Err(Reply::invalid(format!(
            "{:?} is not a vmcraft interface name",
            name.chars().take(32).collect::<String>()
        )))
    }
}

/// Checks a request on its own, before anyone is asked about it.
fn check(request: &Request) -> Result<(), Reply> {
    match request {
        Request::Hello | Request::List | Request::FirewallCreate | Request::FirewallDelete => {
            Ok(())
        }
        Request::BridgeCreate { name, address } => {
            check_name(name)?;
            match address {
                Some(address) if HostAddress::parse(address).is_none() => Err(Reply::invalid(
                    "the bridge's address must be a private IPv4 host address with a /16 to /30 prefix",
                )),
                _ => Ok(()),
            }
        }
        Request::BridgeDelete { name } | Request::TapDelete { name } => check_name(name),
        Request::TapCreate { name, bridge } => {
            check_name(name)?;
            bridge.as_deref().map_or(Ok(()), check_name)
        }
    }
}

type Outcome = Result<Value, Reply>;

impl Service {
    /// A service running `runner`'s programs, asking `authority`, and reading the
    /// interfaces under `sysfs` (`/sys`).
    pub fn new(
        runner: Box<dyn Runner>,
        authority: Box<dyn Authority>,
        sysfs: impl Into<std::path::PathBuf>,
    ) -> Self {
        Self {
            runner,
            authority,
            interfaces: Interfaces::new(sysfs),
            state: None,
            changing: Mutex::new(()),
        }
    }

    /// Keeps the list of bridges at `path` (`/var/lib/vmcraft-netd/bridges.json`).
    pub fn with_state(mut self, path: impl Into<PathBuf>) -> Self {
        self.state = Some(path.into());
        self
    }

    /// Makes again the saved bridges that are missing (after a reboot), returning a
    /// problem for each that couldn't be made.
    pub fn restore(&self) -> Vec<String> {
        let Some(path) = &self.state else {
            return Vec::new();
        };
        let _changing = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        load_bridges(path)
            .into_iter()
            .filter(|bridge| !self.interfaces.exists(&bridge.name))
            .filter_map(|bridge| {
                let address = bridge.address.as_deref().and_then(HostAddress::parse);
                self.make_bridge(&bridge.name, address)
                    .err()
                    .map(|reply| format!("{}: {reply:?}", bridge.name))
            })
            .collect()
    }

    /// Changes the saved list with `change`. A list that can't be saved costs the
    /// bridge after a reboot only, so it is reported, not fatal.
    fn change_saved(&self, change: impl FnOnce(&mut Vec<SavedBridge>)) -> bool {
        let Some(path) = &self.state else {
            return true;
        };
        let mut bridges = load_bridges(path);
        change(&mut bridges);
        save_bridges(path, &bridges).is_ok()
    }

    fn is_saved(&self, name: &str) -> bool {
        self.state
            .as_deref()
            .is_some_and(|path| load_bridges(path).iter().any(|bridge| bridge.name == name))
    }

    /// The answer to `request` from `peer`.
    pub fn handle(&self, peer: &Peer, request: &Request) -> Reply {
        if let Err(reply) = check(request) {
            return reply;
        }
        if let Some(action) = action_of(request) {
            match self.authority.allows(peer, action) {
                Ok(true) => {}
                Ok(false) => {
                    return Reply::Denied {
                        message: format!("not authorized ({})", action.id()),
                    };
                }
                Err(e) => {
                    return Reply::Denied {
                        message: format!("couldn't check authorization: {e}"),
                    };
                }
            }
        }
        let _changing = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        let outcome = match request {
            Request::Hello => Ok(json!({
                "helper": NETWORK_HELPER,
                "version": env!("CARGO_PKG_VERSION"),
                "protocol": PROTOCOL,
            })),
            Request::List => Ok(self.list()),
            Request::BridgeCreate { name, address } => {
                self.bridge_create(name, address.as_deref().and_then(HostAddress::parse))
            }
            Request::BridgeDelete { name } => self.bridge_delete(name),
            Request::TapCreate { name, bridge } => self.tap_create(peer, name, bridge.as_deref()),
            Request::TapDelete { name } => self.tap_delete(peer, name),
            Request::FirewallCreate => self.firewall_create(),
            Request::FirewallDelete => self.firewall_delete(),
        };
        outcome.map_or_else(|reply| reply, |result| Reply::Ok { result })
    }

    fn run(&self, program: Program, args: &[&str]) -> Result<String, Reply> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        self.runner.run(program, &args).map_err(Reply::failed)
    }

    /// Runs `steps` after `name` was made; if one fails, removes `name` again.
    fn finish(&self, name: &str, steps: &[Vec<&str>]) -> Result<(), Reply> {
        for step in steps {
            if let Err(error) = self.run(Program::Ip, step) {
                let _ = self.run(Program::Ip, &["link", "del", "dev", name]);
                return Err(error);
            }
        }
        Ok(())
    }

    fn list(&self) -> Value {
        let interfaces: Vec<Value> = self
            .interfaces
            .ours()
            .into_iter()
            .map(|name| match self.interfaces.kind(&name) {
                Some(Kind::Bridge) => json!({"name": name, "kind": "bridge"}),
                Some(Kind::Tap { owner }) => json!({"name": name, "kind": "tap", "owner": owner}),
                _ => json!({"name": name, "kind": "other"}),
            })
            .collect();
        json!({ "interfaces": interfaces })
    }

    fn count(&self, matches: impl Fn(&Kind) -> bool) -> usize {
        self.interfaces
            .ours()
            .iter()
            .filter(|name| {
                self.interfaces
                    .kind(name)
                    .is_some_and(|kind| matches(&kind))
            })
            .count()
    }

    fn bridge_create(&self, name: &str, address: Option<HostAddress>) -> Outcome {
        self.make_bridge(name, address)?;
        let saved = SavedBridge {
            name: name.to_owned(),
            address: address.map(|a| a.to_string()),
        };
        let kept = self.change_saved(|bridges| {
            bridges.retain(|bridge| bridge.name != name);
            bridges.push(saved);
        });
        Ok(json!({"name": name, "address": address.map(|a| a.to_string()), "kept": kept}))
    }

    fn make_bridge(&self, name: &str, address: Option<HostAddress>) -> Result<(), Reply> {
        if self.interfaces.exists(name) {
            return Err(Reply::failed(format!("{name} already exists")));
        }
        if self.count(|kind| *kind == Kind::Bridge) >= MAX_BRIDGES {
            return Err(Reply::failed(format!(
                "vmcraft has {MAX_BRIDGES} bridges already"
            )));
        }
        self.run(
            Program::Ip,
            &["link", "add", "name", name, "type", "bridge"],
        )?;
        let address = address.map(|a| a.to_string());
        let mut steps = Vec::new();
        if let Some(address) = &address {
            steps.push(vec!["addr", "add", address.as_str(), "dev", name]);
        }
        steps.push(vec!["link", "set", "dev", name, "up"]);
        self.finish(name, &steps)
    }

    fn bridge_delete(&self, name: &str) -> Outcome {
        match self.interfaces.kind(name) {
            Some(Kind::Bridge) => {
                self.run(Program::Ip, &["link", "del", "dev", name])?;
            }
            Some(_) => return Err(Reply::invalid(format!("{name} is not a bridge"))),
            // Gone already (not yet made again after a reboot): only forget it.
            None if self.is_saved(name) => {}
            None => return Err(Reply::invalid(format!("{name} doesn't exist"))),
        }
        self.change_saved(|bridges| bridges.retain(|bridge| bridge.name != name));
        Ok(json!({"name": name}))
    }

    fn tap_create(&self, peer: &Peer, name: &str, bridge: Option<&str>) -> Outcome {
        if self.interfaces.exists(name) {
            return Err(Reply::failed(format!("{name} already exists")));
        }
        if let Some(bridge) = bridge
            && self.interfaces.kind(bridge) != Some(Kind::Bridge)
        {
            return Err(Reply::invalid(format!("{bridge} is not a vmcraft bridge")));
        }
        let owned = |kind: &Kind| {
            *kind
                == Kind::Tap {
                    owner: Some(peer.uid),
                }
        };
        if self.count(owned) >= MAX_TAPS_PER_USER {
            return Err(Reply::failed(format!(
                "you have {MAX_TAPS_PER_USER} vmcraft taps already"
            )));
        }
        let uid = peer.uid.to_string();
        self.run(
            Program::Ip,
            &["tuntap", "add", "dev", name, "mode", "tap", "user", &uid],
        )?;
        let mut steps = Vec::new();
        if let Some(bridge) = bridge {
            steps.push(vec!["link", "set", "dev", name, "master", bridge]);
        }
        steps.push(vec!["link", "set", "dev", name, "up"]);
        self.finish(name, &steps)?;
        Ok(json!({"name": name, "owner": peer.uid, "bridge": bridge}))
    }

    fn tap_delete(&self, peer: &Peer, name: &str) -> Outcome {
        match self.interfaces.kind(name) {
            Some(Kind::Tap { owner }) if owner == Some(peer.uid) || peer.uid == 0 => {}
            Some(Kind::Tap { .. }) => {
                return Err(Reply::Denied {
                    message: format!("{name} belongs to another user"),
                });
            }
            Some(_) => return Err(Reply::invalid(format!("{name} is not a tap"))),
            None => return Err(Reply::invalid(format!("{name} doesn't exist"))),
        }
        self.run(Program::Ip, &["link", "del", "dev", name])?;
        Ok(json!({"name": name}))
    }

    fn firewall_create(&self) -> Outcome {
        // `add` leaves an existing table as it is.
        self.run(Program::Nft, &["add", "table", "inet", DIR_NAME])?;
        Ok(json!({"table": format!("inet {DIR_NAME}")}))
    }

    fn firewall_delete(&self) -> Outcome {
        let tables = self.run(Program::Nft, &["list", "tables"])?;
        let ours = format!("table inet {DIR_NAME}");
        if tables.lines().any(|line| line.trim() == ours) {
            self.run(Program::Nft, &["delete", "table", "inet", DIR_NAME])?;
        }
        Ok(json!({"table": format!("inet {DIR_NAME}")}))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::system::tests::fake_sysfs;

    /// Records what would run, failing any step that contains `fail_on`.
    #[derive(Debug, Default, Clone)]
    pub(crate) struct Recorder {
        pub(crate) ran: Arc<Mutex<Vec<String>>>,
        pub(crate) fail_on: Option<&'static str>,
        pub(crate) output: String,
    }

    impl Runner for Recorder {
        fn run(&self, program: Program, args: &[String]) -> Result<String, String> {
            let line = format!("{} {}", program.name(), args.join(" "));
            self.ran.lock().unwrap().push(line.clone());
            match self.fail_on {
                Some(text) if line.contains(text) => Err(format!("{line}: refused")),
                _ => Ok(self.output.clone()),
            }
        }
    }

    /// Allows the actions listed.
    pub(crate) struct Allow(pub(crate) Vec<Action>);

    impl Authority for Allow {
        fn allows(&self, _peer: &Peer, action: Action) -> Result<bool, String> {
            Ok(self.0.contains(&action))
        }
    }

    pub(crate) const USER: Peer = Peer {
        pid: 4242,
        uid: 1000,
        start_time: 99,
    };

    fn service(recorder: &Recorder, allow: Vec<Action>) -> (tempfile::TempDir, Service) {
        let dir = tempfile::TempDir::new().unwrap();
        fake_sysfs(dir.path());
        let service = Service::new(
            Box::new(recorder.clone()),
            Box::new(Allow(allow)),
            dir.path(),
        );
        (dir, service)
    }

    fn ran(recorder: &Recorder) -> Vec<String> {
        recorder.ran.lock().unwrap().clone()
    }

    #[test]
    fn a_bridge_is_made_with_its_address_and_brought_up() {
        let recorder = Recorder::default();
        let (_dir, service) = service(&recorder, vec![Action::Configure]);
        let reply = service.handle(
            &USER,
            &Request::BridgeCreate {
                name: "vmcbr-new".into(),
                address: Some("10.9.0.1/24".into()),
            },
        );
        assert!(matches!(reply, Reply::Ok { .. }), "{reply:?}");
        assert_eq!(
            ran(&recorder),
            [
                "ip link add name vmcbr-new type bridge",
                "ip addr add 10.9.0.1/24 dev vmcbr-new",
                "ip link set dev vmcbr-new up",
            ]
        );
    }

    #[test]
    fn a_failed_step_removes_what_was_made() {
        let recorder = Recorder {
            fail_on: Some("master"),
            ..Recorder::default()
        };
        let (_dir, service) = service(&recorder, vec![Action::Attach]);
        let reply = service.handle(
            &USER,
            &Request::TapCreate {
                name: "vmct-new".into(),
                bridge: Some("vmcbr-lab".into()),
            },
        );
        assert!(matches!(reply, Reply::Failed { .. }), "{reply:?}");
        assert_eq!(
            ran(&recorder),
            [
                "ip tuntap add dev vmct-new mode tap user 1000",
                "ip link set dev vmct-new master vmcbr-lab",
                "ip link del dev vmct-new",
            ]
        );
    }

    #[test]
    fn taps_belong_to_the_caller_from_the_socket() {
        let recorder = Recorder::default();
        let (_dir, service) = service(&recorder, vec![Action::Attach]);
        assert!(matches!(
            service.handle(
                &USER,
                &Request::TapDelete {
                    name: "vmct-a".into()
                }
            ),
            Reply::Ok { .. }
        ));
        for (name, expected) in [("vmct-b", "another user"), ("vmct-c", "another user")] {
            match service.handle(&USER, &Request::TapDelete { name: name.into() }) {
                Reply::Denied { message } => assert!(message.contains(expected), "{message}"),
                other => panic!("{other:?}"),
            }
        }
        let root = Peer { uid: 0, ..USER };
        assert!(matches!(
            service.handle(
                &root,
                &Request::TapDelete {
                    name: "vmct-b".into()
                }
            ),
            Reply::Ok { .. }
        ));
        assert_eq!(
            ran(&recorder),
            ["ip link del dev vmct-a", "ip link del dev vmct-b"]
        );
    }

    #[test]
    fn only_vmcraft_interfaces_of_the_right_kind_are_touched() {
        let recorder = Recorder::default();
        let (_dir, service) = service(&recorder, Action::ALL.to_vec());
        let invalid = [
            Request::BridgeDelete {
                name: "eth0".into(),
            },
            Request::BridgeDelete {
                name: "vmct-a".into(),
            },
            Request::TapDelete {
                name: "vmcbr-lab".into(),
            },
            Request::TapDelete {
                name: "vmctun".into(),
            },
            Request::TapDelete {
                name: "vmct-gone".into(),
            },
            Request::TapCreate {
                name: "vmct-x".into(),
                bridge: Some("vmct-a".into()),
            },
            Request::TapCreate {
                name: "vmct-x".into(),
                bridge: Some("docker0".into()),
            },
            Request::BridgeCreate {
                name: "virbr0".into(),
                address: None,
            },
            Request::BridgeCreate {
                name: "vmcbr-x".into(),
                address: Some("1.2.3.4/24".into()),
            },
        ];
        for request in invalid {
            let reply = service.handle(&USER, &request);
            assert!(
                matches!(reply, Reply::Invalid { .. }),
                "{request:?}: {reply:?}"
            );
        }
        for request in [
            Request::BridgeCreate {
                name: "vmcbr-lab".into(),
                address: None,
            },
            Request::TapCreate {
                name: "vmct-a".into(),
                bridge: None,
            },
        ] {
            assert!(matches!(
                service.handle(&USER, &request),
                Reply::Failed { .. }
            ));
        }
        assert!(ran(&recorder).is_empty(), "nothing ran");
    }

    #[test]
    fn polkit_decides_and_is_not_asked_about_bad_requests() {
        struct Counting(Arc<Mutex<Vec<Action>>>);
        impl Authority for Counting {
            fn allows(&self, _: &Peer, action: Action) -> Result<bool, String> {
                self.0.lock().unwrap().push(action);
                Ok(action == Action::Attach)
            }
        }
        let asked = Arc::new(Mutex::new(Vec::new()));
        let dir = tempfile::TempDir::new().unwrap();
        fake_sysfs(dir.path());
        let recorder = Recorder::default();
        let service = Service::new(
            Box::new(recorder.clone()),
            Box::new(Counting(Arc::clone(&asked))),
            dir.path(),
        );
        assert!(matches!(
            service.handle(&USER, &Request::Hello),
            Reply::Ok { .. }
        ));
        assert!(matches!(
            service.handle(&USER, &Request::List),
            Reply::Ok { .. }
        ));
        assert!(matches!(
            service.handle(&USER, &Request::FirewallCreate),
            Reply::Denied { .. }
        ));
        assert!(matches!(
            service.handle(
                &USER,
                &Request::TapDelete {
                    name: "eth0".into()
                }
            ),
            Reply::Invalid { .. }
        ));
        assert_eq!(*asked.lock().unwrap(), [Action::Configure]);
        assert!(ran(&recorder).is_empty());
    }

    #[test]
    fn an_authority_that_fails_means_no() {
        struct Broken;
        impl Authority for Broken {
            fn allows(&self, _: &Peer, _: Action) -> Result<bool, String> {
                Err("no system bus".into())
            }
        }
        let service = Service::new(
            Box::new(Recorder::default()),
            Box::new(Broken),
            "/nonexistent",
        );
        match service.handle(&USER, &Request::FirewallCreate) {
            Reply::Denied { message } => assert!(message.contains("no system bus")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_firewall_table_is_ours_alone() {
        let recorder = Recorder {
            output: "table inet filter\ntable inet vmcraft\n".into(),
            ..Recorder::default()
        };
        let (_dir, service) = service(&recorder, vec![Action::Configure]);
        service.handle(&USER, &Request::FirewallCreate);
        service.handle(&USER, &Request::FirewallDelete);
        assert_eq!(
            ran(&recorder),
            [
                "nft add table inet vmcraft",
                "nft list tables",
                "nft delete table inet vmcraft",
            ]
        );
    }

    #[test]
    fn listing_shows_our_interfaces_and_owners() {
        let (_dir, service) = service(&Recorder::default(), vec![]);
        let Reply::Ok { result } = service.handle(&USER, &Request::List) else {
            panic!()
        };
        assert_eq!(
            result["interfaces"][0],
            json!({"name": "vmcbr-lab", "kind": "bridge"})
        );
        assert_eq!(
            result["interfaces"][1],
            json!({"name": "vmct-a", "kind": "tap", "owner": 1000})
        );
        assert_eq!(result["interfaces"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn bridges_are_kept_and_made_again_after_a_restart() {
        let recorder = Recorder::default();
        let (dir, service) = service(&recorder, vec![Action::Configure]);
        let state = dir.path().join("state").join("bridges.json");
        let service = service.with_state(&state);
        let reply = service.handle(
            &USER,
            &Request::BridgeCreate {
                name: "vmcb-new".into(),
                address: Some("10.9.0.1/24".into()),
            },
        );
        let Reply::Ok { result } = reply else {
            panic!("{reply:?}")
        };
        assert_eq!(result["kept"], true);
        assert_eq!(
            serde_json::from_str::<Value>(&std::fs::read_to_string(&state).unwrap()).unwrap(),
            json!([{"name": "vmcb-new", "address": "10.9.0.1/24"}])
        );

        // After a reboot the bridge is gone (the fake sysfs never had it): the helper
        // makes it again when it starts.
        recorder.ran.lock().unwrap().clear();
        assert!(service.restore().is_empty());
        assert_eq!(
            ran(&recorder),
            [
                "ip link add name vmcb-new type bridge",
                "ip addr add 10.9.0.1/24 dev vmcb-new",
                "ip link set dev vmcb-new up",
            ]
        );
        // Deleting it while it is still missing only forgets it.
        recorder.ran.lock().unwrap().clear();
        let reply = service.handle(
            &USER,
            &Request::BridgeDelete {
                name: "vmcb-new".into(),
            },
        );
        assert!(matches!(reply, Reply::Ok { .. }), "{reply:?}");
        assert!(ran(&recorder).is_empty());
        assert!(service.restore().is_empty());
        assert!(ran(&recorder).is_empty(), "nothing left to make");
    }

    #[test]
    fn a_damaged_or_hostile_bridge_list_is_ignored() {
        let recorder = Recorder::default();
        let (dir, service) = service(&recorder, vec![]);
        let state = dir.path().join("bridges.json");
        let service = service.with_state(&state);
        for text in [
            "not json".to_owned(),
            r#"[{"name": "eth0"}, {"name": "vmcb-x", "address": "8.8.8.8/24"}, {"name": "vmcb-y", "extra": 1}]"#.to_owned(),
            format!("[{}]", vec![r#"{"name":"vmcb-z"}"#; 20_000].join(",")),
        ] {
            std::fs::write(&state, text).unwrap();
            assert!(service.restore().is_empty());
        }
        assert!(ran(&recorder).is_empty());
    }

    #[test]
    fn action_ids_carry_the_app_id() {
        assert_eq!(Action::Attach.id(), format!("{APP_ID}.network.attach"));
    }
}
