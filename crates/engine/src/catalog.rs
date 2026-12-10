//! The OS catalog (M5.1): the operating systems vmcraft knows, each with sensible
//! defaults and where it comes from. Linux and BSD entries name the publisher's cloud
//! image (downloaded and verified by M5.2) and also take a live or installer ISO from
//! this computer; Windows entries take the user's own installer ISO only, since
//! Microsoft publishes no stable direct links.
//!
//! An entry's id is stored as the spec's `guest.variant`. The catalog is compiled in,
//! so it changes only with vmcraft's releases; its URLs are the only ones vmcraft ever
//! downloads from.

use serde_json::{Value, json};
use spec::{Arch, GuestFamily};

/// How a publisher's checksum file is hashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checksum {
    Sha256,
    Sha512,
}

impl Checksum {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Sha512 => "sha512",
        }
    }
}

/// How a download is packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    /// xz, as FreeBSD publishes its images.
    Xz,
}

/// A publisher's cloud image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudImage {
    /// The image, over HTTPS.
    pub url: &'static str,
    /// The publisher's checksum file listing it, over HTTPS.
    pub checksums: &'static str,
    pub checksum: Checksum,
    pub compression: Compression,
}

impl CloudImage {
    /// The file name the checksum file lists it under: the URL's last part.
    pub fn file_name(&self) -> &'static str {
        self.url.rsplit('/').next().unwrap_or(self.url)
    }
}

/// One operating system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Os {
    /// Lower case, digits, `-` and `.`: the spec's `guest.variant`.
    pub id: &'static str,
    pub name: &'static str,
    pub family: GuestFamily,
    pub arch: Arch,
    pub cpus: u64,
    pub memory_mib: u64,
    pub disk_gib: u64,
    /// As `vm.create` takes it: `bios`, `uefi` or `uefi-secure-boot`.
    pub firmware: &'static str,
    pub tpm: bool,
    /// The publisher's cloud image, if there is one.
    pub cloud_image: Option<CloudImage>,
}

impl Os {
    /// Where it can come from: `cloud-image` and `iso` (a live or installer ISO on this
    /// computer), in that order of preference.
    pub fn sources(&self) -> Vec<&'static str> {
        let mut sources = Vec::new();
        if self.cloud_image.is_some() {
            sources.push("cloud-image");
        }
        sources.push("iso");
        sources
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "family": family_name(self.family),
            "arch": match self.arch {
                Arch::X86_64 => "x86_64",
                Arch::Aarch64 => "aarch64",
            },
            "defaults": {
                "cpus": self.cpus,
                "memory-mib": self.memory_mib,
                "disk-gib": self.disk_gib,
                "firmware": self.firmware,
                "tpm": self.tpm,
            },
            "sources": self.sources(),
            "cloud_image": self.cloud_image.map(|image| json!({
                "url": image.url,
                "checksums": image.checksums,
                "checksum": image.checksum.as_str(),
                "compressed": image.compression == Compression::Xz,
            })),
        })
    }
}

/// The family as `vm.create`'s `guest` takes it.
pub fn family_name(family: GuestFamily) -> &'static str {
    match family {
        GuestFamily::Linux => "linux",
        GuestFamily::Windows => "windows",
        GuestFamily::Bsd => "bsd",
        GuestFamily::Other => "other",
    }
}

const fn linux(id: &'static str, name: &'static str, image: CloudImage) -> Os {
    Os {
        id,
        name,
        family: GuestFamily::Linux,
        arch: Arch::X86_64,
        cpus: 2,
        memory_mib: 2048,
        disk_gib: 20,
        firmware: "uefi",
        tpm: false,
        cloud_image: Some(image),
    }
}

const fn sha256(url: &'static str, checksums: &'static str) -> CloudImage {
    CloudImage {
        url,
        checksums,
        checksum: Checksum::Sha256,
        compression: Compression::None,
    }
}

const fn sha512(url: &'static str, checksums: &'static str) -> CloudImage {
    CloudImage {
        url,
        checksums,
        checksum: Checksum::Sha512,
        compression: Compression::None,
    }
}

