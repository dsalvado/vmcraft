//! Commands on virtual machines.

use std::path::Path;

use std::time::{SystemTime, UNIX_EPOCH};

use bundle::{Bundle, SuspendInfo, folder_name_for};
use serde_json::{Map, Value, json};
use spec::{
    Arch, Cdrom, Cpu, Disk, DiskBus, Firmware, GuestFamily, GuestOs, Isolation, MacAddress,
    Machine, MachineType, NetworkAttachment, Nic, NicModel, SPEC_VERSION, SsdReport, VmSpec,
};
use uuid::Uuid;

use super::library;
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::cloud_init;
use crate::disk::{create_disk_with, image_format, import_disk};
use crate::launcher;
use crate::snapshot::{Repaired, memory_blocker, repair};

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");
const BUNDLE_PARAMS: &[ParamSpec] = &[BUNDLE];
const DESCRIBE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "description",
        ParamKind::Paragraph {
            max_len: spec::MAX_DESCRIPTION_CHARS,
        },
        "The VM's description; empty to remove it.",
    ),
];
const GENERALIZE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "user",
        ParamKind::Text { max_len: 32 },
        "The account clones get; by default the unattended install's (which clones log on to with its password), else your user name (made new in each clone).",
    ),
];

const GRAPHICS_3D_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "on",
        ParamKind::Bool,
        "Whether the guest's 3D graphics are drawn by this computer's GPU.",
    ),
];

const MICROPHONE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "on",
        ParamKind::Bool,
        "Whether the guest gets this computer's microphone.",
    ),
];

const DISPLAYS_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "count",
        ParamKind::Integer {
            min: 1,
            max: spec::MAX_DISPLAYS as u64,
        },
        "How many displays the guest gets.",
    ),
];

const DROP_FILE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "file",
        ParamKind::Path,
        "The file on this computer to copy into the guest.",
    ),
    ParamSpec::optional(
        "folder",
        ParamKind::Text { max_len: 1024 },
        "The folder in the guest to copy it to, absolute. By default the drop folder in /var/tmp (in C:\\Users\\Public\\Downloads on Windows guests), made when missing.",
    ),
];

const TOOLS_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "refresh",
        ParamKind::Bool,
        "Ask the guest agent again instead of using what it said earlier in this run.",
    ),
];

const VIRTIO_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "on",
        ParamKind::Bool,
        "Choose virtio devices (true, the default), or take the choice back (false).",
    ),
];

const TOOLS_DISK_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "disk",
        ParamKind::Choice(&["virtio-win", "linux", "none"]),
        "What to put in the tools drive: virtio-win (drivers, guest agent and spice-vdagent for Windows guests), linux (an install.sh that installs the guest agent and spice-vdagent from the packages of a Linux or BSD guest), or none to empty it. Leave it out to say what is in it.",
    ),
];

const CANCEL_TRANSFER_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "id",
        ParamKind::Integer {
            min: 1,
            max: u64::MAX,
        },
        "The copy's id, as vm.drop-file and vm.transfers give it.",
    ),
];

const CLIPBOARD_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "on",
        ParamKind::Bool,
        "Whether the VM shares the clipboard with its console.",
    ),
];

const GUESTS: &[&str] = &["linux", "windows", "bsd", "other"];
const FIRMWARE: &[&str] = &["bios", "uefi", "uefi-secure-boot"];
const CPU_MODELS: &[&str] = &["host", "x86-64-v2", "x86-64-v3", "x86-64-v4"];

const CREATE_PARAMS: &[ParamSpec] = &[
    ParamSpec::required(
        "folder",
        ParamKind::Path,
        "The folder to create the VM's bundle in; made when missing.",
    ),
    ParamSpec::required("name", ParamKind::Text { max_len: 100 }, "The VM's name."),
    ParamSpec::optional(
        "os",
        ParamKind::Text { max_len: 64 },
        "An operating system from catalog.list, by id (such as debian-13): its family and defaults (guest, cpus, memory-mib, disk-gib, firmware, tpm) are used where those aren't given, and the spec records it. A Linux or BSD one given no iso or disk-image starts from its downloaded cloud image (catalog.download fetches it first), with cloud-init on and the guest tools installed at its first boot.",
    ),
    ParamSpec::with_default(
        "guest",
        ParamKind::Choice(GUESTS),
        "linux",
        "The guest operating system family. A Windows VM gets virtio devices, with virtio-win in its tools drive at start, when this host has virtio-win; else a SATA disk and an e1000e adapter.",
    ),
    ParamSpec::with_default(
        "memory-mib",
        ParamKind::Integer {
            min: 16,
            max: 16 * 1024 * 1024,
        },
        "2048",
        "Memory in MiB.",
    ),
    ParamSpec::with_default(
        "cpus",
        ParamKind::Integer { min: 1, max: 1024 },
        "2",
        "Number of virtual CPUs.",
    ),
    ParamSpec::optional(
        "cores-per-socket",
        ParamKind::Integer { min: 1, max: 1024 },
        "Cores in each virtual processor (socket); it must divide cpus. Without it, QEMU's own layout.",
    ),
    ParamSpec::with_default(
        "cpu-model",
        ParamKind::Choice(CPU_MODELS),
        "host",
        "host is fastest; an x86-64 level keeps the VM movable between different hosts.",
    ),
    ParamSpec::optional(
        "machine-version",
        ParamKind::Text { max_len: 16 },
        "The QEMU machine version, such as 8.2: the oldest QEMU the VM will start on. Without it, this QEMU's newest. A newer QEMU runs older machine versions, never the reverse. host.info lists the choices.",
    ),
    ParamSpec::with_default(
        "disk-gib",
        ParamKind::Integer { min: 0, max: 65536 },
        "64",
        "Size of the first disk in GiB; 0 creates the VM without a disk.",
    ),
    ParamSpec::optional(
        "disk-bus",
        ParamKind::Choice(&["virtio-scsi", "virtio-blk", "nvme", "sata"]),
        "How the first disk connects: virtio-scsi (the default; reports SSDs), virtio-blk, nvme or sata (which every guest has drivers for; the default for Windows without virtio-win).",
    ),
    ParamSpec::with_default(
        "allocate",
        ParamKind::Bool,
        "false",
        "Reserve the new disk's whole size on this computer now, instead of as the guest fills it. Not with disk-image.",
    ),
    ParamSpec::with_default(
        "network",
        ParamKind::Text { max_len: 64 },
        "nat",
        "What the VM's network adapter connects to: nat (its own NAT, the default), disconnected (no network), or one of this host's networks by name (network.list).",
    ),
    ParamSpec::with_default(
        "firmware",
        ParamKind::Choice(FIRMWARE),
        "uefi",
        "The firmware the VM boots with.",
    ),
    ParamSpec::with_default(
        "tpm",
        ParamKind::Bool,
        "false",
        "Give the VM a TPM 2.0 (Windows 11 needs one).",
    ),
    ParamSpec::optional(
        "iso",
        ParamKind::Path,
        "An installer image to insert in the CD/DVD drive.",
    ),
    ParamSpec::optional(
        "disk-image",
        ParamKind::Path,
        "Start from this disk image (qcow2 or raw, such as a Linux cloud image) instead of an empty disk; it is copied, and grown to disk-gib when that is larger.",
    ),
    ParamSpec::with_default(
        "cloud-init",
        ParamKind::Bool,
        "false",
        "Give the VM a cloud-init seed with an account your vmcraft SSH key logs in to and a host key vmcraft knows, for a cloud image (disk-image). On by default for a catalog OS's cloud image, off otherwise. Not for Windows guests.",
    ),
    ParamSpec::optional(
        "guest-user",
        ParamKind::Text { max_len: 32 },
        "With cloud-init or an unattended Windows install, the account's name; by default your own user name.",
    ),
    ParamSpec::with_default(
        "console-password",
        ParamKind::Bool,
        "true",
        "With cloud-init, give the account a random password for logging in at the console (SSH still takes the key only). The seed holds only its hash; the password is kept in your keyring until you copy it: vm.password shows it, vm.forget-password forgets it. Off: the account's password is locked.",
    ),
    ParamSpec::optional(
        "unattended",
        ParamKind::Bool,
        "Install Windows from the iso without questions: an answer disk sets up the account (its password is made and kept in your keyring), this computer's language and time zone, the virtio drivers and, at first logon, the guest tools and Remote Desktop. On by default for a catalog Windows OS given an iso.",
    ),
    ParamSpec::optional(
        "edition",
        ParamKind::Text { max_len: 100 },
        "With unattended, the edition to install, as the ISO names it (such as Windows 11 Pro); by default the catalog OS's.",
    ),
    ParamSpec::optional(
        "product-key",
        ParamKind::Text { max_len: 29 },
        "With unattended, your product key (kept in your keyring); by default Microsoft's published setup key for the edition, which installs it unactivated.",
    ),
    ParamSpec::optional(
        "evaluation",
        ParamKind::Bool,
        "With unattended, the ISO is Microsoft's evaluation media (from its Evaluation Center): no product key is given, since evaluation editions take none.",
    ),
    ParamSpec::optional(
        "password",
        ParamKind::Text { max_len: 127 },
        "With unattended, the account's password (kept in your keyring); by default a new random one.",
    ),
    ParamSpec::optional(
        "ui-language",
        ParamKind::Text { max_len: 20 },
        "With unattended, Setup's language, one the ISO has (such as en-US, the default).",
    ),
    ParamSpec::with_default(
        "isolation",
        ParamKind::Choice(&["regular", "isolated"]),
        "regular",
        "regular shares this computer's cores and memory with other VMs; isolated gives the VM dedicated cores (QEMU's threads on one more), its memory near them in 2 MiB huge pages reserved at start, and a cache and bandwidth share. vm.isolation changes it later.",
    ),
    ParamSpec::with_default(
        "partial",
        ParamKind::Bool,
        "false",
        "With isolated, where this computer can never give a setting (a feature it lacks, more cores than it has), create the VM without it (Partially isolated), instead of refusing.",
    ),
];

const CONNECT_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "adapter",
        ParamKind::Text { max_len: 32 },
        "Connect through this network adapter (such as net1); by default the best one.",
    ),
    ParamSpec::optional(
        "user",
        ParamKind::Text { max_len: 32 },
        "The account to log in as; by default the cloud-init account or the Windows account an unattended install made, else your ssh settings' choice.",
    ),
    ParamSpec::with_default(
        "terminal",
        ParamKind::Bool,
        "false",
        "Open the connection in a terminal (or the Remote Desktop client) when the guest answers.",
    ),
];

