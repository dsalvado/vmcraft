//! The snapshot tree: `snapshots.json` in the bundle.
//!
//! vmcraft's snapshots are external: taking one freezes each disk's current image and
//! adds an empty qcow2 overlay on top of it, which the VM writes to from then on. A
//! snapshot is therefore a set of frozen images, plus what else the VM needs to return
//! to that moment, all kept in the snapshot's own folder:
//!
//! ```text
//! snapshots.json                      this tree
//! snapshots/<id>/vm.json              the spec at that moment; its disks name the
//!                                     frozen images (which stay where they were)
//! snapshots/<id>/nvram/uefi-vars.fd   UEFI variables, for UEFI VMs
//! snapshots/<id>/tpm/                 swtpm state, for VMs with a TPM
//! snapshots/<id>/memory.state         RAM and device state, when it was saved
//! ```
//!
//! Each frozen image's backing file is its parent snapshot's image of the same disk, and
//! each disk the VM uses now is backed by the image of the snapshot the VM's state
//! descends from ([`SnapshotTree::current`]). [`crate::Bundle::verify_files`] checks that
//! every backing file is exactly that, so a qcow2 header can never point anywhere the
//! tree doesn't explain.
//!
//! The file comes with the bundle, so it is read as hostile: size-capped, versioned, no
//! unknown fields, a bounded number of snapshots and depth, unique ids, parents that
//! exist and no loops.

use serde::{Deserialize, Serialize};
use spec::BundlePath;
use uuid::Uuid;

/// The tree's file name in the bundle.
pub const SNAPSHOTS_FILE: &str = "snapshots.json";
/// The folder holding one folder per snapshot.
pub const SNAPSHOTS_DIR: &str = "snapshots";
/// The saved RAM and device state, in a snapshot's folder.
pub const MEMORY_FILE: &str = "memory.state";

/// The format this code reads and writes.
pub const TREE_VERSION: u32 = 1;
/// The largest tree file read.
pub const MAX_TREE_FILE: u64 = 1 << 20;
/// The most snapshots a VM keeps.
pub const MAX_SNAPSHOTS: usize = 256;
/// The longest line of snapshots from a root, so the longest backing chain QEMU opens is
/// this plus the VM's own image.
pub const MAX_SNAPSHOT_DEPTH: usize = 32;
/// The longest snapshot name, in characters.
pub const MAX_NAME_CHARS: usize = 100;
/// The longest snapshot description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 4096;

/// One snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub id: Uuid,
    /// The snapshot this one was taken after; `None` for a root.
    #[serde(default)]
    pub parent: Option<Uuid>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// When it was taken, in seconds since 1970-01-01 UTC.
    pub created: u64,
    /// Whether the running VM's memory was saved too ([`MEMORY_FILE`]), so reverting
    /// resumes the VM where it was instead of starting it shut down.
    #[serde(default)]
    pub memory: bool,
    /// The engine's device layout when the memory was saved; see
    /// [`crate::SuspendInfo::devices`].
    #[serde(default = "crate::first_layout")]
    pub devices: u32,
    /// The Hyper-V enlightenments the VM ran with when the memory was saved; see
    /// [`crate::SuspendInfo::hyperv`].
    #[serde(default = "crate::first_hyperv")]
    pub hyperv: u32,
    /// The QEMU version (major, minor) that saved the memory, when it saved some: an
    /// older QEMU can't load it. Unrecorded before QEMU.1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qemu: Option<(u32, u32)>,
}

/// Why a snapshot tree is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TreeError {
    #[error("can't be read: {0}")]
    Unreadable(String),
    #[error("is larger than {MAX_TREE_FILE} bytes")]
    TooLarge,
    /// A tree in a format this version doesn't read ([`vm_core::formats`]).
    #[error("{0}")]
    Format(String),
    #[error("holds more than {MAX_SNAPSHOTS} snapshots")]
    TooMany,
    #[error("snapshot {0} appears twice")]
    Duplicate(Uuid),
    #[error("snapshot {id}'s parent {parent} is not in the tree")]
    UnknownParent { id: Uuid, parent: Uuid },
    #[error("snapshot {0} is its own ancestor")]
    Loop(Uuid),
    #[error("snapshot {0} is more than {MAX_SNAPSHOT_DEPTH} snapshots deep")]
    TooDeep(Uuid),
    #[error("the current snapshot {0} is not in the tree")]
    UnknownCurrent(Uuid),
    #[error("snapshot {id}: {why}")]
    BadText { id: Uuid, why: &'static str },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TreeFile {
    version: u32,
    #[serde(default)]
    current: Option<Uuid>,
    snapshots: Vec<Snapshot>,
}

