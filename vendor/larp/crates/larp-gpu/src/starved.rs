//! Threads of ours below normal get their turn on a full processor.
//!
//! Windows runs a thread below normal only where no thread of normal
//! priority wants the processor. While every processor is busy it gets no
//! time at all; after about four seconds Windows lets it run once. Whoever
//! waits for a lock it holds (the heap's, the driver's, one of ours) stands
//! as long.
//!
//! So one thread ([`look`]) looks every [`TICK`] at the threads that put
//! themselves below normal and said so ([`ours`], [`maker`]). One that has a
//! job and has not run for [`STILL`] looks in a row, with no processor free
//! in any of them, is a candidate for normal priority.
//!
//! What keeps a raise from costing the threads it is not for:
//! - never above normal;
//! - never while a processor idles: a thread that could have run there and
//!   did not is not waiting for a turn ([`Idle::full`]);
//! - never a thread without a job: it sleeps;
//! - new candidates take one place per four usable processors, rounded
//!   down with at least one place ([`most_raised`]), longest wait first.
//!
//! A raised thread frees its place after [`PLACE`] looks (20) without a turn
//! so a blocked thread cannot keep others waiting. For threads of [`ours`],
//! the looker restores priority as soon as it sees them run or after
//! [`GIVEN_UP`] looks (100). After a timeout they must run before another
//! raise. With successful restores, up to five blocked threads per place can
//! therefore be at normal priority and wake together (100 / 20).
//!
//! This limits new candidates only. Failed restores are retried and compile
//! workers set themselves back. Either can outlast 100 looks, so in the
//! worst case every listed thread can be raised at once.
//!
//! Whether a thread ran is read from its cycle count, which moves only
//! while it runs. No thread is stopped and none but those on the list is
//! looked at.
//!
//! Every priority call on a listed thread has one order. A thread of
//! [`ours`] sets its priority once, before it enters the list; from then on
//! only the looker does. A compile worker sets its own around each pipeline
//! and is raised by threads that wait for it, all under its lock
//! (`pipeline::make`): the looker raises it the same way, only if that lock
//! is free at the look, and never sets it back.
//!
//! Not seen: a thread bound to processors that are full while others idle.
//! It stays as Windows leaves it.
//!
//! No looker where it has nothing to do ([`wanted`]): under Wine (its
//! scheduler passes no thread over for seconds), with more than
//! [`MOST_PROCESSORS`] processors, with the switch off, and before the
//! first thread enters the list.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Opt in until measurements on a busy CPU justify overlapping raises. Safe Mode sets `0`.
const SWITCH: &str = "LARP_LOW_PRIORITY_TURN";

/// Between two looks, in milliseconds.
const TICK_MS: u32 = 10;
/// Between two looks.
const TICK: Duration = Duration::from_millis(TICK_MS as u64);
/// Looks in a row without a turn, the processors full in each, before a
/// thread is raised.
const STILL: u32 = 10;
/// Looks a raised thread may stand without running before it is given up.
const GIVEN_UP: u32 = 100;
/// Consecutive looks without a turn before a raised thread frees its place.
const PLACE: u32 = 20;
/// A processor that idled this part of the time between two looks was free.
const FREE_PART: u64 = 5;
/// Usable processors per place for new candidates.
const PER_RAISED: usize = 4;
/// With more processors than this there is no looker: the title's and the
/// layer's busy threads do not fill them.
const MOST_PROCESSORS: usize = 16;
/// Between two lines in the log.
const SAID_EVERY: Duration = Duration::from_secs(60);
/// `THREAD_PRIORITY_NORMAL`.
const NORMAL: i32 = 0;
/// `THREAD_PRIORITY_BELOW_NORMAL`.
pub(crate) const BELOW_NORMAL: i32 = -1;
/// `THREAD_PRIORITY_IDLE`.
pub(crate) const IDLE: i32 = -15;

/// Who sets a listed thread's priority.
#[derive(Clone, Copy)]
enum Way {
    /// The looker alone, raising and setting back. `busy` says whether the
    /// thread has a job; none: it is taken to have one.
    Here { busy: Option<&'static AtomicBool> },
    /// A compile worker (its slot): raised as a thread that waits for its
    /// pipeline raises it, set back by the worker itself.
    Maker(usize),
}

/// A raise in force.
#[derive(Clone, Copy)]
struct Raised {
    /// Consecutive looks without a turn since the raise or the last turn.
    ticks: u32,
    /// Looks it stood without a turn before.
    waited: u32,
    /// Counted as helped or as for nothing.
    counted: bool,
}

/// A thread on the list.
struct Low {
    id: u32,
    handle: usize,
    name: &'static str,
    way: Way,
    /// The priority it has when not raised.
    asked: i32,
    /// Its cycle count at the last look that read it.
    cycles: Option<u64>,
    /// Looks in a row it had a job, did not run, and no processor was free.
    still: u32,
    raised: Option<Raised>,
    /// Raised for nothing: not again before it has run.
    asleep: bool,
}

/// Since the last line in the log.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Counts {
    raised: u32,
    /// Of them, ran by the next look.
    at_once: u32,
    /// Of them, had not run [`GIVEN_UP`] looks later.
    for_nothing: u32,
    /// The most looks without a turn before a raise that helped at once.
    longest: u32,
}