const IMPORT_PARAMS: &[ParamSpec] = &[
    ParamSpec::required("source", ParamKind::Path, "The bundle folder to copy."),
    ParamSpec::required(
        "destination",
        ParamKind::Path,
        "The folder to copy it into.",
    ),
    ParamSpec::optional(
        "folder-name",
        ParamKind::Text { max_len: 255 },
        "The new bundle's folder name; by default the source's.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.create",
            label: "New Virtual Machine",
            description: "Creates a VM bundle with a new disk and installs nothing yet.",
            shortcut: Some("Ctrl+N"),
            params: CREATE_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(create),
        },
        Command {
            id: "vm.import",
            label: "Import VM Folder",
            description: "Copies a VM bundle from another folder, drive or host into a folder you choose.",
            shortcut: None,
            params: IMPORT_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(import),
        },
        Command {
            id: "vm.describe",
            label: "Edit Description",
            description: "Sets the VM's description: notes shown on its summary page, up to 4096 characters on one or more lines. Empty removes it. Can be changed while the VM runs, and reverting to a snapshot keeps it.",
            shortcut: None,
            params: DESCRIBE_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(describe),
        },
        Command {
            id: "vm.info",
            label: "Details",
            description: "Shows the VM's spec, whether it is running, and each disk's size (disk_sizes, in bytes by disk id).",
            shortcut: None,
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(info),
        },
        Command {
            id: "vm.verify",
            label: "Check Files",
            description: "Checks every file the VM uses, as is done before it starts.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(verify),
        },
        Command {
            id: "vm.power-on",
            label: "Power On",
            description: "Starts the VM, or resumes it where it was if it is suspended.",
            shortcut: Some("Ctrl+B"),
            params: &[BUNDLE],
            enabled: when_startable,
            implementation: Implementation::Ready(power_on),
        },
        Command {
            id: "vm.power-on-firmware",
            label: "Power On to Firmware",
            description: "Starts the shut-down VM in its firmware: the UEFI setup screen (boot order, Secure Boot keys, devices), or for a BIOS VM the boot menu, which waits a minute for Esc in the console. Not for a suspended VM, which resumes where it was.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_fresh_startable,
            implementation: Implementation::Ready(power_on_firmware),
        },
        Command {
            id: "vm.pause",
            label: "Pause",
            description: "Freezes the running VM where it is, in memory, without saving it to disk; again to let it run on. Unlike Suspend, the VM stays running here and a paused VM is lost if vmcraft or the host stops.",
            shortcut: Some("Ctrl+Shift+P"),
            params: &[BUNDLE],
            enabled: when_running,
            implementation: Implementation::Ready(pause),
        },
        Command {
            id: "vm.reset",
            label: "Reset",
            description: "Restarts the VM's virtual hardware at once, without asking the guest, like a computer's reset button; unsaved work in the guest is lost.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_running,
            implementation: Implementation::Ready(reset),
        },
        Command {
            id: "vm.shut-down",
            label: "Shut Down Guest",
            description: "Asks the guest OS to shut down, as pressing the power button does.",
            shortcut: Some("Ctrl+E"),
            params: &[BUNDLE],
            enabled: when_running,
            implementation: Implementation::Ready(shut_down),
        },
        Command {
            id: "vm.power-off",
            label: "Power Off",
            description: "Turns the VM off at once, like pulling the plug; unsaved work in the guest is lost.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_running,
            implementation: Implementation::Ready(power_off),
        },
        Command {
            id: "vm.status",
            label: "Status",
            description: "Reports whether the VM is running, paused, stopped or suspended, whether its guest agent and clipboard agent (spice-vdagent) are connected, and the guest tools' state when vm.tools has read it (never waiting for the guest).",
            shortcut: None,
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(status),
        },
        Command {
            id: "vm.addresses",
            label: "Addresses",
            description: "Lists each network adapter's addresses and where they came from (the guest agent, vmcraft's DHCP leases or the host's neighbour table), says what an adapter still waiting for one needs, and gives the ssh command for NAT port forwards.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(addresses),
        },
        Command {
            id: "vm.connect",
            label: "Connect Now",
            description: "Connects to the running VM: SSH for Linux and BSD guests, Remote Desktop for Windows ones. Picks an address this computer can reach (or makes a port forward on the VM's own NAT), checks the guest answers, and gives the command; with terminal, opens it. For VMs made with a cloud-init seed, your vmcraft key is lent to ssh for a few minutes and the guest's host key is checked against the one vmcraft gave it.",
            shortcut: Some("Ctrl+Shift+C"),
            params: CONNECT_PARAMS,
            enabled: when_running,
            implementation: Implementation::Ready(connect),
        },
        Command {
            id: "vm.open",
            label: "Open VM Bundle",
            description: "Adds a VM bundle on this host to the library, where it stays.",
            shortcut: Some("Ctrl+O"),
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(open_bundle),
        },
        Command {
            id: "vm.restart",
            label: "Restart Guest",
            description: "Asks the guest OS to restart, through its guest agent, so its programs close and its disks are written first. The VM stays on. Reset restarts a guest that can't be asked.",
            shortcut: Some("Ctrl+R"),
            params: &[BUNDLE],
            enabled: when_running,
            implementation: Implementation::Ready(restart),
        },
        Command {
            id: "vm.power-on-connect",
            label: "Power On and Connect",
            description: "Starts the VM (or resumes it), then connects over SSH or Remote Desktop as Connect Now does once the guest answers. It returns as soon as the VM starts; the window waits for the guest and opens the terminal or Remote Desktop client, and the command line waits and prints the command. Other callers run vm.connect until it says ready.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_startable,
            implementation: Implementation::Ready(power_on_connect),
        },
        Command {
            id: "vm.suspend",
            label: "Suspend",
            description: "Saves the running VM's memory to its bundle and stops it; Power On resumes it where it was.",
            shortcut: Some("Ctrl+J"),
            params: &[BUNDLE],
            enabled: when_suspendable,
            implementation: Implementation::Ready(suspend),
        },
        Command {
            id: "vm.discard-state",
            label: "Discard Saved State",
            description: "Throws away a suspended VM's saved memory, so Power On starts it from scratch, as after a power cut.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_stopped,
            implementation: Implementation::Ready(discard_state),
        },
        Command {
            id: "vm.send-ctrl-alt-del",
            label: "Send Ctrl+Alt+Del",
            description: "Presses Ctrl+Alt+Del in the guest, as the host keeps those keys for itself.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_running,
            implementation: Implementation::Ready(send_ctrl_alt_del),
        },
        Command {
            id: "vm.tools-disk",
            label: "Tools Disk",
            description: "Puts the guest tools disk in the running VM's tools drive, or empties it, without a restart; says what is in it.",
            shortcut: None,
            params: TOOLS_DISK_PARAMS,
            enabled: when_running,
            implementation: Implementation::Ready(tools_disk),
        },
        Command {
            id: "vm.tools",
            label: "Guest Tools Status",
            description: "Says whether the VM's guest tools are missing, outdated, installed or unknown (when it isn't running here, or its guest agent doesn't answer), with the guest agent's version, a Windows guest's virtio drivers, and the version the tools disk installed in a Linux or BSD guest. Asks the guest agent once and keeps its answer until the agent goes away.",
            shortcut: None,
            params: TOOLS_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(tools),
        },
        Command {
            id: "vm.install-status",
            label: "Install Status",
            description: "Says where the VM's unattended Windows install is: not-started, setup (Windows Setup is running), first-logon, tools (installing the guest tools), remote-desktop, done, failed (with why), stopped (off before it ended) or unknown; none when the VM has no unattended install. From the guest agent and the marker the first-logon script writes. Once it has ended and the VM is off, the installer ISO is ejected and the answer disk is no longer attached.",
            shortcut: None,
            params: BUNDLE_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(install_status),
        },
        Command {
            id: "vm.generalize",
            label: "Generalize Windows",
            description: "Prepares the running Windows VM for cloning: deletes the answer files Setup kept, then runs sysprep (/generalize /oobe /shutdown) through the guest agent, which shuts the VM down. Make it a template then: each clone gets its own computer name and an answered first start, with the install's account (logged on to with its password) or a new account named user.",
            shortcut: None,
            params: GENERALIZE_PARAMS,
            enabled: when_running,
            implementation: Implementation::Ready(generalize),
        },
        Command {
            id: "vm.password",
            label: "Show Password",
            description: "Gives the account and password vmcraft made for the VM, from your keyring: a Windows unattended install's account, or a cloud-init account's console password (until vm.forget-password).",
            shortcut: None,
            params: BUNDLE_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(password),
        },
        Command {
            id: "vm.forget-password",
            label: "Forget Password",
            description: "Removes the VM's console password from your keyring, once you have copied it somewhere safe: vmcraft offers it only this once. The guest keeps it.",
            shortcut: None,
            params: BUNDLE_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(forget_password),
        },
        Command {
            id: "vm.microphone",
            label: "Microphone",
            description: "Gives the shut-down VM this computer's microphone, or takes it away: its sound card gets a microphone input, recorded from the system's default input while the guest listens. Off unless turned on.",
            shortcut: None,
            params: MICROPHONE_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_microphone),
        },
        Command {
            id: "vm.displays",
            label: "Displays",
            description: "Sets how many displays (heads) the shut-down VM has, 1 to 4: virtio-gpu heads, each shown by the console in a window of its own. Linux and BSD guests (and every Arm guest) can have several; Windows and other guests use the standard VGA, with one, until vmcraft's guest tools install virtio-gpu drivers.",
            shortcut: None,
            params: DISPLAYS_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_displays),
        },
        Command {
            id: "vm.graphics-3d",
            label: "3D Graphics",
            description: "Turns 3D graphics on or off for the shut-down VM (Linux guests): the guest's OpenGL is drawn by this computer's GPU, and each finished frame is copied to the console. While on, the VM has one display, its memory can't be saved (no Suspend, no snapshots with memory) and the console doesn't share the clipboard. On a computer that can't, the VM runs without. Off unless turned on.",
            shortcut: None,
            params: GRAPHICS_3D_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_graphics_3d),
        },
        Command {
            id: "vm.clipboard",
            label: "Clipboard Sharing",
            description: "Turns clipboard sharing on or off for the shut-down VM, for machine versions before 10.1, where it stops the VM's memory from being saved (no Suspend, no snapshots with memory). Machine versions 10.1 and later always share it, and still save memory. The guest needs spice-vdagent.",
            shortcut: None,
            params: CLIPBOARD_PARAMS,
            enabled: super::network::when_changeable,
            implementation: Implementation::Ready(set_clipboard),
        },
        Command {
            id: "vm.drop-file",
            label: "Copy File to Guest",
            description: "Copies a file from this computer into the running VM through its guest agent (qemu-guest-agent in the guest), into the drop folder, which is made when missing. Only the file's name is used; a name already there gets a number, and nothing is overwritten. The copy runs in the background: this returns its id at once, and vm.transfers reports its progress. Dropping files on the console does the same.",
            shortcut: None,
            params: DROP_FILE_PARAMS,
            enabled: when_running,
            implementation: Implementation::Ready(drop_file),
        },
        Command {
            id: "vm.transfers",
            label: "File Copies",
            description: "The files being copied into the VM, and those copied lately: each with its id, name, size, bytes copied, state (waiting, copying, done or failed), and the path it got in the guest or why it failed.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: always,
            implementation: Implementation::Ready(transfers),
        },
        Command {
            id: "vm.cancel-transfer",
            label: "Cancel File Copy",
            description: "Stops a copy into the VM; the guest keeps what was copied so far.",
            shortcut: None,
            params: CANCEL_TRANSFER_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(cancel_transfer),
        },
        Command {
            id: "vm.serial-console",
            label: "Open Serial Console",
            description: "Shows the VM's serial port (COM1) as a text terminal: the boot messages and login of headless guests and cloud images. The window shows it; other programs reach it through the host agent's `serial` method.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_running,
            implementation: Implementation::Ready(serial_console),
        },
        Command {
            id: "vm.console",
            label: "Open Console",
            description: "Shows the VM's screen and takes its keyboard and mouse. From here it says which display the console uses: `dbus` (QEMU's D-Bus display) or `vnc` (QEMU's VNC server, on a socket private to the user, when QEMU has no D-Bus display). The window shows it; other programs reach it through the host agent's `display` and `vnc` methods.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_running,
            implementation: Implementation::Ready(console),
        },
        Command {
            id: "vm.install-tools",
            label: "Install Guest Tools",
            description: "Installs or updates the guest tools in the running VM: puts the right tools disk in its tools drive (virtio-win for Windows guests, the Linux and BSD disk otherwise) and, when the guest agent answers, runs the installer through it in the background; vm.tools then reports its progress. Without a guest agent, it says what to run in the guest.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_running,
            implementation: Implementation::Ready(install_tools),
        },
        Command {
            id: "vm.use-virtio-devices",
            label: "Use Virtio Devices",
            description: "Gives the VM virtio devices from its next start (not a resume): a virtio-gpu display, which resizes with the window, in place of the standard VGA, and virtio-net in place of each e1000e adapter (same MAC and network). For guests whose virtio drivers are in, as vm.tools says (virtio_devices: offered). With on false, takes the choice back.",
            shortcut: None,
            params: VIRTIO_PARAMS,
            enabled: when_not_template,
            implementation: Implementation::Ready(use_virtio_devices),
        },
    ]
}

/// The VM id named by the `bundle` argument, if it names a readable bundle.
pub(super) fn vm_id(arguments: &Map<String, Value>) -> Option<Uuid> {
    let path = arguments.get("bundle")?.as_str()?;
    Bundle::open(Path::new(path)).ok().map(|b| b.spec().id)
}

pub(super) const ELSEWHERE: &str =
    "The VM is running in another vmcraft process; control it from there.";

/// Refuses when the `bundle` argument names a template, which is never started or
/// changed.
pub(super) fn not_template(arguments: &Map<String, Value>) -> Result<(), String> {
    let template = arguments
        .get("bundle")
        .and_then(Value::as_str)
        .and_then(|path| Bundle::open(Path::new(path)).ok())
        .is_some_and(|b| b.spec().template);
    if template {
        Err("This VM is a template: clone it, or convert it back to a VM, first.".into())
    } else {
        Ok(())
    }
}

/// Not a template: running or not, since a choice for the next start can be made any
/// time.
fn when_not_template(_: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    not_template(arguments)
}

/// The machine version a new VM gets: `asked` when this QEMU offers it, else this
/// QEMU's newest.
pub(super) fn chosen_machine(
    host: &crate::host::Host,
    asked: Option<&str>,
) -> Result<(u32, u32), CommandError> {
    let choices = host.machine_choices();
    let newest = choices
        .first()
        .copied()
        .ok_or_else(|| CommandError::Failed("QEMU is not installed".into()))?;
    let Some(asked) = asked else {
        return Ok(newest);
    };
    crate::host::parse_version_text(asked)
        .filter(|version| choices.contains(version))
        .ok_or_else(|| {
            let offered: Vec<String> = choices
                .iter()
                .map(|v| crate::host::version_text(*v))
                .collect();
            CommandError::BadArguments(vec![format!(
                "machine-version {asked:?} isn't one this QEMU offers ({})",
                offered.join(", ")
            )])
        })
}

/// Stopped, not a template, and runnable on this host's QEMU.
fn when_startable(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    when_stopped(engine, arguments)?;
    not_template(arguments)?;
    let Some(bundle) = arguments
        .get("bundle")
        .and_then(Value::as_str)
        .and_then(|path| Bundle::open(Path::new(path)).ok())
    else {
        return Ok(());
    };
    qemu_blocker(engine, &bundle).map_or(Ok(()), Err)
}

