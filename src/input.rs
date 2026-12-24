use winit::keyboard::{Key, ModifiersState, NamedKey};
use zestterm_vt::Modes;

fn modifier_code(modifiers: ModifiersState) -> u8 {
    1 + u8::from(modifiers.shift_key())
        + 2 * u8::from(modifiers.alt_key())
        + 4 * u8::from(modifiers.control_key())
}

fn control_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' | 'A'..='Z' => c as u8 & 0x1f,
        ' ' | '@' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '/' | '7' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

pub fn encode_key(
    key: Key<&str>,
    text: Option<&str>,
    modifiers: ModifiersState,
    modes: Modes,
) -> Option<Vec<u8>> {
    let code = modifier_code(modifiers);
    let cursor = |letter: char| {
        Some(if code > 1 {
            format!("\x1b[1;{code}{letter}").into_bytes()
        } else if modes.app_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        })
    };
    let function = |letter: char| {
        Some(if code > 1 {
            format!("\x1b[1;{code}{letter}").into_bytes()
        } else {
            format!("\x1bO{letter}").into_bytes()
        })
    };
    let tilde = |number: u8| {
        Some(if code > 1 {
            format!("\x1b[{number};{code}~").into_bytes()
        } else {
            format!("\x1b[{number}~").into_bytes()
        })
    };
    let plain = |byte: u8| {
        Some(if modifiers.alt_key() {
            vec![0x1b, byte]
        } else {
            vec![byte]
        })
    };

    if let Key::Named(named) = key {
        match named {
            NamedKey::ArrowUp => return cursor('A'),
            NamedKey::ArrowDown => return cursor('B'),
            NamedKey::ArrowRight => return cursor('C'),
            NamedKey::ArrowLeft => return cursor('D'),
            NamedKey::Home => return cursor('H'),
            NamedKey::End => return cursor('F'),
            NamedKey::Insert => return tilde(2),
            NamedKey::Delete => return tilde(3),
            NamedKey::PageUp => return tilde(5),
            NamedKey::PageDown => return tilde(6),
            NamedKey::F1 => return function('P'),
            NamedKey::F2 => return function('Q'),
            NamedKey::F3 => return function('R'),
            NamedKey::F4 => return function('S'),
            NamedKey::F5 => return tilde(15),
            NamedKey::F6 => return tilde(17),
            NamedKey::F7 => return tilde(18),
            NamedKey::F8 => return tilde(19),
            NamedKey::F9 => return tilde(20),
            NamedKey::F10 => return tilde(21),
            NamedKey::F11 => return tilde(23),
            NamedKey::F12 => return tilde(24),
            NamedKey::Enter => return plain(b'\r'),
            NamedKey::Escape => return plain(0x1b),
            NamedKey::Tab if modifiers.shift_key() => return Some(b"\x1b[Z".to_vec()),
            NamedKey::Tab => return plain(b'\t'),
            NamedKey::Backspace if modifiers.control_key() => return plain(0x08),
            NamedKey::Backspace => return plain(0x7f),
            _ => {}
        }
    }

    if modifiers.control_key()
        && let Key::Character(c) = key
        && let Some(byte) = c.chars().next().and_then(control_byte)
    {
        return plain(byte);
    }
    let text = text.or(match key {
        Key::Character(c) => Some(c),
        _ => None,
    })?;
    if text.is_empty() || modifiers.meta_key() {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() + 1);
    if modifiers.alt_key() {
        bytes.push(0x1b);
    }
    bytes.extend_from_slice(text.as_bytes());
    Some(bytes)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Move,
}

pub fn encode_mouse(
    button: u8,
    action: MouseAction,
    col: usize,
    row: usize,
    modifiers: ModifiersState,
    sgr: bool,
) -> Option<Vec<u8>> {
    let mut code = button;
    if action == MouseAction::Move {
        code += 32;
    }
    code += 4 * u8::from(modifiers.shift_key())
        + 8 * u8::from(modifiers.alt_key())
        + 16 * u8::from(modifiers.control_key());
    if sgr {
        let end = if action == MouseAction::Release {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{};{}{end}", col + 1, row + 1).into_bytes());
    }
    if action == MouseAction::Release {
        code = code & !3 | 3;
    }
    let coordinate = |value: usize| u8::try_from(value + 33).ok();
    Some(vec![
        0x1b,
        b'[',
        b'M',
        code + 32,
        coordinate(col)?,
        coordinate(row)?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key<&str>, text: Option<&str>, modifiers: ModifiersState) -> Vec<u8> {
        encode_key(key, text, modifiers, Modes::default()).unwrap_or_default()
    }

    #[test]
    fn plain_text_passes_through() {
        let none = ModifiersState::empty();
        assert_eq!(key(Key::Character("é"), Some("é"), none), "é".as_bytes());
        assert_eq!(key(Key::Character(" "), Some(" "), none), b" ");
        assert_eq!(key(Key::Named(NamedKey::Enter), Some("\r"), none), b"\r");
        assert_eq!(key(Key::Named(NamedKey::Backspace), None, none), b"\x7f");
        assert!(key(Key::Named(NamedKey::Shift), None, none).is_empty());
    }

    #[test]
    fn control_and_alt_combinations() {
        let ctrl = ModifiersState::CONTROL;
        let alt = ModifiersState::ALT;
        assert_eq!(key(Key::Character("c"), Some("c"), ctrl), [3]);
        assert_eq!(key(Key::Character(" "), Some(" "), ctrl), [0]);
        assert_eq!(key(Key::Character("b"), Some("b"), alt), b"\x1bb");
        assert_eq!(key(Key::Character("c"), Some("c"), ctrl | alt), [0x1b, 3]);
    }

    #[test]
    fn cursor_keys_follow_the_mode() {
        let none = ModifiersState::empty();
        let up = Key::Named(NamedKey::ArrowUp);
        let app = Modes {
            app_cursor: true,
            ..Modes::default()
        };
        assert_eq!(key(up.clone(), None, none), b"\x1b[A");
        assert_eq!(encode_key(up.clone(), None, none, app).unwrap(), b"\x1bOA");
        let ctrl = ModifiersState::CONTROL;
        assert_eq!(encode_key(up, None, ctrl, app).unwrap(), b"\x1b[1;5A");
        assert_eq!(key(Key::Named(NamedKey::Delete), None, none), b"\x1b[3~");
    }

    #[test]
    fn mouse_reports() {
        let none = ModifiersState::empty();
        let report = |button, action, sgr| encode_mouse(button, action, 4, 9, none, sgr).unwrap();
        assert_eq!(report(0, MouseAction::Press, true), b"\x1b[<0;5;10M");
        assert_eq!(report(0, MouseAction::Release, true), b"\x1b[<0;5;10m");
        assert_eq!(report(0, MouseAction::Move, true), b"\x1b[<32;5;10M");
        assert_eq!(report(2, MouseAction::Release, false), b"\x1b[M#%*");
        assert!(encode_mouse(0, MouseAction::Press, 500, 0, none, false).is_none());
    }
}
