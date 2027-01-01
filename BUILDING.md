# Building vmcraft

How to build vmcraft for development, run its checks, and build its release packages.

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
default; run them with `cargo test --workspace -- --ignored`, as the CI `qemu` jobs do.

## QEMU versions

vmcraft supports QEMU 8.2 (Ubuntu 24.04's) and newer, and finds QEMU on the `PATH`.

**VMs only move forward.** Each VM is pinned to a QEMU *machine version* when it is
made, such as `pc-q35-8.2` under QEMU 8.2 or `pc-q35-11.2` under QEMU 11.2, so the
hardware the guest sees never changes under it.

- A newer QEMU runs older machine versions: a VM made under QEMU 8.2 keeps working
  after QEMU is upgraded, with the same virtual hardware.
- An older QEMU can't run newer ones: a VM made under QEMU 9.0 or later doesn't start
  on QEMU 8.2. vmcraft greys out Power On and says why.
- Saved state goes forward only too: a VM suspended, or a snapshot's memory saved, by a
  newer QEMU can't be loaded by an older one. vmcraft says so; reverting such a
  snapshot leaves the VM shut down at the snapshot's disks.
- Disk images (qcow2) are not the problem: both read them.
- QEMU deprecates a machine version about three years after its release and drops it
  about three years later. vmcraft shows a note on such VMs; VM › Upgrade Machine
  Version moves one to this QEMU's newest (the VM then starts only on that QEMU or
  newer).

To keep a VM usable on computers with an older QEMU, make it with that machine
version: the New VM wizard's Custom setup has a **Compatibility** choice, and
`vm.create` takes `machine-version` (`host.info` lists the choices).

### Testing with two QEMU versions

The system's QEMU stays the oldest supported; a newer release is built into a folder
of its own, never installed system-wide:

```sh
packaging/build-qemu.sh 11.2.0 "$HOME/opt/qemu-11.2.0"
```

The script checks the release's signature and lists the packages the build needs. Put
its `bin` folder first on the `PATH` to test with it, and leave it out to test with the
system's:

```sh
PATH="$HOME/opt/qemu-11.2.0/bin:$PATH" cargo test --workspace -- --ignored
cargo test --workspace -- --ignored
```

Both QEMUs share the system's firmware (OVMF) and swtpm. CI runs the real tests with
each (the `qemu (system)` and `qemu (11.2.0)` jobs). VMs made while the newer QEMU is
first on the `PATH` get its machine version, and then start only with it.

## Quality gate

Before every commit, run the quality gate:

```sh
cargo xtask ci
```

It runs fmt, clippy with warnings as errors, the tests, the asset check, the layering
check, cargo-deny and the wasm build.

## Speed checks

`crates/bench` (PERF.6) measures what vmcraft's defaults give a guest. `bench run` makes
a throwaway VM in a temporary library, as vmcraft makes VMs (4 processors, 2 GiB, the
host's processor model, cloud-init), from a Debian 12 cloud image ("genericcloud", with
Python 3), and runs `guest.py` in it from a disc. It logs in on the serial console, so
it needs no network setup. It measures:

- QEMU's start time (`start_ms`), the time to a login prompt (`boot_to_login_s`), and
  QEMU's CPU use while the guest idles for 30 seconds (`idle_qemu_cpu_pct`);
- the boot's parts, read from the serial port: the firmware until the boot loader
  speaks (`firmware_s`) and until the kernel's first line (`to_kernel_s`); and a cold
  boot of the set-up guest, shut down from inside and started again
  (`cold_boot_to_login_s`, `cold_firmware_s`, `cold_to_kernel_s`), since the first boot
  also runs cloud-init's one-time setup;
- console input to frame: a key typed at the text console's login prompt until the
  console's picture changes, the median of 20 keys, on QEMU's D-Bus display as the
  window shows it (`key_to_frame_ms`) and on the VNC fallback (`key_to_frame_vnc_ms`),
  with the guest's cursor blinking off; each key waits a little longer than the last,
  so the keys land across QEMU's 30 ms display tick (PERF.8);
- CPU: SHA-256 throughput and a Python integer loop;
- disk: 1 GiB sequential write and read, 4 KiB random reads and writes, and 4 KiB
  random reads from one worker per processor at once (`disk_rand_read_parallel_iops`,
  PERF.9), all with direct I/O in the guest, on the VM's own disk;
