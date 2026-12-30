//! A rise of the system's budget that comes late is not followed at once
//! (`LARP_CARD_BUDGET_HOLD=1`).
//!
//! The system also raises the budget when memory of the programs behind the
//! title was pushed out of the card. They ask for it again, so a card
//! filled up to the new budget moves memory to and fro: frames then take
//! many times as long, and stay so. A fall says how much there is; a rise
//! alone does not. So the layer keeps to the budget it had ([`Kept`]):
//!
//! - a fall counts at once, and is the new budget kept to when it lasted
//!   [`LASTED`] (a shorter one, or one while another window is in front, is
//!   forgotten: the system cuts the budget of a program in the back);
//! - with less than [`SMALL_CARD`] kept to, a rise counts at once: such a
//!   card needs all it can get, and a budget that was low because another
//!   program held the card comes back that way;
//! - from [`SMALL_CARD`] on, a rise by a quarter or more counts when it
//!   lasted [`LASTED`]: that is another program gone;
//! - a smaller one when it lasted [`CALM`], and then as much of it as was
//!   there all that time. Each has its own time: what is left of a rise by a
//!   quarter that went back in part lasts from then on, and a rise by a
//!   quarter that began as a smaller one need not last as long as that.
use std::time::{Duration, Instant};

use super::SMALL_CARD;

/// What a shorter change of the budget is: a passing one.
const LASTED: Duration = Duration::from_secs(20);
/// How long a rise by less than a quarter must have been there.
const CALM: Duration = Duration::from_secs(30 * 60);

/// Since when the system's budget has been on one side of the one kept to, and
/// the nearest to that in this time.
type Since = Option<(Instant, u64)>;

/// The budget the layer keeps to.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Kept {
    /// In bytes; 0 before the first look with the title in front.
    to: u64,
    /// The system's is lower.
    fall: Since,
    /// It is higher, and was by less than a quarter when this began.
    rise: Since,
    /// It is higher by a quarter or more.
    leap: Since,
}

/// `since` going on with `system`, or begun `now`.
fn go_on(since: Since, now: Instant, system: u64, nearest: fn(u64, u64) -> u64) -> Since {
    Some(since.map_or((now, system), |(began, was)| (began, nearest(was, system))))
}

/// The budget of `since`, if that is `lasts` ago or more.
fn lasted(since: Since, now: Instant, lasts: Duration) -> Option<u64> {
    since.filter(|&(began, _)| now.saturating_duration_since(began) >= lasts).map(|(_, nearest)| nearest)
}

impl Kept {
    pub(super) const NONE: Self = Self::at(0);

    const fn at(to: u64) -> Self {
        Self { to, fall: None, rise: None, leap: None }
    }

    /// A reported look without a valid local budget cannot establish stability.
    /// Keep the last accepted budget, but start the pending clocks afresh.
    pub(super) fn missed(&mut self) {
        *self = Self::at(self.to);
    }

    /// The budget to go by when the system's is `system`. `in_front`:
    /// whether the title's window is, asked only where it matters.
    fn look(&mut self, system: u64, now: Instant, in_front: impl FnOnce() -> bool) -> u64 {
        if system == self.to || (self.to != 0 && self.to < SMALL_CARD && system > self.to) {
            *self = Self::at(system);
            return system;
        }
        if !in_front() {
            *self = Self::at(self.to);
            return if self.to == 0 { system } else { system.min(self.to) };
        }
        if self.to == 0 {
            self.to = system;
            return system;
        }
        if system < self.to {
            *self = Self { fall: go_on(self.fall, now, system, u64::max), ..Self::at(self.to) };
        } else {
            self.fall = None;
            let leaps = system - self.to >= self.to / 4;
            self.leap = if leaps { go_on(self.leap, now, system, u64::min) } else { None };
            if !leaps || self.rise.is_some() {
                self.rise = go_on(self.rise, now, system, u64::min);
            }
        }
        let new = lasted(self.fall, now, LASTED)
            .or(lasted(self.leap, now, LASTED))
            // Taking a smaller rise now would reset the leap one look
            // before it qualifies. If it retreats, the smaller clock still runs.
            .or(lasted(self.rise, now, CALM).filter(|_| self.leap.is_none()));
        if let Some(to) = new {
            *self = Self::at(to);
        }
        system.min(self.to)
    }

