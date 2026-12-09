//! Ed25519 SSH keys in OpenSSH's own formats: the private key file (OpenSSH's own
//! PEM-like armour, unencrypted) and the public key line (`ssh-ed25519 AAAA… comment`).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::SigningKey;
use zeroize::Zeroizing;

use crate::SeedError;

const KEY_TYPE: &[u8] = b"ssh-ed25519";
const MAGIC: &[u8] = b"openssh-key-v1\0";
// Built from parts so secret scanners don't take the source for a key.
const BEGIN: &str = concat!("-----BEGIN OPENSSH PRIVATE", " KEY-----");
const END: &str = concat!("-----END OPENSSH PRIVATE", " KEY-----");
/// The longest private key text read back.
const MAX_PRIVATE: usize = 4096;

/// A key pair: the private key file's text and the public key line.
pub struct KeyPair {
    pub private: Zeroizing<String>,
    pub public: String,
}

impl std::fmt::Debug for KeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyPair")
            .field("public", &self.public)
            .finish_non_exhaustive()
    }
}

fn string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(0).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn public_blob(public: &[u8; 32]) -> Vec<u8> {
    let mut blob = Vec::new();
    string(&mut blob, KEY_TYPE);
    string(&mut blob, public);
    blob
}

fn public_line(public: &[u8; 32], comment: &str) -> String {
    format!(
        "ssh-ed25519 {} {comment}",
        STANDARD.encode(public_blob(public))
    )
}

/// Whether `comment` is safe in a key line and in YAML: letters, digits, `@._-`.
fn valid_comment(comment: &str) -> bool {
    !comment.is_empty()
        && comment.len() <= 64
        && comment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b'-'))
}

/// A new Ed25519 key pair with `comment` (letters, digits, `@._-`).
pub fn generate(comment: &str) -> Result<KeyPair, SeedError> {
    if !valid_comment(comment) {
        return Err(SeedError::Invalid("the key comment"));
    }
    let mut secret = Zeroizing::new([0_u8; 32]);
    getrandom::fill(secret.as_mut()).map_err(|e| SeedError::Random(e.to_string()))?;
    let signing = SigningKey::from_bytes(&secret);
    let public = signing.verifying_key().to_bytes();

    let mut check = [0_u8; 4];
    getrandom::fill(&mut check).map_err(|e| SeedError::Random(e.to_string()))?;
    let mut private_section = Zeroizing::new(Vec::new());
    private_section.extend_from_slice(&check);
    private_section.extend_from_slice(&check);
    string(&mut private_section, KEY_TYPE);
    string(&mut private_section, &public);
    let mut both = Zeroizing::new(Vec::with_capacity(64));
    both.extend_from_slice(secret.as_ref());
    both.extend_from_slice(&public);
    string(&mut private_section, &both);
    string(&mut private_section, comment.as_bytes());
    let mut pad = 1_u8;
    while private_section.len() % 8 != 0 {
        private_section.push(pad);
        pad = pad.wrapping_add(1);
    }

    let mut file = Zeroizing::new(Vec::new());
    file.extend_from_slice(MAGIC);
    string(&mut file, b"none");
    string(&mut file, b"none");
    string(&mut file, b"");
    file.extend_from_slice(&1_u32.to_be_bytes());
    string(&mut file, &public_blob(&public));
    string(&mut file, &private_section);

    let encoded = Zeroizing::new(STANDARD.encode(file.as_slice()));
    let mut private = Zeroizing::new(String::new());
    private.push_str(BEGIN);
    private.push('\n');
    for chunk in encoded.as_bytes().chunks(70) {
        private.push_str(&String::from_utf8_lossy(chunk));
        private.push('\n');
    }
    private.push_str(END);
    private.push('\n');
    Ok(KeyPair {
        private,
        public: public_line(&public, comment),
    })
}

/// Reads a length-prefixed string at the front of `bytes`.
fn take<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = usize::try_from(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?)).ok()?;
    let value = bytes.get(4..4_usize.checked_add(length)?)?;
    *bytes = bytes.get(4 + length..)?;
    Some(value)
}

