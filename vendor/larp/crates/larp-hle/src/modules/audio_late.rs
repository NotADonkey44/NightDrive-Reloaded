//! Whether threads of the sound path came back late from a short wait, said once a minute, and
//! only when they did.
//!
//! Sound breaks up when a thread that feeds it does not run in time, and nothing else in the log
//! shows that. Two kinds ask Windows to wake them after 1 or 2 ms, over and over: the XMA decoder
//! between its passes, and threads of the title at normal priority and above. Measured is the time
//! by the clock from before the wait to after it, less what was asked. That a thread came back
//! late is all it says: no free processor is one reason, but the time does not tell it from
//! another (a coarse timer, a stopped process), nor which thread had the processor.

use std::sync::Mutex;
use std::time::Duration;

/// Later than this counts. Above a tick of Windows' coarse timer, which it goes back to for a
/// program whose window is out of sight.
const LATE: Duration = Duration::from_millis(20);

/// One kind of lateness since the last line.
struct Gauge(Mutex<Taken>);

/// A [`Gauge`]'s values, taken for the line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Taken {
    times: u32,
    longest_us: u32,
    unpacking: u32,
}

impl Gauge {
    const fn new() -> Self {
        Self(Mutex::new(Taken { times: 0, longest_us: 0, unpacking: 0 }))
    }

    /// Counts a wait that was to take `asked` and took `took`, if that is late, and says whether
    /// it was. Costs a compare otherwise.
    #[inline]
    fn note(&self, asked: Duration, took: Duration, unpacking: impl FnOnce() -> usize) -> bool {
        let late = took.saturating_sub(asked);
        if late < LATE {
            return false;
        }
        self.add(late, unpacking());
        true
    }

    // The minute must take the count and peak together. A peak left with a
    // zero count would never reach the log.
    #[cold]
    fn add(&self, late: Duration, unpacking: usize) {
        let us = u32::try_from(late.as_micros()).unwrap_or(u32::MAX);
        let unpacking = u32::try_from(unpacking).unwrap_or(u32::MAX);
        let mut minute = self.0.lock().unwrap_or_else(|e| e.into_inner());
        minute.times = minute.times.saturating_add(1);
        if (us, unpacking) > (minute.longest_us, minute.unpacking) {
            minute.longest_us = us;
            minute.unpacking = unpacking;
        }
    }

