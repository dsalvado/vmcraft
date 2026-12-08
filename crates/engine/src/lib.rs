//! The engine: runs VMs and, from M0.5, holds the command registry every front end uses.
//!
//! - [`host`]: what this host offers (QEMU, swtpm, KVM, firmware, a runtime folder).
//! - [`firmware`]: UEFI firmware chosen through QEMU's firmware descriptors.
//! - [`cmdline`]: a VM spec turned into QEMU's command line.
//! - [`launcher`]: starting and stopping a VM.
//! - [`disk`]: creating disk images.

pub mod cmdline;
pub mod disk;
pub mod firmware;
pub mod host;
#[cfg(unix)]
pub mod launcher;
