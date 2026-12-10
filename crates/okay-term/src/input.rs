//! Keyboard → PTY byte sequences (xterm conventions) and mouse reporting.

use alacritty_terminal::term::TermMode;
use winit::{
    event::KeyEvent,
    keyboard::{Key, ModifiersState, NamedKey},
};

fn modifier_param(mods: ModifiersState) -> u8 {
    1 + mods.shift_key() as u8 + 2 * mods.alt_key() as u8 + 4 * mods.control_key() as u8
}

/// `CSI 1;m X` / `SS3 X` style keys (arrows, Home/End, F1–F4).
fn letter_key(letter: char, mods: ModifiersState, app_cursor: bool) -> Vec<u8> {
    let m = modifier_param(mods);
    if m > 1 {
        format!("\x1b[1;{m}{letter}").into_bytes()
    } else if app_cursor {
        format!("\x1bO{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    }
}

/// `CSI n ~` style keys (Insert, Delete, PageUp/Down, F5–F12).
fn tilde_key(n: u8, mods: ModifiersState) -> Vec<u8> {
    let m = modifier_param(mods);
    if m > 1 {
        format!("\x1b[{n};{m}~").into_bytes()
    } else {
        format!("\x1b[{n}~").into_bytes()
    }
}

fn ctrl_byte(c: char) -> Option<u8> {
    let c = c.to_ascii_lowercase();
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        '@' | ' ' | '2' => Some(0),
        '[' | '3' => Some(27),
        '\\' | '4' => Some(28),
        ']' | '5' => Some(29),
        '^' | '6' => Some(30),
        '_' | '-' | '7' => Some(31),
        '?' | '8' => Some(127),
        _ => None,
    }
}

/// Bytes to send for a key press, or `None` if the key produces nothing.
pub fn key_to_bytes(event: &KeyEvent, mods: ModifiersState, mode: TermMode) -> Option<Vec<u8>> {
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let alt = mods.alt_key();
    let with_alt = |mut v: Vec<u8>| {
        if alt {
            v.insert(0, 0x1b);
        }
        v
    };
    match &event.logical_key {
        Key::Named(named) => {
            let bytes = match named {
                NamedKey::Enter => with_alt(b"\r".to_vec()),
                NamedKey::Backspace => {
                    if mods.control_key() {
                        with_alt(vec![0x08])
                    } else {
                        with_alt(vec![0x7f])
                    }
                }
                NamedKey::Tab => {
                    if mods.shift_key() {
                        b"\x1b[Z".to_vec()
                    } else {
                        with_alt(b"\t".to_vec())
                    }
                }
                NamedKey::Escape => with_alt(vec![0x1b]),
                NamedKey::Space => {
                    if mods.control_key() {
                        with_alt(vec![0])
                    } else {
                        with_alt(b" ".to_vec())
                    }
                }
                NamedKey::ArrowUp => letter_key('A', mods, app_cursor),
                NamedKey::ArrowDown => letter_key('B', mods, app_cursor),
                NamedKey::ArrowRight => letter_key('C', mods, app_cursor),
                NamedKey::ArrowLeft => letter_key('D', mods, app_cursor),
                NamedKey::Home => letter_key('H', mods, app_cursor),
                NamedKey::End => letter_key('F', mods, app_cursor),
                NamedKey::Insert => tilde_key(2, mods),
                NamedKey::Delete => tilde_key(3, mods),
                NamedKey::PageUp => tilde_key(5, mods),
                NamedKey::PageDown => tilde_key(6, mods),
                NamedKey::F1 => letter_key('P', mods, true),
                NamedKey::F2 => letter_key('Q', mods, true),
                NamedKey::F3 => letter_key('R', mods, true),
                NamedKey::F4 => letter_key('S', mods, true),
                NamedKey::F5 => tilde_key(15, mods),
                NamedKey::F6 => tilde_key(17, mods),
                NamedKey::F7 => tilde_key(18, mods),
                NamedKey::F8 => tilde_key(19, mods),
                NamedKey::F9 => tilde_key(20, mods),
                NamedKey::F10 => tilde_key(21, mods),
                NamedKey::F11 => tilde_key(23, mods),
                NamedKey::F12 => tilde_key(24, mods),
                _ => return event.text.as_ref().map(|t| with_alt(t.as_bytes().to_vec())),
            };
            Some(bytes)
        }
        Key::Character(s) => {
            if mods.control_key() {
                let c = s.chars().next()?;
                return ctrl_byte(c).map(|b| with_alt(vec![b]));
            }
            let text = event.text.as_ref().map(|t| t.to_string()).unwrap_or_else(|| s.to_string());
            Some(with_alt(text.into_bytes()))
        }
        _ => event.text.as_ref().map(|t| with_alt(t.as_bytes().to_vec())),
    }
}

/// xterm mouse report. `button`: 0 left, 1 middle, 2 right, 3 release (legacy),
/// 64/65 wheel up/down; `motion` adds 32.
pub fn mouse_report(button: u8, col: usize, line: usize, pressed: bool, motion: bool, mods: ModifiersState, sgr: bool) -> Vec<u8> {
    let mut b = button;
    if motion {
        b += 32;
    }
    if mods.shift_key() {
        b += 4;
    }
    if mods.alt_key() {
        b += 8;
    }
    if mods.control_key() {
        b += 16;
    }
    if sgr {
        format!("\x1b[<{b};{};{}{}", col + 1, line + 1, if pressed { 'M' } else { 'm' }).into_bytes()
    } else {
        let b = if pressed { b } else { 3 + (b & !3) };
        let enc = |v: usize| (32 + v + 1).min(255) as u8;
        vec![0x1b, b'[', b'M', 32 + b, enc(col), enc(line)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_codes() {
        assert_eq!(ctrl_byte('c'), Some(3));
        assert_eq!(ctrl_byte('C'), Some(3));
        assert_eq!(ctrl_byte('['), Some(27));
        assert_eq!(letter_key('A', ModifiersState::empty(), false), b"\x1b[A");
        assert_eq!(letter_key('A', ModifiersState::empty(), true), b"\x1bOA");
        assert_eq!(letter_key('C', ModifiersState::CONTROL, false), b"\x1b[1;5C");
        assert_eq!(tilde_key(3, ModifiersState::SHIFT), b"\x1b[3;2~");
        assert_eq!(mouse_report(0, 4, 2, true, false, ModifiersState::empty(), true), b"\x1b[<0;5;3M");
    }
}
