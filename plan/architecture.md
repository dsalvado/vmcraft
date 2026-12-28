# Architecture

The full design is in `docs/design-doc.md`. This file records how the code is laid out.

## Layers

Every crate declares its layer in `Cargo.toml` (`[package.metadata] layer = ...`), and
`cargo xtask layers` checks that crates only depend on their own layer or a lower one,
and that nothing below the UI layer uses egui.

| Layer | Crates (now and planned) | May use |
| --- | --- | --- |
| low | `vm-core` (branding, shared types), `release-verify`, `spec` (VM spec), `bundle` (VM bundles), `qmp` (QMP client), `net` (network registry), `dhcp` (DHCP server), `switch` (private networks' switch), `netd` (network helper: protocol, checks, steps), `seed` (cloud-init seeds, SSH keys), `secrets` (the OS keyring), `rfb` (VNC client), `openpgp-verify` (publishers' signatures), `usb` (the host's USB devices, from sysfs), `isolation` (what the host offers for isolating VMs, from sysfs and procfs), `package` (move packages), `ovf` (OVF and OVA files, read and written), `logging` (the programs' log, on craft-libs' logger) | std and small libraries |
| engine | `engine` (QEMU launcher, command registry), `agent` (control channel) | low |
| ui | `ui-egui` (main window, on craft-ui), planned `mcp` | engine, low, egui and craft-libs |
| app | `apps/desktop` (binary `vmcraft`), `apps/cli` (binary `vmcraft-cli`), `apps/agentd` (binary `vmcraft-agent`), `apps/netd` (binary `vmcraft-netd`), planned `apps/web` | everything above |
| tool | `xtask`, `bench` (speed checks, PERF.6) | anything; nothing depends on it |

Crates marked `wasm = true` in `[package.metadata]` are built for
`wasm32-unknown-unknown` by `cargo xtask ci`, because the web build shares them.

## The interface

`ui-egui` draws the main window on craft-ui (craft-libs) and never runs the engine itself:
every control fires a command id, and a `Backend` runs it. The desktop app's backend is the
host agent, or an engine in its own process when no agent runs (its VMs stop when the app
quits). `ui-egui` doesn't depend on `engine` (only its tests do), so the web build can use
it over the REST API later.

- Commands come from the backend's `describe` list plus the interface's own (`UI_COMMANDS`:
  close tab, show library, About, and dialogs planned for later milestones).
- A control is enabled only when its command is implemented and can run now. Otherwise its
  tooltip says why: "Not yet implemented (planned for M1)", "Select a VM first", or, for a
  command that needs a form the app doesn't have yet, "use `vmcraft-cli …`".
- Release builds hide commands planned after v1.0 (M10 and later, `v1.1`, "after v1.0":
  `commands::in_this_release`). Development builds with `VMCRAFT_PREVIEW=1` show
  everything and add a sample VM to the library. `ui-egui/tests/release.rs` (M9.8) reads
  `plan/execution-plan.md`: an unbuilt item a release build still shows must name a task
  of this release whose row isn't marked done, so a task finished with its item unbuilt
  fails CI instead of reaching a release as "Not yet implemented".
- `ui-egui/tests/bindings.rs` checks that every menu, toolbar and page control is bound to a
  known command id, and that interface ids never collide with engine ids.
- Dialogs (`ui-egui::dialogs`: Take Snapshot, the Snapshot Manager, Clone, Make Template,
  confirmations) only gather arguments: each answers with an `Outcome`, and the window runs
  the command it names through the backend like any other control, then reads the library
  and the VM's state again. A dialog opened from the Snapshot Manager brings it back when
  it closes. Tests drive dialogs through `Vmcraft::dialog`, `accept_dialog` and
  `manager_action` (`ui-egui/tests/snapshots.rs`).
- The summary page's buttons follow the VM's state: power controls and snapshots for a VM
  that is running or off; Resume and Discard Saved State when suspended; Clone and
  Convert to VM for a template. Resume runs `vm.power-on`, which restores the saved state.
  They are drawn as links down the left column (UI.5), over folding sections (craft's
  `Section`): Devices, whose lines open Settings at the same entry (the Hardware list has
  the summary's order; shared folders open the Options page), Description, a text field
  that runs `vm.describe` when it loses focus (the only form of that command, so
  `Commands::state` lets it through), and Virtual machine details (`hardware::details`
  and `hardware::history`: `vm.info`'s `dates` and `snapshot.list`'s current snapshot,
  read with it). When a VM's console closes, its last picture (a texture handle) is kept
  for the eight newest VMs and shown dimmed while the VM is off.
- The library (UI.2) is a flat list (`look::pick_list_with_menu`, which also reports the
  row whose context menu was asked for) under a search field and a `Segmented` filter.
  The window keeps the library in `library.list`'s order with favorites moved first, and
  the list shows the positions left after the search and filter. A right-click brings
  the VM's tab to the front, so the context menu (`menus::LIBRARY_MENU`, drawn with
  `MenuItem::command`) runs the same commands, with the same states, as the VM menu.
  `vm.rename` and `vm.delete` open a dialog first (Rename, a Confirm); after
  `vm.delete` the window closes the VM's tab and forgets its console page, last screen
  and copied-password mark.
- Starts go through `launcher::Boot` (`Normal` or `Firmware`). The second QMP monitor
  (`keys.sock`) presses one key for a while: Enter on an unattended install's first
  boot, Esc on a UEFI VM's Power On to Firmware; `Launch::boot_menu_wait` puts
  `-boot menu=on,splash-time=…` on the command line. The window treats a VM whose
  `vm.status` state is `paused` as running (QMP's `running` is off while paused) and
  keeps `paused` on its tab for Pause's check mark and the summary's state.
- The console's commands (UI.4) are in `engine::commands::screen`: `vm.screenshot` has
  QEMU write its PNG (`Running::screendump`) inside the VM's private runtime folder,
  then the engine reads it back (checked: PNG signature, at most a 16384² screen) and
  writes the user's file through a temporary file renamed over it. `vm.tools-reminder`
  sets the spec's `tools_reminder_off`, which snapshot reverts keep, like the
  description. In the window, `Scale::Stretch` fills the room; `Capture::grab` starts a
  capture without a click; `Pick::Save` asks the native Save dialog; the thumbnail bar
  is the shell's bottom slot.
- The Tabs menu (UI.6) is `menus::menu_bar_with_tabs`: the window makes the menu bar
  again whenever its open tabs' names change, listing them as `tabs.show-N`. New Window
  is an opener the app gives (`Vmcraft::with_window_opener`); the desktop app starts
  its own program again.
- `engine::commands::machine` (UI.7) holds `vm.scan` (a bounded walk: `SCAN_DEPTH`,
  `SCAN_FOLDERS`, `SCAN_FOUND`; directory entries' own types, so links are never
  followed) and `vm.upgrade-machine`, whose enabled check says why a VM can't move to
  a newer machine version.
- `engine::commands::options` (UI.8) holds the VM's options (`spec::VmOptions`, kept
  across snapshot reverts) and what follows a stop: `after_stop` reverts or snapshots as
  the options say, from `vm.power-off` and from `Engine::reap_exited`, which also runs
  `options::tick` at most every 30 seconds (automatic snapshots, guest clock sync).
  The window's Options panes are `ui-egui::settings::options`.
- `engine::autologin` (UI.8) sets Windows' automatic logon through the guest agent: a
  PowerShell script written to the guest's temporary folder, holding no secret, reads
  the account and password from its standard input (`guest-exec`'s `input-data`),
  stores the password as the LSA secret `DefaultPassword`, sets Winlogon, and deletes
  itself. The password stays on the host only in the keyring (`autologin-password-<id>`,
  removed with the VM).
- `engine::encryption` (UI.8): an encrypted disk is qcow2 with LUKS (`Disk::encrypted`);
  the VM's random key is only in the keyring (`disk-key-<id>`) and reaches `qemu-img`
  and QEMU as a private file (a `secret` object with `file=`), never on a command line.
  `vm.encrypt`/`vm.decrypt` (`commands::encrypt`) are jobs that save the spec after
  each disk. `encryption::blocker` refuses what would need plain images.
- `engine::commands::disks` (HW.2): `vm.disk-add`, `vm.disk-remove`, `vm.disk-grow`
  on a shut-down VM. A disk's id is `diskN`; its image `disks/<id>.qcow2` (a free name).
  Removing never deletes an image a snapshot's spec names.
- `engine::commands::nics` (HW.3): `vm.nic-add`, `vm.nic-remove`; what an adapter
  connects to is resolved by `network::attachment`, shared with `vm.network`.
- `ui-egui::look::theme` (UI.10a): the window's own theme (`look/theme.json`, craft's
  theme format), scoped over the whole window.
- `ui-egui::look::sizes` (UI.14): the window's own size overrides (`look/sizes.json`,
  craft's `AppSizes`), given to every frame through the root env (`Vmcraft::root_env`,
  which tests hand to their fixture): library rows 19, menu rows 22, lists 21, body text
  12.5. The toolbar draws its icons in craft's tool role (`size.icon.md`).
- `ui-egui::look::tabs` (UI.15): the VM tabs as folder tabs, painted around craft's
  tab strip from its `tab_rects`: the tabs not shown grey and outlined, the tab shown
  white with the accent along its top and open into the page; the strip draws in
  `look::theme::tabs_scope` (the theme with `surface.panel` white).
- `ui-egui::frame` (UI.10b): the window's top row, vmcraft's mark and the power button's
  glyphs (drawn in code, `Glyph`); the row itself is `Vmcraft::menu_ui` and `toolbar`,
  from `menus::TOOLBAR_POWER`, `TOOLBAR` and `TOOLBAR_END`.
- `ui-egui::library` (UI.10c): the library's tree ("This computer" over its VMs, craft's
  list as a tree) and vmcraft's VM icon (`VmGlyph`, with the running marker).
- `ui-egui::home` (UI.10d): the Home tab's heading, tiles (`TILES`, the same commands as
  `menus::HOME`, pictures drawn in code) and the white page under the tabs.
- `ui-egui::settings::processors` and `ui-egui::settings::memory` (UI.9): the
  Processors pane's cores, nesting and counters, and the Memory slider's markers.
  `engine::host_sound` (UI.9) lists this computer's sound devices by running `pactl`.
  `vm.disk-compact` (UI.9, in `engine::commands::disks`) rewrites a disk's current
  image through `engine::disk::compact` (or `encryption::compact`) as a job.
- `ui-egui::settings::edits` (UI.11): the changes in Settings not applied yet
  (`NetworkSettings::edits`, each with the command that applies it), the question asked on
  Close, and carrying them over when Settings is read afresh (`keep_edits`).