- network: 256 MiB each way to the host over the VM's own NAT, and with `--host-only`
  over a host-only network, and with `--shared-nat` over a shared NAT network, as new
  VMs get (a further boot each; needs vmcraft's network helper, and its first start
  on each network may ask for an administrator's password).

Inside a VM, each number is the median of three tries. Runs on the same commit still
differ by up to about 25% (disk reads and NAT receiving most), so `bench run` repeats
the whole check on fresh VMs (`--repeat`, 5 by default) and keeps each measurement's
median and range (lowest and highest). Nothing is installed in the guest or on the
host: the workloads are Python, so the numbers aren't `fio`'s or `iperf3`'s, but the
same script gives the same work wherever it runs.

```sh
cargo build -p bench --release
./target/release/bench run --image debian-12-genericcloud-amd64.qcow2 --out speed-results
./target/release/bench compare speed-results/run-<before>.json speed-results/run-<after>.json
```

Each results file also lists the raw errors the run met that have no plain message
yet (`unmapped_errors`), which the polish bar wants at zero. `--trace` keeps each boot's
serial output with the time each piece came (`serial-<time>-<n>.txt`, and `-cold` for
the cold boot), to see where a boot's time goes.

`bench windows` runs the polish bar's Windows checks in a throwaway VM made as the New
VM wizard makes it: an unattended install from the user's own ISO until Remote Desktop
answers with the guest tools in (`windows_install_min`,
`windows_install_to_desktop_min`), then a shutdown from inside and a cold boot until
Remote Desktop answers (`windows_boot_to_desktop_s`). The ISO is only read. Until a
Windows 11 ISO is at hand, the target is timed on Microsoft's Server 2019 evaluation
media:

```sh
./target/release/bench windows --iso windows_server_2019.iso --os windows-server-2022 \
  --edition "Windows Server 2019 SERVERSTANDARD" --evaluation --out speed-results
```

`bench compare` prints a Markdown table of medians and ranges and marks a drop only
when the median is more than 3% worse (`--threshold` changes it), the two runs' ranges
don't overlap (the new run's best is still worse than the old run's worst), and the
change is above a floor for small values (half a point of CPU use, 10 ms, one second).
With `--again <run.json>`, a second run of the same check, only drops both runs show
count: on this laptop two runs on the same commit once differed by 3.2% in sequential
reads with their ranges apart. It never fails. The nightly workflow
(`.github/workflows/bench.yml`) runs on a self-hosted runner labelled `vmcraft-bench`
once the repository variable `BENCH_RIG` is `true`, with the image at
`$VMCRAFT_BENCH_IMAGE` (and `VMCRAFT_BENCH_HOST_ONLY=1` for the host-only network). It
keeps each run's numbers as an artifact; on a drop it measures again and opens an issue
labelled `performance` only when the second run shows the drop too.

To compare with other VM software on the same computer, run the same script by hand in
a Linux guest there, with the same processors and memory: `bench script > guest.py`,
copy it in, start `bench serve` on the host, and run
`python3 guest.py all <host address> 5201` in the guest. Record the numbers it prints;
never commit or ship that software or anything from it. The polish bar's other
comparisons are manual runs on the same computer too: the boot and Windows install
times with a stopwatch from Start, window resizing, clipboard, drag and drop, the
pointer and the desktop's frame rate by eye or with the guest's own tools.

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

## Linux packages

```sh
packaging/linux/package.sh                      # AppImage, deb and rpm
packaging/linux/package.sh --formats "deb"      # only some
packaging/linux/package.sh --skip-build         # reuse target/release
```

This builds the four programs in release mode (`vmcraft`, `vmcraft-cli`, `vmcraft-agent`,
`vmcraft-netd`) and packs them into `dist/`:

| File | For |
| --- | --- |
| `vmcraft-<version>-linux-x86_64.AppImage` | any distribution with the same or a newer C library |
| `vmcraft-<version>-linux-x86_64.deb` | Debian, Ubuntu and the distributions built on them |
| `vmcraft-<version>-linux-x86_64.rpm` | Fedora, openSUSE, RHEL and their relatives |

It needs `cargo`, `curl` and `mksquashfs` (Ubuntu's `squashfs-tools`). The deb and rpm are
made by nfpm and the AppImage starts with the AppImage runtime: both are downloaded once
into `target/packaging-tools`, pinned to a version and checked by SHA-256 on every run (or
set `NFPM` and `APPIMAGE_RUNTIME` to copies of your own). With `desktop-file-validate`
and `appstreamcli` installed, the desktop entry and AppStream file are checked too.
`SOURCE_DATE_EPOCH` defaults to the commit's time, and every file in the packages gets it.
The build names the checkout `/vmcraft` and cargo's folder `/cargo` in the programs
(`--remap-path-prefix`), so they hold no one's home folder and the same commit gives the
same packages wherever it is built; the script refuses programs that still hold the
builder's home folder (a build made without it, reused with `--skip-build`).

Nothing GPL is packed in, and the script checks the exact list of files: QEMU, OVMF,
swtpm, virtiofsd and the virtio-win drivers come from the distribution (the deb and rpm
recommend them) or from craft-launcher, as separate packages.

- **deb and rpm** put the programs in `/opt/vmcraft/bin`, with `vmcraft`, `vmcraft-cli`
  and `vmcraft-agent` linked into `/usr/bin`. They carry the network helper's system
  service and polkit policy, and the agent's user service for every user. Installing
  starts the helper and adds the TPM rules to swtpm's AppArmor profile where there is
  one; removing stops it and takes them away. Each user turns the background service on
  with `vmcraft-agent --install-service` (Set Up This Computer shows the command). Turn it
  off with `vmcraft-agent --remove-service` before removing the package.
- **AppImage** holds the same programs; its `AppRun` starts the app, or another program
  named by the first word:
  `vmcraft-<version>-linux-x86_64.AppImage vmcraft-agent --install-service`. Set Up This
  Computer installs the network helper from it, as for any other copy. The background
  service then runs the AppImage's file, so after moving that file, run the command again.

An AppImage, deb or rpm runs on systems with the same or a newer C library than the one
it was built on, so official releases are built on Ubuntu 24.04 (glibc 2.39) by the
release workflow; see [docs/RELEASING.md](docs/RELEASING.md).

To check a deb or rpm the way the release workflow does, install it in a throwaway VM
(needs QEMU; KVM makes it take a few minutes):

```sh
eval "$(packaging/linux/cloud-image.sh fedora-43 ~/images)"   # or ubuntu-24.04
packaging/linux/test-install.sh dist/vmcraft-*-linux-x86_64.rpm "$CLOUD_IMAGE"
```

It installs the package with the system's own tool, checks the helper, the policy, the
user service and a command through it, then removes the package and checks nothing is
left. See [docs/RELEASING.md](docs/RELEASING.md#the-package-tests).

## Windows

Windows hosts are planned for v1.1. The Windows toolchain will follow the Craft suite's
shared rules, and releases will ship as a signed MSI and a portable zip.

A release build will be a Windows GUI program (no console window); a debug build keeps
the console, for development. The program's icon and version details are built into the
.exe, with the icon made from vmcraft's own SVG.
