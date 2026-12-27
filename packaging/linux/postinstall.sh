#!/bin/sh
# After the deb or rpm is installed or upgraded: start the network helper (restarting
# it after an upgrade) and add the TPM rules to swtpm's AppArmor profile where there is
# one. The helper sees that a package installed it, so it writes no files of its own.
# A failure here is reported, never fatal: the app's Set Up This Computer shows what is
# missing and fixes it.
helper=/opt/vmcraft/bin/vmcraft-netd
if [ -d /run/systemd/system ]; then
  "$helper" install || echo "vmcraft: the network helper didn't start; Help > Check This Computer in vmcraft shows why" >&2
else
  # No systemd running (a container or a chroot): the rules only.
  "$helper" install --no-start || true
fi
exit 0
