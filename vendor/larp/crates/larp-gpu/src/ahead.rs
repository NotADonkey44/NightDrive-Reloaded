//! Upload memory made ahead of its need on a background worker.
//!
//! Adapted from `ka1qux/clancy-larp` (`51d5e554`), licensed under GPL-3.0-or-later.
//!
//! Upload memory is otherwise allocated inline by the thread that runs out:
//! placed-buffer upload heaps (`crate::heaps`, 128 MiB) and pinned upload
//! arenas for pieces and texture events (32 MiB). The graphics kernel makes one
//! heap of a process at a time and the time grows with the size, so a large one
//! made in play costs the thread that needs it, and every other thread that
//! makes something meanwhile, up to several frames.
//!
//! With `LARP_UPLOAD_AHEAD` on (`LARP_FAST_DEFAULTS` gives it to a run that
//! has no value of the player's; without either it is off):
//!
//! - **Ahead.** When an upload pool is short of room with no spare, a single
//!   background worker makes the next heap/arena and installs it as a spare.
//!   Unused spares are strictly bounded at [`MOST_HELD`] (256 MiB) total across
//!   all kinds, and made only with enough Windows commit headroom
//!   (`>=` [`COMMIT_HEADROOM_FLOOR`]). An unused arena goes after
//!   [`UNUSED_RECLAIM_MS`] (60 s) with a 60 s cooldown, an unused heap only
//!   where memory is short ([`crate::heaps::reclaim_unused_ahead`]).
//! - **The worker's priority** is normal, never lower: a thread of the title
//!   that runs out waits for a heap already being made, and below the title's
//!   threads the worker would not get a processor just when all are busy.
//! - **A start stock** of upload heaps where the PC has the memory
//!   (`crate::heaps`), made by the same worker while the title still loads.
//! - **Small when the title waits.** Where the pool runs out all the same, the
//!   thread that needs memory makes a small heap, not a large one.
//! - **Single-maker coalescing.** One maker runs per kind at a time ([`Gate`]):
//!   a thread that runs out while another makes one waits up to [`WAIT_MOST`]
//!   (250 ms) and retries before falling back to inline creation. Ahead mode
//!   also enables coalescing for upload pools whose own singleflight switch
//!   (`LARP_UPLOAD_SINGLEFLIGHT`) is off.
//!
//! Once a minute a line says what was made ahead, what the title waited for and
//! how long ([`minute`]).
//!
//! Off, there is no worker and no stock; pinned rings coalesce arena misses with
//! `LARP_UPLOAD_SINGLEFLIGHT=1`, then fall back inline.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Maximum bytes of ahead-created unused spares across all kinds (256 MiB).
pub(crate) const MOST_HELD: u64 = 256 << 20;
/// Bounded wait for another thread's in-flight creation before inline fallback.
pub(crate) const WAIT_MOST: Duration = Duration::from_millis(250);
/// Minimum Windows commit headroom required before speculative ahead creation (4 GiB).
pub(crate) const COMMIT_HEADROOM_FLOOR: u64 = 4 << 30;
/// Unused spare eviction age and post-eviction cooldown (60 s).
pub(crate) const UNUSED_RECLAIM_MS: u64 = 60_000;
/// Interval between Windows commit headroom queries (5 s).
const HEADROOM_SAMPLE_MS: u64 = 5_000;
/// Maximum pending deduplicated jobs queued for the ahead worker.
const WORKER_QUEUE_CAP: usize = 8;

/// [`on`] of a value already read.
fn on_value(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_UPLOAD_AHEAD", value).unwrap_or(false)
}

/// Whether upload memory is made ahead and coalesced per kind:
/// `LARP_UPLOAD_AHEAD`, off unless set to an on word, which `LARP_FAST_DEFAULTS`
/// does for a run whose player gave it no value.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = on_value(std::env::var_os("LARP_UPLOAD_AHEAD").as_deref());
        tracing::info!(
            on,
            most_mib = MOST_HELD >> 20,
            commit_floor_gib = COMMIT_HEADROOM_FLOOR >> 30,
            unused_reclaim_s = UNUSED_RECLAIM_MS / 1000,
            "upload memory: background ahead-of-time creation and single-maker coalescing (LARP_UPLOAD_AHEAD)"
        );
        on
    })
}

/// Whether `used` bytes of `all` are strictly past three quarters (75%).
pub(crate) fn past(used: u64, all: u64) -> bool {
    u128::from(used) * 4 > u128::from(all) * 3
}

/// Whether Windows commit headroom (`limit - used`) is too tight for speculative
/// ahead creation. Unreadable headroom (`None`) fails closed to avoid OOM;
/// inline allocation still proceeds when actually exhausted.
pub(crate) fn commit_headroom_tight(headroom: Option<u64>) -> bool {
    headroom.is_none_or(|h| h < COMMIT_HEADROOM_FLOOR)
}

/// Pure admission decision for ahead-of-time upload memory creation:
/// the pool is past 75% (`full`), has no existing `spare`, commit headroom is
/// not `tight`, and `held + bytes <= MOST_HELD` without overflow.
pub(crate) fn may_make_for(full: bool, spare: bool, held: u64, bytes: u64, tight: bool) -> bool {
    full && !spare && !tight && held.checked_add(bytes).is_some_and(|next| next <= MOST_HELD)
}

/// Atomic byte budget capping total unused ahead spares at `cap`.
pub(crate) struct Budget {
    held: AtomicU64,
    cap: u64,
}

/// RAII reservation of `bytes` against a [`Budget`].
///
/// Stored directly inside each unused ahead spare and automatically refunds
/// `bytes` back to its [`Budget`] on [`Drop`] — whether the spare is consumed,
/// discarded, evicted, or unwound during a panic.
pub(crate) struct Reservation<'a> {
    budget: &'a Budget,
    bytes: u64,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.budget.release(self.bytes);
    }
}

impl Budget {
    pub(crate) const fn new(cap: u64) -> Self {
        Self {
            held: AtomicU64::new(0),
            cap,
        }
    }

    pub(crate) fn held(&self) -> u64 {
        self.held.load(Ordering::Relaxed)
    }

    /// Atomically reserves `bytes` if `held + bytes <= cap`.
    pub(crate) fn try_reserve(&self, bytes: u64) -> Option<Reservation<'_>> {
        // AcqRel: serializes concurrent reservations against the 256 MiB cap.
        self.held
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |cur| {
                cur.checked_add(bytes).filter(|&next| next <= self.cap)
            })
            .ok()?;
        Some(Reservation {
            budget: self,
            bytes,
        })
    }

    /// Releases `bytes` back to the budget, saturating at zero.
    pub(crate) fn release(&self, bytes: u64) {
        // AcqRel: pairs with `try_reserve` so released headroom is immediately visible.
        let _ = self
            .held
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(bytes))
            });
    }
}

