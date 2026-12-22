//! Cache and memory-bandwidth shares for isolated VMs (M8.7), through the kernel's
//! resctrl file system (Intel RDT, AMD QoS).
//!
//! An administrator turns shares on once (`cache.allow`, asking for their password);
//! then a VM starting gets a group of its own without one (`cache.join`): a part of
//! the last-level cache's ways and of the memory bandwidth in proportion to its cores
//! (`cores` of the host's `host_cores`). The groups' ways are packed from the top of the
//! cache, and the default group, where every other program on the host runs, keeps the
//! ways below them: other programs no longer fill the VMs' ways, so a busy neighbour
//! can't flush a VM's cache. Bandwidth is a cap on the VM's own traffic.
//!
//! Only processes of the caller's own are put in a group, with every thread they have.
//! A group goes when its VM stops (`cache.leave`), or once its processes are gone, when
//! another VM joins; the default group gets its ways back with the last one. What is
//! recorded across the helper's restarts is the allowance and each group's share.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use vm_core::branding::DIR_NAME;

use crate::proto::Reply;

/// The most groups vmcraft makes.
pub const MAX_GROUPS: usize = 64;
/// The most processes put in a group at once (QEMU and its helpers).
pub const MAX_PROCESSES: usize = 32;
/// The most threads moved for one process.
const MAX_THREADS: usize = 4096;
/// The most cores a share is counted in.
pub const MAX_CORES: u32 = 4096;
/// The largest file read.
const MAX_FILE: u64 = 64 * 1024;
/// Above this, a bandwidth value is in MB/s (`mba_MBps`), not a percentage or a step
/// count, and isn't shared out.
const MAX_BANDWIDTH_STEPS: u64 = 100_000;

/// A group's name: the product's, then the VM's id.
pub fn group_name(vm: &str) -> String {
    format!("{DIR_NAME}-{vm}")
}

/// Whether `vm` looks like a VM id (a UUID's 36 characters).
pub fn check_vm(vm: &str) -> Result<(), Reply> {
    let ok = vm.len() == 36
        && vm.bytes().enumerate().all(|(i, b)| {
            matches!(i, 8 | 13 | 18 | 23) == (b == b'-') && (b == b'-' || b.is_ascii_hexdigit())
        });
    if ok {
        Ok(())
    } else {
        Err(Reply::invalid("not a VM id"))
    }
}

/// One VM's group, as recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub vm: String,
    /// Whose VM it is: only they (or root) may remove it.
    pub uid: u32,
    pub cores: u32,
    pub host_cores: u32,
}

/// What is kept across the helper's restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    /// An administrator allowed VMs cache and bandwidth shares.
    #[serde(default)]
    pub allowed: bool,
    #[serde(default)]
    pub groups: Vec<Group>,
}

/// The cache this processor shares out.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cache {
    /// Its ways: the bits of `cbm_mask`.
    ways: u32,
    /// The fewest ways a group may have.
    min_ways: u32,
    /// The cache domains (one per socket, usually).
    domains: Vec<u32>,
}

/// The memory bandwidth it caps.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bandwidth {
    /// The value meaning no cap (100 on Intel, 2048 on AMD).
    max: u64,
    min: u64,
    step: u64,
    domains: Vec<u32>,
}

/// vmcraft's resctrl groups.
#[derive(Debug)]
pub struct Resctrl {
    /// The resctrl mount (`/sys/fs/resctrl`).
    root: PathBuf,
    /// procfs (`/proc`), to check whose processes are given and list their threads.
    proc: PathBuf,
    state: Option<PathBuf>,
    saved: Saved,
    /// What the processor offers, read before vmcraft changed the default group, and
    /// again once no group is left.
    hardware: Option<Hardware>,
}

/// The cache (or why it isn't shared) and the bandwidth this processor shares out.
#[derive(Debug, Clone)]
struct Hardware {
    cache: Result<Cache, String>,
    bandwidth: Option<Bandwidth>,
}

