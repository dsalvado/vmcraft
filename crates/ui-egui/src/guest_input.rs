//! The window's input as a guest console takes it: once per frame, the pointer's events
//! as egui has them and the keyboard's as craft leaves them.
//!
//! craft's key stage turns clipboard shortcuts (Ctrl+C, Ctrl+X, Ctrl+V and their
//! Insert and Delete forms) into commands and takes them out of egui's events; its
//! `leftover_events` gives back, in order, the keys, text and clipboard events no
//! command took. While a console has the keyboard the window gates every command off,
//! so everything typed is left over for the guest. A frame can run more than one
//! pass over the same input, and measuring runs inside a pass; the events are taken in
//! the first pass that draws.
//!
//! The key stage also keeps keys for the window's own navigation when nothing holds
//! them: Tab and Shift+Tab move the focus, Escape cancels, F10 and a lone Alt focus the
//! menu bar, Alt and a letter open a menu, F6 moves between panes. An installer is driven
//! with Tab (reported 15 Dec 2026), so while a console has the keyboard its screen is a
//! focused canvas ([`hold`]) that keeps Tab, claims the rest and the lone Alt, and lists
//! every edit command: all of them stay in egui's input, where the console reads them.

use craft::keymap::{Chord, Key, Mods};
use craft::ui::runtime::focus::{self, EditSet, KeepKeys, KeyUse};
use egui::{Event, EventFilter, Response, Ui};

/// Alt and each letter, which would open a menu by its mnemonic.
const fn alt(key: Key) -> Chord {
    Chord::new(Mods::ALT, key)
}

/// Shift with `key`.
const fn shift(key: Key) -> Chord {
    Chord::new(Mods::SHIFT, key)
}

/// The chords the window would keep for its navigation, claimed for the guest.
const CLAIMS: &[Chord] = &[
    shift(Key::Tab),
    Chord::new(Mods::CTRL, Key::Tab),
    Chord::new(
        Mods {
            shift: true,
            ..Mods::CTRL
        },
        Key::Tab,
    ),
    Chord::plain(Key::Escape),
    shift(Key::Escape),
    Chord::plain(Key::F6),
    shift(Key::F6),
    Chord::new(Mods::CTRL, Key::F6),
    Chord::plain(Key::F10),
    shift(Key::F10),
    alt(Key::A),
    alt(Key::B),
    alt(Key::C),
    alt(Key::D),
    alt(Key::E),
    alt(Key::F),
    alt(Key::G),
    alt(Key::H),
    alt(Key::I),
    alt(Key::J),
    alt(Key::K),
    alt(Key::L),
    alt(Key::M),
    alt(Key::N),
    alt(Key::O),
    alt(Key::P),
    alt(Key::Q),
    alt(Key::R),
    alt(Key::S),
    alt(Key::T),
    alt(Key::U),
    alt(Key::V),
    alt(Key::W),
    alt(Key::X),
    alt(Key::Y),
    alt(Key::Z),
];

/// How a console with the keyboard takes keys: Tab kept, the window's navigation chords
/// claimed, every edit command (copy, paste, undo, select all, delete) its own.
const KEYS: KeyUse = KeyUse::CANVAS
    .with_keep(KeepKeys::Tab)
    .with_claims(CLAIMS)
    .with_edits(EditSet::ALL);

/// Holds the keyboard for the console drawn as `response` while `captured`: the screen
/// is a focused canvas, so the window's navigation keys stay in egui's input. Returns
/// whether it has the focus, when its keys are read from egui rather than from the
/// key stage's leftovers. Without the capture it gives the focus back.
pub fn hold(ui: &Ui, response: &Response, captured: bool) -> bool {
    let id = response.id;
    if !captured {
        if response.has_focus() {
            ui.memory_mut(|memory| memory.surrender_focus(id));
        }
        return false;
    }
    focus::host_canvas(ui.ctx(), id, KEYS);
    // The next pass's lone Alt is the guest's, not the menu bar's.
    craft::ui::runtime::keys::claim_alt_tap(ui.ctx(), id);
    if !response.has_focus() {
        response.request_focus();
    }
    // egui itself moves focus on Tab and the arrows and drops it on Escape otherwise.
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            },
        );
    });
    response.has_focus()
}

/// Reads each frame's input once.
#[derive(Debug, Default)]
pub struct Once {
    last: Option<u64>,
}

impl Once {
    /// This frame's events for a console, or none when this frame was read already.
    /// `focused`: the console holds the keyboard ([`hold`]), so its keys are in egui's
    /// input, and the key stage leaves nothing over.
    pub fn events(&mut self, ui: &Ui, focused: bool) -> Vec<Event> {
        // craft lays parts of the window out in measuring runs first; the events belong
        // to the run that draws.
        if craft::ui::runtime::measure::active(ui.ctx()) {
            return Vec::new();
        }
        let frame = ui.ctx().cumulative_frame_nr();
        if self.last == Some(frame) {
            return Vec::new();
        }
        self.last = Some(frame);
        if focused {
            return ui.input(|input| {
                input
                    .events
                    .iter()
                    .filter(|event| pointer(event) || keyboard(event))
                    .cloned()
                    .collect()
            });
        }
        let mut events: Vec<Event> = ui.input(|input| {
            input
                .events
                .iter()
                .filter(|event| pointer(event))
                .cloned()
                .collect()
        });
        events.extend(
            craft::ui::runtime::keys::leftover_events(ui.ctx())
                .into_iter()
                .filter(keyboard),
        );
        events
    }
}

/// The pointer's and window's events a console takes.
fn pointer(event: &Event) -> bool {
    matches!(
        event,
        Event::PointerMoved(_)
            | Event::MouseMoved(_)
            | Event::PointerButton { .. }
            | Event::PointerGone
            | Event::MouseWheel { .. }
            | Event::WindowFocused(_)
    )
}

/// The keyboard's events a console takes.
fn keyboard(event: &Event) -> bool {
    matches!(
        event,
        Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)
    )
}
