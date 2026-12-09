# vmcraft's fork of qemu-display

This is [qemu-display](https://gitlab.com/marcandre.lureau/qemu-display) 0.2.1 by
Marc-André Lureau, under the MIT licence (`LICENSE-MIT`), as published on crates.io.

vmcraft is MIT OR Apache-2.0 and links no GPL, AGPL or LGPL code. Upstream always
builds USB redirection, through `usbredirhost`, which links the C libraries libusbredir
and libusb (both LGPL-2.1). vmcraft doesn't use USB redirection, so this fork makes it
an optional feature, off by default:

- `Cargo.toml`: `usbredirhost` is optional, behind the feature `usbredir`; the manifest
  no longer inherits from upstream's workspace, and the examples and dev-dependencies
  are left out.
- `src/lib.rs`, `src/display.rs`, `src/error.rs`: the USB redirection module, the
  `Display::usbredir` method and the `Rusb`/`Usbredir` error variants are compiled only
  with that feature.

- `src/console.rs`, `src/audio.rs`: zbus 5.19's `Builder::async_io_unix_stream` in place
  of `Builder::unix_stream`, which it deprecated (same function, new name).

- `src/clipboard.rs`: `Clipboard::register` returns the error when the listener can't
  be put on the connection, instead of panicking.

Nothing else is changed. The change is meant to be offered upstream; once upstream has
such a feature, vmcraft goes back to the published crate.
