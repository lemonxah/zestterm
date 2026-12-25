use serde::{Deserialize, Serialize};

const MAX_PARAMS: usize = 32;
const MAX_STRING: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Params {
    values: [u16; MAX_PARAMS],
    present: u32,
    sub: u32,
    len: usize,
}

impl Params {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn raw(&self, index: usize) -> Option<u16> {
        (index < self.len && self.present & (1 << index) != 0).then(|| self.values[index])
    }

    pub fn get(&self, index: usize, default: u16) -> u16 {
        self.raw(index).unwrap_or(default)
    }

    pub fn count(&self, index: usize) -> usize {
        usize::from(self.get(index, 1).max(1))
    }

    pub fn is_sub(&self, index: usize) -> bool {
        index < self.len && self.sub & (1 << index) != 0
    }

    fn digit(&mut self, digit: u8) {
        if self.len == 0 {
            self.len = 1;
        }
        let index = self.len - 1;
        self.values[index] = self.values[index]
            .saturating_mul(10)
            .saturating_add(u16::from(digit));
        self.present |= 1 << index;
    }

    fn separate(&mut self, sub: bool) -> bool {
        if self.len == 0 {
            self.len = 1;
        }
        if self.len == MAX_PARAMS {
            return false;
        }
        if sub {
            self.sub |= 1 << self.len;
        }
        self.len += 1;
        true
    }
}

