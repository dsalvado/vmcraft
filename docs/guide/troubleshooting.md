# Troubleshooting

## How vmcraft tells you about a problem

When something fails, vmcraft shows a card in three parts: what happened, why, and what
to do.

- **Fix** runs the command that fixes it, where there is one. For example, it may open
  Check This Computer or the VM's Settings.
- **Details…** opens a dialog with the same words and the error's own text, behind
  **Show Details**. There:
  - **Help** opens this page at the section on the problem.
  - **Copy Details** copies everything, ready to paste into an issue.

On the command line the same words follow the error, with a link to the section here.
Through the host agent's API, a failed command's reply carries them as `problem`.

**Check This Computer** (Help menu, or `vmcraft-cli host readiness`) checks everything VMs
need and says how to fix what is missing. Start there when VMs won't run at all.

## Logs

| Log | Where | Open it with |
| --- | --- | --- |
| vmcraft's own (the app, the host agent, the command line) | `~/.local/state/vmcraft/logs/` | **Help › View vmcraft Log**, **Help › Open Log Folder** |
| Each VM's, one per run, the last four kept | `Logs/` in the VM's bundle | **VM › Manage › View VM Log**, **VM › Manage › Open VM Log Folder** |

A VM's log has the devices it started with, QEMU's events, the commands run on it, its
programs' error messages and how it ended. The log viewer colours entries by level and
can filter them.

Logs never hold passwords, keys or other secrets: commands are logged with their
arguments' names, never their values. A VM's logs stay behind when it moves to another
computer.

## Reporting a problem

Open an issue at <https://github.com/dsalvado/vmcraft/issues>. Include:

- what you did, what you expected and what happened;
- the text from **Copy Details**, if there was a card;
- the version and commit: `vmcraft-cli --version`, or Help › About vmcraft › System;
- the relevant part of the VM's log, or vmcraft's own log.

Report security problems privately, never in a public issue. See
[SECURITY.md](../../SECURITY.md).

`vmcraft-cli log unmapped-errors` lists the errors vmcraft met that have no plain
explanation yet. They are counted on this computer only and never sent anywhere.
Pasting them into an issue helps the list below grow.

## Problems and what to do

Each section is named by the problem's code, the one in the API's `problem.code`.

### newer-file

**A file comes from a newer version of this app.**

A newer vmcraft saved it in a format this one can't read, so it was left as it is.
Nothing was changed or lost. Update vmcraft through craft-launcher, or open the file on
the computer that saved it.

### kvm-off

**This computer's processor virtualization is off or missing.**

VMs run on KVM, which needs the processor's virtualization: Intel VT-x, or AMD-V (also
called SVM). There is no `/dev/kvm`.

1. Restart into the computer's firmware settings (BIOS or UEFI). The key is often F2,
   F10, F12 or Del at power on.
2. Turn on Intel Virtualization Technology (VT-x), or SVM Mode on AMD.
3. Save, restart, then choose **Check This Computer**.

If the setting is on and there is still no `/dev/kvm`, load the module:
`sudo modprobe kvm_intel` (or `kvm_amd`). Inside a VM, nested virtualization must be on
in the outer VM.

### kvm-access

**Your account isn't allowed to use KVM yet.**

`/dev/kvm` belongs to the `kvm` group, and your account isn't in it, or joined it since
you signed in. Check This Computer shows the command to add you; choose **Copy Command**,
or run:

```sh
sudo usermod -aG kvm "$USER"
```

Then sign out and back in, or restart. A new group applies only to new sessions.

### tpm-blocked

**The VM's TPM couldn't start.**

The TPM program (swtpm) was refused access to the VM's folder. On Ubuntu, swtpm's
security profile (AppArmor) allows only a few folders until vmcraft's rules are added.
Choose **Check This Computer**, then **Fix with One Password…**: it adds the rules to
`/etc/apparmor.d/local/usr.bin.swtpm` and reloads the profile. Until then, a VM with a
TPM shows this in its Compatibility section.

### disk-in-use

**A disk of this VM is in use by another program.**

Each disk is locked while it's open, so two programs can't write it at once. Another VM
using the same disk, a copy of this VM started elsewhere, or a disk tool such as
`qemu-img` or `qemu-nbd` has it open. Shut down the other VM or close the program, then
try again.

### disk-full

**The disk is full.**

The drive holding the VM, its images or its saved state has no room left to write. Free
some space on that drive, then try again. To give VMs more room:

- move downloaded OS images to another disk (**Edit › Preferences**);
- delete snapshots you don't need (**VM › Snapshot › Snapshot Manager**);
- give a VM's unused disk space back with **Compact** on its disk's page in Settings ›
  Hardware;
- choose a folder on a larger disk for new VMs.

Check This Computer warns when the folder for new VMs runs low.

### memory

**This computer doesn't have enough free memory for the VM.**

