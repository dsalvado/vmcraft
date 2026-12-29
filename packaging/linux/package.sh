#!/usr/bin/env bash
# Builds vmcraft's Linux packages into $DIST (default: dist/):
#
#   vmcraft-<version>-linux-<arch>.AppImage  any distribution with glibc >= the build host's
#   vmcraft-<version>-linux-<arch>.deb       Debian, Ubuntu, Mint, Zorin, ...
#   vmcraft-<version>-linux-<arch>.rpm       Fedora, openSUSE, RHEL, ...
#
# Usage: packaging/linux/package.sh [--skip-build] [--formats "appimage deb rpm"]
#
# Build on the oldest supported base (Ubuntu 24.04, glibc 2.39), since the programs run
# only on the same C library or newer. Needs cargo, curl and mksquashfs (squashfs-tools);
# nfpm and the AppImage runtime are pinned downloads into $CARGO_TARGET_DIR, checked by
# SHA-256 (or NFPM and APPIMAGE_RUNTIME name copies of your own). Optional:
# desktop-file-validate and appstreamcli check the desktop entry and AppStream file.
#
# Nothing GPL is inside: the packages hold vmcraft's four programs and its own files, a
# list this script checks. QEMU, OVMF, swtpm and virtiofsd come from the distribution.
#
# deb and rpm: the programs in /opt/vmcraft/bin (where the setup also puts the helper),
# with vmcraft, vmcraft-cli and vmcraft-agent linked into /usr/bin; the network helper's
# system service and polkit policy; the agent's user service, for every user, which
# `vmcraft-agent --install-service` turns on. Installing starts the helper.
#
# AppImage: the same programs in usr/bin and an AppRun that picks one by its first
# word. Set Up This Computer installs the helper from it, and `<image>
# vmcraft-agent --install-service` the user service.
set -euo pipefail
# shellcheck source=../env.sh
. "$(dirname "${BASH_SOURCE[0]}")/../env.sh"
HERE="$ROOT/packaging/linux"
APP_ID=io.github.dsalvado.vmcraft
# The icon's sizes, as assets/app-icon holds them (icon-<size>.png).
ICON_SIZES="32 48 64 128 256 512"
NAME=vmcraft
INSTALL_DIR=/opt/vmcraft
PROGRAMS=(vmcraft vmcraft-cli vmcraft-agent vmcraft-netd)

SKIP_BUILD=0
FORMATS="appimage deb rpm"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --skip-build) SKIP_BUILD=1; shift ;;
    --formats) FORMATS="$2"; shift 2 ;;
    -h | --help) sed -n '2,27p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
has() {
  case " $FORMATS " in *" $1 "*) return 0 ;; *) return 1 ;; esac
}

ARCH="$(uname -m)"
case "$ARCH" in
  x86_64)
    DEB_ARCH=amd64
    NFPM_TARBALL=nfpm_2.48.0_Linux_x86_64.tar.gz
    NFPM_SHA256=6d7f9a28b2f397934403950fcbba83f598b08d02edbe79a0815b3b4897341750
    RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
    ;;
  aarch64)
    DEB_ARCH=arm64
    NFPM_TARBALL=nfpm_2.48.0_Linux_arm64.tar.gz
    NFPM_SHA256=a9a75213763783b7669719e505474c748c5ad7dc66591a195619deb50f85c2f4
    RUNTIME_SHA256=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
    ;;
  *) echo "unsupported architecture $ARCH" >&2; exit 2 ;;
esac
NFPM_VERSION=2.48.0
RUNTIME_VERSION=20251108
BASENAME="$NAME-$VERSION-linux-$ARCH"
TOOLS="$CARGO_TARGET_DIR/packaging-tools"
WORK="$CARGO_TARGET_DIR/linux-package"
STAGE="$WORK/root"
BUILD_DATE="$(date -u -d "@$SOURCE_DATE_EPOCH" +%Y-%m-%d)"
export VMCRAFT_MAINTAINER="${VMCRAFT_MAINTAINER:-David Salvador <84078+dsalvado@users.noreply.github.com>}"

echo "==> $NAME $VERSION for Linux $ARCH ($FORMATS), files dated $BUILD_DATE"

