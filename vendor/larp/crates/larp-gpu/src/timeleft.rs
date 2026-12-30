// SPDX-License-Identifier: GPL-3.0-or-later
//! How long the pipelines still being made will take, for the progress panel.
//!
//! The estimate is the work that is left at the pace of the last half minute, and there is
//! none while that pace says little: at the start, while the queue still grows, and while
//! one half of that time was much faster than the other. Hours are not said from
//! a few minutes: the slowest pipelines come first, and tens of thousands after them take
//! a minute. What is shown is rounded, stays for some seconds, and goes up only when the
//! estimate is clearly longer.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The pace is that of this long back.
const WINDOW: Duration = Duration::from_secs(30);
/// Less than this is no measure of the pace.
const MEASURED_FROM: Duration = Duration::from_secs(10);
const SAMPLE_EVERY: Duration = Duration::from_secs(1);
/// How long the estimate must differ from what is shown before that changes.
const STAYS: Duration = Duration::from_secs(5);
/// The same for a longer time than the one shown.
const STAYS_BEFORE_RISE: Duration = Duration::from_secs(10);
/// An estimate is not worth beginning with for less than this.
const WORTH_SAYING: f64 = 20.0;
/// An estimate over an hour is said only once this part of it has passed.
const LONG_SECS: f64 = 3600.0;
const LONG_AFTER: f64 = 1.0 / 8.0;

/// The queue at one moment: pipelines and new shaders, made and in all.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Queue {
    pub made: u64,
    pub of: u64,
    pub shaders_made: u64,
    pub shaders_of: u64,
}

impl Queue {
    /// The work done and in all, a new shader counting `weight` pipelines.
    fn work(self, weight: u64) -> (f64, f64) {
        let work = |pipelines, shaders| pipelines as f64 + shaders as f64 * weight as f64;
        (work(self.made, self.shaders_made), work(self.of, self.shaders_of))
    }
}

/// The time left as the panel says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Left {
    UnderAMinute,
    Minutes(u64),
}

impl Left {
    /// Whole minutes, and from ten on steps of five.
    fn round(secs: f64) -> Self {
        let minutes = secs / 60.0;
        if secs < 45.0 {
            Self::UnderAMinute
        } else if minutes < 9.5 {
            Self::Minutes((minutes.round() as u64).max(1))
        } else {
            Self::Minutes((minutes / 5.0).round() as u64 * 5)
        }
    }

    pub fn text(self) -> String {
        match self {
            Self::UnderAMinute => larp_core::i18n::text("overlay.time_left_short").into(),
            Self::Minutes(n) => larp_core::i18n::format("overlay.time_left", &[&n]),
        }
    }
}

/// How the estimate differs from what is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Appears,
    Goes,
    Falls,
    Rises,
}

#[derive(Default)]
pub(crate) struct TimeLeft {
    began: Option<Instant>,
    last_poll: Option<Instant>,
    last_progress: Option<(Instant, Queue)>,
    samples: VecDeque<(Instant, Queue)>,
    shown: Option<Left>,
    /// What would change, and since when.
    change: Option<(Change, Instant)>,
}

impl TimeLeft {
    /// What to show at `now`. To be called a few times a second with the same batch.
    pub fn update(&mut self, now: Instant, queue: Queue, weight: u64) -> Option<Left> {
        // The panel polls more often than we sample. A completion between
        // samples still starts the ten seconds, and a poll still ends a gap.
        let gap = self.last_poll.replace(now).is_some_and(|at| now.duration_since(at) >= MEASURED_FROM);
        if gap || self.last_progress.is_none_or(|(_, before)| {
            before.made != queue.made || before.shaders_made != queue.shaders_made
        }) {
            self.last_progress = Some((now, queue));
        }
        if gap || self.last_progress.is_some_and(|(at, _)| now.duration_since(at) >= MEASURED_FROM) {
            // Keep moving the baseline while stalled, so even the last
            // few seconds of a long pause stay out of the new pace.
            self.samples.clear();
            self.began = None;
            self.shown = None;
            self.change = None;
        }
        self.began.get_or_insert(now);
        if self.samples.back().is_none_or(|s| now.duration_since(s.0) >= SAMPLE_EVERY) {
            self.samples.push_back((now, queue));
        }
        while self.samples.front().is_some_and(|s| now.duration_since(s.0) > WINDOW) {
            self.samples.pop_front();
        }
        let secs = self.estimate(now, queue, weight);
        let next = secs.map(Left::round);
        let change = match (self.shown, next, secs) {
            (None, Some(_), Some(secs)) if secs >= WORTH_SAYING => Some(Change::Appears),
            (Some(_), None, _) => Some(Change::Goes),
            (Some(shown), Some(next), _) if next < shown => Some(Change::Falls),
            // Near the edge between two values the estimate would go back and forth.
            (Some(shown), _, Some(secs)) if Left::round(secs * 0.85) > shown => Some(Change::Rises),
            _ => None,
        };
        self.change = match (change, self.change) {
            (Some(change), Some((was, since))) if change == was => Some((was, since)),
            (change, _) => change.map(|c| (c, now)),
        };
        if let Some((change, since)) = self.change {
            let stays = if change == Change::Rises { STAYS_BEFORE_RISE } else { STAYS };
            if now.duration_since(since) >= stays {
                self.shown = next;
                self.change = None;
            }
        }
        self.shown
    }

