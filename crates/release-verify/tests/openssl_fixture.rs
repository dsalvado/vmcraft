//! The files in `tests/data` were made by `packaging/sign-release.sh` with a throwaway
//! test key (only its public half is kept, in `test-key.pub.b64`). These tests prove
//! that what the release script signs with OpenSSL is what vmcraft accepts.

use release_verify::{VerifyError, parse_public_key, verify_sums};

const SUMS: &[u8] = include_bytes!("data/SHA256SUMS");
const SIGNATURE: &[u8] = include_bytes!("data/SHA256SUMS.sig");
const PUBLIC_KEY: &str = include_str!("data/test-key.pub.b64");
const HELLO: &[u8] = include_bytes!("data/hello.txt");

#[test]
fn a_release_signed_by_the_script_is_accepted() {
    let key = parse_public_key(PUBLIC_KEY).unwrap();
    let sums = verify_sums(SUMS, SIGNATURE, &key).unwrap();
    sums.check("hello.txt", HELLO).unwrap();
}

#[test]
fn a_changed_release_file_is_refused() {
    let key = parse_public_key(PUBLIC_KEY).unwrap();
    let mut changed = SUMS.to_vec();
    changed.extend_from_slice(
        b"0000000000000000000000000000000000000000000000000000000000000000  extra\n",
    );
    assert_eq!(
        verify_sums(&changed, SIGNATURE, &key),
        Err(VerifyError::SignatureMismatch)
    );
}