const fn freebsd(
    id: &'static str,
    name: &'static str,
    url: &'static str,
    checksums: &'static str,
) -> Os {
    Os {
        id,
        name,
        family: GuestFamily::Bsd,
        arch: Arch::X86_64,
        cpus: 2,
        memory_mib: 2048,
        disk_gib: 20,
        firmware: "uefi",
        tpm: false,
        cloud_image: Some(CloudImage {
            url,
            checksums,
            checksum: Checksum::Sha256,
            compression: Compression::Xz,
        }),
    }
}

const fn windows(
    id: &'static str,
    name: &'static str,
    cpus: u64,
    memory_mib: u64,
    tpm: bool,
) -> Os {
    Os {
        id,
        name,
        family: GuestFamily::Windows,
        arch: Arch::X86_64,
        cpus,
        memory_mib,
        disk_gib: 80,
        firmware: "uefi-secure-boot",
        tpm,
        cloud_image: None,
    }
}

/// Every OS vmcraft knows, most used first within each family.
pub const CATALOG: &[Os] = &[
    linux(
        "ubuntu-24.04",
        "Ubuntu 24.04 LTS",
        sha256(
            "https://cloud-images.ubuntu.com/noble/current/noble-server-cloudimg-amd64.img",
            "https://cloud-images.ubuntu.com/noble/current/SHA256SUMS",
        ),
    ),
    linux(
        "ubuntu-26.04",
        "Ubuntu 26.04 LTS",
        sha256(
            "https://cloud-images.ubuntu.com/resolute/current/resolute-server-cloudimg-amd64.img",
            "https://cloud-images.ubuntu.com/resolute/current/SHA256SUMS",
        ),
    ),
    linux(
        "debian-13",
        "Debian 13",
        sha512(
            "https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-amd64.qcow2",
            "https://cloud.debian.org/images/cloud/trixie/latest/SHA512SUMS",
        ),
    ),
    linux(
        "debian-12",
        "Debian 12",
        sha512(
            "https://cloud.debian.org/images/cloud/bookworm/latest/debian-12-genericcloud-amd64.qcow2",
            "https://cloud.debian.org/images/cloud/bookworm/latest/SHA512SUMS",
        ),
    ),
    linux(
        "fedora-45",
        "Fedora 45",
        sha256(
            "https://download.fedoraproject.org/pub/fedora/linux/releases/45/Cloud/x86_64/images/Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2",
            // The checksums from Fedora's own server; the image from any mirror.
            "https://dl.fedoraproject.org/pub/fedora/linux/releases/45/Cloud/x86_64/images/Fedora-Cloud-45-1.4-x86_64-CHECKSUM",
        ),
    ),
    linux(
        "almalinux-10",
        "AlmaLinux 10",
        sha256(
            "https://repo.almalinux.org/almalinux/10/cloud/x86_64/images/AlmaLinux-10-GenericCloud-latest.x86_64.qcow2",
            "https://repo.almalinux.org/almalinux/10/cloud/x86_64/images/CHECKSUM",
        ),
    ),
    linux(
        "almalinux-9",
        "AlmaLinux 9",
        sha256(
            "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/AlmaLinux-9-GenericCloud-latest.x86_64.qcow2",
            "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/CHECKSUM",
        ),
    ),
    linux(
        "rocky-10",
        "Rocky Linux 10",
        sha256(
            "https://dl.rockylinux.org/pub/rocky/10/images/x86_64/Rocky-10-GenericCloud-Base.latest.x86_64.qcow2",
            "https://dl.rockylinux.org/pub/rocky/10/images/x86_64/Rocky-10-GenericCloud-Base.latest.x86_64.qcow2.CHECKSUM",
        ),
    ),
    linux(
        "rocky-9",
        "Rocky Linux 9",
        sha256(
            "https://dl.rockylinux.org/pub/rocky/9/images/x86_64/Rocky-9-GenericCloud-Base.latest.x86_64.qcow2",
            "https://dl.rockylinux.org/pub/rocky/9/images/x86_64/Rocky-9-GenericCloud-Base.latest.x86_64.qcow2.CHECKSUM",
        ),
    ),
    linux(
        "opensuse-leap-15.6",
        "openSUSE Leap 15.6",
        sha256(
            "https://download.opensuse.org/distribution/leap/15.6/appliances/openSUSE-Leap-15.6-Minimal-VM.x86_64-Cloud.qcow2",
            "https://download.opensuse.org/distribution/leap/15.6/appliances/openSUSE-Leap-15.6-Minimal-VM.x86_64-Cloud.qcow2.sha256",
        ),
    ),
    freebsd(
        "freebsd-15.1",
        "FreeBSD 15.1",
        "https://download.freebsd.org/releases/VM-IMAGES/15.1-RELEASE/amd64/Latest/FreeBSD-15.1-RELEASE-amd64-BASIC-CLOUDINIT-ufs.qcow2.xz",
        "https://download.freebsd.org/releases/VM-IMAGES/15.1-RELEASE/amd64/Latest/CHECKSUM.SHA256",
    ),
    freebsd(
        "freebsd-14.5",
        "FreeBSD 14.5",
        "https://download.freebsd.org/releases/VM-IMAGES/14.5-RELEASE/amd64/Latest/FreeBSD-14.5-RELEASE-amd64-BASIC-CLOUDINIT-ufs.qcow2.xz",
        "https://download.freebsd.org/releases/VM-IMAGES/14.5-RELEASE/amd64/Latest/CHECKSUM.SHA256",
    ),
    windows("windows-11", "Windows 11", 4, 8192, true),
    windows("windows-10", "Windows 10", 2, 4096, false),
    windows("windows-server-2025", "Windows Server 2025", 4, 4096, false),
    windows("windows-server-2022", "Windows Server 2022", 4, 4096, false),
];