if [[ "$SKIP_BUILD" = 0 ]]; then
  # The programs carry source paths (in their error locations): name the checkout and
  # cargo's folder the same on every computer, so a build holds no one's home folder
  # and builds in different folders still match.
  # Rust's own library is named as in Rust's builds (/rustc/<commit>), also where
  # rustup's rust-src component puts its source in the toolchain's folder.
  rust_src="$(cd "$ROOT" && rustc --print sysroot)/lib/rustlib/src/rust"
  rust_commit="$(cd "$ROOT" && rustc -vV | sed -n 's/^commit-hash: //p')"
  export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=${CARGO_HOME:-${HOME:-}/.cargo}=/cargo --remap-path-prefix=$ROOT=/vmcraft --remap-path-prefix=$rust_src=/rustc/$rust_commit"
  (cd "$ROOT" && cargo build --release --locked -p desktop -p cli -p agentd -p netd-app)
fi
BIN="$CARGO_TARGET_DIR/release"
for program in "${PROGRAMS[@]}"; do
  [[ -x "$BIN/$program" ]] || { echo "error: $BIN/$program isn't built" >&2; exit 1; }
done
rm -rf "$WORK"
mkdir -p "$WORK"

# ---- the file tree every format shares ------------------------------------------------
for program in "${PROGRAMS[@]}"; do
  install -Dm755 "$BIN/$program" "$STAGE$INSTALL_DIR/bin/$program"
  strip "$STAGE$INSTALL_DIR/bin/$program"
  if grep -qaF "${HOME:-/nonexistent}/" "$STAGE$INSTALL_DIR/bin/$program"; then
    echo "error: $program holds this computer's home folder; build it with this script" >&2
    exit 1
  fi
done
# The helper's system service and polkit policy, and the agent's user service, as the
# programs themselves write them.
"$STAGE$INSTALL_DIR/bin/vmcraft-netd" stage-package --root "$STAGE" >/dev/null
mkdir -p "$STAGE/usr/lib/systemd/user"
"$STAGE$INSTALL_DIR/bin/vmcraft-agent" --print-package-unit \
  >"$STAGE/usr/lib/systemd/user/vmcraft-agent.service"
install -Dm644 "$HERE/$APP_ID.desktop" "$STAGE/usr/share/applications/$APP_ID.desktop"
mkdir -p "$STAGE/usr/share/metainfo"
sed -e "s/@VERSION@/$VERSION/g" -e "s/@DATE@/$BUILD_DATE/g" \
  "$HERE/$APP_ID.metainfo.xml.in" >"$STAGE/usr/share/metainfo/$APP_ID.metainfo.xml"
for size in $ICON_SIZES; do
  install -Dm644 "$ROOT/assets/app-icon/icon-$size.png" \
    "$STAGE/usr/share/icons/hicolor/${size}x$size/apps/$APP_ID.png"
done
copy_docs "$STAGE/usr/share/doc/$NAME"

if command -v desktop-file-validate >/dev/null; then
  desktop-file-validate "$STAGE/usr/share/applications/$APP_ID.desktop"
fi
if command -v appstreamcli >/dev/null; then
  appstreamcli validate --no-net "$STAGE/usr/share/metainfo/$APP_ID.metainfo.xml" >/dev/null
fi

# Exactly these files, so nothing else (no GPL program, nothing of the build) slips in.
expected="$(
  printf '%s\n' "${PROGRAMS[@]/#/.$INSTALL_DIR/bin/}"
  printf '%s\n' \
    ./usr/lib/systemd/system/vmcraft-netd.service \
    ./usr/lib/systemd/user/vmcraft-agent.service \
    "./usr/share/polkit-1/actions/$APP_ID.network.policy" \
    "./usr/share/applications/$APP_ID.desktop" \
    "./usr/share/metainfo/$APP_ID.metainfo.xml" \

  for size in $ICON_SIZES; do echo "./usr/share/icons/hicolor/${size}x$size/apps/$APP_ID.png"; done
  for f in README.md LICENSE-MIT LICENSE-APACHE ATTRIBUTION.md SECURITY.md; do
    [[ -f "$ROOT/$f" ]] && echo "./usr/share/doc/$NAME/$f"
  done
  for f in "$ROOT"/docs/guide/*.md; do echo "./usr/share/doc/$NAME/guide/${f##*/}"; done
)"
found="$(cd "$STAGE" && find . -type f -o -type l | LC_ALL=C sort)"
if [[ "$found" != "$(LC_ALL=C sort <<<"$expected")" ]]; then
  echo "error: the package's files aren't the expected list:" >&2
  diff <(LC_ALL=C sort <<<"$expected") <(echo "$found") >&2 || true
  exit 1
