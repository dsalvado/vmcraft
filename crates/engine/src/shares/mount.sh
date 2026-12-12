#!/bin/sh
# Mounts the folders the host shares with this @NAME@ VM, at @ROOT@/<name>.
#
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# The host lists them, one "<name> rw|ro" a line, in QEMU's firmware configuration
# (fw_cfg, @LIST@), read again at each boot, so the list is always the VM's current
# one. Folders already mounted are left as they are. Run as root.

set -u
LIST=/sys/firmware/qemu_fw_cfg/by_name/@LIST@/raw
ROOT='@ROOT@'

if [ ! -r "$LIST" ]; then
    modprobe qemu_fw_cfg >/dev/null 2>&1
fi
if [ ! -r "$LIST" ]; then
    # No shared folders (or no fw_cfg in this kernel).
    exit 0
fi
modprobe virtiofs >/dev/null 2>&1

status=0
while read -r name mode; do
    # The host checks names; still, only plain ones are used.
    case $name in
    '' | -* | *[!A-Za-z0-9_-]*) continue ;;
    esac
    case $mode in
    ro) options=ro ;;
    *) options=rw ;;
    esac
    dir=$ROOT/$name
    if grep -q " $dir virtiofs " /proc/mounts 2>/dev/null; then
        continue
    fi
    if ! mkdir -p "$dir"; then
        status=1
        continue
    fi
    if mount -t virtiofs -o "$options" "$name" "$dir"; then
        printf '%s\n' "mounted $dir"
    else
        status=1
    fi
done <"$LIST"
exit $status
