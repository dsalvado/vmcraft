//! Huge pages vmcraft reserves for isolated VMs (M8.5).
//!
//! An administrator allows vmcraft to hold up to a number of MiB in huge pages it
//! reserved (`hugepages.allow`, asking for their password once); within that, VMs
//! starting get pages without a password (`hugepages.reserve`), and pages vmcraft added
//! go back when its VMs no longer need them (`hugepages.release`). Only pages vmcraft
//! added are ever given back: pages the administrator reserved, or the kernel's
//! command line did, stay. What vmcraft added is kept with the boot it was added in,
//! since a restart empties the pools.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::proto::Reply;

/// The page sizes vmcraft reserves, in KiB.
pub const SIZES: [u64; 2] = [2048, 1024 * 1024];
/// The highest NUMA node number taken.
pub const MAX_NODE: u32 = 1023;
/// The most MiB an administrator may allow: 64 TiB.
pub const MAX_ALLOWED_MIB: u64 = 64 * 1024 * 1024;
/// The largest state file read back.
const MAX_STATE: u64 = 64 * 1024;
/// The most pools kept in the record.
const MAX_POOLS: usize = 256;

/// Pages vmcraft added to one pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Added {
    pub size_kib: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<u32>,
    pub count: u64,
}

impl Added {
    fn mib(&self) -> u64 {
        self.count.saturating_mul(self.size_kib) / 1024
    }
}

/// What is kept across the helper's restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    /// The most MiB vmcraft may hold in pages it added.
    #[serde(default)]
    pub allowed_mib: u64,
    /// The boot the pages were added in.
    #[serde(default)]
    pub boot_id: String,
    #[serde(default)]
    pub added: Vec<Added>,
}

/// The huge pages vmcraft added, and how many it may.
#[derive(Debug)]
pub struct HugePages {
    sysfs: PathBuf,
    state: Option<PathBuf>,
    boot_id: String,
    saved: Saved,
}

/// Whether `size_kib` and `node` name a pool vmcraft reserves in.
pub fn check(size_kib: u64, node: Option<u32>) -> Result<(), Reply> {
    if !SIZES.contains(&size_kib) {
        return Err(Reply::invalid("huge pages are 2048 or 1048576 KiB"));
    }
    if node.is_some_and(|node| node > MAX_NODE) {
        return Err(Reply::invalid(format!("NUMA nodes are 0 to {MAX_NODE}")));
    }
    Ok(())
}

impl HugePages {
    /// The record at `state` (`hugepages.json` beside the bridges), if any, for the boot
    /// `boot_id`: what was added in another boot is gone.
    pub fn new(sysfs: PathBuf, state: Option<PathBuf>, boot_id: String) -> Self {
        let mut saved = state.as_deref().map(load).unwrap_or_default();
        if saved.boot_id != boot_id {
            saved.added.clear();
            saved.boot_id.clone_from(&boot_id);
        }
        saved
            .added
            .retain(|added| check(added.size_kib, added.node).is_ok() && added.count > 0);
        saved.added.truncate(MAX_POOLS);
        saved.allowed_mib = saved.allowed_mib.min(MAX_ALLOWED_MIB);
        Self {
            sysfs,
            state,
            boot_id,
            saved,
        }
    }

    fn pool_file(&self, size_kib: u64, node: Option<u32>) -> PathBuf {
        let pool = format!("hugepages-{size_kib}kB/nr_hugepages");
        match node {
            Some(node) => self
                .sysfs
                .join(format!("devices/system/node/node{node}/hugepages"))
                .join(pool),
            None => self.sysfs.join("kernel/mm/hugepages").join(pool),
        }
    }

    fn read_pool(&self, size_kib: u64, node: Option<u32>) -> Result<u64, Reply> {
        let path = self.pool_file(size_kib, node);
        let mut text = String::new();
        std::fs::File::open(&path)
            .and_then(|file| file.take(64).read_to_string(&mut text))
            .map_err(|_| Reply::invalid("this computer has no such huge page pool"))?;
        text.trim()
            .parse()
            .map_err(|_| Reply::failed("the huge page pool's size couldn't be read"))
    }

    fn write_pool(&self, size_kib: u64, node: Option<u32>, count: u64) -> Result<u64, Reply> {
        std::fs::write(self.pool_file(size_kib, node), format!("{count}\n"))
            .map_err(|e| Reply::failed(format!("the huge page pool couldn't be changed: {e}")))?;
        self.read_pool(size_kib, node)
    }

