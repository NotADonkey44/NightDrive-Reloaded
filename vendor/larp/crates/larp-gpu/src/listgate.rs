//! Which recorded lists an eviction of card memory waits for.
//!
//! The order of lists (`crate::descriptor::stage`) has a place for a list from
//! its first bind of tables, and from its first call that can name memory only
//! where freed memory is held (`LARP_HOLD_FREED`, on for AMD cards). What it
//! leaves out elsewhere is a list that only copies or clears. One recorded and
//! not submitted names a texture of a replaced alias pool, which the list keeps
//! alive, and `crate::poolheap` evicts the heap that texture lies in: submitted
//! after that, the list reads memory that is not on the card, and the device is
//! removed. So the same recordings are counted here, for evictions alone, by
//! something cheaper than a place in the order.
//!
//! **The count** has two sides, told apart by the last bit of a generation. A
//! list counts itself on the side of the generation it finds, and off it when it
//! has run or never will. What waits ([`after`]) moves the generation on, once
//! the other side is empty, and goes when the side left behind is empty: every
//! list counted before is off by then, and lists counted later do not hold it.
//!
//! **A list that never ends** (the title keeps some closed and neither submits
//! nor resets them) would hold what waits for as long as it stands. What waited
//! for [`LONG_MS`] is given up instead ([`Waited::GivenUp`]): the heap is not
//! evicted, and goes with the last resource in it.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};

/// How long something waits before it is given up.
const LONG_MS: u64 = 10_000;

/// How what waited ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Waited {
    /// Every list counted when it began to wait has ended.
    Out,
    /// One of them stood for too long.
    GivenUp,
}

type Then = Box<dyn FnOnce(Waited) + Send>;

/// On a cache line of its own: threads that record count here all the time.
#[repr(align(128))]
struct Side(AtomicU64);

struct Gate {
    /// From 1 on: 0 is no generation ([`Held`]).
    generation: AtomicU64,
    inside: [Side; 2],
    /// Whether something waits, for [`Gate::leave`], which asks without the lock.
    waits: AtomicBool,
    line: Mutex<Line>,
}

/// What waits, with the time it came.
struct Line {
    /// For the side the generation has left behind.
    closing: Option<(u64, Vec<(u64, Then)>)>,
    /// For the lists counted now: the generation has not moved on since.
    next: Vec<(u64, Then)>,
}

static GATE: Gate = Gate::new();

impl Gate {
    const fn new() -> Self {
        Gate {
            generation: AtomicU64::new(1),
            inside: [const { Side(AtomicU64::new(0)) }; 2],
            waits: AtomicBool::new(false),
            line: Mutex::new(Line { closing: None, next: Vec::new() }),
        }
    }

    fn side(&self, generation: u64) -> &AtomicU64 {
        &self.inside[(generation & 1) as usize].0
    }

    /// Counts a list, and returns the generation it counts for. (All in one
    /// order, SeqCst: either the count is seen by whoever moves the generation
    /// on, or the generation has moved on here, and it is counted anew.)
    #[inline]
    fn enter(&self) -> u64 {
        loop {
            let generation = self.generation.load(SeqCst);
            self.side(generation).fetch_add(1, SeqCst);
            if self.generation.load(SeqCst) == generation {
                return generation;
            }
            self.leave(generation);
        }
    }

    #[inline]
    fn leave(&self, generation: u64) {
        if self.side(generation).fetch_sub(1, SeqCst) == 1 && self.waits.load(SeqCst) {
            self.go_on();
        }
    }

    fn after(&self, now: u64, then: Then) {
        {
            let mut line = self.line();
            line.next.push((now, then));
            self.waits.store(true, SeqCst);
        }
        self.go_on();
    }

    fn line(&self) -> std::sync::MutexGuard<'_, Line> {
        self.line.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Moves the generation on where something waits for that, and lets go what
    /// waits for nothing any more, with no lock held.
    #[cold]
    fn go_on(&self) {
        let mut out = Vec::new();
        {
            let mut line = self.line();
            loop {
                match line.closing.take() {
                    Some((left, waiting)) if self.side(left).load(SeqCst) != 0 => {
                        line.closing = Some((left, waiting));
                        break;
                    }
                    Some((_, waiting)) => out.extend(waiting),
                    None if line.next.is_empty() => {
                        self.waits.store(false, SeqCst);
                        break;
                    }
                    // (The other side is empty: nothing closes.)
                    None => {
                        let left = self.generation.fetch_add(1, SeqCst);
                        line.closing = Some((left, std::mem::take(&mut line.next)));
                    }
                }
            }
        }
        out.into_iter().for_each(|(_, then)| then(Waited::Out));
    }

