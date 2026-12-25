# Format samples

Files as earlier versions wrote them, opened by `tests/formats.rs` (M9.5). They are
never edited once committed: each proves that what that version wrote still opens and
upgrades. When a format changes, add a sample of the new one beside the old ones.

| Sample | Format |
| --- | --- |
| `vms/Windows 11 dev box.vmcraft` | A VM folder with spec version 1 and snapshot list 1 |
| `vms/Linux server.vmcraft` | Spec version 2 (adapters name networks) |
| `vms/Linux workstation.vmcraft` | Spec version 3 (autostart, shared folders, USB) |
| `library-v1.json` | The library, format 1 |
| `networks-v1.json` | The network list, format 1 |
| `host-settings-unnumbered.json` | This computer's settings before they carried a number (read as format 1) |
| `host-settings-v1.json` | This computer's settings, format 1 |
| `move-v1.vmcraftpkg` | A move package, format 1, of a VM with no disk on a host-only network |

`@HERE@` in a JSON sample stands for the folder the samples are copied to. The VM
folders' specs are copies of `crates/spec/tests/data`. To write samples of today's
formats:

```bash
VMCRAFT_WRITE_SAMPLES=/some/folder cargo test -p engine --test formats -- --ignored write_todays_samples
```
