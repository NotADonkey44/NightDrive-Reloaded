//! The menu and render-phase waits share a way out. A stalled last pipeline
//! or a batch with no new shaders has no useful estimate of time left.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const EARLIEST: Duration = Duration::from_secs(10 * 60);
const LIMIT: Duration = Duration::from_secs(30 * 60);
const LONG_REST: Duration = Duration::from_secs(60 * 60);
const WINDOW: Duration = Duration::from_secs(5 * 60);
const EVERY: Duration = Duration::from_secs(5);

static RELEASED: AtomicBool = AtomicBool::new(false);

/// Stop showing the queue in play and do not start a second wait for it.
pub(super) fn released() -> bool {
    RELEASED.load(Ordering::Relaxed)
}

/// Each wait samples its own queue. Only the decision to release is shared.
/// Compute pipelines come first and are slower than the new shaders after
/// them. Never project one kind's rate onto the other.
#[derive(Default)]
pub(super) struct Pace {
    computes: bool,
    seen: VecDeque<(Duration, u64)>,
    last_progress: (Duration, u64),
}

#[derive(Debug, PartialEq, Eq)]
enum Reason {
    HourLeft,
    Stalled,
    Unknown,
    Limit,
}

impl Pace {
    fn due(&mut self, stood: Duration, computes: bool, made: u64, waiting: u64) -> Option<Reason> {
        if stood >= LIMIT {
            return Some(Reason::Limit);
        }
        if self.computes != computes {
            self.computes = computes;
            self.seen.clear();
        }
        // A completion between samples also restarts the five-minute clock.
        if self.seen.is_empty() || self.last_progress.1 != made {
            self.last_progress = (stood, made);
        }
        if self.seen.back().is_none_or(|last| stood.saturating_sub(last.0) >= EVERY) {
            self.seen.push_back((stood, made));
        }
        while self.seen.get(1).is_some_and(|second| stood.saturating_sub(second.0) >= WINDOW) {
            self.seen.pop_front();
        }
        if stood < EARLIEST {
            return None;
        }
        let &(from, before) = self.seen.front()?;
        let took = stood.saturating_sub(from);
        if waiting == 0 || took < WINDOW {
            return Some(Reason::Unknown);
        }
        if stood.saturating_sub(self.last_progress.0) >= WINDOW {
            return Some(Reason::Stalled);
        }
        // Count the one being compiled too. Compare before dividing so a
        // fractional second below an hour cannot round up to the cutoff.
        let done = u128::from(made.saturating_sub(before)) + 1;
        (took.as_nanos() * u128::from(waiting) >= LONG_REST.as_nanos() * done)
            .then_some(Reason::HourLeft)
    }

    /// Poll from either the menu or the barrier, even if no worker returns.
    pub(super) fn expired(&mut self, stood: Duration) -> bool {
        if released() {
            return true;
        }
        if !super::lets_go() {
            return false;
        }
        let computes = super::WAITING_COMPUTES.load(Ordering::Relaxed);
        let reason = if computes > 0 {
            self.due(stood, true, super::FINISHED_COMPUTES.load(Ordering::Relaxed), computes)
        } else {
            self.due(stood, false, super::FINISHED_SHADERS.load(Ordering::Relaxed),
                super::WAITING_SHADERS.load(Ordering::Relaxed))
        };
        let Some(reason) = reason else { return false };
        release(stood, reason);
        true
    }
}

