//! Keeping the host's own programs off isolated VMs' cores (M8.9), off by default.
//!
//! The VMs run under the user's service, inside `user.slice`, and cgroup v2 never lets
//! a group use CPUs its parent lacks: limiting `user.slice` would lock the VMs out of
//! their own cores too. So each isolated VM's QEMU and helpers first move to a systemd
//! scope of their own under `<product>.slice` (a transient unit, as libvirt's
//! `machine.slice`), allowed the VM's cores, with its CPU weight and limit; then
//! `system.slice`, `user.slice` and `init.scope` are limited, at runtime, to the CPUs no
//! such VM holds. The limits go when the last VM stops, when the helper restarts, or
//! when an administrator turns the feature off; a scope goes by itself with its
//! processes.
//!
//! An administrator turns it on (`cores.enable`); then VMs starting use it without a
//! password (`cores.keep`). Only the caller's own processes move, the first being QEMU,
//! and the host always keeps a CPU.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use vm_core::branding::DIR_NAME;

use crate::proto::Reply;
use crate::resctrl::{MAX_PROCESSES, check_owner, check_vm};
use crate::system::{Program, Runner};

/// The units limited while isolated VMs run.
pub const LIMITED: [&str; 3] = ["system.slice", "user.slice", "init.scope"];
/// The highest CPU number taken.
pub const MAX_CPU: u32 = 8191;
/// The most VMs recorded.
const MAX_VMS: usize = 256;
/// The largest file read.
const MAX_FILE: u64 = 64 * 1024;
/// The largest CPU weight (cgroup v2's).
const MAX_WEIGHT: u32 = 10_000;

/// One VM kept apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    pub vm: String,
    pub uid: u32,
    /// QEMU's process, and when it started (clock ticks since boot), so a later
    /// process given the same number isn't taken for it.
    pub pid: u32,
    pub start: u64,
    pub cpus: Vec<u32>,
}

/// What is kept across the helper's restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    /// An administrator turned the feature on.
    #[serde(default)]
    pub enabled: bool,
    /// The units are limited now.
    #[serde(default)]
    pub applied: bool,
    #[serde(default)]
    pub vms: Vec<Kept>,
}

/// What a VM asks for: its CPUs, weight and cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keep<'a> {
    pub vm: &'a str,
    pub pids: &'a [u32],
    pub cpus: &'a [u32],
    pub weight: Option<u32>,
    pub limit_percent: Option<u32>,
}

#[derive(Debug)]
pub struct HostCores {
    sysfs: PathBuf,
    proc: PathBuf,
    state: Option<PathBuf>,
    saved: Saved,
}

impl HostCores {
    pub fn new(sysfs: PathBuf, proc: PathBuf, state: Option<PathBuf>) -> Self {
        let mut saved: Saved = state.as_deref().map(load).unwrap_or_default();
        saved.vms.truncate(MAX_VMS);
        Self {
            sysfs,
            proc,
            state,
            saved,
        }
    }

    fn save(&self) -> bool {
        self.state
            .as_deref()
            .is_none_or(|path| crate::service::save_json(path, &self.saved).is_ok())
    }

    /// At the helper's start: limits left by an earlier run are lifted. VMs still
    /// running stay in their scopes, and are kept apart again at their next start.
    pub fn restore_at_start(&mut self, runner: &dyn Runner) {
        if self.saved.applied {
            let _ = self.lift(runner);
        }
        self.saved.vms.clear();
        self.save();
    }

    /// Whether it is on, the VMs kept apart, and the CPUs the host's programs have.
    pub fn status(&self) -> Value {
        json!({
            "enabled": self.saved.enabled,
            "applied": self.saved.applied,
            "vms": self.saved.vms.iter().map(|k| json!({
                "vm": k.vm, "cpus": format_cpus(&k.cpus),
            })).collect::<Vec<_>>(),
            "host_cpus": self.saved.applied.then(|| format_cpus(&self.host_cpus())),
        })
    }

