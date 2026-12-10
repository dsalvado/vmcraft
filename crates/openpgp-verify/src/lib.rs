//! Checks OpenPGP signatures against keys the caller pins: just enough of OpenPGP
//! (RFC 4880, RFC 9580) to verify an OS publisher's signature over its checksum file.
//!
//! - Keys: version 4 RSA primary keys, read from an armoured or binary key block. Only
//!   primary keys are used; subkeys, user IDs and self-signatures are skipped, since
//!   the key is trusted because it was pinned, not because of what it says about itself.
//! - Signatures: version 3 and 4, RSA (PKCS#1 v1.5) with SHA-256, SHA-384 or SHA-512,
//!   over binary data or canonical text; detached, or clear-signed (whose signed text is
//!   returned, so the caller uses only what was signed). SHA-1, MD5 and other old
//!   algorithms are refused, as are signatures that expired, are dated in the future, or
//!   carry a critical subpacket this reader doesn't know.
//!
//! Everything read is treated as hostile: sizes are bounded, every length is checked,
//! and nothing panics. The RSA arithmetic is ring's.

use base64::Engine as _;
use ring::signature::{self, RsaParameters, RsaPublicKeyComponents};

/// The largest signature or key input read.
pub const MAX_INPUT: usize = 1 << 20;
/// How far in the future a signature may be dated (clocks differ).
const CLOCK_SKEW: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("it isn't valid OpenPGP data: {0}")]
    Malformed(&'static str),
    #[error("it is larger than {} KiB", MAX_INPUT >> 10)]
    TooLarge,
    #[error("no version 4 RSA key was found in the key")]
    NoKey,
    #[error("no signature was found")]
    NoSignature,
    #[error("it isn't signed by the expected key: {0}")]
    NotVerified(String),
}

/// A public key: a version 4 RSA primary key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    n: Vec<u8>,
    e: Vec<u8>,
    fingerprint: [u8; 20],
}

impl PublicKey {
    /// The fingerprint, upper-case hex, as publishers print it (without spaces).
    pub fn fingerprint(&self) -> String {
        hex(&self.fingerprint)
    }

    /// The key's size in bits.
    pub fn bits(&self) -> usize {
        self.n
            .first()
            .map_or(0, |top| self.n.len() * 8 - top.leading_zeros() as usize)
    }
}

/// A signature that checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    /// The fingerprint of the key that made it.
    pub fingerprint: String,
    /// When it was made, in seconds since 1970.
    pub created: u64,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// Reads the primary keys in an armoured (`PUBLIC KEY BLOCK`) or binary key.
