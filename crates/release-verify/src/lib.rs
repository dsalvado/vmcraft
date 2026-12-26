//! Checks release downloads against the release's signed checksums.
//!
//! Each release publishes two files next to its downloads:
//!
//! - `SHA256SUMS`: one line per download, in `sha256sum` format (64 hex digits, two
//!   spaces or a space and `*`, then the file name). craft-launcher reads this file to
//!   install and update vmcraft.
//! - `SHA256SUMS.sig`: an Ed25519 signature (64 raw bytes) over the exact bytes of
//!   `SHA256SUMS`, made with the maintainers' private release key by
//!   `packaging/sign-release.sh`.
//!
//! A download is trusted only when the signature matches [`RELEASE_PUBLIC_KEY`] and the
//! file's SHA-256 matches its line. vmcraft never downloads or installs anything itself;
//! this crate only checks files someone already has.
//!
//! Both files come from outside, so they are treated as hostile: the signature is
//! checked before `SHA256SUMS` is parsed, the size is capped, and file names that could
//! point outside a folder are refused.

use std::io::{ErrorKind, Read};

use base64::Engine as _;
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

/// The public half of the release signing key, base64-encoded (32 raw bytes).
///
/// `packaging/new-signing-key.sh` prints it, and `packaging/release-key.pub` holds the
/// same key as PEM (a test checks they match). If it is ever emptied, [`release_key`]
/// reports [`VerifyError::NoReleaseKey`] and nothing is trusted.
pub const RELEASE_PUBLIC_KEY: &str = "QWV4x3P/ZOb9hWn67V85LVpRB2Lwwx4D5khWwTWNvEo=";

/// The largest `SHA256SUMS` accepted. A real one is a few hundred bytes.
pub const MAX_SUMS_LEN: usize = 64 * 1024;

/// The longest file name accepted in `SHA256SUMS`, in bytes.
const MAX_NAME_LEN: usize = 255;

/// Why a check failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    #[error("this build has no release key, so it can't check release signatures")]
    NoReleaseKey,
    #[error("the release key is not a valid Ed25519 public key")]
    BadKey,
    #[error("the signature must be exactly 64 bytes, but it is {0}")]
    BadSignatureLength(usize),
    #[error("the signature does not match: SHA256SUMS was changed, or signed with another key")]
    SignatureMismatch,
    #[error("SHA256SUMS is larger than {MAX_SUMS_LEN} bytes")]
    SumsTooLarge,
    #[error("SHA256SUMS lists no files")]
    SumsEmpty,
    #[error("line {line} of SHA256SUMS is not in sha256sum format")]
    BadSumsLine { line: usize },
    #[error("line {line} of SHA256SUMS has a file name that isn't a plain file name")]
    BadFileName { line: usize },
    #[error("SHA256SUMS lists {name} more than once")]
    DuplicateName { name: String },
    #[error("{name} is not listed in SHA256SUMS")]
    NotListed { name: String },
    #[error("{name} does not match SHA256SUMS (expected {expected}, got {actual})")]
    Mismatch {
        name: String,
        expected: String,
        actual: String,
    },
    #[error("could not read {name}: {message}")]
    Read { name: String, message: String },
}

/// One line of `SHA256SUMS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub sha256: [u8; 32],
}

/// The contents of a `SHA256SUMS` whose signature has been checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sums {
    entries: Vec<Entry>,
}

/// The release key built into this build.
pub fn release_key() -> Result<VerifyingKey, VerifyError> {
    if RELEASE_PUBLIC_KEY.is_empty() {
        return Err(VerifyError::NoReleaseKey);
    }
    parse_public_key(RELEASE_PUBLIC_KEY)
}

/// Reads a base64-encoded Ed25519 public key (32 raw bytes).
pub fn parse_public_key(base64_key: &str) -> Result<VerifyingKey, VerifyError> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_key.trim())
        .map_err(|_| VerifyError::BadKey)?;
    let bytes: [u8; 32] = bytes.try_into().map_err(|_| VerifyError::BadKey)?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| VerifyError::BadKey)
}

/// Checks `signature` over the exact bytes of `sums` with `key`, and only then reads
/// `sums`.
pub fn verify_sums(sums: &[u8], signature: &[u8], key: &VerifyingKey) -> Result<Sums, VerifyError> {
    if sums.len() > MAX_SUMS_LEN {
        return Err(VerifyError::SumsTooLarge);
    }
    let signature: [u8; 64] = signature
        .try_into()
        .map_err(|_| VerifyError::BadSignatureLength(signature.len()))?;
    key.verify_strict(sums, &Signature::from_bytes(&signature))
        .map_err(|_| VerifyError::SignatureMismatch)?;
    Sums::parse(sums)
}

