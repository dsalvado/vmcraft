---
name: craft-ui-testing
description: Writing UI tests for vmcraft's egui interface (crates/ui-egui/tests) with craft-ui's testing Fixture - setup with a real engine in a temp folder, finding labels and plain text, clicks, time, the clipboard. Use when adding or fixing a test in crates/ui-egui/tests or when a UI test can't find a widget.
---

# UI tests with craft-ui's Fixture

vmcraft's UI is tested headlessly with `craft::ui::testing::Fixture`, driving the real
`Vmcraft` app over a real engine. Look at an existing test in `crates/ui-egui/tests/`
(e.g. `password.rs`, `jobs.rs`, `network.rs`) before writing a new one.

## Setup

- Back the app with a real engine through a small `Backend` (`Local { engine, registry }`
  whose `run` calls `registry.run(&mut engine, id, args)`), not a mock, unless the test
  needs canned answers (e.g. a running VM's addresses).
- The engine's host lives in a `TempDir`: `Host::empty(dir.join("run"))`,
  `host.library = dir.join("library.json")`, `host.secrets = Secrets::Folder(..)`. Never
  the user's library or keyring. Set `host.qemu_version` when the code depends on it.
- Make VMs through `vm.create` (`"disk-gib": 0` keeps it fast), then
  `Vmcraft::new(Box::new(local), BuildInfo::UNKNOWN, false)` and `app.show_vm(0)`.
- Hold the app in `Rc<RefCell<..>>` so the test can reach it between frames:
  `Fixture::new(move |ui| app.borrow_mut().ui(ui))`.
- Give it room, or widgets off screen aren't laid out: `.room(Vec2::new(1400.0, 1000.0))`,
  then `.idle(n)` to settle.
- Command buttons get their labels from the command catalog: call
  `fixture.commands(app.borrow_mut().command_input())` when the test clicks them.

## Finding things

- `fixture.by_label("Copy Password")` finds **widgets** (buttons, checkboxes, fields) by
  accessible label. It does **not** find plain text drawn with a label/Text.
- For plain text, search `fixture.texts()`:
  `fixture.texts().iter().any(|t| t.text.contains(words))` (most tests wrap this as
  `shows(&fixture, words)`).
- `Button` has no `.name()`; its label is what tests find. An icon-only button needs a
  label for tests and screen readers.

## Acting and time

- `fixture.click(label)` runs several frames: anything a click causes (a clipboard copy,
  a command run, a note) happens inside it. Check its effect right after the click.
- `fixture.frame(events)` runs one frame with given input events; `idle(n)` runs n
  frames with none.
- `fixture.advance(secs)` moves the clock, for polling intervals (jobs poll every 0.5 s
  while one runs, 5 s idle) and timed notes.

## Clipboard

- `fixture.copied()` holds what the app copied **in the last frame only**. Assert on it
  in the frame of the copy (right after `click`), not later.
- Reading the host clipboard goes through the `HostClipboard` trait, which never blocks:
  `ask_text()` then `take_text()` on later frames. Fake it with a type that answers a
  frame after the ask, or never (to test that nothing waits on it).

## Rules that still apply

- Never draw a secret: a test that shows a password asserts it is **not** in `texts()`.
- The file starts with
  `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]`.
- Every control must be bound to a known command id (checked by `tests/bindings.rs`).
