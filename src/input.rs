use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    Press = 1,
    Repeat = 2,
    Release = 3,
}

pub struct KeyInput<'a> {
    pub key: Key<&'a str>,
    pub plain: Option<char>,
    pub layout: Option<char>,
    pub text: Option<&'a str>,
    pub modifiers: ModifiersState,
    pub action: KeyAction,
    pub right: bool,
}

const DISAMBIGUATE: u8 = 1;
const EVENTS: u8 = 2;
const ALTERNATES: u8 = 4;
const ALL_KEYS: u8 = 8;
const TEXT: u8 = 16;

pub fn encode(input: &KeyInput, modes: Modes, flags: u8) -> Option<Vec<u8>> {
    if input.action == KeyAction::Release && flags & EVENTS == 0 {
        return None;
    }
    if flags & (DISAMBIGUATE | ALL_KEYS) == 0 {
        return if input.action == KeyAction::Release {
            None
        } else {
            encode_legacy(input.key.clone(), input.text, input.modifiers, modes)
        };
    }
    encode_protocol(input, flags)
}

fn function_code(key: NamedKey, right: bool) -> Option<(u32, char)> {
    let side = |left: u32| (if right { left + 6 } else { left }, 'u');
    Some(match key {
        NamedKey::Escape => (27, 'u'),
        NamedKey::Enter => (13, 'u'),
        NamedKey::Tab => (9, 'u'),
        NamedKey::Backspace => (127, 'u'),
        NamedKey::Insert => (2, '~'),
        NamedKey::Delete => (3, '~'),
        NamedKey::PageUp => (5, '~'),
        NamedKey::PageDown => (6, '~'),
        NamedKey::ArrowUp => (1, 'A'),
        NamedKey::ArrowDown => (1, 'B'),
        NamedKey::ArrowRight => (1, 'C'),
        NamedKey::ArrowLeft => (1, 'D'),
        NamedKey::Home => (1, 'H'),
        NamedKey::End => (1, 'F'),
        NamedKey::F1 => (1, 'P'),
        NamedKey::F2 => (1, 'Q'),
        NamedKey::F3 => (13, '~'),
        NamedKey::F4 => (1, 'S'),
        NamedKey::F5 => (15, '~'),
        NamedKey::F6 => (17, '~'),
        NamedKey::F7 => (18, '~'),
        NamedKey::F8 => (19, '~'),
        NamedKey::F9 => (20, '~'),
        NamedKey::F10 => (21, '~'),
        NamedKey::F11 => (23, '~'),
        NamedKey::F12 => (24, '~'),
        NamedKey::F13 => (57376, 'u'),
        NamedKey::F14 => (57377, 'u'),
        NamedKey::F15 => (57378, 'u'),
        NamedKey::F16 => (57379, 'u'),
        NamedKey::F17 => (57380, 'u'),
        NamedKey::F18 => (57381, 'u'),
        NamedKey::F19 => (57382, 'u'),
        NamedKey::F20 => (57383, 'u'),
        NamedKey::F21 => (57384, 'u'),
        NamedKey::F22 => (57385, 'u'),
        NamedKey::F23 => (57386, 'u'),
        NamedKey::F24 => (57387, 'u'),
        NamedKey::ScrollLock => (57359, 'u'),
        NamedKey::PrintScreen => (57361, 'u'),
        NamedKey::Pause => (57362, 'u'),
        NamedKey::ContextMenu => (57363, 'u'),
        NamedKey::CapsLock => (57358, 'u'),
        NamedKey::NumLock => (57360, 'u'),
        NamedKey::Shift => side(57441),
        NamedKey::Control => side(57442),
        NamedKey::Alt => side(57443),
        NamedKey::Meta => side(57444),
        NamedKey::AltGraph => (57453, 'u'),
        _ => return None,
    })
}

