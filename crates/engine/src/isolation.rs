//! Isolation (M8): keeping a VM apart from the others on its host.
//!
//! The spec records what each VM wants ([`spec::Isolation`], per-disk limits, SR-IOV on
//! an adapter). The settings arrive in steps (M8.4 to M8.9), and until each one is
//! applied at start, a VM that asks for it is refused with the reason rather than
//! started without it.

use spec::VmSpec;

/// Why the VM can't start because it asks for an isolation setting this version of
/// vmcraft doesn't apply yet, if it does.
pub fn not_built(spec: &VmSpec) -> Option<String> {
    let wanted = wanted_not_built(spec);
    if wanted.is_empty() {
        return None;
    }
    Some(format!(
        "This VM asks for isolation settings this version of vmcraft can't apply yet: {}. Turn them off in Settings to start it.",
        wanted.join(", ")
    ))
}

/// The settings the VM asks for that aren't applied yet, in words.
fn wanted_not_built(spec: &VmSpec) -> Vec<&'static str> {
    let isolation = &spec.isolation;
    let mut wanted = Vec::new();
    if isolation.dedicated_cores {
        wanted.push("dedicated cores");
    }
    if isolation.numa_bind {
        wanted.push("memory on its cores' NUMA node");
    }
    if isolation.huge_pages.is_some() {
        wanted.push("huge pages");
    }
    if isolation.cache_share {
        wanted.push("a cache and memory-bandwidth share");
    }
    if isolation.cpu_weight.is_some() {
        wanted.push("a CPU weight");
    }
    if isolation.cpu_limit_percent.is_some() {
        wanted.push("a CPU limit");
    }
    if spec.disks.iter().any(|disk| disk.limits.is_some()) {
        wanted.push("disk limits");
    }
    if spec.nics.iter().any(|nic| nic.sr_iov) {
        wanted.push("SR-IOV");
    }
    wanted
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

    fn spec(isolation: serde_json::Value) -> VmSpec {
        VmSpec::from_json(
            &serde_json::json!({
                "spec_version": spec::SPEC_VERSION,
                "id": "6f1b8f0e-5a7c-4c3e-9d2b-1a2b3c4d5e6f",
                "name": "x",
                "guest": {"family": "linux"},
                "arch": "x86_64",
                "machine": {"type": "q35", "version": "8.2"},
                "cpu": {"count": 2, "model": "host"},
                "memory_mib": 1024,
                "firmware": {"type": "bios"},
                "isolation": isolation,
            })
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn a_regular_vm_starts_and_one_asking_for_settings_not_applied_yet_is_refused() {
        assert_eq!(not_built(&spec(serde_json::json!({}))), None);
        let saved = spec(serde_json::json!({"saved": {"dedicated_cores": true}}));
        assert_eq!(not_built(&saved), None, "saved settings aren't in use");
        let why = not_built(&spec(serde_json::json!({"huge_pages": "2m"}))).unwrap();
        assert!(why.contains("huge pages"), "{why}");
        let isolated = serde_json::to_value(spec::Isolation::isolated()).unwrap();
        let why = not_built(&spec(isolated)).unwrap();
        assert!(
            why.contains("dedicated cores") && why.contains("cache"),
            "{why}"
        );
    }
}
