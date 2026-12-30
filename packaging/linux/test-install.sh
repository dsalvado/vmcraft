#!/usr/bin/env bash
# Installs a vmcraft deb or rpm in a throwaway VM and checks it, then removes it:
#
#   packaging/linux/test-install.sh dist/vmcraft-1.0.0-linux-x86_64.deb ubuntu-24.04.img
#   packaging/linux/test-install.sh dist/vmcraft-1.0.0-linux-x86_64.rpm fedora-43.qcow2
#
# The VM boots the cloud image through a copy-on-write overlay (the image is only read)
# with QEMU's user networking, and cloud-init fetches its settings, the package and the
# checks (packaging/linux/test-install-checks.sh) from a web server on this computer's
# loopback, so no seed disk is made. The checks print `vmcraft-test:` lines on a second
# serial port (the first is the console) and power the VM off; this script prints them and exits 0 only if the
# last says PASS. Needs qemu-system-x86_64, qemu-img and python3; KVM when it can.
#
# Settings: TIMEOUT (seconds, default 1200), KEEP=1 keeps the work folder, and
# CHECKS=first-run runs packaging/linux/first-run-checks.sh instead, which times a first
# run on the fresh system (M9.12).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGE="$(realpath "${1:?usage: test-install.sh <package.deb|.rpm> <cloud-image>}")"
IMAGE="$(realpath "${2:?usage: test-install.sh <package.deb|.rpm> <cloud-image>}")"
TIMEOUT="${TIMEOUT:-1200}"
case "$PACKAGE" in
  *.deb | *.rpm) ;;
  *) echo "error: $PACKAGE is neither a .deb nor an .rpm" >&2; exit 2 ;;
esac

WORK="$(mktemp -d "${TMPDIR:-/tmp}/vmcraft-test-install.XXXXXX")"
SERVER_PID=
QEMU_PID=
cleanup() {
  [[ -n "$QEMU_PID" ]] && kill "$QEMU_PID" 2>/dev/null || true
  [[ -n "$SERVER_PID" ]] && kill "$SERVER_PID" 2>/dev/null || true
  if [[ "${KEEP:-0}" != 1 ]]; then rm -rf "$WORK"; else echo "kept $WORK"; fi
}
trap cleanup EXIT

# What the VM fetches.
SERVE="$WORK/serve"
mkdir -p "$SERVE"
cp "$PACKAGE" "$SERVE/$(basename "$PACKAGE")"
case "${CHECKS:-install}" in
  install) install -m644 "$HERE/test-install-checks.sh" "$SERVE/checks.sh" ;;
  first-run) install -m644 "$HERE/first-run-checks.sh" "$SERVE/checks.sh" ;;
  *) echo "error: CHECKS is install or first-run, not $CHECKS" >&2; exit 2 ;;
esac
PORT="$(python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
URL="http://10.0.2.2:$PORT"
cat >"$SERVE/meta-data" <<EOF
instance-id: vmcraft-test-install
local-hostname: vmcraft-test
EOF
cat >"$SERVE/vendor-data" <<EOF
EOF
cat >"$SERVE/user-data" <<EOF
#cloud-config
users:
  - name: tester
    shell: /bin/bash
    lock_passwd: true
runcmd:
  - [sh, -c, "curl -fsS $URL/checks.sh -o /root/checks.sh && PACKAGE_URL=$URL/$(basename "$PACKAGE") bash /root/checks.sh > /dev/ttyS1 2>&1; poweroff"]
EOF
python3 -I -m http.server "$PORT" --bind 127.0.0.1 --directory "$SERVE" >"$WORK/server.log" 2>&1 &
SERVER_PID=$!

qemu-img create -q -f qcow2 -b "$IMAGE" -F qcow2 "$WORK/disk.qcow2" 20G
ACCEL=(-accel tcg)
if [[ -r /dev/kvm && -w /dev/kvm ]]; then ACCEL=(-accel kvm -cpu host); fi
qemu-system-x86_64 "${ACCEL[@]}" -m 3072 -smp 2 -display none -no-reboot \
  -serial "file:$WORK/serial.log" -serial "file:$WORK/results.log" -monitor none \
  -drive "file=$WORK/disk.qcow2,if=virtio,format=qcow2" \
  -netdev user,id=net0 -device virtio-net-pci,netdev=net0 \
  -smbios "type=1,serial=ds=nocloud;s=$URL/" &
QEMU_PID=$!

echo "==> $(basename "$PACKAGE") in $(basename "$IMAGE") (${ACCEL[1]}, up to $TIMEOUT s)"
started=$SECONDS
while kill -0 "$QEMU_PID" 2>/dev/null; do
  if (( SECONDS - started > TIMEOUT )); then
    echo "error: the VM didn't finish in $TIMEOUT s; its console's last lines:" >&2
    tail -n 30 "$WORK/serial.log" | tr -d '\r' >&2
    exit 1
  fi
  python3 -I -c 'import time; time.sleep(5)'
done
QEMU_PID=
results="$(tr -d '\r' <"$WORK/results.log" | grep -a '^vmcraft-test: ' || true)"
echo "$results"
if [[ "$(tail -n 1 <<<"$results")" == "vmcraft-test: PASS" ]]; then
  echo "==> passed in $(( SECONDS - started )) s"
else
  echo "error: the checks didn't pass; the console's last lines:" >&2
  tr -d '\r' <"$WORK/serial.log" | tail -n 40 >&2
  exit 1
fi
