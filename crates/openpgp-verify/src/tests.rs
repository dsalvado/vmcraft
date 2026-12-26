#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The fixtures are real: checksum files, their signatures and the publishers' keys, as
//! downloaded on 10 Dec 2026 and checked with gpgv.

use super::*;

/// After every fixture's signature was made.
const NOW: u64 = 1_797_000_000;

const UBUNTU_KEY: &[u8] = include_bytes!("../tests/data/ubuntu.asc");
const UBUNTU_SUMS: &[u8] = include_bytes!("../tests/data/ubuntu-SHA256SUMS");
const UBUNTU_SIG: &[u8] = include_bytes!("../tests/data/ubuntu-SHA256SUMS.gpg");
const ALMA_9_KEY: &[u8] = include_bytes!("../tests/data/alma-9.asc");
const ALMA_10_KEY: &[u8] = include_bytes!("../tests/data/alma-10.asc");
const ALMA_SUMS: &[u8] = include_bytes!("../tests/data/alma-CHECKSUM");
const ALMA_SIG: &[u8] = include_bytes!("../tests/data/alma-CHECKSUM.asc");
const SUSE_KEY: &[u8] = include_bytes!("../tests/data/opensuse.asc");
const SUSE_SUMS: &[u8] = include_bytes!("../tests/data/opensuse.sha256");
const SUSE_SIG: &[u8] = include_bytes!("../tests/data/opensuse.sha256.asc");
const FEDORA_KEY: &[u8] = include_bytes!("../tests/data/fedora-45.asc");
const FEDORA_SUMS: &[u8] = include_bytes!("../tests/data/fedora-CHECKSUM");

fn keys(key: &[u8]) -> Vec<PublicKey> {
    read_keys(key).unwrap()
}

#[test]
fn keys_are_read_with_their_fingerprints() {
    // The publishers' fingerprints, in the order of the files below (kept apart from
    // the names, which secret scanners would read as a key and its value).
    let published = [
        "D2EB44626FDDC30B513D5BB71A5D6C4C7DB87C81",
        "EE6DB7B98F5BF5EDD9DA0DE5DEE5C11CC2A1E572",
        "AD485664E901B867051AB15F35A2F86E29B700A4",
        "4F50A6114CD5C6976A7F1179655A4B02F577861E",
    ];
    let files = [UBUNTU_KEY, ALMA_10_KEY, SUSE_KEY, FEDORA_KEY];
    for (key, fingerprint) in files.into_iter().zip(published) {
        let keys = keys(key);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].fingerprint(), fingerprint);
        assert_eq!(keys[0].bits(), 4096);
    }
    // AlmaLinux 9's key has an encryption subkey: only the primary key is used.
    let alma = keys(ALMA_9_KEY);
    assert_eq!(alma.len(), 1);
    assert_eq!(
        alma[0].fingerprint(),
        "BF18AC2876178908D6E71267D36CB86CB86B3716"
    );
    // Binary works too.
    let binary = dearmor(std::str::from_utf8(UBUNTU_KEY).unwrap(), "PUBLIC KEY BLOCK").unwrap();
    assert_eq!(read_keys(&binary).unwrap(), keys(UBUNTU_KEY));
    assert_eq!(read_keys(b""), Err(Error::Malformed("it is empty")));
    assert!(read_keys(UBUNTU_SIG).is_err(), "a signature isn't a key");
}

#[test]
fn real_detached_signatures_verify() {
    // Ubuntu: version 4, SHA-512.
    let verified = verify_detached(UBUNTU_SUMS, UBUNTU_SIG, &keys(UBUNTU_KEY), NOW).unwrap();
    assert_eq!(
        verified.fingerprint,
        "D2EB44626FDDC30B513D5BB71A5D6C4C7DB87C81"
    );
    assert_eq!(verified.created, 1_792_268_628);
    // AlmaLinux: version 4, SHA-256.
    verify_detached(ALMA_SUMS, ALMA_SIG, &keys(ALMA_10_KEY), NOW).unwrap();
    // openSUSE: version 3.
    let verified = verify_detached(SUSE_SUMS, SUSE_SIG, &keys(SUSE_KEY), NOW).unwrap();
    assert_eq!(verified.created, 1_778_066_474);
    // Any of several keys.
    let mut both = keys(ALMA_9_KEY);
    both.extend(keys(ALMA_10_KEY));
    verify_detached(ALMA_SUMS, ALMA_SIG, &both, NOW).unwrap();
}