    /// The pages vmcraft added to the pool.
    fn ours(&self, size_kib: u64, node: Option<u32>) -> u64 {
        self.saved
            .added
            .iter()
            .find(|a| a.size_kib == size_kib && a.node == node)
            .map_or(0, |a| a.count)
    }

    fn set_ours(&mut self, size_kib: u64, node: Option<u32>, count: u64) {
        self.saved
            .added
            .retain(|a| !(a.size_kib == size_kib && a.node == node));
        if count > 0 && self.saved.added.len() < MAX_POOLS {
            self.saved.added.push(Added {
                size_kib,
                node,
                count,
            });
        }
    }

    fn added_mib(&self) -> u64 {
        self.saved.added.iter().map(Added::mib).sum()
    }

    fn save(&self) -> bool {
        self.state
            .as_deref()
            .is_none_or(|path| crate::service::save_json(path, &self.saved).is_ok())
    }

    /// What vmcraft may hold and has added.
    pub fn status(&self) -> Value {
        json!({
            "allowed_mib": self.saved.allowed_mib,
            "added_mib": self.added_mib(),
            "added": self.saved.added.iter().filter(|a| a.count > 0).collect::<Vec<_>>(),
        })
    }

    /// Sets how many MiB vmcraft may hold in pages it adds (0: none more). Pages
    /// already added stay until released.
    pub fn allow(&mut self, mib: u64) -> Result<Value, Reply> {
        if mib > MAX_ALLOWED_MIB {
            return Err(Reply::invalid(format!(
                "at most {MAX_ALLOWED_MIB} MiB may be allowed"
            )));
        }
        self.saved.allowed_mib = mib;
        let kept = self.save();
        Ok(json!({"allowed_mib": mib, "kept": kept}))
    }

    /// Adds `count` pages to the pool, within what is allowed. The kernel may add fewer
    /// (memory too fragmented): the reply says how many it did.
    pub fn reserve(
        &mut self,
        size_kib: u64,
        node: Option<u32>,
        count: u64,
    ) -> Result<Value, Reply> {
        check(size_kib, node)?;
        let mib = count.saturating_mul(size_kib) / 1024;
        let allowed = self.saved.allowed_mib;
        let after = self.added_mib().saturating_add(mib);
        if after > allowed {
            return Err(Reply::denied(format!(
                "an administrator allowed {allowed} MiB of huge pages for VMs; {} are in use and {mib} more were asked for",
                self.added_mib()
            )));
        }
        let before = self.read_pool(size_kib, node)?;
        let now = self.write_pool(size_kib, node, before.saturating_add(count))?;
        let added = now.saturating_sub(before);
        let ours = self.ours(size_kib, node).saturating_add(added);
        self.set_ours(size_kib, node, ours);
        let kept = self.save();
        Ok(json!({"added": added, "total": now, "kept": kept}))
    }

    /// Gives back the pages vmcraft added to the pool beyond `keep` (what its running
    /// VMs still hold from it). The kernel frees only pages not in use.
    pub fn release(&mut self, size_kib: u64, node: Option<u32>, keep: u64) -> Result<Value, Reply> {
        check(size_kib, node)?;
        let ours = self.ours(size_kib, node);
        let extra = ours.saturating_sub(keep);
        if extra == 0 {
            return Ok(json!({"released": 0, "left": 0}));
        }
        let before = self.read_pool(size_kib, node)?;
        let now = self.write_pool(size_kib, node, before.saturating_sub(extra))?;
        let released = before.saturating_sub(now).min(ours);
        let now_ours = ours.saturating_sub(released);
        self.set_ours(size_kib, node, now_ours);
        let kept = self.save();
        // Pages beyond `keep` the kernel couldn't free yet (still in use).
        let left = now_ours.saturating_sub(keep);
        Ok(json!({"released": released, "left": left, "total": now, "kept": kept}))
    }

    /// The boot this record belongs to.
    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }
}

fn load(path: &Path) -> Saved {
    let Ok(file) = std::fs::File::open(path) else {
        return Saved::default();
    };
    let mut text = Vec::new();
    if file.take(MAX_STATE + 1).read_to_end(&mut text).is_err() || text.len() as u64 > MAX_STATE {
        return Saved::default();
    }
    serde_json::from_slice(&text).unwrap_or_default()
}