/// Layer-wide ahead spare byte budget (capped at [`MOST_HELD`]).
static BUDGET: Budget = Budget::new(MOST_HELD);

/// Atomically reserves `bytes` from the global 256 MiB ahead spare budget.
pub(crate) fn try_reserve(bytes: u64) -> Option<Reservation<'static>> {
    BUDGET.try_reserve(bytes)
}

/// Packed headroom sample state: bit 0 is `tight`, bits `1..64` hold
/// `now_ms.clamp(1, HEADROOM_STAMP_MAX)`. `0` means no sample has completed
/// yet, which fails closed (`tight = true`).
const HEADROOM_TIGHT_BIT: u64 = 1;
const HEADROOM_STAMP_SHIFT: u32 = 1;
const HEADROOM_STAMP_MAX: u64 = u64::MAX >> HEADROOM_STAMP_SHIFT;

#[inline]
const fn pack_headroom(stamp: u64, tight: bool) -> u64 {
    (stamp << HEADROOM_STAMP_SHIFT) | (tight as u64)
}

#[inline]
const fn unpack_headroom(raw: u64) -> Option<(u64, bool)> {
    let stamp = raw >> HEADROOM_STAMP_SHIFT;
    if stamp == 0 {
        None
    } else {
        Some((stamp, (raw & HEADROOM_TIGHT_BIT) != 0))
    }
}

/// Panic-safe guard clearing [`HeadroomMonitor::sampling`] on scope exit.
struct SamplingGuard<'a>(&'a AtomicBool);

impl Drop for SamplingGuard<'_> {
    fn drop(&mut self) {
        // Release: pairs with Acquire CAS in `is_tight_with` so the published
        // sample is visible to the next sampler.
        self.0.store(false, Ordering::Release);
    }
}

/// Cached Windows commit headroom monitor sampled at most once per
/// [`HEADROOM_SAMPLE_MS`].
///
/// Sample result (`tight`) and timestamp (`stamp`) are published together in
/// one atomic word so callers never observe a fresh timestamp paired with an
/// uninitialized or stale `tight` flag. Before the first sample completes (or
/// when sampling returns `None`), callers fail closed (`true`) to deny
/// speculative ahead creation.
pub(crate) struct HeadroomMonitor {
    published: AtomicU64,
    sampling: AtomicBool,
    logged_tight: AtomicBool,
}

impl HeadroomMonitor {
    pub(crate) const fn new() -> Self {
        Self {
            published: AtomicU64::new(0),
            sampling: AtomicBool::new(false),
            logged_tight: AtomicBool::new(false),
        }
    }

    /// Refreshes commit headroom if never sampled or older than [`HEADROOM_SAMPLE_MS`],
    /// returning whether commit headroom is currently tight (fail-closed while
    /// the first sample is still in flight or returns `None`).
    pub(crate) fn is_tight_with(
        &self,
        now_ms: u64,
        sample: impl FnOnce() -> Option<(u64, u64)>,
    ) -> bool {
        let stamp = now_ms.clamp(1, HEADROOM_STAMP_MAX);
        // Acquire: pairs with the Release store publishing `(stamp, tight)`.
        if let Some((last_stamp, tight)) = unpack_headroom(self.published.load(Ordering::Acquire))
            && stamp.saturating_sub(last_stamp) < HEADROOM_SAMPLE_MS
        {
            return tight;
        }
        // Acquire: pairs with the Release store in `SamplingGuard::drop`.
        if self
            .sampling
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            // Another thread is sampling: return the last completed sample, or
            // fail closed (`true`) if the first sample has not completed yet.
            return unpack_headroom(self.published.load(Ordering::Acquire))
                .is_none_or(|(_, tight)| tight);
        }
        let _guard = SamplingGuard(&self.sampling);
        // Re-check under the sampling guard in case a sample just finished.
        let prev = unpack_headroom(self.published.load(Ordering::Acquire));
        if let Some((last_stamp, tight)) = prev
            && stamp.saturating_sub(last_stamp) < HEADROOM_SAMPLE_MS
        {
            return tight;
        }
        let headroom = sample().map(|(used, limit)| limit.saturating_sub(used));
        let tight = commit_headroom_tight(headroom);
        // Release: publishes both `stamp` and `tight` atomically for Acquire readers.
        self.published
            .store(pack_headroom(stamp, tight), Ordering::Release);
        let was_tight = prev.is_some_and(|(_, t)| t);
        if tight && !was_tight {
            let headroom_mib = headroom.map(|h| h >> 20);
            if !self.logged_tight.swap(true, Ordering::Relaxed) {
                tracing::info!(
                    headroom_mib = ?headroom_mib,
                    floor_mib = COMMIT_HEADROOM_FLOOR >> 20,
                    "upload memory: Windows commit headroom below floor; pausing ahead creation (said once)"
                );
            } else {
                tracing::debug!(
                    headroom_mib = ?headroom_mib,
                    floor_mib = COMMIT_HEADROOM_FLOOR >> 20,
                    "upload memory: Windows commit headroom low again; pausing ahead creation"
                );
            }
        }
        tight
    }
}

static HEADROOM: HeadroomMonitor = HeadroomMonitor::new();

/// Refreshes the cached Windows commit headroom sample (called from `host::sweep`).
pub(crate) fn refresh_headroom(now_ms: u64) {
    if on() && !is_shutdown() {
        let _ = HEADROOM.is_tight_with(now_ms, crate::host::system_commit);
    }
}

/// Whether Windows commit headroom is currently too tight for ahead creation.
pub(crate) fn commit_tight() -> bool {
    HEADROOM.is_tight_with(crate::host::now_ms(), crate::host::system_commit)
}

/// [`may_make_for`] with the switch, shutdown state, global budget, and cached
/// Windows commit headroom.
pub(crate) fn may_make(full: bool, spare: bool, bytes: u64) -> bool {
    if !on() || is_shutdown() || !full || spare {
        return false;
    }
    let held = BUDGET.held();
    if held.checked_add(bytes).is_none_or(|next| next > MOST_HELD) {
        return false;
    }
    may_make_for(full, spare, held, bytes, commit_tight())
}

/// Kind of upload memory tracked in `crate::made`'s periodic summary.
#[derive(Clone, Copy)]
pub(crate) enum What {
    Heap = 0,
    Arena = 1,
}

/// `[heaps_ahead, heaps_inline, arenas_ahead, arenas_inline]`.
static COUNT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Records one upload allocation of `what`, either `ahead` on the background
/// worker or inline where a thread ran out.
pub(crate) fn made(what: What, ahead: bool) {
    COUNT[what as usize * 2 + usize::from(!ahead)].fetch_add(1, Ordering::Relaxed);
}

