//! Keyboard and pointer for the guest: turns the window's input events into the
//! console's, and decides when the console holds the keyboard and pointer.
//!
//! A click on the screen captures them. While captured, every key goes to the guest
//! (the window's shortcuts are gated off, see `Vmcraft::command_input`), by where it
//! sits on the keyboard ([`crate::keys`]). Pressing Ctrl and Alt together, with no
//! other key, and letting go releases the capture; so does the window losing focus.
//! While captured the host's pointer is locked and hidden, so it stays on the console:
//! with a relative pointer only its motion goes to the guest; with an absolute pointer
//! (a USB tablet the guest drives) its motion moves a held position across the screen,
//! stopping at its edges, and that position goes to the guest. Whatever was pressed in
//! the guest is released when the capture ends, so no key stays down.

use console::{Button, Input};
use egui::{Event, MouseWheelUnit, PointerButton, Pos2, Rect, Vec2};

use crate::keys;

/// How many points of smooth scrolling make one wheel notch.
const POINTS_PER_NOTCH: f32 = 40.0;
/// How many notches a page of scrolling is.
const NOTCHES_PER_PAGE: f32 = 3.0;

/// The capture's state.
#[derive(Debug, Default)]
pub struct Capture {
    captured: bool,
    /// Keys pressed in the guest and not yet released.
    keys: Vec<u32>,
    /// Buttons pressed in the guest and not yet released.
    buttons: Vec<Button>,
    /// Ctrl and Alt keys held (host side).
    ctrl: Vec<egui::Key>,
    alt: Vec<egui::Key>,
    /// Ctrl and Alt were both held and nothing else was pressed since.
    release_chord: bool,
    /// Scrolling not yet a whole notch.
    wheel: f32,
    /// Relative motion not yet a whole pixel.
    motion: Vec2,
    /// Ctrl+Alt+Enter asked for full screen (or out of it).
    full_screen: bool,
    /// Where an absolute pointer is held while captured, in points; the screen's middle
    /// until it moves, after Grab Input.
    held: Option<Pos2>,
    /// Where the held pointer was when the capture ended, for the host's to come back.
    left_at: Option<Pos2>,
}

/// Where the screen is and what the guest takes.
#[derive(Debug, Clone, Copy)]
pub struct Area {
    /// Where the guest's screen is drawn, in points.
    pub rect: Rect,
    /// The guest's screen in its pixels.
    pub size: [u32; 2],
    /// The guest's pointer takes absolute positions.
    pub absolute: bool,
}

impl Area {
    /// `pos` moved onto the screen, at its nearest edge if off it.
    pub fn clamp(&self, pos: Pos2) -> Pos2 {
        Pos2::new(
            pos.x
                .clamp(self.rect.min.x, self.rect.max.x.max(self.rect.min.x)),
            pos.y
                .clamp(self.rect.min.y, self.rect.max.y.max(self.rect.min.y)),
        )
    }

    /// The guest pixel under `pos`, if `pos` is on the screen.
    pub fn pixel(&self, pos: Pos2) -> Option<(u32, u32)> {
        if !self.rect.contains(pos) || self.rect.width() <= 0.0 || self.rect.height() <= 0.0 {
            return None;
        }
        let [width, height] = self.size;
        let fraction = (pos - self.rect.min) / self.rect.size();
        let at = |fraction: f32, side: u32| {
            let last = side.saturating_sub(1);
            let pixel = (fraction * side as f32).floor();
            if pixel.is_finite() && pixel > 0.0 {
                (pixel as u32).min(last)
            } else {
                0
            }
        };
        Some((at(fraction.x, width), at(fraction.y, height)))
    }
}

impl Capture {
    /// Whether the keyboard and pointer go to the guest.
    pub fn captured(&self) -> bool {
        self.captured
    }

    /// Sends the keyboard and pointer to the guest from now (Grab Input).
    pub fn grab(&mut self) {
        self.captured = true;
        self.release_chord = false;
        self.held = None;
    }

    /// Where the held pointer was when the capture last ended, once.
    pub fn take_left_at(&mut self) -> Option<Pos2> {
        self.left_at.take()
    }