    /// The seconds left, or `None` while the pace is not known.
    fn estimate(&self, now: Instant, queue: Queue, weight: u64) -> Option<f64> {
        let &(first_at, first) = self.samples.front()?;
        let span = now.duration_since(first_at);
        if span < MEASURED_FROM {
            return None;
        }
        let &(middle_at, middle) = self.samples.iter().find(|s| s.0.duration_since(first_at) >= span / 2)?;
        let (from, from_all) = first.work(weight);
        let (half, _) = middle.work(weight);
        let (done, all) = queue.work(weight);
        if all > from_all * 1.05 {
            return None;
        }
        let early = (half - from) / middle_at.duration_since(first_at).as_secs_f64();
        // (The newest sample can be the one in the middle after a long pause.)
        let late = (done - half) / now.duration_since(middle_at).as_secs_f64().max(0.001);
        if early <= 0.0 || late <= 0.0 || early > late * 2.0 || late > early * 2.0 {
            return None;
        }
        let secs = (all - done).max(0.0) * span.as_secs_f64() / (done - from);
        let passed = now.duration_since(self.began.unwrap_or(first_at)).as_secs_f64();
        (secs <= LONG_SECS || passed >= secs * LONG_AFTER).then_some(secs)
    }
}

/// [`TimeLeft`] of a queue whose compute pipelines are made first. Each of them brings a new
/// shader, and they take most of a cold start: 2,700 of 60,619 pipelines took ten of its
/// fourteen minutes on an RTX 4060, and the others go by at a thousand a second after them. At
/// the pace of the first the whole queue would take hours. So while any waits, the time is that
/// of the compute pipelines alone, and from the last one on that of the rest, measured anew.
#[derive(Default)]
pub(crate) struct ByKind {
    computes: bool,
    left: TimeLeft,
}

