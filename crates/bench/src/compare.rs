//! Comparing two runs: each measurement in both, and which dropped. A drop is a median
//! worse by more than the threshold, with the two runs' ranges apart (the new run's
//! best still worse than the old run's worst) and a change above a small floor for
//! tiny values, so noise between runs isn't taken for a drop. A drop never fails
//! anything; the nightly run opens an issue with it.

use serde_json::{Map, Value};

/// Whether a measurement is better high (throughput) or low (times, CPU use).
pub fn lower_is_better(name: &str) -> bool {
    name.ends_with("_ms") || name.ends_with("_s") || name.ends_with("_pct")
}

/// One measurement in both runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub name: String,
    pub before: f64,
    pub after: f64,
    /// How much worse the new run is, in percent (negative when better).
    pub worse_by: f64,
    /// Each run's lowest and highest value, when it measured more than once.
    pub before_range: Option<(f64, f64)>,
    pub after_range: Option<(f64, f64)>,
}

impl Change {
    /// Whether the two runs' ranges are apart, the new one on the worse side. Without
    /// ranges (single runs) every value is its own range.
    fn apart(&self) -> bool {
        let (old_low, old_high) = self.before_range.unwrap_or((self.before, self.before));
        let (new_low, new_high) = self.after_range.unwrap_or((self.after, self.after));
        if lower_is_better(&self.name) {
            new_low > old_high
        } else {
            new_high < old_low
        }
    }

    /// Whether the change is bigger than the floor for its unit: half a point of CPU
    /// use, 10 ms, one second. Throughputs have no floor.
    fn above_floor(&self) -> bool {
        let floor = if self.name.ends_with("_pct") {
            0.5
        } else if self.name.ends_with("_ms") {
            10.0
        } else if self.name.ends_with("_s") {
            1.0
        } else {
            0.0
        };
        (self.after - self.before).abs() > floor
    }

    /// Whether this change is a drop at `threshold` percent.
    pub fn is_drop(&self, threshold: f64) -> bool {
        self.worse_by > threshold && self.apart() && self.above_floor()
    }
}

