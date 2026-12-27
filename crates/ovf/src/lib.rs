//! OVF and OVA files, as other VM software writes them (M7.5), and written for it (M7.6);
//! and other programs' VM folders, their `.vmx` and VMDK disk chains (M7.5b).
//!
//! An OVF package is a descriptor (`.ovf`, XML) naming the VM's hardware and its disk
//! files, usually with a manifest (`.mf`) of their checksums; an OVA is the same files in
//! one tar, the descriptor first. This crate reads them: the descriptor
//! into an [`Envelope`] ([`envelope`]), the manifest ([`manifest`]), the OVA's entries
//! ([`ova`]) and each VMDK disk's header ([`vmdk`]), so the engine can map the VM onto
//! its own spec and hand qemu-img only disks it has checked. [`write`] makes the
//! descriptor, manifest and OVA of an export. [`vmx`] reads a VM folder's settings, and
//! [`vmdk::check_chain`] each of its disks, split or based on snapshots. Every byte is hostile: the
//! XML parser refuses DTDs (so no entities), sizes and counts are capped, and file names
//! inside a package must be plain names.

pub mod envelope;
pub mod manifest;
pub mod ova;
pub mod vmdk;
pub mod vmx;
pub mod write;

pub use envelope::{DiskDef, Envelope, FileRef, Item, parse};
pub use manifest::{Algorithm, Hashes, Manifest, Sums};

/// Why an OVF or OVA can't be read.
#[derive(Debug, thiserror::Error)]
pub enum OvfError {
    #[error("the descriptor is larger than {} MiB", envelope::MAX_DESCRIPTOR >> 20)]
    TooBig,
    #[error("the descriptor isn't readable XML: {0}")]
    Xml(String),
    #[error("the descriptor is damaged: {0}")]
    Damaged(String),
    #[error(
        "the package holds {0} VMs; vmcraft imports one at a time, so export each VM on its own"
    )]
    Collection(usize),
    #[error("the manifest is damaged: {0}")]
    Manifest(String),
    #[error("the .vmx file can't be read: {0}")]
    Vmx(String),
    #[error("the OVA is damaged: {0}")]
    Ova(String),
    #[error("{0} isn't a disk vmcraft can import: {1}")]
    Vmdk(String, String),
    #[error("cancelled")]
    Cancelled,
    #[error("{context}: {source}")]
    Io {
        context: String,
        source: std::io::Error,
    },
}

/// An I/O error with what was being done.
pub(crate) fn io(context: impl Fn() -> String) -> impl Fn(std::io::Error) -> OvfError {
    move |source| OvfError::Io {
        context: context(),
        source,
    }
}

/// Whether `name` is a plain file name: no folders, not hidden, no control characters.
/// Every file an OVF names, and every entry of an OVA, must be one.
pub fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_names_pass() {
        assert!(plain_name("disk1.vmdk"));
        assert!(plain_name("My VM-disk001.vmdk"));
        for bad in [
            "",
            ".hidden",
            "..",
            "../etc/passwd",
            "a/b.vmdk",
            "a\\b",
            "a\nb",
            "/etc/shadow",
        ] {
            assert!(!plain_name(bad), "{bad:?}");
        }
        assert!(!plain_name(&"x".repeat(256)));
    }
}
