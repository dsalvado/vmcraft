//! CPU weights and limits (M8.6): each VM's processes in a cgroup of its own.
//!
//! cgroups are systemd's to arrange, except in a unit it delegates (`Delegate=yes`, as
//! the agent's service has): there the unit's own processes may build their own tree.
//! cgroup v2 lets a group hand controllers to its children only while it holds no
//! processes itself, so this process first moves to a leaf ([`LEAF`]), the `cpu`
//! controller is turned on for the unit's children, and each VM's QEMU and helpers go to
//! `vm-<id>` with its `cpu.weight` and `cpu.max`. The group is removed when the VM stops.
//!
//! A unit counts as delegated when its cgroup is a `.service` this user owns and that
//! has the `cpu` controller: systemd gives a unit's cgroup to its user, and the user
//! manager its controllers, only when it delegates. Anywhere else (a desktop session, an
//! older service file) the VM starts with the host's default weight, and its log says
//! why.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use uuid::Uuid;
use vm_core::branding::{AGENT_SERVICE, DISPLAY_NAME};

/// The leaf this process moves to, under its unit's cgroup.
pub const LEAF: &str = "agent";
/// The prefix of each VM's group.
const VM_PREFIX: &str = "vm-";
/// The weight a VM gets when its spec sets none: cgroup v2's own default.
pub const DEFAULT_WEIGHT: u32 = 100;
/// `cpu.max`'s period, in microseconds.
const PERIOD_US: u64 = 100_000;
/// The largest cgroup file read.
const MAX_FILE: u64 = 64 * 1024;
/// The most entries looked at in a folder.
const MAX_ENTRIES: usize = 4096;

/// The unit's cgroup path (`/user.slice/.../x.service`) for this process's cgroup path:
/// itself, or its parent when this process already moved to [`LEAF`].
pub fn unit_of(cgroup: &str) -> &str {
    match cgroup.rsplit_once('/') {
        Some((parent, LEAF)) if !parent.is_empty() => parent,
        _ => cgroup,
    }
}

/// Why VMs can't get CPU weights here, from this process's cgroup path and the
/// controllers it may use; `None` when they can (ownership is checked at start).
pub fn why_not(cgroup: Option<&str>, controllers: &[String]) -> Option<String> {
    let in_service = cgroup.is_some_and(|path| unit_of(path).ends_with(".service"));
    if !in_service {
        return Some(format!(
            "{DISPLAY_NAME} runs VMs itself here, outside its service, so it can't share CPU time out. Run them through the service ({AGENT_SERVICE} --install-service)."
        ));
    }
    if !controllers.iter().any(|c| c == "cpu") {
        return Some(format!(
            "The service doesn't have the cgroup cpu controller: its unit was written by an older version. Run {AGENT_SERVICE} --install-service again, then restart the service when no VM runs."
        ));
    }
    None
}

/// The unit's cgroup folder, ready for VMs' groups: this process in [`LEAF`] and the
/// `cpu` controller on for the unit's children. The reason when there is none.
pub fn prepare(sys: &Path, proc: &Path) -> Result<PathBuf, String> {
    let text = read(&proc.join("self/cgroup"))?;
    let path = text
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .ok_or("this process has no cgroup v2")?
        .trim();
    let safe = path.starts_with('/')
        && !path.split('/').any(|part| part == ".." || part == ".")
        && !path.chars().any(char::is_control);
    if !safe {
        return Err("this process's cgroup path is unusual".into());
    }
    let unit = unit_of(path);
    let root = sys.join("fs/cgroup").join(unit.trim_start_matches('/'));
    let controllers: Vec<String> = read(&root.join("cgroup.controllers"))
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if let Some(why) = why_not(Some(unit), &controllers) {
        return Err(why);
    }
    let owner = std::fs::metadata(&root)
        .map_err(|e| format!("can't read {}: {e}", root.display()))?
        .uid();
    let me = std::fs::metadata(proc.join("self"))
        .map_err(|e| format!("can't read this process's details: {e}"))?
        .uid();
    if owner != me {
        return Err(format!(
            "the service's cgroup isn't delegated to it: run {AGENT_SERVICE} --install-service again, then restart the service when no VM runs."
        ));
    }
    let subtree = read(&root.join("cgroup.subtree_control")).unwrap_or_default();
    if subtree.split_whitespace().any(|c| c == "cpu") {
        return Ok(root);
    }
    // First VM in this run of the service: move every process out of the unit's own
    // group (this one, and any it started), then hand the children the controller.
    let leaf = root.join(LEAF);
    make_dir(&leaf)?;
    for pid in read(&root.join("cgroup.procs"))
        .unwrap_or_default()
        .split_whitespace()
        .take(MAX_ENTRIES)
        .filter_map(|pid| pid.parse::<u32>().ok())
    {
        write(&leaf.join("cgroup.procs"), &pid.to_string())?;
    }
    write(&root.join("cgroup.subtree_control"), "+cpu")?;
    // Groups an earlier run left behind (empty: their VMs stopped with it).
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.take(MAX_ENTRIES).flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(VM_PREFIX))
            {
                let _ = std::fs::remove_dir(entry.path());
            }
        }
    }
    Ok(root)
}

