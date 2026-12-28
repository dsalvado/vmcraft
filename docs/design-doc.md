# Building VM software: approaches compared

Dec 6, 2026 · @David

## Summary

Migrations happen with the VM shut down, and VMs should move between host OSes (for example Linux to Windows). For that, use one engine everywhere: a Rust control plane that launches QEMU and drives it over QMP, with KVM on Linux, WHPX on Windows and HVF on macOS. A shut-down VM is then a disk image, a UEFI variable file, optional TPM state and your own hardware description; copy them and boot on the other host with identical virtual hardware.

Two limits remain. CPU architecture must match (an x86-64 VM can't run at native speed on Apple silicon or Windows on Arm). Windows 11 guests on Windows hosts need a TPM emulator that QEMU doesn't document for Windows, so test that first. Broad guest OS support (Windows included) is a core requirement, so Cloud Hypervisor was set aside; live migration on Linux can come later through QEMU.

## Decisions so far

| Topic | Decision | Date |
| --- | --- | --- |
| Name | vmcraft (alongside wordcraft and gridcraft); likely final | 7 Dec 2026 |
| Engine | QEMU on every host, driven from Rust over QMP | 6 Dec 2026 |
| Guest OSes | As many as possible, Windows included; Cloud Hypervisor set aside | 6 Dec 2026 |
| v1.0 hosts | Linux; Windows in v1.1, macOS in v1.2 | 6 Dec 2026 |
| v1.0 features | Feature ranks 1 to 9 plus everything in Design requirements | 6 Dec 2026 |
| Licence | MIT OR Apache-2.0, matching the Craft suite | 7 Dec 2026 |
| Distribution (Linux) | AppImage, as for ShuttleSCP | 7 Dec 2026 |
| Console | Own Rust viewer on QEMU's D-Bus display; VNC decoded in Rust as the fallback (desktop and web); WebRTC as the web build's standard console. SPICE dropped | 7 Dec 2026 |
| Updates | craft-launcher does all updates; vmcraft has no updater of its own | 7 Dec 2026 |
| Release signing | SHA-256 checksums (`SHA256SUMS`) signed with Ed25519 (`SHA256SUMS.sig`) on every release; can be turned off with one repository variable. No built-in updater. | 8 Dec 2026 |
| GUI style | Layout and workflows similar to VMware Workstation (library tree, a tab per VM, summary page, Settings dialog), with vmcraft's own icons, colours and artwork and its extras on top; polished, light and responsive. Rust and egui: a native desktop app is the primary local experience; the same UI compiles to WebAssembly and is served by the host agent for browser access as a supported secondary mode; every action goes through the API | 7 Dec 2026 |

Code conventions follow the ArtCraft Craft suite (see Joining the ArtCraft Craft suite), adopted 7 Dec 2026 so that vmcraft can be proposed to the ArtCraft team.

## Joining the ArtCraft Craft suite

Goal: vmcraft is eventually offered to the ArtCraft team as a Craft app, which the maintainers would have to accept. The Craft apps are not subprojects of the [artcraft repo](https://github.com/storytold/artcraft) (an AI image and video studio built with Tauri and React); each is its own repository under the storytold organisation, such as [gridcraft](https://github.com/storytold/gridcraft) and [wordcraft](https://github.com/storytold/wordcraft), installed through [craft-launcher](https://github.com/storytold/craft-launcher). vmcraft would be a new `storytold/vmcraft` repo following their shared rules. Those rules live in a shared `craftrules` repo that isn't publicly readable, so the summary below comes from gridcraft's and wordcraft's public AGENTS.md and READMEs ([gridcraft AGENTS.md](https://raw.githubusercontent.com/storytold/gridcraft/main/AGENTS.md)); ask the maintainers for craftrules before starting.

**Suite conventions to follow:**

- **Licence:** MIT OR Apache-2.0; the ArtCraft name and logos are trademarks, outside the code licence. Assets must be original, CC0 or openly licensed, each listed in `ATTRIBUTION.md`; fonts come from the separate `craft-fonts` repo.
- **Rust only:** no handwritten JavaScript or TypeScript. Native UI in egui (GPU-rendered), plus a WebAssembly web build of the same UI. "No Electron, no web view."
- **Layered Cargo workspace** checked by `cargo xtask layers`: low-level crates, then engine, then `ui-egui` and `mcp`, then `apps/*` (desktop app, CLI, web). Nothing below the UI layer depends on egui.
- **Everything is a command:** every user-visible action is an engine command with an id, label, shortcut, parameter docs, enabled check and tests. The same commands drive the UI, a CLI, a JSON control channel and an MCP server (headless or attached to the running app). Programmatic calls never open dialogs.
- **Never crash:** no `unwrap`, `expect`, `panic!` or `todo!` outside tests; `unsafe` forbidden; all external input treated as hostile; every crash fix gets a regression test.
- **Clean-room:** competing products may be observed as black boxes; never copy GPL, AGPL or LGPL code.
- **Quality gate:** `cargo xtask ci` (fmt, clippy with warnings as errors, tests, asset check, layering check, wasm build) before every commit; one task id per commit; a `plan/` folder with status, execution plan and architecture; `ROADMAP.md` updated per milestone; contributor credits in `contributors/people.toml`.
- **Distribution:** every app ships for Linux (AppImage with AppImageUpdate, Flatpak, deb, rpm, tarballs), macOS (signed, notarised DMG), Windows (signed MSI and portable zip), FreeBSD and web, via GitHub releases with SHA-256 checksums that craft-launcher reads. Rust 1.90 or newer.

**Changes adopted to fit the suite (7 Dec 2026):**

| Original plan | Suite rule | Impact | Resolution adopted |
| --- | --- | --- | --- |
| GPL-3.0-or-later | MIT OR Apache-2.0; never copy GPL code | Licence must change; reuse of VirtualBox's GPL drivers is off, so Windows networking phase 2 returns to a clean-room build (8 to 12 months, not 5 to 8) | Switch to MIT OR Apache-2.0 from the first commit |
| Tauri shell + Svelte web UI | Rust only, egui native, WASM web build, no web view | GUI stack changes; the "app locally, web supported" goal still holds, since egui gives a native app and a browser build from one codebase | egui UI crate, desktop app, and WASM web build served by the host agent |
| Separate GTK4 viewer window | egui only | Console is drawn inside the egui app as a texture from QEMU's D-Bus display (an embedded console, no separate window) | Embedded viewer in `ui-egui`; WebRTC console in the web build through Rust `web-sys` bindings |
| Windows NDIS drivers (phase 2) | `unsafe` forbidden | Kernel drivers can't be written without unsafe code or C | Keep drivers in a separate repo with its own rules, or ask maintainers for an exception; host-side Rust uses safe wrapper crates |
| QEMU bundled with the app | Suite apps are self-contained Rust | QEMU is GPLv2; shipping it alongside is aggregation, but MIT/Apache releases would carry a GPL component and its source offer | Install QEMU through craft-launcher as separate dependency packages, so it is never bundled inside vmcraft. Ask the maintainers whether the launcher supports dependency packages |
| v1.0 on Linux only | Every app ships on all platforms plus web | vmcraft would launch on fewer platforms than siblings; FreeBSD (bhyve or QEMU) and web hosts aren't in the plan | Explain in the proposal: the web build works as a remote client on every platform from day one; host support grows per release |
| AppImage plus privileged helper | AppImage, Flatpak, deb, rpm | AppImage fits; Flatpak's sandbox makes the system agent harder | AppImage, deb and rpm in v1.0; Flatpak as client-only later |
| SPICE fallback viewer (spice-gtk) | egui only; `unsafe` forbidden; never copy LGPL code | spice-gtk is GTK, C and LGPL | Dropped. VNC decoded in Rust is the fallback viewer; clipboard through QEMU's `qemu-vdagent` and the guest agent channel |
| Built-in AppImage updater (libappimageupdate) | `unsafe` forbidden; craft-launcher installs and updates apps | libappimageupdate is C++, so calling it needs `unsafe` code | Dropped. craft-launcher does all updates; vmcraft has no updater of its own |
| REST API as primary interface | Commands plus CLI, JSON control channel and MCP | Compatible: REST becomes one more front end over the command set | Model every action as an engine command first; expose REST, CLI, control channel and MCP from it |

**Decision (7 Dec 2026):** vmcraft aligns with the suite from the first commit: MIT OR Apache-2.0, Rust and egui with a WASM web build, the command model, layered workspace, never-crash rules and `cargo xtask ci`. Still open with the maintainers: access to `craftrules`, where the Windows drivers live, whether craft-launcher supports dependency packages and a privileged first-run step, and launching with Linux hosts first. David contacted the ArtCraft team on 8 Dec 2026 and is waiting for a reply on these questions.

### Fallback: going standalone if ArtCraft says no

Decision (8 Dec 2026): if the ArtCraft maintainers decline, David continues the project on his own under a new name. The work is the same up to that point, so nothing is wasted.

- **Still fits standalone:** MIT OR Apache-2.0, Rust and egui with the WASM web build, the command registry with CLI and MCP, the layered workspace, the never-crash rules, the Workstation-style layout and the shell-first build approach. All of these are good choices on their own merits.
- **Reopens if standalone:** the licence (GPL-3.0 would again be possible, which allows reusing VirtualBox's Windows network driver code and could cut the Windows phase 2 driver work), the GUI stack (Tauri with a web UI becomes possible again), and distribution (no craft-launcher, so dependencies such as QEMU need their own installer or packaging). Revisit these only if the answer is no; staying with the current choices remains the default.
- **Make a rename cheap:** keep the product name in one place, such as a `branding` module in `core` that holds the display name, app ID, config and data directory names and the URL scheme. Give crates and modules generic names (`core`, `qmp`, `engine`, `agent`, `ui-egui`) and use a short prefix only on the published binaries and the workspace. Icons, the About box, the desktop file and the AppImage metadata all read from that one place. A rename then touches the branding module, the binary names, packaging and the repo name.

**Alternative names** (checked 8 Dec 2026 against crates.io, GitHub repository names and a web search; this is not a trademark search, so check USPTO and EUIPO before committing):

| Name | crates.io | GitHub repos | Notes |
| --- | --- | --- | --- |
| **Virtwright** (recommended) | Free | None | A wright builds things, which keeps the craft feel without the suite name. No web results. |
| VMwright | Free | None | Same idea and clearer, but the VM prefix sits closer to VMware. |
| Virtyard | Free | None | A yard where VMs are built and kept. |
| VMberth | Free | None | A berth is where a vessel docks; fits moving VMs between hosts. |
| VMpaddock | Free | None | A safe enclosure; fits the isolation theme. |
| VMcorral | Free | None | Similar to paddock, more playful. |
| Hypervane | Free | 1 small unrelated repo | Distinctive, but less obvious what it does. |

Ruled out because of clashes: Guestwright (a Rust KVM hypervisor on GitHub), Hostwright (an Apple container control plane), VMyard (a KVM/libvirt manager with cloud-init), Hullbay (a self-hosted PaaS), VMNest and VMforge (several existing VM projects), and plain words such as Paddock, Berth and Corral (taken on crates.io, with hundreds of GitHub repos). The current name vmcraft is free on crates.io but already used by about 20 GitHub repos.

## Moving a shut-down VM between host OSes

A Linux to Windows move is feasible when both hosts run QEMU with the same machine type and devices, because the guest then sees no hardware change. Each factor below is what breaks a cross-OS move and how a single-QEMU design handles it.

| Factor | What breaks | How to handle it |
| --- | --- | --- |
| CPU architecture | An x86-64 VM can't be accelerated on an Arm host (Apple silicon, Windows on Arm) or the reverse; QEMU falls back to [TCG emulation](https://ww2.coastal.edu/mmurphy2/oer/qemu/install/macos/), many times slower | Allow moves only between hosts of the same architecture; Apple silicon Macs run Arm guests only |
| CPU features | A VM started with `-cpu host` may use instructions the target CPU lacks | Use a named baseline CPU model (for example x86-64-v3) on every host |
| Disk format | Hypervisors prefer different formats | Keep qcow2 on all QEMU hosts and copy the file; [qemu-img](https://manpages.debian.org/trixie/qemu-utils/qemu-img.1.en.html) converts to VHDX, VMDK or VDI when exporting to Hyper-V, VMware or VirtualBox |
| Guest drivers | Changing device families (virtio vs Hyper-V synthetic) can leave a Windows guest unable to find its boot disk | Same q35 machine version and virtio devices everywhere; install virtio-win drivers in Windows guests once |
| UEFI state | Boot entries and Secure Boot keys live in a per-VM variables file; lose it and the VM may not boot | Store the variables file with the VM, copy it on every move, ship the same edk2 firmware build on all hosts |
| TPM (Windows 11) | Windows 11 requires TPM 2.0 and BitLocker seals keys to it | QEMU's emulator backend uses [swtpm](https://qemu.readthedocs.io/en/master/specs/tpm.html), whose state directory moves with the VM; QEMU documents it only with Linux examples, so verify a Windows-host build early |
| Network identity | A new MAC or NIC model looks like a new adapter to the guest | Keep MAC and NIC model in your VM definition; abstract host networking (Linux bridge/TAP vs Windows adapters) in the host agent |

Windows hosts are the weakest link. [QEMU's WHPX docs](https://www.qemu.org/docs/master/system/whpx.html) support x86-64 hosts from Windows 10 2004 and Arm hosts from Windows 11 24H2, and list known limits: slow legacy VGA, MMIO through SSE/AVX unsupported, and Windows 10 interrupt quirks. A [March 2026 patch series](https://patchew.org/QEMU/20260324151323.74473-1-mohamed@unpredictable.fr) cut a Windows 10 guest's boot from about 8 to about 2 minutes on a QEMU 11.0 release candidate, which shows how much less tested this path is than KVM.

Moving to native Hyper-V instead of QEMU on Windows is possible but harder: convert the disk to VHDX, install Hyper-V drivers in Windows guests (Linux has them built in), and recreate UEFI boot entries, since Hyper-V can't import the QEMU variables file.

## Comparison

Effort is a rough estimate for one experienced developer to reach create / run / stop / move-while-shut-down. Rows are ordered by fit for moving VMs across Linux, Windows and macOS hosts.

| Approach | Effort to MVP | Hosts | Cross-OS move (shut down) | Live migration (Linux) | Licence | Maturity | Rust fit |
| --- | --- | --- | --- | --- | --- | --- | --- |
| QEMU directly over QMP ([qapi crate](https://docs.rs/crate/qapi/latest)) | 2 to 4 months | Linux (KVM), Windows (WHPX), macOS (HVF) | Best: same engine and virtual hardware on every host, copy files and boot | Yes, mature, but you orchestrate it | QEMU GPL-2.0 (separate process, your code stays free) | Very mature on Linux; Windows host path less tested | Good; async QMP client, last release Sep 2024 |
| libvirt + QEMU via the [virt crate](https://docs.rs/crate/virt/) | Weeks on Linux | Linux strong; macOS niche; Windows not practical | Linux and macOS only | Yes, one API call | libvirt LGPL-2.1, QEMU GPL-2.0 | Most mature on Linux | Rust binding to C library; virt 0.5.0 (Oct 2026) |
| Native backend per OS (Cloud Hypervisor, Hyper-V, Virtualization.framework) | 6+ months | All three | Possible with disk conversion, driver changes and rebuilt UEFI entries per move | Linux via Cloud Hypervisor | Mixed; Hyper-V and Apple APIs proprietary | Each engine mature; the combination is yours | Mixed; Objective-C and WMI bindings needed |
| [Cloud Hypervisor](https://raw.githubusercontent.com/cloud-hypervisor/cloud-hypervisor/main/README.md) | Weeks to 2 months | Linux only (KVM or MSHV) | No other host OS | Yes; cross-version guarantee since v54 | Apache-2.0 / BSD-3 | Production at cloud vendors; v55 (Nov 2026) | Native Rust; REST API |
| [OpenVMM](https://techcommunity.microsoft.com/blog/WindowsOSPlatform/the-openvmm-project/4547237) (Microsoft) | Months, little outside documentation | Linux, Windows, macOS | Promising in principle, undocumented for this use | Not documented | MIT | Production as Azure's OpenHCL paravisor; standalone use secondary | Native Rust |
| [Firecracker](https://raw.githubusercontent.com/firecracker-microvm/firecracker/main/docs/snapshotting/snapshot-support.md) | Weeks | Linux only | No other host OS | No | Apache-2.0 | Production (AWS Lambda, Fargate) | Native Rust |
| Own VMM from [rust-vmm crates](https://archive.fosdem.org/2026/events/attachments/WEHLEY-rust-vmm_evolution_on_ecosystem_and_monorepo/slides/266719/rust-vmm_q4zaofh.pdf) | 1 to 3+ years | KVM and MSHV; macOS/Windows partial | You build it | You build it | Apache-2.0 / BSD-3 | Crates mature; your VMM would not be | Native, maximal control |

Licences for QEMU, libvirt, Cloud Hypervisor, Firecracker and rust-vmm are taken from the projects' long-standing licence files, not re-checked page by page.

## Approaches in detail

### Cloud Hypervisor under a Rust control plane

Cloud Hypervisor is a Rust VMM built on rust-vmm crates, running on KVM or the Microsoft Hypervisor (MSHV) with a Linux host kernel 6.8 or newer. It boots 64-bit Linux and Windows guests (Windows 11, Server 2025) on x86-64 and AArch64. You run one `cloud-hypervisor` process per VM and drive it over its HTTP API on a Unix socket: create, boot, pause, resume, shutdown, snapshot, restore, send-migration, receive-migration.

- Migration: v54 (14 Oct 2026) added a compatibility promise across the two previous major releases, VFIO device migration and migration cancellation ([Phoronix](https://phoronix.com/news/Cloud-Hypervisor-54)). v55 (Nov 2026) added CPU profiles for mixed-CPU fleets ([Phoronix](https://phoronix.com/news/Cloud-Hypervisor-55)).
- What you build: VM registry and state, image and disk handling, tap/bridge networking, the migration handshake between two hosts, and shared or copied storage.
- Gaps: virtio-only devices, no USB or graphical console, Linux host only.

### libvirt + QEMU

libvirt already does create, start, stop, define and live migrate (peer-to-peer, tunnelled, with storage copy) across hosts, over a stable C API. The [virt crate](https://docs.rs/crate/virt/) wraps it; 0.5.0 shipped 29 Oct 2026 and the maintainers call the API "quite stable". Your product becomes a UI or orchestration layer, which is fast to build but means you inherit libvirt's XML domain model and daemon.

- libvirt also has a [Cloud Hypervisor driver](https://libvirt.org/drvch.html), but it is described as early stage, and live migration for it was only an [RFC in May 2025](https://lists.libvirt.org/archives/list/devel@lists.libvirt.org/thread/3R6NO3TY3E4AHL3SDFXXHR2MNXACRKDS/).
- On macOS libvirt can run QEMU with HVF, but it is a niche setup; on Windows it is not practical.

### QEMU directly over QMP

You launch QEMU processes yourself and control them through QMP, the JSON control socket, using the async [qapi crate](https://docs.rs/crate/qapi/latest). QEMU's migration is the most battle-tested available, and [QEMU 11.0](https://www.qemu.org/2026/04/22/qemu-11-0-0/) (Apr 2026) improved MSHV and WHPX support. The cost: you rewrite the parts libvirt gives you (command-line generation, migration orchestration, cgroups, networking), and those are where most of libvirt's 15+ years of bug fixes live.

### Firecracker

Firecracker is a minimal Rust microVM built for serverless. It supports full snapshots, but they must be restored on an identical host configuration, network connectivity is not guaranteed after restore, and diff snapshots are still a developer preview ([snapshot docs](https://raw.githubusercontent.com/firecracker-microvm/firecracker/main/docs/snapshotting/snapshot-support.md)). There is no live migration, so it fails a core requirement. It also has no Windows guests, PCI passthrough or graphics.

### Writing your own VMM from rust-vmm crates

The rust-vmm crates (kvm-ioctls, mshv-ioctls, vm-memory, virtio-queue, vhost, linux-loader, vfio) are what Firecracker and Cloud Hypervisor are built from, and the project is merging into a monorepo ([FOSDEM 2026](https://archive.fosdem.org/2026/events/attachments/WEHLEY-rust-vmm_evolution_on_ecosystem_and_monorepo/slides/266719/rust-vmm_q4zaofh.pdf)). A toy VMM that boots a Linux kernel takes weeks. Device models, firmware, Windows guests and migration (dirty-page logging, device-state serialization, convergence) take years. Worth it only if the VMM itself is the product.

### OpenVMM

Microsoft's MIT-licensed Rust VMM is the only Rust project that already spans KVM, MSHV, WHP and Hypervisor.framework on Linux, Windows and macOS ([Microsoft, Aug 2026](https://techcommunity.microsoft.com/blog/WindowsOSPlatform/the-openvmm-project/4547237)). Development centres on its role as the OpenHCL paravisor, and live migration is not documented for standalone use. Worth watching, and worth reading as a reference for a cross-platform hypervisor abstraction.

## Cross-platform

Live migration is realistic only on Linux; on macOS and Windows plan for create, run, stop and save/restore, and treat each OS as a separate backend behind one Rust trait.

| Host | Hypervisor API | Ready-made engines | Rust options | Migration |
| --- | --- | --- | --- | --- |
| Linux | KVM (also MSHV under Hyper-V) | Cloud Hypervisor, QEMU, Firecracker | rust-vmm crates, Cloud Hypervisor API | Full live migration |
| macOS | Hypervisor.framework (low level) or Virtualization.framework (high level, Apple-only VMM) | QEMU with HVF; Virtualization.framework itself | [applevisor](https://docs.rs/crate/applevisor/latest) for Hypervisor.framework; Objective-C bindings for Virtualization.framework; libkrun | Save/restore of a paused VM since macOS 14 ([Apple docs](<https://developer.apple.com/tutorials/data/documentation/virtualization/vzvirtualmachine/savemachinestateto(url:completionhandler:).md>)); no live migration |
| Windows | WHP (WHPX) on the Hyper-V hypervisor, or Hyper-V itself via WMI/PowerShell | QEMU with WHPX; Hyper-V | [whpx crate](https://docs.rs/crate/whpx/0.1.0) (early); OpenVMM's WHP backend | Hyper-V has its own live migration between Windows hosts; none through WHPX |

Two routes to cross-platform:

1. **QEMU everywhere (recommended)**: one engine on all three OSes (KVM, HVF, WHPX) and one QMP client. VMs move between hosts as files with no hardware change, see Moving a shut-down VM between host OSes. Weakest on Windows host performance and polish.
2. **Native backend per OS**: Cloud Hypervisor on Linux, Virtualization.framework on macOS, Hyper-V on Windows. Best experience on each OS, but three integrations to maintain, and every cross-OS move needs disk conversion and guest driver changes.

Moving a running VM between different host OSes is not realistic with any of these.

## Design requirements

### Broad guest OS support

The product runs as many guest operating systems as possible: Linux distributions, Windows desktop and server (including Windows 11 with UEFI, Secure Boot and TPM), BSDs and others. Any engine or backend must boot unmodified guests with standard firmware and emulated or virtio devices.

**Decision:** Cloud Hypervisor was considered as a Linux backend and set aside. It supports only 64-bit Linux and Windows guests with virtio-only devices and no graphical console, which conflicts with broad guest support. QEMU stays the single engine on every host.

### Licence

**Decision (7 Dec 2026):** vmcraft is licensed **MIT OR Apache-2.0**, matching the ArtCraft Craft suite. The ArtCraft name and logos stay the ArtCraft team's trademarks, outside the code licence. Assets (icons, images) are original, CC0 or openly licensed and listed in `ATTRIBUTION.md`; fonts come from the suite's `craft-fonts` repo.

**What this rules out:** copying GPL, AGPL or LGPL code into vmcraft. VirtualBox's sources (GPL-3.0-only, some files also CDDL-1.0) are used only as a black-box and documentation reference, so all drivers and network code are written clean-room.

**Compatibility check:**

| Component | Licence | How vmcraft uses it | OK? |
| --- | --- | --- | --- |
| QEMU | GPLv2 ([QEMU licence](https://qemu.googlesource.com/qemu/+/1270a3f57c9221080f3205a15964814ff8359ca9/docs/about/license.rst)) | Separate process, driven over QMP and D-Bus; never linked or copied | Yes, as a separate program that vmcraft never bundles. craft-launcher installs it as its own dependency package (on Linux it can use the distribution's QEMU instead), unmodified, with its own licence and source offer, so vmcraft's MIT OR Apache-2.0 code stays separate. Confirm with the maintainers |
| [qemu-display](https://docs.rs/qemu-display) | MIT | Linked crate | Yes |
| egui, eframe, wgpu, tokio, serde, zbus | MIT OR Apache-2.0 (typical) | Linked | Yes; `cargo-deny` in `cargo xtask ci` blocks copyleft crates |
| windows-drivers-rs (`wdk` crates) | [MIT OR Apache-2.0](https://docs.rs/crate/wdk/0.4.1/source/src/lib.rs) | Windows driver work, later | Yes |
| virtio-win drivers, swtpm, edk2 firmware | BSD-style | Separate components | Yes |
| TAP-Windows, UsbDk | Open source / Apache-2.0 (from memory; confirm) | Separate drivers installed alongside, not linked | Probably; confirm TAP-Windows' licence before bundling |
| VirtualBox | GPL-3.0-only (some files OR CDDL-1.0) | Design reference only | No code reuse |
| Npcap | Proprietary for redistribution | Not used | Not shippable |

**Contributions:** inbound = outbound under MIT OR Apache-2.0, with credits in `contributors/people.toml` as the suite does. This is an engineering summary, not legal advice.

### Desktop app and GUI

**Decision (7 Dec 2026):** vmcraft's GUI is written in Rust with **egui**, as the other Craft apps are. Locally it runs as a native desktop app, which is the primary experience; the same UI crate also compiles to WebAssembly for browser access as a supported secondary mode. No web view and no handwritten JavaScript or TypeScript. In keeping with the Craft suite's approach of familiar reimplementations, the layout and workflows are **similar to VMware Workstation**, so Workstation users feel at home, while the icons, colours and artwork are vmcraft's own. vmcraft's extras sit on top of that familiar base. It should stay light and responsive, as [Dockhand](https://raw.githubusercontent.com/Finsys/dockhand/main/README.md) and Portainer are.

#### Layout similar to VMware Workstation

These follow Workstation's layout and workflow, drawn with vmcraft's own widgets:

- **Library sidebar:** a tree on the left with folders, VMs (with a power-state badge) and, later, remote hosts. It has a search box and supports drag to reorder.
- **Tabs:** a Home tab plus one tab per open VM, so several VMs are a click apart. A tab can be torn off into its own window.
- **VM summary page:** the first view of a VM tab. Power actions (Power on, Suspend, Shut down, Restart) sit at the top, a Devices list (memory, processors, disks, CD/DVD, network adapters, USB, display) sits on the left, and VM details (state, guest OS, configuration file, hardware version) plus a notes box sit on the right. Clicking a device opens Settings at that device.
- **Console view:** a running VM's tab switches to its embedded console, with a toolbar for full screen, send Ctrl+Alt+Del, snapshot and fit-to-window.
- **Menu bar and toolbar:** File, Edit, View, VM, Tabs and Help menus with the usual entries in the usual places, plus a toolbar of power and snapshot buttons. Every item is a command, so it also has a shortcut and appears in the CLI and MCP.
- **VM Settings dialog:** two tabs, Hardware (device list on the left, device settings on the right, with Add and Remove) and Options (general, power, shared folders, snapshots, guest tools, boot and UEFI, advanced).
- **New VM wizard:** a first page offering Typical or Custom, as Workstation does. vmcraft adds Regular or Isolated as a separate choice on that page, then the usual steps: install source, guest OS, name and location, disk, and a summary with a Customize hardware button.
- **Snapshot manager:** a tree of snapshots with Take, Restore, Delete and Clone.
- **Network editor:** a dialog listing virtual networks (private, NAT, host-only, bridged) with subnet, DHCP and port-forward settings, similar to Workstation's Virtual Network Editor but under vmcraft's own names.
- **Preferences:** app-wide settings for default VM folder, updates, hot keys, display and remote access.

**What stays vmcraft's own:** icons, logo, colour scheme, illustrations, fonts (from `craft-fonts`), product name and all wording. No Broadcom or VMware trademarks, names such as "VMnet", or copied assets appear anywhere. Workstation screenshots are used only as a reference while designing, never shipped. Layouts and workflows are generally safe to follow; trademarks and artwork are not.

**vmcraft's extras on top of the familiar base:**

- A **Network panel** on the summary page showing the running VM's IP addresses, MAC and network, with a **Connect now** button for SSH or RDP.
- **Isolation presets** in the wizard and Settings (CPU pinning, huge pages, cache and memory-bandwidth limits), each with an explanation of what it does and when to use it.
- **Move VM** to another host, including across host OSes, with cloud export later.
- A **Home tab dashboard** with live CPU, memory, disk and network graphs for all VMs, in the light, card-based style of Dockhand.
- **Browser access** through the web build, plus the REST API, CLI and MCP server.
- **Guest tools** offered automatically, and unattended installs.

#### Build approach: full UI shell first, features light up

Decision (8 Dec 2026): build the whole Workstation-style shell early, with every menu item, toolbar button and page present but greyed out and disabled. As each feature is coded, its controls become clickable. The shell doubles as a visible progress map and keeps the layout consistent from day one.

- **Driven by the command registry:** every control is bound to a command ID from the engine's command list ("everything is a command"). A control is enabled only when its command is registered and implemented, and when its usual conditions hold (for example Power on needs a stopped VM). Nobody toggles controls by hand, so the UI can't claim a feature that isn't there.
- **Clear disabled states:** an unimplemented item shows a "Not yet implemented" tooltip, which is distinct from the normal tooltip for an implemented item that just doesn't apply right now ("VM is already running"). The CLI and MCP list unimplemented commands the same way.
- **Shell scope:** the shell covers layout, menus, toolbars, tabs, the library tree and navigation between pages, plus placeholder pages. Detailed forms (Settings panes, wizard steps, the network editor) are built with their feature rather than up front, so screens don't drift away from what the backend really needs.
- **Release builds:** a hidden "preview" flag shows the greyed-out roadmap items in development builds. Release builds hide items not planned for that version, so v1.0 doesn't look half-finished; items planned for later can show a small "Coming in v1.x" note if wanted.
- **Tests:** a UI test walks every menu and toolbar item and checks that each is bound to a known command ID, which catches orphaned or misspelled bindings in `cargo xtask ci`.

**Structure (Craft suite layering):**

| Layer | Crates | Role |
| --- | --- | --- |
| L0 | `core` | VM spec, IDs, errors, units |
| L1 | `qmp`, `net`, `storage`, `isolation` | QEMU control, networks, disks, host tuning; safe wrapper crates only, no `unsafe` |
| L2 | `engine` | Every action as a command (id, label, shortcut, params, enabled, run, tests) |
| L3 | `agent`, `api` | Host agent: runs commands with privileges, exposes REST, WebSocket events, JSON control channel |
| L4 | `ui-egui`, `console`, `mcp` | egui UI (dashboard, settings, embedded console), console decoding, MCP server |
| L5 | `apps/vmcraft`, `apps/vmcraft-cli`, `apps/vmcraft-web` | Desktop app, CLI (including `vmcraft-cli mcp`), WASM web build served by the agent |

The UI is thin: panels read state and call commands through the API, so the desktop app, web build, CLI, tray and MCP clients all behave the same. Nothing below `ui-egui` depends on egui.

**Console:** embedded in the app window, not a separate viewer. The desktop app takes frames from QEMU's D-Bus display through the `qemu-display` crate and draws them as an egui texture on the GPU (wgpu), with input, clipboard and audio going back the same way. Zero-copy DMABUF import into wgpu is a later optimisation; the first version copies frames, which is fine at desktop resolutions. In the web build the console uses the WebRTC stream described below, decoded through browser APIs called from Rust (`web-sys`), with noVNC-style VNC over WebSocket as fallback.

**Polish with egui:** egui's default look is functional, so vmcraft uses the suite's theme tokens (`theme::Tokens`), the suite's fonts, and custom widgets for the library tree, dockable tabs, device lists, property panes and charts to reach the polish bar with a Workstation-like layout. Budget explicit design time for the summary page, Settings dialog and wizard.

#### Remote use through the web build

The WASM web build runs in a browser against a remote host with the same screens as the desktop app. VirtualBox's web front-ends feel clunky largely because every action is a slow page round trip and the console is an afterthought; vmcraft avoids both.

- **Responsiveness:** the web build loads once, updates from the WebSocket event stream (no polling or page reloads), and applies actions optimistically with rollback on error. Target: views update within 200 ms of a state change, on LAN and on a 50 ms WAN link.
- **Console in the browser:**
  - **Standard: WebRTC video console.** The host agent captures the VM display from QEMU's D-Bus display, encodes H.264 with VA-API, NVENC or Quick Sync (software fallback), and streams it over WebRTC with Opus audio; input and clipboard go over a data channel. A Proxmox community add-on doing this measured about 27 frames per second at 20 Mbit/s against noVNC's 7 at 120 Mbit/s on a 720p video test ([QSM Direct, Oct 2026](https://forum.proxmox.com/threads/webrtc-desktop-console-for-proxmox-ve-%E2%80%94-looking-for-feedback.187042/); the developer's own numbers).
  - **Fallback: VNC over WebSocket.** QEMU's VNC server proxied through the agent, decoded in Rust; works wherever HTTPS does. A QEMU patch series adds H.264 to VNC ([patch series](https://patchew.org/QEMU/20250418112953.1744442-1-dietmar@proxmox.com)); use it once merged.
- **Desktop features in the browser:** clipboard through the browser Clipboard API (requires HTTPS), drag-and-drop upload into the VM's drop folder, resize from the browser window, fullscreen and keyboard lock where the browser allows. USB passthrough stays a host-side action.
- **Desktop-only features** (tray, notifications, local file pickers, Connect now launching local apps) are hidden or adapted in the web build.
- **Authentication:** local accounts with optional TOTP, PAM login for host users, OIDC later. Roles: viewer, operator, admin. Secure HTTP-only session cookies; API tokens for scripts and MCP.
- **TLS:** on by default for any non-localhost listener; generated certificate with fingerprint shown, own certificate, or ACME. QEMU's VNC and D-Bus sockets are never exposed directly.
- **Exposure:** the agent listens on localhost by default; remote access is an explicit setting with a warning, bind address and optional IP allow-list.

#### Watch list for the egui choice

- **Desktop-app polish:** a Workstation-style layout needs a good tree view, tear-off tabs and native-feeling dialogs, which egui doesn't provide out of the box. Check community crates such as `egui_dock` for tabs, and prototype the library, summary page and Settings dialog early against the polish bar.
- **WASM console performance:** WebRTC and video decoding go through browser APIs from Rust; prototype the web console early to confirm latency and frame rate.
- **Accessibility:** egui's screen-reader support (AccessKit) is less complete than a web UI's; check what the suite does.
- **Encoding cost and firewalls:** WebRTC consoles need hardware encoding for many sessions and TURN over TLS for strict firewalls, with VNC as fallback.
- **Security exposure:** remote access controls the host; plan a security review before release.

### Distribution: AppImage

vmcraft ships on Linux as a single AppImage, as ShuttleSCP does. An AppImage runs as the user, so the privileged parts are installed once, with consent:

- **Dependencies through craft-launcher:** the launcher's palette already installs each Craft app's binaries, so picking vmcraft there also pulls its dependencies as separate packages: QEMU, OVMF (UEFI firmware), swtpm (software TPM) and the virtio-win driver ISO for Windows guests. Each keeps its own licence and source offer, which keeps GPL QEMU out of the vmcraft bundle. On Linux, vmcraft can use the distribution's QEMU instead when it is new enough. A standalone AppImage download offers to fetch the same packages on first run.
- **First run** shows "Install system components", the one step the launcher can't do silently because it needs root once. It uses `pkexec` (polkit) to install the host agent binary to `/opt/vmcraft`, a systemd service for it, a polkit policy, udev rules for USB passthrough, the network bridge helper, and kvm group membership for the user. The screen explains each item before asking for the password.
- **The host agent** does the privileged work: bridges and taps, nftables NAT, dnsmasq, cgroups, resctrl, huge pages, VFIO and USB device access. The GUI talks to it over a local socket and the REST API; the agent checks each request against polkit actions, so ordinary VM use needs no password and network or isolation changes can require admin.
- **Without system components**, vmcraft still runs VMs as the user with NAT networking (passt or slirp) and no isolation, and explains what installing the components adds.
- **Updates:** craft-launcher does all updates; vmcraft has no updater of its own (decision, 7 Dec 2026). A built-in updater using libappimageupdate was considered and dropped, because calling that C++ library from Rust needs `unsafe`. After an update, if the bundled agent is newer than the installed one, vmcraft asks once to update system components (`pkexec` again). The agent API is versioned so a newer GUI works with an older agent until then.
- **Uninstall:** "Remove system components" in settings, and `vmcraft --uninstall-system`.
- **Desktop integration:** the app offers to add its menu entry and icon on first run.
- **Later:** deb and rpm packages ship with v1.0, as the other Craft apps do, and releases publish SHA-256 checksums so craft-launcher can install and update vmcraft, with `SHA256SUMS` signed by the maintainers' Ed25519 release key (decided 8 Dec 2026), so vmcraft, and anyone with the published public key, can check a download came from the maintainers. Flatpak's sandbox makes the privileged agent harder, so a Flatpak would be client-only (desktop app talking to an agent installed another way).

### Polish

Polish is a release requirement, not a later pass. VMware's lead over QEMU-based tools comes mostly from the experience around the engine: a smooth display, 3D graphics, one guest tools installer, Windows guests that just work, fast boot and clear errors. v1.0 targets that experience on Linux hosts and measures it.

**Display stack.** Recommended: a custom Rust viewer on QEMU's [D-Bus display](https://qemu.readthedocs.io/en/master/interop/dbus-display.html) (`-display dbus`), using the [qemu-display](https://docs.rs/crate/qemu-display/latest/source/README.md) Rust crate. It gives zero-copy DMABUF scanout for virtio-gpu and virgl on Linux, keyboard, mouse and multitouch input, clipboard, audio, and resize requests through the UIInfo interface, plus Win32 shared-texture scanout interfaces for the later Windows host. The viewer is the product's own window, so fullscreen, scaling, multi-monitor, cursor handling and the toolbar all match the rest of the app.

| Option | Strengths | Weaknesses | Role |
| --- | --- | --- | --- |
| D-Bus display + own Rust viewer | Native look, zero-copy GL on Linux, clipboard and audio built in, Rust | Newer, fewer users than SPICE; macOS support to be proven | Primary viewer |
| SPICE (spice-gtk) | Mature: clipboard, file transfer, USB redirection, auto-resize via spice-vdagent | GTK look inside the app, C dependency, LGPL, Windows host builds have had problems | Dropped (7 Dec 2026): breaks the Craft rules (egui only, no `unsafe`, no LGPL code) |
| VNC, decoded in Rust | Works everywhere, simple | No GL acceleration, weak audio, clipboard only via `qemu-vdagent` | Fallback viewer, headless and remote access |

**Guest tools package.** One installer per guest OS, offered automatically after install and bundled into unattended installs:

- **Windows:** virtio-win drivers (storage, network, balloon, serial, virtio-gpu display), QEMU guest agent, spice-vdagent for clipboard and auto-resize, and a 3D driver where available. Signed, one click, updates itself.
- **Linux:** qemu-guest-agent, spice-vdagent, Mesa virgl and Venus drivers (usually already in the distribution), plus our small helper for drop-folder file transfer and time sync after resume.
- The app shows a "Guest tools: missing / outdated / installed" badge on each VM, with an install button that mounts the tools disk.

**3D graphics.** Linux guests get OpenGL through virgl and Vulkan through [Venus](https://docs.mesa3d.org/drivers/venus.html) on Linux hosts. Windows guests are the weak spot: virtio-gpu has no official Windows 3D driver, the virtio-win 3D driver pull request (OpenGL and Direct3D 10) is [effectively abandoned](https://www.github.com/virtio-win/kvm-guest-drivers-windows/pull/943), and the most promising option is [Triton](https://www.linuxcompatible.org/story/triton-v06-brings-vulkan-and-directx-11-to-qemu-windows-games/), an open-source WDDM driver from UTM's developer with DirectX 11 and Vulkan in v0.6 (Nov 2026), still early. v1.0 ships Windows guests with 2D acceleration and smooth desktop resizing, tracks Triton for an experimental 3D option, and says plainly in the UI that Windows 3D is limited.

**Boot-to-desktop time.** Measured from "Start" to a usable desktop: tuned defaults (virtio-blk or virtio-scsi with io\_uring, host CPU model baseline, huge pages where free), UEFI fast boot, no boot menu delay, and suspend-to-disk resume for "instant on".

**First-run experience.** The first launch checks host readiness (KVM access, group membership, disk space, IOMMU) and fixes what it can with one consent. Creating a first VM takes one screen: pick an OS from the catalog, accept defaults, done. Sensible defaults come from the OS profile (CPU, memory, disk, firmware, TPM).

**Error messages.** Every error says what happened, why, and what to do, in plain words, with the technical detail behind a "Details" toggle. QEMU and QMP errors are mapped to product messages (for example "/dev/kvm permission denied" becomes "This computer hasn't given vmcraft access to hardware virtualization. Fix it" with a button), and unmapped errors are logged and counted so they get mapped.

**Polish bar for v1.0 (measured on the same Linux host against VMware Workstation 25H2 with the same Windows 11 and Ubuntu guests):**

| Check | Target |
| --- | --- |
| Windows 11 unattended install, ISO to usable desktop with tools | No manual steps; within 120% of VMware's time |
| Cold boot to desktop, Windows 11 and Ubuntu | Within 110% of VMware |
| Window resize changes guest resolution | Under 1 second, both guests |
| Clipboard text and images, both directions | Works both guests |
| Drag a file into the VM | Works both guests |
| Mouse | No capture needed; no lag visible in a 60 fps cursor test |
| Desktop frame rate (2D, Windows 11, window dragging) | At least 90% of VMware |
| Linux guest 3D (glmark2 or vkmark) | Runs; score recorded, no target for v1.0 |
| Windows guest 3D | Not a v1.0 target; experimental only |
| Errors | Every error in the test pass has a mapped, plain message |
| First run on a fresh distribution | Ready to create a VM in under 5 minutes, including fixes |

### QEMU versions: VMs only move forward

Decided 18 Dec 2026. vmcraft supports QEMU 8.2 (Ubuntu 24.04's) and newer, and is tested with both the oldest and the newest: CI runs the real tests with Ubuntu's 8.2 and with the latest release built from source. Each VM is pinned to a QEMU machine version when it is made. A newer QEMU runs older machine versions with the same virtual hardware; an older QEMU can't run newer ones, and saved state (Suspend, snapshots with memory) loads only on the same QEMU or newer. Disk images are not affected. So vmcraft:

- greys out Power On, with the reason, for a VM whose machine version or saved state is newer than this computer's QEMU, and leaves a reverted snapshot shut down when its memory was saved by a newer QEMU;
- offers a **Compatibility** choice in the Custom wizard (and `machine-version` in `vm.create`): the oldest QEMU the VM will start on, this QEMU's newest by default;
- notes VMs whose machine version this QEMU marks deprecated (QEMU deprecates a machine version after about three years and drops it about three years later), pointing to Upgrade Machine Version;
- checks the machine version when a VM moves in (M7.4) with the same message.

Features that need a newer QEMU turn on only where it is found, with the reason shown otherwise (clipboard state kept by Suspend from machine version 10.1; virtqueue mapping across I/O threads from QEMU 9.0).

### Storage: SSD reporting, TRIM and zero detection

Each virtual disk tells the guest it is a solid-state drive when the host storage behind it is an SSD, automatically, with a user override. This is what VirtualBox's "Solid-state drive" checkbox does by hand and what VMware does automatically ([VMware docs](https://docs.vmware.com/en/VMware-Fusion/12/com.vmware.fusion.using.doc/GUID-3FBBB031-D8BA-4D02-99C2-282F806F47E8.html)). The speed-up comes from the guest: it stops scheduled defragmentation, uses an SSD-suited I/O scheduler and read-ahead, and sends TRIM. The host disk itself does not get faster.

**How it is done with QEMU:**

- **SCSI and IDE/SATA disks:** set `rotation_rate=1` on `scsi-hd` or `ide-hd`, which QEMU reports to the guest as a non-rotating medium ([QEMU patch](https://lore.kernel.org/all/20171004114008.14849-3-berrange@redhat.com/T/)).
- **NVMe disks:** guests treat NVMe as solid-state by nature; nothing to set.
- **virtio-blk:** has no way to report rotation, and Linux guests on SSD-backed virtio-blk have been seen reporting the disk as rotational ([QEMU and Red Hat developers, 2020](https://lore.kernel.org/virtualization/20200723104056.GN3888@redhat.com/t/)). So the default disk bus is virtio-scsi (`scsi-hd`, which also has mature discard support); virtio-blk stays available for maximum throughput, with the SSD flag shown as "not supported on this bus".
- **TRIM / discard:** `discard=unmap` on the drive so guest TRIM frees space in the qcow2 file and reaches the host SSD.
- **Zero detection:** `detect-zeroes=unmap` (with discard on) so blocks the guest writes as zeros become holes instead of using space.

**Host detection:** resolve the VM disk file to the physical device under it, through LVM, RAID and encryption layers: `/sys/block/<dev>/queue/rotational` on Linux, `Get-PhysicalDisk` media type on Windows, `diskutil info` ("Solid State") on macOS. Network storage or unknown results default to "not SSD".

**User override in storage settings:** a "Report as SSD to the guest" toggle with three states (Automatic, On, Off), and one line of explanation: "Tells the guest OS this disk is solid-state so it skips defragmentation and uses TRIM. Turn off only if the disk really sits on a spinning hard drive." A separate "Free unused space (TRIM)" toggle, on by default. The setting is stored in the VM spec, and re-checked when a VM moves to a host where the disk lands on different storage, so the guest sees a stable value unless the user agrees to change it.

### Networking modes

Each VM network adapter attaches to one of four named network modes, as in VirtualBox. Linux supports all four fully; macOS covers them through Apple's vmnet framework; Windows covers NAT and host-only well, and bridged and private networks with extra setup.

| Mode | What the user sees | Linux host | Windows host (WHPX) | macOS host (HVF) |
| --- | --- | --- | --- | --- |
| NAT | "VM can reach the internet and your network, but nothing can reach the VM unless you forward a port." | Per-VM: [passt](https://patchew.org/QEMU/20250714053423.10415-1-jasowang@redhat.com/20250714053423.10415-13-jasowang@redhat.com) (`-netdev passt`, unprivileged, Linux-only) or slirp (`-netdev user`). Shared NAT network: a bridge with dnsmasq for DHCP and an nftables masquerade rule | slirp (`-netdev user`) with `hostfwd` port forwards; no ICMP ping | `vmnet-shared` (NAT plus DHCP, VMs on it see each other), or slirp |
| Bridged | "VM appears on your network like another computer, with its own address from your router." | Linux bridge containing the physical NIC, one tap per VM; or macvtap. Wi-Fi usually can't be bridged at layer 2 | TAP-Windows adapter (from OpenVPN, not shipped with QEMU) joined to the physical NIC with Windows Network Bridge. Works on wired NICs, unreliable on Wi-Fi; needs admin rights. QEMU can't attach to a Hyper-V virtual switch | `vmnet-bridged,ifname=en0` |
| Host-only | "VM can talk to this computer and other host-only VMs, but not the internet." | Bridge with no physical NIC, host IP on the bridge, dnsmasq for DHCP | TAP-Windows adapter with a static host IP; DHCP must be supplied by the product | `vmnet-host` |
| Private (internal) | "VMs on the same private network can talk only to each other; this computer and the internet can't see them." | Bridge with no host IP and no uplink | Connect QEMU processes directly with `-netdev stream` or `socket` (no host adapter); the product runs DHCP itself or leaves addressing static | `vmnet-host,isolated=on,net-uuid=…` (macOS 11+), or `-netdev stream` |

Per-OS gaps the interface must state:

- **Windows** needs the TAP-Windows driver installed (admin, one-time) for bridged and host-only in phase 1; the setup wizard offers to install it. Without it only NAT and private are available. Phase 2 replaces this with the product's own drivers, as described below.
- **macOS** vmnet modes need elevated privileges (QEMU errors mention "not enough privileges" without them) or an Apple-granted entitlement, so the product needs a privileged helper. The `isolated` and `net-uuid` options need macOS 11 or later ([QEMU vmnet patches](https://lore.kernel.org/all/20220518031214.93760-9-jasowang@redhat.com/T/)).
- **NAT through slirp** has no ICMP and lower throughput; the interface says ping may not work.
- **Private networks span one host only** at first. Connecting private networks across hosts (VXLAN or WireGuard overlays) belongs with live migration on the roadmap.

**How the interface explains it.** The adapter settings show each mode with its one-line description from the table and a small diagram of who can reach whom (VM, other VMs, this computer, your network, internet). Unavailable modes are greyed out with the reason and a setup button where one exists.

**Networks as named objects.** Users create named networks (for example "lab-private" or "office-bridge") with a mode, subnet, DHCP on or off, and port forwards. The VM spec stores the network name, NIC model and MAC address, never host-specific details such as bridge or adapter names. Each host maps network names to its own implementation.

**When a VM moves.** The move checks that the target host has a network with the same name and mode. If not, the user can create it on the target from the source definition (subnet, DHCP, forwards copied), map the adapter to a different network, or disconnect the adapter. The MAC address always travels with the VM so the guest keeps its network configuration; the user is warned that a bridged VM will get a new address if the target is on a different physical network.

### Windows networking: the VirtualBox approach in two phases

The target on Windows is VirtualBox's design: the product's own kernel drivers give bridged networking (including over Wi-Fi) and host-only adapters, while NAT stays in user space. Phase 1 ships on existing signed drivers as a stepping stone; phase 2 replaces them with custom drivers.

**How VirtualBox does it** ([VirtualBox networking docs](https://docs.oracle.com/en/virtualization/virtualbox/7.0/user/networkingdetails.html)):

- **Bridged:** a "net filter driver" (an NDIS lightweight filter on modern Windows) sits on the physical adapter and injects and intercepts the VM's frames. On Wi-Fi, which usually can't run in promiscuous mode, it rewrites the source MAC of outgoing frames to the host's MAC and maps incoming frames back to the right VM by IP, learning VM addresses from ARP and DHCP.
- **Host-only:** a virtual network adapter (an NDIS miniport) appears next to the host's real adapters.
- **NAT:** a user-space NAT engine per VM, with built-in DHCP and port forwarding.
- **Internal:** an Ethernet switch in VirtualBox's support driver wires together VMs that use the same network name.

|  | Phase 1: existing drivers | Phase 2: custom drivers |
| --- | --- | --- |
| NAT | slirp in QEMU (`-netdev user`), later the product's own user-space NAT | Same, user space |
| Private | User-space switch process connecting QEMU instances over sockets | Same; optionally moved into the driver for speed |
| Host-only | TAP-Windows adapter with a static host IP; product runs DHCP | Own NDIS miniport adapter created per host-only network |
| Bridged | TAP-Windows plus Windows Network Bridge; wired only. Npcap can also inject frames, but the free edition can't be bundled (OEM redistribution starts at $39,980, [Npcap](https://npcap.com/oem/redist)), so users would install it themselves | Own NDIS lightweight filter on the physical adapter, with Wi-Fi MAC rewriting |
| Install | Third-party driver installed by the user or setup wizard | Product installer adds its own signed drivers |

**How QEMU talks to the drivers.** Recommended: a Rust user-space network service (one per host) that owns the virtual switch, NAT and DHCP. Each QEMU process connects to it with the built-in `-netdev stream` or `-netdev dgram` socket backends, so QEMU needs no changes. The service exchanges frames with the drivers through device I/O control calls and shared-memory rings. A later optimisation is a custom QEMU netdev backend that talks to the driver directly; that code lives in QEMU and so must be GPL-2.0, while the drivers and service stay under the product's licence as separate programs.

**What phase 2 needs:**

- **Signing:** an EV code-signing certificate to use Microsoft Partner Center. [Attestation signing](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/driver-signing-offerings) is enough for Windows 10 and 11 clients, but Windows Server 2016 and later only load HLK-tested (WHQL) signed drivers, so server hosts need the Windows Hardware Lab Kit test pass.
- **Tooling:** the Windows Driver Kit, NDIS 6.x filter and miniport models, Microsoft's [NDIS filter sample](https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/ndis-60-filter-driver) as a starting point, and a test machine with kernel debugging.
- **Rust option:** [windows-drivers-rs](https://techcommunity.microsoft.com/blog/WindowsDriverDev/towards-rust-in-windows-drivers/4449718) builds WDM, KMDF and UMDF drivers but still needs a lot of unsafe Rust, has safe WDF abstractions still in design, and doesn't mention NDIS. An NDIS driver in Rust means writing your own bindings over the raw NDIS API. Writing the drivers in C and the service in Rust is the lower-risk choice; Rust drivers are worth a spike first.
- **Licensing:** VirtualBox is GPL ([GPLv3 since 7.0](https://reviews-dev.freebsd.org/R11:cb332df6030b77100b2a380016bc719533fd5ef0)). vmcraft is MIT OR Apache-2.0 and follows the Craft suite's clean-room rule, so VirtualBox's driver code is a design reference only; the drivers are written from Microsoft's documentation and samples. The suite also forbids `unsafe` Rust, which kernel drivers can't avoid, so the drivers live in a separate repository (C, or Rust with windows-drivers-rs) under the same MIT OR Apache-2.0 licence, pending the maintainers' agreement.

**Effort and risks (estimate for one developer new to NDIS):**

- Host-only miniport: 2 to 3 months. Bridged filter for wired adapters: 3 to 4 months. Wi-Fi MAC rewriting (ARP, DHCP, IPv6 neighbour discovery): another 2 to 3 months. Signing setup: weeks for attestation, longer for an HLK pass. Total roughly 8 to 12 months alongside other work, written clean-room.
- Kernel bugs crash the host (blue screens), so testing needs a dedicated machine and careful release staging.
- Interference with VPN clients, antivirus and other NDIS filters on users' machines is the most common real-world problem.
- Wi-Fi bridging is inherently partial: protocols that rely on the VM's own MAC address can break, the same limitation VirtualBox has.
- Drivers must stay compatible with Windows memory integrity (HVCI) and future Windows releases.

### Show a running VM's network details without opening it

Every running VM, including headless ones, shows its network details everywhere the VM is listed, with no console needed: per adapter, the network name and mode, MAC address, IPv4 and IPv6 addresses, where each address came from, and a ready-to-copy connect command (`ssh user@10.0.2.15`, or an RDP shortcut for Windows guests). Port-forwarded NAT VMs show the host-side form instead, for example `ssh -p 2222 user@localhost`.

The host agent finds addresses from several sources and uses the best one available:

| Source | Works for | How | Limits |
| --- | --- | --- | --- |
| Own DHCP service | NAT, host-only, private (all hosts once our network service runs DHCP) | Lease table keyed by the VM's MAC | Misses static IPs set inside the guest; IPv6 only if the service also does DHCPv6 or router advertisements |
| QEMU guest agent | Every mode, including bridged; Linux and Windows guests | [`guest-network-get-interfaces`](https://manpages.ubuntu.com/manpages/questing/man7/qemu-ga-ref.7.html) returns each interface's name, MAC, IPv4 and IPv6 addresses with prefix, and traffic counters | Needs the agent installed in the guest (product templates include it; Windows via the virtio-win package) and a virtio-serial channel the product adds to every VM |
| DHCP snooping | Bridged | The network service watches DHCP replies to the VM's MAC on the path it already handles (bridge on Linux, our filter driver on Windows phase 2) | Misses static and IPv6 SLAAC addresses |
| Neighbour table | Bridged, fallback for all | Match the VM's MAC in the host's ARP / IPv6 neighbour table (`ip neigh` on Linux, `Get-NetNeighbor` on Windows, `arp -an` and `ndp -an` on macOS) | Only shows an address after the VM has talked to the host; on Wi-Fi bridging the MAC is rewritten, so the driver's own IP-to-VM map is used instead |
| macOS vmnet | vmnet-shared and vmnet-host | Apple's own DHCP server writes leases to `/var/db/dhcpd_leases` (root-only, so read by the privileged helper); Apple engineers otherwise recommend a guest channel or the ARP table, since there is no API ([Apple forum](https://developer.apple.com/forums/thread/741702)) | MAC strings in the file need normalising before matching |

**IPv6.** The guest agent reports all IPv6 addresses. Without it, the neighbour table finds them after traffic flows. Link-local (`fe80::`) addresses are hidden by default, and global and unique-local ones are shown under the IPv4 address.

**Fallbacks without a guest agent.** The VM shows "Address from DHCP lease" or "Address seen on network" with the source labelled, or "Waiting for address" with a hint: install the guest agent, or let the VM generate some traffic. The product never guesses silently.

**Where it appears:**

- **GUI:** an address line on each VM card in the list, with copy buttons and a details panel per adapter.
- **CLI:** `vmcraft ls` shows the primary IP column; `vmcraft ip <vm>` prints addresses (`--json` for scripts), and `vmcraft ssh <vm>` connects directly.
- **Tray / menu bar:** each running VM with its IP, click to copy the address or connect command. A desktop notification when a headless VM first gets an address is optional.

**Per-host-OS differences:** Linux has every source. macOS adds the vmnet lease file and needs the privileged helper to read it. Windows relies on our own DHCP service and the guest agent in phase 1, since TAP-Windows bridging gives no DHCP visibility; phase 2's filter driver adds DHCP snooping and the Wi-Fi IP-to-VM map.

#### Connect now button

Each running VM has a **Connect now** button (GUI card, tray menu, and `vmcraft connect <vm>` on the CLI) that opens an SSH session or an RDP connection in the host's native client.

**Choosing SSH or RDP:**

1. A per-VM user override wins ("Always SSH", "Always RDP", custom port or username).
2. Otherwise the guest OS from the VM spec or guest agent decides: Windows guests default to RDP, everything else to SSH.
3. The host agent checks the port is open (TCP 22 or 3389) before launching. If the default is closed but the other is open, it uses that; if both are open, a small split button offers both.

**Launching the native client:**

| Host | SSH | RDP |
| --- | --- | --- |
| Windows | Windows Terminal (`wt ssh …`), falling back to the built-in OpenSSH client in a console window | `mstsc /v:host:port`, or a generated `.rdp` file |
| macOS | Terminal or the user's chosen terminal (iTerm2 and others), running `ssh` | Generated `.rdp` file opened with Microsoft's [Windows App](https://apps.apple.com/app/1295203466) (formerly Microsoft Remote Desktop); prompt to install it if missing |
| Linux | The desktop's default terminal (via `x-terminal-emulator` or the desktop's setting), running `ssh` | Remmina if installed, else FreeRDP (`xfreerdp` / `sdl-freerdp`); offer to install |

The terminal or RDP client is a user setting, so power users can pick their own.

**Credentials and keys:**

- **SSH, Linux and BSD guests:** the product creates (or reuses) a per-user key pair and injects the public key at VM creation through cloud-init (`ssh_authorized_keys`). Connect now uses that key, so no password is needed. For VMs without cloud-init, an "Add my key" action pushes it through the guest agent, or the user enters a password once.
- **RDP, Windows guests:** credentials come from the Windows unattended setup the product ran at creation, or the user enters them once. Passwords are stored in the host OS keychain (Windows Credential Manager, macOS Keychain, Linux Secret Service), never in the VM spec. RDP must be enabled in the guest; the Windows template enables it and its firewall rule.
- **Host keys:** the first connection records the VM's SSH host key; a changed key after a rebuild shows a clear warning instead of a raw SSH error.

**NAT VMs:** the host can't reach a NAT VM's private address directly. When Connect now is used on a NAT VM, the product creates a port forward on a free host port (for example host 52022 to guest 22, or host 53389 to guest 3389), stores it with the VM, and connects to `localhost:<port>`. Forwards bind to localhost only unless the user opts in to exposing them. Private networks have no host path, so the button is replaced by an explanation and a suggestion to add a NAT or host-only adapter.

**Button states:**

| State | Button |
| --- | --- |
| VM stopped | Hidden; "Start and connect" offered instead |
| Running, no address yet | Disabled with a spinner and "Waiting for address" plus the hint from the network-details rules |
| Address known, port not open yet (guest still booting) | Disabled, "Waiting for SSH" or "Waiting for RDP"; retries every few seconds and enables itself |
| Ready | Enabled, labelled "SSH" or "Remote desktop" |
| Private network only | Replaced by an explanation, as above |

### Performance: matching VMware's speed

Guest speed on a Linux host is set by how vmcraft configures QEMU and KVM, not by how fast vmcraft's own Rust code runs. KVM is as capable a hypervisor as VMware's; QEMU-based tools fall behind mainly because their defaults are conservative. vmcraft closes the gap by shipping tuned defaults in every OS profile and checking them against VMware on every release.

vmcraft's own code matters for three things only: time from clicking Start to QEMU running, UI and console latency, and the frame path from QEMU's D-Bus display into the egui window. Those get their own budgets below.

| Area | vmcraft default | What it gains |
| --- | --- | --- |
| CPU model | Host CPU model (`-cpu host`) for VMs that stay on one host; a named baseline only for VMs marked as movable. Guest topology (sockets, cores, threads) matches the host | Guest uses every instruction the host has (AVX-512, AES and so on) |
| Windows enlightenments | All [recommended Hyper-V enlightenments](https://qemu.readthedocs.io/en/master/system/i386/hyperv.html): `hv-relaxed`, `hv-vapic`, `hv-spinlocks`, `hv-vpindex`, `hv-runtime`, `hv-time`, `hv-synic`, `hv-stimer`, `hv-frequencies`, `hv-tlbflush`, `hv-ipi`, plus `hv-evmcs` on Intel. Never `hv-passthrough` (development only, blocks migration) | The largest single win for Windows guests: faster timers, fewer cross-CPU interrupts, low idle CPU use, faster WSL2 and Hyper-V inside the guest |
| Disk | virtio-scsi (or virtio-blk), the host cache (`cache=none` was measured slower on 18 Dec 2026, PERF.2), `aio=io_uring`, one I/O thread per disk; fast NVMe disks spread their queues across several I/O threads ([virtqueue mapping](https://developers.redhat.com/articles/2024/07/09/scaling-virtio-blk-disk-io-iothread-virtqueue-mapping)); qcow2 with metadata preallocation, a larger L2 cache, `discard=unmap` and zero detection | Disk I/O stops sharing QEMU's main thread and scales with queue depth |
| Network | virtio-net with vhost-net in the kernel (multiqueue was measured with no clear gain and waits for the speed-check harness, PERF.3) | Packets skip QEMU's user space on bridged, host-only and shared NAT networks; new VMs join a shared NAT network by default where it works (28 Dec 2026, PERF.7) |
| Memory | Transparent huge pages on by default (QEMU asks for them; the host's setting decides); reserved huge pages in Isolated VMs; balloon free-page reporting returns unused guest memory to the host (measured: 3 GiB freed in a guest came back to the host within 45 s, PERF.4) | Fewer memory-translation misses; more VMs fit on one host |
| Display | D-Bus display with zero-copy DMABUF into wgpu; virtio-gpu with blob resources for Linux guests | No frame copies between QEMU and the window |
| Guest tools | Latest signed virtio-win drivers and guest agent installed during unattended setup | Windows never falls back to slow emulated devices |

**Where VMware keeps its lead.** Windows guest 3D: VMware ships its own DirectX 11 guest driver, and QEMU has no mature equivalent. That gap closes only with GPU passthrough, a future Triton driver, or GPU-PV on Windows hosts (next section).

**Speed checks added to the v1.0 bar** (same host, same guests, against VMware Workstation):

| Check | Target |
| --- | --- |
| CPU, multi-core benchmark (for example Cinebench or Geekbench), Windows 11 and Ubuntu | At least 97% of VMware |
| Disk, `fio` 4K random read and write at queue depth 32, and sequential 1 MB | At least 95% of VMware |
| Network, `iperf3` guest to host and guest to LAN | At least 95% of VMware |
| Idle Windows 11 guest | Host CPU use no higher than VMware's |
| Start clicked to QEMU process running | Under 300 ms |
| Console input to frame on screen | No worse than VMware in a 60 fps test |

A nightly performance rig runs these checks. A drop of more than 3% never fails the build. Instead it opens a tracked performance issue with the before and after numbers and the changes in between (vmcraft, QEMU, kernel, guest drivers), so the cause can be found and fixed in vmcraft's defaults, upstream, or with a documented workaround.

### Windows-host GPU-PV (option for v1.1 and later)

On a Windows host, GPU paravirtualization (GPU-PV) can give Windows guests DirectX 9 to 12, OpenGL, Vulkan, CUDA and hardware video encoding on the host's single GPU. It is the WSL2 mechanism, not passthrough: the host GPU is shared, and no second GPU or IOMMU setup is needed. It works only inside a VM run by the Windows Host Compute System (HCS), so QEMU with WHPX cannot use it, and there is no Linux-host equivalent.

[App Sandbox](https://github.com/jamesstringer90/appsandbox) (MIT licence) is a working open-source example. It runs on Windows 11 Home with only the Virtual Machine Platform feature turned on:

- Build the VM from a JSON document passed to `computecore.dll`, without QEMU or Hyper-V Manager.
- After the VM starts, attach the GPU with `HcsModifyComputeSystem` on `VirtualMachine/ComputeTopology/Gpu` (one chosen adapter, or the default).
- Copy the host's GPU driver folder from the DriverStore into the guest's `HostDriverStore` over a Plan9 share, so guest and host drivers match.
- Create a self-signed certificate with the VMMS identifier so the guest's integration services work without the Hyper-V management service.
- Show the screen through a custom indirect display driver (IddCx) in the guest, which hands frames to the host as shared D3D12 textures.

**Fit with vmcraft.** GPU-PV would be a second engine on Windows hosts, beside QEMU, for an optional “GPU VM” type. That conflicts with three decisions: QEMU everywhere, VMs that move between hosts unchanged (a GPU-PV VM uses Hyper-V devices, not virtio), and no `unsafe` (calling HCS from Rust needs it, so it belongs in a separate crate, like the Windows drivers). Recommended: not in v1.0; evaluate for v1.1 as a Windows-only GPU VM type that cannot be moved to other hosts.

**Licence.** App Sandbox's own code is MIT, compatible with MIT OR Apache-2.0, so porting it is allowed if its copyright notice goes into `ATTRIBUTION.md`. It is written in C, so in practice it is a reference for a Rust rewrite. Its Linux guest GPU driver (`asb-dxgkrnl`) and its QEMU fork are GPL-2.0 and must not be copied.

On Mac hosts, App Sandbox runs Windows on Arm guests under QEMU with its own Direct3D 12 guest driver, which sends GPU work over shared memory (ivshmem) to a Metal process on the host. That is the closest match to vmcraft's QEMU design and worth watching for v1.2, but it targets Metal only and is a very large piece of work.

### Optional advanced isolation

The product offers opt-in isolation features that cut noisy-neighbour effects on x86 hosts. Mainframes (IBM Z with PR/SM and z/VM) get strong separation from firmware and hardware by default; on x86 the hypervisor gives memory and CPU-state isolation, but shared cores, caches, memory bandwidth and I/O must be partitioned by configuration. Every feature below is off by default, and the interface explains each one in plain terms: what it does, what it costs, what the host needs, and whether this host supports it, with a check before it is turned on.

| Feature | What it does for the user | Host needs | With QEMU directly (recommended path) | With libvirt |
| --- | --- | --- | --- | --- |
| Dedicated CPUs (vCPU pinning) | Gives the VM its own physical cores so other VMs can't steal CPU time | Spare cores; ideally reserved from the host scheduler (`isolcpus` or a cgroup cpuset); avoid splitting SMT siblings between VMs | QEMU has no pinning option: read vCPU thread IDs over QMP (`query-cpus-fast`) and set affinity or a cpuset from the host agent | `<cputune>` with `vcpupin`, `emulatorpin`, `iothreadpin` ([docs](https://libvirt.org/formatdomain.html)) |
| NUMA locality | Keeps the VM's memory on the same socket as its CPUs, avoiding slower remote memory | A multi-socket or multi-node host | `-object memory-backend-*,host-nodes=…,policy=bind` plus `-numa` for the guest topology | `<numatune>` and guest `<numa>` cells |
| Huge pages | Fewer memory-translation misses, memory reserved up front | Huge pages reserved at boot or runtime | `memory-backend-file` on hugetlbfs, or `memory-backend-memfd,hugetlb=on` | `<memoryBacking><hugepages/>` |
| Cache and memory-bandwidth limits (Intel RDT, AMD QoS) | Stops one VM from flushing everyone's shared L3 cache or saturating memory bandwidth | CPU support (CAT, MBA flags), Linux `CONFIG_X86_CPU_RESCTRL`, `/sys/fs/resctrl` mounted ([kernel docs](https://kernel.org/doc/html/latest/filesystems/resctrl.html)) | QEMU has no option: the host agent creates a resctrl group and adds the VM's threads | `<cachetune>` and `<memorytune>` under `<cputune>` |
| CPU limits and weights | Caps or weights CPU use for VMs that share cores | cgroup v2 | Host agent writes `cpu.max` and `cpu.weight` for the VM's cgroup (for example via a systemd scope) | `<cputune>` `shares`, `period`, `quota` |
| Disk I/O limits | Caps IOPS and bandwidth so one VM can't starve shared storage | cgroup v2 `io` controller, or QEMU throttling | `-drive`/`-blockdev` throttle groups (`throttling.iops-total`, `throttling.bps-total`), or cgroup `io.max` | `<blkiotune>` and per-disk `<iotune>` |
| Dedicated network and devices (SR-IOV) | Gives the VM its own virtual function of a NIC, bypassing the shared host network stack | SR-IOV capable NIC, IOMMU on (`intel_iommu=on` or AMD equivalent), VFIO driver | `-device vfio-pci,host=<VF address>` | `<interface type='hostdev'>` or a network with `forward mode='hostdev'` pools |

Constraints the interface must state:

- These features are Linux and x86-host focused. On Windows (WHPX) and macOS (HVF) hosts the product offers only basic CPU and memory sizing, and says so.
- A VM using pinning, NUMA binding, huge pages or SR-IOV can only move to a host that can satisfy the same settings. The move command checks the target first and offers to drop the advanced settings if it can't.
- SR-IOV devices usually block live migration; Cloud Hypervisor added migratable VFIO devices in [v54](https://phoronix.com/news/Cloud-Hypervisor-54). Shut-down moves just need a matching VF on the target.
- **Suspend with passed-through devices.** Suspending a VM saves its memory and device state to disk, and QEMU can do that for a VFIO device only when the device's host driver supports VFIO migration. Many don't: for example, an ArtCraft community member reported that Intel Alder Lake iGPU virtual functions have no such driver. vmcraft checks this before it offers Suspend and says up front when a VM can't be suspended: the Suspend action is turned off with the reason shown ("Can't be suspended: [device] can't save its state"), instead of failing at suspend time. The same applies to snapshots that include memory; disk-only snapshots, shut down and restart still work. (Decision, 7 Dec 2026.)
- Because the recommended path uses QEMU directly, the host agent implements pinning, resctrl and cgroups itself, which libvirt would otherwise do. Plan this as its own milestone after basic create, run, stop and move.

### Regular or isolated VM at creation

The create wizard starts with one choice: **Regular VM** (default) or **Isolated VM**. Isolated is a preset over the features above, not a separate VM type, so every setting stays visible and adjustable.

| Setting | Regular VM | Isolated VM preset |
| --- | --- | --- |
| CPUs | Shared, scheduled by the host | Dedicated cores, whole SMT pairs, emulator threads on a separate core |
| Memory placement | Any NUMA node | Bound to the NUMA node of its cores |
| Huge pages | Off | On, if enough are free |
| Cache and memory bandwidth (RDT / AMD QoS) | Shared | Own cache slice and bandwidth cap, sized in proportion to its cores |
| CPU limits | Weight only | Not needed (cores are dedicated) |
| Disk I/O | Default weight | IOPS and bandwidth guarantee via throttling or cgroup `io.max` |
| Network | Virtio on the host bridge | Virtio by default; SR-IOV offered as an extra if the host has free VFs |

The wizard explains the trade-offs before the user confirms, in plain terms:

- Reserved cores, memory and cache are taken from the host even when the VM is idle, so fewer VMs fit. The wizard shows what is left, for example "4 of 16 cores remain for other VMs".
- The VM can only move to hosts that can provide the same isolation. The wizard shows how many known hosts qualify.
- SR-IOV blocks live migration and ties the VM to hosts with a matching NIC.
- Benefit: steadier performance when other VMs are busy, but not mainframe-level separation, since some hardware (memory controller, PCIe bus) remains shared.

**When the host can't support isolation.** The host agent reports which features it supports (pinning always on Linux; NUMA only on multi-node hosts; resctrl only with CPU support and the filesystem mounted; SR-IOV only with IOMMU and a capable NIC). The wizard then:

- shows unsupported features greyed out with the reason and, where possible, the setup step (for example "enable IOMMU in firmware and add intel\_iommu=on");
- creates the VM with the features the host does support, labelled "Partially isolated", only after the user confirms;
- on Windows and macOS hosts, hides the Isolated option and explains that it needs a Linux host.

**Converting later.** A VM can switch between Regular and Isolated, or change individual settings, while it is shut down. Changes apply at the next boot. Switching to Isolated checks host capacity first and refuses with a reason if there are not enough free cores or huge pages. Switching back to Regular releases the reserved resources and keeps the previous isolated settings saved, so switching again restores them. CPU pinning and cgroup limits could later be adjusted on a running VM, but the first version only changes settings while the VM is shut down, to keep the rules simple.

**Moving an isolated VM.** Before a move, the target host is checked against the VM's isolation settings. If it falls short, the user can cancel, or move it as Regular and keep the isolated settings saved for later.

## Recommended path and first steps

Build a Rust control plane that launches QEMU on each host and drives it over QMP, with your own portable VM definition as the source of truth.

1. Define the VM bundle: a qcow2 disk, the UEFI variables file, swtpm state, and a small spec (architecture, baseline CPU model, pinned q35 machine version, memory, virtio devices, MAC). This bundle is what moves between hosts.
2. On one x86-64 Linux host, write a Rust host agent that turns the spec into a QEMU command line, starts it with KVM, and uses the [qapi crate](https://docs.rs/crate/qapi/latest) for status, graceful shutdown (`system_powerdown`) and stop.
3. Boot a Linux guest and a Windows 11 guest (with virtio-win drivers and swtpm) from bundles. Confirm they shut down and restart cleanly.
4. Early risk check on Windows: install QEMU on an x86-64 Windows 11 host with WHPX, find or build swtpm there, and boot the same Windows 11 bundle copied from Linux. If the TPM part fails, decide between dropping TPM for Windows 11 guests or using Hyper-V on Windows hosts.
5. Add the move command: shut down, verify, copy the bundle (with a checksum), register on the target, boot.
6. Add macOS (HVF) for same-architecture guests only, and decide whether Linux hosts later get live migration through QEMU's own migration.
7. Windows networking phase 1: user-space network service with NAT, DHCP and private networks over `-netdev stream`; host-only and wired bridged through TAP-Windows.
8. Windows networking phase 2 (after phase 1 ships): get an EV certificate and Partner Center account, spike an NDIS miniport in Rust vs C, then build the host-only miniport, the bridged lightweight filter and Wi-Fi MAC rewriting, each behind a setting so phase 1 stays as a fallback.

If you later narrow to Linux-only hosts, switching the Linux backend to libvirt is still an option, because the bundle format stays yours.

## Feature comparison with existing products

The current design leads on cross-OS moves, isolation presets, VirtualBox-style networking on QEMU and "show IP / connect now". It lacks everyday desktop features the others all have: snapshots, clones, shared folders, clipboard, USB passthrough and unattended installs. Those are the first additions recommended below.

Yes = built in; Partial = limited or needs manual setup; No = not offered. Current releases checked: [VMware 25H2](https://blogs.vmware.com/cloud-foundation/2025/10/14/vmware-workstation-fusion-25h2-embracing-calendar-versioning-and-new-features/) (free for personal use; commercial use is limited to three devices, with a licence from VMware sales beyond that, per VMware's website as of December 2026. Broadcom's own FAQ still says free for all use, so the terms are in flux, [FAQ](https://www.vmware.com/docs/desktop-hypervisor-faqs)), [VirtualBox 7.2](https://docs.oracle.com/en/virtualization/virtualbox/7.2/relnotes/relnotes-rn-features.html), [UTM 5.0](https://alternativeto.net/news/2026/10/virtualization-tool-utm-5-0-brings-directx-graphics-support-vulkan-1-3-and-snapshots/) (Oct 2026), [Proxmox VE 9.3](https://proxmox.com/de/services/training-kurse/videos/proxmox-virtual-environment/whats-new-in-proxmox-ve-9-3) (Nov 2026), [GNOME Boxes](https://apps.gnome.org/Boxes/), [Quickemu](https://manpages.debian.org/trixie/quickemu/quickget.1.en.html). virt-manager cells and some long-standing features (VMware's vmrest API, VirtualBox encryption) are from general knowledge, not re-checked.

| Feature | virt-manager | GNOME Boxes | UTM | Proxmox VE | Quickemu | VMware Workstation / Fusion | VirtualBox | Current design |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Host OSes | Linux | Linux | macOS, iOS | Linux server (web UI) | Linux, macOS | Windows, Linux / macOS | Windows, Linux, macOS | Linux, Windows, macOS |
| Snapshots | Yes | Yes | Yes (new in 5.0) | Yes | Partial (CLI) | Yes, with tree | Yes, with tree | No |
| Clones and templates | Full clones | Clones | Clones | Linked clones from templates | No | Full and linked | Full and linked | No |
| Shared folders | Yes (virtiofs) | Yes | Yes | Partial | Yes | Yes | Yes (global folders in 7.2) | No |
| Clipboard, drag-and-drop, auto-resize | Clipboard, resize (SPICE) | All three | Clipboard, resize | Partial | Clipboard (SPICE) | All three | All three | No |
| USB passthrough | Yes | Yes | Yes | Yes | Yes | Yes (USB 3.2) | Yes | No |
| 3D graphics | Partial (virgl) | Partial | Yes (Vulkan; DirectX experimental) | Partial | Partial | Yes | Yes | No |
| Unattended install / OS downloads | Partial (virt-install) | Yes, downloads and installs | Gallery downloads | cloud-init | Yes, about 94 OSes | Windows easy install | Yes | Partial (cloud-init templates) |
| OVA/OVF import and export | No | No | No | Import | No | Yes | Yes | No |
| Autostart at host boot | Yes | No | No | Yes, with order | No | Partial | Partial | No |
| Scriptable CLI or API | libvirt API | No | `utmctl` CLI | REST API | CLI | `vmrun`, vmrest REST | `VBoxManage`, SDK | REST, CLI, MCP |
| Multi-host management | Remote hosts | No | No | Clusters, HA | No | No | No | Moves between hosts |
| Live migration | Yes | No | No | Yes | No | No | No | Roadmap |
| Backups | No | No | No | Yes (scheduled, incremental) | No | No | No | No |
| VM encryption | Partial | No | No | Storage-level | No | Yes | Yes | No |
| Network modes (NAT, bridged, host-only, private) | Yes | NAT, bridged | Yes | Yes (SDN) | Partial | Yes | Yes | Yes |
| IP shown without console | Yes (guest agent) | No | No | Yes (guest agent) | No | Yes (VMware Tools) | Partial | Yes, plus Connect now |
| Isolation presets | Manual XML | No | No | Manual | No | No | No | Yes |
| Cross-host-OS moves | No | No | No | No | No | Export / import | Export / import | Yes (same engine everywhere) |

### Features to add, ranked by value against effort

| Rank | Feature | Value | Effort | How with QEMU | Conflicts with earlier choices |
| --- | --- | --- | --- | --- | --- |
| 1 | Snapshots with a tree | High: every competitor has them | Medium | External qcow2 snapshots through QMP (`blockdev-snapshot`), RAM state saved with migrate-to-file | Moves, cloud export and live migration must first merge (commit) snapshot chains or copy the whole chain; isolated VMs unaffected |
| 2 | Unattended install and OS catalog | High: biggest first-run time saver | Medium | Download images (like Quickemu), generate cloud-init for Linux and `autounattend.xml` with virtio-win drivers for Windows | None; fits the guest-preparation profiles already planned |
| 3 | Clipboard, display auto-resize, drag-and-drop | High for desktop users | Medium | D-Bus display viewer, with QEMU's `qemu-vdagent` and spice-vdagent in guests; drag-and-drop through the guest agent's drop folder | D-Bus display and `qemu-vdagent` availability in QEMU builds for Windows and macOS hosts needs checking; a guest-agent channel can carry clipboard as a fallback |
| 4 | Linked clones and templates | High, low cost | Low | qcow2 backing files | A linked clone can't move alone: a move flattens it or copies the base too |
| 5 | Local REST API | High for automation; the GUI and CLI need it anyway | Low | Expose the host agent's own API | None |
| 6 | Autostart and start order | Medium | Low | Host agent service starts VMs at boot | None |
| 7 | Shared folders | High | Medium | virtiofs on Linux hosts; 9p or SMB on macOS and Windows hosts | Different mechanism per host OS; a moved VM may need its folder mapping redone |
| 8 | USB passthrough | High | Medium | QEMU `usb-host` via libusb | Windows hosts need a USB filter driver (another signed driver, like the network work); macOS needs elevated rights |
| 9 | OVA/OVF import and export | Medium; eases moving from VMware and VirtualBox and to AWS | Medium | Parse OVF XML into the VM spec, convert VMDK with `qemu-img` | None; supports the cloud roadmap |
| 10 | Encryption | Medium | Medium | qcow2 LUKS encryption, keys in the host keychain | Cloud export must decrypt first; adds key handling to moves |
| 11 | Backups | Medium for a desktop, high for servers | High | Incremental backups with QEMU dirty bitmaps | Fits better once multi-host management exists |
| 12 | 3D graphics | Medium; high for gamers and CAD | High, uneven | virgl and Venus on Linux hosts; macOS needs UTM-style Metal work; Windows hosts weak | Conflicts with equal features on every host OS; offer as Linux-host-first |
| 13 | Multi-host management (one UI for many hosts) | Medium | High | Host agents register with a controller | Already implied by moves and live migration; roadmap item |

Ranks 1 to 9 are in v1.0 scope (see v1.0 release plan); ranks 10 to 13 stay on the roadmap.

## v1.0 release plan

v1.0 is the first real release. It includes everything designed above plus feature ranks 1 to 9: linked clones, templates, local REST API, snapshots with a tree, unattended installs with an OS catalog, clipboard, auto-resize, drag-and-drop, autostart, shared folders, USB passthrough and OVA/OVF import and export. Ranks 10 to 13 (encryption, backups, 3D graphics, multi-host management), live migration, cloud moves and Windows networking phase 2 stay on the roadmap.

**Decision (6 Dec 2026):** v1.0 ships on Linux hosts. Windows hosts follow as v1.1 and macOS hosts as v1.2. A v1.0 with full features on all three host OSes is not realistic for a small team, for the reasons listed under Risks. The VM spec, bundle format and APIs stay host-neutral from M0 so the later ports don't need redesign.

### Milestones in order

Estimates are for one experienced developer, in months, and assume the GUI is built alongside each milestone.

| # | Milestone | Contents | Depends on | Estimate |
| --- | --- | --- | --- | --- |
| M0 | Foundations | Versioned VM spec, host agent, QEMU launcher, QMP client, local REST API, CLI, VM bundle format (qcow2, UEFI vars, swtpm state) | None | 3 |
| M1 | Disks | Templates, linked clones (qcow2 backing files), snapshot tree (external qcow2 snapshots plus saved RAM state), revert, delete and merge | M0 | 2 |
| M2 | Networking phase 1 | Named networks, NAT, bridged, host-only and private on Linux; own DHCP; IP display; Connect now with SSH keys via cloud-init | M0; guest agent channel | 2 |
| M3 | Viewer and desktop integration | Own Rust viewer on QEMU's D-Bus display: GL scanout, input, clipboard, audio, auto-resize, fullscreen and multi-monitor; drag-and-drop via drop folder; VNC fallback decoded in Rust | M0 | 4 |
| M4 | Guest tools package | Windows installer (virtio-win, guest agent, spice-vdagent), Linux package, tools badge and updates | M3 | 1.5 |
| M5 | Unattended installs | OS catalog and downloads, cloud-init for Linux, `autounattend.xml` for Windows with guest tools preinstalled | M1 (templates), M4 | 2 |
| M6 | Host integration | Autostart and start order, shared folders (virtiofs), USB passthrough (`usb-host`) | M0 | 2 |
| M7 | Moves and interchange | Shut-down moves between hosts, OVA/OVF import and export, snapshot and linked-clone handling during moves | M1, M2 | 2 |
| M8 | Isolation presets | Regular vs Isolated VM, pinning, NUMA, huge pages, resctrl, cgroups, SR-IOV | M0, M6 | 1.5 |
| M9 | Polish and hardening | Polish bar test harness against VMware, boot-time tuning, first-run wizard, error-message mapping, upgrade paths, AppImage, deb and rpm packaging with system-components installer, release checksums for craft-launcher, docs, beta | All above | 3.5 |
|  | **v1.0 on Linux** |  |  | **about 23.5 developer-months** |
| M10 | v1.1 Windows host | WHPX, TAP-Windows networking, swtpm, UsbDk for USB, SMB shared folders, D3D11 shared-texture viewer path, signed installer | v1.0 | 5 |
| M11 | v1.2 macOS host | HVF, vmnet via privileged helper, viewer on macOS, notarised app, 9p or SMB shared folders, USB with elevated rights | v1.0 | 3.5 |

**UI shell in M0:** the Workstation-style shell (layout, menus, toolbars, tabs, library tree, placeholder pages, all disabled) is built in M0 alongside the command registry, adding roughly 0.5 developer-months there. Each later milestone enables its own controls and adds its detailed forms, so progress shows in the app as it happens.

Polish adds about 4 developer-months to v1.0 (a larger viewer milestone, the guest tools package, and a longer polish and hardening phase), and about 1.5 months to the Windows and macOS ports. M2, M3 and M6 can run in parallel once M0 is done, so a team of two or three could reach v1.0 on Linux in roughly 10 to 12 months. One developer working alone needs about two years; all three hosts take about two and a half to three years.

First-class remote use adds an estimated 3 developer-months to v1.0 (WebRTC console pipeline with hardware encoding, VNC fallback decoded in Rust, accounts and roles, TLS and remote-access settings). Following the Craft suite adds about 2 more: roughly 1 month for custom egui dashboard widgets (resource graphs, VM cards, wizards) that a web framework would have given for free, and roughly 1 month for the command layer that exposes every action through the CLI, JSON control channel and MCP server. With the UI shell in M0 (about 0.5 more), that brings v1.0 on Linux to roughly 29 developer-months. The egui WASM web build shares the desktop UI code, so the web UI still adds no separate GUI effort. Dropping VirtualBox driver reuse does not change v1.0, which ships Linux only; it affects Windows phase 2 (the clean-room NDIS driver, 8 to 12 months alongside other work) on the roadmap.

### Key dependencies

- **Display stack before M3.** Clipboard, auto-resize and drag-and-drop depend on the viewer. The plan is a custom Rust viewer on QEMU's D-Bus display, with VNC decoded in Rust as fallback; SPICE is dropped (see Polish). A 2021 report of QEMU on a Windows host ([2021 build report](https://lists.freedesktop.org/archives/spice-devel/2021-March/052308.html)) is still useful for the next point; QEMU's built-in `qemu-vdagent` speaks the SPICE agent protocol without a SPICE server ([Gerd Hoffmann](https://www.kraxel.org/blog/2021/05/qemu-cut-paste/)), so clipboard works with spice-vdagent in guests and no SPICE in vmcraft. Drag-and-drop can be built on the guest agent's file commands into a drop folder, which works with any viewer.
- **Guest agent channel.** IP display, Connect now, drag-and-drop and Windows clipboard rely on virtio-serial. The 2021 report above saw QEMU on Windows loop when virtio-serial was added; re-test this early on current QEMU, because it gates several features on Windows hosts.
- **Snapshots and moves.** A move or OVA export first either merges the snapshot chain into one disk (user confirms losing snapshots) or copies the whole chain with its metadata to a target that supports it. Linked clones are flattened or their template is copied too. Live migration later requires the same choice.
- **USB on Windows hosts.** QEMU's `usb-host` needs a driver that lets user space claim devices. UsbDk (Red Hat, already signed, required by SPICE for USB redirection on Windows, [spice-space.org](https://www.spice-space.org/usbredir.html)) avoids writing our own, but its maintenance status must be checked; a custom driver would join the networking phase 2 signing work.
- **Shared folders per host.** virtiofs needs a Linux host daemon; macOS and Windows hosts fall back to 9p (Linux guests only) or an SMB share from the host (all guests). The VM spec stores folder intent (host path, read-only), and each host picks the mechanism.
- **M6 open points (11 Dec 2026).** virtiofs makes a VM unsaveable in QEMU, so shared folders turn off Suspend and memory snapshots with the reason shown, as passthrough does. Windows guests need WinFsp (GPLv3 with a FLOSS exception; guest software, never linked) for virtiofs: decided 12 Dec 2026 that the user installs it in the guest and vmcraft never downloads it. At host shutdown running VMs are shut down cleanly, never suspended (decided 12 Dec 2026). USB attach goes through `netd`, which opens the device node and sends it to the agent; decided 12 Dec 2026: devices an administrator allowed once attach without a password, as bridged networks do. The task list is M6.1 to M6.9 in `plan/execution-plan.md`.
- **Unattended Windows installs** need virtio-win drivers injected and RDP enabled, so they depend on the template and agent work.

### Risks to a three-host v1.0

- **Windows hosts:** virtio-serial reliability, USB driver, swtpm for Windows 11 guests, bridging limited to wired adapters through TAP-Windows, slower WHPX path. Each needs a spike before committing to dates.
- **macOS hosts:** Apple silicon runs Arm guests only, so many guest OSes (most of Windows' x86 software, older Linux) are unavailable; vmnet and USB need a privileged helper; app signing and notarisation add release work.
- **Testing matrix:** three hosts times many guest OSes is the largest hidden cost; automated install tests (M4) double as the regression suite.
- **Feature parity:** shared folders, USB and networking behave differently per host, so the UI must explain host-specific gaps, as the design already requires.

## Long-term roadmap

Three goals come after the first release: live migration of running VMs where the hosts allow it, moving VMs to and from public clouds, and easier cloud-init setup for Linux guests. None is a commitment; this section records what each needs and what to design now so none is blocked.

### Live migration of running VMs

The QEMU-everywhere choice supports live migration between Linux KVM hosts of the same architecture, using QEMU's built-in pre-copy (and later post-copy) migration over QMP. It is not realistic across host OSes or on WHPX and HVF hosts: QEMU requires the destination to be "launched with the same arguments" and the same devices ([QEMU migration docs](https://www.qemu.org/docs/master/devel/migration/main.html)), and accelerator-specific CPU state does not carry between KVM, WHPX and HVF. Shut-down moves stay the cross-OS path.

| Constraint | What it means for the product |
| --- | --- |
| Same architecture and compatible CPU | Both hosts run the VM's named baseline CPU model (never `-cpu host`); the agent refuses migration when the target CPU lacks a feature |
| Same QEMU device setup | Identical machine type version and devices on both ends, generated from the VM spec; QEMU on the target must be the same version or newer, since older builds cannot load newer state |
| Storage | Shared storage (NFS, Ceph, iSCSI) needs no disk copy; local disks are copied live with block mirroring to the target (QEMU's NBD-based storage migration), which takes longer and needs bandwidth |
| Network | Both hosts on the same L2 network or overlay so the VM keeps its IP; the guest's MAC stays the same |
| Isolated VMs | Target must have free dedicated cores, NUMA node, huge pages and resctrl support; the agent reserves them before starting. SR-IOV devices block live migration, so they are detached first or the VM moves shut down |
| UEFI and TPM state | Migrated with the VM state; swtpm state needs matching swtpm versions on both hosts ([QEMU TPM docs](https://qemu.readthedocs.io/en/master/specs/tpm.html)) |

### Moving VMs to and from cloud providers

Cloud moves are shut-down only: export the disk, convert it, upload it, import it as an image, then create a cloud VM from it. Coming back works the same way in reverse where the provider allows export.

| Provider | Import formats | Firmware | Guest needs | Export back |
| --- | --- | --- | --- | --- |
| [AWS VM Import](https://docs.aws.amazon.com/vm-import/latest/userguide/prerequisites.html) | OVA, stream-optimized VMDK, VHD/VHDX, raw; no Arm64 | Legacy BIOS or UEFI (`--boot-mode uefi`, required for Windows 11) | Supported distro and kernel; Windows must be US English during import | OVA, VHD, VMDK, but [not instances with AWS-provided Windows or Marketplace software](https://docs.aws.amazon.com/vm-import/latest/userguide/vmexport-limits.html), one disk, max 1 TiB |
| [Azure](https://learn.microsoft.com/azure/virtual-machines/linux/create-upload-generic) | Fixed-size VHD only (no VHDX), size a whole number of MB, max 1,023 GB | Gen1 (BIOS) or Gen2 (UEFI) | Hyper-V drivers (`hv_vmbus`, `hv_netvsc`, `hv_storvsc`) in the initramfs; Azure Linux Agent and cloud-init; serial console on ttyS0 | Download the managed disk as VHD |
| [Google Cloud](https://docs.cloud.google.com/compute/docs/import/importing-virtual-disks) | Via Migrate to Virtual Machines: VMDK (recommended), qcow2, VHD/VHDX, VDI, raw | [BIOS-to-UEFI conversion available](https://docs.cloud.google.com/sdk/gcloud/reference/migration/vms/image-imports/create?authuser=0) during import | Tool adapts the OS; Windows needs sysprep with an answer file | Image export to Cloud Storage |
| Others (OpenStack-based clouds, Proxmox, Hetzner, DigitalOcean) | Usually qcow2 or raw directly, since they run KVM | Usually both | Virtio drivers, which the VM already has | Usually qcow2 or raw |

Typical work per cloud move: convert qcow2 with `qemu-img` to the provider's format, add the provider's drivers and agent (Hyper-V drivers for Azure, ENA and NVMe drivers for AWS Nitro instances), set the firmware type, and leave TPM, isolation and SR-IOV settings behind, since clouds provide their own. KVM-based targets (OpenStack, Proxmox) are the easiest first cloud targets because the virtio hardware matches.

### Easier cloud-init for Linux guests

Goal (8 Dec 2026): make it simple to create and run cloud-init for Linux guests, so SSH keys and connections are set up without touching YAML. v1.0 already injects the user's public key at creation for Connect now; this goal turns that into a full, friendly feature.

- **Seed without extra tools:** vmcraft generates a NoCloud seed (`user-data`, `meta-data`, `network-config`) itself and attaches it as a small read-only disk labelled `cidata`, so no `genisoimage` or `cloud-localds` is needed on the host. An alternative is for the host agent to serve the seed over HTTP and point the guest at it through the SMBIOS serial (`ds=nocloud;s=http://…/`), which avoids the extra disk ([cloud-init NoCloud docs](https://docs.cloud-init.io/en/latest/reference/datasources/nocloud.html)).
- **A cloud-init page in the New VM wizard and in Settings:** pick SSH keys from `~/.ssh/*.pub`, generate a new ed25519 key, or import a GitHub user's public keys; set the user name, sudo access, hostname, time zone and whether password login is allowed; add packages and first-boot commands; choose DHCP or a static IP on each attached network. Each option has a short explanation, like the isolation presets. A read-only YAML preview with validation sits beside the form for people who want to see or copy it, and advanced users can edit the YAML directly.
- **Templates:** save a setup as a named template (for example "Dev box with my keys and Docker") and reuse it for any cloud image in the OS catalog (Ubuntu, Debian, Fedora, AlmaLinux and others).
- **Running it again:** cloud-init normally runs once per instance. A "Re-apply cloud-init" action changes the instance ID (or runs `cloud-init clean` through the guest agent) and reboots, so key or user changes apply to an existing VM.
- **Progress and status:** the agent reads `cloud-init status` through the QEMU guest agent and shows progress on the summary page; Connect now turns on when cloud-init has finished and SSH is reachable.
- **Tie-in with Connect now:** vmcraft records the guest's SSH host key (read through the guest agent, so the first connection isn't trust-on-first-use) and can add a `Host <vm-name>` entry to `~/.ssh/config`, so `ssh <vm-name>` works from a terminal too.
- **Cloud moves:** the same user-data works with AWS, Azure and GCP, so a VM moved to the cloud keeps its keys and users.
- **Later:** Ignition for Fedora CoreOS and Flatcar, and Windows guests through `autounattend.xml` and cloudbase-init.

Effort: roughly 1.5 to 2 developer-months on top of v1.0's basic key injection, mostly the wizard page, templates and status tracking.

### Design now so these goals stay open

- **VM spec is the source of truth**, versioned, independent of QEMU flags: architecture, baseline CPU model, firmware type (BIOS or UEFI), machine type version, devices, MAC, isolation settings. Live migration and cloud exports are both generated from it.
- **qcow2 on all local hosts**, with export to raw, VHD (fixed, MB-aligned), VHDX and VMDK through `qemu-img`.
- **UEFI by default** for new VMs, since Windows 11 and Azure Gen2 need it, and AWS and GCP support it.
- **Guest preparation profiles**: install virtio drivers by default and keep cloud-init in Linux templates, so adding Hyper-V or ENA drivers later is an extra step rather than a rebuild.
- **Storage abstraction** in the host agent (local file now, shared storage and block mirroring later).
- **Move as a state machine** (prepare, check target, transfer, verify, switch, clean up) so shut-down moves, live migration and cloud export share one flow and one progress UI.

## Sources

- [Cloud Hypervisor README](https://raw.githubusercontent.com/cloud-hypervisor/cloud-hypervisor/main/README.md)
- [Cloud Hypervisor 54 release (Phoronix)](https://phoronix.com/news/Cloud-Hypervisor-54)
- [Cloud Hypervisor 55 release (Phoronix)](https://phoronix.com/news/Cloud-Hypervisor-55)
- [Firecracker snapshot support](https://raw.githubusercontent.com/firecracker-microvm/firecracker/main/docs/snapshotting/snapshot-support.md)
- [Firecracker live migration discussion (OpenNebula forum)](https://forum.opennebula.io/t/is-it-possible-to-live-migrate-firecracker-vms/8542)
- [QEMU 11.0.0 release](https://www.qemu.org/2026/04/22/qemu-11-0-0/)
- [QEMU 10.2.0 release](https://www.qemu.org/2025/12/24/qemu-10-2-0/)
- [libvirt Cloud Hypervisor driver](https://libvirt.org/drvch.html)
- [libvirt ch driver live migration RFC](https://lists.libvirt.org/archives/list/devel@lists.libvirt.org/thread/3R6NO3TY3E4AHL3SDFXXHR2MNXACRKDS/)
- [virt crate (libvirt Rust bindings)](https://docs.rs/crate/virt/)
- [qapi crate (QMP client)](https://docs.rs/crate/qapi/latest)
- [rust-vmm at FOSDEM 2026](https://archive.fosdem.org/2026/events/attachments/WEHLEY-rust-vmm_evolution_on_ecosystem_and_monorepo/slides/266719/rust-vmm_q4zaofh.pdf)
- [The OpenVMM project (Microsoft)](https://techcommunity.microsoft.com/blog/WindowsOSPlatform/the-openvmm-project/4547237)
- [OpenVMM repository](https://github.com/microsoft/OpenVMM)
- [VZVirtualMachine.saveMachineStateTo (Apple)](<https://developer.apple.com/tutorials/data/documentation/virtualization/vzvirtualmachine/savemachinestateto(url:completionhandler:).md>)
- [QEMU WHPX documentation](https://www.qemu.org/docs/master/system/whpx.html)
- [WHPX Windows 10 and performance fixes (patch series, Mar 2026)](https://patchew.org/QEMU/20260324151323.74473-1-mohamed@unpredictable.fr)
- [qemu-img manual (Debian trixie)](https://manpages.debian.org/trixie/qemu-utils/qemu-img.1.en.html)
- [QEMU TPM device](https://qemu.readthedocs.io/en/master/specs/tpm.html)
- [Installing QEMU on macOS (HVF vs TCG)](https://ww2.coastal.edu/mmurphy2/oer/qemu/install/macos/)
- [libvirt domain XML format](https://libvirt.org/formatdomain.html)
- [Linux resctrl (Intel RDT, AMD QoS)](https://kernel.org/doc/html/latest/filesystems/resctrl.html)
- [QEMU migration framework](https://www.qemu.org/docs/master/devel/migration/main.html)
- [AWS VM Import requirements](https://docs.aws.amazon.com/vm-import/latest/userguide/prerequisites.html)
- [AWS instance export considerations](https://docs.aws.amazon.com/vm-import/latest/userguide/vmexport-limits.html)
- [Azure: prepare a Linux VHD](https://learn.microsoft.com/azure/virtual-machines/linux/create-upload-generic)
- [Google Cloud: import virtual disks](https://docs.cloud.google.com/compute/docs/import/importing-virtual-disks)
- [gcloud migration vms image-imports create](https://docs.cloud.google.com/sdk/gcloud/reference/migration/vms/image-imports/create?authuser=0)
- [QEMU network emulation](https://qemu.readthedocs.io/en/v10.0.3/system/devices/net.html)
- [QEMU passt network backend patch](https://patchew.org/QEMU/20250714053423.10415-1-jasowang@redhat.com/20250714053423.10415-13-jasowang@redhat.com)
- [QEMU vmnet backends (net pull, May 2022)](https://lore.kernel.org/all/20220518031214.93760-9-jasowang@redhat.com/T/)
- [TAP driver on a Windows host for QEMU](https://gist.github.com/avoidik/4a30329501b3360dd15f8da4df12a552)
- [VirtualBox 7.0 virtual networking](https://docs.oracle.com/en/virtualization/virtualbox/7.0/user/networkingdetails.html)
- [VirtualBox 7.x licence change to GPLv3 (FreeBSD ports)](https://reviews-dev.freebsd.org/R11:cb332df6030b77100b2a380016bc719533fd5ef0)
- [Microsoft driver signing offerings](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/driver-signing-offerings)
- [Microsoft NDIS 6.0 filter driver sample](https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/ndis-60-filter-driver)
- [Towards Rust in Windows drivers (Microsoft)](https://techcommunity.microsoft.com/blog/WindowsDriverDev/towards-rust-in-windows-drivers/4449718)
- [Npcap OEM redistribution licence](https://npcap.com/oem/redist)
- [QEMU guest agent protocol reference](https://manpages.ubuntu.com/manpages/questing/man7/qemu-ga-ref.7.html)
- [Getting the IP of a Virtualization framework VM (Apple developer forum)](https://developer.apple.com/forums/thread/741702)
- [Windows App on the Mac App Store](https://apps.apple.com/app/1295203466)
- [VMware Workstation and Fusion 25H2 (VMware blog)](https://blogs.vmware.com/cloud-foundation/2025/10/14/vmware-workstation-fusion-25h2-embracing-calendar-versioning-and-new-features/)
- [VMware Desktop Hypervisor FAQs](https://www.vmware.com/docs/desktop-hypervisor-faqs)
- [VirtualBox 7.2 new features](https://docs.oracle.com/en/virtualization/virtualbox/7.2/relnotes/relnotes-rn-features.html)
- [UTM 5.0 release (AlternativeTo)](https://alternativeto.net/news/2026/10/virtualization-tool-utm-5-0-brings-directx-graphics-support-vulkan-1-3-and-snapshots/)
- [What's new in Proxmox VE 9.3](https://proxmox.com/de/services/training-kurse/videos/proxmox-virtual-environment/whats-new-in-proxmox-ve-9-3)
- [Proxmox VE 9 features (ServeTheHome)](https://www.servethehome.com/proxmox-ve-9-is-out-with-big-new-features/)
- [GNOME Boxes](https://apps.gnome.org/Boxes/)
- [quickget manual (Debian)](https://manpages.debian.org/trixie/quickemu/quickget.1.en.html)
- [QEMU with SPICE on a Windows 10 host (spice-devel, 2021)](https://lists.freedesktop.org/archives/spice-devel/2021-March/052308.html)
- [Adding cut+paste support to QEMU (Gerd Hoffmann)](https://www.kraxel.org/blog/2021/05/qemu-cut-paste/)
- [SPICE USB redirection](https://www.spice-space.org/usbredir.html)
- [QEMU D-Bus display](https://qemu.readthedocs.io/en/master/interop/dbus-display.html)
- [qemu-display Rust crate](https://docs.rs/crate/qemu-display/latest/source/README.md)
- [Mesa Venus (Vulkan over virtio-gpu)](https://docs.mesa3d.org/drivers/venus.html)
- [virtio-win 3D driver pull request #943](https://www.github.com/virtio-win/kvm-guest-drivers-windows/pull/943)
- [Triton v0.6 DirectX 11 and Vulkan driver for QEMU Windows guests](https://www.linuxcompatible.org/story/triton-v06-brings-vulkan-and-directx-11-to-qemu-windows-games/)
- [VMware: virtual SSD presented to guests](https://docs.vmware.com/en/VMware-Fusion/12/com.vmware.fusion.using.doc/GUID-3FBBB031-D8BA-4D02-99C2-282F806F47E8.html)
- [QEMU rotation\_rate patch for scsi-hd and ide-hd](https://lore.kernel.org/all/20171004114008.14849-3-berrange@redhat.com/T/)
- [virtio-blk and rotational reporting discussion](https://lore.kernel.org/virtualization/20200723104056.GN3888@redhat.com/t/)
- [Dockhand README](https://raw.githubusercontent.com/Finsys/dockhand/main/README.md)
- [Slint licence options](https://raw.githubusercontent.com/slint-ui/slint/HEAD/LICENSE.md)
- [Iced 0.14 release](https://github.com/iced-rs/iced/releases/tag/0.14.0)
- [Making AppImages updateable](https://docs.appimage.org/packaging-guide/optional/updates.html)
- [QSM Direct WebRTC console for Proxmox VE (forum thread)](https://forum.proxmox.com/threads/webrtc-desktop-console-for-proxmox-ve-%E2%80%94-looking-for-feedback.187042/)
- [QEMU VNC Open H.264 encoding patch series](https://patchew.org/QEMU/20250418112953.1744442-1-dietmar@proxmox.com)
- [WebKit GLib: enable WebCodecs (Feb 2024)](https://lists.webkit.org/pipermail/webkit-changes/2024-February/297505.html)
- [ArtCraft repository](https://github.com/storytold/artcraft)
- [GridCraft repository](https://github.com/storytold/gridcraft)
- [GridCraft AGENTS.md](https://raw.githubusercontent.com/storytold/gridcraft/main/AGENTS.md)
- [WordCraft repository](https://github.com/storytold/wordcraft)
- [Craft launcher repository](https://github.com/storytold/craft-launcher)
