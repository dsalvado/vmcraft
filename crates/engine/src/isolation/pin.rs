//! Pinning an isolated VM's threads to the cores it holds (M8.4).
//!
//! QEMU has no option for this: once it is up (paused), its virtual CPUs' thread ids
//! come from QMP `query-cpus-fast`, and each is pinned with `sched_setaffinity`, which a
//! user may do to their own processes without root. Every other thread of QEMU and of
//! its helpers (swtpm, virtiofsd) goes to the emulator core, or to the VM's own cores
//! when it has none. Threads made later inherit their creator's pinning, so they stay
//! on the VM's cores and never land on another VM's.
//!
//! The guest's CPU layout doesn't change with the cores it got: saved states and
//! snapshots with memory load only with the layout they were saved with, so the layout
//! stays the spec's on every host.

use std::path::Path;

use serde_json::Value;

use super::Hold;

/// The most threads looked at in one process.
const MAX_TASKS: usize = 4096;

/// One thread's pinning: its id and the host CPUs it may run on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub thread: u32,
    pub cpus: Vec<u32>,
}

/// The virtual CPUs' thread ids by CPU index, from `query-cpus-fast`'s reply.
pub fn vcpu_threads(reply: &Value) -> Result<Vec<(u32, u32)>, String> {
    let list = reply
        .as_array()
        .ok_or("QEMU's list of virtual CPUs isn't a list")?;
    let mut vcpus = list
        .iter()
        .map(|cpu| {
            let index = cpu.get("cpu-index").and_then(Value::as_u64);
            let thread = cpu.get("thread-id").and_then(Value::as_u64);
            match (index, thread) {
                (Some(index), Some(thread)) => Ok((
                    u32::try_from(index).map_err(|_| "a virtual CPU's index is too large")?,
                    u32::try_from(thread).map_err(|_| "a virtual CPU's thread id is too large")?,
                )),
                _ => Err("QEMU listed a virtual CPU without its index or thread"),
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    vcpus.sort_unstable();
    Ok(vcpus)
}

/// The thread ids of process `pid` (`/proc/<pid>/task`).
pub fn tasks(procfs: &Path, pid: u32) -> Vec<u32> {
    std::fs::read_dir(procfs.join(pid.to_string()).join("task"))
        .map(|entries| {
            entries
                .take(MAX_TASKS)
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The host threads the VM's virtual CPUs run on, in order: the cores' threads one
/// core after another.
fn vcpu_cpus(hold: &Hold) -> Vec<u32> {
    hold.cores.iter().flatten().copied().collect()
}

/// Where each thread goes: virtual CPU `i` to the `i`th of the hold's threads, every
/// other task to the emulator core, or to all of the VM's cores without one.
pub fn plan(vcpus: &[(u32, u32)], tasks: &[u32], hold: &Hold) -> Result<Vec<Pin>, String> {
    let cpus = vcpu_cpus(hold);
    if vcpus.len() > cpus.len() {
        return Err(format!(
            "QEMU runs {} virtual CPUs but the VM holds {} host threads",
            vcpus.len(),
            cpus.len()
        ));
    }
    if vcpus.is_empty() {
        return Err("QEMU listed no virtual CPUs".into());
    }
    let others = hold.emulator.clone().unwrap_or_else(|| cpus.clone());
    let mut pins: Vec<Pin> = vcpus
        .iter()
        .zip(&cpus)
        .map(|((_, thread), cpu)| Pin {
            thread: *thread,
            cpus: vec![*cpu],
        })
        .collect();
    let vcpu_tids: Vec<u32> = vcpus.iter().map(|(_, thread)| *thread).collect();
    pins.extend(
        tasks
            .iter()
            .filter(|task| !vcpu_tids.contains(task))
            .map(|task| Pin {
                thread: *task,
                cpus: others.clone(),
            }),
    );
    Ok(pins)
}

/// Applies the pins. A thread that ended in the meantime is skipped; any other failure
/// stops it, as a VM half pinned isn't isolated.
pub fn apply(pins: &[Pin]) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        use rustix::thread::{CpuSet, Pid, sched_setaffinity};
        for pin in pins {
            let mut set = CpuSet::new();
            for cpu in &pin.cpus {
                let cpu = usize::try_from(*cpu).unwrap_or(usize::MAX);
                if cpu >= CpuSet::MAX_CPU {
                    return Err(format!("host CPU {cpu} is beyond what can be pinned"));
                }
                set.set(cpu);
            }
            let raw = i32::try_from(pin.thread).map_err(|_| "a thread id is too large")?;
            let Some(pid) = Pid::from_raw(raw) else {
                return Err("a thread id of 0".into());
            };
            match sched_setaffinity(Some(pid), &set) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => {}
                Err(e) => {
                    return Err(format!(
                        "can't pin thread {} to CPUs {}: {e}",
                        pin.thread,
                        isolation::format_cpulist(&pin.cpus)
                    ));
                }
            }
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pins;
        Err("pinning needs a Linux host".into())
    }
}

/// What went where, in words, for the VM's log.
pub fn describe(vcpus: &[(u32, u32)], hold: &Hold) -> Vec<String> {
    let cpus = vcpu_cpus(hold);
    let mut lines: Vec<String> = vcpus
        .iter()
        .zip(&cpus)
        .map(|((index, _), cpu)| format!("virtual CPU {index} pinned to host CPU {cpu}"))
        .collect();
    lines.push(match &hold.emulator {
        Some(core) => format!(
            "QEMU's other threads pinned to host CPUs {}",
            isolation::format_cpulist(core)
        ),
        None => format!(
            "QEMU's other threads kept on the VM's host CPUs {}",
            isolation::format_cpulist(&cpus)
        ),
    });
    lines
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

    fn hold(emulator: bool) -> Hold {
        Hold {
            vm: uuid::Uuid::nil(),
            name: "db".into(),
            cores: vec![vec![1, 5], vec![2, 6]],
            emulator: emulator.then(|| vec![3, 7]),
            node: None,
            huge_pages: None,
            cache_share: false,
        }
    }

    #[test]
    fn qemus_list_of_virtual_cpus_is_read_and_checked() {
        let reply = serde_json::json!([
            {"cpu-index": 1, "thread-id": 1002, "qom-path": "/machine/unattached/device[1]"},
            {"cpu-index": 0, "thread-id": 1001}
        ]);
        assert_eq!(vcpu_threads(&reply).unwrap(), [(0, 1001), (1, 1002)]);
        for bad in [
            serde_json::json!({}),
            serde_json::json!([{"cpu-index": 0}]),
            serde_json::json!([{"cpu-index": 0, "thread-id": -1}]),
            serde_json::json!([{"cpu-index": 0, "thread-id": 1_u64 << 40}]),
        ] {
            assert!(vcpu_threads(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn each_virtual_cpu_gets_one_host_thread_and_the_rest_go_to_the_emulator_core() {
        let vcpus = [(0, 101), (1, 102), (2, 103)];
        let tasks = [100, 101, 102, 103, 104, 200];
        let pins = plan(&vcpus, &tasks, &hold(true)).unwrap();
        let cpus = |thread: u32| {
            pins.iter()
                .find(|p| p.thread == thread)
                .unwrap()
                .cpus
                .clone()
        };
        assert_eq!(
            (cpus(101), cpus(102), cpus(103)),
            (vec![1], vec![5], vec![2])
        );
        assert_eq!(cpus(100), [3, 7]);
        assert_eq!(cpus(200), [3, 7], "a helper's thread too");
        assert_eq!(pins.len(), 6, "a virtual CPU's thread is pinned once");
        // Without an emulator core, the other threads stay on the VM's own cores.
        let pins = plan(&vcpus, &tasks, &hold(false)).unwrap();
        assert_eq!(
            pins.iter().find(|p| p.thread == 104).unwrap().cpus,
            [1, 5, 2, 6]
        );
    }

    #[test]
    fn more_virtual_cpus_than_held_threads_or_none_are_refused() {
        let vcpus: Vec<(u32, u32)> = (0..5).map(|i| (i, 100 + i)).collect();
        assert!(
            plan(&vcpus, &[], &hold(true))
                .unwrap_err()
                .contains("5 virtual CPUs")
        );
        assert!(plan(&[], &[], &hold(true)).is_err());
    }

    #[test]
    fn the_log_says_where_each_went() {
        let lines = describe(&[(0, 101), (1, 102)], &hold(true));
        assert_eq!(
            lines,
            [
                "virtual CPU 0 pinned to host CPU 1",
                "virtual CPU 1 pinned to host CPU 5",
                "QEMU's other threads pinned to host CPUs 3,7",
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_thread_of_this_process_can_be_pinned_and_an_ended_one_is_skipped() {
        let allowed = rustix::thread::sched_getaffinity(None).unwrap();
        let cpu = (0..rustix::thread::CpuSet::MAX_CPU)
            .find(|cpu| allowed.is_set(*cpu))
            .unwrap();
        let (tid_tx, tid_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            tid_tx
                .send(rustix::thread::gettid().as_raw_nonzero().get())
                .unwrap();
            done_rx.recv().unwrap();
            rustix::thread::sched_getaffinity(None).unwrap()
        });
        let tid = u32::try_from(tid_rx.recv().unwrap()).unwrap();
        let cpu32 = u32::try_from(cpu).unwrap();
        apply(&[Pin {
            thread: tid,
            cpus: vec![cpu32],
        }])
        .unwrap();
        done_tx.send(()).unwrap();
        let set = worker.join().unwrap();
        assert!(set.is_set(cpu));
        assert_eq!(set.count(), 1);
        // The thread has ended: skipped, not an error.
        apply(&[Pin {
            thread: tid,
            cpus: vec![cpu32],
        }])
        .unwrap();
    }
}