- `ui-egui::closing` (UI.11): the question before the window closes with VMs running.
  `Vmcraft::close_requested` decides (the app's `ShellApp::close_requested`), and
  `Backend::vms_outlive_window` says whether the VMs can go on without the window.
- `ui-egui::settings::devices` (HW.5): Settings › Hardware's Add Hardware pane, Remove,
  and each disk's pane (Expand, Remove Disk); they only run `vm.disk-*`, `vm.cdrom-*` and
  `vm.nic-*`.
- `Bundle::lock` is a `flock` tried again for up to `LOCK_PATIENCE` (half a second): a
  child that another thread is starting holds a copy of the lock file's descriptor from
  fork to exec, so a lock just let go can look held for a moment.
- Command parameters that take several lines use `ParamKind::Paragraph` (new lines and
  tabs allowed, other control characters refused); `Text` stays one line.
- The summary page's Network panel (`ui-egui::network`, M2.11a) reads `vm.addresses` when
  the VM's tab comes to the front, after each command, on Refresh (bound to
  `vm.addresses`), and every 5 seconds (egui's clock, so the web build works) while an
  adapter of the running VM waits for an address. It shows each adapter's network, its
  addresses with their source and a Copy button, its NAT port forwards with the `ssh`
  command to copy, and the hint for one still waiting; every string from the report is
  cut to a fixed length. Connect Now sends `vm.connect` with `terminal: true` and toasts
  the command or what it waits for. Copy IP Address (`edit.copy-ip`, an interface
  command) copies the address Connect now would prefer: host-only and NAT networks
  first, IPv4 first. Copies go through craft's clipboard handle, never egui's
  `copy_text`. `Vmcraft::command_input` gives tests the catalog the driver hands the
  runtime, so command buttons have their labels in a fixture (`ui-egui/tests/network.rs`).
- VM Settings (`ui-egui::settings`, M2.11b; pages since M6.8) has two pages, Hardware
  (network adapters, CD/DVD drives (HW.1: the disc's path, a path with Browse, Put In
  and Eject through `vm.cdrom`, also while the VM runs, and Remove Drive through
  `vm.cdrom-remove` while it is shut down), displays, sound, and the VM's USB rules with
  an auto-connect checkbox and Remove each) and Options (clipboard; Start with this computer: on/off,
  order, delay, wait for the guest agent, applied with `vm.autostart`, changeable while
  the VM runs; Shared folders: each with its host folder, read-only, missing or not and
  its guest path, Add Folder with a typed path, an optional name and read-only
  (`vm.share-add`), Remove (`vm.share-remove`), Mount in the Guest Now while it runs
  (`vm.mount-shares`), and what they turn off). It comes back on the same page and pane
  after each command. It is built from `vm.info` (adapters and forwards; the spec's autostart,
  shared folders and USB rules), `network.list`, `host.setup-status` and `vm.shares`. Each adapter's choices are the VM's
  own NAT, each of this host's networks with its kind in words, a one-line description
  and its subnet, a line for each kind with no network yet (pointing to the Virtual
  Network Editor), and Not connected. Host-only, NAT and bridged networks are greyed
  with the reason while the network helper isn't running, and Install System Components
  (`host.setup`) is offered when the setup can run. Connect, Add Forward and Remove each
  answer with one command (`vm.network`, `vm.forward-add`, `vm.forward-remove`); the
  window runs it and opens the dialog again, read afresh, on the same adapter, while an
  answer the dialog refuses (a bad port) stays in it as a message. A running, suspended
  or template VM shows its settings without letting them change. Tests answer it through
  `Vmcraft::answer_dialog` (`ui-egui/tests/settings.rs`).
- Removable Devices (`ui-egui::devices`, `vm.removable-devices` in the VM menu, M6.8)
  is built from `host.usb` and `vm.usb`. Each device of this computer shows its name,
  ids, port and speed, who has it (this VM, another VM by name, or this computer),
  whether it is allowed for VMs, and a warning for input devices. Its buttons: Connect
  (`vm.usb-attach`, while the VM runs and nobody has it), Disconnect (`vm.usb-detach`),
  Allow (`host.usb-allow`, with the serial when the device has one, so only that
  device; polkit asks for the password), and Connect automatically (`vm.usb-rule-add`
  with the device's name as label, or `vm.usb-rule-remove`). It comes back read afresh
  after each. The status bar names the VM in front's connected USB devices and shared
  folders (`devices::status_line` over `vm.usb` and `vm.shares`), read with its status.
- The Virtual Network Editor (`ui-egui::editor`, `edit.network-editor`, M2.11c) is built
  from `network.list`, `host.adapters` and `host.setup-status`. It lists this host's
  networks in words (kind, subnet, DHCP, the host adapter of a bridged one, the VMs using
  each) with a New network entry, and a form below: name and kind only for a new one;
  the subnet (blank is a free /24 for NAT and host-only, none for private) and DHCP; for
  bridged networks Automatic or one of the host's adapters, with those it refuses (Wi-Fi
  and the like) greyed with the reason. Create or Save answers `network.create` or
  `network.edit`; the window runs it and opens the editor again on that network, or, if
  the engine refused it, brings it back as it was. Delete is refused while a VM uses the
  network, and otherwise asks through a Confirm before `network.delete`, coming back to
  the editor either way. Install System Components is offered as in Settings.
  `host.adapters` lists the physical adapters (`netd::system::Interfaces::physical`: a
  `device` link, not vmcraft's own) with whether bridging to each is allowed and which
  has the default route; other hosts get an empty list.
- New Virtual Machine (`ui-egui::new_vm`, M2.11d) is the first form for `vm.create`, which
  the command registry lets the app run (it no longer points to the CLI). Its defaults
  (the folder for new VMs, `~/vmcraft`, and the cloud-init account name) come from
  `host.info`, because the web build can't see the host. cloud-init is opt-in: the
  checkbox appears only for a disk image and a non-Windows guest, and is off until
  ticked. A refused request brings the form back as it was; a made VM opens in its tab.
  M5.7 makes it a wizard (`Mode::{Typical, Custom}`, `Page::{Kind, System, Source,
  Account, Hardware, Summary}`; Hardware only in Custom). It is given `catalog.list` with
  `host.info` when opened, and never calls the backend itself: `take_request` hands the
  app one command (`catalog.download`, `catalog.cancel-download`, or `catalog.downloads`
  every second while the chosen image downloads, timed with egui's input time so the
  web build works too) and the app passes the reply to `answer`. Choosing a catalog OS
  fills its defaults (and the name, unless the user typed one); a catalog cloud image
  sends `cloud-init` either way, a Windows ISO sends `unattended`, and the account page's
  own password goes as `password` (kept in a `Secret` that is wiped on drop and prints as
  `***`). Picking a footer button closes a craft dialog, so Back and Next reopen it.

## Library

The library (`engine::library`) is the list of VMs the user has opened or made, kept in
`$XDG_DATA_HOME/vmcraft/library.json` (else `~/.local/share/vmcraft/library.json`). Bundles
stay where they are; the library only remembers their folders, ids and names.

- `vm.open` adds a bundle (it must open as one); `vm.create` and `vm.import` add the VM
  they make, and report a library problem in their result rather than failing, since the
  VM exists either way. `library.list` lists the VMs, with whether each bundle is still
  there (`present`) and running; `library.remove` takes one off and never touches files.
- Paths are canonicalised, so one bundle has one entry however it was named.
- Every front end shares the file: it is read again before each change and replaced
  atomically (a temporary file in the same folder, synced, then renamed), mode 0600 in a
  0700 folder.
- It is read as hostile: capped at 4 MiB and 10,000 VMs, versioned, unknown fields
  refused, relative paths dropped. A file that can't be read, or is from a newer
  vmcraft, is reported and left alone, never replaced by an empty library.
- Tests that run the binaries set `XDG_DATA_HOME` to their temporary folder, so they never
  write the developer's own library.

The desktop app's File › Open asks for the bundle folder with the native dialog
(`craft::dialogs`, the XDG portal on Linux) through `ui_egui::backend::FolderPicker`; the
web build has no picker, so Open is disabled there and points to `vmcraft-cli vm open`.

## Names

Crates have generic names so the product can be renamed cheaply; the product's name,
app ID, folder names and URL scheme live only in `vm-core::branding`. (`core` itself is
not used as a crate name because it would shadow Rust's built-in `core` crate.)

## Rules the code follows

- No `unsafe` (`forbid`), and no `unwrap`, `expect`, `panic!`, `todo!`, `unimplemented!`
  or unchecked indexing outside tests (clippy, denied in `Cargo.toml`).
- Everything from outside is hostile: QMP replies, guest agent data, bundles, API
  requests, release files.
- Every user-visible action is an engine command; the UI, CLI, JSON channel and MCP
  server all go through the registry.

## Release signing

`SHA256SUMS` is signed with Ed25519 (`packaging/sign-release.sh`); `release-verify`
checks the signature, then the files. vmcraft has no updater: craft-launcher installs
and updates it. See docs/RELEASING.md.

## VM spec

`spec::VmSpec` is the source of truth for a VM, in vmcraft's own terms rather than QEMU
flags. It is JSON with a `spec_version`; `VmSpec::from_json` caps the size, refuses
unknown fields, upgrades older versions one step at a time (`upgrade.rs`), refuses newer
ones, and validates every value, reporting all problems with their field. Disk files are
`BundlePath`s, which can't leave the bundle folder and avoid names Windows and macOS
refuse. A real spec of each version is kept in `crates/spec/tests/data` and never edited.
Enum variants with no data are written as empty structs (`Bios {}`, `Disconnected {}`)
because serde ignores unknown fields beside unit variants of tagged enums.

Version 2 (M2.2) names networks instead of host details. An adapter is on the VM's own
NAT (`nat`, with its port forwards: protocol, host address defaulting to 127.0.0.1,
host and guest port; at most 64, no two on one host address and port), on a named
network (`nat-network`, `host-only`, `private`, `bridged`, each with `network`), or
`disconnected`. The upgrade from version 1 turns a bridged adapter's optional
`host_adapter` into the network `bridged` (version 1 bridged VMs could never start).
The ids `scsi0` and those with `_` are vmcraft's own and refused in specs.

Later optional fields are written only when they differ from their default, so older
specs read unchanged: `template`, `clipboard`, `microphone` (false) and `displays` (1,
at most `spec::MAX_DISPLAYS`, 4).

Version 4 (M8.1, 20 Dec 2026) turns `isolation` from a preset's name into settings,
intent only, never this host's core or node numbers: `dedicated_cores` (each vCPU on a
whole host core of its own), `emulator_core` (QEMU's other threads on one more core;
needs dedicated cores), `numa_bind`, `huge_pages` (`2m` or `1g`; the memory must be a
whole number of pages), `cache_share` (RDT; needs dedicated cores), `cpu_weight` (1 to
10000) and `cpu_limit_percent` (1 to 100 per vCPU; not with dedicated cores), and
`saved`, the settings a VM had before it was switched to Regular (only while Regular,
never nested). The preset is worked out, not stored (`Isolation::preset`): Regular is
no setting but a weight, Isolated is `Isolation::isolated()` with any weight, anything
else Custom; `to_regular` and `to_isolated` switch, keeping the weight and the saved
settings. A disk gains `limits` (`iops`, `mib_per_sec`, at least one) and an adapter
`sr_iov`, allowed only on a bridged network (a virtual function where the host has a
free one, the bridged network otherwise). The upgrade turns `"regular"` (every version
3 spec) into no field and `"isolated"` (never written) into the preset. Until each
setting is applied at start (M8.4 to M8.9), `engine::isolation::not_built` refuses to
start a VM that asks for it, naming the settings; `vm.info` reports the preset as
`isolation`.

## Isolation on this host (M8.2)

The `isolation` crate (low layer) reads facts only, never changes the host:
`Report::read(&Roots)` takes `/sys` and `/proc` (`Host::sysfs` and `Host::procfs`, a
test's folders in tests) and gives the online threads, cores with their SMT siblings and
node, `isolcpus` and `nohz_full`, NUMA nodes (CPUs, memory, their huge page pools), the
host's huge page pools, resctrl (`cat_l3` and `mba` in the first processor's flags,
resctrl in `/proc/filesystems`, where it is mounted, groups and CLOSIDs), the cgroup v2
controllers of this process's cgroup, the IOMMU (IOMMU groups), the CPU vendor, SR-IOV
adapters (`sriov_totalvfs` under `/sys/class/net`) and whether process 1 is systemd.
Everything is hostile: files capped at 4 KiB (tables 256 KiB), CPU lists checked and
capped at CPU 8192, folders at 4096 entries, a cgroup path or mount point with `..`
refused, more free pages than reserved refused, names checked. `parse_cpulist` and
`format_cpulist` read and write the kernel's lists.

`engine::isolation::features` turns the report into nine features (`dedicated-cores`,
`numa`, `huge-pages-2m`, `huge-pages-1g`, `cache-share`, `cpu-weight`, `disk-limits`,
`sr-iov`, `host-cores`), each `available`, `needs-setup` with the step (mount resctrl,
turn on the IOMMU with `intel_iommu=on` or `amd_iommu=on` by the CPU's vendor, run VMs
through the agent's service for the `cpu` controller) or `not-here` with the reason;
on hosts other than Linux every one is `not-here`. `host.isolation` (read-only, polled
at trace level) returns `{features, host}`, and `host.info` carries it as `isolation`.

## Holding cores and huge pages (M8.3)

`engine::isolation::place` (pure, in `isolation/place.rs`) places a VM whose settings
reserve something (`Isolation::reserves`) around the holds of other running VMs, on
the host the M8.2 report describes. Cores are taken whole: a VM's virtual CPUs fill a
core's threads, so 3 vCPUs on a 2-thread host take 2 cores, and SMT siblings never go
to two VMs. One core always stays with the host. Cores the kernel isolates come first
and CPU 0's last; QEMU's own threads (`emulator_core`) get the last core taken. With
NUMA binding on a host of several nodes, every core and huge page comes from one node,
tried in order of free cores; without dedicated cores, binding picks the node with the
most free memory. Huge pages count against the pool (the node's when bound) less what
other holds take from it, and a cache share needs a free resctrl group, less those
other holds use. Each refusal says what was needed and what is free ("This VM needs 3
cores; 2 of 4 cores are free, and one always stays with this computer.").

`engine::isolation::take` runs in the launcher right after the VM's runtime folder is
made and locked, under `isolation.lock` in the runtime root (so two starts never take
the same cores): it removes an earlier run's hold, reads the host, gathers the other
holds, places the VM and writes its `Hold` (`vm`, `name`, `cores`, `emulator`, `node`,
`huge_pages`, `cache_share`) to `isolation.json` in the runtime folder, mode 0600. A
refusal is `LaunchError::Isolation`. `held` reads the holds of every runtime folder
whose lock is held, by this engine or another process, so a hold is released however
its VM stops (the lock goes with the process) and a restarted agent sees the holds of
VMs still running elsewhere; a hold naming another VM than its folder, or not a hold,
is ignored. `RunningVm::hold` keeps it for M8.4's pinning, and `host.isolation` lists
the holds (`held`: VM, name, cores and emulator core as CPU lists, node, huge pages,
cache share).

## Dedicated cores (M8.4)

A VM whose hold has cores starts with `-S` (`Launch::paused`, also set by `-incoming`
on a resume). Once QMP answers, `RunningVm::pin` reads the virtual CPUs' thread ids
from `query-cpus-fast` and the tasks of QEMU, swtpm and every virtiofsd from
`/proc/<pid>/task`, and `isolation::pin::plan` gives virtual CPU `i` the `i`th of the
hold's host threads (one core's threads after another) and every other task the
emulator core, or the VM's own cores without one. `pin::apply` sets each with
`sched_setaffinity` (rustix's `thread` feature, no root); a thread that ended is
skipped, any other failure fails the start (`LaunchError::Isolation`), since a half
pinned VM isn't isolated. Then a fresh start continues (`cont`); a resume stays paused
for its caller as before. The VM's log says where each virtual CPU went. Threads made
later inherit their creator's pinning, so they never leave the VM's cores, but some
belong elsewhere (KVM's `kvm-nx-lpage-recovery` worker is made in QEMU's process when a
virtual CPU first runs and inherits that CPU's single host CPU): `RunningVm::repin`,
called by the engine's reaper between commands, moves tasks not pinned yet to the
emulator core. The guest's CPU layout (`-smp`) stays the spec's whatever cores it got,
because saved states and snapshots with memory load only with the layout they were
saved with. `not_built` no longer refuses dedicated cores and the emulator core.

## Memory: huge pages and NUMA binding (M8.5)

When a hold has huge pages or a node, the guest's memory is an object
(`cmdline::memory_backend`) under the name a saved state knows it by: `shared_mem`
with shared folders (as before), else the machine's own default (`pc.ram` on q35,
`mach-virt.ram` on virt), so a VM suspended without a backend resumes with one. Huge
pages are a hugetlb memfd (`hugetlb=on,hugetlbsize=2M|1G,prealloc=on`, one
preallocation thread per vCPU up to 16), shared when virtiofsd needs it; a node adds
`host-nodes=N,policy=bind`, and without huge pages or shares the backend is
`memory-backend-ram`. A QEMU built without libnuma refuses binding with its own
message; `packaging/build-qemu.sh` builds with it (`--enable-numa`, 21 Dec 2026), as
distributions do. Only hosts of several nodes ever bind.

Pages are reserved through `netd` (protocol 5, `netd::hugepages`): `hugepages.allow
{mib}` (action `isolation.configure`, administrator, kept a few minutes) sets how many
MiB vmcraft may hold in pages it added; `hugepages.reserve {size_kib, node, count}` and
`hugepages.release {size_kib, node, keep}` (action `isolation.reserve`, no password)
add to the host's or a node's pool within that, and give back what vmcraft added
beyond `keep`, reporting what is `left` in use. `hugepages.status` needs no permission.
The helper writes `nr_hugepages` and reads it back (the kernel may add fewer), and
keeps what it added in `hugepages.json` beside the bridges with the boot id: a record
from another boot is cleared, since a restart empties the pools, and pages an
administrator or the kernel's command line reserved are never given back.

`engine::isolation::take`, when placing fails, places again as if the pages were there
(`place_unchecked`), asks `isolation::pages::reserve` for the pages lacking in that pool
(raising the allowance first when the helper refuses for it, which asks for an
administrator's password, as allowing a bridged adapter does), reads the host again and
places for real; a refusal says why more couldn't be reserved. The engine notes the
pools of each VM it stops (`take_running`, the reaper, `shut_down_all`) and gives back
what vmcraft added beyond what other running VMs hold (`isolation::give_back`), asking
again between commands while the stopped QEMU still holds them, for a minute at most.
`host.allow-huge-pages {mib}` sets the allowance; `host.isolation` adds
`huge_pages_allowance` from the helper (`host.info` doesn't, to stay cheap).

## CPU weights and disk limits (M8.6)

`engine::isolation::cgroup` gives each VM a cgroup of its own when the engine runs in
a systemd unit that delegates its cgroup: the agent's service has `Delegate=yes`. On
systemd 255 a user unit's delegated cgroup carries no `user.delegate` mark, so a unit
counts as delegated when its cgroup is a `.service` owned by this user with the `cpu`
controller (systemd gives both only to delegated units). At the first start in a run,
`prepare` moves every process in the unit's group to a leaf, `agent/` (cgroup v2 hands
controllers to children only from groups holding no processes), writes `+cpu` to the
unit's `cgroup.subtree_control` and clears empty `vm-*` groups an earlier run left.
`join` makes `vm-<id>/` with `cpu.weight` (the spec's, or 100) and `cpu.max`
(`<percent × 1000> 100000`, or `max`), and moves QEMU, swtpm and virtiofsd into it right
after QEMU starts; `RunningVm`'s drop removes it once they are reaped. Every VM gets a
group, so VMs share CPU time by weight rather than by thread count. Anywhere else (a
desktop session, an older service file) a VM asking for a weight or limit still
starts, and its log says why they are off; `host.isolation`'s `cpu-weight` feature says
the same (`cgroup::why_not`). A service installed before M8.6 gets `Delegate=yes` from
`--install-service`, applied at its next restart.

A disk with `limits` gets a throttle group of its own (`-object throttle-group`, id
`d<n>tg`, `iops-total` and `bps-total`) and a `throttle` filter node `d<n>t` above its
image node; the device's `drive` is the filter. The image node keeps its name, so live
snapshots still put their overlay on it, under the filter, and the virtio-blk I/O
thread keeps the image's name. The cgroup `io` controller isn't used: systemd doesn't
delegate it to users.

## Cache and bandwidth shares (M8.7)

An isolated VM with `cache_share` gets a resctrl group of its own through `netd`
(protocol 6, `netd::resctrl`). An administrator turns shares on once (`cache.allow`,
action `isolation.configure`); then `cache.join {vm, cores, host_cores, pids}` and
`cache.leave {vm}` (action `isolation.reserve`, no password) make and remove the
group `<DIR_NAME>-<vm id>` under the resctrl mount. A VM's share is in proportion to
its cores (with its emulator core) of the host's: that many of the last-level cache's
ways, at least `min_cbm_bits`, and a memory-bandwidth cap of the same part, rounded up
to `bandwidth_gran` (Intel's percentages and AMD's steps alike; a mount with
`mba_MBps` isn't capped). Groups' ways are packed from the top of the cache and the
default group, where every other program runs, keeps the ways below them, so nothing
else fills a VM's ways; every join and leave lays the groups out again (the default
group's mask is written first when it shrinks and last when it grows), and the default
group gets every way back with the last group. A cache split into code and data (CDP)
isn't shared.

netd puts only processes of the caller's own (`Uid:` in `/proc/<pid>/status`, real and
effective) in a group, every thread they have; only the caller (or root) removes it.
It records the allowance and each group's share in `resctrl.json` beside the bridges;
at its start (`tidy`) it drops groups that are gone or empty, removes vmcraft groups it
has no record of, and lays the rest out again. Groups whose processes are gone are also
pruned at each join. The processor's facts are read before vmcraft changes the default
group, and again once no group is left.

The engine joins after pinning and before the guest runs (`RunningVm::share_cache`); a
failure stops the start with the reason, and when shares aren't allowed yet it asks for
an administrator's password first, as huge pages do. Threads made later inherit the
group. `RunningVm`'s drop leaves it. `host.isolation` adds `cache_shares` (the
helper's status). With M8.7 every setting of the Isolated preset is applied; only
SR-IOV adapters (M8.8) are still refused at start.

## Keeping the host off VMs' cores (M8.9)

Off by default. The VMs run under the user's service, inside `user.slice`, and cgroup
v2 never lets a group use CPUs its parent lacks, so limiting `user.slice` alone would
lock the VMs out of their own cores (decided 21 Dec 2026: move the VMs out). When an
administrator has turned it on (`cores.enable`, action `isolation.configure`;
`host.keep-host-off-cores` in the engine), each isolated VM with dedicated cores asks
`netd` (protocol 7, `netd::hostcores`) as it starts, after pinning and its cache group:
`cores.keep {vm, pids, cpus, weight, limit_percent}` (action `isolation.reserve`, no
password). netd checks the processes are the caller's and the first is QEMU (`comm`
`qemu-system*`), that the CPUs are online and that the host keeps one; it makes a
transient systemd scope `<DIR_NAME>-vm-<id>-<pid>.scope` under `<DIR_NAME>.slice`
(`busctl call ... StartTransientUnit` with `PIDs`, `AllowedCPUs`, `CPUWeight` and
`CPUQuotaPerSecUSec`, as libvirt's `machine.slice` holds its VMs), which moves QEMU and
its helpers there, then limits `system.slice`, `user.slice` and `init.scope` at
runtime (`systemctl set-property --runtime <unit> AllowedCPUs=<the CPUs no such VM
holds>`). The VM's CPU weight and limit (M8.6) follow it into the scope; its group
under the agent's service is left empty and removed as before.

`cores.release {vm}` (from `RunningVm`'s drop) gives the VM's CPUs back; with no VM
left, `AllowedCPUs=` lifts the limits. netd also notices a QEMU that ended without
saying so: each VM is recorded with QEMU's start time (`/proc/<pid>/stat`), and the
server loop's tick every 5 seconds drops VMs whose QEMU is gone. At netd's start the
limits are lifted if a record (`hostcores.json`) says they were applied, and turning
the feature off lifts them at once; a scope goes by itself with its processes. A VM
the helper can't keep apart still runs on its own cores, and its log says why.
`host.isolation` adds `host_cores` (the helper's status). Not tried on this laptop's
real slices yet: the installed helper must be reinstalled and the feature turned on.

## SR-IOV network adapters (M8.8)

An adapter on a bridged network may be set to SR-IOV (`sr_iov` in the spec since
version 4). On a fresh start (`Engine::prepare_fresh_start`, used only by Power On), it
gets a virtual function of the network's host adapter instead of a macvtap, where the
helper has one free; anything else (no function free or turned on, an older helper, the
`vfio-pci` driver not loaded, a resume or a revert, whose saved state has the bridged
adapter) leaves it on its bridged network as usual, and the start's warnings say why.

- `netd::sriov` (protocol 8): `sriov.enable` (administrator's password,
  `network.configure`) turns on an adapter's functions, only on an adapter allowed for
  bridging, and again after each reboot (`sriov.json`). `sriov.open`, `sriov.link` and
  `sriov.release` (`isolation.reserve`, no password) take a free function: not held,
  not already `vfio-pci`, not up on the host, alone in its IOMMU group. The helper sets
  the adapter's MAC on it (`ip link set <adapter> vf <n> mac`), binds it to `vfio-pci`
  (`driver_override`, `unbind`, `drivers_probe`), gives the caller
  `/dev/vfio/<group>` (mode 0660, group root) and raises the caller's
  `RLIMIT_MEMLOCK` to the VM's memory and 1 GiB (`prlimit`), which VFIO pins and QEMU
  inherits. A cable is a function's link state (`vf <n> state auto|disable`). It goes
  back (host driver, device to root) when the VM stops, or when the helper's tick finds
  its group no longer open after a grace of two minutes: a VFIO group opens only once
  at a time, so the helper tries opening it rather than reading other users' `/proc`.
  Every kernel change goes through `netd::sriov::Kernel`, which tests replace on a fake
  tree. The service now holds `CAP_CHOWN` and `CAP_SYS_RESOURCE`, and may write
  `/sys/devices` and `/sys/bus/pci`.
- `engine::isolation::sr_iov`: the client; `Functions` (in `AdapterDevices`, then in
  `RunningVm`) gives them back when dropped, after QEMU ends. `cmdline` gives such an
  adapter `-device vfio-pci,host=<address>` with no backend. `RunningVm::set_link`
  sends its cable to the helper. While a VM holds one, Suspend and snapshots with
  memory are off with the reason (`sr_iov::memory_blocker`). `host.sr-iov-enable`, and
  `host.isolation`'s `virtual_functions`; `vm.device-status` names each adapter's
  function.

## Isolation commands (M8.10)

`commands::isolation` changes a shut-down VM's isolation and checks it against this
host through `engine::isolation::check`, which gives one compatibility row per setting
the VM asks for: dedicated cores (placed on the host's report with no other VM
running: refused when the host lacks the feature or the cores; a note when only other
running VMs hold them now), memory near its cores (a note on one-node hosts, where
there is nothing to bind), huge pages (refused when the kernel has no pool of that size;
a note when pages are reserved at start), the cache share (refused without resctrl),
the CPU weight and limit (off without the service's cgroup), disk limits (always met)
and SR-IOV (off without virtual functions; the bridged network otherwise).

- `vm.isolation`: `preset` (regular or isolated, through `Isolation::to_regular` and
  `to_isolated`, so the settings are kept to come back to), then single settings
  (`dedicated-cores`, `emulator-core`, `numa-bind`, `huge-pages`, `cache-share`,
  `cpu-weight`, `cpu-limit-percent`; 0 unsets a number). `partial` drops what the
  host can never give (`check::partial`: QEMU's core first, then the cores with their
  cache share, then the pages or the share), and refuses when nothing is left. The
  spec's `Preset::Partial` ("Partially isolated") is dedicated cores with some of
  Isolated's other settings and nothing else.
- `vm.create` takes `isolation` and `partial`; `vm.move-in` takes `as-regular`.
- `vm.set-disk-limits` and `vm.set-sr-iov` set the per-device settings M8.1 put in
  the spec.
- `compat::check` adds the isolation rows, so `vm.compatibility` and a package's
  description show them; `vm.info` adds `isolation_label` and `isolation_held`
  (`RunningVm::hold`, `cpu_group`, `has_cache_group`, or the ledger for a VM another
  process runs).

## Isolation interface (M8.11)

- `host.isolation-fit` (read-only, `cpus` and `memory-mib`) fits the Isolated preset to
  this host for a VM of that size, before it exists (`check::preview`: the rows of what
  it keeps, those dropped as off with why, the preset it ends as, and the cores its
  processors and QEMU's threads would hold of the host's).
- `new_vm`: `sharing` (regular or isolated) as two cards (on the first page until
  UI.12 moved them to Custom's Resource Isolation page); Isolated
  asks `host.isolation-fit` through the form's request slot again whenever the
  processors or memory change, and `vm.create` gets `isolation` with `partial`.
- `settings::resources`: the Resource isolation pane (`Pane::ResourceIsolation`), an
  `IsolationForm` read from `vm.info` (a Regular VM shows its saved settings, or the
  preset's less what `host.isolation` says the host lacks), applied with one
  `vm.isolation` call and listed among Settings' unapplied changes.
- `hardware::details`: the Isolation line (`isolation_line`) and, while the VM runs,
  Holds (`settings::held_words` over `vm.info`'s `isolation_held`); the VM page's link
  opens Settings at the pane.

## Isolation real tests (M8.12)

`engine/tests/isolation_real.rs` reruns itself under `systemd-run --user -p Delegate=yes`
(forwarding `PATH`, `TMPDIR` and its `VMCRAFT_TEST_*` settings) so the VM gets its own
cgroup, boots `VMCRAFT_TEST_CLOUD_IMAGE` isolated, and finds QEMU by its `vm-<id>`
cgroup to read each thread's `Cpus_allowed_list`. A second `Engine` on the same runtime
root stands in for a restarted agent. Huge pages only with `VMCRAFT_TEST_HUGE_PAGES`.

## New VM wizard (UI.12)

The wizard (`ui-egui::new_vm`) follows the reference wizard's pages, as
`docs/behaviour/new-vm-wizard.md` describes them. `new_vm.rs` holds the form: its
state, `pages()`, `check(page)`, `accept()` (the `vm.create` arguments), the Ready
page's `ready_rows()` and `notes()`, and the answers to its requests. `new_vm/pages.rs`
draws it: `show` (the dialog, the band, a fixed page size, Back, Next or Finish,
Cancel), one function per page, the Welcome panel (`welcome_art`) and the isolation
cards.

- `Page`: `Welcome`, `Compatibility` (Custom, when QEMU offers older machine versions),
  `Install`, `System`, `Account` (a cloud image or a Windows ISO), `Name`, then Custom's
  `Processors`, `Memory`, `Isolation`, `Network`, `DiskType`, `Disk` (not with a cloud
  image), then `Capacity` and Custom's `DiskFile` when the VM has a disk, and `Ready`.
  `Page::heading` gives each its title and question.
- `Source` is where the system comes from (`CloudImage`, `Installer`, `Empty`);
  `DiskChoice` is the first disk (`New`, `Existing`, a copy of an image, or `None`).
- Typical sends none of Custom's choices: no isolation (always Regular), network, disk
  bus or cores per socket. Both send `allocate` from Disk Size.
- Requests through the one slot: `host.isolation-fit` (Custom), `network.list` on the
  Network page, `catalog.download`, `catalog.cancel-download` and `catalog.downloads`.
- Customize Hardware sets `customize` and accepts; once `vm.create` made the VM and its
  tab is shown, the app opens its Settings › Hardware.
- `vm.create`'s new arguments: `network` (as `vm.nic-add`'s: `nat`, `disconnected` or a
  network by name), `disk-bus`, `cores-per-socket` (must divide `cpus`, as the spec
  checks) and `allocate` (`engine::disk::create_disk_with`, `preallocation=falloc`;
  refused with `disk-image`). `host.info` adds `threads` and `memory_mib` for the
  Processors and Memory pages.

## Readiness (M9.2)

`engine::readiness` answers "can VMs run here, and what is missing?" for the first-run
screen (M9.3) and `host.readiness`. `check(host, probe)` is pure: the `Host` already holds
what detection found (QEMU, `qemu-img`, firmware, swtpm and its AppArmor rules,
virtio-win, virtiofsd, KVM access), and a `Probe` holds the rest (whether `/dev/kvm`
exists, whether the user is listed in its group without this session having it, free
space where new VMs go, whether the network helper answers, the agent's user unit, the
IOMMU). Each `Item` has a `Level` (required, recommended, optional), a `State` (ok, low,
missing), what it is needed for and a `Fix`: `Setup` (one `host.setup`), `Install` (a
package, which craft-launcher or the distribution provides), `Command` (one the user runs)
or `Manual`. Nothing in it changes the computer.

The desktop app shows it as Set Up This Computer (`ui-egui::first_run`, M9.3), opened by
`Vmcraft::with_first_run` at launch while `host.readiness` says the screen wasn't seen
(`first_run_done`, in the host settings, set by `host.first-run-done`) or something
required is missing, and by Help › Check This Computer. Its buttons answer with
`Outcome::FirstRun(Next)`: `Setup` runs `host.setup` and opens the screen again read
afresh, `CheckAgain` reads again, `CreateVm` and `Later` mark it seen, and `CreateVm`
opens the New VM wizard. Tests and scripts build the window without it.

## Plain error messages (M9.4)

Errors travel as text, from QEMU, QMP, the system, the helper or a download, to every
front end. `vm_core::problems` (no dependencies, so the web build has it too) holds one
table of rules: words a message must hold, and the problem they mean (a stable code,
what happened, why, what to do, and a Fix: a command id, the engine's or the window's,
that fixes it or opens where it is fixed). The first rule that matches wins, so the
particular ones come first. `looks_raw` tells a raw error from the product's own
sentences; `unmapped` is a raw error no rule knows.

- The window (`ui-egui::problem`) reads each note as it posts it: a known error is a
  card (title, why, what to do, Fix, Details…); Details opens `ProblemView`, with the
  error's own text behind a toggle and Copy Details. Fix runs through `fire`.
- The CLI prints the words under the error, for commands and for failed jobs.
- The agent's error replies (`error.problem`) and failed jobs' state (`problem`) carry
  the same fields as JSON (`engine::problems::explained`).
- `engine::problems::note` runs on every failed command and job: an unmapped error is
  logged (`unmapped error from <command>`) and counted in the process only, read by
  `log.unmapped-errors`. With `VMCRAFT_TEST_UNMAPPED` set (the real tests, in CI and
  locally), each is added to that file, and the run fails when it isn't empty: the
  table grows with what the real tests meet.

## User guide (M9.11)

The guide lives in `docs/guide/` as Markdown, one page per subject, read on GitHub and
installed by the packages under `/usr/share/doc/vmcraft/guide` (`copy_docs` in
`packaging/env.sh`). `vm_core::guide` lists the pages and builds their web addresses
from `branding::REPOSITORY` (`blob/main/docs/guide/<page>`); `Problem::help` is the
troubleshooting section for a problem, `troubleshooting.md#<code>`, whose heading is the
code itself, so the link never depends on wording.

- **Window:** `help.contents` (Help › vmcraft Help, F1) and the problem dialog's Help set
  `Vmcraft::to_open`, which the next frame hands to craft's `request_open` as a URL;
  craft's shell opens it with the platform's opener (only `http`, `https` and `mailto`).
- **Command line and API:** the CLI prints `Help: <link>` under an error's plain words;
  `engine::problems::explained` adds `help` to the API's `problem`.
- **Checks:** `vm-core/tests/guide.rs`: every page in `guide::PAGES` is in the folder and
  the contents (and nothing else is), every problem code has one section that starts with
  the card's `what`, and every relative link reaches a page and, with `#`, a heading by
  GitHub's anchor rule. A new problem in `vm_core::problems` fails the gate until its
  section is written.

## File formats and upgrades (M9.5)

Every file the app keeps carries a format number: `spec_version` in `vm.json`,
`version` in the bundle's records (`snapshots.json`, `journal.json`,
`suspend/info.json`, `moved.json`, `install/*.json`, a template's `clones.json`), the
library, `networks.json` and this computer's settings (`host.json`, numbered from
M9.5; a file without a number is format 1), and `format` in a move package's header.
Each loader parses the JSON, checks the number with `vm_core::formats::check_json`
and only then reads the rest into its type, so a newer file's new fields never hide
that it is newer. Formats 1 to the current one are read (specs upgraded step by step
in `spec::upgrade`); 0 or a missing number is refused as damaged; a newer one is
refused with `vm_core::formats::newer`, one sentence holding `NEWER_WORDS`, which
`vm_core::problems` reads as `newer-file`. Nothing is written back on a refusal:
callers that change a file pass the loader's error on, and
`HostSettings::load_to_change` replaces only a damaged settings file, never a newer
one. Samples of every earlier format are in `crates/engine/tests/data/formats`
(README there), opened by `crates/engine/tests/formats.rs`; they are never edited, and
a new format adds a sample beside the old ones (`write_todays_samples`).

## `.vmx` folder import (M7.5b)

A VM another program keeps in a folder (a `.vmx` beside its VMDK disks) is imported by
`vm.import-vmx`, a job like `vm.import-ovf` whose last step it shares
(`import_ovf::Built`); `vm.vmx-info` gives the rows first. The original is only read.

- `ovf::vmx::parse` reads the text: `key = "value"` lines, keys in any case and kept
  only when plain, `|XX` escapes decoded, at most 1 MiB, 20,000 lines and 64 KiB a
  value. `devices()` lists the disks and drives (`scsiN:M`, `sataN:M`, `nvmeN:M`,
  `ideN:M`; controller 0 to 3, unit 0 to 64, at most 64) whose controller and own
  `present` are on; `ethernets()` the adapters 0 to 9. Property tests edit two samples
  and feed it any bytes.
- `ovf::vmdk::check_chain` checks a disk of the folder and every disk it is based on:
  each file it reads (the layer, each split or flat part, the parent named by
  `parentFileNameHint`) must be a plain, regular file in the folder, read once; kinds
  are `twoGbMaxExtentSparse`, `monolithicSparse`, `streamOptimized`, `monolithicFlat`,
  `twoGbMaxExtentFlat` and `vmfs` (flat); a part may not carry a descriptor of its own
  (an empty descriptor area, which QEMU reserves, is none); at most 1,024 parts and 64
  layers. `engine::disk::vmdk_chain_size` then checks qemu-img's own reading
  (`qemu-img info --backing-chain -f vmdk`): as many layers, every file it opens one of
  the checked ones, each backing file the next layer. `disk::import_vmdk` converts the
  top layer, so the qcow2 holds what the guest sees now.
- `engine::import_vmx::map` fills `import_ovf::Mapping` (which gained
  `cores_per_socket`): `numvcpus`, `cpuid.coresPerSocket`, `memsize`, `firmware` and
  `uefi.secureBoot.enabled`, `vtpm.present` (a new, empty TPM), `guestOS` (through
  `import_ovf::family_of_words`) with the guest's reported `prettyName`, `displayName`,
  `annotation`. Windows and unknown guests keep what their drivers know: paravirtual
  SCSI and LSI SAS (`spec::DiskBus::{Pvscsi, LsiSas}`, QEMU's `pvscsi` and
  `mptsas1068` with `scsi-hd` disks), NVMe and SATA; LSI Logic SCSI and IDE, which
  QEMU lacks, go to LSI SAS and SATA with a note that Windows may not boot from them;
  adapters keep `vmxnet3`, `e1000` (`spec::NicModel::{Vmxnet3, E1000}`) or e1000e.
  Linux and BSD guests get SATA (NVMe kept) and virtio-net, as an OVA import gives
  them. These values are new in spec version 4, written only for imported VMs (no
  release has read version 4 files yet). New disks and the switch to virtio never pick
  them: `NicModel::is_plain` marks the adapters `switch_to_virtio` replaces, and disks
  keep their controller, since Windows boots only from one whose driver starts at boot.
- Refused with why: `encryption.*` settings (every vTPM VM is encrypted), saved state
  (`checkpoint.vmState` or a `.vmss` in the folder), a `<file>.lck` folder beside a
  disk file (the other program runs the VM; the `.vmx.lck` its window holds is not
  one), disk files outside the folder, and a destination inside the VM's folder
  (`inside` resolves the nearest existing folder, so links and `..` don't hide it).
  The rows say what stays behind: snapshots (counted from the `.vmsd`), memory, the
  firmware's boot entries, shared folders, the disc image (never attached, since a
  crafted `.vmx` could name any file), sound, floppy and parallel ports; Linux guests
  get a note that the adapter may change names (`ens33` becoming `enp1s0`).
- `Host::missing_imported_devices` lists which of `pvscsi`, `mptsas1068`, `vmxnet3`
  and `e1000` this QEMU lacks (one `-device help`, shared with the `usb-host` check);
  `compat` adds a "Devices from the original" row: a note, or blocks when one is
  missing.
- The UI's import form (`moves::ImportOvf`, titled Import a VM) takes an OVA, OVF,
  `.vmx` or a folder and runs the matching commands; File › Import .vmx Folder opens
  it, and File › Open on a folder that isn't a bundle but holds a `.vmx` opens it read.

## Release workflow (M9.10)

`.github/workflows/release.yml` runs on a version tag (`v` and the version in
`Cargo.toml`, checked), or by hand as a dry run that skips signing and publishing:

- **build (first, second):** two runners each build the packages with
  `packaging/linux/package.sh` from a clean checkout, `SOURCE_DATE_EPOCH` set to the
  commit's time and no build cache. The script remaps the checkout to `/vmcraft` and
  cargo's folder to `/cargo` in the programs' source paths, and refuses programs that
  still hold the builder's home folder.
- **reproducible:** the two builds' SHA-256 sums must match.
- **test-install (ubuntu-24.04, fedora-43):** `packaging/linux/test-install.sh` boots
  a throwaway VM on the runner from a cloud image pinned by `cloud-image.sh` (one
  published file each, checked by SHA-256) through a copy-on-write overlay, with
  QEMU's user networking. cloud-init's NoCloud source is a web server on the runner's
  loopback (`ds=nocloud;s=http://10.0.2.2:PORT/` in the SMBIOS serial), which also
  serves the package and `test-install-checks.sh`. The checks run as root: install with
  apt or dnf, the programs, the helper's service and socket, the polkit policy,
  `dpkg --verify` or `rpm -V`, the TPM rules where AppArmor is; a user's
  `vmcraft-agent --install-service` (lingering, the package's unit), a command through
  the agent and readiness's network-helper row; then removal and nothing left. Results
  come back on a second serial port, apart from the console; the last line is PASS or
  FAIL, and a failure prints the helper's status, its journal and SELinux denials.
- **publish (tags only):** `packaging/sign-release.sh` writes `SHA256SUMS` and signs
  it with the `RELEASE_SIGNING_KEY` secret, checking the signature against the key
  built into `release-verify` (unless `SIGN_RELEASES` is `false`), then
  `gh release create` with the packages; versions below 1.0.0 are pre-releases.

The Fedora test found the helper's unit failing there: `ReadWritePaths=` on the file
`/proc/sys/net/ipv4/ip_forward` needs a bind mount over it, which SELinux refuses
systemd (`mounton` on `sysctl_net_t` files), so the helper never started. The unit now
names the folder `/proc/sys/net/ipv4`, which SELinux allows.

## Linux packages (M9.9)

`packaging/linux/package.sh` builds the four programs in release mode and packs them
into `dist/` as `vmcraft-<version>-linux-<arch>.AppImage`, `.deb` and `.rpm`, shared
settings in `packaging/env.sh` (version from Cargo.toml, `SOURCE_DATE_EPOCH` from the
commit, the pinned-download helper). The suite's layout (`packaging/linux/package.sh`,
`nfpm.yaml`, the desktop entry and AppStream file under the app id) is followed so the
shared release workflow could take vmcraft later; vmcraft writes no AppImage update
information (craft-launcher updates it).

- **One staged tree**: `/opt/vmcraft/bin` holds the programs (where the setup puts the
  helper, `branding::INSTALL_DIR`); the helper writes its own packaged service and
  policy (`vmcraft-netd stage-package --root`, service under `/usr/lib/systemd/system`)
  and the agent its user service for every user (`vmcraft-agent --print-package-unit`,
  under `/usr/lib/systemd/user`); the desktop entry, AppStream file, an original SVG
  icon (`assets/app-icon/icon.svg`) and the licences. The script compares the tree with
  an exact list of files, so nothing else (no GPL program) gets in, sets modes and
  dates, and the packages own only vmcraft's own folders.
- **deb and rpm** (nfpm 2.48.0, downloaded once into `target/packaging-tools` and
  checked by SHA-256 on every run): depend on glibc 2.39 and the window and GPU
  libraries the app loads; recommend QEMU, OVMF, swtpm and polkit, never carry them.
  `postinstall.sh` runs `vmcraft-netd install`, which sees the packaged service
  (`netd::install::Layout::is_packaged`) and so writes no files: it adds the TPM rules
  to swtpm's AppArmor profile, removes a service an earlier setup left under `/etc`
  (it would hide the package's), and starts the helper (only the rules where systemd
  isn't running). `preremove.sh` on removal runs `uninstall`, which then only stops the
  helper and takes the rules away. Failures are reported, never fatal: Set Up This
  Computer shows what is missing.
- **User service**: `vmcraft-agent --install-service` from the package turns on the
  package's unit (removing a unit of the user's own that would hide it); readiness
  counts a package's unit turned on (`default.target.wants`) as installed.
- **AppImage**: the image is the pinned type2 runtime followed by a squashfs that
  `mksquashfs` makes (zstd, dated by `SOURCE_DATE_EPOCH`); `AppRun` starts the app, or
  the program named by the first word (`vmcraft-agent`, `vmcraft-cli`,
  `vmcraft-netd`). `engine::host::appimage` reads the runtime's `APPIMAGE` and
  `APPDIR` only when this program is inside `APPDIR` (programs an AppImage starts
  inherit them). From an AppImage, `--install-service` writes a unit running the
  image's file with `vmcraft-agent`, and readiness shows that command; the setup
  already copied the helper out before `pkexec`, since root can't read the image's
  mount.
- `crates/vm-core/tests/packaging.rs` checks the packaging files name the product as
  `branding` does.

## Release-build cleanup (M9.8)

The last unbuilt items of v1.0 were built or moved. Add a Host (`host.add`) is planned
"after v1.0" (the API stays local), so release builds leave it out of File and Home.
Power On and Connect (`vm.power-on-connect`) powers on as `vm.power-on` does and adds
`connect` (`ssh` or `rdp`) to the answer; it returns at once, since a job would refuse
changes to the VM while it boots. Front ends then ask `vm.connect` until it is ready:
the window keeps a list of VMs to connect to (`app::ConnectAfter`), asks every
`CONNECT_EVERY` (2 s) without opening anything, connects with `terminal` once ready,
and gives up with a note after `CONNECT_WAIT` (5 minutes) or an error; the command line
waits the same way and prints the command, Ctrl+C stopping the wait only.

Edit › Preferences (`ui-egui::preferences`) holds this computer's settings, over
commands that were only on the command line: OS Images (`catalog.images`,
`catalog.set-image-cache`, `catalog.archive-image`, `catalog.restore-image`,
`catalog.remove-image`), Guest Tools (`host.info`'s `virtio_win`, `host.virtio-win`)
and Isolation (`host.isolation`'s helper fields, `host.allow-huge-pages`,
`host.keep-host-off-cores`). Each action is one `Outcome::Run`; the window opens it
again on the same page, read afresh. File › Configure Auto Start VMs
(`ui-egui::start_order`) reads `host.autostart` and `library.list` and answers with
`Outcome::ApplyAll`: a `vm.autostart` for each VM whose place, delay or wait changed,
orders kept while they still rise down the list and renumbered ten apart otherwise.

The switcher review read the behaviour notes against the menus and shortcuts. The VM
menu now has Power ▸, Snapshot ▸ and Manage ▸ submenus, as the reference product: an
item written `Submenu/id` in `menus::MENUS` goes in that submenu (`menus::split`), with
separators kept per level. Every shortcut already matched; no two clash.

## Hardening (M9.6)

Every parser of outside input has property tests, written with `proptest` (a
dev-dependency only, default features off) beside the crate's own tests, so the gate
runs them: `tests/hardening.rs` in `dhcp`, `qmp`, `agent`, `netd` and `spec`, and
`proptest!` blocks in the unit tests of `iso`, `package`, `ovf`, `rfb`, `usb`,
`switch`, `bundle` (qcow2), `openpgp-verify`, `release-verify` and `engine` (publishers'
checksum files). They feed any bytes and edited good samples, check the result
(nothing outside the folder chosen, leases in their network, a refusal running
nothing) and never use the network, the host's devices or the user's files: the
helper's test runs a recording runner on a fake sysfs, the agent's a fresh engine
whose commands only read. A failing case is shrunk by proptest and should become a
fixed test beside it. `crates/engine/tests/malformed.rs` gives the hostile files in
`crates/engine/tests/data/malformed` (README there, remade by
`write_malformed_samples`) to the import commands, and arbitrary OVF numbers to
`vm.ovf-info` and `vm.import-ovf`. Numbers from outside are formatted or multiplied in
`u128` or with checked arithmetic. `deny.toml`'s ignored advisories are reviewed when
the craft-libs pin or zbus moves.

## Networks

The host's networks live in `networks.json` in the user's config folder
(`$XDG_CONFIG_HOME/vmcraft`, else `~/.config/vmcraft`; `Host::networks`, which tests
always point at a temp folder). The `net` crate (low layer) reads and writes it as it
does the library: versioned, 1 MiB cap, unknown fields refused, every network checked
again on load (a file that fails is reported and left alone), changes under
`networks.lock` and saved in one step at mode 0600. A network has a name (as device ids;
`nat` and `disconnected` are reserved for `vm.network`), a mode (`nat`, `host-only`,
`private`, `bridged`), an optional subnet (a private IPv4 range, /16 to /29, no host
bits; NAT and host-only need one, bridged never has one; no two networks overlap), DHCP
(needs a subnet), and for bridged networks an optional host adapter (`None` picks the
default-route adapter at start). The host takes the subnet's first address.

Commands: `network.list` (with the library VMs using each), `network.create` (a free
192.168.N.0/24 from N = 100 when NAT or host-only has none), `network.edit` (subnet,
DHCP, adapter; not the mode), `network.delete` (refused while a library VM uses it), and
`vm.network`, which connects a shut-down, unsuspended, non-template VM's adapter to
`nat`, `disconnected` or a network by name, its mode taken from the registry.

A VM's own NAT is QEMU's user networking (`-netdev user`, slirp) inside the QEMU
process, so there is no extra process to start or stop. Its port forwards become
`hostfwd` rules; QEMU binds them when it starts and exits naming the port if one is
taken, which the launcher reports. IPv6 host addresses are refused (`vm.forward-add`,
and the command line for specs from elsewhere), since QEMU 8.2's `hostfwd` takes IPv4
only. `vm.forward-add` also refuses host ports below
`net.ipv4.ip_unprivileged_port_start` (usually 1024), which a user can't bind, and a
second forward on the same protocol, address and port. `vm.forward-remove` asks for
the address when two forwards share a port. Only the
library's current specs count as users: a snapshot whose spec names a deleted network
fails clearly when reverted and started. Launching an adapter on a shared NAT,
host-only or bridged network is still refused as coming later (M2.6 to M2.8).

### The default network and forwards on NAT networks (PERF.7)

New VMs join a shared NAT network where one works, since taps get vhost-net and slirp
can't (`engine::default_network`). `host.setup` makes it with the password it asks for
anyway (`vmcraft-netd install --shared-nat BRIDGE ADDRESS`, after `plan` picks a name and
a subnet nothing here uses), then `adopt` adds it to the user's networks and records it
as `default_network` in the host settings. `ready` is asked by each `vm.create` without a
`network`, by `network.list` (`default`, `default_problem`) and by `host.readiness`. It
never asks for a password and falls back to the VM's own NAT, saying why in
`network_note`, when the network or its bridge is missing, the helper is older than
protocol 9 (`nat.status`: other firewalls' chains that drop forwarded traffic), the
subnet overlaps a network the host is on, or the host has no DNS server a VM can reach.
An isolated VM gets its own NAT unless a network is given, since VMs on the shared
network reach each other. Imports and `vm.nic` keep the VM's own NAT. NAT networks' leases last 600 s and the
host's DNS servers are read again every 10 s, so guests follow a computer that moves.

Forwards on a NAT network (`engine::forwards`) are user-space relays in the process that
runs the VM: no root and no firewall rules. `launcher` takes every host port before QEMU
starts, so a taken one is named; the guest is looked up for each connection by its MAC,
in vmcraft's DHCP leases, else the neighbour table, and only an address inside the
network's subnet is used. `RunningVm` holds them, so they end with the VM. Moving an
adapter between NAT kinds keeps its forwards.

### Private networks

A private network needs no root: it is an Ethernet switch inside the vmcraft process
that starts the VM (the host agent, normally), from the `switch` crate (low layer). It
listens on `<runtime folder>/networks/<name>.sock` (mode 0600), and each adapter joins
with `-netdev stream,server=off,addr.type=unix,...,reconnect=1` (`reconnect-ms=1000` on
QEMU 9.2 and later), whose framing is a 4-byte big-endian length and the frame. The
switch learns source addresses (4096 at most, forgotten after 5 minutes unseen), sends
frames for a known address to its port and floods the rest, and never sends a frame
back to its sender. Every guest is hostile: frames are 14 bytes to 64 KiB (a bad length
disconnects that port only), 256 ports at most, each port has a queue of 512 frames
and drops what doesn't fit, and frames from group addresses or claiming the DHCP
server's MAC are dropped.

When the network has a subnet and DHCP on, the DHCP server (above) is one more host on
the switch, at the subnet's first address with the locally administered MAC
`02:76:6d:63:00:01`; it also answers ARP for its address so renewals reach it. Replies
go to the asking port only. Leases are saved on every change to
`leases/<name>.json` beside the network registry (mode 0600, written in one step, read
back with a 1 MiB cap), so a VM keeps its address across restarts. Private networks
have no router and no DNS.

`engine::switches` runs them: `Engine::prepare_networks` (called by `vm.power-on` and
by reverting to a snapshot with memory) checks each private network the VM uses
against the registry (it must exist and be private) and starts its switch if none
runs. `<name>.lock` beside the socket is held while a process runs the switch, so a
second vmcraft process uses the running one. Reaping stops a switch once no adapter is
connected and no VM of this process uses it; stopping the agent stops them all. A
network's settings are read when its switch starts, so an edit applies once its VMs
have all stopped.

### DHCP

vmcraft serves DHCP itself on its networks (no dnsmasq), from the `dhcp` crate (low
layer, no I/O, written from RFC 2131 and 2132). `packet` reads a client's message
(Ethernet MACs only, no group or zero MAC, options bounds-checked, the first of a
repeated option wins) and writes replies padded to the 300-byte BOOTP minimum. `server`
answers each message type: DISCOVER gets an offer held for 60 s; REQUEST is acknowledged
only for the address this MAC holds or, with no record, one that is free (else a
broadcast NAK); a REQUEST naming another server lets our offer go; DECLINE sets the
address aside for 10 minutes; RELEASE ends the lease but keeps the MAC tied to its
address; INFORM gets the settings without an address. Relayed messages (`giaddr` set)
are dropped. A VM keeps its address: an address goes to another MAC only when no
never-used address is left, and then the one whose lease ended longest ago. The pool is
the subnet's hosts except the server and router. `Server::records` and `restore` save
and reload the lease table (bad records skipped), which address display (M2.9) reads.
`frame` finds a client message in an Ethernet II / IPv4 / UDP 68→67 frame (no VLANs,
no fragments, IPv4 and UDP checksums checked) and builds reply frames; `answer_frame`
also drops a frame whose sender isn't the MAC named inside. Random-input tests run
20,000 damaged messages and frames through the parsers.

### Network helper

Bridges, taps and firewall rules need root, so they are made by `vmcraft-netd`
(`apps/netd`, over the `netd` crate), the one part of vmcraft that runs as root. The
host agent stays unprivileged and asks it. It listens on `/run/vmcraft-netd/netd.sock`
(mode 0666: anyone may ask, polkit decides), one JSON object a line each way:
`hello` and `list` need no permission; `tap.create` and `tap.delete` need the polkit
action `<app id>.network.attach` (allowed for any local user without a password: the
host agent runs as a user service outside a login session, and a tap only joins one of
vmcraft's bridges);
`macvtap.create` and `macvtap.delete` need `network.attach` too;
`bridge.create`, `bridge.delete`, `nat.enable`, `nat.disable`, `uplink.allow` and
`uplink.forget` need `<app id>.network.configure` (an administrator's password, kept
for a few minutes). USB has actions of its own: `usb.allow` and `usb.forget` need
`<app id>.usb.configure` (an administrator's password), `usb.open` needs
`<app id>.usb.attach` (no password, as `network.attach`). `hello` reports protocol 4
(2 added NAT, 3 macvtaps and uplinks, 4 USB).

Who asks comes from the socket, never the request: the kernel's peer credentials
(`SO_PEERCRED`, via `nix`) and the process's start time from `/proc`, read when the
connection opens and given to polkit's `CheckAuthorization` as a `unix-process`
subject (over the system bus with `zbus`). Every request is checked before polkit is
asked, so a malformed one never prompts: interface names must have vmcraft's prefix
(`branding::INTERFACE_PREFIX`, `vmc`; at most 15 characters of `a-z0-9-`), and must be
of the expected kind in sysfs (a bridge, or a tap); bridge addresses must be private
IPv4 host addresses (/16 to /30). Taps are owned by the caller's uid, and only their
owner (or root) may delete them. At most 64 bridges and 256 taps a user. Then `ip`,
`nft` or `sysctl` (found in the system folders, never through `PATH`) run with fixed arguments,
no shell and an empty environment, one change at a time; when a later step fails, the
interface just made is removed. Bridges, each with its address and NAT flag, are
listed in `/var/lib/vmcraft-netd/bridges.json` (its systemd state folder) and made
again when the helper starts, so after a reboot starting a VM never needs a password;
deleting a bridge that isn't there yet only forgets it.

The firewall is vmcraft's own table, `inet vmcraft`, written whole from that list
(`netd::firewall::ruleset`) and loaded with `nft -f -` in one transaction (create,
delete, then the new table), so it is never half-made or left behind: on every NAT
change, on bridge changes while NAT is in use, and at start. A forward chain drops
traffic between vmcraft's bridges, lets a NAT bridge's subnet out and only replies
back in, and drops everything else to or from any vmcraft bridge (host-only bridges
are never forwarded, even with forwarding on); a postrouting chain masquerades each NAT
subnet leaving through any other interface. Turning NAT on also runs
`sysctl -w net.ipv4.ip_forward=1`, which stays on afterwards (something else may rely
on it). With no NAT bridge left the table is removed; a host with only host-only
networks never runs nft. Other tables still see forwarded packets and a drop there
wins, so `nat.enable` returns the other forward chains with a drop policy
(`nft -j list chains`; Docker's and ufw's usually), which the engine turns into a
warning. Rules made with iptables-legacy aren't visible to nft and aren't detected.

`vmcraft-netd install` copies the program to `/opt/vmcraft/bin`, writes
`vmcraft-netd.service` (only `CAP_NET_ADMIN`, and `CAP_CHOWN` and `CAP_SYS_RESOURCE`
for SR-IOV since M8.8, `ProtectSystem=strict`, kernel settings read-only except
`/proc/sys/net/ipv4/ip_forward`, the huge page pools, resctrl and PCI devices
(`/sys/devices`, `/sys/bus/pci`), netlink and Unix sockets only, and more) and the polkit policy, then enables and restarts the service;
`--root DIR` writes under a test folder instead. `uninstall` reverses it. The engine's
`host.setup-status` lists what the setup installs with an explanation of each, and
whether the helper answers; `host.setup` copies the helper into the private runtime
folder (root can't read inside an AppImage's mount) and runs `pkexec <copy> install`,
reporting a refused password plainly. The first-run screen that shows these is part of
M2.11.

Tests use a fake polkit and a fake `ip`/`nft` against a sysfs-like folder; one ignored
test re-runs itself inside new user, mount and network namespaces (`unshare -rnm`,
with a fresh sysfs) and drives the real `ip`, `nft` and `sysctl` there (including a
dropping `FORWARD` chain of another table being reported), never on the host's own
network; another asks the real polkit about the test process.

### Host-only networks

`engine::bridges` (Linux) prepares a host-only network when a VM on it starts, after
checking every such network against the registry (it must exist, be host-only and have
a subnet) and before asking the helper for anything:

- its bridge (`net::interfaces::bridge`, `vmcb-` and 8 hex digits of a hash of the
  name, so every process derives the same name with nothing stored) with the subnet's
  first address for the host, made through the helper the first time;
- with DHCP on, vmcraft's DHCP server for it, run by this process
  (`switch::tap::TapDhcp`) on a tap of its own (`vmcd-…`) on the bridge, opened with
  `tun-rs` (opening a tap one owns needs no privilege, so guest packets are parsed by
  the user's agent, never by root). It answers as the subnet's last host address with
  its own MAC and answers ARP for it, so renewals reach it and the host's address is
  never claimed by another MAC; the host's address is reserved, and no router is given,
  so a VM's other adapters keep their default route. A lock file stops a second
  process serving the same network; the server runs until its process ends;
- a fresh tap for each of the VM's adapters on it (`vmct-` and a hash of the VM id
  and adapter id), owned by this user and joined to the bridge, which QEMU opens by
  name (`-netdev tap,ifname=…,script=no,downscript=no`). An old tap of the same name
  is removed first; taps are left in place when the VM stops and remade at the next
  start.

Changing a host-only network's subnet or DHCP, or deleting it, stops its DHCP server
when no VM of this process runs on it (otherwise the change applies once they stop),
and a new subnet or a deletion removes its kept bridge through the helper (asking for
an administrator's password; a refusal becomes a warning in the result). One ignored
test does it all inside a user and network namespace: the helper in-process with the
real `ip`, the bridge, the taps, and a diskless VM whose iPXE ROM gets 10.43.0.2.

### Bridged networks

A bridged network names a host adapter (or none: the adapter with the IPv4 default
route, from `/proc/net/route`, at each start). vmcraft makes no bridge for it: each VM
adapter gets a macvtap in bridge mode on the host adapter (`vmcv-` and a hash of the VM
and adapter ids) with the adapter's MAC address, so the VM appears on the network next
to the host without the host's own connection changing. `engine::bridges::attach_bridged`
checks every bridged network first (it exists, is bridged, its adapter is Ethernet and
not Wi-Fi: Wi-Fi only carries frames for the adapter's own address), then asks the
helper to allow the host adapter once (`uplink.allow`, kept in `uplinks.json` beside
`bridges.json`, at most 16) and for a macvtap per adapter (`macvtap.create`).

A macvtap's device, `/dev/tapN`, belongs to root, and macvtaps have no owner, so the
helper writes the owner into the interface's alias (`vmcraft uid=N`, which only
`CAP_NET_ADMIN` can change), opens the device after checking with `fstat` that it is
the character device sysfs lists for the macvtap, and sends the open device with its
JSON reply (`SCM_RIGHTS`). The client reads every reply with `recvmsg`, so a device is
never dropped by a plain read. The engine hands the devices to `launcher::start_with`
(and `resume_with`, `start_from_state_with`): their close-on-exec flag is cleared just
before QEMU is spawned, QEMU gets `-netdev tap,id=…,fd=N`, and this process closes its
copies right after. A macvtap left from the last start is replaced; one of another user
is never touched. With macvtap the host and its VMs can't reach each other (the kernel
doesn't pass traffic between a macvtap and its own lower adapter), which bridged
networks say in `network.list` (`host_reaches_vms: false` and a note); a Linux bridge
with the physical adapter is the opt-in M2.8b. The end-to-end test needs the real
root, so CI runs it with `sudo`; it makes its own network namespace with a veth pair.

### Addresses

`vm.addresses` lists each adapter's addresses with where each came from
(`engine::addresses`, pure functions over what each source gave), most trusted first:
the guest agent's `guest-network-get-interfaces` (matched by MAC; only the process that
runs the VM can ask, for at most 2 s, and only when QEMU says the agent's port is
open), vmcraft's DHCP leases for private, host-only and NAT networks (the saved lease
file, bound and unexpired, so it works from any vmcraft process), and the host's
neighbour table (`/proc/net/arp`, IPv4, complete entries) for host-only and NAT
networks, which the host is on. An address is listed once, under its first source;
loopback, unspecified, multicast and IPv6 link-local addresses are left out, and at most
16 are kept. Every source is guest-controlled, so all of it is parsed defensively.

Each adapter also has a state and, when it has no address, a hint for its mode:
bridged networks get their addresses from a DHCP server vmcraft can't see, so only the
guest agent can tell; networks without vmcraft's DHCP need a fixed address in the
guest. The VM's own NAT (slirp) is `forwarded`: its address is private to the VM, so
the entry lists the port forwards as the host sees them, with an `ssh` command for a
forward to port 22 (`ssh -p 2222 localhost`; the user name comes with M2.10b).

### Cloud images and Connect now's keys

`vm.create` with `disk-image` copies a qcow2 or raw image into the new bundle
(`disk::import_disk`): vmcraft reads the first bytes itself, refuses VMDK, VHD, VHDX
and VDI, and reads a qcow2 header to refuse one with a backing file, then runs
`qemu-img convert -f <format>` so qemu-img never guesses, and grows the copy to
`disk-gib` when that is larger.

With `cloud-init` (an option, off by default; refused for Windows) the VM gets a
NoCloud seed (`engine::cloud_init`, the `seed` crate):

- The user's SSH key pair (Ed25519) is made on first use and stored only in the OS
  keyring (`secrets`: the freedesktop Secret Service over `zbus`, `plain` session on the
  user's own bus, found by the attributes `application` and `vmcraft-secret`; a locked
  keyring shows its own prompt, waited for up to 5 minutes). `Host::secrets` picks the
  store; tests use `Secrets::Folder` in a temp folder, and the keyring test runs a
  private `gnome-keyring-daemon` under `dbus-run-session`, never the user's keyring.
- Each VM gets an SSH host key made by vmcraft. The seed is an ISO 9660 volume
  labelled `cidata` (`seed::iso`, written in Rust) with `meta-data` (the VM's id as
  instance id, a host name from the VM's name) and a `#cloud-config` `user-data`: the
  image's default user kept, an account (`guest-user`, by default the host user's
  name) with the user's public key and passwordless sudo, SSH passwords off, the image's
  host keys deleted and the vmcraft-made Ed25519 key installed. Every value written into
  the YAML is checked against a character set that needs no quoting.
- The bundle keeps `cloud-init/seed.iso` and `cloud-init/config.json` (what the seed
  says, with the host key's public half), both 0600 in a 0700 folder, since the seed
  holds the host key's private half. The launcher attaches the seed last, read-only, as
  a virtio disk that is never booted from.
- A clone (full or linked) gets a new seed from the source's `config.json`: the same
  account and keys, a new host key, its own host name, and its own id as instance id,
  so cloud-init runs again in it.
- Console password (M5.10, on by default with cloud-init; `console-password` off locks
  the account's password as before): a random 20-character password
  (`unattend::generate_password`) kept in the keyring as `console-password-<id>`; the
  seed gets `lock_passwd: false` and `passwd:` with its SHA-512 crypt hash only
  (`seed::crypt`, 5000 rounds, a 16-character random salt; `seed::crypt::is_hash`
  checks what goes into the YAML). `vm.info` reports `password` (account, whether the
  keyring still has it); `vm.password` gives it; `vm.forget-password` removes it. The
  VM page's Console Sign-in panel copies it without drawing it, then forgets it, a
  one-time offer shown with a green check mark. A clone's seed has `lock_passwd: false`
  with no hash, so the disk's password stays, and the clone gets a copy of the keyring
  entry. SSH logins stay key-only (`ssh_pwauth: false`).

Every VM has a serial port (COM1, the PL011 on Arm) on `serial.sock` in its runtime
folder, since cloud images put their boot loader and console there and Debian's don't
boot without one (device layout 3). An ignored test boots a real cloud image
(`VMCRAFT_TEST_CLOUD_IMAGE`; CI downloads Debian 12's, checked against Debian's
SHA512SUMS) and logs in over SSH through a port forward with `StrictHostKeyChecking=yes`
against the host key from `config.json`. Another boots a live ISO
(`VMCRAFT_TEST_LIVE_ISO`; CI uses Alpine's 68 MB virt ISO, its hash pinned in the
workflow) from the CD/DVD drive of a VM with no disk, to a login prompt on the serial
console.

### Connect now

`vm.connect` (`engine::connect`) runs where the VM runs (like Shut Down), since only
that process can add a forward. Port 22 (SSH), or 3389 (Remote Desktop) for Windows
guests. The way in comes from `vm.addresses`' report (`connect::choose`): an address on
a host-only or NAT network, IPv4 first; else a forward on the VM's own NAT to that
port; else a new forward from a free 127.0.0.1 port, added to the running QEMU with
`hostfwd_add` (human monitor over QMP; the adapter id is a checked device id) and kept
in `RunningVm` so later calls reuse it. It isn't saved in the spec and ends with QEMU.
Bridged (macvtap) and private networks don't include the host and are never chosen.

Nothing opens until the port answers: for SSH the check reads an `SSH-` banner,
because QEMU's NAT accepts a forwarded connection even when the guest isn't listening.
Until then the result is `ready: false` with a hint.

For a VM with a cloud-init seed, vmcraft starts its own `ssh-agent` when it isn't
running (`ssh-agent.sock` in the 0700 runtime folder, `-t 300`; its pid is kept beside
it) and adds the user's key from the keyring through `ssh-add -` on a pipe, so the
private key never touches a file. The guest's host key from `cloud-init/config.json` is
written as `vmcraft-<id> <key>` to `connect/vmcraft-<id>.known_hosts`, and the command
is `ssh -o IdentityAgent=… -o UserKnownHostsFile=… -o HostKeyAlias=vmcraft-<id> -o
StrictHostKeyChecking=yes [-p port] -l <account> <host>`; the paths are quoted with
`%` doubled for ssh's option parser. A VM without a seed gets a plain `ssh` command
that uses the user's own keys and known hosts, where ssh asks about an unknown key.

The result carries the command as arguments and as a shell-quoted line. Only with
`terminal: true` (what the window's Connect Now sends) is it opened, in the first
terminal found (GNOME Terminal, Ptyxis, Console, Konsole, Xfce Terminal, kitty,
Alacritty, foot, WezTerm, `x-terminal-emulator`, xterm, each with its own way of taking
a command), or for Remote Desktop with FreeRDP or Remmina, detached and reaped by a
thread. Programmatic calls (CLI, REST, MCP) never open anything.

### Shared NAT networks

A NAT network (`nat-network` adapters) is prepared as a host-only one, with three
differences: once its bridge exists, the engine asks the helper for `nat.enable` when
the helper's list doesn't already show the bridge with NAT (so after the first time no
password is asked; a host-only network whose bridge has NAT gets `nat.disable`); DHCP
names the host's address as router and the host's upstream DNS servers
(`/run/systemd/resolve/resolv.conf`, else `/etc/resolv.conf`, at most three,
loopback stubs left out since a VM can't reach them); and a helper older than
protocol 2 is refused with a message to run the setup again. Warnings from the helper
about other firewalls come back in `vm.start`'s result as `warnings`. Port forwards to
VMs on a NAT network need the guest's address, so they come with M2.9b. An ignored
test does it in a namespace with a VM's iPXE getting 10.44.0.2, checks the masquerade
rule and forwarding, and deletes the network, which removes the table.

## VM bundles

A bundle is a folder (`<name>.vmcraft`) holding `vm.json`, the disks at the paths the spec
names, `nvram/uefi-vars.fd` for UEFI VMs and `tpm/` for swtpm state. `Bundle::verify_files`
is the gate before QEMU or an import touches a bundle: no symbolic links anywhere on a
file's path, only regular files, and every qcow2 header read by vmcraft itself. Images
with an external data file are refused, and a backing file is accepted only when it is
exactly the one the snapshot tree implies (a plain relative name, resolved from the
image's own folder as QEMU does), so a hostile bundle can't make QEMU open host files
or follow a chain that loops. `import` copies only the files
`verify_files` lists, into a staging folder that is renamed into place or removed.
Specs are written through a temporary file and a rename.

### Snapshots

Snapshots are external (`bundle::snapshots`). `snapshots.json` holds the tree: each
snapshot's id, parent, name, description, time and whether memory was saved, plus
`current`, the snapshot the VM's state descends from. Each snapshot has a folder,
`snapshots/<id>/`, with the spec at that moment (`vm.json`, whose disks name the frozen
images, which stay where they were), and its UEFI variables, TPM state and
`memory.state` when it has them. The rules `verify_files` enforces:

- each frozen image is backed by its parent snapshot's image of the same disk, or by
  nothing for a root snapshot or a disk the parent didn't have;
- each disk the VM uses now is backed by the `current` snapshot's image of that disk;
- no image is used twice, so a frozen image is never the one the VM writes to;
- each snapshot's spec has the VM's id; memory saved means `memory.state` is there.

The tree file is hostile input: 1 MiB, 256 snapshots and 32 levels at most, versioned,
no unknown fields, unique ids, parents that exist, no loops. A VM with no tree has no
backing files at all. Import copies the whole tree, since `verify_files` lists every
file in it.

Taking a snapshot of a shut-down VM (`engine::snapshot::take_offline`, `vm.snapshot`):
check the bundle, make `snapshots/<id>/` with the spec and copies of the UEFI variables
and TPM state, put an overlay on each disk (`<disk id>-<8 hex of the snapshot id>.qcow2`
next to the frozen image, made with `qemu-img create -u` and the size vmcraft read from
the header, so `qemu-img` opens no backing file), save the tree, then switch the spec to
the overlays. A failure removes everything made and restores the tree. A crash part-way
is undone by the journal (see Interrupted operations).

A running VM (`take_running`) gets its overlays made while it runs, then is paused.
While paused: its UEFI variables and TPM state are copied; with memory, its RAM and
device state are saved to `snapshots/<id>/memory.state` by QMP `migrate` to a `file:`
URI (QEMU 8.2 or newer; QEMU makes the file mode 0600, and it holds guest secrets); each
overlay is added with `blockdev-add` (no backing; node `d<i>s<8 hex>`); the snapshot is
recorded in the bundle; and one `transaction` of `blockdev-snapshot` actions moves every
disk onto its overlay at once. Then the VM resumes. Memory is saved before the disks
move, so a failed save changes nothing. Recording comes before the switch, so a crash in
between loses no data: QEMU keeps writing to the image the new overlay sits on. A failed
switch is undone, records included. `RunningVm` tracks each disk's top node.
`memory_blocker` says why memory can't be saved (old QEMU; later, passthrough devices
whose drivers can't save state); `vm.snapshot` then skips memory and says so, or refuses
when memory was asked for.

### Reverting

`snapshot.revert` (`engine::snapshot::revert`) powers a running VM off, drops a
suspended state (it belongs to the disks being left), and under the journal: puts a new
empty overlay on each of the snapshot's images, replaces the UEFI variables and TPM
state with the snapshot's copies, makes the snapshot current, and switches the spec to
the snapshot's settings on the new overlays. Then the overlays the VM used until now are
removed (only operation-made overlays nothing names). Every snapshot stays, so the next
snapshot starts a branch. When the snapshot saved memory, the VM is started from it
(`launcher::start_from_state`) and runs again where it was; the memory file stays for
later reverts, which is safe because each revert starts from an empty overlay on the
same images. If loading fails, the revert stands and the VM is left shut down, with a
warning.

### Deleting

`snapshot.delete` (`engine::delete`) keeps what every other snapshot and the VM see. The
images built on the snapshot's (its children's, and the VM's own when it is current)
each take in its changes with `qemu-img rebase` in safe mode, onto the parent's image of
the same disk, or onto nothing when the snapshot is a root. Then the tree loses it (its
children move up to its parent, and "current" moves to the parent), and its images and
folder are removed. File names never change, so no spec is rewritten and memory saved
with later snapshots stays valid. Deleting a root copies the base image's data into
each dependent; merging the other way is cheaper but renames files, and can come later.

Rebasing changes images in place, so the journal says "finish deleting" rather than
"undo", and every step can run again: a dependent already on its new base is skipped
(`verify_files_while_deleting` accepts it), and once the snapshot is out of the tree
only its files are left. On a running VM, a snapshot its current state is built on is
refused (those images are open; live `block-stream` jobs are deferred); other
snapshots can be deleted while it runs, and a rebase reading a base QEMU has open works
(checked on QEMU 8.2).

### Interrupted operations

Taking, reverting and deleting snapshots change several files. Each holds the bundle's
lock (`.lock`, an advisory file lock, so two vmcraft processes never change one VM at
once) and writes `journal.json` before its first change (`bundle::journal`). The journal
says how to recover: `undo` keeps the spec and tree as they were (and, for a revert,
copies of the UEFI variables and TPM state in `journal/`) plus the files the operation
will make; `delete` names the snapshot whose deletion must be finished, because by then
images may have changed in place. The journal goes when the operation completes (for a
running snapshot, straight after the QMP transaction, since from then on QEMU writes to
the overlays). A bundle with a journal fails `verify_files`, so it can't be started,
snapshotted or imported; Check Files, Power On and Take Snapshot repair it first
(`engine::snapshot::repair`), unless another process runs the VM. The journal is hostile
input too: what it restores is validated like any spec or tree, and it only removes
overlays (`<disk id>-<8 hex>.qcow2`) and snapshot folders that the restored records
don't use. This replaces M1.3's crash window between saving the tree and the spec.

### Templates

A template is a shut-down VM whose spec has `template: true` (written only when set,
so other specs don't change). It is a master copy for clones, so its disks never
change: `launcher::launch` refuses it, and so do taking, reverting and deleting
snapshots (`snapshot::not_template`), whichever front end calls them; the commands'
enabled checks grey them out. `vm.make-template` (`engine::template`) refuses a
suspended VM. By default it only sets the flag, keeping disks and snapshots. With
`flatten`, each disk's chain is copied into one new standalone image
(`qemu-img convert`, named like an overlay) under the undo journal; the empty tree and
the spec on the new images are saved and the journal ends; then the old images and
snapshot folders are removed, best effort. `template.to-vm` clears the flag; with
linked clones (M1.8) it will be refused, since their overlays are built on the
template's images. `template.list` and `library.list` read the flag from each bundle.

### Clones

`vm.clone` (`engine::clone`) makes a new VM from a shut-down VM's or template's
current state, in a new bundle (next to the source unless a folder is given; named
"Clone of <name>" unless a name is given). A full clone copies each disk's chain into
one standalone image, `disks/<disk id>.qcow2` (`qemu-img convert`, which also keeps
QEMU from starting the source meanwhile; the source's lock keeps vmcraft operations
out). The clone gets a new id, name and MAC addresses, a copy of the UEFI variables
and a fresh TPM (so it never holds the source's TPM-sealed secrets); snapshots and a
suspended state stay with the source, which is refused while suspended. A failure
removes the clone's folder, which the command made.

A linked clone (`linked`, templates only) has an empty overlay per disk on the
template's disk, and its spec names that disk by template id and disk id
(`disks[].base`), never by path. Its lowest image stores the backing name
`template:<template id>/<disk id>` (`bundle::template_marker`): QEMU reads that as an
unknown protocol, so a tool that follows image headers fails on it rather than finding
some other file. `verify_files` requires exactly that marker where a linked disk's
chain ends, and still refuses any path outside the bundle. `engine::linked` finds the
template in the library by id each time (it must be one entry, still a template, pass
`verify_files`, and have no linked disks itself) and appends its images to the clone's
chains (`linked::full_chains`). The launcher hands QEMU those chains; `qemu-img`
gets them as `json:` names (`disk::chain_json`) for `convert` (full clones, flattening)
and for deleting a linked clone's snapshots: a safe `rebase` with both chains whole,
then `rebase -u` to store the proper name. Between the two the image stores a `json:`
name, which `verify_files_while_deleting` accepts only on a dependent of the snapshot
being deleted and which the redo never opens. The template records its clones in
`clones.json` (written before the clone is made, under the template's lock), and
Convert to VM is refused while a recorded clone is found, where it was made or in the
library, still built on it. A linked clone becomes a template only flattened. Moving a
linked clone (M7) flattens it or copies the template too.

With `snapshot`, `vm.clone` makes a full clone of a snapshot instead of the current
state: the snapshot's spec, each disk's chain from that snapshot down
(`linked::chain_at`), and the UEFI variables saved with it. Snapshots never change, so
this works while the VM runs or is suspended. A linked clone is made only from a
template's current state.

### Suspend

`vm.suspend` pauses the VM, saves its state with the same `file:` migration to
`suspend/memory.state` (in a 0700 folder), writes `suspend/info.json` (format version,
time, the QEMU version that saved it), and stops QEMU. The record is written last: a
memory file without one is an unfinished suspend and doesn't count. If saving fails the
VM carries on. Power On on a suspended VM calls `launcher::resume`: QEMU starts with
`-S -incoming defer`, the state is loaded with `migrate-incoming`, the saved state is
deleted, and only then does the guest run (`cont`), so a saved state is never loaded
twice. A state saved by a newer QEMU is refused. If loading fails, QEMU is stopped and
the saved state stays until `vm.discard-state` throws it away. While suspended, the VM
can't be started cold or snapshotted. UEFI variables and TPM state travel in the saved
state itself.

A saved state loads only into the same devices. Every VM gets devices beyond its spec
(the SCSI controller, the guest agent port, the serial port), so `cmdline::DEVICE_LAYOUT`
numbers that set and is raised whenever it changes (2 since M2.1's guest agent port, 3
since M2.10a's serial port, 7 since M4.2's tools drive, 8 since M4.9 moved Linux and BSD guests' tools drive to SCSI; the list is in
`cmdline.rs`). A cloud-init seed is part of the VM from its creation, so
it never differs between a save and a resume. Suspend records and snapshots
with memory store it (`devices`; records from before are layout 1). Resuming a state
of another layout is refused (`LaunchError::OtherDevices`, discard the saved state);
reverting to such a snapshot restores its disks and leaves the VM shut down with a
warning.

Windows guests under KVM get a set of Hyper-V enlightenments, numbered the same way
(`cmdline::HYPERV_SET`, PERF.1): set 1 is the four given since M1 (`hv-relaxed`,
`hv-vapic`, `hv-spinlocks`, `hv-time`), set 2 adds `hv-vpindex`, `hv-runtime`,
`hv-synic`, `hv-stimer`, `hv-frequencies`, `hv-tlbflush` and `hv-ipi`, with `hv-evmcs`
when nested virtualization is on with Intel's VT-x. Never `hv-passthrough`, which would
tie the guest to this host's KVM. A fresh start gets set 2 unless the host's kernel is
older than 5.0 (`cmdline::hyperv_set_for`); `RunningVm` keeps the set it started with,
suspend records and snapshots with memory store it (`hyperv`; records from before are
set 1), and a resume or a revert with memory starts QEMU with the saved set, so the
guest's saved state always meets the enlightenments it ran with.

Networks (PERF.3): taps (host-only, NAT networks) and macvtaps (bridged) get
`vhost=on` where this user can open `/dev/vhost-net` (`Host::vhost_net`, the `kvm`
group), so the kernel moves their packets; the VM's own NAT (slirp) and private
networks (stream sockets) are unchanged, which is why new VMs join a shared NAT network
(PERF.7, below). One queue per adapter: a multiqueue tap must
be made for its queue count, and measuring showed no clear gain yet.

Memory (PERF.4): QEMU asks the kernel for transparent huge pages on guest memory
itself, so with the host's setting at `always` or `madvise` (Ubuntu's default) guests
get them; `host.info`'s `huge_pages` reports the host's settings for ordinary and
shared memory (VMs with shared folders use a shared memfd, which gets huge pages only
when `shmem_enabled` allows, a root-only host setting vmcraft leaves alone). Device
layout 9 adds a `virtio-balloon-pci` with free page reporting, last of all devices so
the others keep their PCI slots; Windows guests get it only with virtio drivers. Saved
states record the layout they ran with (`RunningVm::layout`), and `launcher::Saved`
(the Hyper-V set and the layout) starts QEMU with it again: layouts from
`cmdline::OLDEST_LAYOUT` (8) on can still be made, so states suspended before PERF.4
still resume.

Processors (PERF.5): new VMs keep the host's own CPU model (`host`, fastest). At
detection QEMU is asked once, with KVM, which features of each baseline model
(`host::BASELINES`, the x86-64 levels as `cmdline::qemu_cpu_model` maps them) this
host's KVM can't give (`query-cpu-definitions`' `unavailable-features`, over `-qmp
stdio` with `-machine none`): `Host::cpu_baselines`, `best_baseline` (the highest run
whole) and `missing_features`, in `host.info` and `vm.info`. `compat`'s processor row
names the best baseline when a VM on `host` comes from another processor, and turns a
baseline this host lacks features of to "off" with the missing features. `vm.move-in`
takes `cpu-model` (the VM's own spec only; snapshots keep theirs, as their memory was
saved with it). Settings › Hardware › Processors shows the same hint. `-smp` is written
out in full when the spec gives no cores per socket (`N,sockets=1,cores=N,threads=1`,
what QEMU's default has been since 6.2), so the layout doesn't depend on QEMU's
default; threads stay 1, since host threads aren't pinned. A state saved with the old
`-smp N` loads with it (checked on QEMU 8.2 and 11.2).

QEMU versions (QEMU.1): vmcraft supports QEMU 8.2 and newer (`host::OLDEST_QEMU`).
`Host::detect` reads the q35 machine versions QEMU offers from `-machine help`
(`host::parse_machine_versions`: numbered ones from 8.2 on, newest first, and those
marked deprecated), which `host.info` lists. `vm.create` takes `machine-version` (one
of them; this QEMU's newest without it), the Custom wizard's Compatibility choice.
A newer QEMU runs older machine versions, never the reverse: `Host::machine_blocker`
and `commands::vm::qemu_blocker` (machine version, then a suspended state's QEMU)
disable Power On with the reason, `vm.info`'s `machine_note` gives it or says the
machine version is deprecated, and the launcher still refuses at start
(`LaunchError::QemuTooOld`). `RunningVm` keeps the version of the QEMU it runs on;
snapshots with memory record it (`qemu`, absent before), and `snapshot::revert` given
the host's version leaves the VM shut down (`Reverted::memory_saved_by_newer`) when the
memory came from a newer QEMU. `packaging/build-qemu.sh` builds a newer QEMU into a
folder of its own for testing; CI runs the real tests with each. Detection also reads
what a given QEMU build has: `Host::vdagent` (`-chardev help` lists `qemu-vdagent`,
built only with spice-protocol's headers; without it VMs start without clipboard
sharing) and `Host::monitor_objects` (`-object help` lists `monitor-qmp`: QEMU 11.x
deprecates `-mon`, so monitors are made as objects where QEMU has them, `-mon` before)
and `Host::usb_host` (`-device help` lists `usb-host`, built only with libusb inside
QEMU; without it connecting a USB device says so instead of failing in QEMU).

Speed checks (PERF.6): `crates/bench` (binary `bench`, a tool, not shipped) measures
what vmcraft's defaults give a guest. `bench run` detects a host whose library,
networks, secrets, logs and VM folder are in a temporary folder, makes each VM through
the engine's own commands (`vm.create` from a cloud image with cloud-init, 4 vCPUs,
2 GiB, `host` CPU), attaches a disc holding `guest.py` (an ISO from `seed::iso`, on
virtio-blk, since Debian's cloud kernel has no AHCI driver), logs in on the serial
console and runs the script, which prints `BENCH name value` lines (each the median of
three tries). The host side times `vm.power-on` (`start_ms`: QEMU started and answering QMP),
the boot to a login prompt, and QEMU's CPU time over 30 idle seconds from
`/proc/<pid>/stat` (`Engine::qemu_pid`). The guest's network peer is `bench serve`
(an upload and download protocol of its own, capped at 4 GiB) on the host, reached
through slirp at 10.0.2.2, and with `--host-only` over a host-only network on a second
boot. `--repeat n` runs the whole check on n fresh VMs; the run file
(`run-<time>.json`, version 1) holds medians, ranges and what it was made with
(vmcraft's commit, QEMU, kernel, processor, guest). `bench compare` calls a drop only
when the median is more than the threshold worse, the ranges are apart and the change
is above a floor for small values; with `--again` (a second run) only drops both runs
show count, since runs on the same commit differ by more than one run's VMs.
`.github/workflows/bench.yml` runs it nightly on a self-hosted runner when `BENCH_RIG`
is `true`, measures again on a drop, and opens an issue labelled `performance` when
the drop shows twice, with the commits since the last run.

The polish-bar checks (M9.7) join it. `bench run` reads the serial port's text with
the time each piece came: the firmware is done when the boot loader speaks (GRUB's
menu or "Welcome"), the boot loader when the kernel's first line ("Linux version")
shows; `--trace` writes that timed text beside the results. After the script it shuts
the guest down from inside (`vm.shut-down`) and times a second, cold boot the same
way. Console input to frame (`typing.rs`) opens the console as the window does
(`console::Console::connect` on `Engine::open_display`, then `connect_vnc` on
`Engine::open_vnc`), turns off the guest's cursor blinking through the serial shell,
and types `a` and Backspace at the text console's login prompt in turn, 20 keys,
timing each to the next wake-up whose screen has a changed part (the console also
wakes for input sent and partial reads). `bench windows` (`windows.rs`) makes a VM as
the wizard does from the user's ISO, follows `vm.install-status` and `vm.tools`, and
counts a desktop when `vm.connect` is ready; it lets six busy answers in a row pass
while polling. Both files carry `unmapped_errors` from `log.unmapped-errors`.

Import opens each source file with `O_NOFOLLOW` and re-checks it is a regular file, so
a file swapped for a link after `verify_files` can't redirect the copy. (Windows hosts
will need `FILE_FLAG_OPEN_REPARSE_POINT` in v1.1.) At launch, QEMU opens the disks
itself right after `verify_files`; a bundle in use lives in the user's own folders, and
anyone who can write there already controls the account (out of scope in SECURITY.md).

## QMP client

`qmp::Client` uses the command and reply types generated by the `qapi` crate (MIT) from
QEMU's schema, with its own transport, because QMP replies are hostile: lines capped at
8 MiB, socket timeouts, replies matched to their command by id (late replies after a
timeout are skipped; any other mismatch stops the client instead of guessing), and at
most 1,024 queued events. Events are kept as raw JSON so ones newer than the schema
still arrive; `execute_raw` runs commands the schema doesn't know. It is synchronous:
one thread owns the client for each VM. Tests run against a scripted fake QEMU, plus an
ignored test against real QEMU that the CI `qemu` job runs.

### Guest agent

Every VM has a virtio-serial port named `org.qemu.guest_agent.0`, whose host end is
`agent.sock` in the VM's runtime folder (chardev `agent_chr`; vmcraft's own device ids
contain `_`, which spec ids can't, and the spec refuses `scsi0`). `qmp::ga::GuestAgent`
talks to `qemu-ga` there. Its protocol has no command ids, so each session starts with
`guest-sync-delimited`: a 0xFF byte resets the agent's parser, and everything before
the agent's 0xFF and the session's id is stale. Everything from the guest is hostile:
1 MiB lines, 4 MiB of stale output at most, one deadline per call (a trickling guest
can't stretch it), and replies parsed into capped shapes (64 interfaces, 64 addresses
each, addresses and prefixes checked, MACs normalised). `vm.status` reports
`guest_agent` from QEMU's `query-chardev` (`frontend-open`: the guest has the port
open), never by asking the guest, so it never waits; commands that need the agent
(addresses in M2.9) open a session with a short timeout.

## Guest tools

Guest tools (M4) come from outside vmcraft. For Windows guests they are the virtio-win
ISO: drivers (BSD-3-Clause), plus a guest agent and spice-vdagent (GPL). It is a
separate package that craft-launcher installs, never bundled or changed by vmcraft,
which only reads it and attaches it to VMs.

`engine::guest_tools` finds the ISO. The user's choice (`host.virtio-win`) comes first,
kept in the host settings file (`HostSettings`, `host.json` in vmcraft's config
folder, 0600, read bounded and strictly, paths absolute). Otherwise it takes the newest
`virtio-win*.iso` in the folders distributions install it to (`/usr/share/virtio-win`),
looking at no more than 64 files in each. `Host::virtio_win` holds the result or why
there is none, and `host.info` reports it. A file counts as virtio-win when its volume
label is `virtio-win-X.Y.Z` (the version) and its top folder has the `vioscsi` and
`NetKVM` driver folders; whether `virtio-win-guest-tools.exe` is there is noted, since
ISOs before 0.1.173 lack it.

The `iso` crate (low layer) reads only what that needs: the primary volume label and
the top folder, with Joliet's names when the image has them. The image is hostile: a
bounded number of descriptors, 2048-byte blocks, the folder within the volume and read
to at most 256 KiB, every record within its sector and folder, names holding a
separator or control character dropped. It never reads file contents.

Every VM has an empty tools CD/DVD drive, `tools_cd` (device layout 7, M4.2), after its
own drives. Windows and other x86 guests get it on the first SATA port the spec leaves
free, since Windows Setup reads SATA without drivers. Linux and BSD guests, and Arm
VMs, get a SCSI drive on the virtio-scsi controller, added for it when the disks don't
need it (layout 8, M4.9): minimal kernels such as Debian's cloud one have no SATA
driver. A Windows VM whose disks and drives take all six SATA ports has none, and
`cmdline::tools_drive` says why. It is never in the spec and never booted from.
`vm.tools-disk` puts virtio-win in it (`blockdev-change-medium`, read-only, forced past
a guest's tray lock), empties it (`eject`, forced), or says what is in it, read from
`query-block` (only the drive's own entry; its file name bounded). A VM started before
layout 7 has no such drive, and the command says to restart it.

A Windows VM made on a host with virtio-win (M4.6) gets virtio devices (a virtio-scsi
disk, a virtio-net adapter) and `VmSpec::tools_at_start`: each fresh start (not a
resume, whose drive keeps what it had) puts the host's virtio-win in the tools drive
right after QEMU starts, well before Setup asks for a driver, or warns when the host
has none. `vm.tools` clears the flag once the tools are seen installed or out of date.
The spec names no path, so a VM moved to another host gets that host's virtio-win.
Without virtio-win, `vm.create` gives a Windows VM a SATA disk and an e1000e adapter,
which Windows has drivers for, and says why (`note`; the New VM form says it before
Create).

Once the virtio drivers are in (M4.7), `vm.tools` offers better devices to a Windows
VM that still has the standard VGA or an e1000e adapter (`virtio_devices: offered`).
`vm.use-virtio-devices` only records the choice (`VmSpec::virtio_at_next_start`). The
next fresh start applies it before launching (`VmSpec::switch_to_virtio`: `virtio_gpu`,
shown as virtio-vga with one head, and virtio-net in place of e1000e, keeping each MAC
and network). A resume never does: a saved state loads only into the devices it was
saved with, and a suspended VM's spec isn't changed under it.

A guest whose memory comes back (a resume, or a revert to a snapshot with memory)
wakes with the time it had when that memory was saved. `engine::clock` (M4.8) sets it
to the host's through the guest agent (`guest-set-time`), best effort on a thread of
its own (`ClockSync`, kept on the `RunningVm`). It opens a fresh connection for each
attempt and retries for a minute while the agent is quiet. It stops when the agent
refuses or the VM's runtime folder is gone. `vm.status` reports it as `clock`.

Linux and BSD guests get vmcraft's own tools disk (`vm.tools-disk` with `linux`, M4.3).
`guest_tools::unix_tools_image` builds it with the seed crate's ISO writer: label
`<name>-tools`, holding `INSTALL.SH`, `README.TXT` and `VERSION` (plain ISO 9660 names,
which guests show in lowercase), the same bytes for the same build.
`write_unix_tools` keeps it in `<runtime>/tools/` (private), rewritten only when the
bytes differ. The script's source is `crates/engine/src/guest_tools/install.sh`
(POSIX sh, MIT OR Apache-2.0), with `@NAME@` and `@VERSION@` filled in from
`branding::DIR_NAME` and the workspace version (`TOOLS_VERSION`). Run as root, it
installs qemu-guest-agent (and spice-vdagent when the guest has a desktop session)
with the first package manager it finds, enables the agent through systemd or OpenRC
(FreeBSD: rc.conf and the virtio console module), and only then writes the version to
the marker `/var/lib/<name>/tools-version` (FreeBSD: `/var/db/<name>/`), which M4.4
reads back. It downloads nothing but those packages; `--dry-run` prints the steps.

`engine::tools_status` says whether the tools are in place (`vm.tools`, M4.4). `read`
asks the guest agent once: `guest-info`, then on Windows `guest-get-devices` (only
virtio PCI devices, vendor 0x1af4, kept), elsewhere the marker through `guest-file-*`.
The running VM keeps that (`RunningVm::tools_seen`) until the agent's port closes or a
refresh is asked for, so `vm.status` reports `tools` without waiting on the guest.
`assess` compares it with the host each time: the oldest virtio driver's build
(`100.x.y.28500` is virtio-win 0.1.285) against the host's virtio-win, or the marker
against vmcraft's version. No agent is `missing`; an agent without a marker or
driver list counts as `installed`, saying why. All of it is guest data: texts cleaned
and bounded, lists capped, versions parsed strictly.

`vm.install-tools` (M4.5) puts the right disk in and, with the guest agent connected,
hands the installer to `engine::tools_install`: `Installs` keeps each VM's latest
install and follows one per VM on a thread of its own, opening a new agent connection
for each call (QEMU serves one client at a time). Windows runs virtio-win's installer
quietly from whichever drive holds it, through PowerShell; Linux and BSD mount the disk
by label, copy `install.sh` out and run it, under `systemd-run --wait` when the guest
has systemd. The installers replace the guest agent, so an agent that answers but no
longer knows the process means `agent-restarted`, not a failure. `vm.tools` carries
the install's progress, and a newly finished install makes it read the guest again.
The UI's Guest tools panel (`ui_egui::tools`) shows the badge, the progress and
Install or Update Guest Tools on a running VM's summary page.

## Launching a VM

`engine::launcher::start` checks the bundle, the QEMU version against the spec's pinned
machine version, and picks UEFI firmware from QEMU's firmware descriptor files (Secure
Boot VMs get the build with Microsoft's keys enrolled). It then starts swtpm (for VMs
with a TPM) and QEMU, and connects over QMP. `cmdline::qemu_args` is a pure function:
block devices and devices are passed as JSON, and values in QEMU's `key=value` options
have commas doubled, so paths and names can't inject options. Each disk is given to QEMU
layer by layer (`Bundle::disk_chains`, worked out from the snapshot tree): the base
first with `backing: null`, every layer under the VM's own image read-only, and each
layer's `backing` naming the node below. QEMU therefore never opens a file named inside
a qcow2 header, even if one changes after `verify_files`; linked clones (M1.8) rely on
this for bases outside the bundle. Node names come from the disk's place (`d0`, `d0f`,
`d0b1`, ...), within QEMU's 31-character limit; devices keep the disk's id. Disk I/O
(PERF.2, `cmdline::DiskIo`): every image file is read and written with `aio=io_uring`
when `qemu-img` could open a file that way at host detection (`host::has_io_uring`),
else with QEMU's thread pool, always through the host's page cache (direct I/O was
measured slower and is not used); each virtio-blk disk has an I/O thread of its own
(`io-d0`, ...) and the SCSI controller one for its disks and drives (`io-scsi0`) on QEMU 9.0 and
later only (`cmdline::scsi_iothread`: on 8.2 a CD/DVD medium swapped behind it could
hang QEMU for good while other guests kept the disks busy, found in M9.4); the
VM's own image gets a 128 MiB L2 cache (`cmdline::L2_CACHE_BYTES`, which QEMU trims to
what the image needs); a snapshot's overlay, added while the VM runs, gets the same
options (`RunningVm::disk_io`). New empty disks are made with metadata preallocation.
QEMU runs under
`-sandbox` (seccomp: no spawning, no privilege changes), with its display as described in
"Console" below. Bridged,
host-only and private networks are refused until M2; NAT uses QEMU's user networking
until vmcraft's own NAT. The psABI baselines `x86-64-v2/v3/v4` map to the QEMU models
with those features. Per-VM sockets and logs live in `$XDG_RUNTIME_DIR/vmcraft/<id>`
(mode 0700); a second start of a running VM is refused. Dropping a `RunningVm` kills
QEMU and swtpm, so vmcraft never leaves processes behind. Minimum QEMU: 6.2 (JSON
`-device`); tested with 8.2.

## Console

Every VM has a display device (device layout 4, M3.1): virtio-vga for Linux and BSD
guests (VGA-compatible, so firmware and installers show), the standard VGA for Windows
and other guests until M4 installs virtio-gpu drivers, virtio-gpu on Arm. Every VM also
has a USB controller (`usb_ctl`, qemu-xhci) with a tablet for absolute pointing, plus a
USB keyboard on Arm, which has no PS/2.

QEMU shows the display through its D-Bus display in peer-to-peer mode
(`-display dbus,p2p=yes`): it joins no bus and listens nowhere. `RunningVm::open_display`
makes a socket pair and hands QEMU one end over QMP: `getfd` with the socket attached
(`qmp::Client::execute_with_fd`, `SCM_RIGHTS` through rustix; only `getfd` and `add-fd`
may carry a file), then `add_client` with protocol `@dbus-display`. QEMU then serves
`org.qemu.Display1` on the other end, which the caller keeps. Each call gives a
connection of its own, so only whoever holds a socket reaches the display.
`Engine::open_display(bundle)` does this for a VM the engine runs. The host agent's
`display` method does it for front ends in other processes, passing the socket with its
reply the way `netd` passes macvtaps (`agent::Client::open_display`). It isn't on the
REST API, which can't carry files.

`Host::dbus_display` records whether QEMU lists `dbus` under `-display help`. On Debian
and Ubuntu it comes in `qemu-system-modules-opengl`, which craft-launcher must install
with QEMU. Without it VMs run with `-display none` and the same devices, and the
console reads QEMU's VNC server instead (see "VNC fallback" below).

The `console` crate (engine layer, no egui; M3.2) turns that connection into a picture.
`Console::connect(stream, changed)` registers a listener for the VM's first console
and runs it on a thread of its own, holding the D-Bus connections. A shared `Screen`
holds:

- the frame (RGBA, rows without padding);
- a surface counter, which rises with each mode change;
- the rectangle changed since the front end last took it;
- whether the guest's display is on;
- the pointer's shape and position;
- a count of refused messages, with the last reason;
- why it closed, once it has.

`changed` runs after every message, so the front end can ask for a repaint.
`Console::with_screen` reads the screen under its lock.

QEMU is treated as hostile (`console::frame`):

- Surfaces are at most 16,384 on a side and 2^25 pixels; pointer shapes at most 512.
- Strides and data lengths are checked before anything is read.
- Pixel formats are decoded from pixman's format code, 16 or 32 bits in ARGB, ABGR,
  BGRA or RGBA order. Any other format is refused, never guessed.
- A display is always opaque; only pointer shapes keep their alpha.
- Updates must be whole messages (positive sizes, all their rows' data) and are then
  clipped to the surface. Real QEMU sends a new mode's updates before its new surface:
  SeaBIOS's 720 × 400 text mode updates arrive on the 640 × 480 surface.
- A refused message changes nothing and is counted.

Only plain 2D messages are used. The listener offers no optional interfaces, so QEMU
never sends shared-memory frames (a file QEMU shrank under the mapping would crash the
viewer with SIGBUS). It never sends GPU buffers either (QEMU runs without GL; importing
them would need `unsafe`); any that arrive are closed and counted.

The D-Bus side is vmcraft's fork of `qemu-display` 0.2.1 (MIT) in
`third_party/qemu-display`, outside the workspace's lints and layers. USB redirection,
which links the LGPL libusbredir and libusb, is an optional feature there, off.
`VMCRAFT.md` there lists every change.

The console thread holds the connections until the front end drops the `Console` or
QEMU closes the display (the display connection's messages end, as when the VM stops);
either way the listener goes, and the screen is marked closed.

The window (`ui_egui::console_view`, M3.3) keeps one `ConsoleView` for the VM in front
while it runs, whichever page its tab shows. `Backend::open_display` (Linux only; the
agent's `display`, or the engine in the desktop app's own process) gives the socket, and
`Console::connect` runs on a short-lived thread so the window never waits on QEMU. Each
frame takes the changed rectangle under the screen's lock, copies it out
(`Frame::region`) and uploads it with `TextureHandle::set_partial`; a new surface
replaces the whole texture. A failed or closed console is retried every 3 seconds while
the tab thinks the VM runs, and a closed one makes the window read the VM's state again.

`vm.console` is an engine command: it checks the VM runs here with a display, which a
CLI or MCP caller can use too. The window catches it, as it does `vm.connect`, and
shows the console in the VM's tab instead of the summary (`view.summary` goes back);
Power On from the window does the same. `view.fit-console` toggles between fitting the
tab and one guest pixel per screen pixel, scrolled. The summary page shows a live copy
of the console that opens it when clicked. On other systems, and in the browser build,
the view says why there is no console (the browser gets one with M3.10's VNC or the
WebRTC console).

Input (M3.4) goes the other way on the same connection: `Console::send(console::Input)`
queues keys (QEMU key numbers), pointer buttons, absolute positions and relative motion,
and the console's thread delivers them in order to `org.qemu.Display1.Keyboard` and
`Mouse`. It also follows `Mouse.IsAbsolute` into `Screen::absolute`. In the window,
`console_input::Capture` decides what goes: a click on the screen captures; Ctrl+Alt
alone, the window losing focus, or an absolute pointer leaving the screen releases, and
lifts whatever the guest still holds. While captured, `Vmcraft::command_input` adds a
command gate that refuses every command, so no window shortcut takes a key from the
guest. Keys go by position (`keys::qnum`, from egui's physical keys), so the guest's
own layout applies. A relative pointer locks and hides the host's while captured. The
guest's pointer shape (`CursorDefine`, `MouseSet`) is drawn over the screen. Ctrl+Alt+Del,
which the host keeps, is `vm.send-ctrl-alt-del` (QMP `send-key`).

Full screen (M3.5, `view.full-screen-console`, Ctrl+Alt+Enter) draws the console alone
under a slim toolbar (`menus::FULL_SCREEN`) and asks the window to fill the display
(`ViewportCommand::Fullscreen`); it ends when the VM in front no longer shows a console.
While captured, the capture keeps Ctrl+Alt+Enter from the guest and the window toggles
full screen itself. With Resize Guest to Window (`view.autofit-guest`, on by default) a
fitted console asks QEMU to pass its room to the guest (`Console::resize`, D-Bus
`SetUIInfo`) once the room has settled for 0.4 s: whole pixels, widths a multiple of 8,
at least 640 × 400, each size once. Guests with virtio-gpu drivers or spice-vdagent
follow; a display that can't (QEMU refuses) is noted in `Screen::resizes`, and the
console stops asking.

The window takes guest input once per frame (`guest_input::Once`): never in a
measuring run, and once only when a frame runs several passes. Pointer, wheel and focus
come from egui's input; keys, text and Copy/Cut/Paste come from
`craft::ui::runtime::keys::leftover_events`, the events no command took. egui turns
Ctrl+C, Ctrl+X and Ctrl+V into clipboard events, so a captured console turns them back
into key presses (`Capture::clipboard_key`).

craft's key stage keeps the window's navigation keys when nothing holds them (Tab and
Shift+Tab move focus, Escape cancels, F10 and a lone Alt focus the menu bar, Alt and a
letter open a menu, F6 moves between panes), so they never reach the leftovers. While a
console (or the serial console) has the keyboard, `guest_input::hold` makes its screen a
focused craft canvas (`focus::host_canvas` with `KeyUse::CANVAS`, keeping Tab, claiming
those chords, listing every edit command), claims the next lone Alt
(`keys::claim_alt_tap`) and sets egui's focus-lock filter (Tab, arrows, Escape); its keys
then stay in egui's input, where the console reads them. Without the capture it gives the
focus back.

The clipboard (M3.6) goes through QEMU's vdagent: a `qemu-vdagent` chardev (clipboard
on, pointer off) on a `com.redhat.spice.0` virtio-serial port, which spice-vdagent in
the guest opens. The console is the D-Bus display's clipboard peer
(`org.qemu.Display1.Clipboard`, registered on the console's connection, unregistered
when it ends; QEMU takes one peer at a time). A guest grab makes the console's thread
ask QEMU for the text (5 s limit, text type only, at most `console::MAX_CLIPBOARD`);
`ConsoleView` puts it on the host's clipboard with `ClipboardHandle`. When the console
takes the keyboard, the window reads the host's text through `backend::HostClipboard`
(the desktop's `SystemClipboard`) and `Console::offer_clipboard` grabs the guest's
clipboard with a serial past the last one seen; the guest's paste is answered from
that text. QEMU saves the vdagent's state only from machine version 10.1, so
`cmdline::clipboard_port` gives the port to those VMs always and to older ones only
with the spec's `clipboard` (set by `vm.clipboard`), in which case
`snapshot::memory_blocker` turns off Suspend and memory snapshots.
`cmdline::device_layout(spec)` is 5 with the port and 4 without, so saved states of
VMs without it stay usable.

Sound (M3.7) is QEMU's own: `cmdline::sound` gives every VM an HDA controller and
codec (`hda-micro`, with an input, when the spec's `microphone` is on) on one
`-audiodev`, whose driver is `Host::audio` (`host::pick_audio`: PipeWire, else
PulseAudio, else `none`), with the VM's name as the stream name. vmcraft links no
audio library and moves no samples; the system's mixer controls the volume.

The serial console (M3.11, `vm.serial-console`, `ui_egui::serial_view`) is a second page
in the VM's tab. COM1's chardev (`serial.sock`) takes one client at a time;
`RunningVm::open_serial` connects, and the agent's `serial` method hands the socket over
like `display`. The window reads on a thread of its own into a bounded channel (16 KiB
pieces, at most 256 KiB taken per frame), so a guest flooding the port never stalls it,
and writes on another. `terminal::Terminal` wraps the vt100 crate (MIT): its calls run
under `catch_unwind`, and a parser that panics on hostile output is replaced with a
fresh one. Size is clamped (24 × 80 to 200 × 500), with 2,000 lines of scrollback.
A click on the terminal captures the keyboard (the same command gate as the console);
keys are encoded as an xterm does (`terminal::key_bytes`, application cursor mode
honoured), pastes are bracketed when the guest asked and never carry the markers
themselves. The serial port has no size signal, so the page suggests the `stty rows …
cols …` to type.

### Several displays

A VM can have up to four displays (M3.8; spec field `displays`, written only when more
than one; `vm.displays` on a shut-down VM; Settings › Display). They are heads of its
virtio-gpu device (`max_outputs`), so only VMs whose display is virtio-gpu
(`cmdline::multihead`: Linux and BSD guests on x86, every Arm guest) get more than one;
Windows and other guests keep the standard VGA, with one, until M4's drivers.
`cmdline::display_heads` is what QEMU is given. Each head past the first also gets a USB
tablet bound to it (`usb_tablet_<n>`, `display=display_0,head=<n>`): QEMU sends a
console's absolute positions to the tablet bound to it, and the first head's to the
unbound tablet, as with one display. The guest has to map each tablet to its output.
`vm.info` reports `display` (`heads`, `multihead`, `max`). Saved states keep the spec
they were saved with, so the heads need no device layout number.

Each head is a console of QEMU's D-Bus display (`Console_<n>`).
`Console::connect_to(stream, id, changed)` listens to one, each on a connection of its
own, and `Screen::consoles` lists the display's console ids (the VM's `ConsoleIDs`, at
most 16). Only console 0 registers as the clipboard peer, since QEMU takes one at a
time. The window keeps the first head in the VM's tab and, while the console page
shows, opens a `ConsoleView` for each other head (`Vmcraft::sync_heads`), drawn in a
`craft::ui::shell::ViewportWindow` of the app's own kind ("<VM>: Display 2", 800 × 600 at
first, placement saved per head), or a layer where the system has no OS windows (tests,
the browser). Each view keeps its own capture, retry and resize-to-window; closing a
window hides that head until Open Console is chosen again, and Ctrl+Alt+Enter in one
makes that window alone full screen. VNC shows the first head only.

### VNC fallback

Every VM also runs QEMU's VNC server (M3.10), on `vnc.sock` in its runtime folder
(`-vnc unix:…,share=force-shared`), never on the network: the folder is private to the
user (0700), so only their own programs reach it. `share=force-shared` keeps every
viewer connected; none can ask for the screen alone. `RunningVm::open_vnc`,
`Engine::open_vnc`, the agent's `vnc` method (socket attached, like `display`) and
`Backend::open_vnc` hand out connections. `vm.console` answers `{"display": "dbus"}`
when QEMU has its D-Bus display and `"vnc"` otherwise; `ConsoleView::open` tries the
D-Bus display first and falls back to VNC.

The `rfb` crate (low layer, `wasm = true`, so the web build can use it) is a VNC client
without I/O, written from RFC 6143: `Client::feed` takes the server's bytes in pieces of
any size, `take_output` gives what to send, `take_events` what happened (ready,
resized, damage, pointer shape, bell, cut text). It speaks RFB 3.3, 3.7 and 3.8 with
security None only, and asks for 32-bit true colour and ZRLE, Hextile, CopyRect and
Raw, with the Cursor and DesktopSize pseudo-encodings and QEMU's extended key events
(keys by QEMU key number, as the D-Bus console sends them). It keeps the screen as RGBA
and asks for the next incremental update after each one. The server is hostile: sizes
are checked before anything is allocated (16,384 a side, 2^25 pixels, pointer shapes
512, ZRLE 64 MiB compressed and bounded when inflated, so a zlib bomb is refused),
rectangles must lie on the screen, Hextile subrectangles in their tile, ZRLE runs and
palette indices in theirs, and an error ends the session for good. Large rectangles
are read a row or tile at a time, so a slow server never makes it parse the same bytes
twice. Tests feed every encoding whole and one byte at a time (same screen), and a
seeded fuzz loop throws mostly well-formed headers with random bodies at it.

`Console::connect_vnc` (in `console::vnc`) does the handshake (10 s limit), then runs
two threads over the same `Screen` the D-Bus console fills: one reads and applies the
client's events (a new screen replaces the frame, damage is copied and marked, an empty
pointer shape hides the pointer), one writes input. Keys go as extended key events;
buttons as VNC's mask (wheel bits 3 and 4; the side buttons have no bit and are
counted as refused); absolute positions are clamped to the screen and remembered, so the
pointer shape is drawn where it was sent, since VNC never says where the pointer is.
Relative motion, room and clipboard requests have no VNC counterpart here:
`Screen::absolute` is `true`, `resizes` and `clipboard` are `false`, so the window
doesn't ask the guest to resize and says the display doesn't share its clipboard.
Dropping the console shuts the socket down and joins both threads.

Other VNC viewers of the user's can open the same socket (Remmina's VNC plugin takes a
`unix://` path), sharing the screen with the console.

### Drag-and-drop

Files dropped on a console (M3.9) go into the guest through its guest agent, never
through a shared folder. `ConsoleView` registers the drawn screen as a craft drop target
for `OsFiles` and keeps the dropped paths; the window hands them to
`Vmcraft::drop_files`, which runs `vm.drop-file` for each (`ui_egui::copies`).

`engine::transfer` does the copying. The drop folder is `/var/tmp/<DIR_NAME>-drop` in
POSIX guests and `C:\Users\Public\Downloads\<DIR_NAME>-drop` in Windows guests
(`vm.drop-file` takes another absolute folder, refusing `.` and `..` parts). Only the
host file's own name is used, checked by the guest's rules (`guest_name`): no `/` or
`\`, control characters, `.` or `..`, at most 255 bytes, and in Windows guests none of
`<>:"|?*`, no trailing dot or space and no reserved device name. Before writing, the
copy opens the name for reading; if it exists, it tries "name (2).ext" up to 99, so a
file in the guest is never overwritten. The check and the create are separate agent
calls (qga's `guest-file-open` has no exclusive mode), so a guest program creating the
same name in between could be overwritten. The POSIX folder is made with mode 1777
like `/tmp`, and the agent writes as root: Linux's `protected_symlinks` (on by default)
stops root following another user's symlink planted in such a folder.

A copy opens the file with `wb`, making the folder with `guest-exec mkdir` (waiting for
it through `guest-exec-status`) the first time the open fails, then sends 64 KiB pieces
as base64 `guest-file-write`s and checks each count (short: "is its disk full?"). QEMU
serves one agent connection at a time, so a copy lets go every 4 MiB and reconnects
(qga's file handles outlive the connection), letting the engine's own agent calls
(addresses, shutdown) in between. Each call has a 10 s deadline, and every answer is
checked like any guest data. On failure the handle is closed and the message says what
stays in the guest.

`Transfers` keeps each VM's copies in a queue run by one thread, started with the first
copy and ending with the last, so copies into one VM keep their order and engine
commands never wait on a guest. Each entry has its bytes done and a cancel flag (a
waiting copy cancelled never starts); the 50 most recent finished entries are kept for
`vm.transfers`. The window polls `vm.transfers` every half second while a copy it
started is unfinished, shows the line over the console with **Stop Copying**
(`vm.cancel-transfer`), and turns each end into a message.

## Commands

`engine::commands` holds every user-visible action. A `Command` has an id
(`vm.power-on`), a label, a one-sentence description, an optional shortcut, typed
parameters (`ParamSpec`: text, absolute path, integer range, flag or choice, each with
its own description and optional default), an enabled check that returns the reason
when it is off, and either an implementation or the milestone it is planned for.
`Registry::run` checks arguments first (every problem at once: unknown names, missing
required ones, wrong types or ranges), then the enabled check, then runs the command
against the `Engine` (this host plus the VMs it is running). Planned commands answer
"Not yet implemented" with their milestone. `Registry::describe` gives the whole set as
JSON, for the CLI's help, the MCP tool list and the UI's binding check. Commands never
open dialogs; the UI collects arguments and then runs the same command.

Ready in M0: `vm.create`, `vm.import`, `vm.info`, `vm.verify`, `vm.power-on`,
`vm.shut-down`, `vm.power-off`, `vm.status`, `host.info`, `release.verify`. Planned:
`vm.suspend`, `vm.snapshot`, `vm.clone` (M1), `vm.connect` (M2), `vm.console` (M3),
`vm.move` (M7). Until the host agent (M0.7) exists, running VMs live in the process that
started them.

### Jobs (M7.2)

Long commands (moves, imports, OVA export and import) run as jobs (`engine::jobs`). The
command checks its arguments under the engine like any other, hands its work to
`Jobs::start` and returns `{"job": <id>}` at once. The work runs on a thread of its own
without the engine, so the agent keeps answering; it reports a phase and progress
through a `Ticket` (whose `progress` doubles as `package::write`'s callback) and stops
when the ticket says it was cancelled, removing what it made. Work that needs the engine
at the end (adding a VM to the library) returns an `Outcome::Finish` step, which runs
under the engine at the next `Registry::run` or agent reap (`Engine::settle_jobs`); a
job cancelled before that never takes it. While a job runs on a VM (its bundle,
canonicalised), commands that name that bundle are refused, and shown disabled, with
"<label> is in progress on this VM", except those in `commands::READS_ONLY`; one job per
VM, at most eight running, the latest 32 finished kept until `job.dismiss`.
`job.list` reports each job's id, command, label, bundle, state (`running`, `done`,
`failed`, `cancelled`), phase, done and total, result or why; `job.cancel` stops one.
`Engine::shut_down_all` cancels every job first and gives them ten seconds to clean up.
The window (`ui-egui::jobs`) asks `job.list` every half second while a job runs and
every five seconds otherwise (so it sees jobs the CLI started), shows up to three
running jobs in the status bar with their progress and a Cancel button ("and N more"
beyond), and tells the user when a job it saw running ends, then reads the library
again.

The process that starts a VM holds an exclusive lock on `<runtime>/<id>/lock` for as long
as it owns it; taking that lock is also what stops two starts racing. Other processes
try the lock without waiting: if they can't get it, the VM is running elsewhere, and
they report that instead of "stopped" and refuse to control it (QMP serves one client).
They never probe the QMP socket: QEMU accepts nothing while its client is connected, so
probes fill the listen queue and a later `connect` blocks.

## CD/DVD drives (HW.1)

`engine::commands::cdrom` has `vm.cdrom` (put a disc image in a drive, or eject it, by
drive id or the first drive), `vm.cdrom-status` (the drives, and for a running VM what
QEMU has in each, as `inserted`), `vm.cdrom-add` and `vm.cdrom-remove` (shut down only;
a new drive is the first free `cd<n>`, has no boot order, and is refused when the SATA
ports would leave none for the tools drive). `vm.cdrom` runs while the VM is shut down
or running, never while it is suspended (its saved state holds the drives) or in
another process, or on a template. The spec keeps the choice; a running VM's
`RunningVm::change_medium` (QMP `blockdev-change-medium`, raw, read-only, forced) or
`eject_drive` (QMP `eject`, forced) applies it first, so a refused change keeps the spec as
it was. The tools drive goes through the same methods (`media`, by the drive's qdev id).
Each change is written in the VM's log. Images must be readable files given by absolute
paths.

## Memory and processors (HW.4)

`engine::commands::hardware` has `vm.set-memory` and `vm.set-cpus` (with an optional CPU
model: `host` or an x86-64 level). Both need the VM shut down and not a template
(`network::when_changeable`), check against this computer through `logging::host::Facts`
(refused past its memory or logical processors, a warning past half its memory), and
save the spec. A VM's own log covers runs only, so the change goes to the app's log; the
next start's log shows the new values in its command line. Snapshots keep the settings
they were taken with, so returning to one restores the memory its saved state needs.
Settings' Hardware page has Memory and Processors panes in place of their read-outs.

## Device bar (LOG.5)

Under the console page's screen, `ui_egui::device_bar::DeviceBar` draws one icon per kind
of device (hard disks, CD/DVD, network, USB, shared folders, display, processors) and
View VM Log. The window keeps one bar, for the VM in front, and reads
`vm.device-status` when it is due (once a second; at once after an action), through the
backend like any command. `vm.device-status` (`engine::commands::devices`, a read that
runs during jobs and is never written in the VM's log) gives the spec's devices and, for
a running VM, QMP's `query-blockstats` bytes per disk, `query-block` media per drive,
each adapter's cable, the USB devices given to it and the accelerator (`RunningVm::accel`).
The disk icon lights for 1.5 s whenever the disks' total changes. Each icon opens a
popover whose buttons answer with a `device_bar::Action`: a command to run (`vm.cdrom`,
`vm.link`), a window command to fire (`vm.settings`, `vm.removable-devices`,
`view.fit-console`, `view.autofit-guest`, `view.full-screen-console`, `vm.log`), or a disc
image to pick (`PickFor::BarImage`, then `vm.cdrom`). `vm.link` uses QMP `set_link` on the
adapter's device id; `RunningVm` remembers which cables are out, and every start plugs
them in (an adapter set to Disconnected stays so and can't be plugged in). The disc, USB
plug and processor icons are `DeviceGlyph`, painted in code for vmcraft (ATTRIBUTION.md);
the rest are craft's catalogue icons.

## Logs (LOG.1 to LOG.4, LOG.6)

The engine and programs write records through the `log` facade; only the programs
install a logger, through `logging::start` (craft-libs' `craft_platform::logs`, as the
other Craft apps). Each program has its own file in `~/.local/state/vmcraft/logs/`
(`$XDG_STATE_HOME` when set; the folder is made 0700): `vmcraft.log` (desktop),
`vmcraft-agent.log` (also on standard error, so the journal has it) and
`vmcraft-cli.log` (only for commands, which may run a VM in the CLI's process). Each start
moves the previous log to `.1.log` and that to `.2.log`; a second instance writes
`<program>-<pid>.log` instead; a log stops growing at 16 MiB. craft's crash hook writes a
panic to the log and, with a backtrace, to `crash-<day>.log`. `vmcraft-netd` runs as
root under systemd and keeps to the journal.

The filter is `logging::default_filter()`: debug for every vmcraft crate (a test checks
the list against the workspace) and the `vmcraft*` programs, warning for libraries;
`RUST_LOG` replaces it. Each run's log opens with `log opened: <program> <version>,
process <pid>` and the host's facts (`logging::host::Facts`: OS, kernel, processor,
threads, VT-x or AMD-V, memory, KVM), and ends with `log closed: ... stopped after <time>`
when the program ends normally; a start that rotates finds a previous log opened and never
closed and warns that the run ended unexpectedly.

`Registry::run` logs every command as `logged_call(id, arguments)`: the id and its
arguments' names, never their values (passwords, keys, the user's paths), with the time
it took. Success is debug, or trace for polled reads (`polled`: `READS_ONLY`, `*.list`,
`*-status`, `*.status`, `host.info`); refusals (unknown, not implemented, bad arguments,
disabled) are info; failures are warnings. Jobs log their start, end, failure and cancel,
and the engine logs VMs starting and stopping, at info.

Each VM also has its own log, `Logs/vm.log` in its folder (`bundle::LOGS_DIR`; 0700,
files 0600), written by `engine::vm_log::VmLog` rather than the `log` facade, in the
same line format (`logging::format_line`, thread `vm`, target `vmcraft`, `event`,
`command` or the helper's name). `launcher::launch` opens it (moving earlier runs to
`vm.1.log` to `vm.3.log`) once QEMU's arguments are built and writes `vm_log::header`: the
host, QEMU, machine and every device, then the command line with `hide_secrets`. The
`RunningVm` holds it: `record_events` reads QMP events without waiting
(`qmp::Client::poll_events`) and is called by `Engine::reap_exited` and before the VM is
stopped; `Registry::run` sends each finished command that names a `bundle` to
`Engine::log_to_vm`. When the `RunningVm` is dropped it ends the log with the tail of
the runtime folder's `qemu.log`, `swtpm.log` and `virtiofs-*.log` (each line at a level
read from its words), QEMU's exit (`vm_log::ending`) and the running time. `RunningVm::stopping` records
whether vmcraft ended QEMU (Power Off's `quit`, or the kill in `Drop`): a signal it
didn't send (the out-of-memory killer, `kill` from a shell) is an error, "something
outside ended it", so Next Error finds it; a clean exit (the guest shut down, or `quit`)
is info either way. The real tests are `engine/tests/logs_real.rs` (a run step by step,
checked through `vm.log`, with no word of the secret store in any log; QEMU killed from
outside) and `next_error_finds_a_qemu_killed_from_outside` in `ui-egui/tests/logs.rs`. A run's log
stops at 8 MiB. `Logs/` is not bundle content: `verify_files` lists only known files, so
verify, clone and move leave it out.

Logs are read back by `logging::read` (one parser for both, since both use
`format_line`): `read` takes only a regular file (`symlink_metadata`, so a link planted
in a VM's `Logs/` is refused), its last 32 MiB, lossily decoded; `parse` makes an entry of
each line in the format and adds other lines to the entry before (a message's further
lines, a backtrace), or makes them an entry with no level at the top; `select` filters by
least level and search words and cuts a page. The commands are `engine::commands::logs`:
`log.read` (`program` desktop, agent or cli, `run` 0 to 2, the folder `Host::logs`),
`vm.log` (`run` 0 to 3, `vm_log::file_name`), `log.folder` and `vm.log-folder`. They are
polled reads (trace level), and `vm.log` is in `READS_ONLY`, so it runs during a job and
is not written into the VM's log.

The viewer is `ui_egui::log_view::LogViewer`, one modeless craft `Dialog` per log
(`Source::App` or `Source::Vm`), held by the app in `log_views`. The app fires `log.read`
and `vm.log` (backend commands, so the bindings test knows them) to open one; each frame
a viewer whose view changed (`stale`) gives its `request()`, the app runs it on the
backend and hands back the answer (`load`). The table is a craft `List<u64>` keyed by the
entry's line, with columns: levels are craft `CellStatus` cells in `Tone::Bad` and
`Tone::Warn`, debug rows `RowInk::Dimmed`. The viewer answers with an `Action`: Copy
(through craft's clipboard), Reveal (`OpenRequest::Reveal`, which craft runs off the UI
thread), a note, or closed.

## Command line

`apps/cli` (binary `vmcraft-cli`) has no actions of its own. `<group> <action>` names a
registry command, each parameter is an `--option` (required ones may also be given in
order), relative paths are made absolute, and help text is written from the registry.
Results print as indented `key: value` lines, or as JSON with `--json`. `verify <file>`
is short for `release verify`, with `SHA256SUMS` and its signature found beside the
file. Exit codes: 0 done, 1 failed, 2 wrong command line, 3 can't run now (disabled or
not implemented). Until the host agent, `vm power-on` stays in the foreground: the
first Ctrl+C (or SIGTERM or SIGHUP) asks the guest to shut down, and a second one, or
two minutes without a shutdown, powers it off. QEMU and swtpm run in their own process
group so a terminal's Ctrl+C reaches vmcraft rather than killing QEMU outright.

## Host agent

`vmcraft-agent` (`apps/agentd`, over the `agent` crate) owns one `Engine` for the user,
so VMs keep running after the command or window that started them is gone. It serves
the JSON control channel on `$XDG_RUNTIME_DIR/vmcraft/agent.sock`: one JSON object per
line each way, methods `hello` (versions and protocol number), `describe`,
`availability`, `run`, `display`, `vnc` and `serial` (the console's D-Bus display,
VNC server or serial port's socket, attached to the reply; see "Console"). Replies carry the request's `id` and either `result` or
`error` with a code (`unknown`, `not-implemented`, `disabled`, `bad-arguments`,
`failed`, `bad-request`), so clients rebuild the same `CommandError` a local run gives.

- Only this user can connect: the runtime folder must be a real folder owned by the
  user with no access for others (`host::ensure_private_dir`, also used by the
  launcher; the `/tmp` fallback could otherwise be made in advance by another user),
  and the socket is mode 0600.
- Requests are still hostile: lines capped at 1 MiB, unknown fields refused, at most 64
  connections, idle connections closed after 10 minutes, and every malformed request
  answered with `bad-request` instead of a crash.
- Commands run one at a time under the engine's lock; a long one (importing a large
  VM) makes the others wait. Exited VMs are reaped every second.
- One agent per user (`agent.lock`). SIGTERM or Ctrl+C asks every guest to shut down
  and powers off any still running after 60 s, inside systemd's default 90 s stop
  timeout.
- Autostart (M6.2): at start, a thread runs `agent::autostart::start_all`, which reads
  the order from the library (`engine::autostart::plan`) and starts each VM through
  `vm.power-on` (`engine::autostart::run`, over a `Starter` trait so tests use a fake).
  The engine lock is held only while a VM starts or is asked about. The thread ends
  before the agent shuts the VMs down, so nothing starts after.
- As a service (`agent::service`, `vmcraft-agent --install-service`): a systemd user
  unit in `$XDG_CONFIG_HOME/systemd/user`, `WantedBy=default.target`, with lingering on
  so it runs from boot until host shutdown. `KillMode=mixed` sends SIGTERM to the agent
  alone (QEMU stops at once on a SIGTERM of its own), and `TimeoutStopSec` is the grace
  plus 30 s. At host shutdown every guest is shut down cleanly; none is suspended.
- `vmcraft-cli` sends commands to the agent when one is running, and runs them itself
  otherwise (with `vm power-on` in the foreground).

### REST API

The agent also serves the commands as HTTP/1.1 on `api.sock` beside `agent.sock`
(`agent::rest`), so scripts and tools can use `curl --unix-socket`:

| Request | Answer |
| --- | --- |
| `GET /v1` | agent name, version, protocol number |
| `GET /v1/commands` | every command, as `describe` gives them |
| `GET /v1/commands/{id}` | one command |
| `POST /v1/commands/{id}` | runs it; the body is a JSON object of arguments, or empty |
| `POST /v1/commands/{id}/availability` | whether it can run with those arguments now |

Errors are `{"error": {...}}` with the JSON channel's codes and a matching status:
`unknown` 404, `not-implemented` 501, `disabled` 409, `bad-arguments` and `bad-request`
400, `failed` 500; unknown paths 404 and wrong methods 405 with `Allow`.

- **Local only.** It listens on the Unix socket (mode 0600, in the same private folder)
  and nowhere else. A TCP listener for the web build and remote hosts comes later, with
  TLS and API tokens kept in the OS keyring; until then nothing is reachable over the
  network, and there is no unencrypted or unauthenticated fallback.
- Requests are hostile: heads capped at 16 KiB and 32 headers, bodies at 1 MiB with a
  required `Content-Length` (no chunked bodies) and `Content-Type: application/json`,
  30 s to send a request, one request per connection. Parsing is `httparse`; the
  connection limit is shared with the JSON channel.

**polkit is not used yet.** polkit decides what a user may do through a privileged
service; this agent runs as the user and does nothing the user couldn't do directly, so
there is nothing to ask it. The first privileged work (bridges, taps, nftables NAT,
VFIO) arrives with networking in M2, in a separate privileged helper or system agent;
that is where each request will be checked against polkit actions, as the design doc
describes. The systemd unit and install steps for the agent come with packaging.

## Unattended installs

`engine::catalog` (M5.1) is the OS catalog: a constant table compiled in, so it changes
only with vmcraft's releases, and its URLs are the only ones vmcraft downloads from. Each
`Os` has an id (stored as the spec's `guest.variant`), a family, architecture, defaults,
and for Linux and BSD the publisher's cloud image (`CloudImage`: the image's HTTPS URL,
the checksum file listing it, its hash and compression). Every entry also takes an ISO on
this computer; Windows entries take only that. `catalog.list` reports it, and
`vm.create`'s `os` fills the defaults the caller didn't give (`Params::given` tells
given arguments from filled-in defaults).

`engine::download` (M5.2) fetches a catalog OS's cloud image into the image cache
(`Host::image_cache`), one download per OS on a thread of its own (`Downloads`), through
the `Fetch` trait: `Https` for real (ureq and rustls, ring provider, the OS's own
certificates, HTTPS only, 10 redirects at most), a fake in tests (`Engine::set_fetch`).
The publisher's checksum file must come from the publisher's own host; the image may
come from any mirror, since nothing is kept unless its hash matches. Partial downloads
resume; xz images are unpacked after verifying; a `.verified` record beside each image
holds the hash it was checked against, so a newer published image is noticed and an
offline start can use the one verified before.

Signed checksum files (M5.2b): a catalog image's `Signature` is `None` (Debian,
FreeBSD), `Detached { url, key }` (a signature file on the checksum file's host) or
`Clear(key)` (Fedora's clear-signed CHECKSUM), with the `SigningKey` pinned in the
catalog (`catalog/keys/*.asc`, `KEYS`). `download::published_checksum` checks it with
the `openpgp-verify` crate (low layer: armour, v4 RSA keys, v3 and v4 RSA signatures
with SHA-256/384/512, RSA through ring) before any checksum is read, and of a
clear-signed file reads only the signed text. A signature that fails is treated like a
checksum file that couldn't be read: an image verified before stays usable, with a note.

Catalog VMs (M5.3): `vm.create` with a Linux or BSD `os` and neither `iso` nor
`disk-image` imports the image `download::cached` gives (or fails, naming
`catalog.download`) and seeds it with `install_tools` set in the seed's `Config`.
`cloud_init::write` then passes `guest_tools::install_script()` as a `seed::FirstBoot`,
which `seed::user_data` writes with `write_files` (base64, `/var/tmp`, since nuageinit
makes no folders) and runs with `runcmd`, deleting it after. A clone's seed has
`install_tools` off.

Windows answers (M5.4): the `unattend` crate (low layer) writes `autounattend.xml`
from `Answers` and the first-logon PowerShell script; `zones.rs` is generated from
CLDR's `windowsZones.xml`. `engine::windows_install` builds the `Answers` for a VM
from its spec (firmware, arch, catalog variant: edition and virtio-win driver folder),
the user's `Choices`, the host's locale (`LC_ALL`, `LANG`) and time zone (`TZ`,
`/etc/timezone`, `/etc/localtime`), and a password from `new_password`, which keeps it
in the keyring as `windows-password-<vm id>`. `answer_files` gives the answer disk's
files (`AUTOUNATTEND.XML` and `<NAME>_FIRST_LOGON.PS1`: upper case, as the ISO writer
needs).

Answer disk (M5.5): `vm.create` with `unattended` (on by default for a catalog Windows
OS given its iso) calls `windows_install::begin`, which checks the answers, keeps the
password (and any product key, `windows-product-key-<vm id>`) in the keyring and writes
`InstallState` (the choices with the account settled, `first_boot_done`; no secrets)
to the bundle's `install/windows.json` (`Bundle::install_state`, moved and exported
with the bundle, not cloned). At each start of a Windows VM with that record,
`launcher::launch` makes the ISO (`windows_install::answer_disk`: `seed::iso::image`,
label `ANSWERS`) from the record and the keyring, writes it 0600 as `answers.iso` in
the VM's private runtime folder (removed with it when the VM stops, and at once if the
start fails), and attaches it read-only as `answer_cd` on the SATA port after the
tools drive (`cmdline::answer_drive`; refused on Arm and when no port is left). The
record outlives a suspend, so a resume gets the same devices. On the first boot only
(never a resume), `cmdline` adds a second QMP monitor (`keys.sock`) and a thread
presses Enter through it every half second for 25 seconds, answering "Press any key to
boot from CD or DVD" and, on Windows Server's media, Windows Boot Manager's menu (any
other key stops its countdown; M5.9); `vm.power-on` then sets `first_boot_done`, since booting the ISO
again would start Setup over.

Install progress (M5.6): `vm.install-status` reads the first-logon script's marker
through the guest agent (`windows_install::read_progress`, via
`tools_status::read_small`) while the VM runs, and records the first end seen
(`InstallState::outcome`, `record_outcome`). `windows_install::finish`, called by
`vm.install-status` while the VM is off and by `vm.power-on` before a fresh start,
ejects the installer recorded at `begin` (`InstallState::installer`) from the spec and
sets `finished`, after which `launcher::launch` makes no answer disk; it does nothing
for a suspended VM. `vm.connect` passes the install's account to the RDP client
(`connect::rdp_command`), never the password; `vm.password` reads it from the keyring.

Install once, clone many (M5.8): `vm.generalize` runs `windows_install::generalize_script`
through `guest-exec` (deletes `C:\Windows\Panther`'s kept answer files, the marker and
sysprep's old success tag, runs sysprep, exits 0 only when `Sysprep_succeeded.tag`
appears) and writes `GeneralizeState` (`user`, `existing_account`, `step`: running with
the pid, failed, done) to `install/generalize.json`. `follow_generalize` reads
`guest-exec-status` while the VM runs; `generalize_stopped` makes a running step done
once the VM is off. `vm.clone` (current state only) calls `begin_out_of_box` for a
generalized source: an `InstallState` with `out_of_box` (no windowsPE pass:
`unattend::Answers::install` off), `first_boot_done` (no key presses) and
`existing_account` (`create_account` off: the template's account, its password copied to
the clone's keyring entry). `vm.power-on` does the same for a generalized VM starting
again, then removes its generalize record.

Real Windows (M5.9): `unattend::first_logon_command` stays under `MAX_LOGON_COMMAND`
(259): Windows runs first-logon commands from `RunOnce`, which skips longer command
lines without a word. Without a product key (Home, or `evaluation` media, recorded in
`InstallState::evaluation`) no `ProductKey` element is written. The out-of-box pass always
gives `UserAccounts/AdministratorPassword` (Windows Server asks for it otherwise). A
generalized Windows' answer disk names its file `UNATTEND.XML`
(`windows_install::OUT_OF_BOX_FILE`): after sysprep Windows ignores `Autounattend.xml`.
`tests/windows_install_real.rs` runs the whole path against a real ISO.

`engine::image_cache` (M5.2c) looks after the cached images: `list`, `move_all` (when
the user chooses another image folder, `HostSettings::image_cache`, read by
`Host::find_image_cache`; `Host::image_cache_default` is the folder used otherwise, kept
in the runtime folder by `Host::empty` so tests never touch `~/.cache`), `archive` and
`restore` (to and from a backup folder) and `remove`. An image always travels with its
`.verified` record, which goes in last and comes out first, so a half-done move never
looks like a verified image. A rename where possible; across file systems a copy to
`<name>.copying`, checked against the record, renamed into place, and only then is the
original deleted. `restore` checks the image before moving it, since a backup may have
changed. A chosen folder that is missing (`Host::image_cache_chosen` and not a folder)
makes `catalog.download` and `catalog.restore-image` fail with a message rather than
fill the home folder. VMs copy their image at creation, so none of this touches a VM.

Host integration in the spec (M6.1): spec version 3 adds `autostart`, `shared_folders`
and `usb`, all optional and written only when used, checked in `spec::validate`
(`check_host_integration`). They record intent only (a folder by host path and name, a
device by vendor:product), so each host chooses the mechanism. `upgrade::v2_to_v3`
changes only the number. `template::make` and `clone::cloned_spec` clear `autostart`.

Shared folders (M6.3, `engine::virtiofs`): the launcher starts one virtiofsd per folder
after swtpm and before QEMU (`virtiofs-<n>.sock` and `.log` in the runtime folder, the
start waiting for the socket), with `--sandbox=namespace --seccomp=kill` always.
`cmdline::shared_folders` adds a `vhost-user-fs-pci` (id and chardev `fs_<n>`, tag the
folder's name, which `spec::is_share_name` keeps to safe characters), and the guest's
memory becomes `memory-backend-memfd,share=on` so virtiofsd can map it. `RunningVm`
holds the children and stops them after QEMU. The folder must be a folder on this host,
and a read-only one needs virtiofsd's `--readonly` (1.11+); otherwise the start fails.
`snapshot::memory_blocker` refuses saving memory for VMs with shared folders, since
virtiofsd holds state QEMU can't save.

In the guest (M6.4, `engine::shares`): the folder list is a fw_cfg item
(`opt/<DIR_NAME>/shares`, `<name> rw|ro` a line), read at every boot, so the guest
always sees the VM's current folders without vmcraft running anything. The Linux tools'
`install.sh` writes `shares/mount.sh` (filled in) to `/usr/local/sbin/<DIR_NAME>-shares`
with a systemd unit or OpenRC `local.d` script, and runs it; it mounts each folder at
`/mnt/shared/<name>` and leaves mounted ones alone. `vm.mount-shares` runs the same
script through `guest-exec` (Linux), or a PowerShell script (Windows) that registers
virtio-win's `virtiofs.exe` with WinFsp (`fsreg.bat`) and starts an instance per
folder with `launchctl-x64.exe` on the highest free drive letter. Exit codes map to
messages (no WinFsp, no virtio-win service, no letter free).

USB devices (M6.5, the `usb` crate): `usb::list` reads `<sysfs>/bus/usb/devices`
(`Host::sysfs`, `/sys`, a folder of their own in tests) in Rust, with no libusb or
libudev. Only folders named `<bus>-<port>[.<port>]` are read; hubs and root hubs are
left out. Every file is capped at 512 bytes and cleaned; ids must be four hex digits and
numbers must parse, or the device is left out whole. Kinds come from the device's and
its interfaces' class codes, and name devices with no strings ("USB wireless adapter
8087:0a2b"). `host.usb` lists them with the library VMs whose `UsbRule::matches` them
(vendor and product, and serial when the rule has one).

USB access (M6.6): neither the agent nor QEMU may open `/dev/bus/usb`; `netd` does.
It keeps the devices an administrator allowed in `usb.json` beside `bridges.json`
(`netd::UsbId`: vendor and product, four hex digits each, lowercased, and an optional
serial of printable ASCII; at most 64; checked again when read back). `usb.open
{port}` takes only a port name (`usb::is_device_name`); netd reads that device's ids,
serial and `dev` numbers from sysfs itself (`usb::at`, `usb::device_numbers`; never
from the caller; hubs are refused), checks an allowed id matches, opens
`/dev/bus/usb/<bus>/<address>` read-write, checks it is the character device sysfs
names, then reads sysfs again and refuses if the device changed meanwhile (unplugged
and another plugged in). The open device goes back with the reply (`SCM_RIGHTS`), as a
macvtap's does. `engine::usb_access` wraps this (`allowed`, `allow`, `forget`, `open`,
needing protocol 4), and `RunningVm::add_fd` hands the device to QEMU with QMP
`add-fd` (an opaque label such as `usb 2-1`), which returns a file set QEMU opens as
`/dev/fdset/<n>`: `usb-host,hostdevice=/dev/fdset/<n>` in M6.7. The agent closes its
own copy once QEMU has one. `host.usb-allow` and `host.usb-forget` change the list
(the password prompt comes from polkit); `host.usb` says whether each device is
allowed, or why that can't be said (no helper).

USB attach (M6.7, `engine::usb_attach`): `RunningVm::attach_usb` puts the opened
device in a file set (`add-fd`) and adds `usb-host,id=usbhost-<port>,bus=usb_ctl.0,
hostdevice=/dev/fdset/<n>` on the VM's `qemu-xhci` controller (there since device
layout 4); if QEMU refuses, the file set is removed. `detach_usb` runs `device_del`
and `remove-fd` (a device QEMU already dropped counts as detached). One VM of the
engine's has a device at a time (`usb_attach::holder`). A VM's `UsbRule`s with
`auto_connect` connect matching devices when `vm.power-on` starts or resumes it (each
failure a warning, such as a device not allowed yet) and whenever one is plugged in:
the agent's `usb_watch` thread reads the kernel's uevents (`usb::uevent::Listener`, a
`NETLINK_KOBJECT_UEVENT` socket on the kernel's group via rustix; messages accepted
only from the kernel, port id 0, and only `SUBSYSTEM=usb`, `DEVTYPE=usb_device`, with
the port and numbers checked) and calls `usb_attach::plugged` (the first running VM by
name whose rule matches) or `unplugged` (the VM that had that port, bus and address).
A VM with host USB devices can't be suspended or have snapshots with memory
(`usb_attach::memory_blocker`, at run time). Commands: `vm.usb` (attached devices and
rules), `vm.usb-attach` and `vm.usb-detach` by port, `vm.usb-rule-add` (ids, serial,
label, auto-connect on by default; the same device again changes its rule) and
`vm.usb-rule-remove`; `host.usb` names the VM that has each device.

Real tests (M6.9, ignored, run with `--ignored`): `shared_folders_real` (a Debian
guest reads and writes a shared folder through virtiofsd), the agent's
`two_real_vms_start_with_the_host_in_order_and_stop_with_it` (order and delay from
the start times, then `shut_down_all`), and `usb_nested_real`. USB needs root and a
device, so that test runs inside a throwaway Debian 13 VM (its "generic" cloud image
in `VMCRAFT_TEST_NESTED_IMAGE`; "genericcloud" has no USB in its kernel): the
binaries are copied in, `vmcraft-netd install` and the agent's user service set up,
the device allowed with `host usb-allow`, an inner VM given a USB rule and started,
and a QEMU-emulated USB stick plugged into the outer VM over QMP. The inner VM gets
it through the uevent listener, the helper and `add-fd`; then detach, attach by hand,
and unplug. Nothing is installed on the real host, and no hardware is needed. It
found that a device just plugged in must settle first: the agent waits until each
interface has a driver (`usb::settled`, at most `usb_watch::SETTLE`, 5 s), so no
host driver binds after QEMU opened the device.

UI polish (M6.10): `ui-egui::hardware` turns `vm.info` into the device list ("Memory
4 GiB", "Hard disk (SCSI) 32 GiB", from `disk_sizes`, which `vm.info` reads from each
qcow2 header or a raw file's length) and the details; the VM page and Settings' Hardware
page show it. `ui-egui::look` holds the shared pieces: `section` (a title with a rule)
and `pick_list` (a craft `List` with one entry picked, icons and values, used by the
library and Settings). File and folder dialogs go through `backend::PathPicker`
(`PickFor` says what asked, `Pick` folder or file with extensions); the desktop app's
`NativePicker` is craft's portal dialogs. eframe's `clipboard` feature gives text fields
paste, since craft's shell installs no system clipboard.

## Moves and interchange

### Move packages

A move package (`<name>.vmcraftpkg`, `branding::PACKAGE_EXTENSION`) is one ustar
archive, written and read by the `package` crate (layer low; no tar program, no tar
crate). Entries, in order:

1. `header.json` (`package::Header`): the package format, the VM's id, name and
   architecture, the template's when a linked clone brings it, the network definitions
   its adapters name, and how many files and bytes follow. It comes first so `peek` can
   describe a package (and an import can check free space) without unpacking it.
2. The VM's bundle files under `vm/`, the template's under `template/`, each a
   `BundlePath` below its folder.
3. `manifest.json` (`package::Manifest`): every entry's path, size and SHA-256 (the
   header's too). It comes last, so `write` reads each file once, hashing as it copies.

Only regular files are written; a size of 8 GiB or more is written in base-256 (GNU tar
and bsdtar read it). `write` refuses links, files listed twice and template files with
no template in the header; it writes to a hidden `.<name>.partial` beside the
destination, syncs it and renames it into place, and fails (`Changed`) if a file
changes size while packed. `extract` makes a new staging folder and reads the package
as hostile: header first, manifest last, only zeros (at most 1 MiB) after it; only
regular ustar entries with a valid header checksum; names under `vm/` or `template/`
that are valid bundle paths; no entry twice; no more files or bytes than the header
announced (and exactly that many in the end); header and manifest size caps; then the
manifest must list exactly the entries read, with matching sizes and checksums. Runs of
zeros are skipped rather than written, so sparse disks stay sparse. Any failure, or a
cancel from the progress callback, removes the staging folder. The manifest catches
damage, not tampering: anyone can write a matching one, so everything in a package is
still checked as it is used (M7.4).

### Move out (M7.3)

`vm.move` (`commands::moves`) runs `move_out::plan` under the engine: it only reads,
except that a suspended VM's saved state is dropped when `discard-state` says so (another
host's QEMU can't load it). It refuses a VM marked moved, a folder that isn't one or is
inside the bundle, and a template with live linked clones; it lists the bundle's files
(`verify_files`, so logs, the lock and the moved mark stay behind), the network
definitions the adapters name (now or in a snapshot) from this host's registry, and the
package's name (`move_out::free_name`: `<name>.vmcraftpkg`, then `<name> 2` and so on).
For a linked clone, `linked: flatten` (the default) finds each spec's lowest image of a
template-backed disk (the VM's own when its snapshot has no image of the disk, else the
snapshot's) and plans `disk::convert` of it with the template's chain, plus every spec
(the VM's and each snapshot's) written again without `base`; the images above keep their
backing names, which already name the lowest image. `linked: template` adds the template's
files under `template/` and names it in the header (one template only).

`Plan::run` is the job's work: conversions and rewritten specs go to a hidden
`.moving-<uuid>` folder in the bundle (removed however it ends), staged files replace the
originals in the source list, and `package::write` reports its bytes through the ticket.
The work returns `Outcome::Finish(Written::finish())`: under the engine, that step refuses
if the VM was started meanwhile, writes `moved.json` (`Bundle::mark_moved_away`) and
reports the package, files, bytes, how many images were flattened and the template. The
closure holds a guard that removes the package when it is dropped unrun, so a cancel at
any point leaves no package for a VM not marked moved.

`commands::moves::moved_away` runs beside the job check in `Registry::run` and
`availability`: a command naming a bundle that has `moved.json` (`bundle::is_moved_away`,
one `stat`) is disabled unless it is a read (`READS_ONLY`), a `job.` command or in
`ON_MOVED` (`vm.move-back`, `library.remove`, `vm.open`). `vm.status` reports
`{"state": "moved", "package", "moved"}`. `vm.move-back` removes the mark and keeps the
package. The CLI waits for a job it ran in its own process (no host agent), printing each
phase and cancelling on Ctrl+C; with the agent it prints how to follow the job. The
window's Move to Another Host asks for a folder (`PickFor::MoveFolder`) and runs
`vm.move` with the defaults; a moved VM's summary shows its state and `SUMMARY_MOVED`
(Take Move Back, View VM Log).

### Move in and compatibility (M7.4)

The package header (`package::Header`) also carries a copy of the VM's spec (as JSON, so
a newer spec still reads) and `Origin`: the old host's QEMU version, its processor's
name and the newest QEMU that saved a snapshot's memory. Both are a preview for checking
before unpacking; the move-in itself uses the bundle's own spec, verified by the
manifest. `vm.move` fills them in (a flattened clone's spec without `base`). Older
headers without them still read.

`compat::check(host, spec, networks, facts)` gives one `Row` per need (item, state
`ok`/`note`/`off`/`blocks`, detail): architecture (a QEMU for it), machine version
(`Host::machine_blocker`, deprecated as a note), suspended state and snapshots with
memory saved by a newer QEMU, firmware (`firmware::select`), TPM (swtpm), processor
model (`host` from another processor is a note), clipboard (`Host::vdagent`), USB
devices (`Host::usb_host`), shared folders (virtiofsd, 1.11+ for read-only), network
speed (vhost-net on taps) and, for a VM here, each named network (present, with the mode
its adapters expect). `vm.compatibility` (read-only) runs it for a `bundle`, or for a
`package` through `move_in::describe`, which adds the template (and whether it is here),
each network with what it becomes by default (or why the user must choose), and any copy
of the VM already in the library.

`vm.move-in` runs `move_in::plan` under the engine: the header read, the VM's id looked
up in the library (a live copy refuses; a copy marked moved away is replaced only with
`replace`), each network named by the header or the spec decided (`networks` gives
`name=keep|create|disconnect|to:<network>`; left out: keep the one of that name when its
mode matches, else create from the package's definition, else the user must choose) and
tried against a copy of the registry, the template found in the library or planned to
come along, and a linked clone whose template is neither refused. `Plan::run` (the job's
work) extracts into a hidden `.moving-in-<uuid>` folder in the destination (removed
however it ends) and opens the VM and template as bundles, `verify_files` included. Its
last step, `Unpacked::finish`, checks the library again, makes the networks
(`Networks::update`; a bridged network's host adapter missing here is dropped, so the
default route's is used), rewrites the adapters of the VM's spec and every snapshot's
spec, places the template (`<name>.vmcraft`, then `<name> 2`) and the VM (an old copy
being replaced first steps aside to `.<folder>.replaced`, so the VM takes its folder,
and is restored if placing fails), updates the library, and records the clone in its
template's clone list. The result carries the compatibility rows, which networks were
made, and warnings. Logs never travel; secrets stay in each host's keyring, so a VM
moving back finds its own again. Report as SSD's Automatic is worked out at each start,
so it follows this host's storage by itself.

### Import from OVA and OVF (M7.5)

The `ovf` crate (low layer) reads what other VM software exports, every byte as hostile:

- `envelope::parse`: the descriptor, through roxmltree (already in the workspace, so
  no quick-xml) with DTDs refused (so no entities) and at most 200,000 nodes in 4 MiB.
  Elements and attributes are matched by local name, so OVF 1.x and 2.0 (`StorageItem`,
  `EthernetPortItem`) read alike. It gives the files, disks, the one virtual system
  (a collection is refused: one VM at a time), its OS, annotation and hardware items,
  VMware's `vmw:Config` (firmware, Secure Boot) and VirtualBox's own `Machine`
  section (firmware, TPM, MAC addresses).
- `manifest`: `ALG(name)= hex` in any spacing, SHA-1, SHA-256 or SHA-512 (ring);
  `Hashes` computes all three in one pass.
- `ova`: the tar, through `package::ustar::decode_any` (POSIX ustar, and GNU's
  header without its prefix field; links, folders and long-name records refused). The
  descriptor must come first; every entry must be a plain file name, written once with
  `create_new` and hashed as it is written.
- `vmdk::check`: a disk is taken only as one sparse file. A VMDK can be a text
  descriptor naming other files anywhere on the host, and a sparse header with no
  capacity is read through its embedded descriptor the same way, so a hostile package
  could make qemu-img copy host files into the guest's disk. `check` wants the `KDMV`
  header, a capacity, and an embedded descriptor (if any) of the `streamOptimized` or
  `monolithicSparse` kind with one extent and no parent. `engine::disk::vmdk_size`
  then checks qemu-img's own reading (`qemu-img info`: one extent, the file itself, no
  backing file) before `disk::import_vmdk` converts it with `-f vmdk`.

`engine::import_ovf` maps the descriptor onto a spec (`map`): processors, memory,
firmware, TPM (a new, empty one, said so), disks, one CD/DVD drive and the adapters,
each with a row (`Row { item, state, detail }`, the states of `compat`), and every
device left out named (floppy, parallel port, sound, other devices). Devices are the
ones the guest has drivers for (`Devices::Compatible`: SATA disks, NVMe kept, e1000e
adapters for Windows and unknown guests, virtio-net for Linux and BSD) or virtio
(`Devices::Virtio`). Compressed or chunked files and formats other than VMDK refuse
the import. Every adapter starts on the VM's own NAT with a new MAC unless asked to
keep the package's. The guest family comes from the OS names in the descriptor, then
from the CIM id; a Windows VM gets the tools drive at start when virtio-win is here.

`vm.ovf-info` describes a package from its descriptor alone. `vm.import-ovf` is a job:
`plan` reads and maps the descriptor (qemu-img is needed only when there are disks);
`Plan::run` unpacks an OVA into `<folder>/.importing-<uuid>/files` (an OVF's files
are hashed where they are), checks the descriptor didn't change, checks every file
against the manifest when there is one (a file the manifest doesn't list refuses the
import), makes the bundle in the staging folder and converts each disk; `Built::finish`
places it with `move_in::free_folder` and adds it to the library under the engine,
with the rows and `compat::check`'s. The staging folder goes however the import ends.

### Export to OVA (M7.6)

`ovf::write` makes what other VM software imports: `descriptor` writes OVF 1.0 (the
form every program reads) with one SATA controller holding every disk and the CD/DVD
drive (`vmware.sata.ahci`, which VirtualBox reads too), E1000 adapters on one network
named `NAT` with their MAC addresses in `rasd:Address`, UEFI and Secure Boot as
optional `vmw:Config` settings, and the guest OS as a CIM id with both common
importers' own type names (`vmw:osType`, `vbox:OSType`). Each item's `rasd` elements
are sorted, as the CIM schema has them. `manifest` writes `SHA256(name)= hex` lines,
`sha256_file` hashes a file with progress, and `pack` writes the OVA (ustar through
`package::ustar::encode`): the descriptor first, the manifest right after it (the
order OVF 1.x asks for), then the disks, under a hidden `.partial` name renamed into
place once synced.

`engine::export_ova::plan` checks the VM (x86_64, not moved away or suspended; an
encrypted VM is refused by the command), works out each disk's whole chain with
`linked::full_chains` (snapshots and a linked clone's template included) and the rows
(`import_ovf::Row`): what each part becomes and what stays (TPM, shared folders, USB
devices, other settings; UEFI's boot entries, so the guest starts from its fallback
boot file). The OVA is named like a package (`move_out::free_file`) and its inner
files from an ASCII stem of the VM's name. `Plan::run` (a job on the VM, so commands
that would change it are refused meanwhile) writes each chain as a stream-optimized
VMDK (`disk::export_vmdk`, the chain handed to qemu-img as `json:`, so no stored name
is followed) into `<folder>/.exporting-<uuid>`, hashes them, and packs the OVA; the
staging folder goes however it ends. The VM itself is never changed.

### The forms of moves and interchange (M7.7)

`ui-egui::moves` holds four forms, each gathering choices and saying what to run
(`dialogs::Outcome`), as the other dialogs do: `MoveOut` (`vm.move`: the folder, a
linked clone's flatten or template, discarding a suspended VM's state), `ExportOva`
(`vm.export-ovf`), `MoveIn` (`vm.move-in`) and `ImportOvf` (`vm.import-ovf`). Paths are
typed or browsed for (`PathRow`; Browse goes to the window's picker through
`take_browse`, the answer back through `picked`), so the forms work without a file
dialog too. Move In and Import read what they are given before anything runs: the
form files a request (`take_request`: `vm.compatibility` with the package, or
`vm.ovf-info` with the choices), the window runs it and hands the answer back
(`answer`); OK is refused until the file in the field has been read. A backend refusal
brings the form back as it was.

`ui-egui::compat_view` draws compatibility rows (`ok`, `note`, `off`, `blocks`) for the
VM page and both forms: `banner` (craft's `Notice` as a bar, good or bad by whether
the VM starts) and `grouped` (Blocks the start, Runs without, Worth knowing, each a
`Notice` card with its reason and, on the VM page, its fix; the needs met on one line
until Show details). The VM page reads `vm.compatibility` with `vm.info`, so it is
read again when a dialog changes the VM or another VM comes in front.
