#!/usr/bin/env bash
# Write a release's SHA256SUMS and sign it with the release key.
#
# SHA256SUMS lists every file in the release folder, in sha256sum format; craft-launcher
# reads it to install and update vmcraft. SHA256SUMS.sig is an Ed25519 signature (64 raw
# bytes) over its exact bytes, which vmcraft and anyone with packaging/release-key.pub
# can check (see crates/release-verify).
#
# Usage: packaging/sign-release.sh <release-folder> [<signing-key.pem>]
#   SIGN_RELEASES=false  write SHA256SUMS only. This is the switch that turns signing
#                        off (the release workflow passes the repository variable of the
#                        same name); see docs/RELEASING.md.
#   PUBLIC_KEY=<base64>  the public key built into vmcraft; when given, the new
#                        signature is checked against it, so a release signed with the
#                        wrong key fails here rather than for users.

set -euo pipefail

DIR=${1:?usage: sign-release.sh <release-folder> [<signing-key.pem>]}
KEY=${2:+$(realpath "$2")}
SIGN=${SIGN_RELEASES:-true}

case "$SIGN" in
    true | false) ;;
    *) echo "error: SIGN_RELEASES must be true or false, not '$SIGN'" >&2; exit 1 ;;
esac

cd "$DIR"
rm -f SHA256SUMS SHA256SUMS.sig
mapfile -t FILES < <(find . -maxdepth 1 -type f -printf '%f\n' | LC_ALL=C sort)
if [[ ${#FILES[@]} -eq 0 ]]; then
    echo "error: no release files in $DIR" >&2
    exit 1
fi
sha256sum -- "${FILES[@]}" > SHA256SUMS

if [[ "$SIGN" == false ]]; then
    echo "==> Signing is turned off: wrote SHA256SUMS only (${#FILES[@]} files)"
    exit 0
fi

if [[ -z "$KEY" ]]; then
    echo "error: no signing key given (pass one, or set SIGN_RELEASES=false)" >&2
    exit 1
fi
openssl pkeyutl -sign -inkey "$KEY" -rawin -in SHA256SUMS -out SHA256SUMS.sig

# Check it with the public half, as vmcraft will.
if [[ -n "${PUBLIC_KEY:-}" ]]; then
    PUBLIC_PEM=$(mktemp)
    trap 'rm -f "$PUBLIC_PEM"' EXIT
    # A DER Ed25519 public key is a fixed 12-byte prefix and the 32 key bytes.
    { printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'; echo "$PUBLIC_KEY" | base64 --decode; } \
        | openssl pkey -pubin -inform DER -out "$PUBLIC_PEM"
    openssl pkeyutl -verify -pubin -inkey "$PUBLIC_PEM" -rawin \
        -in SHA256SUMS -sigfile SHA256SUMS.sig > /dev/null
fi

echo "==> Wrote and signed SHA256SUMS (${#FILES[@]} files)"