The VM's memory couldn't be reserved because other programs or VMs are using it. Close
other programs or VMs, or give this VM less memory in **Settings › Hardware › Memory**.
An isolated VM also needs its huge pages: see [Resource isolation](isolation.md#what-it-costs).

### port-in-use

**A port this VM uses is already taken.**

Another program on this computer already listens on a port given to the VM, usually a
port forward. Pick another **Port on this computer** on the adapter's page in Settings
› Hardware, or close the program using it. `ss -ltnp` lists the programs listening.

### passthrough

**A device couldn't be passed to the VM.**

Passing a device through needs the IOMMU on, and every device in its IOMMU group given
to the VM together. Turn on the IOMMU (Intel VT-d or AMD-Vi) in the firmware settings,
add `intel_iommu=on` (Intel) to the kernel's command line if your distribution needs it,
restart, then choose Check This Computer.

### machine-version

**This QEMU can't run the VM's virtual hardware version.**

The VM was made for a newer QEMU than the one installed here. VMs only move forward: a
newer QEMU runs older VMs, never the reverse. Install a newer QEMU, or start the VM on
the computer it came from. To make VMs that start on older QEMUs, choose an older
**Compatibility** in the New VM wizard's Custom setup.

### missing-part

**A program or part VMs need isn't installed.**

The VM uses something this computer's installation doesn't have: a QEMU module, a
device, UEFI firmware or a helper program. Check This Computer lists what's missing and
the package that provides it. On Ubuntu and Debian, QEMU's display and USB modules come
in separate packages, such as `qemu-system-modules-opengl`.

### helper-missing

**The system helper isn't ready.**

Networks other than the VM's own NAT, USB devices and isolation go through the network
helper, `vmcraft-netd`, a small system service. It isn't installed, isn't running, or is
older than this vmcraft. Choose **Check This Computer**, then **Fix with One Password…**
to install or update it. To see why it stopped:

```sh
systemctl status vmcraft-netd
journalctl -u vmcraft-netd -n 50
```

### not-allowed

**An administrator's permission wasn't given.**

Changing networks or devices for the whole computer asks for an administrator's
password, and it wasn't entered, or the account can't act as an administrator. Try again
and enter the password when asked, or ask an administrator. Connecting a VM to a network
or a device an administrator allowed before asks for nothing.

### bad-image

**A disk image can't be read.**

The file is damaged or incomplete, isn't a disk image, or the base disk a linked clone
needs has moved. Check the file copied in full (compare its size or checksum with the
original). For a linked clone, put its template back where it was. **VM › Manage › Check
Files** checks every file the VM uses.

### drive-error

**The drive reported a read or write error.**

The storage holding the VM failed an operation. This can mean a failing drive, or an
external disk that came loose. Check the drive is connected and healthy (`sudo dmesg`
shows the kernel's messages, and your disk tool shows its health), then try again. Copy
anything important off a failing drive first.

### read-only

**The drive is read-only.**

The drive holding the VM is mounted read-only, so nothing can be written to it. Some
systems mount a drive read-only after an error. Mount the drive for writing, or move the
VM to another drive.

### open-files

**Too many files are open.**

vmcraft reached the computer's limit on open files, often with many VMs or disks
running. Shut down VMs you aren't using. To raise the limit for the host agent, add
`LimitNOFILE=65536` to its service with `systemctl --user edit vmcraft-agent`, then
restart it.

### usb-open

**The USB device couldn't be connected.**

QEMU couldn't open the device: it may have been unplugged, or the computer may not allow
it. Unplug the device, plug it back in, then connect it again from **VM › Removable
Devices**. If it was never allowed for VMs, choose **Allow …** there first. See
[USB devices](shared-folders-and-usb.md#usb-devices).

### device-busy

**A device is busy.**

Another program, another VM or this computer's own driver is using the device. Close what
is using it, or disconnect it from the other VM, then try again. For a USB stick, unmount
it on this computer first.

### qemu-slow

**QEMU didn't answer in time.**

QEMU is busy, often writing the VM's disks to a slow drive, or has stopped responding.
Wait a moment and try again. If it keeps happening, choose **Show the VM's Log**, which
says what QEMU was doing. VMs on network shares or USB drives answer more slowly.

### qemu-stopped

**QEMU stopped unexpectedly.**

The program running the VM ended before it finished what it was asked to do. Choose
**Show the VM's Log**: its last entries have QEMU's own words, and how it ended.
Then start the VM again. If it stops again the same way, report it with that part of the
log.

### no-guest-tools

**The guest tools didn't answer.**

This needs the guest tools running inside the VM: addresses, clean restarts, copying
files in, shared folders and clock sync all use them. They aren't installed, haven't
started yet, or the guest is busy. Choose **Install Guest Tools** to install them, or
wait for the guest to finish starting, then try again. In a Linux guest,
`systemctl status qemu-guest-agent` shows whether the agent runs.

### certificate

**A server's certificate couldn't be verified.**

Downloads are refused unless the server proves who it is, and vmcraft never falls back
to an unchecked connection. This computer's date may be wrong, or something on the
network, such as a captive portal or a proxy, is in the way. Check the date and time and
the network, then try again.

### no-dns

**A server's name couldn't be found.**

This computer couldn't look up the server's address: it may be offline, or its name
servers aren't answering. Check the internet connection, then try again.

### no-connection

**A connection couldn't be made.**

The other end didn't answer or refused: the network may be down, or the service isn't
running. For Connect Now, check the guest has finished starting and runs its SSH server
or Remote Desktop. Check the network connection, then try again.

### access-denied

**Access to a file or device was refused.**

Your account isn't allowed to read or write something the VM uses: a disk image, an ISO,
a shared folder or a device. Check who owns the file and its permissions (`ls -l`), or
move it to a folder you own. Files copied as root are a common cause.

### missing-file

**A file the VM uses is missing.**

It was moved, renamed or deleted, or it's on a drive that isn't connected. Put it back or
connect the drive, or pick the file again in the VM's Settings: an ISO in the CD/DVD
drive's page, a disk in the disk's page. **VM › Manage › Check Files** lists every file
the VM needs and whether it's there.
