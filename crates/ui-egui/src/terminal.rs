//! A text terminal for a VM's serial port: what the guest writes, read by a VT parser
//! (`vt100`, MIT) into a screen of cells, and the bytes a terminal sends for each key.
//!
//! The serial port is the guest's, so every byte from it is hostile. The parser keeps a
//! bounded screen and scrollback; it is run behind `catch_unwind`, so a sequence that
//! trips one of its internal checks resets the terminal instead of taking the window
//! down. Its output is never echoed back to the guest.

use std::num::NonZeroU16;
use std::panic::{AssertUnwindSafe, catch_unwind};

use egui::{Color32, Key, Modifiers};

/// Lines kept above the screen.
pub const SCROLLBACK: usize = 2_000;
/// The terminal's smallest size: what guests assume for a serial line.
pub const MIN_SIZE: (u16, u16) = (24, 80);
/// Its largest.
pub const MAX_SIZE: (u16, u16) = (200, 500);

/// The terminal's screen and the parser filling it.
pub struct Terminal {
    parser: vt100::Parser,
    /// Times the parser failed and was reset.
    resets: u64,
}

impl std::fmt::Debug for Terminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terminal")
            .field("size", &self.size())
            .field("resets", &self.resets)
            .finish_non_exhaustive()
    }
}

fn nonzero(n: u16, fallback: u16) -> NonZeroU16 {
    NonZeroU16::new(n)
        .or(NonZeroU16::new(fallback))
        .unwrap_or(NonZeroU16::MIN)
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new(MIN_SIZE.0, MIN_SIZE.1)
    }
}

impl Terminal {
    /// A blank terminal of `rows` × `cols`, within [`MIN_SIZE`] and [`MAX_SIZE`].
    pub fn new(rows: u16, cols: u16) -> Self {
        let (rows, cols) = clamp_size(rows, cols);
        Self {
            parser: vt100::Parser::new(nonzero(rows, 24), nonzero(cols, 80), SCROLLBACK),
            resets: 0,
        }
    }

    /// Reads what the guest wrote.
    pub fn feed(&mut self, bytes: &[u8]) {
        let parser = &mut self.parser;
        if catch_unwind(AssertUnwindSafe(|| parser.process(bytes))).is_err() {
            let (rows, cols) = self.size();
            self.parser = vt100::Parser::new(nonzero(rows, 24), nonzero(cols, 80), SCROLLBACK);
            self.resets = self.resets.saturating_add(1);
        }
    }

    /// Times the parser failed on the guest's output and the terminal was reset.
    pub fn resets(&self) -> u64 {
        self.resets
    }

    /// The size, as (rows, columns).
    pub fn size(&self) -> (u16, u16) {
        let (rows, cols) = self.parser.screen().size();
        (rows.get(), cols.get())
    }

    /// Changes the size, within [`MIN_SIZE`] and [`MAX_SIZE`].
    pub fn resize(&mut self, rows: u16, cols: u16) {
        let (rows, cols) = clamp_size(rows, cols);
        if (rows, cols) != self.size() {
            let parser = &mut self.parser;
            let resized = catch_unwind(AssertUnwindSafe(|| {
                parser.set_size(nonzero(rows, 24), nonzero(cols, 80));
            }));
            if resized.is_err() {
                self.parser = vt100::Parser::new(nonzero(rows, 24), nonzero(cols, 80), SCROLLBACK);
                self.resets = self.resets.saturating_add(1);
            }
        }
    }

    /// Shows the screen `lines` up into the scrollback (0: the live screen).
    pub fn scroll_to(&mut self, lines: usize) {
        self.parser.screen_mut().set_scrollback(lines);
    }

    /// How far up the scrollback the screen shows.
    pub fn scrolled(&self) -> usize {
        self.parser.screen().scrollback()
    }

    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    /// The screen's text, row by row.
    pub fn text(&self) -> String {
        self.parser.screen().contents()
    }
}

fn clamp_size(rows: u16, cols: u16) -> (u16, u16) {
    (
        rows.clamp(MIN_SIZE.0, MAX_SIZE.0),
        cols.clamp(MIN_SIZE.1, MAX_SIZE.1),
    )
}

