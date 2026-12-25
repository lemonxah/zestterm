use serde::{Deserialize, Serialize};

use crate::keys::Towards;

const SMALLEST_SHARE: f32 = 0.02;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    pub fn grown(&self, by: f32) -> Self {
        Self {
            x: self.x - by,
            y: self.y - by,
            width: self.width + 2.0 * by,
            height: self.height + 2.0 * by,
        }
    }

    pub fn within(&self, outer: &Self) -> Self {
        let (x, y) = (self.x.max(outer.x), self.y.max(outer.y));
        let right = (self.x + self.width).min(outer.x + outer.width);
        let bottom = (self.y + self.height).min(outer.y + outer.height);
        Self {
            x,
            y,
            width: (right - x).max(0.0),
            height: (bottom - y).max(0.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    Across,
    Down,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Pane(u32),
    Split {
        axis: Axis,
        share: f32,
        halves: Box<[Node; 2]>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Divider {
    pub axis: Axis,
    pub rect: Rect,
    pub path: Vec<usize>,
    pub whole: Rect,
}

fn cut(axis: Axis, share: f32, area: Rect, gap: f32) -> (Rect, Rect, Rect) {
    let total = match axis {
        Axis::Across => area.width,
        Axis::Down => area.height,
    };
    let room = (total - gap).max(0.0);
    let first = (room * share).round().clamp(0.0, room);
    let part = |start: f32, length: f32| match axis {
        Axis::Across => Rect {
            x: area.x + start,
            width: length,
            ..area
        },
        Axis::Down => Rect {
            y: area.y + start,
            height: length,
            ..area
        },
    };
    (
        part(0.0, first),
        part(first, gap),
        part(first + gap, room - first),
    )
}

impl Node {
    pub fn panes(&self) -> Vec<u32> {
        match self {
            Self::Pane(id) => vec![*id],
            Self::Split { halves, .. } => halves.iter().flat_map(Self::panes).collect(),
        }
    }

    pub fn rects(&self, area: Rect, gap: f32) -> Vec<(u32, Rect)> {
        match self {
            Self::Pane(id) => vec![(*id, area)],
            Self::Split {
                axis,
                share,
                halves,
            } => {
                let (first, _, second) = cut(*axis, *share, area, gap);
                let mut rects = halves[0].rects(first, gap);
                rects.extend(halves[1].rects(second, gap));
                rects
            }
        }
    }

    pub fn dividers(&self, area: Rect, gap: f32) -> Vec<Divider> {
        let Self::Split {
            axis,
            share,
            halves,
        } = self
        else {
            return Vec::new();
        };
        let (first, rect, second) = cut(*axis, *share, area, gap);
        let mut dividers = vec![Divider {
            axis: *axis,
            rect,
            path: Vec::new(),
            whole: area,
        }];
        for (index, part) in [first, second].into_iter().enumerate() {
            for mut divider in halves[index].dividers(part, gap) {
                divider.path.insert(0, index);
                dividers.push(divider);
            }
        }
        dividers
    }

    pub fn split(&mut self, id: u32, axis: Axis, new: u32) -> bool {
        match self {
            Self::Pane(own) if *own == id => {
                *self = Self::Split {
                    axis,
                    share: 0.5,
                    halves: Box::new([Self::Pane(id), Self::Pane(new)]),
                };
                true
            }
            Self::Pane(_) => false,
            Self::Split { halves, .. } => halves.iter_mut().any(|half| half.split(id, axis, new)),
        }
    }

    pub fn without(self, id: u32) -> Option<Self> {
        match self {
            Self::Pane(own) => (own != id).then_some(self),
            Self::Split {
                axis,
                share,
                halves,
            } => {
                let [first, second] = *halves;
                match (first.without(id), second.without(id)) {
                    (Some(first), Some(second)) => Some(Self::Split {
                        axis,
                        share,
                        halves: Box::new([first, second]),
                    }),
                    (rest, None) | (None, rest) => rest,
                }
            }
        }
    }

    pub fn set_share(&mut self, path: &[usize], value: f32) {
        let Self::Split { share, halves, .. } = self else {
            return;
        };
        match path.split_first() {
            Some((index, rest)) => halves[*index].set_share(rest, value),
            None => *share = value.clamp(SMALLEST_SHARE, 1.0 - SMALLEST_SHARE),
        }
    }

    fn path_to(&self, id: u32) -> Option<Vec<usize>> {
        match self {
            Self::Pane(own) => (*own == id).then(Vec::new),
            Self::Split { halves, .. } => halves.iter().enumerate().find_map(|(index, half)| {
                let mut path = half.path_to(id)?;
                path.insert(0, index);
                Some(path)
            }),
        }
    }

    pub fn resize(&mut self, id: u32, towards: Towards, by: f32, area: Rect, gap: f32) {
        let (axis, by) = match towards {
            Towards::Left => (Axis::Across, -by),
            Towards::Right => (Axis::Across, by),
            Towards::Up => (Axis::Down, -by),
            Towards::Down => (Axis::Down, by),
            Towards::Next => return,
        };
        let Some(path) = self.path_to(id) else {
            return;
        };
        let around: Vec<(Divider, usize)> = self
            .dividers(area, gap)
            .into_iter()
            .filter(|divider| divider.axis == axis && path.starts_with(&divider.path))
            .map(|divider| {
                let half = path[divider.path.len()];
                (divider, half)
            })
            .collect();
        let nearest = around
            .iter()
            .rev()
            .find(|(_, half)| *half == 0)
            .or(around.last());
        if let Some((divider, _)) = nearest {
            let moved = match axis {
                Axis::Across => divider.rect.x + by,
                Axis::Down => divider.rect.y + by,
            };
            self.move_divider(divider, moved, gap);
        }
    }

    pub fn move_divider(&mut self, divider: &Divider, to: f32, gap: f32) {
        let (start, total) = match divider.axis {
            Axis::Across => (divider.whole.x, divider.whole.width),
            Axis::Down => (divider.whole.y, divider.whole.height),
        };
        let room = total - gap;
        if room > 0.0 {
            self.set_share(&divider.path, (to - start) / room);
        }
    }
}

pub fn neighbour(rects: &[(u32, Rect)], from: u32, towards: Towards) -> Option<u32> {
    let index = rects.iter().position(|(id, _)| *id == from)?;
    let own = rects[index].1;
    if towards == Towards::Next {
        return Some(rects[(index + 1) % rects.len()].0);
    }
    let (x, y) = (own.x + own.width / 2.0, own.y + own.height / 2.0);
    let score = |rect: &Rect| {
        let (distance, start, end, middle) = match towards {
            Towards::Left => (own.x - rect.x - rect.width, rect.y, rect.height, y),
            Towards::Right => (rect.x - own.x - own.width, rect.y, rect.height, y),
            Towards::Up => (own.y - rect.y - rect.height, rect.x, rect.width, x),
            Towards::Down => (rect.y - own.y - own.height, rect.x, rect.width, x),
            Towards::Next => return None,
        };
        let aside = (start - middle).max(middle - start - end).max(0.0);
        (distance >= 0.0).then_some((aside, distance))
    };
    rects
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|(id, rect)| Some((*id, score(rect)?)))
        .min_by(|(_, a), (_, b)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))
        .map(|(id, _)| id)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub root: Node,
    pub active: u32,
    pub zoomed: bool,
    pub name: Option<String>,
    #[serde(skip)]
    pub bell: bool,
    #[serde(skip)]
    pub used: u64,
}

impl Tab {
    pub fn new(id: u32) -> Self {
        Self {
            root: Node::Pane(id),
            active: id,
            zoomed: false,
            name: None,
            bell: false,
            used: 0,
        }
    }

    pub fn rects(&self, area: Rect, gap: f32) -> Vec<(u32, Rect)> {
        if self.zoomed {
            vec![(self.active, area)]
        } else {
            self.root.rects(area, gap)
        }
    }

    pub fn dividers(&self, area: Rect, gap: f32) -> Vec<Divider> {
        if self.zoomed {
            Vec::new()
        } else {
            self.root.dividers(area, gap)
        }
    }

    pub fn without(mut self, id: u32) -> Option<Self> {
        let order = self.root.panes();
        self.root = self.root.without(id)?;
        if self.active == id {
            let index = order.iter().position(|pane| *pane == id).unwrap_or(0);
            let left = self.root.panes();
            self.active = left[index.saturating_sub(1).min(left.len() - 1)];
            self.zoomed = false;
        }
        self.zoomed &= matches!(self.root, Node::Split { .. });
        Some(self)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tabs {
    pub list: Vec<Tab>,
    pub current: usize,
}

impl Tabs {
    pub fn save(&self) -> Vec<u8> {
        postcard::to_stdvec(self).unwrap_or_default()
    }

    pub fn restore(saved: &[u8], panes: &[u32]) -> Self {
        let mut tabs: Self = postcard::from_bytes(saved).unwrap_or_default();
        let known: Vec<u32> = tabs.list.iter().flat_map(|tab| tab.root.panes()).collect();
        for gone in known.iter().filter(|id| !panes.contains(id)) {
            tabs.remove(*gone);
        }
        for id in panes.iter().filter(|id| !known.contains(id)) {
            tabs.list.push(Tab::new(*id));
        }
        tabs.current = tabs.current.min(tabs.list.len().saturating_sub(1));
        tabs
    }

    pub fn remove(&mut self, id: u32) {
        let Some(index) = self.holding(id) else {
            return;
        };
        let tab = self.list.remove(index);
        match tab.without(id) {
            Some(tab) => self.list.insert(index, tab),
            None => {
                if index == self.current {
                    self.current = self.latest_other(None).unwrap_or(0);
                } else if index < self.current {
                    self.current -= 1;
                }
            }
        }
    }

    pub fn holding(&self, id: u32) -> Option<usize> {
        self.list
            .iter()
            .position(|tab| tab.root.panes().contains(&id))
    }

    pub fn tab(&self) -> Option<&Tab> {
        self.list.get(self.current)
    }

    pub fn tab_mut(&mut self) -> Option<&mut Tab> {
        self.list.get_mut(self.current)
    }

    pub fn latest_other(&self, not: Option<usize>) -> Option<usize> {
        (0..self.list.len())
            .filter(|index| Some(*index) != not)
            .max_by_key(|index| self.list[*index].used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 201.0,
        height: 101.0,
    };

    fn three() -> Node {
        let mut root = Node::Pane(1);
        assert!(root.split(1, Axis::Across, 2));
        assert!(root.split(2, Axis::Down, 3));
        assert!(!root.split(9, Axis::Down, 4));
        root
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn splits_share_the_room_around_the_divider() {
        let root = three();
        assert_eq!(
            root.rects(AREA, 1.0),
            [
                (1, rect(0.0, 0.0, 100.0, 101.0)),
                (2, rect(101.0, 0.0, 100.0, 50.0)),
                (3, rect(101.0, 51.0, 100.0, 50.0)),
            ]
        );
        let dividers = root.dividers(AREA, 1.0);
        assert_eq!(dividers[0].rect, rect(100.0, 0.0, 1.0, 101.0));
        assert_eq!(dividers[1].rect, rect(101.0, 50.0, 100.0, 1.0));
        assert_eq!(dividers[1].path, [1]);
    }

    #[test]
    fn panes_are_never_smaller_than_nothing() {
        let tiny = rect(5.0, 5.0, 0.0, 0.0);
        for (_, rect) in three().rects(tiny, 1.0) {
            assert!(rect.width >= 0.0 && rect.height >= 0.0);
        }
    }

    #[test]
    fn removing_a_pane_gives_its_room_to_the_other() {
        let root = three().without(2).unwrap();
        assert_eq!(root.panes(), [1, 3]);
        assert_eq!(root.rects(AREA, 1.0)[1].1, rect(101.0, 0.0, 100.0, 101.0));
        assert_eq!(Node::Pane(1).without(1), None);
    }

    #[test]
    fn neighbours_are_found_by_position() {
        let rects = three().rects(AREA, 1.0);
        let go = |from, towards| neighbour(&rects, from, towards);
        assert_eq!(go(2, Towards::Left), Some(1));
        assert_eq!(go(3, Towards::Left), Some(1));
        assert_eq!(go(2, Towards::Down), Some(3));
        assert_eq!(go(3, Towards::Up), Some(2));
        assert_eq!(go(1, Towards::Left), None);
        assert!(go(1, Towards::Right).is_some());
        assert_eq!(go(3, Towards::Next), Some(1));
    }

    #[test]
    fn resizing_moves_the_nearest_divider() {
        let mut root = three();
        root.resize(1, Towards::Right, 20.0, AREA, 1.0);
        assert_eq!(root.rects(AREA, 1.0)[0].1.width, 120.0);
        root.resize(2, Towards::Left, 20.0, AREA, 1.0);
        assert_eq!(root.rects(AREA, 1.0)[0].1.width, 100.0);
        root.resize(3, Towards::Up, 10.0, AREA, 1.0);
        assert_eq!(root.rects(AREA, 1.0)[1].1.height, 40.0);
        root.resize(1, Towards::Left, 5000.0, AREA, 1.0);
        assert!(root.rects(AREA, 1.0)[0].1.width > 0.0);
    }

    #[test]
    fn closing_the_active_pane_picks_the_one_before() {
        let mut tab = Tab::new(1);
        tab.root = three();
        tab.active = 3;
        tab.zoomed = true;
        let tab = tab.without(3).unwrap();
        assert_eq!((tab.active, tab.zoomed), (2, false));
        let tab = tab.without(1).unwrap();
        assert_eq!((tab.active, tab.root.clone()), (2, Node::Pane(2)));
        assert_eq!(tab.without(2), None);
    }

    #[test]
    fn closing_a_tab_goes_back_to_the_last_used() {
        let mut tabs = Tabs {
            list: (1..=4).map(Tab::new).collect(),
            current: 3,
        };
        for (tab, used) in tabs.list.iter_mut().zip([1, 3, 2, 4]) {
            tab.used = used;
        }
        tabs.remove(4);
        assert_eq!(tabs.current, 1);
        tabs.remove(1);
        assert_eq!((tabs.current, tabs.tab().unwrap().active), (0, 2));
    }

    #[test]
    fn a_saved_layout_is_matched_to_the_panes_that_are_left() {
        let mut tabs = Tabs {
            list: vec![Tab::new(1), Tab::new(7)],
            current: 1,
        };
        tabs.list[0].root = three();
        let saved = tabs.save();
        assert_eq!(Tabs::restore(&saved, &[1, 2, 3, 7]), tabs);
        let partly = Tabs::restore(&saved, &[2, 9]);
        let panes: Vec<_> = partly.list.iter().map(|tab| tab.root.panes()).collect();
        assert_eq!(panes, [vec![2], vec![9]]);
        assert!(partly.current < 2);
        assert_eq!(Tabs::restore(b"?", &[4]).list, [Tab::new(4)]);
    }
}