fi
# Whatever the umask: programs 755, other files 644, folders 755.
find "$STAGE" -type d -exec chmod 755 {} +
find "$STAGE" -type f -exec chmod 644 {} +
chmod 755 "$STAGE$INSTALL_DIR/bin/"*
find "$STAGE" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +

# ---- deb and rpm ------------------------------------------------------------------------
if has deb || has rpm; then
  NFPM_TOOL="${NFPM:-}"
  if [[ -z "$NFPM_TOOL" ]]; then
    fetch_pinned "$TOOLS/$NFPM_TARBALL" \
      "https://github.com/goreleaser/nfpm/releases/download/v$NFPM_VERSION/$NFPM_TARBALL" \
      "$NFPM_SHA256"
    mkdir -p "$TOOLS/nfpm-$NFPM_VERSION"
    tar -xzf "$TOOLS/$NFPM_TARBALL" -C "$TOOLS/nfpm-$NFPM_VERSION" nfpm
    NFPM_TOOL="$TOOLS/nfpm-$NFPM_VERSION/nfpm"
  fi
  export NFPM_ARCH="$DEB_ARCH"
  # One entry a file, so the packages own only vmcraft's files, never the system's folders.
  entries="$WORK/nfpm-files.yaml"
  (cd "$STAGE" && find . -type f | LC_ALL=C sort) | while read -r file; do
    printf '  - src: %s\n    dst: %s\n    file_info: { mode: 0%s }\n' \
      "$STAGE/${file#./}" "/${file#./}" "$(stat -c %a "$STAGE/$file")"
  done >"$entries"
  sed -e "/^  # @FILES@\$/{r $entries" -e 'd}' "$HERE/nfpm.yaml" >"$WORK/nfpm.yaml"
  grep -q "dst: /opt/vmcraft/bin/vmcraft-netd" "$WORK/nfpm.yaml"
  for format in deb rpm; do
    if has "$format"; then
      rm -f "$DIST/$BASENAME.$format"
      (cd "$ROOT" && "$NFPM_TOOL" package -f "$WORK/nfpm.yaml" -p "$format" -t "$DIST/$BASENAME.$format")
    fi
  done
fi

# ---- AppImage ---------------------------------------------------------------------------
if has appimage; then
  command -v mksquashfs >/dev/null || { echo "error: mksquashfs not found (squashfs-tools)" >&2; exit 1; }
  RUNTIME="${APPIMAGE_RUNTIME:-}"
  if [[ -z "$RUNTIME" ]]; then
    RUNTIME="$TOOLS/appimage-runtime-$RUNTIME_VERSION-$ARCH"
    fetch_pinned "$RUNTIME" \
      "https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_VERSION/runtime-$ARCH" \
      "$RUNTIME_SHA256"
  fi
  APPDIR="$WORK/AppDir"
  mkdir -p "$APPDIR/usr/bin"
  cp -a "$STAGE$INSTALL_DIR/bin/." "$APPDIR/usr/bin/"
  # The services and policy stay out: the setup writes them, naming where it installs.
  mkdir -p "$APPDIR/usr/share"
  for part in applications metainfo icons doc; do
    cp -a "$STAGE/usr/share/$part" "$APPDIR/usr/share/"
  done
  install -m755 "$HERE/AppRun" "$APPDIR/AppRun"
  cp "$HERE/$APP_ID.desktop" "$APPDIR/$APP_ID.desktop"
  cp "$ROOT/assets/app-icon/icon-256.png" "$APPDIR/$APP_ID.png"
  ln -s "$APP_ID.png" "$APPDIR/.DirIcon"
  find "$APPDIR" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
  OUT="$DIST/$BASENAME.AppImage"
  rm -f "$OUT" "$WORK/image.squashfs"
  # mksquashfs (4.6 and later) dates the image and its files by SOURCE_DATE_EPOCH.
  mksquashfs "$APPDIR" "$WORK/image.squashfs" -root-owned -noappend -no-progress -quiet \
    -comp zstd -b 1M >/dev/null
  # An AppImage is the runtime followed by the image, which the runtime mounts.
  cat "$RUNTIME" "$WORK/image.squashfs" >"$OUT"
  chmod 755 "$OUT"
  touch -d "@$SOURCE_DATE_EPOCH" "$OUT"
  echo "wrote $OUT"
fi

"$STAGE$INSTALL_DIR/bin/vmcraft-cli" --version
echo "==> done"
ls -l "$DIST"/"$BASENAME".*