/// Returns `([heaps_ahead, heaps_inline, arenas_ahead, arenas_inline, waits, timeouts], held_bytes)`
/// for `crate::made`'s periodic log line.
pub(crate) fn counts() -> ([u64; 6], u64) {
    (
        [
            COUNT[0].load(Ordering::Relaxed),
            COUNT[1].load(Ordering::Relaxed),
            COUNT[2].load(Ordering::Relaxed),
            COUNT[3].load(Ordering::Relaxed),
            GATE.waits(),
            GATE.timeouts(),
        ],
        BUDGET.held(),
    )
}

/// The longest creation of an upload heap since the last [`minute`] line, in
/// microseconds: `[ahead, where the title waited]`.
static LONGEST_US: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Records one upload heap, made `ahead` or where a thread of the title ran out,
/// and how long it took.
pub(crate) fn heap_made(ahead: bool, took: Duration) {
    made(What::Heap, ahead);
    LONGEST_US[usize::from(!ahead)].fetch_max(took.as_micros() as u64, Ordering::Relaxed);
}

/// What happened to upload memory in a while: `[made, longest in microseconds]`
/// of the heaps made ahead, of those the title waited for, and of the waits for
/// upload memory another thread was making.
type Lately = [[u64; 2]; 3];

/// Says once a minute what [`Lately`] holds, where it holds anything. Called
/// once a second by `host::sweep`.
pub(crate) fn minute(now_ms: u64) {
    const EVERY_MS: u64 = 60_000;
    /// When the last line was due, and the counts then.
    static LAST: Mutex<(u64, [u64; 3])> = Mutex::new((0, [0; 3]));
    if !on() {
        return;
    }
    let counted = [COUNT[0].load(Ordering::Relaxed), COUNT[1].load(Ordering::Relaxed), GATE.waits()];
    let Ok(mut last) = LAST.try_lock() else { return };
    if now_ms.saturating_sub(last.0) < EVERY_MS {
        return;
    }
    let before = std::mem::replace(&mut *last, (now_ms, counted)).1;
    drop(last);
    let longest = [&LONGEST_US[0], &LONGEST_US[1], &GATE.longest_us].map(|us| us.swap(0, Ordering::Relaxed));
    let lately = std::array::from_fn(|n| [counted[n].saturating_sub(before[n]), longest[n]]);
    if let Some(line) = minute_line(lately, BUDGET.held()) {
        tracing::info!("{line}");
    }
}

fn minute_line(lately: Lately, held: u64) -> Option<String> {
    if lately.iter().all(|&[n, _]| n == 0) {
        return None;
    }
    let ms = |us: u64| us as f64 / 1000.0;
    let [[ahead, ahead_us], [there, there_us], [waits, waited_us]] = lately;
    Some(format!(
        "upload memory: in the last minute {ahead} heaps made ahead (the longest {:.1} ms), {there} made while the title \
         waited (the longest {:.1} ms), {waits} waits for one under way (the longest {:.1} ms); {} MiB held ahead",
        ms(ahead_us),
        ms(there_us),
        ms(waited_us),
        held >> 20
    ))
}

/// Single-maker coalescing gate per upload memory kind.
///
/// Never held across D3D12 allocations.
pub(crate) struct Gate {
    state: Mutex<GateState>,
    moved: Condvar,
    #[cfg(test)]
    waiting_cv: Condvar,
    waits: AtomicU64,
    timeouts: AtomicU64,
    /// The longest wait since [`minute`] last took it, in microseconds.
    longest_us: AtomicU64,
}

struct GateState {
    /// The kinds being made now.
    making: Vec<&'static str>,
    /// Threads currently waiting for an active maker.
    waiting: usize,
}

/// Exclusive right to create upload memory for `kind`.
///
/// Dropping the ticket releases `kind` and wakes all coalesced waiters; callers
/// must drop it after installing the created memory and releasing pool locks.
pub(crate) struct Ticket<'a> {
    gate: &'a Gate,
    kind: &'static str,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        let mut g = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        g.making.retain(|&k| k != self.kind);
        drop(g);
        self.gate.moved.notify_all();
    }
}

/// Decision returned by [`Gate::turn_with`] for a thread that hit exhaustion.
pub(crate) enum Turn<'a> {
    /// This thread allocates now: with a [`Ticket`] if it became the single
    /// maker, or `None` if coalescing is off or the bounded wait expired.
    Make(Option<Ticket<'a>>),
    /// Another maker finished meanwhile: re-check the pool before allocating.
    Again,
}

impl Gate {
    pub(crate) const fn new() -> Self {
        Self {
            state: Mutex::new(GateState {
                making: Vec::new(),
                waiting: 0,
            }),
            moved: Condvar::new(),
            #[cfg(test)]
            waiting_cv: Condvar::new(),
            waits: AtomicU64::new(0),
            timeouts: AtomicU64::new(0),
            longest_us: AtomicU64::new(0),
        }
    }

    pub(crate) fn waits(&self) -> u64 {
        self.waits.load(Ordering::Relaxed)
    }

    pub(crate) fn timeouts(&self) -> u64 {
        self.timeouts.load(Ordering::Relaxed)
    }

