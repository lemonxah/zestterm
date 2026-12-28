use std::time::{Duration, Instant};

use zestterm_vt::Terminal;

use crate::config::AnimationConfig;
use crate::layout::Rect;

pub const FRAME: Duration = Duration::from_millis(16);
pub const SHORTEST_FRAME: Duration = Duration::from_millis(3);
const FADE_FRAME: Duration = Duration::from_millis(33);
const AT_REST: Duration = Duration::from_millis(5);
const HIDDEN: Duration = Duration::from_millis(100);
const HEAD_SHARE: f32 = 0.25;
const BELL_STRENGTH: f32 = 0.08;

pub type Corners = [[f32; 2]; 4];

#[derive(Clone, Copy, Debug)]
struct Glide<const N: usize> {
    from: [f32; N],
    to: [f32; N],
    times: [Duration; N],
    since: Instant,
}

fn remaining(elapsed: Duration, time: Duration) -> f32 {
    if elapsed >= time {
        return 0.0;
    }
    (-10.0 * elapsed.as_secs_f32() / time.as_secs_f32()).exp2()
}

impl<const N: usize> Glide<N> {
    fn new(from: [f32; N], to: [f32; N], time: Duration, since: Instant) -> Self {
        Self {
            from,
            to,
            times: [time; N],
            since,
        }
    }

    fn resting(at: [f32; N], now: Instant) -> Self {
        Self::new(at, at, Duration::ZERO, now)
    }

    fn at(&self, now: Instant) -> [f32; N] {
        let elapsed = now.saturating_duration_since(self.since);
        std::array::from_fn(|i| {
            self.to[i] + (self.from[i] - self.to[i]) * remaining(elapsed, self.times[i])
        })
    }

    fn end(&self) -> Instant {
        self.since + self.times.iter().max().copied().unwrap_or_default()
    }

    fn moving(&self, now: Instant) -> bool {
        now < self.end()
    }
}

pub struct Blink {
    pub opacity: f32,
    pub wait: Duration,
}

pub fn blink(elapsed: Duration, interval: Duration, fade: Duration) -> Blink {
    let phase = elapsed.as_millis() / interval.as_millis().max(1);
    let into = elapsed.saturating_sub(interval * phase as u32);
    let left = interval.saturating_sub(into);
    let on = phase.is_multiple_of(2);
    if phase == 0 || into >= fade {
        return Blink {
            opacity: if on { 1.0 } else { 0.0 },
            wait: left,
        };
    }
    let t = into.as_secs_f32() / fade.as_secs_f32();
    let eased = t * t * (3.0 - 2.0 * t);
    Blink {
        opacity: if on { eased } else { 1.0 - eased },
        wait: FADE_FRAME.min(left),
    }
}

pub fn flash(rung: Option<Instant>, now: Instant, time: Duration) -> f32 {
    rung.map_or(0.0, |since| {
        let elapsed = now.saturating_duration_since(since);
        if elapsed >= time {
            return 0.0;
        }
        BELL_STRENGTH * (1.0 - elapsed.as_secs_f32() / time.as_secs_f32())
    })
}

#[derive(Clone, Copy)]
struct Seen {
    top: usize,
    offset: usize,
    screen: (usize, usize, bool),
}

#[derive(Default)]
pub struct Scroll {
    seen: Option<Seen>,
    glide: Option<Glide<1>>,
}

impl Scroll {
    pub fn follow(&mut self, now: Instant, terminal: &Terminal, time: Duration) -> f32 {
        let seen = Seen {
            top: terminal.view_top(),
            offset: terminal.scroll_offset(),
            screen: (
                terminal.cols(),
                terminal.rows(),
                terminal.on_alternate_screen(),
            ),
        };
        let before = self
            .seen
            .replace(seen)
            .filter(|before| before.screen == seen.screen && !time.is_zero());
        let Some(before) = before else {
            self.glide = None;
            return 0.0;
        };
        if before.offset != seen.offset && before.top != seen.top {
            let moved = before.top as isize - seen.top as isize;
            let rows = terminal.rows();
            let above = rows.min(seen.top - terminal.first_line()) as f32;
            let below = rows.min(seen.offset) as f32;
            let lag = (self.lag(now) + moved as f32).clamp(-above, below);
            self.glide = Some(Glide::new([lag], [0.0], time, now));
        }
        self.lag(now)
    }

    fn lag(&self, now: Instant) -> f32 {
        self.glide.map_or(0.0, |glide| glide.at(now)[0])
    }