pub trait Perform {
    fn print_ascii(&mut self, text: &[u8]);
    fn print(&mut self, ch: char);
    fn control(&mut self, byte: u8);
    fn escape(&mut self, intermediate: u8, byte: u8);
    fn csi(&mut self, private: u8, intermediate: u8, params: &Params, byte: u8);
    fn osc(&mut self, data: &[u8]);
    fn dcs(&mut self, data: &[u8]);
    fn apc(&mut self, data: &[u8]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Text {
    Osc,
    Dcs,
    Apc,
    Ignored,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum State {
    Ground,
    Escape,
    Csi,
    CsiIgnore,
    Text(Text),
    TextEscape(Text),
}

#[derive(Serialize, Deserialize)]
pub struct Parser {
    state: State,
    params: Params,
    private: u8,
    intermediate: u8,
    #[serde(with = "serde_bytes")]
    text: Vec<u8>,
    overflow: bool,
    utf8: [u8; 4],
    utf8_len: usize,
    utf8_need: usize,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    pub fn new() -> Self {
        Self {
            state: State::Ground,
            params: Params::default(),
            private: 0,
            intermediate: 0,
            text: Vec::new(),
            overflow: false,
            utf8: [0; 4],
            utf8_len: 0,
            utf8_need: 0,
        }
    }

    pub fn advance(&mut self, bytes: &[u8], out: &mut impl Perform) {
        let mut index = 0;
        while index < bytes.len() {
            match self.state {
                State::Ground if self.utf8_need == 0 => {
                    let rest = &bytes[index..];
                    let run = rest
                        .iter()
                        .position(|b| !(0x20..0x7f).contains(b))
                        .unwrap_or(rest.len());
                    if run > 0 {
                        out.print_ascii(&rest[..run]);
                        index += run;
                    } else if rest[0] >= 0xc2 && rest.len() >= 4 {
                        let run = rest.iter().position(|b| *b < 0x80).unwrap_or(rest.len());
                        let text = match std::str::from_utf8(&rest[..run]) {
                            Ok(text) => text,
                            Err(error) => std::str::from_utf8(&rest[..error.valid_up_to()])
                                .unwrap_or_default(),
                        };
                        text.chars().for_each(|ch| out.print(ch));
                        index += text.len();
                        if text.is_empty() {
                            self.ground(rest[0], out);
                            index += 1;
                        }
                    } else {
                        self.ground(rest[0], out);
                        index += 1;
                    }
                }
                State::Text(_) => {
                    let rest = &bytes[index..];
                    let run = rest
                        .iter()
                        .position(|b| matches!(b, 0x07 | 0x18 | 0x1a | 0x1b))
                        .unwrap_or(rest.len());
                    if run > 0 {
                        self.collect(&rest[..run]);
                        index += run;
                    } else {
                        self.step(rest[0], out);
                        index += 1;
                    }
                }
                _ => {
                    self.step(bytes[index], out);
                    index += 1;
                }
            }
        }
    }

    fn collect(&mut self, bytes: &[u8]) {
        if self.state == State::Text(Text::Ignored) || self.overflow {
            return;
        }
        if self.text.len() + bytes.len() > MAX_STRING {
            self.overflow = true;
            self.text = Vec::new();
        } else {
            self.text.extend_from_slice(bytes);
        }
    }

    fn enter_escape(&mut self) {
        self.state = State::Escape;
        self.intermediate = 0;
    }

    fn enter_text(&mut self, kind: Text) {
        self.state = State::Text(kind);
        self.text.clear();
        self.overflow = false;
    }

    fn finish_text(&mut self, kind: Text, out: &mut impl Perform) {
        self.state = State::Ground;
        if self.overflow {
            return;
        }
        match kind {
            Text::Osc => out.osc(&self.text),
            Text::Dcs => out.dcs(&self.text),
            Text::Apc => out.apc(&self.text),
            Text::Ignored => {}
        }
    }

    fn ground(&mut self, byte: u8, out: &mut impl Perform) {
        if self.utf8_need > 0 {
            if byte & 0xc0 == 0x80 {
                self.utf8[self.utf8_len] = byte;
                self.utf8_len += 1;
                if self.utf8_len == self.utf8_need {
                    let decoded = std::str::from_utf8(&self.utf8[..self.utf8_len])
                        .ok()
                        .and_then(|s| s.chars().next());
                    self.utf8_need = 0;
                    out.print(decoded.unwrap_or(char::REPLACEMENT_CHARACTER));
                }
                return;
            }
            self.utf8_need = 0;
            out.print(char::REPLACEMENT_CHARACTER);
        }
        match byte {
            0x1b => self.enter_escape(),
            0x00..=0x1f => out.control(byte),
            0x20..=0x7e => out.print_ascii(&[byte]),
            0x7f => {}
            0xc2..=0xdf => self.begin_utf8(byte, 2),
            0xe0..=0xef => self.begin_utf8(byte, 3),
            0xf0..=0xf4 => self.begin_utf8(byte, 4),
            _ => out.print(char::REPLACEMENT_CHARACTER),
        }
    }

    fn begin_utf8(&mut self, byte: u8, need: usize) {
        self.utf8[0] = byte;
        self.utf8_len = 1;
        self.utf8_need = need;
    }

    fn step(&mut self, byte: u8, out: &mut impl Perform) {
        match self.state {
            State::Ground => self.ground(byte, out),
            State::Escape => self.escape(byte, out),
            State::Csi | State::CsiIgnore => self.csi(byte, out),
            State::Text(kind) => match byte {
                0x1b => self.state = State::TextEscape(kind),
                0x07 if kind == Text::Osc => self.finish_text(kind, out),
                0x18 | 0x1a => self.state = State::Ground,
                _ => self.collect(&[byte]),
            },
            State::TextEscape(kind) => {
                if byte == b'\\' {
                    self.finish_text(kind, out);
                } else {
                    self.enter_escape();
                    self.escape(byte, out);
                }
            }
        }
    }

    fn escape(&mut self, byte: u8, out: &mut impl Perform) {
        match byte {
            0x1b => self.enter_escape(),
            0x18 | 0x1a => self.state = State::Ground,
            0x00..=0x1f => out.control(byte),
            0x20..=0x2f => self.intermediate = byte,
            0x7f => {}
            0x30..=0x7e if self.intermediate != 0 => {
                self.state = State::Ground;
                out.escape(self.intermediate, byte);
            }
            b'[' => {
                self.state = State::Csi;
                self.params = Params::default();
                self.private = 0;
            }
            b']' => self.enter_text(Text::Osc),
            b'P' => self.enter_text(Text::Dcs),
            b'_' => self.enter_text(Text::Apc),
            b'X' | b'^' => self.enter_text(Text::Ignored),
            0x30..=0x7e => {
                self.state = State::Ground;
                out.escape(0, byte);
            }
            _ => self.state = State::Ground,
        }
    }

    fn csi(&mut self, byte: u8, out: &mut impl Perform) {
        match byte {
            0x1b => self.enter_escape(),
            0x18 | 0x1a => self.state = State::Ground,
            0x00..=0x1f => out.control(byte),
            0x40..=0x7e => {
                let ignored = self.state == State::CsiIgnore;
                self.state = State::Ground;
                if !ignored {
                    out.csi(self.private, self.intermediate, &self.params, byte);
                }
            }
            _ if self.state == State::CsiIgnore => {}
            b'0'..=b'9' if self.intermediate == 0 => self.params.digit(byte - b'0'),
            b';' | b':' if self.intermediate == 0 => {
                if !self.params.separate(byte == b':') {
                    self.state = State::CsiIgnore;
                }
            }
            b'<'..=b'?' if self.params.is_empty() && self.private == 0 => self.private = byte,
            0x20..=0x2f => self.intermediate = byte,
            0x7f => {}
            _ => self.state = State::CsiIgnore,
        }
    }
}