impl Sums {
    fn parse(bytes: &[u8]) -> Result<Self, VerifyError> {
        let text = std::str::from_utf8(bytes).map_err(|e| VerifyError::BadSumsLine {
            line: line_of(bytes, e.valid_up_to()),
        })?;
        let mut entries: Vec<Entry> = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            if line.is_empty() {
                continue;
            }
            let bad_line = VerifyError::BadSumsLine { line: number };
            let (hash, rest) = line.split_at_checked(64).ok_or(bad_line.clone())?;
            let sha256 = decode_hex(hash).ok_or(bad_line.clone())?;
            let name = rest
                .strip_prefix("  ")
                .or_else(|| rest.strip_prefix(" *"))
                .ok_or(bad_line)?;
            if !is_plain_file_name(name) {
                return Err(VerifyError::BadFileName { line: number });
            }
            if entries.iter().any(|e| e.name == name) {
                return Err(VerifyError::DuplicateName {
                    name: name.to_owned(),
                });
            }
            entries.push(Entry {
                name: name.to_owned(),
                sha256,
            });
        }
        if entries.is_empty() {
            return Err(VerifyError::SumsEmpty);
        }
        Ok(Self { entries })
    }

    /// Every file listed, in file order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The line for `name`, if it is listed.
    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// Checks that the bytes read from `reader` are the file listed as `name`.
    pub fn check(&self, name: &str, reader: impl Read) -> Result<(), VerifyError> {
        let entry = self.get(name).ok_or_else(|| VerifyError::NotListed {
            name: name.to_owned(),
        })?;
        let actual = sha256_of(reader).map_err(|e| VerifyError::Read {
            name: name.to_owned(),
            message: e.to_string(),
        })?;
        if actual != entry.sha256 {
            return Err(VerifyError::Mismatch {
                name: name.to_owned(),
                expected: to_hex(&entry.sha256),
                actual: to_hex(&actual),
            });
        }
        Ok(())
    }
}

/// The SHA-256 of everything `reader` yields.
pub fn sha256_of(mut reader: impl Read) -> std::io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(buffer.get(..read).unwrap_or_default());
    }
    Ok(hasher.finalize().into())
}

/// Lowercase hex, as `sha256sum` prints it.
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0_u8; 32];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (byte, &[high, low]) in out.iter_mut().zip(pairs) {
        *byte = (nibble(high)? << 4) | nibble(low)?;
    }
    Some(out)
}

fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// A name that stays inside the folder it is joined to: no separators, no `.` or `..`,
/// no control characters.
fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
}

