//! A VM's console: QEMU's D-Bus display (`org.qemu.Display1`), read into a frame buffer
//! a front end can draw.
//!
//! [`Console::connect`] takes the socket the engine hands out
//! (`engine::Engine::open_display`, or the host agent's `display`), registers a listener
//! for the VM's first console, and from then on QEMU's messages land in a shared
//! [`Screen`]: the picture ([`frame::Frame`], RGBA), the part changed since the front
//! end last looked, the pointer's shape and place. The listener runs on its own thread
//! (QEMU's display speaks D-Bus through vmcraft's fork of `qemu-display`, with USB
//! redirection off), so the front end only reads the screen and is told when to
//! repaint.
//!
//! Only 2D frames are used: QEMU copies pixels into each message. Its shared-memory
//! frames (`ScanoutMap`) are never asked for: a file QEMU could shrink under the
//! mapping would crash the viewer, and the console treats QEMU as hostile. GPU buffers
//! (DMA-BUF) would need `unsafe` to import, so QEMU runs without GL and never sends
//! them; any that arrive are closed. Every message is checked ([`frame`]); one that
//! fails is counted in [`Screen::refused`] and otherwise ignored.
//!
//! The console is also the display's clipboard peer (`org.qemu.Display1.Clipboard`),
//! which QEMU links to its vdagent and so to spice-vdagent in the guest. Text only:
//! QEMU's clipboard carries no other kind. What the guest copies is fetched (at most
//! [`MAX_CLIPBOARD`] bytes) into [`Screen::guest_clipboard`]; text the front end offers
//! ([`Console::offer_clipboard`]) is announced to the guest, which asks for it when it
//! pastes.
//!
//! Where QEMU has no D-Bus display, [`Console::connect_vnc`] reads its VNC server
//! instead (on a socket in the VM's private runtime folder), through the `rfb` crate,
//! into the same [`Screen`] and from the same [`Input`]. VNC gives no clipboard here and
//! can't ask the guest to change its size.

pub mod frame;

#[cfg(target_os = "linux")]
mod listener;

#[cfg(target_os = "linux")]
mod vnc;

#[cfg(target_os = "linux")]
pub use listener::Console;

/// The most clipboard text taken from the guest, in bytes; more is refused.
pub const MAX_CLIPBOARD: usize = 4 << 20;

/// The most consoles (heads) of a display the console lists ([`Screen::consoles`]).
pub const MAX_CONSOLES: usize = 16;

/// The largest key number QEMU takes (`Q_KEY_CODE` numbers fit in a byte, extended keys
/// included).
pub const MAX_QNUM: u32 = 0xff;

use frame::{Cursor, Frame, Rect};

/// What a front end draws: the console's state, updated as QEMU's messages arrive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Screen {
    /// The guest's display.
    pub frame: Frame,
    /// Rises with every new surface (a mode change), so a front end knows to replace
    /// its texture rather than patch it.
    pub surface: u64,
    /// The part of `frame` changed since [`Screen::take_changed`] last ran.
    pub changed: Option<Rect>,
    /// Whether the guest shows anything: QEMU disables the console when the guest
    /// turns its display off.
    pub enabled: bool,
    /// The guest's pointer shape, if it set one.
    pub cursor: Option<Cursor>,
    /// Rises with every new pointer shape.
    pub cursor_serial: u64,
    /// Where the guest draws its pointer, and whether it shows it.
    pub pointer: Option<Pointer>,
    /// Messages refused as malformed, and the last reason.
    pub refused: u64,
    pub last_refusal: Option<String>,
    /// Why the console stopped, once it has (QEMU went away, the VM stopped).
    pub closed: Option<String>,
    /// Whether the guest's pointer takes absolute positions (a USB tablet the guest
    /// drives), or only relative motion, which needs the pointer grabbed. Unknown until
    /// QEMU says.
    pub absolute: Option<bool>,
    /// Whether QEMU follows a front end's size (`SetUIInfo`): unknown until asked, and
    /// `false` once QEMU refused (a display device that can't change its size).
    pub resizes: Option<bool>,
    /// Input QEMU refused, and the last reason.
    pub input_errors: u64,
    pub last_input_error: Option<String>,
    /// Whether the console shares the clipboard with QEMU (registered as the display's
    /// clipboard peer): unknown until QEMU answers; `false` when it refused.
    pub clipboard: Option<bool>,
    /// What the guest last copied, as text, and a number that rises with each copy.
    pub guest_clipboard: Option<String>,
    pub guest_clipboard_serial: u64,
    /// Clipboard exchanges that failed (QEMU refused, too much text, no answer), and
    /// the last reason.
    pub clipboard_errors: u64,
    pub last_clipboard_error: Option<String>,
    /// The ids of the display's consoles, one per head ([`Console::connect_to`] takes
    /// one): `[0]` for one display, empty until QEMU says (and over VNC, which shows the
    /// first only).
    pub consoles: Vec<u32>,
}

/// What a front end sends the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// A key, by QEMU's key number (`qnum`: XT set 1 scan codes, with `0xe0`-prefixed
    /// codes as `0x80 | code`), pressed or released.
    Key { qnum: u32, down: bool },
    /// A pointer button pressed or released.
    Button { button: Button, down: bool },
    /// The pointer's place on the guest's screen, in its pixels (absolute pointers).
    Absolute { x: u32, y: u32 },
    /// Pointer motion (relative pointers).
    Relative { dx: i32, dy: i32 },
}

