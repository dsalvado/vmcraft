# The OS catalog

The New VM wizard knows a list of operating systems: their defaults for processors,
memory, disk and firmware, and where vmcraft can download each one. Run
`vmcraft-cli catalog list` to see the list with every detail.

| Operating system | Catalog id | Ready-made image | Signature checked |
| --- | --- | --- | --- |
| Ubuntu 24.04 LTS, 26.04 LTS | `ubuntu-24.04`, `ubuntu-26.04` | yes | yes |
| Debian 13, 12 | `debian-13`, `debian-12` | yes | checksum only |
| Fedora 45 | `fedora-45` | yes | yes |
| AlmaLinux 10, 9 | `almalinux-10`, `almalinux-9` | yes | yes |
| Rocky Linux 10, 9 | `rocky-10`, `rocky-9` | yes | yes |
| openSUSE Leap 15.6 | `opensuse-leap-15.6` | yes | yes |
| FreeBSD 15.1, 14.5 | `freebsd-15.1`, `freebsd-14.5` | yes | checksum only |
| Windows 11, 10 | `windows-11`, `windows-10` | no: bring your own ISO | |
| Windows Server 2025, 2022 | `windows-server-2025`, `windows-server-2022` | no: bring your own ISO | |

An operating system that isn't listed still works: pick the nearest family (or
**Other**) on the wizard's Operating System page and install it from its ISO.

## Linux and BSD: ready-made cloud images

For these systems the wizard's Installing page offers **A ready-made cloud image**. A
cloud image is the publisher's own installed system, so a new VM is ready in a minute
or two.

How vmcraft downloads an image:

- only from the address in its catalog, over HTTPS;
- it checks the image against the publisher's checksum file, read from the publisher's
  own server;
- where the publisher signs that file, it also checks the signature against the
  publisher's key, which is built into vmcraft;
- a download that stopped partway resumes where it left off;
- vmcraft never runs anything it downloads. It only uses the image as the new VM's
  disk.

The image is kept, so the next VM of that system starts without downloading. Each VM
gets its own copy of the disk.

### The account vmcraft makes

A VM from a catalog image gets a cloud-init setup that vmcraft writes:

- **An account named after you.** You can choose another name in the wizard's Account
  page. Your vmcraft SSH key logs in to it. The key is kept only in your keyring.
- **An SSH host key that vmcraft made.** Connect Now checks the guest is the right one
  from the first connection.
- **A console password**, for logging in on the VM's screen. vmcraft offers it once:
  choose **Copy Password** under Console Sign-in on the VM's page, and store it
  somewhere safe. vmcraft then forgets it. SSH still uses only the key. If you don't
  want a console password, turn it off in the wizard and the account's password is
  locked.
- **The guest tools**, installed at the first boot.

### Your own disk image

In the wizard's Custom setup, the Disk page offers **Use a copy of an existing disk
image** (qcow2 or raw). For your own images cloud-init is off unless you turn it on.

## Installing from an ISO

Every Linux and BSD entry can also install from a live or installer ISO on this
computer. Choose **An installer disc image (ISO) on this computer** on the wizard's
Installing page, and install as you would on a real computer. For a live ISO, which runs
without a disk, tick **A live ISO, which runs without a disk**.

### Windows

vmcraft never downloads Windows: you bring the ISO. With a Windows ISO the install is
**unattended** by default. vmcraft answers Setup's questions for you:

- your computer's language and time zone;
- an account with a random password, kept only in your keyring. The VM page's
  **Windows Sign-in** shows the account, and **Copy Password** copies the password
  whenever you need it, for example for Remote Desktop. It stays kept.
  `vmcraft-cli vm password <bundle>` shows it too;
- the virtio drivers, loaded during Setup when virtio-win is installed;
- the guest tools and Remote Desktop, at the first logon.

The answers are on a small disk that exists only while the install runs. The VM's
bundle never holds the password.

- **Product key:** Microsoft's published setup key for the edition is used unless you
  give your own. It installs Windows unactivated; activate it with your own licence.
- **Evaluation media** from Microsoft's Evaluation Center take no product key. Tick
  **Microsoft's evaluation ISO (takes no product key)** in the wizard (`--evaluation` on
  the command line).
- Windows 11 needs UEFI with Secure Boot and a TPM. The catalog's defaults give it both,
  and swtpm must be installed.

Without virtio-win the VM gets a SATA disk and an e1000e network adapter, which Windows
has drivers for. Install virtio-win later and use **VM › Install Guest Tools** to get
the faster virtio devices.

**Installing Windows yourself.** Clear **Install Windows by itself (unattended)** to
answer Setup's questions yourself. On a VirtIO disk, vmcraft still gives Setup the
drivers: while the disk is empty, the VM starts with a small disk labelled `DRIVERS`
that only tells Setup where virtio-win's storage and network drivers are. Setup lists
the disk without **Load driver** and asks everything else as usual. Once Windows is on
the disk, later starts go without it. An NVMe or SATA disk needs no drivers at all.

## Where images are kept

Downloaded images go in vmcraft's image folder. **Edit › Preferences** shows the folder
and the images in it:

- **Use This Folder** puts them on a larger or external disk. With **Move the images
  already downloaded there too** ticked, the images move there: they are copied,
  checked, then deleted from the old folder. **Use the Default Folder** goes back.
- **Move … to Backup** frees an image's space. **Bring Back** returns it, once vmcraft
  has checked it still matches the checksum it was downloaded with.
- **Delete …** removes an image you don't need. It downloads again the next time it's
  used.

VMs never use these images directly, so you can move or delete an image without
harming any VM.