    /// Turns the feature on or off (kept across restarts). Off lifts the limits now.
    pub fn enable(&mut self, runner: &dyn Runner, enabled: bool) -> Result<Value, Reply> {
        self.saved.enabled = enabled;
        if !enabled {
            self.saved.vms.clear();
            if self.saved.applied {
                self.lift(runner)?;
            }
        }
        Ok(json!({"enabled": enabled, "kept": self.save()}))
    }

    /// Moves VM `keep.vm`'s processes (the caller's, `uid`; QEMU first) to a scope of
    /// their own allowed `keep.cpus`, and limits the host's units to the CPUs no such
    /// VM holds.
    pub fn keep(&mut self, runner: &dyn Runner, uid: u32, keep: &Keep<'_>) -> Result<Value, Reply> {
        check_vm(keep.vm)?;
        if !self.saved.enabled {
            return Err(Reply::denied(
                "an administrator hasn't turned on keeping the host's programs off VMs' cores",
            ));
        }
        if keep.pids.is_empty() || keep.pids.len() > MAX_PROCESSES {
            return Err(Reply::invalid(format!(
                "1 to {MAX_PROCESSES} processes are kept apart"
            )));
        }
        if keep.weight.is_some_and(|w| w == 0 || w > MAX_WEIGHT)
            || keep
                .limit_percent
                .is_some_and(|p| p == 0 || p > 100 * (MAX_CPU + 1))
        {
            return Err(Reply::invalid("the CPU weight or limit is out of range"));
        }
        let online = self.online();
        let mut cpus = keep.cpus.to_vec();
        cpus.sort_unstable();
        cpus.dedup();
        if cpus.is_empty() || cpus.iter().any(|cpu| !online.contains(cpu)) {
            return Err(Reply::invalid("the CPUs must be some of this computer's"));
        }
        for pid in keep.pids {
            check_owner(&self.proc, uid, *pid)?;
        }
        let qemu = *keep.pids.first().unwrap_or(&0);
        let name = read(&self.proc.join(qemu.to_string()).join("comm")).unwrap_or_default();
        if !name.trim().starts_with("qemu-system") {
            return Err(Reply::invalid("the first process must be the VM's QEMU"));
        }
        let start =
            start_time(&self.proc, qemu).ok_or_else(|| Reply::invalid("no such process"))?;
        self.prune();
        if self
            .saved
            .vms
            .iter()
            .any(|k| k.vm == keep.vm && k.uid != uid && uid != 0)
        {
            return Err(Reply::denied("that VM is another user's"));
        }
        let mut vms = self.saved.vms.clone();
        vms.retain(|k| k.vm != keep.vm);
        if vms.len() >= MAX_VMS {
            return Err(Reply::failed("too many VMs are kept apart"));
        }
        vms.push(Kept {
            vm: keep.vm.to_owned(),
            uid,
            pid: qemu,
            start,
            cpus: cpus.clone(),
        });
        if host_cpus(&online, &vms).is_empty() {
            return Err(Reply::invalid(
                "no CPU would be left for the host's own programs",
            ));
        }

        let scope = format!("{DIR_NAME}-vm-{}-{qemu}.scope", keep.vm);
        let mut args: Vec<String> = [
            "call",
            "org.freedesktop.systemd1",
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
            "StartTransientUnit",
            "ssa(sv)a(sa(sv))",
            &scope,
            "fail",
        ]
        .iter()
        .map(|a| (*a).to_owned())
        .collect();
        let mut properties: Vec<Vec<String>> = Vec::new();
        let mut pids = vec!["PIDs".into(), "au".into(), keep.pids.len().to_string()];
        pids.extend(keep.pids.iter().map(u32::to_string));
        properties.push(pids);
        properties.push(vec![
            "Slice".into(),
            "s".into(),
            format!("{DIR_NAME}.slice"),
        ]);
        properties.push(vec![
            "Description".into(),
            "s".into(),
            format!("{DIR_NAME} VM {}", keep.vm),
        ]);
        let mask = cpu_mask(&cpus);
        let mut allowed = vec!["AllowedCPUs".into(), "ay".into(), mask.len().to_string()];
        allowed.extend(mask.iter().map(u8::to_string));
        properties.push(allowed);
        properties.push(vec![
            "CPUWeight".into(),
            "t".into(),
            keep.weight.unwrap_or(100).to_string(),
        ]);
        if let Some(percent) = keep.limit_percent {
            properties.push(vec![
                "CPUQuotaPerSecUSec".into(),
                "t".into(),
                (u64::from(percent) * 10_000).to_string(),
            ]);
        }
        args.push(properties.len().to_string());
        args.extend(properties.into_iter().flatten());
        args.push("0".into());
        runner
            .run(Program::Busctl, &args)
            .map_err(|e| Reply::failed(format!("the VM's scope couldn't be made: {e}")))?;

        self.saved.vms = vms;
        let host = self.apply(runner)?;
        Ok(json!({"scope": scope, "host_cpus": format_cpus(&host), "kept": self.save()}))
    }

