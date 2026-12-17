#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::{HashMap, HashSet};
use std::path::Path;

use spec::VmSpec;

use super::*;
use crate::library::Entry;

fn spec(name: &str, autostart: Option<Autostart>) -> VmSpec {
    let mut spec =
        VmSpec::from_json(include_str!("../../../spec/tests/data/v1-windows-11.json")).unwrap();
    spec.id = Uuid::new_v4();
    spec.name = name.into();
    spec.autostart = autostart;
    spec
}

fn at(order: u32) -> Option<Autostart> {
    Some(Autostart {
        order,
        delay_secs: 0,
        wait_for_agent: false,
    })
}

fn add(library: &mut Library, root: &Path, spec: VmSpec) -> PathBuf {
    let path = root.join(&spec.name);
    let entry = Entry {
        bundle: path.clone(),
        id: spec.id,
        name: spec.name.clone(),
        favorite: false,
    };
    Bundle::create(&path, spec).unwrap();
    library.add(entry).unwrap();
    path
}

fn names(planned: &[Planned]) -> Vec<&str> {
    planned.iter().map(|p| p.name.as_str()).collect()
}

#[test]
fn the_plan_is_in_order_then_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut library = Library::default();
    add(&mut library, dir.path(), spec("web", at(20)));
    add(&mut library, dir.path(), spec("db", at(10)));
    add(&mut library, dir.path(), spec("Cache", at(20)));
    add(&mut library, dir.path(), spec("desktop", None));
    let (planned, skipped) = plan(&library);
    assert_eq!(names(&planned), ["db", "Cache", "web"]);
    assert!(skipped.is_empty(), "{skipped:?}");
}

#[test]
fn missing_and_replaced_bundles_are_skipped_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let mut library = Library::default();
    let gone = add(&mut library, dir.path(), spec("gone", at(1)));
    std::fs::remove_dir_all(&gone).unwrap();
    // The folder now holds another VM than the library remembers.
    let replaced = add(&mut library, dir.path(), spec("replaced", at(1)));
    std::fs::remove_dir_all(&replaced).unwrap();
    Bundle::create(&replaced, spec("replaced", at(1))).unwrap();
    add(&mut library, dir.path(), spec("fine", at(1)));

    let (planned, skipped) = plan(&library);
    assert_eq!(names(&planned), ["fine"]);
    let why: HashMap<&str, &str> = skipped
        .iter()
        .map(|s| (s.name.as_str(), s.why.as_str()))
        .collect();
    assert!(why["gone"].contains("can't be opened"), "{why:?}");
    assert!(why["replaced"].contains("another VM"), "{why:?}");
}

/// Records what [`run`] asks for.
#[derive(Default)]
struct Fake {
    log: Vec<String>,
    slept: Duration,
    running: HashSet<Uuid>,
    failing: HashSet<Uuid>,
    /// How many asks before each VM's guest agent answers; missing: never.
    agent_after: HashMap<Uuid, u32>,
    /// VMs that exit while their agent is awaited.
    exits: HashSet<Uuid>,
    /// Stop once this much time has passed.
    stop_after: Option<Duration>,
}

impl Starter for Fake {
    fn stopping(&self) -> bool {
        self.stop_after.is_some_and(|limit| self.slept >= limit)
    }
    fn running(&mut self, id: &Uuid) -> bool {
        self.running.contains(id)
    }
    fn start(&mut self, vm: &Planned) -> Result<Vec<String>, String> {
        self.log
            .push(format!("start {} at {}s", vm.name, self.slept.as_secs()));
        if self.failing.contains(&vm.id) {
            return Err("no QEMU".into());
        }
        self.running.insert(vm.id);
        Ok(Vec::new())
    }
    fn agent_ready(&mut self, id: &Uuid) -> Option<bool> {
        if self.exits.contains(id) {
            return None;
        }
        match self.agent_after.get_mut(id) {
            Some(0) => Some(true),
            Some(n) => {
                *n -= 1;
                Some(false)
            }
            None => Some(false),
        }
    }
    fn sleep(&mut self, time: Duration) {
        self.slept += time;
    }
}

