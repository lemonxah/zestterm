use std::ops::{BitOr, BitOrAssign};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub combining: Option<Box<str>>,
    pub fg: Color,
    pub bg: Color,
    pub flags: Flags,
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
            combining: None,
            fg: Color::Default,
            bg,
            flags: Flags::default(),
        }
    }

    pub(crate) fn gap(bg: Color) -> Self {
        Self {
            flags: Flags::WIDE_SPACER,
            combining: Some(Box::default()),
            ..Self::blank(bg)
        }
    }

    pub(crate) fn is_gap(&self) -> bool {
        self.flags.contains(Flags::WIDE_SPACER) && self.combining.is_some()
    }

    pub fn is_blank(&self) -> bool {
        self.ch == ' '
            && self.combining.is_none()
            && self.bg == Color::Default
            && self.flags == Flags::default()
    }

    pub fn push_combining(&mut self, ch: char) {
        const LIMIT: usize = 32;
        let mut text = self.combining.take().map(String::from).unwrap_or_default();
        if text.len() < LIMIT {
            text.push(ch);
        }
        self.combining = Some(text.into_boxed_str());
    }
}