/// The entry with `id`.
pub fn find(id: &str) -> Option<&'static Os> {
    CATALOG.iter().find(|os| os.id == id)
}

/// The whole catalog, for `catalog.list`.
pub fn to_json() -> Value {
    json!({"oses": CATALOG.iter().map(Os::to_json).collect::<Vec<_>>()})
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn every_entry_is_well_formed() {
        let mut ids = std::collections::HashSet::new();
        for os in CATALOG {
            assert!(ids.insert(os.id), "{} twice", os.id);
            // A valid guest.variant.
            assert!(
                (1..=64).contains(&os.id.len())
                    && os.id.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || b == b'-'
                        || b == b'.'),
                "{}",
                os.id
            );
            assert!(["bios", "uefi", "uefi-secure-boot"].contains(&os.firmware));
            assert!(os.cpus >= 1 && os.memory_mib >= 512 && os.disk_gib >= 8);
            if let Some(image) = os.cloud_image {
                for url in [image.url, image.checksums] {
                    assert!(url.starts_with("https://"), "{url}");
                    assert!(!url.contains(char::is_whitespace), "{url}");
                }
                assert!(!image.file_name().is_empty());
                assert_eq!(
                    image.compression == Compression::Xz,
                    image.url.ends_with(".xz"),
                    "{}",
                    image.url
                );
                assert_ne!(os.family, GuestFamily::Windows);
            } else {
                assert_eq!(os.family, GuestFamily::Windows, "{}", os.id);
            }
            // Windows 11 needs a TPM and Secure Boot.
            if os.id == "windows-11" {
                assert!(os.tpm && os.firmware == "uefi-secure-boot");
            }
        }
    }

    #[test]
    fn entries_are_found_and_reported() {
        let debian = find("debian-13").unwrap();
        assert_eq!(
            debian.cloud_image.unwrap().file_name(),
            "debian-13-genericcloud-amd64.qcow2"
        );
        assert_eq!(debian.sources(), ["cloud-image", "iso"]);
        assert_eq!(find("windows-11").unwrap().sources(), ["iso"]);
        assert!(find("windows-95").is_none());
        let listed = to_json();
        let oses = listed["oses"].as_array().unwrap();
        assert_eq!(oses.len(), CATALOG.len());
        let freebsd = oses.iter().find(|os| os["id"] == "freebsd-15.1").unwrap();
        assert_eq!(freebsd["family"], "bsd");
        assert_eq!(freebsd["cloud_image"]["compressed"], true);
        assert_eq!(freebsd["defaults"]["memory-mib"], 2048);
        let windows = oses.iter().find(|os| os["id"] == "windows-11").unwrap();
        assert_eq!(windows["cloud_image"], Value::Null);
    }
}
