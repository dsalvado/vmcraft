#!/bin/sh
# Before the deb or rpm is removed (not upgraded): stop the network helper and take its
# TPM rules out of swtpm's AppArmor profile. The package removes its own files.
# deb passes "remove" (or "upgrade"), rpm the number of copies left after it: 0 on remove.
case "${1-}" in
  remove | 0) ;;
  *) exit 0 ;;
esac
helper=/opt/vmcraft/bin/vmcraft-netd
if [ -d /run/systemd/system ]; then
  "$helper" uninstall || true
else
  "$helper" uninstall --no-stop || true
fi
exit 0
