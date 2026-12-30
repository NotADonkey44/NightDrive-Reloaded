//! Present samples for diagnosing title pool pressure. Remove the opt-in
//! once repeatable routes identify the source of refusal bursts.
use super::Small;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ON: LazyLock<bool> = LazyLock::new(|| larp_core::switch::on("LARP_STREAM_SAMPLES"));

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Space {
    pages: i64,
    slots: i64,
}

impl Space {
    pub(super) fn enabled() -> Option<Self> {
        ON.then(Self::default)
    }

    /// The pager indexes each page once. Resting slots still have writers.
    pub(super) fn index(&mut self, small: Small, on: bool) {
        let free = small.occupied().count_zeros();
        if (1..16).contains(&free) {
            let sign = if on { 1 } else { -1 };
            self.pages += sign;
            self.slots += sign * i64::from(free);
        }
    }
}

/// A cache line of its own: different streaming threads write each counter.
#[derive(Default)]
#[repr(align(64))]
struct Counter(AtomicU64);

#[derive(Default)]
struct Activity {
    maps: Counter,
    released: Counter,
    streak: Counter,
}

// These independent statistics publish no data. A racing update can land
// on either side of a present without blocking a streaming worker.
static ACTIVITY: Activity = Activity {
    maps: Counter(AtomicU64::new(0)),
    released: Counter(AtomicU64::new(0)),
    streak: Counter(AtomicU64::new(0)),
};

impl Activity {
    fn observe(&self, enabled: bool, streak: u32) {
        if enabled {
            self.streak.0.fetch_max(u64::from(streak), Relaxed);
        }
    }

    fn drain(&self) -> [u64; 3] {
        [
            self.maps.0.swap(0, Relaxed),
            self.released.0.swap(0, Relaxed),
            self.streak.0.swap(0, Relaxed),
        ]
    }
}

// Copy under the title lock so present never races a volatile write or
// waits for the title. The two statistics can come from adjacent updates.
static USED: Counter = Counter(AtomicU64::new(0));
static BUDGET: Counter = Counter(AtomicU64::new(0));

pub(super) fn pool(read: impl FnOnce() -> (u64, u64)) {
    if *ON {
        let (used, budget) = read();
        USED.0.store(used, Relaxed);
        BUDGET.0.store(budget, Relaxed);
    }
}

pub(super) fn allocated() {
    if *ON {
        ACTIVITY.maps.0.fetch_add(1, Relaxed);
    }
}

pub(super) fn released(bytes: u64) {
    if *ON {
        ACTIVITY.released.0.fetch_add(bytes, Relaxed);
    }
}

pub(super) fn refused(streak: u32) {
    ACTIVITY.observe(*ON, streak);
}

#[derive(Default)]
pub(crate) struct Meter {
    previous: Option<[u64; 2]>,
    /// Present intervals since the first baseline, including gaps.
    seq: u64,
    /// Those not yet logged.
    waiting: Vec<Sample>,
}

impl Meter {
    fn delta(&mut self, totals: [u64; 2]) -> Option<[u64; 2]> {
        let before = self.previous.replace(totals)?;
        Some([
            totals[0].checked_sub(before[0])?,
            totals[1].checked_sub(before[1])?,
        ])
    }

    /// Only keeps the sample: a line written here would lengthen the interval
    /// the next sample measures.
    pub(crate) fn present(&mut self, present_us: u32) {
        if let Some(sample) = self.sample(present_us) {
            self.waiting.push(sample);
        }
    }

    /// Logs the samples kept. The caller holds a
    /// [`larp_core::logging::frame_report`], whose thread does the writing.
    pub(crate) fn report(&mut self) {
        for sample in self.waiting.drain(..) {
            tracing::info!("{sample}");
        }
    }

    #[cfg(test)]
    pub(super) fn waiting(&self) -> Vec<u64> {
        self.waiting.iter().map(|s| s.seq).collect()
    }

