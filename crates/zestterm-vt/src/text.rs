use crate::cell::Flags;
use crate::terminal::{Point, Terminal};

const PAIRS: [(char, char); 4] = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Break,
    Blank,
    Word,
    Punctuation,
}

fn class(c: char, big: bool) -> Class {
    match c {
        '\n' => Class::Break,
        c if c.is_whitespace() => Class::Blank,
        c if big || c.is_alphanumeric() || c == '_' => Class::Word,
        _ => Class::Punctuation,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub chars: Vec<char>,
    pub points: Vec<Point>,
}

impl Text {
    pub fn of(term: &Terminal, first: usize, last: usize, reach: Point) -> Self {
        let mut text = Self {
            chars: Vec::new(),
            points: Vec::new(),
        };
        let mut end = Point {
            line: first,
            col: 0,
        };
        for line in first..=last {
            let Some(row) = term.line(line) else { break };
            let mut length = if row.wrapped {
                row.cells.len() - usize::from(row.cells.last().is_some_and(|c| c.is_gap()))
            } else {
                row.used()
            };
            if line == reach.line {
                length = length.max(reach.col.min(term.cols()));
            }
            for col in 0..length {
                let point = Point { line, col };
                let Some(cell) = row.cells.get(col) else {
                    text.push(' ', point);
                    continue;
                };
                if cell.flags.contains(Flags::WIDE_SPACER) {
                    continue;
                }
                text.push(cell.ch, point);
                for c in cell.combining().chars() {
                    text.push(c, point);
                }
            }
            end = Point { line, col: length };
            if !row.wrapped && line < last {
                text.push('\n', end);
            }
        }
        text.points.push(end);
        text
    }

    fn push(&mut self, c: char, point: Point) {
        self.chars.push(c);
        self.points.push(point);
    }

    pub fn len(&self) -> usize {
        self.chars.len()
    }

    pub fn pad(&mut self, length: usize) {
        while self.len() < length {
            let end = self.points[self.len()];
            self.chars.push(' ');
            self.points.push(Point {
                col: end.col + 1,
                ..end
            });
        }
    }

    pub fn first_line(&self) -> usize {
        self.points[0].line
    }

    pub fn last_line(&self) -> usize {
        self.points[self.len()].line
    }

    pub fn slice(&self, start: usize, end: usize) -> Self {
        Self {
            chars: self.chars[start..end].to_vec(),
            points: self.points[start..=end].to_vec(),
        }
    }

    pub fn string(&self, start: usize, end: usize) -> String {
        self.chars[start..end].iter().collect()
    }

    pub fn index(&self, point: Point) -> usize {
        self.points[..self.len()].partition_point(|p| *p < point)
    }

    pub fn after(&self, point: Point) -> usize {
        self.points[..self.len()].partition_point(|p| *p <= point)
    }

    pub fn line(&self, at: usize) -> (usize, usize) {
        let start = self.chars[..at]
            .iter()
            .rposition(|c| *c == '\n')
            .map_or(0, |i| i + 1);
        let end = self.chars[at..]
            .iter()
            .position(|c| *c == '\n')
            .map_or(self.len(), |i| at + i);
        (start, end)
    }

    pub fn first_text(&self, at: usize) -> usize {
        let (start, end) = self.line(at);
        (start..end)
            .find(|i| !self.chars[*i].is_whitespace())
            .unwrap_or(start)
    }

    fn run(&self, at: usize, big: bool) -> usize {
        let Some(kind) = self.chars.get(at).map(|c| class(*c, big)) else {
            return at;
        };
        self.chars[at..]
            .iter()
            .position(|c| class(*c, big) != kind)
            .map_or(self.len(), |i| at + i)
    }

    fn is(&self, at: usize, kind: Class) -> bool {
        self.chars.get(at).is_some_and(|c| class(*c, false) == kind)
    }

    pub fn words(&self, at: usize, big: bool, count: usize, change: bool) -> usize {
        let mut end = at;
        for turn in 1..=count {
            let blank = self.is(end, Class::Blank);
            if !self.is(end, Class::Break) {
                end = self.run(end, big);
            }
            if turn == count && change && !blank {
                break;
            }
            if self.is(end, Class::Blank) {
                end = self.run(end, big);
            }
            while turn < count && self.is(end, Class::Break) {
                end += 1;
            }
        }
        end
    }

    pub fn find(
        &self,
        at: usize,
        target: char,
        forward: bool,
        till: bool,
        count: usize,
        again: bool,
    ) -> Option<usize> {
        let (start, end) = self.line(at);
        let skip = usize::from(again && till);
        let hit = |i: &usize| self.chars[*i] == target;
        if forward {
            let found = (at + 1 + skip..end).filter(hit).nth(count - 1)?;
            Some(found - usize::from(till))
        } else {
            let stop = at.saturating_sub(skip).max(start);
            let found = (start..stop).rev().filter(hit).nth(count - 1)?;
            Some(found + usize::from(till))
        }
    }

    pub fn object(
        &self,
        at: usize,
        object: char,
        around: bool,
        count: usize,
    ) -> Option<(usize, usize)> {
        match object {
            'w' | 'W' => self.word(at, object == 'W', around, count),
            '"' | '\'' | '`' => self.quoted(at, object, around),
            'b' => self.enclosed(at, PAIRS[0], around, count),
            'B' => self.enclosed(at, PAIRS[2], around, count),
            _ => {
                let pair = PAIRS
                    .into_iter()
                    .find(|(open, close)| object == *open || object == *close)?;
                self.enclosed(at, pair, around, count)
            }
        }
    }

    fn word(&self, at: usize, big: bool, around: bool, count: usize) -> Option<(usize, usize)> {
        let kind = class(*self.chars.get(at)?, big);
        if kind == Class::Break {
            return None;
        }
        let mut start = self.chars[..at]
            .iter()
            .rposition(|c| class(*c, big) != kind)
            .map_or(0, |i| i + 1);
        let mut end = at;
        for _ in 0..count {
            let blank = self.is(end, Class::Blank);
            if self.is(end, Class::Break) {
                break;
            }
            end = self.run(end, big);
            if around && (blank || self.is(end, Class::Blank)) && !self.is(end, Class::Break) {
                end = self.run(end, big);
            }
        }
        if around && kind != Class::Blank && !self.is(end - 1, Class::Blank) {
            while start > 0 && self.is(start - 1, Class::Blank) {
                start -= 1;
            }
        }
        Some((start, end))
    }

    fn quoted(&self, at: usize, quote: char, around: bool) -> Option<(usize, usize)> {
        let (first, last) = self.line(at);
        let mut open = None;
        let mut i = first;
        let (start, end) = loop {
            if i >= last {
                return None;
            }
            let c = self.chars[i];
            if c == '\\' && (quote != '\'' || open.is_none()) {
                i += 2;
                continue;
            }
            if c == quote {
                match open {
                    Some(start) if i >= at => break (start, i),
                    Some(_) => open = None,
                    None => open = Some(i),
                }
            }
            i += 1;
        };
        if !around {
            return Some((start + 1, end));
        }
        let after = end + 1;
        if self.is(after, Class::Blank) {
            return Some((start, self.run(after, false)));
        }
        let mut before = start;
        while before > first && self.is(before - 1, Class::Blank) {
            before -= 1;
        }
        Some((before, after))
    }

    fn closing(&self, open: usize, pair: (char, char)) -> Option<usize> {
        let mut depth = 0usize;
        for (i, c) in self.chars.iter().enumerate().skip(open) {
            if *c == pair.0 {
                depth += 1;
            } else if *c == pair.1 {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        None
    }

    fn enclosed(
        &self,
        at: usize,
        pair: (char, char),
        around: bool,
        count: usize,
    ) -> Option<(usize, usize)> {
        let last = (at + 1).min(self.len());
        let (mut depth, mut left) = (0usize, count);
        let mut found = (0..last).rev().find(|i| {
            let c = self.chars[*i];
            if c == pair.1 && *i != at {
                depth += 1;
            } else if c == pair.0 {
                if depth == 0 {
                    left -= 1;
                    return left == 0;
                }
                depth -= 1;
            }
            false
        });
        if found.is_none() && count == 1 {
            found = (at..self.line(at).1).find(|i| self.chars[*i] == pair.0);
        }
        let open = found?;
        let close = self.closing(open, pair)?;
        Some(if around {
            (open, close + 1)
        } else {
            (open + 1, close)
        })
    }
}