/// What a terminal sends for `key` pressed with `modifiers`; `None` for keys that send
/// nothing, or whose text comes as a text event. `application_cursor` is the guest's
/// cursor-key mode (DECCKM).
pub fn key_bytes(key: Key, modifiers: Modifiers, application_cursor: bool) -> Option<Vec<u8>> {
    if modifiers.ctrl
        && !modifiers.alt
        && let Some(byte) = control_byte(key)
    {
        return Some(vec![byte]);
    }
    let cursor = |final_byte: u8| {
        if application_cursor {
            vec![0x1b, b'O', final_byte]
        } else {
            vec![0x1b, b'[', final_byte]
        }
    };
    let tilde = |code: &str| format!("\x1b[{code}~").into_bytes();
    Some(match key {
        Key::Enter | Key::NumpadEnter => vec![b'\r'],
        Key::Backspace => vec![0x7f],
        Key::Tab if modifiers.shift => b"\x1b[Z".to_vec(),
        Key::Tab => vec![b'\t'],
        Key::Escape => vec![0x1b],
        Key::ArrowUp => cursor(b'A'),
        Key::ArrowDown => cursor(b'B'),
        Key::ArrowRight => cursor(b'C'),
        Key::ArrowLeft => cursor(b'D'),
        Key::Home => cursor(b'H'),
        Key::End => cursor(b'F'),
        Key::Insert => tilde("2"),
        Key::Delete => tilde("3"),
        Key::PageUp => tilde("5"),
        Key::PageDown => tilde("6"),
        Key::F1 => b"\x1bOP".to_vec(),
        Key::F2 => b"\x1bOQ".to_vec(),
        Key::F3 => b"\x1bOR".to_vec(),
        Key::F4 => b"\x1bOS".to_vec(),
        Key::F5 => tilde("15"),
        Key::F6 => tilde("17"),
        Key::F7 => tilde("18"),
        Key::F8 => tilde("19"),
        Key::F9 => tilde("20"),
        Key::F10 => tilde("21"),
        Key::F11 => tilde("23"),
        Key::F12 => tilde("24"),
        _ => return None,
    })
}

/// The control character Ctrl+`key` types (Ctrl+A is 1, Ctrl+[ is Escape).
fn control_byte(key: Key) -> Option<u8> {
    let name = key.name();
    let letter = name
        .bytes()
        .next()
        .filter(|byte| name.len() == 1 && byte.is_ascii_uppercase());
    if let Some(letter) = letter {
        return Some(letter - b'A' + 1);
    }
    Some(match key {
        Key::Space | Key::Num2 => 0,
        Key::OpenBracket => 0x1b,
        Key::Backslash => 0x1c,
        Key::CloseBracket => 0x1d,
        Key::Num6 => 0x1e,
        Key::Minus | Key::Slash => 0x1f,
        _ => return None,
    })
}

/// Pasted text as the guest reads it: line ends as Enter, inside bracketed-paste
/// markers when the guest asked for them, with any marker in the text itself removed so
/// a paste can't end its own bracket.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text
        .replace("\x1b[200~", "")
        .replace("\x1b[201~", "")
        .replace("\r\n", "\r")
        .replace('\n', "\r");
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