    /// Blocks up to `timeout` until at least `expected` callers are parked in
    /// [`Self::turn_with`], enabling deterministic concurrency tests without sleeps.
    #[cfg(test)]
    pub(crate) fn wait_until_waiting(&self, expected: usize, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while g.waiting < expected {
            let Some(left) = until
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
            else {
                return false;
            };
            g = self
                .waiting_cv
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    /// Acquires a non-blocking maker ticket for `kind`, or `None` if another
    /// thread is already making `kind`.
    pub(crate) fn try_ticket(&self, kind: &'static str) -> Option<Ticket<'_>> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.making.contains(&kind) {
            return None;
        }
        g.making.push(kind);
        Some(Ticket { gate: self, kind })
    }

    /// Coalesces a thread that hit exhaustion for `kind`:
    /// - If no maker is active, grants `Turn::Make(Some(ticket))`.
    /// - If another thread is making `kind`, waits up to `most` and returns
    ///   `Turn::Again` when the maker finishes or `Turn::Make(None)` on timeout.
    pub(crate) fn turn_with(&self, kind: &'static str, most: Duration) -> Turn<'_> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !g.making.contains(&kind) {
            g.making.push(kind);
            return Turn::Make(Some(Ticket { gate: self, kind }));
        }
        self.waits.fetch_add(1, Ordering::Relaxed);
        let began = Instant::now();
        let until = began + most;
        g.waiting += 1;
        #[cfg(test)]
        self.waiting_cv.notify_all();
        let turn = loop {
            if !g.making.contains(&kind) {
                break Turn::Again;
            }
            let Some(left) = until
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
            else {
                self.timeouts.fetch_add(1, Ordering::Relaxed);
                break Turn::Make(None);
            };
            g = self
                .moved
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        };
        g.waiting -= 1;
        self.longest_us.fetch_max(began.elapsed().as_micros() as u64, Ordering::Relaxed);
        turn
    }
}

static GATE: Gate = Gate::new();

/// Coalesces an exhausted caller for `kind` at the layer's gate when
/// `LARP_UPLOAD_AHEAD` is on; otherwise falls back to inline creation.
pub(crate) fn turn(kind: &'static str) -> Turn<'static> {
    if on() && !is_shutdown() {
        GATE.turn_with(kind, WAIT_MOST)
    } else {
        Turn::Make(None)
    }
}

fn turn_pinned_with<'a>(
    gate: &'a Gate,
    kind: &'static str,
    singleflight: bool,
    ahead_on: bool,
    shutdown: bool,
    most: Duration,
) -> Turn<'a> {
    if (singleflight || ahead_on) && !shutdown {
        gate.turn_with(kind, most)
    } else {
        Turn::Make(None)
    }
}

/// Coalesces an exhausted pinned upload-ring caller for `kind`. The opt-in
/// `LARP_UPLOAD_SINGLEFLIGHT` switch works without the background worker;
/// `LARP_UPLOAD_AHEAD` also enables the same gate.
pub(crate) fn turn_pinned(kind: &'static str) -> Turn<'static> {
    turn_pinned_with(
        &GATE,
        kind,
        crate::perf_flags::upload_singleflight(),
        on(),
        is_shutdown(),
        WAIT_MOST,
    )
}

/// Non-blocking maker ticket at the layer's gate for our background worker.
pub(crate) fn try_ticket(kind: &'static str) -> Option<Ticket<'static>> {
    GATE.try_ticket(kind)
}

thread_local! {
    static ON_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the calling thread is an [`AheadWorker`]'s, whom no thread of the
/// title waits for in general.
pub(crate) fn on_worker() -> bool {
    ON_WORKER.with(std::cell::Cell::get)
}

type BoxJob = Box<dyn FnOnce() + Send>;

struct WorkerQueue {
    state: Mutex<WorkerQueueState>,
    cv: Condvar,
    #[cfg(test)]
    closed_cv: Condvar,
    cap: usize,
}

struct WorkerQueueState {
    items: VecDeque<(usize, BoxJob)>,
    queued_keys: Vec<usize>,
    closed: bool,
}

impl WorkerQueue {
    fn new(cap: usize) -> Self {
        Self {
            state: Mutex::new(WorkerQueueState {
                items: VecDeque::with_capacity(cap),
                queued_keys: Vec::with_capacity(cap),
                closed: false,
            }),
            cv: Condvar::new(),
            #[cfg(test)]
            closed_cv: Condvar::new(),
            cap,
        }
    }

    fn push_dedup(&self, key: usize, job: BoxJob) -> bool {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.closed || g.items.len() >= self.cap || g.queued_keys.contains(&key) {
            return false;
        }
        g.queued_keys.push(key);
        g.items.push_back((key, job));
        drop(g);
        self.cv.notify_one();
        true
    }

    fn pop(&self) -> Option<BoxJob> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some((key, job)) = g.items.pop_front() {
                g.queued_keys.retain(|&k| k != key);
                return Some(job);
            }
            if g.closed {
                return None;
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn close_and_discard_pending(&self) -> Vec<(usize, BoxJob)> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.closed = true;
        g.queued_keys.clear();
        let discarded: Vec<_> = g.items.drain(..).collect();
        drop(g);
        self.cv.notify_all();
        #[cfg(test)]
        self.closed_cv.notify_all();
        discarded
    }

    #[cfg(test)]
    fn wait_until_closed(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while !g.closed {
            let Some(left) = until
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
            else {
                return false;
            };
            g = self
                .closed_cv
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }
}

/// Dedicated single-thread background worker with bounded deduplicated queue
/// and clean join on shutdown.
pub(crate) struct AheadWorker {
    queue: Arc<WorkerQueue>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl AheadWorker {
    /// Spawns one named background worker, at the normal priority a thread
    /// starts with (module comment).
    pub(crate) fn start(name: &str) -> Option<Self> {
        let queue = Arc::new(WorkerQueue::new(WORKER_QUEUE_CAP));
        let q = Arc::clone(&queue);
        let join = match std::thread::Builder::new().name(name.to_owned()).spawn(move || {
            ON_WORKER.with(|cell| cell.set(true));
            while let Some(job) = q.pop() {
                job();
            }
        }) {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!("{name}: worker thread failed to spawn; upload memory will be made inline: {e}");
                return None;
            }
        };
        Some(Self {
            queue,
            handle: Mutex::new(Some(join)),
        })
    }

    /// Enqueues `job` under deduplication `key` unless closed, full, or already queued.
    pub(crate) fn ask_keyed(&self, key: usize, job: impl FnOnce() + Send + 'static) -> bool {
        self.queue.push_dedup(key, Box::new(job))
    }

    /// Whether the worker thread has not yet been joined.
    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        self.handle.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Closes the queue, discards unstarted pending jobs, wakes the worker,
    /// and joins its thread. Idempotent.
    pub(crate) fn shutdown(&self) {
        let discarded = self.queue.close_and_discard_pending();
        drop(discarded);
        let join = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = join {
            let _ = handle.join();
        }
    }
}

impl Drop for AheadWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum WorkerSlot {
    Empty,
    Running(Arc<AheadWorker>),
    Failed,
    Stopped,
}

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);

/// Exclusive teardown token held only by the real process [`crate::host::Host`].
///
/// Foreign or mock `Host` instances created in unit tests carry `None` instead
/// of a `WorkerOwner`, so dropping them never shuts down the process-wide ahead
/// worker or permanently disables ahead creation and coalescing.
pub(crate) struct WorkerOwner {
    id: u64,
}

struct WorkerRuntime {
    shutdown: AtomicBool,
    /// `0` until the real host registers ownership; holds the unique owner ID while active.
    owner_id: AtomicU64,
    worker: Mutex<WorkerSlot>,
}

impl WorkerRuntime {
    const fn new() -> Self {
        Self {
            shutdown: AtomicBool::new(false),
            owner_id: AtomicU64::new(0),
            worker: Mutex::new(WorkerSlot::Empty),
        }
    }

    /// Registers the unique teardown owner for this runtime. Returns `None` if
    /// an owner is already registered or the runtime is already shut down.
    fn claim_owner(&self) -> Option<WorkerOwner> {
        if self.is_shutdown() {
            return None;
        }
        let id = loop {
            let candidate = NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed);
            if candidate != 0 {
                break candidate;
            }
        };
        // AcqRel: publishes unique owner registration and pairs with `shutdown_for`.
        self.owner_id
            .compare_exchange(0, id, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(WorkerOwner { id })
    }

    fn is_shutdown(&self) -> bool {
        // Acquire: pairs with the Release store in `shutdown_for`.
        self.shutdown.load(Ordering::Acquire)
    }

    fn worker(&self, name: &str) -> Option<Arc<AheadWorker>> {
        if self.is_shutdown() {
            return None;
        }
        {
            let g = self.worker.lock().unwrap_or_else(|e| e.into_inner());
            match &*g {
                WorkerSlot::Running(w) => return Some(Arc::clone(w)),
                WorkerSlot::Failed | WorkerSlot::Stopped => return None,
                WorkerSlot::Empty => {}
            }
        }
        // Spawn outside `worker` lock so no lock is held across thread creation.
        let created = AheadWorker::start(name).map(Arc::new);
        let mut g = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        match (&*g, created) {
            (WorkerSlot::Empty, Some(w)) => {
                *g = WorkerSlot::Running(Arc::clone(&w));
                Some(w)
            }
            (WorkerSlot::Empty, None) => {
                *g = WorkerSlot::Failed;
                None
            }
            (WorkerSlot::Running(existing), extra) => {
                let existing = Arc::clone(existing);
                drop(g);
                if let Some(extra) = extra {
                    extra.shutdown();
                }
                Some(existing)
            }
            (_, extra) => {
                drop(g);
                if let Some(extra) = extra {
                    extra.shutdown();
                }
                None
            }
        }
    }

    fn ask_keyed(&self, name: &str, key: usize, job: impl FnOnce() + Send + 'static) -> bool {
        if self.is_shutdown() {
            return false;
        }
        self.worker(name).is_some_and(|w| w.ask_keyed(key, job))
    }

    /// Stops and joins the worker and runs `on_teardown` strictly when `owner`
    /// matches this runtime's registered owner. Returns `false` for a foreign owner.
    fn shutdown_for(&self, owner: WorkerOwner, on_teardown: impl FnOnce()) -> bool {
        // AcqRel: matches and consumes the registered owner ID atomically.
        if self
            .owner_id
            .compare_exchange(owner.id, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        // Release: pairs with Acquire loads in `is_shutdown()`.
        self.shutdown.store(true, Ordering::Release);
        let running = {
            let mut g = self.worker.lock().unwrap_or_else(|e| e.into_inner());
            match std::mem::replace(&mut *g, WorkerSlot::Stopped) {
                WorkerSlot::Running(w) => Some(w),
                _ => None,
            }
        };
        if let Some(w) = running {
            w.shutdown();
        }
        on_teardown();
        true
    }

    #[cfg(test)]
    fn is_worker_running(&self) -> bool {
        let g = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        matches!(&*g, WorkerSlot::Running(w) if w.is_running())
    }
}

static RUNTIME: WorkerRuntime = WorkerRuntime::new();

/// Claims exclusive teardown ownership of the process-wide ahead worker for the
/// real host device (`crate::host::host`).
pub(crate) fn claim_host_owner() -> Option<WorkerOwner> {
    RUNTIME.claim_owner()
}

/// Whether real host teardown has shut down background ahead-of-time creation.
pub(crate) fn is_shutdown() -> bool {
    RUNTIME.is_shutdown()
}

/// Asks the background worker to run `job` unless it is already queued, the
/// switch is off, or teardown has started. Never waits for the job.
pub(crate) fn ask(job: fn()) {
    if !on() || is_shutdown() {
        return;
    }
    let _ = RUNTIME.ask_keyed("larp-upload-ahead", job as usize, job);
}

/// Stops and joins the background worker thread on real host teardown and
/// releases any unused ahead spares outside pool locks so no background thread
/// can touch a torn-down device or leak after exit.
pub(crate) fn shutdown_for_owner(owner: WorkerOwner) {
    let _ = RUNTIME.shutdown_for(owner, || {
        crate::heaps::drop_unused_ahead();
        crate::texevents::drop_unused_ahead();
    });
}

#[cfg(test)]
pub(crate) fn ensure_global_worker_for_test() -> bool {
    RUNTIME.worker("larp-upload-ahead").is_some()
}

#[cfg(test)]
pub(crate) fn global_worker_is_running_for_test() -> bool {
    RUNTIME.is_worker_running()
}

#[cfg(test)]
pub(crate) fn run_on_global_worker_for_test(key: usize, job: impl FnOnce() + Send + 'static) -> bool {
    RUNTIME.ask_keyed("larp-upload-ahead", key, job)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn past_seventy_five_percent_threshold() {
        const HEAP: u64 = 128 << 20;
        const ARENA: u64 = 32 << 20;
        // Exact 75% is NOT past three quarters.
        assert!(!past(96 << 20, HEAP));
        assert!(past((96 << 20) + 1, HEAP));
        assert!(!past(24 << 20, ARENA));
        assert!(past((24 << 20) + 512, ARENA));
        assert!(!past(0, 0));
        // Overflow safety via u128.
        assert!(past(u64::MAX, u64::MAX));
    }

    #[test]
    fn upload_ahead_switch_defaults_off_and_accepts_explicit_opt_in() {
        let enabled = |value: Option<&str>| on_value(value.map(std::ffi::OsStr::new));
        assert!(!enabled(None), "unset must default off");
        assert!(!enabled(Some("")), "empty value must keep default off");
        assert!(
            !enabled(Some("  ")),
            "whitespace-only value must keep default off"
        );
        assert!(
            !enabled(Some("\"\"")),
            "quoted empty value must keep default off"
        );
        assert!(!enabled(Some("maybe")), "unknown word must keep default off");
        for off in ["0", "0 ", "off", "False", "no", "\"0\""] {
            assert!(!enabled(Some(off)), "{off:?} must keep upload-ahead off");
        }
        for on in ["1", " 1 ", "on", "ON", "true", "True", "yes", "\"1\""] {
            assert!(enabled(Some(on)), "{on:?} must opt in to upload-ahead");
        }
        assert_eq!(
            on(),
            on_value(std::env::var_os("LARP_UPLOAD_AHEAD").as_deref()),
            "on() must match on_value() for the process environment"
        );
        if !on() {
            assert!(
                !may_make(true, false, 128 << 20),
                "may_make must stay disabled while LARP_UPLOAD_AHEAD is off"
            );
            assert!(
                matches!(turn("upload-ahead-default-off-check"), Turn::Make(None)),
                "turn must bypass the coalescing gate while LARP_UPLOAD_AHEAD is off"
            );
        }
    }

    #[test]
    fn budget_enforces_256_mib_cap_and_refunds_uncommitted() {
        const HEAP: u64 = 128 << 20;
        const ARENA: u64 = 32 << 20;
        assert_eq!(MOST_HELD, 256 << 20);

        // Pure predicate checks.
        assert!(may_make_for(true, false, 0, HEAP, false));
        assert!(!may_make_for(false, false, 0, HEAP, false));
        assert!(!may_make_for(true, true, 0, HEAP, false));
        assert!(!may_make_for(true, false, 0, HEAP, true));
        assert!(may_make_for(true, false, MOST_HELD - HEAP, HEAP, false));
        assert!(!may_make_for(true, false, MOST_HELD - HEAP + 1, HEAP, false));
        assert!(!may_make_for(true, false, u64::MAX, HEAP, false));

        // Atomic Budget checks.
        let budget = Budget::new(MOST_HELD);
        let r1 = budget.try_reserve(HEAP).expect("first 128 MiB fits");
        let r2 = budget
            .try_reserve(HEAP)
            .expect("second 128 MiB reaches 256 MiB cap");
        assert_eq!(budget.held(), MOST_HELD);
        assert!(budget.try_reserve(1).is_none(), "past 256 MiB cap must refuse");
        assert!(
            budget.try_reserve(ARENA).is_none(),
            "arena past 256 MiB cap must refuse"
        );
        assert!(budget.try_reserve(u64::MAX).is_none(), "overflow must refuse");

        // Reservation refunds automatically on drop (whether discarded, consumed, or unwound).
        drop(r2);
        assert_eq!(budget.held(), HEAP);
        let r3 = budget.try_reserve(ARENA).expect("32 MiB fits after refund");
        assert_eq!(budget.held(), HEAP + ARENA);
        drop(r1);
        drop(r3);
        assert_eq!(budget.held(), 0);
        budget.release(u64::MAX);
        assert_eq!(budget.held(), 0);

        // Concurrent threads racing 128 MiB reservations never overshoot 256 MiB.
        let shared = Arc::new(Budget::new(MOST_HELD));
        let start = Arc::new(Barrier::new(8));
        let hold = Arc::new(Barrier::new(8));
        let granted = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..8 {
                let shared = Arc::clone(&shared);
                let start = Arc::clone(&start);
                let hold = Arc::clone(&hold);
                let granted = Arc::clone(&granted);
                s.spawn(move || {
                    start.wait();
                    let res = shared.try_reserve(HEAP);
                    if res.is_some() {
                        assert!(shared.held() <= MOST_HELD);
                        granted.fetch_add(1, Ordering::Relaxed);
                    }
                    // Keep winning reservations alive until all racers have tried.
                    hold.wait();
                    drop(res);
                });
            }
        });
        assert_eq!(granted.load(Ordering::Relaxed), 2);
        assert_eq!(shared.held(), 0);
    }

    #[test]
    fn commit_headroom_refuses_below_floor_and_unknown() {
        const GIB: u64 = 1 << 30;
        assert_eq!(COMMIT_HEADROOM_FLOOR, 4 * GIB);
        // Tight below 4 GiB and when unreadable.
        assert!(commit_headroom_tight(Some(4 * GIB - 1)));
        assert!(commit_headroom_tight(Some(1300 << 20)));
        assert!(commit_headroom_tight(Some(0)));
        assert!(commit_headroom_tight(None));
        // Positive controls at or above 4 GiB.
        assert!(!commit_headroom_tight(Some(4 * GIB)));
        assert!(!commit_headroom_tight(Some(16 * GIB)));

        // Monitor caches per interval and refuses when tight.
        let monitor = HeadroomMonitor::new();
        let samples = AtomicUsize::new(0);
        let tight = monitor.is_tight_with(1_000, || {
            samples.fetch_add(1, Ordering::Relaxed);
            Some((28 * GIB, 30 * GIB)) // 2 GiB headroom
        });
        assert!(tight, "2 GiB headroom must be tight");
        assert_eq!(samples.load(Ordering::Relaxed), 1);

        // Within cache window: reuses cached tight state without resampling.
        let cached = monitor.is_tight_with(2_000, || {
            samples.fetch_add(1, Ordering::Relaxed);
            Some((0, 32 * GIB))
        });
        assert!(cached);
        assert_eq!(samples.load(Ordering::Relaxed), 1);

        // Past 5 s cache window: resamples and clears tight state.
        let recovered = monitor.is_tight_with(7_000, || {
            samples.fetch_add(1, Ordering::Relaxed);
            Some((20 * GIB, 32 * GIB)) // 12 GiB headroom
        });
        assert!(!recovered, "12 GiB headroom must allow ahead creation");
        assert_eq!(samples.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn headroom_monitor_fails_closed_while_first_sample_blocked_or_none() {
        use std::sync::mpsc;

        const GIB: u64 = 1 << 30;
        let monitor = Arc::new(HeadroomMonitor::new());
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let m1 = Arc::clone(&monitor);
        let sampler = std::thread::spawn(move || {
            m1.is_tight_with(1_000, || {
                let _ = entered_tx.send(());
                if release_rx.recv_timeout(Duration::from_secs(5)).is_err() {
                    return None;
                }
                // Plenty of headroom (12 GiB) once completed.
                Some((20 * GIB, 32 * GIB))
            })
        });

        // Wait until the first sampler is deterministically blocked inside `sample()`.
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first sampler must start");

        // Concurrent caller while the first sample is still in flight MUST fail
        // closed (`true`) without invoking a second sampler.
        let concurrent_during_first = monitor.is_tight_with(1_000, || {
            panic!("concurrent caller must not start a second sampler");
        });
        assert!(
            concurrent_during_first,
            "first sample in flight must fail closed to deny speculative allocation"
        );

        // Unblock the first sample and verify result + freshness publish together.
        let _ = release_tx.send(());
        assert!(
            !sampler.join().unwrap(),
            "first sampler with 12 GiB headroom must report not tight"
        );
        let cached_after_publish = monitor.is_tight_with(2_000, || {
            panic!("fresh published sample must be reused without resampling");
        });
        assert!(
            !cached_after_publish,
            "freshly published 12 GiB sample must allow ahead creation"
        );

        // First sample returning `None` must also fail closed and cache tight state.
        let monitor_none = HeadroomMonitor::new();
        assert!(
            monitor_none.is_tight_with(1_000, || None),
            "unreadable commit headroom (None) must fail closed"
        );
        assert!(
            monitor_none.is_tight_with(2_000, || {
                panic!("cached None/tight sample must not resample within window");
            }),
            "cached None/tight result must remain fail-closed within sample window"
        );
    }

    #[test]
    fn gate_coalesces_concurrent_makers_without_double_allocation() {
        const THREADS: usize = 8;
        let gate = Arc::new(Gate::new());
        let made = Arc::new(AtomicUsize::new(0));
        let again = Arc::new(AtomicUsize::new(0));
        let room = Arc::new(Mutex::new(false));
        let start = Arc::new(Barrier::new(THREADS));

        let threads: Vec<_> = (0..THREADS)
            .map(|_| {
                let gate = Arc::clone(&gate);
                let made = Arc::clone(&made);
                let again = Arc::clone(&again);
                let room = Arc::clone(&room);
                let start = Arc::clone(&start);
                std::thread::spawn(move || {
                    start.wait();
                    loop {
                        if *room.lock().unwrap() {
                            return;
                        }
                        match gate.turn_with("upload heap", Duration::from_secs(10)) {
                            Turn::Make(ticket) => {
                                assert!(ticket.is_some());
                                // Deterministically wait for every sibling to park on `gate`.
                                assert!(
                                    gate.wait_until_waiting(THREADS - 1, Duration::from_secs(5)),
                                    "all sibling threads must coalesce on gate"
                                );
                                made.fetch_add(1, Ordering::Relaxed);
                                *room.lock().unwrap() = true;
                                drop(ticket);
                            }
                            Turn::Again => {
                                again.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(
            made.load(Ordering::Relaxed),
            1,
            "exactly one maker must allocate"
        );
        assert_eq!(
            again.load(Ordering::Relaxed),
            THREADS - 1,
            "every sibling must coalesce and observe Turn::Again"
        );
        assert_eq!(gate.waits(), (THREADS - 1) as u64);
    }

    #[test]
    fn pinned_ring_singleflight_is_independent_of_the_ahead_worker() {
        let gate = Arc::new(Gate::new());
        let Turn::Make(Some(ticket)) = turn_pinned_with(
            &gate,
            "pieces upload arenas",
            true,
            false,
            false,
            Duration::from_secs(10),
        ) else {
            panic!("explicitly enabled pinned singleflight must acquire a maker ticket");
        };

        let waiter_gate = Arc::clone(&gate);
        let waiter = std::thread::spawn(move || {
            matches!(
                turn_pinned_with(
                    &waiter_gate,
                    "pieces upload arenas",
                    true,
                    false,
                    false,
                    Duration::from_secs(10),
                ),
                Turn::Again
            )
        });
        assert!(
            gate.wait_until_waiting(1, Duration::from_secs(5)),
            "pinned-ring sibling must wait behind the active maker"
        );
        drop(ticket);
        assert!(waiter.join().unwrap());

        let disabled = Gate::new();
        assert!(
            matches!(
                turn_pinned_with(
                    &disabled,
                    "pieces upload arenas",
                    false,
                    false,
                    false,
                    Duration::from_secs(1),
                ),
                Turn::Make(None)
            ),
            "singleflight off and ahead off must fall back inline"
        );
        assert!(
            matches!(
                turn_pinned_with(
                    &disabled,
                    "pieces upload arenas",
                    false,
                    true,
                    false,
                    Duration::from_secs(1),
                ),
                Turn::Make(Some(_))
            ),
            "ahead mode must retain its coalescing gate"
        );
        assert!(
            matches!(
                turn_pinned_with(
                    &disabled,
                    "pieces upload arenas",
                    true,
                    true,
                    true,
                    Duration::from_secs(1),
                ),
                Turn::Make(None)
            ),
            "shutdown must not wait on a coalescing gate"
        );
    }

    #[test]
    fn gate_wakes_a_parked_sibling_when_the_ticket_holder_panics() {
        let gate = Arc::new(Gate::new());
        let Turn::Make(Some(ticket)) =
            gate.turn_with("panicking maker", Duration::from_secs(30))
        else {
            panic!("first caller must own the maker ticket");
        };

        let waiter_gate = Arc::clone(&gate);
        let waiter = std::thread::spawn(move || {
            matches!(
                waiter_gate.turn_with("panicking maker", Duration::from_secs(30)),
                Turn::Again
            )
        });
        assert!(
            gate.wait_until_waiting(1, Duration::from_secs(5)),
            "the sibling must be parked before the maker unwinds"
        );

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _ticket = ticket;
            // Not `panic!`: its hook prints a backtrace before the ticket is dropped, and on a
            // busy machine reading the symbols for it outlasted the sibling's wait.
            std::panic::resume_unwind(Box::new("simulated panic while holding the maker ticket"));
        }));
        assert!(panic.is_err());
        assert!(
            waiter.join().unwrap(),
            "dropping the ticket during unwind must wake the sibling with Turn::Again"
        );
        assert_eq!(
            gate.timeouts(),
            0,
            "the wakeup must not depend on the wait timeout"
        );
    }

    #[test]
    fn a_wait_for_a_maker_ends_with_it_or_at_its_bound() {
        assert_eq!(WAIT_MOST, Duration::from_millis(250));
        let gate = Arc::new(Gate::new());

        let ticket = gate.try_ticket("upload").expect("nobody makes any");
        assert!(gate.try_ticket("upload").is_none(), "one maker of a kind");
        assert!(gate.try_ticket("another kind").is_some());
        let g2 = Arc::clone(&gate);
        let waiter = std::thread::spawn(move || matches!(g2.turn_with("upload", Duration::from_secs(10)), Turn::Again));
        assert!(gate.wait_until_waiting(1, Duration::from_secs(5)), "the waiter parks at the gate");
        drop(ticket);
        assert!(waiter.join().unwrap(), "the end of the making wakes it");
        assert_eq!((gate.waits(), gate.timeouts()), (1, 0));

        let Turn::Make(Some(ticket)) = gate.turn_with("upload", Duration::from_millis(10)) else {
            panic!("nobody makes any: this thread does");
        };
        assert!(matches!(gate.turn_with("upload", Duration::from_millis(10)), Turn::Make(None)));
        assert_eq!((gate.waits(), gate.timeouts()), (2, 1));
        assert!(gate.longest_us.load(Ordering::Relaxed) >= 10_000, "the wait is said as long as it was");
        drop(ticket);
    }

    /// Below the title's threads the worker would get no processor just when all are busy, with
    /// a thread of the title waiting for what it makes.
    #[test]
    fn the_worker_has_the_normal_priority_and_joins_cleanly() {
        use std::sync::mpsc;
        use windows::Win32::System::Threading::{GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_NORMAL};

        let worker = AheadWorker::start("larp-upload-ahead-test").expect("worker starts");
        assert!(worker.is_running());
        assert!(!on_worker(), "this thread is the test's");

        // Declared after `worker` so unwind drops every sender before `AheadWorker::drop`
        // waits on `join()`, letting blocked worker closures exit immediately on disconnect.
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let pending_ran = Arc::new(AtomicUsize::new(0));
        assert!(worker.ask_keyed(1, move || {
            // SAFETY: the calling thread's own pseudo-handle.
            let priority = unsafe { GetThreadPriority(GetCurrentThread()) };
            let _ = entered_tx.send((priority, on_worker()));
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        }));
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)), Ok((THREAD_PRIORITY_NORMAL.0, true)));

        // While job 1 runs, job 2 waits, once however often it is asked for, and does not run
        // after a shutdown.
        let ran = Arc::clone(&pending_ran);
        assert!(worker.ask_keyed(2, move || {
            ran.fetch_add(1, Ordering::Relaxed);
        }));
        assert!(!worker.ask_keyed(2, || {}), "duplicate queued key must be coalesced");
        let worker_ref = &worker;
        std::thread::scope(|s| {
            s.spawn(move || {
                // `release_tx` moves here so any panic still drops the sender and unblocks job 1.
                let _release_on_exit = release_tx;
                assert!(
                    worker_ref.queue.wait_until_closed(Duration::from_secs(5)),
                    "shutdown must close queue before releasing active job"
                );
                let _ = _release_on_exit.send(());
            });
            worker.shutdown();
        });
        assert!(!worker.is_running(), "worker thread must be joined after shutdown");
        assert_eq!(pending_ran.load(Ordering::Relaxed), 0, "pending unstarted jobs must be discarded on shutdown");
        assert!(!worker.ask_keyed(3, || {}), "ask after shutdown must be refused");
        // Shutdown must be idempotent.
        worker.shutdown();
    }

    #[test]
    fn the_minutes_line_is_said_only_where_something_happened() {
        assert_eq!(minute_line([[0; 2]; 3], 64 << 20), None);
        let line = minute_line([[2, 9_340], [1, 4_100], [0, 0]], 64 << 20).expect("three heaps");
        for part in ["2 heaps made ahead (the longest 9.3 ms)", "1 made while the title waited (the longest 4.1 ms)", "0 waits", "64 MiB held"] {
            assert!(line.contains(part), "{part:?} in {line}");
        }
        assert!(minute_line([[0, 0], [0, 0], [1, 500]], 0).is_some(), "a wait alone is said");
    }

    #[test]
    fn unwind_during_blocked_worker_job_joins_without_hanging() {
        use std::sync::mpsc;

        const SENTINEL: &str = "forced generation regression check failure";
        // Hang guards only: each wait returns as soon as the expected event happens.
        const HANG_GUARD: Duration = Duration::from_secs(60);

        let (worker_err_tx, worker_err_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        let join = std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let worker = AheadWorker::start("larp-upload-ahead-unwind-test")
                    .expect("worker starts");
                let (entered_tx, entered_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel::<()>();

                assert!(worker.ask_keyed(1, move || {
                    let _ = entered_tx.send(());
                    let err = release_rx
                        .recv_timeout(HANG_GUARD)
                        .expect_err("release_tx must disconnect on unwind rather than send");
                    let _ = worker_err_tx.send(err);
                }));
                entered_rx
                    .recv_timeout(HANG_GUARD)
                    .expect("worker job must enter before forced panic");
                // Keep `release_tx` alive across the forced unwind so `release_tx` drops
                // immediately before `worker` drops and `AheadWorker::drop` joins cleanly.
                // `resume_unwind` starts unwinding without running the panic hook, so no
                // backtrace is captured and symbolised first, which with RUST_BACKTRACE set
                // on a loaded Windows runner can take longer than the job's wait.
                if std::hint::black_box(true) {
                    std::panic::resume_unwind(Box::new(SENTINEL));
                }
                drop(release_tx);
            }));
            let _ = done_tx.send(outcome);
        });

        let outcome = done_rx
            .recv_timeout(HANG_GUARD)
            .expect("unwind + AheadWorker::drop join must complete without hanging");
        join.join().expect("helper unwind thread must exit cleanly");

        let panic_err = outcome.expect_err("forced panic must unwind cleanly");
        let payload = panic_err
            .downcast_ref::<&'static str>()
            .copied()
            .or_else(|| panic_err.downcast_ref::<String>().map(String::as_str));
        assert_eq!(
            payload,
            Some(SENTINEL),
            "catch_unwind must catch the exact forced panic sentinel rather than an earlier setup failure"
        );

        let recv_err = worker_err_rx
            .recv_timeout(HANG_GUARD)
            .expect("worker job must observe release_rx result on unwind");
        assert_eq!(
            recv_err,
            mpsc::RecvTimeoutError::Disconnected,
            "blocked worker job must wake with Disconnected rather than timing out"
        );
    }

    #[test]
    fn worker_runtime_shutdown_is_scoped_to_registered_owner() {
        use std::sync::mpsc;

        let runtime = WorkerRuntime::new();
        let owner = runtime.claim_owner().expect("first host claims ownership");
        assert!(
            runtime.claim_owner().is_none(),
            "second owner claim on active runtime must be refused"
        );

        let (tx1, rx1) = mpsc::channel();
        assert!(runtime.ask_keyed("larp-upload-ahead-owner-test", 1, move || {
            let _ = tx1.send(());
        }));
        rx1.recv_timeout(Duration::from_secs(5))
            .expect("initial job runs on worker");
        assert!(runtime.is_worker_running());

        // Foreign owner token cannot shut down the runtime or disable work.
        let teardown_calls = AtomicUsize::new(0);
        let foreign = WorkerOwner {
            id: owner.id.wrapping_add(1),
        };
        assert!(
            !runtime.shutdown_for(foreign, || {
                teardown_calls.fetch_add(1, Ordering::Relaxed);
            }),
            "foreign owner must not shut down active runtime"
        );
        assert!(!runtime.is_shutdown());
        assert!(runtime.is_worker_running());
        assert_eq!(teardown_calls.load(Ordering::Relaxed), 0);

        let (tx2, rx2) = mpsc::channel();
        assert!(runtime.ask_keyed("larp-upload-ahead-owner-test", 2, move || {
            let _ = tx2.send(());
        }));
        rx2.recv_timeout(Duration::from_secs(5))
            .expect("worker still runs jobs after rejected foreign shutdown");

        // Registered owner shuts down and joins the worker and runs teardown once.
        assert!(runtime.shutdown_for(owner, || {
            teardown_calls.fetch_add(1, Ordering::Relaxed);
        }));
        assert!(runtime.is_shutdown());
        assert!(!runtime.is_worker_running());
        assert_eq!(teardown_calls.load(Ordering::Relaxed), 1);
        assert!(
            !runtime.ask_keyed("larp-upload-ahead-owner-test", 3, || {}),
            "jobs after real owner shutdown must be refused"
        );
    }
}
