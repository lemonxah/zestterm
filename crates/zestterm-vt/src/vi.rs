use crate::cell::Flags;
use crate::terminal::{Point, Terminal};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionKind {
    Char,
    Line,
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub kind: SelectionKind,
    pub anchor: Point,
    pub head: Point,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViKey {
    Char(char),
    Ctrl(char),
    Enter,
    Escape,
    Backspace,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViAction {
    None,
    Yank(String),
    Exit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Empty,
    Blank,
    Word,
    Punctuation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Find {
    target: char,
    forward: bool,
    till: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    None,
    G,
    Z,
    Yank,
    Inner,
    Find { forward: bool, till: bool },
}

#[derive(Clone, Debug)]
struct Prompt {
    text: String,
    forward: bool,
    origin: Point,
}

#[derive(Clone, Debug)]
struct Search {
    pattern: String,
    forward: bool,
}

#[derive(Clone, Debug)]
pub struct ViMode {
    cursor: Point,
    goal: Option<usize>,
    visual: Option<(SelectionKind, Point)>,
    pending: Pending,
    count: Option<usize>,
    find: Option<Find>,
    prompt: Option<Prompt>,
    search: Option<Search>,
    position: Option<(usize, usize)>,
}

fn is_spacer(term: &Terminal, point: Point) -> bool {
    term.line(point.line)
        .and_then(|row| row.cells.get(point.col))
        .is_some_and(|cell| cell.flags.contains(Flags::WIDE_SPACER))
}

fn length(term: &Terminal, line: usize) -> usize {
    term.line(line).map_or(0, |row| {
        if row.wrapped {
            row.cells.len() - usize::from(row.cells.last().is_some_and(|c| c.is_gap()))
        } else {
            row.used()
        }
    })
}

fn wrapped(term: &Terminal, line: usize) -> bool {
    term.line(line).is_some_and(|row| row.wrapped)
}

fn char_at(term: &Terminal, point: Point) -> Option<char> {
    term.line(point.line)?.cells.get(point.col).map(|c| c.ch)
}

fn class(term: &Terminal, point: Point, big: bool) -> Class {
    if length(term, point.line) == 0 {
        return Class::Empty;
    }
    match char_at(term, point) {
        None => Class::Blank,
        Some(c) if c.is_whitespace() => Class::Blank,
        Some(c) if big || c.is_alphanumeric() || c == '_' => Class::Word,
        Some(_) => Class::Punctuation,
    }
}

fn snap(term: &Terminal, mut point: Point) -> Point {
    while point.col > 0 && is_spacer(term, point) {
        point.col -= 1;
    }
    point
}

fn next(term: &Terminal, point: Point) -> Option<(Point, bool)> {
    let mut col = point.col + 1;
    while is_spacer(term, Point { col, ..point }) {
        col += 1;
    }
    if col < length(term, point.line) {
        return Some((Point { col, ..point }, false));
    }
    let line = point.line + 1;
    (line <= term.last_line()).then(|| (Point { line, col: 0 }, !wrapped(term, point.line)))
}

fn previous(term: &Terminal, point: Point) -> Option<(Point, bool)> {
    if point.col > 0 {
        let col = point.col - 1;
        return Some((snap(term, Point { col, ..point }), false));
    }
    let line = point
        .line
        .checked_sub(1)
        .filter(|l| *l >= term.first_line())?;
    let col = length(term, line).saturating_sub(1);
    Some((snap(term, Point { line, col }), !wrapped(term, line)))
}

fn word_forward(term: &Terminal, start: Point, big: bool) -> Point {
    let kind = class(term, start, big);
    let mut point = start;
    loop {
        let Some((after, broke)) = next(term, point) else {
            return point;
        };
        point = after;
        if broke || kind == Class::Blank || class(term, point, big) != kind {
            break;
        }
    }
    while class(term, point, big) == Class::Blank {
        let Some((after, _)) = next(term, point) else {
            break;
        };
        point = after;
    }
    point
}

fn word_end(term: &Terminal, start: Point, big: bool) -> Point {
    let Some((mut point, _)) = next(term, start) else {
        return start;
    };
    while matches!(class(term, point, big), Class::Blank | Class::Empty) {
        let Some((after, _)) = next(term, point) else {
            return point;
        };
        point = after;
    }
    run_edge(term, point, big, next)
}

fn word_back(term: &Terminal, start: Point, big: bool) -> Point {
    let Some((mut point, _)) = previous(term, start) else {
        return start;
    };
    while class(term, point, big) == Class::Blank {
        let Some((before, _)) = previous(term, point) else {
            return point;
        };
        point = before;
    }
    run_edge(term, point, big, previous)
}

fn word_end_back(term: &Terminal, start: Point, big: bool) -> Point {
    let edge = run_edge(term, start, big, previous);
    let Some((mut point, _)) = previous(term, edge) else {
        return edge;
    };
    while class(term, point, big) == Class::Blank {
        let Some((before, _)) = previous(term, point) else {
            break;
        };
        point = before;
    }
    point
}

fn run_edge(
    term: &Terminal,
    start: Point,
    big: bool,
    step: fn(&Terminal, Point) -> Option<(Point, bool)>,
) -> Point {
    let kind = class(term, start, big);
    let mut point = start;
    while let Some((after, broke)) = step(term, point) {
        if broke || class(term, after, big) != kind {
            break;
        }
        point = after;
    }
    point
}

pub fn word_at(term: &Terminal, point: Point) -> (Point, Point) {
    let point = snap(term, point);
    if point.col >= length(term, point.line) {
        return (point, point);
    }
    (
        run_edge(term, point, false, previous),
        run_edge(term, point, false, next),
    )
}

fn web_address(text: &str) -> bool {
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| text.len() > scheme.len() && text.starts_with(scheme))
}

pub fn link_at(term: &Terminal, point: Point) -> Option<(String, Point, Point)> {
    let point = snap(term, point);
    let cell = term.line(point.line)?.cells.get(point.col)?;
    if cell.link != 0 {
        let same = |p: Point| {
            term.line(p.line)
                .and_then(|row| row.cells.get(p.col))
                .is_some_and(|c| c.link == cell.link)
        };
        let uri = term.link(cell.link).filter(|uri| web_address(uri))?;
        let edge = |step: fn(&Terminal, Point) -> Option<(Point, bool)>| {
            let mut edge = point;
            while let Some((after, broke)) = step(term, edge) {
                if broke || !same(after) {
                    break;
                }
                edge = after;
            }
            edge
        };
        return Some((uri.to_owned(), edge(previous), edge(next)));
    }
    if cell.ch.is_whitespace() {
        return None;
    }
    let start = run_edge_big(term, point, previous);
    let end = run_edge_big(term, point, next);
    let mut cells = Vec::new();
    let mut at = start;
    loop {
        cells.push((char_at(term, at)?, at));
        if at == end {
            break;
        }
        at = next(term, at)?.0;
    }
    let text: String = cells.iter().map(|(c, _)| c).collect();
    let offset = ["https://", "http://", "mailto:"]
        .iter()
        .filter_map(|scheme| text.find(scheme))
        .min()?;
    let first = text[..offset].chars().count();
    let mut count = text[offset..]
        .chars()
        .take_while(|c| !matches!(c, '"' | '\'' | '<' | '>' | '`' | '│' | '|'))
        .count();
    let found: Vec<char> = text[offset..].chars().take(count).collect();
    while count > 0 {
        let last = found[count - 1];
        let unbalanced = |open: char| {
            let count_of = |c: char| found[..count].iter().filter(|x| **x == c).count();
            count_of(last) > count_of(open)
        };
        let trim = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => unbalanced('('),
            ']' => unbalanced('['),
            '}' => unbalanced('{'),
            _ => false,
        };
        if !trim {
            break;
        }
        count -= 1;
    }
    let uri: String = found[..count].iter().collect();
    let (start, end) = (cells[first].1, cells[(first + count).checked_sub(1)?].1);
    (web_address(&uri) && start <= point && point <= end).then_some((uri, start, end))
}

fn run_edge_big(
    term: &Terminal,
    start: Point,
    step: fn(&Terminal, Point) -> Option<(Point, bool)>,
) -> Point {
    run_edge(term, start, true, step)
}

fn logical_start(term: &Terminal, mut line: usize) -> usize {
    while line > term.first_line() && wrapped(term, line - 1) {
        line -= 1;
    }
    line
}

fn logical_end(term: &Terminal, mut line: usize) -> usize {
    while wrapped(term, line) && term.line(line + 1).is_some() {
        line += 1;
    }
    line
}

impl Selection {
    pub fn bounds(&self, term: &Terminal) -> (Point, Point) {
        let (start, end) = if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        };
        match self.kind {
            SelectionKind::Char => (start, end),
            SelectionKind::Line => (
                Point {
                    line: logical_start(term, start.line),
                    col: 0,
                },
                Point {
                    line: logical_end(term, end.line),
                    col: term.cols() - 1,
                },
            ),
            SelectionKind::Block => (
                Point {
                    line: start.line,
                    col: start.col.min(end.col),
                },
                Point {
                    line: end.line,
                    col: start.col.max(end.col),
                },
            ),
        }
    }

    pub fn columns(&self, term: &Terminal, line: usize) -> Option<(usize, usize)> {
        let (start, end) = self.bounds(term);
        if line < start.line || line > end.line {
            return None;
        }
        if self.kind == SelectionKind::Block {
            return Some((start.col, end.col));
        }
        let first = if line == start.line { start.col } else { 0 };
        let last = if line == end.line {
            end.col
        } else {
            term.cols() - 1
        };
        Some((first, last))
    }

    pub fn text(&self, term: &Terminal) -> String {
        let (start, end) = self.bounds(term);
        let mut text = String::new();
        for line in start.line..=end.line {
            let (Some(row), Some((first, last))) = (term.line(line), self.columns(term, line))
            else {
                continue;
            };
            let joins = row.wrapped && self.kind != SelectionKind::Block && line < end.line;
            let limit = if joins { row.cells.len() } else { row.used() };
            for cell in row.cells.iter().take(limit.min(last + 1)).skip(first) {
                if cell.flags.contains(Flags::WIDE_SPACER) {
                    continue;
                }
                text.push(cell.ch);
                text.push_str(cell.combining());
            }
            if !joins && (line < end.line || self.kind == SelectionKind::Line) {
                text.push('\n');
            }
        }
        text
    }
}

