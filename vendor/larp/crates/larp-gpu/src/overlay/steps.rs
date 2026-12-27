//! The times from one shown picture to the next while frame generation runs, for the medium
//! performance panel: what the presenter that paces the pictures measures itself
//! (`crate::dlssfg`'s `ShownMeter`), generated ones and the title's alike. Streamline and AMD's
//! proxy swap chain present on their own and give only a count, so nothing comes here from them.
//! Each step has the token of the [`route`] its pictures came by, and the panel takes only those of
//! the present one: no time is kept from one presenter to the next.
//!
//! Put in without a lock and without a clock, by one thread at a time (the one that holds the
//! presenter); taken out by the title's frame thread at the panel's looks. Nothing is kept while
//! the medium panel does not show.

use std::sync::atomic::{AtomicU64, Ordering};

/// Steps kept until the next look, a power of two: four seconds of a thousand pictures a second.
/// Older ones are written over.
const KEPT: u64 = 4096;

pub(super) struct Steps {
    us: [AtomicU64; KEPT as usize],
    /// Low 3 bits identify the actual timing provider, high bits its epoch.
    route: AtomicU64,
    /// Steps put in so far.
    count: AtomicU64,
}

static STEPS: Steps = Steps::new();

impl Steps {
    pub(super) const fn new() -> Self {
        Self { us: [const { AtomicU64::new(0) }; KEPT as usize], route: AtomicU64::new(0), count: AtomicU64::new(0) }
    }

    /// The title's frame goes by `provider`, 1 to 7, or 0 where nobody times its pictures. Another
    /// one than before begins a new epoch, so that going there and back is not the same route.
    pub(super) fn route(&self, provider: u64) {
        let mut old = self.route.load(Ordering::Acquire);
        while old & 7 != provider {
            let next = (old.wrapping_add(8) & !7) | provider;
            match self.route.compare_exchange_weak(old, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break,
                Err(now) => old = now,
            }
        }
    }

    /// The provider with its epoch; 0 in the low 3 bits: nobody.
    pub(super) fn token(&self) -> u32 {
        self.route.load(Ordering::Acquire) as u32
    }

    pub(super) fn put(&self, token: u32, us: u32) {
        let n = self.count.load(Ordering::Relaxed);
        self.us[(n % KEPT) as usize].store((u64::from(token) << 32) | u64::from(us), Ordering::Relaxed);
        // Release: a look that sees the count sees the step.
        self.count.store(n + 1, Ordering::Release);
    }

    /// The steps of `token` put in since `from` in ms, oldest first; `from` is then now.
    pub(super) fn take(&self, from: &mut u64, token: u32) -> impl Iterator<Item = f32> + '_ {
        let n = self.count.load(Ordering::Acquire);
        let first = std::mem::replace(from, n).max(n.saturating_sub(KEPT));
        (first..n).filter_map(move |i| {
            let item = self.us[(i % KEPT) as usize].load(Ordering::Relaxed);
            ((item >> 32) as u32 == token).then_some(item as u32 as f32 / 1000.0)
        })
    }
}

/// A picture was shown `us` microseconds after the one before it, both by `token`.
pub(crate) fn put(token: u32, us: u32) {
    STEPS.put(token, us);
}

/// [`Steps::route`] of the presenter's. Said where a frame of the title's is shown, by what shows
/// it: that a proxy exists does not mean that it does. A frame that only steps aside from frame
/// generation (presented as it is, for want of a camera or for a screenshot) says nothing: the steps
/// before and after it are one route's, and only the one over it is left out.
pub(crate) fn route(provider: u64) {
    if super::perf::size() == super::perf::Size::Medium {
        STEPS.route(provider);
    }
}

/// The panel's size changed: the next frame begins anew.
pub(super) fn reset() {
    STEPS.route(0);
}

/// [`Steps::token`] of the presenter's.
pub(super) fn token() -> u32 {
    STEPS.token()
}

/// The current timed route, but only when the panel actually measures.
pub(crate) fn active_token() -> Option<u32> {
    if super::perf::size() != super::perf::Size::Medium {
        return None;
    }
    let token = token();
    (token & 7 != 0).then_some(token)
}

/// The overlay's own accepted-present timeline; the existing pacing meter
/// can still describe every attempted picture without polluting the panel.
#[derive(Default)]
pub(crate) struct Accepted {
    /// The picture shown last and its token, if the next one follows it.
    last: Option<(u32, std::time::Instant)>,
}

