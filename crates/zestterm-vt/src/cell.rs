use std::ops::{BitOr, BitOrAssign};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flags(u16);

impl Flags {
    pub const BOLD: Self = Self(1);
    pub const DIM: Self = Self(1 << 1);
    pub const ITALIC: Self = Self(1 << 2);
    pub const UNDERLINE: Self = Self(1 << 3);
    pub const INVERSE: Self = Self(1 << 4);
    pub const HIDDEN: Self = Self(1 << 5);
    pub const STRIKE: Self = Self(1 << 6);
    pub const WIDE: Self = Self(1 << 7);
    pub const WIDE_SPACER: Self = Self(1 << 8);
    pub const DOUBLE: Self = Self(1 << 9);
    pub const CURLY: Self = Self(1 << 10);
    pub const DOTTED: Self = Self(1 << 11);
    pub const DASHED: Self = Self(1 << 12);
    pub const OVERLINE: Self = Self(1 << 13);
    const GAP: Self = Self(1 << 14);
    pub const UNDERLINES: Self = Self(1 << 3 | 0b1111 << 9);

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

impl BitOr for Flags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for Flags {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Extra {
    combining: Box<str>,
    underline: Color,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub flags: Flags,
    pub link: u16,
    pub(crate) extra: Option<Box<Extra>>,
}

impl Default for Cell {
    fn default() -> Self {
        Self::blank(Color::Default)
    }
}

impl Cell {
    pub fn blank(bg: Color) -> Self {
        Self {
            ch: ' ',
            fg: Color::Default,
            bg,
            flags: Flags::default(),
            link: 0,
            extra: None,
        }
    }

    pub fn with_underline(mut self, color: Color) -> Self {
        if color != self.underline() {
            self.extra.get_or_insert_default().underline = color;
        }
        self
    }

    pub(crate) fn erase(cells: &mut [Self], bg: Color) {
        for cell in cells {
            cell.ch = ' ';
            cell.fg = Color::Default;
            cell.bg = bg;
            cell.flags = Flags::default();
            cell.link = 0;
            if cell.extra.is_some() {
                cell.extra = None;
            }
        }
    }

    #[cold]
    pub(crate) fn reset_extra(&mut self, underline: Color) {
        self.extra = None;
        if underline != Color::Default {
            self.extra.get_or_insert_default().underline = underline;
        }
    }

    pub fn underline(&self) -> Color {
        self.extra.as_ref().map_or(Color::Default, |e| e.underline)
    }

    pub fn combining(&self) -> &str {
        self.extra.as_ref().map_or("", |e| &e.combining)
    }

    pub(crate) fn gap(bg: Color) -> Self {
        Self {
            flags: Flags::WIDE_SPACER | Flags::GAP,
            ..Self::blank(bg)
        }
    }

    pub(crate) fn is_gap(&self) -> bool {
        self.flags.contains(Flags::GAP)
    }

    pub fn is_blank(&self) -> bool {
        self.ch == ' '
            && self.bg == Color::Default
            && self.flags == Flags::default()
            && self.combining().is_empty()
    }

    pub fn push_combining(&mut self, ch: char) {
        const LIMIT: usize = 32;
        let extra = self.extra.get_or_insert_default();
        if extra.combining.len() < LIMIT {
            let mut text = String::from(std::mem::take(&mut extra.combining));
            text.push(ch);
            extra.combining = text.into_boxed_str();
        }
    }
}