    pub fn end(&self) -> Option<Instant> {
        self.glide.map(|glide| glide.end())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Focus {
    pub tab: usize,
    pub window: Rect,
    pub cell: (f32, f32),
    pub pane: u32,
    pub area: Rect,
}

impl Focus {
    fn same_place(&self, other: &Self) -> bool {
        (self.tab, self.window, self.cell) == (other.tab, other.window, other.cell)
            && (self.pane != other.pane || self.area == other.area)
    }
}

#[derive(Default)]
struct Trail {
    glide: Option<Glide<8>>,
    waiting: Option<([f32; 8], Instant)>,
    hidden: Option<Instant>,
}

fn corners(rect: &Rect) -> [f32; 8] {
    let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
    [rect.x, rect.y, right, rect.y, right, bottom, rect.x, bottom]
}

fn corner_times(from: &[f32; 8], to: &[f32; 8], time: Duration) -> [Duration; 8] {
    let middle =
        |points: &[f32; 8], axis: usize| points.iter().skip(axis).step_by(2).sum::<f32>() / 4.0;
    let centre = [middle(to, 0), middle(to, 1)];
    let travel = [centre[0] - middle(from, 0), centre[1] - middle(from, 1)];
    let leads: [f32; 4] = std::array::from_fn(|i| {
        (to[2 * i] - centre[0]) * travel[0] + (to[2 * i + 1] - centre[1]) * travel[1]
    });
    let low = leads.iter().copied().fold(f32::INFINITY, f32::min);
    let high = leads.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    std::array::from_fn(|i| {
        let lead = if high > low {
            (leads[i / 2] - low) / (high - low)
        } else {
            0.0
        };
        time.mul_f32(1.0 - lead * (1.0 - HEAD_SHARE))
    })
}

fn hull(points: &[f32; 8]) -> Option<Corners> {
    let mut points: Corners = std::array::from_fn(|i| [points[2 * i], points[2 * i + 1]]);
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let turn = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let mut around: Vec<[f32; 2]> = Vec::with_capacity(8);
    for _ in 0..2 {
        let start = around.len();
        for point in points {
            while around.len() >= start + 2
                && turn(around[around.len() - 2], around[around.len() - 1], point) <= 0.0
            {
                around.pop();
            }
            around.push(point);
        }
        around.pop();
        points.reverse();
    }
    let last = *around.last().filter(|_| around.len() >= 3)?;
    Some(std::array::from_fn(|i| {
        around.get(i).copied().unwrap_or(last)
    }))
}

impl Trail {
    fn follow(
        &mut self,
        now: Instant,
        caret: Option<Rect>,
        (jump, crossed): (bool, bool),
        cell: (f32, f32),
        (time, start): (Duration, usize),
    ) -> Option<Corners> {
        let Some(caret) = caret else {
            self.hidden.get_or_insert(now);
            self.waiting = None;
            return None;
        };
        let to = corners(&caret);
        let hidden = self
            .hidden
            .take()
            .is_some_and(|since| now.saturating_duration_since(since) > HIDDEN);
        let skip = jump || hidden || time.is_zero();
        let Some(glide) = self.glide.as_mut().filter(|_| !skip) else {
            self.glide = Some(Glide::resting(to, now));
            self.waiting = None;
            return None;
        };
        if glide.to == to {
            self.waiting = None;
        } else {
            let across = (to[0] - glide.to[0]).abs() / cell.0;
            let down = (to[1] - glide.to[1]).abs() / cell.1;
            if !crossed && !glide.moving(now) && across.max(down) < start as f32 {
                *glide = Glide::resting(to, now);
                self.waiting = None;
            } else {
                match self.waiting {
                    Some((place, since)) if place == to => {
                        if now.saturating_duration_since(since) >= AT_REST {
                            let from = glide.at(now);
                            *glide = Glide {
                                from,
                                to,
                                times: corner_times(&from, &to, time),
                                since: now,
                            };
                            self.waiting = None;
                        }
                    }
                    _ => self.waiting = Some((to, now)),
                }
            }
        }
        glide.moving(now).then(|| hull(&glide.at(now))).flatten()
    }

    fn end(&self) -> Option<Instant> {
        let rested = self.waiting.map(|(_, since)| since + AT_REST);
        self.glide.map(|glide| glide.end()).max(rested)
    }
}

#[derive(Default)]
pub struct Motion {
    seen: Option<Focus>,
    crossed: bool,
    trail: Trail,
    border: Option<Glide<4>>,
}

impl Motion {
    pub fn follow(
        &mut self,
        now: Instant,
        focus: Focus,
        (caret, still): (Option<Rect>, bool),
        border: Option<Rect>,
        config: &AnimationConfig,
    ) -> (Option<Corners>, Option<Rect>) {
        let before = self.seen.replace(focus);
        let jump = before.is_none_or(|before| !before.same_place(&focus));
        self.crossed |= before.is_some_and(|before| before.pane != focus.pane);
        let trail = self.trail.follow(
            now,
            caret,
            (jump || !still, self.crossed),
            focus.cell,
            (config.time(config.cursor_trail), config.cursor_trail_start),
        );
        if self.trail.waiting.is_none() {
            self.crossed = false;
        }
        let time = config.time(config.pane_focus);
        let Some(rect) = border else {
            self.border = None;
            return (trail, None);
        };
        let to = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height];
        let glide = match self.border {
            Some(glide) if !jump && !time.is_zero() => {
                if glide.to == to {
                    glide
                } else {
                    Glide::new(glide.at(now), to, time, now)
                }
            }
            _ => Glide::resting(to, now),
        };
        self.border = Some(glide);
        let [left, top, right, bottom] = glide.at(now).map(f32::round);
        let border = Rect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        };
        (trail, Some(border))
    }