/// A VM's snapshots and which one its current state descends from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnapshotTree {
    current: Option<Uuid>,
    snapshots: Vec<Snapshot>,
}

impl SnapshotTree {
    /// Reads and checks a tree.
    pub fn from_json(text: &str) -> Result<Self, TreeError> {
        if text.len() as u64 > MAX_TREE_FILE {
            return Err(TreeError::TooLarge);
        }
        let unreadable = |e: serde_json::Error| TreeError::Unreadable(e.to_string());
        let value: serde_json::Value = serde_json::from_str(text).map_err(unreadable)?;
        vm_core::formats::check_json(
            "The VM's snapshot list",
            &value,
            "version",
            None,
            TREE_VERSION,
        )
        .map_err(TreeError::Format)?;
        let file: TreeFile = serde_json::from_value(value).map_err(unreadable)?;
        let tree = Self {
            current: file.current,
            snapshots: file.snapshots,
        };
        tree.validate()?;
        Ok(tree)
    }

    /// The tree as the file stores it.
    pub fn to_json(&self) -> Result<String, TreeError> {
        let file = TreeFile {
            version: TREE_VERSION,
            current: self.current,
            snapshots: self.snapshots.clone(),
        };
        let mut text = serde_json::to_string_pretty(&file)
            .map_err(|e| TreeError::Unreadable(e.to_string()))?;
        text.push('\n');
        Ok(text)
    }

    /// Checks the whole tree; every change goes through this before it is saved.
    pub fn validate(&self) -> Result<(), TreeError> {
        if self.snapshots.len() > MAX_SNAPSHOTS {
            return Err(TreeError::TooMany);
        }
        for (i, snapshot) in self.snapshots.iter().enumerate() {
            if self.snapshots.iter().take(i).any(|s| s.id == snapshot.id) {
                return Err(TreeError::Duplicate(snapshot.id));
            }
            check_name(&snapshot.name).map_err(|why| TreeError::BadText {
                id: snapshot.id,
                why,
            })?;
            check_description(&snapshot.description).map_err(|why| TreeError::BadText {
                id: snapshot.id,
                why,
            })?;
        }
        for snapshot in &self.snapshots {
            if let Some(parent) = snapshot.parent
                && self.get(parent).is_none()
            {
                return Err(TreeError::UnknownParent {
                    id: snapshot.id,
                    parent,
                });
            }
            // Walking up from a snapshot reaches a root within as many steps as there are
            // snapshots, unless the parents loop.
            let depth = self.ancestors(snapshot.id).count();
            if depth > self.snapshots.len() {
                return Err(TreeError::Loop(snapshot.id));
            }
            if depth > MAX_SNAPSHOT_DEPTH {
                return Err(TreeError::TooDeep(snapshot.id));
            }
        }
        if let Some(current) = self.current
            && self.get(current).is_none()
        {
            return Err(TreeError::UnknownCurrent(current));
        }
        Ok(())
    }

    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }

    pub fn is_empty(&self) -> bool {
        self.snapshots.is_empty()
    }

    pub fn get(&self, id: Uuid) -> Option<&Snapshot> {
        self.snapshots.iter().find(|s| s.id == id)
    }

    /// The snapshot the VM's current state descends from: its disks are backed by this
    /// snapshot's images. `None` only before the first snapshot (or once every snapshot
    /// is deleted).
    pub fn current(&self) -> Option<Uuid> {
        self.current
    }

    /// The snapshots taken directly after `id`, in the order they were added.
    pub fn children(&self, id: Uuid) -> impl Iterator<Item = &Snapshot> {
        self.snapshots.iter().filter(move |s| s.parent == Some(id))
    }

    /// `id` and then each parent up to the root. Stops after one more step than there are
    /// snapshots, so a loop ends (and shows as a line longer than the tree).
    pub fn ancestors(&self, id: Uuid) -> impl Iterator<Item = &Snapshot> {
        let limit = self.snapshots.len().saturating_add(1);
        std::iter::successors(self.get(id), |s| s.parent.and_then(|p| self.get(p))).take(limit)
    }

    /// Adds `snapshot` and makes it the current one, as taking a snapshot does. Nothing
    /// changes if the result would be refused.
    pub fn take(&mut self, snapshot: Snapshot) -> Result<(), TreeError> {
        let mut next = self.clone();
        next.current = Some(snapshot.id);
        next.snapshots.push(snapshot);
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Takes snapshot `id` out of the tree, as deleting it does: its children become
    /// its parent's, and if it was the current one, its parent becomes current. Nothing
    /// changes if `id` isn't in the tree.
    pub fn remove(&mut self, id: Uuid) -> Result<(), TreeError> {
        let Some(parent) = self.get(id).map(|s| s.parent) else {
            return Ok(());
        };
        let mut next = self.clone();
        for snapshot in &mut next.snapshots {
            if snapshot.parent == Some(id) {
                snapshot.parent = parent;
            }
        }
        if next.current == Some(id) {
            next.current = parent;
        }
        next.snapshots.retain(|s| s.id != id);
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Makes `current` the snapshot the VM's state descends from, as reverting does.
    pub fn set_current(&mut self, current: Option<Uuid>) -> Result<(), TreeError> {
        if let Some(id) = current
            && self.get(id).is_none()
        {
            return Err(TreeError::UnknownCurrent(id));
        }
        self.current = current;
        Ok(())
    }
}

/// The folder holding snapshot `id`'s files.
pub fn snapshot_folder(id: Uuid) -> Option<BundlePath> {
    BundlePath::new(&format!("{SNAPSHOTS_DIR}/{}", id.hyphenated())).ok()
}

/// Checks a snapshot name: not blank, at most [`MAX_NAME_CHARS`], one line, no control
/// characters.
pub fn check_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        return Err("the name is empty");
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err("the name is longer than 100 characters");
    }
    if name.chars().any(char::is_control) {
        return Err("the name has control characters");
    }
    Ok(())
}