/// The 1-based line holding byte `offset`.
fn line_of(bytes: &[u8], offset: usize) -> usize {
    bytes
        .get(..offset)
        .unwrap_or_default()
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    const HELLO: &[u8] = b"hello vmcraft\n";

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    fn sums_for(name: &str, contents: &[u8]) -> Vec<u8> {
        format!("{}  {name}\n", to_hex(&sha256_of(contents).unwrap())).into_bytes()
    }

    fn signed(sums: &[u8]) -> Vec<u8> {
        key().sign(sums).to_bytes().to_vec()
    }

    #[test]
    fn a_correctly_signed_file_is_accepted() {
        let sums = sums_for("vmcraft-0.1.0-x86_64.AppImage", HELLO);
        let read = verify_sums(&sums, &signed(&sums), &key().verifying_key()).unwrap();
        read.check("vmcraft-0.1.0-x86_64.AppImage", HELLO).unwrap();
    }

    #[test]
    fn changed_sums_are_refused() {
        let sums = sums_for("a.AppImage", HELLO);
        let signature = signed(&sums);
        let mut changed = sums.clone();
        changed[0] = if changed[0] == b'0' { b'1' } else { b'0' };
        assert_eq!(
            verify_sums(&changed, &signature, &key().verifying_key()),
            Err(VerifyError::SignatureMismatch)
        );
    }

    #[test]
    fn another_key_is_refused() {
        let sums = sums_for("a.AppImage", HELLO);
        let other = SigningKey::from_bytes(&[9; 32]).verifying_key();
        assert_eq!(
            verify_sums(&sums, &signed(&sums), &other),
            Err(VerifyError::SignatureMismatch)
        );
    }

    #[test]
    fn a_signature_of_the_wrong_size_is_refused() {
        let sums = sums_for("a.AppImage", HELLO);
        assert_eq!(
            verify_sums(&sums, &[0; 63], &key().verifying_key()),
            Err(VerifyError::BadSignatureLength(63))
        );
    }

    #[test]
    fn a_changed_download_is_refused() {
        let sums = sums_for("a.AppImage", HELLO);
        let read = verify_sums(&sums, &signed(&sums), &key().verifying_key()).unwrap();
        assert!(matches!(
            read.check("a.AppImage", &b"hello vmcraft!\n"[..]),
            Err(VerifyError::Mismatch { .. })
        ));
    }

    #[test]
    fn an_unlisted_download_is_refused() {
        let sums = sums_for("a.AppImage", HELLO);
        let read = verify_sums(&sums, &signed(&sums), &key().verifying_key()).unwrap();
        assert_eq!(
            read.check("b.AppImage", HELLO),
            Err(VerifyError::NotListed {
                name: "b.AppImage".into()
            })
        );
    }

    #[test]
    fn binary_mode_lines_and_crlf_are_read() {
        let hash = to_hex(&sha256_of(HELLO).unwrap());
        let sums = Sums::parse(format!("{hash} *a.zip\r\n{hash}  b.msi\r\n").as_bytes()).unwrap();
        let names: Vec<&str> = sums.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a.zip", "b.msi"]);
    }

    #[test]
    fn names_that_leave_the_folder_are_refused() {
        let hash = "0".repeat(64);
        for name in ["../evil", "a/b", "..", ".", "a\\b", "a\u{0}b", ""] {
            let text = format!("{hash}  {name}\n");
            assert!(
                matches!(
                    Sums::parse(text.as_bytes()),
                    Err(VerifyError::BadFileName { line: 1 } | VerifyError::BadSumsLine { .. })
                ),
                "{name:?} was accepted"
            );
        }
    }

    #[test]
    fn malformed_lines_are_refused() {
        let hash = "a".repeat(64);
        for (text, line) in [
            (format!("{}  a\n", "g".repeat(64)), 1),
            (format!("{hash} a\n"), 1),
            (format!("{hash}  a\nshort\n"), 2),
            ("é".repeat(40), 1),
        ] {
            assert_eq!(
                Sums::parse(text.as_bytes()),
                Err(VerifyError::BadSumsLine { line }),
                "{text:?}"
            );
        }
    }

    #[test]
    fn duplicates_and_empty_files_are_refused() {
        let hash = "a".repeat(64);
        assert_eq!(
            Sums::parse(format!("{hash}  a\n{hash}  a\n").as_bytes()),
            Err(VerifyError::DuplicateName { name: "a".into() })
        );
        assert_eq!(Sums::parse(b"\n\n"), Err(VerifyError::SumsEmpty));
    }

    #[test]
    fn invalid_utf8_reports_its_line() {
        assert_eq!(
            Sums::parse(b"x\n\xff\n"),
            Err(VerifyError::BadSumsLine { line: 2 })
        );
    }

    #[test]
    fn oversized_sums_are_refused_before_anything_else() {
        let sums = vec![b'a'; MAX_SUMS_LEN + 1];
        assert_eq!(
            verify_sums(&sums, &[], &key().verifying_key()),
            Err(VerifyError::SumsTooLarge)
        );
    }

    #[test]
    fn public_keys_must_be_32_bytes_of_base64() {
        let good =
            base64::engine::general_purpose::STANDARD.encode(key().verifying_key().as_bytes());
        assert_eq!(parse_public_key(&good).unwrap(), key().verifying_key());
        assert_eq!(parse_public_key("not base64!"), Err(VerifyError::BadKey));
        assert_eq!(parse_public_key("AAAA"), Err(VerifyError::BadKey));
    }

    #[test]
    fn the_built_in_key_is_valid() {
        assert!(release_key().is_ok());
    }

    #[test]
    fn the_built_in_key_matches_the_published_one() {
        // packaging/release-key.pub is PEM: base64 of a 44-byte DER encoding whose
        // last 32 bytes are the raw key.
        let pem = include_str!("../../../packaging/release-key.pub");
        let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(body)
            .unwrap();
        assert_eq!(der.len(), 44);
        let published = base64::engine::general_purpose::STANDARD.encode(&der[12..]);
        assert_eq!(published, RELEASE_PUBLIC_KEY);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1000))]

        // M9.6: any key text, sums and signature bytes are refused or read, never a
        // panic; sums changed after signing never verify.
        #[test]
        fn any_inputs_are_refused_or_read(
            text in "\\PC{0,80}",
            sums in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..300),
            signature in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..100),
        ) {
            let _ = parse_public_key(&text);
            let public = key().verifying_key();
            proptest::prop_assert!(verify_sums(&sums, &signature, &public).is_err());
        }

        #[test]
        fn changed_sums_never_verify(
            at in proptest::prelude::any::<proptest::sample::Index>(),
            value in proptest::prelude::any::<u8>(),
        ) {
            let sums = sums_for("vmcraft.AppImage", HELLO);
            let signature = key().sign(&sums).to_bytes();
            let mut changed = sums.clone();
            let at = at.index(changed.len());
            proptest::prop_assume!(changed[at] != value);
            changed[at] = value;
            proptest::prop_assert!(verify_sums(&changed, &signature, &key().verifying_key()).is_err());
        }
    }
}