impl Accepted {
    /// The swap chain was given a picture of `token`, shown at `now` if it was `accepted`. Returns
    /// the step from the one before it, if both are of one route and in a row (`follows`: no frame
    /// was presented elsewhere between them).
    ///
    /// A refused picture is on no screen: the window is covered, or its mode is being changed. The
    /// rate does not count it, and the time over it is no step either, neither up to it nor on to
    /// the next one accepted: that would be as long as two or, with the window covered for a minute,
    /// a minute, where no picture came late. (A picture left out because it was late is another matter:
    /// the one before it stays on the screen for so long, and the step to the next one says so.)
    pub(crate) fn record(&mut self, token: Option<u32>, accepted: bool, follows: bool, now: std::time::Instant) -> Option<(u32, u32)> {
        let Some(token) = token.filter(|_| accepted) else {
            self.last = None;
            return None;
        };
        let (before_token, before) = self.last.replace((token, now))?;
        (follows && before_token == token).then_some((token, now.saturating_duration_since(before).as_micros().min(u128::from(u32::MAX)) as u32))
    }
}

/// The steps so far: where a [`take`] begins that wants none of them.
pub(super) fn now() -> u64 {
    STEPS.count.load(Ordering::Acquire)
}

/// [`Steps::take`] of the presenter's.
pub(super) fn take(from: &mut u64, token: u32) -> impl Iterator<Item = f32> {
    STEPS.take(from, token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_takes_each_step_once() {
        let steps = Steps::new();
        let mut from = 0;
        assert_eq!(steps.take(&mut from, 9).count(), 0);
        steps.put(9, 8_300);
        steps.put(9, 25_000);
        assert_eq!(steps.take(&mut from, 9).collect::<Vec<_>>(), [8.3, 25.0]);
        steps.put(9, 500);
        assert_eq!(steps.take(&mut from, 9).collect::<Vec<_>>(), [0.5]);
        assert_eq!(steps.take(&mut from, 9).count(), 0);
    }

    #[test]
    fn only_accepted_presents_anchor_a_step() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        let mut accepted = Accepted::default();
        assert_eq!(accepted.record(Some(9), true, true, at(0)), None);
        assert_eq!(accepted.record(Some(9), true, true, at(4)), Some((9, 4_000)));
        // Refused once, and then with the window covered for a minute: the row begins anew.
        assert_eq!(accepted.record(Some(9), false, true, at(6)), None);
        assert_eq!(accepted.record(Some(9), true, true, at(12)), None);
        assert_eq!(accepted.record(Some(9), true, true, at(20)), Some((9, 8_000)));
        assert_eq!(accepted.record(Some(9), false, true, at(28)), None);
        assert_eq!(accepted.record(Some(9), false, true, at(36)), None);
        assert_eq!(accepted.record(Some(9), true, true, at(60_000)), None);
        assert_eq!(accepted.record(Some(9), true, true, at(60_009)), Some((9, 9_000)));
        let at = |ms: u64| at(60_009 + ms);
        assert_eq!(accepted.record(Some(25), true, true, at(30)), None);
        assert_eq!(accepted.record(Some(25), true, true, at(37)), Some((25, 7_000)));
        assert_eq!(accepted.record(None, true, true, at(40)), None);
        assert_eq!(accepted.record(Some(25), true, true, at(50)), None);
    }

    #[test]
    fn quick_route_round_trip_does_not_mix_steps() {
        let steps = Steps::new();
        steps.route(1);
        let old = steps.token();
        steps.put(old, 8000);
        steps.route(0);
        steps.route(1);
        let new = steps.token();
        assert_ne!(old, new);
        steps.put(new, 20000);
        assert_eq!(steps.take(&mut 0, new).collect::<Vec<_>>(), [20.0]);
    }

    #[test]
    fn steps_no_look_took_are_written_over() {
        let steps = Steps::new();
        for i in 0..KEPT as u32 + 3 {
            steps.put(9, i * 1000);
        }
        let taken: Vec<f32> = steps.take(&mut 0, 9).collect();
        assert_eq!((taken.len(), taken[0], taken[taken.len() - 1]), (4096, 3.0, 4098.0));
    }
}