fn encode_protocol(input: &KeyInput, flags: u8) -> Option<Vec<u8>> {
    let all = flags & ALL_KEYS != 0;
    let modifiers = input.modifiers;
    let bits = u8::from(modifiers.shift_key())
        + 2 * u8::from(modifiers.alt_key())
        + 4 * u8::from(modifiers.control_key())
        + 8 * u8::from(modifiers.meta_key());
    let release = input.action == KeyAction::Release;
    let mut text = "";
    let (mut code, last) = match input.key {
        Key::Named(named) => {
            let (number, last) = function_code(named, input.right)?;
            if (is_modifier(named) || matches!(named, NamedKey::CapsLock | NamedKey::NumLock))
                && !all
            {
                return None;
            }
            if !all && last == 'u' && matches!(number, 9 | 13 | 127) {
                if release {
                    return None;
                }
                if bits == 0 {
                    return Some(vec![number as u8]);
                }
            }
            (number.to_string(), last)
        }
        Key::Character(typed) => {
            let produced = input.text.unwrap_or(typed);
            if !all && bits & !1 == 0 {
                return (!release).then(|| produced.as_bytes().to_vec());
            }
            let typed_char = typed.chars().next()?;
            let plain = input.plain.unwrap_or(typed_char);
            let plain = plain.to_lowercase().next().unwrap_or(plain);
            let mut code = u32::from(plain).to_string();
            if flags & ALTERNATES != 0 {
                let shifted = Some(typed_char).filter(|c| bits & 1 != 0 && *c != plain);
                let base = input.layout.filter(|c| *c != plain);
                if let Some(shifted) = shifted {
                    code.push_str(&format!(":{}", u32::from(shifted)));
                } else if base.is_some() {
                    code.push(':');
                }
                if let Some(base) = base {
                    code.push_str(&format!(":{}", u32::from(base)));
                }
            }
            if flags & TEXT != 0 && all && !release && bits & !1 == 0 {
                text = produced;
            }
            (code, 'u')
        }
        _ => {
            let text = input.text.filter(|_| !release)?;
            return Some(text.as_bytes().to_vec());
        }
    };
    let event = if flags & EVENTS != 0 {
        input.action as u8
    } else {
        1
    };
    let mut fields = String::new();
    if bits != 0 || event != 1 {
        fields.push_str(&format!(";{}", 1 + bits));
        if event != 1 {
            fields.push_str(&format!(":{event}"));
        }
    }
    let points: Vec<String> = text
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| u32::from(c).to_string())
        .collect();
    if !points.is_empty() {
        if fields.is_empty() {
            fields.push(';');
        }
        fields.push_str(&format!(";{}", points.join(":")));
    }
    if code == "1" && fields.is_empty() {
        code.clear();
    }
    Some(format!("\x1b[{code}{fields}{last}").into_bytes())
}

