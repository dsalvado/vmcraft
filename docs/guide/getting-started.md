# Getting started

## What your computer needs

- **Linux on a 64-bit Intel or AMD processor** with hardware virtualization (Intel VT-x
  or AMD-V) turned on in the firmware settings. Windows and macOS hosts come in later
  versions.
- **QEMU 8.2 or newer** (Ubuntu 24.04 ships 8.2). vmcraft drives QEMU as a separate
  program and doesn't include it.
- **Recommended:** UEFI firmware (OVMF), which UEFI VMs and Windows 11 need; swtpm, for
  a VM's TPM; free disk space where your VMs go.
- **Optional:** virtio-win, for Windows guests' fast drivers and guest tools;
  virtiofsd, for shared folders.

craft-launcher installs these as separate packages. The deb and rpm packages recommend
them, so your package manager offers them too.

## Getting the parts vmcraft uses

Your distribution packages every part except virtio-win. Set Up This Computer shows the
command for your distribution, with **Copy Command**. The commands are:

| Part | Ubuntu and Debian | Fedora | openSUSE |
| --- | --- | --- | --- |
| QEMU | `sudo apt install qemu-system-x86` | `sudo dnf install qemu-kvm` | `sudo zypper install qemu-x86` |
| qemu-img | `sudo apt install qemu-utils` | `sudo dnf install qemu-img` | `sudo zypper install qemu-tools` |
| UEFI firmware | `sudo apt install ovmf` | `sudo dnf install edk2-ovmf` | `sudo zypper install qemu-ovmf-x86_64` |
| swtpm | `sudo apt install swtpm swtpm-tools` | `sudo dnf install swtpm swtpm-tools` | `sudo zypper install swtpm` |
| virtiofsd | `sudo apt install virtiofsd` | `sudo dnf install virtiofsd` | `sudo zypper install virtiofsd` |

Other distributions use the same names or similar ones. After installing, choose
**Check Again**.