fn planned(name: &str, delay_secs: u32, wait_for_agent: bool) -> Planned {
    Planned {
        bundle: PathBuf::from("/vms").join(name),
        id: Uuid::new_v4(),
        name: name.into(),
        order: 0,
        delay_secs,
        wait_for_agent,
    }
}

#[test]
fn each_vm_starts_after_its_delay_in_turn() {
    let plan = [planned("db", 0, false), planned("web", 30, false)];
    let mut fake = Fake::default();
    let outcomes = run(&plan, &mut fake);
    assert_eq!(fake.log, ["start db at 0s", "start web at 30s"]);
    assert!(outcomes.iter().all(|o| matches!(
        o,
        Outcome::Started {
            agent_ready: None,
            ..
        }
    )));
}

#[test]
fn the_next_vm_waits_for_the_guest_agent_when_asked() {
    let plan = [planned("db", 0, true), planned("web", 0, false)];
    let mut fake = Fake::default();
    fake.agent_after.insert(plan[0].id, 5);
    let outcomes = run(&plan, &mut fake);
    assert_eq!(fake.log, ["start db at 0s", "start web at 5s"]);
    assert!(matches!(
        outcomes[0],
        Outcome::Started {
            agent_ready: Some(true),
            ..
        }
    ));
}

#[test]
fn a_silent_guest_agent_holds_the_next_vm_only_up_to_the_limit() {
    let plan = [planned("db", 0, true), planned("web", 0, false)];
    let mut fake = Fake::default();
    let outcomes = run(&plan, &mut fake);
    let limit = AGENT_WAIT_LIMIT.as_secs();
    assert_eq!(
        fake.log,
        [
            "start db at 0s".to_owned(),
            format!("start web at {limit}s")
        ]
    );
    assert!(matches!(
        outcomes[0],
        Outcome::Started {
            agent_ready: Some(false),
            ..
        }
    ));
}

#[test]
fn a_vm_that_stops_while_awaited_frees_the_next_at_once() {
    let plan = [planned("db", 0, true), planned("web", 0, false)];
    let mut fake = Fake::default();
    fake.exits.insert(plan[0].id);
    run(&plan, &mut fake);
    assert_eq!(fake.log, ["start db at 0s", "start web at 0s"]);
}

#[test]
fn a_failure_or_a_running_vm_does_not_stop_the_rest() {
    let plan = [
        planned("broken", 0, true),
        planned("up", 0, false),
        planned("web", 0, false),
    ];
    let mut fake = Fake::default();
    fake.failing.insert(plan[0].id);
    fake.running.insert(plan[1].id);
    let outcomes = run(&plan, &mut fake);
    assert_eq!(fake.log, ["start broken at 0s", "start web at 0s"]);
    assert_eq!(
        outcomes[0],
        Outcome::Failed {
            name: "broken".into(),
            why: "no QEMU".into()
        }
    );
    assert_eq!(outcomes[1], Outcome::AlreadyRunning { name: "up".into() });
}

#[test]
fn nothing_more_starts_once_the_agent_is_stopping() {
    let plan = [
        planned("db", 0, false),
        planned("web", 60, false),
        planned("cache", 0, false),
    ];
    let mut fake = Fake {
        stop_after: Some(Duration::from_secs(10)),
        ..Fake::default()
    };
    let outcomes = run(&plan, &mut fake);
    assert_eq!(fake.log, ["start db at 0s"]);
    // The wait is cut short, not slept through.
    assert!(fake.slept < Duration::from_secs(11), "{:?}", fake.slept);
    assert!(matches!(outcomes[1], Outcome::NotStarted { .. }));
    assert!(matches!(outcomes[2], Outcome::NotStarted { .. }));
}

#[test]
fn outcomes_serialize_with_a_result_tag() {
    let started = Outcome::Started {
        name: "db".into(),
        warnings: vec![],
        agent_ready: Some(true),
    };
    let json = serde_json::to_value(started).unwrap();
    assert_eq!(json["result"], "started");
    assert_eq!(json["agent_ready"], true);
}
