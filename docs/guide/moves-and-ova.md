# Moving VMs, OVA and other VM software

## Moving a VM to another computer

A move writes the VM as one file, a package (`<name>.vmcraftpkg`), which you carry to the
other computer. The two computers never talk to each other over the network: copy the
package with a USB drive, a network share or a synced folder.

### On this computer: Move to Another Host

1. Shut the VM down.
2. Choose **VM › Manage › Move to Another Host**.
3. Pick the **Folder for the package**. The package is named after the VM.
4. For a linked clone, choose **Make it stand alone** (the default: a larger package,
   and the other computer needs nothing else) or **Bring its template along**.
5. A suspended VM can't move with its saved memory, because another computer's QEMU
   can't load it. Tick **Discard the saved state (as after a power cut)** to move it
   anyway.
6. Choose **Move**.

The move runs in the background, with its progress in the status bar, and you can cancel
it. A cancelled move leaves no package behind. The package holds the VM's snapshots and
a SHA-256 checksum of every file.

The VM stays here, **marked moved away**. It can't start or change, so two copies never
run with the same network addresses. Once it runs on the other computer, remove it here
(**VM › Manage › Delete**). To use it here again instead, choose **VM › Manage › Take
Move Back**.

### On the other computer: Move In

1. Choose **File › Move In from Another Host**.
2. Pick the package and choose **Check Package**. The form says what the package holds
   and what the VM becomes here before anything is unpacked: its networks, its template,
   and anything this computer can't give it.
3. Choose the **Folder for the VM**. If you leave it empty, the VM goes where new VMs go.
4. For each network the VM's adapters use, keep it, make it from the package's
   definition, map it to one of this computer's networks, or disconnect the adapter.
5. Choose **Move In**.

Every file is checked against its checksum as it is unpacked. The VM keeps its network
(MAC) addresses. If the move fails or you cancel it, nothing is left behind.

If a copy of this VM is already in the library, for example one that moved away from
here earlier, tick **Replace the copy in the library** to replace it.

### Will it run here?

Each VM page has a **Compatibility** section. It lists what this computer gives the
VM, need by need, in three groups:

- **Blocks the start**: the VM can't start until this is fixed. Examples are a machine
  version newer than this QEMU, or a TPM without swtpm.
- **Runs without**: the VM starts, but without this, for example a USB device or a
  shared folder that isn't here.
- **Worth knowing**: notes, such as a different processor.

Moving to a computer with a different processor works best when the VM's **CPU model**
(Settings › Hardware › Processors) is an x86-64 level, such as **x86-64-v2 (movable to
most computers)**, rather than **This computer's CPU (fastest)**.

VMs only move forward. A newer QEMU runs VMs made for an older one, but not the reverse.
VMs whose machine version this QEMU deprecates get a note pointing to **VM › Manage ›
Upgrade Machine Version**.

## Importing from other VM software

### OVA and OVF

**File › Import OVA or OVF** imports a VM another program exported.

1. Pick the `.ova` or `.ovf` file and choose **Check File**. The form lists what the
   import makes: processors, memory, firmware, disks, CD/DVD drive and network
   adapters, and any device it leaves out.
2. Choose the devices: **Devices the guest has drivers for** (the default, so the
   guest boots as before) or **virtio devices** (faster, for guests with virtio
   drivers).
3. Tick **Keep the network addresses (MAC) from the file** if the guest's setup depends
   on them. Otherwise the VM gets new ones.
4. Choose **Import**.

Every file is checked against the package's manifest when it has one. Each disk is
checked, then converted to qcow2. Adapters start on the VM's own NAT.

### A VM folder with a `.vmx` file

**File › Import .vmx Folder** imports a shut-down VM that another program keeps in a
folder with a `.vmx` file. **File › Open VM Bundle** on such a folder opens the same
form.

- Windows guests keep their disk controller and network adapter models, so they boot
  without new drivers. Linux and BSD guests get SATA disks and virtio-net.
- Disks split into several files, and disks with snapshots, are read file by file.
  Each disk is converted as the guest sees it now; the snapshots stay behind.
- Encrypted, suspended and running VMs are refused, with the reason.
- The original folder is only read, never changed.

### A vmcraft bundle from elsewhere

**File › Import VM Folder** copies a vmcraft bundle from another folder, drive or
computer into a folder you choose. **File › Open VM Bundle** (Ctrl+O) adds a bundle to
the library where it is, without copying it. **File › Scan for Virtual Machines**
finds the bundles in a folder and its subfolders.

## Exporting to an OVA

**File › Export to OVA** writes the shut-down VM as
`<name>.ova` for other VM software:

- an OVF 1.0 descriptor and a SHA-256 manifest;
- each disk as a stream-optimized VMDK, with its snapshots merged in. The VM here keeps
  its snapshots;
- every disk and the CD/DVD drive on one SATA controller, and the network adapters as
  E1000, MAC addresses kept, which other programs import without trouble.

The TPM, shared folders and USB devices stay with the VM here; the result says so.