/// Why this host's QEMU can't start the VM in `bundle`, if it can't: its machine
/// version, or its suspended state, is newer than QEMU.
pub fn qemu_blocker(engine: &Engine, bundle: &Bundle) -> Option<String> {
    if let Some(why) = engine.host.machine_blocker(&bundle.spec().machine.version) {
        return Some(why);
    }
    let has = engine.host.qemu_version?;
    let saved = bundle.suspended().ok().flatten()?.qemu;
    (saved > has).then(|| {
        format!(
            "The VM was suspended by QEMU {}, newer than this computer's QEMU ({}): resume it on a computer with QEMU {0} or newer, or discard its saved state.",
            crate::host::version_text(saved),
            crate::host::version_text(has)
        )
    })
}

/// Startable, and not suspended: a fresh start, as Power On to Firmware needs.
fn when_fresh_startable(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    when_startable(engine, arguments)?;
    let suspended = arguments
        .get("bundle")
        .and_then(Value::as_str)
        .and_then(|path| Bundle::open(Path::new(path)).ok())
        .is_some_and(|bundle| matches!(bundle.suspended(), Ok(Some(_))));
    if suspended {
        Err(SUSPENDED_NO_FIRMWARE.into())
    } else {
        Ok(())
    }
}

/// Why a suspended VM can't start in its firmware.
const SUSPENDED_NO_FIRMWARE: &str = "The VM is suspended: Power On resumes it where it was, or Discard Saved State lets it start afresh.";

/// Running in this process, with memory that can be saved.
fn when_suspendable(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    when_running(engine, arguments)?;
    let Some(path) = arguments.get("bundle").and_then(Value::as_str) else {
        return Ok(());
    };
    match Bundle::open(Path::new(path)) {
        Ok(bundle) => match memory_blocker(bundle.spec(), engine.host.qemu_version)
            .or_else(|| crate::usb_attach::memory_blocker(engine, &bundle.spec().id))
        {
            Some(why) => Err(format!("Can't be suspended: {why}")),
            None => Ok(()),
        },
        Err(_) => Ok(()),
    }
}

/// Saves the running VM's state to its bundle, then stops QEMU. If the state can't be
/// saved, the VM carries on running as if nothing happened.
fn suspend(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    if crate::encryption::encrypted(bundle.spec()) {
        return Err(CommandError::Disabled(
            "Can't be suspended: the VM's disks are encrypted, and its saved memory wouldn't be."
                .into(),
        ));
    }
    let id = bundle.spec().id;
    let qemu = engine
        .host
        .qemu_version
        .ok_or_else(|| CommandError::Failed("QEMU's version is not known".into()))?;
    if let Some(why) = memory_blocker(bundle.spec(), Some(qemu))
        .or_else(|| crate::usb_attach::memory_blocker(engine, &id))
        .or_else(|| crate::isolation::sr_iov::memory_blocker(engine, &id))
    {
        return Err(CommandError::Disabled(format!("Can't be suspended: {why}")));
    }
    let vm = engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
    let memory = bundle.prepare_suspend().map_err(CommandError::failed)?;
    let was_running = vm.status().map_err(CommandError::failed)?.running;
    let hyperv = vm.hyperv();
    let layout = vm.layout();
    vm.pause().map_err(CommandError::failed)?;
    let saved = vm
        .save_state(&memory, bundle.spec().memory_mib)
        .map_err(CommandError::failed)
        .and_then(|()| {
            let info = SuspendInfo {
                version: SuspendInfo::VERSION,
                saved: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs()),
                qemu,
                devices: layout,
                hyperv,
            };
            bundle.save_suspended(&info).map_err(CommandError::failed)
        });
    if let Err(error) = saved {
        // Best effort: no half-saved state stays, and the VM carries on.
        let _ = std::fs::remove_file(&memory);
        if was_running {
            let _ = vm.cont();
        }
        return Err(error);
    }
    // Saved: QEMU has nothing more to do. Its disks were flushed by the save.
    if let Some(vm) = engine.take_running(&id) {
        vm.power_off().map_err(CommandError::failed)?;
    }
    Ok(json!({"suspended": true}))
}

fn discard_state(_engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    if bundle.suspended().map_err(CommandError::failed)?.is_none() {
        return Err(CommandError::Disabled("The VM is not suspended.".into()));
    }
    bundle.discard_suspended().map_err(CommandError::failed)?;
    Ok(json!({"discarded": true}))
}

pub(super) fn when_stopped(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match vm_id(arguments) {
        Some(id) if engine.is_running(&id) => Err("The VM is already running.".into()),
        Some(id) if engine.is_running_elsewhere(&id) => Err(ELSEWHERE.into()),
        _ => Ok(()),
    }
}

pub(super) fn when_running(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match vm_id(arguments) {
        Some(id) if engine.is_running(&id) => Ok(()),
        Some(id) if engine.is_running_elsewhere(&id) => Err(ELSEWHERE.into()),
        Some(_) => Err("The VM is not running.".into()),
        None => Ok(()),
    }
}

/// Opens the bundle and, when an operation on it was interrupted, repairs it first, as
/// its journal says. A VM running in another process is left to that process.
pub(super) fn open_repaired(
    engine: &Engine,
    params: &Params,
) -> Result<(Bundle, Option<Repaired>), CommandError> {
    let mut bundle = open(params)?;
    if bundle.journal().map_err(CommandError::failed)?.is_none()
        || engine.is_running_elsewhere(&bundle.spec().id)
    {
        return Ok((bundle, None));
    }
    let repaired = repair(
        &mut bundle,
        engine.host.qemu_img.as_deref(),
        &engine.host.library,
    )
    .map_err(CommandError::failed)?;
    // The repair may have put back an older spec.
    let bundle = open(params)?;
    Ok((bundle, repaired))
}

pub(super) fn open(params: &Params) -> Result<Bundle, CommandError> {
    let path = params
        .path("bundle")
        .ok_or_else(|| CommandError::Failed("bundle is required".into()))?;
    Bundle::open(&path).map_err(CommandError::failed)
}

fn create(engine: &mut Engine, params: &Params) -> Output {
    let missing = |name: &str| CommandError::Failed(format!("{name} is missing"));
    let folder = params.path("folder").ok_or_else(|| missing("folder"))?;
    let name = params
        .text("name")
        .ok_or_else(|| missing("name"))?
        .to_owned();
    let os = match params.text("os") {
        Some(id) => Some(crate::catalog::find(id).ok_or_else(|| {
            CommandError::BadArguments(vec![format!(
                "os {id:?} isn't in the catalog (catalog.list lists it)"
            )])
        })?),
        None => None,
    };
    // The catalog's value where the caller gave none.
    let from_os = |name: &str| os.filter(|_| !params.given(name));
    let text = |name: &str, of_os: fn(&crate::catalog::Os) -> &'static str| {
        from_os(name).map(of_os).or_else(|| params.text(name))
    };
    let integer = |name: &str, of_os: fn(&crate::catalog::Os) -> u64| {
        from_os(name).map(of_os).or_else(|| params.integer(name))
    };
    let guest = match text("guest", |os| crate::catalog::family_name(os.family)) {
        Some("windows") => GuestFamily::Windows,
        Some("bsd") => GuestFamily::Bsd,
        Some("other") => GuestFamily::Other,
        _ => GuestFamily::Linux,
    };
    engine
        .host
        .qemu_version
        .ok_or_else(|| CommandError::Failed("QEMU is not installed".into()))?;
    let machine_version = chosen_machine(&engine.host, params.text("machine-version"))?;
    let firmware = match text("firmware", |os| os.firmware) {
        Some("bios") => Firmware::Bios {},
        Some("uefi-secure-boot") => Firmware::Uefi { secure_boot: true },
        _ => Firmware::Uefi { secure_boot: false },
    };
    let disk_gib = integer("disk-gib", |os| os.disk_gib).unwrap_or(0);
    // A Linux or BSD OS from the catalog starts from its cloud image unless an ISO or a
    // disk image was given; cloud-init is then on unless turned off, and installs the
    // guest tools at the first boot.
    let catalog_image = os.filter(|os| {
        os.cloud_image.is_some()
            && params.path("iso").is_none()
            && params.path("disk-image").is_none()
    });
    let disk_image = match catalog_image {
        Some(os) => Some(downloaded_image(engine, os)?),
        None => params.path("disk-image"),
    };
    let cloud_init = if params.given("cloud-init") {
        params.flag("cloud-init").unwrap_or(false)
    } else {
        catalog_image.is_some()
    };
    let install_tools = cloud_init && catalog_image.is_some();
    let console_password = cloud_init && params.flag("console-password").unwrap_or(true);
    // A Windows OS from the catalog given its ISO installs unattended unless turned off.
    let unattended = if params.given("unattended") {
        params.flag("unattended").unwrap_or(false)
    } else {
        guest == GuestFamily::Windows && os.is_some() && params.path("iso").is_some()
    };
    let unattended_choices = crate::windows_install::Choices {
        edition: params.text("edition").map(str::to_owned),
        product_key: params.text("product-key").map(str::to_owned),
        evaluation: params.flag("evaluation").unwrap_or(false),
        user: params.text("guest-user").map(str::to_owned),
        ui_language: params.text("ui-language").map(str::to_owned),
    };
    if unattended {
        if guest != GuestFamily::Windows {
            return Err(CommandError::Failed(
                "unattended installs are for Windows guests; Linux and BSD ones use cloud-init"
                    .into(),
            ));
        }
        if params.path("iso").is_none() {
            return Err(CommandError::Failed(
                "an unattended install needs the Windows iso to install from".into(),
            ));
        }
        if unattended_choices.evaluation && unattended_choices.product_key.is_some() {
            return Err(CommandError::Failed(
                "evaluation media take no product key: give evaluation or product-key, not both"
                    .into(),
            ));
        }
    } else if ["edition", "product-key", "password", "ui-language"]
        .iter()
        .any(|name| params.text(name).is_some())
        || params.flag("evaluation") == Some(true)
    {
        return Err(CommandError::Failed(
            "edition, product-key, evaluation, password and ui-language are for an unattended install: give unattended too"
                .into(),
        ));
    }
    if !cloud_init && !unattended && params.text("guest-user").is_some() {
        return Err(CommandError::Failed(
            "guest-user names the cloud-init or Windows account: give cloud-init or unattended too"
                .into(),
        ));
    }
    if cloud_init && guest == GuestFamily::Windows {
        return Err(CommandError::Failed(
            "cloud-init seeds are for Linux and BSD guests, not Windows".into(),
        ));
    }
    let guest_user = match params.text("guest-user") {
        // A Windows account's name is checked with the rest of the answers.
        Some(user) if unattended || seed::valid_user(user) => user.to_owned(),
        Some(user) => {
            return Err(CommandError::failed(cloud_init::CloudInitError::User(
                user.to_owned(),
            )));
        }
        None => cloud_init::default_guest_user(),
    };
    if let Some(image) = &disk_image {
        image_format(image).map_err(CommandError::failed)?;
    }
    let allocate = params.flag("allocate").unwrap_or(false);
    if allocate && disk_image.is_some() {
        return Err(CommandError::Failed(
            "allocate is for a new empty disk, not one copied from a disk image".into(),
        ));
    }
    let network =
        super::network::attachment(engine, params.text("network").unwrap_or("nat"), None)?;
    let id = Uuid::new_v4();
    // Windows has no virtio drivers of its own: with virtio-win on the host it goes in
    // the tools drive at start, where Setup's "Load driver" finds them; without it the
    // VM gets devices Windows has drivers for.
    let windows_virtio = guest == GuestFamily::Windows && engine.host.virtio_win.is_ok();
    let plain = guest == GuestFamily::Windows && !windows_virtio;

    let mut disks = Vec::new();
    if disk_gib > 0 || disk_image.is_some() {
        disks.push(Disk {
            id: "disk0".into(),
            file: spec::BundlePath::new("disks/disk0.qcow2").map_err(CommandError::failed)?,
            bus: match params.text("disk-bus") {
                Some("virtio-blk") => DiskBus::VirtioBlk,
                Some("nvme") => DiskBus::Nvme,
                Some("sata") => DiskBus::Sata,
                Some(_) => DiskBus::VirtioScsi,
                None if plain => DiskBus::Sata,
                None => DiskBus::VirtioScsi,
            },
            report_ssd: SsdReport::Automatic,
            discard: true,
            boot_order: Some(1),
            base: None,
            encrypted: false,
            limits: None,
        });
    }
    let mut spec = VmSpec {
        spec_version: SPEC_VERSION,
        id,
        name: name.clone(),
        guest: GuestOs {
            family: guest,
            variant: os.map(|os| os.id.to_owned()),
        },
        arch: Arch::X86_64,
        machine: Machine {
            kind: MachineType::Q35,
            version: crate::host::version_text(machine_version),
        },
        cpu: Cpu {
            count: u32::try_from(integer("cpus", |os| os.cpus).unwrap_or(2))
                .map_err(CommandError::failed)?,
            model: params.text("cpu-model").unwrap_or("host").to_owned(),
            cores_per_socket: params
                .integer("cores-per-socket")
                .map(u32::try_from)
                .transpose()
                .map_err(CommandError::failed)?,
            nested: None,
            perf_counters: None,
        },
        memory_mib: integer("memory-mib", |os| os.memory_mib).unwrap_or(2048),
        firmware,
        tpm: from_os("tpm")
            .map(|os| os.tpm)
            .or_else(|| params.flag("tpm"))
            .unwrap_or(false),
        disks,
        cdroms: vec![Cdrom {
            id: "cd0".into(),
            image: params.text("iso").map(str::to_owned),
            boot_order: Some(2),
            connect_at_power_on: true,
        }],
        nics: vec![Nic {
            id: "net0".into(),
            model: if plain {
                NicModel::E1000e
            } else {
                NicModel::VirtioNet
            },
            mac: new_mac(&id)?,
            network,
            connect_at_power_on: true,
            sr_iov: false,
        }],
        isolation: Isolation::default(),
        clipboard: false,
        microphone: false,
        sound_output: None,
        sound_input: None,
        usb_version: spec::UsbVersion::Usb3,
        template: false,
        displays: 1,
        tools_at_start: windows_virtio,
        virtio_gpu: false,
        graphics_3d: false,
        virtio_at_next_start: false,
        autostart: None,
        shared_folders: Vec::new(),
        usb: Vec::new(),
        description: String::new(),
        tools_reminder_off: false,
        options: spec::VmOptions::default(),
    };
    let dropped = if params.text("isolation") == Some("isolated") {
        spec.isolation = Isolation::isolated();
        super::isolation::fit(engine, &mut spec, params.flag("partial").unwrap_or(false))?
    } else {
        Vec::new()
    };

    // The folder is made when missing, such as the New VM form's default (~/vmcraft).
    std::fs::create_dir_all(&folder)
        .map_err(|e| CommandError::Failed(format!("{}: {e}", folder.display())))?;
    let root = folder.join(folder_name_for(&name));
    let bundle = Bundle::create(&root, spec).map_err(CommandError::failed)?;
    if let Some(disk) = bundle.spec().disks.first() {
        let result = match &engine.host.qemu_img {
            Some(qemu_img) => match &disk_image {
                Some(image) => {
                    import_disk(qemu_img, image, &bundle.path_of(&disk.file), disk_gib << 30)
                }
                None => create_disk_with(
                    qemu_img,
                    &bundle.path_of(&disk.file),
                    disk_gib << 30,
                    allocate,
                ),
            }
            .map_err(CommandError::failed),
            None => Err(CommandError::Failed("qemu-img is not installed".into())),
        };
        if let Err(e) = result {
            // The folder was made by this command a moment ago.
            let _ = std::fs::remove_dir_all(&root);
            return Err(e);
        }
    }
    if cloud_init
        && let Err(e) = cloud_init::seed_new(
            &engine.host,
            &bundle,
            &guest_user,
            install_tools,
            console_password,
        )
    {
        let _ = std::fs::remove_dir_all(&root);
        return Err(CommandError::failed(e));
    }
    let install = if unattended {
        let begun = crate::cmdline::answer_drive(bundle.spec())
            .map_err(|why| CommandError::Failed(format!("no unattended install: {why}")))
            .and_then(|_| {
                crate::windows_install::begin(
                    &engine.host,
                    &bundle,
                    &unattended_choices,
                    params
                        .text("password")
                        .map(|own| zeroize::Zeroizing::new(own.to_owned())),
                )
                .map_err(CommandError::failed)
            });
        match begun {
            Ok(state) => Some(state),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&root);
                return Err(e);
            }
        }
    } else {
        None
    };
    let mut result = made(&root, id);
    if let Some(state) = install {
        result.insert(
            "unattended".into(),
            json!({
                "user": state.user,
                "edition": crate::windows_install::edition_for(bundle.spec(), &state),
                "password": "in your keyring",
            }),
        );
    }
    if let (Some(image), Some(_)) = (&disk_image, catalog_image) {
        result.insert("image".into(), json!(image));
    }
    if install_tools {
        result.insert("tools".into(), json!("at-first-boot"));
    }
    if plain {
        result.insert("note".into(), json!(STANDARD_DEVICES));
    }
    if bundle.spec().isolation.preset() != spec::Preset::Regular {
        let mut isolation = super::isolation::describe(&bundle.spec().isolation);
        if let Some(isolation) = isolation.as_object_mut() {
            isolation.insert("dropped".into(), json!(dropped));
        }
        result.insert("isolation".into(), isolation);
    }
    Ok(library::add_made(engine, &bundle, result))
}

