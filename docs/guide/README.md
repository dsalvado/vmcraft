# vmcraft user guide

vmcraft runs virtual machines (VMs) on your Linux computer. It uses QEMU with KVM
underneath. Each VM is a folder of its own, a *bundle*, and the library on the left of
the window lists the VMs you have opened.

This guide is for people who use vmcraft. If you build vmcraft or work on it, read
[BUILDING.md](../../BUILDING.md) instead.

## Pages

1. [Getting started](getting-started.md): what your computer needs, the first launch,
   and your first VM.
2. [The OS catalog](os-catalog.md): the operating systems vmcraft can download and
   install for you, and installing from your own ISO.
3. [Networks](networks.md): NAT, bridged, host-only and private networks, port
   forwards, and **Connect Now**.
4. [Shared folders and USB devices](shared-folders-and-usb.md): sharing your folders
   with a VM, and giving a VM a USB device.
5. [Moving VMs, OVA and other VM software](moves-and-ova.md): moving a VM to another
   computer, and importing and exporting VMs other programs use.
6. [Resource isolation](isolation.md): Regular and Isolated VMs, and what an isolated
   VM gets.
7. [Troubleshooting](troubleshooting.md): what an error message means and what to do,
   where the logs are, and how to report a problem.
8. [Known issues](known-issues.md): what doesn't work yet in this release, and what
   to do meanwhile.

## Opening this guide

- In the app, choose **Help › vmcraft Help** (F1).
- When an error card appears, choose **Details…**, then **Help**: the guide opens at the
  section on that error.
- The packages also install these pages in `/usr/share/doc/vmcraft/guide/`.

## Words used here

| Word | Meaning |
| --- | --- |
| Host | Your computer, the one vmcraft runs on. |
| Guest | The operating system inside a VM. |
| Bundle | A VM's folder (`<name>.vmcraft`): its settings, disks, snapshots and logs. |
| Library | The list of VMs on the left. Removing a VM from the library keeps its bundle. |
| Guest tools | Programs vmcraft puts inside a guest so the two can work together: addresses, clipboard, shared folders, clean shutdown. |
| Host agent | `vmcraft-agent`, a background program that keeps VMs running when the window is closed. |
| Network helper | `vmcraft-netd`, a small system service for the tasks that need an administrator: networks, USB devices and isolation. |