impl Resctrl {
    /// vmcraft's groups under `root`, with the record at `state`: groups that are gone
    /// (the computer restarted, or resctrl was mounted again) are dropped.
    pub fn new(root: PathBuf, proc: PathBuf, state: Option<PathBuf>) -> Self {
        let mut saved: Saved = state.as_deref().map(load).unwrap_or_default();
        saved
            .groups
            .retain(|g| check_vm(&g.vm).is_ok() && g.cores > 0 && g.cores <= g.host_cores);
        saved.groups.truncate(MAX_GROUPS);
        saved
            .groups
            .retain(|g| root.join(group_name(&g.vm)).is_dir());
        Self {
            root,
            proc,
            state,
            saved,
            hardware: None,
        }
    }

    /// At the helper's start: removes vmcraft's groups whose processes are gone, and
    /// any it has no record of, and lays the rest out again (the default group gets
    /// its ways back when none is left).
    pub fn tidy(&mut self) {
        let had = !self.saved.groups.is_empty();
        self.prune(None);
        let prefix = format!("{DIR_NAME}-");
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.take(MAX_GROUPS * 4).flatten() {
                let name = entry.file_name();
                let Some(vm) = name.to_str().and_then(|n| n.strip_prefix(&prefix)) else {
                    continue;
                };
                if !self.saved.groups.iter().any(|g| g.vm == vm) {
                    let _ = std::fs::remove_dir(entry.path());
                }
            }
        }
        if had {
            let hardware = self.hardware();
            if let Ok(layout) = Self::layout(&hardware, &self.saved.groups) {
                let _ = self.apply(&hardware, &layout);
            }
        }
        self.save();
    }

    fn hardware(&mut self) -> Hardware {
        if let Some(hardware) = self
            .hardware
            .as_ref()
            .filter(|_| !self.saved.groups.is_empty())
        {
            return hardware.clone();
        }
        let hardware = Hardware {
            cache: self.cache(),
            bandwidth: self.bandwidth(),
        };
        self.hardware = Some(hardware.clone());
        hardware
    }

    fn save(&self) -> bool {
        self.state
            .as_deref()
            .is_none_or(|path| crate::service::save_json(path, &self.saved).is_ok())
    }

    /// Whether shares are allowed, what this processor offers, and the groups.
    pub fn status(&self) -> Value {
        json!({
            "allowed": self.saved.allowed,
            "mounted": self.root.join("schemata").is_file(),
            "cache_ways": self.cache().map(|c| c.ways).ok().filter(|_| self.saved.groups.is_empty()),
            "bandwidth": self.bandwidth().is_some(),
            "groups": self.saved.groups.iter().map(|g| json!({
                "vm": g.vm, "cores": g.cores, "host_cores": g.host_cores,
            })).collect::<Vec<_>>(),
        })
    }

    /// Turns VMs' shares on or off (kept across restarts). Groups already made stay
    /// until their VMs stop.
    pub fn allow(&mut self, allowed: bool) -> Value {
        self.saved.allowed = allowed;
        json!({"allowed": allowed, "kept": self.save()})
    }

    /// Gives VM `vm` (the caller's, `uid`) a group with a share for `cores` of
    /// `host_cores`, and puts the caller's processes `pids`, with all their threads,
    /// in it.
    pub fn join(
        &mut self,
        uid: u32,
        vm: &str,
        cores: u32,
        host_cores: u32,
        pids: &[u32],
    ) -> Result<Value, Reply> {
        check_vm(vm)?;
        if !self.saved.allowed {
            return Err(Reply::denied(
                "an administrator hasn't allowed VMs cache and bandwidth shares",
            ));
        }
        if cores == 0 || host_cores > MAX_CORES || cores > host_cores {
            return Err(Reply::invalid(format!(
                "cores are 1 to the host's, at most {MAX_CORES}"
            )));
        }
        if pids.is_empty() || pids.len() > MAX_PROCESSES {
            return Err(Reply::invalid(format!(
                "1 to {MAX_PROCESSES} processes are put in a group"
            )));
        }
        if !self.root.join("schemata").is_file() {
            return Err(Reply::invalid("resctrl isn't mounted"));
        }
        let mut threads = Vec::new();
        for pid in pids {
            threads.extend(self.threads_of(uid, *pid)?);
        }
        self.prune(Some(vm));
        let group = Group {
            vm: vm.to_owned(),
            uid,
            cores,
            host_cores,
        };
        let mut groups = self.saved.groups.clone();
        let full = groups.len() >= MAX_GROUPS;
        match groups.iter_mut().find(|g| g.vm == vm) {
            Some(old) if old.uid != uid && uid != 0 => {
                return Err(Reply::denied("that VM's group is another user's"));
            }
            Some(old) => *old = group,
            None if full => {
                return Err(Reply::failed(format!(
                    "{DIR_NAME} already has {MAX_GROUPS} groups"
                )));
            }
            None => groups.push(group),
        }
        let hardware = self.hardware();
        let layout = Self::layout(&hardware, &groups)?;
        let dir = self.root.join(group_name(vm));
        match std::fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(Reply::failed(format!(
                    "the group couldn't be made (every one the processor has may be taken): {e}"
                )));
            }
        }
        if let Err(reply) = self.apply(&hardware, &layout) {
            let _ = std::fs::remove_dir(&dir);
            return Err(reply);
        }
        let mut moved = 0_usize;
        for thread in &threads {
            // A thread that ended since it was listed is no loss.
            if write(&dir.join("tasks"), &thread.to_string()).is_ok() {
                moved += 1;
            }
        }
        self.saved.groups = groups;
        let kept = self.save();
        let mine = layout.iter().find(|line| line.group.as_deref() == Some(vm));
        Ok(json!({
            "group": group_name(vm),
            "cache": mine.and_then(|l| l.cache.as_ref()),
            "bandwidth": mine.and_then(|l| l.bandwidth),
            "threads": moved,
            "kept": kept,
        }))
    }

    /// Removes VM `vm`'s group (the caller's, `uid`, unless root): its threads go back to
    /// the default group, and the others' shares are laid out again.
    pub fn leave(&mut self, uid: u32, vm: &str) -> Result<Value, Reply> {
        check_vm(vm)?;
        let Some(group) = self.saved.groups.iter().find(|g| g.vm == vm) else {
            return Ok(json!({"removed": false}));
        };
        if group.uid != uid && uid != 0 {
            return Err(Reply::denied("that VM's group is another user's"));
        }
        let _ = std::fs::remove_dir(self.root.join(group_name(vm)));
        self.saved.groups.retain(|g| g.vm != vm);
        self.prune(None);
        let hardware = self.hardware();
        let layout = Self::layout(&hardware, &self.saved.groups)?;
        self.apply(&hardware, &layout)?;
        if self.saved.groups.is_empty() {
            // The default group has every way back: read the processor afresh next time.
            self.hardware = None;
        }
        Ok(json!({"removed": true, "kept": self.save()}))
    }

    /// Drops groups whose processes are all gone (their VM stopped without leaving),
    /// but `keep`'s.
    fn prune(&mut self, keep: Option<&str>) {
        let root = self.root.clone();
        self.saved.groups.retain(|g| {
            if Some(g.vm.as_str()) == keep {
                return true;
            }
            let dir = root.join(group_name(&g.vm));
            let empty = read(&dir.join("tasks")).is_none_or(|t| t.trim().is_empty());
            if empty {
                let _ = std::fs::remove_dir(&dir);
            }
            !empty
        });
    }

    /// The threads of process `pid`, if it is `uid`'s (root's callers may give any).
    fn threads_of(&self, uid: u32, pid: u32) -> Result<Vec<u32>, Reply> {
        check_owner(&self.proc, uid, pid)?;
        let process = self.proc.join(pid.to_string());
        let threads: Vec<u32> = std::fs::read_dir(process.join("task"))
            .map_err(|_| Reply::invalid(format!("no process {pid}")))?
            .take(MAX_THREADS)
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect();
        Ok(threads)
    }

    fn cache(&self) -> Result<Cache, String> {
        let info = self.root.join("info");
        if info.join("L3CODE").is_dir() {
            return Err(
                "the cache is split into code and data (CDP), which shares don't use".into(),
            );
        }
        let mask = read(&info.join("L3/cbm_mask"))
            .and_then(|m| u64::from_str_radix(m.trim(), 16).ok())
            .ok_or("this processor doesn't share out its cache")?;
        let ways = mask.count_ones();
        if mask != (1_u64 << ways).wrapping_sub(1) || ways == 0 {
            return Err("the cache's mask isn't one run of ways".into());
        }
        let min_ways = read(&info.join("L3/min_cbm_bits"))
            .and_then(|m| m.trim().parse().ok())
            .unwrap_or(1_u32)
            .max(1);
        let domains = self.domains("L3");
        if domains.is_empty() {
            return Err("the cache's domains couldn't be read".into());
        }
        Ok(Cache {
            ways,
            min_ways,
            domains,
        })
    }

    fn bandwidth(&self) -> Option<Bandwidth> {
        let info = self.root.join("info/MB");
        let number = |file: &str| read(&info.join(file)).and_then(|t| t.trim().parse::<u64>().ok());
        let min = number("min_bandwidth")?;
        let step = number("bandwidth_gran")?.max(1);
        let schemata = read(&self.root.join("schemata"))?;
        let max = schemata
            .lines()
            .find_map(|line| line.trim().strip_prefix("MB:"))
            .and_then(|values| values.split(';').next()?.split_once('='))
            .and_then(|(_, value)| value.trim().parse::<u64>().ok())?;
        if max > MAX_BANDWIDTH_STEPS || max <= min {
            return None;
        }
        Some(Bandwidth {
            max,
            min,
            step,
            domains: self.domains("MB"),
        })
    }

    /// The domain ids the default group's `kind` line lists.
    fn domains(&self, kind: &str) -> Vec<u32> {
        read(&self.root.join("schemata"))
            .unwrap_or_default()
            .lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix(kind)?
                    .strip_prefix(':')
                    .map(str::to_owned)
            })
            .map(|values| {
                values
                    .split(';')
                    .filter_map(|pair| pair.split_once('=')?.0.trim().parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Each group's mask and cap, and the default group's mask, for `groups`.
    fn layout(hardware: &Hardware, groups: &[Group]) -> Result<Vec<Line>, Reply> {
        let cache = hardware.cache.as_ref().ok();
        let bandwidth = hardware.bandwidth.as_ref();
        if cache.is_none() && bandwidth.is_none() {
            return Err(Reply::invalid(match &hardware.cache {
                Err(why) if why.contains("CDP") => why.clone(),
                _ => "this processor shares out neither its cache nor its memory bandwidth".into(),
            }));
        }
        let mut lines = Vec::new();
        let mut top = cache.as_ref().map_or(0, |c| c.ways);
        for group in groups {
            let share = |whole: u64| {
                (whole.saturating_mul(u64::from(group.cores)))
                    .div_ceil(u64::from(group.host_cores.max(1)))
            };
            let cache_mask = match cache {
                Some(c) => {
                    let ways = u32::try_from(share(u64::from(c.ways)))
                        .unwrap_or(u32::MAX)
                        .max(c.min_ways);
                    // The default group keeps the fewest ways a group may have.
                    if top < ways || top - ways < c.min_ways {
                        return Err(Reply::failed(
                            "the cache has no ways left for another VM's share",
                        ));
                    }
                    top -= ways;
                    Some(mask(top, ways))
                }
                None => None,
            };
            let cap = bandwidth.map(|b| {
                let wanted = share(b.max).div_ceil(b.step).saturating_mul(b.step);
                wanted.clamp(b.min, b.max)
            });
            lines.push(Line {
                group: Some(group.vm.clone()),
                cache: cache_mask,
                bandwidth: cap,
            });
        }
        lines.push(Line {
            group: None,
            cache: cache.map(|_| mask(0, top)),
            bandwidth: None,
        });
        Ok(lines)
    }

    /// Writes the layout: the default group's mask last when it grows, first when it
    /// shrinks, so no two groups ever share ways in between.
    fn apply(&self, hardware: &Hardware, layout: &[Line]) -> Result<(), Reply> {
        let cache = hardware.cache.as_ref().ok();
        let bandwidth = hardware.bandwidth.as_ref();
        let schemata = |line: &Line| {
            let mut text = String::new();
            if let (Some(c), Some(m)) = (cache, &line.cache) {
                let values: Vec<String> = c.domains.iter().map(|d| format!("{d}={m}")).collect();
                text.push_str(&format!("L3:{}\n", values.join(";")));
            }
            if let (Some(b), Some(cap)) = (bandwidth, line.bandwidth) {
                let values: Vec<String> = b.domains.iter().map(|d| format!("{d}={cap}")).collect();
                text.push_str(&format!("MB:{}\n", values.join(";")));
            }
            text
        };
        let file = |line: &Line| match &line.group {
            Some(vm) => self.root.join(group_name(vm)).join("schemata"),
            None => self.root.join("schemata"),
        };
        let (default, groups): (Vec<&Line>, Vec<&Line>) =
            layout.iter().partition(|line| line.group.is_none());
        let write_all = |lines: &[&Line]| -> Result<(), Reply> {
            for line in lines {
                let text = schemata(line);
                if !text.is_empty() {
                    write(&file(line), &text).map_err(|e| {
                        Reply::failed(format!(
                            "the cache and bandwidth shares couldn't be set: {e}"
                        ))
                    })?;
                }
            }
            Ok(())
        };
        // Shrinking the default group first frees the ways the groups move into.
        write_all(&default)?;
        write_all(&groups)?;
        write_all(&default)
    }
}

/// Whether process `pid` is `uid`'s (its real and effective user); root's callers may
/// give any process.
pub(crate) fn check_owner(proc: &Path, uid: u32, pid: u32) -> Result<(), Reply> {
    let status = read(&proc.join(pid.to_string()).join("status"))
        .ok_or_else(|| Reply::invalid(format!("no process {pid}")))?;
    let owners: Vec<u32> = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .map(|ids| {
            ids.split_whitespace()
                .filter_map(|id| id.parse().ok())
                .collect()
        })
        .unwrap_or_default();
    let theirs = owners.len() >= 2 && owners.iter().take(2).all(|owner| *owner == uid);
    if uid != 0 && !theirs {
        return Err(Reply::denied(format!("process {pid} isn't the caller's")));
    }
    Ok(())
}

/// One group's schemata: `None` for the default group.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    group: Option<String>,
    /// The cache mask, in hex.
    cache: Option<String>,
    bandwidth: Option<u64>,
}

/// `ways` bits from bit `from`, in hex.
fn mask(from: u32, ways: u32) -> String {
    let bits = if ways >= 64 {
        u64::MAX
    } else {
        (1_u64 << ways).wrapping_sub(1)
    };
    format!("{:x}", bits.checked_shl(from).unwrap_or(0))
}

fn read(path: &Path) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_FILE).read_to_string(&mut text))
        .ok()?;
    Some(text)
}