/// What a look reads and does (the system's calls; a script in the tests).
trait Threads {
    fn cycles(&mut self, low: &Low) -> Option<u64>;
    fn busy(&mut self, low: &Low) -> bool;
    fn priority(&mut self, low: &Low) -> i32;
    fn set(&mut self, low: &Low, priority: i32) -> bool;
    /// Raises compile worker `slot` its own way: whether it did; none if
    /// another priority call on it is under way.
    fn raise_maker(&mut self, slot: usize) -> Option<bool>;
    /// Whether compile worker `slot` stands raised, by whoever.
    fn maker_raised(&mut self, slot: usize) -> bool;
}

/// How many places new candidates share with `processors` usable processors.
fn most_raised(processors: usize) -> usize {
    (processors / PER_RAISED).max(1)
}

/// One look at `all`: `full` if no processor was free since the last one,
/// with `most` places for new candidates.
fn tick(all: &mut [Low], full: bool, most: usize, threads: &mut impl Threads, counts: &mut Counts) {
    // Nothing waits for a turn while a processor is free, and with no raise
    // in force no thread has to be read.
    if !full && all.iter().all(|low| low.raised.is_none()) {
        all.iter_mut().for_each(|low| low.still = 0);
        return;
    }
    for low in all.iter_mut() {
        let now = threads.cycles(low);
        let before = low.cycles;
        // After a timeout keep the last readable sample until we can tell
        // whether it ran, even while retrying a refused restore.
        if now.is_some() || (!low.asleep && low.raised.is_none()) {
            low.cycles = now;
        }
        let moved = matches!((before, now), (Some(a), Some(b)) if a != b);
        if moved {
            low.asleep = false;
        }
        let marked = matches!(low.way, Way::Maker(slot) if threads.maker_raised(slot));
        let Some(mut raised) = low.raised else {
            let waits = before.is_some() && now.is_some() && !moved && full && !low.asleep && !marked && threads.busy(low);
            low.still = if waits { low.still.saturating_add(1) } else { 0 };
            continue;
        };
        if moved {
            if raised.ticks == 0 && !raised.counted {
                counts.at_once += 1;
                counts.longest = counts.longest.max(raised.waited);
            }
            raised.counted = true;
            raised.ticks = 0;
        } else {
            raised.ticks = raised.ticks.saturating_add(1);
            if raised.ticks >= GIVEN_UP && !raised.counted {
                counts.for_nothing += 1;
                raised.counted = true;
                low.asleep = matches!(low.way, Way::Here { .. });
            }
        }
        let over = match low.way {
            Way::Here { .. } => raised.counted || now.is_none(),
            // Its worker set it back, or stands marked until it does.
            Way::Maker(_) => !marked,
        };
        if !over {
            low.raised = Some(raised);
            continue;
        }
        if matches!(low.way, Way::Here { .. }) && !threads.set(low, low.asked) {
            // A failed restore still belongs to us, even if the job
            // finished and this thread never moves again.
            raised.counted = true;
            low.raised = Some(raised);
            continue;
        }
        low.raised = None;
        low.still = 0;
    }
    // A compiler can run once and then block on the next candidate.
    let mut in_force = all.iter().filter(|low| low.raised.is_some_and(|raised| raised.ticks < PLACE)).count();
    let mut waiting: Vec<usize> = (0..all.len()).filter(|&i| all[i].raised.is_none() && all[i].still >= STILL).collect();
    waiting.sort_by_key(|&i| std::cmp::Reverse(all[i].still));
    for i in waiting {
        if in_force >= most {
            break;
        }
        let low = &mut all[i];
        let did = match low.way {
            // The writer or trimmer can finish while other candidates are sampled.
            Way::Here { .. } => Some(threads.busy(low) && threads.set(low, NORMAL)),
            // During a menu hold, or after a refused lowering, a busy
            // compiler may already be normal without a waiter's mark.
            Way::Maker(_) if threads.priority(low) >= NORMAL => Some(false),
            Way::Maker(slot) => threads.raise_maker(slot),
        };
        match did {
            Some(true) => {
                low.raised = Some(Raised { ticks: 0, waited: low.still, counted: false });
                counts.raised += 1;
                in_force += 1;
            }
            // Done with its pipeline, or raised by a thread that waits.
            Some(false) => low.still = 0,
            // Its lock is taken: at the next look.
            None => {}
        }
    }
}

/// The processors' idle cycle counts at the last look.
#[derive(Default)]
struct Idle {
    last: Vec<u64>,
}

