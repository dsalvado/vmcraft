# Status

**8 Dec 2026: step 0 done; M0 in progress (M0.1 to M0.7 done).**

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
| M0.5 Command registry (`engine::commands`) | Done (16 commands: 10 ready, 6 planned) |
| M0.6 CLI (`apps/cli`, binary `vmcraft-cli` since M0.8) | Done; VMs run in the foreground until M0.7 |
| M0.7 Host agent (`agent` crate, `vmcraft-agent` binary) | Done; polkit checks moved to M2 (see architecture.md) |
| M0.8 onwards | Not started; see execution-plan.md |

Waiting on: the ArtCraft maintainers' reply (asked 8 Dec 2026).
