# Shared folders and USB devices

## Shared folders

A shared folder lets the guest read, and optionally write, a folder on this computer.
vmcraft shares folders through `virtiofsd`, a separate program that craft-launcher or
your distribution installs. Check This Computer says whether it's there.

### Sharing a folder

1. Shut the VM down.
2. Open **VM › Settings › Options › Shared folders**.
3. Under **Add a folder**, pick the **Folder on this computer**. You can also give a
   **Name in the guest**; if you leave it blank, the folder's own name is used.
4. Tick **Read-only** if the guest shouldn't change anything. This needs virtiofsd
   1.11 or newer.
5. Choose **Add Folder**, then OK.

### In the guest

- **Linux** guests with the guest tools mount each folder at `/mnt/shared/<name>` at
  every start.
- **Windows** guests mount each folder on a drive letter through WinFsp. Install WinFsp
  in the guest yourself; vmcraft doesn't download it.
- To mount the folders in a running guest without restarting it, run
  `vmcraft-cli vm mount-shares <bundle>`.

### What changes

A VM with shared folders can't be suspended or have snapshots with memory, because part
of its state is kept outside the VM. vmcraft turns these off and shows why. Snapshots of
the disks still work, as do shutting down and restarting.

virtiofsd always runs in its own sandbox. The guest reaches only the folders you shared.

## USB devices

A VM can use a USB device plugged into this computer: a stick, a security key, a
serial adapter. While the VM has it, this computer can't use it.

### Allowing a device once

Giving a device to a VM goes through vmcraft's network helper. The first time, an
administrator allows that device:

1. Start the VM, then choose **VM › Removable Devices**.
2. Find the device and choose **Allow …**. Your system asks for an administrator's
   password.

The device is remembered by its vendor and product ids, and its serial number where it
has one. After that, connecting it asks for nothing, on any VM of this computer.

### Connecting and disconnecting

In **VM › Removable Devices**:

- **Connect …** gives the device to the running VM. It's the VM's alone until you choose
  **Disconnect …**, unplug it, or the VM stops.
- **Connect … automatically** adds a rule. The device is then connected each time the
  VM starts, and whenever it's plugged in while the VM runs. Rules are kept with the VM
  and move with it, but each computer still allows the device itself.

The console's device bar shows the VM's USB devices too.

The USB controller's page in **VM › Settings › Hardware** chooses **USB 3** (the
default) or **USB 2.0** for guests without USB 3 drivers.

### What changes

A VM can't be suspended while it has host USB devices: disconnect them first.

To stop allowing a device, run `vmcraft-cli host usb-forget`. This asks for an
administrator's password. A VM that has the device now keeps it until it's
disconnected.
