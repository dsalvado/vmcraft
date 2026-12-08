# Building vmcraft

vmcraft is in early development: the engine, the command-line tool and the desktop app's
window exist. Parts of this file (build information, packaging) describe how builds will
work once they are done.

## Development build

```sh
cargo run -p desktop            # the desktop app, `vmcraft`
cargo run -p cli -- help        # the `vmcraft-cli` command-line tool
cargo run -p agentd             # the host agent, `vmcraft-agent`
VMCRAFT_PREVIEW=1 cargo run -p desktop   # also shows later milestones' items and a sample VM
```

The interface is built on the Craft suite's shared libraries (craft-libs), pinned to one
commit in the top-level `Cargo.toml`, with the egui and winit forks they need under
`[patch.crates-io]`. The first build downloads and compiles them, which takes a while.

Running VMs needs QEMU, qemu-img, OVMF and swtpm (on Debian and Ubuntu:
`qemu-system-x86 qemu-utils ovmf swtpm`). The tests that start real VMs are ignored by
default; run them with `cargo test --workspace -- --ignored`, as the CI `qemu` job does.

Before every commit, run the quality gate:

```sh
cargo xtask ci
```

It runs fmt, clippy with warnings as errors, the tests, the asset check, the layering
check, cargo-deny and the wasm build.

## Build information

The desktop app's build script (in its crate under `apps/`) records the following:

- the git commit, with `-dirty` added when tracked files have uncommitted changes;
- the build time;
- the Cargo profile;
- the target platform;
- the compiler version.

These show in the status bar, on the System tab of Help > About, and in
`vmcraft --version`. Without git on the `PATH`, or in a source archive with no `.git`
folder, the commit is `unknown` and the build still succeeds. With `SOURCE_DATE_EPOCH`
set, the build time is that moment, so release builds are reproducible. The version number
comes from `[workspace.package] version` in the top-level `Cargo.toml` and is shared by
every crate and platform. Keep it purely numeric (e.g. `0.2.0`), because Windows
installers and macOS app bundles require numeric versions.

## Release and CI builds

Build releases from a clean checkout so the commit has no `-dirty` marker. Set
`SOURCE_DATE_EPOCH` to the commit's time so the build is reproducible: every platform's
build of the same commit then shows the same date.

```sh
SOURCE_DATE_EPOCH=$(git log -1 --format=%ct) cargo build --release
```

On Windows (PowerShell):

```powershell
$env:SOURCE_DATE_EPOCH = git log -1 --format=%ct
cargo build --release
```

Git must be on the `PATH`. Without it, or when building from a source archive with no
`.git` folder, the commit shows as `unknown`. The build still succeeds.

`.gitattributes` keeps text files at LF line endings on every OS. Without it, a Windows
checkout could convert them to CRLF and every build would be marked `-dirty`.

Each release publishes `SHA256SUMS`, which craft-launcher reads to install and update
vmcraft, and `SHA256SUMS.sig`, an Ed25519 signature over it. vmcraft has no updater of
its own. Signing and how to turn it off are described in
[docs/RELEASING.md](docs/RELEASING.md).

## AppImage

```sh
packaging/linux/build-appimage.sh
```

This builds the release program and packs it, with the libraries it needs, into
`dist/vmcraft-<version>-x86_64.AppImage`. The first run downloads the packing tool
(linuxdeploy) into `target/appimage/tools`. QEMU, OVMF, swtpm and the virtio-win drivers
are not packed in: craft-launcher installs them as separate packages. An AppImage runs on
systems with the same or a newer C library than the one it was built on, so official
releases are built on Ubuntu 24.04 by the release workflow; see
[docs/RELEASING.md](docs/RELEASING.md). deb and rpm packages are built alongside it.

## Windows

Windows hosts are planned for v1.1. The Windows toolchain will follow the Craft suite's
shared rules, and releases will ship as a signed MSI and a portable zip.

A release build will be a Windows GUI program (no console window); a debug build keeps
the console, for development. The program's icon and version details are built into the
.exe, with the icon made from vmcraft's own SVG.
