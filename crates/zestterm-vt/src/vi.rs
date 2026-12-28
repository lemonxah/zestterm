use crate::cell::Flags;
use crate::command::{CommandLine, Substitution};
use crate::terminal::{Point, Terminal};
use crate::text::Text;

const OBJECT_LINES: usize = 200;
const LARGEST_COUNT: usize = 1_000_000;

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
    Edit { bytes: Vec<u8>, leave: bool },
    Refused(String),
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
    Replace,
    Object { around: bool },
    Find { forward: bool, till: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operator {
    Yank,
    Change,
    Delete,
}

impl Operator {
    fn named(c: char) -> Option<Self> {
        Some(match c {
            'y' => Self::Yank,
            'c' => Self::Change,
            'd' => Self::Delete,
            _ => return None,
        })
    }

    fn name(self) -> char {
        match self {
            Self::Yank => 'y',
            Self::Change => 'c',
            Self::Delete => 'd',
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Exclusive,
    Inclusive,
    Line,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    Search { forward: bool },
    Command,
}

impl Asked {
    fn sign(self) -> char {
        match self {
            Self::Search { forward: true } => '/',
            Self::Search { forward: false } => '?',
            Self::Command => ':',
        }
    }
}

#[derive(Clone, Debug)]
struct Prompt {
    text: String,
    asked: Asked,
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
    operator: Option<(Operator, Option<usize>)>,
    count: Option<usize>,
    register: String,
    find: Option<Find>,
    prompt: Option<Prompt>,
    search: Option<Search>,
    position: Option<(usize, usize)>,
}

const NO_COMMAND: &str = "there is no command line to edit";
const OUTSIDE: &str = "only the command line can be edited";

fn refused(reason: &str) -> ViAction {
    ViAction::Refused(reason.to_owned())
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

fn swap_case(c: char) -> char {
    let swapped = if c.is_uppercase() {
        c.to_lowercase().next()
    } else {
        c.to_uppercase().next()
    };
    swapped.unwrap_or(c)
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
            operator: None,
            count: None,
            register: String::new(),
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
            .map(|p| (p.asked.sign(), p.text.as_str()))
    }

    pub fn pattern(&self) -> Option<&str> {
        self.prompt
            .as_ref()
            .filter(|p| p.asked != Asked::Command)
            .map(|p| p.text.as_str())
            .or(self.search.as_ref().map(|s| s.pattern.as_str()))
            .filter(|p| !p.is_empty())
    }

    pub fn match_position(&self) -> Option<(usize, usize)> {
        self.position
    }

    pub fn label(&self) -> &'static str {
        if let Some(prompt) = &self.prompt {
            return match prompt.asked {
                Asked::Search { .. } => "SEARCH",
                Asked::Command => "COMMAND",
            };
        }
        match self.visual {
            None => "NORMAL",
            Some((SelectionKind::Char, _)) => "VISUAL",
            Some((SelectionKind::Line, _)) => "V-LINE",
            Some((SelectionKind::Block, _)) => "V-BLOCK",
        }
    }

    pub fn pending(&self) -> String {
        let number = |count: Option<usize>| count.map(|c| c.to_string()).unwrap_or_default();
        let operator = self
            .operator
            .map(|(operator, count)| number(count) + &operator.name().to_string())
            .unwrap_or_default();
        let key = match self.pending {
            Pending::None => "",
            Pending::G => "g",
            Pending::Z => "z",
            Pending::Replace => "r",
            Pending::Object { around: true } => "a",
            Pending::Object { around: false } => "i",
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
        operator + &number(self.count) + key
    }

    pub fn register(&self) -> &str {
        &self.register
    }

    pub fn set_register(&mut self, text: String) {
        self.register = text;
    }

    pub fn selection(&self) -> Option<Selection> {
        self.visual.map(|(kind, anchor)| Selection {
            kind,
            anchor,
            head: self.cursor,
        })
    }

    pub fn visible_matches(&self, term: &Terminal) -> Vec<(Point, Point)> {
        self.matches_from(term, term.view_top(), term.rows())
    }

    pub fn matches_from(&self, term: &Terminal, top: usize, rows: usize) -> Vec<(Point, Point)> {
        self.pattern().map_or_else(Vec::new, |pattern| {
            find_matches(term, pattern, top, top + rows - 1)
        })
    }

    pub fn clamp(&mut self, term: &Terminal) {
        let fix = |point: Point| Point {
            line: point.line.clamp(term.first_line(), term.last_line()),
            col: point.col.min(term.cols() - 1),
        };
        self.cursor = fix(self.cursor);
        let limit = CommandLine::of(term)
            .filter(|line| line.reported)
            .map(|line| line.text.points[line.text.len()])
            .filter(|end| end.line == self.cursor.line && end.col > 0)
            .map_or_else(|| length(term, self.cursor.line), |end| end.col)
            .saturating_sub(1);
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
        self.ask(Asked::Search { forward });
    }

    fn ask(&mut self, asked: Asked) {
        self.pending = Pending::None;
        self.operator = None;
        self.count = None;
        self.prompt = Some(Prompt {
            text: String::new(),
            asked,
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
            self.prompt_key(term, key)
        } else {
            self.command(term, key)
        };
        if action != ViAction::Exit {
            self.clamp(term);
            term.show_line(self.cursor.line);
        }
        action
    }

    fn prompt_key(&mut self, term: &Terminal, key: ViKey) -> ViAction {
        let Some(prompt) = self.prompt.as_mut() else {
            return ViAction::None;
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
                if prompt.asked != Asked::Command {
                    self.position = None;
                }
                self.prompt = None;
                return ViAction::None;
            }
            ViKey::Enter => {
                let Some(prompt) = self.prompt.take() else {
                    return ViAction::None;
                };
                self.cursor = prompt.origin;
                match prompt.asked {
                    Asked::Command => return self.run_command(term, prompt.text.trim_start()),
                    Asked::Search { forward } if !prompt.text.is_empty() => {
                        self.search = Some(Search {
                            pattern: prompt.text,
                            forward,
                        });
                    }
                    Asked::Search { .. } => {}
                }
                self.repeat_search(term, false, 1);
                return ViAction::None;
            }
            _ => return ViAction::None,
        }
        if let Asked::Search { forward } = prompt.asked {
            let (text, origin) = (prompt.text.clone(), prompt.origin);
            self.cursor = origin;
            self.jump_to_match(term, &text, forward, 1);
        }
        ViAction::None
    }

    fn run_command(&mut self, term: &Terminal, command: &str) -> ViAction {
        self.visual = None;
        match command.trim_end() {
            "" => return ViAction::None,
            "q" | "q!" => return ViAction::Exit,
            _ => {}
        }
        let Some(change) = Substitution::parse(command) else {
            return refused(&format!("unknown command: {command}"));
        };
        let Some(line) = CommandLine::of(term) else {
            return refused(NO_COMMAND);
        };
        if !line.reported {
            return refused("this shell does not say where its command starts, which :s needs");
        }
        let Some((start, end, new, _)) = change.run(&line.text.chars) else {
            return refused(&format!("not found: {}", change.old));
        };
        let length = new.chars().count();
        let cursor = if line.cursor >= end {
            line.cursor - end + start + length
        } else {
            line.cursor.min(start)
        };
        self.cursor = line.text.points[start];
        self.goal = None;
        ViAction::Edit {
            bytes: line.replace(start, end, &new, cursor),
            leave: false,
        }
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

    fn run_find(&mut self, term: &Terminal, find: Find, count: usize, again: bool) -> bool {
        let line = self.cursor.line;
        let (first, last) = (logical_start(term, line), logical_end(term, line));
        let text = Text::of(term, first, last, self.cursor);
        let at = text.index(self.cursor);
        let Some(found) = text.find(at, find.target, find.forward, find.till, count, again) else {
            return false;
        };
        self.cursor = text.points[found];
        self.goal = None;
        true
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

    fn bracket(&mut self, term: &Terminal) -> bool {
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
            return false;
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
                        return true;
                    }
                }
                _ => {}
            }
            let step = if forward {
                next(term, point)
            } else {
                previous(term, point)
            };
            let Some((after, _)) = step else {
                return false;
            };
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

    fn scope(&self, term: &Terminal) -> (Text, Option<CommandLine>) {
        let command = CommandLine::of(term).filter(|line| line.holds(self.cursor));
        if let Some(line) = &command
            && line.reported
            && self.cursor >= line.text.points[0]
        {
            return (line.text.clone(), command);
        }
        let first = self.cursor.line.saturating_sub(OBJECT_LINES);
        let last = self.cursor.line + OBJECT_LINES;
        let first = logical_start(term, first.max(term.first_line()));
        let last = logical_end(term, last.min(term.last_line()));
        (Text::of(term, first, last, self.cursor), command)
    }

    fn command_line(&self, term: &Terminal) -> Result<CommandLine, ViAction> {
        let line = CommandLine::of(term).ok_or_else(|| refused(NO_COMMAND))?;
        if line.holds(self.cursor) {
            Ok(line)
        } else {
            Err(refused(OUTSIDE))
        }
    }

    fn act(
        &mut self,
        term: &Terminal,
        operator: Operator,
        span: impl FnOnce(&Text, usize) -> Option<(usize, usize)>,
    ) -> ViAction {
        if operator == Operator::Yank {
            let (text, _) = self.scope(term);
            let Some((start, end)) = span(&text, text.index(self.cursor)) else {
                return ViAction::None;
            };
            return self.take(&text, start, end);
        }
        let line = match self.command_line(term) {
            Ok(line) => line,
            Err(action) => return action,
        };
        if self.cursor < line.text.points[0] {
            return refused(OUTSIDE);
        }
        match span(&line.text, line.text.index(self.cursor)) {
            Some((start, end)) => self.cut(&line, operator, start, end),
            None => ViAction::None,
        }
    }

    fn take(&mut self, text: &Text, start: usize, end: usize) -> ViAction {
        if start >= end {
            return ViAction::None;
        }
        self.cursor = text.points[start];
        self.goal = None;
        self.register = text.string(start, end);
        ViAction::Yank(self.register.clone())
    }

    fn cut(
        &mut self,
        line: &CommandLine,
        operator: Operator,
        start: usize,
        end: usize,
    ) -> ViAction {
        let leave = operator == Operator::Change;
        if start == end && !leave {
            return ViAction::None;
        }
        if start < end {
            self.register = line.text.string(start, end);
        }
        self.visual = None;
        self.cursor = line.text.points[start];
        self.goal = None;
        let bytes = if start == end {
            line.place(start)
        } else {
            line.replace(start, end, "", start)
        };
        ViAction::Edit { bytes, leave }
    }

    fn act_on_points(
        &mut self,
        term: &Terminal,
        operator: Operator,
        (from, to): (Point, Point),
        shape: Shape,
    ) -> ViAction {
        let (low, high) = (from.min(to), from.max(to));
        let line = if operator == Operator::Yank {
            None
        } else {
            match CommandLine::of(term) {
                Some(line) if low.line <= line.text.last_line() => Some(line),
                Some(_) => return refused(OUTSIDE),
                None => return refused(NO_COMMAND),
            }
        };
        if line
            .as_ref()
            .is_some_and(|line| high.line < line.text.first_line())
        {
            return refused(OUTSIDE);
        }
        if shape == Shape::Line {
            let Some(line) = line else {
                let selection = Selection {
                    kind: SelectionKind::Line,
                    anchor: low,
                    head: high,
                };
                self.cursor.line = low.line;
                self.register = selection.text(term);
                return ViAction::Yank(self.register.clone());
            };
            let text = &line.text;
            let (mut start, _) = text.line(text.index(low));
            let (_, mut end) = text.line(text.index(high));
            if operator == Operator::Delete && end < text.len() {
                end += 1;
            } else if operator == Operator::Delete && start > 0 {
                start -= 1;
            }
            return self.cut(&line, operator, start, end);
        }
        let text = match &line {
            Some(line) => line.text.clone(),
            None => {
                let (first, last) = (logical_start(term, low.line), logical_end(term, high.line));
                Text::of(term, first, last, self.cursor)
            }
        };
        let start = text.index(low);
        let mut end = if shape == Shape::Inclusive {
            text.after(high)
        } else {
            text.index(high)
        };
        if shape == Shape::Exclusive && end > start && text.chars[end - 1] == '\n' {
            end -= 1;
        }
        match line {
            Some(line) => self.cut(&line, operator, start, end),
            None => self.take(&text, start, end),
        }
    }

    fn act_on_motion(
        &mut self,
        term: &mut Terminal,
        operator: Operator,
        motion: impl FnOnce(&mut Self, &mut Terminal) -> Option<Shape>,
    ) -> ViAction {
        let (start, top) = (self.cursor, term.view_top());
        let shape = motion(self, term);
        self.clamp(term);
        let end = std::mem::replace(&mut self.cursor, start);
        self.goal = None;
        term.set_view_top(top);
        match shape {
            Some(shape) => self.act_on_points(term, operator, (start, end), shape),
            None => ViAction::None,
        }
    }

    fn act_on_key(
        &mut self,
        term: &mut Terminal,
        operator: Operator,
        key: ViKey,
        given: Option<usize>,
    ) -> ViAction {
        let count = given.unwrap_or(1);
        let change = operator == Operator::Change;
        match key {
            ViKey::Char(c) if c == operator.name() => self.act_on_lines(term, operator, count),
            ViKey::Char(c @ ('w' | 'W')) => self.act(term, operator, |text, at| {
                Some((at, text.words(at, c == 'W', count, change)))
            }),
            ViKey::Char('l' | ' ') | ViKey::Right => self.act(term, operator, |text, at| {
                Some((at, (at + count).min(text.line(at).1)))
            }),
            ViKey::Char('h') | ViKey::Left | ViKey::Backspace => {
                self.act(term, operator, |text, at| {
                    Some((at.saturating_sub(count).max(text.line(at).0), at))
                })
            }
            ViKey::Char('$') | ViKey::End => {
                self.act(term, operator, |text, at| Some((at, text.line(at).1)))
            }
            ViKey::Char('0') | ViKey::Home => {
                self.act(term, operator, |text, at| Some((text.line(at).0, at)))
            }
            ViKey::Char('^') => self.act(term, operator, |text, at| {
                let first = text.first_text(at);
                Some((first.min(at), first.max(at)))
            }),
            _ => self.act_on_motion(term, operator, |vi, term| vi.motion(term, key, given)),
        }
    }

    fn act_on_lines(&mut self, term: &Terminal, operator: Operator, count: usize) -> ViAction {
        let mut last = logical_end(term, self.cursor.line);
        for _ in 1..count {
            last = logical_end(term, (last + 1).min(term.last_line()));
        }
        let end = Point { line: last, col: 0 };
        self.act_on_points(term, operator, (self.cursor, end), Shape::Line)
    }

    fn act_on_selection(&mut self, term: &Terminal, operator: Operator) -> ViAction {
        let Some(selection) = self.selection() else {
            return ViAction::None;
        };
        self.visual = None;
        let (start, end) = selection.bounds(term);
        if operator == Operator::Yank {
            self.cursor = start;
            self.goal = None;
            self.register = selection.text(term);
            return ViAction::Yank(self.register.clone());
        }
        let shape = match selection.kind {
            SelectionKind::Line => Shape::Line,
            SelectionKind::Block if start.line != end.line => {
                return refused("a block over several lines cannot be edited");
            }
            SelectionKind::Char | SelectionKind::Block => Shape::Inclusive,
        };
        self.act_on_points(term, operator, (start, end), shape)
    }

    fn put(&mut self, term: &Terminal, after: bool, count: usize) -> ViAction {
        let text = self.register.strip_suffix('\n').unwrap_or(&self.register);
        if text.is_empty() {
            return refused("nothing has been copied or deleted yet");
        }
        let text = text.repeat(count.min(1_000));
        let line = match self.command_line(term) {
            Ok(line) => line,
            Err(action) => return action,
        };
        let selected = self.visual.take().map(|(_, anchor)| {
            let (low, high) = (anchor.min(self.cursor), anchor.max(self.cursor));
            (line.text.index(low), line.text.after(high))
        });
        let at = line.text.index(self.cursor);
        let (start, end) = match selected {
            Some((start, end)) => {
                self.register = line.text.string(start, end);
                (start, end)
            }
            None if after => {
                let next = line.text.after(self.cursor).min(line.text.line(at).1);
                (next, next)
            }
            None => (at, at),
        };
        let last = start + text.chars().count() - 1;
        self.cursor = Point {
            col: line.text.points[start].col + last - start,
            ..line.text.points[start]
        };
        self.goal = None;
        ViAction::Edit {
            bytes: line.replace(start, end, &text, last),
            leave: false,
        }
    }

    fn rewrite(
        &mut self,
        term: &Terminal,
        count: usize,
        change: impl Fn(char) -> char,
        past: bool,
    ) -> ViAction {
        let line = match self.command_line(term) {
            Ok(line) if self.cursor >= line.text.points[0] => line,
            Ok(_) => return refused(OUTSIDE),
            Err(action) => return action,
        };
        let start = line.text.index(self.cursor);
        let end = (start + count).min(line.text.line(start).1);
        if start == end || (end - start < count && !past) {
            return ViAction::None;
        }
        let new: String = line.text.chars[start..end]
            .iter()
            .map(|c| change(*c))
            .collect();
        let last = if past { end } else { end - 1 };
        self.cursor = line.text.points[last];
        self.goal = None;
        ViAction::Edit {
            bytes: line.replace(start, end, &new, last),
            leave: false,
        }
    }

    fn insert(&mut self, term: &Terminal, key: char) -> ViAction {
        let Ok(line) = self.command_line(term) else {
            return ViAction::Exit;
        };
        let at = line.text.index(self.cursor);
        let target = match key {
            'I' => line.text.first_text(at),
            'A' => line.text.line(at).1,
            'a' => line.text.after(self.cursor).min(line.text.line(at).1),
            _ if Self::new(term).cursor == self.cursor => line.cursor,
            _ => at,
        };
        if target == line.cursor {
            return ViAction::Exit;
        }
        ViAction::Edit {
            bytes: line.place(target),
            leave: true,
        }
    }

    fn undo(&mut self, term: &Terminal) -> ViAction {
        CommandLine::of(term).map_or_else(
            || refused(NO_COMMAND),
            |line| ViAction::Edit {
                bytes: line.undo(),
                leave: false,
            },
        )
    }

    fn pending_motion(
        &mut self,
        term: &Terminal,
        pending: Pending,
        c: char,
        given: Option<usize>,
    ) -> Option<Shape> {
        let count = given.unwrap_or(1);
        match (pending, c) {
            (Pending::Find { forward, till }, _) => {
                let find = Find {
                    target: c,
                    forward,
                    till,
                };
                self.find = Some(find);
                self.seek(term, find, count, false)
            }
            (Pending::G, 'g') => {
                let line = term.first_line() + given.map_or(0, |n| n.saturating_sub(1));
                self.vertical(term, line);
                Some(Shape::Line)
            }
            (Pending::G, 'e' | 'E') => {
                self.repeat(count, |p| word_end_back(term, p, c == 'E'));
                Some(Shape::Inclusive)
            }
            (Pending::G, '_') => {
                self.set_col(length(term, self.cursor.line).saturating_sub(1));
                Some(Shape::Inclusive)
            }
            _ => None,
        }
    }

    fn seek(&mut self, term: &Terminal, find: Find, count: usize, again: bool) -> Option<Shape> {
        let shape = if find.forward {
            Shape::Inclusive
        } else {
            Shape::Exclusive
        };
        self.run_find(term, find, count, again).then_some(shape)
    }

    fn pending_key(&mut self, term: &mut Terminal, key: ViKey) -> ViAction {
        let pending = std::mem::replace(&mut self.pending, Pending::None);
        let (operator, given) = self.take_operator();
        let count = given.unwrap_or(1);
        let ViKey::Char(c) = key else {
            return ViAction::None;
        };
        match (pending, c) {
            (Pending::Z, 'z') => {
                term.set_view_top(self.cursor.line.saturating_sub(term.rows() / 2));
            }
            (Pending::Z, 't') => term.set_view_top(self.cursor.line),
            (Pending::Z, 'b') => {
                term.set_view_top((self.cursor.line + 1).saturating_sub(term.rows()));
            }
            (Pending::Replace, _) => return self.rewrite(term, count, |_| c, false),
            (Pending::Object { around }, _) => {
                if let Some(operator) = operator {
                    return self.act(term, operator, |text, at| text.object(at, c, around, count));
                }
                let (text, _) = self.scope(term);
                let found = text.object(text.index(self.cursor), c, around, count);
                if let Some((start, end)) = found.filter(|(start, end)| start < end) {
                    self.visual = Some((SelectionKind::Char, text.points[start]));
                    self.cursor = text.points[end - 1];
                    self.goal = None;
                }
            }
            _ => {
                if let Some(operator) = operator {
                    return self.act_on_motion(term, operator, |vi, term| {
                        vi.pending_motion(term, pending, c, given)
                    });
                }
                self.pending_motion(term, pending, c, given);
            }
        }
        ViAction::None
    }

    fn take_operator(&mut self) -> (Option<Operator>, Option<usize>) {
        let given = self.count.take();
        match self.operator.take() {
            Some((operator, Some(before))) => {
                let count = before.saturating_mul(given.unwrap_or(1));
                (Some(operator), Some(count.min(LARGEST_COUNT)))
            }
            Some((operator, None)) => (Some(operator), given),
            None => (None, given),
        }
    }

    fn command(&mut self, term: &mut Terminal, key: ViKey) -> ViAction {
        if key == ViKey::Escape || matches!(key, ViKey::Ctrl('c' | '[')) {
            let busy =
                self.pending != Pending::None || self.count.is_some() || self.operator.is_some();
            self.pending = Pending::None;
            self.operator = None;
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
            self.count = Some(count.min(LARGEST_COUNT));
            return ViAction::None;
        }
        let objects = self.operator.is_some() || self.visual.is_some();
        let pending = match key {
            ViKey::Char('g') => Pending::G,
            ViKey::Char('z') if self.operator.is_none() => Pending::Z,
            ViKey::Char('r') if !objects => Pending::Replace,
            ViKey::Char(c @ ('i' | 'a')) if objects => Pending::Object { around: c == 'a' },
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
        let (operator, given) = self.take_operator();
        if let Some(operator) = operator {
            return self.act_on_key(term, operator, key, given);
        }
        if self.motion(term, key, given).is_some() {
            return ViAction::None;
        }
        let count = given.unwrap_or(1);
        if self.visual.is_some() {
            let operator = match key {
                ViKey::Char('y' | 'Y') => Some(Operator::Yank),
                ViKey::Char('c' | 's') => Some(Operator::Change),
                ViKey::Char('d' | 'x') => Some(Operator::Delete),
                _ => None,
            };
            if let Some(operator) = operator {
                return self.act_on_selection(term, operator);
            }
        } else if let ViKey::Char(c) = key {
            if let Some(operator) = Operator::named(c) {
                self.operator = Some((operator, given));
                return ViAction::None;
            }
            let (operator, key) = match c {
                'x' => (Operator::Delete, 'l'),
                'X' => (Operator::Delete, 'h'),
                's' => (Operator::Change, 'l'),
                'D' => (Operator::Delete, '$'),
                'C' => (Operator::Change, '$'),
                'S' => (Operator::Change, 'c'),
                'Y' => (Operator::Yank, 'y'),
                _ => (Operator::Yank, '\0'),
            };
            if key != '\0' {
                return self.act_on_key(term, operator, ViKey::Char(key), given);
            }
        }
        match key {
            ViKey::Char('/') => self.start_search(true),
            ViKey::Char('?') => self.start_search(false),
            ViKey::Char(':') => self.ask(Asked::Command),
            ViKey::Char('v') => self.toggle_visual(SelectionKind::Char),
            ViKey::Char('V') => self.toggle_visual(SelectionKind::Line),
            ViKey::Ctrl('v') => self.toggle_visual(SelectionKind::Block),
            ViKey::Char('o') => {
                if let Some((_, anchor)) = &mut self.visual {
                    std::mem::swap(anchor, &mut self.cursor);
                    self.goal = None;
                }
            }
            ViKey::Char(c @ ('p' | 'P')) => return self.put(term, c == 'p', count),
            ViKey::Char('u') => return self.undo(term),
            ViKey::Char('~') if self.visual.is_none() => {
                return self.rewrite(term, count, swap_case, true);
            }
            ViKey::Char('q') => return ViAction::Exit,
            ViKey::Char(c @ ('i' | 'a' | 'A' | 'I')) => return self.insert(term, c),
            _ => {}
        }
        ViAction::None
    }

    fn motion(&mut self, term: &mut Terminal, key: ViKey, given: Option<usize>) -> Option<Shape> {
        let count = given.unwrap_or(1);
        let half = (term.rows() / 2).max(1) as isize;
        let full = term.rows().saturating_sub(2).max(1) as isize;
        Some(match key {
            ViKey::Char('h') | ViKey::Left | ViKey::Backspace => {
                for _ in 0..count.min(self.cursor.col) {
                    self.cursor.col = self.cursor.col.saturating_sub(1);
                    self.cursor = snap(term, self.cursor);
                }
                self.goal = None;
                Shape::Exclusive
            }
            ViKey::Char('l' | ' ') | ViKey::Right => {
                let line = self.cursor.line;
                self.repeat(count.min(term.cols()), |p| match next(term, p) {
                    Some((after, _)) if after.line == line => after,
                    _ => p,
                });
                Shape::Exclusive
            }
            ViKey::Char('j') | ViKey::Down => {
                self.vertical(term, self.cursor.line + count);
                Shape::Line
            }
            ViKey::Char('k') | ViKey::Up => {
                self.vertical(term, self.cursor.line.saturating_sub(count));
                Shape::Line
            }
            ViKey::Enter | ViKey::Char('+') => {
                self.vertical(term, self.cursor.line + count);
                self.first_text(term);
                Shape::Line
            }
            ViKey::Char(c @ ('w' | 'W')) => {
                self.repeat(count, |p| word_forward(term, p, c == 'W'));
                Shape::Exclusive
            }
            ViKey::Char(c @ ('b' | 'B')) => {
                self.repeat(count, |p| word_back(term, p, c == 'B'));
                Shape::Exclusive
            }
            ViKey::Char(c @ ('e' | 'E')) => {
                self.repeat(count, |p| word_end(term, p, c == 'E'));
                Shape::Inclusive
            }
            ViKey::Char('0') | ViKey::Home => {
                if !self.go_to_start(term, false) {
                    self.set_col(0);
                }
                Shape::Exclusive
            }
            ViKey::Char('^') => {
                if !self.go_to_start(term, true) {
                    self.first_text(term);
                }
                Shape::Exclusive
            }
            ViKey::Char('_') => {
                self.first_text(term);
                Shape::Line
            }
            ViKey::Char('$') | ViKey::End => {
                self.vertical(term, self.cursor.line + count - 1);
                self.cursor.col = usize::MAX;
                self.goal = Some(usize::MAX);
                Shape::Inclusive
            }
            ViKey::Char('G') => {
                let line = given.map_or(term.last_line(), |n| {
                    term.first_line() + n.saturating_sub(1)
                });
                self.vertical(term, line);
                Shape::Line
            }
            ViKey::Char('H') => {
                self.vertical(term, term.view_top() + count - 1);
                Shape::Line
            }
            ViKey::Char('M') => {
                self.vertical(term, term.view_top() + term.rows() / 2);
                Shape::Line
            }
            ViKey::Char('L') => {
                let bottom = term.view_top() + term.rows();
                self.vertical(term, bottom.saturating_sub(count));
                Shape::Line
            }
            ViKey::Char(c @ ('{' | '}')) => {
                self.paragraph(term, c == '}', count);
                Shape::Exclusive
            }
            ViKey::Char('%') if self.bracket(term) => Shape::Inclusive,
            ViKey::Char(c @ (';' | ',')) => {
                let find = self.find?;
                let find = Find {
                    forward: find.forward == (c == ';'),
                    ..find
                };
                return self.seek(term, find, count, true);
            }
            ViKey::Char(c @ ('n' | 'N')) => {
                self.repeat_search(term, c == 'N', count);
                Shape::Exclusive
            }
            ViKey::Char(c @ ('*' | '#')) => {
                self.search_word(term, c == '*', count);
                Shape::Exclusive
            }
            ViKey::Ctrl('u') => {
                self.page(term, -half * count as isize);
                Shape::Line
            }
            ViKey::Ctrl('d') => {
                self.page(term, half * count as isize);
                Shape::Line
            }
            ViKey::Ctrl('b') | ViKey::PageUp => {
                self.page(term, -full * count as isize);
                Shape::Line
            }
            ViKey::Ctrl('f') | ViKey::PageDown => {
                self.page(term, full * count as isize);
                Shape::Line
            }
            ViKey::Ctrl('y') => {
                let top = term.view_top().saturating_sub(count);
                term.set_view_top(top.max(term.first_line()));
                self.cursor.line = self.cursor.line.min(term.view_top() + term.rows() - 1);
                Shape::Line
            }
            ViKey::Ctrl('e') => {
                term.set_view_top(term.view_top() + count);
                self.cursor.line = self.cursor.line.max(term.view_top());
                Shape::Line
            }
            _ => return None,
        })
    }

    fn go_to_start(&mut self, term: &Terminal, text: bool) -> bool {
        let Some(line) = CommandLine::of(term).filter(|line| line.reported) else {
            return false;
        };
        let at = line.text.index(self.cursor);
        let start = if text {
            line.text.first_text(at)
        } else {
            line.text.line(at).0
        };
        let start = line.text.points[start];
        let inside = line.holds(self.cursor) && self.cursor > start;
        if inside {
            self.cursor = start;
            self.goal = None;
        }
        inside
    }

    fn first_text(&mut self, term: &Terminal) {
        let line = self.cursor.line;
        let col = (0..length(term, line))
            .find(|col| char_at(term, Point { line, col: *col }).is_some_and(|c| c != ' '));
        self.set_col(col.unwrap_or(0));
    }
}
