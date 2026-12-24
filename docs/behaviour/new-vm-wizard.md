# New VM wizard

How the reference product's New Virtual Machine wizard behaves, page by page, from
using it as a black box (screenshots taken 18 and 19 Dec 2026, kept locally and never
committed). Each note is followed, in italics, by what vmcraft does.

## The window

- One window for the whole wizard, of a fixed size, titled the same on every page.
- Every page but the first opens with a white band across the top: the page's title in
  bold and, below it and set in a little, the question the page asks. A thin rule
  separates the band from the page.
- The page's choices sit in titled group boxes.
- Along the bottom: Help on the left; Back, Next and Cancel on the right. The last page
  has Finish instead of Next.

*vmcraft (UI.12, 23 Dec 2026): the same window, band and group boxes, with the step
("Step 3 of 13") at the band's right. The window keeps its size from page to page.
There is no Help button yet, since vmcraft has no help pages; Back, Next or Finish, and
Cancel are craft's dialog buttons, in craft's order.*

## Welcome

- A tall branded panel down the left side; on the right a welcome title and "what type
  of configuration do you want?", with two choices, each with a line under it:
  **Typical (recommended)**, a VM in a few steps, and **Custom (advanced)**, for
  controller types, disk types and compatibility with older versions.

*vmcraft: a panel of its own, drawn in code (the product name over a deep blue and
three stacked screens), never the reference's artwork. Typical (recommended) and
Custom (advanced), each described under it. What this computer lacks (qemu-img,
virtio-win, swtpm) is said here.*

## Custom: compatibility

- Custom asks first which older versions of the product the VM must still open in.

*vmcraft: a Compatibility page (the oldest QEMU the VM starts on), shown only when this
QEMU offers more than one machine version.*

## Installing the operating system

- "Install from": the host's installer disc (greyed out with "No drives available"
  when there is none), an installer disc image file (a path and Browse), or "I will
  install the operating system later", which makes a blank disk.

*vmcraft: an installer ISO (path and Browse, with "A live ISO, which runs without a
disk" for Linux and BSD), a ready-made cloud image (vmcraft's own choice: downloaded
and checked here, set up by cloud-init), or "I'll install the operating system
later". The host's own disc drive is not offered here; Settings can give it to the VM
afterwards.*

## Guest operating system

- A group of families as choices, then a Version drop-down listing that family's
  systems, newest first, with an "Other" entry.

*vmcraft: the families (Linux, Windows, BSD, Other) and a Version list from vmcraft's
catalog, with "Other Linux" and so on at the end. With a cloud image, only systems
that have one are offered, and the download happens on this page.*

## Account (vmcraft only)

*vmcraft: for a cloud image (cloud-init) or a Windows ISO (an unattended install): the
account's name, Windows' password (made or the user's own), and in Custom the edition,
product key and Setup's language.*

## Name and location

- The VM's name (filled from the system chosen) and its folder, with Browse; a line
  says where the default folder is changed.

*vmcraft: the same two fields. The folder is the one the VM's own folder is made in.*

## Processors (Custom)

- Number of processors and cores per processor, each a drop-down, and the total.

*vmcraft: the same, with this computer's logical processors said below, and a
warning when the VM would get more.*

## Memory (Custom)

- A vertical slider on a doubling scale with marks for the guest's minimum, the
  recommended amount and the most recommended for this computer, a box for the exact
  amount (a multiple of 4 MB), and a legend of the three marks.

*vmcraft: the box and the Settings dialog's slider (UI.9), horizontal, with the same
three marks and legend.*

## Resource isolation (Custom, vmcraft only)

*vmcraft: the Regular and Isolated cards (M8.11, the user's pick B), moved from the
first page to their own page after Memory (decided 23 Dec 2026). Typical always makes a
Regular VM; Settings › Options › Resource isolation changes it later.*

## Network type (Custom)

- Bridged, NAT, host-only or no network, each with a line under it saying what the
  guest gets.

*vmcraft: Bridged, NAT (recommended), Host-only, Private and No network connection,
in its own words, then the network of that kind by name (NAT: the VM's own, or a
shared NAT network).*

## Controller and disk type (Custom)

- Two pages: the SCSI controller's model, then the disk's type (IDE, SCSI, SATA,
  NVMe), the recommended one marked.

*vmcraft: one Disk Type page (decided 23 Dec 2026), since QEMU's controllers come with
the bus: VirtIO SCSI (recommended), VirtIO block, NVMe and SATA, each described. SATA
is recommended for Windows when this computer has no virtio-win.*

## Disk (Custom)

- Create a new virtual disk, use an existing one, or use a physical disk (for advanced
  users, needs administrator rights).

*vmcraft: a new disk, a copy of an existing disk image (with cloud-init offered), or no
disk (for a live ISO). Physical disks are left out (decided 23 Dec 2026).*

## Disk size

- The maximum size, the size recommended for the system, "allocate all disk space
  now" with what it costs, and a choice between one file and the disk split into
  several.

*vmcraft: the size, the recommendation, and "Allocate all of the disk's room now"
(qemu-img's `falloc` preallocation) for a new disk. Splitting is left out (decided 23
Dec 2026): a qcow2 is one file that grows as it fills.*

## Disk file (Custom)

- The disk file's name, with Browse.

*vmcraft: where the disk will be, read-only: one qcow2 file in the VM's own folder,
which moves and copies with it.*

## Ready to create

- "The virtual machine will be created with the following settings": a white box of
  label and value rows (name, location, version, system, hard disk, memory, network,
  other devices), and Customize Hardware.

*vmcraft: the same table (with compatibility, install source, account, processors and
isolation too) and what else will happen under it. Customize Hardware makes the VM and
opens its Settings › Hardware (decided 23 Dec 2026), rather than a second hardware
editor inside the wizard. Finish makes it.*
