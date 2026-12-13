//! SHA-512 crypt (`$6$`), the password hash Linux's `/etc/shadow` and cloud-init's
//! `passwd` take, written here from Ulrich Drepper's published description ("Unix crypt
//! using SHA-256 and SHA-512", which he placed in the public domain).
//!
//! Only the default 5000 rounds are made. The password never leaves the host: the seed
//! carries this hash, from which a random 20-character password can't be recovered.

use sha2::{Digest, Sha512};
use zeroize::Zeroizing;

use crate::SeedError;

/// The characters of crypt's own base64, in order.
const ITOA64: &[u8; 64] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
/// The longest salt used; longer ones are cut, as crypt does.
const MAX_SALT: usize = 16;
const ROUNDS: usize = 5000;

/// `password` hashed with `salt` (at most 16 characters of crypt's base64 alphabet are
/// used): `$6$<salt>$<hash>`.
pub fn sha512_crypt(password: &[u8], salt: &str) -> String {
    let salt = salt
        .get(..salt.len().min(MAX_SALT))
        .unwrap_or(salt)
        .as_bytes();
    let digest = |parts: &[&[u8]]| -> Zeroizing<[u8; 64]> {
        let mut hash = Sha512::new();
        for part in parts {
            hash.update(part);
        }
        Zeroizing::new(hash.finalize().into())
    };

    let b = digest(&[password, salt, password]);
    let mut a = Sha512::new();
    a.update(password);
    a.update(salt);
    a.update(repeated(&b[..], password.len()).as_slice());
    let mut length = password.len();
    while length > 0 {
        if length & 1 == 1 {
            a.update(&b[..]);
        } else {
            a.update(password);
        }
        length >>= 1;
    }
    let a: Zeroizing<[u8; 64]> = Zeroizing::new(a.finalize().into());

    let mut dp = Sha512::new();
    for _ in 0..password.len() {
        dp.update(password);
    }
    let dp: Zeroizing<[u8; 64]> = Zeroizing::new(dp.finalize().into());
    let p = repeated(&dp[..], password.len());

    let mut ds = Sha512::new();
    for _ in 0..16 + usize::from(a.first().copied().unwrap_or(0)) {
        ds.update(salt);
    }
    let ds: [u8; 64] = ds.finalize().into();
    let s = repeated(&ds, salt.len());

    let mut c = a;
    for round in 0..ROUNDS {
        let mut next = Sha512::new();
        if round % 2 == 1 {
            next.update(p.as_slice());
        } else {
            next.update(&c[..]);
        }
        if round % 3 != 0 {
            next.update(s.as_slice());
        }
        if round % 7 != 0 {
            next.update(p.as_slice());
        }
        if round % 2 == 1 {
            next.update(&c[..]);
        } else {
            next.update(p.as_slice());
        }
        c = Zeroizing::new(next.finalize().into());
    }

    let mut out = format!("$6${}$", String::from_utf8_lossy(salt));
    for [x, y, z] in ORDER {
        let pick = |at: usize| c.get(at).copied().unwrap_or(0);
        push64(&mut out, pick(x), pick(y), pick(z), 4);
    }
    push64(&mut out, 0, 0, c.last().copied().unwrap_or(0), 2);
    out
}

/// A hash of `password` with a new random salt.
pub fn hash_password(password: &str) -> Result<String, SeedError> {
    let mut random = [0u8; MAX_SALT];
    getrandom::fill(&mut random).map_err(|e| SeedError::Random(e.to_string()))?;
    let salt: String = random.iter().map(|&b| letter(u32::from(b))).collect();
    Ok(sha512_crypt(password.as_bytes(), &salt))
}

/// Whether `text` looks like a hash [`sha512_crypt`] makes: nothing that needs quoting
/// in YAML or splits a shadow line.
pub fn is_hash(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("$6$") else {
        return false;
    };
    let Some((salt, hash)) = rest.split_once('$') else {
        return false;
    };
    (1..=MAX_SALT).contains(&salt.len())
        && hash.len() == 86
        && salt
            .bytes()
            .chain(hash.bytes())
            .all(|b| ITOA64.contains(&b))
}

/// The base64 character of the low six bits of `bits`.
fn letter(bits: u32) -> char {
    char::from(ITOA64.get((bits & 63) as usize).copied().unwrap_or(b'.'))
}

/// `bytes` repeated to `length` bytes.
fn repeated(bytes: &[u8], length: usize) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(bytes.iter().copied().cycle().take(length).collect())
}

/// Appends `n` characters of the 24 bits `x y z`, lowest first.
fn push64(out: &mut String, x: u8, y: u8, z: u8, n: usize) {
    let mut bits = (u32::from(x) << 16) | (u32::from(y) << 8) | u32::from(z);
    for _ in 0..n {
        out.push(letter(bits));
        bits >>= 6;
    }
}

/// The order SHA-512 crypt reads the final digest's bytes in, three at a time.
const ORDER: [[usize; 3]; 21] = [
    [0, 21, 42],
    [22, 43, 1],
    [44, 2, 23],
    [3, 24, 45],
    [25, 46, 4],
    [47, 5, 26],
    [6, 27, 48],
    [28, 49, 7],
    [50, 8, 29],
    [9, 30, 51],
    [31, 52, 10],
    [53, 11, 32],
    [12, 33, 54],
    [34, 55, 13],
    [56, 14, 35],
    [15, 36, 57],
    [37, 58, 16],
    [59, 17, 38],
    [18, 39, 60],
    [40, 61, 19],
    [62, 20, 41],
];

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// From the published description, and checked against `openssl passwd -6`.
    #[test]
    fn matches_the_published_examples() {
        assert_eq!(
            sha512_crypt(b"Hello world!", "saltstring"),
            "$6$saltstring$svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1"
        );
        assert_eq!(
            sha512_crypt(
                b"a very much longer text to encrypt.  This one even stretches over morethan one line.",
                "saltstring"
            ),
            "$6$saltstring$53QDttM5XFD.Uhcc3Efy7XV.zrHuvtZBT.o/f2SKV3xQtXyOrfywMwP0f2HpBrNF2SZtZsbhq.f.OV.UeVZz0."
        );
        // A salt past 16 characters is cut.
        assert_eq!(
            sha512_crypt(b"pass", "toolongsaltstringXYZ"),
            "$6$toolongsaltstrin$CiCyebR8NAFZNNbMGb.g1wYY/QBQAUMe8epinH7JVLsYzQa3bfVa7hY6H1yr7T.mBFRHjCLq3Nr48Qx0G6J5g."
        );
    }

    #[test]
    fn new_hashes_have_a_random_salt_and_the_right_shape() {
        let one = hash_password("Correct-Horse-7").unwrap();
        let two = hash_password("Correct-Horse-7").unwrap();
        assert_ne!(one, two);
        assert!(is_hash(&one), "{one}");
        let salt = one.split('$').nth(2).unwrap();
        assert_eq!(sha512_crypt(b"Correct-Horse-7", salt), one);
        for bad in [
            "",
            "$5$salt$abc",
            "$6$salt",
            "$6$$x",
            "$6$sa:lt$aaaa",
            "$6$salt$short",
            &format!("$6$salt${}\n", "a".repeat(85)),
        ] {
            assert!(!is_hash(bad), "{bad:?}");
        }
    }
}
