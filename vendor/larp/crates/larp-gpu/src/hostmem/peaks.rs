//! Local allocation peaks between title origin tokens. The order is the
//! order of reservations here. DXGI can already include a charge whose tag
//! has yet to arrive, or page out an unrelated heap. Only samples measure use.

use super::{EVERY, N, POOLS, Place, Pool, continued};
use crate::cardmem::Figures;
use std::fmt::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};

static ON: AtomicBool = AtomicBool::new(false);

/// Resolve the switch at launch, outside allocator and COM callbacks.
pub(crate) fn start() {
    ON.store(larp_core::switch::asked("LARP_CARD_PEAKS").unwrap_or(true), Relaxed);
}

// One word distinguishes the four changes for each pool from the two
// boundaries. Zero means the producer has yet to publish its slot.
const SAMPLE: usize = 1 + 4 * N;
const BEGIN: usize = SAMPLE + 1;

#[derive(Clone, Copy, Default)]
struct Event {
    kind: usize,
    bytes: u64,
    ms: u64,
    budget: u64,
    system: u64,
}

impl Event {
    fn change(pool: Pool, piece: bool, added: bool, bytes: u64, ms: u64) -> Self {
        let kind = 1 + pool as usize * 4 + 2 * usize::from(piece) + usize::from(added);
        Self {
            kind,
            bytes,
            ms,
            ..Self::default()
        }
    }
}

/// A whole allocation or the heap behind pieces. Its maker owns the
/// charge until release even when other pools cut pieces from it.
pub(super) fn backing(pool: Pool, place: Place, bytes: u64, added: bool) {
    if place == Place::Card && ON.load(Relaxed) {
        EVENTS.push(Event::change(pool, false, added, bytes, crate::host::now_ms()));
    }
}

/// Occupancy only. A piece cannot increase the estimate of local use.
pub(super) fn piece(pool: Pool, place: Place, bytes: u64, added: bool) {
    if place == Place::Card && ON.load(Relaxed) {
        EVENTS.push(Event::change(pool, true, added, bytes, 0));
    }
}

// D3D12MA's local GetBudget counters. No object crosses this boundary.
// SAFETY: this symbol belongs to this crate's D3D12MA build alone. Its
// declaration takes a UINT64 and two ints by value.
#[unsafe(no_mangle)]
extern "C" fn larp_streamed_charge(bytes: u64, block: i32, added: i32) {
    if block != 0 {
        backing(Pool::Streamed, Place::Card, bytes, added != 0);
    } else {
        piece(Pool::Streamed, Place::Card, bytes, added != 0);
    }
}

/// Called under LOOK only on a real refresh. Failed reads break the estimate.
pub(crate) fn sample(f: Option<Figures>, ms: u64) {
    if ON.load(Relaxed) {
        let mut event = Event {
            kind: SAMPLE,
            ms,
            ..Event::default()
        };
        if let Some(f) = f {
            (event.bytes, event.budget, event.system) = (f.used, f.budget, f.system);
        }
        EVENTS.push(event);
    }
}

// A bounded ordered journal. An unfinished writer delays the reader to
// another origin, never a producer or the title. On overflow close the
// prefix until consumed. No later charge can straddle an unreported gap.
const CLOSED: usize = 1 << (usize::BITS - 1);
static EVENTS: Journal<32768> = Journal::new();

struct Slot {
    kind: AtomicUsize,
    bytes: AtomicU64,
    ms: AtomicU64,
    budget: AtomicU64,
    system: AtomicU64,
}

struct Journal<const SIZE: usize> {
    next: AtomicUsize,
    read: AtomicUsize,
    slots: [Slot; SIZE],
}

impl<const SIZE: usize> Journal<SIZE> {
    const fn new() -> Self {
        Self {
            next: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            slots: [const {
                Slot {
                    kind: AtomicUsize::new(0),
                    bytes: AtomicU64::new(0),
                    ms: AtomicU64::new(0),
                    budget: AtomicU64::new(0),
                    system: AtomicU64::new(0),
                }
            }; SIZE],
        }
    }