**virtio-win** is published by the virtio-win project as an ISO. Download the stable
ISO from [their page](https://github.com/virtio-win/virtio-win-pkg-scripts/blob/master/README.md),
then choose it in **Edit › Preferences**. vmcraft never downloads it itself.

## Installing vmcraft

Install vmcraft through craft-launcher, or download a package from the
[releases page](https://github.com/dsalvado/vmcraft/releases):

| Package | For |
| --- | --- |
| `.deb` | Debian, Ubuntu and the distributions built on them |
| `.rpm` | Fedora, openSUSE, RHEL and their relatives |
| `.AppImage` | any other distribution as new as Ubuntu 24.04 |

The deb and rpm install the programs in `/opt/vmcraft/bin` and start the network helper.

To check a download, run `vmcraft-cli verify <file>` next to the release's
`SHA256SUMS` and `SHA256SUMS.sig`. It checks the maintainers' signature, then the
file's checksum. vmcraft never updates itself: craft-launcher does that.

## The first launch: Set Up This Computer

At its first launch vmcraft opens **Set Up This Computer**. This screen lists what VMs
need and what is missing. You can open it again later from **Help › Check This
Computer**.

- **Fixed with one password**: these items need an administrator once, for example the
  network helper and the TPM program's security rules on Ubuntu. Choose **Fix with One
  Password…**. vmcraft explains each item before your system asks for the password.
- **Other items** show what to do: a package to install, or a command to run. For a
  package, the command for your distribution comes first and the others' below it;
  **How to Get It** opens [the list](#getting-the-parts-vmcraft-uses), and
  **Download Page** opens virtio-win's publisher's page. Choose **Copy Command** to
  copy a command. If you were just added to the `kvm` group, sign out and
  back in.
- **Default networks**: a host-only network (`host-only`: VMs and this computer) and a
  shared NAT network (`shared-nat`: VMs reach the internet and see each other), to
  choose in the New VM wizard. **Fix with One Password…** makes them too; on a computer
  already set up, choose **Make Networks**, which needs no password. Each VM's own NAT
  works without them.
- **Check Again** reads everything afresh. **Create a Virtual Machine…** opens the New
  VM wizard once VMs can run here. **Later** closes the screen.

The same checks are available in a terminal: `vmcraft-cli host readiness`.

### The background service

The host agent, `vmcraft-agent`, keeps VMs running when the window is closed. It can
also start chosen VMs with the computer and shut them down cleanly when the computer
shuts down. To turn it on for your account, run:

```sh
vmcraft-agent --install-service
```

Set Up This Computer shows this command. To turn the service off, run
`vmcraft-agent --remove-service`. Do this before you remove the package.

## Your first VM

Choose **File › New Virtual Machine** (Ctrl+N).

- **Typical** asks only where the operating system comes from, a name and folder, and a
  disk size. The OS's defaults decide the rest.
- **Custom** also asks about compatibility, processors, memory, resource isolation, the
  network and the disk.

The operating system can come from three places:

1. **A cloud image from the catalog.** vmcraft downloads it, checks it, and sets up an
   account for you. Linux and BSD only. See [The OS catalog](os-catalog.md).
2. **An installer ISO on this computer.** Windows installs answer Setup's questions
   for you. Other systems install as usual.
3. **Later.** The VM starts with an empty disk and you add an ISO yourself.

When you choose **Finish**, vmcraft makes the VM and opens its tab. Choose **Customize
Hardware…** instead to make the VM and go straight to its Settings.

## The VM page

Each VM has a tab with its summary page:

- **Power On** (Ctrl+B), and the power menu beside it: Shut Down, Suspend, Restart,
  Power Off, Reset, Pause.
- The screen preview. Click it to open the console. Click the console's screen (or
  press **Ctrl+G**) and the keyboard and mouse go to the guest; the pointer stays on
  the screen until you press and release **Ctrl+Alt**.
- In the console, the screen is scaled to fit the tab. Once the guest tools are in,
  the guest also takes the tab's size (View › Resize Guest to Window); until then it
  keeps its own, so an installer's screen is never cut off.
- **Devices**: click one to change it in Settings.
- **Network**: the guest's IP addresses with copy buttons, and **Connect Now**
  (Ctrl+Shift+C), which opens SSH for Linux and BSD guests and Remote Desktop for
  Windows guests.
- **Compatibility**: what this computer gives the VM, and anything that stops it from
  starting.

**VM › Settings** (Ctrl+D) has two tabs. **Hardware** covers memory, processors,
disks, CD/DVD drives, network adapters, display, sound and USB. **Options** covers the
guest OS, power, snapshots, shared folders, guest tools, isolation and more. Settings
keeps your changes until you choose OK or Cancel. Most hardware changes need the VM to
be shut down.

### Guest tools

Install the guest tools from **VM › Install Guest Tools**. With the tools in, vmcraft
shows the guest's addresses, shuts the guest down cleanly, shares the clipboard (text
only) and mounts shared folders. Windows guests get their drivers from virtio-win.
Linux and BSD guests from the catalog get the tools at their first boot.

In Windows, the tools are QEMU's guest agent, which vmcraft talks to. Install them by
running `virtio-win-guest-tools.exe` from the virtio-win disc as an administrator: it
installs the drivers, the VirtIO Serial driver the agent talks through, and the agent.
The driver package on its own (`virtio-win-gt-x64.msi`) doesn't include the agent, so
the VM page keeps saying the tools are missing. To check in Windows, the **QEMU Guest
Agent** service should be running in Services, and Device Manager should show **VirtIO
Serial Driver** under System devices. If you put the virtio-win ISO in a CD/DVD drive
yourself, Install Guest Tools uses it.

### Snapshots

**VM › Snapshot › Take Snapshot** saves the disks, and a running VM's memory. Open
**VM › Snapshot › Snapshot Manager** (Ctrl+M) to go back to a snapshot or delete one.
Settings › Options › Snapshots can take snapshots on a schedule, or when the VM powers
off.

## Using the command line

Everything the window does is also a command. Run `vmcraft-cli help` to list the
commands, and `vmcraft-cli help vm create` to read about one. For example:

```sh
vmcraft-cli catalog download debian-13
vmcraft-cli vm create ~/VMs "Test" --os debian-13
vmcraft-cli vm power-on ~/VMs/Test.vmcraft
vmcraft-cli vm connect ~/VMs/Test.vmcraft
```

With the background service running, VMs keep running after the command returns.