pub fn read_keys(key: &[u8]) -> Result<Vec<PublicKey>, Error> {
    let bytes = binary(key, "PUBLIC KEY BLOCK")?;
    let mut keys = Vec::new();
    for packet in Packets::new(&bytes) {
        let (tag, body) = packet?;
        if tag == 6
            && let Some(key) = public_key(body)?
        {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        return Err(Error::NoKey);
    }
    Ok(keys)
}

/// Checks a detached signature (armoured or binary) over `data`, made by one of `keys`,
/// at `now` (seconds since 1970).
pub fn verify_detached(
    data: &[u8],
    signature: &[u8],
    keys: &[PublicKey],
    now: u64,
) -> Result<Verified, Error> {
    if data.len() > MAX_INPUT {
        return Err(Error::TooLarge);
    }
    let bytes = binary(signature, "SIGNATURE")?;
    verify_packets(&bytes, keys, now, |class| match class {
        0x00 => Some(data.to_vec()),
        0x01 => Some(canonical_text(data)),
        _ => None,
    })
}

/// Checks a clear-signed message, made by one of `keys` at `now`; returns the text that
/// was signed (dash-escaping undone, lines ending in `\n`), which is all the caller may
/// trust: anything outside it was not signed.
pub fn verify_cleartext(
    message: &[u8],
    keys: &[PublicKey],
    now: u64,
) -> Result<(String, Verified), Error> {
    if message.len() > MAX_INPUT {
        return Err(Error::TooLarge);
    }
    let text = std::str::from_utf8(message).map_err(|_| Error::Malformed("not UTF-8 text"))?;
    let mut lines = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    if !lines
        .by_ref()
        .any(|line| line.trim_end() == "-----BEGIN PGP SIGNED MESSAGE-----")
    {
        return Err(Error::Malformed("no clear-signed message"));
    }
    // Armour headers (Hash: ...), then a blank line.
    for line in lines.by_ref() {
        if line.trim().is_empty() {
            break;
        }
        if !line.contains(": ") {
            return Err(Error::Malformed("a bad header in the clear-signed message"));
        }
    }
    let mut signed = Vec::new();
    let mut rest = None;
    for line in lines.by_ref() {
        if line.trim_end() == "-----BEGIN PGP SIGNATURE-----" {
            rest = Some(line);
            break;
        }
        let line = match line.strip_prefix("- ") {
            Some(unescaped) => unescaped,
            None if line.starts_with('-') => {
                return Err(Error::Malformed(
                    "an unescaped dash line in the signed text",
                ));
            }
            None => line,
        };
        signed.push(line.trim_end_matches([' ', '\t']));
    }
    let Some(first) = rest else {
        return Err(Error::Malformed("no signature after the signed text"));
    };
    let block: Vec<&str> = std::iter::once(first).chain(lines).collect();
    let bytes = dearmor(&block.join("\n"), "SIGNATURE")?;
    // The signed text: its lines joined with CRLF, without the last line's ending.
    let hashed = signed.join("\r\n").into_bytes();
    let verified = verify_packets(&bytes, keys, now, |class| match class {
        0x00 | 0x01 => Some(hashed.clone()),
        _ => None,
    })?;
    let mut text = signed.join("\n");
    text.push('\n');
    Ok((text, verified))
}

/// Line endings made CRLF, as text signatures hash them.
fn canonical_text(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 32);
    let mut previous = 0u8;
    for &byte in data {
        if byte == b'\n' && previous != b'\r' {
            out.push(b'\r');
        }
        out.push(byte);
        previous = byte;
    }
    out
}

/// Tries every signature packet in `bytes`; `data` gives what a signature of a class
/// covers (`None`: a class not accepted).
fn verify_packets(
    bytes: &[u8],
    keys: &[PublicKey],
    now: u64,
    data: impl Fn(u8) -> Option<Vec<u8>>,
) -> Result<Verified, Error> {
    let mut why = None;
    for packet in Packets::new(bytes) {
        let (tag, body) = packet?;
        if tag != 2 {
            continue;
        }
        match check_signature(body, keys, now, &data) {
            Ok(verified) => return Ok(verified),
            Err(e) => why = Some(e),
        }
    }
    Err(why.unwrap_or(Error::NoSignature))
}

/// A signature packet, parsed.
struct Signature<'a> {
    class: u8,
    hash: u8,
    created: u64,
    /// What is hashed after the data.
    trailer: Vec<u8>,
    /// The first two bytes of the hash, as the signature states them.
    left16: &'a [u8],
    /// The RSA signature value.
    value: &'a [u8],
}

fn check_signature(
    body: &[u8],
    keys: &[PublicKey],
    now: u64,
    data: &impl Fn(u8) -> Option<Vec<u8>>,
) -> Result<Verified, Error> {
    let signature = parse_signature(body, now)?;
    let (parameters, digest): (&RsaParameters, _) = match signature.hash {
        8 => (
            &signature::RSA_PKCS1_2048_8192_SHA256,
            &ring::digest::SHA256,
        ),
        9 => (
            &signature::RSA_PKCS1_2048_8192_SHA384,
            &ring::digest::SHA384,
        ),
        10 => (
            &signature::RSA_PKCS1_2048_8192_SHA512,
            &ring::digest::SHA512,
        ),
        _ => {
            return Err(Error::NotVerified(format!(
                "its hash algorithm ({}) is too weak or unknown",
                signature.hash
            )));
        }
    };
    let Some(mut message) = data(signature.class) else {
        return Err(Error::NotVerified(format!(
            "it is a signature of type {:#04x}, not over a document",
            signature.class
        )));
    };
    message.extend_from_slice(&signature.trailer);
    // The quick check: a mismatch means the wrong data, before any RSA.
    if ring::digest::digest(digest, &message).as_ref().get(..2) != Some(signature.left16) {
        return Err(Error::NotVerified(
            "the signature doesn't match the data".into(),
        ));
    }
    for key in keys {
        // ring wants the signature as long as the modulus; the MPI drops leading zeros.
        let Some(padding) = key.n.len().checked_sub(signature.value.len()) else {
            continue;
        };
        let mut value = vec![0; padding];
        value.extend_from_slice(signature.value);
        let components = RsaPublicKeyComponents {
            n: &key.n,
            e: &key.e,
        };
        if components.verify(parameters, &message, &value).is_ok() {
            return Ok(Verified {
                fingerprint: key.fingerprint(),
                created: signature.created,
            });
        }
    }
    Err(Error::NotVerified(
        "the signature doesn't match the data with any pinned key".into(),
    ))
}