/// What a VM's group is set to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Share {
    /// `cpu.weight`, 1 to 10000.
    pub weight: u32,
    /// The cap, in percent of one host CPU; `None`, no cap.
    pub limit_percent: Option<u32>,
}

impl Share {
    /// `cpu.max`: the time a period allows, and the period, in microseconds.
    pub fn max(&self) -> String {
        match self.limit_percent {
            Some(percent) => format!(
                "{} {PERIOD_US}",
                u64::from(percent).saturating_mul(PERIOD_US / 100)
            ),
            None => format!("max {PERIOD_US}"),
        }
    }
}

/// Makes VM `vm`'s group under `root`, sets its share and moves `pids` (QEMU and its
/// helpers) into it. Returns the group's folder, removed by [`remove`].
pub fn join(root: &Path, vm: Uuid, share: Share, pids: &[u32]) -> Result<PathBuf, String> {
    let group = root.join(format!("{VM_PREFIX}{vm}"));
    make_dir(&group)?;
    let set = || -> Result<(), String> {
        write(&group.join("cpu.weight"), &share.weight.to_string())?;
        write(&group.join("cpu.max"), &share.max())?;
        for pid in pids {
            write(&group.join("cgroup.procs"), &pid.to_string())?;
        }
        Ok(())
    };
    if let Err(why) = set() {
        remove(&group);
        return Err(why);
    }
    Ok(group)
}

/// Removes a VM's group once its processes are gone. Best effort: one that still holds
/// a process stays, and the service's next run clears it.
pub fn remove(group: &Path) {
    if let Err(e) = std::fs::remove_dir(group) {
        log::debug!("cgroup {} not removed: {e}", group.display());
    }
}

fn make_dir(dir: &Path) -> Result<(), String> {
    match std::fs::create_dir(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(format!("can't make cgroup {}: {e}", dir.display())),
    }
}

fn read(file: &Path) -> Result<String, String> {
    use std::io::Read as _;
    let mut text = String::new();
    std::fs::File::open(file)
        .and_then(|f| f.take(MAX_FILE).read_to_string(&mut text))
        .map_err(|e| format!("can't read {}: {e}", file.display()))?;
    Ok(text)
}