#[test]
fn a_changed_file_or_another_key_fails() {
    let mut changed = UBUNTU_SUMS.to_vec();
    changed[10] ^= 1;
    assert!(matches!(
        verify_detached(&changed, UBUNTU_SIG, &keys(UBUNTU_KEY), NOW),
        Err(Error::NotVerified(_))
    ));
    let mut longer = SUSE_SUMS.to_vec();
    longer.push(b'\n');
    assert!(verify_detached(&longer, SUSE_SIG, &keys(SUSE_KEY), NOW).is_err());
    // Signed, but by someone else.
    assert!(matches!(
        verify_detached(UBUNTU_SUMS, UBUNTU_SIG, &keys(ALMA_10_KEY), NOW),
        Err(Error::NotVerified(_))
    ));
    assert!(verify_detached(ALMA_SUMS, ALMA_SIG, &keys(ALMA_9_KEY), NOW).is_err());
    assert!(verify_detached(ALMA_SUMS, ALMA_SIG, &[], NOW).is_err());
}

#[test]
fn a_signature_dated_in_the_future_is_refused() {
    let before = 1_700_000_000;
    let refused = verify_detached(UBUNTU_SUMS, UBUNTU_SIG, &keys(UBUNTU_KEY), before);
    assert!(
        matches!(&refused, Err(Error::NotVerified(why)) if why.contains("future")),
        "{refused:?}"
    );
    assert!(verify_detached(SUSE_SUMS, SUSE_SIG, &keys(SUSE_KEY), before).is_err());
}

#[test]
fn weak_hashes_are_refused() {
    let mut binary = dearmor(std::str::from_utf8(ALMA_SIG).unwrap(), "SIGNATURE").unwrap();
    // The packet: old format, two-byte length, so the body starts at 3; its hash
    // algorithm is the body's fourth byte. 2 is SHA-1.
    assert_eq!(binary[0] & 0xC3, 0x81);
    assert_eq!(binary[3 + 3], 8);
    binary[3 + 3] = 2;
    let refused = verify_detached(ALMA_SUMS, &binary, &keys(ALMA_10_KEY), NOW);
    assert!(
        matches!(&refused, Err(Error::NotVerified(why)) if why.contains("too weak")),
        "{refused:?}"
    );
}

#[test]
fn a_clear_signed_file_verifies_and_only_its_signed_text_is_returned() {
    let (text, verified) = verify_cleartext(FEDORA_SUMS, &keys(FEDORA_KEY), NOW).unwrap();
    assert_eq!(
        verified.fingerprint,
        "4F50A6114CD5C6976A7F1179655A4B02F577861E"
    );
    assert!(text.contains("SHA256 (Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2) = "));
    assert!(!text.contains("PGP"), "{text}");

    // Text added before or after the signed part is never returned.
    let mut padded = b"SHA256 (evil.qcow2) = 00\n".to_vec();
    padded.extend_from_slice(FEDORA_SUMS);
    padded.extend_from_slice(b"SHA256 (evil.qcow2) = 00\n");
    let (again, _) = verify_cleartext(&padded, &keys(FEDORA_KEY), NOW).unwrap();
    assert_eq!(again, text);

    // Trailing spaces and CRLF line endings don't matter (the RFC's canonical text).
    let crlf = String::from_utf8(FEDORA_SUMS.to_vec())
        .unwrap()
        .replace('\n', "  \r\n");
    let (crlf_text, _) = verify_cleartext(crlf.as_bytes(), &keys(FEDORA_KEY), NOW).unwrap();
    assert_eq!(crlf_text, text);

    // A changed checksum fails.
    let changed = String::from_utf8(FEDORA_SUMS.to_vec()).unwrap().replacen(
        "SHA256 (Fedora-Cloud-Base-Generic",
        "SHA256 (Fedora-Cloud-Base-Generix",
        1,
    );
    assert!(verify_cleartext(changed.as_bytes(), &keys(FEDORA_KEY), NOW).is_err());
    // Another key fails, and so does a file that isn't clear-signed.
    assert!(verify_cleartext(FEDORA_SUMS, &keys(UBUNTU_KEY), NOW).is_err());
    assert!(verify_cleartext(UBUNTU_SUMS, &keys(UBUNTU_KEY), NOW).is_err());
}