fn parse_signature(body: &[u8], now: u64) -> Result<Signature<'_>, Error> {
    let mut r = Reader(body);
    match r.byte()? {
        3 => {
            if r.byte()? != 5 {
                return Err(Error::Malformed(
                    "a version 3 signature's hashed length isn't 5",
                ));
            }
            let hashed = r.take(5)?;
            let (class, created) = match hashed {
                [class, a, b, c, d] => (*class, u64::from(u32::from_be_bytes([*a, *b, *c, *d]))),
                _ => return Err(Error::Malformed("a short signature")),
            };
            let _issuer = r.take(8)?;
            let algorithm = r.byte()?;
            let hash = r.byte()?;
            let left16 = r.take(2)?;
            let value = r.mpi()?;
            rsa(algorithm)?;
            not_in_future(created, now)?;
            Ok(Signature {
                class,
                hash,
                created,
                trailer: hashed.to_vec(),
                left16,
                value,
            })
        }
        4 => {
            let class = r.byte()?;
            let algorithm = r.byte()?;
            let hash = r.byte()?;
            let hashed_len = usize::from(r.u16()?);
            let subpackets = r.take(hashed_len)?;
            let unhashed_len = usize::from(r.u16()?);
            let _unhashed = r.take(unhashed_len)?;
            let left16 = r.take(2)?;
            let value = r.mpi()?;
            rsa(algorithm)?;
            let (created, expires) = hashed_subpackets(subpackets)?;
            let created = created.ok_or(Error::Malformed("a signature without its time"))?;
            not_in_future(created, now)?;
            if let Some(lifetime) = expires.filter(|&lifetime| lifetime > 0)
                && created.saturating_add(lifetime) <= now
            {
                return Err(Error::NotVerified("the signature has expired".into()));
            }
            // The hashed part of the packet, then 0x04 0xFF and its length.
            let length = 6 + hashed_len;
            let head = body
                .get(..length)
                .ok_or(Error::Malformed("a short signature"))?;
            let mut trailer = head.to_vec();
            trailer.extend_from_slice(&[4, 0xFF]);
            trailer.extend_from_slice(
                &u32::try_from(length)
                    .map_err(|_| Error::Malformed("a signature too large"))?
                    .to_be_bytes(),
            );
            Ok(Signature {
                class,
                hash,
                created,
                trailer,
                left16,
                value,
            })
        }
        _ => Err(Error::NotVerified(
            "the signature's version isn't 3 or 4".into(),
        )),
    }
}

fn rsa(algorithm: u8) -> Result<(), Error> {
    // 1: RSA; 3: RSA sign-only.
    if matches!(algorithm, 1 | 3) {
        Ok(())
    } else {
        Err(Error::NotVerified(format!(
            "it isn't an RSA signature (algorithm {algorithm})"
        )))
    }
}

fn not_in_future(created: u64, now: u64) -> Result<(), Error> {
    if created > now.saturating_add(CLOCK_SKEW) {
        return Err(Error::NotVerified(
            "the signature is dated in the future".into(),
        ));
    }
    Ok(())
}