    /// Where the held pointer is on `area`'s screen.
    fn held_at(&self, area: Area) -> Pos2 {
        let at = self
            .held
            .filter(|at| at.is_finite())
            .unwrap_or(area.rect.center());
        area.clamp(at)
    }

    /// Whether Ctrl+Alt+Enter was pressed since the last call: the window's, never the
    /// guest's, as the window's shortcuts are off while captured.
    pub fn take_full_screen(&mut self) -> bool {
        std::mem::take(&mut self.full_screen)
    }

    /// Ends the capture; returns the releases of what the guest still holds down.
    pub fn release(&mut self) -> Vec<Input> {
        let mut out: Vec<Input> = self
            .keys
            .drain(..)
            .map(|qnum| Input::Key { qnum, down: false })
            .collect();
        out.extend(self.buttons.drain(..).map(|button| Input::Button {
            button,
            down: false,
        }));
        if self.captured {
            self.left_at = self.held.take();
        }
        self.captured = false;
        self.ctrl.clear();
        self.alt.clear();
        self.release_chord = false;
        self.wheel = 0.0;
        self.motion = Vec2::ZERO;
        out
    }

    /// The guest's input for this frame's `events`.
    pub fn handle(&mut self, events: &[Event], area: Area) -> Vec<Input> {
        let mut out = Vec::new();
        for event in events {
            match event {
                // Hovering an absolute screen moves the guest's pointer; once captured,
                // the host's pointer is locked and only its motion counts.
                Event::PointerMoved(pos) if area.absolute && !self.captured => {
                    if let Some((x, y)) = area.pixel(*pos) {
                        out.push(Input::Absolute { x, y });
                    }
                }
                Event::WindowFocused(false) if self.captured => out.extend(self.release()),
                Event::MouseMoved(delta) if self.captured && area.absolute => {
                    if delta.is_finite() {
                        let at = area.clamp(self.held_at(area) + *delta);
                        self.held = Some(at);
                        if let Some((x, y)) = area.pixel(at) {
                            out.push(Input::Absolute { x, y });
                        }
                    }
                }
                Event::MouseMoved(delta) if self.captured && !area.absolute => {
                    self.motion += *delta;
                    let whole = Vec2::new(self.motion.x.trunc(), self.motion.y.trunc());
                    self.motion -= whole;
                    if whole != Vec2::ZERO && whole.is_finite() {
                        out.push(Input::Relative {
                            dx: whole.x as i32,
                            dy: whole.y as i32,
                        });
                    }
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => self.button(&mut out, area, *pos, *button, *pressed),
                Event::MouseWheel { unit, delta, .. } if self.captured => {
                    let notches = match unit {
                        MouseWheelUnit::Point => delta.y / POINTS_PER_NOTCH,
                        MouseWheelUnit::Line => delta.y,
                        MouseWheelUnit::Page => delta.y * NOTCHES_PER_PAGE,
                    };
                    if notches.is_finite() {
                        self.wheel = (self.wheel + notches).clamp(-100.0, 100.0);
                    }
                    while self.wheel.abs() >= 1.0 {
                        let button = if self.wheel > 0.0 {
                            self.wheel -= 1.0;
                            Button::WheelUp
                        } else {
                            self.wheel += 1.0;
                            Button::WheelDown
                        };
                        out.push(Input::Button { button, down: true });
                        out.push(Input::Button {
                            button,
                            down: false,
                        });
                    }
                }
                // The window turns its clipboard shortcuts into these and drops their
                // key: the guest gets the key back, with the modifiers it already holds.
                Event::Copy | Event::Cut | Event::Paste(_) if self.captured => {
                    let key = self.clipboard_key(event);
                    self.key(&mut out, key, true);
                    self.key(&mut out, key, false);
                }
                Event::Key {
                    key,
                    physical_key,
                    pressed,
                    ..
                } if self.captured => {
                    let key = physical_key.unwrap_or(*key);
                    if self.key(&mut out, key, *pressed) {
                        return out;
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The key behind a clipboard event: Ctrl+C, Ctrl+X, Ctrl+V, or with Shift held,
    /// Shift+Delete and Shift+Insert; Ctrl+Insert copies too, but Ctrl+C is the likely one.
    fn clipboard_key(&self, event: &Event) -> egui::Key {
        let shift = self.keys.iter().any(|qnum| matches!(qnum, 0x2a | 0x36));
        let ctrl = !self.ctrl.is_empty();
        match event {
            Event::Cut if shift && !ctrl => egui::Key::Delete,
            Event::Cut => egui::Key::X,
            Event::Paste(_) if shift && !ctrl => egui::Key::Insert,
            Event::Paste(_) => egui::Key::V,
            _ => egui::Key::C,
        }
    }

    fn button(
        &mut self,
        out: &mut Vec<Input>,
        area: Area,
        pos: Pos2,
        button: PointerButton,
        pressed: bool,
    ) {
        let on_screen = area.pixel(pos);
        if !self.captured {
            if !pressed || on_screen.is_none() {
                return;
            }
            self.captured = true;
            // A relative pointer's first click only grabs it.
            if !area.absolute {
                return;
            }
            self.held = Some(pos);
        }
        // Captured, an absolute pointer's buttons act where it is held.
        let on_screen = if area.absolute {
            area.pixel(self.held_at(area))
        } else {
            on_screen
        };
        let button = match button {
            PointerButton::Primary => Button::Left,
            PointerButton::Secondary => Button::Right,
            PointerButton::Middle => Button::Middle,
            PointerButton::Extra1 => Button::Side,
            PointerButton::Extra2 => Button::Extra,
        };
        if area.absolute
            && let Some((x, y)) = on_screen
        {
            out.push(Input::Absolute { x, y });
        }
        if pressed {
            if !self.buttons.contains(&button) {
                self.buttons.push(button);
            }
            out.push(Input::Button { button, down: true });
        } else if let Some(at) = self.buttons.iter().position(|held| *held == button) {
            self.buttons.remove(at);
            out.push(Input::Button {
                button,
                down: false,
            });
        }
    }

    /// One key; returns whether the capture ended.
    fn key(&mut self, out: &mut Vec<Input>, key: egui::Key, pressed: bool) -> bool {
        let (ctrl, alt) = (keys::is_ctrl(key), keys::is_alt(key));
        if key == egui::Key::Enter && !self.ctrl.is_empty() && !self.alt.is_empty() {
            // Neither press nor release reaches the guest; Ctrl+Alt then no longer
            // releases the capture.
            if pressed {
                self.full_screen = true;
            }
            self.release_chord = false;
            return false;
        }
        if pressed {
            for (is, held) in [(ctrl, &mut self.ctrl), (alt, &mut self.alt)] {
                if is && !held.contains(&key) {
                    held.push(key);
                }
            }
            if ctrl || alt {
                if !self.ctrl.is_empty() && !self.alt.is_empty() {
                    self.release_chord = true;
                }
            } else {
                self.release_chord = false;
            }
        } else {
            if (ctrl || alt) && self.release_chord {
                out.extend(self.release());
                return true;
            }
            self.ctrl.retain(|held| *held != key);
            self.alt.retain(|held| *held != key);
        }
        let Some(qnum) = keys::qnum(key) else {
            return false;
        };
        if pressed {
            // A held key repeats as more presses, as a keyboard's typematic does.
            if !self.keys.contains(&qnum) {
                self.keys.push(qnum);
            }
            out.push(Input::Key { qnum, down: true });
        } else if let Some(at) = self.keys.iter().position(|held| *held == qnum) {
            // Only keys the guest saw go down come up.
            self.keys.remove(at);
            out.push(Input::Key { qnum, down: false });
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers};

    fn area(absolute: bool) -> Area {
        Area {
            rect: Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(400.0, 300.0)),
            size: [800, 600],
            absolute,
        }
    }

    fn key(key: Key, pressed: bool) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn click(x: f32, y: f32, pressed: bool) -> Event {
        Event::PointerButton {
            pos: Pos2::new(x, y),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn positions_map_to_guest_pixels() {
        let area = area(true);
        assert_eq!(area.pixel(Pos2::new(100.0, 100.0)), Some((0, 0)));
        assert_eq!(area.pixel(Pos2::new(300.0, 250.0)), Some((400, 300)));
        assert_eq!(area.pixel(Pos2::new(500.0, 400.0)), Some((799, 599)));
        assert_eq!(area.pixel(Pos2::new(99.0, 200.0)), None);
        assert_eq!(area.pixel(Pos2::new(f32::NAN, 200.0)), None);
    }

    #[test]
    fn keys_go_to_the_guest_only_once_captured() {
        let mut capture = Capture::default();
        assert!(capture.handle(&[key(Key::A, true)], area(true)).is_empty());
        let clicked = capture.handle(&[click(200.0, 200.0, true)], area(true));
        assert!(capture.captured());
        assert_eq!(
            clicked,
            [
                Input::Absolute { x: 200, y: 200 },
                Input::Button {
                    button: Button::Left,
                    down: true
                }
            ]
        );
        let typed = capture.handle(&[key(Key::A, true), key(Key::A, false)], area(true));
        assert_eq!(
            typed,
            [
                Input::Key {
                    qnum: 0x1e,
                    down: true
                },
                Input::Key {
                    qnum: 0x1e,
                    down: false
                }
            ]
        );
        // A key released that the guest never saw go down stays with the host.
        assert!(capture.handle(&[key(Key::B, false)], area(true)).is_empty());
    }

    #[test]
    fn ctrl_alt_alone_releases_and_lifts_what_is_held() {
        let mut capture = Capture::default();
        capture.handle(&[click(200.0, 200.0, true)], area(true));
        let events = [
            key(Key::ShiftLeft, true),
            key(Key::ControlLeft, true),
            key(Key::AltLeft, true),
            key(Key::AltLeft, false),
        ];
        let out = capture.handle(&events, area(true));
        assert!(!capture.captured());
        let lifted: Vec<_> = out
            .iter()
            .filter(|input| {
                matches!(
                    input,
                    Input::Key { down: false, .. } | Input::Button { down: false, .. }
                )
            })
            .collect();
        assert_eq!(lifted.len(), 4, "shift, ctrl, alt and the button: {out:?}");
    }

    #[test]
    fn ctrl_alt_with_another_key_goes_to_the_guest() {
        let mut capture = Capture::default();
        capture.handle(&[click(200.0, 200.0, true)], area(true));
        let events = [
            key(Key::ControlLeft, true),
            key(Key::AltLeft, true),
            key(Key::F2, true),
            key(Key::F2, false),
            key(Key::AltLeft, false),
            key(Key::ControlLeft, false),
        ];
        let out = capture.handle(&events, area(true));
        assert!(capture.captured(), "Ctrl+Alt+F2 is the guest's");
        assert_eq!(out.len(), 6);
    }

    #[test]
    fn a_captured_absolute_pointer_stays_on_the_screen_until_ctrl_alt() {
        let mut capture = Capture::default();
        capture.handle(&[click(200.0, 200.0, true)], area(true));
        // Motion moves the held pointer: 10 points right is 20 guest pixels here.
        let moved = capture.handle(&[Event::MouseMoved(Vec2::new(10.0, 0.0))], area(true));
        assert_eq!(moved, [Input::Absolute { x: 220, y: 200 }]);
        // Far past the edge, it stops there; the host's position no longer counts.
        let pushed = capture.handle(
            &[
                Event::MouseMoved(Vec2::new(-1000.0, -1000.0)),
                Event::PointerMoved(Pos2::new(50.0, 50.0)),
                Event::PointerGone,
            ],
            area(true),
        );
        assert!(capture.captured(), "the pointer can't leave");
        assert_eq!(pushed, [Input::Absolute { x: 0, y: 0 }]);
        // A click lands where the pointer is held, wherever the host says it is.
        let clicked = capture.handle(&[click(450.0, 50.0, true)], area(true));
        assert!(capture.captured());
        assert_eq!(clicked.first(), Some(&Input::Absolute { x: 0, y: 0 }));
        let out = capture.handle(
            &[
                key(Key::ControlLeft, true),
                key(Key::AltLeft, true),
                key(Key::AltLeft, false),
            ],
            area(true),
        );
        assert!(!capture.captured());
        assert!(out.contains(&Input::Button {
            button: Button::Left,
            down: false
        }));
        assert_eq!(capture.take_left_at(), Some(Pos2::new(100.0, 100.0)));
        assert_eq!(capture.take_left_at(), None, "taken once");
    }

    #[test]
    fn grab_input_holds_the_pointer_from_the_screens_middle() {
        let mut capture = Capture::default();
        capture.grab();
        assert!(capture.captured());
        // The host's pointer is still on the menu that asked: it doesn't count.
        let out = capture.handle(
            &[
                Event::PointerMoved(Pos2::new(50.0, 50.0)),
                key(Key::W, true),
            ],
            area(true),
        );
        assert!(capture.captured(), "a grab from the menu holds");
        assert_eq!(
            out,
            [Input::Key {
                qnum: 0x11,
                down: true
            }]
        );
        let moved = capture.handle(&[Event::MouseMoved(Vec2::new(0.0, 5.0))], area(true));
        assert_eq!(moved, [Input::Absolute { x: 400, y: 310 }]);
    }

    #[test]
    fn a_relative_pointer_sends_motion_and_wheel_notches() {
        let mut capture = Capture::default();
        let grabbed = capture.handle(&[click(200.0, 200.0, true)], area(false));
        assert!(capture.captured());
        assert!(grabbed.is_empty(), "the first click only grabs");
        let out = capture.handle(
            &[
                Event::MouseMoved(Vec2::new(2.5, -1.0)),
                Event::MouseMoved(Vec2::new(0.5, 0.0)),
                Event::PointerMoved(Pos2::new(0.0, 0.0)),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta: Vec2::new(0.0, -1.0),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                },
            ],
            area(false),
        );
        assert!(capture.captured(), "a locked pointer never leaves");
        assert_eq!(
            out,
            [
                Input::Relative { dx: 2, dy: -1 },
                Input::Relative { dx: 1, dy: 0 },
                Input::Button {
                    button: Button::WheelDown,
                    down: true
                },
                Input::Button {
                    button: Button::WheelDown,
                    down: false
                },
            ]
        );
    }

    #[test]
    fn ctrl_alt_enter_is_the_windows() {
        let mut capture = Capture::default();
        capture.handle(&[click(200.0, 200.0, true)], area(true));
        let out = capture.handle(
            &[
                key(Key::ControlLeft, true),
                key(Key::AltLeft, true),
                key(Key::Enter, true),
                key(Key::Enter, false),
                key(Key::AltLeft, false),
            ],
            area(true),
        );
        assert!(capture.take_full_screen());
        assert!(!capture.take_full_screen(), "taken once");
        assert!(capture.captured(), "Ctrl+Alt with Enter doesn't release");
        assert!(
            !out.contains(&Input::Key {
                qnum: 0x1c,
                down: true
            }),
            "{out:?}"
        );
    }

    #[test]
    fn clipboard_shortcuts_reach_the_guest_as_keys() {
        let mut capture = Capture::default();
        capture.handle(&[click(200.0, 200.0, true)], area(true));
        let mut ctrl = |event: Event| {
            capture.handle(
                &[
                    key(Key::ControlLeft, true),
                    event,
                    key(Key::ControlLeft, false),
                ],
                area(true),
            )
        };
        let down_up = |qnum| {
            [
                Input::Key {
                    qnum: 0x1d,
                    down: true,
                },
                Input::Key { qnum, down: true },
                Input::Key { qnum, down: false },
                Input::Key {
                    qnum: 0x1d,
                    down: false,
                },
            ]
        };
        assert_eq!(ctrl(Event::Copy), down_up(0x2e), "Ctrl+C");
        assert_eq!(ctrl(Event::Cut), down_up(0x2d), "Ctrl+X");
        assert_eq!(ctrl(Event::Paste("text".into())), down_up(0x2f), "Ctrl+V");
        let shifted = capture.handle(
            &[key(Key::ShiftLeft, true), Event::Paste(String::new())],
            area(true),
        );
        assert_eq!(
            shifted.get(1),
            Some(&Input::Key {
                qnum: 0xd2,
                down: true
            }),
            "Shift+Insert"
        );
    }

    #[test]
    fn losing_the_window_releases() {
        let mut capture = Capture::default();
        capture.handle(&[click(200.0, 200.0, true)], area(false));
        capture.handle(&[Event::WindowFocused(false)], area(false));
        assert!(!capture.captured());
    }
}