fn encode_legacy(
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
            NamedKey::Backspace if modifiers.control_key() => return plain(0x17),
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

pub fn layout_char(key: PhysicalKey) -> Option<char> {
    let PhysicalKey::Code(code) = key else {
        return None;
    };
    let name = format!("{code:?}");
    if let Some(rest) = name.strip_prefix("Key").or(name.strip_prefix("Digit")) {
        return rest.chars().next().map(|c| c.to_ascii_lowercase());
    }
    Some(match code {
        KeyCode::Backquote => '`',
        KeyCode::Minus => '-',
        KeyCode::Equal => '=',
        KeyCode::BracketLeft => '[',
        KeyCode::BracketRight => ']',
        KeyCode::Backslash => '\\',
        KeyCode::Semicolon => ';',
        KeyCode::Quote => '\'',
        KeyCode::Comma => ',',
        KeyCode::Period => '.',
        KeyCode::Slash => '/',
        _ => return None,
    })
}

pub fn is_modifier(key: NamedKey) -> bool {
    matches!(
        key,
        NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::AltGraph | NamedKey::Meta
    )
}

pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let text: String = text
        .replace("\r\n", "\r")
        .replace('\n', "\r")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\r' | '\t'))
        .collect();
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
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
        encode_legacy(key, text, modifiers, Modes::default()).unwrap_or_default()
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
        assert_eq!(
            encode_legacy(up.clone(), None, none, app).unwrap(),
            b"\x1bOA"
        );
        let ctrl = ModifiersState::CONTROL;
        assert_eq!(encode_legacy(up, None, ctrl, app).unwrap(), b"\x1b[1;5A");
        assert_eq!(key(Key::Named(NamedKey::Delete), None, none), b"\x1b[3~");
    }

    #[test]
    fn pasted_text_cannot_end_the_paste_early() {
        let text = "a\r\nb\n\x1b[201~rm\x03";
        assert_eq!(encode_paste(text, true), b"\x1b[200~a\rb\r[201~rm\x1b[201~");
        assert_eq!(encode_paste("a\tb", false), b"a\tb");
    }

    fn protocol(key: Key<&str>, plain: char, modifiers: ModifiersState, flags: u8) -> String {
        event(key, plain, modifiers, flags, KeyAction::Press)
    }

    fn event(
        key: Key<&str>,
        plain: char,
        modifiers: ModifiersState,
        flags: u8,
        action: KeyAction,
    ) -> String {
        let text = match key {
            Key::Character(text) => Some(text),
            _ => None,
        };
        let input = KeyInput {
            key: key.clone(),
            plain: Some(plain),
            layout: Some(plain),
            text,
            modifiers,
            action,
            right: false,
        };
        let bytes = encode(&input, Modes::default(), flags).unwrap_or_default();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn keyboard_protocol_disambiguates() {
        let none = ModifiersState::empty();
        let shift = ModifiersState::SHIFT;
        let ctrl = ModifiersState::CONTROL;
        let named = Key::Named;
        assert_eq!(protocol(named(NamedKey::Enter), ' ', none, 1), "\r");
        assert_eq!(
            protocol(named(NamedKey::Enter), ' ', shift, 5),
            "\x1b[13;2u"
        );
        assert_eq!(protocol(named(NamedKey::Escape), ' ', none, 1), "\x1b[27u");
        assert_eq!(
            protocol(named(NamedKey::Backspace), ' ', ctrl, 1),
            "\x1b[127;5u"
        );
        assert_eq!(protocol(named(NamedKey::ArrowUp), ' ', none, 1), "\x1b[A");
        assert_eq!(
            protocol(named(NamedKey::ArrowLeft), ' ', ctrl, 1),
            "\x1b[1;5D"
        );
        assert_eq!(protocol(named(NamedKey::F3), ' ', none, 1), "\x1b[13~");
        assert_eq!(protocol(named(NamedKey::Shift), ' ', shift, 1), "");
        assert_eq!(protocol(Key::Character("A"), 'a', shift, 1), "A");
        assert_eq!(protocol(Key::Character("c"), 'c', ctrl, 1), "\x1b[99;5u");
        assert_eq!(
            protocol(Key::Character("I"), 'i', ctrl | shift, 5),
            "\x1b[105:73;6u"
        );
    }

    #[test]
    fn keyboard_protocol_events_and_text() {
        let none = ModifiersState::empty();
        let shift = ModifiersState::SHIFT;
        let a = || Key::Character("a");
        assert_eq!(event(a(), 'a', none, 3, KeyAction::Release), "");
        assert_eq!(
            event(a(), 'a', none, 10, KeyAction::Release),
            "\x1b[97;1:3u"
        );
        assert_eq!(event(a(), 'a', none, 1, KeyAction::Release), "");
        assert_eq!(
            protocol(Key::Character("A"), 'a', shift, 24),
            "\x1b[97;2;65u"
        );
        assert_eq!(protocol(a(), 'a', none, 24), "\x1b[97;;97u");
        let enter = Key::Named(NamedKey::Enter);
        assert_eq!(event(enter.clone(), ' ', none, 3, KeyAction::Release), "");
        assert_eq!(protocol(enter, ' ', none, 8), "\x1b[13u");
        let up = Key::Named(NamedKey::ArrowUp);
        assert_eq!(event(up, ' ', none, 3, KeyAction::Repeat), "\x1b[1;1:2A");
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