/// Writes `value` to a cgroup file. cgroupfs makes its files with each group; `create`
/// only matters for the plain folders tests use.
fn write(file: &Path, value: &str) -> Result<(), String> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(file)
        .and_then(|mut f| f.write_all(value.as_bytes()))
        .map_err(|e| format!("can't write {value} to {}: {e}", file.display()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const UNIT: &str = "/user.slice/user-1000.slice/user@1000.service/app.slice/x-agent.service";

    /// A fake /sys and /proc: this process in the unit's group, which has `controllers`.
    fn tree(controllers: &str) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let dir = tempfile::TempDir::new().unwrap();
        let sys = dir.path().join("sys");
        let proc = dir.path().join("proc");
        let root = sys.join("fs/cgroup").join(UNIT.trim_start_matches('/'));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(proc.join("self")).unwrap();
        std::fs::write(proc.join("self/cgroup"), format!("0::{UNIT}\n")).unwrap();
        std::fs::write(root.join("cgroup.controllers"), controllers).unwrap();
        std::fs::write(root.join("cgroup.subtree_control"), "").unwrap();
        std::fs::write(root.join("cgroup.procs"), "4242\n4343\n").unwrap();
        (dir, sys, proc, root)
    }

    #[test]
    fn the_unit_is_the_process_group_or_the_parent_of_its_leaf() {
        assert_eq!(unit_of(UNIT), UNIT);
        assert_eq!(unit_of(&format!("{UNIT}/agent")), UNIT);
        assert_eq!(unit_of("/agent"), "/agent");
    }

    #[test]
    fn weights_need_a_service_with_the_cpu_controller() {
        let cpu = vec!["cpu".to_owned(), "memory".to_owned()];
        assert_eq!(why_not(Some(UNIT), &cpu), None);
        assert_eq!(why_not(Some(&format!("{UNIT}/agent")), &cpu), None);
        let desktop = why_not(Some("/user.slice/app.slice/app-editor.scope"), &cpu).unwrap();
        assert!(desktop.contains("--install-service"), "{desktop}");
        let old = why_not(Some(UNIT), &["memory".to_owned()]).unwrap();
        assert!(old.contains("older version"), "{old}");
        assert!(why_not(None, &cpu).is_some());
    }

    #[test]
    fn the_first_vm_moves_the_service_to_its_leaf_and_turns_the_cpu_controller_on() {
        let (_dir, sys, proc, root) = tree("cpu memory pids");
        std::fs::create_dir(root.join("vm-old")).unwrap();
        assert_eq!(prepare(&sys, &proc).unwrap(), root);
        assert!(root.join(LEAF).is_dir());
        // A plain file keeps the last pid written; cgroupfs takes each in turn.
        assert_eq!(
            std::fs::read_to_string(root.join("agent/cgroup.procs")).unwrap(),
            "4343"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("cgroup.subtree_control")).unwrap(),
            "+cpu"
        );
        assert!(!root.join("vm-old").exists(), "a leftover group is cleared");
    }

    #[test]
    fn a_ready_service_is_left_as_it_is() {
        let (_dir, sys, proc, root) = tree("cpu memory pids");
        std::fs::write(root.join("cgroup.subtree_control"), "cpu\n").unwrap();
        std::fs::create_dir(root.join("vm-running")).unwrap();
        std::fs::write(proc.join("self/cgroup"), format!("0::{UNIT}/{LEAF}\n")).unwrap();
        assert_eq!(prepare(&sys, &proc).unwrap(), root);
        assert!(
            root.join("vm-running").is_dir(),
            "a running VM's group stays"
        );
        assert!(!root.join(LEAF).exists());
    }

    #[test]
    fn without_the_controller_the_reason_is_given_and_nothing_changes() {
        let (_dir, sys, proc, root) = tree("memory pids");
        let why = prepare(&sys, &proc).unwrap_err();
        assert!(why.contains("older version"), "{why}");
        assert!(!root.join(LEAF).exists());
        std::fs::write(proc.join("self/cgroup"), "0::/user.slice/../etc\n").unwrap();
        assert!(prepare(&sys, &proc).is_err());
    }

    #[test]
    fn a_vm_group_gets_its_weight_cap_and_processes() {
        let (_dir, _sys, _proc, root) = tree("cpu");
        let vm = Uuid::from_u128(7);
        let share = Share {
            weight: 300,
            limit_percent: Some(250),
        };
        let group = join(&root, vm, share, &[10, 11]).unwrap();
        assert_eq!(group, root.join(format!("vm-{vm}")));
        assert_eq!(
            std::fs::read_to_string(group.join("cpu.weight")).unwrap(),
            "300"
        );
        assert_eq!(
            std::fs::read_to_string(group.join("cpu.max")).unwrap(),
            "250000 100000"
        );
        assert_eq!(
            std::fs::read_to_string(group.join("cgroup.procs")).unwrap(),
            "11"
        );
        let uncapped = Share {
            weight: DEFAULT_WEIGHT,
            limit_percent: None,
        };
        assert_eq!(uncapped.max(), "max 100000");
        // A plain folder with files can't be removed; cgroupfs's empty groups can.
        remove(&group);
        assert!(group.exists());
    }
}