fn release(stood: Duration, reason: Reason) {
    // Relaxed elects one caller to end the hold. The queue and input have
    // their own synchronization. Leave all outstanding work accounted for.
    if !RELEASED.swap(true, Ordering::Relaxed) {
        if super::warming_up() {
            super::end_hold();
        }
        tracing::warn!(
            stood_s = stood.as_secs(),
            still_queued = super::waiting(),
            reason = match reason {
                Reason::HourLeft => "at least an hour left at the pace of the last five minutes",
                Reason::Stalled => "no progress in five minutes",
                Reason::Unknown => "no useful time estimate",
                Reason::Limit => "thirty minutes elapsed",
            },
            "pipelines: preparation will continue in play. First uses may hitch. Set LARP_PRELOAD_LET_GO=0 to wait for all"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{begin_hold, holding_input, input_given_at, warming_up};
    use super::super::super::isolated_pipeline_test;

    fn seconds(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn an_hour_left_releases_at_ten_minutes_but_a_second_less_does_not() {
        // 299 completions plus the current job in 300 seconds.
        for computes in [true, false] {
            for (waiting, expected) in [(3599, None), (3600, Some(Reason::HourLeft)), (3601, Some(Reason::HourLeft))] {
                let mut pace = Pace::default();
                assert_eq!(pace.due(seconds(300), computes, 10, waiting + 299), None);
                assert_eq!(pace.due(seconds(599), computes, 309, waiting), None);
                assert_eq!(pace.due(seconds(600), computes, 309, waiting), expected);
            }
        }
    }

    #[test]
    fn steady_short_estimates_wait_until_thirty_minutes() {
        let mut pace = Pace::default();
        for s in 0..1800 {
            assert_eq!(pace.due(seconds(s), false, s, 2100 - s), None, "at {s} s");
        }
        assert_eq!(pace.due(seconds(1800), false, 1800, 300), Some(Reason::Limit));
    }

    #[test]
    fn a_last_completion_between_readings_buys_five_minutes() {
        let mut pace = Pace::default();
        for s in 0..601 {
            assert_eq!(pace.due(seconds(s), true, s.min(301), 302 - s.min(301)), None);
        }
        assert_eq!(pace.due(seconds(601), true, 301, 1), Some(Reason::Stalled));
    }

    #[test]
    fn cached_work_and_a_change_of_kind_have_no_useful_estimate() {
        let mut pace = Pace::default();
        assert_eq!(pace.due(seconds(300), true, 30, 31), None);
        assert_eq!(pace.due(seconds(600), true, 60, 1), None);
        assert_eq!(pace.due(seconds(601), false, 61, 12), Some(Reason::Unknown));
        let mut cached = Pace::default();
        assert_eq!(cached.due(Duration::ZERO, false, 0, 0), None);
        assert_eq!(cached.due(seconds(599), false, 0, 0), None);
        assert_eq!(cached.due(seconds(600), false, 0, 0), Some(Reason::Unknown));
    }

    #[test]
    fn the_menu_releases_input_without_a_hook_or_a_pace_and_the_barrier_does_not_wait_again() {
        isolated_pipeline_test(&[
            ("LARP_PRELOAD_LET_GO", ""), ("LARP_PRELOAD", "0"), ("LARP_FAST_DEFAULTS", "0"),
        ], || {
            let mut pace = Pace::default();
            begin_hold();
            assert!(holding_input());
            assert!(!pace.expired(Duration::from_secs(599)));
            assert!(holding_input());
            assert!(pace.expired(Duration::from_secs(600)));
            assert!(!holding_input());
            assert!(!warming_up());
            let given = input_given_at().expect("the script clock has started");
            assert!(Pace::default().expired(Duration::ZERO));
            assert_eq!(input_given_at(), Some(given));
        });
    }

    #[test]
    fn the_barrier_can_reach_the_deadline_after_the_menu_drained() {
        isolated_pipeline_test(&[("LARP_PRELOAD_LET_GO", "1"), ("LARP_PRELOAD", "")], || {
            let mut pace = Pace::default();
            assert!(!warming_up());
            assert!(!pace.expired(Duration::from_secs(599)));
            assert!(pace.expired(Duration::from_secs(600)));
            assert!(released());
        });
    }

    #[test]
    fn a_preload_run_or_an_explicit_wait_keeps_its_hold() {
        for (preload, allow) in [("1", "1"), ("0", "0")] {
            isolated_pipeline_test(&[("LARP_PRELOAD", preload), ("LARP_PRELOAD_LET_GO", allow)], || {
                let mut pace = Pace::default();
                begin_hold();
                assert!(!pace.expired(Duration::from_secs(3600)));
                assert!(holding_input());
                assert!(!released());
            });
        }
    }
}
