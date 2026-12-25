use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::cell::{Cell, Color, Flags};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub cells: Vec<Cell>,
    pub wrapped: bool,
}

impl Row {
    pub(crate) fn blank(cols: usize, bg: Color) -> Self {
        Self {
            cells: vec![Cell::blank(bg); cols],
            wrapped: false,
        }
    }

    pub(crate) fn clear(&mut self, bg: Color) {
        Cell::erase(&mut self.cells, bg);
        self.wrapped = false;
    }

    fn kept(&self) -> usize {
        if self.wrapped {
            self.cells.len()
        } else {
            self.used()
        }
    }

    fn compact(&mut self) {
        let kept = self.kept();
        if self.cells.capacity() > kept {
            let mut cells = Vec::with_capacity(kept);
            cells.extend(self.cells.drain(..kept));
            self.cells = cells;
        }
    }

    pub fn text(&self) -> String {
        let mut text = String::new();
        for cell in &self.cells {
            if cell.flags.contains(Flags::WIDE_SPACER) {
                continue;
            }
            text.push(cell.ch);
            text.push_str(cell.combining());
        }
        text.truncate(text.trim_end().len());
        text
    }

    pub fn used(&self) -> usize {
        self.cells
            .iter()
            .rposition(|c| !c.is_blank())
            .map_or(0, |i| i + 1)
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Grid {
    pub rows: VecDeque<Row>,
    pub history: VecDeque<Row>,
    pub limit: usize,
    pub evicted: usize,
    loose: usize,
}

impl Grid {
    pub fn new(cols: usize, rows: usize, limit: usize) -> Self {
        Self {
            rows: (0..rows)
                .map(|_| Row::blank(cols, Color::Default))
                .collect(),
            history: VecDeque::new(),
            limit,
            evicted: 0,
            loose: 0,
        }
    }

    fn remember(&mut self, row: Row) -> Option<Row> {
        if self.limit == 0 {
            return Some(row);
        }
        self.history.push_back(row);
        self.loose += 1;
        if self.history.len() > self.limit {
            self.evicted += 1;
            return self.history.pop_front();
        }
        None
    }

    pub fn compact(&mut self) -> usize {
        let count = std::mem::take(&mut self.loose).min(self.history.len());
        let start = self.history.len() - count;
        self.history.range_mut(start..).for_each(Row::compact);
        count
    }

    pub fn scroll_up(&mut self, top: usize, bottom: usize, count: usize, cols: usize, bg: Color) {
        let count = count.min(bottom + 1 - top);
        let last = self.rows.len() - 1;
        for _ in 0..count {
            let Some(row) = self.rows.remove(top) else {
                return;
            };
            let recycled = if top == 0 {
                self.remember(row)
            } else {
                Some(row)
            };
            let row = match recycled {
                Some(mut row) if row.cells.len() == cols => {
                    row.clear(bg);
                    row
                }
                _ => Row::blank(cols, bg),
            };
            if bottom == last {
                self.rows.push_back(row);
            } else {
                self.rows.insert(bottom, row);
            }
        }
    }

    pub fn scroll_down(&mut self, top: usize, bottom: usize, count: usize, bg: Color) {
        for _ in 0..count.min(bottom + 1 - top) {
            if let Some(mut row) = self.rows.remove(bottom) {
                row.clear(bg);
                self.rows.insert(top, row);
            }
        }
    }

    pub fn resize_plain(&mut self, cols: usize, rows: usize) {
        for row in &mut self.rows {
            row.cells.resize(cols, Cell::default());
            if row.cells[cols - 1].flags.contains(Flags::WIDE) {
                row.cells[cols - 1] = Cell::default();
            }
        }
        self.rows
            .resize_with(rows, || Row::blank(cols, Color::Default));
    }

    pub fn reflow(
        &mut self,
        cols: usize,
        rows: usize,
        cursor: (usize, usize),
    ) -> ((usize, usize), Vec<usize>) {
        let screen_line = self.history.len();
        let total = screen_line + self.rows.len();
        let cursor_line = self.history.len() + cursor.1;
        let mut source: Vec<Row> = self.history.drain(..).chain(self.rows.drain(..)).collect();
        let keep = source
            .iter()
            .rposition(|r| r.used() > 0)
            .map_or(0, |i| i + 1)
            .max(cursor_line + 1);
        source.truncate(keep);
        let blanks = total - keep;

        let mut out: Vec<Row> = Vec::with_capacity(source.len());
        let mut target = (0, 0);
        let mut line: Vec<Cell> = Vec::new();
        let mut mark = None;
        let mut anchor = 0;
        let mut starts = Vec::with_capacity(source.len());
        for (index, mut row) in source.into_iter().enumerate() {
            let wrapped = row.wrapped;
            starts.push(out.len() + line.len() / cols);
            if index == cursor_line {
                mark = Some(line.len() + cursor.0);
            }
            if index == screen_line {
                anchor = out.len() + line.len() / cols;
            }
            if !wrapped {
                row.cells.truncate(row.used());
            } else if row.cells.last().is_some_and(Cell::is_gap) {
                row.cells.pop();
            }
            line.append(&mut row.cells);
            if !wrapped {
                let position = wrap_line(std::mem::take(&mut line), cols, mark.take(), &mut out);
                if let Some(position) = position {
                    target = position;
                }
            }
        }
        if (!line.is_empty() || mark.is_some())
            && let Some(position) = wrap_line(line, cols, mark, &mut out)
        {
            target = position;
        }

        let used = out.len() - anchor.min(out.len());
        let first = if used > rows {
            out.len() - rows
        } else {
            anchor.saturating_sub(rows.saturating_sub(used + blanks))
        }
        .min(target.1);
        let overflow = out.len().saturating_sub(first + rows);
        out.truncate(out.len() - overflow);
        let screen = out.split_off(first);
        self.history = out.into();
        while self.history.len() > self.limit {
            self.history.pop_front();
            self.evicted += 1;
        }
        self.history.iter_mut().for_each(Row::compact);
        self.loose = 0;
        self.rows = screen.into();
        for row in &mut self.rows {
            row.cells.resize(cols, Cell::default());
        }
        self.rows
            .resize_with(rows, || Row::blank(cols, Color::Default));
        ((target.0, target.1 - first), starts)
    }
}

fn wrap_line(
    line: Vec<Cell>,
    cols: usize,
    mark: Option<usize>,
    out: &mut Vec<Row>,
) -> Option<(usize, usize)> {
    let mut target = None;
    let mut row = Vec::with_capacity(cols);
    let length = line.len();
    let mut cells = line.into_iter().enumerate();
    while let Some((index, cell)) = cells.next() {
        let wide = cell.flags.contains(Flags::WIDE) && cols > 1;
        let width = if wide { 2 } else { 1 };
        if row.len() + width > cols {
            if row.len() < cols {
                row.resize(cols, Cell::gap(Color::Default));
            }
            out.push(Row {
                cells: std::mem::replace(&mut row, Vec::with_capacity(cols)),
                wrapped: true,
            });
        }
        if mark == Some(index) {
            target = Some((row.len(), out.len()));
        }
        row.push(cell);
        if wide && let Some((index, spacer)) = cells.next() {
            if mark == Some(index) {
                target = Some((row.len(), out.len()));
            }
            row.push(spacer);
        }
    }
    if let Some(mark) = mark
        && target.is_none()
    {
        let column = row.len() + mark.saturating_sub(length);
        target = Some((column.min(cols - 1), out.len()));
    }
    out.push(Row {
        cells: row,
        wrapped: false,
    });
    target
}