    pub fn end(&self) -> Option<Instant> {
        self.trail.end().max(self.border.map(|glide| glide.end()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: (f32, f32) = (10.0, 20.0);

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn caret(col: f32, row: f32) -> Rect {
        Rect {
            x: col * CELL.0,
            y: row * CELL.1,
            width: 2.0,
            height: CELL.1,
        }
    }

    fn focus(pane: u32, x: f32) -> Focus {
        Focus {
            tab: 0,
            window: Rect::default(),
            cell: CELL,
            pane,
            area: Rect {
                x,
                y: 0.0,
                width: 400.0,
                height: 400.0,
            },
        }
    }

    fn step(motion: &mut Motion, now: Instant, at: Focus, caret: Rect) -> Option<Corners> {
        let config = AnimationConfig::default();
        let shown = (Some(caret), true);
        motion.follow(now, at, shown, Some(at.area), &config).0
    }

    fn left_edge(corners: &Corners) -> f32 {
        corners.iter().map(|c| c[0]).fold(f32::INFINITY, f32::min)
    }

    fn right_edge(corners: &Corners) -> f32 {
        let xs = corners.iter().map(|c| c[0]);
        xs.fold(f32::NEG_INFINITY, f32::max)
    }

    #[test]
    fn the_trail_stretches_and_catches_up() {
        let (mut motion, start) = (Motion::default(), Instant::now());
        let at = focus(1, 0.0);
        assert!(step(&mut motion, start, at, caret(0.0, 0.0)).is_none());
        assert!(step(&mut motion, start + ms(10), at, caret(30.0, 0.0)).is_none());
        assert!(motion.end().unwrap() > start + ms(10));
        step(&mut motion, start + ms(20), at, caret(30.0, 0.0)).unwrap();
        let early = step(&mut motion, start + ms(50), at, caret(30.0, 0.0)).unwrap();
        let late = step(&mut motion, start + ms(100), at, caret(30.0, 0.0)).unwrap();
        assert!(right_edge(&early) - left_edge(&early) > 50.0, "{early:?}");
        assert!(left_edge(&late) > left_edge(&early));
        assert!(right_edge(&late) <= 302.5, "{late:?}");
        let end = motion.end().unwrap();
        assert!(step(&mut motion, end, at, caret(30.0, 0.0)).is_none());
        assert!(motion.end().unwrap() <= end);
    }

    #[test]
    fn typing_leaves_no_trail() {
        let (mut motion, start) = (Motion::default(), Instant::now());
        for col in 0..20 {
            let now = start + ms(30 * col);
            assert!(step(&mut motion, now, focus(1, 0.0), caret(col as f32, 0.0)).is_none());
            assert!(motion.end().unwrap() <= now);
        }
    }

    #[test]
    fn a_cursor_that_never_rests_leaves_no_trail() {
        let (mut motion, start) = (Motion::default(), Instant::now());
        for frame in 0..20u64 {
            let place = caret((frame * 7 % 30) as f32, (frame % 5) as f32);
            assert!(step(&mut motion, start + ms(16 * frame), focus(1, 0.0), place).is_none());
        }
    }

    #[test]
    fn resizing_and_long_absence_skip_the_trail() {
        let (mut motion, start) = (Motion::default(), Instant::now());
        let config = AnimationConfig::default();
        step(&mut motion, start, focus(1, 0.0), caret(0.0, 0.0));
        let mut resized = focus(1, 0.0);
        resized.area.width = 300.0;
        for wait in [10, 20, 30] {
            assert!(step(&mut motion, start + ms(wait), resized, caret(20.0, 3.0)).is_none());
        }
        motion.follow(start + ms(40), resized, (None, true), None, &config);
        for wait in [200, 210, 220] {
            assert!(step(&mut motion, start + ms(wait), resized, caret(2.0, 9.0)).is_none());
        }
    }

    #[test]
    fn the_trail_and_the_border_follow_the_focus_to_another_pane() {
        let (mut motion, start) = (Motion::default(), Instant::now());
        let config = AnimationConfig::default();
        step(&mut motion, start, focus(1, 0.0), caret(1.0, 0.0));
        let other = focus(2, 400.0);
        let mut follow = |wait| {
            let shown = (Some(caret(2.0, 0.0)), true);
            motion.follow(start + ms(wait), other, shown, Some(other.area), &config)
        };
        follow(10);
        assert!(follow(20).0.is_some());
        let x = follow(40).1.unwrap().x;
        assert!(x > 0.0 && x < 400.0, "{x}");
        assert_eq!(follow(2000), (None, Some(other.area)));
    }

    #[test]
    fn switched_off_means_still() {
        let (mut motion, start) = (Motion::default(), Instant::now());
        let config = AnimationConfig {
            enabled: false,
            ..AnimationConfig::default()
        };
        for (index, at) in [focus(1, 0.0), focus(2, 400.0)].into_iter().enumerate() {
            let now = start + ms(50 * index as u64);
            let shown = (Some(caret(9.0 * index as f32, 0.0)), true);
            let drawn = motion.follow(now, at, shown, Some(at.area), &config);
            assert_eq!(drawn, (None, Some(at.area)));
            assert!(motion.end().unwrap() <= now);
        }
    }

    #[test]
    fn the_hull_is_convex_and_keeps_its_direction() {
        let crossed = [0.0, 0.0, 10.0, 10.0, 10.0, 0.0, 0.0, 10.0];
        let hull = hull(&crossed).unwrap();
        for i in 0..4 {
            let (a, b, c) = (hull[i], hull[(i + 1) % 4], hull[(i + 2) % 4]);
            let turn = (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]);
            assert!(turn > 0.0);
        }
        assert!(super::hull(&[1.0; 8]).is_none());
    }

    #[test]
    fn blinking_fades_at_the_edges_only() {
        let (interval, fade) = (ms(500), ms(200));
        let at = |elapsed| blink(ms(elapsed), interval, fade);
        assert_eq!((at(0).opacity, at(0).wait), (1.0, interval));
        assert_eq!(at(499).opacity, 1.0);
        assert!((at(600).opacity - 0.5).abs() < 0.01);
        assert_eq!(at(600).wait, FADE_FRAME);
        assert_eq!((at(700).opacity, at(700).wait), (0.0, ms(300)));
        assert!((at(1100).opacity - 0.5).abs() < 0.01);
        assert_eq!(at(1300).opacity, 1.0);
        let hard = blink(ms(500), interval, Duration::ZERO);
        assert_eq!((hard.opacity, hard.wait), (0.0, interval));
    }

    #[test]
    fn only_moves_through_the_scrollback_glide() {
        let (mut scroll, start) = (Scroll::default(), Instant::now());
        let mut terminal = Terminal::new(10, 5, 100);
        let mut lag =
            |terminal: &Terminal, wait| scroll.follow(start + ms(wait), terminal, ms(200));
        terminal.feed(&b"line\r\n".repeat(30));
        assert_eq!(lag(&terminal, 0), 0.0);
        terminal.feed(b"more\r\nand more\r\n");
        assert_eq!(lag(&terminal, 10), 0.0);
        terminal.scroll_view(3);
        assert_eq!(lag(&terminal, 20), 3.0);
        let later = lag(&terminal, 60);
        assert!(later > 0.0 && later < 3.0);
        terminal.feed(b"up\r\n");
        assert!(lag(&terminal, 70) < later);
        assert_eq!(lag(&terminal, 400), 0.0);
        terminal.scroll_to_bottom();
        assert_eq!(lag(&terminal, 500), -4.0);
        terminal.resize(12, 5);
        assert_eq!(lag(&terminal, 510), 0.0);
    }

    #[test]
    fn the_bell_fades_out() {
        let start = Instant::now();
        assert_eq!(flash(None, start, ms(100)), 0.0);
        assert_eq!(flash(Some(start), start, ms(100)), BELL_STRENGTH);
        assert!(flash(Some(start), start + ms(50), ms(100)) < BELL_STRENGTH);
        assert_eq!(flash(Some(start), start + ms(100), ms(100)), 0.0);
        assert_eq!(flash(Some(start), start, Duration::ZERO), 0.0);
    }
}
