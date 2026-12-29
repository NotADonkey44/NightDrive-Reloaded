//! When the loading screen stops waiting for the queue: where the driver would need hours for the
//! rest, the world starts and the rest is made in play. This policy reads counts and the time; it
//! owns no pipeline, permit or thread.

use std::collections::VecDeque;
use std::time::Duration;

/// The loading screen stands at least this long: two [`WINDOW`]s, so a slow start alone does not
/// let go.
pub(super) const STANDS: Duration = Duration::from_secs(10 * 60);

/// It lets go only if the rest would take at least this long.
pub(super) const REST: Duration = Duration::from_secs(60 * 60);

/// The pace is that of the last minutes: the first pipelines of a list are small.
const WINDOW: Duration = Duration::from_secs(5 * 60);

/// Between two readings.
const EVERY: Duration = Duration::from_secs(5);

/// What was made so far and what waits, of the compute pipelines and of the new shaders of all.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Counts {
    pub(super) computes_made: u64,
    pub(super) computes_waiting: u64,
    pub(super) shaders_made: u64,
    pub(super) shaders_waiting: u64,
}

/// The pace, read every [`EVERY`] over the last [`WINDOW`]. Compute pipelines are made first and
/// are far slower than the graphics pipelines after them, so while any waits the rest is reckoned
/// from them alone: that is never more than the whole. After them it is reckoned from the new
/// shaders, measured anew (a pipeline of shaders the driver compiled before takes milliseconds).
#[derive(Default)]
pub(super) struct Pace {
    computes: bool,
    seen: VecDeque<(Duration, u64)>,
}

impl Pace {
    /// How long the rest would take, if it is time to let go. `stood` is how long the loading
    /// screen has stood.
    pub(super) fn lets_go(&mut self, stood: Duration, counts: Counts) -> Option<Duration> {
        let computes = counts.computes_waiting > 0;
        if self.computes != computes {
            *self = Self { computes, seen: VecDeque::new() };
        }
        let (made, waiting) = if computes {
            (counts.computes_made, counts.computes_waiting)
        } else {
            (counts.shaders_made, counts.shaders_waiting)
        };
        if self.seen.back().is_none_or(|last| stood.saturating_sub(last.0) >= EVERY) {
            self.seen.push_back((stood, made));
        }
        while self.seen.get(1).is_some_and(|second| stood.saturating_sub(second.0) >= WINDOW) {
            self.seen.pop_front();
        }
        let &(from, before) = self.seen.front()?;
        let took = stood.saturating_sub(from);
        // (one more than were made: the one being compiled now, so that a driver that stands
        // still has a pace too)
        let done = made.saturating_sub(before) + 1;
        let rest = Duration::from_secs_f64(took.as_secs_f64() * waiting as f64 / done as f64);
        (stood >= STANDS && took >= WINDOW && rest >= REST).then_some(rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A first start: 2,700 compute pipelines, one made every `each`, then 15,000 new shaders at
    /// `after` a second. The second at which the loading screen lets go, if it does before all
    /// are made.
    fn let_go_after(each: Duration, after: u64) -> Option<u64> {
        let computes_take = (each * 2700).as_secs();
        let mut pace = Pace::default();
        (0..computes_take + 15_000 / after).find(|&s| {
            let computes_made = ((u128::from(s) * 1000 / each.as_millis()) as u64).min(2700);
            let others = s.saturating_sub(computes_take) * after;
            let shaders_made = computes_made + others;
            pace.lets_go(Duration::from_secs(s), Counts {
                computes_made,
                computes_waiting: 2700 - computes_made,
                shaders_made,
                shaders_waiting: 17_700 - shaders_made,
            }).is_some()
        })
    }

    #[test]
    fn hours_of_rest_let_go_and_less_does_not() {
        // 15 s each, one after another: eleven hours.
        assert_eq!(let_go_after(Duration::from_secs(15), 1), Some(STANDS.as_secs()));
        // Under an hour in all, however slow against the graphics pipelines: at the pace of
        // these compute pipelines all 17,700 new shaders would take hours.
        assert_eq!(let_go_after(Duration::from_millis(1200), 50), None);
        assert_eq!(let_go_after(Duration::from_millis(250), 100), None);
    }

    /// The compute pipelines take 45 minutes, the shaders after them would take four hours: it
    /// lets go once their own pace is known.
    #[test]
    fn the_shaders_after_the_compute_pipelines_have_a_pace_of_their_own() {
        let at = let_go_after(Duration::from_secs(1), 1).expect("lets go");
        assert!((2700 + WINDOW.as_secs()..2700 + WINDOW.as_secs() + 10).contains(&at), "{at}");
    }

    #[test]
    fn a_driver_that_stands_still_lets_go_only_with_work_waiting() {
        for (waiting, lets) in [(500, true), (0, false)] {
            let mut pace = Pace::default();
            let counts = Counts { shaders_made: 170, shaders_waiting: waiting, ..Counts::default() };
            let any = (0..3600).any(|s| pace.lets_go(Duration::from_secs(s), counts).is_some());
            assert_eq!(any, lets, "{waiting}");
        }
    }
}