/// The downloaded cloud image of catalog OS `os`, or why there is none.
fn downloaded_image(
    engine: &Engine,
    os: &crate::catalog::Os,
) -> Result<std::path::PathBuf, CommandError> {
    super::catalog::cache_available(engine)?;
    if let Some(path) = crate::download::cached(os, &engine.host.image_cache) {
        return Ok(path);
    }
    let downloading = engine.downloads().of(os.id).is_some_and(|d| !d.finished());
    Err(CommandError::Failed(format!(
        "{}'s image isn't downloaded yet{}: catalog.download (os {}) fetches it, and catalog.downloads follows it; then create the VM again. Or give an iso to install from.",
        os.name,
        if downloading {
            " (it is downloading now)"
        } else {
            ""
        },
        os.id
    )))
}

/// Why a Windows VM made without virtio-win has a SATA disk and an e1000e adapter.
pub const STANDARD_DEVICES: &str = "This computer has no virtio-win ISO, so the VM gets a SATA disk and an e1000e network adapter, which Windows has drivers for. With virtio-win (installed with craft-launcher), new Windows VMs get the faster virtio disk and adapter, with their drivers in the tools drive for Setup.";

/// A locally administered MAC in QEMU's 52:54:00 range, from the VM's random id.
fn new_mac(id: &Uuid) -> Result<MacAddress, CommandError> {
    let [a, b, c, ..] = *id.as_bytes();
    MacAddress::new([0x52, 0x54, 0x00, a, b, c]).map_err(CommandError::failed)
}

fn import(engine: &mut Engine, params: &Params) -> Output {
    let source = params
        .path("source")
        .ok_or_else(|| CommandError::Failed("source is missing".into()))?;
    let destination = params
        .path("destination")
        .ok_or_else(|| CommandError::Failed("destination is missing".into()))?;
    let folder_name = match params.text("folder-name") {
        Some(name) => name.to_owned(),
        None => source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| CommandError::Failed("the source has no folder name".into()))?,
    };
    let bundle =
        bundle::import(&source, &destination, &folder_name).map_err(CommandError::failed)?;
    let result = made(bundle.root(), bundle.spec().id);
    Ok(library::add_made(engine, &bundle, result))
}

/// The result of a command that made a VM.
fn made(bundle: &Path, id: Uuid) -> Map<String, Value> {
    let mut result = Map::new();
    result.insert("bundle".into(), json!(bundle));
    result.insert("id".into(), json!(id));
    result
}

fn open_bundle(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let added = library::add(engine, &bundle)?;
    Ok(json!({
        "bundle": library::canonical(bundle.root()),
        "id": bundle.spec().id,
        "name": bundle.spec().name,
        "added": added,
    }))
}

fn info(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let spec = serde_json::to_value(bundle.spec()).map_err(CommandError::failed)?;
    let id = bundle.spec().id;
    let elsewhere = engine.is_running_elsewhere(&id);
    Ok(json!({
        "spec": spec,
        "running": engine.is_running(&id) || elsewhere,
        "elsewhere": elsewhere,
        "clipboard": clipboard_report(bundle.spec()),
        "sound": {
            "output": engine.host.audio.as_str(),
            "microphone": bundle.spec().microphone,
            "output_device": bundle.spec().sound_output,
            "input_device": bundle.spec().sound_input,
        },
        "usb_version": super::hardware::usb_word(bundle.spec().usb_version),
        "display": display_report(&engine.host, bundle.spec()),
        "disk_sizes": disk_sizes(&bundle),
        "memory_guide": super::hardware::memory_guide(
            bundle.spec(),
            logging::host::Facts::read().memory,
        ),
        "password": password_report(engine, &bundle),
        "dates": dates_report(&bundle),
        "machine_note": machine_note(engine, &bundle),
        "isolation": bundle.spec().isolation.preset().as_str(),
        "isolation_label": bundle.spec().isolation.preset().label(),
        "isolation_held": held_report(engine, &id),
        "best_baseline": engine.host.best_baseline(),
    }))
}

/// What the VM holds while it runs: its cores, node, huge pages and groups. A VM running
/// in another process shows its hold from the ledger.
fn held_report(engine: &Engine, id: &Uuid) -> Option<Value> {
    if let Some(vm) = engine.running(id) {
        return crate::isolation::describe_hold(vm.hold(), vm.cpu_group(), vm.has_cache_group());
    }
    if !engine.is_running_elsewhere(id) {
        return None;
    }
    let hold = crate::isolation::held(&engine.host.runtime_root, None)
        .into_iter()
        .find(|hold| hold.vm == *id)?;
    let cache = hold.cache_share;
    crate::isolation::describe_hold(Some(&hold), None, cache)
}

/// What to know about the VM's machine version on this host, if anything: too new for
/// this QEMU, or deprecated by it.
fn machine_note(engine: &Engine, bundle: &Bundle) -> Option<String> {
    let version = &bundle.spec().machine.version;
    qemu_blocker(engine, bundle).or_else(|| {
        engine.host.machine_deprecated(version).then(|| {
            format!(
                "This QEMU marks machine version {version} as deprecated: the VM runs, but a later QEMU will drop it. Upgrade Machine Version (VM menu) moves it to a newer one; the VM then starts only on that QEMU or newer."
            )
        })
    })
}

/// When the VM's folder was made here (`created`) and its latest run started
/// (`last_started`, from its run log), in seconds since 1970, `null` where the file
/// system doesn't keep it; and whether it has started here at all (`started`).
fn dates_report(bundle: &Bundle) -> Value {
    let born = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|metadata| metadata.created())
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|since| since.as_secs())
    };
    let log = bundle.logs_dir().join(crate::vm_log::FILE);
    json!({
        "created": born(bundle.root()),
        "last_started": born(&log),
        "started": log.is_file(),
    })
}

/// Sets the VM's description.
fn describe(_engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let description = params.text("description").unwrap_or_default();
    spec::check_description(description)
        .map_err(|why| CommandError::BadArguments(vec![format!("description {why}")]))?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    spec.description = description.to_owned();
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    Ok(json!({"description": description}))
}

/// The console password of a VM made with one (cloud-init): its account, and whether
/// the keyring still has it to copy. `null` for other VMs.
fn password_report(engine: &Engine, bundle: &Bundle) -> Value {
    let Ok(Some(config)) = cloud_init::config_of(bundle) else {
        return Value::Null;
    };
    if !config.console_password {
        return Value::Null;
    }
    let kept = cloud_init::console_password(&engine.host, &bundle.spec().id);
    json!({
        "user": config.user,
        "available": kept.as_ref().is_ok_and(Option::is_some),
        "error": kept.err().map(|e| e.to_string()),
    })
}

/// Each disk's size as the guest sees it, in bytes, by id: a qcow2 disk's from its
/// header, a raw one's from its length; `null` when it can't be read (missing).
fn disk_sizes(bundle: &Bundle) -> Value {
    let sizes: Map<String, Value> = bundle
        .spec()
        .disks
        .iter()
        .map(|disk| {
            let path = bundle.path_of(&disk.file);
            let size = match bundle::read_header(&path) {
                Ok(header) => Some(header.size),
                Err(bundle::Qcow2Error::NotQcow2) => std::fs::metadata(&path).ok().map(|m| m.len()),
                Err(_) => None,
            };
            (disk.id.clone(), json!(size))
        })
        .collect();
    Value::Object(sizes)
}

/// The VM's displays: how many it has, and whether it can have more than one; whether it
/// has 3D graphics, whether its guest can, and why this computer can't, if so.
fn display_report(host: &crate::host::Host, spec: &spec::VmSpec) -> Value {
    json!({
        "graphics_3d": {
            "on": crate::cmdline::uses_3d(spec),
            "guest_can": crate::cmdline::can_have_3d(spec),
            "why_not": host.graphics_3d.as_ref().err(),
        },
        "heads": crate::cmdline::display_heads(spec),
        "multihead": crate::cmdline::multihead(spec),
        "max": spec::MAX_DISPLAYS,
    })
}

/// Sets how many displays the VM has.
fn set_displays(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let count = params
        .integer("count")
        .and_then(|n| u8::try_from(n).ok())
        .ok_or_else(|| CommandError::BadArguments(vec!["count must be 1 to 4".into()]))?;
    let mut spec = bundle.spec().clone();
    if count > 1 && !crate::cmdline::multihead(&spec) {
        return Err(CommandError::Disabled(
            "This VM's display has one head: the standard VGA has one, and Windows' virtio-gpu driver shows one display.".into(),
        ));
    }
    spec.displays = count;
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    Ok(json!({"displays": count}))
}