impl Idle {
    /// Whether none of the processors in `usable` (a bit each) was free
    /// since the last look: `idle` is each processor's idle cycle count now,
    /// `cycles` how many went by on the same clock. False at the first look
    /// and where nothing can be told.
    fn full(&mut self, idle: &[u64], cycles: u64, usable: usize) -> bool {
        // The affinity mask is sampled at startup. A shorter idle sample
        // cannot rule out a free processor in the missing part of the mask.
        let required = (usize::BITS - usable.leading_zeros()) as usize;
        let full = self.last.len() == idle.len()
            && cycles != 0
            && required != 0
            && required <= idle.len()
            && (0..required).filter(|&p| usable & (1 << p) != 0)
                .all(|p| idle[p].wrapping_sub(self.last[p]).saturating_mul(FREE_PART) < cycles);
        self.last.clear();
        self.last.extend_from_slice(idle);
        full
    }
}

/// Whether there is a looker: `asked` by the switch, not under `wine`, and
/// `processors` few enough to be full.
fn wanted(asked: Option<bool>, wine: bool, processors: usize) -> bool {
    asked == Some(true) && !wine && (1..=MOST_PROCESSORS).contains(&processors)
}

/// A raise and its outcome can fall in different reporting intervals.
fn line(counts: Counts) -> Option<String> {
    (counts.raised != 0 || counts.at_once != 0 || counts.for_nothing != 0).then(|| {
        format!(
            "threads below normal: last minute, {} raises, {} seen running by the next check, \
             {} without a turn after {GIVEN_UP} checks, longest wait among those seen running by the next check {} checks ({SWITCH})",
            counts.raised, counts.at_once, counts.for_nothing, counts.longest,
        )
    })
}

static LOW: Mutex<Vec<Low>> = Mutex::new(Vec::new());
/// The list got a thread, or the run ends.
static CHANGED: Condvar = Condvar::new();
static STOP: AtomicBool = AtomicBool::new(false);

fn low() -> MutexGuard<'static, Vec<Low>> {
    LOW.lock().unwrap_or_else(|e| e.into_inner())
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        // The crate's tests set and read priorities of their own threads.
        if cfg!(test) {
            return false;
        }
        let asked = larp_core::switch::asked(SWITCH);
        let processors = sys::usable().count_ones() as usize;
        let on = wanted(asked, larp_core::wine::on_wine(), processors);
        tracing::debug!(on, ?asked, processors, "threads below normal: looked after or left to the system ({SWITCH})");
        on
    })
}

/// A job of a thread on the list, from [`job`] until it is dropped.
pub(crate) struct Job<'a>(&'a AtomicBool);

/// The calling thread has a job from here until the value is dropped:
/// `busy` is the mark it gave [`ours`].
pub(crate) fn job(busy: &AtomicBool) -> Job<'_> {
    busy.store(true, Relaxed);
    Job(busy)
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        self.0.store(false, Relaxed);
    }
}

/// The calling thread has put itself below normal, at `asked`, and sets its
/// priority nowhere else: it is looked after from here on. `busy` is true
/// while it has a job ([`job`]).
pub(crate) fn ours(name: &'static str, asked: i32, busy: &'static AtomicBool) {
    note(name, asked, Way::Here { busy: Some(busy) });
}

/// The calling thread is compile worker `slot` (`pipeline::make`).
pub(crate) fn maker(slot: usize) {
    note("larp-pipelines", BELOW_NORMAL, Way::Maker(slot));
}

fn note(name: &'static str, asked: i32, way: Way) {
    if !on() {
        return;
    }
    let Some((id, handle)) = sys::this_thread() else {
        tracing::debug!(name, "threads below normal: no handle to look after one by, it is left to the system");
        return;
    };
    // The initial lowering may have failed. Never restore a priority this
    // thread did not actually have.
    let mut all = low();
    if STOP.load(Relaxed) || (matches!(way, Way::Here { .. }) && sys::priority(handle) != asked) {
        sys::close(handle);
        return;
    }
    let cycles = sys::cycles(handle);
    all.push(Low { id, handle, name, way, asked, cycles, still: 0, raised: None, asleep: false });
    drop(all);
    start();
    CHANGED.notify_all();
}

fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        match std::thread::Builder::new().name("larp-low-turn".into()).stack_size(128 << 10).spawn(look) {
            Ok(_) => tracing::info!(
                "threads below normal: after {STILL} checks without a turn on a full processor, a busy thread can run \
                 at normal priority ({TICK_MS} ms between checks, {SWITCH})"
            ),
            Err(e) => {
                stop();
                tracing::warn!(error = %e, "threads below normal: the thread that looks after them did not start, they are left to the system");
            }
        }
    });
}

/// Return the priorities and close the duplicates before the run ends.
/// The looker sees the empty list and stops on its next wake.
pub fn stop() {
    let threads = {
        let mut all = low();
        STOP.store(true, Relaxed);
        std::mem::take(&mut *all)
    };
    CHANGED.notify_all();
    for low in threads {
        if low.raised.is_some() && matches!(low.way, Way::Here { .. }) {
            System.set(&low, low.asked);
        }
        sys::close(low.handle);
    }
}

/// The system's calls for [`tick`].
struct System;

impl Threads for System {
    fn cycles(&mut self, low: &Low) -> Option<u64> {
        sys::cycles(low.handle)
    }

