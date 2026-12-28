use std::collections::BTreeMap;

use winit::keyboard::{Key, ModifiersState, NamedKey};
use zestterm_vt::ViKey;

use crate::layout::Axis;

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None,
    Copy,
    Paste,
    PasteSelection,
    ViMode,
    Search,
    ScrollUp,
    ScrollDown,
    ScrollPageUp,
    ScrollPageDown,
    ScrollTop,
    ScrollBottom,
    FontBigger,
    FontSmaller,
    FontReset,
    ToggleStatus,
    Monitor(Towards),
    ArrangeMonitors,
    NewTab,
    NextTab,
    PreviousTab,
    LastTab,
    Tab(usize),
    MoveTab(Towards),
    RenameTab,
    Split(Axis),
    Focus(Towards),
    Resize(Towards),
    Zoom,
    ClosePane,
    PaneToTab,
    Detach,
    Send(Vec<u8>),
}

impl Action {
    pub fn repeats(&self) -> bool {
        matches!(
            self,
            Self::Copy
                | Self::Paste
                | Self::PasteSelection
                | Self::ScrollUp
                | Self::ScrollDown
                | Self::ScrollPageUp
                | Self::ScrollPageDown
                | Self::FontBigger
                | Self::FontSmaller
                | Self::NextTab
                | Self::PreviousTab
                | Self::Focus(_)
                | Self::Resize(_)
                | Self::Send(_)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Towards {
    Left,
    Right,
    Up,
    Down,
    Next,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chord {
    modifiers: ModifiersState,
    key: ChordKey,
}

#[derive(Clone, Debug, PartialEq)]
enum ChordKey {
    Named(NamedKey),
    Char(char),
}

#[derive(Clone, Debug, PartialEq)]
struct Sequence {
    first: Option<Chord>,
    last: Chord,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyMap(Vec<(Sequence, Action)>);

#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Nothing,
    Action(Action),
    Wait(Chord),
    Literal,
}

const PREFIX: &str = "prefix";

const DEFAULTS: [(&str, &str); 76] = [
    ("ctrl+shift+c", "copy"),
    ("super+c", "copy"),
    ("ctrl+shift+v", "paste"),
    ("super+v", "paste"),
    ("shift+insert", "paste-selection"),
    ("ctrl+shift+space", "vi-mode"),
    ("ctrl+escape", "vi-mode"),
    ("ctrl+shift+f", "search"),
    ("shift+pageup", "scroll-page-up"),
    ("shift+pagedown", "scroll-page-down"),
    ("ctrl+shift+up", "scroll-up"),
    ("ctrl+shift+down", "scroll-down"),
    ("ctrl+shift+home", "scroll-top"),
    ("ctrl+shift+end", "scroll-bottom"),
    ("ctrl+plus", "font-bigger"),
    ("ctrl+=", "font-bigger"),
    ("ctrl+-", "font-smaller"),
    ("ctrl+0", "font-reset"),
    ("ctrl+shift+b", "toggle-status"),
    ("ctrl+shift+m", "next-monitor"),
    ("super+left", "monitor-left"),
    ("super+right", "monitor-right"),
    ("super+up", "monitor-up"),
    ("super+down", "monitor-down"),
    ("ctrl+shift+o", "arrange-monitors"),
    ("copy", "copy"),
    ("paste", "paste"),
    ("cut", "none"),
    ("ctrl+shift+t", "new-tab"),
    ("ctrl+shift+w", "close-pane"),
    ("ctrl+tab", "next-tab"),
    ("ctrl+shift+tab", "previous-tab"),
    ("prefix c", "new-tab"),
    ("prefix n", "next-tab"),
    ("prefix p", "previous-tab"),
    ("prefix tab", "last-tab"),
    ("prefix 1", "tab-1"),
    ("prefix 2", "tab-2"),
    ("prefix 3", "tab-3"),
    ("prefix 4", "tab-4"),
    ("prefix 5", "tab-5"),
    ("prefix 6", "tab-6"),
    ("prefix 7", "tab-7"),
    ("prefix 8", "tab-8"),
    ("prefix 9", "tab-9"),
    ("prefix <", "move-tab-left"),
    ("prefix >", "move-tab-right"),
    ("prefix ,", "rename-tab"),
    ("prefix |", "split-right"),
    ("prefix %", "split-right"),
    ("prefix -", "split-down"),
    ("prefix \"", "split-down"),
    ("prefix h", "pane-left"),
    ("prefix l", "pane-right"),
    ("prefix k", "pane-up"),
    ("prefix j", "pane-down"),
    ("prefix left", "pane-left"),
    ("prefix right", "pane-right"),
    ("prefix up", "pane-up"),
    ("prefix down", "pane-down"),
    ("prefix o", "next-pane"),
    ("prefix shift+h", "resize-left"),
    ("prefix shift+l", "resize-right"),
    ("prefix shift+k", "resize-up"),
    ("prefix shift+j", "resize-down"),
    ("prefix ctrl+left", "resize-left"),
    ("prefix ctrl+right", "resize-right"),
    ("prefix ctrl+up", "resize-up"),
    ("prefix ctrl+down", "resize-down"),
    ("prefix z", "zoom-pane"),
    ("prefix x", "close-pane"),
    ("prefix !", "pane-to-tab"),
    ("prefix d", "detach"),
    ("prefix [", "vi-mode"),
    ("prefix /", "search"),
    ("prefix ]", "paste"),
];

fn normalize(modifiers: ModifiersState, key: ChordKey) -> Chord {
    let mut modifiers = modifiers
        & (ModifiersState::SHIFT
            | ModifiersState::CONTROL
            | ModifiersState::ALT
            | ModifiersState::META);
    let key = match key {
        ChordKey::Char(c) => {
            if c.is_ascii_punctuation() {
                modifiers.remove(ModifiersState::SHIFT);
            }
            ChordKey::Char(c.to_lowercase().next().unwrap_or(c))
        }
        named => named,
    };
    Chord { modifiers, key }
}

fn parse_chord(text: &str) -> Option<Chord> {
    let mut modifiers = ModifiersState::empty();
    let (prefix, name) = match text.strip_suffix("++") {
        Some(prefix) => (prefix, "+"),
        None => text.rsplit_once('+').unwrap_or(("", text)),
    };
    for part in prefix.split('+').filter(|p| !p.is_empty()) {
        modifiers |= match part.trim().to_lowercase().as_str() {
            "ctrl" | "control" => ModifiersState::CONTROL,
            "shift" => ModifiersState::SHIFT,
            "alt" => ModifiersState::ALT,
            "super" | "meta" => ModifiersState::META,
            _ => return None,
        };
    }
    let name = name.trim().to_lowercase();
    let mut chars = name.chars();
    let key = match (chars.next(), chars.next()) {
        (Some(c), None) => ChordKey::Char(c),
        _ => match name.as_str() {
            "space" => ChordKey::Char(' '),
            "plus" => ChordKey::Char('+'),
            "minus" => ChordKey::Char('-'),
            "up" => ChordKey::Named(NamedKey::ArrowUp),
            "down" => ChordKey::Named(NamedKey::ArrowDown),
            "left" => ChordKey::Named(NamedKey::ArrowLeft),
            "right" => ChordKey::Named(NamedKey::ArrowRight),
            "home" => ChordKey::Named(NamedKey::Home),
            "end" => ChordKey::Named(NamedKey::End),
            "pageup" => ChordKey::Named(NamedKey::PageUp),
            "pagedown" => ChordKey::Named(NamedKey::PageDown),
            "insert" => ChordKey::Named(NamedKey::Insert),
            "delete" => ChordKey::Named(NamedKey::Delete),
            "backspace" => ChordKey::Named(NamedKey::Backspace),
            "enter" => ChordKey::Named(NamedKey::Enter),
            "escape" => ChordKey::Named(NamedKey::Escape),
            "tab" => ChordKey::Named(NamedKey::Tab),
            "copy" => ChordKey::Named(NamedKey::Copy),
            "paste" => ChordKey::Named(NamedKey::Paste),
            "cut" => ChordKey::Named(NamedKey::Cut),
            "f1" => ChordKey::Named(NamedKey::F1),
            "f2" => ChordKey::Named(NamedKey::F2),
            "f3" => ChordKey::Named(NamedKey::F3),
            "f4" => ChordKey::Named(NamedKey::F4),
            "f5" => ChordKey::Named(NamedKey::F5),
            "f6" => ChordKey::Named(NamedKey::F6),
            "f7" => ChordKey::Named(NamedKey::F7),
            "f8" => ChordKey::Named(NamedKey::F8),
            "f9" => ChordKey::Named(NamedKey::F9),
            "f10" => ChordKey::Named(NamedKey::F10),
            "f11" => ChordKey::Named(NamedKey::F11),
            "f12" => ChordKey::Named(NamedKey::F12),
            _ => return None,
        },
    };
    Some(normalize(modifiers, key))
}

fn parse_sequence(text: &str, prefix: Option<&Chord>) -> Option<Option<Sequence>> {
    let chord = |word: &str| {
        if word.eq_ignore_ascii_case(PREFIX) {
            Some(prefix.cloned())
        } else {
            parse_chord(word).map(Some)
        }
    };
    let words: Vec<&str> = text.split_whitespace().collect();
    let (first, last) = match words[..] {
        [last] if !last.eq_ignore_ascii_case(PREFIX) => (None, chord(last)?),
        [first, last] => match chord(first)? {
            Some(first) => (Some(first), chord(last)?),
            None => return Some(None),
        },
        _ => return None,
    };
    Some(last.map(|last| Sequence { first, last }))
}

fn parse_action(text: &str) -> Option<Action> {
    if let Some(bytes) = text.strip_prefix("send:") {
        return Some(Action::Send(bytes.as_bytes().to_vec()));
    }
    Some(match text {
        "none" => Action::None,
        "copy" => Action::Copy,
        "paste" => Action::Paste,
        "paste-selection" => Action::PasteSelection,
        "vi-mode" => Action::ViMode,
        "search" => Action::Search,
        "scroll-up" => Action::ScrollUp,
        "scroll-down" => Action::ScrollDown,
        "scroll-page-up" => Action::ScrollPageUp,
        "scroll-page-down" => Action::ScrollPageDown,
        "scroll-top" => Action::ScrollTop,
        "scroll-bottom" => Action::ScrollBottom,
        "font-bigger" => Action::FontBigger,
        "font-smaller" => Action::FontSmaller,
        "font-reset" => Action::FontReset,
        "toggle-status" => Action::ToggleStatus,
        "next-monitor" => Action::Monitor(Towards::Next),
        "monitor-left" => Action::Monitor(Towards::Left),
        "monitor-right" => Action::Monitor(Towards::Right),
        "monitor-up" => Action::Monitor(Towards::Up),
        "monitor-down" => Action::Monitor(Towards::Down),
        "arrange-monitors" => Action::ArrangeMonitors,
        "new-tab" => Action::NewTab,
        "next-tab" => Action::NextTab,
        "previous-tab" => Action::PreviousTab,
        "last-tab" => Action::LastTab,
        "move-tab-left" => Action::MoveTab(Towards::Left),
        "move-tab-right" => Action::MoveTab(Towards::Right),
        "rename-tab" => Action::RenameTab,
        "split-right" => Action::Split(Axis::Across),
        "split-down" => Action::Split(Axis::Down),
        "pane-left" => Action::Focus(Towards::Left),
        "pane-right" => Action::Focus(Towards::Right),
        "pane-up" => Action::Focus(Towards::Up),
        "pane-down" => Action::Focus(Towards::Down),
        "next-pane" => Action::Focus(Towards::Next),
        "resize-left" => Action::Resize(Towards::Left),
        "resize-right" => Action::Resize(Towards::Right),
        "resize-up" => Action::Resize(Towards::Up),
        "resize-down" => Action::Resize(Towards::Down),
        "zoom-pane" => Action::Zoom,
        "close-pane" => Action::ClosePane,
        "pane-to-tab" => Action::PaneToTab,
        "detach" => Action::Detach,
        _ => {
            let number = text.strip_prefix("tab-")?.parse().ok()?;
            return (1..=9).contains(&number).then_some(Action::Tab(number));
        }
    })
}

impl KeyMap {
    pub fn new(prefix: &str, custom: &BTreeMap<String, String>) -> Result<Self, String> {
        let prefix = match prefix.trim() {
            "" => None,
            text => Some(parse_chord(text).ok_or_else(|| format!("unknown prefix \"{text}\""))?),
        };
        let mut map = Self(Vec::new());
        let custom = custom.iter().map(|(k, a)| (k.as_str(), a.as_str()));
        for (key, action) in DEFAULTS.into_iter().chain(custom) {
            let sequence = parse_sequence(key, prefix.as_ref())
                .ok_or_else(|| format!("unknown key \"{key}\""))?;
            let action =
                parse_action(action).ok_or_else(|| format!("unknown action \"{action}\""))?;
            if let Some(sequence) = sequence {
                map.0.retain(|(existing, _)| *existing != sequence);
                map.0.push((sequence, action));
            }
        }
        map.0.retain(|(_, action)| *action != Action::None);
        Ok(map)
    }

    pub fn find(&self, first: Option<&Chord>, key: &Key<&str>, modifiers: ModifiersState) -> Found {
        let key = match key {
            Key::Named(named) => ChordKey::Named(*named),
            Key::Character(text) => match text.chars().next() {
                Some(c) => ChordKey::Char(c),
                None => return Found::Nothing,
            },
            _ => return Found::Nothing,
        };
        let chord = normalize(modifiers, key);
        let bound = self
            .0
            .iter()
            .find(|(sequence, _)| sequence.first.as_ref() == first && sequence.last == chord);
        if first.is_none()
            && self
                .0
                .iter()
                .any(|(sequence, _)| sequence.first.as_ref() == Some(&chord))
        {
            return Found::Wait(chord);
        }
        match bound {
            Some((_, action)) => Found::Action(action.clone()),
            None if first == Some(&chord) => Found::Literal,
            None => Found::Nothing,
        }
    }
}

pub fn vi_key(key: &Key<&str>, modifiers: ModifiersState) -> Option<ViKey> {
    Some(match key {
        Key::Named(named) => match named {
            NamedKey::Enter => ViKey::Enter,
            NamedKey::Escape => ViKey::Escape,
            NamedKey::Backspace if modifiers.control_key() => ViKey::Ctrl('w'),
            NamedKey::Backspace => ViKey::Backspace,
            NamedKey::ArrowLeft if modifiers.control_key() => ViKey::Char('b'),
            NamedKey::ArrowRight if modifiers.control_key() => ViKey::Char('w'),
            NamedKey::ArrowLeft => ViKey::Left,
            NamedKey::ArrowRight => ViKey::Right,
            NamedKey::ArrowUp => ViKey::Up,
            NamedKey::ArrowDown => ViKey::Down,
            NamedKey::Home => ViKey::Home,
            NamedKey::End => ViKey::End,
            NamedKey::PageUp => ViKey::PageUp,
            NamedKey::PageDown => ViKey::PageDown,
            _ => return None,
        },
        Key::Character(text) => {
            let c = text.chars().next()?;
            if modifiers.control_key() {
                ViKey::Ctrl(c.to_ascii_lowercase())
            } else if modifiers.alt_key() || modifiers.meta_key() {
                return None;
            } else {
                ViKey::Char(c)
            }
        }
        _ => return None,
    })
}

pub fn vi_key_bytes(key: ViKey) -> Vec<u8> {
    match key {
        ViKey::Char(c) => c.to_string().into_bytes(),
        ViKey::Ctrl(c) => vec![c as u8 & 0x1f],
        ViKey::Enter => vec![b'\r'],
        ViKey::Escape => vec![0x1b],
        ViKey::Backspace => vec![0x7f],
        ViKey::Left => b"\x1b[D".to_vec(),
        ViKey::Right => b"\x1b[C".to_vec(),
        ViKey::Up => b"\x1b[A".to_vec(),
        ViKey::Down => b"\x1b[B".to_vec(),
        ViKey::Home => b"\x1b[H".to_vec(),
        ViKey::End => b"\x1b[F".to_vec(),
        ViKey::PageUp => b"\x1b[5~".to_vec(),
        ViKey::PageDown => b"\x1b[6~".to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: ModifiersState = ModifiersState::CONTROL;
    const SHIFT: ModifiersState = ModifiersState::SHIFT;
    const NONE: ModifiersState = ModifiersState::empty();

    fn map(custom: &[(&str, &str)]) -> Result<KeyMap, String> {
        let custom = custom
            .iter()
            .map(|(k, a)| ((*k).to_owned(), (*a).to_owned()))
            .collect();
        KeyMap::new("ctrl+a", &custom)
    }

    fn after_prefix(map: &KeyMap, key: Key<&str>, modifiers: ModifiersState) -> Found {
        let Found::Wait(first) = map.find(None, &Key::Character("a"), CTRL) else {
            panic!("the prefix is not waiting");
        };
        map.find(Some(&first), &key, modifiers)
    }

    #[test]
    fn default_bindings_match_what_the_keyboard_sends() {
        let map = map(&[]).unwrap();
        let press = |key, modifiers| map.find(None, &key, modifiers);
        let action = Found::Action;
        assert_eq!(
            press(Key::Character("C"), CTRL | SHIFT),
            action(Action::Copy)
        );
        assert_eq!(press(Key::Character("c"), CTRL), Found::Nothing);
        assert_eq!(
            press(Key::Character("+"), CTRL | SHIFT),
            action(Action::FontBigger)
        );
        assert_eq!(
            press(Key::Character(" "), CTRL | SHIFT),
            action(Action::ViMode)
        );
        assert_eq!(press(Key::Character(" "), CTRL), Found::Nothing);
        assert_eq!(
            press(Key::Named(NamedKey::Tab), CTRL | SHIFT),
            action(Action::PreviousTab)
        );
    }

    #[test]
    fn keys_after_the_prefix_are_separate() {
        let map = map(&[]).unwrap();
        let action = Found::Action;
        assert_eq!(
            after_prefix(&map, Key::Character("|"), SHIFT),
            action(Action::Split(Axis::Across))
        );
        assert_eq!(
            after_prefix(&map, Key::Character("\""), SHIFT),
            action(Action::Split(Axis::Down))
        );
        assert_eq!(
            after_prefix(&map, Key::Character("h"), NONE),
            action(Action::Focus(Towards::Left))
        );
        assert_eq!(
            after_prefix(&map, Key::Character("H"), SHIFT),
            action(Action::Resize(Towards::Left))
        );
        assert_eq!(
            after_prefix(&map, Key::Character("3"), NONE),
            action(Action::Tab(3))
        );
        assert_eq!(
            after_prefix(&map, Key::Character("a"), CTRL),
            Found::Literal
        );
        assert_eq!(
            after_prefix(&map, Key::Character("y"), NONE),
            Found::Nothing
        );
        assert_eq!(map.find(None, &Key::Character("|"), SHIFT), Found::Nothing);
    }

    #[test]
    fn the_prefix_can_be_changed_or_turned_off() {
        let custom = BTreeMap::from([("prefix y".to_owned(), "copy".to_owned())]);
        let map = KeyMap::new("ctrl+space", &custom).unwrap();
        assert_eq!(map.find(None, &Key::Character("a"), CTRL), Found::Nothing);
        let Found::Wait(first) = map.find(None, &Key::Character(" "), CTRL) else {
            panic!("the prefix is not waiting");
        };
        assert_eq!(
            map.find(Some(&first), &Key::Character("y"), NONE),
            Found::Action(Action::Copy)
        );
        let off = KeyMap::new("", &custom).unwrap();
        assert_eq!(off.find(None, &Key::Character("a"), CTRL), Found::Nothing);
        assert!(KeyMap::new("nope+x", &custom).is_err());
    }

    #[test]
    fn custom_bindings_replace_and_remove_defaults() {
        let map = map(&[
            ("Ctrl+Shift+C", "none"),
            ("alt+f2", "send:hi"),
            ("prefix c", "none"),
            ("ctrl+k ctrl+t", "new-tab"),
        ])
        .unwrap();
        let find = |key, modifiers| map.find(None, &key, modifiers);
        assert_eq!(find(Key::Character("C"), CTRL | SHIFT), Found::Nothing);
        assert_eq!(
            find(Key::Named(NamedKey::F2), ModifiersState::ALT),
            Found::Action(Action::Send(b"hi".to_vec()))
        );
        assert_eq!(
            after_prefix(&map, Key::Character("c"), NONE),
            Found::Nothing
        );
        assert!(matches!(find(Key::Character("k"), CTRL), Found::Wait(_)));
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(map(&[("hyper+c", "copy")]).unwrap_err().contains("hyper+c"));
        assert!(map(&[("ctrl+c", "copi")]).unwrap_err().contains("copi"));
        assert!(map(&[("a b c", "copy")]).unwrap_err().contains("a b c"));
        assert!(map(&[("prefix", "copy")]).unwrap_err().contains("prefix"));
        assert!(
            map(&[("prefix 1", "tab-10")])
                .unwrap_err()
                .contains("tab-10")
        );
    }
}