/// Turns the VM's 3D graphics on or off.
fn set_graphics_3d(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let on = params.flag("on").unwrap_or(false);
    let mut spec = bundle.spec().clone();
    if on && !crate::cmdline::can_have_3d(&spec) {
        return Err(CommandError::Disabled(
            "3D graphics need a Linux guest: other guests have no driver for them.".into(),
        ));
    }
    spec.graphics_3d = on;
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    Ok(json!({"graphics_3d": on}))
}

/// Gives the VM the host's microphone, or takes it away.
fn set_microphone(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    spec.microphone = params.flag("on").unwrap_or(false);
    let on = spec.microphone;
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    Ok(json!({"microphone": on}))
}

/// The VM's clipboard sharing: whether it has it, whether its machine version always
/// does, and whether it stops the memory from being saved.
fn clipboard_report(spec: &spec::VmSpec) -> Value {
    json!({
        "on": crate::cmdline::clipboard_port(spec),
        "always": crate::cmdline::machine_saves_clipboard(&spec.machine.version),
        "blocks_saving": crate::cmdline::clipboard_blocks_saving(spec),
    })
}

/// Turns clipboard sharing on or off, for machine versions that can't save it.
fn set_clipboard(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let on = params.flag("on").unwrap_or(false);
    let mut spec = bundle.spec().clone();
    if crate::cmdline::machine_saves_clipboard(&spec.machine.version) {
        if !on {
            return Err(CommandError::Disabled(format!(
                "Machine version {} always shares the clipboard, and still saves the VM's memory: turn Share Clipboard off in the window's View menu instead.",
                spec.machine.version
            )));
        }
    } else {
        spec.clipboard = on;
    }
    let report = clipboard_report(&spec);
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    Ok(report)
}

fn verify(engine: &mut Engine, params: &Params) -> Output {
    let (bundle, repaired) = open_repaired(engine, params)?;
    let files = bundle.verify_files().map_err(CommandError::failed)?;
    let snapshots = bundle
        .snapshots()
        .map_err(CommandError::failed)?
        .snapshots()
        .len();
    // A linked clone's template is checked too, as starting the VM would.
    let mut templates: Vec<Uuid> = bundle
        .spec()
        .disks
        .iter()
        .filter_map(|d| d.base.as_ref().map(|b| b.template))
        .collect();
    templates.dedup();
    let mut result = json!({
        "files": files.iter().map(|f| f.as_str()).collect::<Vec<_>>(),
        "snapshots": snapshots,
    });
    if !templates.is_empty() {
        crate::linked::full_chains(&bundle, &engine.host.library).map_err(CommandError::failed)?;
        if let Some(object) = result.as_object_mut() {
            object.insert("templates".into(), json!(templates));
        }
    }
    if let (Some(repaired), Some(object)) = (repaired, result.as_object_mut()) {
        let what = match repaired {
            Repaired::Undone => "An interrupted operation was undone.",
            Repaired::Finished => "An interrupted snapshot deletion was finished.",
        };
        object.insert("repaired".into(), json!(what));
    }
    Ok(result)
}

fn power_on(engine: &mut Engine, params: &Params) -> Output {
    power_on_with(engine, params, launcher::Boot::Normal)
}

/// Power On, saying what connects once the guest answers: `connect` names the
/// protocol, and callers ask `vm.connect` until it is ready.
fn power_on_connect(engine: &mut Engine, params: &Params) -> Output {
    let windows = open(params)?.spec().guest.family == GuestFamily::Windows;
    let mut result = power_on_with(engine, params, launcher::Boot::Normal)?;
    if let Some(object) = result.as_object_mut() {
        object.insert("connect".into(), json!(if windows { "rdp" } else { "ssh" }));
    }
    Ok(result)
}

fn power_on_firmware(engine: &mut Engine, params: &Params) -> Output {
    power_on_with(engine, params, launcher::Boot::Firmware)
}

/// Freezes the running VM in memory, or lets a frozen one run on.
fn pause(engine: &mut Engine, params: &Params) -> Output {
    let id = open(params)?.spec().id;
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    let vm = engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
    let status = vm.status().map_err(CommandError::failed)?;
    let paused = match status.status {
        qmp::qapi::qmp::RunState::paused => {
            vm.cont().map_err(CommandError::failed)?;
            false
        }
        qmp::qapi::qmp::RunState::running => {
            vm.pause().map_err(CommandError::failed)?;
            true
        }
        other => {
            return Err(CommandError::Disabled(format!(
                "The VM can't be paused or let run on now: it is {}.",
                serde_json::to_value(other)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "busy".into())
            )));
        }
    };
    Ok(json!({"paused": paused}))
}

/// Restarts the running VM's virtual hardware (QMP `system_reset`).
fn reset(engine: &mut Engine, params: &Params) -> Output {
    let id = open(params)?.spec().id;
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?
        .reset()
        .map_err(CommandError::failed)?;
    Ok(json!({"reset": true}))
}

/// Starts the VM: resumes a suspended one, else a fresh start as `boot` says.
fn power_on_with(engine: &mut Engine, params: &Params, boot: launcher::Boot) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let id = bundle.spec().id;
    if engine.is_running(&id) {
        return Err(CommandError::Disabled("The VM is already running.".into()));
    }
    let to_firmware = boot == launcher::Boot::Firmware;
    if to_firmware {
        if bundle.suspended().map_err(CommandError::failed)?.is_some() {
            return Err(CommandError::Disabled(SUSPENDED_NO_FIRMWARE.into()));
        }
        // The install's first boot presses Enter to boot its ISO; Esc would stop it.
        let first_boot_pending = crate::windows_install::state(&bundle)
            .map_err(CommandError::failed)?
            .is_some_and(|state| !state.finished && !state.first_boot_done);
        if first_boot_pending {
            return Err(CommandError::Disabled(
                "The VM's unattended Windows install hasn't started yet: Power On starts it, and the firmware can be opened once it has.".into(),
            ));
        }
    }
    let resuming = bundle.suspended().map_err(CommandError::failed)?.is_some();
    let launcher::Prepared { warnings, devices } = if resuming {
        engine.prepare_networks(bundle.spec())
    } else {
        engine.prepare_fresh_start(bundle.spec())
    }
    .map_err(CommandError::failed)?;
    let with_warnings = |mut result: Value| {
        if let (false, Some(object)) = (warnings.is_empty(), result.as_object_mut()) {
            object.insert("warnings".into(), json!(warnings));
        }
        result
    };
    if resuming {
        let mut vm =
            launcher::resume_with(&bundle, &engine.host, devices).map_err(CommandError::failed)?;
        // The saved state goes before the guest runs, so it is never loaded twice: once
        // the guest has written to its disks, that memory no longer matches them.
        if let Err(error) = bundle.discard_suspended() {
            let _ = vm.power_off();
            return Err(CommandError::failed(error));
        }
        vm.cont().map_err(CommandError::failed)?;
        vm.sync_clock();
        let pid = vm.pid();
        engine.insert_running(id, vm);
        let usb = crate::usb_attach::auto_connect(engine, &id, &bundle.spec().usb);
        let mut result = with_warnings(json!({"id": id, "pid": pid, "resumed": true}));
        add_warnings(&mut result, usb);
        return Ok(result);
    }
    // A fresh start after an unattended install ended: the installer ISO comes out and
    // the answer disk is no longer made.
    let finish_failed = crate::windows_install::finish(&engine.host, &mut bundle)
        .err()
        .map(|e| format!("the finished install couldn't be wrapped up: {e}"));
    // A generalized Windows starting again goes through its first start, answered as a
    // clone's would be, and is no longer generalized.
    let regeneralized = again_out_of_box(engine, &bundle).err();
    if bundle.spec().virtio_at_next_start {
        // A fresh start: the virtio devices the user chose take over now.
        let _lock = bundle.lock().map_err(CommandError::failed)?;
        let mut spec = bundle.spec().clone();
        spec.switch_to_virtio();
        bundle.save_spec(spec).map_err(CommandError::failed)?;
    }
    let mut vm = if to_firmware {
        launcher::start_to_firmware(&bundle, &engine.host, devices)
    } else {
        launcher::start_with(&bundle, &engine.host, devices)
    }
    .map_err(CommandError::failed)?;
    let pid = vm.pid();
    let tools = tools_at_start(&engine.host, bundle.spec(), &mut vm);
    // An unattended install's first boot has begun: later starts press no keys, since
    // booting the ISO again would start Setup over.
    let first_boot = crate::windows_install::first_boot_done(&bundle)
        .err()
        .map(|e| format!("{e}; the next start may begin Setup again"));
    engine.insert_running(id, vm);
    let usb = crate::usb_attach::auto_connect(engine, &id, &bundle.spec().usb);
    let mut result = with_warnings(json!({"id": id, "pid": pid}));
    if to_firmware && let Some(fields) = result.as_object_mut() {
        let note = match bundle.spec().firmware {
            spec::Firmware::Uefi { .. } => "The VM opens its UEFI setup screen in a few seconds; choose Continue there to boot.".to_owned(),
            spec::Firmware::Bios {} => format!(
                "Press Esc in the VM's console within {} seconds for its boot menu.",
                launcher::BIOS_MENU_WAIT / 1000
            ),
        };
        fields.insert("note".into(), json!(note));
    }
    add_warnings(
        &mut result,
        [finish_failed, regeneralized, tools, first_boot]
            .into_iter()
            .flatten()
            .chain(usb),
    );
    Ok(result)
}

/// Adds `more` to `result`'s warnings.
fn add_warnings(result: &mut Value, more: impl IntoIterator<Item = String>) {
    for why in more {
        if let Some(object) = result.as_object_mut() {
            let warnings = object.entry("warnings").or_insert_with(|| json!([]));
            if let Some(list) = warnings.as_array_mut() {
                list.push(json!(why));
            }
        }
    }
}

/// The tools disk for a guest: the host's virtio-win ISO for Windows, the Linux and BSD
/// tools disk for others.
fn tools_iso(host: &crate::host::Host, windows: bool) -> Result<std::path::PathBuf, String> {
    if windows {
        host.virtio_win
            .as_ref()
            .map(|iso| iso.path.clone())
            .map_err(Clone::clone)
    } else {
        crate::guest_tools::write_unix_tools(&host.runtime_root)
    }
}

/// Puts the tools disk in a VM that starts with it ([`spec::VmSpec::tools_at_start`]);
/// says why not when it can't. The VM runs either way.
fn tools_at_start(
    host: &crate::host::Host,
    spec: &spec::VmSpec,
    vm: &mut launcher::RunningVm,
) -> Option<String> {
    if !spec.tools_at_start || crate::cmdline::tools_drive(spec).is_err() {
        return None;
    }
    let windows = spec.guest.family == GuestFamily::Windows;
    tools_iso(host, windows)
        .and_then(|iso| vm.insert_tools(&iso).map_err(|e| e.to_string()))
        .err()
        .map(|why| format!("The guest tools disk isn't in the tools drive: {why}"))
}

fn shut_down(engine: &mut Engine, params: &Params) -> Output {
    let id = open(params)?.spec().id;
    let vm = engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
    vm.request_shutdown().map_err(CommandError::failed)?;
    Ok(json!({"requested": true}))
}

/// Why a guest without its agent can't be asked to restart.
const NO_AGENT_TO_RESTART: &str = "The guest can't be asked to restart: its guest agent isn't connected. Install the guest tools, restart from inside the guest, or use Reset, which doesn't ask the guest.";

/// Asks the running VM's guest to restart. QEMU's virtual power button only shuts a
/// guest down, so this goes through the guest agent.
fn restart(engine: &mut Engine, params: &Params) -> Output {
    let id = open(params)?.spec().id;
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    let vm = engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
    if !vm.status().map_err(CommandError::failed)?.running {
        return Err(CommandError::Disabled(
            "The VM is paused: let it run on first.".into(),
        ));
    }
    if !vm.agent_connected().map_err(CommandError::failed)? {
        return Err(CommandError::Disabled(NO_AGENT_TO_RESTART.into()));
    }
    vm.guest_agent(AGENT_WAIT)
        .map_err(CommandError::failed)?
        .restart()
        .map_err(CommandError::failed)?;
    Ok(json!({"requested": true}))
}

