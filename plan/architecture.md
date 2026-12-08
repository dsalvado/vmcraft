# Architecture

The full design is in `docs/design-doc.md`. This file records how the code is laid out.

## Layers

Every crate declares its layer in `Cargo.toml` (`[package.metadata] layer = ...`), and
`cargo xtask layers` checks that crates only depend on their own layer or a lower one,
and that nothing below the UI layer uses egui.

| Layer | Crates (now and planned) | May use |
| --- | --- | --- |
| low | `vm-core` (branding, shared types), `release-verify`, `spec` (VM spec), `bundle` (VM bundles), planned `qmp` | std and small libraries |
| engine | planned `engine` (command registry, QEMU launcher), `agent` | low |
| ui | planned `ui-egui`, `mcp` | engine, low, egui |
| app | planned `apps/desktop`, `apps/cli`, `apps/web` | everything above |
| tool | `xtask` | anything; nothing depends on it |

Crates marked `wasm = true` in `[package.metadata]` are built for
`wasm32-unknown-unknown` by `cargo xtask ci`, because the web build shares them.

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
Enum variants with no data are written as empty structs (`Bios {}`, `Nat {}`) because
serde ignores unknown fields beside unit variants of tagged enums.

## VM bundles

A bundle is a folder (`<name>.vmcraft`) holding `vm.json`, the disks at the paths the spec
names, `nvram/uefi-vars.fd` for UEFI VMs and `tpm/` for swtpm state. `Bundle::verify_files`
is the gate before QEMU or an import touches a bundle: no symbolic links anywhere on a
file's path, only regular files, and every qcow2 header read by vmcraft itself. Images
with an external data file are refused, and a backing file is accepted only as a plain
relative path inside the bundle (resolved from the image's own folder, as QEMU does), so
a hostile bundle can't make QEMU open host files. `import` copies only the files
`verify_files` lists, into a staging folder that is renamed into place or removed.
Specs are written through a temporary file and a rename.

Known gap: between `verify_files` and opening a file, a local attacker with write
access to the source folder could swap a file for a link. Import re-checks each opened
file is a regular file; opening with `O_NOFOLLOW` (or the Windows equivalent) would
close the gap fully and is planned with the launcher work (M0.4).
