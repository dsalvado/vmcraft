//! Commands the behaviour notes (`docs/behaviour/`) ask for that aren't written yet:
//! each is listed with the task that brings it (UI.2 to UI.9 in the execution plan),
//! so the window shows it greyed out with that reason and the CLI and MCP list it.

use super::Command;
use super::vm::planned;

pub fn commands() -> Vec<Command> {
    vec![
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
