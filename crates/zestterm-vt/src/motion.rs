use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const DEFAULT_GAP: u32 = 40;
const STALL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Playback {
    #[default]
    Stopped,
    Waiting,
    Running,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Motion {
    playback: Playback,
    current: usize,
    plays: u32,
    played: u32,
    #[serde(skip)]
    since: Option<Instant>,
    #[serde(skip)]
    held: bool,
}

impl Motion {
    pub fn running(plays: u32) -> Self {
        Self {
            playback: Playback::Running,
            plays,
            ..Self::default()
        }
    }

    pub fn current(&self) -> usize {
        self.current
    }

    pub fn set_playback(&mut self, playback: Playback) {
        if self.playback == Playback::Stopped {
            self.since = None;
        }
        self.playback = playback;
        self.played = 0;
    }

    pub fn set_plays(&mut self, plays: u32) {
        self.plays = plays;
    }

    pub fn show(&mut self, frame: usize) {
        if self.current != frame {
            self.current = frame;
            self.since = None;
        }
    }

    pub fn removed(&mut self, frame: usize, left: usize) {
        let current = self.current - usize::from(self.current > frame);
        if self.current >= frame {
            self.since = None;
        }
        self.current = current.min(left.saturating_sub(1));
    }

    pub fn advance(&mut self, gaps: &[u32], now: Instant) -> Option<Instant> {
        let still = self.playback == Playback::Stopped || gaps.iter().all(|gap| *gap == 0);
        if still || gaps.len() < 2 || self.current >= gaps.len() {
            return None;
        }
        loop {
            let since = *self.since.get_or_insert(now);
            let due = since + Duration::from_millis(gaps[self.current].into());
            if now < due {
                return Some(due);
            }
            let held = self.held;
            self.held = !self.step(gaps);
            if self.held {
                return None;
            }
            let late = held || now.saturating_duration_since(due) > STALL;
            self.since = Some(if late { now } else { due });
        }
    }

    fn step(&mut self, gaps: &[u32]) -> bool {
        let (mut next, mut played) = (self.current, self.played);
        loop {
            next += 1;
            if next >= gaps.len() {
                if self.playback == Playback::Waiting {
                    return false;
                }
                played = played.saturating_add(1);
                if self.plays > 0 && played >= self.plays {
                    return false;
                }
                next = 0;
            }
            if gaps[next] > 0 {
                break;
            }
        }
        (self.current, self.played) = (next, played);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn frames_follow_their_own_gaps() {
        let start = Instant::now();
        let mut motion = Motion::running(0);
        let gaps = [10, 30, 20];
        let mut seen = Vec::new();
        for ms in [0, 9, 10, 39, 40, 59, 60, 70] {
            let due = motion.advance(&gaps, at(start, ms)).unwrap();
            seen.push((motion.current(), (due - start).as_millis()));
        }
        assert_eq!(
            seen,
            [
                (0, 10),
                (0, 10),
                (1, 40),
                (1, 40),
                (2, 60),
                (2, 60),
                (0, 70),
                (1, 100)
            ]
        );
    }

    #[test]
    fn late_frames_are_skipped_but_a_long_pause_is_not_caught_up() {
        let start = Instant::now();
        let mut motion = Motion::running(0);
        let gaps = [10; 5];
        motion.advance(&gaps, start);
        assert_eq!(motion.advance(&gaps, at(start, 35)), Some(at(start, 40)));
        assert_eq!(motion.current(), 3);
        let late = at(start, 60_000);
        assert_eq!(
            motion.advance(&gaps, late),
            Some(late + Duration::from_millis(10))
        );
        assert_eq!(motion.current(), 4);
    }

    #[test]
    fn a_limited_number_of_plays_ends_on_the_last_frame() {
        let start = Instant::now();
        let mut motion = Motion::running(2);
        let gaps = [10, 10];
        assert!(motion.advance(&gaps, start).is_some());
        assert!(motion.advance(&gaps, at(start, 25)).is_some());
        assert_eq!(motion.current(), 0);
        assert_eq!(motion.advance(&gaps, at(start, 45)), None);
        assert_eq!(motion.current(), 1);
        assert_eq!(motion.advance(&gaps, at(start, 500)), None);
        motion.set_playback(Playback::Running);
        assert!(motion.advance(&gaps, at(start, 510)).is_some());
        assert_eq!(motion.current(), 0);
    }

    #[test]
    fn waiting_holds_the_last_frame_until_more_arrive() {
        let start = Instant::now();
        let mut motion = Motion::default();
        motion.set_playback(Playback::Waiting);
        motion.advance(&[10, 10], start);
        assert_eq!(motion.advance(&[10, 10], at(start, 25)), None);
        assert_eq!(motion.current(), 1);
        assert!(motion.advance(&[10, 10, 10], at(start, 30)).is_some());
        assert_eq!(motion.current(), 2);
    }

    #[test]
    fn frames_without_a_gap_are_never_shown() {
        let start = Instant::now();
        let mut motion = Motion::running(0);
        for ms in 0..100 {
            motion.advance(&[0, 10, 0, 10, 0], at(start, ms));
            assert!([1, 3].contains(&motion.current()));
        }
        assert_eq!(motion.advance(&[0, 0], at(start, 200)), None);
    }

    #[test]
    fn removing_frames_keeps_the_current_one_valid() {
        let mut motion = Motion::default();
        motion.show(2);
        motion.removed(0, 3);
        assert_eq!(motion.current(), 1);
        motion.removed(2, 2);
        assert_eq!(motion.current(), 1);
        motion.removed(1, 1);
        assert_eq!(motion.current(), 0);
    }
}
