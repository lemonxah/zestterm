use unicode_width::UnicodeWidthChar;

use crate::cell::{Cell, Color, Flags};
use crate::grid::{Grid, Row};
use crate::parser::{Params, Parser, Perform};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseMode {
    #[default]
    Off,
    Click,
    Drag,
    Motion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub autowrap: bool,
    pub origin: bool,
    pub insert: bool,
    pub newline: bool,
    pub cursor_visible: bool,
    pub cursor_blink: bool,
    pub reverse: bool,
    pub mouse: MouseMode,
    pub mouse_sgr: bool,
    pub focus_events: bool,
    pub alternate_scroll: bool,
    pub bracketed_paste: bool,
    pub synchronized: bool,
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
            cursor_blink: false,
            reverse: false,
            mouse: MouseMode::Off,
            mouse_sgr: false,
            focus_events: false,
            alternate_scroll: true,
            bracketed_paste: false,
            synchronized: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorView {
    pub col: usize,
    pub row: usize,
    pub shape: CursorShape,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Pen {
    fg: Color,
    bg: Color,
    flags: Flags,
}

#[derive(Clone, Copy, Debug, Default)]
struct Cursor {
    col: usize,
    row: usize,
    pending_wrap: bool,
    pen: Pen,
    line_drawing: [bool; 2],
    charset: usize,
    origin: bool,
}

pub struct Terminal {
    parser: Parser,
    screen: Screen,
}

struct Screen {
    cols: usize,
    rows: usize,
    pixels: (u32, u32),
    main: Grid,
    alt: Grid,
    on_alt: bool,
    cursor: Cursor,
    saved: [Cursor; 2],
    shape: CursorShape,
    modes: Modes,
    top: usize,
    bottom: usize,
    tabs: Vec<bool>,
    last: Option<char>,
    title: String,
    offset: usize,
    replies: Vec<u8>,
    foreground: (u8, u8, u8),
    background: (u8, u8, u8),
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
                shape: CursorShape::Block,
                modes: Modes::default(),
                top: 0,
                bottom: rows - 1,
                tabs: default_tabs(cols),
                last: None,
                title: String::new(),
                offset: 0,
                replies: Vec::new(),
                foreground: (235, 235, 235),
                background: (0, 0, 0),
            },
        }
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
    }

    pub fn set_default_colors(&mut self, foreground: (u8, u8, u8), background: (u8, u8, u8)) {
        self.screen.foreground = foreground;
        self.screen.background = background;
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

    pub fn cursor_position(&self) -> (usize, usize) {
        (self.screen.cursor.col, self.screen.cursor.row)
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
        let (col, row) = self.main.reflow(cols, rows, position);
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

    fn reply(&mut self, text: &str) {
        self.replies.extend_from_slice(text.as_bytes());
    }

    fn scroll_up(&mut self, top: usize, count: usize) {
        let (bottom, cols, bg) = (self.bottom, self.cols, self.cursor.pen.bg);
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

    fn scroll_down(&mut self, top: usize, count: usize) {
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

    fn release_wide(&mut self, row: usize, start: usize, end: usize) {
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
        let mut cell = Cell {
            ch,
            combining: None,
            fg: pen.fg,
            bg: pen.bg,
            flags: pen.flags,
        };
        if width == 2 {
            cells[col + 1] = Cell {
                ch: ' ',
                flags: pen.flags | Flags::WIDE_SPACER,
                ..cell.clone()
            };
            cell.flags |= Flags::WIDE;
        }
        cells[col] = cell;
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
        let (row, mut col) = (self.cursor.row, self.cursor.col);
        if !self.cursor.pending_wrap {
            if col == 0 {
                return;
            }
            col -= 1;
        }
        let cells = &mut self.row_mut(row).cells;
        if col > 0 && cells[col].flags.contains(Flags::WIDE_SPACER) {
            col -= 1;
        }
        cells[col].push_combining(ch);
    }

    fn insert_blanks(&mut self, count: usize) {
        let (row, col, bg) = (self.cursor.row, self.cursor.col, self.cursor.pen.bg);
        let count = count.min(self.cols - col);
        self.release_wide(row, col, col);
        let cols = self.cols;
        let cells = &mut self.row_mut(row).cells;
        cells[col..].rotate_right(count);
        cells[col..col + count].fill(Cell::blank(bg));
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
        cells[start..].fill(Cell::blank(bg));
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
        target.cells[start..end].fill(Cell::blank(bg));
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
            }
            3 => {
                self.grid_mut().history.clear();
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
            (true, 12) => modes.cursor_blink = on,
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
            (true, 1004) => modes.focus_events = on,
            (true, 1006) => modes.mouse_sgr = on,
            (true, 1007) => modes.alternate_scroll = on,
            (true, 2004) => modes.bracketed_paste = on,
            (true, 2026) => modes.synchronized = on,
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
            (true, 12) => modes.cursor_blink,
            (true, 25) => modes.cursor_visible,
            (true, 47 | 1047 | 1049) => self.on_alt,
            (true, 1000) => modes.mouse == MouseMode::Click,
            (true, 1002) => modes.mouse == MouseMode::Drag,
            (true, 1003) => modes.mouse == MouseMode::Motion,
            (true, 1004) => modes.focus_events,
            (true, 1006) => modes.mouse_sgr,
            (true, 1007) => modes.alternate_scroll,
            (true, 2004) => modes.bracketed_paste,
            (true, 2026) => modes.synchronized,
            _ => return 0,
        };
        if on { 1 } else { 2 }
    }

    fn sgr(&mut self, params: &Params) {
        if params.is_empty() {
            self.cursor.pen = Pen::default();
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
                0 => *pen = Pen::default(),
                1 => pen.flags |= Flags::BOLD,
                2 => pen.flags |= Flags::DIM,
                3 => pen.flags |= Flags::ITALIC,
                4 if params.is_sub(index + 1) && params.get(index + 1, 1) == 0 => {
                    pen.flags.remove(Flags::UNDERLINE);
                }
                4 | 21 => pen.flags |= Flags::UNDERLINE,
                7 => pen.flags |= Flags::INVERSE,
                8 => pen.flags |= Flags::HIDDEN,
                9 => pen.flags |= Flags::STRIKE,
                22 => pen.flags.remove(Flags::BOLD | Flags::DIM),
                23 => pen.flags.remove(Flags::ITALIC),
                24 => pen.flags.remove(Flags::UNDERLINE),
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
        self.shape = CursorShape::Block;
        self.modes = Modes::default();
        self.top = 0;
        self.bottom = self.rows - 1;
        self.tabs = default_tabs(self.cols);
        self.last = None;
        self.offset = 0;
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
            _ => {}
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
                *cell = Cell {
                    ch: char::from(*byte),
                    combining: None,
                    fg: pen.fg,
                    bg: pen.bg,
                    flags: pen.flags,
                };
            }
            self.advance_cursor(count);
            rest = &rest[count..];
        }
        self.last = text.last().map(|b| char::from(*b));
    }

    fn print(&mut self, ch: char) {
        match ch.width() {
            None => {}
            Some(0) => self.combine(ch),
            Some(width) => self.put(ch, width),
        }
    }

    fn control(&mut self, byte: u8) {
        match byte {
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
            (0, 0, b'c') if params.get(0, 0) == 0 => self.reply("\x1b[?62;22c"),
            (b'>', 0, b'c') if params.get(0, 0) == 0 => self.reply("\x1b[>1;1;0c"),
            (b'>', 0, b'q') if params.get(0, 0) == 0 => self.reply(concat!(
                "\x1bP>|zestterm ",
                env!("CARGO_PKG_VERSION"),
                "\x1b\\"
            )),
            (0, b' ', b'q') => {
                let style = params.get(0, 0);
                self.shape = match style {
                    3 | 4 => CursorShape::Underline,
                    5 | 6 => CursorShape::Bar,
                    _ => CursorShape::Block,
                };
                self.modes.cursor_blink = matches!(style, 1 | 3 | 5);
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
                self.shape = CursorShape::Block;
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
            "10" | "11" | "12" if value == "?" => {
                let (r, g, b) = if code == "11" {
                    self.background
                } else {
                    self.foreground
                };
                self.reply(&format!(
                    "\x1b]{code};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\"
                ));
            }
            _ => {}
        }
    }

    fn dcs(&mut self, _data: &[u8]) {}

    fn apc(&mut self, _data: &[u8]) {}
}