impl ByKind {
    /// [`TimeLeft::update`], with the compute pipelines among `all`: made, and not made yet.
    pub fn update(&mut self, now: Instant, computes: (u64, u64), all: Queue, weight: u64) -> Option<Left> {
        let (made, waiting) = computes;
        if self.computes != (waiting > 0) {
            *self = Self { computes: waiting > 0, left: TimeLeft::default() };
        }
        if waiting > 0 {
            self.left.update(now, Queue { made, of: made + waiting, shaders_made: 0, shaders_of: 0 }, 0)
        } else {
            self.left.update(now, all, weight)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cold start as one was seen: 2,700 compute pipelines at 4 a second, then 58,000 others,
    /// 15,000 new shaders among them, at 300 a second.
    #[test]
    fn a_cold_start_is_not_timed_at_the_pace_of_its_compute_pipelines() {
        const COMPUTES: f64 = 675.0;
        const ALL: f64 = COMPUTES + 58_000.0 / 300.0;
        let at = |t: f64| {
            let computes = (4.0 * t).min(2700.0) as u64;
            let others = (300.0 * (t - COMPUTES).clamp(0.0, ALL - COMPUTES)) as u64;
            let shaders = computes + others * 15 / 58;
            (computes, Queue { made: computes + others, of: 60_700, shaders_made: shaders, shaders_of: 17_700 })
        };
        let (start, mut by_kind, mut whole) = (Instant::now(), ByKind::default(), TimeLeft::default());
        let (mut said, mut said_whole) = (0, 0);
        for tick in 0..(ALL * 4.0) as u32 {
            let t = f64::from(tick) / 4.0;
            let (computes, all) = at(t);
            let now = start + Duration::from_secs_f64(t);
            if let Some(Left::Minutes(n)) = by_kind.update(now, (computes, 2700 - computes), all, 0) {
                let minutes = (ALL - t) / 60.0;
                assert!((n as f64 - minutes).abs() < 6.0, "{n} said with {minutes} to go");
                said += 1;
            }
            if whole.update(now, all, 0).is_some() && computes < 2700 {
                said_whole += 1;
            }
        }
        assert!(said > 2000, "{said}");
        assert_eq!(said_whole, 0, "the whole queue at their pace is hours: nothing to say while they are made");
    }

    #[test]
    fn a_pause_discards_the_old_time_and_needs_a_new_pace() {
        for polling in [false, true] {
            let (start, mut left) = (Instant::now(), TimeLeft::default());
            let mut at = |s, made| left.update(start + Duration::from_secs(s), plain(made, 6000.0), 0);
            for s in 0..=20 {
                let shown = at(s, 10.0 * s as f64);
                if s == 20 {
                    assert_eq!(shown, Some(Left::Minutes(10)));
                }
            }
            if polling {
                for s in 21..30 {
                    at(s, 200.0);
                }
            }
            assert_eq!(at(30, 200.0), None, "polling={polling}");
            for s in 31..45 {
                assert_eq!(at(s, 200.0 + (s - 30) as f64 * 20.0), None);
            }
            assert_eq!(at(45, 500.0), Some(Left::Minutes(5)));
        }
    }

    #[test]
    fn a_pause_starts_at_the_last_completion_between_samples() {
        let (start, mut left) = (Instant::now(), TimeLeft::default());
        let at = |tick: u64| start + Duration::from_millis(tick * 250);
        for tick in 0..=81 {
            left.update(at(tick), plain(5.0 * tick as f64, 6000.0), 0);
        }
        assert!(left.shown.is_some());
        for tick in 82..=120 {
            left.update(at(tick), plain(405.0, 6000.0), 0);
        }
        assert_eq!(left.began, Some(start));
        for tick in 121..=150 {
            assert_eq!(left.update(at(tick), plain(405.0, 6000.0), 0), None);
        }
        for tick in 151..=210 {
            let made = 405.0 + 5.0 * (tick - 150) as f64;
            let shown = left.update(at(tick), plain(made, 6000.0), 0);
            assert_eq!(shown, (tick == 210).then_some(Left::Minutes(4)));
        }
    }

    #[test]
    fn a_short_polling_gap_does_not_restart_a_moving_queue() {
        let (start, mut left) = (Instant::now(), TimeLeft::default());
        for ms in [0, 750, 10_250] {
            left.update(start + Duration::from_millis(ms), plain(ms as f64, 60_000.0), 0);
        }
        assert_eq!(left.began, Some(start));
        let after_gap = start + Duration::from_millis(20_250);
        left.update(after_gap, plain(20_250.0, 60_000.0), 0);
        assert_eq!(left.began, Some(after_gap));
    }

    fn plain(made: f64, of: f64) -> Queue {
        Queue { made: made as u64, of: of as u64, shaders_made: 0, shaders_of: 0 }
    }

    /// What is shown at each quarter of a second for `secs` seconds.
    fn run(secs: u32, weight: u64, at: impl Fn(f64) -> Queue) -> Vec<(f64, Option<Left>)> {
        let (start, mut left) = (Instant::now(), TimeLeft::default());
        (0..secs * 4)
            .map(|tick| {
                let t = f64::from(tick) / 4.0;
                (t, left.update(start + Duration::from_secs_f64(t), at(t), weight))
            })
            .collect()
    }

    fn changes(shown: &[(f64, Option<Left>)]) -> Vec<(f64, Option<Left>)> {
        let mut out = vec![(0.0, None)];
        for &(t, left) in shown {
            if out[out.len() - 1].1 != left {
                out.push((t, left));
            }
        }
        out
    }

    #[test]
    fn times_are_rounded_to_what_an_estimate_can_say() {
        let of = |secs| Left::round(secs);
        assert_eq!(of(0.0), Left::UnderAMinute);
        assert_eq!(of(44.0), Left::UnderAMinute);
        assert_eq!(of(46.0), Left::Minutes(1));
        assert_eq!(of(100.0), Left::Minutes(2));
        assert_eq!(of(560.0), Left::Minutes(9));
        assert_eq!(of(575.0), Left::Minutes(10));
        assert_eq!(of(1000.0), Left::Minutes(15));
    }

    #[test]
    fn a_steady_run_counts_down_calmly_and_truly() {
        const SECS: f64 = 660.0;
        // A pace that goes up and down by a third every few seconds.
        let shown = run(660, 1, |t| plain(100.0 * (t + (t * 1.3).sin() / 4.0), 100.0 * SECS));
        assert!(shown.iter().all(|&(t, left)| left.is_some() == (t >= 15.0)), "{:?}", changes(&shown));
        for &(t, left) in &shown {
            let minutes = (SECS - t) / 60.0;
            let off = match left {
                None => continue,
                Some(Left::UnderAMinute) => minutes - 0.75,
                Some(Left::Minutes(n)) => (n as f64 - minutes).abs() - if n >= 10 { 2.5 } else { 0.5 },
            };
            assert!(off < 0.4, "{left:?} with {minutes} minutes to go");
        }
        let changes = changes(&shown);
        assert_eq!(changes.last().unwrap().1, Some(Left::UnderAMinute));
        for pair in changes[1..].windows(2) {
            assert!(pair[1].1 < pair[0].1, "never up: {pair:?}");
            assert!(pair[1].0 - pair[0].0 > 15.0, "no jumping: {pair:?}");
        }
    }

    #[test]
    fn a_run_of_seconds_says_nothing() {
        for secs in [3u32, 12, 30] {
            let shown = run(secs, 1, |t| plain(100.0 * t, f64::from(secs) * 100.0));
            assert_eq!(changes(&shown).len(), 1, "{secs} s: {:?}", changes(&shown));
        }
    }

    #[test]
    fn a_pace_that_changes_or_a_queue_that_grows_says_nothing() {
        // Ten times as fast from the 60th second on.
        let made = |t: f64| if t < 60.0 { 10.0 * t } else { 600.0 + 100.0 * (t - 60.0) };
        let shown = run(120, 1, |t| plain(made(t), 24_600.0));
        let at = |t: f64| shown[(t * 4.0) as usize].1;
        assert_eq!(at(50.0), Some(Left::Minutes(40)));
        assert_eq!(at(75.0), None, "{:?}", changes(&shown));
        assert_eq!(at(110.0), Some(Left::Minutes(3)), "{:?}", changes(&shown));

        let growing = run(120, 1, |t| plain(50.0 * t, 5000.0 + 100.0 * t));
        assert_eq!(changes(&growing).len(), 1, "{:?}", changes(&growing));
        // Standing still.
        let stuck = run(120, 1, |t| plain(100.0 * t.min(40.0), 70_000.0));
        assert_eq!(stuck[39 * 4].1, Some(Left::Minutes(10)));
        assert_eq!(stuck.last().unwrap().1, None);
    }

    /// Two a second of 84,000, for some minutes, and then the fast ones.
    #[test]
    fn hours_are_not_said_from_a_few_slow_minutes() {
        let made = |t: f64| if t < 420.0 { 2.0 * t } else { 840.0 + 900.0 * (t - 420.0) };
        let shown = run(500, 1, |t| plain(made(t), 84_000.0));
        let at = |t: f64| shown[(t * 4.0) as usize].1;
        assert_eq!(at(400.0), None, "{:?}", changes(&shown));
        assert_eq!(at(460.0), Some(Left::Minutes(1)), "{:?}", changes(&shown));

        // A batch that does take hours says so once it has run for long enough.
        let shown = run(2400, 1, |t| plain(5.0 * t, 84_000.0));
        let at = |t: f64| shown[(t * 4.0) as usize].1;
        assert_eq!(at(1200.0), None);
        assert_eq!(at(2380.0), Some(Left::Minutes(240)), "{:?}", changes(&shown));
    }

    /// The pipelines with new shaders come first and take nearly all the time.
    #[test]
    fn new_shaders_count_by_their_weight() {
        let at = |t: f64| Queue {
            made: (10.0 * t) as u64,
            of: 10_000,
            shaders_made: (10.0 * t) as u64,
            shaders_of: 2000,
        };
        // 100 a second of 28,000.
        let shown = run(41, 9, at);
        assert_eq!(shown.last().unwrap().1, Some(Left::Minutes(4)));
        // Loaded from the cache a shader costs nothing: 10,000 pipelines, 10 a second.
        let shown = run(41, 0, at);
        assert_eq!(shown.last().unwrap().1, Some(Left::Minutes(15)));
    }

    #[test]
    fn every_language_says_the_time() {
        use larp_core::i18n::{languages, lookup_for};
        assert!(languages().count() > 1);
        for (tag, _) in languages() {
            for key in ["overlay.time_left", "overlay.time_left_short"] {
                let text = lookup_for(tag, key).unwrap();
                // A text that is missing comes in English.
                assert!(tag == "en" || Some(text) != lookup_for("en", key), "{tag}: no {key}");
                assert_eq!(text.matches("{0}").count(), usize::from(key == "overlay.time_left"), "{tag}");
            }
        }
        assert!(Left::Minutes(4).text().contains('4'));
    }
}
