use std::path::PathBuf;

use crate::keys::Towards;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub rows: Vec<Vec<String>>,
}

fn file() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(base.join("zestterm/monitors"))
}

impl Layout {
    pub fn load() -> Option<Self> {
        let layout = Self::parse(&std::fs::read_to_string(file()?).ok()?);
        (!layout.rows.is_empty()).then_some(layout)
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = file().ok_or(std::io::ErrorKind::NotFound)?;
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        std::fs::write(path, self.text())
    }

    fn parse(text: &str) -> Self {
        let mut layout = Self::default();
        for line in text.lines() {
            let mut row: Vec<String> = Vec::new();
            for name in line.split_whitespace() {
                if layout.place(name).is_none() && !row.iter().any(|known| known == name) {
                    row.push(name.to_owned());
                }
            }
            if !row.is_empty() {
                layout.rows.push(row);
            }
        }
        layout
    }

    fn text(&self) -> String {
        self.rows.iter().map(|row| row.join(" ") + "\n").collect()
    }

    fn place(&self, name: &str) -> Option<(usize, usize)> {
        self.rows
            .iter()
            .enumerate()
            .find_map(|(row, names)| Some((row, names.iter().position(|known| known == name)?)))
    }

    pub fn add(&mut self, name: &str) {
        if self.place(name).is_some() {
            return;
        }
        match self.rows.last_mut() {
            Some(row) => row.push(name.to_owned()),
            None => self.rows.push(vec![name.to_owned()]),
        }
    }

    pub fn only(&self, present: impl Fn(&str) -> bool) -> Self {
        let rows = self
            .rows
            .iter()
            .map(|row| row.iter().filter(|name| present(name)).cloned().collect())
            .filter(|row: &Vec<String>| !row.is_empty())
            .collect();
        Self { rows }
    }

    pub fn merge(&mut self, arranged: &Self) {
        let mut merged = arranged.clone();
        for row in &self.rows {
            for (column, name) in row.iter().enumerate() {
                if merged.place(name).is_some() {
                    continue;
                }
                let before = row[..column]
                    .iter()
                    .rev()
                    .find_map(|known| merged.place(known));
                match before {
                    Some((row, column)) => merged.rows[row].insert(column + 1, name.clone()),
                    None => merged.add(name),
                }
            }
        }
        *self = merged;
    }

    pub fn shift(&mut self, name: &str, towards: Towards) {
        let Some((row, column)) = self.place(name) else {
            return;
        };
        match towards {
            Towards::Left if column > 0 => self.rows[row].swap(column, column - 1),
            Towards::Right if column + 1 < self.rows[row].len() => {
                self.rows[row].swap(column, column + 1);
            }
            Towards::Up | Towards::Down => {
                let up = towards == Towards::Up;
                let edge = if up { 0 } else { self.rows.len() - 1 };
                if row == edge {
                    if self.rows[row].len() == 1 {
                        return;
                    }
                    let name = self.rows[row].remove(column);
                    let at = if up { 0 } else { self.rows.len() };
                    self.rows.insert(at, vec![name]);
                    return;
                }
                let name = self.rows[row].remove(column);
                let target = if up { row - 1 } else { row + 1 };
                let at = column.min(self.rows[target].len());
                self.rows[target].insert(at, name);
                self.rows.retain(|row| !row.is_empty());
            }
            _ => {}
        }
    }

    pub fn left_edge(&self, name: &str, width: impl Fn(&str) -> f64) -> f64 {
        let Some((row, column)) = self.place(name) else {
            return 0.0;
        };
        let row = &self.rows[row];
        let total: f64 = row.iter().map(|name| width(name)).sum();
        let before: f64 = row[..column].iter().map(|name| width(name)).sum();
        before - total / 2.0
    }

    pub fn neighbour(
        &self,
        name: &str,
        towards: Towards,
        at: f64,
        width: impl Fn(&str) -> f64,
    ) -> Option<&str> {
        let (row, column) = self.place(name)?;
        let found = match towards {
            Towards::Left => self.rows[row].get(column.checked_sub(1)?)?,
            Towards::Right => self.rows[row].get(column + 1)?,
            Towards::Up | Towards::Down => {
                let target = if towards == Towards::Up {
                    row.checked_sub(1)?
                } else {
                    row + 1
                };
                let x = self.left_edge(name, &width) + at;
                let distance = |name: &String| {
                    let left = self.left_edge(name, &width);
                    (left - x).max(x - left - width(name)).max(0.0)
                };
                self.rows
                    .get(target)?
                    .iter()
                    .min_by(|a, b| distance(a).total_cmp(&distance(b)))?
            }
            Towards::Next => {
                let all: Vec<&String> = self.rows.iter().flatten().collect();
                let index = all.iter().position(|known| *known == name)?;
                all[(index + 1) % all.len()]
            }
        };
        (found != name).then_some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn width(name: &str) -> f64 {
        if name == "B" { 2560.0 } else { 1920.0 }
    }

    #[test]
    fn a_saved_layout_reads_back_without_repeats() {
        let layout = Layout::parse("D\nA B C\n\nB\n");
        assert_eq!(layout.text(), "D\nA B C\n");
        assert_eq!(Layout::parse(&layout.text()), layout);
    }

    #[test]
    fn screens_move_within_and_between_rows() {
        let mut layout = Layout::parse("A B C");
        layout.shift("A", Towards::Right);
        assert_eq!(layout.text(), "B A C\n");
        layout.shift("B", Towards::Left);
        assert_eq!(layout.text(), "B A C\n");
        layout.shift("A", Towards::Up);
        assert_eq!(layout.text(), "A\nB C\n");
        layout.shift("A", Towards::Up);
        assert_eq!(layout.text(), "A\nB C\n");
        layout.shift("C", Towards::Up);
        assert_eq!(layout.text(), "A C\nB\n");
        layout.shift("B", Towards::Up);
        assert_eq!(layout.text(), "B A C\n");
        layout.shift("C", Towards::Down);
        assert_eq!(layout.text(), "B A\nC\n");
    }

    #[test]
    fn neighbours_follow_the_picture() {
        let layout = Layout::parse("D\nA B C");
        let next = |name, towards, at| layout.neighbour(name, towards, at, width);
        assert_eq!(next("A", Towards::Left, 0.0), None);
        assert_eq!(next("A", Towards::Right, 0.0), Some("B"));
        assert_eq!(next("D", Towards::Down, 960.0), Some("B"));
        assert_eq!(next("C", Towards::Up, 960.0), Some("D"));
        assert_eq!(next("C", Towards::Next, 0.0), Some("D"));
        assert_eq!(next("B", Towards::Down, 0.0), None);
        assert_eq!(layout.left_edge("A", width), -3200.0);
    }

    #[test]
    fn unplugged_screens_keep_their_place() {
        let mut layout = Layout::parse("A B C");
        let mut arranged = layout.only(|name| name != "B");
        arranged.shift("A", Towards::Right);
        layout.merge(&arranged);
        assert_eq!(layout.text(), "C A B\n");
        layout.add("E");
        assert_eq!(layout.text(), "C A B E\n");
    }
}