fn power_off(engine: &mut Engine, params: &Params) -> Output {
    let id = open(params)?.spec().id;
    let vm = engine
        .take_running(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
    let root = vm.root().to_owned();
    let exit = vm.power_off().map_err(CommandError::failed)?;
    super::options::after_stop(engine, &root);
    Ok(json!({"exit_code": exit.code()}))
}

/// How long `vm.addresses` waits for the guest agent.
const AGENT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The longest `/proc/net/arp` read.
const MAX_ARP: u64 = 256 * 1024;

fn addresses(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    Ok(address_report(engine, bundle.spec()))
}

/// What `vm.addresses` reports for the VM with `spec`.
pub(crate) fn address_report(engine: &mut Engine, spec: &spec::VmSpec) -> Value {
    use std::io::Read;

    engine.reap_exited();
    let here = engine.running_mut(&spec.id).is_some();
    let running = here || engine.is_running_elsewhere(&spec.id);
    // The guest agent answers only through the process that runs the VM.
    let (agent, interfaces) = match engine.running_mut(&spec.id) {
        None => ("unavailable", Vec::new()),
        Some(vm) => match vm.agent_connected() {
            Ok(true) => match vm
                .guest_agent(AGENT_WAIT)
                .and_then(|mut agent| agent.interfaces().map_err(launcher::LaunchError::from))
            {
                Ok(interfaces) => ("answered", interfaces),
                Err(_) => ("no-answer", Vec::new()),
            },
            _ => ("not-connected", Vec::new()),
        },
    };
    let registry = net::Networks::load(&engine.host.networks).ok();
    let mut arp = String::new();
    let _ = std::fs::File::open("/proc/net/arp")
        .and_then(|file| file.take(MAX_ARP).read_to_string(&mut arp));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let adapters: Vec<Value> = spec
        .nics
        .iter()
        .map(|nic| {
            let network = nic
                .network
                .network()
                .and_then(|name| registry.as_ref()?.get(name));
            let sources = Sources {
                interfaces: &interfaces,
                arp: &arp,
                now,
                leases: network.map(|n| engine.host.leases_path(&n.name)),
            };
            adapter_addresses(nic, network, running, agent == "answered", &sources)
        })
        .collect();
    json!({"running": running, "guest_agent": agent, "adapters": adapters})
}

fn connect(engine: &mut Engine, params: &Params) -> Output {
    use crate::connect::{self as c, Choice};

    let bundle = open(params)?;
    let spec = bundle.spec().clone();
    let id = spec.id;
    let rdp = spec.guest.family == GuestFamily::Windows;
    let (protocol, guest_port) = if rdp {
        ("rdp", c::RDP_PORT)
    } else {
        ("ssh", c::SSH_PORT)
    };
    let report = address_report(engine, &spec);
    let choice = c::choose(&report, params.text("adapter"), guest_port);
    let waiting = |hint: String| json!({"ready": false, "protocol": protocol, "hint": hint});
    let (adapter, host, port, via) = match choice {
        Choice::Waiting { hint } => return Ok(waiting(hint)),
        Choice::Address { adapter, address } => (adapter, address, guest_port, "address"),
        Choice::Forward {
            adapter,
            host,
            port,
        } => (adapter, host, port, "forward"),
        Choice::NeedsForward { adapter } => {
            let vm = engine
                .running_mut(&id)
                .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
            let localhost = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
            match vm.connect_forward(&adapter, guest_port) {
                Some(port) => (adapter, localhost, port, "forward"),
                None => {
                    // A port free a moment ago can be taken before QEMU binds it.
                    let mut made = None;
                    let mut last = None;
                    for _ in 0..3 {
                        let port = c::free_port().ok_or_else(|| {
                            CommandError::Failed("no free port on 127.0.0.1".into())
                        })?;
                        match vm.add_connect_forward(&adapter, guest_port, port) {
                            Ok(()) => {
                                made = Some(port);
                                break;
                            }
                            Err(e) => last = Some(e),
                        }
                    }
                    match (made, last) {
                        (Some(port), _) => (adapter, localhost, port, "new-forward"),
                        (None, Some(e)) => return Err(CommandError::failed(e)),
                        (None, None) => return Err(CommandError::Failed("no port forward".into())),
                    }
                }
            }
        }
    };
    let mut result = json!({
        "ready": false,
        "protocol": protocol,
        "adapter": adapter,
        "host": host.to_string(),
        "port": port,
        "via": via,
    });
    let set = |result: &mut Value, key: &str, value: Value| {
        if let Some(object) = result.as_object_mut() {
            object.insert(key.into(), value);
        }
    };
    let probe = if rdp { c::Probe::Rdp } else { c::Probe::Ssh };
    if !c::answers(std::net::SocketAddr::new(host, port), probe) {
        let hint = if rdp {
            "Waiting for Remote Desktop: the guest doesn't answer on its port yet. It may still be starting; Remote Desktop must be turned on in Windows' settings."
        } else {
            "Waiting for SSH: the guest doesn't answer yet. It may still be starting; if this goes on, check an SSH server is installed and running in it."
        };
        set(&mut result, "hint", json!(hint));
        return Ok(result);
    }

    let command = if rdp {
        let install = crate::windows_install::state(&bundle).map_err(CommandError::failed)?;
        let user = params
            .text("user")
            .map(str::to_owned)
            .or_else(|| install.map(|state| state.user));
        set(&mut result, "user", json!(user));
        if matches!(
            crate::windows_install::password(&engine.host, &spec),
            Ok(Some(_))
        ) {
            set(&mut result, "password", json!("vm.password shows it"));
        }
        c::rdp_args(host, port, user.as_deref()).ok_or_else(|| {
            CommandError::Failed(
                "no Remote Desktop client is installed: install FreeRDP (xfreerdp) or Remmina"
                    .into(),
            )
        })?
    } else {
        let seed = cloud_init::config_of(&bundle).map_err(CommandError::failed)?;
        let user = params
            .text("user")
            .map(str::to_owned)
            .or_else(|| seed.as_ref().map(|s| s.user.clone()));
        let pinned = match &seed {
            Some(seed) => {
                let alias = format!("vmcraft-{id}");
                let known_hosts = c::write_known_hosts(&engine.host, &alias, &seed.host_key)
                    .map_err(CommandError::failed)?;
                let agent = c::ensure_agent(&engine.host).map_err(CommandError::failed)?;
                c::load_key(&engine.host, &agent).map_err(CommandError::failed)?;
                Some(c::Pinned {
                    agent,
                    known_hosts,
                    alias,
                })
            }
            None => None,
        };
        set(
            &mut result,
            "host_key",
            json!(if pinned.is_some() { "pinned" } else { "ask" }),
        );
        set(&mut result, "user", json!(user));
        c::ssh_args(user.as_deref(), host, port, pinned.as_ref()).map_err(CommandError::failed)?
    };
    set(&mut result, "ready", json!(true));
    set(&mut result, "command_line", json!(c::shell_line(&command)));
    set(&mut result, "command", json!(command));
    let mut opened = false;
    if params.flag("terminal").unwrap_or(false) {
        let to_run: Vec<std::ffi::OsString> = if rdp {
            command.iter().map(std::ffi::OsString::from).collect()
        } else {
            let (name, program) = c::find_terminal().ok_or_else(|| {
                CommandError::Failed("no terminal program found to open ssh in".into())
            })?;
            c::terminal_command(name, &program, &command)
        };
        c::spawn_detached(&to_run).map_err(CommandError::failed)?;
        opened = true;
    }
    set(&mut result, "opened", json!(opened));
    Ok(result)
}

/// What `vm.addresses` reads its addresses from.
struct Sources<'a> {
    interfaces: &'a [qmp::ga::Interface],
    arp: &'a str,
    now: u64,
    leases: Option<std::path::PathBuf>,
}

/// One adapter's entry in `vm.addresses`.
fn adapter_addresses(
    nic: &Nic,
    network: Option<&net::Network>,
    running: bool,
    agent_answered: bool,
    sources: &Sources<'_>,
) -> Value {
    use crate::addresses::{from_agent, from_arp, from_leases, merge};

    let mac = nic.mac.to_string();
    let mode = serde_json::to_value(&nic.network)
        .ok()
        .and_then(|v| v.get("mode").cloned())
        .unwrap_or(Value::Null);
    let mut entry = json!({
        "adapter": nic.id,
        "mac": mac,
        "mode": mode,
        "network": nic.network.network(),
    });
    let prefix = network.and_then(|n| n.subnet).map(|s| s.prefix());
    // vmcraft's DHCP and the host's neighbour table see only networks vmcraft serves
    // or the host is on.
    let (leases, neighbours) = match &nic.network {
        NetworkAttachment::Private { .. } => (true, false),
        NetworkAttachment::HostOnly { .. } | NetworkAttachment::NatNetwork { .. } => (true, true),
        _ => (false, false),
    };
    let found = if running {
        merge([
            from_agent(sources.interfaces, &mac),
            match (&sources.leases, leases && network.is_some_and(|n| n.dhcp)) {
                (Some(path), true) => {
                    from_leases(&switch::load_leases(path), &mac, sources.now, prefix)
                }
                _ => Vec::new(),
            },
            if neighbours {
                from_arp(sources.arp, &mac, prefix)
            } else {
                Vec::new()
            },
        ])
    } else {
        Vec::new()
    };
    let (state, hint) = match &nic.network {
        NetworkAttachment::Disconnected {} => ("disconnected", None),
        _ if !running => ("stopped", None),
        NetworkAttachment::Nat { forwards } => {
            if let Some(object) = entry.as_object_mut() {
                object.insert("forwards".into(), json!(forward_forms(forwards)));
            }
            let hint = if forwards.is_empty() {
                "This adapter's NAT is the VM's own: nothing outside the VM can reach it until it has a port forward (vm.forward-add)."
            } else {
                "This adapter's NAT is the VM's own: reach the guest through its port forwards."
            };
            ("forwarded", Some(hint.to_owned()))
        }
        _ if !found.is_empty() => ("ok", None),
        NetworkAttachment::Bridged { .. } => (
            "waiting",
            Some(if agent_answered {
                "Waiting for address: the guest has none on this adapter yet.".to_owned()
            } else {
                "Waiting for address: on a bridged network the address comes from that network's own DHCP server, which vmcraft can't see. vmcraft reads it from the guest agent: install the QEMU guest agent in the guest (qemu-guest-agent).".to_owned()
            }),
        ),
        _ if network.is_some_and(|n| !n.dhcp) => (
            "waiting",
            Some(format!(
                "Waiting for address: vmcraft doesn't hand out addresses on \"{}\". Give the guest a fixed address, and install the QEMU guest agent in it so vmcraft can read it.",
                nic.network.network().unwrap_or_default()
            )),
        ),
        _ => (
            "waiting",
            Some("Waiting for address: the guest hasn't taken one yet and may still be starting. If this goes on, check the guest asks for its address by DHCP, or install the QEMU guest agent in it so vmcraft reads its addresses directly.".to_owned()),
        ),
    };
    if let Some(object) = entry.as_object_mut() {
        object.insert("state".into(), json!(state));
        object.insert("hint".into(), json!(hint));
        object.insert("addresses".into(), json!(found));
    }
    entry
}

/// A NAT adapter's port forwards as the host sees them, with the ssh command for one
/// to the guest's port 22.
fn forward_forms(forwards: &[spec::PortForward]) -> Vec<Value> {
    forwards
        .iter()
        .map(|forward| {
            let local = forward.host_address.is_unspecified() || forward.host_address.is_loopback();
            let host = if local {
                "localhost".to_owned()
            } else {
                forward.host_address.to_string()
            };
            let tcp = matches!(forward.protocol, spec::Protocol::Tcp);
            let ssh = (tcp && forward.guest_port == 22).then(|| match forward.host_port {
                22 => format!("ssh {host}"),
                port => format!("ssh -p {port} {host}"),
            });
            json!({
                "protocol": if tcp { "tcp" } else { "udp" },
                "host": host,
                "port": forward.host_port,
                "guest_port": forward.guest_port,
                "ssh": ssh,
            })
        })
        .collect()
}

/// Presses Ctrl+Alt+Del in the running guest.
fn send_ctrl_alt_del(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let id = bundle.spec().id;
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?
        .send_ctrl_alt_del()
        .map_err(CommandError::failed)?;
    Ok(json!({}))
}

/// Puts guest tools in the running VM's tools drive, or empties it; says what is in it.
fn tools_disk(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let spec = bundle.spec();
    let id = spec.id;
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    if let Err(why) = crate::cmdline::tools_drive(spec) {
        return Err(CommandError::Disabled(format!(
            "This VM has no tools drive: {why}."
        )));
    }
    let iso = match params.text("disk") {
        Some("virtio-win") => Some(
            engine
                .host
                .virtio_win
                .as_ref()
                .map(|iso| iso.path.clone())
                .map_err(|why| CommandError::Failed(why.clone()))?,
        ),
        Some("linux") => Some(
            crate::guest_tools::write_unix_tools(&engine.host.runtime_root)
                .map_err(CommandError::Failed)?,
        ),
        _ => None,
    };
    let vm = engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
    match (params.text("disk"), iso) {
        (_, Some(iso)) => vm.insert_tools(&iso),
        (Some(_), None) => vm.eject_tools(),
        (None, None) => Ok(()),
    }
    .map_err(CommandError::failed)?;
    let media = vm.tools_media().map_err(CommandError::failed)?;
    Ok(json!({"tools_disk": media}))
}

