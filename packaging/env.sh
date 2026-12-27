# shellcheck shell=bash
# Shared settings for the packaging scripts. Source it: `. "$(dirname "$0")/../env.sh"`.
#
# Sets:
#   ROOT               the workspace's top folder
#   VERSION            [workspace.package] version in Cargo.toml (override: VMCRAFT_VERSION)
#   DIST               where packages go (default: $ROOT/dist)
#   SOURCE_DATE_EPOCH  the commit's time unless already set, so files in packages get it
#   CARGO_TARGET_DIR   cargo's target folder (default: $ROOT/target)
# And the functions fetch_pinned and copy_docs.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export ROOT

# The version lives in one place: [workspace.package] version in the top Cargo.toml.
workspace_version() {
  awk '
    /^\[/ { in_package = ($0 == "[workspace.package]"); next }
    in_package && $1 == "version" { gsub(/[" ]/, "", $3); print $3; exit }
  ' "$ROOT/Cargo.toml"
}

VERSION="${VMCRAFT_VERSION:-$(workspace_version)}"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "error: the version must be numeric (x.y.z), not '$VERSION'" >&2
  exit 1
fi
export VERSION

DIST="${DIST:-$ROOT/dist}"
mkdir -p "$DIST"
DIST="$(cd "$DIST" && pwd)"
export DIST

if [[ -z "${SOURCE_DATE_EPOCH:-}" ]]; then
  SOURCE_DATE_EPOCH="$(git -C "$ROOT" log -1 --format=%ct 2>/dev/null || date +%s)"
fi
export SOURCE_DATE_EPOCH

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"

# Downloads a pinned file into the cache once, over HTTPS only, and checks its SHA-256
# on every run: fetch_pinned <path> <url> <sha256>.
fetch_pinned() {
  local path="$1" url="$2" sha256="$3"
  if [[ ! -f "$path" ]]; then
    mkdir -p "$(dirname "$path")"
    curl --proto '=https' --proto-redir '=https' -fsSL -o "$path.download" "$url"
    printf '%s  %s\n' "$sha256" "$path.download" | sha256sum -c --quiet -
    mv "$path.download" "$path"
  fi
  printf '%s  %s\n' "$sha256" "$path" | sha256sum -c --quiet -
}

# Copies the licences, readme and user guide into a package's documentation folder.
copy_docs() {
  local dest="$1" f
  mkdir -p "$dest"
  for f in README.md LICENSE-MIT LICENSE-APACHE ATTRIBUTION.md SECURITY.md; do
    if [[ -f "$ROOT/$f" ]]; then install -m644 "$ROOT/$f" "$dest/"; fi
  done
  # The user guide, which Help opens on the web; a copy for reading offline.
  mkdir -p "$dest/guide"
  for f in "$ROOT"/docs/guide/*.md; do install -m644 "$f" "$dest/guide/"; done
}