/// The room a front end has for the guest's screen, which QEMU passes to the guest
/// (`SetUIInfo`), so a guest that can (virtio-gpu, spice-vdagent) changes its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    /// In pixels, at most [`frame::MAX_SIDE`] each.
    pub width: u32,
    pub height: u32,
    /// The physical size, in millimetres, for the guest's idea of its DPI.
    pub width_mm: u16,
    pub height_mm: u16,
}

/// A pointer button; the wheel is two buttons QEMU presses and releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
    Side,
    Extra,
}

/// The guest's pointer position (`MouseSet`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pointer {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
}

impl Screen {
    /// The part changed since the last call, and forgets it.
    pub fn take_changed(&mut self) -> Option<Rect> {
        self.changed.take()
    }

    /// Records that `rect` changed.
    fn mark(&mut self, rect: Rect) {
        self.changed = Some(match self.changed {
            Some(changed) => changed.union(rect),
            None => rect,
        });
    }

    /// A new surface: the whole picture changes. A surface the size of the shown one
    /// (virtio-gpu sends one with each change) changes only the rows that differ, and
    /// nothing when it's the same picture again.
    fn replace(&mut self, frame: Frame) {
        if self.enabled
            && frame.width == self.frame.width
            && frame.height == self.frame.height
            && frame.rgba.len() == self.frame.rgba.len()
        {
            let row = usize::try_from(frame.width)
                .unwrap_or(0)
                .saturating_mul(4)
                .max(1);
            let differs = |(old, new): (&[u8], &[u8])| old != new;
            let rows = || self.frame.rgba.chunks(row).zip(frame.rgba.chunks(row));
            let first = rows().position(differs);
            let last = rows().rposition(differs);
            if let (Some(first), Some(last)) = (first, last) {
                let [top, bottom] = [first, last].map(|n| u32::try_from(n).unwrap_or(0));
                self.mark(Rect {
                    x: 0,
                    y: top,
                    width: frame.width,
                    height: bottom.saturating_sub(top).saturating_add(1),
                });
            }
            self.frame = frame;
            return;
        }
        self.surface = self.surface.wrapping_add(1);
        self.changed = Some(Rect {
            x: 0,
            y: 0,
            width: frame.width,
            height: frame.height,
        });
        self.frame = frame;
        self.enabled = true;
    }

    /// Notes a clipboard exchange that failed.
    #[cfg(target_os = "linux")]
    fn clipboard_failed(&mut self, why: String) {
        self.clipboard_errors = self.clipboard_errors.saturating_add(1);
        self.last_clipboard_error = Some(why);
    }

    /// Notes input QEMU refused.
    #[cfg(target_os = "linux")]
    fn input_failed(&mut self, why: String) {
        self.input_errors = self.input_errors.saturating_add(1);
        self.last_input_error = Some(why);
    }

    fn refuse(&mut self, why: &impl std::fmt::Display) {
        self.refused = self.refused.saturating_add(1);
        self.last_refusal = Some(why.to_string());
    }
}

/// Why the console couldn't start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConsoleError {
    #[error("the VM's display didn't answer: {0}")]
    Display(String),
    #[error("the VM's display didn't answer in time")]
    Timeout,
    #[error("the console's thread couldn't start: {0}")]
    Thread(String),
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    fn frame(width: u32, height: u32, fill: u8) -> Frame {
        Frame {
            width,
            height,
            rgba: vec![fill; (width * height * 4) as usize],
        }
    }

    #[test]
    fn a_same_size_surface_marks_only_the_rows_that_differ() {
        let mut screen = Screen::default();
        screen.replace(frame(4, 6, 0));
        assert_eq!(screen.surface, 1);
        assert!(screen.take_changed().is_some());

        // The same picture again (virtio-gpu sends one with each change): nothing.
        screen.replace(frame(4, 6, 0));
        assert_eq!(screen.take_changed(), None);
        assert_eq!(screen.surface, 1, "the texture is patched, not replaced");

        // Rows 2 and 4 change: the band from 2 to 4, the whole width.
        let mut next = frame(4, 6, 0);
        next.rgba[2 * 16 + 5] = 9;
        next.rgba[4 * 16 + 15] = 9;
        screen.replace(next.clone());
        assert_eq!(
            screen.take_changed(),
            Some(Rect {
                x: 0,
                y: 2,
                width: 4,
                height: 3
            })
        );
        assert_eq!(screen.frame, next);
        assert_eq!(screen.surface, 1);

        // Another size is a new surface.
        screen.replace(frame(2, 6, 0));
        assert_eq!(screen.surface, 2);
        assert_eq!(
            screen.take_changed(),
            Some(Rect {
                x: 0,
                y: 0,
                width: 2,
                height: 6
            })
        );

        // A display turned off and on again is a new surface even at the same size.
        screen.enabled = false;
        screen.replace(frame(2, 6, 0));
        assert_eq!(screen.surface, 3);
        assert!(screen.enabled);
    }
}
