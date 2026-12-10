# Attribution

Every file under `assets/` (icons, images, sounds, fonts) must be listed here with its
source and licence. Assets must be original, CC0 or openly licensed; fonts come from
`craft-fonts`. `cargo xtask assets` (part of `cargo xtask ci`) fails when a file is
missing from this list.

| File | Source | Licence |
| --- | --- | --- |
| (none yet) | | |

## Bundled through dependencies

Not files under `assets/`, but built into the app through libraries it uses:

| What | Comes with | Licence |
| --- | --- | --- |
| egui's fallback interface fonts (Ubuntu Light, Hack, Noto Emoji, emoji-icon-font) | `epaint_default_fonts`, through the craft-libs egui fork | OFL-1.1, Ubuntu Font Licence 1.0, MIT OR Apache-2.0 |

## Data

Not files under `assets/`, but data built into the app:

| What | Source | Licence |
| --- | --- | --- |
| IANA to Windows time zone table (`crates/unattend/src/zones.rs`, generated) | Unicode CLDR, `common/supplemental/windowsZones.xml` | Unicode License v3 |
| OS publishers' public signing keys (`crates/engine/src/catalog/keys/`) | Each publisher's own site (see `catalog.rs`) | Public keys, published for verifying their releases |