    /// Forgets VM `vm` (the caller's, unless root) and gives its CPUs back to the host's
    /// programs; with no VM left, the limits go.
    pub fn release(&mut self, runner: &dyn Runner, uid: u32, vm: &str) -> Result<Value, Reply> {
        check_vm(vm)?;
        if self
            .saved
            .vms
            .iter()
            .any(|k| k.vm == vm && k.uid != uid && uid != 0)
        {
            return Err(Reply::denied("that VM is another user's"));
        }
        let before = self.saved.vms.len();
        self.saved.vms.retain(|k| k.vm != vm);
        self.prune();
        let released = self.saved.vms.len() != before;
        if self.saved.applied {
            self.apply(runner)?;
        }
        Ok(json!({"released": released, "kept": self.save()}))
    }

    /// Between requests: VMs whose QEMU ended give their CPUs back.
    pub fn tick(&mut self, runner: &dyn Runner) {
        let before = self.saved.vms.len();
        self.prune();
        if self.saved.vms.len() != before && self.saved.applied {
            if let Err(e) = self.apply(runner) {
                eprintln!(
                    "{}: the host's CPUs couldn't be given back: {e:?}",
                    DIR_NAME
                );
            }
            self.save();
        }
    }

    /// Drops VMs whose QEMU is gone.
    fn prune(&mut self) {
        let proc = self.proc.clone();
        self.saved
            .vms
            .retain(|k| start_time(&proc, k.pid) == Some(k.start));
    }

    fn online(&self) -> Vec<u32> {
        read(&self.sysfs.join("devices/system/cpu/online"))
            .map(|text| parse_cpus(text.trim()))
            .unwrap_or_default()
    }

    fn host_cpus(&self) -> Vec<u32> {
        host_cpus(&self.online(), &self.saved.vms)
    }

    /// Limits the units to the CPUs no VM holds, or lifts the limits with no VM left.
    fn apply(&mut self, runner: &dyn Runner) -> Result<Vec<u32>, Reply> {
        if self.saved.vms.is_empty() {
            self.lift(runner)?;
            return Ok(self.online());
        }
        let host = self.host_cpus();
        let list = format_cpus(&host);
        for unit in LIMITED {
            runner
                .run(
                    Program::Systemctl,
                    &[
                        "set-property".into(),
                        "--runtime".into(),
                        unit.into(),
                        format!("AllowedCPUs={list}"),
                    ],
                )
                .map_err(|e| Reply::failed(format!("{unit} couldn't be limited: {e}")))?;
        }
        self.saved.applied = true;
        Ok(host)
    }

