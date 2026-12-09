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

use egui::{Event, Ui};

/// Reads each frame's input once.
#[derive(Debug, Default)]
pub struct Once {
    last: Option<u64>,
}

impl Once {
    /// This frame's events for a console, or none when this frame was read already.
    pub fn events(&mut self, ui: &Ui) -> Vec<Event> {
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
        let mut events: Vec<Event> = ui.input(|input| {
            input
                .events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        Event::PointerMoved(_)
                            | Event::MouseMoved(_)
                            | Event::PointerButton { .. }
                            | Event::PointerGone
                            | Event::MouseWheel { .. }
                            | Event::WindowFocused(_)
                    )
                })
                .cloned()
                .collect()
        });
        events.extend(
            craft::ui::runtime::keys::leftover_events(ui.ctx())
                .into_iter()
                .filter(|event| {
                    matches!(
                        event,
                        Event::Key { .. }
                            | Event::Text(_)
                            | Event::Copy
                            | Event::Cut
                            | Event::Paste(_)
                    )
                }),
        );
        events
    }
}