/// This boot's id (`/proc/sys/kernel/random/boot_id`), or empty if it can't be read.
pub fn boot_id() -> String {
    let mut text = String::new();
    let _ = std::fs::File::open("/proc/sys/kernel/random/boot_id")
        .and_then(|file| file.take(64).read_to_string(&mut text));
    let id = text.trim();
    if id.len() <= 40 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        id.to_owned()
    } else {
        String::new()
    }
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

    fn pool(sysfs: &Path, file: &str, count: u64) {
        let path = sysfs.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("{count}\n")).unwrap();
    }

    const HOST_2M: &str = "kernel/mm/hugepages/hugepages-2048kB/nr_hugepages";
    const NODE1_1G: &str = "devices/system/node/node1/hugepages/hugepages-1048576kB/nr_hugepages";

    fn count(sysfs: &Path, file: &str) -> u64 {
        std::fs::read_to_string(sysfs.join(file))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    #[test]
    fn pages_are_reserved_within_the_allowance_and_only_vmcrafts_go_back() {
        let dir = tempfile::tempdir().unwrap();
        let sysfs = dir.path().join("sys");
        // The administrator's own 100 pages are there first.
        pool(&sysfs, HOST_2M, 100);
        let state = dir.path().join("hugepages.json");
        let mut pages = HugePages::new(sysfs.clone(), Some(state.clone()), "boot-a".into());
        let refused = pages.reserve(2048, None, 512).unwrap_err();
        assert!(matches!(refused, Reply::Denied { .. }), "{refused:?}");
        pages.allow(1024).unwrap();
        pages.reserve(2048, None, 256).unwrap();
        assert_eq!(count(&sysfs, HOST_2M), 356);
        pages.reserve(2048, None, 256).unwrap();
        assert!(
            pages.reserve(2048, None, 1).is_err(),
            "1024 MiB allowed, 1024 in use"
        );
        assert_eq!(pages.status()["added_mib"], 1024);

        // Kept across the helper's restart in the same boot, gone in another.
        let again = HugePages::new(sysfs.clone(), Some(state.clone()), "boot-a".into());
        assert_eq!(again.status()["added_mib"], 1024);
        assert_eq!(again.status()["allowed_mib"], 1024);
        let rebooted = HugePages::new(sysfs.clone(), Some(state.clone()), "boot-b".into());
        assert_eq!(rebooted.status()["added_mib"], 0);
        assert_eq!(
            rebooted.status()["allowed_mib"],
            1024,
            "the allowance stays"
        );

        // VMs still hold 256 of vmcraft's: the other 256 go back, never the 100.
        let released = pages.release(2048, None, 256).unwrap();
        assert_eq!(
            (&released["released"], &released["left"]),
            (&256.into(), &0.into())
        );
        assert_eq!(count(&sysfs, HOST_2M), 356);
        pages.release(2048, None, 0).unwrap();
        assert_eq!(count(&sysfs, HOST_2M), 100);
        assert_eq!(pages.release(2048, None, 0).unwrap()["released"], 0);
    }

    #[test]
    fn a_nodes_pool_and_bad_pools_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let sysfs = dir.path().join("sys");
        pool(&sysfs, NODE1_1G, 0);
        let mut pages = HugePages::new(sysfs.clone(), None, String::new());
        pages.allow(8192).unwrap();
        pages.reserve(1024 * 1024, Some(1), 4).unwrap();
        assert_eq!(count(&sysfs, NODE1_1G), 4);
        assert!(matches!(
            pages.reserve(4, None, 1),
            Err(Reply::Invalid { .. })
        ));
        assert!(matches!(
            pages.reserve(2048, Some(5000), 1),
            Err(Reply::Invalid { .. })
        ));
        assert!(
            matches!(pages.reserve(2048, Some(0), 1), Err(Reply::Invalid { .. })),
            "no such pool"
        );
        assert!(pages.allow(MAX_ALLOWED_MIB + 1).is_err());
    }

    #[test]
    fn a_forged_record_is_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("hugepages.json");
        std::fs::write(
            &state,
            r#"{"allowed_mib": 99999999999, "boot_id": "b", "added": [
                {"size_kib": 4, "count": 9}, {"size_kib": 2048, "count": 3}]}"#,
        )
        .unwrap();
        let pages = HugePages::new(dir.path().into(), Some(state), "b".into());
        assert_eq!(pages.status()["allowed_mib"], MAX_ALLOWED_MIB);
        assert_eq!(pages.status()["added_mib"], 6);
    }
}
