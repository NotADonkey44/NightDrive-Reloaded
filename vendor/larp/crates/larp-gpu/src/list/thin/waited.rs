//! How long the title's submissions stand waiting for their lists'
//! translation, said once a minute in the log.
//!
//! A submission takes the lists of ours for the title's
//! ([`super::submitted`]) and waits for each that is not translated to its
//! end. A list no thread of ours has begun it translates itself meanwhile;
//! that time counts as waited too, since it is time in which the title's
//! submitting thread does not go on. The waits elsewhere (a call that needs
//! the list of ours at once, the rewrite of a global table) are not a
//! submission's and are not counted.
//!
//! The counts are relaxed adds. The clock is read around a wait only, so a
//! submission whose lists are all translated reads none.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Between two lines.
const EVERY: Duration = Duration::from_secs(60);

/// The counts since the last line.
struct Counts {
    submissions: AtomicU64,
    waited: AtomicU64,
    waited_ns: AtomicU64,
    longest_ns: AtomicU64,
    frames: AtomicU64,
}

/// [`Counts`] taken for a line.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Sums {
    submissions: u64,
    waited: u64,
    waited_ns: u64,
    longest_ns: u64,
    frames: u64,
}

impl Counts {
    const fn new() -> Self {
        Self {
            submissions: AtomicU64::new(0),
            waited: AtomicU64::new(0),
            waited_ns: AtomicU64::new(0),
            longest_ns: AtomicU64::new(0),
            frames: AtomicU64::new(0),
        }
    }

    fn submission(&self, stood: Option<Duration>) {
        self.submissions.fetch_add(1, Relaxed);
        if let Some(stood) = stood {
            let ns = u64::try_from(stood.as_nanos()).unwrap_or(u64::MAX);
            self.waited.fetch_add(1, Relaxed);
            self.waited_ns.fetch_add(ns, Relaxed);
            self.longest_ns.fetch_max(ns, Relaxed);
        }
    }

    /// The sums so far; the counts begin anew.
    fn take(&self) -> Sums {
        Sums {
            submissions: self.submissions.swap(0, Relaxed),
            waited: self.waited.swap(0, Relaxed),
            waited_ns: self.waited_ns.swap(0, Relaxed),
            longest_ns: self.longest_ns.swap(0, Relaxed),
            frames: self.frames.swap(0, Relaxed),
        }
    }

    /// A frame at `now`, with `since` the begin of the stretch a line is
    /// due for: the sums and the stretch's length once it is [`EVERY`] long.
    fn frame(&self, since: &mut Option<Instant>, now: Instant) -> Option<(Sums, Duration)> {
        self.frames.fetch_add(1, Relaxed);
        let began = *since.get_or_insert(now);
        let stretch = now.checked_duration_since(began).filter(|stretch| *stretch >= EVERY)?;
        *since = Some(now);
        Some((self.take(), stretch))
    }
}

static COUNTS: Counts = Counts::new();
/// Where the stretch of the next line began. Only the thread that presents
/// takes it.
static SINCE: Mutex<Option<Instant>> = Mutex::new(None);

/// A submission with lists written down ends its waits: `stood` is how long
/// it waited for those not yet translated to their end, none if all were.
pub(super) fn submission(stood: Option<Duration>) {
    COUNTS.submission(stood);
}

#[cfg(test)]
pub(super) fn waits() -> u64 {
    COUNTS.waited.load(Relaxed)
}

/// A frame the title presented: once a minute the line, where a submission
/// had lists written down.
pub(super) fn frame(now: Instant) {
    let due = COUNTS.frame(&mut SINCE.lock().unwrap_or_else(|e| e.into_inner()), now);
    if let Some(text) = due.and_then(|(sums, stretch)| text(sums, stretch)) {
        tracing::info!("{text}");
    }
}

/// The line for `sums` over `stretch`; none where no submission had a list
/// written down (the title's threads translated their own calls).
fn text(sums: Sums, stretch: Duration) -> Option<String> {
    if sums.submissions == 0 {
        return None;
    }
    let ms = |ns: u64| ns as f64 / 1e6;
    Some(format!(
        "deferred lists: in the last {} s {} of {} submissions waited for their lists' translation, {:.2} ms a frame \
         over {} frames, the longest wait {:.1} ms (LARP_DEFER_LISTS)",
        stretch.as_secs(),
        sums.waited,
        sums.submissions,
        ms(sums.waited_ns) / sums.frames.max(1) as f64,
        sums.frames,
        ms(sums.longest_ns),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_submission_that_did_not_wait_is_counted_and_adds_no_time() {
        let counts = Counts::new();
        counts.submission(None);
        counts.submission(Some(Duration::from_micros(1500)));
        counts.submission(Some(Duration::from_micros(500)));
        let sums = counts.take();
        assert_eq!(
            sums,
            Sums { submissions: 3, waited: 2, waited_ns: 2_000_000, longest_ns: 1_500_000, frames: 0 }
        );
        assert_eq!(counts.take(), Sums::default(), "the counts begin anew with a line");
    }

    #[test]
    fn the_line_is_due_once_a_minute_and_counts_every_frame() {
        let counts = Counts::new();
        let start = Instant::now();
        let mut since = None;
        assert_eq!(counts.frame(&mut since, start), None, "the first frame begins the stretch");
        counts.submission(Some(Duration::from_millis(3)));
        assert_eq!(counts.frame(&mut since, start + Duration::from_secs(59)), None);
        let (sums, stretch) = counts.frame(&mut since, start + Duration::from_secs(61)).expect("a minute is over");
        assert_eq!(stretch, Duration::from_secs(61));
        assert_eq!((sums.frames, sums.submissions, sums.waited), (3, 1, 1));
        assert_eq!(counts.frame(&mut since, start + Duration::from_secs(62)), None, "the next stretch begins at the line");
        let (sums, stretch) = counts.frame(&mut since, start + Duration::from_secs(121)).expect("the second minute");
        assert_eq!((stretch, sums.frames, sums.submissions), (Duration::from_secs(60), 2, 0));
    }

    #[test]
    fn a_clock_that_steps_back_gives_no_line_and_no_panic() {
        let counts = Counts::new();
        let start = Instant::now() + Duration::from_secs(100);
        let mut since = Some(start);
        assert_eq!(counts.frame(&mut since, start - Duration::from_secs(5)), None);
        assert_eq!(since, Some(start));
    }

    #[test]
    fn the_line_says_waits_a_frame_and_the_longest() {
        let sums = Sums { submissions: 9_600, waited: 4_800, waited_ns: 2_400_000_000, longest_ns: 6_300_000, frames: 1_200 };
        assert_eq!(
            text(sums, Duration::from_secs(60)).as_deref(),
            Some(
                "deferred lists: in the last 60 s 4800 of 9600 submissions waited for their lists' translation, 2.00 ms a \
                 frame over 1200 frames, the longest wait 6.3 ms (LARP_DEFER_LISTS)"
            )
        );
    }

    #[test]
    fn no_line_without_a_submission_of_lists_written_down_and_none_divided_by_no_frame() {
        assert_eq!(text(Sums { frames: 1_300, ..Sums::default() }, Duration::from_secs(60)), None);
        let line = text(Sums { submissions: 1, waited: 1, waited_ns: 1_000_000, longest_ns: 1_000_000, frames: 0 }, EVERY);
        assert!(line.expect("a line").contains("1.00 ms a frame over 0 frames"));
    }
}