    fn push(&self, e: Event) {
        let mut n = self.next.load(Relaxed);
        loop {
            if n & CLOSED != 0 {
                return;
            }
            // Acquire the consumer's Release before reusing its cleared slots.
            let full = n.saturating_sub(self.read.load(Acquire)) >= SIZE;
            let next = if full { n | CLOSED } else { n + 1 };
            match self.next.compare_exchange_weak(n, next, Relaxed, Relaxed) {
                Err(actual) => n = actual,
                Ok(_) if full => return,
                Ok(_) => break,
            }
        }
        let s = &self.slots[n % SIZE];
        s.bytes.store(e.bytes, Relaxed);
        s.ms.store(e.ms, Relaxed);
        if e.kind == SAMPLE {
            s.budget.store(e.budget, Relaxed);
            s.system.store(e.system, Relaxed);
        }
        // Release all fields to the reader's Acquire of kind.
        s.kind.store(e.kind, Release);
    }

    // Single reader under HISTORY. True marks the end of a truncated batch.
    fn drain(&self, mut take: impl FnMut(Event)) -> bool {
        let stop = self.next.load(Relaxed);
        let mut n = self.read.load(Relaxed);
        while n < (stop & !CLOSED) {
            let s = &self.slots[n % SIZE];
            // Acquire the writer's Release of the event.
            let kind = s.kind.load(Acquire);
            if kind == 0 {
                break;
            }
            take(Event {
                kind,
                bytes: s.bytes.load(Relaxed),
                ms: s.ms.load(Relaxed),
                budget: s.budget.load(Relaxed),
                system: s.system.load(Relaxed),
            });
            s.kind.store(0, Relaxed);
            n += 1;
        }
        // Release cleared slots to the writers' Acquire of read.
        self.read.store(n, Release);
        if stop == (n | CLOSED) {
            self.next.store(n, Relaxed);
            return true;
        }
        false
    }
}

#[derive(Clone, Copy, Default)]
struct Rise {
    net: i64,
    peak: i64,
}

impl Rise {
    fn change(&mut self, delta: i64) {
        self.net = self.net.saturating_add(delta);
        self.peak = self.peak.max(self.net);
    }
}

#[derive(Clone, Copy, Default)]
struct Picture {
    frame: u64,
    backing: [Rise; N],
    pieces: [Rise; N],
    total: Rise,
    last: Option<Reading>,
    end_ms: u64,
}

#[derive(Clone, Copy)]
struct Reading {
    ms: u64,
    figures: Figures,
}

impl Reading {
    fn limits(self) -> [u64; 2] {
        [self.figures.target(), self.figures.system]
    }
}

#[derive(Clone, Copy)]
struct Crossing {
    frame: u64,
    pool: Option<Pool>,
    ms: u64,
    used: u64,
    reading: Reading,
}

const KEEP: usize = 4;

#[derive(Clone, Copy, Default)]
struct Report {
    pictures: [Picture; KEEP],
    first: [Option<Crossing>; 2],
    gaps: u64,
}

#[derive(Default)]
struct History {
    current: Picture,
    recent: [Picture; KEEP],
    pending: Report,
    frozen: bool,
    reading: Option<Reading>,
    since: i64,
    written: Option<u64>,
}

