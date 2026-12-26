# Malformed samples

Hostile files, given by `tests/malformed.rs` (M9.6) to the commands people use on
files from elsewhere. Each must be refused with a reason, write nothing outside the
folders chosen, add no VM to the library and never read `canary.txt`, the file the
samples point at. They are made by `write_malformed_samples`:

```
VMCRAFT_WRITE_SAMPLES=1 cargo test -p engine --test malformed -- --ignored write_malformed_samples
```

| Sample | What it tries | Refused by |
| --- | --- | --- |
| `external-entity.ovf` | An XML entity that reads `../canary.txt` | Descriptors with a DTD |
| `entity-expansion.ovf` | Entities nested ten deep (a billion copies) | Descriptors with a DTD |
| `two-machines.ovf` | Two VMs in one descriptor | One VM at a time |
| `disk-outside.ovf` | A disk file `../canary.txt` | Plain file names only |
| `name-leaves.ova` | An entry `../escape.vmdk` | Plain file names only |
| `link-inside.ova` | A symbolic link entry to `../canary.txt` | Regular files only |
| `descriptor-not-first.ova` | The disk before the descriptor | The descriptor comes first |
| `flat-extent.ova` | A VMDK descriptor naming `../canary.txt` as its data | One sparse VMDK file only |
| `huge-capacity.ova` | A capacity of 2^64 - 1 bytes | Capacity limits (it overflowed a size label before M9.6) |
| `truncated.ova` | An OVA cut short | Every entry read whole |
| `name-leaves.vmcraftpkg` | An entry `vm/../../escape` | Bundle paths |
| `absolute-name.vmcraftpkg` | An entry `/tmp/escape` | The vm and template folders only |
| `checksum-wrong.vmcraftpkg` | A changed byte in a VM file | The manifest's SHA-256 |
| `truncated.vmcraftpkg` | A package cut in half | Every entry read whole |
| `no-manifest.vmcraftpkg` | No manifest at the end | The manifest is required |
| `header-lies.vmcraftpkg` | A header saying 1 file of 1 byte | The header bounds the files |
| `disk-outside-vm.json` | A VM folder whose disk is `disks/../../canary.txt` | Bundle paths |
| `disk-absolute-vm.json` | A VM folder whose disk is `/etc/shadow` | Bundle paths |
| `good-vm.json` | A sound spec, for the test that makes its disk a link | Links in bundles |

The disk image samples (`backing-*.qcow2`, `external-data.qcow2`) are in
`crates/bundle/tests/data`; the test reuses them.