fn fold(c: char, exact: bool) -> char {
    if exact {
        c
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

fn find_matches(term: &Terminal, pattern: &str, from: usize, to: usize) -> Vec<(Point, Point)> {
    let exact = pattern.chars().any(char::is_uppercase);
    let needle: Vec<char> = pattern.chars().map(|c| fold(c, exact)).collect();
    let mut found = Vec::new();
    if needle.is_empty() {
        return found;
    }
    let mut text: Vec<(char, Point)> = Vec::new();
    let mut line = logical_start(term, from);
    let end = logical_end(term, to);
    while line <= end {
        let Some(row) = term.line(line) else { break };
        text.extend(
            row.cells
                .iter()
                .take(length(term, line))
                .enumerate()
                .filter(|(_, cell)| !cell.flags.contains(Flags::WIDE_SPACER))
                .map(|(col, cell)| (fold(cell.ch, exact), Point { line, col })),
        );
        if !row.wrapped || line == end {
            let mut index = 0;
            while index + needle.len() <= text.len() {
                let window = &text[index..index + needle.len()];
                if window.iter().map(|(c, _)| c).eq(needle.iter()) {
                    found.push((window[0].1, window[needle.len() - 1].1));
                    index += needle.len();
                } else {
                    index += 1;
                }
            }
            text.clear();
        }
        line += 1;
    }
    found
}

impl ViMode {
    pub fn new(term: &Terminal) -> Self {
        let (col, row) = term.cursor_position();
        let line = (term.screen_top() + row).min(term.view_top() + term.rows() - 1);
        let mut vi = Self {
            cursor: Point { line, col },
            goal: None,
            visual: None,
            pending: Pending::None,
            count: None,
            find: None,
            prompt: None,
            search: None,
            position: None,
        };
        vi.clamp(term);
        vi
    }

    pub fn cursor(&self) -> Point {
        self.cursor
    }

    pub fn prompt(&self) -> Option<(char, &str)> {
        self.prompt
            .as_ref()
            .map(|p| (if p.forward { '/' } else { '?' }, p.text.as_str()))
    }

    pub fn pattern(&self) -> Option<&str> {
        self.prompt
            .as_ref()
            .map(|p| p.text.as_str())
            .or(self.search.as_ref().map(|s| s.pattern.as_str()))
            .filter(|p| !p.is_empty())
    }

    pub fn match_position(&self) -> Option<(usize, usize)> {
        self.position
    }

    pub fn label(&self) -> &'static str {
        match self.visual {
            _ if self.prompt.is_some() => "SEARCH",
            None => "NORMAL",
            Some((SelectionKind::Char, _)) => "VISUAL",
            Some((SelectionKind::Line, _)) => "V-LINE",
            Some((SelectionKind::Block, _)) => "V-BLOCK",
        }
    }

    pub fn pending(&self) -> String {
        let count = self.count.map(|c| c.to_string()).unwrap_or_default();
        let key = match self.pending {
            Pending::None => "",
            Pending::G => "g",
            Pending::Z => "z",
            Pending::Yank => "y",
            Pending::Inner => "i",
            Pending::Find {
                forward: true,
                till,
            } => {
                if till {
                    "t"
                } else {
                    "f"
                }
            }
            Pending::Find { till, .. } => {
                if till {
                    "T"
                } else {
                    "F"
                }
            }
        };
        count + key
    }

    pub fn selection(&self) -> Option<Selection> {
        self.visual.map(|(kind, anchor)| Selection {
            kind,
            anchor,
            head: self.cursor,
        })
    }

    pub fn visible_matches(&self, term: &Terminal) -> Vec<(Point, Point)> {
        let top = term.view_top();
        self.pattern().map_or_else(Vec::new, |pattern| {
            find_matches(term, pattern, top, top + term.rows() - 1)
        })
    }

    pub fn clamp(&mut self, term: &Terminal) {
        let fix = |point: Point| Point {
            line: point.line.clamp(term.first_line(), term.last_line()),
            col: point.col.min(term.cols() - 1),
        };
        self.cursor = fix(self.cursor);
        let limit = length(term, self.cursor.line).saturating_sub(1);
        self.cursor.col = self.cursor.col.min(limit);
        self.cursor = snap(term, self.cursor);
        if let Some((_, anchor)) = &mut self.visual {
            *anchor = fix(*anchor);
        }
    }

    pub fn rehome(&mut self, term: &Terminal) {
        self.cursor = Self::new(term).cursor;
        self.visual = None;
        self.position = None;
        self.goal = None;
    }

    pub fn follow_view(&mut self, term: &Terminal) {
        let top = term.view_top();
        self.cursor.line = self.cursor.line.clamp(top, top + term.rows() - 1);
        self.clamp(term);
    }

    pub fn start_search(&mut self, forward: bool) {
        self.pending = Pending::None;
        self.count = None;
        self.prompt = Some(Prompt {
            text: String::new(),
            forward,
            origin: self.cursor,
        });
    }

    pub fn start_visual(&mut self, kind: SelectionKind, anchor: Point, head: Point) {
        self.cursor = head;
        self.visual = Some((kind, anchor));
    }

    pub fn key(&mut self, term: &mut Terminal, key: ViKey) -> ViAction {
        self.clamp(term);
        let action = if self.prompt.is_some() {
            self.prompt_key(term, key);
            ViAction::None
        } else {
            self.command(term, key)
        };
        if action != ViAction::Exit {
            self.clamp(term);
            term.show_line(self.cursor.line);
        }
        action
    }

    fn prompt_key(&mut self, term: &Terminal, key: ViKey) {
        let Some(prompt) = self.prompt.as_mut() else {
            return;
        };
        match key {
            ViKey::Char(c) => prompt.text.push(c),
            ViKey::Ctrl('u') => prompt.text.clear(),
            ViKey::Ctrl('w') => {
                let kept = prompt.text.trim_end();
                let cut = kept.rfind(' ').map_or(0, |i| i + 1);
                prompt.text.truncate(cut);
            }
            ViKey::Backspace if !prompt.text.is_empty() => {
                prompt.text.pop();
            }
            ViKey::Escape | ViKey::Backspace | ViKey::Ctrl('c' | '[') => {
                self.cursor = prompt.origin;
                self.prompt = None;
                self.position = None;
                return;
            }
            ViKey::Enter => {
                let Some(prompt) = self.prompt.take() else {
                    return;
                };
                self.cursor = prompt.origin;
                if !prompt.text.is_empty() {
                    self.search = Some(Search {
                        pattern: prompt.text,
                        forward: prompt.forward,
                    });
                }
                self.repeat_search(term, false, 1);
                return;
            }
            _ => return,
        }
        let (text, forward, origin) = (prompt.text.clone(), prompt.forward, prompt.origin);
        self.cursor = origin;
        self.jump_to_match(term, &text, forward, 1);
    }

    fn jump_to_match(&mut self, term: &Terminal, pattern: &str, forward: bool, count: usize) {
        let found = find_matches(term, pattern, term.first_line(), term.last_line());
        if found.is_empty() {
            self.position = (!pattern.is_empty()).then_some((0, 0));
            return;
        }
        let total = found.len();
        let steps = (count - 1) % total;
        let index = if forward {
            let first = found.partition_point(|(start, _)| *start <= self.cursor);
            (first % total + steps) % total
        } else {
            let before = found.partition_point(|(start, _)| *start < self.cursor);
            ((before + total - 1) % total + total - steps) % total
        };
        self.cursor = found[index].0;
        self.position = Some((index + 1, total));
        self.goal = None;
    }

    fn repeat_search(&mut self, term: &Terminal, reverse: bool, count: usize) {
        if let Some(search) = self.search.clone() {
            self.jump_to_match(term, &search.pattern, search.forward != reverse, count);
        }
    }

    fn search_word(&mut self, term: &Terminal, forward: bool, count: usize) {
        let (start, end) = word_at(term, self.cursor);
        let word = Selection {
            kind: SelectionKind::Char,
            anchor: start,
            head: end,
        }
        .text(term);
        if !word.is_empty() {
            self.cursor = start;
            self.search = Some(Search {
                pattern: word,
                forward,
            });
            self.repeat_search(term, false, count);
        }
    }

    fn vertical(&mut self, term: &Terminal, line: usize) {
        let goal = *self.goal.get_or_insert(self.cursor.col);
        self.cursor.line = line.clamp(term.first_line(), term.last_line());
        self.cursor.col = goal;
    }

    fn page(&mut self, term: &mut Terminal, lines: isize) {
        let top = term.view_top();
        term.set_view_top(top.saturating_add_signed(lines).max(term.first_line()));
        self.vertical(term, self.cursor.line.saturating_add_signed(lines));
    }

    fn set_col(&mut self, col: usize) {
        self.cursor.col = col;
        self.goal = None;
    }

    fn repeat(&mut self, count: usize, step: impl Fn(Point) -> Point) {
        for _ in 0..count {
            let point = step(self.cursor);
            if point == self.cursor {
                break;
            }
            self.cursor = point;
        }
        self.goal = None;
    }

    fn run_find(&mut self, term: &Terminal, find: Find, count: usize, again: bool) {
        let mut col = self.cursor.col;
        let limit = length(term, self.cursor.line);
        let step = |col: usize| {
            if find.forward {
                Some(col + 1).filter(|c| *c < limit)
            } else {
                col.checked_sub(1)
            }
        };
        if again && find.till {
            col = step(col).unwrap_or(col);
        }
        for _ in 0..count {
            loop {
                let Some(after) = step(col) else { return };
                col = after;
                let here = Point {
                    line: self.cursor.line,
                    col,
                };
                if !is_spacer(term, here) && char_at(term, here) == Some(find.target) {
                    break;
                }
            }
        }
        if find.till {
            col = if find.forward { col - 1 } else { col + 1 };
        }
        self.set_col(col);
    }

    fn paragraph(&mut self, term: &Terminal, forward: bool, count: usize) {
        let (first, last) = (term.first_line(), term.last_line());
        let mut line = self.cursor.line;
        for _ in 0..count {
            let mut seen_text = length(term, line) > 0;
            loop {
                let step = if forward {
                    Some(line + 1).filter(|l| *l <= last)
                } else {
                    line.checked_sub(1).filter(|l| *l >= first)
                };
                let Some(after) = step else { break };
                line = after;
                if length(term, line) > 0 {
                    seen_text = true;
                } else if seen_text {
                    break;
                }
            }
        }
        self.cursor.line = line;
        self.set_col(0);
    }

    fn bracket(&mut self, term: &Terminal) {
        const PAIRS: [(char, char); 4] = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')];
        let limit = length(term, self.cursor.line);
        let start = (self.cursor.col..limit).find_map(|col| {
            let point = Point {
                line: self.cursor.line,
                col,
            };
            let ch = char_at(term, point)?;
            PAIRS
                .iter()
                .find(|(open, close)| ch == *open || ch == *close)
                .map(|(open, close)| (point, *open, *close, ch == *open))
        });
        let Some((mut point, open, close, forward)) = start else {
            return;
        };
        let mut depth = 0usize;
        loop {
            match char_at(term, point) {
                Some(c) if c == if forward { open } else { close } => depth += 1,
                Some(c) if c == if forward { close } else { open } => {
                    depth -= 1;
                    if depth == 0 {
                        self.cursor = point;
                        self.goal = None;
                        return;
                    }
                }
                _ => {}
            }
            let step = if forward {
                next(term, point)
            } else {
                previous(term, point)
            };
            let Some((after, _)) = step else { return };
            point = after;
        }
    }

    fn toggle_visual(&mut self, kind: SelectionKind) {
        self.visual = match self.visual {
            Some((current, _)) if current == kind => None,
            Some((_, anchor)) => Some((kind, anchor)),
            None => Some((kind, self.cursor)),
        };
    }

    fn yank_lines(&self, term: &Terminal, count: usize) -> ViAction {
        let mut last = logical_end(term, self.cursor.line);
        for _ in 1..count {
            last = logical_end(term, (last + 1).min(term.last_line()));
        }
        let selection = Selection {
            kind: SelectionKind::Line,
            anchor: self.cursor,
            head: Point { line: last, col: 0 },
        };
        ViAction::Yank(selection.text(term))
    }

    fn pending_key(&mut self, term: &mut Terminal, key: ViKey) -> ViAction {
        let pending = std::mem::replace(&mut self.pending, Pending::None);
        let given = self.count.take();
        let count = given.unwrap_or(1);
        let ViKey::Char(c) = key else {
            return ViAction::None;
        };
        match (pending, c) {
            (Pending::Find { forward, till }, _) => {
                let find = Find {
                    target: c,
                    forward,
                    till,
                };
                self.find = Some(find);
                self.run_find(term, find, count, false);
            }
            (Pending::G, 'g') => {
                let line = term.first_line() + given.map_or(0, |n| n.saturating_sub(1));
                self.vertical(term, line);
            }
            (Pending::G, 'e') => self.repeat(count, |p| word_end_back(term, p, false)),
            (Pending::G, 'E') => self.repeat(count, |p| word_end_back(term, p, true)),
            (Pending::G, '_') => {
                self.set_col(length(term, self.cursor.line).saturating_sub(1));
            }
            (Pending::Z, 'z') => {
                term.set_view_top(self.cursor.line.saturating_sub(term.rows() / 2));
            }
            (Pending::Z, 't') => term.set_view_top(self.cursor.line),
            (Pending::Z, 'b') => {
                term.set_view_top((self.cursor.line + 1).saturating_sub(term.rows()));
            }
            (Pending::Yank, 'y') => return self.yank_lines(term, count),
            (Pending::Yank, 'i') => self.pending = Pending::Yank,
            (Pending::Yank, 'w') => {
                let (anchor, head) = word_at(term, self.cursor);
                let selection = Selection {
                    kind: SelectionKind::Char,
                    anchor,
                    head,
                };
                return ViAction::Yank(selection.text(term));
            }
            (Pending::Inner, 'w' | 'W') => {
                let big = c == 'W';
                let start = run_edge(term, self.cursor, big, previous);
                self.cursor = run_edge(term, self.cursor, big, next);
                self.visual = Some((SelectionKind::Char, start));
                self.goal = None;
            }
            _ => {}
        }
        ViAction::None
    }

    fn command(&mut self, term: &mut Terminal, key: ViKey) -> ViAction {
        if key == ViKey::Escape || matches!(key, ViKey::Ctrl('c' | '[')) {
            let busy = self.pending != Pending::None || self.count.is_some();
            self.pending = Pending::None;
            self.count = None;
            if !busy && self.visual.take().is_none() {
                return ViAction::Exit;
            }
            return ViAction::None;
        }
        if self.pending != Pending::None {
            return self.pending_key(term, key);
        }
        if let ViKey::Char(c) = key
            && let Some(digit) = c.to_digit(10)
            && (digit > 0 || self.count.is_some())
        {
            let count = self.count.unwrap_or(0) * 10 + digit as usize;
            self.count = Some(count.min(1_000_000));
            return ViAction::None;
        }
        let pending = match key {
            ViKey::Char('g') => Pending::G,
            ViKey::Char('z') => Pending::Z,
            ViKey::Char('y') if self.visual.is_none() => Pending::Yank,
            ViKey::Char('i') if self.visual.is_some() => Pending::Inner,
            ViKey::Char(c @ ('f' | 'F' | 't' | 'T')) => Pending::Find {
                forward: c.is_lowercase(),
                till: c.eq_ignore_ascii_case(&'t'),
            },
            _ => Pending::None,
        };
        if pending != Pending::None {
            self.pending = pending;
            return ViAction::None;
        }

        let given = self.count.take();
        let count = given.unwrap_or(1);
        let half = (term.rows() / 2).max(1) as isize;
        let full = term.rows().saturating_sub(2).max(1) as isize;
        match key {
            ViKey::Char('h') | ViKey::Left | ViKey::Backspace => {
                for _ in 0..count.min(self.cursor.col) {
                    self.cursor.col = self.cursor.col.saturating_sub(1);
                    self.cursor = snap(term, self.cursor);
                }
                self.goal = None;
            }
            ViKey::Char('l' | ' ') | ViKey::Right => {
                let line = self.cursor.line;
                self.repeat(count.min(term.cols()), |p| match next(term, p) {
                    Some((after, _)) if after.line == line => after,
                    _ => p,
                });
            }
            ViKey::Char('j') | ViKey::Down => self.vertical(term, self.cursor.line + count),
            ViKey::Char('k') | ViKey::Up => {
                self.vertical(term, self.cursor.line.saturating_sub(count));
            }
            ViKey::Enter | ViKey::Char('+') => {
                self.vertical(term, self.cursor.line + count);
                self.first_text(term);
            }
            ViKey::Char('w') => self.repeat(count, |p| word_forward(term, p, false)),
            ViKey::Char('W') => self.repeat(count, |p| word_forward(term, p, true)),
            ViKey::Char('b') => self.repeat(count, |p| word_back(term, p, false)),
            ViKey::Char('B') => self.repeat(count, |p| word_back(term, p, true)),
            ViKey::Char('e') => self.repeat(count, |p| word_end(term, p, false)),
            ViKey::Char('E') => self.repeat(count, |p| word_end(term, p, true)),
            ViKey::Char('0') | ViKey::Home => self.set_col(0),
            ViKey::Char('^' | '_') => self.first_text(term),
            ViKey::Char('$') | ViKey::End => {
                self.vertical(term, self.cursor.line + count - 1);
                self.cursor.col = usize::MAX;
                self.goal = Some(usize::MAX);
            }
            ViKey::Char('G') => {
                let line = given.map_or(term.last_line(), |n| {
                    term.first_line() + n.saturating_sub(1)
                });
                self.vertical(term, line);
            }
            ViKey::Char('H') => self.vertical(term, term.view_top() + count - 1),
            ViKey::Char('M') => self.vertical(term, term.view_top() + term.rows() / 2),
            ViKey::Char('L') => {
                let bottom = term.view_top() + term.rows();
                self.vertical(term, bottom.saturating_sub(count));
            }
            ViKey::Char('{') => self.paragraph(term, false, count),
            ViKey::Char('}') => self.paragraph(term, true, count),
            ViKey::Char('%') => self.bracket(term),
            ViKey::Char(';') => {
                if let Some(find) = self.find {
                    self.run_find(term, find, count, true);
                }
            }
            ViKey::Char(',') => {
                if let Some(find) = self.find {
                    let find = Find {
                        forward: !find.forward,
                        ..find
                    };
                    self.run_find(term, find, count, true);
                }
            }
            ViKey::Ctrl('u') => self.page(term, -half * count as isize),
            ViKey::Ctrl('d') => self.page(term, half * count as isize),
            ViKey::Ctrl('b') | ViKey::PageUp => self.page(term, -full * count as isize),
            ViKey::Ctrl('f') | ViKey::PageDown => self.page(term, full * count as isize),
            ViKey::Ctrl('y') => {
                let top = term.view_top().saturating_sub(count);
                term.set_view_top(top.max(term.first_line()));
                self.cursor.line = self.cursor.line.min(term.view_top() + term.rows() - 1);
            }
            ViKey::Ctrl('e') => {
                term.set_view_top(term.view_top() + count);
                self.cursor.line = self.cursor.line.max(term.view_top());
            }
            ViKey::Char('/') => self.start_search(true),
            ViKey::Char('?') => self.start_search(false),
            ViKey::Char('n') => self.repeat_search(term, false, count),
            ViKey::Char('N') => self.repeat_search(term, true, count),
            ViKey::Char('*') => self.search_word(term, true, count),
            ViKey::Char('#') => self.search_word(term, false, count),
            ViKey::Char('v') => self.toggle_visual(SelectionKind::Char),
            ViKey::Char('V') => self.toggle_visual(SelectionKind::Line),
            ViKey::Ctrl('v') => self.toggle_visual(SelectionKind::Block),
            ViKey::Char('o') => {
                if let Some((_, anchor)) = &mut self.visual {
                    std::mem::swap(anchor, &mut self.cursor);
                    self.goal = None;
                }
            }
            ViKey::Char('y') => {
                if let Some(selection) = self.selection() {
                    self.visual = None;
                    self.cursor = selection.bounds(term).0;
                    self.goal = None;
                    return ViAction::Yank(selection.text(term));
                }
            }
            ViKey::Char('Y') => return self.yank_lines(term, count),
            ViKey::Char('q' | 'i' | 'a' | 'A' | 'I') => return ViAction::Exit,
            _ => {}
        }
        ViAction::None
    }

    fn first_text(&mut self, term: &Terminal) {
        let line = self.cursor.line;
        let col = (0..length(term, line))
            .find(|col| char_at(term, Point { line, col: *col }).is_some_and(|c| c != ' '));
        self.set_col(col.unwrap_or(0));
    }
}
