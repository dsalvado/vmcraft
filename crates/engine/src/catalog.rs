//! The OS catalog (M5.1): the operating systems vmcraft knows, each with sensible
//! defaults and where it comes from. Linux and BSD entries name the publisher's cloud
//! image (downloaded and verified by M5.2) and also take a live or installer ISO from
//! this computer; Windows entries take the user's own installer ISO only, since
//! Microsoft publishes no stable direct links.
//!
//! An entry's id is stored as the spec's `guest.variant`. The catalog is compiled in,
//! so it changes only with vmcraft's releases; its URLs are the only ones vmcraft ever
//! downloads from.
//!
//! Publishers that sign their checksum files have their signing key pinned here (M5.2b),
//! each one's fingerprint checked against the one the publisher prints on its own site
//! (`SigningKey::published`; checked 10 Dec 2026, and again by an ignored live test).
//! Debian and FreeBSD sign no checksums for their cloud images, so for those the
//! checksum file over HTTPS from the publisher's own host is all there is.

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

/// A publisher's OpenPGP signing key, pinned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SigningKey {
    pub name: &'static str,
    /// Its fingerprint, upper-case hex without spaces.
    pub fingerprint: &'static str,
    /// The publisher's own page (or key file) giving that fingerprint.
    pub published: &'static str,
    /// The key, armoured.
    pub key: &'static str,
}

/// How a publisher signs its checksum file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signature {
    /// It doesn't.
    None,
    /// A detached signature over it, at this URL, on the checksum file's host.
    Detached {
        url: &'static str,
        key: &'static SigningKey,
    },
    /// The checksum file is clear-signed; only its signed text is used.
    Clear(&'static SigningKey),
}

impl Signature {
    pub fn key(&self) -> Option<&'static SigningKey> {
        match *self {
            Self::None => None,
            Self::Detached { key, .. } | Self::Clear(key) => Some(key),
        }
    }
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
    pub signature: Signature,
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
    /// The least memory the publisher says the OS runs in.
    pub min_memory_mib: u64,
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
            "min_memory_mib": self.min_memory_mib,
            "sources": self.sources(),
            "cloud_image": self.cloud_image.map(|image| json!({
                "url": image.url,
                "checksums": image.checksums,
                "checksum": image.checksum.as_str(),
                "compressed": image.compression == Compression::Xz,
                "signature": match image.signature {
                    Signature::None => Value::Null,
                    Signature::Detached { url, key } => json!({
                        "kind": "detached",
                        "url": url,
                        "key": key.name,
                        "fingerprint": key.fingerprint,
                    }),
                    Signature::Clear(key) => json!({
                        "kind": "clear-signed",
                        "key": key.name,
                        "fingerprint": key.fingerprint,
                    }),
                },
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
        min_memory_mib: 512,
        disk_gib: 20,
        firmware: "uefi",
        tpm: false,
        cloud_image: Some(image),
    }
}

const fn sha256(url: &'static str, checksums: &'static str, signature: Signature) -> CloudImage {
    CloudImage {
        url,
        checksums,
        checksum: Checksum::Sha256,
        compression: Compression::None,
        signature,
    }
}

const fn sha512(url: &'static str, checksums: &'static str, signature: Signature) -> CloudImage {
    CloudImage {
        url,
        checksums,
        checksum: Checksum::Sha512,
        compression: Compression::None,
        signature,
    }
}

const fn detached(url: &'static str, key: &'static SigningKey) -> Signature {
    Signature::Detached { url, key }
}

const UBUNTU: SigningKey = SigningKey {
    name: "UEC Image Automatic Signing Key",
    fingerprint: "D2EB44626FDDC30B513D5BB71A5D6C4C7DB87C81",
    published: "https://wiki.ubuntu.com/SecurityTeam/FAQ",
    key: include_str!("catalog/keys/ubuntu-cloud-images.asc"),
};

const FEDORA_45: SigningKey = SigningKey {
    name: "Fedora (45)",
    fingerprint: "4F50A6114CD5C6976A7F1179655A4B02F577861E",
    published: "https://fedoraproject.org/security/",
    key: include_str!("catalog/keys/fedora-45.asc"),
};

const ALMALINUX_10: SigningKey = SigningKey {
    name: "AlmaLinux OS 10",
    fingerprint: "EE6DB7B98F5BF5EDD9DA0DE5DEE5C11CC2A1E572",
    published: "https://almalinux.org/security/",
    key: include_str!("catalog/keys/almalinux-10.asc"),
};

const ALMALINUX_9: SigningKey = SigningKey {
    name: "AlmaLinux OS 9",
    fingerprint: "BF18AC2876178908D6E71267D36CB86CB86B3716",
    published: "https://almalinux.org/security/",
    key: include_str!("catalog/keys/almalinux-9.asc"),
};

const ROCKY_10: SigningKey = SigningKey {
    name: "Release Engineering (Rocky Linux 10)",
    fingerprint: "FC226859C0860BF0DDB95B085B106C736FEDFC85",
    published: "https://rockylinux.org/keys",
    key: include_str!("catalog/keys/rocky-10.asc"),
};

const ROCKY_9: SigningKey = SigningKey {
    name: "Rocky Enterprise Software Foundation - Release key 2022",
    fingerprint: "21CB256AE16FC54C6E652949702D426D350D275D",
    published: "https://rockylinux.org/keys",
    key: include_str!("catalog/keys/rocky-9.asc"),
};

/// openSUSE's wiki page of keys sits behind a JavaScript challenge, so the fingerprint
/// is checked against the same key on openSUSE's own download server.
const OPENSUSE: SigningKey = SigningKey {
    name: "openSUSE Project Signing Key",
    fingerprint: "AD485664E901B867051AB15F35A2F86E29B700A4",
    published: "https://download.opensuse.org/distribution/leap/15.6/repo/oss/repodata/repomd.xml.key",
    key: include_str!("catalog/keys/opensuse.asc"),
};

/// Every pinned key.
pub const KEYS: &[&SigningKey] = &[
    &UBUNTU,
    &FEDORA_45,
    &ALMALINUX_10,
    &ALMALINUX_9,
    &ROCKY_10,
    &ROCKY_9,
    &OPENSUSE,
];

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
        min_memory_mib: 512,
        disk_gib: 20,
        firmware: "uefi",
        tpm: false,
        cloud_image: Some(CloudImage {
            url,
            checksums,
            checksum: Checksum::Sha256,
            compression: Compression::Xz,
            // FreeBSD signs only its release announcements, not these checksums.
            signature: Signature::None,
        }),
    }
}

