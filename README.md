# vmcraft

vmcraft is a virtual machine manager for the desktop, written in Rust with an
[egui](https://github.com/emilk/egui) interface and built on QEMU (KVM on Linux). It is
planned as an app in the ArtCraft Craft suite, alongside
[wordcraft](https://github.com/storytold/wordcraft) and
[gridcraft](https://github.com/storytold/gridcraft), installed through
[craft-launcher](https://github.com/storytold/craft-launcher).

**Status: early development.** The desktop app, `vmcraft`, shows its window: menus,
toolbar, library and tabs, most of them disabled until their features arrive. The
command-line tool, `vmcraft-cli`, can create, check and run VMs headless (no screen yet) on
Linux with QEMU, and check release downloads. See [ROADMAP.md](ROADMAP.md).

```sh
vmcraft-cli vm create ~/VMs "Test" --memory-mib 4096 --iso ~/Downloads/debian.iso
vmcraft-agent &                           # the host agent keeps VMs running in the background
vmcraft-cli vm power-on ~/VMs/Test.vmcraft    # without the agent, runs in the foreground until Ctrl+C
vmcraft-cli help                          # every command; `vmcraft-cli help vm create` for one
curl --unix-socket $XDG_RUNTIME_DIR/vmcraft/api.sock http://localhost/v1/commands   # the agent's REST API
```

## What it will do

- Run many guest operating systems, Windows 11 included, on QEMU with hardware
  acceleration.
- Offer a familiar layout: a library of VMs on the left, a tab per VM, a summary page with
  power controls and a console preview, a Settings dialog, a New VM wizard, a snapshot
  manager and a network editor.
- Show each running VM's IP address, with a **Connect now** button for SSH or RDP.
- Let you choose a **Regular** or **Isolated** VM when you create one, set disks to report
  as SSDs, and pick NAT, bridged, host-only or private networking per adapter.
- Move shut-down VMs between hosts.
- Work in a browser too: the same interface is compiled to WebAssembly and served by the
  host agent.

Linux hosts come first (v1.0), then Windows (v1.1) and macOS (v1.2).

## Documents

- [Design doc](docs/design-doc.md): the approaches compared, the decisions made, and the
  v1.0 release plan.
- [UI mockup](docs/mockup-workstation.html): a clickable mockup of the main window. It
  needs the Claude artifact runtime to render.
- [BUILDING.md](BUILDING.md): how builds and releases will work.
- [SECURITY.md](SECURITY.md): how to report a security problem.

## Licence

vmcraft is dual-licensed under the [MIT licence](LICENSE-MIT) and the
[Apache License 2.0](LICENSE-APACHE), at your choice. Unless you say otherwise, any
contribution you submit is licensed under both, with no extra terms.

QEMU and the other components vmcraft uses are separate programs with their own licences;
vmcraft does not bundle them.