    /// Gives up what has waited for [`LONG_MS`].
    fn look(&self, now: u64) {
        let mut out = Vec::new();
        {
            let mut line = self.line();
            let old = |waiting: &mut (u64, Then)| now.saturating_sub(waiting.0) >= LONG_MS;
            out.extend(line.next.extract_if(.., old));
            // (The side stays closing, with nothing to let go, until it is empty.)
            if let Some((_, waiting)) = &mut line.closing {
                out.extend(waiting.extract_if(.., old));
            }
        }
        out.into_iter().for_each(|(_, then)| then(Waited::GivenUp));
    }
}

/// A list counted, from [`Held::enter`] to its drop; by default none.
#[derive(Default)]
pub(crate) struct Held(u64);

impl Held {
    /// Counts the list from now on, if it is not counted yet.
    #[inline]
    pub(crate) fn enter(&mut self) {
        if self.0 == 0 {
            self.0 = GATE.enter();
        }
    }

    pub(crate) fn counted(&self) -> bool {
        self.0 != 0
    }

    #[inline]
    pub(crate) fn leave(&mut self) {
        let generation = std::mem::take(&mut self.0);
        if generation != 0 {
            GATE.leave(generation);
        }
    }

    /// Takes over from `other` where that is counted from before this one: two
    /// recordings run as one list, which stands from the first of them on.
    pub(crate) fn from_before(&mut self, other: &mut Held) {
        if other.0 != 0 && (self.0 == 0 || other.0 < self.0) {
            std::mem::swap(self, other);
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.leave();
    }
}

/// Whether a deferred recording holds evictions outside the serial order.
/// Both generations count. The caller has already observed the last release,
/// so a recording begun by that release stays on its original side until it ends.
pub(crate) fn holds_evictions() -> bool {
    // Use the same total order as enter and leave.
    GATE.inside.iter().any(|side| side.0.load(SeqCst) != 0)
}

/// Runs `then` once every list counted now has ended, here and now if there is
/// none, or once it has waited too long, which it is told.
pub(crate) fn after(then: impl FnOnce(Waited) + Send + 'static) {
    GATE.after(crate::host::now_ms(), Box::new(then));
}

/// A frame is presented. One load where nothing waits. Called with no lock held.
pub(crate) fn frame() {
    if GATE.waits.load(Relaxed) {
        GATE.look(crate::host::now_ms());
    }
}

/// The title's lists recorded with no words written down first
/// (`LARP_DEFER_LISTS` off): their calls are made one by one as the title makes
/// them, and are not counted. While there is one, nothing is evicted.
static DIRECT: AtomicU64 = AtomicU64::new(0);

/// One such list, while it lives.
pub(crate) struct Direct;

impl Direct {
    pub(crate) fn new() -> Self {
        DIRECT.fetch_add(1, SeqCst);
        Direct
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        DIRECT.fetch_sub(1, SeqCst);
    }
}

pub(crate) fn direct_lists() -> bool {
    DIRECT.load(SeqCst) != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// What waits at `gate` from `now` on, and how it ended.
    fn waiting(gate: &Gate, now: u64) -> impl Fn() -> Option<Waited> + use<> {
        let said = Arc::new(Mutex::new(None));
        let told = said.clone();
        gate.after(now, Box::new(move |how| *told.lock().unwrap() = Some(how)));
        move || *said.lock().unwrap()
    }

    #[test]
    fn it_waits_for_the_lists_counted_before_and_no_other() {
        let gate = Gate::new();
        assert_eq!(waiting(&gate, 0)(), Some(Waited::Out), "no list: at once");
        let (a, b) = (gate.enter(), gate.enter());
        let first = waiting(&gate, 0);
        let c = gate.enter();
        let second = waiting(&gate, 0);
        gate.leave(a);
        assert_eq!((first(), second()), (None, None), "one of two has ended");
        gate.leave(b);
        assert_eq!((first(), second()), (Some(Waited::Out), None), "a later list does not hold it");
        let d = gate.enter();
        gate.leave(c);
        assert_eq!(second(), Some(Waited::Out), "nor does one later still");
        assert!(!gate.waits.load(SeqCst));
        gate.leave(d);
        assert_eq!(waiting(&gate, 0)(), Some(Waited::Out));
    }

    #[test]
    fn a_list_that_never_ends_has_what_waits_given_up() {
        let gate = Gate::new();
        let kept = gate.enter();
        let first = waiting(&gate, 0);
        let second = waiting(&gate, 5000);
        gate.look(LONG_MS - 1);
        assert_eq!((first(), second()), (None, None));
        gate.look(LONG_MS);
        assert_eq!((first(), second()), (Some(Waited::GivenUp), None));
        gate.look(LONG_MS + 5000);
        assert_eq!(second(), Some(Waited::GivenUp));
        let third = waiting(&gate, 20_000);
        gate.leave(kept);
        assert_eq!(third(), Some(Waited::Out), "nothing is stuck once it ends after all");
    }

    #[test]
    fn two_recordings_run_as_one_stand_from_the_first_on() {
        let (mut early, mut late) = (Held(3), Held(5));
        late.from_before(&mut early);
        assert_eq!((late.0, early.0), (3, 5));
        late.from_before(&mut early);
        assert_eq!((late.0, early.0), (3, 5));
        let mut none = Held::default();
        late.from_before(&mut none);
        assert_eq!((late.0, none.0), (3, 0));
        none.from_before(&mut late);
        assert_eq!((late.0, none.0), (0, 3));
        // (None of these was counted.)
        [early, late, none].into_iter().for_each(std::mem::forget);
    }

    /// Lists begin and end on many threads while others wait: nothing goes
    /// while a list counted before it is still there.
    #[test]
    fn nothing_goes_before_the_lists_of_other_threads() {
        let gate = Gate::new();
        let clock = AtomicU64::new(1);
        // Per recording thread: when its list was counted, 0 with none.
        let since = [const { AtomicU64::new(0) }; 4];
        let done = AtomicBool::new(false);
        std::thread::scope(|s| {
            let (gate, clock, done) = (&gate, &clock, &done);
            let recorders = since.each_ref().map(|since| {
                s.spawn(move || {
                    for _ in 0..20_000 {
                        let place = gate.enter();
                        since.store(clock.fetch_add(1, SeqCst), SeqCst);
                        std::hint::spin_loop();
                        since.store(0, SeqCst);
                        gate.leave(place);
                    }
                })
            });
            let since = &since;
            let waiter = s.spawn(move || {
                while !done.load(SeqCst) {
                    let asked = clock.fetch_add(1, SeqCst);
                    let gone = waiting(gate, 0);
                    while gone().is_none() {
                        std::thread::yield_now();
                    }
                    for since in since {
                        let at = since.load(SeqCst);
                        assert!(at == 0 || at > asked, "a list from before is still there");
                    }
                }
            });
            recorders.into_iter().for_each(|r| r.join().unwrap());
            done.store(true, SeqCst);
            waiter.join().unwrap();
        });
        assert_eq!(gate.inside.each_ref().map(|side| side.0.load(SeqCst)), [0, 0]);
    }

    /// What one list costs, beginning and end, alone and with others at it.
    #[test]
    #[ignore = "a timing: prints figures, asserts none"]
    fn cost_of_a_list() {
        const LISTS: u32 = 1_000_000;
        let run = || {
            let began = std::time::Instant::now();
            for _ in 0..LISTS {
                let mut held = Held::default();
                std::hint::black_box(&mut held).enter();
                std::hint::black_box(&mut held).leave();
            }
            began.elapsed().as_nanos() as f64 / f64::from(LISTS)
        };
        for threads in [1, 2, 6] {
            let all: Vec<f64> = std::thread::scope(|s| {
                let running: Vec<_> = (0..threads).map(|_| s.spawn(run)).collect();
                running.into_iter().map(|t| t.join().unwrap()).collect()
            });
            println!(
                "beginning and end of a list, {threads} threads: {:.0} ns, {:.0} ns at most ({} build)",
                all.iter().sum::<f64>() / all.len() as f64,
                all.iter().copied().fold(0.0, f64::max),
                if cfg!(debug_assertions) { "debug" } else { "release" },
            );
        }
    }
}
