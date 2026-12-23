# Execution plan

The milestones, estimates and reasoning are in `docs/design-doc.md` ("v1.0 release
plan"). This file breaks the current milestone into tasks, one task id per commit.

## M0: foundation (about 3.5 developer-months including the UI shell)

| Id | Task | Depends on |
| --- | --- | --- |
| M0.1 | Versioned VM spec (`spec` crate, low): CPU, memory, firmware, disks, NICs, TPM; serde with a schema version and upgrade path; validation that treats input as hostile | – |
| M0.2 | VM bundle format: folder with spec, qcow2 disks, UEFI vars, swtpm state; import refuses paths outside the chosen folder | M0.1 |
| M0.3 | QMP client (`qmp` crate, low) on the `qapi` crate: connect, capabilities, typed commands and events, timeouts, hostile-reply tests | – |
| M0.4 | QEMU launcher (`engine`): build the command line from a spec, start OVMF and swtpm, connect QMP, stop cleanly. Fixed 22 Dec 2026: the setup adds swtpm's AppArmor rules, which Ubuntu's profile needs for VMs' TPMs | M0.1, M0.3 |
| M0.5 | Command registry (`engine`): id, label, shortcut, parameter docs, enabled check, implemented flag, tests | – |
| M0.6 | CLI (`apps/cli`) over the registry, including `vmcraft-cli verify` (release-verify) | M0.5 |
| M0.7 | Host agent (`agent`): runs VMs for the user, JSON control channel (polkit checks moved to M2, with the first privileged work) | M0.4, M0.5 |
| M0.8 | UI shell (`ui-egui`, `apps/desktop`): Workstation-style layout, all controls bound to command ids and disabled until implemented (build info is M0.9) | M0.5 |
| M0.9 | Desktop build script: commit (with `-dirty`), build time, profile, target, compiler; shown in the status bar and Help › About | M0.8 |
| M0.10 | Local REST API in the host agent, one more front end over the registry | M0.7 |
| M0.11 | Library: `vm.open`, `library.list`, `library.remove`; created and imported VMs join it; the desktop library panel and File › Open with a folder dialog | M0.8 |

Order: M0.1, M0.3 and M0.5 can go in any order; the registry comes before the UI shell
because the shell's controls bind to its command ids.

## M1: disks (about 2 developer-months)

Templates, linked clones, and a snapshot tree with revert, delete and merge. Report as
SSD and TRIM already shipped in M0 (spec and QEMU command line).

| Id | Task | Depends on |
| --- | --- | --- |
| M1.1 | Snapshot tree in the bundle: `snapshots.json` (versioned, size- and depth-capped, read as hostile) with each snapshot's id, parent, name, description, time, disk images and optional memory file; `verify_files` checks every chain against the tree (no cycles, no images the tree doesn't name); `vm.import` and `vm.verify` carry whole chains | M0.2 |
| M1.2 | Explicit backing chains: the launcher passes every layer of each disk as its own `-blockdev` node with `backing` set by vmcraft, so QEMU never follows a name stored in a qcow2 header. Needed for linked clones (M1.7), whose base lives outside the bundle | M1.1 |
| M1.3 | Disk-only snapshots of a shut-down VM: `vm.snapshot` adds a qcow2 overlay per disk (`qemu-img create -b`) and a tree node; `snapshot.list`; snapshot name and description validated | M1.1 |
| M1.4 | Snapshots of a running VM: QMP `blockdev-snapshot` across all disks as one transaction; with memory, the RAM and device state saved to a file in the bundle (migrate to file) and the guest resumed. Refused with the reason up front when a device can't save its state (the VFIO rule; no VFIO yet, so the check is the hook) | M1.2, M1.3 |
| M1.5 | Suspend and resume: `vm.suspend` saves the state as M1.4 does and stops QEMU; Power On resumes from it (`-incoming` from the file); a suspended VM's settings are locked until it resumes or the saved state is discarded | M1.4 |
| M1.6 | Revert, delete and merge: `snapshot.revert` (new empty overlay on the chosen snapshot, its memory restored when it has one), `snapshot.delete` (merge into the child: `qemu-img commit` or `rebase` when shut down, QMP `block-commit` or `block-stream` jobs with progress when running). Each step is written so a crash leaves a bundle `vm.verify` can repair | M1.3, M1.4 |
| M1.7 | Templates: `vm.make-template` turns a shut-down VM into a read-only template (disks flattened or kept as a chain, a template flag in the spec, shown in the library); `template.list`; `template.to-vm` (Convert to VM) turns it back; a template with linked clones can't be deleted or changed | M1.2 |
| M1.8 | Clones: `vm.clone` full (chain flattened with `qemu-img convert`) or linked (overlay on a template's disks, base referenced by template id and disk id, never by host path). A clone gets a new id, name, MAC addresses, UEFI variables copy and a fresh TPM; New VM from template in the CLI and REST API | M1.7 |
| M1.9 | Interface: Take Snapshot dialog (name, description, include memory), Snapshot Manager (tree, Take, Revert, Delete, Clone), Clone wizard (linked or full, name, folder), Suspend and Resume on the toolbar and summary page, template badge in the library, job progress in the status bar (deferred: needs the agent's job API, see status.md) | M1.3 to M1.8 |

Order: M1.1 first; then M1.2 and M1.3 in either order; M1.4 to M1.6 build the snapshot
tree on a running VM; M1.7 and M1.8 can start once M1.2 is in. The interface for each
command can land with its task, with M1.9 finishing the dialogs and the manager.

Decision (8 Dec 2026): a linked clone's base lives in the template's own bundle and is
referenced by template id, so `verify_files` keeps refusing backing files outside a
bundle. Moving a linked clone (M7) flattens it or copies the template too.

## M2: networking phase 1 (about 2 developer-months)

Named networks, NAT, bridged, host-only and private on Linux; vmcraft's own DHCP; IP
display; Connect now with SSH keys through cloud-init.

| Id | Task | Depends on |
| --- | --- | --- |
| M2.1 | Guest agent channel: every VM gets a virtio-serial port `org.qemu.guest_agent.0` on its own socket in the run folder; a `qga` client (sync handshake, `guest-ping`, `guest-info`, `guest-network-get-interfaces`), whose replies are hostile (size caps, timeouts, a guest that never answers); `vm.status` reports whether the agent answers | M0 |
| M2.2 | Named networks: a host-wide registry (`networks.json` in the config folder, versioned, read as hostile) of networks with a name, mode, subnet, DHCP on or off and port forwards; `network.list`, `network.create`, `network.edit`, `network.delete` (refused while a VM uses it), and `vm.network` to connect an adapter. The spec names networks, never host details: bridged and shared NAT adapters move to a network name, NAT adapters carry port forwards (spec version 2, version 1 read and upgraded) | M0 |
| M2.3 | Per-VM NAT on QEMU's own user networking (slirp, `-netdev user`): port forwards per adapter as `hostfwd` rules (TCP/UDP, IPv4, bound to 127.0.0.1 unless the user opts in), changed through `vm.forward-add` and `vm.forward-remove`; a taken port stops the start with QEMU's message. (Planned on passt; dropped, see the decisions below) | M2.2 |
| M2.4 | DHCP server (`dhcp` crate, low layer, no I/O): DHCPv4 packets parsed and built clean-room from RFC 2131 and 2132, leases keyed by MAC with a fixed address per VM, every packet hostile (fuzz-style tests); lease table readable for IP display | M0 |
| M2.5 | Private networks without root: an Ethernet switch in the host agent (MAC learning, frame and table size caps, one per private network) that QEMU joins with `-netdev stream` on a socket in the run folder; DHCP from M2.4 on the switch when the network has it on. The same design serves Windows phase 1 | M2.2, M2.4 |
| M2.6 | Privileged network helper and first run: a small root service (`netd`) that only creates and removes vmcraft's bridges, user-owned persistent taps and its own nftables table, checked against polkit actions; installed once with `pkexec` after a screen that explains each item (`host.setup`); tested in user and network namespaces (`unshare -rn`), never on the real host | M2.2 |
| M2.7a | Host-only networks: a bridge with the host's address, kept by the helper across reboots; a tap per adapter owned by the user, which QEMU opens with `-netdev tap,ifname=…,script=no`; DHCP from M2.4 served by the host agent through a tap of its own on the bridge (no guest packets parsed as root) | M2.4, M2.6 |
| M2.7b | Shared NAT networks: as host-only, plus an nftables masquerade rule and IP forwarding through the helper, the host as router and DNS servers in DHCP. Port forwards on shared NAT networks (a DNAT rule per forward in the helper's table, needing the guest's address from M2.9) were moved out to M2.9b | M2.7a |
| M2.8 | Bridged networks: a bridged network names a host adapter (kept in the host's network registry, never in the spec); macvtap first (no change to the host's own connection), with the reason shown when the host can't reach the VM; Wi-Fi adapters refused with the explanation; a Linux bridge with the physical NIC only as an opt-in | M2.6 |
| M2.8b | Bridged networks through a Linux bridge, opt-in: the physical adapter joins a vmcraft bridge and the host's address moves to it (through NetworkManager where it runs, so the change survives and can be undone), so the host and its VMs reach each other; explained and confirmed before the host's connection is touched | M2.8 |
| M2.9 | Addresses: `vm.addresses` per adapter (network, mode, MAC, IPv4 and IPv6) from the guest agent, then DHCP leases, then the neighbour table, each labelled with its source; "Waiting for address" with a hint; the forwarded form (`ssh -p 2222 user@localhost`) for NAT | M2.1, M2.3, M2.4 |
| M2.9b | Port forwards on shared NAT networks: `vm.forward-add` on an adapter on a NAT network, kept in the registry by VM and adapter, turned into DNAT rules in the helper's table once the guest's address is known (from its DHCP lease), reloaded when the lease changes | M2.7b, M2.9 |
| M2.10a | Keys and seeds: `vm.create` from a disk image (cloud images); the user's SSH key pair kept only in the OS keyring (Secret Service); a NoCloud seed disk (`cidata`, built in Rust, no `genisoimage`) with the public key, a guest account and a host key vmcraft made, so the host key is known before the first connection and is always verified; clones get their own seed | M2.3 |
| M2.10b | Connect now: `vm.connect` picks the adapter's best address (or makes a localhost port forward on demand for the VM's own NAT, `hostfwd_add` on the running VM), checks the port answers, hands the key to `ssh-agent` with a short lifetime, writes the host key to a vmcraft known-hosts file and opens the host's terminal with `ssh` (RDP client for Windows guests); the states table in the design doc | M2.9, M2.10a |
| M2.11a | Interface: the Network panel on the summary page (each adapter's network and state, addresses with copy buttons, port forwards with the ssh command, the waiting hint, Connect Now, Refresh; looks again while an address is awaited) and Copy IP Address | M2.9, M2.10b |
| M2.11b | Interface: VM Settings › Network adapter (each mode with its one-line description, unavailable modes greyed with the reason and a setup button; the network to attach to; port forwards on the VM's own NAT), through `vm.network`, `vm.forward-add` and `vm.forward-remove` | M2.2 to M2.8 |
| M2.11c | Interface: the network editor (list, create, edit and delete named networks; the setup step for networks that need the helper; allowed host adapters for bridged networks) | M2.6 to M2.8 |
| M2.11d | Interface: a first New VM form for `vm.create` (name, folder, guest family, memory, disk size, installer image or disk image, and for disk images an opt-in cloud-init setup with its account name, by default the host user's name) | M2.10a |

Order: M2.1, M2.2 and M2.4 in any order; M2.3 and M2.5 need no root and come before the
helper (M2.6); then M2.7 and M2.8; M2.9, M2.10a and M2.10b last before the interface.

Decisions (8 Dec 2026):

- Root work runs in a small separate helper (`netd`), never in the host agent, which
  stays unprivileged and runs QEMU as the user. The helper only makes and removes
  vmcraft's bridges, user-owned taps and its own nftables table, and checks polkit.
- Private networks are a user-space switch in the host agent (`-netdev stream`), so they
  need no root; the same design serves Windows phase 1.
- vmcraft's SSH private key for Connect now lives only in the OS keyring; Connect now
  hands it to the user's ssh-agent with a short lifetime (`ssh-add -t`), so it never
  touches disk. Without a running ssh-agent, vmcraft says so.
- Spec version 2: bridged and shared NAT adapters name a network from the host's
  registry instead of a host adapter; version 1 specs are read and upgraded.
- Per-VM NAT is QEMU's own (slirp), not passt (M2.3). passt as a separate process was
  built and tried: Ubuntu's AppArmor profile for passt refuses signals from confined
  callers (so vmcraft couldn't stop it, and a test left processes behind), and the
  Ubuntu 24.04 build (Feb 2024 snapshot) never served its socket, even outside VS Code.
  passt may come back through QEMU's own `-netdev passt` (QEMU 10.1+), where QEMU owns
  it over a socket pair, once a test proves it works on the host.
- Every VM has a serial port from M2.10a (device layout 3): with `-nodefaults` QEMU gives
  none, and Debian's cloud images (GRUB and the kernel console on `ttyS0`) spin at full
  CPU and never boot without one. Its host end is a socket in the runtime folder that
  nothing reads yet; a serial console view can attach to it later.
- The seed holds the guest's private host key, so it is 0600 in the bundle like the
  rest of `cloud-init/`; the public half is in `cloud-init/config.json`. The user's
  private key is never in a bundle, a log or a file: only in the keyring, and (M2.10b)
  in `ssh-agent` for a short time.
- For Connect now (M2.10b) on a NAT VM: QEMU's NAT can add a forward to a running VM
  (`hostfwd_add`), so the localhost forward is made on demand and lasts as long as that
  QEMU; it is never written into the spec.
- Connect now uses its own `ssh-agent`, not the user's: vmcraft controls the key's
  lifetime, and the user's agent never holds vmcraft's key. The terminal opens only when
  the caller asks (`terminal: true`), so API and CLI calls never open windows.

## M3: viewer and desktop integration (about 4 developer-months)

The console embedded in the VM's tab, on QEMU's D-Bus display: frames, input, full
screen, auto-resize, clipboard, audio, several displays and drag-and-drop; VNC decoded in
Rust as the fallback; a serial console for headless guests.

| Id | Task | Depends on |
| --- | --- | --- |
| M3.1 | Display plumbing: QEMU runs with `-display dbus,p2p=yes`, a display device (virtio-vga for Linux and BSD guests, standard VGA for Windows and others until M4's drivers) and a USB tablet for absolute pointing (device layout 4). The `qmp` crate learns to pass a file descriptor (`getfd` with `SCM_RIGHTS` through rustix, as `netd` does); the engine makes a socket pair, hands one end to QEMU (`add_client` `@dbus-display`) and returns the other. The local backend gets it directly, and the host agent passes it over its socket. Ignored test with real QEMU: a D-Bus peer answers and lists the VM's consoles. | M0 |
| M3.2 | `console` crate (no egui): the D-Bus display client on a pinned fork of `qemu-display` (MIT) with USB redirection behind a feature that is off, so libusbredir and libusb (LGPL) are never linked; the change is offered upstream. A console listener takes 2D scanouts and updates (and QEMU's shared-memory map where offered) into a bounded frame buffer, plus cursor shape and position; every size, stride and rectangle is checked as hostile. Tests against a fake `org.qemu.Display1` peer. | M3.1 |
| M3.3 | Console view: a running VM's tab shows its console as an egui texture, uploading only the changed rectangles; scaling (fit to window or 1:1); a live thumbnail on the summary page; `vm.console` opens it. The web build says the console isn't in the browser yet. | M3.2 |
| M3.4 | Input: keyboard (egui keys to QEMU qcodes, including keys the window would otherwise take, while the console has focus), absolute mouse through the tablet, relative mouse with grab and release (Ctrl+Alt) for guests without tablet support, Send Ctrl+Alt+Del. | M3.3 |
| M3.5 | Full screen and the console toolbar (full screen, Send Ctrl+Alt+Del, snapshot, fit to window); auto-resize: the window's size goes to the guest (`SetUIInfo`), which follows it with virtio-gpu or spice-vdagent. | M3.4 |
| M3.6 | Clipboard: a `qemu-vdagent` chardev with clipboard on, on the `com.redhat.spice.0` port (device layout 5 where present); text both ways, written through craft's `ClipboardHandle`. Text only: QEMU's clipboard carries no images. QEMU saves the vdagent's state only from machine version 10.1, so older machine versions get it only when the VM's settings ask, and then can't suspend or snapshot memory (decided 9 Dec 2026). Guests need spice-vdagent (packaged in M4); without it, vmcraft says so. | M3.3 |
| M3.7 | Audio: QEMU plays guest audio straight to the host's PipeWire or PulseAudio (`-audiodev pipewire`, else `pa`, picked by what the host runs) on an HDA device, so vmcraft links no audio library. Volume is the VM's entry in the system mixer. The microphone is off unless turned on per VM (Settings). | M3.1 |
| M3.8 | Several displays: virtio-gpu heads per VM (Settings › Display), one console each, each in a window of its own. | M3.5 |
| M3.9 | Drag-and-drop: files dropped on the console are copied into a drop folder in the guest through the guest agent's file commands, in bounded chunks with progress, refusing paths that leave the folder. | M3.3, M2.1 |
| M3.10 | VNC fallback: QEMU's VNC on a Unix socket in the private runtime folder (never on the network); an RFB 3.8 client written in Rust from RFC 6143 (Raw, CopyRect, Hextile, ZRLE, cursor and desktop-size pseudo-encodings), fuzzed; used when QEMU has no D-Bus display, and later by the remote console. | M3.3 |
| M3.11 | Serial console: a text terminal view on the VM's serial socket (M2.10a), for headless guests and cloud images, on a VT parser crate (MIT or Apache-2.0). | M3.3 |

Order: M3.1 and M3.2 first; then M3.3 and M3.4; M3.5 to M3.11 in any order after them.

Decisions (9 Dec 2026):

- `qemu-display` is used through a fork with USB redirection off, so no LGPL C library
  (libusbredir, libusb) is linked. USB passthrough, when it comes, uses QEMU's own host
  devices inside QEMU's process.
- The v1.0 viewer draws 2D frames copied from QEMU; guests get virtio-gpu without 3D.
  Zero-copy GL (importing dmabufs into wgpu) needs `unsafe`, so it waits for a small
  craft-libs crate allowed to hold it (as `craft-wayland` does): a question for the
  ArtCraft maintainers.
- QEMU plays guest audio to the host's sound server itself; the usual Rust audio crates
  link LGPL libraries (ALSA, PulseAudio). Remote audio comes with the WebRTC console.
- The console in the browser (VNC over WebSocket, then WebRTC) waits until the API goes
  beyond this computer ("keep API local for now"); M3.10's decoder is written so the web
  build can use it then.

## M4: guest tools package (about 1.5 developer-months)

Guest tools for every guest: the drivers, guest agent and spice-vdagent that make
Windows guests work well (virtio-win, a separate package craft-launcher installs, never
bundled), and the same agents for Linux and BSD guests from their own distribution. A
"Guest tools" badge on each VM says whether they are missing, outdated or installed,
with a button that installs or updates them. vmcraft never downloads them itself:
craft-launcher puts newer virtio-win on the host, and the badge offers it to guests.

| Id | Task | Depends on |
| --- | --- | --- |
| M4.1 | Tools on the host: `host::GuestTools` finds the virtio-win ISO (craft-launcher's package, the distribution's `/usr/share/virtio-win/virtio-win.iso`, or a path set in the host settings) and reads its version from the ISO's volume label with a small ISO 9660 reader written in Rust (every field hostile, reads bounded). `host.info` reports it, or why there is none. | M0 |
| M4.2 | Tools drive: every VM gets an empty SATA CD-ROM drive for tools (device layout 7), on every bus Windows Setup can read without drivers. `vm.tools-disk` inserts or ejects media on a running VM with QMP (`blockdev-change-medium`), so no restart is needed; nothing is written into the spec. | M4.1 |
| M4.3 | Linux and BSD tools disk: vmcraft's own small ISO built in Rust (as the cloud-init seed is), holding an `install.sh` of ours (POSIX sh, MIT OR Apache-2.0) that installs and enables qemu-guest-agent and spice-vdagent from the guest's own package manager (apt, dnf, zypper, pacman, apk; FreeBSD `pkg`) and writes a small marker with the tools version. It never fetches anything else. | M4.2 |
| M4.4 | Tools status: `vm.tools` reports `missing`, `outdated`, `installed` or `unknown` (VM not running) with what is in place, read through the guest agent and treated as hostile: the agent's version (`guest-info`), spice-vdagent connected (QEMU's vdagent chardev), on Windows the virtio drivers and their versions (`guest-get-devices`) against the ISO's version, on Linux the marker. Read once the agent connects and kept for the run, so `vm.status` never waits on the guest. | M4.1, M2.1 |
| M4.5 | Install and update: `vm.install-tools` puts the right tools disk in the tools drive. With the guest agent answering, it runs the installer itself (`virtio-win-guest-tools.exe /install /quiet /norestart`, or `install.sh`) through `guest-exec` and follows it to the end; without one, the disk stays in and the window says what to run in the guest. The summary page shows the badge with **Install Guest Tools** or **Update Guest Tools**, and the VM menu has the same command. | M4.3, M4.4 |
| M4.6 | Windows VMs from the start: creating a Windows VM puts virtio-win in its tools drive, so Setup's "Load driver" finds the storage and network drivers (and M5's `autounattend.xml` can point at them). Without virtio-win on the host, the VM gets a SATA disk and an e1000e adapter instead, and the wizard says why. | M4.2 |
| M4.7 | Better devices once the drivers are in: with the virtio drivers installed, Windows VMs are offered virtio-gpu (resizing with the window, several displays where the driver allows) and virtio-net in place of the standard VGA and e1000e. The offer is accepted by the user and applied at the next start; the spec records the choice. | M4.4 |
| M4.8 | Time after resume: after resuming from suspend or reverting to a snapshot with memory, the engine sets the guest's clock through the guest agent (`guest-set-time` with the host's time), best effort on a thread of its own; `vm.status` says if it failed. | M2.1 |
| M4.9 | Real tests: an ignored test boots the Debian cloud image with the Linux tools disk, runs `install.sh` (needs the internet through the VM's NAT; skipped without it), and checks the badge turns `installed`, that clipboard and drag-and-drop (the real copy M3.9 couldn't test) work through the agents, and the clock after suspend. A Windows install test waits for M5's unattended install. | M4.5, M4.8 |

Order: M4.1 and M4.2 first; then M4.3, M4.4 and M4.6; M4.5, M4.7, M4.8 and M4.9 after
them.

Decisions (9 Dec 2026, proposed):

- virtio-win (drivers BSD-3-Clause; its guest agent and spice-vdagent GPL) stays a
  separate package that craft-launcher installs. vmcraft only attaches the file to a VM
  and never copies, unpacks or changes it. The Linux tools disk holds only vmcraft's own
  script; the agents come from the guest's distribution.
- "Updates itself" from the design doc becomes: craft-launcher updates virtio-win on the
  host, the badge sees the guest is older, and **Update Guest Tools** runs the newer
  installer. vmcraft never downloads anything (no updater, as decided).
- No vmcraft helper runs inside guests for v1.0: drag-and-drop uses the guest agent's
  file commands (M3.9) and the clock is set from the host (M4.8), so the design doc's
  "small helper" isn't needed yet.

## M5: unattended installs (about 2 developer-months)

From "pick an OS" to a usable guest with no manual steps. Linux and BSD guests come from
the publishers' cloud images, set up by vmcraft's own cloud-init seed (M2.10a). Windows
guests come from the user's own ISO, installed by an `autounattend.xml` that vmcraft
writes, with the virtio drivers loaded during Setup and the guest tools installed at
the first logon (M4). The polish bar's target, "Windows 11 unattended install, ISO to
usable desktop with tools: no manual steps, within 120% of VMware's time", is measured
here and tuned in M9.

| Id | Task | Depends on |
| --- | --- | --- |
| M5.1 | OS catalog: a catalog built into vmcraft (a data file compiled in and checked by a test) of the OSes it knows. Each entry has an id (stored as the spec's `guest.variant`), a name, family, architecture, sensible defaults (processors, memory, disk, firmware, TPM) and a source: a cloud image to download (Debian, Ubuntu, Fedora, AlmaLinux, Rocky, openSUSE, FreeBSD) or the user's own installer ISO (Windows 10 and 11, Windows Server 2022 and 2025). Every Linux and BSD entry also takes a local ISO from the user (a live or installer ISO), with the same defaults. `catalog.list` reports it; `vm.create` takes `os` to fill the defaults, which the caller can still override. | M0 |
| M5.2 | Downloads: `catalog.download` fetches a catalog image into vmcraft's image cache. HTTPS only, to the catalog's own URLs; the size is bounded; it resumes with Range requests; it is verified by SHA-256 against the publisher's checksum file (fetched over HTTPS too) and, where the publisher signs that file with OpenPGP, by its signature against keys pinned in the catalog (a pure-Rust crate, no gpg). It runs as a background job with progress and Cancel, keeps nothing unverified, and never runs what it fetched. Images already cached are reused. | M5.1 |
| M5.2c | Moving cached images: choose the image folder (`catalog.set-image-cache`, saved in the host settings, the images already there moved with it), list the images and their sizes (`catalog.images`), move one out to a backup folder and back (`catalog.archive-image`, `catalog.restore-image`, checked against its record on the way back) and delete one (`catalog.remove-image`). Across disks a move is copy, check, then delete. Added 10 Dec 2026 at the user's request (freeing space). Done. |
| M5.2b | Signatures: the publishers' OpenPGP signatures over their checksum files (Ubuntu's `SHA256SUMS.gpg`, Debian's `SHA512SUMS.sign`, Fedora's clear-signed `CHECKSUM`, and the others that sign) checked with a pure-Rust OpenPGP crate against keys pinned in the catalog, each key's fingerprint checked against the publisher's own published one; an image whose checksum file isn't signed as the catalog expects is refused. Done 10 Dec 2026, with vmcraft's own small verifier on ring instead of a full OpenPGP crate (see status.md); Debian and FreeBSD turned out to sign no checksums for their cloud images. | M5.2 |
| M5.3 | Linux and BSD from the catalog: a New VM from a catalog cloud image downloads it (or uses the cached copy), imports it (M2.10a) and gives it a cloud-init seed whose user data also installs and enables qemu-guest-agent from the guest's own packages, so the tools badge reads `installed` once it boots. Done 10 Dec 2026: the seed runs the tools disk's `install.sh` (so the marker, and the version, match a by-hand install) rather than only the agent package; until M5.7's wizard, `vm.create` asks for `catalog.download` first when the image isn't there. | M5.2, M4.4 |
| M5.4 | Windows answer file: `autounattend.xml` written in Rust from the choices made (edition by name, computer name, account, the host's locale and time zone; GPT for UEFI, MBR for BIOS). With virtio-win on the host it lists the storage, network, balloon and serial driver folders for the guest's version on every drive letter Setup may give the tools drive, so the virtio disk is seen without "Load driver" (M4.6). At the first logon it installs the guest tools silently from whichever drive holds them, turns Remote Desktop and its firewall rule on, and writes a marker when done. The account's password is generated and kept only in the OS keyring, for Connect now's RDP (shown to the user on request). Every value is escaped; a test checks the XML against Setup's structure. Done 10 Dec 2026, in the `unattend` crate; the first-logon steps are a script on the answer disk, and the product key falls back to Microsoft's published KMS client setup keys. | M4.6, M5.1 |
| M5.5 | Answer disk and first boot: the answer file goes on a small ISO of vmcraft's own (the seed crate's writer) in a SATA CD/DVD drive that exists only while the install runs (recorded in the spec like the cloud-init seed, so a suspend during Setup resumes). On the install's first boot only, vmcraft answers Windows' "Press any key to boot from CD or DVD" by sending key presses through QMP for its first seconds. Done 10 Dec 2026: the bundle records only the install and the choices (`install/windows.json`, no secrets), and the disk is made afresh from it and the keyring at each start in the VM's private runtime folder, which also covers a resume; the key presses go through a second QMP monitor for the first 25 seconds. | M5.4 |
| M5.6 | Install progress and finish: `vm.install-status` says where an unattended install is: Setup running, first logon, guest tools installing, done or failed, from the guest agent's arrival and the marker. Once done, the answer disk and its drive are removed, the installer ISO is ejected, Connect now uses the stored account, and the VM is offered as a template (M5.8). Done 10 Dec 2026: the record keeps the outcome and stays after the wrap-up (installer ejected, no answer disk), which happens only while the VM is off and not suspended; `vm.password` shows the password; the template offer moves to M5.8. | M5.5, M4.4 |
| M5.7 | New VM wizard: Typical and Custom. An OS page with the catalog (searchable, by family), the image (download with progress, or an ISO on this computer: for Linux and BSD a live or installer ISO, booted from the CD/DVD drive, with the disk optional so a live ISO can run without one), an account page (user name; for Windows a generated password or the user's own), and a summary of what will happen. What this host lacks is said up front: no virtio-win (SATA and e1000e, M4.6), no swtpm (no Windows 11, and why). Done 10 Dec 2026: Typical skips the hardware page; Custom also asks the Windows edition, product key and Setup language; `vm.create` gained `password` for the user's own. | M5.3, M5.6 |
| M5.8 | Install once, clone many: an installed Windows VM can become a template after `sysprep /generalize /oobe /shutdown` run through the guest agent, and each linked clone (M1) gets its own small answer disk for the out-of-box pass (computer name, account), as Linux clones get a new seed. Done 10 Dec 2026: sysprep keeps local accounts, so clones log on to an unattended install's account with its password rather than making it again; the answer files Setup cached are deleted before sysprep; full clones are answered too, and a generalized VM started again is answered as its own clone. | M5.6, M1 |
| M5.9 | Real tests: ignored tests that download a Debian cloud image from the catalog (skipped without the internet) and boot it to an `installed` badge; and, with a Windows ISO in `VMCRAFT_TEST_WINDOWS_ISO` and virtio-win, install Windows 11 unattended to a desktop with the tools installed and Remote Desktop reachable through Connect now, timing the install for the polish bar. Done 11 Dec 2026: on Windows Server 2019 evaluation media (no Windows 11 ISO at hand), install in 5 minutes, clone ready 2.5 minutes later; six faults real Windows showed are fixed (see status.md). | M5.3, M5.6 |
| M5.10 | Console password for cloud images (asked for 13 Dec 2026: a catalog Ubuntu VM could be used only through Connect now, since its account's password was locked). `vm.create` gives a cloud-init account a random 20-character password (`console-password`, on by default with cloud-init): the seed holds only its SHA-512 crypt hash (`seed::crypt`, written here from the published description), the password is kept in the keyring until copied. The VM's page shows Console Sign-in with Copy Password; copying puts it on the clipboard without showing it, then `vm.forget-password` removes it from the keyring, and a green check mark and a message say to store it now (a one-time offer). A clone gets a copy of the keyring entry, and its seed leaves the disk's password alone. The wizard says plainly that a cloud image is already installed and has no installer. Done 13 Dec 2026. | M5.3 |

Order: M5.1 and M5.2 first; M5.3 then; M5.4 to M5.6 in order; M5.7 once M5.3 and M5.6
are in; M5.8 and M5.9 last.

Decisions (accepted 10 Dec 2026):

- vmcraft downloads OS images itself (M5.2). This is new: until now it fetched nothing.
  Only from the URLs in its own catalog, over HTTPS, verified before use, never run. It
  still downloads nothing of its own: craft-launcher updates vmcraft and its packages.
- Windows ISOs are never downloaded: Microsoft publishes no stable direct links, so the
  user brings the ISO (Windows Setup's own download tools make one).
- Linux and BSD unattended installs are cloud images with cloud-init. Automating
  installer ISOs (Debian preseed, Ubuntu autoinstall, Fedora kickstart) waits until
  after v1.0.
- cloud-init is on by default for catalog cloud images, which have no other way in
  (no password). The 9 Dec 2026 choice, off by default, stays for the user's own
  images.
- The Windows account's password is generated and kept only in the OS keyring, never in
  the spec, the answer disk after the install, or logs. The answer disk holds it in
  plain text while Setup runs (Windows reads it that way); the disk is removed when the
  install is done.
- The answer file goes on a SATA CD/DVD drive (Windows Setup reads SATA without drivers);
  "Press any key to boot from CD or DVD" is answered with QMP key presses.
- Linux and BSD VMs can also start from a live or installer ISO already on this
  computer (asked for 10 Dec 2026), for any catalog entry or none. Those installs are
  done by hand in the console; the guest tools come afterwards (M4.5).
- Net installs come later (asked for 10 Dec 2026), after M5, to be scoped then: network
  boot (PXE through QEMU's own iPXE, or a netboot menu) and the distributions' network
  installers. The catalog leaves room for a net-install source, and the spec's boot
  order for booting from an adapter, so neither needs a format change.

## M6: host integration (about 2 developer-months)

Autostart and start order, shared folders (virtiofs) and USB passthrough, on Linux
hosts. The spec records what the user wants (a folder, a device rule), never how a host
does it, so the Windows and macOS ports (M10, M11) can choose their own mechanism.

| Id | Task | Depends on |
| --- | --- | --- |
| M6.1 | Spec: a new spec version with autostart (on or off, its place in the start order, a delay), shared folders (host path, name, read-only) and USB rules (vendor:product, connect automatically or not), written only as intent. Bundles of the earlier version are upgraded as they load; checks refuse duplicate names, relative paths and bad ids. Done 11 Dec 2026 (spec version 3; templates and clones never autostart). | M0 |
| M6.2 | Autostart: the host agent starts autostart VMs in order when it starts, each after its delay, optionally waiting for its guest agent; at host shutdown it shuts them down cleanly with a timeout, then forces them off. Commands to set this per VM and to list the order. Done 12 Dec 2026 (`vm.autostart`, `host.autostart`; `vmcraft-agent --install-service` for the systemd user unit, with lingering). | M6.1 |
| M6.3 | virtiofsd: one `virtiofsd` per shared folder (a separate Rust program, Apache-2.0/BSD, installed by craft-launcher like QEMU), sandboxed, its socket in the VM's private runtime folder; VMs with shared folders get the shared memory virtiofs needs. Suspend and memory snapshots are turned off with the reason shown, since QEMU can't save a VM using virtiofs. Done 12 Dec 2026 (never run unsandboxed; read-only needs virtiofsd 1.11+, else the start is refused). | M6.1 |
| M6.4 | Shared folders: commands to add, remove and list them. Linux and BSD guests mount them by name through the guest tools or the cloud-init seed; Windows guests through virtio-win's virtiofs service. Done 12 Dec 2026 (`vm.share-add`, `vm.share-remove`, `vm.shares`, `vm.mount-shares`; the list in fw_cfg, a boot service in the Linux guest tools; Windows through WinFsp the user installs). | M6.3 |
| M6.5 | USB listing: the host's USB devices read from sysfs in Rust (no libusb): name, vendor:product, speed, and the VM that has each. Done 12 Dec 2026 (`usb` crate, `host.usb`; with the VMs whose rules match; the VM that has each comes with M6.7). | M0 |
| M6.6 | USB access: `netd` opens the `/dev/bus/usb` node and sends the open device to the agent over its socket (as for macvtaps), polkit-checked; QEMU gets it through `add-fd`. The agent stays unprivileged. Done 12 Dec 2026 (`usb.allow`, `usb.forget`, `usb.open` in `netd` protocol 4; `engine::usb_access`, `RunningVm::add_fd`; `host.usb-allow`, `host.usb-forget`). | M6.5 |
| M6.7 | USB attach: attach and detach while the VM runs (QMP `device_add` on a `qemu-xhci` controller); rules connect matching devices at start and when plugged in (netlink in Rust, no libudev). Done 12 Dec 2026 (`vm.usb`, `vm.usb-attach`, `vm.usb-detach`, `vm.usb-rule-add`, `vm.usb-rule-remove`; `usb::uevent`, the agent's `usb_watch`; USB devices block Suspend while connected). | M6.6 |
| M6.8 | UI: autostart and shared folders on the Settings dialog's Options tab; VM > Removable Devices for USB; the status bar shows the VM's devices. Done 12 Dec 2026 (Settings' Hardware and Options pages; `vm.removable-devices`; `devices::status_line`). | M6.2, M6.4, M6.7 |
| M6.9 | Real tests: ignored tests for a shared folder read and written from a Debian guest, the autostart order of two VMs, and USB attach with a QEMU-emulated USB device (no hardware needed). Done 12 Dec 2026 (`usb_nested_real` in a throwaway Debian 13 VM; the agent's autostart test). | M6.2 to M6.8 |
| M6.10 | UI polish asked for after M6.9: labels on every field and device, a device list on the VM page and in Settings, Browse for ISOs, disk images and folders, and paste in text fields. Done 12 Dec 2026 (`ui-egui::hardware`, `ui-egui::look`, `backend::PathPicker`; `vm.info` reports `disk_sizes`). | M6.8 |

Order: M6.1 first; M6.2, M6.3 to M6.4 and M6.5 to M6.7 can go in any order; M6.8 and
M6.9 last.

Open points (raised 11 Dec 2026; recommendations given, to settle before the task that
needs them):

- Windows guests and WinFsp (M6.4): decided 12 Dec 2026: the user installs WinFsp in
  the guest; vmcraft never downloads it, and says to install it when it is missing.
- USB and passwords (M6.6): decided 12 Dec 2026: devices an administrator allowed once
  (by vendor and product id, optionally serial number) are given to VMs without a
  password, as bridged networks are; allowing one asks for an administrator's password.
- Host shutdown (M6.2): decided 12 Dec 2026: running VMs are shut down cleanly (ACPI
  power button, then forced off after a timeout). No suspend at host shutdown.

## Logging and the console's device bar (before M7.3; decided 15 Dec 2026)

Asked for by the user on 15 Dec 2026, done before M7.3. vmcraft keeps a log of its own
(at debug level for now: information, warnings, errors and crashes) and a log per VM in
the VM's folder, detailed enough to analyse a problem afterwards (start and end times, the
host's processor, QEMU's version and command line, every device attached, what happened
while it ran, how it ended). A log viewer in the app colours each entry by level so errors
and crashes stand out; the console screen's bar opens it. The console gets a device bar
along its bottom edge, in the manner of other VM software's: one icon per kind of device
showing the running VM's state, with quick actions (eject or change the CD/DVD image,
connect USB devices, ...).

Decided 15 Dec 2026:

- The device bar's icons are vmcraft's own: craft-libs' icons where one fits, original
  drawings (in `assets/`, listed in `ATTRIBUTION.md`) for the rest. Never another
  product's icons: VirtualBox's are Oracle's GPL artwork, and the clean-room and branding
  rules forbid them.
- HW.1 (CD/DVD) moves here from Hardware editing, so the bar's CD/DVD menu works.
- A VM's logs stay behind when it is moved to another host (M7.3): they describe this
  host. The moved VM starts a fresh log on the other host.
- Logs never hold secrets (passwords, keys, tokens): values that carry one are written
  as `[hidden]`, and tests check it.

| Id | Task | Depends on |
| --- | --- | --- |
| LOG.1 | The app's log: the `log` facade (already used by egui, wgpu and winit) in the engine, agent and programs, written by craft-libs' logger (`craft_platform::logs`, as the other Craft apps) to the user's state folder (`~/.local/state/<app>/logs/`, one file per program: desktop, agent, CLI). Debug level for vmcraft's crates by default for now, warnings for libraries; `RUST_LOG` changes it. A panic is written to the log and to a crash log with its backtrace; a run that ended without closing its log is reported at the next start. The agent's lines still go to its standard error too (the systemd journal). Done 15 Dec 2026 (`logging` crate: each start moves the previous log to `.1.log` and `.2.log`, a log stops growing at 16 MiB, the folder is private (0700); each command is logged with its arguments' names, never their values, polled reads at trace level; jobs, VM starts and stops at info; the host's OS, kernel, processor, memory and KVM in each log's opening lines; `vmcraft-netd` runs as root under systemd and keeps to the journal). | M0 |
| LOG.2 | The VM's log: `Logs/vm.log` in the VM's folder, one per start, the last four kept (`vm.log`, `vm.1.log` to `vm.3.log`). Each run writes: start time, vmcraft's build, the host (OS, kernel, processor model, cores and virtualization features, KVM, memory), QEMU's version and path, the machine type and firmware, every device (processors, memory, disks with format, size, bus and Report as SSD, CD/DVD images, adapters with network and MAC, USB, shared folders, display, TPM), QEMU's command line with secrets hidden, then QMP events and the commands run on the VM with their times, QEMU's and its helpers' (swtpm, virtiofsd) error output, how it ended (shut down, powered off, QEMU's exit status or signal) and the end time and running time. Logs are not bundle content: verify, clone and move leave them out. Done 15 Dec 2026 (`engine::vm_log`: the folder is 0700 and the files 0600, a run's log stops at 8 MiB; QMP events are read without waiting (`qmp::Client::poll_events`) each time the engine checks its VMs and before QEMU is stopped, with QEMU's own times; guest panics, I/O and memory errors are errors; secrets in QEMU's arguments (passwords, keys, secret objects' data) are shown as `[hidden]`; the last 64 KiB of QEMU's, swtpm's and virtiofsd's error output, each line at its own level; a failed start is logged too). | LOG.1 |
| LOG.3 | Log commands: `log.read` (the app's log) and `vm.log` (a VM's, current or an earlier run) give parsed entries (time, level, source, message) with a level filter, a search and paging; `log.folder` and `vm.log-folder` give the folder. Log files are read as hostile (size caps, invalid UTF-8 kept readable, malformed lines shown as they are). Done 15 Dec 2026 (`logging::read` parses both kinds of log: only regular files, never links, its last 32 MiB, a message's further lines (a backtrace) kept with it, 16 KiB a message; `log.read` takes `program` (desktop, agent, cli) and `run`; each answer gives the runs there are and how many entries of each level the log has; reads are logged at trace level, so viewing a log doesn't grow it). | LOG.1, LOG.2 |
| LOG.4 | Log viewer: a window listing entries coloured by level (crashes and errors in red with an icon, warnings in amber, information plain, debug faint), level filters, search, Next Error, the run to show (current or earlier), copy of selected lines and Open Folder. View Log in the console screen's bar opens the VM's log; Help > View Log opens the app's. Done 15 Dec 2026 (`ui_egui::log_view`: a modeless window per log, a table of time, level, source and message with errors and warnings in their colour and icon (craft's status cell) and debug dimmed, the selected entry's whole text below it; View VM Log on the VM's summary, above its console and serial console and in the VM menu; View vmcraft Log on the Home tab and in Help, with the desktop's, the agent's or the CLI's log; Copy gives the entries as the log reads; Open Folder shows the file in the file manager through craft's `OpenRequest::Reveal`; pages of 2000 entries; control characters dropped before drawing). | LOG.3 |
| HW.1 | CD/DVD (moved here from Hardware editing): `vm.cdrom` puts an ISO in a drive or ejects it (shut down: in the spec; running: QMP `blockdev-change-medium` and `eject`, the guest seeing the change), and adds or removes a drive while shut down. Boot order follows. Settings' CD/DVD gets Browse and Eject. Done 16 Dec 2026 (`vm.cdrom`, `vm.cdrom-status`, `vm.cdrom-add`, `vm.cdrom-remove`; a running VM's change goes to QEMU first, forced past a guest's tray lock, then into the spec; not while suspended; a new drive has no boot order, so the boot order stays as it was; each change is in the VM's log; Settings' CD/DVD pane with Browse, Put In, Eject and Remove Drive) | M0 |
| LOG.5 | The console's device bar: icons along the console's bottom edge for hard disks (activity from QMP's block statistics), CD/DVD (image shown; Choose Image, Eject), network adapters (network and link; Connect or Disconnect the cable through QMP `set_link`, a new `vm.link` command), USB (devices; connect and disconnect, M6), shared folders, display (scale, full screen), keyboard and mouse capture, processor (KVM or emulation) and the log. Each icon's tooltip gives the details; its menu holds the quick actions, all through commands. vmcraft's own icons (above). Done 16 Dec 2026 (`vm.device-status` polled once a second and `vm.link`; disc, USB and processor drawn for vmcraft; capture stays in the console's hint line). | LOG.4, HW.1 |
| LOG.6 | Real tests: a VM started, its CD/DVD changed and ejected while running, its cable disconnected and connected, then shut down, with its log holding each step, the host and device details and no secret; a forced QEMU exit recorded as such; the viewer finding the error. Done 16 Dec 2026 (`engine/tests/logs_real.rs` and a real test in `ui-egui/tests/logs.rs`; a QEMU ended by a signal vmcraft didn't send is now an error in the VM's log, where it used to be a warning like Power Off). | LOG.1 to LOG.5 |

Order: LOG.1 to LOG.4, then HW.1, then LOG.5 and LOG.6; M7.3 after.

## M7: moves and interchange (about 2 developer-months)

Shut-down VMs move between hosts as a package file, and VMs come in from and go out to
other VM software as OVA/OVF. Decided 12 Dec 2026: a move writes one checksummed
package to a folder the user chooses (a USB drive, a NAS, a synced folder); hosts never
talk to each other over the network (the API stays local), so the route works between
any hosts, Windows and macOS included later. Snapshots always travel with the VM; a
linked clone asks whether to flatten it into a standalone disk (the default) or bring
its template along. OVA/OVF import and export are both in M7.

| Id | Task | Depends on |
| --- | --- | --- |
| M7.1 | Package format (`package` crate): a ustar archive written and read in Rust (no tar program, no tar crate) holding `manifest.json` (format version, the VM's id, name and architecture, the networks its adapters name with their definitions, the template when it comes too, and every file with its size and SHA-256) and the bundle's files. Read as hostile: plain relative paths only, no links or devices, size and count caps, only files the manifest lists, every checksum verified before anything is kept. Done 12 Dec 2026 (`header.json` first, so a package can be described without unpacking it; sizes of 8 GiB and up in base-256; GNU tar reads the packages). | M1 |
| M7.2 | Jobs: long commands (moves, imports, OVA export and import) run as jobs in the engine and the host agent, with progress, cancel and a result the window polls; the status bar shows them. (M1.9 deferred job progress to here.) Done 12 Dec 2026 (`engine::jobs`, `job.list`, `job.cancel`, `job.dismiss`; work runs without the engine lock, a last step that needs the engine runs at the next command; commands that would change a VM with a running job are refused; the status bar shows up to three jobs with Cancel). | M0 |
| M7.3 | Move out (`vm.move`): the VM must be shut down (a suspended one is asked to discard its saved state, which another host's QEMU can't load). A linked clone is flattened into a standalone disk (qemu-img) or its template comes along, as asked. The package is written to a staging file and renamed into place. The source VM is kept but marked moved away (it can't start, so two copies never run with one MAC) until the user deletes it or takes the move back. Done 16 Dec 2026 (`engine::move_out`, `vm.move` as a job and `vm.move-back`; `moved.json` in the bundle marks it, and every command that would start or change a moved VM is refused; the package is removed if the job is cancelled before the VM is marked; there is no Delete VM command yet, so the way out is Take Move Back or Remove from Library; the menu item asks only for a folder until M7.7). | M7.1, M7.2 |
| M7.4 | Move in (`vm.move-in` of a package; `vm.import` already copies a bundle folder): checksums verified, then the architecture, the machine version (this host's QEMU must have it, with QEMU.1's message: `Host::machine_blocker`), the firmware and swtpm checked. Each adapter's network is matched by name and mode; a missing one can be made here from the package's definition, mapped to another network, or left disconnected. MACs travel unchanged. Report as SSD is checked again on this host's storage. A VM with the host's CPU model coming from a different CPU is warned about and offered a baseline (PERF.5). A template that came along is imported first, or one already here with the same id is used. A compatibility summary (`vm.compatibility`, read-only, for a package before import and for any VM already here) compares what the VM needs with what this host offers, one row each: machine version, saved memory (suspend, snapshots), clipboard agent, host USB, vhost-net, read-only shared folders (virtiofsd's version), firmware, swtpm and the CPU model (PERF.5). Each row says **OK**, **Off on this host** (the VM starts without it) or **Blocks start**, with the reason. Done 19 Dec 2026 (`compat` and `move_in`; `vm.compatibility` and `vm.move-in` as a job; the package header carries a copy of the spec and the old host's QEMU, processor and snapshots' memory QEMU; networks kept, made, mapped (`to:<network>`) or disconnected, in snapshots too; an old copy marked moved away replaced only with `replace`; the processor note is there, PERF.5 adds the baseline offer; checked by unit tests, engine tests moving VMs between two libraries, and the real test of a linked clone moved in flattened, with its template, and with its template already here, reading the same data; the real tests: 109 passed with QEMU 11.2 and 109 with 8.2, and the 3 that read ISOs from an external drive couldn't run, as the drive wasn't mounted). | M7.1, M7.2 |
| M7.5 | OVA/OVF import (`vm.import-ovf`): the OVF XML read in Rust (quick-xml) into a spec (CPU, memory, firmware, disks, CD/DVD, adapters, as VirtualBox and VMware write them), its `.mf` manifest checked (SHA-1 or SHA-256), the OVA's tar read with M7.1's reader, and each VMDK converted to qcow2 by qemu-img with its format given, never guessed. What can't be mapped is reported, never silently dropped. Done 19 Dec 2026 (`ovf` crate and `vm.import-ovf`, with `vm.ovf-info` describing a package first. The XML is read with roxmltree, already in the workspace, instead of quick-xml; SHA-512 manifests are read too. A VMDK is taken only as one sparse file, checked by vmcraft and then by `qemu-img info`, so a package can't make qemu-img read other files on the host. The VM gets devices its guest has drivers for (SATA, NVMe kept, e1000e for Windows) or virtio when asked, new MAC addresses unless asked to keep them, and the VM's own NAT. Checked by unit tests, offline tests (diskless OVAs, damaged and unlisted manifests, hostile names) and real tests on QEMU 8.2 and 11.2: VMDKs converted byte for byte from an OVA and from an OVF beside its files, two hostile VMDKs refused, an imported Debian booted to a login prompt, and real VirtualBox 7.2 exports (OVF 1.0 and 2.0, made from a throwaway VM) imported and booted, plus one with VirtualBox's SHA-1 manifest checked. All real tests: 117 passed, 0 failed on each QEMU). | M7.1, M7.2 |
| M7.5b | **Proposal (19 Dec 2026), not decided; the user is still considering it.** Import a `.vmx` folder: the `.vmx` text read into a spec (firmware and Secure Boot, CPUs, memory, MACs; disk controllers mapped to QEMU's `pvscsi`, `mptsas1068`, `ich9-ahci`, `nvme`; adapters to `vmxnet3`, `e1000`, `e1000e`), VMDK chains converted to qcow2 with M7.5's conversion, the newest machine version (or the Compatibility choice), since no QEMU state travels. The first boot keeps the guest's own devices, then a one-click switch to virtio once guest tools are in (QEMU doesn't treat `pvscsi` and `vmxnet3` as security-supported). Encrypted VMs (every vTPM VM), suspended state and memory snapshots can't come across, and the import says so. No other product's name where users see it. About a week. | M7.5 |
| M7.6 | OVA export (`vm.export-ovf`): a shut-down VM written as an OVA (OVF 1.0 that VirtualBox and VMware open, streamOptimized VMDKs from qemu-img, a SHA-256 `.mf`), snapshots merged into the exported disks (the VM itself keeps them). Done 19 Dec 2026 (`ovf::write`, `engine::export_ova`: one SATA controller and E1000 adapters, which other programs import; the manifest right after the descriptor; rows say what stays here; VirtualBox 7.2's dry-run import reads it, and it imports back into vmcraft reading the same and boots; File › Export to OVA asks only for a folder until M7.7). | M7.1, M7.2 |
| M7.7 | UI: File > Move to Another Host (folder, the linked clone question, progress), Import of a package with the compatibility summary (M7.4) and the network mapping page, Import OVA or OVF, Export to OVA, and job progress in the status bar. Added 19 Dec 2026 at the user's word: a Compatibility section on each VM page, as the user picked from three mocks (a verdict banner at the top, the needs grouped by what matters below the details). Done 19 Dec 2026 (`ui-egui::moves` and `ui-egui::compat_view`; Move In in the File menu; UI tests move a VM out and into a second library and export and import an OVA through the forms; screenshots of the running app). | M7.3 to M7.6 |
| M7.8 | Real tests: a VM with snapshots and a linked clone moved by package and booted on a second library; an OVA exported and imported back and booted; the exported OVA read by `VBoxManage import --dry-run` when VirtualBox is installed (read-only; no VirtualBox VM is touched). Done 20 Dec 2026 (new: `a_linked_clone_with_a_snapshot_moves_and_boots_on_another_library`, a Debian linked clone with a snapshot moved with its template into a second library, booted there to a login prompt, reverted to its snapshot and booted again; the rest came with M7.4 to M7.6: data read back byte for byte after a move flattened or with its template, an exported VM imported back and booted, VirtualBox's dry-run import of the export, another program's export imported and booted). | M7.3 to M7.7 |

Order: M7.1 and M7.2 first; then M7.3 to M7.6 in any order; M7.7 and M7.8 last.

## M8: isolation presets (about 1.5 developer-months)

Planned 20 Dec 2026, from the design doc's "Optional
advanced isolation" and "Regular or isolated VM at creation". A VM is Regular (the
default) or Isolated, a preset over separate settings that all stay visible and
adjustable: dedicated cores, NUMA placement, huge pages, cache and memory-bandwidth
limits, CPU weight and limits, disk I/O limits, and SR-IOV. Every setting is off by
default and explained in plain terms (what it does, what it costs, what the host needs,
whether this host has it). Linux hosts only; the Windows and macOS ports hide Isolated
and say why. Settings change only while the VM is shut down and apply at the next start.
The spec records intent (how many cores, huge pages or not), never this host's core
numbers, so a VM moves as before. Work that needs root goes through the existing helper
(`netd`) with its polkit checks, not a new one; everything else runs as the user
(decided 20 Dec 2026, with SR-IOV kept in M8 as its last feature, tested on fakes until
a rig has a card, and M8.9 included, off by default).

This computer (i7-7820HQ: 4 cores, 8 threads, one NUMA node, IOMMU on, no RDT, no
SR-IOV card; the user's systemd delegates `cpu`, `memory` and `pids`, not `io` or
`cpuset`) can test pinning, huge pages and CPU weight for real; NUMA, resctrl and
SR-IOV are tested against fake sysfs trees and wait for a rig that has them.

| Id | Task | Depends on |
| --- | --- | --- |
| M8.1 | Spec: a new spec version with an `isolation` section, intent only: preset (`regular`, `isolated`, `custom`), dedicated cores (count, whole SMT pairs, a separate core for QEMU's own threads), NUMA placement (`any` or `bind`), huge pages (off, or on with a page size), cache and bandwidth share (off or in proportion to the cores), CPU weight and an optional limit, per-disk IOPS and bandwidth limits, SR-IOV wanted on an adapter; plus the isolated settings kept while the VM is Regular, so switching back restores them. Older bundles are upgraded as they load; checks refuse impossible values (more dedicated cores than vCPUs, limits of zero). Done 20 Dec 2026 (spec version 4: the preset is worked out from the settings, not stored, Regular being no setting but a CPU weight; disk limits sit on each disk and SR-IOV on a bridged adapter, which uses its bridged network where the host has no free virtual function; the old `"regular"` becomes no field, `"isolated"` the preset; a VM asking for a setting not applied yet is refused at start with the settings named; checked by unit tests, the spec's tests on a version 4 file and the real tests). | M0 |
| M8.2 | Host report (`host.isolation`, read-only, also in `host.info`): read from sysfs and procfs in Rust: cores and their SMT siblings, NUMA nodes and their CPUs and memory, CPUs the kernel already isolates (`isolcpus`, `nohz_full`), huge pages free per size and node, resctrl (CPU flags, mounted or not, CAT and MBA, free groups), the cgroup controllers delegated to the user, IOMMU and VFs on each SR-IOV card. Each feature is `available`, `needs setup` (with the step, e.g. "add intel_iommu=on") or `not on this computer`. Tested on fake sysfs trees of several hosts (one node, two nodes, RDT, SR-IOV). Done 20 Dec 2026 (the new `isolation` crate reads the facts and `engine::isolation` says each of nine features' state, with the step or the reason; on this laptop: 4 cores and 8 threads, one node, 2 MiB and 1 GiB pages offered, no RDT, IOMMU on, no SR-IOV adapter, systemd; the editor's own cgroup lacks the `cpu` controller, so CPU weight needs the agent's service there; checked by tests on fake trees of a laptop, a two-node server with RDT and SR-IOV, and hostile files, and by the real tests). | M0 |
| M8.3 | Reservations: the agent keeps a ledger of the cores and huge pages held by running and starting isolated VMs. At start it picks cores (whole SMT pairs, on one NUMA node, the emulator core apart, never CPU 0 while another is free) and refuses with the reason when there aren't enough ("4 of 8 cores are free; this VM needs 6"). Released when QEMU stops, however it stops; rebuilt from the running VMs when the agent restarts. `host.isolation` shows what is held and by which VM. Done 20 Dec 2026 (each hold is a file in the VM's locked runtime folder, counted only while that lock is held, so it is released however QEMU stops and seen by every vmcraft process; a host-wide lock covers placing and writing; QEMU's threads get the last core taken; checked by unit tests of placement on a laptop, a two-node server, huge pages and cache groups, tests of the ledger, and a real test starting a VM on every core the host can spare, a second refused with the reason, and the second started once the first is off). | M8.1, M8.2 |
| M8.4 | Dedicated cores: after QEMU starts (paused, before the guest runs), the vCPU thread ids from QMP `query-cpus-fast` and the I/O threads from `query-iothreads` are pinned with `sched_setaffinity` (rustix, no root): each vCPU to its own core's thread, QEMU's other threads to the emulator core. The guest's topology follows the pinned cores (PERF.5's layout). Other host programs can still run on those cores unless M8.9 is on; the page says so. Done 20 Dec 2026 (QEMU's helpers' threads, swtpm and virtiofsd, go to the emulator core too; threads made later are moved there by the engine between commands, as KVM's own worker appears when a virtual CPU first runs; the guest's CPU layout stays the spec's rather than following the cores, since saved states load only with the layout they were saved with; checked by unit tests and a real test reading every QEMU thread's allowed CPUs from the kernel, fresh and after a suspend and resume). | M8.3 |
| M8.5 | Memory: NUMA binding (`memory-backend-*` with `host-nodes` and `policy=bind`, the node of the VM's cores) and huge pages (`memory-backend-memfd` with `hugetlb=on` and prealloc, shared folders keep `share=on`). Reserving huge pages (`nr_hugepages`, per node) goes through `netd` and asks for an administrator's password once; vmcraft gives back what it reserved when the last VM using them stops. Suspend and snapshots with memory still work. Done 20 Dec 2026 (an administrator allows a number of MiB once, as for bridged adapters; a start needing more asks again; only pages vmcraft added go back, its record cleared at each boot; the memory keeps the name saved states know it by (`pc.ram`, or `shared_mem` with shared folders), so suspended VMs resume; checked by unit tests, engine tests with a real helper on a socket over a fake sysfs (reserved at start, only the stopped VM's pages given back, a refused allowance and a missing helper each with the reason), both QEMUs accepting the backend, and a real test that runs a VM in huge pages when the host has 256 free, passed on both QEMUs with 256 pages reserved for it (21 Dec 2026); the newer QEMU is now built with NUMA binding (`--enable-numa` in `packaging/build-qemu.sh`, 21 Dec 2026; the real tests passed on the rebuilt 11.2), which only matters on hosts of several nodes). | M8.3 |
| M8.6 | CPU and disk limits: the agent's service gets `Delegate=yes` and puts each QEMU in a cgroup of its own under it, with `cpu.weight` (Regular VMs: weight only) and an optional `cpu.max`; disk limits through QEMU's throttle groups (`throttling.iops-total`, `throttling.bps-total`), since the `io` controller isn't delegated to users. Without delegation (an old service file, a desktop session with no service) the weight is off with the reason, and the VM still starts. Done 21 Dec 2026 (every VM gets a group under the delegated service, weight 100 unless set, so VMs share by weight, not thread count; delegation is recognised as a `.service` cgroup this user owns with the `cpu` controller, since systemd 255 marks a user unit's delegated cgroup with no xattr; a service installed earlier gets `Delegate=yes` from `--install-service` at its next restart; disk limits as a `throttle` filter above the image node, so live snapshots still work under it; checked by unit tests on a fake cgroup tree, the command line, both QEMUs accepting the group and snapshotting under the filter, and real tests: a VM with a disk limit and a live snapshot, and a VM in a transient delegated user service (the test runs itself again through `systemd-run --user -p Delegate=yes`) found in its own group with weight 300 and `cpu.max` 50000 100000, removed when it stops; skipped where there is no user manager). | M8.1 |
| M8.7 | Cache and memory bandwidth (Intel RDT, AMD QoS): `netd` makes a resctrl group per isolated VM, writes its schemata (cache ways and bandwidth in proportion to its cores) and adds QEMU's threads; removes it when QEMU stops, and clears leftover `vmcraft-*` groups when it starts. Allowed without a password once an administrator has allowed isolation, as bridged networks are. Tested on a fake resctrl tree; a real test runs only where the host has RDT. Done 21 Dec 2026 (the groups' ways packed from the top of the cache and the host's default group keeping the ways below them, so nothing else fills a VM's ways, laid out again at each join and leave; bandwidth a cap of the same part, Intel's percentages and AMD's steps alike; only the caller's own processes, with every thread, and only the caller removes a group; CDP caches refused; checked by unit tests on a fake resctrl tree and /proc (layout, two VMs and one leaving, the cache running out, pruning a stopped VM's group, someone else's process or group, a forged record) and engine tests with a real helper on a socket (an administrator asked once, the group and the default group's mask, `host.isolation`, the ways back after); the real test skipped here: this laptop's processor has no RDT). | M8.3, M8.4 |
| M8.8 | SR-IOV: `netd` turns on a card's VFs (administrator's password), binds a free VF to `vfio-pci` and gives the user its `/dev/vfio` group, as USB devices are given (M6); QEMU gets `-device vfio-pci`. The adapter keeps its MAC on the VF. CLAUDE.md's passthrough rule applies: Suspend and snapshots with memory are off with the reason, unless the VF's driver can save its state. A move needs a free VF on the other host, else the adapter uses its bridged network as usual. Tested on fakes only here. Done 22 Dec 2026 (`netd::sriov`, protocol 8: an administrator turns functions on for an adapter allowed for bridging, kept after reboots; a fresh start takes one that is free (not held, not up on the host, alone in its IOMMU group) with the adapter's MAC, bound to `vfio-pci`, its group's device given to the user with the locked memory VFIO pins; its cable through the card's link state; given back when the VM stops, or after two minutes with its group open by no process, tried by opening it, since a group opens once at a time; anything else, and resumes and reverts, leave the adapter on its bridged network with the reason as a warning; Suspend and snapshots with memory off while a VM holds one, as the generic `vfio-pci` driver saves no state; the helper's service gains `CAP_CHOWN` and `CAP_SYS_RESOURCE` and write access to PCI devices; checked by unit tests on a fake sysfs whose kernel binds drivers (the free one picked over one up on the host, one sharing its group and one already `vfio-pci`; given back on release, on restart and after the grace; refused requests), engine tests with a real helper on a socket (an administrator turns two on, `host.isolation`, a VM adapter's function with its MAC and memory limit, its cable, given back when dropped), and the command line; no SR-IOV card here, so no real test). | M8.3 |
| M8.9 | Keeping the host off dedicated cores (optional, administrator's password): while isolated VMs run, `netd` sets `AllowedCPUs` on `system.slice`, `user.slice` and `init.scope` (at runtime, through systemd) to the cores no VM holds, and restores them when the last one stops or `netd` restarts. Off by default; the page explains it. Done 21 Dec 2026 (decided with the user: since the VMs run inside `user.slice`, whose limit would lock them out of their own cores, each isolated VM first moves to a transient systemd scope under `<DIR_NAME>.slice`, allowed its cores and with its CPU weight and limit, as libvirt's `machine.slice`; netd checks the processes are the caller's QEMU and that the host keeps a CPU, notices a QEMU that ended through a tick every 5 seconds, and lifts the limits with the last VM, at its own start and when turned off; checked by unit tests with recorded `busctl` and `systemctl` calls on a fake /proc, and engine tests with a real helper on a socket; the `busctl` call's format was tried on the user's own systemd manager with a throwaway process; the real test skipped here: the installed helper must be reinstalled and the feature turned on). | M8.4 |
| M8.10 | Commands: `vm.isolation` (preset or single settings, shut down only, checked against the host's report and free capacity), Regular to Isolated and back keeping the saved settings; a VM whose host lacks some features is created as **Partially isolated** only when asked (`partial` true); `vm.compatibility` gains one row per isolation setting (blocks, or off with the reason), and Move In can bring an isolated VM in as Regular with its settings kept. `vm.info` shows the cores, nodes and groups it holds while running. | M8.3 to M8.9; Done 22 Dec 2026 (preset and single settings checked on a fake host and this one; Partially isolated with `partial`; Move In as Regular; disk limits and SR-IOV got their commands) |
| M8.11 | UI: the New VM wizard's first page offers Regular or Isolated (Typical and Custom), with the trade-offs in plain words and what's left ("4 of 8 cores remain for other VMs"); unavailable features greyed out with the reason and the setup step; an Isolation page in Settings; a line on the VM page and the Compatibility section. Mocks first, for the user to pick. | M8.10 |
| M8.12 | Real tests: an isolated Debian VM started and its vCPU threads checked in `/proc/<pid>/task/*/status` (`Cpus_allowed_list`), its memory in huge pages (the host's free count drops by its size, and comes back after), its cgroup's `cpu.weight`, a disk limit measured in the guest, a second isolated VM refused when the cores run out, and the ledger rebuilt after the agent restarts. Huge pages are reserved through a test `netd` only when the user allows it. | M8.4 to M8.11 |

Order: M8.1 and M8.2 first; then M8.3; M8.4 to M8.7 and M8.9 in any order, M8.8 (SR-IOV) after them; M8.10 to M8.12 last.

## Hardware editing (after M7; decided 13 Dec 2026)

The design's Settings › Hardware has Add and Remove, but no task took it on: after
creation a VM's network connections, displays, microphone, clipboard, shared folders, USB
and autostart can be changed, and nothing else. Found 13 Dec 2026 when a user wanted to
change the ISO, add a disk and add adapters; done after M7, before M8.

| Task | What | Needs |
| --- | --- | --- |
| HW.1 | CD/DVD: moved to "Logging and the console's device bar" on 15 Dec 2026, so the console's device bar can eject and change images. | M0 |
| HW.2 | Disks: `vm.disk-add` (a new qcow2 of a size, or a copy of an existing image; bus; Report as SSD and discard) and `vm.disk-remove` (keeping or deleting the file) while shut down; `vm.disk-grow`. Snapshots and linked clones are respected (no removing a disk a snapshot needs). Done 18 Dec 2026 (as `vm.disk-grow`, "Expand Disk"; the frozen images of snapshots always stay; encrypted VMs' new disks encrypted; real tests with snapshots and encryption). | M1 |
| HW.3 | Network adapters: `vm.nic-add` (model, MAC made or given, network: its own NAT, a host-only, NAT, bridged or private network) and `vm.nic-remove`, while shut down. Done 18 Dec 2026 (a VM with added adapters starts on real QEMU). | M2 |
| HW.4 | Memory and processors: `vm.set-memory` and `vm.set-cpus` (and CPU model) while shut down, checked against the host. Done 16 Dec 2026, ahead of M7 (Settings' Memory and Processors panes too). | M0 |
| HW.5 | Settings › Hardware: Add and Remove in the device list, a pane for each new device kind, the CD/DVD's Browse, and the summary's device list following. Real tests. Done 18 Dec 2026 (UI tests over a real engine add a CD/DVD drive and an adapter and remove the adapter; a real test adds, expands and removes a disk with qemu-img). | HW.1 to HW.4 |

## Interface from the behaviour notes (decided 17 Dec 2026)

`docs/behaviour/` describes, in vmcraft's own words, how the reference desktop VM
manager's window, menus and VM settings behave. What vmcraft doesn't do yet is listed
below; until each task is done its commands are in the menus greyed out, with the task
as the reason (decided 17 Dec 2026: "stuff not built, keep as greyed out"). Release
builds show these too, since they are v1.0 work. Shortcuts that differ from the
reference (docs/behaviour/menus.md) are not changed until decided.

| Task | What | Needs |
| --- | --- | --- |
| UI.1 | The engine's coded commands in the menus: Import VM Folder, Generalize Windows, Check Files, Open VM Log Folder, Open Log Folder. Done 17 Dec 2026. | M0 |
| UI.2 | The library: a right-click menu on each VM (the VM menu's items), a search box with filters, Mark as Favorite (`library.favorite`), Rename (`vm.rename`), Open VM Folder (`vm.open-folder`) and Delete from Disk (`vm.delete`: the shut-down VM's bundle, after a confirmation naming what goes; refused for a template with clones or a VM with a running job). Done 17 Dec 2026. | M0 |
| UI.3 | Power: Pause (`vm.pause`: QMP `stop` and `cont`, kept apart from Suspend), Reset (`vm.reset`: `system_reset`), Power On to Firmware (`vm.power-on-firmware`: starts in the UEFI setup screen). Done 17 Dec 2026. | M0 |
| UI.4 | The console: Grab Input (`vm.grab-input`) with the hint in the status bar, Capture Screen (`vm.screenshot`: QMP `screendump` to a PNG the user chooses), Stretch Freely (`view.stretch-free`), the thumbnail bar (`view.thumbnail-bar`), and the guest tools banner (Install Tools, Remind Me Later, Never Remind Me). Done 17 Dec 2026 (Ctrl+G; QEMU's PNG checked and written atomically; Never Remind Me as `vm.tools-reminder`, kept in the spec; the thumbnail bar is live for the VM in front; a real test saves a running, paused VM's screen). | M3 |
| UI.5 | The summary page: a Description (`vm.describe`) edited in place, the details block (state, where the files are, machine version, created on, last powered on), each device line opening its settings pane, and Revert to Snapshot in one click (`vm.revert-current`) on the toolbar. Mocked up first. Done 17 Dec 2026. | M0 |
| UI.6 | The window: a Tabs menu (Go to Home, Next Tab and Previous Tab with Ctrl+Tab and Ctrl+Shift+Tab, then the open tabs), New Window (`file.new-window`), and showing or hiding the toolbar and status bar. Done 17 Dec 2026 (New Window starts the program again; the Tabs menu lists the first nine tabs by name; UI tests). | M0 |
| UI.7 | Finding and upgrading VMs: Scan for Virtual Machines (`vm.scan`: bundles under a folder, offered for the library) and Upgrade Machine Version (`vm.upgrade-machine`: to this QEMU's newest, refused with snapshots that saved memory). Done 17 Dec 2026 (also refused while suspended or running; the scan never follows links and stops at 8 levels, 20,000 folders or 500 VMs; a real test upgrades and starts a VM). | M0 |
| UI.8 | Settings › Options: General (rename, guest OS `vm.set-guest-os`, firmware and Secure Boot `vm.set-firmware`), Power (`vm.power-options`), When Powering Off (`vm.snapshot-on-power-off`), Automatic Snapshots (`vm.auto-snapshots`), Drag and Drop (`vm.drag-and-drop`), Synchronize Time (`vm.time-sync`), Autologin for Windows (`vm.autologin`, password in the keyring), Encrypt (`vm.encrypt`, QEMU's LUKS with the key in the keyring), and where the VM's files are. First part done 17 Dec 2026 (everything but autologin and encryption; panes, engine commands, power-off actions and automatic snapshots tested, the power-off snapshot and revert on a real VM). Autologin done 18 Dec 2026 (verified on Server 2019: the account logged on by itself after a restart). Encryption done 18 Dec 2026 (a Debian VM encrypted, decrypted to the same disk, and booted encrypted). Done 18 Dec 2026. | M1, M4 |
| UI.9 | Settings › Hardware extras: the memory slider's markers (recommended, maximum, guest minimum), sockets and cores, nested virtualization, CPU performance counters, Connect at Power On for CD/DVD drives and adapters, the host's own CD/DVD drive, the USB version, the host's sound device, and Compact Disk (`vm.disk-compact`). Done 18 Dec 2026 (unit and UI tests for each part; real tests: processors with sockets and counters, a drive and an adapter not connected at power on, USB 2.0 with a chosen sound device, and disks compacted plain, under a snapshot (`qemu-img compare`) and encrypted, each VM starting on real QEMU). | HW.2 to HW.5 |
| UI.10a | The look, decided 18 Dec 2026: a vmcraft theme (craft's theme format, scoped over the whole window, so craft-libs is unchanged) with the mockup's palette (light greys, white menu bar and library, blue selection and section headings), 2-pixel corners, flat edges and compact sizes. Fonts stay craft's. Screenshots of each screen against the mockup, kept out of git. Done 18 Dec 2026 (`ui-egui/src/look/theme.json`, scoped over the window: square grey buttons with grey borders, white menu bar and lists, the mockup's blue selection; a test checks the file parses). | UI.9 |
| UI.10b | The window frame as the mockup has it: menus and toolbar in one white row; icon toolbar buttons with vmcraft's own icons (Power On in green, Suspend in orange, power options, Ctrl+Alt+Del, snapshot buttons, library, thumbnail bar, full screen, console and stretch toggles); Connect now and the running note on the right. Done 18 Dec 2026 (`ui-egui::frame`: vmcraft's mark and the power button's green and orange glyphs drawn in code; the power button is a split button whose arrow lists the seven power commands; the running note stays in the status bar, which already shows it; UI tests for hiding the toolbar and for the power menu; checked by screenshots). | UI.10a |
| UI.10c | The library as the mockup has it: a white bordered tree with "This computer" as a node to open and close, its VMs under it with running markers on their icons, the search and filters kept. Done 18 Dec 2026 (`ui-egui::library`: craft's list as a tree, vmcraft's VM icon drawn in code with the green marker; the small title with a close button; the box, drawn by vmcraft since craft's list doesn't stretch, reaches almost to the pane's foot; a UI test opens a VM, finds it under "This computer" and closes the library). | UI.10a |
| UI.10d | Home as the mockup has it: the centred heading with its rule, four large tiles (New Virtual Machine, Open a Virtual Machine, Virtual Network Editor, Connect to a Remote Host, greyed out until built) and the Running now dashboard below. Done 18 Dec 2026 (`ui-egui::home`: the tiles' pictures drawn in code from the mockup's, each tile running its command, greyed out with the reason when it can't; Running now lists the running VMs with Connect Now; the page under the tabs is white with a grey edge for Home and the summary page; the app's log left Home for the Help menu; a UI test finds the four tiles and Running now). | UI.10a |
| UI.10e | The VM page and dialogs against the mockup: the summary page, Settings (group boxes with titles, classic tabs, list with headers), the New VM wizard, the snapshot manager and the network editor; each difference fixed or written down with why. Done 18 Dec 2026 (the summary page's heading, actions that can run with their icons, plain device lines and a dark screen placeholder; every dialog under the window's theme; Settings' list in two columns with headers in a white box, the Memory slider across the pane; the wizard's white band with the step; the snapshot manager's box and button column; the rest written down in `docs/behaviour/`. Found on the way: clicking a tab, in the window or in Settings, never brought it to the front (the strip reports a click as a selection, which went unread); fixed, with a UI test for each). | UI.10b to UI.10d |
| UI.11 | Habits of people switching from other VM software (approved 22 Dec 2026, from the switcher review): the known shortcuts (Ctrl+J Suspend, Ctrl+R Restart Guest, Ctrl+M Snapshot Manager), Restart Guest built (`vm.restart`), a question before the window closes with VMs running, and Settings never dropping changes on Close. Done 22 Dec 2026 (engine, guest agent and UI tests; tried in the running app with and without the host agent, and Restart Guest on a small Linux guest running QEMU's own guest agent, under software emulation: the guest restarted in the same QEMU). | UI.10e |

Left out, with the reason in the notes: their updaters (craft-launcher updates), VNC on
the network (vmcraft's VNC is a private socket), uploads to remote servers (the API is
local), floppy, parallel and generic SCSI devices.

## Performance (after HW; decided 17 Dec 2026)

The design doc's "Performance: matching VMware's speed" (added 17 Dec 2026) sets tuned
QEMU and KVM defaults and speed targets against VMware on the same host: CPU at least
97%, disk and network at least 95%, idle Windows host CPU no higher, Start to QEMU
running under 300 ms. None of these defaults were in the plan: today Windows guests
get four of the recommended Hyper-V enlightenments, and disks and networks run on
QEMU's defaults. Each task is measured before and after on the same guest, and a
default that doesn't help is not kept. A speed drop never fails the build: the nightly
rig opens a tracked issue with the numbers and what changed in between.

| Task | What | Needs |
| --- | --- | --- |
| PERF.1 | Windows enlightenments: the full recommended set (`hv-vpindex`, `hv-runtime`, `hv-synic`, `hv-stimer`, `hv-frequencies`, `hv-tlbflush`, `hv-ipi`, and `hv-evmcs` on Intel) beside the four already given, each only where the host's KVM and QEMU support it; never `hv-passthrough`. Snapshots with memory and suspended VMs keep the set they were saved with. Done 18 Dec 2026 (`cmdline::HYPERV_SET` 2, recorded as `hyperv` in suspend records and snapshots, older records set 1; kernels before 5.0 keep set 1; checked by unit tests, the real tests and a real Windows Server 2019 install). | M0 |
| PERF.2 | Disks: `cache=none` (direct I/O), `aio=io_uring` (`native` when the kernel or QEMU lacks it), one I/O thread per disk, a larger qcow2 L2 cache, `discard=unmap` and zero detection; new qcow2 disks with metadata preallocation. Virtqueue mapping across I/O threads for fast NVMe disks needs QEMU 9.0+. Done 18 Dec 2026 (io_uring when `qemu-img` can open a file with it, else QEMU's threads; an I/O thread per virtio-blk disk and one for the SCSI controller; a 128 MiB L2 cache on the top image; metadata preallocation for new empty disks; TRIM and zero detection as before. `cache=none` was measured and dropped: in a Debian 12 guest on this host (NVMe, ext4), the host cache with io_uring and an I/O thread was faster than direct I/O at every test, about 3 times at 4K random reads, so by this section's rule it is not the default. Virtqueue mapping waits for QEMU 9.0, which this host lacks. Checked by unit tests and the real tests). | M1 |
| PERF.3 | Networks: virtio-net with vhost-net on taps and macvtaps (the agent or `netd` hands over `/dev/vhost-net`), one queue per vCPU up to 8. The VM's own NAT (slirp) is unchanged. Done 18 Dec 2026 (vhost-net on taps and macvtaps wherever the user can open `/dev/vhost-net`, which the `kvm` group gives, so nothing is handed over; slirp and private networks unchanged. Measured in a Debian 12 guest on a tap (4 vCPUs, Python streams to and from the host, two runs each): vhost-net was 15 to 38% faster in every test. Multiqueue was measured too and not kept: four queues helped only four sending streams and slowed receiving, and it needs the helper to make taps for that queue count (a multiqueue tap can't be opened with one queue) and saved states to record it; it waits for PERF.6's harness. Checked by unit tests and the real tests, whose host-only test confirms vhost-net is on). | M2 |
| PERF.4 | Memory: transparent huge pages for guest memory by default, and balloon free-page reporting so unused guest memory goes back to the host. Reserved huge pages stay with Isolated VMs (M8). Done 19 Dec 2026 (transparent huge pages were already in use: QEMU asks for them on guest memory, and with Ubuntu's `madvise` setting 88% of a running Debian guest's memory was in huge pages; `host.info` now reports the host's settings, and VMs with shared folders get them only where the host allows them on shared memory, a root-only setting left alone. Device layout 9 adds the balloon with free page reporting, last of all devices; Windows only with virtio drivers; states saved with layout 8 still resume with it. Measured in a Debian 12 guest with 4 GiB that filled and freed 3 GiB: QEMU's resident memory 45 s later was 3587 MiB without it and 511 MiB with it, two runs each. Checked by unit tests and the real tests). | M0 |
| PERF.5 | CPU model and moves: new VMs keep the host's CPU model (`host`, the default since M0); a VM with it moved in (M7.4) to a host with a different CPU is warned about and offered a baseline (`x86-64-v2` to `v4`, as HW.4 sets). The guest's sockets, cores and threads follow the host's layout. Done 19 Dec 2026 (QEMU asked once with KVM which features of each baseline this host lacks, `Host::cpu_baselines` and `best_baseline` in `host.info` and `vm.info`; the compatibility row names the best baseline for a VM from another processor and turns off a baseline this host lacks features of; `vm.move-in` takes `cpu-model`; Settings › Hardware › Processors shows the hint; `-smp` written out as one socket of single-thread cores, as QEMU's default since 6.2, a state saved with the old `-smp N` loading with it on QEMU 8.2 and 11.2; threads stay 1 as host threads aren't pinned; checked by unit tests, the engine move tests, and the real tests: 110 passed with each QEMU, the 3 that read ISOs from an external drive couldn't run, as it wasn't mounted). | M7.4, HW.4 |
| PERF.6 | Speed checks: a benchmark harness (CPU, `fio`, `iperf3`, idle host CPU, Start to QEMU, console input to frame) run in throwaway VMs, the numbers kept per run, and a nightly run that opens a tracked issue on a drop of more than 3% instead of failing. The comparison against VMware is a manual run on the same host; its numbers are recorded, never its software. Merges with M9's polish bar harness. Done 19 Dec 2026 (`crates/bench`: `bench run` makes throwaway VMs through the engine's own commands in a temporary library and runs a Python script in each from a disc: CPU (SHA-256, an integer loop), disk (sequential and 4 KiB random, direct I/O), network to `bench serve` on the host over the VM's NAT (and a host-only network with `--host-only`), with QEMU's start time, the time to a login prompt and QEMU's idle CPU. `fio` and `iperf3` aren't used, as nothing is installed on the host or in guests. Five fresh VMs per run by default, medians and ranges kept; `bench compare` calls a drop only when the median is more than 3% worse, the ranges are apart and the change is above a floor, and with `--again` only when a second run shows it too (two runs on the same commit once differed by 3.2% with their ranges apart). The nightly workflow waits for a self-hosted rig (`BENCH_RIG`). Measured on QEMU 8.2 here: start 71 to 73 ms, boot 10 s, idle 0.5%, SHA-256 443 MiB/s, disk 1980 MiB/s write, 7300 to 7500 MiB/s read, 38k and 22k IOPS, NAT 125 MiB/s sending and 720 to 770 MiB/s receiving. Not done here: console input to frame (M9's polish bar), the host-only network (no network helper on this computer), multiqueue (still open), the comparison with other VM software (a manual run, `bench script`). Real tests with QEMU 11.2 and 8.2: 110 passed on each; the 3 that read the external drive failed as it wasn't mounted). | PERF.1 to PERF.4 |

## QEMU versions (decided 18 Dec 2026)

vmcraft supports Ubuntu 24.04's QEMU 8.2 and newer and is tested with both: the
system's 8.2 and the latest release built from source into a folder of its own
(never installed system-wide). VMs only move forward: a newer QEMU runs older machine
versions, never the reverse, and saved state loads only on the same QEMU or newer.

| Task | What | Needs |
| --- | --- | --- |
| QEMU.1 | Two QEMU versions: `packaging/build-qemu.sh` (signature-checked source build into a prefix), the real tests and CI run with the system's QEMU and with the newest release; the minimum (8.2) recorded; the machine versions QEMU offers read at detection; a Compatibility choice in the Custom wizard (`vm.create`'s `machine-version`); Power On greyed out with the reason for a VM whose machine version or suspended state is newer than QEMU; snapshots with memory record their QEMU, and a revert on an older one leaves the VM shut down; a note on machine versions QEMU deprecates; the compatibility note in `BUILDING.md` and the design doc. M7.4 uses the same check. Testing on 11.2 also found: a QEMU without the clipboard agent (`qemu-vdagent`) now runs VMs without clipboard sharing instead of failing, and monitors are made with `-object monitor-qmp` where QEMU has it, since 11.2 deprecates `-mon`; a QEMU without host USB (`usb-host`) says so when a device is connected. Done 18 Dec 2026 (checked by unit tests, the engine and wizard tests, and the real tests with QEMU 8.2.2 (111 passed) and QEMU 11.2.0 (111 passed)). | M0 |

## Done

Step 0 (skeleton): see status.md. M0 (foundation, M0.1 to M0.11): done 8 Dec 2026, see
status.md.