/// The creation time and lifetime in a version 4 signature's hashed subpackets.
fn hashed_subpackets(mut bytes: &[u8]) -> Result<(Option<u64>, Option<u64>), Error> {
    let (mut created, mut expires) = (None, None);
    while !bytes.is_empty() {
        let mut r = Reader(bytes);
        let length = match r.byte()? {
            first @ 0..=191 => usize::from(first),
            first @ 192..=254 => ((usize::from(first) - 192) << 8) + usize::from(r.byte()?) + 192,
            255 => usize::try_from(r.u32()?).map_err(|_| Error::Malformed("a huge subpacket"))?,
        };
        let packet = r.take(length)?;
        bytes = r.0;
        let (&kind, data) = packet
            .split_first()
            .ok_or(Error::Malformed("an empty subpacket"))?;
        let critical = kind & 0x80 != 0;
        let time = || -> Result<u64, Error> {
            match data {
                [a, b, c, d] => Ok(u64::from(u32::from_be_bytes([*a, *b, *c, *d]))),
                _ => Err(Error::Malformed("a bad time subpacket")),
            }
        };
        match kind & 0x7F {
            2 => created = Some(time()?),
            3 => expires = Some(time()?),
            // Known, and saying nothing about whether this signature covers the data:
            // exportable, trust, regular expression, revocable, key expiry, preferences,
            // revocation key, issuer, key server, primary user ID, policy URL, key
            // flags, signer's user ID, revocation reason, features, target, issuer
            // fingerprint, intended recipient. A critical notation (20) is refused.
            4..=7 | 9 | 11 | 12 | 16 | 21..=31 | 33..=35 => {}
            _ if critical => {
                return Err(Error::NotVerified(format!(
                    "the signature has a critical subpacket this reader doesn't know ({})",
                    kind & 0x7F
                )));
            }
            _ => {}
        }
    }
    Ok((created, expires))
}

/// A version 4 RSA public key packet; `None` for other versions and algorithms.
fn public_key(body: &[u8]) -> Result<Option<PublicKey>, Error> {
    let mut r = Reader(body);
    if r.byte()? != 4 {
        return Ok(None);
    }
    let _created = r.take(4)?;
    if !matches!(r.byte()?, 1 | 3) {
        return Ok(None);
    }
    let n = r.mpi()?.to_vec();
    let e = r.mpi()?.to_vec();
    // The fingerprint: SHA-1 over 0x99, the two-byte length and the packet body.
    let length = u16::try_from(body.len()).map_err(|_| Error::Malformed("a huge key"))?;
    let mut context = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
    context.update(&[0x99]);
    context.update(&length.to_be_bytes());
    context.update(body);
    let mut fingerprint = [0; 20];
    fingerprint.copy_from_slice(context.finish().as_ref());
    Ok(Some(PublicKey { n, e, fingerprint }))
}

/// Reads bytes off the front of a slice, every read checked.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        if count > self.0.len() {
            return Err(Error::Malformed("it ends too soon"));
        }
        let (head, tail) = self.0.split_at(count);
        self.0 = tail;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8, Error> {
        self.take(1)?
            .first()
            .copied()
            .ok_or(Error::Malformed("it ends too soon"))
    }

    fn u16(&mut self) -> Result<u16, Error> {
        match self.take(2)? {
            [a, b] => Ok(u16::from_be_bytes([*a, *b])),
            _ => Err(Error::Malformed("it ends too soon")),
        }
    }

    fn u32(&mut self) -> Result<u32, Error> {
        match self.take(4)? {
            [a, b, c, d] => Ok(u32::from_be_bytes([*a, *b, *c, *d])),
            _ => Err(Error::Malformed("it ends too soon")),
        }
    }

    /// A multiprecision integer, without its leading zero bytes.
    fn mpi(&mut self) -> Result<&'a [u8], Error> {
        let bits = usize::from(self.u16()?);
        let bytes = self.take(bits.div_ceil(8))?;
        let zeros = bytes.iter().take_while(|&&b| b == 0).count();
        Ok(bytes.get(zeros..).unwrap_or_default())
    }
}

/// The packets in a binary OpenPGP message: each one's tag and body.
struct Packets<'a> {
    rest: &'a [u8],
    failed: bool,
}