const fn windows(
    id: &'static str,
    name: &'static str,
    cpus: u64,
    memory_mib: u64,
    min_memory_mib: u64,
    tpm: bool,
) -> Os {
    Os {
        id,
        name,
        family: GuestFamily::Windows,
        arch: Arch::X86_64,
        cpus,
        memory_mib,
        min_memory_mib,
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
            detached(
                "https://cloud-images.ubuntu.com/noble/current/SHA256SUMS.gpg",
                &UBUNTU,
            ),
        ),
    ),
    linux(
        "ubuntu-26.04",
        "Ubuntu 26.04 LTS",
        sha256(
            "https://cloud-images.ubuntu.com/resolute/current/resolute-server-cloudimg-amd64.img",
            "https://cloud-images.ubuntu.com/resolute/current/SHA256SUMS",
            detached(
                "https://cloud-images.ubuntu.com/resolute/current/SHA256SUMS.gpg",
                &UBUNTU,
            ),
        ),
    ),
    linux(
        "debian-13",
        "Debian 13",
        sha512(
            "https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-amd64.qcow2",
            "https://cloud.debian.org/images/cloud/trixie/latest/SHA512SUMS",
            // Debian signs no checksums for its cloud images.
            Signature::None,
        ),
    ),
    linux(
        "debian-12",
        "Debian 12",
        sha512(
            "https://cloud.debian.org/images/cloud/bookworm/latest/debian-12-genericcloud-amd64.qcow2",
            "https://cloud.debian.org/images/cloud/bookworm/latest/SHA512SUMS",
            Signature::None,
        ),
    ),
    linux(
        "fedora-45",
        "Fedora 45",
        sha256(
            "https://download.fedoraproject.org/pub/fedora/linux/releases/45/Cloud/x86_64/images/Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2",
            // The checksums from Fedora's own server; the image from any mirror.
            "https://dl.fedoraproject.org/pub/fedora/linux/releases/45/Cloud/x86_64/images/Fedora-Cloud-45-1.4-x86_64-CHECKSUM",
            Signature::Clear(&FEDORA_45),
        ),
    ),
    linux(
        "almalinux-10",
        "AlmaLinux 10",
        sha256(
            "https://repo.almalinux.org/almalinux/10/cloud/x86_64/images/AlmaLinux-10-GenericCloud-latest.x86_64.qcow2",
            "https://repo.almalinux.org/almalinux/10/cloud/x86_64/images/CHECKSUM",
            detached(
                "https://repo.almalinux.org/almalinux/10/cloud/x86_64/images/CHECKSUM.asc",
                &ALMALINUX_10,
            ),
        ),
    ),
    linux(
        "almalinux-9",
        "AlmaLinux 9",
        sha256(
            "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/AlmaLinux-9-GenericCloud-latest.x86_64.qcow2",
            "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/CHECKSUM",
            detached(
                "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/CHECKSUM.asc",
                &ALMALINUX_9,
            ),
        ),
    ),
    linux(
        "rocky-10",
        "Rocky Linux 10",
        sha256(
            "https://dl.rockylinux.org/pub/rocky/10/images/x86_64/Rocky-10-GenericCloud-Base.latest.x86_64.qcow2",
            "https://dl.rockylinux.org/pub/rocky/10/images/x86_64/Rocky-10-GenericCloud-Base.latest.x86_64.qcow2.CHECKSUM",
            detached(
                "https://dl.rockylinux.org/pub/rocky/10/images/x86_64/Rocky-10-GenericCloud-Base.latest.x86_64.qcow2.CHECKSUM.asc",
                &ROCKY_10,
            ),
        ),
    ),
    linux(
        "rocky-9",
        "Rocky Linux 9",
        sha256(
            "https://dl.rockylinux.org/pub/rocky/9/images/x86_64/Rocky-9-GenericCloud-Base.latest.x86_64.qcow2",
            "https://dl.rockylinux.org/pub/rocky/9/images/x86_64/Rocky-9-GenericCloud-Base.latest.x86_64.qcow2.CHECKSUM",
            detached(
                "https://dl.rockylinux.org/pub/rocky/9/images/x86_64/Rocky-9-GenericCloud-Base.latest.x86_64.qcow2.CHECKSUM.asc",
                &ROCKY_9,
            ),
        ),
    ),
    linux(
        "opensuse-leap-15.6",
        "openSUSE Leap 15.6",
        sha256(
            "https://download.opensuse.org/distribution/leap/15.6/appliances/openSUSE-Leap-15.6-Minimal-VM.x86_64-Cloud.qcow2",
            "https://download.opensuse.org/distribution/leap/15.6/appliances/openSUSE-Leap-15.6-Minimal-VM.x86_64-Cloud.qcow2.sha256",
            detached(
                "https://download.opensuse.org/distribution/leap/15.6/appliances/openSUSE-Leap-15.6-Minimal-VM.x86_64-Cloud.qcow2.sha256.asc",
                &OPENSUSE,
            ),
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
    windows("windows-11", "Windows 11", 4, 8192, 4096, true),
    windows("windows-10", "Windows 10", 2, 4096, 2048, false),
    windows(
        "windows-server-2025",
        "Windows Server 2025",
        4,
        4096,
        2048,
        false,
    ),
    windows(
        "windows-server-2022",
        "Windows Server 2022",
        4,
        4096,
        2048,
        false,
    ),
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
                // A detached signature comes from the checksum file's own host.
                if let Signature::Detached { url, .. } = image.signature {
                    assert!(url.starts_with("https://"), "{url}");
                    assert_eq!(
                        url.split('/').nth(2),
                        image.checksums.split('/').nth(2),
                        "{url}"
                    );
                }
                // Only Debian and FreeBSD are unsigned.
                assert_eq!(
                    image.signature == Signature::None,
                    os.id.starts_with("debian") || os.id.starts_with("freebsd"),
                    "{}",
                    os.id
                );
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

    /// Each pinned key is the one the catalog says: its fingerprint, an RSA key of 4096
    /// bits.
    #[test]
    fn pinned_keys_match_their_fingerprints() {
        for key in KEYS {
            let read = openpgp_verify::read_keys(key.key.as_bytes()).unwrap();
            assert_eq!(read.len(), 1, "{}", key.name);
            assert_eq!(read[0].fingerprint(), key.fingerprint, "{}", key.name);
            assert_eq!(read[0].bits(), 4096, "{}", key.name);
            assert!(key.published.starts_with("https://"));
        }
        for os in CATALOG {
            if let Some(key) = os.cloud_image.and_then(|image| image.signature.key()) {
                assert!(KEYS.contains(&key), "{}", os.id);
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
        assert_eq!(freebsd["cloud_image"]["signature"], Value::Null);
        let fedora = oses.iter().find(|os| os["id"] == "fedora-45").unwrap();
        assert_eq!(fedora["cloud_image"]["signature"]["kind"], "clear-signed");
        let ubuntu = oses.iter().find(|os| os["id"] == "ubuntu-24.04").unwrap();
        assert_eq!(
            ubuntu["cloud_image"]["signature"]["fingerprint"],
            "D2EB44626FDDC30B513D5BB71A5D6C4C7DB87C81"
        );
        assert_eq!(freebsd["defaults"]["memory-mib"], 2048);
        let windows = oses.iter().find(|os| os["id"] == "windows-11").unwrap();
        assert_eq!(windows["cloud_image"], Value::Null);
    }
}