    fn busy(&mut self, low: &Low) -> bool {
        match low.way {
            Way::Here { busy } => busy.is_none_or(|busy| busy.load(Relaxed)),
            Way::Maker(slot) => crate::pipeline::starved_busy(slot),
        }
    }

    fn priority(&mut self, low: &Low) -> i32 {
        sys::priority(low.handle)
    }

    fn set(&mut self, low: &Low, priority: i32) -> bool {
        let set = sys::set(low.handle, priority);
        if !set && !low.raised.is_some_and(|r| r.counted) {
            tracing::debug!(name = low.name, thread = low.id, priority, "threads below normal: a priority was not set");
        }
        set
    }

    fn raise_maker(&mut self, slot: usize) -> Option<bool> {
        crate::pipeline::starved_raise(slot)
    }

    fn maker_raised(&mut self, slot: usize) -> bool {
        crate::pipeline::starved_raised(slot)
    }
}

/// The looker's thread.
fn look() {
    sys::above_the_rest();
    let usable = sys::usable();
    let most = most_raised(usable.count_ones() as usize);
    let mut idle = Idle::default();
    let mut idle_now = [0u64; usize::BITS as usize];
    let mut counts = Counts::default();
    let (mut ticks, mut clock, mut said) = (0u32, sys::clock(), Instant::now());
    loop {
        std::thread::sleep(TICK);
        let mut all = low();
        if all.is_empty() && !STOP.load(Relaxed) {
            // No looks while there is nobody to look after.
            all = CHANGED.wait_while(all, |all| all.is_empty() && !STOP.load(Relaxed)).unwrap_or_else(|e| e.into_inner());
            idle = Idle::default();
        }
        if STOP.load(Relaxed) {
            return;
        }
        ticks = ticks.wrapping_add(1);
        if ticks.is_multiple_of(100) {
            all.retain(|low| {
                let ended = sys::ended(low.handle);
                if ended {
                    sys::close(low.handle);
                }
                !ended
            });
        }
        let now = sys::clock();
        let full = sys::idle(&mut idle_now).is_some_and(|n| idle.full(&idle_now[..n], now.wrapping_sub(clock), usable));
        clock = now;
        tick(&mut all, full, most, &mut System, &mut counts);
        drop(all);
        if said.elapsed() >= SAID_EVERY {
            said = Instant::now();
            if let Some(text) = line(std::mem::take(&mut counts)) {
                tracing::info!("{text}");
            }
        }
    }
}

