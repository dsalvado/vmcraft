//! Deleting snapshots: see [`finish`].

use std::path::Path;

use bundle::{Bundle, BundleLock};
use uuid::Uuid;

use crate::snapshot::SnapshotError;

/// Carries the deletion of `snapshot` through to the end. Every step can run again, so
/// an interrupted deletion is finished by running this again.
pub(crate) fn finish(
    _bundle: &mut Bundle,
    _lock: &BundleLock,
    _qemu_img: &Path,
    _snapshot: Uuid,
) -> Result<(), SnapshotError> {
    Err(SnapshotError::Internal(
        "deleting snapshots is not built yet",
    ))
}
