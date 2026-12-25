---
name: vmcraft-real-tests
description: How to run vmcraft's ignored real tests (real QEMU, real guests, real downloads) - the VMCRAFT_TEST_* settings, what must never be touched, and known flaky checks. Use before running `cargo test -- --ignored`, when writing a test that needs QEMU or an OS image, or when a real test fails.
---

# vmcraft's real tests

Tests that need QEMU, an OS image, a network download or a real guest are marked
`#[ignore = "needs ..."]`. `cargo xtask ci` skips them; run them yourself after the gate.
Each one reads its inputs from `VMCRAFT_TEST_*` settings and **skips with a message**
when a setting is unset, so a run without a setting passes without testing anything.
Check which ones actually ran.

## Settings

| Setting | What it points to |
| --- | --- |
| `VMCRAFT_TEST_CLOUD_IMAGE` | A Debian 12 "genericcloud" amd64 qcow2 (cloud-init tests, Connect now, console login) |
| `VMCRAFT_TEST_NESTED_IMAGE` | A Debian 13 "generic" amd64 qcow2 ("genericcloud" has no USB or SATA in its kernel): the throwaway VM the USB test runs `netd` in, and the VM of the OVA import and export boot tests and of the move boot test (M7.8) |
| `VMCRAFT_TEST_OVA` | An OVA or OVF another program exported (M7.5): imported, and booted to a login prompt when its guest is Linux. Made in a throwaway VirtualBox VM only, never from the user's own VMs |
| `VMCRAFT_TEST_LIVE_ISO` | A small live ISO (Alpine "virt" works well) for boot, console and VNC tests |
| `VMCRAFT_TEST_VIRTIO_WIN` | The virtio-win ISO |
| `VMCRAFT_TEST_VIRTIOFSD` | A `virtiofsd` binary (shared folders); extracted from a distro package, not installed on the host |
| `VMCRAFT_TEST_IMAGE_CACHE` | A folder kept between runs for catalog downloads, so each run doesn't download again |
| `VMCRAFT_TEST_WINDOWS_ISO` | A genuine Windows ISO (Windows install tests, about 5 to 15 minutes) |
| `VMCRAFT_TEST_WINDOWS_OS` | Catalog entry for that ISO (default `windows-11`; e.g. `windows-server-2022`). The catalog has no 2019 entry: for Server 2019 media use `windows-server-2022` with `VMCRAFT_TEST_WINDOWS_EDITION="Windows Server 2019 SERVERSTANDARD"` |
| `VMCRAFT_TEST_WINDOWS_EDITION` | The `install.wim` image name, when not the catalog's default |
| `VMCRAFT_TEST_WINDOWS_EVALUATION` | Set (any value) for Microsoft's evaluation media, which take no product key |
| `VMCRAFT_TEST_WINFSP` | A WinFsp MSI the Windows shared-folder test copies into the guest |
| `VMCRAFT_TEST_KEEP` | Set to keep a failed Windows run's folder (disks, logs) to look at |
| `VMCRAFT_TEST_UNMAPPED` | A file the engine adds each raw error with no plain words to (M9.4). Set it for every real-test run and check it's empty afterwards (CI fails otherwise); an entry means a rule is missing in `vm-core`'s `problems` table, or the test's expected failure needs one |

## The usual run

Everything except the Windows and FreeBSD tests, in the background, summed:

```bash
VMCRAFT_TEST_CLOUD_IMAGE=... VMCRAFT_TEST_NESTED_IMAGE=... VMCRAFT_TEST_LIVE_ISO=... \
VMCRAFT_TEST_VIRTIO_WIN=... VMCRAFT_TEST_VIRTIOFSD=... VMCRAFT_TEST_IMAGE_CACHE=... \
cargo test --workspace --no-fail-fast -- --ignored --skip freebsd 2>&1 \
  | grep -E "^test result|FAILED|panicked" \
  | awk '/^test result/{p+=$4; f+=$6; next} {print} END {print "passed", p, "failed", f}'
```

One test: `cargo test -p engine --test <file> <name> -- --ignored --nocapture`.

## Two QEMU versions

Run the usual run twice: once with the system's QEMU (Ubuntu 24.04's 8.2, the oldest
supported) and once with a newer release built by `packaging/build-qemu.sh` into a
folder of its own, put first on the `PATH`:

```bash
PATH="$HOME/opt/qemu-11.2.0/bin:$PATH" VMCRAFT_TEST_...=... cargo test --workspace ...
```

Check `qemu-system-x86_64 --version` with the same `PATH` first, and report both sums.
CI does the same (`qemu (system)` and `qemu (11.2.0)`). Never install the newer QEMU
system-wide.

## Never

- Never write the user's real library (`~/.local/share/<app>/library.json`), config,
  keyring or image cache. Tests use temporary folders and `Secrets::Folder`.
- Never touch VMs the user made, in vmcraft or in other VM software.
- Only read and attach the user's ISOs and images (virtio-win included); never copy,
  modify or delete them. Disks for tests are overlays or copies in a temporary folder.
- Install nothing on the host. Guest software is installed only inside throwaway VMs.
  Tools a test needs (virtiofsd, gitleaks) are extracted to a scratch folder, not
  installed.
- Never use modified or "pre-activated" Windows ISOs, even if the user has them. Check an
  ISO with `7z l` before first use: a `sources/$OEM$` folder with activation scripts means
  it's modified. Microsoft's evaluation media are fine.
- Namespace tests never touch the host's real network.
- Don't stop processes with `pkill -f` or `pgrep -f` patterns: they can match your own
  shell's command line. Put such steps in a script file, or stop by PID.

## Known flaky checks

- `every_pinned_key_is_the_one_its_publisher_gives` (engine `downloads` test) fetches
  publishers' pages; the Ubuntu wiki can take 20 s. It retries three times; if it still
  fails, rerun it alone once before treating it as a real failure, and mention it.
- `connect_now_logs_in_through_a_forward_it_makes` (engine `cloud_init` test) once
  failed with "Connection closed by 127.0.0.1" (20 Dec 2026, QEMU 11.2) and passed run
  alone: the guest's sshd wasn't ready. Rerun it alone once, and mention it.
- `every_catalog_image_is_in_its_publishers_checksums` (engine `downloads` test) tries a
  dropped connection ("io: Peer disconnected") twice more, 5 s apart (20 Dec 2026, after
  Debian's mirror dropped it in CI twice).
- `a_live_iso_boots_without_a_disk` (engine `cloud_init` test) once timed out in CI's
  `qemu (system)` job (21 Dec 2026, M8.6): Alpine's boot menu went by but no `login:`
  came before the deadline on the slow runner. The job's rerun passed; rerun it once
  before treating it as a real failure, and mention it.
- Debian cloud images boot only with a serial port; their cloud-init account's shell is
  `/bin/sh` with a `$ ` prompt, not bash.

## When one fails

Rerun it alone with `--nocapture` to see QEMU's and the guest's output. Windows: set
`VMCRAFT_TEST_KEEP` to keep the folder. A real failure gets a fix and, when it's a crash
or a guest-facing bug, a regression test that runs without `--ignored` where possible.