/// The public key line of an unencrypted Ed25519 private key file written by
/// [`generate`] (or `ssh-keygen -t ed25519 -N ''`), with `comment`.
pub fn public_of(private: &str, comment: &str) -> Result<String, SeedError> {
    let bad = SeedError::Invalid("the private key");
    if private.len() > MAX_PRIVATE {
        return Err(bad);
    }
    let body: String = private
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != BEGIN)
        .skip(1)
        .take_while(|line| *line != END)
        .collect();
    let file = Zeroizing::new(
        STANDARD
            .decode(body)
            .map_err(|_| SeedError::Invalid("the private key"))?,
    );
    let mut rest = file
        .strip_prefix(MAGIC)
        .ok_or(SeedError::Invalid("the private key"))?;
    let cipher = take(&mut rest).ok_or(SeedError::Invalid("the private key"))?;
    if cipher != b"none" {
        return Err(SeedError::Invalid("the private key is encrypted"));
    }
    let _kdf = take(&mut rest).ok_or(SeedError::Invalid("the private key"))?;
    let _options = take(&mut rest).ok_or(SeedError::Invalid("the private key"))?;
    let count = rest.get(..4).ok_or(SeedError::Invalid("the private key"))?;
    if count != [0, 0, 0, 1] {
        return Err(SeedError::Invalid("the private key"));
    }
    rest = rest.get(4..).ok_or(SeedError::Invalid("the private key"))?;
    let mut blob = take(&mut rest).ok_or(SeedError::Invalid("the private key"))?;
    if take(&mut blob) != Some(KEY_TYPE) {
        return Err(SeedError::Invalid("not an Ed25519 key"));
    }
    let public: [u8; 32] = take(&mut blob)
        .and_then(|key| key.try_into().ok())
        .ok_or(SeedError::Invalid("the private key"))?;
    if !valid_comment(comment) {
        return Err(SeedError::Invalid("the key comment"));
    }
    Ok(public_line(&public, comment))
}

/// Whether `line` is an Ed25519 public key line safe to put in a seed: the key type,
/// valid base64 of a 51-byte key blob, and an optional comment of letters, digits and
/// `@._-`.
pub fn valid_public(line: &str) -> bool {
    let mut parts = line.split(' ');
    let (Some(kind), Some(key)) = (parts.next(), parts.next()) else {
        return false;
    };
    let comment_ok = match (parts.next(), parts.next()) {
        (None, None) => true,
        (Some(comment), None) => valid_comment(comment),
        _ => false,
    };
    kind == "ssh-ed25519"
        && comment_ok
        && STANDARD
            .decode(key)
            .is_ok_and(|blob| blob.len() == 51 && blob.starts_with(&[0, 0, 0, 11]))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn keys_read_back_and_are_valid() {
        let pair = generate("me@host").unwrap();
        assert!(pair.private.starts_with(BEGIN));
        assert!(valid_public(&pair.public), "{}", pair.public);
        assert_eq!(public_of(&pair.private, "me@host").unwrap(), pair.public);
        assert_ne!(
            generate("me").unwrap().public,
            generate("me").unwrap().public
        );
        assert!(
            format!("{pair:?}").contains("ssh-ed25519") && !format!("{pair:?}").contains("PRIVATE")
        );
    }

    #[test]
    fn bad_input_is_refused() {
        for comment in ["", "a b", "a\nb", "x: y"] {
            assert!(generate(comment).is_err(), "{comment:?}");
        }
        for line in [
            "",
            "ssh-rsa AAAA",
            "ssh-ed25519 !!!",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5 a b",
        ] {
            assert!(!valid_public(line), "{line}");
        }
        assert!(public_of("not a key", "x").is_err());
        assert!(public_of(&format!("{BEGIN}\nAAAA\n{END}\n"), "x").is_err());
    }

    /// `ssh-keygen`, when installed, reads the private key and derives the same public
    /// key.
    #[test]
    fn ssh_keygen_reads_it() {
        let pair = generate("vmcraft").unwrap();
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("key");
        std::fs::write(&path, pair.private.as_bytes()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let Ok(output) = std::process::Command::new("ssh-keygen")
            .arg("-y")
            .arg("-f")
            .arg(&path)
            .output()
        else {
            return;
        };
        let derived = String::from_utf8_lossy(&output.stdout);
        let key = pair.public.rsplit_once(' ').unwrap().0;
        assert!(derived.starts_with(key), "{derived} vs {key}");
    }
}
