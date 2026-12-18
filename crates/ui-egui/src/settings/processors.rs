//! The Processors pane's extras (UI.9): cores per processor (socket), nested
//! virtualization and performance counters, run through `vm.set-cpus`.

use serde_json::Value;

/// What the VM has, or what the pane's fields say.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CpuExtras {
    /// Cores in each processor (socket).
    pub cores_text: String,
    /// The guest gets the processor's virtualization extensions.
    pub nested: bool,
    /// The guest gets the processor's performance counters.
    pub perf_counters: bool,
    /// The VM has its own cores per processor; without, they follow the processors.
    pub cores_given: bool,
}

impl CpuExtras {
    /// From the VM's spec. Without a setting of its own, each shows what the CPU model
    /// gives: the host's model passes its extensions and counters, baselines don't.
    pub fn read(spec: &Value) -> Self {
        let cpu = spec.get("cpu");
        let count = cpu
            .and_then(|c| c.get("count"))
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let host_model = cpu
            .and_then(|c| c.get("model"))
            .and_then(Value::as_str)
            .is_some_and(|m| m == "host");
        let flag = |name: &str| {
            cpu.and_then(|c| c.get(name))
                .and_then(Value::as_bool)
                .unwrap_or(host_model)
        };
        Self {
            cores_text: cpu
                .and_then(|c| c.get("cores_per_socket"))
                .and_then(Value::as_u64)
                .unwrap_or(count)
                .to_string(),
            cores_given: cpu.and_then(|c| c.get("cores_per_socket")).is_some(),
            nested: flag("nested"),
            perf_counters: flag("perf_counters"),
        }
    }

    /// The layout in words, such as "2 processors of 2 cores: 4 in all", for the
    /// processors typed in `count`.
    pub fn layout(&self, count: &str) -> String {
        let parsed = (
            count.trim().parse::<u64>().ok().filter(|n| *n >= 1),
            self.cores_text
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|n| *n >= 1),
        );
        match parsed {
            (Some(count), Some(cores)) if count.is_multiple_of(cores) => {
                let sockets = count / cores;
                let plural = |n: u64, word: &str| {
                    if n == 1 {
                        format!("1 {word}")
                    } else {
                        format!("{n} {word}s")
                    }
                };
                format!(
                    "{} of {}: {} in all.",
                    plural(sockets, "processor"),
                    plural(cores, "core"),
                    plural(count, "core")
                )
            }
            (Some(_), Some(_)) => "The cores per processor must divide the processors.".into(),
            _ => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_layout_is_said_in_words() {
        let extras = CpuExtras::read(&json!({"cpu": {"count": 4, "model": "host",
                                                     "cores_per_socket": 2,
                                                     "perf_counters": false}}));
        assert_eq!(extras.cores_text, "2");
        assert!(extras.nested, "the host's model passes it");
        assert!(!extras.perf_counters);
        assert_eq!(
            extras.layout("4"),
            "2 processors of 2 cores: 4 cores in all."
        );
        assert_eq!(
            extras.layout("1"),
            "The cores per processor must divide the processors."
        );
        let plain = CpuExtras::read(&json!({"cpu": {"count": 1, "model": "x86-64-v2"}}));
        assert_eq!(plain.layout("1"), "1 processor of 1 core: 1 core in all.");
        assert!(!plain.nested);
    }
}