    fn lift(&mut self, runner: &dyn Runner) -> Result<(), Reply> {
        let mut failed = None;
        for unit in LIMITED {
            if let Err(e) = runner.run(
                Program::Systemctl,
                &[
                    "set-property".into(),
                    "--runtime".into(),
                    unit.into(),
                    "AllowedCPUs=".into(),
                ],
            ) {
                failed = Some(format!("{unit}'s limit couldn't be lifted: {e}"));
            }
        }
        match failed {
            Some(why) => Err(Reply::failed(why)),
            None => {
                self.saved.applied = false;
                Ok(())
            }
        }
    }
}

/// The online CPUs no VM in `vms` holds.
fn host_cpus(online: &[u32], vms: &[Kept]) -> Vec<u32> {
    online
        .iter()
        .copied()
        .filter(|cpu| !vms.iter().any(|k| k.cpus.contains(cpu)))
        .collect()
}

/// When process `pid` started (`/proc/<pid>/stat`'s 22nd field), if it runs.
fn start_time(proc: &Path, pid: u32) -> Option<u64> {
    let stat = read(&proc.join(pid.to_string()).join("stat"))?;
    // The name, in parentheses, may hold spaces: count from after its end.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// `0-3,8` to CPU numbers, at most [`MAX_CPU`].
fn parse_cpus(list: &str) -> Vec<u32> {
    let mut cpus = Vec::new();
    for part in list.split(',').filter(|p| !p.is_empty()) {
        let (from, to) = part.split_once('-').unwrap_or((part, part));
        let (Ok(from), Ok(to)) = (from.trim().parse::<u32>(), to.trim().parse::<u32>()) else {
            continue;
        };
        if from <= to && to <= MAX_CPU {
            cpus.extend(from..=to);
        }
    }
    cpus.sort_unstable();
    cpus.dedup();
    cpus
}

/// CPU numbers to `0-3,8`.
fn format_cpus(cpus: &[u32]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut run: Option<(u32, u32)> = None;
    for &cpu in cpus {
        run = match run {
            Some((from, to)) if cpu == to + 1 => Some((from, cpu)),
            Some((from, to)) => {
                parts.push(range(from, to));
                Some((cpu, cpu))
            }
            None => Some((cpu, cpu)),
        };
    }
    if let Some((from, to)) = run {
        parts.push(range(from, to));
    }
    parts.join(",")
}

fn range(from: u32, to: u32) -> String {
    if from == to {
        from.to_string()
    } else {
        format!("{from}-{to}")
    }
}

/// CPU numbers as systemd's `AllowedCPUs` bytes: CPU n is bit n % 8 of byte n / 8.
fn cpu_mask(cpus: &[u32]) -> Vec<u8> {
    let size = cpus.iter().max().map_or(0, |max| max / 8 + 1) as usize;
    let mut mask = vec![0_u8; size];
    for cpu in cpus {
        if let Some(byte) = mask.get_mut((cpu / 8) as usize) {
            *byte |= 1 << (cpu % 8);
        }
    }
    mask
}

fn read(path: &Path) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_FILE).read_to_string(&mut text))
        .ok()?;
    Some(text)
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

    use std::sync::Mutex;

    use super::*;

    const VM_A: &str = "00000000-0000-0000-0000-00000000000a";
    const VM_B: &str = "00000000-0000-0000-0000-00000000000b";
    const ME: u32 = 1000;

    /// Records what it is asked to run.
    #[derive(Default)]
    struct Record(Mutex<Vec<String>>);

    impl Runner for Record {
        fn run(&self, program: Program, args: &[String]) -> Result<String, String> {
            self.0
                .lock()
                .unwrap()
                .push(format!("{} {}", program.name(), args.join(" ")));
            Ok(String::new())
        }

        fn run_input(&self, program: Program, args: &[String], _: &str) -> Result<String, String> {
            self.run(program, args)
        }
    }

    impl Record {
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    /// Eight CPUs; QEMU 100 (mine, started at 5000), QEMU 300 (mine), a shell 200
    /// (mine) and process 400 (root's).
    fn host() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let sysfs = dir.path().join("sys");
        std::fs::create_dir_all(sysfs.join("devices/system/cpu")).unwrap();
        std::fs::write(sysfs.join("devices/system/cpu/online"), "0-7\n").unwrap();
        let proc = dir.path().join("proc");
        for (pid, uid, comm) in [
            (100, ME, "qemu-system-x86"),
            (300, ME, "qemu-system-x86"),
            (200, ME, "bash"),
            (400, 0, "qemu-system-x86"),
        ] {
            let p = proc.join(pid.to_string());
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(
                p.join("status"),
                format!("Uid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
            )
            .unwrap();
            std::fs::write(p.join("comm"), format!("{comm}\n")).unwrap();
            std::fs::write(
                p.join("stat"),
                format!(
                    "{pid} ({comm} x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {} 0\n",
                    pid * 50
                ),
            )
            .unwrap();
        }
        (dir, sysfs, proc)
    }

    fn keep<'a>(vm: &'a str, pids: &'a [u32], cpus: &'a [u32]) -> Keep<'a> {
        Keep {
            vm,
            pids,
            cpus,
            weight: Some(300),
            limit_percent: None,
        }
    }

    #[test]
    fn a_vm_moves_to_its_scope_and_the_host_keeps_the_other_cpus() {
        let (dir, sysfs, proc) = host();
        let runner = Record::default();
        let state = dir.path().join("hostcores.json");
        let mut cores = HostCores::new(sysfs.clone(), proc.clone(), Some(state.clone()));
        assert!(matches!(
            cores.keep(&runner, ME, &keep(VM_A, &[100, 200], &[4, 5])),
            Err(Reply::Denied { .. })
        ));
        cores.enable(&runner, true).unwrap();
        let kept = cores
            .keep(&runner, ME, &keep(VM_A, &[100, 200], &[4, 5]))
            .unwrap();
        assert_eq!(kept["host_cpus"], "0-3,6-7");
        let ran = runner.take();
        assert_eq!(
            ran[0],
            format!(
                "busctl call org.freedesktop.systemd1 /org/freedesktop/systemd1 org.freedesktop.systemd1.Manager StartTransientUnit ssa(sv)a(sa(sv)) {DIR_NAME}-vm-{VM_A}-100.scope fail 5 PIDs au 2 100 200 Slice s {DIR_NAME}.slice Description s {DIR_NAME} VM {VM_A} AllowedCPUs ay 1 48 CPUWeight t 300 0"
            )
        );
        assert_eq!(
            &ran[1..],
            [
                "systemctl set-property --runtime system.slice AllowedCPUs=0-3,6-7",
                "systemctl set-property --runtime user.slice AllowedCPUs=0-3,6-7",
                "systemctl set-property --runtime init.scope AllowedCPUs=0-3,6-7",
            ]
        );

        // A second VM with a cap.
        let mut second = keep(VM_B, &[300], &[6, 7]);
        second.limit_percent = Some(150);
        cores.keep(&runner, ME, &second).unwrap();
        let ran = runner.take();
        assert!(
            ran[0].ends_with("CPUWeight t 300 CPUQuotaPerSecUSec t 1500000 0"),
            "{}",
            ran[0]
        );
        assert!(ran[1].ends_with("AllowedCPUs=0-3"), "{}", ran[1]);

        // The first stops: its CPUs go back. Then QEMU 300 ends without a word.
        cores.release(&runner, ME, VM_A).unwrap();
        assert!(runner.take()[0].ends_with("AllowedCPUs=0-5"));
        std::fs::remove_dir_all(proc.join("300")).unwrap();
        cores.tick(&runner);
        assert_eq!(
            runner.take(),
            [
                "systemctl set-property --runtime system.slice AllowedCPUs=",
                "systemctl set-property --runtime user.slice AllowedCPUs=",
                "systemctl set-property --runtime init.scope AllowedCPUs=",
            ]
        );
        assert_eq!(cores.status()["applied"], false);
        cores.tick(&runner);
        assert!(runner.take().is_empty(), "nothing more to do");
    }

    #[test]
    fn the_helpers_restart_or_turning_it_off_lifts_the_limits() {
        let (dir, sysfs, proc) = host();
        let runner = Record::default();
        let state = dir.path().join("hostcores.json");
        let mut cores = HostCores::new(sysfs.clone(), proc.clone(), Some(state.clone()));
        cores.enable(&runner, true).unwrap();
        cores
            .keep(&runner, ME, &keep(VM_A, &[100], &[4, 5]))
            .unwrap();
        runner.take();
        let mut again = HostCores::new(sysfs.clone(), proc.clone(), Some(state.clone()));
        again.restore_at_start(&runner);
        assert_eq!(runner.take().len(), 3, "lifted");
        assert_eq!(again.status()["enabled"], true, "still on");
        assert_eq!(again.status()["vms"].as_array().unwrap().len(), 0);
        let mut quiet = HostCores::new(sysfs, proc, Some(state));
        quiet.restore_at_start(&runner);
        assert!(runner.take().is_empty(), "nothing was limited");

        cores.enable(&runner, false).unwrap();
        assert_eq!(runner.take().len(), 3);
        assert_eq!(cores.status()["vms"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn only_the_callers_qemu_and_the_computers_cpus_are_taken() {
        let (_dir, sysfs, proc) = host();
        let runner = Record::default();
        let mut cores = HostCores::new(sysfs, proc, None);
        cores.enable(&runner, true).unwrap();
        let refused =
            |cores: &mut HostCores, uid, k: Keep<'_>| cores.keep(&runner, uid, &k).unwrap_err();
        assert!(matches!(
            refused(&mut cores, ME, keep(VM_A, &[400], &[4])),
            Reply::Denied { .. }
        ));
        assert!(
            matches!(
                refused(&mut cores, ME, keep(VM_A, &[200], &[4])),
                Reply::Invalid { .. }
            ),
            "not QEMU"
        );
        assert!(matches!(
            refused(&mut cores, ME, keep(VM_A, &[100], &[9])),
            Reply::Invalid { .. }
        ));
        assert!(matches!(
            refused(&mut cores, ME, keep(VM_A, &[100], &[])),
            Reply::Invalid { .. }
        ));
        assert!(
            matches!(
                refused(
                    &mut cores,
                    ME,
                    keep(VM_A, &[100], &[0, 1, 2, 3, 4, 5, 6, 7])
                ),
                Reply::Invalid { .. }
            ),
            "the host keeps a CPU"
        );
        assert!(matches!(
            refused(&mut cores, ME, keep("../x", &[100], &[4])),
            Reply::Invalid { .. }
        ));
        assert!(runner.take().is_empty(), "nothing ran");
        cores.keep(&runner, ME, &keep(VM_A, &[100], &[4])).unwrap();
        assert!(matches!(
            cores.release(&runner, 1001, VM_A),
            Err(Reply::Denied { .. })
        ));
        assert!(
            cores.keep(&runner, 0, &keep(VM_B, &[400], &[5])).is_ok(),
            "root may"
        );
    }

    #[test]
    fn cpu_lists_and_masks() {
        assert_eq!(parse_cpus("0-3,8,10-11"), [0, 1, 2, 3, 8, 10, 11]);
        assert_eq!(parse_cpus("5-2,x,9999"), Vec::<u32>::new());
        assert_eq!(format_cpus(&[0, 1, 2, 3, 8, 10, 11]), "0-3,8,10-11");
        assert_eq!(cpu_mask(&[4, 5]), [48]);
        assert_eq!(cpu_mask(&[0, 9]), [1, 2]);
        assert!(cpu_mask(&[]).is_empty());
    }
}
