#!/usr/bin/env bash
# Times a first run on a fresh distribution (M9.12): runs inside the throwaway VM that
# packaging/linux/test-install.sh starts (CHECKS=first-run), as root, for the polish
# bar's "ready to create a VM in under 5 minutes, including fixes".
#
# From a fresh cloud image, as a person would: install the package with the packages it
# recommends, ask vmcraft what this computer lacks (`host readiness`, as Set Up This
# Computer does), apply each fix it names (one administrator's password stands for
# them: the user may use sudo and polkit without one here), sign out and in again when a
# fix says to, check again until nothing required is missing, then make a VM and power
# it on. Every result is a `vmcraft-test:` line with the seconds since the start; the
# last is PASS or FAIL.
set -u
START=$(date +%s.%N)
at() { python3 -I -c "import sys; print(f'{float(sys.argv[2]) - float(sys.argv[1]):.1f}')" "$START" "$(date +%s.%N)"; }
say() { echo "vmcraft-test: [$(at) s] $*"; }
fail() {
  {
    tail -n 20 /root/step.out
    journalctl -b --no-pager -p warning -n 20
  } 2>&1 | sed 's/^/vmcraft-test:   /' | tail -n 60
  say "failed after"
  echo "vmcraft-test: FAIL: $*"
  exit 1
}
step() {
  local what="$1"
  shift
  if "$@" >/root/step.out 2>&1; then
    say "$what"
  else
    fail "$what"
  fi
}
USER_ID=
# No command of the user's waits longer than five minutes: a hang fails the run instead.
as_user() {
  timeout 300 sudo -u tester env XDG_RUNTIME_DIR="/run/user/$USER_ID" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$USER_ID/bus" "$@"
}
# The user's missing items as lines: id, level, the fix's kind, then its words. Optional
# items are left out but the background service, which the command line needs to keep a
# VM running after it returns (in the window, VMs run inside the app without it).
missing() {
  as_user vmcraft-cli host readiness --json >/root/readiness.json || return 1
  python3 -I - /root/readiness.json <<'EOF'
import json, sys
report = json.load(open(sys.argv[1]))
for item in report["items"]:
    if item["state"] == "ok" or (item["level"] == "optional" and item["id"] != "service"):
        continue
    fix = item.get("fix") or {}
    words = fix.get("command") or fix.get("package") or fix.get("what") or ""
    print("\t".join([item["id"], item["level"], fix.get("kind", "none"), words]))
print("ready\t" + ("yes" if report["ready"] else "no"))
EOF
}
# Signing out and in again: the user's own session manager starts afresh, with the
# groups the user has now.
sign_in_again() {
  systemctl restart "user@$USER_ID.service" &&
    for _ in $(seq 60); do [ -S "/run/user/$USER_ID/bus" ] && return 0; sleep 1; done
  return 1
}

. /etc/os-release
say "system: $PRETTY_NAME, $(uname -r), $(nproc) processors"
package="/root/$(basename "$PACKAGE_URL")"
step "downloaded the package" curl -fsS "$PACKAGE_URL" -o "$package"

# The person: signed in with their own session, an administrator of this computer.
USER_ID="$(id -u tester)"
echo 'tester ALL=(ALL) NOPASSWD:ALL' >/etc/sudoers.d/tester
cat >/etc/polkit-1/rules.d/10-tester.rules <<'EOF'
polkit.addRule(function(action, subject) {
  if (subject.user == "tester") { return polkit.Result.YES; }
});
EOF
step "the user is signed in" sh -c "loginctl enable-linger tester && for i in \$(seq 60); do [ -S /run/user/$USER_ID/bus ] && exit 0; sleep 1; done; exit 1"

export DEBIAN_FRONTEND=noninteractive
step "updated the package lists" apt-get update -q
step "installed the deb and the packages it recommends" apt-get install -y -q "$package"

for round in 1 2 3; do
  missing >/root/missing.txt 2>/root/step.out || fail "host readiness ran"
  sed "s/^/vmcraft-test:   round $round: /" /root/missing.txt
  # Ready: what is left only the person can fix (space on a small disk).
  if grep -q '^ready	yes' /root/missing.txt; then break; fi
  relogin=no
  while IFS=$'\t' read -r id level kind words; do
    [ "$id" = ready ] && continue
    case "$kind" in
      setup) step "fixed $id: Install System Components" as_user vmcraft-cli host setup ;;
      install) step "fixed $id: installed $words" apt-get install -y -q "$words" ;;
      command)
        step "fixed $id: $words" as_user bash -c "$words"
        relogin=yes
        ;;
      manual)
        case "$words" in
          Sign\ out*) relogin=yes ;;
          *) say "can't fix $id here ($level): $words" ;;
        esac
        ;;
      *) say "no fix for $id ($level)" ;;
    esac
  done </root/missing.txt
  if [ "$relogin" = yes ]; then step "signed out and in again" sign_in_again; fi
done
grep -q '^ready	yes' /root/missing.txt || fail "this computer is ready for VMs"
say "READY: nothing required is missing"

vms=/home/tester/vms
step "made a VM" as_user vmcraft-cli vm create "$vms" "First VM" --memory-mib 512 --disk-gib 1
bundle="$vms/First VM.vmcraft"
step "powered it on" as_user vmcraft-cli vm power-on "$bundle"
step "it runs" sh -c "for i in \$(seq 60); do sudo -u tester env XDG_RUNTIME_DIR=/run/user/$USER_ID vmcraft-cli vm status '$bundle' --json | grep -q '\"running\": *true' && exit 0; sleep 1; done; exit 1"
say "RUNNING: the first VM runs"
step "powered it off" as_user vmcraft-cli vm power-off "$bundle"
say "done"
echo "vmcraft-test: PASS"
