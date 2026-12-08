#!/usr/bin/env bash
# Create the release signing key: run once, by a maintainer, on their own computer.
#
# Releases are signed with an Ed25519 key. The private half signs each release's
# SHA256SUMS in the release workflow (stored as the GitHub secret RELEASE_SIGNING_KEY).
# The public half is built into vmcraft (RELEASE_PUBLIC_KEY in
# crates/release-verify/src/lib.rs) and published as packaging/release-key.pub, so
# anyone can check a download.
#
# Keep a backup of the private key somewhere safe and offline (a password manager, an
# encrypted USB stick). If it leaks, someone else could sign releases: make a new key,
# publish the new public key, and say so in the next release notes.
#
# Usage: packaging/new-signing-key.sh [private-key.pem]

set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
KEY=${1:-$HOME/.config/vmcraft-release/release-signing-key.pem}
PUBLIC_PEM="$ROOT/packaging/release-key.pub"

if [[ -e "$KEY" ]]; then
    echo "error: $KEY already exists; not replacing it" >&2
    exit 1
fi
mkdir -p "$(dirname "$KEY")"
chmod 700 "$(dirname "$KEY")"
# umask makes the file readable by its owner only from the moment it exists.
(umask 077 && openssl genpkey -algorithm ed25519 -out "$KEY")

openssl pkey -in "$KEY" -pubout -out "$PUBLIC_PEM"
# The public key's raw 32 bytes are the last 32 of its DER encoding.
PUBLIC=$(openssl pkey -in "$KEY" -pubout -outform DER | tail -c 32 | base64)

echo "Private key: $KEY (keep it secret, back it up, never commit it)"
echo "Public key written to: $PUBLIC_PEM (commit this)"
echo "Public key for RELEASE_PUBLIC_KEY: $PUBLIC"
echo
echo "Then store the private key as a repository secret:"
echo "  gh secret set RELEASE_SIGNING_KEY < $KEY"