/// The guest tools' state, from what the guest agent said this run, else asking it.
fn tools(engine: &mut Engine, params: &Params) -> Output {
    use crate::tools_status::{Report, ToolsState, assess, read};
    let bundle = open(params)?;
    let spec = bundle.spec();
    let id = spec.id;
    let windows = spec.guest.family == spec::GuestFamily::Windows;
    engine.reap_exited();
    let virtio_win = engine.host.virtio_win.as_ref().ok().map(|iso| iso.version);
    if engine.is_running_elsewhere(&id) {
        return Ok(Report::new(
            ToolsState::Unknown,
            "The VM runs in another process, which has its guest agent.",
        )
        .to_json());
    }
    let install = engine.installs().of(&id);
    let Some(vm) = engine.running_mut(&id) else {
        engine.installs().forget(&id);
        return Ok(Report::new(ToolsState::Unknown, "The VM is not running.").to_json());
    };
    let with_install = |report: Value| match &install {
        Some(install) => {
            let mut report = report;
            if let Some(fields) = report.as_object_mut() {
                fields.insert("install".into(), install.to_json());
            }
            report
        }
        None => report,
    };
    if install
        .as_ref()
        .is_some_and(|install| install.newly_finished())
    {
        vm.set_tools_seen(None);
    }
    if !vm.agent_connected().map_err(CommandError::failed)? {
        vm.set_tools_seen(None);
        return Ok(with_install(
            Report::new(
                ToolsState::Missing,
                "No guest agent is running in the guest (it may still be starting).",
            )
            .to_json(),
        ));
    }
    if params.flag("refresh") == Some(true) {
        vm.set_tools_seen(None);
    }
    if vm.tools_seen().is_none() {
        let seen = vm
            .guest_agent(AGENT_WAIT)
            .and_then(|mut agent| read(&mut agent, windows).map_err(launcher::LaunchError::from));
        match seen {
            Ok(seen) => vm.set_tools_seen(Some(seen)),
            Err(e) => {
                return Ok(with_install(
                    Report::new(
                        ToolsState::Unknown,
                        format!("The guest agent doesn't answer: {e}."),
                    )
                    .to_json(),
                ));
            }
        }
    }
    let report = vm
        .tools_seen()
        .map(|seen| assess(seen, windows, virtio_win))
        .unwrap_or_else(|| Report::new(ToolsState::Unknown, "The guest agent said nothing."));
    // A Linux or BSD guest's marker is written after the guest agent starts (installing
    // the agent's package starts it), so an answer without one is read again next time
    // rather than kept until the agent goes away.
    if !windows && vm.tools_seen().is_some_and(|seen| seen.marker.is_none()) {
        vm.set_tools_seen(None);
    }
    let mut value = report.to_json();
    if let (Some(offer), Some(fields)) =
        (virtio_offer(bundle.spec(), &report), value.as_object_mut())
    {
        fields.insert("virtio_devices".into(), json!(offer));
    }
    if matches!(report.state, ToolsState::Installed | ToolsState::Outdated)
        && bundle.spec().tools_at_start
    {
        // The drivers are in: later starts need no tools disk. Best effort; it is
        // tried again at the next report.
        let mut bundle = bundle;
        if let Ok(_lock) = bundle.lock() {
            let mut spec = bundle.spec().clone();
            spec.tools_at_start = false;
            let _ = bundle.save_spec(spec);
        }
    }
    Ok(with_install(value))
}

fn install_status(engine: &mut Engine, params: &Params) -> Output {
    use crate::windows_install::{self as w, Progress};
    let mut bundle = open(params)?;
    let id = bundle.spec().id;
    engine.reap_exited();
    let generalize = generalize_report(engine, &bundle)?;
    let Some(state) = w::state(&bundle).map_err(CommandError::failed)? else {
        let mut report = json!({"state": "none", "hint": "The VM has no unattended install."});
        if let (Some(generalize), Some(fields)) = (generalize, report.as_object_mut()) {
            fields.insert("generalize".into(), generalize);
        }
        return Ok(report);
    };
    let mut finished = state.finished;
    let progress = if engine.is_running_elsewhere(&id) {
        Progress::Unknown("The VM runs in another process, which has its guest agent.".into())
    } else if let Some(vm) = engine.running_mut(&id) {
        match &state.outcome {
            Some(_) => w::progress_when_off(&state),
            None => match vm.agent_connected() {
                Ok(false) => Progress::Setup,
                // Setup's heaviest disk work can hold QEMU past the usual wait on a
                // slow disk (seen copying Windows' files, M9.7): the install goes on,
                // and the next question gets the answer.
                Err(launcher::LaunchError::Qmp(qmp::QmpError::Timeout)) => Progress::Unknown(
                    "QEMU is busy with the VM's disks; the install goes on.".into(),
                ),
                Err(e) => return Err(CommandError::failed(e)),
                Ok(true) => match vm.guest_agent(AGENT_WAIT) {
                    Ok(mut agent) => w::read_progress(&mut agent),
                    // Its port can look open while the firmware or Setup runs: the agent
                    // only starts once the first logon has installed the tools.
                    Err(_) => Progress::Setup,
                },
            },
        }
    } else {
        let progress = w::progress_when_off(&state);
        finished |= w::finish(&engine.host, &mut bundle).map_err(CommandError::failed)?;
        progress
    };
    w::record_outcome(&bundle, &progress).map_err(CommandError::failed)?;
    let mut report = json!({
        "state": progress.word(),
        "hint": progress.hint(),
        "user": state.user,
        "edition": w::edition_for(bundle.spec(), &state),
        "finished": finished,
    });
    if let Some(fields) = report.as_object_mut() {
        if let Progress::Failed(why) = &progress {
            fields.insert("why".into(), json!(why));
        }
        // A clone's first start installs nothing: its edition is its template's.
        if state.out_of_box {
            fields.remove("edition");
        }
        match generalize {
            Some(generalize) => {
                fields.insert("generalize".into(), generalize);
            }
            None if progress == Progress::Done && !state.out_of_box => {
                fields.insert(
                    "next".into(),
                    json!("To make many VMs from this one, generalize it (vm.generalize) while it runs; once it has shut down, make it a template (vm.make-template) and clone it."),
                );
            }
            None => {}
        }
    }
    Ok(report)
}

/// The VM's generalize record, brought up to date: followed through the guest agent
/// while the VM runs here, done once it is off.
fn generalize_report(engine: &mut Engine, bundle: &Bundle) -> Result<Option<Value>, CommandError> {
    use crate::windows_install::{self as w, GeneralizeStep};
    let id = bundle.spec().id;
    let state = if engine.is_running_elsewhere(&id) {
        w::generalize_state(bundle)
    } else if let Some(vm) = engine.running_mut(&id) {
        match vm.guest_agent(AGENT_WAIT) {
            Ok(mut agent) => w::follow_generalize(&mut agent, bundle),
            Err(_) => w::generalize_state(bundle),
        }
    } else {
        w::generalize_stopped(bundle)
    }
    .map_err(CommandError::failed)?;
    Ok(state.map(|state| {
        let hint = match &state.step {
            GeneralizeStep::Running { .. } => "sysprep is generalizing Windows; it shuts the VM down when done.".to_owned(),
            GeneralizeStep::Failed { why } => format!("Generalizing failed: {why}"),
            GeneralizeStep::Done => "Windows is generalized: make the VM a template (vm.make-template) and clone it; each clone gets its own computer name at its first start.".to_owned(),
        };
        json!({
            "state": state.step.word(),
            "user": state.user,
            "existing_account": state.existing_account,
            "hint": hint,
        })
    }))
}

/// A generalized Windows VM (not a template) starting again: it is answered as a clone
/// of itself would be, and is no longer generalized.
fn again_out_of_box(engine: &Engine, bundle: &Bundle) -> Result<(), String> {
    use crate::windows_install as w;
    let generalized = w::generalize_stopped(bundle)
        .map(|state| state.filter(|s| s.step == w::GeneralizeStep::Done))
        .map_err(|e| e.to_string())?;
    let Some(generalized) = generalized else {
        return Ok(());
    };
    let begun = w::begin_out_of_box(&engine.host, bundle, (bundle.spec(), &generalized));
    bundle
        .remove_generalize_state()
        .map_err(|e| e.to_string())?;
    begun.map(|_| ()).map_err(|e| {
        format!("Windows was generalized and asks its first-start questions now ({e})")
    })
}

fn generalize(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let spec = bundle.spec();
    let id = spec.id;
    if spec.guest.family != GuestFamily::Windows {
        return Err(CommandError::Disabled(
            "Only Windows is generalized; Linux and BSD clones get a new cloud-init seed instead."
                .into(),
        ));
    }
    let vm = engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("Start the VM to generalize it.".into()))?;
    if !vm.agent_connected().map_err(CommandError::failed)? {
        return Err(CommandError::Disabled(
            "The guest agent isn't running in Windows: install the guest tools first.".into(),
        ));
    }
    let mut agent = vm.guest_agent(AGENT_WAIT).map_err(CommandError::failed)?;
    let state = crate::windows_install::start_generalize(
        &engine.host,
        &mut agent,
        &bundle,
        params.text("user"),
    )
    .map_err(CommandError::failed)?;
    Ok(json!({
        "state": state.step.word(),
        "user": state.user,
        "existing_account": state.existing_account,
        "hint": "sysprep generalizes Windows and shuts the VM down; then make it a template (vm.make-template). vm.install-status follows it.",
    }))
}

fn password(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    if bundle.spec().guest.family != GuestFamily::Windows {
        let config = cloud_init::config_of(&bundle)
            .map_err(CommandError::failed)?
            .filter(|config| config.console_password)
            .ok_or_else(|| {
                CommandError::Failed(
                    "vmcraft made no password for this VM: its account logs in with your SSH key (Connect now)".into(),
                )
            })?;
        let password = cloud_init::console_password(&engine.host, &bundle.spec().id)
            .map_err(CommandError::failed)?
            .ok_or_else(|| {
                CommandError::Failed(
                    "the console password was offered once and has been forgotten: it is wherever you stored it. To set a new one, sign in with Connect now and run passwd".into(),
                )
            })?;
        return Ok(json!({"user": config.user, "password": password.as_str()}));
    }
    let password = crate::windows_install::password(&engine.host, bundle.spec())
        .map_err(CommandError::failed)?
        .ok_or_else(|| {
            CommandError::Failed(
                "this computer's keyring has no Windows password for this VM: vmcraft makes one only for an unattended install".into(),
            )
        })?;
    let user = crate::windows_install::state(&bundle)
        .map_err(CommandError::failed)?
        .map(|state| state.user);
    Ok(json!({"user": user, "password": password.as_str()}))
}

fn forget_password(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let has_one = cloud_init::config_of(&bundle)
        .map_err(CommandError::failed)?
        .is_some_and(|config| config.console_password);
    if !has_one {
        return Err(CommandError::Failed(
            "the VM has no console password vmcraft keeps".into(),
        ));
    }
    cloud_init::forget_console_password(&engine.host, &bundle.spec().id)
        .map_err(CommandError::failed)?;
    Ok(json!({"forgotten": true}))
}

/// Whether to offer virtio devices (`offered`), or say they come at the next start
/// (`pending`): only to a guest whose virtio drivers were seen, while it still has
/// devices chosen for guests without them.
fn virtio_offer(spec: &spec::VmSpec, report: &crate::tools_status::Report) -> Option<&'static str> {
    use crate::tools_status::ToolsState;
    let drivers_in = spec.guest.family == GuestFamily::Windows
        && matches!(report.state, ToolsState::Installed | ToolsState::Outdated)
        && !report.drivers.is_empty();
    if !drivers_in || !spec.has_plain_devices() {
        None
    } else if spec.virtio_at_next_start {
        Some("pending")
    } else {
        Some("offered")
    }
}

/// Chooses virtio devices for the VM's next start, or takes the choice back.
fn use_virtio_devices(engine: &mut Engine, params: &Params) -> Output {
    let (mut bundle, _) = open_repaired(engine, params)?;
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    let on = params.flag("on").unwrap_or(true);
    if on && !spec.has_plain_devices() {
        return Err(CommandError::Disabled(
            "The VM already has a virtio display and network adapters.".into(),
        ));
    }
    spec.virtio_at_next_start = on;
    bundle.save_spec(spec).map_err(CommandError::failed)?;
    Ok(json!({"virtio_at_next_start": on}))
}

/// Puts the right tools disk in and, with a guest agent answering, runs its installer.
fn install_tools(engine: &mut Engine, params: &Params) -> Output {
    use crate::tools_install::{Pace, unix_plan, windows_plan};
    let bundle = open(params)?;
    let spec = bundle.spec();
    let id = spec.id;
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    if let Err(why) = crate::cmdline::tools_drive(spec) {
        return Err(CommandError::Disabled(format!(
            "This VM has no tools drive: {why}."
        )));
    }
    let windows = spec.guest.family == spec::GuestFamily::Windows;
    let (disk, label, instructions) = if windows {
        let iso = engine
            .host
            .virtio_win
            .as_ref()
            .map_err(|why| CommandError::Failed(why.clone()))?;
        if !iso.installer {
            return Err(CommandError::Failed(format!(
                "The virtio-win ISO ({}) is older than 0.1.173 and has no {}: choose a newer one.",
                iso.version_text(),
                crate::guest_tools::INSTALLER
            )));
        }
        let label = format!("virtio-win-{}", iso.version_text());
        let instructions = format!(
            "In the guest, open the CD/DVD drive \"{label}\" and run {} as an administrator.",
            crate::guest_tools::INSTALLER
        );
        (iso.path.clone(), label, instructions)
    } else {
        let disk = crate::guest_tools::write_unix_tools(&engine.host.runtime_root)
            .map_err(CommandError::Failed)?;
        let label = crate::guest_tools::unix_tools_label();
        let instructions = format!(
            "In the guest, as root: mount -o ro /dev/disk/by-label/{label} /mnt && sh /mnt/install.sh"
        );
        (disk, label, instructions)
    };
    if engine
        .installs()
        .of(&id)
        .is_some_and(|install| !install.finished())
    {
        return Err(CommandError::Failed(
            "The guest tools are already being installed in this VM.".into(),
        ));
    }
    let vm = engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
    vm.insert_tools(&disk).map_err(CommandError::failed)?;
    vm.set_tools_seen(None);
    if !vm.agent_connected().map_err(CommandError::failed)? {
        return Ok(
            json!({"tools_disk": disk, "label": label, "install": "by-hand",
                         "instructions": instructions}),
        );
    }
    let socket = vm.agent_socket();
    let plan = if windows { windows_plan() } else { unix_plan() };
    engine
        .installs()
        .start(
            id,
            plan,
            crate::transfer::connector(&socket),
            Pace::default(),
        )
        .map_err(CommandError::Failed)?;
    Ok(
        json!({"tools_disk": disk, "label": label, "install": "started",
              "instructions": instructions}),
    )
}

