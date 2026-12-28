# VM settings dialog

A dialog titled "Virtual Machine Settings" with two tabs, Hardware and Options. Each
tab has a list on the left with two columns (name and summary) and the selected item's
pane on the right, in boxed groups with titles. Along the bottom: OK, Cancel and Help.
Under the Hardware list: Add… and Remove (Remove is greyed out for devices that can't
be removed, such as memory and processors).
*vmcraft: the dialog, both pages and the two-column list are done, and so are Add
Hardware… and Remove (HW.5), greyed out unless the VM is shut down. Remove works on hard
disks, CD/DVD drives and network adapters. Since UI.10e (18 Dec 2026) the list is a white
bordered box with column headers (Device or Setting, then Summary), the selected row all
in white; the dialog, like every dialog, takes the window's theme (square buttons, the
blue selection); the Memory slider spans the pane. Kept different: the panes' groups are
titled sections with a rule rather than boxes with the title in the frame; the footer
has Close (changes apply with each pane's Apply) rather than OK, Cancel and Help; the
tabs are craft's. Since UI.11 (22 Dec 2026) Close never drops a change: with some not
applied it names them and asks Apply, Don't Apply or Keep Editing, and one pane's Apply
keeps what was typed in the others.*

## Hardware

### Memory

A number box in MB with up and down arrows ("must be a multiple of 4 MB"), and a
vertical slider from 4 MB to 128 GB on a doubling scale. Markers beside the slider
show three values with coloured squares in a legend: the maximum recommended memory
(beyond it the host may swap), the recommended memory for the guest OS, and the guest
OS's recommended minimum.
*vmcraft: Memory is done (HW.4), and the slider with its markers (UI.9): a horizontal
slider on a doubling scale up to this computer's memory, with marks at the guest OS's
minimum and recommended memory (from vmcraft's OS catalog, or by OS family) and at half
this computer's memory (where vmcraft starts to warn), named in a legend under it.*

### Processors

Number of processors and number of cores per processor (drop-downs), and the total
cores. Under "Virtualization engine": virtualize the CPU's virtualization extensions
(nested virtualization), and virtualize CPU performance counters.
*vmcraft: processors and CPU model are done (HW.4); cores per processor (a text box,
with the layout said in words), nested virtualization and performance counters are done
(UI.9). Nesting is offered only where this computer's KVM allows it; without a choice of
their own, both follow the CPU model (the host's model passes them). PERF.5 may later
set the layout to follow the host's.*

### Hard disk

The disk's file (read only), its current size, the host's free space and its maximum
size, whether space is preallocated and whether it is split into several files.
Utilities: Defragment, Expand… (grow the disk), Compact (give unused space back).
Advanced… (the bus and the disk mode).
*vmcraft: done (HW.2 and HW.5): each disk has a pane with its image, size, Expand (a new
size in GiB, never smaller) and Remove Disk, with a choice to delete the image too. Report as SSD and discard are vmcraft extras. Compact is done (UI.9): a button on the
disk's pane that rewrites the disk's current image without what reads as zeros, as a
job (snapshots' images and a linked clone's template stay as they are). Defragment has
no QEMU counterpart.*

### CD/DVD

"Device status": Connected, and Connect at power on. "Connection": use a physical
drive (a drop-down, "Auto detect") or use an ISO image file (a path with Browse…).
Advanced… (the bus).
*vmcraft: changing and ejecting the image is done (HW.1), also while the VM runs.
Connect at power on and this computer's own drive are done (UI.9): the drive's pane has
a "Connect at power on" check box (off, the drive starts empty and the image waits to
be put in) and a button for each of this computer's drives, listed by their model.*

### Network adapter

"Device status": Connected, Connect at power on. "Network connection": Bridged
(connected directly to the physical network, with "replicate physical network
connection state"), NAT (share the host's IP address), Host-only (a private network
shared with the host), Custom (a specific virtual network from a list), or a LAN
segment (from a list). Buttons: LAN Segments… and Advanced… (MAC address, bandwidth).
*vmcraft: done, with vmcraft's own modes (the VM's own NAT, shared NAT, host-only,
bridged, private networks) and port forwards; adding and removing adapters is done in the
engine (HW.3) and from Settings (HW.5). Connect at power on is done (UI.9): a check box on the adapter's pane; off, the
adapter starts with its cable out, and the device bar plugs it in.*

### USB controller

USB compatibility (a drop-down: USB 2.0, 3.x), and "Show all USB input devices".
*vmcraft: USB devices and rules are done (M6), and the USB version (UI.9): USB 3
(the default) or USB 2.0 for guests without USB 3 drivers. "Show all USB input
devices" has no counterpart: vmcraft lists every device in VM › Removable Devices.*

### Sound card

Device status (Connected, Connect at power on), the host's sound card (default or a
chosen one), and echo cancellation.
*vmcraft: sound on or off and the microphone are done, and so is choosing this
computer's output and input (UI.9), listed by the sound server's descriptions, with
"The system's default" first. A device another computer named, or one unplugged,
stays listed as "not on this computer now". Echo cancellation is left to the system's
sound server.*

### Display

3D graphics (accelerate 3D), monitors (use the host's setting, or a number of
monitors and a maximum resolution), and stretch mode (keep aspect ratio, or free).
*vmcraft: displays (number of monitors) are done. 3D graphics are a
prototype for Linux guests (GL.1), off unless turned on. Stretch is in the View menu and the toolbar (UI.4: Fit to
Window keeps the shape, Stretch Freely fills), for all VMs rather than per VM.*

### Add Hardware

A small wizard: "What type of hardware do you want to install?" A list of types with
icons on the left and an explanation on the right ("Add a hard disk."): hard disk,
CD/DVD drive, floppy drive, network adapter, USB controller, sound card, parallel port,
serial port, generic SCSI device, trusted platform module. Back, Next and Cancel.
*vmcraft: done (HW.5) as an Add Hardware pane in the list rather than a wizard: a choice
of hard disk (a new size or an image to copy, and the bus), CD/DVD drive (an optional
image) or network adapter (what it connects to). Floppy,
parallel and generic SCSI are left out; vmcraft's serial port and TPM are set at
creation.*

## Options

### General

The VM's name; the guest OS (a family by radio buttons, and a version from a list);
the working folder, where suspend and snapshot files go, with Browse….
*vmcraft: done (UI.8): the guest OS family and version change while the VM is shut
down; the pane shows the name, renamed from the VM menu. A separate folder for suspend
and snapshot files is left out: everything stays in the VM's folder.*

### Power

Enter full screen after powering on; close after powering off or suspending; report
battery information to the guest. "Power controls": what each toolbar power button
does (shut down or power off the guest, suspend, start up, restart), one drop-down
each.
*vmcraft: done (UI.8): full screen after powering on, and closing the tab after
powering off or suspending. Battery information and per-button power controls are
left out.*

### Shared folders

A warning that shared folders expose the host's files to programs in the VM; Disabled,
Always enabled, or Enabled until the next power off or suspend; a list of folders
(name, host path) with Add…, Remove and Properties.
*vmcraft: done (M6), on virtiofs.*

### Snapshots

"When powering off": just power off, revert to the snapshot, take a new snapshot, or
ask.
*vmcraft: done (UI.8): the engine reverts or takes the snapshot when the VM stops;
"ask" is a question in the window with Revert to Snapshot, Take Snapshot and Just
Power Off.*

### Automatic snapshots

Turn on automatic snapshots, with an interval (daily and so on) and the most automatic
snapshots to keep.
*vmcraft: done (UI.8): every 1 to 720 hours while the VM runs, keeping the newest 1
to 100 automatic snapshots (others are never touched); disk-only snapshots.*

### Guest isolation

Enable drag and drop; enable copy and paste.
*vmcraft: Share Clipboard is done, and files can be dropped on the console; turning
drag and drop off is done (UI.8).*

### Encryption

"This virtual machine is not encrypted. You can protect this virtual machine's data
and configuration with a password." An Encrypt… button.
*vmcraft: done (UI.8): QEMU's own LUKS disk encryption of a shut-down VM, with a random
key kept only in the OS keyring, and Remove Encryption. Unlike the reference it uses no
password of its own; the VM's settings stay readable. While encrypted, Suspend,
snapshots, clones, templates and moves are refused with the reason shown.*

### Guest tools

Synchronize the guest's time with the host; how the guest tools update (by hand,
automatically, or the application's default).
*vmcraft: the guest tools are done (M4); the time-sync switch is done (UI.8), through
the guest agent at each start and resume and every ten minutes. Tools updates by
themselves are left out: vmcraft never updates software by itself.*

### VNC connections

Let any VNC client reach the VM on a port of the host, with an optional password; a
warning that VNC is not encrypted.
*vmcraft: left out. vmcraft's VNC runs only on a private socket, never on the
network.*

### Metadata

Notes (free text); version, author, an appliance's web port, and the creation date.
*vmcraft: not planned yet (the summary page's Description would hold the notes).*

### Autologin

Log on to a Windows guest automatically. Not available for other guests ("you must be
running Windows 2000 or later").
*vmcraft: done (UI.8), for Windows guests while they run: set through the guest agent,
the password as Windows' own LSA secret (never plain text in the registry) and on the
host only in the OS keyring.*

### Advanced

Process priorities (with input grabbed and not); debugging information to gather;
allow memory page trimming; log the VM's progress periodically; use this VM as a
linked clone template; side-channel mitigations for one kind of host; firmware type
(BIOS or UEFI, and Secure Boot, with a warning that changing it may stop the guest
booting); where the VM's settings file and log are.
*vmcraft: templates are done (Make Template); the VM's logs are done (LOG.2).
Changing the firmware and Secure Boot after creation (with the warning; the UEFI
variables start afresh) and showing where the files are are done (UI.8). The rest has
no counterpart.*