impl History {
    fn event(&mut self, e: Event) {
        match e.kind {
            BEGIN => {
                if self.current.frame != 0 {
                    self.current.last = self.reading;
                    self.current.end_ms = e.ms;
                    self.recent.rotate_left(1);
                    self.recent[KEEP - 1] = self.current;
                    if !self.frozen && self.pending.first.iter().any(Option::is_some) {
                        self.pending.pictures = self.recent;
                        self.frozen = true;
                    }
                }
                self.current = Picture {
                    frame: e.bytes,
                    ..Picture::default()
                };
            }
            SAMPLE => {
                let previous = self.reading;
                let change = std::mem::take(&mut self.since);
                let f = Figures {
                    used: e.bytes,
                    budget: e.budget,
                    system: e.system,
                };
                self.reading = (f.budget != 0 && f.system != 0).then_some(Reading { ms: e.ms, figures: f });
                if let (Some(old), Some(new)) = (previous, self.reading) {
                    // A changed budget or an untracked charge can cross on a
                    // refresh alone. Do not guess an owner for such a step.
                    for (i, limit) in new.limits().into_iter().enumerate() {
                        // A sample confirming an estimate already above the
                        // line is the same crossing, even across an origin.
                        if old.figures.used.saturating_add_signed(change) <= old.limits()[i] && f.used > limit {
                            self.cross(i, None, e.ms, f.used, new);
                        }
                    }
                }
            }
            _ => {
                let code = e.kind - 1;
                let pool = code / 4;
                let bytes = e.bytes.min(i64::MAX as u64) as i64;
                let delta = if code & 1 == 0 { -bytes } else { bytes };
                if code & 2 != 0 {
                    self.current.pieces[pool].change(delta);
                    return;
                }
                self.current.backing[pool].change(delta);
                self.current.total.change(delta);
                let Some(r) = self.reading else { return };
                let before = r.figures.used.saturating_add_signed(self.since);
                self.since = self.since.saturating_add(delta);
                let after = r.figures.used.saturating_add_signed(self.since);
                for (i, limit) in r.limits().into_iter().enumerate() {
                    if before <= limit && after > limit {
                        self.cross(i, Some(POOLS[pool]), e.ms, after, r);
                    }
                }
            }
        }
    }

    fn cross(&mut self, i: usize, pool: Option<Pool>, ms: u64, used: u64, reading: Reading) {
        let frame = self.current.frame;
        if frame != 0 {
            self.pending.first[i].get_or_insert(Crossing {
                frame,
                pool,
                ms,
                used,
                reading,
            });
        }
    }

    fn gap(&mut self) {
        self.reading = None;
        self.current = Picture::default();
        self.recent = [Picture::default(); KEEP];
        self.pending.gaps = self.pending.gaps.saturating_add(1);
    }

    fn due(&mut self, now: u64) -> Option<Report> {
        if (!self.frozen && self.pending.gaps == 0)
            || self
                .written
                .is_some_and(|last| now.saturating_sub(last) < EVERY.as_millis() as u64)
        {
            return None;
        }
        self.written = Some(now);
        self.frozen = false;
        Some(std::mem::take(&mut self.pending))
    }
}

/// Close one title picture. Neither a generated picture nor a timeout
/// without a new origin token advances this history.
pub(crate) fn begin(frame: u64) {
    if !ON.load(Relaxed) {
        return;
    }
    static HISTORY: Mutex<Option<History>> = Mutex::new(None);
    let report = {
        let mut guard = HISTORY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let h = guard.get_or_insert_with(History::default);
        let ms = crate::host::now_ms();
        EVENTS.push(Event {
            kind: BEGIN,
            bytes: frame,
            ms,
            ..Event::default()
        });
        if EVENTS.drain(|e| h.event(e)) {
            h.gap();
        }
        h.due(ms)
    };
    if let Some(report) = report {
        tracing::info!("{}", report.line());
    }
}

impl Report {
    fn line(&self) -> String {
        let mut s = format!("card memory peaks: local bytes above picture start, gaps {}", self.gaps);
        for (limit, hit) in ["target", "system budget"].into_iter().zip(self.first) {
            if let Some(hit) = hit {
                let kind = if hit.pool.is_some() { "estimate" } else { "sample" };
                let owner = hit.pool.map_or("unknown", |p| p.name_parts().0);
                let _ = write!(
                    s,
                    "; first over {limit} picture {}, {kind} {} bytes, owner {owner}",
                    hit.frame, hit.used
                );
                hit.reading.write(&mut s, hit.ms);
            }
        }
        for p in self.pictures.iter().filter(|p| p.frame != 0) {
            let _ = write!(
                s,
                "; picture {}, backing peak {} bytes, end change {} bytes",
                p.frame, p.total.peak, p.total.net
            );
            if let Some(r) = p.last {
                r.write(&mut s, p.end_ms);
            } else {
                s.push_str(", no system reading");
            }
            for pool in POOLS {
                let b = p.backing[pool as usize];
                let cut = p.pieces[pool as usize];
                if b.peak != 0 || b.net != 0 || cut.peak != 0 || cut.net != 0 {
                    let _ = write!(
                        s,
                        ", {} backing peak/end {}/{} bytes pieces peak/end {}/{} bytes",
                        pool.name_parts().0,
                        b.peak,
                        b.net,
                        cut.peak,
                        cut.net
                    );
                }
            }
        }
        continued(&s)
    }
}

