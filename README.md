# vmcraft

vmcraft is a virtual machine manager for the Linux desktop, written in Rust with an
[egui](https://github.com/emilk/egui) interface and built on QEMU with KVM. It is
planned as an app in the ArtCraft Craft suite, alongside
[wordcraft](https://github.com/storytold/wordcraft) and
[gridcraft](https://github.com/storytold/gridcraft), installed through
[craft-launcher](https://github.com/storytold/craft-launcher).

**Status: 1.0, Linux hosts only.** Known issues are in
[the guide](docs/guide/known-issues.md). Windows hosts are planned
for v1.1 and macOS hosts for v1.2. See [ROADMAP.md](ROADMAP.md).

## What it does

- **A familiar layout.** The library of VMs is on the left, with a Home tab and a tab per
  VM. Each VM has a summary page with power controls, a device list and a live screen
  preview. There is a Settings dialog with Hardware and Options, a Typical or Custom New
  VM wizard, a snapshot manager and a network editor.
- **Many guests.** Linux, BSD and Windows, Windows 11 included (UEFI with Secure Boot, a
  TPM through swtpm, and virtio-win drivers).
- **Ready-made and unattended installs.** vmcraft downloads Linux and BSD cloud images
  from its catalog and checks their checksums and signatures. It sets up an account with
  your SSH key. Windows installs from your own ISO, with no questions asked.
- **Connect Now.** The VM page shows each running VM's IP addresses, with one button for
  SSH or Remote Desktop.
- **Networks** per adapter: NAT, bridged, host-only and private, with port forwards.
- **Shared folders** (virtiofs) and **USB devices** given to a VM.
- **Moves**: shut-down VMs move between computers as one checksummed package. OVA, OVF
  and `.vmx` folders import, and VMs export to OVA.
- **Regular or Isolated VMs**: an isolated VM gets dedicated cores, memory near them, huge
  pages and a share of the cache.
- **Everything is a command.** The same commands drive the window, `vmcraft-cli` and the
  host agent's local API. VMs keep running in the background service when the window
  closes.

## Getting started

Install a package from the [releases page](https://github.com/dsalvado/vmcraft/releases)
(deb, rpm or AppImage), or through craft-launcher. Then start vmcraft: its first screen,
Set Up This Computer, says what your computer still needs. The
[user guide](docs/guide/README.md) covers the rest, and opens from **Help › vmcraft
Help** (F1).

From a terminal:

```sh
vmcraft-cli catalog download debian-13           # a verified cloud image
vmcraft-cli vm create ~/VMs "Test" --os debian-13  # ready to run, your SSH key inside
vmcraft-cli vm power-on ~/VMs/Test.vmcraft
vmcraft-cli vm connect ~/VMs/Test.vmcraft --terminal
vmcraft-cli help                                 # every command; `help vm create` for one
```

## Documents

- [User guide](docs/guide/README.md): getting started, the OS catalog, networks, shared
  folders and USB, moves and OVA, isolation, and troubleshooting.
- [BUILDING.md](BUILDING.md): building vmcraft, the quality gate, QEMU versions, speed
  checks and packages.
- [docs/RELEASING.md](docs/RELEASING.md): how releases are made, tested and signed.
- [SECURITY.md](SECURITY.md): how to report a security problem, and how to check a
  download.
- [Design doc](docs/design-doc.md): the approaches compared, the decisions made, and the
  release plan.
- [ATTRIBUTION.md](ATTRIBUTION.md): the assets, fonts and data vmcraft uses.
- [Contributors](contributors/people.toml).

## Licence

vmcraft is dual-licensed under the [MIT licence](LICENSE-MIT) and the
[Apache License 2.0](LICENSE-APACHE), at your choice. Unless you say otherwise, any
contribution you submit is licensed under both, with no extra terms.

QEMU, UEFI firmware (OVMF), swtpm, virtiofsd and the virtio-win drivers are separate
programs with their own licences. vmcraft runs them but doesn't bundle them:
craft-launcher or your distribution installs them.