#[test]
fn damaged_armour_and_packets_never_panic() {
    // A bad armour checksum.
    let text = std::str::from_utf8(ALMA_SIG).unwrap();
    let crc_line = text.lines().find(|line| line.starts_with('=')).unwrap();
    let bad = text.replace(crc_line, "=AAAA");
    assert_eq!(
        verify_detached(ALMA_SUMS, bad.as_bytes(), &keys(ALMA_10_KEY), NOW),
        Err(Error::Malformed("the armour checksum doesn't match"))
    );
    // Without its end line.
    let cut = text.replace("-----END PGP SIGNATURE-----", "");
    assert!(verify_detached(ALMA_SUMS, cut.as_bytes(), &keys(ALMA_10_KEY), NOW).is_err());

    // Every truncation and every single-byte change of a signature and a key.
    let signature = dearmor(text, "SIGNATURE").unwrap();
    let key = dearmor(
        std::str::from_utf8(ALMA_10_KEY).unwrap(),
        "PUBLIC KEY BLOCK",
    )
    .unwrap();
    let alma = keys(ALMA_10_KEY);
    for end in 0..signature.len() {
        assert!(verify_detached(ALMA_SUMS, &signature[..end], &alma, NOW).is_err());
    }
    // The unhashed subpackets aren't signed (OpenPGP's design), so changing them may
    // not matter; every other byte does.
    let hashed = usize::from(u16::from_be_bytes([signature[3 + 4], signature[3 + 5]]));
    let start = 3 + 6 + hashed + 2;
    let length = usize::from(u16::from_be_bytes([
        signature[start - 2],
        signature[start - 1],
    ]));
    let unhashed = start..start + length;
    for at in (0..signature.len()).filter(|at| !unhashed.contains(at)) {
        let mut changed = signature.clone();
        changed[at] ^= 0xFF;
        assert!(
            verify_detached(ALMA_SUMS, &changed, &alma, NOW).is_err(),
            "{at}"
        );
    }
    for end in 0..key.len() {
        let _ = read_keys(&key[..end]);
    }
    for at in 0..key.len() {
        let mut changed = key.clone();
        changed[at] ^= 0xFF;
        let _ = read_keys(&changed);
    }
    // Large and odd inputs.
    assert_eq!(
        verify_detached(&vec![0; MAX_INPUT + 1], ALMA_SIG, &alma, NOW),
        Err(Error::TooLarge)
    );
    assert!(verify_detached(ALMA_SUMS, &[0xFF; 64], &alma, NOW).is_err());
    assert!(verify_cleartext(&[0xFF; 64], &alma, NOW).is_err());
}

#[test]
fn critical_subpackets_it_doesnt_know_are_refused() {
    let time = 1_790_000_000u32.to_be_bytes();
    let mut known = vec![5, 2];
    known.extend_from_slice(&time);
    known.extend_from_slice(&[2, 0x80 | 27, 0x03]);
    assert_eq!(hashed_subpackets(&known), Ok((Some(1_790_000_000), None)));
    // A critical notation, and an unknown critical subpacket.
    for kind in [20, 100] {
        let mut unknown = known.clone();
        unknown.extend_from_slice(&[2, 0x80 | kind, 0]);
        assert!(matches!(
            hashed_subpackets(&unknown),
            Err(Error::NotVerified(_))
        ));
        // Not critical: ignored.
        let mut harmless = known.clone();
        harmless.extend_from_slice(&[2, kind, 0]);
        assert!(hashed_subpackets(&harmless).is_ok());
    }
    // A length past the end.
    assert!(hashed_subpackets(&[9, 2, 0]).is_err());
    assert!(hashed_subpackets(&[255, 0xFF, 0xFF, 0xFF, 0xFF]).is_err());
}

#[test]
fn text_is_canonicalised() {
    assert_eq!(canonical_text(b"a\nb\r\nc"), b"a\r\nb\r\nc");
    assert_eq!(crc24(b""), 0x00B7_04CE);
}

// Property tests (M9.6): several changes at once, and bytes that were never a key or a
// signature. A changed signed text or signature never verifies.

fn changed(bytes: &[u8]) -> impl proptest::strategy::Strategy<Value = Vec<u8>> {
    use proptest::prelude::*;
    let bytes = bytes.to_vec();
    proptest::collection::vec((any::<proptest::sample::Index>(), any::<u8>()), 1..6).prop_map(
        move |changes| {
            let mut out = bytes.clone();
            for (at, value) in changes {
                let at = at.index(out.len());
                out[at] = value;
            }
            out
        },
    )
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(600))]

    #[test]
    fn changed_keys_are_read_or_refused(key in changed(ALMA_10_KEY)) {
        let _ = read_keys(&key);
    }

    #[test]
    fn changed_signatures_never_verify_a_changed_text(
        sums in changed(ALMA_SUMS),
        signature in proptest::prop_oneof![
            proptest::strategy::Just(ALMA_SIG.to_vec()),
            changed(ALMA_SIG),
        ],
    ) {
        proptest::prop_assume!(sums != ALMA_SUMS);
        proptest::prop_assert!(verify_detached(&sums, &signature, &keys(ALMA_10_KEY), NOW).is_err());
    }

    #[test]
    fn any_bytes_are_refused(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..600)) {
        let alma = keys(ALMA_10_KEY);
        let _ = read_keys(&bytes);
        proptest::prop_assert!(verify_detached(ALMA_SUMS, &bytes, &alma, NOW).is_err());
        proptest::prop_assert!(verify_cleartext(&bytes, &alma, NOW).is_err());
    }
}