    pub(super) fn sample(&mut self, present_us: u32) -> Option<Sample> {
        if !*ON {
            return None;
        }
        // Once the first baseline exists, missing intervals and fresh
        // baselines must separate the samples on either side of a gap.
        if self.previous.is_some() || self.seq != 0 {
            self.seq += 1;
        }
        let [maps, released_bytes, streak] = ACTIVITY.drain();
        if super::ARENA[1].load(Relaxed) == 0 {
            self.previous = None;
            return None;
        }
        let [budget_refused, other_refused] = self.delta(super::refusal_totals())?;
        // Never wait behind a hand-out. Unknown is distinct from an empty pool.
        let (partial_pages, free_slots) = super::STATE
            .try_lock()
            .ok()
            .and_then(|state| state.as_ref()?.space.as_ref().map(|s| (s.pages, s.slots)))
            .unwrap_or((-1, -1));
        let level = crate::cardmem::pressure_level();
        let at_us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_micros()).unwrap_or(u64::MAX)
            });
        Some(Sample {
            seq: self.seq,
            at_us,
            present_us,
            pool_bytes: USED.0.load(Relaxed),
            budget_bytes: BUDGET.0.load(Relaxed),
            level,
            budget_refused,
            other_refused,
            maps,
            released_bytes,
            streak,
            partial_pages,
            free_slots,
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Sample {
    pub(super) seq: u64,
    /// When the interval ended, UTC since the Unix epoch. The line's own time
    /// is that of the report it went out with.
    at_us: u64,
    present_us: u32,
    pub(super) pool_bytes: u64,
    pub(super) budget_bytes: u64,
    level: u32,
    pub(super) budget_refused: u64,
    other_refused: u64,
    pub(super) maps: u64,
    pub(super) released_bytes: u64,
    pub(super) streak: u64,
    pub(super) partial_pages: i64,
    pub(super) free_slots: i64,
}

impl std::fmt::Display for Sample {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            seq,
            at_us,
            present_us,
            pool_bytes,
            budget_bytes,
            level,
            budget_refused,
            other_refused,
            maps,
            released_bytes,
            streak,
            partial_pages,
            free_slots,
        } = *self;
        write!(
            out,
            "stream sample: seq={seq} at_us={at_us} present_us={present_us} pool_bytes={pool_bytes} \
             budget_bytes={budget_bytes} level={level} \
             budget_refused={budget_refused} other_refused={other_refused} maps={maps} released_bytes={released_bytes} \
             streak={streak} partial_pages={partial_pages} free_slots={free_slots}"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reusable_slots_on_partial_pages_count() {
        let mut space = Space::default();
        for used in [0, u16::MAX] {
            space.index(
                Small {
                    gpu: false,
                    used,
                    resting: 0,
                },
                true,
            );
        }
        assert_eq!(space, Space::default());
        let page = Small {
            gpu: true,
            used: 1,
            resting: 6,
        };
        space.index(page, true);
        assert_eq!(
            space,
            Space {
                pages: 1,
                slots: 13
            }
        );
        space.index(page, false);
        assert_eq!(space, Space::default());
    }
}

#[cfg(test)]
mod accounting {
    use super::*;

    #[test]
    fn refusals_are_deltas_and_restarts_need_a_new_baseline() {
        let mut meter = Meter::default();
        assert_eq!(meter.delta([70, 5]), None);
        assert_eq!(meter.delta([78, 6]), Some([8, 1]));
        assert_eq!(meter.delta([78, 6]), Some([0, 0]));
        assert_eq!(meter.delta([0, 1]), None);
        assert_eq!(meter.delta([1, 1]), Some([1, 0]));
    }

    #[test]
    fn one_sample_takes_the_whole_interval_once() {
        let counters = Activity::default();
        counters.observe(false, 99);
        assert_eq!(counters.drain(), [0; 3]);
        counters.maps.0.fetch_add(3, Relaxed);
        counters.released.0.fetch_add(65536, Relaxed);
        for n in [7, 17, 1] {
            counters.observe(true, n);
        }
        assert_eq!(counters.drain(), [3, 65536, 17]);
        assert_eq!(counters.drain(), [0; 3]);
    }

    #[test]
    fn counters_of_different_threads_share_no_cache_line() {
        let counters = Activity::default();
        let line = |c: &Counter| std::ptr::from_ref(c).addr() / 64;
        let [a, b, c] = [&counters.maps, &counters.released, &counters.streak].map(line);
        assert!(a != b && b != c && a != c, "lines {a} {b} {c}");
    }

    /// Run with --features diagnostics -- --ignored --nocapture in release.
    #[test]
    #[ignore = "manual measurement of diagnostic increments, without logging"]
    fn sample_counter_cost() {
        use std::{hint::black_box, time::Instant};
        for enabled in [false, true] {
            let start = Instant::now();
            let activity = Activity::default();
            for i in 1..=1_000_000 {
                activity.observe(black_box(enabled), black_box(i));
            }
            eprintln!(
                "diagnostics={enabled} elapsed_ns={} peak={}",
                start.elapsed().as_nanos(),
                activity.drain()[2]
            );
        }
    }
}
