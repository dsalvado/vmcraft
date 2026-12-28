#!/bin/sh
# Builds a QEMU release from source into a folder of its own, for testing vmcraft
# against a newer QEMU than the system's. Nothing is installed system-wide: put
# <prefix>/bin first on the PATH to use it, and leave it out to use the system's QEMU.
#
#   packaging/build-qemu.sh 11.2.0 "$HOME/opt/qemu-11.2.0"
#
# The tarball is checked against its OpenPGP signature by QEMU's release key
# (Michael Roth's), pinned below. Build needs (Ubuntu 24.04): python3-venv
# ninja-build pkg-config libglib2.0-dev libpixman-1-dev libslirp-dev liburing-dev
# libcap-ng-dev libseccomp-dev flex bison libpipewire-0.3-dev libgbm-dev
# libepoxy-dev libzstd-dev libgnutls28-dev libspice-protocol-dev libusb-1.0-0-dev
# libpng-dev libnuma-dev libvirglrenderer-dev gnupg curl xz-utils. libusb gives QEMU its usb-host device
# (host USB passthrough); libpng its PNG screenshots (Capture Screen); libnuma its
# NUMA binding (an isolated VM's memory kept on its cores' node); virglrenderer the
# guests' 3D graphics, drawn on the host's GPU.
# gnutls gives qemu-img disk encryption; spice-protocol's headers (only headers: no
# SPICE server is built) give the clipboard agent, qemu-vdagent. configure stops when
# either is missing, so the build matches what distributions ship.
#
# QEMU is GPL software: it is only built and run here as a separate program, never
# linked into or shipped with vmcraft.
set -eu

version=${1:?usage: build-qemu.sh <version> <prefix>}
prefix=${2:?usage: build-qemu.sh <version> <prefix>}
signer=CEACC9E15534EBABB82D3FA03353C9CEF108B584

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

tarball="qemu-$version.tar.xz"
curl -sSfLO "https://download.qemu.org/$tarball"
curl -sSfLO "https://download.qemu.org/$tarball.sig"

export GNUPGHOME="$work/gnupg"
mkdir -m 700 "$GNUPGHOME"
gpg --batch --quiet --keyserver hkps://keyserver.ubuntu.com --recv-keys "$signer"
gpg --batch --status-fd 1 --verify "$tarball.sig" "$tarball" 2>/dev/null \
    | grep -Eq "^\[GNUPG:\] VALIDSIG .* $signer\$" \
    || { echo "$tarball is not signed by QEMU's release signer" >&2; exit 1; }

tar -xJf "$tarball"
mkdir build
cd build
"../qemu-$version/configure" --prefix="$prefix" --target-list=x86_64-softmmu \
    --enable-kvm --enable-slirp --enable-linux-io-uring --enable-seccomp \
    --enable-cap-ng --enable-pipewire --enable-vnc --enable-dbus-display \
    --enable-gnutls --enable-spice-protocol --enable-libusb --enable-png --enable-numa \
    --enable-opengl --enable-virglrenderer --disable-spice \
    --enable-tools --disable-docs --disable-werror >configure.log
make -j"$(nproc)" >make.log
make install >install.log
"$prefix/bin/qemu-system-x86_64" --version
