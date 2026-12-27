#!/usr/bin/env bash
# Downloads a cloud image the package tests boot, pinned to one published file and
# checked by SHA-256 (from the publisher's own signed sums), then prints
# CLOUD_IMAGE=<path> for the caller (GitHub's $GITHUB_ENV, or eval):
#
#   packaging/linux/cloud-image.sh ubuntu-24.04 ~/images
#   packaging/linux/cloud-image.sh fedora-43 ~/images
set -euo pipefail
# shellcheck source=../env.sh
. "$(dirname "${BASH_SOURCE[0]}")/../env.sh"
SYSTEM="${1:?usage: cloud-image.sh <ubuntu-24.04|fedora-43> <folder>}"
FOLDER="${2:?usage: cloud-image.sh <ubuntu-24.04|fedora-43> <folder>}"
case "$SYSTEM" in
  ubuntu-24.04)
    # From https://cloud-images.ubuntu.com/releases/noble/release-20261213/SHA256SUMS
    url=https://cloud-images.ubuntu.com/releases/noble/release-20261213/ubuntu-24.04-server-cloudimg-amd64.img
    sha256=ce8aacfc51dca2628edf87901336f21d0443bb9961d8523e727f33d76c2c77e2
    ;;
  fedora-43)
    # From https://dl.fedoraproject.org/pub/fedora/linux/releases/43/Cloud/x86_64/images/Fedora-Cloud-43-1.6-x86_64-CHECKSUM
    url=https://dl.fedoraproject.org/pub/fedora/linux/releases/43/Cloud/x86_64/images/Fedora-Cloud-Base-Generic-43-1.6.x86_64.qcow2
    sha256=846574c8a97cd2d8dc1f231062d73107cc85cbbbda56335e264a46e3a6c8ab2f
    ;;
  *) echo "error: unknown system $SYSTEM (ubuntu-24.04 or fedora-43)" >&2; exit 2 ;;
esac
path="$FOLDER/$(basename "$url")"
fetch_pinned "$path" "$url" "$sha256" >&2
echo "CLOUD_IMAGE=$path"
