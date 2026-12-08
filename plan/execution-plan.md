# Execution plan

The milestones, estimates and reasoning are in `docs/design-doc.md` ("v1.0 release
plan"). This file breaks the current milestone into tasks, one task id per commit.

## M0: foundation (about 3.5 developer-months including the UI shell)

| Id | Task | Depends on |
| --- | --- | --- |
| M0.1 | Versioned VM spec (`spec` crate, low): CPU, memory, firmware, disks, NICs, TPM; serde with a schema version and upgrade path; validation that treats input as hostile | – |
| M0.2 | VM bundle format: folder with spec, qcow2 disks, UEFI vars, swtpm state; import refuses paths outside the chosen folder | M0.1 |
| M0.3 | QMP client (`qmp` crate, low) on the `qapi` crate: connect, capabilities, typed commands and events, timeouts, hostile-reply tests | – |
| M0.4 | QEMU launcher (`engine`): build the command line from a spec, start OVMF and swtpm, connect QMP, stop cleanly | M0.1, M0.3 |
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

## Done

Step 0 (skeleton): see status.md. M0 (foundation, M0.1 to M0.11): done 8 Dec 2026, see
status.md.
