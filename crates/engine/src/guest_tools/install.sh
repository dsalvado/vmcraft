#!/bin/sh
# Installs the guest tools for @NAME@ VMs from this system's own packages: QEMU's
# guest agent, and spice-vdagent (clipboard, display size) when the guest has a
# desktop. It downloads nothing but those packages, through the package manager.
# On Linux it also adds a boot service that mounts the folders the host shares with
# the VM, at @ROOT@/<name>.
#
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Run it as root from the tools disk, for example:
#   sudo mount -o ro /dev/disk/by-label/@NAME@-tools /mnt && sudo sh /mnt/install.sh
#
# Options:
#   --vdagent      install spice-vdagent even without a desktop
#   --no-vdagent   leave spice-vdagent out
#   --dry-run      print what would be run, and change nothing

set -u
# Run through the guest agent, the output may go to an agent that restarts mid-way:
# carry on regardless.
trap '' PIPE

NAME='@NAME@'
VERSION='@VERSION@'
DRY=0
VDAGENT=auto

say() { printf '%s\n' "$NAME tools: $*"; }
fail() {
    printf '%s\n' "$NAME tools: $*" >&2
    exit 1
}

for arg in "$@"; do
    case $arg in
    --dry-run) DRY=1 ;;
    --vdagent) VDAGENT=yes ;;
    --no-vdagent) VDAGENT=no ;;
    *)
        printf '%s\n' "$NAME tools: unknown option $arg (use --vdagent, --no-vdagent or --dry-run)" >&2
        exit 2
        ;;
    esac
done

# A step that must work.
run() {
    if [ "$DRY" = 1 ]; then
        printf '+ %s\n' "$*"
    else
        "$@" || fail "this failed: $*"
    fi
}

# A step that may not apply to this system.
try() {
    if [ "$DRY" = 1 ]; then
        printf '+ %s\n' "$*"
    else
        "$@" >/dev/null 2>&1 || true
    fi
}

has() { command -v "$1" >/dev/null 2>&1; }

if [ "$DRY" = 0 ] && [ "$(id -u 2>/dev/null)" != 0 ]; then
    fail "run it as root, for example: sudo sh $0"
fi

if [ "$VDAGENT" = auto ]; then
    VDAGENT=no
    for dir in /usr/share/xsessions /usr/share/wayland-sessions \
        /usr/local/share/xsessions /usr/local/share/wayland-sessions; do
        if [ -d "$dir" ]; then
            VDAGENT=yes
        fi
    done
fi

os=$(uname -s 2>/dev/null) || os=unknown

if [ "$os" = FreeBSD ]; then
    has pkg || fail "pkg isn't installed: run 'pkg bootstrap' first"
    if [ "$VDAGENT" = yes ]; then
        say "spice-vdagent has no FreeBSD package, so it is left out."
    fi
    ASSUME_ALWAYS_YES=yes
    export ASSUME_ALWAYS_YES
    run pkg install -y qemu-guest-agent
    run sysrc qemu_guest_agent_enable=YES
    run sysrc -f /boot/loader.conf virtio_console_load=YES
    try kldload virtio_console
    run service qemu-guest-agent restart
    marker_dir=/var/db/$NAME
else
    packages=qemu-guest-agent
    if [ "$VDAGENT" = yes ]; then
        packages="$packages spice-vdagent"
    fi
    if has apt-get; then
        DEBIAN_FRONTEND=noninteractive
        export DEBIAN_FRONTEND
        run apt-get update
        run apt-get install -y $packages
    elif has dnf; then
        run dnf install -y $packages
    elif has yum; then
        run yum install -y $packages
    elif has zypper; then
        run zypper --non-interactive install $packages
    elif has pacman; then
        run pacman -Sy --noconfirm --needed $packages
    elif has apk; then
        run apk update
        run apk add $packages
    else
        fail "no known package manager (apt, dnf, yum, zypper, pacman, apk) was found: install qemu-guest-agent yourself"
    fi

    if has systemctl; then
        try systemctl enable qemu-guest-agent
        run systemctl restart qemu-guest-agent
        if [ "$VDAGENT" = yes ]; then
            try systemctl enable --now spice-vdagentd.socket
            try systemctl enable --now spice-vdagentd
        fi
    elif has rc-update; then
        run rc-update add qemu-guest-agent default
        run rc-service qemu-guest-agent restart
        if [ "$VDAGENT" = yes ]; then
            try rc-update add spice-vdagentd default
            try rc-service spice-vdagentd start
        fi
    else
        say "start qemu-guest-agent yourself, or restart the VM."
    fi

    # Shared folders: mounted at each boot, from the list the host gives.
    shares=/usr/local/sbin/$NAME-shares
    if [ "$DRY" = 1 ]; then
        printf '+ %s\n' "write $shares and its boot service"
    else
        mkdir -p /usr/local/sbin || fail "can't make /usr/local/sbin"
        cat >"$shares" <<'SHARES_SCRIPT_END' || fail "can't write $shares"
@SHARES@
SHARES_SCRIPT_END
        chmod 755 "$shares" || fail "can't make $shares runnable"
        if has systemctl; then
            cat >"/etc/systemd/system/$NAME-shares.service" <<UNIT_END || fail "can't write the shared folders service"
[Unit]
Description=$NAME shared folders
After=local-fs.target

[Service]
Type=oneshot
ExecStart=$shares
RemainAfterExit=yes

[Install]
WantedBy=multi-user.target
UNIT_END
            try systemctl daemon-reload
            try systemctl enable "$NAME-shares.service"
        elif has rc-update; then
            mkdir -p /etc/local.d
            printf '#!/bin/sh\nexec %s\n' "$shares" >"/etc/local.d/$NAME-shares.start" ||
                fail "can't write the shared folders boot script"
            chmod 755 "/etc/local.d/$NAME-shares.start"
            try rc-update add local default
        else
            say "run $shares at boot to mount the shared folders."
        fi
        # Mount them now too; a VM without shared folders has nothing to mount.
        try "$shares"
    fi
    marker_dir=/var/lib/$NAME
fi

marker=$marker_dir/tools-version
if [ "$DRY" = 1 ]; then
    printf '+ %s\n' "write $VERSION to $marker"
else
    mkdir -p "$marker_dir" || fail "can't make $marker_dir"
    printf '%s\n' "$VERSION" >"$marker" || fail "can't write $marker"
fi

say "version $VERSION is installed."
if [ "$VDAGENT" = yes ] && [ "$os" != FreeBSD ]; then
    say "log out and in again for clipboard sharing and display resizing."
fi