/// Writes one value to a resctrl file. resctrl makes its files with each group;
/// `create` only matters for the plain folders tests use.
fn write(path: &Path, value: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?
        .write_all(value.as_bytes())
}

fn load(path: &Path) -> Saved {
    let Ok(file) = std::fs::File::open(path) else {
        return Saved::default();
    };
    let mut text = Vec::new();
    if file.take(MAX_FILE + 1).read_to_end(&mut text).is_err() || text.len() as u64 > MAX_FILE {
        return Saved::default();
    }
    serde_json::from_slice(&text).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;

    const VM_A: &str = "00000000-0000-0000-0000-00000000000a";
    const VM_B: &str = "00000000-0000-0000-0000-00000000000b";
    const ME: u32 = 1000;

    /// A resctrl mount with a 12-way cache (min 2) on two domains and Intel's
    /// percentage bandwidth, and /proc with processes 100 (mine, threads 100 and 101)
    /// and 200 (root's).
    fn host() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("resctrl");
        std::fs::create_dir_all(root.join("info/L3")).unwrap();
        std::fs::create_dir_all(root.join("info/MB")).unwrap();
        std::fs::write(root.join("info/L3/cbm_mask"), "fff\n").unwrap();
        std::fs::write(root.join("info/L3/min_cbm_bits"), "2\n").unwrap();
        std::fs::write(root.join("info/MB/min_bandwidth"), "10\n").unwrap();
        std::fs::write(root.join("info/MB/bandwidth_gran"), "10\n").unwrap();
        std::fs::write(
            root.join("schemata"),
            "    L3:0=fff;1=fff\n    MB:0=100;1=100\n",
        )
        .unwrap();
        let proc = dir.path().join("proc");
        for (pid, uid, threads) in [(100, ME, vec![100, 101]), (200, 0, vec![200])] {
            let process = proc.join(pid.to_string());
            std::fs::create_dir_all(&process).unwrap();
            std::fs::write(
                process.join("status"),
                format!("Name:\tqemu\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
            )
            .unwrap();
            for thread in threads {
                std::fs::create_dir_all(process.join("task").join(thread.to_string())).unwrap();
            }
        }
        (dir, root, proc)
    }

    fn file(root: &Path, path: &str) -> String {
        std::fs::read_to_string(root.join(path)).unwrap()
    }

    #[test]
    fn a_vm_gets_ways_from_the_top_and_the_host_keeps_the_rest() {
        let (dir, root, proc) = host();
        let state = dir.path().join("resctrl.json");
        let mut shares = Resctrl::new(root.clone(), proc.clone(), Some(state.clone()));
        let refused = shares.join(ME, VM_A, 2, 8, &[100]).unwrap_err();
        assert!(matches!(refused, Reply::Denied { .. }), "{refused:?}");
        shares.allow(true);

        // 2 of 8 cores: 3 of 12 ways, the top ones, and 30% of the bandwidth (25%
        // rounded up to the 10% steps).
        let joined = shares.join(ME, VM_A, 2, 8, &[100]).unwrap();
        assert_eq!(joined["cache"], "e00");
        assert_eq!(joined["bandwidth"], 30);
        assert_eq!(joined["threads"], 2);
        let group = format!("{DIR_NAME}-{VM_A}");
        assert_eq!(
            file(&root, &format!("{group}/schemata")),
            "L3:0=e00;1=e00\nMB:0=30;1=30\n"
        );
        assert_eq!(file(&root, "schemata"), "L3:0=1ff;1=1ff\n");
        // A plain file keeps the last thread written; resctrl takes each in turn.
        let last = file(&root, &format!("{group}/tasks"));
        assert!(last == "100" || last == "101", "{last}");

        // A second VM, 4 of 8 cores: 6 ways below the first; the host keeps 3.
        let joined = shares.join(ME, VM_B, 4, 8, &[100]).unwrap();
        assert_eq!(joined["cache"], "1f8");
        assert_eq!(file(&root, "schemata"), "L3:0=7;1=7\n");

        // Kept across the helper's restart.
        let again = Resctrl::new(root.clone(), proc.clone(), Some(state.clone()));
        assert_eq!(again.status()["groups"].as_array().unwrap().len(), 2);
        assert_eq!(again.status()["allowed"], true);

        // The first leaves: the second moves to the top, the host gets the rest back.
        // resctrl removes a group whatever files it shows; this fake one needs help.
        std::fs::remove_dir_all(root.join(&group)).unwrap();
        shares.leave(ME, VM_A).unwrap();
        assert_eq!(
            file(&root, &format!("{DIR_NAME}-{VM_B}/schemata")),
            "L3:0=fc0;1=fc0\nMB:0=50;1=50\n"
        );
        assert_eq!(file(&root, "schemata"), "L3:0=3f;1=3f\n");
        std::fs::remove_dir_all(root.join(format!("{DIR_NAME}-{VM_B}"))).unwrap();
        shares.leave(ME, VM_B).unwrap();
        assert_eq!(file(&root, "schemata"), "L3:0=fff;1=fff\n");
        assert_eq!(shares.leave(ME, VM_B).unwrap()["removed"], false);
    }

    #[test]
    fn only_the_callers_processes_and_groups_are_touched() {
        let (_dir, root, proc) = host();
        let mut shares = Resctrl::new(root.clone(), proc, None);
        shares.allow(true);
        let refused = shares.join(ME, VM_A, 1, 8, &[200]).unwrap_err();
        assert!(matches!(refused, Reply::Denied { .. }), "{refused:?}");
        assert!(matches!(
            shares.join(ME, VM_A, 1, 8, &[999]),
            Err(Reply::Invalid { .. })
        ));
        shares.join(ME, VM_A, 1, 8, &[100]).unwrap();
        assert!(matches!(
            shares.leave(1001, VM_A),
            Err(Reply::Denied { .. })
        ));
        assert!(matches!(
            shares.join(1001, VM_A, 1, 8, &[100]),
            Err(Reply::Denied { .. })
        ));
        assert!(shares.join(0, VM_B, 1, 8, &[200]).is_ok(), "root may");
        for bad in ["../etc", "", "0000000000000000000000000000000000000"] {
            assert!(matches!(
                shares.join(ME, bad, 1, 8, &[100]),
                Err(Reply::Invalid { .. })
            ));
        }
        assert!(matches!(
            shares.join(ME, VM_B, 9, 8, &[100]),
            Err(Reply::Invalid { .. })
        ));
    }

    #[test]
    fn the_cache_runs_out_and_groups_of_stopped_vms_are_pruned() {
        let (_dir, root, proc) = host();
        let mut shares = Resctrl::new(root.clone(), proc, None);
        shares.allow(true);
        // 7 of 8 cores: 11 of 12 ways, leaving the host 1, fewer than 2.
        let full = shares.join(ME, VM_A, 7, 8, &[100]).unwrap_err();
        assert!(matches!(full, Reply::Failed { .. }), "{full:?}");
        assert!(!root.join(format!("{DIR_NAME}-{VM_A}")).exists());
        shares.join(ME, VM_A, 6, 8, &[100]).unwrap();
        // VM A stopped without leaving: its group's tasks are gone.
        std::fs::write(root.join(format!("{DIR_NAME}-{VM_A}/tasks")), "").unwrap();
        let joined = shares.join(ME, VM_B, 6, 8, &[100]).unwrap();
        assert_eq!(joined["cache"], "ff8");
        assert_eq!(shares.status()["groups"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn cdp_and_a_processor_without_rdt_are_refused() {
        let (_dir, root, proc) = host();
        std::fs::create_dir_all(root.join("info/L3CODE")).unwrap();
        std::fs::remove_dir_all(root.join("info/MB")).unwrap();
        let mut shares = Resctrl::new(root.clone(), proc.clone(), None);
        shares.allow(true);
        assert!(matches!(
            shares.join(ME, VM_A, 1, 8, &[100]),
            Err(Reply::Invalid { .. })
        ));
        // Bandwidth only (AMD's steps, 2048 meaning no cap).
        std::fs::remove_dir_all(root.join("info/L3CODE")).unwrap();
        std::fs::remove_dir_all(root.join("info/L3")).unwrap();
        std::fs::create_dir_all(root.join("info/MB")).unwrap();
        std::fs::write(root.join("info/MB/min_bandwidth"), "0\n").unwrap();
        std::fs::write(root.join("info/MB/bandwidth_gran"), "1\n").unwrap();
        std::fs::write(root.join("schemata"), "MB:0=2048\n").unwrap();
        let joined = shares.join(ME, VM_A, 1, 8, &[100]).unwrap();
        assert_eq!(joined["bandwidth"], 256);
        assert_eq!(joined["cache"], Value::Null);
    }

    #[test]
    fn a_forged_record_is_cleaned() {
        let (dir, root, proc) = host();
        std::fs::create_dir(root.join(format!("{DIR_NAME}-{VM_A}"))).unwrap();
        let state = dir.path().join("resctrl.json");
        std::fs::write(
            &state,
            format!(
                r#"{{"allowed": true, "groups": [
                    {{"vm": "{VM_A}", "uid": 1000, "cores": 2, "host_cores": 8}},
                    {{"vm": "{VM_B}", "uid": 1000, "cores": 2, "host_cores": 8}},
                    {{"vm": "../../x", "uid": 1000, "cores": 2, "host_cores": 8}},
                    {{"vm": "{VM_A}", "uid": 1000, "cores": 9, "host_cores": 8}}]}}"#
            ),
        )
        .unwrap();
        let shares = Resctrl::new(root, proc, Some(state));
        let groups = shares.status()["groups"].as_array().unwrap().clone();
        assert_eq!(groups.len(), 1, "{groups:?}");
        assert_eq!(groups[0]["vm"], VM_A);
    }

    #[test]
    fn masks_are_runs_of_bits() {
        assert_eq!(mask(9, 3), "e00");
        assert_eq!(mask(0, 9), "1ff");
        assert_eq!(mask(0, 0), "0");
        assert_eq!(mask(0, 64), "ffffffffffffffff");
    }
}