impl Reading {
    fn write(self, s: &mut String, now: u64) {
        let f = self.figures;
        let _ = write!(
            s,
            ", DXGI {} of {} bytes, age {} ms, effective budget {} bytes, target {} bytes",
            f.used,
            f.system,
            now.saturating_sub(self.ms),
            f.budget,
            f.target()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: u64 = 1 << 20;

    fn begin_event(frame: u64, ms: u64) -> Event {
        Event {
            kind: BEGIN,
            bytes: frame,
            ms,
            ..Event::default()
        }
    }

    fn reading(used: u64) -> Event {
        Event {
            kind: SAMPLE,
            bytes: used * M,
            ms: 10,
            budget: 4096 * M,
            system: 4608 * M,
        }
    }

    #[test]
    fn a_heap_crosses_once_even_when_pieces_change_hands_and_the_heap_dies() {
        let mut h = History::default();
        h.event(begin_event(7, 1));
        h.event(reading(3904));
        let heap = |add| Event::change(Pool::RayTracing, false, add, 64 * M, 19);
        let cut = |add| Event::change(Pool::Bind, true, add, 48 * M, 0);
        h.event(cut(true));
        h.event(cut(false));
        h.event(heap(true));
        h.event(cut(true));
        h.event(cut(false));
        h.event(heap(false));
        h.event(begin_event(8, 40));
        let r = h.due(40).expect("first over the target");
        let hit = r.first[0].expect("rise before release");
        assert_eq!((hit.frame, hit.pool, hit.used), (7, Some(Pool::RayTracing), 3968 * M));
        assert_eq!(hit.ms - hit.reading.ms, 9);
        assert!(r.first[1].is_none());
        let p = r.pictures[KEEP - 1];
        assert_eq!((p.total.peak, p.total.net), (64 << 20, 0));
        assert_eq!(p.pieces[Pool::Bind as usize].peak, 48 << 20);
        assert_eq!(p.backing[Pool::Bind as usize].peak, 0);
        assert!(r.line().contains("owner pool.ray_tracing"));
    }

    #[test]
    fn the_first_pool_survives_a_larger_charge_and_a_short_crossing_in_the_cooldown() {
        let mut h = History::default();
        h.event(begin_event(1, 1));
        h.event(reading(3936));
        h.event(Event::change(Pool::Textures, false, true, M, 11));
        h.event(Event::change(Pool::Copies, false, true, 160 * M, 12));
        h.event(begin_event(2, 20));
        let r = h.due(20).expect("strictly above target");
        assert_eq!(r.first[0].unwrap().pool, Some(Pool::Textures));
        assert!(r.first[1].is_none(), "launch cap is not the system budget");
        h.event(reading(4608));
        h.event(Event::change(Pool::Streamed, false, true, 32 * M, 30));
        h.event(Event::change(Pool::Streamed, true, true, 12 * M, 0));
        h.event(Event::change(Pool::Streamed, true, false, 12 * M, 0));
        h.event(Event::change(Pool::Streamed, false, false, 32 * M, 31));
        for frame in 3..14 {
            h.event(begin_event(frame, 50 + frame));
        }
        assert!(h.due(30019).is_none());
        let r = h.due(30020).expect("retained first rise");
        assert!(r.first[0].is_none(), "no second target crossing on confirmation");
        assert_eq!(r.pictures[KEEP - 1].frame, 2);
        assert_eq!(r.pictures[KEEP - 1].total.peak, 32 << 20);
        assert_eq!(r.first[1].unwrap().pool, Some(Pool::Streamed));
        assert!(h.due(60020).is_none());
    }

    #[test]
    fn samples_rebase_the_estimate_and_a_lost_reading_breaks_it() {
        let mut h = History::default();
        h.event(begin_event(2, 1));
        h.event(reading(3900));
        h.event(Event::change(Pool::Geometry, false, true, 36 * M, 12));
        h.event(reading(3900));
        h.event(Event::change(Pool::Geometry, false, true, M, 13));
        h.event(Event {
            kind: SAMPLE,
            ..Event::default()
        });
        h.event(Event::change(Pool::FrameGen, false, true, 900 * M, 14));
        h.event(begin_event(3, 20));
        assert!(h.due(20).is_none());
        h.event(reading(3800));
        h.event(reading(4610));
        h.event(begin_event(4, 30));
        let r = h.due(30).expect("observed on refresh");
        for hit in r.first {
            let hit = hit.expect("both limits crossed");
            assert_eq!((hit.pool, hit.frame, hit.used), (None, 3, 4610 * M));
        }
    }

    #[test]
    fn the_journal_preserves_all_pool_names_and_signed_releases_in_order() {
        let journal = Journal::<64>::new();
        let mut h = History::default();
        journal.push(begin_event(5, 10));
        journal.push(reading(3900));
        for (i, pool) in POOLS.into_iter().enumerate() {
            journal.push(Event::change(pool, false, false, M, 11));
            journal.push(Event::change(pool, false, true, (i as u64 + 1) * M, 12));
            journal.push(Event::change(pool, true, true, 2 * M, 0));
        }
        journal.push(begin_event(6, 40));
        assert!(!journal.drain(|e| h.event(e)));
        let r = h.due(40).expect("1 through 14 MiB net charges");
        let p = r.pictures[KEEP - 1];
        for (i, b) in p.backing.iter().enumerate() {
            assert_eq!((b.peak, b.net), ((i as i64) << 20, (i as i64) << 20));
            assert_eq!(p.pieces[i].peak, 2 << 20);
        }
        assert_eq!(p.total.peak, 105 << 20);
        assert_eq!(r.first[0].unwrap().pool, Some(Pool::Stabilise));
        assert_eq!(p.last.unwrap().figures.system, 4608 * M);
    }

    #[test]
    fn an_unfinished_writer_delays_the_prefix_and_full_history_has_a_gap() {
        let journal = Journal::<2>::new();
        journal.next.store(1, Relaxed);
        journal.push(begin_event(2, 50));
        let mut h = History::default();
        assert!(!journal.drain(|_| panic!("read past an unfinished entry")));
        journal.push(reading(4607));
        journal.slots[0].bytes.store(1, Relaxed);
        journal.slots[0].kind.store(BEGIN, Release);
        assert!(journal.drain(|e| h.event(e)));
        assert_eq!(h.current.frame, 2);
        h.gap();
        journal.push(begin_event(4, 70));
        journal.push(Event::change(Pool::Bind, false, true, 100 * M, 71));
        assert!(!journal.drain(|e| h.event(e)));
        assert_eq!(h.current.frame, 4);
        assert_eq!(h.current.total.peak, 100 << 20);
        let r = h.due(80).unwrap();
        assert_eq!(r.gaps, 1);
        assert!(r.first.iter().all(Option::is_none));
    }

    #[test]
    fn clearing_a_slot_precedes_reuse_and_publication_precedes_reading() {
        // One slot after reservation. The next producer sees the reader's
        // clear before reuse. The reader may still find no published event.
        use loom::sync::Arc;
        use loom::sync::atomic::AtomicUsize;
        loom::model(|| {
            let slot = Arc::new((AtomicUsize::new(1), AtomicUsize::new(7), AtomicUsize::new(0)));
            let producer = slot.clone();
            let writer = loom::thread::spawn(move || {
                if producer.2.load(Acquire) == 1 {
                    assert_eq!(producer.0.load(Relaxed), 0);
                    producer.1.store(9, Relaxed);
                    producer.0.store(2, Release);
                }
            });
            slot.0.store(0, Relaxed);
            slot.2.store(1, Release);
            if slot.0.load(Acquire) == 2 {
                assert_eq!(slot.1.load(Relaxed), 9);
            }
            writer.join().unwrap();
        });
    }
}