mod sys {
    use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, GetCurrentThreadId, GetExitCodeThread, GetProcessAffinityMask, SetThreadPriority,
        THREAD_PRIORITY_TIME_CRITICAL, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_LIMITED_INFORMATION,
    };

    // Two calls of kernel32 that the bindings' features in use do not have.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
        fn QueryIdleProcessorCycleTime(bytes: *mut u32, cycles: *mut u64) -> i32;
    }

    /// `STILL_ACTIVE`: the exit code of a thread that has not ended.
    const STILL_ACTIVE: u32 = 259;

    /// The calling thread's id and a handle of our own to it, with the
    /// rights to read its cycle count and set its priority.
    pub(super) fn this_thread() -> Option<(u32, usize)> {
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: duplicates this thread's pseudo handle into a real one,
        // for this process, with no options; `handle` is a local.
        let made = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                GetCurrentThread(),
                GetCurrentProcess(),
                &mut handle,
                THREAD_QUERY_LIMITED_INFORMATION | THREAD_SET_LIMITED_INFORMATION,
                0,
                0,
            )
        } != 0;
        // SAFETY: a plain query of the calling thread.
        made.then(|| (unsafe { GetCurrentThreadId() }, handle as usize))
    }

    /// The actual priority before registration, or the system's failure sentinel.
    pub(super) fn priority(handle: usize) -> i32 {
        // SAFETY: our own duplicate with query rights.
        unsafe { windows_sys::Win32::System::Threading::GetThreadPriority(handle as HANDLE) }
    }

    /// No sample on failure: a missing count is not a stalled thread.
    pub(super) fn cycles(handle: usize) -> Option<u64> {
        let mut cycles = 0;
        // SAFETY: a thread handle of ours with the right to query, and a
        // local to write to.
        (unsafe { QueryThreadCycleTime(handle as HANDLE, &mut cycles) } != 0).then_some(cycles)
    }

    /// Whether the priority was set.
    pub(super) fn set(handle: usize, priority: i32) -> bool {
        // SAFETY: a thread handle of ours with the right to set its priority.
        unsafe { SetThreadPriority(handle as HANDLE, priority) != 0 }
    }

    pub(super) fn ended(handle: usize) -> bool {
        let mut code = 0;
        // SAFETY: a thread handle of ours with the right to query, and a
        // local to write to.
        unsafe { GetExitCodeThread(handle as HANDLE, &mut code) != 0 && code != STILL_ACTIVE }
    }

    pub(super) fn close(handle: usize) {
        // SAFETY: a handle `this_thread` made, closed once, with its entry.
        unsafe { CloseHandle(handle as HANDLE) };
    }

    /// The processors this process may run on, a bit each; 0 if not told.
    pub(super) fn usable() -> usize {
        let (mut process, mut system) = (0usize, 0usize);
        // SAFETY: the calling process's pseudo handle, and two locals.
        let told = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system) } != 0;
        if told { process } else { 0 }
    }

    /// Each processor's idle cycle count into `to`: how many were written.
    pub(super) fn idle(to: &mut [u64]) -> Option<usize> {
        let mut bytes = u32::try_from(std::mem::size_of_val(to)).ok()?;
        // SAFETY: `to` is writable for `bytes` bytes; the call writes whole
        // counts and sets `bytes` to what it wrote.
        let read = unsafe { QueryIdleProcessorCycleTime(&mut bytes, to.as_mut_ptr()) } != 0;
        read.then_some(bytes as usize / size_of::<u64>()).filter(|n| *n <= to.len())
    }

    /// The clock the cycle counts are taken from.
    pub(super) fn clock() -> u64 {
        // SAFETY: reads the time stamp counter.
        #[allow(unused_unsafe)]
        unsafe {
            core::arch::x86_64::_rdtsc()
        }
    }

    /// The looker itself must get its turn on a full processor.
    pub(super) fn above_the_rest() {
        // SAFETY: the calling thread's pseudo handle.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A script for [`tick`]: every thread stands unless it is in `runs`
    /// for the look, and has a job unless it is in `idle`.
    #[derive(Default)]
    struct Script {
        runs: Vec<u32>,
        idle: Vec<u32>,
        finishes: Option<u32>,
        set: Vec<(u32, i32)>,
        refuse: bool,
        unreadable: bool,
        /// What [`Threads::raise_maker`] answers, in order; then "raised".
        maker_answers: Vec<Option<bool>>,
        maker_asked: u32,
        marked: bool,
        priority: Option<i32>,
    }

    impl Threads for Script {
        fn cycles(&mut self, low: &Low) -> Option<u64> {
            (!self.unreadable).then(|| low.cycles.unwrap_or(7) + u64::from(self.runs.contains(&low.id)))
        }

        fn busy(&mut self, low: &Low) -> bool {
            let busy = !self.idle.contains(&low.id);
            if self.finishes == Some(low.id) {
                self.idle.push(low.id);
                self.finishes = None;
            }
            busy
        }

        fn priority(&mut self, low: &Low) -> i32 {
            self.priority.unwrap_or(low.asked)
        }

        fn set(&mut self, low: &Low, priority: i32) -> bool {
            self.set.push((low.id, priority));
            !self.refuse
        }

        fn raise_maker(&mut self, _slot: usize) -> Option<bool> {
            self.maker_asked += 1;
            let answer = if self.maker_answers.is_empty() { Some(true) } else { self.maker_answers.remove(0) };
            self.marked |= answer == Some(true);
            answer
        }

        fn maker_raised(&mut self, _slot: usize) -> bool {
            self.marked
        }
    }

    fn thread(id: u32, way: Way) -> Low {
        Low { id, handle: 0, name: "test", way, asked: -1, cycles: Some(7), still: 0, raised: None, asleep: false }
    }

    fn here(id: u32) -> Low {
        thread(id, Way::Here { busy: None })
    }

    /// `looks` looks at `all` on a full processor.
    fn full_looks(all: &mut [Low], looks: u32, most: usize, script: &mut Script, counts: &mut Counts) {
        for _ in 0..looks {
            tick(all, true, most, script, counts);
        }
    }

    #[test]
    fn a_thread_with_a_job_and_no_turn_on_a_full_processor_is_raised_and_set_back_once_it_ran() {
        let (mut all, mut script, mut counts) = ([here(1)], Script::default(), Counts::default());
        full_looks(&mut all, STILL - 1, 1, &mut script, &mut counts);
        assert!(script.set.is_empty(), "not before {STILL} looks");
        full_looks(&mut all, 1, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(1, NORMAL)]);
        script.runs = vec![1];
        full_looks(&mut all, 1, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(1, NORMAL), (1, -1)], "back to what it asked for at the first look that finds it ran");
        assert_eq!(counts, Counts { raised: 1, at_once: 1, for_nothing: 0, longest: STILL });
        assert!(all[0].raised.is_none() && !all[0].asleep);
    }

    #[test]
    fn only_successful_priority_changes_count_and_a_failed_restore_is_retried() {
        let (mut all, mut script, mut counts) = ([here(1)], Script::default(), Counts::default());
        script.unreadable = true;
        full_looks(&mut all, 2 * STILL, 1, &mut script, &mut counts);
        assert!(script.set.is_empty());
        script.unreadable = false;
        script.refuse = true;
        full_looks(&mut all, STILL + 1, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(1, NORMAL)]);
        assert!(all[0].raised.is_none() && counts.raised == 0);
        script.refuse = false;
        full_looks(&mut all, STILL, 1, &mut script, &mut counts);
        assert_eq!(counts.raised, 1);
        script.runs.push(1);
        script.refuse = true;
        tick(&mut all, false, 1, &mut script, &mut counts);
        assert!(all[0].raised.is_some());
        script.runs.clear();
        script.refuse = false;
        tick(&mut all, false, 1, &mut script, &mut counts);
        assert!(all[0].raised.is_none());
        assert_eq!(script.set, [(1, NORMAL), (1, NORMAL), (1, -1), (1, -1)]);
    }

    #[test]
    fn no_raise_while_a_processor_is_free_without_a_job_or_for_a_thread_that_runs() {
        let (mut all, mut script, mut counts) = ([here(1)], Script::default(), Counts::default());
        full_looks(&mut all, STILL - 1, 1, &mut script, &mut counts);
        tick(&mut all, false, 1, &mut script, &mut counts);
        full_looks(&mut all, STILL - 1, 1, &mut script, &mut counts);
        assert!(script.set.is_empty(), "a look with a free processor begins the count anew");
        full_looks(&mut all, 1, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(1, NORMAL)]);

        let (mut all, mut script) = ([here(1)], Script { idle: vec![1], ..Script::default() });
        full_looks(&mut all, 3 * STILL, 1, &mut script, &mut counts);
        assert!(script.set.is_empty(), "a thread without a job sleeps");

        let (mut all, mut script) = ([here(1)], Script::default());
        for look in 0..3 * STILL {
            script.runs = if look % (STILL - 1) == 0 { vec![1] } else { Vec::new() };
            tick(&mut all, true, 1, &mut script, &mut counts);
        }
        assert!(script.set.is_empty(), "a thread that runs now and then gets its turns");
    }

    #[test]
    fn a_writer_that_finished_during_selection_leaves_its_turn_to_the_next() {
        let (mut all, mut script, mut counts) = ([here(1), here(2)], Script::default(), Counts::default());
        full_looks(&mut all, STILL - 1, 1, &mut script, &mut counts);
        script.finishes = Some(1);
        tick(&mut all, true, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(2, NORMAL)]);
        assert_eq!(all[0].still, 0);
        assert_eq!(counts.raised, 1);
    }

    #[test]
    fn one_place_for_every_four_processors_the_longest_without_a_turn_first() {
        assert_eq!([1, 3, 4, 7, 8, 16].map(most_raised), [1, 1, 1, 1, 2, 4]);
        let (mut all, mut script, mut counts) = ([here(1), here(2), here(3)], Script::default(), Counts::default());
        script.runs = vec![1, 3];
        full_looks(&mut all, 2, 1, &mut script, &mut counts);
        script.runs.clear();
        full_looks(&mut all, STILL - 2, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(2, NORMAL)], "the one that stood longest");
        full_looks(&mut all, STILL, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(2, NORMAL)], "no second raise while the first holds the place");
        script.runs = vec![2];
        full_looks(&mut all, 1, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(2, NORMAL), (2, -1), (1, NORMAL)], "the next takes the place at the same look");
        assert_eq!((counts.raised, counts.at_once), (2, 0), "it ran, but not by the look after its raise");

        let (mut all, mut script) = ([here(1), here(2), here(3)], Script::default());
        full_looks(&mut all, STILL, 2, &mut script, &mut counts);
        assert_eq!(script.set, [(1, NORMAL), (2, NORMAL)], "two with eight processors");
    }

    #[test]
    fn a_raise_for_nothing_is_given_up_and_not_made_again_before_the_thread_ran() {
        let (mut all, mut script, mut counts) = ([here(1), here(2)], Script { idle: vec![2], ..Script::default() }, Counts::default());
        full_looks(&mut all, STILL + GIVEN_UP - 1, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(1, NORMAL)]);
        full_looks(&mut all, 1, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(1, NORMAL), (1, -1)], "set back {GIVEN_UP} looks later");
        assert_eq!(counts, Counts { raised: 1, at_once: 0, for_nothing: 1, longest: 0 });
        full_looks(&mut all, STILL + 1, 1, &mut script, &mut counts);
        assert_eq!(script.set.len(), 2, "not raised again while it has not run");
        script.idle.clear();
        full_looks(&mut all, STILL, 1, &mut script, &mut counts);
        assert_eq!(script.set[2..], [(2, NORMAL)], "its place is free for another");
        script.runs = vec![1, 2];
        full_looks(&mut all, 1, 1, &mut script, &mut counts);
        script.runs.clear();
        full_looks(&mut all, STILL, 1, &mut script, &mut counts);
        assert_eq!(script.set[3..], [(2, -1), (1, NORMAL)], "raised again after it ran and stood once more");
    }

    #[test]
    fn a_turn_after_timeout_survives_a_refused_restore_or_a_missing_sample() {
        for refuse in [false, true] {
            let (mut all, mut script, mut counts) = ([here(1)], Script::default(), Counts::default());
            full_looks(&mut all, STILL + GIVEN_UP - 1, 1, &mut script, &mut counts);
            script.refuse = refuse;
            tick(&mut all, true, 1, &mut script, &mut counts);
            assert!(all[0].asleep);
            script.unreadable = !refuse;
            tick(&mut all, true, 1, &mut script, &mut counts);
            script.unreadable = false;
            script.runs.push(1);
            tick(&mut all, true, 1, &mut script, &mut counts);
            script.runs.clear();
            script.refuse = false;
            if refuse {
                tick(&mut all, true, 1, &mut script, &mut counts);
            }
            assert!(!all[0].asleep && all[0].raised.is_none());
            full_looks(&mut all, STILL - 1, 1, &mut script, &mut counts);
            assert_eq!(counts.raised, 1);
            tick(&mut all, true, 1, &mut script, &mut counts);
            assert_eq!((counts.raised, counts.for_nothing), (2, 1));
        }
    }

    #[test]
    fn a_raised_thread_that_does_not_run_keeps_its_place_for_twenty_looks_only() {
        let (mut all, mut script, mut counts) = ([here(1), here(2)], Script::default(), Counts::default());
        full_looks(&mut all, STILL + PLACE - 1, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(1, NORMAL)]);
        full_looks(&mut all, 1, 1, &mut script, &mut counts);
        assert_eq!(script.set, [(1, NORMAL), (2, NORMAL)], "the second is raised while the first still stands raised");
        assert!(all[0].raised.is_some());
    }

    #[test]
    fn an_unmarked_compiler_already_at_normal_leaves_the_place_free() {
        for priority in [NORMAL, i32::MAX] {
            let mut all = [thread(1, Way::Maker(5)), here(2)];
            let mut script = Script { priority: Some(priority), ..Script::default() };
            let mut counts = Counts::default();
            full_looks(&mut all, STILL, 1, &mut script, &mut counts);
            assert_eq!(script.maker_asked, 0);
            assert_eq!(script.set, [(2, NORMAL)]);
            assert_eq!(counts.raised, 1);
            script.priority = Some(BELOW_NORMAL);
            script.runs.push(2);
            full_looks(&mut all, STILL, 1, &mut script, &mut counts);
            assert_eq!(script.maker_asked, 1);
            assert_eq!(counts.raised, 2);
        }
    }

    #[test]
    fn a_compiler_that_runs_then_stalls_frees_its_place_without_a_second_outcome() {
        for delay in [0, PLACE - 1] {
            let mut all = [thread(1, Way::Maker(5)), here(2)];
            let (mut script, mut counts) = (Script::default(), Counts::default());
            full_looks(&mut all, STILL + delay, 1, &mut script, &mut counts);
            assert!(script.marked);
            script.runs.push(1);
            tick(&mut all, true, 1, &mut script, &mut counts);
            script.runs.clear();
            full_looks(&mut all, PLACE - 1, 1, &mut script, &mut counts);
            assert!(script.set.is_empty(), "the last turn starts a fresh wait");
            tick(&mut all, true, 1, &mut script, &mut counts);
            assert_eq!(script.set, [(2, NORMAL)]);

            script.runs.push(2);
            full_looks(&mut all, GIVEN_UP, 1, &mut script, &mut counts);
            assert!(all[0].raised.is_some() && script.marked);
            assert_eq!((counts.raised, counts.at_once, counts.for_nothing), (2, 1 + u32::from(delay == 0), 0));
            script.marked = false;
            tick(&mut all, true, 1, &mut script, &mut counts);
            assert!(all[0].raised.is_none());
            assert_eq!(script.set, [(2, NORMAL), (2, -1)], "only the compiler sets itself back");
        }
    }

    #[test]
    fn a_compile_worker_is_raised_its_own_way_when_its_lock_is_free_and_never_set_back_here() {
        let mut all = [thread(1, Way::Maker(5))];
        let mut script = Script { maker_answers: vec![None, None, Some(true)], ..Script::default() };
        let mut counts = Counts::default();
        full_looks(&mut all, STILL + 1, 1, &mut script, &mut counts);
        assert_eq!((script.maker_asked, counts.raised), (2, 0), "its lock was taken at two looks: nothing done");
        full_looks(&mut all, 1, 1, &mut script, &mut counts);
        assert_eq!((script.maker_asked, counts.raised), (3, 1));
        script.runs = vec![1];
        full_looks(&mut all, 2, 1, &mut script, &mut counts);
        assert!(all[0].raised.is_some(), "raised until its worker sets itself back");
        assert_eq!(counts.at_once, 1);
        script.marked = false;
        script.runs.clear();
        full_looks(&mut all, 1, 1, &mut script, &mut counts);
        assert!(all[0].raised.is_none());
        assert!(script.set.is_empty(), "no priority call of the looker's own on a compile worker");

        let mut all = [thread(1, Way::Maker(5))];
        let mut script = Script { marked: true, ..Script::default() };
        full_looks(&mut all, 3 * STILL, 1, &mut script, &mut counts);
        assert_eq!(script.maker_asked, 0, "one a waiting thread raised is left alone");

        let mut all = [thread(1, Way::Maker(5))];
        let mut script = Script { maker_answers: vec![Some(false)], ..Script::default() };
        full_looks(&mut all, STILL, 1, &mut script, &mut counts);
        assert_eq!((script.maker_asked, all[0].still), (1, 0), "done with its pipeline meanwhile: the count begins anew");
    }

    #[test]
    fn the_processors_are_full_only_if_none_of_ours_idled_a_fifth_of_the_time() {
        let mut idle = Idle::default();
        assert!(!idle.full(&[0, 0, 0, 0], 1000, 0b1111), "nothing to compare at the first look");
        assert!(idle.full(&[0, 0, 0, 0], 1000, 0b1111));
        assert!(idle.full(&[0, 199, 0, 0], 1000, 0b1111));
        assert!(!idle.full(&[0, 399, 0, 0], 1000, 0b1111), "one idled 200 of 1000");
        assert!(idle.full(&[0, 399, 0, 900], 1000, 0b0111), "a processor we may not run on does not count");
        assert!(!idle.full(&[0, 399, 0, 900], 0, 0b0111), "no time went by");
        assert!(!idle.full(&[0, 399, 0, 900], 1000, 0), "no processor told");
        assert!(!idle.full(&[0, 399, 0], 1000, 0b0111), "another number of processors: compared from the next look");
        assert!(idle.full(&[0, 399, 0], 1000, 0b0111));
        assert!(!idle.full(&[0, 399, 0], 1000, 0b1001), "no sample for the fourth processor");
        assert!(idle.full(&[0, 399, 0], 1000, 0b0101), "both allowed processors are covered");
    }

    #[test]
    fn the_monitor_needs_an_explicit_request_on_a_supported_pc() {
        for processors in [1, 4, MOST_PROCESSORS] {
            assert!(!wanted(None, false, processors), "unset");
            assert!(!wanted(Some(false), false, processors), "off");
            assert!(wanted(Some(true), false, processors), "on");
        }
    }

    #[test]
    fn no_looker_under_wine_with_many_processors_or_with_the_switch_off() {
        assert!(!wanted(Some(false), false, 4), "the switch");
        assert!(!wanted(Some(true), true, 4), "Wine");
        assert!(!wanted(Some(true), false, MOST_PROCESSORS + 1), "too many processors to be full");
        assert!(!wanted(Some(true), false, 0), "processors not told");
    }

    #[test]
    fn a_raise_before_the_minute_ends_still_reports_its_outcome_in_the_next() {
        for runs in [true, false] {
            let (mut all, mut script, mut counts) = ([here(1)], Script::default(), Counts::default());
            full_looks(&mut all, STILL, 1, &mut script, &mut counts);
            assert_eq!(std::mem::take(&mut counts).raised, 1);
            if runs {
                script.runs.push(1);
            }
            full_looks(&mut all, GIVEN_UP, 1, &mut script, &mut counts);
            assert_eq!(counts.raised, 0);
            assert_eq!((counts.at_once, counts.for_nothing), if runs { (1, 0) } else { (0, 1) });
            assert!(line(counts).is_some());
        }
    }

    #[test]
    fn the_line_counts_checks_and_skips_an_empty_interval() {
        assert_eq!(line(Counts::default()), None);
        assert_eq!(
            line(Counts { raised: 3, at_once: 2, for_nothing: 1, longest: 37 }).as_deref(),
            Some(
                "threads below normal: last minute, 3 raises, 2 seen running by the next check, \
                 1 without a turn after 100 checks, longest wait among those seen running by the next check 37 checks (LARP_LOW_PRIORITY_TURN)"
            )
        );
    }

    #[test]
    fn a_job_marks_its_thread_busy_until_it_is_dropped() {
        let busy = AtomicBool::new(false);
        let held = job(&busy);
        assert!(busy.load(Relaxed));
        drop(held);
        assert!(!busy.load(Relaxed));
    }

    /// With the real calls, on a thread of the test's own: its priority is
    /// set and set back through the handle, and it is seen to have ended.
    #[test]
    fn the_handle_of_a_listed_thread_sets_its_priority_and_tells_its_end() {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};
        if larp_core::wine::on_wine() {
            return;
        }
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (tell, told) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            tell.send(sys::this_thread()).unwrap();
            let _ = wait.recv();
            // SAFETY: the calling thread's pseudo handle.
            unsafe { GetThreadPriority(GetCurrentThread()) }
        });
        let (_, handle) = told.recv().unwrap().expect("a handle to the thread");
        assert!(sys::set(handle, BELOW_NORMAL));
        assert!(!sys::ended(handle));
        drop(go);
        assert_eq!(thread.join().unwrap(), BELOW_NORMAL, "the thread has the priority set through the handle");
        assert!(sys::ended(handle));
        sys::close(handle);
        assert!(sys::usable() != 0, "the processors of this process are told");
        let mut counts = [0u64; usize::BITS as usize];
        assert!(sys::idle(&mut counts).is_some_and(|n| n >= 1), "the processors' idle cycles are read");
    }
}
