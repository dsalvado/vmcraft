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

## Done

Step 0 (skeleton): see status.md.
