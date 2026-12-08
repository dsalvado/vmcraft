# Status

**8 Dec 2026: step 0 and M0 done (M0.1 to M0.11). M1 (disks) is under way, broken into
M1.1 to M1.9 in execution-plan.md; all nine are done except status-bar job progress, deferred
(see M1.9 below). M2 (networking phase 1) is under way, broken into M2.1 to M2.11 in
execution-plan.md; M2.1 is done, M2.2 (named networks) is next.**

| Task | State |
| --- | --- |
| S0.1 Cargo workspace, lints (never-crash, no `unsafe`), toolchain file | Done |
| S0.2 `cargo xtask ci`: fmt, clippy, tests, assets, layers, cargo-deny, wasm build | Done |
| S0.3 `vm-core` with the `branding` module | Done |
| S0.4 Release signing: `release-verify` crate, `new-signing-key.sh`, `sign-release.sh` | Done (key made 8 Dec 2026; public key built in) |
| S0.5 CI workflow with gitleaks | Done |
| S0.6 `plan/`, `ROADMAP.md`, `ATTRIBUTION.md`, `contributors/people.toml` | Done |
| M0.1 Versioned VM spec (`spec` crate) | Done |
| M0.2 VM bundle format (`bundle` crate) | Done |
| M0.3 QMP client (`qmp` crate) | Done |
| M0.4 QEMU launcher (`engine` crate) | Done |
| M0.5 Command registry (`engine::commands`) | Done (32 engine commands since M1.8: 23 ready, 9 planned; the interface adds its own, `vm.resume` and the Snapshot Manager among them) |
| M0.6 CLI (`apps/cli`, binary `vmcraft-cli` since M0.8) | Done; VMs run in the foreground until M0.7 |
| M0.7 Host agent (`agent` crate, `vmcraft-agent` binary) | Done; polkit checks moved to M2 (see architecture.md) |
| M0.8 UI shell (`ui-egui`, `apps/desktop`, binary `vmcraft`) on craft-ui | Done: menus, toolbar, library, Home and VM tabs, summary page, status bar; every control bound to a command id (checked by `ui-egui/tests/bindings.rs`). Build info moved to M0.9 |
| M0.9 Desktop build info (`apps/desktop/build.rs`) | Done: commit (`-dirty`, `unknown` without git), build time (`SOURCE_DATE_EPOCH`), profile, target, compiler; in the status bar, Help › About (System tab) and `vmcraft --version` |
| M0.10 Local REST API (`agent::rest`, `api.sock`) | Done: local Unix socket only; TCP with TLS and API tokens comes with the web build |
| M0.11 Library (`engine::library`, `vm.open`, `library.list`, `library.remove`) | Done: `library.json` in the user's data folder; the desktop library panel and File › Open (native folder dialog) |
| M1.1 Snapshot tree in the bundle (`bundle::snapshots`) | Done: `snapshots.json` and `snapshots/<id>/`; `verify_files` accepts a backing file only where the tree puts one; import carries the tree; `vm.verify` reports the count |
| M1.2 Explicit backing chains (`Bundle::disk_chains`, `cmdline`) | Done: every layer is its own `-blockdev` node with `backing` set by vmcraft, snapshot layers read-only; node names fit QEMU's 31-character limit (a 32-character disk id used to overflow it) |
| M1.3 Disk-only snapshots (`engine::snapshot`, `vm.snapshot`, `snapshot.list`) | Done for shut-down VMs: overlays made with `qemu-img create -u` (size from the header vmcraft reads, so qemu-img never opens a backing file); a failure undoes every step. A crash between saving the tree and the spec is reported by `vm.verify`; repairing it comes with M1.6 |
| M1.4 Snapshots of a running VM (`engine::snapshot::take_running`) | Done: paused for the moment of the snapshot; memory saved with `file:` migration (QEMU 8.2 or newer, else skipped with the reason, or refused if asked for); every disk moved in one QMP transaction; checked on real QEMU that later writes land in the new overlay. Reverting to a snapshot's memory comes with M1.6 |
| M1.5 Suspend and resume (`vm.suspend`, `vm.discard-state`, `launcher::resume`) | Done: state saved to `suspend/memory.state`, made to count by `suspend/info.json`; Power On resumes (QEMU started with `-S -incoming defer`, state loaded, saved state deleted before the guest runs); snapshots refused while suspended; checked on real QEMU that the guest's memory comes back as it was |
| M1.6 Revert, delete and merge | Done: bundle lock, journal and repair (Check Files, Power On, Take Snapshot, Revert and Delete repair first); `snapshot.revert` (memory snapshots resume, checked byte for byte on real QEMU); `snapshot.delete` (dependents rebased in safe mode, then the snapshot removed; an interrupted deletion is finished, not undone; data patterns checked through every chain). Deleting a snapshot the running VM's current state is built on is refused; live `block-stream` jobs are deferred |
| M1.7 Templates (`engine::template`, `vm.make-template`, `template.list`, `template.to-vm`) | Done: a `template` flag in the spec (written only when set); the engine refuses to start, snapshot, revert or delete snapshots of a template, and the UI greys those out; Make Template keeps the disks and snapshots, or flattens each chain into one image (`qemu-img convert`, under the undo journal) and removes the snapshots; Convert to VM turns it back (M1.8 will refuse it while linked clones exist) |
| M1.8 Clones (`engine::clone`, `engine::linked`, `vm.clone`) | Done: full clones (each disk's whole chain copied into one standalone image; new id, name and MAC addresses, UEFI variables copied, fresh TPM, no snapshots; suspended source refused; a failure removes the half-made clone) and linked clones of templates (`linked`: overlays whose lowest image stores the marker `template:<id>/<disk>`; the template is found in the library by id and checked each time; every chain is handed to QEMU and `qemu-img` whole, as `json:` names; snapshots of a linked clone, deleting them included, and a crash part-way through; the template records its clones and Convert to VM is refused while one is built on it; a linked clone becomes a template only flattened). New VM from template is `vm.clone` on a template, in the CLI and REST API like every command |
| M1.9 Interface (`ui-egui::dialogs`) | Done: Take Snapshot (name, description, include memory), the Snapshot Manager (the tree with "You are here", Take, Revert and Delete after asking, Clone; it comes back after each), the Clone wizard (full or linked, name, folder; a snapshot can be cloned, also while the VM runs, through `vm.clone`'s new `snapshot` argument), Make Template (keep or flatten), Suspend and Resume on the toolbar, VM menu and summary page (whose buttons follow the state: running or off, suspended, template), and "(template)" in the library. **Deferred:** job progress in the status bar. Every backend call is synchronous today, so there is nothing to show progress of; it comes with the host agent's job API (long commands run as jobs the window polls), needed by M7 moves at the latest |
| M2.1 Guest agent channel (`qmp::ga`, the agent port in `cmdline`) | Done: every VM has the guest agent's virtio-serial port on `agent.sock`; `GuestAgent` syncs with `guest-sync-delimited` and treats the guest as hostile (caps, one deadline per call); `guest-ping`, `guest-info`, `guest-network-get-interfaces`; `vm.status` reports `guest_agent` from `query-chardev`, without waiting on the guest. The new device set is device layout 2: suspends and memory snapshots record their layout, and older saved states are refused on resume and left unloaded on revert. Not yet tested against a real `qemu-ga` (no guest image with one here); M2.9 adds that test |

Waiting on: the ArtCraft maintainers' reply (asked 8 Dec 2026).
