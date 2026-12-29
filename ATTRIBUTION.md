# Attribution

Every file under `assets/` (icons, images, sounds, fonts) must be listed here with its
source and licence. Assets must be original, CC0 or openly licensed; fonts come from
`craft-fonts`. `cargo xtask assets` (part of `cargo xtask ci`) fails when a file is
missing from this list.

| File | Source | Licence |
| --- | --- | --- |
| `assets/app-icon/icon-32.png`, `assets/app-icon/icon-48.png`, `assets/app-icon/icon-64.png`, `assets/app-icon/icon-128.png`, `assets/app-icon/icon-256.png`, `assets/app-icon/icon-512.png` (the app's icon at 32 to 512 px, installed under the app id's name, and the window's icon) | Made for vmcraft by its author, David Salvador, with an AI image tool (29 Dec 2026); corners cut to transparency and sizes made with ImageMagick | MIT OR Apache-2.0 |

## Drawn in code

Icons drawn by vmcraft's own code rather than kept as files:

| What | Source | Licence |
| --- | --- | --- |
| The console device bar's disc, USB plug and processor icons (`crates/ui-egui/src/device_bar.rs`, `DeviceGlyph`) | Original drawings for vmcraft (no other product's icons were used or traced) | MIT OR Apache-2.0 |
| The device bar's other icons (drive, network, unlink, folder, monitor, list) | craft-libs' icon catalogue | craft-libs' licence (MIT OR Apache-2.0) |

## Bundled through dependencies

Not files under `assets/`, but built into the app through libraries it uses:

| What | Comes with | Licence |
| --- | --- | --- |
| egui's fallback interface fonts (Ubuntu Light, Hack, Noto Emoji, emoji-icon-font) | `epaint_default_fonts`, through the craft-libs egui fork | OFL-1.1, Ubuntu Font Licence 1.0, MIT OR Apache-2.0 |
| Inter Regular and SemiBold, the interface font (the suite's face, subset by craft-libs) | `craft-ui`, from `storytold/craft-fonts` (Inter 4.001) | OFL-1.1 |

## Data

Not files under `assets/`, but data built into the app:

| What | Source | Licence |
| --- | --- | --- |
| IANA to Windows time zone table (`crates/unattend/src/zones.rs`, generated) | Unicode CLDR, `common/supplemental/windowsZones.xml` | Unicode License v3 |
| OS publishers' public signing keys (`crates/engine/src/catalog/keys/`) | Each publisher's own site (see `catalog.rs`) | Public keys, published for verifying their releases |

## Packaging tools

Not part of vmcraft's code, but carried in, or used to build, its packages:

| What | Where | Licence |
| --- | --- | --- |
| The AppImage runtime (type2-runtime, release 20251108, pinned by SHA-256) | The start of the AppImage file, which mounts the image and starts `AppRun`. A separate program: nothing of vmcraft links it | MIT (it carries squashfuse, BSD-2-Clause, and libfuse, LGPL-2.1, built in by its own project) |
| nfpm 2.48.0 (pinned by SHA-256) | Builds the deb and rpm; not shipped | MIT |
