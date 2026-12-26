//! The manifest (`.mf`): one line per file, `SHA256(name)= hex`, as VMware's and
//! VirtualBox's exports write it (SHA-1 in older ones, SHA-512 in some). The hashes come
//! from ring.

use std::collections::BTreeMap;

use ring::digest;

use crate::OvfError;

/// The largest manifest read.
pub const MAX_MANIFEST: u64 = 1 << 20;

/// A manifest's hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Algorithm {
    Sha1,
    Sha256,
    Sha512,
}

impl Algorithm {
    fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_uppercase().as_str() {
            "SHA1" => Some(Self::Sha1),
            "SHA256" => Some(Self::Sha256),
            "SHA512" => Some(Self::Sha512),
            _ => None,
        }
    }

    /// Its name as manifests write it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha512 => "SHA-512",
        }
    }

    fn hex_len(self) -> usize {
        match self {
            Self::Sha1 => 40,
            Self::Sha256 => 64,
            Self::Sha512 => 128,
        }
    }
}

/// The files a manifest lists, each with its hash (lowercase hex).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    pub entries: BTreeMap<String, (Algorithm, String)>,
}

impl Manifest {
    /// Reads a manifest. Every line must be one entry for a plain file name, and no file
    /// may be listed twice.
    pub fn parse(text: &str) -> Result<Self, OvfError> {
        let bad = |line: &str| OvfError::Manifest(format!("unreadable line {line:?}"));
        let mut entries = BTreeMap::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (algorithm, rest) = line.split_once('(').ok_or_else(|| bad(line))?;
            let algorithm = Algorithm::from_name(algorithm).ok_or_else(|| {
                OvfError::Manifest(format!("unknown hash {:?}", algorithm.trim()))
            })?;
            let (name, hex) = rest.rsplit_once('=').ok_or_else(|| bad(line))?;
            let name = name.trim_end().strip_suffix(')').ok_or_else(|| bad(line))?;
            let hex = hex.trim().to_ascii_lowercase();
            if hex.len() != algorithm.hex_len() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(OvfError::Manifest(format!("{name}'s hash is malformed")));
            }
            if !crate::plain_name(name) {
                return Err(OvfError::Manifest(format!("it lists {name:?}")));
            }
            if entries.insert(name.to_owned(), (algorithm, hex)).is_some() {
                return Err(OvfError::Manifest(format!("it lists {name} twice")));
            }
        }
        Ok(Self { entries })
    }

    /// Checks `name`'s `sums` against its entry: `Ok(false)` when it isn't listed.
    pub fn check(&self, name: &str, sums: &Sums) -> Result<bool, OvfError> {
        match self.entries.get(name) {
            None => Ok(false),
            Some((algorithm, hex)) if sums.get(*algorithm) == hex => Ok(true),
            Some((algorithm, _)) => Err(OvfError::Manifest(format!(
                "{name} doesn't match its {} checksum: it is damaged or was changed",
                algorithm.name()
            ))),
        }
    }

    /// The strongest hash the manifest uses.
    pub fn strongest(&self) -> Option<Algorithm> {
        self.entries.values().map(|(a, _)| *a).max()
    }
}

/// Every hash a manifest may ask for, computed together while a file is read once.
pub struct Hashes {
    sha1: digest::Context,
    sha256: digest::Context,
    sha512: digest::Context,
}

impl Default for Hashes {
    fn default() -> Self {
        Self {
            sha1: digest::Context::new(&digest::SHA1_FOR_LEGACY_USE_ONLY),
            sha256: digest::Context::new(&digest::SHA256),
            sha512: digest::Context::new(&digest::SHA512),
        }
    }
}

impl Hashes {
    pub fn update(&mut self, bytes: &[u8]) {
        self.sha1.update(bytes);
        self.sha256.update(bytes);
        self.sha512.update(bytes);
    }

    pub fn finish(self) -> Sums {
        Sums {
            sha1: hex(self.sha1.finish().as_ref()),
            sha256: hex(self.sha256.finish().as_ref()),
            sha512: hex(self.sha512.finish().as_ref()),
        }
    }

    /// The hashes of `bytes`.
    pub fn of(bytes: &[u8]) -> Sums {
        let mut hashes = Self::default();
        hashes.update(bytes);
        hashes.finish()
    }
}

/// A file's hashes, lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sums {
    pub sha1: String,
    pub sha256: String,
    pub sha512: String,
}

impl Sums {
    pub fn get(&self, algorithm: Algorithm) -> &str {
        match algorithm {
            Algorithm::Sha1 => &self.sha1,
            Algorithm::Sha256 => &self.sha256,
            Algorithm::Sha512 => &self.sha512,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn entries_are_read_in_each_writer_s_form() {
        let sums = Hashes::of(b"abc");
        assert_eq!(sums.sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sums.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let text = format!(
            "SHA256(vm.ovf)= {}\nSHA1(vm-disk1.vmdk)={}\r\n\nsha512 (Name With (Brackets).vmdk) = {}\n",
            sums.sha256,
            sums.sha1.to_uppercase(),
            sums.sha512
        );
        let manifest = Manifest::parse(&text).unwrap();
        assert_eq!(manifest.entries.len(), 3);
        assert!(manifest.check("vm.ovf", &sums).unwrap());
        assert!(manifest.check("vm-disk1.vmdk", &sums).unwrap());
        assert!(manifest.check("Name With (Brackets).vmdk", &sums).unwrap());
        assert!(!manifest.check("other.vmdk", &sums).unwrap());
        assert_eq!(manifest.strongest(), Some(Algorithm::Sha512));
        let other = Hashes::of(b"abd");
        let err = manifest.check("vm.ovf", &other).unwrap_err().to_string();
        assert!(err.contains("doesn't match its SHA-256 checksum"), "{err}");
    }

    #[test]
    fn bad_manifests_are_refused() {
        let hash = "0".repeat(64);
        for text in [
            format!("MD5(vm.ovf)= {}", "0".repeat(32)),
            "SHA256(vm.ovf)= 1234".to_owned(),
            format!("SHA256(vm.ovf)= {}", "g".repeat(64)),
            format!("SHA256(../vm.ovf)= {hash}"),
            format!("SHA256(vm.ovf)= {hash}\nSHA256(vm.ovf)= {hash}"),
            "just words".to_owned(),
            format!("SHA256 vm.ovf= {hash}"),
        ] {
            assert!(Manifest::parse(&text).is_err(), "{text}");
        }
        assert!(Manifest::parse("").unwrap().entries.is_empty());
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1500))]

        // M9.6: any text, and lines shaped like entries with hostile names and sums.
        #[test]
        fn any_manifest_is_read_or_refused(
            text in "\\PC{0,300}",
            lines in proptest::collection::vec(
                ("(SHA1|SHA256|SHA512|sha256|MD5|)", "[ -~]{0,20}", "[0-9a-fA-F ]{0,130}"), 0..6),
        ) {
            let _ = Manifest::parse(&text);
            let shaped: String = lines
                .iter()
                .map(|(kind, name, sum)| format!("{kind}({name})= {sum}\n"))
                .collect();
            if let Ok(manifest) = Manifest::parse(&shaped) {
                let sums = Hashes::of(b"x");
                for (_, name, _) in &lines {
                    let _ = manifest.check(name, &sums);
                }
                let _ = manifest.strongest();
            }
        }
    }
}
