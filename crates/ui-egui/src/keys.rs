//! Keys for the guest: an egui key, by where it sits on the keyboard, as QEMU's key
//! number (`qnum`: the PC's XT set 1 scan code, with the `0xe0`-prefixed codes as
//! `0x80 | code`).
//!
//! The console sends physical keys, so the guest applies its own keyboard layout, as it
//! would with a keyboard plugged into it. The numbers come from the IBM PC/AT scan
//! code set 1, a public hardware interface.

use egui::Key;

/// QEMU's key number for the key at `key`'s place, if the guest has one.
pub fn qnum(key: Key) -> Option<u32> {
    Some(match key {
        Key::Escape => 0x01,
        Key::Num1 => 0x02,
        Key::Num2 => 0x03,
        Key::Num3 => 0x04,
        Key::Num4 => 0x05,
        Key::Num5 => 0x06,
        Key::Num6 => 0x07,
        Key::Num7 => 0x08,
        Key::Num8 => 0x09,
        Key::Num9 => 0x0a,
        Key::Num0 => 0x0b,
        Key::Minus => 0x0c,
        Key::Equals => 0x0d,
        Key::Backspace => 0x0e,
        Key::Tab => 0x0f,
        Key::Q => 0x10,
        Key::W => 0x11,
        Key::E => 0x12,
        Key::R => 0x13,
        Key::T => 0x14,
        Key::Y => 0x15,
        Key::U => 0x16,
        Key::I => 0x17,
        Key::O => 0x18,
        Key::P => 0x19,
        Key::OpenBracket => 0x1a,
        Key::CloseBracket => 0x1b,
        Key::Enter => 0x1c,
        Key::ControlLeft => 0x1d,
        Key::A => 0x1e,
        Key::S => 0x1f,
        Key::D => 0x20,
        Key::F => 0x21,
        Key::G => 0x22,
        Key::H => 0x23,
        Key::J => 0x24,
        Key::K => 0x25,
        Key::L => 0x26,
        Key::Semicolon => 0x27,
        Key::Quote => 0x28,
        Key::Backtick => 0x29,
        Key::ShiftLeft => 0x2a,
        Key::Backslash => 0x2b,
        Key::Z => 0x2c,
        Key::X => 0x2d,
        Key::C => 0x2e,
        Key::V => 0x2f,
        Key::B => 0x30,
        Key::N => 0x31,
        Key::M => 0x32,
        Key::Comma => 0x33,
        Key::Period => 0x34,
        Key::Slash => 0x35,
        Key::ShiftRight => 0x36,
        Key::NumpadMultiply => 0x37,
        Key::AltLeft => 0x38,
        Key::Space => 0x39,
        Key::CapsLock => 0x3a,
        Key::F1 => 0x3b,
        Key::F2 => 0x3c,
        Key::F3 => 0x3d,
        Key::F4 => 0x3e,
        Key::F5 => 0x3f,
        Key::F6 => 0x40,
        Key::F7 => 0x41,
        Key::F8 => 0x42,
        Key::F9 => 0x43,
        Key::F10 => 0x44,
        Key::NumLock => 0x45,
        Key::ScrollLock => 0x46,
        Key::Numpad7 => 0x47,
        Key::Numpad8 => 0x48,
        Key::Numpad9 => 0x49,
        Key::NumpadSubtract => 0x4a,
        Key::Numpad4 => 0x4b,
        Key::Numpad5 => 0x4c,
        Key::Numpad6 => 0x4d,
        Key::NumpadAdd => 0x4e,
        Key::Numpad1 => 0x4f,
        Key::Numpad2 => 0x50,
        Key::Numpad3 => 0x51,
        Key::Numpad0 => 0x52,
        Key::NumpadDecimal => 0x53,
        Key::IntlBackslash => 0x56,
        Key::F11 => 0x57,
        Key::F12 => 0x58,
        Key::NumpadEqual => 0x59,
        Key::F13 => 0x64,
        Key::F14 => 0x65,
        Key::F15 => 0x66,
        Key::F16 => 0x67,
        Key::F17 => 0x68,
        Key::F18 => 0x69,
        Key::F19 => 0x6a,
        Key::F20 => 0x6b,
        Key::F21 => 0x6c,
        Key::F22 => 0x6d,
        Key::F23 => 0x6e,
        Key::F24 => 0x76,
        Key::NumpadComma => 0x7e,
        // Extended keys: 0xe0, then the code.
        Key::MediaTrackPrevious => 0x90,
        Key::MediaTrackNext => 0x99,
        Key::NumpadEnter => 0x9c,
        Key::ControlRight => 0x9d,
        Key::AudioVolumeMute => 0xa0,
        Key::MediaPlayPause => 0xa2,
        Key::MediaStop => 0xa4,
        Key::AudioVolumeDown => 0xae,
        Key::AudioVolumeUp => 0xb0,
        Key::BrowserHome => 0xb2,
        Key::NumpadDivide => 0xb5,
        Key::PrintScreen => 0xb7,
        Key::AltRight => 0xb8,
        Key::Pause => 0xc6,
        Key::Home => 0xc7,
        Key::ArrowUp => 0xc8,
        Key::PageUp => 0xc9,
        Key::ArrowLeft => 0xcb,
        Key::ArrowRight => 0xcd,
        Key::End => 0xcf,
        Key::ArrowDown => 0xd0,
        Key::PageDown => 0xd1,
        Key::Insert => 0xd2,
        Key::Delete => 0xd3,
        Key::SuperLeft => 0xdb,
        Key::SuperRight => 0xdc,
        Key::Menu => 0xdd,
        Key::Power => 0xde,
        Key::Sleep => 0xdf,
        Key::BrowserSearch => 0xe5,
        Key::BrowserFavorites => 0xe6,
        Key::BrowserRefresh => 0xe7,
        Key::BrowserStop => 0xe8,
        Key::BrowserForward => 0xe9,
        Key::BrowserBack => 0xea,
        Key::LaunchApp1 => 0xeb,
        Key::LaunchMail => 0xec,
        Key::LaunchApp2 => 0xa1,
        _ => return None,
    })
}

/// Whether `key` is a Ctrl key.
pub fn is_ctrl(key: Key) -> bool {
    matches!(key, Key::ControlLeft | Key::ControlRight)
}

/// Whether `key` is an Alt key.
pub fn is_alt(key: Key) -> bool {
    matches!(key, Key::AltLeft | Key::AltRight)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn every_key_has_its_own_number() {
        let mut seen: HashMap<u32, Key> = HashMap::new();
        for key in Key::ALL {
            if let Some(number) = qnum(*key) {
                assert!((1..=0xff).contains(&number), "{key:?}");
                if let Some(other) = seen.insert(number, *key) {
                    panic!("{key:?} and {other:?} share {number:#x}");
                }
            }
        }
        // A PC keyboard's 104 keys at least.
        assert!(seen.len() >= 104, "{}", seen.len());
    }

    #[test]
    fn known_keys_land_where_a_pc_keyboard_has_them() {
        assert_eq!(qnum(Key::A), Some(0x1e));
        assert_eq!(qnum(Key::Enter), Some(0x1c));
        assert_eq!(qnum(Key::NumpadEnter), Some(0x9c));
        assert_eq!(qnum(Key::ArrowRight), Some(0xcd));
        assert_eq!(qnum(Key::Delete), Some(0xd3));
        assert_eq!(qnum(Key::Copy), None, "no PC key");
    }
}
