#!/usr/bin/env bash
# Runs inside the throwaway VM that packaging/linux/test-install.sh starts, as root:
# installs the package from PACKAGE_URL, checks what it set up, removes it, and checks
# that it's gone. Every result is a `vmcraft-test:` line; the last is PASS or FAIL.
set -u
say() { echo "vmcraft-test: $*"; }
fail() {
  # What a failure needs to be understood: the helper's service and the system's log.
  {
    systemctl status --no-pager vmcraft-netd
    journalctl -b --no-pager -n 40 -u vmcraft-netd
    command -v ausearch >/dev/null && ausearch -m avc -ts boot
    journalctl -b --no-pager -p warning -n 20
  } 2>&1 | sed 's/^/vmcraft-test:   /' | tail -n 100
  say "FAIL: $*"
  exit 1
}
check() {
  local what="$1"
  shift
  if "$@" >/tmp/check.out 2>&1; then
    say "ok: $what"
  else
    sed 's/^/vmcraft-test:   /' /tmp/check.out | tail -n 15
    fail "$what"
  fi
}
as_tester() {
  sudo -u tester env XDG_RUNTIME_DIR="/run/user/$TESTER" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$TESTER/bus" "$@"
}
wait_for() {
  local i
  for i in $(seq 60); do
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 1
  done
  return 1
}

. /etc/os-release
say "system: $PRETTY_NAME, $(uname -r)"
package="/root/$(basename "$PACKAGE_URL")"
check "downloaded the package" curl -fsS "$PACKAGE_URL" -o "$package"

HELPER=vmcraft-netd
POLICY=/usr/share/polkit-1/actions/io.github.dsalvado.vmcraft.network.policy
TPM_LOCAL=/etc/apparmor.d/local/usr.bin.swtpm
if command -v apt-get >/dev/null; then
  export DEBIAN_FRONTEND=noninteractive
  check "updated the package lists" apt-get update -q
  # swtpm first, so its AppArmor profile is there for the helper's TPM rules.
  check "installed swtpm" apt-get install -y -q --no-install-recommends swtpm
  check "installed the deb" apt-get install -y -q --no-install-recommends "$package"
  remove() { apt-get remove -y -q vmcraft; }
else
  check "installed the rpm" dnf install -y --setopt=install_weak_deps=False "$package"
  remove() { dnf remove -y -q vmcraft; }
fi

check "the programs run" sh -c 'vmcraft --version && vmcraft-cli --version && vmcraft-agent --version && /opt/vmcraft/bin/vmcraft-netd --version'
check "the network helper's service runs" wait_for systemctl is-active --quiet "$HELPER"
check "the network helper's socket is there" test -S "/run/$HELPER/netd.sock"
check "the polkit policy is installed" test -f "$POLICY"
check "the package's files check out" sh -c 'if command -v rpm >/dev/null && rpm -q vmcraft >/dev/null 2>&1; then rpm -V vmcraft; else dpkg --verify vmcraft; fi'
if [[ -f /etc/apparmor.d/usr.bin.swtpm ]]; then
  check "the TPM rules are in swtpm's AppArmor profile" grep -q "BEGIN $HELPER" "$TPM_LOCAL"
fi

# A user turns the background service on, and talks to it.
TESTER="$(id -u tester)"
check "the user's systemd runs" sh -c "loginctl enable-linger tester && for i in \$(seq 60); do [ -S /run/user/$TESTER/bus ] && exit 0; sleep 1; done; exit 1"
check "vmcraft-agent --install-service turns the service on" as_tester vmcraft-agent --install-service
check "the agent's service runs" wait_for as_tester systemctl --user is-active --quiet vmcraft-agent
check "the service is the package's" sh -c "! test -e /home/tester/.config/systemd/user/vmcraft-agent.service"
check "the agent listens" wait_for test -S "/run/user/$TESTER/vmcraft/agent.sock"
check "a command goes through the agent" as_tester vmcraft-cli host info
check "the agent reaches the network helper" sh -c "sudo -u tester env XDG_RUNTIME_DIR=/run/user/$TESTER vmcraft-cli host readiness --json | tr -d ' \n' | grep -q '\"id\":\"network-helper\",\"level\":\"recommended\",\"needed_for\":\"[^\"]*\",\"state\":\"ok\"'"
check "vmcraft-agent --remove-service turns it off" as_tester vmcraft-agent --remove-service

# Removing takes everything away.
check "removed the package" remove
check "the network helper stopped" sh -c "! systemctl is-active --quiet $HELPER"
check "the programs are gone" sh -c '! test -e /opt/vmcraft && ! test -e /usr/bin/vmcraft'
check "the services and policy are gone" sh -c "! test -e /usr/lib/systemd/system/$HELPER.service && ! test -e /usr/lib/systemd/user/vmcraft-agent.service && ! test -e $POLICY"
if [[ -f /etc/apparmor.d/usr.bin.swtpm ]]; then
  check "the TPM rules are out of swtpm's profile" sh -c "! grep -q 'BEGIN $HELPER' $TPM_LOCAL"
fi
say PASS