/// The 16 standard colours (xterm's), then the 6 × 6 × 6 cube and the grey ramp.
pub fn color(color: vt100::Color, default: Color32) -> Color32 {
    const BASIC: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 0, 0),
        (0, 205, 0),
        (205, 205, 0),
        (0, 0, 238),
        (205, 0, 205),
        (0, 205, 205),
        (229, 229, 229),
        (127, 127, 127),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (92, 92, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    match color {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(index) => match index {
            0..=15 => {
                let (r, g, b) = BASIC
                    .get(usize::from(index))
                    .copied()
                    .unwrap_or((255, 255, 255));
                Color32::from_rgb(r, g, b)
            }
            16..=231 => {
                let n = index - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Color32::from_rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
            }
            _ => {
                let grey = 8 + (index - 232) * 10;
                Color32::from_rgb(grey, grey, grey)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_sequences_land_on_the_screen() {
        let mut terminal = Terminal::default();
        terminal.feed(b"Debian GNU/Linux 12 vm ttyS0\r\n\r\nvm login: ");
        assert!(terminal.text().contains("vm login: "));
        terminal.feed(b"\x1b[2J\x1b[H\x1b[31mred\x1b[0m");
        let cell = terminal.screen().cell(0, 0).unwrap();
        assert_eq!(cell.contents(), "r");
        assert_eq!(cell.fgcolor(), vt100::Color::Idx(1));
        assert_eq!(terminal.size(), (24, 80));
    }

    #[test]
    fn hostile_output_never_takes_the_window_down() {
        // Escape-heavy noise from a fixed generator.
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut terminal = Terminal::new(30, 100);
        let pieces: [&[u8]; 8] = [
            b"\x1b[",
            b"\x1b]",
            b"\x1bP",
            b";",
            b"999999999",
            b"\x07",
            "\u{1F600}\u{0301}".as_bytes(),
            b"\r\n",
        ];
        for _ in 0..200_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let pick = usize::try_from(state % 12).unwrap();
            match pieces.get(pick) {
                Some(piece) => terminal.feed(piece),
                None => terminal.feed(&state.to_le_bytes()),
            }
            if state.is_multiple_of(5_000) {
                terminal.resize((state % 300) as u16, (state % 700) as u16);
            }
        }
        let (rows, cols) = terminal.size();
        assert!((MIN_SIZE.0..=MAX_SIZE.0).contains(&rows));
        assert!((MIN_SIZE.1..=MAX_SIZE.1).contains(&cols));
        assert!(terminal.screen().scrollback() <= SCROLLBACK);
    }

    #[test]
    fn sizes_stay_within_bounds() {
        let mut terminal = Terminal::new(0, 0);
        assert_eq!(terminal.size(), MIN_SIZE);
        terminal.resize(u16::MAX, u16::MAX);
        assert_eq!(terminal.size(), MAX_SIZE);
    }

    #[test]
    fn keys_send_what_a_terminal_sends() {
        let none = Modifiers::NONE;
        let ctrl = Modifiers::CTRL;
        assert_eq!(key_bytes(Key::Enter, none, false), Some(b"\r".to_vec()));
        assert_eq!(key_bytes(Key::Backspace, none, false), Some(vec![0x7f]));
        assert_eq!(
            key_bytes(Key::ArrowUp, none, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_bytes(Key::ArrowUp, none, true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            key_bytes(Key::Delete, none, false),
            Some(b"\x1b[3~".to_vec())
        );
        assert_eq!(key_bytes(Key::F5, none, false), Some(b"\x1b[15~".to_vec()));
        assert_eq!(key_bytes(Key::C, ctrl, false), Some(vec![3]));
        assert_eq!(key_bytes(Key::W, ctrl, false), Some(vec![0x17]));
        assert_eq!(key_bytes(Key::OpenBracket, ctrl, false), Some(vec![0x1b]));
        assert_eq!(key_bytes(Key::A, none, false), None, "text comes as text");
    }

    #[test]
    fn pastes_end_lines_with_enter_and_keep_their_bracket() {
        assert_eq!(paste_bytes("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(
            paste_bytes("x\x1b[201~; rm -rf /", true),
            b"\x1b[200~x; rm -rf /\x1b[201~"
        );
    }

    #[test]
    fn colours_cover_the_256_and_rgb() {
        let default = Color32::from_rgb(1, 2, 3);
        assert_eq!(color(vt100::Color::Default, default), default);
        assert_eq!(
            color(vt100::Color::Idx(9), default),
            Color32::from_rgb(255, 0, 0)
        );
        assert_eq!(
            color(vt100::Color::Idx(16), default),
            Color32::from_rgb(0, 0, 0)
        );
        assert_eq!(
            color(vt100::Color::Idx(231), default),
            Color32::from_rgb(255, 255, 255)
        );
        assert_eq!(
            color(vt100::Color::Idx(255), default),
            Color32::from_rgb(238, 238, 238)
        );
    }
}