/// Checks the VM runs here, so its serial port can be opened.
fn serial_console(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let id = bundle.spec().id;
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    if engine.running_mut(&id).is_none() {
        return Err(CommandError::Disabled("The VM is not running.".into()));
    }
    Ok(json!({"serial": "com1"}))
}

/// Checks the running VM has a display a console can open.
fn console(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let id = bundle.spec().id;
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    let vm = engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?;
    // QEMU's D-Bus display when it has one; its VNC server, always there, otherwise.
    let display = if vm.has_display() { "dbus" } else { "vnc" };
    Ok(json!({"display": display}))
}

/// Starts copying a file into the running VM.
fn drop_file(engine: &mut Engine, params: &Params) -> Output {
    use crate::transfer::{Family, Job};
    let bundle = open(params)?;
    let spec = bundle.spec();
    let id = spec.id;
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    if spec.options.no_drag_and_drop {
        return Err(CommandError::Disabled(
            "Drag and drop is off for this VM: turn it on in its Settings › Options.".into(),
        ));
    }
    let family = Family::of(&spec.guest.family);
    let folder = match params.text("folder") {
        Some(folder) => {
            crate::transfer::guest_folder(folder, family).map_err(CommandError::Failed)?
        }
        None => crate::transfer::drop_folder(family),
    };
    let source = params
        .path("file")
        .ok_or_else(|| CommandError::BadArguments(vec!["file is required".into()]))?;
    let socket = engine
        .running_mut(&id)
        .ok_or_else(|| CommandError::Disabled("The VM is not running.".into()))?
        .agent_socket();
    let entry = engine
        .transfers()
        .start(
            id,
            Job {
                source,
                folder: folder.clone(),
                family,
            },
            crate::transfer::connector(&socket),
        )
        .map_err(CommandError::Failed)?;
    Ok(json!({"id": entry.id, "name": entry.name, "size": entry.size, "folder": folder}))
}

/// The VM's file copies.
fn transfers(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let family = crate::transfer::Family::of(&bundle.spec().guest.family);
    let copies: Vec<Value> = engine
        .transfers()
        .of(bundle.spec().id)
        .iter()
        .map(|entry| entry.to_json())
        .collect();
    Ok(json!({"transfers": copies, "folder": crate::transfer::drop_folder(family)}))
}

/// Stops one of the VM's file copies.
fn cancel_transfer(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let id = params.integer("id").unwrap_or(0);
    if engine.transfers().cancel(bundle.spec().id, id) {
        Ok(json!({"cancelled": id}))
    } else {
        Err(CommandError::Failed(format!(
            "No copy {id} into this VM is running."
        )))
    }
}

/// How long `vm.status` waits for QEMU to end after a question it didn't answer.
const EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(2);
/// How long a QEMU that closed its QMP connection (it does only as it ends) gets to
/// end: on a busy host it can take more than [`EXIT_GRACE`] to flush and go.
const CLOSED_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// How long to wait for QEMU to end after `error`.
fn exit_grace(error: &launcher::LaunchError) -> std::time::Duration {
    match error {
        launcher::LaunchError::Qmp(qmp::QmpError::Closed | qmp::QmpError::Broken(_)) => {
            CLOSED_GRACE
        }
        _ => EXIT_GRACE,
    }
}

fn status(engine: &mut Engine, params: &Params) -> Output {
    let bundle = open(params)?;
    let id = bundle.spec().id;
    engine.reap_exited();
    if engine.is_running_elsewhere(&id) {
        return Ok(json!({"state": "elsewhere", "running": true}));
    }
    if let Some(moved) = bundle.moved_away().map_err(CommandError::failed)? {
        return Ok(
            json!({"state": "moved", "running": false, "package": moved.package,
                         "moved": moved.moved}),
        );
    }
    // A guest that shut itself down: QEMU closes QMP a moment before its process
    // ends, so a failed question is "stopped" when the process ends right after.
    // The same holds for each of the three questions, asked one after another.
    let asked = engine.running_mut(&id).map(|vm| {
        let answers = vm.status().and_then(|status| {
            let agent = vm.agent_connected()?;
            Ok((status, agent, vm.clipboard_agent_connected()?))
        });
        match answers {
            Err(error) if vm.exits_within(exit_grace(&error)) => None,
            answers => Some(answers),
        }
    });
    let status = match asked {
        Some(None) => {
            engine.reap_exited();
            None
        }
        Some(Some(answer)) => Some(answer.map_err(CommandError::failed)?),
        None => None,
    };
    match (engine.running_mut(&id), status) {
        (None, _) | (Some(_), None)
            if bundle.suspended().map_err(CommandError::failed)?.is_some() =>
        {
            Ok(json!({"state": "suspended", "running": false}))
        }
        (None, _) | (Some(_), None) => Ok(json!({"state": "stopped", "running": false})),
        (Some(vm), Some((status, agent, clipboard))) => {
            let state = serde_json::to_value(status.status).map_err(CommandError::failed)?;
            if !agent {
                vm.set_tools_seen(None);
            }
            if engine
                .installs()
                .of(&id)
                .is_some_and(|install| install.newly_finished())
                && let Some(vm) = engine.running_mut(&id)
            {
                vm.set_tools_seen(None);
            }
            let windows = bundle.spec().guest.family == spec::GuestFamily::Windows;
            let virtio_win = engine.host.virtio_win.as_ref().ok().map(|iso| iso.version);
            let tools = match engine.running_mut(&id).and_then(|vm| vm.tools_seen()) {
                Some(seen) => json!(crate::tools_status::assess(seen, windows, virtio_win).state),
                None if !agent => json!(crate::tools_status::ToolsState::Missing),
                None => Value::Null,
            };
            let clock = engine
                .running_mut(&id)
                .and_then(|vm| vm.clock().map(crate::clock::ClockSync::to_json));
            let mut report = json!({"state": state, "running": status.running,
                  "guest_agent": agent,
                  "clipboard": crate::cmdline::clipboard_port(bundle.spec()),
                  "clipboard_agent": clipboard, "tools": tools});
            // Only for a VM whose memory was restored this run.
            if let (Some(clock), Some(fields)) = (clock, report.as_object_mut()) {
                fields.insert("clock".into(), clock);
            }
            Ok(report)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn virtio_devices_are_offered_once_the_drivers_are_seen() {
        use crate::tools_status::{Driver, Report, ToolsState};
        let mut spec =
            spec::VmSpec::from_json(include_str!("../../../spec/tests/data/v1-windows-11.json"))
                .unwrap();
        let mut report = Report::new(ToolsState::Installed, "");
        assert_eq!(virtio_offer(&spec, &report), None, "no drivers seen");
        report.drivers.push(Driver {
            name: "VirtIO Serial Driver".into(),
            version: "100.101.104.28500".into(),
            build: Some(285),
        });
        assert_eq!(virtio_offer(&spec, &report), Some("offered"));
        report.state = ToolsState::Outdated;
        assert_eq!(virtio_offer(&spec, &report), Some("offered"));
        spec.virtio_at_next_start = true;
        assert_eq!(virtio_offer(&spec, &report), Some("pending"));
        spec.switch_to_virtio();
        assert_eq!(virtio_offer(&spec, &report), None, "switched");
        let mut plain = spec.clone();
        plain.virtio_gpu = false;
        report.state = ToolsState::Missing;
        assert_eq!(virtio_offer(&plain, &report), None, "tools missing");
        report.state = ToolsState::Installed;
        plain.guest.family = GuestFamily::Other;
        assert_eq!(virtio_offer(&plain, &report), None, "Windows only");
    }

    fn nic(network: NetworkAttachment) -> Nic {
        Nic {
            id: "net0".into(),
            model: NicModel::VirtioNet,
            mac: "52:54:00:12:34:56".parse().unwrap(),
            network,
            connect_at_power_on: true,
            sr_iov: false,
        }
    }

    fn lab(dhcp: bool) -> net::Network {
        net::Network {
            name: "lab".into(),
            mode: net::Mode::HostOnly,
            subnet: Some(net::Subnet::new(Ipv4Addr::new(10, 43, 0, 0), 24).unwrap()),
            dhcp,
            host_adapter: None,
        }
    }

    fn sources<'a>(arp: &'a str, leases: Option<std::path::PathBuf>) -> Sources<'a> {
        Sources {
            interfaces: &[],
            arp,
            now: 100,
            leases,
        }
    }

    #[test]
    fn leases_and_neighbours_give_a_host_only_adapters_address() {
        let dir = tempfile::TempDir::new().unwrap();
        let leases = dir.path().join("lab.json");
        switch::save_leases(
            &leases,
            &[dhcp::LeaseRecord {
                mac: "52:54:00:12:34:56".into(),
                ip: Ipv4Addr::new(10, 43, 0, 2),
                expires: 500,
                bound: true,
            }],
        )
        .unwrap();
        let arp = "IP address HW type Flags HW address Mask Device\n\
                   10.43.0.7 0x1 0x2 52:54:00:12:34:56 * vmcb-1\n";
        let host_only = nic(NetworkAttachment::HostOnly {
            network: "lab".into(),
        });
        let entry = adapter_addresses(
            &host_only,
            Some(&lab(true)),
            true,
            false,
            &sources(arp, Some(leases.clone())),
        );
        assert_eq!(entry["state"], "ok");
        assert_eq!(entry["mode"], "host-only");
        assert_eq!(
            entry["addresses"],
            json!([
                {"address": "10.43.0.2", "prefix": 24, "family": "ipv4", "source": "dhcp"},
                {"address": "10.43.0.7", "prefix": 24, "family": "ipv4", "source": "neighbours"},
            ])
        );
        // Stopped, nothing is claimed.
        let entry = adapter_addresses(
            &host_only,
            Some(&lab(true)),
            false,
            false,
            &sources(arp, Some(leases)),
        );
        assert_eq!(entry["state"], "stopped");
        assert_eq!(entry["addresses"], json!([]));
    }

    #[test]
    fn waiting_adapters_say_what_they_need() {
        let hint = |nic: &Nic, network: Option<&net::Network>, answered| {
            let entry = adapter_addresses(nic, network, true, answered, &sources("", None));
            assert_eq!(entry["state"], "waiting");
            entry["hint"].as_str().unwrap().to_owned()
        };
        let host_only = nic(NetworkAttachment::HostOnly {
            network: "lab".into(),
        });
        assert!(hint(&host_only, Some(&lab(true)), false).contains("may still be starting"));
        assert!(hint(&host_only, Some(&lab(false)), false).contains("doesn't hand out"));
        let bridged = nic(NetworkAttachment::Bridged {
            network: "office".into(),
        });
        assert!(hint(&bridged, None, false).contains("guest agent"));
        assert!(hint(&bridged, None, true).contains("has none"));
        let off = adapter_addresses(
            &nic(NetworkAttachment::Disconnected {}),
            None,
            true,
            false,
            &sources("", None),
        );
        assert_eq!(off["state"], "disconnected");
    }

    #[test]
    fn nat_adapters_give_their_forwards_as_commands() {
        let forwards: Vec<spec::PortForward> = serde_json::from_value(json!([
            {"protocol": "tcp", "host_port": 2222, "guest_port": 22},
            {"protocol": "tcp", "host_address": "192.168.1.5", "host_port": 22, "guest_port": 22},
            {"protocol": "udp", "host_port": 5353, "guest_port": 53},
        ]))
        .unwrap();
        let entry = adapter_addresses(
            &nic(NetworkAttachment::Nat { forwards }),
            None,
            true,
            false,
            &sources("", None),
        );
        assert_eq!(entry["state"], "forwarded");
        let ssh: Vec<Value> = entry["forwards"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["ssh"].clone())
            .collect();
        assert_eq!(
            ssh,
            [
                json!("ssh -p 2222 localhost"),
                json!("ssh 192.168.1.5"),
                Value::Null
            ]
        );
        let none = adapter_addresses(
            &nic(NetworkAttachment::Nat { forwards: vec![] }),
            None,
            true,
            false,
            &sources("", None),
        );
        assert!(none["hint"].as_str().unwrap().contains("vm.forward-add"));
    }
}