    fn take(&self) -> Taken {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// The XMA decoder, back from its 2 ms between two passes.
static DECODER: Gauge = Gauge::new();
/// Threads of the title at normal priority and above, back from a sleep of 1 or 2 ms.
static TITLE: Gauge = Gauge::new();

/// The decoder thread waited `took` where it asked for `asked`.
pub(super) fn decoder(asked: Duration, took: Duration) {
    if !super::diagnostics_enabled() { return; }
    if DECODER.note(asked, took, super::super::dstorage::places::under_way) {
        larp_gpu::on_minute(report);
    }
}

/// A thread of the title at normal priority or above slept `took` where it asked for `asked`.
pub(crate) fn title(asked: Duration, took: Duration) {
    if !super::diagnostics_enabled() { return; }
    if TITLE.note(asked, took, super::super::dstorage::places::under_way) {
        larp_gpu::on_minute(report);
    }
}

/// The minute's line, or none if nothing ran late.
fn line(decoder: Taken, title: Taken) -> Option<String> {
    if decoder.times == 0 && title.times == 0 {
        return None;
    }
    let part = |t: Taken| match t.times {
        0 => "never".to_owned(),
        n => format!(
            "{n} times, by {:.1} ms at most ({} storage requests being unpacked then)",
            f64::from(t.longest_us) / 1e3,
            t.unpacking
        ),
    };
    Some(format!(
        "sound may have stuttered in the last minute: threads came back {} ms or more too late from a wait of 1 \
         or 2 ms, by the clock (why is not measured); the XMA decoder {}; threads of the title at normal priority and \
         above {}",
        LATE.as_millis(),
        part(decoder),
        part(title)
    ))
}

/// Writes the line (`larp_gpu::on_minute`, on the thread of the memory lines).
fn report() {
    if let Some(line) = line(DECODER.take(), TITLE.take()) {
        tracing::info!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn only_a_wait_that_ended_late_counts_and_the_longest_keeps_its_load() {
        let gauge = Gauge::new();
        assert!(!gauge.note(2 * MS, 2 * MS, || unreachable!("in time")));
        assert!(!gauge.note(2 * MS, MS, || unreachable!("woken before its time")));
        assert!(!gauge.note(2 * MS, 2 * MS + LATE - Duration::from_micros(1), || unreachable!("not late enough")));
        assert_eq!(gauge.take(), Taken::default());
        assert!(gauge.note(2 * MS, 22 * MS, || 3));
        assert!(gauge.note(MS, 41 * MS, || 12));
        assert!(gauge.note(MS, 25 * MS, || 5));
        assert_eq!(gauge.take(), Taken { times: 3, longest_us: 40_000, unpacking: 12 });
        assert_eq!(gauge.take(), Taken::default(), "each minute begins anew");
    }

    /// Threads note waits at once, each a longer one every time, so that a shorter one is often
    /// noted between two steps of the longest. Each wait's load is its own length in microseconds.
    #[test]
    fn the_longest_keeps_its_own_load_among_threads() {
        const THREADS: u32 = 4;
        const WAITS: u32 = 64;
        let gauge = Gauge::new();
        let together = std::sync::Barrier::new(THREADS as usize + 1);
        let late = LATE.as_micros() as u32;
        std::thread::scope(|scope| {
            for thread in 0..THREADS {
                let (gauge, together) = (&gauge, &together);
                scope.spawn(move || {
                    for _ in 0..2_000 {
                        together.wait();
                        for wait in 0..WAITS {
                            let us = late + wait * THREADS + thread;
                            gauge.note(Duration::ZERO, Duration::from_micros(us.into()), || us as usize);
                        }
                        together.wait();
                    }
                });
            }
            let longest = late + WAITS * THREADS - 1;
            // (looked at after the threads ended: a panic here would leave them waiting)
            let taken: Vec<Taken> = (0..2_000)
                .map(|_| {
                    together.wait();
                    together.wait();
                    gauge.take()
                })
                .collect();
            let wrong = taken
                .iter()
                .filter(|&&t| t != Taken { times: THREADS * WAITS, longest_us: longest, unpacking: longest })
                .count();
            assert_eq!(wrong, 0, "rounds whose longest wait has the load of another");
        });
    }

    #[test]
    fn a_wait_at_the_minute_boundary_keeps_its_count_and_peak_together() {
        let gauge = Gauge::new();
        const WAITS: u32 = 100_000;
        let together = std::sync::Barrier::new(2);
        let mut count = 0;
        let mut check = |minute: Taken| {
            count += minute.times;
            if minute.times == 0 {
                assert_eq!(minute, Taken::default());
            } else {
                assert_eq!((minute.longest_us, minute.unpacking), (41_000, 7));
            }
        };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                together.wait();
                for _ in 0..WAITS {
                    gauge.note(MS, 42 * MS, || 7);
                }
            });
            together.wait();
            for _ in 0..WAITS {
                check(gauge.take());
            }
        });
        check(gauge.take());
        assert_eq!(count, WAITS);
    }

    #[test]
    fn a_minute_without_a_late_thread_has_no_line() {
        let late = Taken { times: 7, longest_us: 41_500, unpacking: 12 };
        assert_eq!(line(Taken::default(), Taken::default()), None);
        let text = line(Taken::default(), late).expect("the title ran late");
        assert!(text.contains("20 ms or more too late from a wait of 1 or 2 ms, by the clock"), "{text}");
        assert!(!text.contains("processor"), "the time does not say why: {text}");
        assert!(text.contains("decoder never"), "{text}");
        assert!(text.contains("above 7 times, by 41.5 ms at most (12 storage"), "{text}");
        let text = line(late, Taken::default()).expect("the decoder ran late");
        assert!(text.contains("decoder 7 times"), "{text}");
        assert!(text.contains("above never"), "{text}");
    }
}