impl<'a> Packets<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            rest: bytes,
            failed: false,
        }
    }

    fn next_packet(&mut self) -> Result<(u8, &'a [u8]), Error> {
        let mut r = Reader(self.rest);
        let header = r.byte()?;
        if header & 0x80 == 0 {
            return Err(Error::Malformed("a packet header without its top bit"));
        }
        let (tag, length) = if header & 0x40 != 0 {
            let length = match r.byte()? {
                first @ 0..=191 => usize::from(first),
                first @ 192..=223 => {
                    ((usize::from(first) - 192) << 8) + usize::from(r.byte()?) + 192
                }
                255 => usize::try_from(r.u32()?).map_err(|_| Error::Malformed("a huge packet"))?,
                _ => return Err(Error::Malformed("a packet in parts")),
            };
            (header & 0x3F, length)
        } else {
            let length = match header & 3 {
                0 => usize::from(r.byte()?),
                1 => usize::from(r.u16()?),
                2 => usize::try_from(r.u32()?).map_err(|_| Error::Malformed("a huge packet"))?,
                _ => return Err(Error::Malformed("a packet of no stated length")),
            };
            ((header >> 2) & 0x0F, length)
        };
        let body = r.take(length)?;
        self.rest = r.0;
        Ok((tag, body))
    }
}

impl<'a> Iterator for Packets<'a> {
    type Item = Result<(u8, &'a [u8]), Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.rest.is_empty() {
            return None;
        }
        let packet = self.next_packet();
        self.failed = packet.is_err();
        Some(packet)
    }
}

/// The binary form of `input`: dearmoured when it is armour of `kind`, else as it is.
fn binary(input: &[u8], kind: &str) -> Result<Vec<u8>, Error> {
    if input.len() > MAX_INPUT {
        return Err(Error::TooLarge);
    }
    match input.first() {
        Some(first) if first & 0x80 != 0 => Ok(input.to_vec()),
        Some(_) => {
            let text = std::str::from_utf8(input).map_err(|_| Error::Malformed("not armour"))?;
            dearmor(text, kind)
        }
        None => Err(Error::Malformed("it is empty")),
    }
}

/// Undoes ASCII armour of `kind` (`SIGNATURE`, `PUBLIC KEY BLOCK`), checking its CRC
/// when there is one.
fn dearmor(text: &str, kind: &str) -> Result<Vec<u8>, Error> {
    let begin = format!("-----BEGIN PGP {kind}-----");
    let end = format!("-----END PGP {kind}-----");
    let mut lines = text.lines().map(str::trim_end);
    if !lines.by_ref().any(|line| line == begin) {
        return Err(Error::Malformed("no armour of the expected kind"));
    }
    let mut encoded = String::new();
    let mut crc = None;
    let mut in_headers = true;
    let mut ended = false;
    for line in lines {
        if line == end {
            ended = true;
            break;
        }
        if in_headers {
            if line.is_empty() {
                in_headers = false;
                continue;
            }
            if line.contains(": ") {
                continue;
            }
            in_headers = false;
        }
        if let Some(sum) = line.strip_prefix('=') {
            crc = Some(sum.to_owned());
        } else if crc.is_none() {
            encoded.push_str(line.trim());
        }
    }
    if !ended {
        return Err(Error::Malformed("armour without its end line"));
    }
    let engine = base64::engine::general_purpose::STANDARD;
    let bytes = engine
        .decode(encoded)
        .map_err(|_| Error::Malformed("bad base64 in the armour"))?;
    if let Some(sum) = crc {
        let sum = engine
            .decode(sum)
            .map_err(|_| Error::Malformed("a bad armour checksum"))?;
        let expected = crc24(&bytes).to_be_bytes();
        if sum.as_slice() != expected.get(1..).unwrap_or_default() {
            return Err(Error::Malformed("the armour checksum doesn't match"));
        }
    }
    Ok(bytes)
}

/// The armour's CRC-24.
fn crc24(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0x00B7_04CE;
    for &byte in bytes {
        crc ^= u32::from(byte) << 16;
        for _ in 0..8 {
            crc <<= 1;
            if crc & 0x0100_0000 != 0 {
                crc ^= 0x0186_4CFB;
            }
        }
    }
    crc & 0x00FF_FFFF
}

#[cfg(test)]
mod tests;
