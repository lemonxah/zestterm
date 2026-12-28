use crate::terminal::{Point, Terminal};
use crate::text::Text;

const EDIT: &str = "\x1b[7877~";
const EDIT_END: &str = "\x1b[201~";
const LONGEST: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandLine {
    pub text: Text,
    pub cursor: usize,
    pub reported: bool,
    app_cursor: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Substitution {
    pub old: String,
    pub new: String,
    pub all: bool,
    pub any_case: bool,
}

impl Substitution {
    pub fn parse(command: &str) -> Option<Self> {
        let rest = command.strip_prefix('%').unwrap_or(command);
        let rest = rest.strip_prefix('s')?;
        let mark = rest.chars().next()?;
        if mark.is_alphanumeric() || mark.is_whitespace() || matches!(mark, '\\' | '"' | '|') {
            return None;
        }
        let mut parts = vec![String::new()];
        let mut chars = rest[mark.len_utf8()..].chars().peekable();
        while let Some(c) = chars.next() {
            if c == mark && parts.len() < 3 {
                parts.push(String::new());
                continue;
            }
            let escaped = c == '\\' && chars.peek() == Some(&mark);
            let c = if escaped { chars.next()? } else { c };
            parts.last_mut()?.push(c);
        }
        let mut parts = parts.into_iter();
        let old = parts.next().filter(|old| !old.is_empty())?;
        let new = parts.next().unwrap_or_default();
        let flags = parts.next().unwrap_or_default();
        let flags = flags.trim();
        flags.chars().all(|c| matches!(c, 'g' | 'i')).then(|| Self {
            old,
            new,
            all: flags.contains('g'),
            any_case: flags.contains('i'),
        })
    }

    fn at(&self, text: &[char]) -> bool {
        let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
        let mut length = 0;
        self.old.chars().all(|old| {
            length += 1;
            text.get(length - 1)
                .is_some_and(|c| *c == old || self.any_case && lower(*c) == lower(old))
        })
    }

    pub fn run(&self, text: &[char]) -> Option<(usize, usize, String, usize)> {
        let length = self.old.chars().count();
        let mut found = Vec::new();
        let mut i = 0;
        while i + length <= text.len() {
            if self.at(&text[i..]) {
                found.push(i);
                if !self.all {
                    break;
                }
                i += length;
            } else {
                i += 1;
            }
        }
        let (first, last) = (*found.first()?, *found.last()?);
        let mut new = String::new();
        let mut from = first;
        for start in &found {
            new.extend(&text[from..*start]);
            new.push_str(&self.new);
            from = start + length;
        }
        Some((first, last + length, new, found.len()))
    }
}

impl CommandLine {
    pub fn of(term: &Terminal) -> Option<Self> {
        if term.on_alternate_screen() {
            return None;
        }
        let (col, row) = term.cursor_position();
        let line = term.screen_top() + row;
        let at = Point { line, col };
        let app_cursor = term.modes().app_cursor;
        if let Some((cursor, length)) = term.reported_line() {
            let rest = length.checked_sub(cursor).filter(|_| length <= LONGEST)?;
            let first = line.saturating_sub(cursor).max(term.first_line());
            let last = (line + rest).min(term.last_line());
            let mut text = Text::of(term, first, last, at);
            let here = text.index(at);
            let start = here.checked_sub(cursor)?;
            text.pad(here + rest);
            return Some(Self {
                text: text.slice(start, start + length),
                cursor,
                reported: true,
                app_cursor,
            });
        }
        if !term.modes().bracketed_paste {
            return None;
        }
        let wraps = |line: usize| term.line(line).is_some_and(|row| row.wrapped);
        let (mut first, mut last) = (line, line);
        while first > term.first_line() && wraps(first - 1) {
            first -= 1;
        }
        while last < term.last_line() && wraps(last) {
            last += 1;
        }
        let text = Text::of(term, first, last, at);
        Some(Self {
            cursor: text.index(at),
            text,
            reported: false,
            app_cursor,
        })
    }

    pub fn holds(&self, point: Point) -> bool {
        (self.text.first_line()..=self.text.last_line()).contains(&point.line)
    }

    pub fn place(&self, cursor: usize) -> Vec<u8> {
        if self.reported {
            self.replace(cursor, cursor, "", cursor)
        } else if cursor == 0 {
            vec![0x01]
        } else if cursor == self.text.len() {
            vec![0x05]
        } else {
            self.steps(self.cursor, cursor).into_bytes()
        }
    }

    fn steps(&self, from: usize, to: usize) -> String {
        let key = match (to > from, self.app_cursor) {
            (true, false) => "\x1b[C",
            (true, true) => "\x1bOC",
            (false, false) => "\x1b[D",
            (false, true) => "\x1bOD",
        };
        key.repeat(from.abs_diff(to))
    }

    pub fn replace(&self, start: usize, end: usize, new: &str, cursor: usize) -> Vec<u8> {
        let new: String = new
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .collect();
        if self.reported {
            let old = self.text.string(start, end);
            let edit = format!("{EDIT}{start};{end};{cursor};{old}{new}{EDIT_END}");
            return edit.replace('\n', "\r").into_bytes();
        }
        let length = new.chars().count();
        let whole = start == 0 && end == self.text.len() && end > 0;
        let mut keys = if whole {
            "\x05\x15".to_owned()
        } else {
            self.steps(self.cursor, end) + &"\x7f".repeat(end - start)
        };
        if length > 0 {
            keys += &format!("\x1b[200~{}{EDIT_END}", new.replace('\n', "\r"));
        }
        if !whole {
            keys += &self.steps(start + length, cursor);
        }
        keys.into_bytes()
    }

    pub fn undo(&self) -> Vec<u8> {
        if self.reported {
            format!("{EDIT}undo{EDIT_END}").into_bytes()
        } else {
            vec![0x1f]
        }
    }
}