    /// The limit for a look at the card (0: the system's budget as it is):
    /// what is kept to on a card with memory of its own, and `asked`, the
    /// launch's budget (0: none), where that is lower. `uma`: the card's
    /// memory is the PC's, whose budget moves with everything on it.
    pub(super) fn limit(
        &mut self,
        system: u64,
        asked: u64,
        uma: Option<bool>,
        now: Instant,
        in_front: impl FnOnce() -> bool,
    ) -> u64 {
        if system == 0 || uma != Some(false) {
            self.missed();
            return asked;
        }
        let kept = self.look(system, now, in_front);
        if asked == 0 { kept } else { asked.min(kept) }
    }
}

/// `LARP_CARD_BUDGET_HOLD` (off unless set to an on word). On by default once
/// runs with and without it on a card that slows down after a late rise show
/// that it helps: until then it only takes room from cards that do not.
pub(super) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_for(std::env::var_os("LARP_CARD_BUDGET_HOLD").as_deref()))
}

/// [`on`] for a value of the switch: only an on word turns the hold on.
fn on_for(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_CARD_BUDGET_HOLD", value).unwrap_or(false)
}

/// Says the first time a rise to `system` is not followed.
pub(super) fn say(kept: Kept, system: u64) {
    static SAID: std::sync::Once = std::sync::Once::new();
    if kept.to != 0 && system > kept.to {
        SAID.call_once(|| {
            tracing::info!(
                "card memory: the system's budget rose from {} to {} MB; followed once it lasted {} minutes, or {} s \
                 where it is a quarter more (without LARP_CARD_BUDGET_HOLD: at once) (said once)",
                kept.to >> 20,
                system >> 20,
                CALM.as_secs() / 60,
                LASTED.as_secs()
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    /// The budgets the layer goes by for the system's, one each second:
    /// runs of (how many seconds, the system's in MB, the title in front),
    /// and the budget at the end of each.
    fn after(runs: &[(u64, u64, bool)]) -> Vec<u64> {
        let (start, mut kept, mut second) = (Instant::now(), Kept::NONE, 0);
        runs.iter()
            .map(|&(seconds, system, front)| {
                let mut last = 0;
                for _ in 0..seconds {
                    last = kept.limit(system * MB, 0, Some(false), start + Duration::from_secs(second), || front) / MB;
                    assert!(last <= system, "never above the system's");
                    second += 1;
                }
                last
            })
            .collect()
    }

    #[test]
    fn a_late_rise_counts_when_it_was_there_for_half_an_hour() {
        let minute = 60;
        assert_eq!(
            after(&[
                (10, 15_209, true),
                // The desktop's programs: a fall, at once.
                (1, 12_020, true),
                (40 * minute, 12_020, true),
                // Late in the run, in two steps.
                (5 * minute, 12_460, true),
                (25 * minute, 13_806, true),
                (1, 13_806, true),
            ]),
            // (What was there all the time is the first step.)
            [15_209, 12_020, 12_020, 12_020, 12_020, 12_460]
        );
        // A rise that goes away again starts anew.
        assert_eq!(
            after(&[(60, 12_000, true), (29 * minute, 13_800, true), (1, 12_000, true), (29 * minute, 13_800, true)]),
            [12_000; 4]
        );
        assert_eq!(
            after(&[(60, 12_000, true), (29 * minute, 13_800, true), (1, 11_900, true), (29 * minute, 13_800, true)]),
            [12_000, 12_000, 11_900, 12_000]
        );
        assert_eq!(after(&[(60, 12_000, true), (30 * minute + 1, 13_800, true)]), [12_000, 13_800]);
    }

    #[test]
    fn a_budget_low_at_the_start_comes_back() {
        // Another program holds half of a 16 GB card, and goes.
        assert_eq!(after(&[(300, 7_000, true), (1, 9_000, true), (1, 15_200, true)]), [7_000, 9_000, 15_200]);
        // The same on a 24 GB card, where the low budget is no small one.
        assert_eq!(after(&[(300, 12_000, true), (20, 15_000, true), (1, 15_000, true)]), [12_000, 12_000, 15_000]);
        assert_eq!(after(&[(300, 12_000, true), (21, 14_999, true)]), [12_000, 12_000]);
        // As much of it as was there all that time.
        assert_eq!(after(&[(300, 12_000, true), (10, 15_200, true), (11, 16_000, true)]), [12_000, 12_000, 15_200]);
        // Also when a smaller rise came first: only the time of its own counts.
        assert_eq!(
            after(&[(300, 12_000, true), (600, 12_500, true), (20, 16_000, true), (1, 16_000, true)]),
            [12_000, 12_000, 12_000, 16_000]
        );
        // A small card, at any time of the run, however little it is.
        assert_eq!(after(&[(9_000, 6_000, true), (1, 6_100, true), (1, 7_100, true)]), [6_000, 6_100, 7_100]);
    }

    /// What is left of a rise by a quarter has to last as long as any other
    /// smaller one, from when it became that.
    #[test]
    fn a_smaller_rise_is_timed_from_when_it_is_one() {
        let half_an_hour = 30 * 60;
        assert_eq!(
            after(&[(60, 12_000, true), (20, 15_000, true), (half_an_hour, 13_200, true), (1, 13_200, true)]),
            [12_000, 12_000, 12_000, 13_200]
        );
        // Looked at only now and then: nobody knows what was there between.
        let (start, mut kept) = (Instant::now(), Kept::NONE);
        let mut look = |minutes: u64, system: u64| {
            let now = start + Duration::from_secs(60 * minutes);
            kept.limit(system * MB, 0, Some(false), now, || true) / MB
        };
        let looks = [(0, 12_000), (1, 15_000), (30, 13_200), (31, 13_200), (59, 13_200), (60, 13_200)];
        assert_eq!(looks.map(|(minutes, system)| look(minutes, system)), [12_000, 12_000, 12_000, 12_000, 12_000, 13_200]);
        // A leap in between that did not last takes nothing from it.
        assert_eq!(
            after(&[
                (60, 12_000, true),
                (half_an_hour - 60, 13_200, true),
                (10, 15_500, true),
                (50, 13_200, true),
                (1, 13_200, true)
            ]),
            [12_000, 12_000, 12_000, 12_000, 13_200]
        );
    }

    #[test]
    fn a_leap_keeps_its_time_when_a_smaller_rise_matures() {
        for high in [15_500, 17_000] {
            assert_eq!(
                after(&[(1, 12_000, true), (1_781, 13_200, true), (20, high, true), (1, high, true)]),
                [12_000, 12_000, 12_000, high]
            );
        }
        // If the leap retreats, the smaller rise has still earned its time.
        assert_eq!(
            after(&[(1, 12_000, true), (1_781, 13_200, true), (20, 15_500, true), (1, 13_200, true)]),
            [12_000, 12_000, 12_000, 13_200]
        );
    }

    #[test]
    fn an_unknown_budget_breaks_the_pending_clock_without_losing_the_budget() {
        let t = Instant::now();
        for (change, wait) in [(15_000, LASTED), (13_200, CALM), (10_800, LASTED)] {
            for missed in [0, 1, 2] {
                let mut kept = Kept::at(12_000 * MB);
                let first = kept.limit(change * MB, 0, Some(false), t, || true);
                assert_eq!(first, change.min(12_000) * MB);
                let unknown = t + Duration::from_secs(1);
                match missed {
                    0 => {
                        assert_eq!(kept.limit(0, 0, Some(false), unknown, || true), 0);
                    }
                    1 => {
                        assert_eq!(kept.limit(change * MB, 0, None, unknown, || true), 0);
                    }
                    _ => kept.missed(), // No local/non-local DXGI observation at all.
                }
                assert_eq!(kept.to, 12_000 * MB, "the already accepted budget survives");
                let resumed = t + wait;
                kept.limit(change * MB, 0, Some(false), resumed, || true);
                assert_eq!(kept.to, 12_000 * MB, "{change} after missed {missed}");
                kept.limit(change * MB, 0, Some(false), resumed + wait - Duration::from_secs(1), || true);
                assert_eq!(kept.to, 12_000 * MB);
                kept.limit(change * MB, 0, Some(false), resumed + wait, || true);
                assert_eq!(kept.to, change * MB);
            }
        }
    }

    #[test]
    fn a_rise_is_timed_while_the_title_is_in_front() {
        assert_eq!(
            after(&[(60, 12_000, true), (600, 16_000, false), (20, 16_000, true), (1, 16_000, true)]),
            [12_000, 12_000, 12_000, 16_000]
        );
        assert_eq!(
            after(&[(60, 12_000, true), (15, 16_000, true), (1, 16_000, false), (20, 16_000, true), (1, 16_000, true)]),
            [12_000, 12_000, 12_000, 12_000, 16_000]
        );
        // With little kept to it counts at once, whichever window is.
        assert_eq!(after(&[(60, 7_000, true), (1, 9_000, false), (1, 9_000, true)]), [7_000, 9_000, 9_000]);
    }

    #[test]
    fn a_passing_fall_counts_while_it_is_there_and_is_forgotten() {
        assert_eq!(
            after(&[(60, 12_000, true), (20, 10_500, true), (1, 12_000, true), (21, 10_500, true), (1, 12_000, true)]),
            [12_000, 10_500, 12_000, 10_500, 10_500]
        );
        // The system's cut for a program in the back, however long.
        assert_eq!(
            after(&[(60, 12_000, true), (600, 10_500, false), (1, 12_000, true), (600, 4_000, false), (1, 12_000, true)]),
            [12_000, 10_500, 12_000, 4_000, 12_000]
        );
        // Nor is the first look kept to while the title is not in front yet.
        assert_eq!(after(&[(60, 11_000, false), (1, 12_000, true)]), [11_000, 12_000]);
        // A fall that lasted counts as the most there was in that time.
        for (first, then) in [(11_000, 12_000), (12_000, 11_000)] {
            assert_eq!(
                after(&[(60, 14_000, true), (10, first, true), (11, then, true), (1, 13_000, true)]),
                [14_000, first, then, 12_000]
            );
        }
        // A rise is timed from when it came, not from the fall before it.
        assert_eq!(after(&[(60, 12_000, true), (10, 11_000, true), (20, 15_000, true), (1, 15_000, true)]), [
            12_000, 11_000, 12_000, 15_000
        ]);
    }

    #[test]
    fn the_launchs_budget_and_shared_memory_are_as_before() {
        let now = Instant::now();
        let limit = |kept: &mut Kept, system: u64, asked: u64, uma| kept.limit(system, asked, uma, now, || true);
        let (low, high) = (12_000 * MB, 13_800 * MB);
        let mut kept = Kept::NONE;
        assert_eq!(limit(&mut kept, low, 0, Some(false)), low);
        assert_eq!(limit(&mut kept, high, 0, Some(false)), low, "held");
        assert_eq!(limit(&mut kept, high, 8_000 * MB, Some(false)), 8_000 * MB);
        assert_eq!(limit(&mut kept, high, 13_000 * MB, Some(false)), low);
        for uma in [None, Some(true)] {
            let mut kept = Kept::NONE;
            assert_eq!(limit(&mut kept, low, 0, uma), 0);
            assert_eq!(limit(&mut kept, high, 0, uma), 0);
            assert_eq!(limit(&mut kept, high, 8_000 * MB, uma), 8_000 * MB);
        }
        // No budget reported: nothing to keep to.
        assert_eq!(limit(&mut kept, 0, 0, Some(false)), 0);
        assert_eq!(limit(&mut kept, high, 0, Some(false)), low);
    }

    #[test]
    fn the_hold_is_off_unless_it_is_asked_for() {
        let on = |value: Option<&str>| on_for(value.map(std::ffi::OsStr::new));
        for value in [None, Some(""), Some("0"), Some("off"), Some("false"), Some("no"), Some("hold")] {
            assert!(!on(value), "{value:?}");
        }
        for word in ["1", "on", "true", "yes"] {
            assert!(on(Some(word)), "{word}");
        }
    }
}