/// The measurements of `run` (its `results` object).
fn results(run: &Value) -> Map<String, Value> {
    run.get("results")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// The `[low, high]` of each measurement of `run` (its `ranges` object).
fn ranges(run: &Value) -> Map<String, Value> {
    run.get("ranges")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// A `[low, high]` pair of finite numbers, low first.
fn range(value: Option<&Value>) -> Option<(f64, f64)> {
    let pair = value?.as_array()?;
    let low = pair.first()?.as_f64()?;
    let high = pair.get(1)?.as_f64()?;
    (pair.len() == 2 && low.is_finite() && high.is_finite() && low <= high).then_some((low, high))
}

/// Every measurement both runs have, in the new run's order.
pub fn changes(before: &Value, after: &Value) -> Vec<Change> {
    let old = results(before);
    let (old_ranges, new_ranges) = (ranges(before), ranges(after));
    results(after)
        .into_iter()
        .filter_map(|(name, value)| {
            let after = value.as_f64()?;
            let before = old.get(&name)?.as_f64()?;
            if before <= 0.0 || !before.is_finite() || !after.is_finite() {
                return None;
            }
            let better_by = (after - before) / before * 100.0;
            let worse_by = if lower_is_better(&name) {
                better_by
            } else {
                -better_by
            };
            Some(Change {
                before_range: range(old_ranges.get(&name)),
                after_range: range(new_ranges.get(&name)),
                name,
                before,
                after,
                worse_by,
            })
        })
        .collect()
}

/// The changes that are drops at `threshold` percent.
pub fn drops(changes: &[Change], threshold: f64) -> Vec<&Change> {
    changes.iter().filter(|c| c.is_drop(threshold)).collect()
}

/// A value with its range, when there is one: `420.0 (410.0 to 430.0)`.
fn shown(value: f64, range: Option<(f64, f64)>) -> String {
    match range {
        Some((low, high)) => format!("{value:.1} ({low:.1} to {high:.1})"),
        None => format!("{value:.1}"),
    }
}

/// What the run was made with: vmcraft, QEMU, kernel, processor.
fn made_with(run: &Value) -> String {
    ["vmcraft", "qemu", "kernel", "cpu"]
        .iter()
        .map(|key| {
            format!(
                "{key} {}",
                run.get(*key).and_then(Value::as_str).unwrap_or("unknown")
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The measurements that dropped from `before` to `after`, and, when the check was run
/// again (`again`), dropped there too: a drop only counts when it shows twice.
fn confirmed(before: &Value, after: &Value, again: Option<&Value>, threshold: f64) -> Vec<String> {
    let first: Vec<String> = drops(&changes(before, after), threshold)
        .into_iter()
        .map(|c| c.name.clone())
        .collect();
    match again {
        None => first,
        Some(again) => {
            let second = changes(before, again);
            let twice: Vec<&str> = drops(&second, threshold)
                .into_iter()
                .map(|c| c.name.as_str())
                .collect();
            first
                .into_iter()
                .filter(|name| twice.contains(&name.as_str()))
                .collect()
        }
    }
}

/// A Markdown report: both runs' makings and every measurement, drops marked. With
/// `again` (the same check run a second time after a drop), only drops in both count.
pub fn report(before: &Value, after: &Value, again: Option<&Value>, threshold: f64) -> String {
    let changes = changes(before, after);
    let drops = confirmed(before, after, again, threshold);
    let mut text = String::new();
    if drops.is_empty() {
        text.push_str(&format!(
            "No measurement dropped by more than {threshold}%.\n\n"
        ));
    } else {
        text.push_str(&format!(
            "{} measurement(s) dropped by more than {threshold}%: {}.\n\n",
            drops.len(),
            drops
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if again.is_some() {
        text.push_str(
            "The check was run again on fresh VMs; a drop counts only when both runs show \
             it.\n\n",
        );
    }
    text.push_str(&format!("- Before: {}\n", made_with(before)));
    text.push_str(&format!("- After: {}\n\n", made_with(after)));
    text.push_str(
        "Values are medians, with each run's range in brackets. A drop is a median worse \
         by more than the threshold, with the ranges apart.\n\n",
    );
    text.push_str("| Measurement | Before | After | Change |\n| --- | --- | --- | --- |\n");
    for change in &changes {
        let mark = if drops.contains(&change.name) {
            " (drop)"
        } else {
            ""
        };
        text.push_str(&format!(
            "| {} | {} | {} | {:+.1}%{mark} |\n",
            change.name,
            shown(change.before, change.before_range),
            shown(change.after, change.after_range),
            -change.worse_by
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use serde_json::json;

    use super::*;

    fn run(results: Value) -> Value {
        json!({"vmcraft": "abc123", "qemu": "11.2", "kernel": "7.0", "cpu": "Test", "results": results})
    }

    #[test]
    fn drops_are_worse_by_more_than_the_threshold_either_way() {
        let before = run(json!({
            "disk_seq_read_mibs": 1000.0, "start_ms": 200.0, "idle_qemu_cpu_pct": 1.0,
            "cpu_sha256_mibs": 400.0, "only_before": 1.0
        }));
        let after = run(json!({
            "disk_seq_read_mibs": 960.0, "start_ms": 205.0, "idle_qemu_cpu_pct": 0.5,
            "cpu_sha256_mibs": 390.0, "only_after": 1.0
        }));
        let changes = changes(&before, &after);
        assert_eq!(changes.len(), 4, "only what both runs measured");
        let names: Vec<&str> = drops(&changes, 3.0)
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        // 4% less throughput is a drop; 2.5% slower start and 2.5% less SHA-256 aren't;
        // half the idle CPU is better.
        assert_eq!(names, ["disk_seq_read_mibs"]);
        let idle = changes
            .iter()
            .find(|c| c.name == "idle_qemu_cpu_pct")
            .unwrap();
        assert!(idle.worse_by < 0.0);
        let report = report(&before, &after, None, 3.0);
        assert!(report.contains("1 measurement(s) dropped"), "{report}");
        assert!(
            report.contains("| disk_seq_read_mibs | 1000.0 | 960.0 | -4.0% (drop) |"),
            "{report}"
        );
        assert!(report.contains("qemu 11.2"));
    }

    #[test]
    fn overlapping_ranges_and_tiny_changes_are_noise() {
        let before = json!({
            "results": {"disk_seq_read_mibs": 1000.0, "net_nat_send_mibs": 120.0,
                        "idle_qemu_cpu_pct": 0.6, "start_ms": 70.0, "boot_to_login_s": 10.0},
            "ranges": {"disk_seq_read_mibs": [900.0, 1100.0], "net_nat_send_mibs": [118.0, 125.0],
                       "idle_qemu_cpu_pct": [0.5, 0.6], "start_ms": [68.0, 72.0],
                       "boot_to_login_s": [9.8, 10.2]}
        });
        let after = json!({
            "results": {"disk_seq_read_mibs": 900.0, "net_nat_send_mibs": 100.0,
                        "idle_qemu_cpu_pct": 0.8, "start_ms": 78.0, "boot_to_login_s": 12.0},
            "ranges": {"disk_seq_read_mibs": [850.0, 950.0], "net_nat_send_mibs": [95.0, 105.0],
                       "idle_qemu_cpu_pct": [0.7, 0.9], "start_ms": [76.0, 80.0],
                       "boot_to_login_s": [11.5, 12.5]}
        });
        let changes = changes(&before, &after);
        let names: Vec<&str> = drops(&changes, 3.0)
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        // Disk read is 10% worse but its ranges overlap; idle CPU and start time are
        // apart but under their floors; NAT send and boot time are real drops.
        assert_eq!(names, ["boot_to_login_s", "net_nat_send_mibs"]);
        let report = report(&before, &after, None, 3.0);
        assert!(report.contains("| net_nat_send_mibs | 120.0 (118.0 to 125.0) | 100.0 (95.0 to 105.0) | -16.7% (drop) |"), "{report}");
        assert!(report.contains("| disk_seq_read_mibs | 1000.0 (900.0 to 1100.0) | 900.0 (850.0 to 950.0) | -10.0% |"), "{report}");
    }

    #[test]
    fn a_drop_counts_only_when_the_second_run_shows_it_too() {
        let before = run(json!({"a_mibs": 100.0, "b_mibs": 100.0}));
        let after = run(json!({"a_mibs": 90.0, "b_mibs": 90.0}));
        let again = run(json!({"a_mibs": 91.0, "b_mibs": 99.0}));
        let report = report(&before, &after, Some(&again), 3.0);
        assert!(
            report.starts_with("1 measurement(s) dropped by more than 3%: a_mibs."),
            "{report}"
        );
        assert!(
            report.contains("| a_mibs | 100.0 | 90.0 | -10.0% (drop) |"),
            "{report}"
        );
        assert!(
            report.contains("| b_mibs | 100.0 | 90.0 | -10.0% |"),
            "{report}"
        );
        assert!(report.contains("run again"));
    }

    #[test]
    fn broken_ranges_are_ignored() {
        let before = json!({"results": {"a_mibs": 100.0}, "ranges": {"a_mibs": [110.0, 90.0]}});
        let after = json!({"results": {"a_mibs": 50.0}, "ranges": {"a_mibs": ["x", 60.0]}});
        let changes = changes(&before, &after);
        assert_eq!(changes[0].before_range, None);
        assert_eq!(changes[0].after_range, None);
        assert_eq!(drops(&changes, 3.0).len(), 1);
    }

    #[test]
    fn broken_numbers_are_left_out() {
        let before = run(json!({"a_mibs": 0.0, "b_mibs": "fast", "c_mibs": 10.0}));
        let after = run(json!({"a_mibs": 5.0, "b_mibs": 5.0, "c_mibs": 10.0}));
        let changes = changes(&before, &after);
        assert_eq!(changes.len(), 1);
        assert!(report(&before, &after, None, 3.0).starts_with("No measurement dropped"));
        assert!(super::changes(&json!({}), &after).is_empty());
    }
}
