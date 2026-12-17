//! Commands the behaviour notes (`docs/behaviour/`) ask for that aren't written yet:
//! each is listed with the task that brings it (UI.2 to UI.9 in the execution plan),
//! so the window shows it greyed out with that reason and the CLI and MCP list it.

use super::Command;
use super::vm::planned;

/// A planned command that names no VM.
fn planned_here(
    id: &'static str,
    label: &'static str,
    description: &'static str,
    task: &'static str,
) -> Command {
    Command {
        params: &[],
        ..planned(id, label, description, task)
    }
}

pub fn commands() -> Vec<Command> {
    vec![
        // UI.2: the library's right-click menu and what it offers.
        planned(
            "vm.rename",
            "Rename",
            "Gives the VM a new name; its folder keeps its name.",
            "UI.2",
        ),
        planned(
            "vm.open-folder",
            "Open VM Folder",
            "Shows the VM's bundle folder in the file manager.",
            "UI.2",
        ),
        planned(
            "vm.delete",
            "Delete from Disk",
            "Deletes the shut-down VM's bundle (disks, snapshots and logs) and removes it from the library.",
            "UI.2",
        ),
        planned(
            "library.favorite",
            "Mark as Favorite",
            "Keeps the VM at the top of the library.",
            "UI.2",
        ),
        // UI.3: power.
        planned(
            "vm.pause",
            "Pause",
            "Freezes the running VM in memory, without saving it to disk; again to let it run on.",
            "UI.3",
        ),
        planned(
            "vm.reset",
            "Reset",
            "Restarts the VM's virtual hardware at once, without asking the guest.",
            "UI.3",
        ),
        planned(
            "vm.power-on-firmware",
            "Power On to Firmware",
            "Starts the VM in its UEFI or BIOS setup screen.",
            "UI.3",
        ),
        // UI.4: the console.
        planned(
            "vm.screenshot",
            "Capture Screen",
            "Saves a picture of the VM's screen as a PNG file.",
            "UI.4",
        ),
        // UI.5: the summary page.
        planned(
            "vm.revert-current",
            "Revert to Snapshot",
            "Takes the VM back to its current snapshot, the one it last went back to or took.",
            "UI.5",
        ),
        planned(
            "vm.describe",
            "Edit Description",
            "Sets the VM's description, shown on its summary page.",
            "UI.5",
        ),
        // UI.7: finding VMs and upgrading them.
        planned_here(
            "vm.scan",
            "Scan for Virtual Machines",
            "Finds vmcraft VMs in a folder and its subfolders, to add them to the library.",
            "UI.7",
        ),
        planned(
            "vm.upgrade-machine",
            "Upgrade Machine Version",
            "Moves the shut-down VM to this QEMU's newest machine version (newer devices, and the clipboard kept by Suspend from 10.1).",
            "UI.7",
        ),
        // UI.8: Settings › Options.
        planned(
            "vm.set-guest-os",
            "Change Guest OS",
            "Changes the guest OS the VM is set up for, and so its defaults.",
            "UI.8",
        ),
        planned(
            "vm.set-firmware",
            "Change Firmware",
            "Switches the shut-down VM between UEFI and BIOS, and Secure Boot on or off; the guest may no longer boot.",
            "UI.8",
        ),
        planned(
            "vm.power-options",
            "Power Options",
            "Full screen after powering on, closing the tab after powering off, and what the toolbar's power buttons do.",
            "UI.8",
        ),
        planned(
            "vm.snapshot-on-power-off",
            "When Powering Off",
            "Just power off, revert to the snapshot, take a new snapshot, or ask.",
            "UI.8",
        ),
        planned(
            "vm.auto-snapshots",
            "Automatic Snapshots",
            "Takes snapshots on a schedule and keeps the most recent ones.",
            "UI.8",
        ),
        planned(
            "vm.drag-and-drop",
            "Drag and Drop",
            "Turns dropping files on the console on or off for this VM.",
            "UI.8",
        ),
        planned(
            "vm.time-sync",
            "Synchronize Time",
            "Keeps the guest's clock set from this computer's, through the guest tools.",
            "UI.8",
        ),
        planned(
            "vm.autologin",
            "Autologin",
            "Logs on to a Windows guest automatically; the password stays in the OS keyring.",
            "UI.8",
        ),
        planned(
            "vm.encrypt",
            "Encrypt",
            "Encrypts the VM's disks (QEMU's LUKS), with the key in the OS keyring.",
            "UI.8",
        ),
        // UI.9: Settings › Hardware extras.
        planned(
            "vm.disk-compact",
            "Compact Disk",
            "Gives the shut-down VM's unused disk space back to this computer.",
            "UI.9",
        ),
    ]
}
