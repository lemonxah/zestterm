use std::collections::HashMap;
use std::time::Instant;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::cell::{Cell, Color, Flags};
use crate::graphics::{self, Advance, Graphics, ImageView};
use crate::grid::{Grid, Row};
use crate::parser::{Params, Parser, Perform};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub line: usize,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseMode {
    #[default]
    Off,
    Click,
    Drag,
    Motion,
}

pub type Rgb = (u8, u8, u8);

const KEYBOARD_STACK: usize = 32;
const TITLE_STACK: usize = 16;
const JOINER: char = '\u{200d}';

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Colors {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub palette: [Rgb; 16],
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            foreground: (235, 235, 235),
            background: (0, 0, 0),
            cursor: (235, 235, 235),
            palette: [(0, 0, 0); 16],
        }
    }
}

impl Colors {
    fn is_dark(&self) -> bool {
        let (r, g, b) = self.background;
        299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) < 128_000
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorOverrides {
    pub foreground: Option<Rgb>,
    pub background: Option<Rgb>,
    pub cursor: Option<Rgb>,
    pub palette: HashMap<u8, Rgb>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Bell,
    Copy { primary: bool, text: String },
    ReadClipboard { primary: bool },
    Notify { title: String, body: String },
    LineEdited(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modes {
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub autowrap: bool,
    pub origin: bool,
    pub insert: bool,
    pub newline: bool,
    pub cursor_visible: bool,
    pub cursor_blink: Option<bool>,
    pub reverse: bool,
    pub mouse: MouseMode,
    pub mouse_sgr: bool,
    pub focus_events: bool,
    pub alternate_scroll: bool,
    pub bracketed_paste: bool,
    pub synchronized: bool,
    pub scheme_updates: bool,
    pub resize_reports: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Self {
            app_cursor: false,
            app_keypad: false,
            autowrap: true,
            origin: false,
            insert: false,
            newline: false,
            cursor_visible: true,
            cursor_blink: None,
            reverse: false,
            mouse: MouseMode::Off,
            mouse_sgr: false,
            focus_events: false,
            alternate_scroll: true,
            bracketed_paste: false,
            synchronized: false,
            scheme_updates: false,
            resize_reports: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorView {
    pub col: usize,
    pub row: usize,
    pub shape: Option<CursorShape>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Pen {
    fg: Color,
    bg: Color,
    underline: Color,
    flags: Flags,
    link: u16,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct Cursor {
    col: usize,
    row: usize,
    pending_wrap: bool,
    pen: Pen,
    line_drawing: [bool; 2],
    charset: usize,
    origin: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Terminal {
    parser: Parser,
    screen: Screen,
}

#[derive(Serialize, Deserialize)]
struct Screen {
    cols: usize,
    rows: usize,
    pixels: (u32, u32),
    main: Grid,
    alt: Grid,
    on_alt: bool,
    cursor: Cursor,
    saved: [Cursor; 2],
    shape: Option<CursorShape>,
    modes: Modes,
    top: usize,
    bottom: usize,
    tabs: Vec<bool>,
    last: Option<char>,
    title: String,
    offset: usize,
    #[serde(skip)]
    replies: Vec<u8>,
    colors: Colors,
    overrides: ColorOverrides,
    keyboard: [Vec<u8>; 2],
    links: Vec<Box<str>>,
    link_ids: HashMap<Box<str>, u16>,
    titles: Vec<String>,
    #[serde(skip)]
    events: Vec<Event>,
    joinable: bool,
    graphics: [Graphics; 2],
    sixel_scrolling: bool,
    line: Option<(usize, usize)>,
}

impl Terminal {
    pub fn new(cols: usize, rows: usize, scrollback: usize) -> Self {
        let (cols, rows) = (cols.max(1), rows.max(1));
        Self {
            parser: Parser::new(),
            screen: Screen {
                cols,
                rows,
                pixels: (0, 0),
                main: Grid::new(cols, rows, scrollback),
                alt: Grid::new(cols, rows, 0),
                on_alt: false,
                cursor: Cursor::default(),
                saved: [Cursor::default(); 2],
                shape: None,
                modes: Modes::default(),
                top: 0,
                bottom: rows - 1,
                tabs: default_tabs(cols),
                last: None,
                title: String::new(),
                offset: 0,
                replies: Vec::new(),
                colors: Colors::default(),
                overrides: ColorOverrides::default(),
                keyboard: [Vec::new(), Vec::new()],
                links: Vec::new(),
                link_ids: HashMap::new(),
                titles: Vec::new(),
                events: Vec::new(),
                joinable: false,
                graphics: Default::default(),
                sixel_scrolling: true,
                line: None,
            },
        }
    }

    pub fn save(&self) -> Vec<u8> {
        postcard::to_stdvec(self).unwrap_or_default()
    }

    pub fn restore(saved: &[u8]) -> Option<Self> {
        let mut terminal: Self = postcard::from_bytes(saved).ok()?;
        terminal
            .screen
            .graphics
            .iter_mut()
            .for_each(Graphics::renumber);
        Some(terminal)
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(bytes, &mut self.screen);
    }

    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.screen.replies)
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.screen.resize(cols.max(1), rows.max(1));
    }

    pub fn set_pixel_size(&mut self, width: u32, height: u32) {
        self.screen.pixels = (width, height);
        if self.screen.modes.resize_reports {
            self.screen.report_size();
        }
    }

    pub fn set_scrollback(&mut self, limit: usize) {
        let screen = &mut self.screen;
        let main = &mut screen.main;
        main.limit = limit;
        let excess = main.history.len().saturating_sub(limit);
        main.history.drain(..excess);
        main.evicted += excess;
        screen.offset = screen.offset.min(screen.grid().history.len());
    }

    pub fn images(&self, cell: (f32, f32)) -> Vec<ImageView> {
        self.images_from(self.view_top(), self.rows(), cell)
    }

    pub fn images_from(&self, top: usize, rows: usize, cell: (f32, f32)) -> Vec<ImageView> {
        let screen = &self.screen;
        let graphics = &screen.graphics[usize::from(screen.on_alt)];
        let lines = (top..top + rows).map_while(|line| self.line(line));
        graphics.views(lines, top as i64, (screen.cols, rows), cell)
    }

    pub fn animate(&mut self, now: Instant) -> Option<Instant> {
        let on_alt = usize::from(self.screen.on_alt);
        if !self.screen.graphics[on_alt].moves() {
            return None;
        }
        let cell = self.screen.image_cursor().cell;
        let visible: Vec<u64> = self.images(cell).iter().map(|view| view.serial).collect();
        self.screen.graphics[on_alt].animate(&visible, now)
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.screen.events)
    }

    pub fn keyboard_flags(&self) -> u8 {
        self.screen.keyboard_flags()
    }

    pub fn color_overrides(&self) -> &ColorOverrides {
        &self.screen.overrides
    }

    pub fn link(&self, id: u16) -> Option<&str> {
        let index = usize::from(id).checked_sub(1)?;
        self.screen.links.get(index).map(|link| &**link)
    }

    pub fn set_colors(&mut self, colors: Colors) {
        let screen = &mut self.screen;
        if screen.colors != colors {
            screen.colors = colors;
            if screen.modes.scheme_updates {
                screen.report_scheme();
            }
        }
    }

    pub fn cols(&self) -> usize {
        self.screen.cols
    }

    pub fn rows(&self) -> usize {
        self.screen.rows
    }

    pub fn modes(&self) -> Modes {
        self.screen.modes
    }

    pub fn on_alternate_screen(&self) -> bool {
        self.screen.on_alt
    }

    pub fn title(&self) -> &str {
        &self.screen.title
    }

    pub fn history_len(&self) -> usize {
        self.screen.grid().history.len()
    }

    pub fn scroll_offset(&self) -> usize {
        self.screen.offset
    }

    pub fn scroll_view(&mut self, lines: isize) {
        let limit = self.history_len();
        self.screen.offset = self.screen.offset.saturating_add_signed(lines).min(limit);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.screen.offset = 0;
    }

    pub fn compact(&mut self) -> usize {
        self.screen.main.compact()
    }

    pub fn end_synchronized(&mut self) {
        self.screen.modes.synchronized = false;
    }

    pub fn visible_rows(&self) -> impl Iterator<Item = &Row> {
        let grid = self.screen.grid();
        grid.history
            .iter()
            .skip(grid.history.len() - self.screen.offset.min(grid.history.len()))
            .chain(grid.rows.iter())
            .take(self.screen.rows)
    }

    pub fn row_text(&self, row: usize) -> String {
        self.visible_rows()
            .nth(row)
            .map(Row::text)
            .unwrap_or_default()
    }

    pub fn first_line(&self) -> usize {
        self.screen.grid().evicted
    }

    pub fn screen_top(&self) -> usize {
        self.first_line() + self.history_len()
    }

    pub fn view_top(&self) -> usize {
        self.screen_top() - self.screen.offset
    }

    pub fn last_line(&self) -> usize {
        let used = self.screen.grid().rows.iter().rposition(|r| r.used() > 0);
        self.screen_top() + used.unwrap_or(0).max(self.screen.cursor.row)
    }

    pub fn line(&self, line: usize) -> Option<&Row> {
        let grid = self.screen.grid();
        let index = line.checked_sub(grid.evicted)?;
        match index.checked_sub(grid.history.len()) {
            Some(row) => grid.rows.get(row),
            None => grid.history.get(index),
        }
    }

    pub fn set_view_top(&mut self, line: usize) {
        let offset = self.screen_top().saturating_sub(line);
        self.screen.offset = offset.min(self.history_len());
    }

    pub fn show_line(&mut self, line: usize) {
        let top = self.view_top();
        if line < top {
            self.set_view_top(line);
        } else if line >= top + self.rows() {
            self.set_view_top(line + 1 - self.rows());
        }
    }

    pub fn cursor_position(&self) -> (usize, usize) {
        (self.screen.cursor.col, self.screen.cursor.row)
    }

    pub fn reports_line(&self) -> bool {
        self.screen.line.is_some()
    }

    pub(crate) fn reported_line(&self) -> Option<(usize, usize)> {
        self.screen.line
    }

    pub fn cursor(&self) -> Option<CursorView> {
        let screen = &self.screen;
        let row = screen.cursor.row + screen.offset;
        (screen.modes.cursor_visible && row < screen.rows).then_some(CursorView {
            col: screen.cursor.col,
            row,
            shape: screen.shape,
        })
    }
}

impl Pen {
    #[inline]
    fn write(&self, cell: &mut Cell, ch: char, flags: Flags) {
        cell.ch = ch;
        cell.fg = self.fg;
        cell.bg = self.bg;
        cell.flags = flags;
        cell.link = self.link;
        if cell.extra.is_some() || self.underline != Color::Default {
            cell.reset_extra(self.underline);
        }
    }

    fn clear(&mut self) {
        *self = Self {
            link: self.link,
            ..Self::default()
        };
    }

    fn sgr(&self) -> String {
        const CODES: [(Flags, &str); 12] = [
            (Flags::BOLD, "1"),
            (Flags::DIM, "2"),
            (Flags::ITALIC, "3"),
            (Flags::UNDERLINE, "4"),
            (Flags::DOUBLE, "4:2"),
            (Flags::CURLY, "4:3"),
            (Flags::DOTTED, "4:4"),
            (Flags::DASHED, "4:5"),
            (Flags::INVERSE, "7"),
            (Flags::HIDDEN, "8"),
            (Flags::STRIKE, "9"),
            (Flags::OVERLINE, "53"),
        ];
        let mut text = String::from("0");
        for (flag, code) in CODES {
            if self.flags.contains(flag) {
                text.push(';');
                text.push_str(code);
            }
        }
        for (color, code) in [(self.fg, 38), (self.bg, 48), (self.underline, 58)] {
            match color {
                Color::Default => {}
                Color::Indexed(index) => text.push_str(&format!(";{code}:5:{index}")),
                Color::Rgb(r, g, b) => text.push_str(&format!(";{code}:2:{r}:{g}:{b}")),
            }
        }
        text.push('m');
        text
    }
}

pub fn clipboard_reply(primary: bool, text: &str) -> Vec<u8> {
    let target = if primary { 'p' } else { 'c' };
    format!("\x1b]52;{target};{}\x1b\\", STANDARD.encode(text)).into_bytes()
}

pub fn indexed_rgb(index: u8) -> Rgb {
    if index >= 232 {
        let gray = 8 + (index - 232) * 10;
        return (gray, gray, gray);
    }
    let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
    let cube = index.saturating_sub(16);
    (level(cube / 36), level(cube / 6 % 6), level(cube % 6))
}

fn format_rgb((r, g, b): Rgb) -> String {
    format!("rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}")
}

fn parse_rgb(spec: &str) -> Option<Rgb> {
    let channel = |hex: &str| {
        let max = (1u32
            << (4 * u32::try_from(hex.len())
                .ok()
                .filter(|n| (1..=4).contains(n))?))
            - 1;
        let value = u32::from_str_radix(hex, 16).ok()?;
        Some((value * 255 / max) as u8)
    };
    let parts: Vec<&str> = if let Some(rest) = spec.strip_prefix("rgb:") {
        rest.split('/').collect()
    } else {
        let hex = spec.strip_prefix('#')?;
        if !hex.is_ascii() || hex.len() % 3 != 0 || hex.is_empty() {
            return None;
        }
        let size = hex.len() / 3;
        vec![&hex[..size], &hex[size..2 * size], &hex[2 * size..]]
    };
    let [r, g, b] = parts.as_slice() else {
        return None;
    };
    Some((channel(r)?, channel(g)?, channel(b)?))
}

fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(|c| c % 8 == 0).collect()
}

fn line_drawing(byte: u8) -> char {
    const TABLE: [char; 31] = [
        '◆', '▒', '␉', '␌', '␍', '␊', '°', '±', '␤', '␋', '┘', '┐', '┌', '└', '┼', '⎺', '⎻', '─',
        '⎼', '⎽', '├', '┤', '┴', '┬', '│', '≤', '≥', 'π', '≠', '£', '·',
    ];
    match byte {
        0x60..=0x7e => TABLE[usize::from(byte - 0x60)],
        _ => char::from(byte),
    }
}

impl Screen {
    fn grid(&self) -> &Grid {
        if self.on_alt { &self.alt } else { &self.main }
    }

    fn grid_mut(&mut self) -> &mut Grid {
        if self.on_alt {
            &mut self.alt
        } else {
            &mut self.main
        }
    }

    fn row_mut(&mut self, row: usize) -> &mut Row {
        &mut self.grid_mut().rows[row]
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        let main_cursor = if self.on_alt {
            self.saved[0]
        } else {
            self.cursor
        };
        let position = (main_cursor.col, main_cursor.row.min(self.rows - 1));
        let base = self.main.evicted;
        let ((col, row), starts) = self.main.reflow(cols, rows, position);
        self.graphics[0].moved(|line| {
            let index = usize::try_from(line).map_or(0, |l| l.saturating_sub(base));
            let start = match starts.get(index) {
                Some(start) => *start,
                None => starts
                    .last()
                    .map_or(0, |last| last + index + 1 - starts.len()),
            };
            (base + start) as i64
        });
        self.alt.resize_plain(cols, rows);
        self.cols = cols;
        self.rows = rows;
        if self.on_alt {
            self.saved[0].col = col;
            self.saved[0].row = row;
        } else {
            self.cursor.col = col;
            self.cursor.row = row;
        }
        for cursor in self.saved.iter_mut().chain([&mut self.cursor]) {
            cursor.col = cursor.col.min(cols - 1);
            cursor.row = cursor.row.min(rows - 1);
            cursor.pending_wrap = false;
        }
        self.top = 0;
        self.bottom = rows - 1;
        self.tabs = default_tabs(cols);
        self.offset = self.offset.min(self.grid().history.len());
    }

    fn keyboard_flags(&self) -> u8 {
        let stack = &self.keyboard[usize::from(self.on_alt)];
        stack.last().copied().unwrap_or(0)
    }

    fn keyboard_mode(&mut self, private: u8, params: &Params) {
        let current = self.keyboard_flags();
        let flags = (params.get(0, 0) & 31) as u8;
        let stack = &mut self.keyboard[usize::from(self.on_alt)];
        match private {
            b'>' => {
                if stack.len() == KEYBOARD_STACK {
                    stack.remove(0);
                }
                stack.push(flags);
            }
            b'<' => {
                let keep = stack.len().saturating_sub(params.count(0));
                stack.truncate(keep);
            }
            b'=' => {
                stack.pop();
                stack.push(match params.get(1, 1) {
                    2 => current | flags,
                    3 => current & !flags,
                    _ => flags,
                });
            }
            _ => self.reply(&format!("\x1b[?{current}u")),
        }
    }

    fn report_size(&mut self) {
        let (width, height) = self.pixels;
        let (cols, rows) = (self.cols, self.rows);
        self.reply(&format!("\x1b[48;{rows};{cols};{height};{width}t"));
    }

    fn report_scheme(&mut self) {
        let scheme = if self.colors.is_dark() { 1 } else { 2 };
        self.reply(&format!("\x1b[?997;{scheme}n"));
    }

    fn set_link(&mut self, value: &str) {
        let uri = value.split_once(';').map_or("", |(_, uri)| uri);
        self.cursor.pen.link = if uri.is_empty() || uri.len() > 4096 {
            0
        } else if let Some(id) = self.link_ids.get(uri) {
            *id
        } else if let Ok(id) = u16::try_from(self.links.len() + 1) {
            self.links.push(uri.into());
            self.link_ids.insert(uri.into(), id);
            id
        } else {
            0
        };
    }

    fn palette_color(&self, index: u8) -> Rgb {
        if let Some(color) = self.overrides.palette.get(&index) {
            return *color;
        }
        match index {
            0..=15 => self.colors.palette[usize::from(index)],
            _ => indexed_rgb(index),
        }
    }

    fn palette_command(&mut self, value: &str) {
        let mut parts = value.split(';');
        while let (Some(index), Some(spec)) = (parts.next(), parts.next()) {
            let Ok(index) = index.parse::<u8>() else {
                continue;
            };
            if spec == "?" {
                let color = format_rgb(self.palette_color(index));
                self.reply(&format!("\x1b]4;{index};{color}\x1b\\"));
            } else if let Some(color) = parse_rgb(spec) {
                self.overrides.palette.insert(index, color);
            }
        }
    }

    fn special_color(&mut self, code: u8, value: &str) {
        for (code, spec) in (code..=12).zip(value.split(';')) {
            let (slot, default) = match code {
                10 => (&mut self.overrides.foreground, self.colors.foreground),
                11 => (&mut self.overrides.background, self.colors.background),
                _ => (&mut self.overrides.cursor, self.colors.cursor),
            };
            if spec == "?" {
                let color = format_rgb(slot.unwrap_or(default));
                self.reply(&format!("\x1b]{code};{color}\x1b\\"));
            } else if let Some(color) = parse_rgb(spec) {
                *slot = Some(color);
            }
        }
    }

    fn clipboard(&mut self, value: &str) {
        let (target, data) = value.split_once(';').unwrap_or(("", value));
        let primary = target.contains('p') && !target.contains('c');
        if data == "?" {
            let request = Event::ReadClipboard { primary };
            if !self.events.contains(&request) {
                self.events.push(request);
            }
            return;
        }
        if let Ok(bytes) = STANDARD.decode(data)
            && let Ok(text) = String::from_utf8(bytes)
            && !text.is_empty()
        {
            self.events.push(Event::Copy { primary, text });
        }
    }

    fn notify(&mut self, title: &str, body: &str) {
        const LIMIT: usize = 16;
        let clean =
            |text: &str| -> String { text.chars().filter(|c| !c.is_control()).take(500).collect() };
        if self.events.len() < LIMIT {
            self.events.push(Event::Notify {
                title: clean(title),
                body: clean(body),
            });
        }
    }

    fn status_string(&mut self, request: &str) {
        let answer = match request {
            "m" => Some(self.cursor.pen.sgr()),
            "r" => Some(format!("{};{}r", self.top + 1, self.bottom + 1)),
            " q" => {
                let blink = self.modes.cursor_blink.unwrap_or(true);
                let base = match self.shape {
                    None => 0,
                    Some(CursorShape::Block) => 2,
                    Some(CursorShape::Underline) => 4,
                    Some(CursorShape::Bar) => 6,
                };
                Some(format!(
                    "{} q",
                    if blink && base > 0 { base - 1 } else { base }
                ))
            }
            _ => None,
        };
        match answer {
            Some(answer) => self.reply(&format!("\x1bP1$r{answer}\x1b\\")),
            None => self.reply("\x1bP0$r\x1b\\"),
        }
    }

    fn previous_cell(&self) -> Option<(usize, usize)> {
        let (row, mut col) = (self.cursor.row, self.cursor.col);
        if !self.cursor.pending_wrap {
            col = col.checked_sub(1)?;
        }
        let cells = &self.grid().rows[row].cells;
        if col > 0 && cells[col].flags.contains(Flags::WIDE_SPACER) {
            col -= 1;
        }
        Some((row, col))
    }

    fn joins_previous(&self, ch: char) -> bool {
        let regional = |c: char| ('\u{1f1e6}'..='\u{1f1ff}').contains(&c);
        if !self.joinable || !matches!(ch, '\u{2190}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}') {
            return false;
        }
        let Some((row, col)) = self.previous_cell() else {
            return false;
        };
        let cell = &self.grid().rows[row].cells[col];
        let tail = cell.combining();
        if tail.ends_with(JOINER) {
            return ch.width() == Some(2) || ('\u{2190}'..='\u{2bff}').contains(&ch);
        }
        if ('\u{1f3fb}'..='\u{1f3ff}').contains(&ch) {
            return cell.flags.contains(Flags::WIDE);
        }
        regional(ch) && regional(cell.ch) && tail.is_empty()
    }

    fn widen(&mut self, row: usize, col: usize) {
        if col + 1 >= self.cols {
            return;
        }
        self.release_wide(row, col + 1, col + 2);
        let cells = &mut self.row_mut(row).cells;
        cells[col].flags |= Flags::WIDE;
        let mut flags = cells[col].flags;
        flags.remove(Flags::WIDE);
        cells[col + 1] = Cell {
            fg: cells[col].fg,
            flags: flags | Flags::WIDE_SPACER,
            link: cells[col].link,
            ..Cell::blank(cells[col].bg)
        }
        .with_underline(cells[col].underline());
        if self.cursor.row == row && self.cursor.col == col + 1 {
            self.advance_cursor(1);
        }
    }

    fn reply(&mut self, text: &str) {
        self.replies.extend_from_slice(text.as_bytes());
    }

    fn scroll_up(&mut self, top: usize, count: usize) {
        let (bottom, cols, bg) = (self.bottom, self.cols, self.cursor.pen.bg);
        self.move_images_up(top, count, true);
        let before = self.grid().history.len();
        let grid = self.grid_mut();
        grid.scroll_up(top, bottom, count, cols, bg);
        let full = grid.history.len() == grid.limit;
        let after = grid.history.len();
        if self.offset > 0 && top == 0 && !self.on_alt {
            let added = if full { count } else { after - before };
            self.offset = (self.offset + added).min(after);
        }
    }

    fn move_images_up(&mut self, top: usize, count: usize, history: bool) {
        let graphics = &self.graphics[usize::from(self.on_alt)];
        if graphics.is_empty() {
            return;
        }
        let grid = self.grid();
        let (base, first) = (
            (grid.evicted + grid.history.len()) as i64,
            grid.evicted as i64,
        );
        let kept = history && top == 0 && grid.limit > 0;
        let region = (top, self.bottom);
        let rows = self.rows;
        let graphics = &mut self.graphics[usize::from(self.on_alt)];
        graphics.scrolled_up(base, region, rows, count, kept);
        graphics.forget_before(first);
    }

    fn image_cursor(&self) -> graphics::Cursor {
        let grid = self.grid();
        let top = (grid.evicted + grid.history.len()) as i64;
        let (width, height) = self.pixels;
        let cell = (
            width as f32 / self.cols as f32,
            height as f32 / self.rows as f32,
        );
        graphics::Cursor {
            line: top + self.cursor.row as i64,
            col: self.cursor.col,
            top,
            rows: self.rows,
            cols: self.cols,
            cell: if cell.0 >= 1.0 && cell.1 >= 1.0 {
                cell
            } else {
                (8.0, 16.0)
            },
        }
    }

    fn image_store(&mut self) -> &mut Graphics {
        &mut self.graphics[usize::from(self.on_alt)]
    }

    fn after_image(&mut self, advance: Option<Advance>, beside: bool) {
        const LIMIT: usize = 4096;
        let Some(advance) = advance else { return };
        for _ in 1..advance.rows.min(LIMIT) {
            self.index();
        }
        if beside {
            self.set_col(self.cursor.col + advance.cols);
        }
        self.cursor.pending_wrap = false;
    }

    fn scroll_down(&mut self, top: usize, count: usize) {
        let grid = self.grid();
        let base = (grid.evicted + grid.history.len()) as i64;
        let region = (top, self.bottom);
        self.image_store().scrolled_down(base, region, count);
        let (bottom, bg) = (self.bottom, self.cursor.pen.bg);
        self.grid_mut().scroll_down(top, bottom, count, bg);
    }

    fn index(&mut self) {
        self.cursor.pending_wrap = false;
        if self.cursor.row == self.bottom {
            self.scroll_up(self.top, 1);
        } else if self.cursor.row + 1 < self.rows {
            self.cursor.row += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.cursor.pending_wrap = false;
        if self.cursor.row == self.top {
            self.scroll_down(self.top, 1);
        } else {
            self.cursor.row = self.cursor.row.saturating_sub(1);
        }
    }

    fn wrap(&mut self) {
        let row = self.cursor.row;
        self.row_mut(row).wrapped = true;
        self.index();
        self.cursor.col = 0;
    }

    fn cover_images(&mut self, row: usize, start: usize, end: usize) {
        let grid = self.grid();
        let line = (grid.evicted + grid.history.len() + row) as i64;
        self.image_store().overwrite(line, start, end);
    }

    fn release_wide(&mut self, row: usize, start: usize, end: usize) {
        if self.graphics[usize::from(self.on_alt)].fragile {
            self.cover_images(row, start, end);
        }
        let cols = self.cols;
        let cells = &mut self.row_mut(row).cells;
        if start < cols && start > 0 && cells[start].flags.contains(Flags::WIDE_SPACER) {
            let bg = cells[start - 1].bg;
            cells[start - 1] = Cell::blank(bg);
        }
        if end < cols && end > 0 && cells[end].flags.contains(Flags::WIDE_SPACER) {
            let bg = cells[end].bg;
            cells[end] = Cell::blank(bg);
        }
    }

    fn put(&mut self, ch: char, width: usize) {
        let width = width.min(self.cols);
        if self.cursor.pending_wrap && self.modes.autowrap {
            self.wrap();
        }
        if self.cursor.col + width > self.cols {
            if self.modes.autowrap {
                let (row, col, bg) = (self.cursor.row, self.cursor.col, self.cursor.pen.bg);
                self.release_wide(row, col, self.cols);
                self.row_mut(row).cells[col] = Cell::gap(bg);
                self.wrap();
            } else {
                self.cursor.col = self.cols - width;
            }
        }
        let (row, col, pen) = (self.cursor.row, self.cursor.col, self.cursor.pen);
        if self.modes.insert {
            self.insert_blanks(width);
        }
        self.release_wide(row, col, col + width);
        let cells = &mut self.row_mut(row).cells;
        if width == 2 {
            pen.write(&mut cells[col], ch, pen.flags | Flags::WIDE);
            pen.write(&mut cells[col + 1], ' ', pen.flags | Flags::WIDE_SPACER);
        } else {
            pen.write(&mut cells[col], ch, pen.flags);
        }
        self.advance_cursor(width);
        self.last = Some(ch);
    }

    fn advance_cursor(&mut self, width: usize) {
        if self.cursor.col + width >= self.cols {
            self.cursor.col = self.cols - 1;
            self.cursor.pending_wrap = true;
        } else {
            self.cursor.col += width;
        }
    }

    fn combine(&mut self, ch: char) {
        let Some((row, col)) = self.previous_cell() else {
            return;
        };
        let cell = &mut self.row_mut(row).cells[col];
        cell.push_combining(ch);
        if !cell.flags.contains(Flags::WIDE) && ch > '\u{2000}' {
            let mut text = String::from(cell.ch);
            text.push_str(cell.combining());
            if text.width() == 2 {
                self.widen(row, col);
            }
        }
    }

    fn insert_blanks(&mut self, count: usize) {
        let (row, col, bg) = (self.cursor.row, self.cursor.col, self.cursor.pen.bg);
        let count = count.min(self.cols - col);
        self.release_wide(row, col, col);
        let cols = self.cols;
        let cells = &mut self.row_mut(row).cells;
        cells[col..].rotate_right(count);
        Cell::erase(&mut cells[col..col + count], bg);
        if cells[cols - 1].flags.contains(Flags::WIDE) {
            cells[cols - 1] = Cell::blank(bg);
        }
    }

    fn delete_chars(&mut self, count: usize) {
        let (row, col, bg) = (self.cursor.row, self.cursor.col, self.cursor.pen.bg);
        let count = count.min(self.cols - col);
        self.release_wide(row, col, col + count);
        let start = self.cols - count;
        let cells = &mut self.row_mut(row).cells;
        cells[col..].rotate_left(count);
        Cell::erase(&mut cells[start..], bg);
        self.row_mut(row).wrapped = false;
        self.cursor.pending_wrap = false;
    }

    fn erase(&mut self, row: usize, start: usize, end: usize) {
        let bg = self.cursor.pen.bg;
        let end = end.min(self.cols);
        if start >= end {
            return;
        }
        self.release_wide(row, start, end);
        let full = end == self.cols;
        let target = self.row_mut(row);
        Cell::erase(&mut target.cells[start..end], bg);
        if full {
            target.wrapped = false;
        }
    }

    fn erase_display(&mut self, mode: u16) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        let cols = self.cols;
        match mode {
            0 => {
                self.erase(row, col, cols);
                for r in row + 1..self.rows {
                    self.erase(r, 0, cols);
                }
            }
            1 => {
                for r in 0..row {
                    self.erase(r, 0, cols);
                }
                self.erase(row, 0, col + 1);
            }
            2 => {
                for r in 0..self.rows {
                    self.erase(r, 0, cols);
                }
                let top = self.image_cursor().top;
                self.image_store().clear_screen(top);
            }
            3 => {
                let grid = self.grid_mut();
                grid.evicted += grid.history.len();
                grid.history.clear();
                let first = grid.evicted as i64;
                self.image_store().forget_before(first);
                self.offset = 0;
            }
            _ => {}
        }
        self.cursor.pending_wrap = false;
    }

    fn move_to(&mut self, col: usize, row: usize) {
        let (top, bottom) = if self.cursor.origin {
            (self.top, self.bottom)
        } else {
            (0, self.rows - 1)
        };
        self.cursor.row = (top + row).min(bottom);
        self.cursor.col = col.min(self.cols - 1);
        self.cursor.pending_wrap = false;
    }

    fn move_rows(&mut self, down: bool, count: usize) {
        let row = self.cursor.row;
        self.cursor.row = if down {
            let limit = if row <= self.bottom {
                self.bottom
            } else {
                self.rows - 1
            };
            (row + count).min(limit)
        } else {
            let limit = if row >= self.top { self.top } else { 0 };
            row.saturating_sub(count).max(limit)
        };
        self.cursor.pending_wrap = false;
    }

    fn set_col(&mut self, col: usize) {
        self.cursor.col = col.min(self.cols - 1);
        self.cursor.pending_wrap = false;
    }

    fn tab(&mut self, count: usize) {
        for _ in 0..count {
            let next = (self.cursor.col + 1..self.cols).find(|c| self.tabs[*c]);
            self.set_col(next.unwrap_or(self.cols - 1));
        }
    }

    fn back_tab(&mut self, count: usize) {
        for _ in 0..count {
            let previous = (0..self.cursor.col).rev().find(|c| self.tabs[*c]);
            self.set_col(previous.unwrap_or(0));
        }
    }

    fn save_cursor(&mut self) {
        self.saved[usize::from(self.on_alt)] = self.cursor;
    }

    fn restore_cursor(&mut self) {
        self.cursor = self.saved[usize::from(self.on_alt)];
        self.modes.origin = self.cursor.origin;
    }

    fn switch_screen(&mut self, alt: bool, clear: bool) {
        self.offset = 0;
        if alt != self.on_alt {
            self.on_alt = alt;
            self.top = 0;
            self.bottom = self.rows - 1;
        }
        if alt && clear {
            self.graphics[1].clear();
            let bg = self.cursor.pen.bg;
            for row in &mut self.alt.rows {
                row.clear(bg);
            }
        }
    }

    fn set_mode(&mut self, private: bool, mode: u16, on: bool) {
        let modes = &mut self.modes;
        match (private, mode) {
            (false, 4) => modes.insert = on,
            (false, 20) => modes.newline = on,
            (true, 1) => modes.app_cursor = on,
            (true, 5) => modes.reverse = on,
            (true, 6) => {
                modes.origin = on;
                self.cursor.origin = on;
                self.move_to(0, 0);
            }
            (true, 7) => {
                modes.autowrap = on;
                if !on {
                    self.cursor.pending_wrap = false;
                }
            }
            (true, 12) => modes.cursor_blink = Some(on),
            (true, 25) => modes.cursor_visible = on,
            (true, 47 | 1047) => self.switch_screen(on, on && mode == 1047),
            (true, 1048) if on => self.save_cursor(),
            (true, 1048) => self.restore_cursor(),
            (true, 1049) if on => {
                if !self.on_alt {
                    self.save_cursor();
                }
                self.switch_screen(true, true);
            }
            (true, 1049) => {
                if self.on_alt {
                    self.switch_screen(false, false);
                    self.restore_cursor();
                }
            }
            (true, 1000) => modes.mouse = if on { MouseMode::Click } else { MouseMode::Off },
            (true, 1002) => modes.mouse = if on { MouseMode::Drag } else { MouseMode::Off },
            (true, 1003) => {
                modes.mouse = if on {
                    MouseMode::Motion
                } else {
                    MouseMode::Off
                }
            }
            (true, 80) => self.sixel_scrolling = !on,
            (true, 1004) => modes.focus_events = on,
            (true, 1006) => modes.mouse_sgr = on,
            (true, 1007) => modes.alternate_scroll = on,
            (true, 2004) => modes.bracketed_paste = on,
            (true, 2026) => modes.synchronized = on,
            (true, 2031) => modes.scheme_updates = on,
            (true, 2048) => {
                modes.resize_reports = on;
                if on {
                    self.report_size();
                }
            }
            _ => {}
        }
    }

    fn mode_state(&self, private: bool, mode: u16) -> u8 {
        let modes = &self.modes;
        let on = match (private, mode) {
            (false, 4) => modes.insert,
            (false, 20) => modes.newline,
            (true, 1) => modes.app_cursor,
            (true, 5) => modes.reverse,
            (true, 6) => modes.origin,
            (true, 7) => modes.autowrap,
            (true, 12) => modes.cursor_blink.unwrap_or(false),
            (true, 25) => modes.cursor_visible,
            (true, 47 | 1047 | 1049) => self.on_alt,
            (true, 1000) => modes.mouse == MouseMode::Click,
            (true, 1002) => modes.mouse == MouseMode::Drag,
            (true, 1003) => modes.mouse == MouseMode::Motion,
            (true, 80) => !self.sixel_scrolling,
            (true, 1004) => modes.focus_events,
            (true, 1006) => modes.mouse_sgr,
            (true, 1007) => modes.alternate_scroll,
            (true, 2004) => modes.bracketed_paste,
            (true, 2026) => modes.synchronized,
            (true, 2027) => return 3,
            (true, 2031) => modes.scheme_updates,
            (true, 2048) => modes.resize_reports,
            _ => return 0,
        };
        if on { 1 } else { 2 }
    }

    fn sgr(&mut self, params: &Params) {
        if params.is_empty() {
            self.cursor.pen.clear();
            return;
        }
        let mut index = 0;
        while index < params.len() {
            let code = params.get(index, 0);
            let mut next = index + 1;
            while params.is_sub(next) {
                next += 1;
            }
            let pen = &mut self.cursor.pen;
            match code {
                0 => pen.clear(),
                1 => pen.flags |= Flags::BOLD,
                2 => pen.flags |= Flags::DIM,
                3 => pen.flags |= Flags::ITALIC,
                4 | 21 => {
                    let style = if code == 21 {
                        2
                    } else if params.is_sub(index + 1) {
                        params.get(index + 1, 1)
                    } else {
                        1
                    };
                    pen.flags.remove(Flags::UNDERLINES);
                    pen.flags |= match style {
                        0 => Flags::default(),
                        2 => Flags::DOUBLE,
                        3 => Flags::CURLY,
                        4 => Flags::DOTTED,
                        5 => Flags::DASHED,
                        _ => Flags::UNDERLINE,
                    };
                }
                7 => pen.flags |= Flags::INVERSE,
                8 => pen.flags |= Flags::HIDDEN,
                9 => pen.flags |= Flags::STRIKE,
                22 => pen.flags.remove(Flags::BOLD | Flags::DIM),
                23 => pen.flags.remove(Flags::ITALIC),
                24 => pen.flags.remove(Flags::UNDERLINES),
                53 => pen.flags |= Flags::OVERLINE,
                55 => pen.flags.remove(Flags::OVERLINE),
                59 => pen.underline = Color::Default,
                27 => pen.flags.remove(Flags::INVERSE),
                28 => pen.flags.remove(Flags::HIDDEN),
                29 => pen.flags.remove(Flags::STRIKE),
                30..=37 => pen.fg = Color::Indexed((code - 30) as u8),
                39 => pen.fg = Color::Default,
                40..=47 => pen.bg = Color::Indexed((code - 40) as u8),
                49 => pen.bg = Color::Default,
                90..=97 => pen.fg = Color::Indexed((code - 82) as u8),
                100..=107 => pen.bg = Color::Indexed((code - 92) as u8),
                38 | 48 | 58 => {
                    let (color, end) = extended_color(params, index, next);
                    next = end;
                    match (code, color) {
                        (38, Some(color)) => pen.fg = color,
                        (48, Some(color)) => pen.bg = color,
                        (58, Some(color)) => pen.underline = color,
                        _ => {}
                    }
                }
                _ => {}
            }
            index = next;
        }
    }

    fn reset(&mut self) {
        let limit = self.main.limit;
        self.main = Grid::new(self.cols, self.rows, limit);
        self.alt = Grid::new(self.cols, self.rows, 0);
        self.on_alt = false;
        self.cursor = Cursor::default();
        self.saved = [Cursor::default(); 2];
        self.shape = None;
        self.modes = Modes::default();
        self.top = 0;
        self.bottom = self.rows - 1;
        self.tabs = default_tabs(self.cols);
        self.last = None;
        self.offset = 0;
        self.overrides = ColorOverrides::default();
        self.keyboard = [Vec::new(), Vec::new()];
        self.titles.clear();
        self.graphics = Default::default();
        self.sixel_scrolling = true;
        self.line = None;
    }

    fn line_report(&mut self, value: &str) {
        let mut fields = value.split(';');
        let kind = fields.next();
        let mut number = || fields.next()?.parse().ok();
        self.line = number().zip(number()).filter(|_| kind != Some("end"));
        if matches!(kind, Some("edited" | "refused")) {
            self.events.push(Event::LineEdited(kind == Some("edited")));
        }
    }

    fn device_status(&mut self, private: u8, code: u16) {
        match (private, code) {
            (0, 5) => self.reply("\x1b[0n"),
            (0 | b'?', 6) => {
                let top = if self.cursor.origin { self.top } else { 0 };
                let row = self.cursor.row.saturating_sub(top) + 1;
                let col = self.cursor.col + 1;
                let mark = if private == b'?' { "?" } else { "" };
                self.reply(&format!("\x1b[{mark}{row};{col}R"));
            }
            (b'?', 996) => self.report_scheme(),
            _ => {}
        }
    }

    fn sixel_report(&mut self, params: &Params) {
        let item = params.get(0, 0);
        let (width, height) = self.pixels;
        match (item, params.get(1, 0)) {
            (1, 1..=4) => self.reply("\x1b[?1;0;1024S"),
            (2, 1..=4) => self.reply(&format!("\x1b[?2;0;{width};{height}S")),
            _ => self.reply(&format!("\x1b[?{item};1S")),
        }
    }

    fn window_report(&mut self, code: u16) {
        let (width, height) = self.pixels;
        let (cols, rows) = (self.cols, self.rows);
        match code {
            14 => self.reply(&format!("\x1b[4;{height};{width}t")),
            16 => self.reply(&format!(
                "\x1b[6;{};{}t",
                height / rows as u32,
                width / cols as u32
            )),
            18 => self.reply(&format!("\x1b[8;{rows};{cols}t")),
            22 if self.titles.len() < TITLE_STACK => self.titles.push(self.title.clone()),
            23 => {
                if let Some(title) = self.titles.pop() {
                    self.title = title;
                }
            }
            _ => {}
        }
    }
}

fn extended_color(params: &Params, index: usize, group_end: usize) -> (Option<Color>, usize) {
    let byte = |i: usize| params.get(i, 0).min(255) as u8;
    if group_end > index + 1 {
        let color = match params.get(index + 1, 0) {
            5 => Some(Color::Indexed(byte(index + 2))),
            2 => {
                let first = if group_end - index >= 6 {
                    index + 3
                } else {
                    index + 2
                };
                Some(Color::Rgb(byte(first), byte(first + 1), byte(first + 2)))
            }
            _ => None,
        };
        return (color, group_end);
    }
    match params.get(index + 1, 0) {
        5 => (Some(Color::Indexed(byte(index + 2))), index + 3),
        2 => (
            Some(Color::Rgb(
                byte(index + 2),
                byte(index + 3),
                byte(index + 4),
            )),
            index + 5,
        ),
        _ => (None, index + 1),
    }
}

impl Perform for Screen {
    fn print_ascii(&mut self, text: &[u8]) {
        let drawing = self.cursor.line_drawing[self.cursor.charset];
        if drawing || self.modes.insert {
            for byte in text {
                let ch = if drawing {
                    line_drawing(*byte)
                } else {
                    char::from(*byte)
                };
                self.put(ch, 1);
            }
            return;
        }
        self.joinable = true;
        let mut rest = text;
        while !rest.is_empty() {
            if self.cursor.pending_wrap && self.modes.autowrap {
                self.wrap();
            }
            let (row, col, pen) = (self.cursor.row, self.cursor.col, self.cursor.pen);
            let count = rest.len().min(self.cols - col);
            self.release_wide(row, col, col + count);
            let cells = &mut self.row_mut(row).cells[col..col + count];
            for (cell, byte) in cells.iter_mut().zip(rest) {
                pen.write(cell, char::from(*byte), pen.flags);
            }
            self.advance_cursor(count);
            rest = &rest[count..];
        }
        self.last = text.last().map(|b| char::from(*b));
    }

    fn print(&mut self, ch: char) {
        if self.joins_previous(ch) {
            self.combine(ch);
            return;
        }
        self.joinable = true;
        match ch.width() {
            None => {}
            Some(0) => self.combine(ch),
            Some(width) => self.put(ch, width),
        }
    }

    fn control(&mut self, byte: u8) {
        self.joinable = false;
        match byte {
            0x07 if !self.events.contains(&Event::Bell) => self.events.push(Event::Bell),
            0x08 => {
                self.cursor.col = self.cursor.col.saturating_sub(1);
                self.cursor.pending_wrap = false;
            }
            0x09 => self.tab(1),
            0x0a..=0x0c => {
                self.index();
                if self.modes.newline {
                    self.cursor.col = 0;
                }
            }
            0x0d => self.set_col(0),
            0x0e => self.cursor.charset = 1,
            0x0f => self.cursor.charset = 0,
            _ => {}
        }
    }

    fn escape(&mut self, intermediate: u8, byte: u8) {
        self.joinable = false;
        match (intermediate, byte) {
            (0, b'7') => self.save_cursor(),
            (0, b'8') => self.restore_cursor(),
            (0, b'D') => self.index(),
            (0, b'E') => {
                self.index();
                self.cursor.col = 0;
            }
            (0, b'H') => self.tabs[self.cursor.col] = true,
            (0, b'M') => self.reverse_index(),
            (0, b'c') => self.reset(),
            (0, b'=') => self.modes.app_keypad = true,
            (0, b'>') => self.modes.app_keypad = false,
            (b'(', _) => self.cursor.line_drawing[0] = byte == b'0',
            (b')', _) => self.cursor.line_drawing[1] = byte == b'0',
            (b'#', b'8') => {
                self.top = 0;
                self.bottom = self.rows - 1;
                self.move_to(0, 0);
                for row in &mut self.grid_mut().rows {
                    row.wrapped = false;
                    row.cells.fill(Cell {
                        ch: 'E',
                        ..Cell::default()
                    });
                }
            }
            _ => {}
        }
    }

    fn csi(&mut self, private: u8, intermediate: u8, params: &Params, byte: u8) {
        if byte != b'm' {
            self.joinable = false;
        }
        let count = params.count(0);
        match (private, intermediate, byte) {
            (0, 0, b'A') => self.move_rows(false, count),
            (0, 0, b'B' | b'e') => self.move_rows(true, count),
            (0, 0, b'C' | b'a') => self.set_col(self.cursor.col + count),
            (0, 0, b'D') => self.set_col(self.cursor.col.saturating_sub(count)),
            (0, 0, b'E') => {
                self.move_rows(true, count);
                self.cursor.col = 0;
            }
            (0, 0, b'F') => {
                self.move_rows(false, count);
                self.cursor.col = 0;
            }
            (0, 0, b'G' | b'`') => self.set_col(count - 1),
            (0, 0, b'd') => self.move_to(self.cursor.col, count - 1),
            (0, 0, b'H' | b'f') => self.move_to(params.count(1) - 1, count - 1),
            (0, 0, b'I') => self.tab(count),
            (0, 0, b'Z') => self.back_tab(count),
            (0 | b'?', 0, b'J') => self.erase_display(params.get(0, 0)),
            (0 | b'?', 0, b'K') => {
                let (row, col) = (self.cursor.row, self.cursor.col);
                match params.get(0, 0) {
                    0 => self.erase(row, col, self.cols),
                    1 => self.erase(row, 0, col + 1),
                    2 => self.erase(row, 0, self.cols),
                    _ => {}
                }
                self.cursor.pending_wrap = false;
            }
            (0, 0, b'L') if (self.top..=self.bottom).contains(&self.cursor.row) => {
                self.scroll_down(self.cursor.row, count);
                self.set_col(0);
            }
            (0, 0, b'M') if (self.top..=self.bottom).contains(&self.cursor.row) => {
                let (row, bottom) = (self.cursor.row, self.bottom);
                let (cols, bg) = (self.cols, self.cursor.pen.bg);
                self.move_images_up(row, count, false);
                let grid = self.grid_mut();
                let limit = std::mem::take(&mut grid.limit);
                grid.scroll_up(row, bottom, count, cols, bg);
                grid.limit = limit;
                self.set_col(0);
            }
            (0, 0, b'P') => self.delete_chars(count),
            (0, 0, b'@') => {
                self.insert_blanks(count);
                self.cursor.pending_wrap = false;
            }
            (0, 0, b'X') => {
                let (row, col) = (self.cursor.row, self.cursor.col);
                self.erase(row, col, col + count);
                self.cursor.pending_wrap = false;
            }
            (b'?', 0, b'S') => self.sixel_report(params),
            (0, 0, b'S') => self.scroll_up(self.top, count),
            (0, 0, b'T') => self.scroll_down(self.top, count),
            (0, 0, b'b') => {
                if let Some(ch) = self.last {
                    for _ in 0..count.min(self.cols * self.rows) {
                        self.print(ch);
                    }
                }
            }
            (0, 0, b'r') => {
                let top = count - 1;
                let bottom = match params.get(1, 0) {
                    0 => self.rows,
                    bottom => usize::from(bottom).min(self.rows),
                } - 1;
                if top < bottom {
                    self.top = top;
                    self.bottom = bottom;
                    self.move_to(0, 0);
                }
            }
            (0, 0, b's') => self.save_cursor(),
            (0, 0, b'u') => self.restore_cursor(),
            (b'<'..=b'?', 0, b'u') => self.keyboard_mode(private, params),
            (0 | b'?', 0, b'h' | b'l') => {
                for index in 0..params.len() {
                    self.set_mode(private == b'?', params.get(index, 0), byte == b'h');
                }
            }
            (0 | b'?', b'$', b'p') => {
                let mode = params.get(0, 0);
                let state = self.mode_state(private == b'?', mode);
                let mark = if private == b'?' { "?" } else { "" };
                self.reply(&format!("\x1b[{mark}{mode};{state}$y"));
            }
            (0, 0, b'm') => self.sgr(params),
            (0 | b'?', 0, b'n') => self.device_status(private, params.get(0, 0)),
            (0, 0, b'c') if params.get(0, 0) == 0 => self.reply("\x1b[?62;4;22c"),
            (b'>', 0, b'c') if params.get(0, 0) == 0 => self.reply("\x1b[>1;1;0c"),
            (b'>', 0, b'q') if params.get(0, 0) == 0 => self.reply(concat!(
                "\x1bP>|zestterm ",
                env!("CARGO_PKG_VERSION"),
                "\x1b\\"
            )),
            (0, b' ', b'q') => {
                let style = params.get(0, 0);
                self.shape = match style {
                    1 | 2 => Some(CursorShape::Block),
                    3 | 4 => Some(CursorShape::Underline),
                    5 | 6 => Some(CursorShape::Bar),
                    _ => None,
                };
                self.modes.cursor_blink = self.shape.map(|_| style % 2 == 1);
            }
            (0, b'!', b'p') => {
                self.modes = Modes {
                    mouse: self.modes.mouse,
                    mouse_sgr: self.modes.mouse_sgr,
                    ..Modes::default()
                };
                self.top = 0;
                self.bottom = self.rows - 1;
                self.cursor.pen = Pen::default();
                self.cursor.origin = false;
                self.cursor.line_drawing = [false; 2];
                self.cursor.charset = 0;
                self.shape = None;
            }
            (0, 0, b'g') => match params.get(0, 0) {
                0 => self.tabs[self.cursor.col] = false,
                3 => self.tabs.fill(false),
                _ => {}
            },
            (0, 0, b't') => self.window_report(params.get(0, 0)),
            _ => {}
        }
    }

    fn osc(&mut self, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        let (code, value) = text.split_once(';').unwrap_or((&text, ""));
        match code {
            "0" | "2" => {
                self.title = value
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(256)
                    .collect();
            }
            "4" => self.palette_command(value),
            "8" => self.set_link(value),
            "9" if !value.starts_with("4;") => self.notify("", value),
            "10" => self.special_color(10, value),
            "11" => self.special_color(11, value),
            "12" => self.special_color(12, value),
            "52" => self.clipboard(value),
            "1337" if value == "ReportCellSize" => {
                let (width, height) = self.image_cursor().cell;
                self.reply(&format!(
                    "\x1b]1337;ReportCellSize={height:.1};{width:.1}\x1b\\"
                ));
            }
            "1337" => {
                let cursor = self.image_cursor();
                let advance = self.image_store().iterm(value, cursor);
                self.after_image(advance, true);
            }
            "7877" => self.line_report(value),
            "104" if value.is_empty() => self.overrides.palette.clear(),
            "104" => {
                for index in value.split(';').filter_map(|i| i.parse().ok()) {
                    self.overrides.palette.remove(&index);
                }
            }
            "110" => self.overrides.foreground = None,
            "111" => self.overrides.background = None,
            "112" => self.overrides.cursor = None,
            "777" => {
                if let Some(rest) = value.strip_prefix("notify;") {
                    let (title, body) = rest.split_once(';').unwrap_or(("", rest));
                    self.notify(title, body);
                }
            }
            _ => {}
        }
    }

    fn dcs(&mut self, data: &[u8]) {
        let header = data
            .iter()
            .take_while(|b| b.is_ascii_digit() || **b == b';')
            .count();
        if data.get(header) == Some(&b'q') {
            let mut cursor = self.image_cursor();
            if !self.sixel_scrolling {
                cursor.line = cursor.top;
                cursor.col = 0;
            }
            let advance = self.image_store().sixel(&data[header + 1..], cursor);
            if self.sixel_scrolling {
                self.after_image(advance, false);
            }
            return;
        }
        let text = String::from_utf8_lossy(data);
        if let Some(request) = text.strip_prefix("$q") {
            self.status_string(request);
        } else if text.starts_with("+q") {
            self.reply("\x1bP0+r\x1b\\");
        }
    }

    fn apc(&mut self, data: &[u8]) {
        let cursor = self.image_cursor();
        let outcome = match data.split_first() {
            Some((b'G', rest)) => self.image_store().kitty(rest, cursor),
            Some((b'Z', rest)) => self.image_store().zest(rest, cursor),
            _ => return,
        };
        if let Some(reply) = outcome.reply {
            self.reply(&reply);
        }
        self.after_image(outcome.advance, true);
    }
}