/// Checks a snapshot description: at most [`MAX_DESCRIPTION_CHARS`], no control
/// characters other than line breaks and tabs.
pub fn check_description(description: &str) -> Result<(), &'static str> {
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err("the description is longer than 4096 characters");
    }
    if description
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err("the description has control characters");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> Uuid {
        Uuid::from_bytes([n; 16])
    }

    fn snapshot(n: u8, parent: Option<u8>) -> Snapshot {
        Snapshot {
            id: id(n),
            parent: parent.map(id),
            name: format!("Snapshot {n}"),
            description: String::new(),
            created: 1_765_000_000,
            memory: false,
            devices: 2,
            hyperv: 1,
            qemu: None,
        }
    }

    #[test]
    fn a_tree_round_trips() {
        let mut tree = SnapshotTree::default();
        assert!(tree.is_empty());
        tree.take(snapshot(1, None)).unwrap();
        tree.take(snapshot(2, Some(1))).unwrap();
        tree.set_current(Some(id(1))).unwrap();
        tree.take(snapshot(3, Some(1))).unwrap();
        assert_eq!(tree.current(), Some(id(3)));
        let children: Vec<Uuid> = tree.children(id(1)).map(|s| s.id).collect();
        assert_eq!(children, [id(2), id(3)]);
        let line: Vec<Uuid> = tree.ancestors(id(3)).map(|s| s.id).collect();
        assert_eq!(line, [id(3), id(1)]);
        let mut pruned = tree.clone();
        pruned.remove(id(1)).unwrap();
        assert_eq!(pruned.snapshots().len(), 2);
        assert!(
            pruned.snapshots().iter().all(|s| s.parent.is_none()),
            "children move up"
        );
        assert_eq!(pruned.current(), Some(id(3)));
        pruned.remove(id(3)).unwrap();
        assert_eq!(pruned.current(), None, "a deleted current root leaves none");
        pruned.remove(id(9)).unwrap();
        let text = tree.to_json().unwrap();
        assert_eq!(SnapshotTree::from_json(&text).unwrap(), tree);
    }

    #[test]
    fn a_refused_change_leaves_the_tree_alone() {
        let mut tree = SnapshotTree::default();
        tree.take(snapshot(1, None)).unwrap();
        let before = tree.clone();
        assert_eq!(
            tree.take(snapshot(1, None)),
            Err(TreeError::Duplicate(id(1)))
        );
        assert_eq!(
            tree.take(snapshot(2, Some(9))),
            Err(TreeError::UnknownParent {
                id: id(2),
                parent: id(9)
            })
        );
        assert_eq!(
            tree.set_current(Some(id(9))),
            Err(TreeError::UnknownCurrent(id(9)))
        );
        assert_eq!(tree, before);
    }

    #[test]
    fn hostile_trees_are_refused() {
        let check = |text: String| SnapshotTree::from_json(&text).unwrap_err();
        let one = |s: &str| format!("{{\"version\": 1, \"snapshots\": [{s}]}}");
        let entry = |n: u8, parent: &str| {
            format!(
                "{{\"id\": \"{}\", \"parent\": {parent}, \"name\": \"S\", \"created\": 0}}",
                id(n)
            )
        };
        assert!(matches!(check("[]".into()), TreeError::Format(_)));
        assert!(matches!(
            check("{\"snapshots\": []}".into()),
            TreeError::Format(_)
        ));
        assert!(matches!(
            check("{\"snapshots\": [}".into()),
            TreeError::Unreadable(_)
        ));
        let TreeError::Format(newer) = check("{\"version\": 7, \"snapshots\": []}".into()) else {
            panic!("a newer tree was read");
        };
        assert!(newer.contains(vm_core::formats::NEWER_WORDS), "{newer}");
        assert!(matches!(
            check("{\"version\": 1, \"snapshots\": [], \"x\": 1}".into()),
            TreeError::Unreadable(_)
        ));
        assert!(matches!(
            check(one(&format!(
                "{{\"id\": \"{}\", \"name\": \"S\", \"created\": 0, \"extra\": true}}",
                id(1)
            ))),
            TreeError::Unreadable(_)
        ));
        // Two snapshots that are each other's parent.
        let looped = format!(
            "{}, {}",
            entry(1, &format!("\"{}\"", id(2))),
            entry(2, &format!("\"{}\"", id(1)))
        );
        assert!(matches!(check(one(&looped)), TreeError::Loop(_)));
        let own = entry(1, &format!("\"{}\"", id(1)));
        assert_eq!(check(one(&own)), TreeError::Loop(id(1)));
        assert_eq!(
            check(format!(
                "{{\"version\": 1, \"current\": \"{}\", \"snapshots\": []}}",
                id(4)
            )),
            TreeError::UnknownCurrent(id(4))
        );
        assert_eq!(
            check(" ".repeat(usize::try_from(MAX_TREE_FILE).unwrap() + 1)),
            TreeError::TooLarge
        );
    }

    #[test]
    fn size_and_depth_are_capped() {
        let mut tree = SnapshotTree::default();
        for n in 0..u8::try_from(MAX_SNAPSHOT_DEPTH).unwrap() {
            tree.take(snapshot(n + 1, (n > 0).then_some(n))).unwrap();
        }
        let deepest = u8::try_from(MAX_SNAPSHOT_DEPTH).unwrap();
        assert_eq!(
            tree.take(snapshot(deepest + 1, Some(deepest))),
            Err(TreeError::TooDeep(id(deepest + 1)))
        );

        let mut wide = SnapshotTree::default();
        for n in 0..MAX_SNAPSHOTS {
            let mut s = snapshot(0, None);
            s.id = Uuid::from_u128(u128::try_from(n).unwrap() + 1);
            wide.take(s).unwrap();
        }
        let mut s = snapshot(0, None);
        s.id = Uuid::from_u128(u128::MAX);
        assert_eq!(wide.take(s), Err(TreeError::TooMany));
    }

    #[test]
    fn names_and_descriptions_are_checked() {
        assert!(check_name("Before updates").is_ok());
        for bad in ["", "   ", "two\nlines", "bell\u{7}"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name(&"n".repeat(MAX_NAME_CHARS)).is_ok());
        assert!(check_name(&"n".repeat(MAX_NAME_CHARS + 1)).is_err());
        assert!(check_description("").is_ok());
        assert!(check_description("line one\n\tline two").is_ok());
        assert!(check_description("escape\u{1b}[31m").is_err());
        assert!(check_description(&"d".repeat(MAX_DESCRIPTION_CHARS + 1)).is_err());
    }

    #[test]
    fn every_snapshot_has_a_folder() {
        assert_eq!(
            snapshot_folder(id(1)).unwrap().as_str(),
            "snapshots/01010101-0101-0101-0101-010101010101"
        );
    }
}
