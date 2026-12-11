# vmcraft

vmcraft is a planned virtual machine manager written in Rust, built on QEMU (KVM on Linux). The goal is to propose it to the ArtCraft team as `storytold/vmcraft`, a "Craft" suite app alongside [wordcraft](https://github.com/storytold/wordcraft) and [gridcraft](https://github.com/storytold/gridcraft), installed through [craft-launcher](https://github.com/storytold/craft-launcher).

**Status (10 Dec 2026): step 0, M0, M1, M2, M3 and M4 are done; in M5 (unattended installs), M5.1 to M5.6 are done and M5.7 (the New VM wizard's install pages) is next.** Progress is tracked in `plan/status.md`, tasks in `plan/execution-plan.md`, layout in `plan/architecture.md`.

## Reference files

- `docs/design-doc.md`: the full design doc ("Building VM software: approaches compared"), last synced with the live version 8 Dec 2026. It is the source of truth for decisions, milestones and estimates. Live version: https://claude.ai/artifact/RjRNf8c8XH2eMb1pZxq7Lq
- `docs/mockup-workstation.html`: source of the clickable Workstation-style UI mockup. It needs the artifact runtime to render, so open the live version to click through it: https://claude.ai/artifact/2Piu9cbTw541ahiXY7sjKP#play-Workstation
- `BUILDING.md`, `SECURITY.md`, `.gitattributes`, `.gitignore`, `.gitleaks.toml` came from ShuttleSCP. `BUILDING.md` and `SECURITY.md` have been adapted for vmcraft. Where they disagree with this file, this file wins.
- `.agents/` holds generic Rust skills for AI assistants; it is local only (git-ignored), not project rules.

## Decisions so far

| Topic | Decision |
| --- | --- |
| Engine | QEMU on every host, driven from a Rust control plane over QMP (`qapi` crate). KVM on Linux; WHPX (Windows) and HVF (macOS) later. Cloud Hypervisor set aside because Windows guests matter. |
| Guests | As many OSes as possible, Windows 11 included (virtio-win, swtpm). |
| Hosts | v1.0 Linux; v1.1 Windows; v1.2 macOS. Spec, bundle format and APIs stay host-neutral from M0. |
| Licence | MIT OR Apache-2.0, matching the Craft suite (switched from GPLv3). So: no copying GPL/AGPL/LGPL code, VirtualBox is reference only, Windows network drivers are written clean-room. |
| GUI | Rust + egui native desktop app (primary), and the same UI compiled to WASM and served by the host agent for browser use (secondary). No web view, no handwritten JS/TS. API-first: every action goes through the backend. |
| Layout | Similar to VMware Workstation: library tree on the left, Home tab plus one tab per VM, summary page (power controls, device list, console preview, details), File/Edit/View/VM/Help menus, Settings dialog with Hardware and Options tabs, Typical/Custom New VM wizard, snapshot manager, network editor. vmcraft's own icons, colours, artwork and names; no Broadcom/VMware branding, icons or trademarks (e.g. no "VMnet"). |
| vmcraft extras | IP address display with copy buttons and a **Connect now** button (SSH/RDP, with "Waiting for address" state); **Regular / Isolated** presets at VM creation; **Report as SSD** per disk (Automatic/On/Off) plus TRIM; network modes per adapter (NAT, bridged, host-only, private); **moving shut-down VMs** between hosts; live dashboard on Home; tray menu. |
| Distribution | AppImage on Linux (deb and rpm too). craft-launcher installs QEMU, UEFI firmware (OVMF), swtpm and virtio-win drivers as **separate packages**, so GPL QEMU is never bundled inside vmcraft. First run asks for root once to set up KVM group access, network bridges and the background service, explaining each item first. |
| Console | Desktop: own Rust viewer on QEMU's D-Bus display (`qemu-display` crate), drawn as an egui texture. Fallback, and the web build's fallback: QEMU's VNC proxied through the host agent and **decoded in Rust** (no noVNC or other JS). Web standard: WebRTC console. **SPICE is dropped** (spice-gtk is GTK, C and LGPL); clipboard falls back to the guest agent channel. Decided 9 Dec 2026 for M3: `qemu-display` through a fork with USB redirection off (no LGPL libusbredir/libusb linked); the v1.0 viewer is 2D (zero-copy GL needs `unsafe`, so it waits for a craft-libs crate allowed to hold it); QEMU plays guest audio to the host's PipeWire or PulseAudio itself, so vmcraft links no audio library. spice-vdagent may still run inside guests, since it is guest software, never linked. Clipboard (M3.6, decided 9 Dec 2026): QEMU's `qemu-vdagent` chardev, text only (QEMU's clipboard carries no images). QEMU saves the vdagent's state only on machine versions 10.1 and later, so those VMs always get it; older machine versions (QEMU 8.2 on Ubuntu 24.04) get it only when turned on in the VM's settings, and then Suspend and memory snapshots are off with the reason shown. VNC (M3.10): QEMU's VNC server always runs on a Unix socket in the VM's private runtime folder, never on the network, shared by every viewer (so the user's own VNC viewers, such as Remmina, can open it too); the console uses it when QEMU has no D-Bus display. |
| Networking (M2) | Decided 8 Dec 2026. Root work in a small separate helper (`netd`: vmcraft's bridges, user-owned taps, macvtaps for bridged networks on adapters an administrator allowed (the open device sent to the agent over the socket, decided 8 Dec 2026), and shared NAT through its own nftables table `inet vmcraft`, written whole in one `nft -f` transaction, with IP forwarding on; `vmcraft-netd` on a Unix socket, caller from `SO_PEERCRED`, polkit-checked: connecting VMs needs no password, changing networks asks for an administrator's, decided 8 Dec 2026); the host agent stays unprivileged. Private networks are a user-space switch in the agent (`-netdev stream`, no root). NAT per VM on QEMU's own user networking (slirp) with IPv4 port forwards; passt was tried as a separate process and dropped (8 Dec 2026: Ubuntu's AppArmor profile blocks signals to it, and the 24.04 build never served its socket), and may return through QEMU's own `-netdev passt` (QEMU 10.1+). Own DHCP, no dnsmasq: on private networks in the agent's switch, on bridges (host-only, shared NAT) in the agent through a tap of its own, so guest packets are never parsed as root. Spec version 2: adapters name networks, never host adapters. Connect now's SSH private key lives only in the OS keyring and is handed to vmcraft's own ssh-agent (not the user's) with a 5-minute lifetime; the guest's host key is pinned per VM. |
| Cloud images (M2.10a) | Decided 9 Dec 2026. `vm.create` can start from a qcow2 or raw disk image and, when asked (cloud-init is an option at setup, off by default; decided 9 Dec 2026), gives Linux/BSD VMs a NoCloud seed written in Rust (ISO 9660 `cidata`, no `genisoimage`): an account with the user's SSH key (Ed25519, kept only in the OS keyring via the Secret Service) and an SSH host key vmcraft made, so Connect now verifies the guest from the first connection. Clones get a new seed. Every VM has a serial port (device layout 3), since Debian's cloud images don't boot without one. The fuller cloud-init work (wizard page, templates, re-apply, status) stays after v1.0. |
| Unattended installs (M5) | Decided 10 Dec 2026. A built-in OS catalog with defaults per OS. vmcraft downloads OS images itself, only from its catalog's URLs, over HTTPS, verified (SHA-256 or SHA-512 against the publisher's checksum file, read only from the publisher's own host; its OpenPGP signature where there is one (Ubuntu, Fedora, AlmaLinux, Rocky, openSUSE; not Debian or FreeBSD), checked against keys pinned in the catalog by vmcraft's own `openpgp-verify` crate on ring, M5.2b) and never run; HTTPS through ureq and rustls with the ring provider and the OS's own certificates (rustls-native-certs; webpki-roots' CDLA licence and aws-lc-rs' OpenSSL licence are avoided); the image folder can be chosen (e.g. a larger disk), and cached images moved to a backup folder and back (checked against their verified hash) or deleted (M5.2c); vmcraft's own updates still come only from craft-launcher. Windows ISOs are never downloaded: the user brings one. Linux and BSD unattended installs are cloud images with cloud-init, on by default for catalog images (off by default stays for the user's own images), whose seed runs the guest tools' `install.sh` once at the first boot (M5.3); every Linux and BSD entry also takes a live or installer ISO on this computer, installed by hand. Windows: an `autounattend.xml` written in Rust (the `unattend` crate, M5.4; the host's locale and time zone, Microsoft's published KMS client setup key unless the user gives their own) on a SATA answer disk present only during the install (M5.5: the bundle records the install and choices, never secrets; the disk is made at each start from that record and the keyring into the VM's private runtime folder, gone when QEMU stops), virtio drivers loaded in Setup, guest tools at first logon, RDP on, the generated password only in the OS keyring; the boot prompt is answered with QMP key presses (on the install's first boot only, through a second QMP monitor). Net installs (network boot, network installers) come after M5. |
| Suspend with passthrough | When a VM has a VFIO device whose host driver can't save its state, vmcraft says so up front: Suspend (and snapshots with memory) are turned off with the reason shown, instead of failing at suspend time. Disk-only snapshots, shut down and restart still work. Raised in the ArtCraft Discord, 7 Dec 2026. |
| Updates | **craft-launcher does all updates.** vmcraft has no updater of its own: no built-in "Update" action, no libappimageupdate (C++, would need `unsafe`), no AppImageUpdate. |
| Release signing | Every release publishes `SHA256SUMS` (suite rule) **and** `SHA256SUMS.sig`, an Ed25519 signature over it (decided 8 Dec 2026, no longer waiting on the maintainers). The public key is built into vmcraft (`release-verify` crate) and published as `packaging/release-key.pub`. Signing is on by default; the repository variable `SIGN_RELEASES=false` turns it off. This is signing only: vmcraft still has no updater. See `docs/RELEASING.md`. |
| Build approach | Build the full Workstation-style UI shell in M0 (about 0.5 developer-months): every menu, toolbar button and page present but disabled. A control is enabled only when its command is registered and implemented in the command registry; unimplemented items say "Not yet implemented". A hidden preview flag shows them in development builds, and release builds hide items not planned for that version. A CI test checks every control is bound to a known command ID. Detailed forms are built with their feature. |
| Fallback if ArtCraft says no | Continue standalone under a new name (recommended: **Virtwright**; alternatives and ruled-out names in the design doc). The current choices stay the default; only the licence (GPL-3.0), GUI stack (Tauri) and distribution (no craft-launcher) would be reopened. To keep a rename cheap, the product name lives in one `branding` module in `core` (display name, app ID, directory names, URL scheme), crates get generic names (`core`, `qmp`, `engine`, `agent`, `ui-egui`), and only published binaries and the workspace carry a prefix. |
| After v1.0 | Live migration, moving VMs to and from clouds, and easier cloud-init for Linux guests (own NoCloud seed, wizard page, templates, re-apply, status, SSH host key and `~/.ssh/config` tie-in; about 1.5 to 2 developer-months). None is a commitment. |
| Estimate | v1.0 on Linux about 29 developer-months for one experienced developer (milestones M0 to M9 in the design doc, including the UI shell in M0). |

## Rules

The Craft suite rules come first. The rules kept from ShuttleSCP apply where they don't conflict; if one ever seems to, the Craft rule wins.

### Craft suite rules

Summarised from gridcraft/wordcraft public `AGENTS.md` and READMEs; the shared `craftrules` repo isn't public yet. When it becomes available, it overrides this summary.

- **Licence:** dual-licensed under MIT and Apache-2.0, at the user's choice (SPDX `MIT OR Apache-2.0`; `LICENSE-MIT` and `LICENSE-APACHE` at the top of the repo). Never copy GPL, AGPL or LGPL code; QEMU is driven as a separate process, never linked or bundled. `cargo-deny` in `cargo xtask ci` blocks copyleft crates. The ArtCraft name and logos are trademarks, outside the code licence.
- **Rust only (1.95+, as gridcraft and wordcraft). GUI is egui on the shared craft-libs framework (`craft` facade, `craft-ui`; decided 8 Dec 2026), pinned to one craft-libs commit with the egui, winit and skrifa patches it needs:** Rust + egui native desktop app (primary), and the same UI compiled to WASM and served by the host agent for browser use (secondary). No web view, no handwritten JS/TS. API-first: every action goes through the backend. No GTK or any other toolkit.
- **Layered Cargo workspace** checked by `cargo xtask layers`: low-level crates, then engine, then `ui-egui` and `mcp`, then `apps/*` (desktop, CLI, web). Nothing below the UI layer depends on egui.
- **Everything is a command:** each user-visible action is an engine command with id, label, shortcut, parameter docs, enabled check and tests. The same commands drive the UI, CLI, JSON control channel and MCP server. Programmatic calls never open dialogs. REST is one more front end over the command set.
- **Never crash:** no `unwrap`, `expect`, `panic!` or `todo!` outside tests; `unsafe` forbidden; treat all external input as hostile; every crash fix gets a regression test.
- **Clean-room:** observe competing products as black boxes only.
- **Assets** must be original, CC0 or openly licensed, listed in `ATTRIBUTION.md`; fonts come from `craft-fonts`.
- **Quality gate before every commit:** `cargo xtask ci` (fmt, clippy with warnings as errors, tests, asset check, layering check, wasm build). One task id per commit; a `plan/` folder (status, execution plan, architecture); `ROADMAP.md` updated per milestone; credits in `contributors/people.toml`.
- **Distribution:** releases go to GitHub with SHA-256 checksums that craft-launcher reads to install and update. Suite targets are AppImage (with AppImageUpdate), Flatpak, deb, rpm and tarballs on Linux; signed, notarised DMG on macOS; signed MSI and portable zip on Windows; FreeBSD; web. vmcraft's agreed subset and order are in the Decisions table above, and vmcraft leaves all updating to craft-launcher (no AppImageUpdate).

### Kept from ShuttleSCP

**Versions and build information**

- One version number for every crate and platform: `[workspace.package] version` in the top-level `Cargo.toml`. Keep it purely numeric (e.g. `0.2.0`), because Windows installers and macOS app bundles require numeric versions.
- A build script in the desktop app crate (under `apps/`) records the git commit (with `-dirty` when tracked files have uncommitted changes), build time, Cargo profile, target platform and compiler version. They show in the status bar and on the System page of Help > About.
- Without git on the `PATH`, or when building from a source archive with no `.git` folder, the commit shows as `unknown` and the build still succeeds.

**Releases**

- Build releases from a clean checkout so the commit has no `-dirty` marker, with `SOURCE_DATE_EPOCH` set to the commit's time so builds are reproducible: `SOURCE_DATE_EPOCH=$(git log -1 --format=%ct) cargo build --release`.
- `.gitattributes` keeps text files at LF on every OS (CRLF only for `.bat`/`.cmd`), so a Windows checkout isn't marked `-dirty`. Keep it that way.
- Build the AppImage on the oldest supported base system (ShuttleSCP used Ubuntu 24.04 in the release workflow), because an AppImage runs only on the same or a newer C library. Packaging scripts live under `packaging/<os>/`, built packages go to `dist/` (git-ignored), and the release process is written up in `docs/RELEASING.md`.
- On Windows (v1.1), a release build is a GUI-subsystem program (no console window); debug builds keep the console. The icon and version details are built into the `.exe`, with the icon made from the project's own SVG.

**Security**

- Only the latest release gets security fixes. Vulnerabilities are reported privately (GitHub's **Report a vulnerability**), never as public issues, and published as a GitHub security advisory after the fix, crediting the reporter unless they decline. Under `storytold/vmcraft`, use the ArtCraft maintainers' process for reporting and reply times.
- Secrets (SSH/RDP credentials for **Connect now**, host agent tokens, remote access keys) are kept in the OS keyring. They never appear in logs, VM bundles, exports or crash reports.
- Always verify SSH host keys and TLS certificates (including the web build's connection to a remote host agent); never fall back to an unencrypted or unverified connection.
- vmcraft never downloads or installs updates itself; craft-launcher does. Releases give it what it needs to verify them: `SHA256SUMS`, signed with Ed25519 (`SHA256SUMS.sig`). The private signing key lives only in the maintainer's offline backup and the `RELEASE_SIGNING_KEY` repository secret, never in the repo.
- Anything from outside is hostile: QMP replies, guest agent data, guest network traffic, VM bundles moved from another host, and API requests. Bundle import must never write outside the folder the user chose (no path traversal). The host agent checks every request against its polkit actions.
- Never commit secrets. `.gitleaks.toml` configures gitleaks with its default rules; add allowlist entries only for verified false positives. `.gitignore` keeps local and private files out of git (`.claude/settings.local.json`, `/.agents/`, `/doc/`, `/docs/Technical.Specification/`, `/test_files/`).

## Open questions for the ArtCraft maintainers

Asked in the ArtCraft Discord on 8 Dec 2026; waiting for a reply.

1. Access to the shared `craftrules` repo.
2. Where the Windows kernel drivers should live, since the suite forbids `unsafe` (likely a separate repo).
3. Whether craft-launcher supports dependency packages (QEMU etc.) and a privileged first-run step.
4. Whether launching with Linux hosts first is acceptable (the web build works as a remote client everywhere from day one).
5. vmcraft releases are Ed25519-signed on top of the suite's SHA-256 checksums: is that acceptable, and could craft-launcher check the signature?
6. Not asked yet (raised 9 Dec 2026): could craft-libs hold a small crate allowed `unsafe` (as `craft-wayland` does) for importing dmabufs into wgpu, so the console can show GL guests without copying?

## Working in the code

- Run `cargo xtask ci` before every commit; CI runs the same gate plus gitleaks.
- Each crate declares `[package.metadata] layer` (`low`, `engine`, `ui`, `app`, `tool`), checked by `cargo xtask layers`; crates shared with the web build also set `wasm = true`.
- Crates have generic names; the product name lives only in `vm-core::branding`. (`core` is not used as a crate name: it would shadow Rust's built-in `core`.)
- Next work is M0, broken into tasks in `plan/execution-plan.md`; the reasoning is in "Recommended path and first steps" and "v1.0 release plan" in `docs/design-doc.md`.
