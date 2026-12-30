//! The calls into the driver's compiler that are running now, and what
//! happens to one the driver is never done with.
//!
//! A pipeline is made by a call into the driver's compiler that does not
//! return until the driver is done with it. A call that never returns leaves
//! nothing in the log: the title sits at its menu, the pipeline counts stay
//! where they are, and the only sign is memory that keeps growing. So every
//! such call is entered here ([`entered`]) and one thread looks at them all
//! every few seconds ([`InDriver::sample`]):
//!
//! - A call that has lasted [`NAME_AFTER`] is named in the log, once.
//! - With `LARP_STUCK_COMPILE=1`, a worker call that is never done
//!   ([`never_done`]) is given up: `super::make` puts its pipeline on the list of those left out and
//!   goes on without it.
//!   Time counts against a call only where its thread could have worked
//!   ([`Seen::in_driver`]): with every processor busy, a worker below the
//!   title's threads gets a hundredth of the time, and its compile is slow,
//!   not stuck. And where several calls stand at once, one of them may hold
//!   what the others wait for: only the oldest call in the driver goes on
//!   the list for later runs ([`Found::NeverDone`]).
//! - Memory is known of the process as a whole only: what comes to it while a
//!   call runs may be another worker's or the title's, so it never puts a
//!   pipeline on that list. Much of it over a long call is named in the log
//!   ([`grows`]). The run ends for it ([`fills`]) only beside a call that was
//!   given up, whose thread has itself worked for [`NEVER_DONE`] (which is
//!   what lists its pipeline) and works on, with the PC nearly full: what the
//!   driver took comes back only with the process.
//!
//! A thread inside the driver cannot be ended, and nothing says what the
//! driver holds there. A worker that is given up is therefore written off
//! where it stands: whoever is told ([`on_found`]) accounts for all it held,
//! and if the driver does return, the thread learns as it leaves
//! ([`InDriver::leave`]) that it was given up and goes no further. Giving up
//! and leaving take the same lock, so a call either is back in time and its
//! pipeline made, or is given up and not heard of again; never both.
//!
//! Only a pipeline worker's calls are judged ([`as_worker`]): somebody can
//! account for what a worker held, and the title does not wait for the
//! thread itself. A call of any other thread is named and nothing more.
//!
//! The rule for what is named as growing ([`grows`], [`MUCH`], [`ENDLESS`])
//! is the one Darner's native renderer has in play (TrustNo1,
//! git.gtahub.st/TrustNo1/Darner, GPL-3.0-or-later), with twice its time
//! ([`GROWS_AFTER`]).

use std::cell::Cell;
use std::sync::{Mutex, MutexGuard, Once, OnceLock};
use std::time::{Duration, Instant};

/// Between two looks at the calls.
const LOOK: Duration = Duration::from_secs(5);

/// How long one call may last before it is named. The first compile of a
/// large shader takes seconds; a call that has not returned after this many
/// is the one a run stops at.
const NAME_AFTER: Duration = Duration::from_secs(20);

/// How much processor time one call may use, or how long it may stand
/// without using any, before the driver counts as never done with it. Five
/// times the longest a pipeline takes on an old processor (up to a minute).
pub(super) const NEVER_DONE: Duration = Duration::from_secs(300);

/// A call's thread that had less than one part in this many of the time
/// since the call began stands: it waits inside the driver for something
/// that does not come.
const STANDS_BELOW: u32 = 20;

/// How long a call may last at the most with a processor free for it,
/// whatever its thread did with it.
pub(super) const AT_MOST: Duration = Duration::from_secs(900);

/// From when the memory that came over a call is worth naming: twice the
/// longest a pipeline takes on an old processor.
pub(super) const GROWS_AFTER: Duration = Duration::from_secs(120);

/// So much come to this process over one call is named on a PC that is
/// nearly full.
pub(super) const MUCH: u64 = 4 << 30;

/// So much come over one call is named however much memory the PC has.
pub(super) const ENDLESS: u64 = 16 << 30;

/// So much come since a call began that was given up, with its thread still
/// at work, ends the run on a PC that is nearly full: twice [`MUCH`], since
/// the title's own memory came in that time too.
const MUCH_LATER: u64 = 8 << 30;

/// With less than this left to promise (memory and page files), Windows soon
/// refuses memory to everybody.
const PROMISE: u64 = 2 << 30;

/// A given-up call's thread that used this much of the processor between two
/// looks is still at work in the driver.
const WORKING: Duration = Duration::from_secs(1);

/// What the looks have read of one call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Seen {
    /// How long the call has been in the driver with its thread able to work.
    ///
    /// A full interval counts only if the processors this worker may run on
    /// were idle for at least half the interval in total. A worker pinned to
    /// a busy processor cannot use idle time elsewhere. Without comparable
    /// readings only its own work counts, and it cannot be judged standing.
    /// A long gap between looks (for instance, sleep) counts as two at most.
    pub(super) in_driver: Duration,
    /// The processor time its thread has used since the first look at the
    /// call; `None` where the system does not say.
    pub(super) worked: Option<Duration>,
    /// What has come to the process's own memory since the first look at the
    /// call, in bytes: the whole process's, so also what other workers and
    /// the title took meanwhile.
    pub(super) came: u64,
}

/// The memory of the PC and of this process, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pc {
    /// What this process alone has committed.
    pub(super) own: u64,
    /// The PC's memory, all of it.
    pub(super) all: u64,
    /// What of it is free.
    pub(super) free: u64,
    /// What Windows can still promise (memory and page files).
    pub(super) promise: u64,
}

impl Pc {
    /// Little of the PC's memory is free, or Windows has little left to promise.
    fn nearly_full(&self) -> bool {
        self.free < self.all / 8 || self.promise < PROMISE
    }
}

/// How the driver is never done with a call ([`never_done`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    /// Its thread worked for [`NEVER_DONE`]: a compiler that finds no end.
    Worked,
    /// Its thread stood, or the call reached [`AT_MOST`]: it waits in the
    /// driver for something, which another call may hold.
    Stood,
}

/// Whether the driver is never done with the call `seen` describes, and how.
///
/// What counts is the processor time the call's own thread used, and the
/// time in which it could have used one ([`Seen::in_driver`]), so a slow
/// processor or one busy with other things loses no pipeline: a call is never
/// done once its thread has worked for [`NEVER_DONE`], or has stood for that
/// long with a processor free ([`STANDS_BELOW`]), and at [`AT_MOST`]. Where
/// the system does not say what the thread used, that time decides alone.
pub(super) fn never_done(seen: &Seen) -> Option<Why> {
    match seen.worked {
        Some(worked) if worked >= NEVER_DONE => Some(Why::Worked),
        Some(worked) if seen.in_driver >= NEVER_DONE && worked < seen.in_driver / STANDS_BELOW => Some(Why::Stood),
        Some(_) if seen.in_driver >= AT_MOST => Some(Why::Stood),
        None if seen.in_driver >= NEVER_DONE => Some(Why::Stood),
        _ => None,
    }
}

/// Whether so much memory came to the process over the long call `seen`
/// describes that the log should say so. Nothing more follows from it: a call
/// that only waits sees the same growth as the one that takes the memory, and
/// so does one beside a title that loads.
pub(super) fn grows(seen: &Seen, pc: &Pc) -> bool {
    seen.in_driver >= GROWS_AFTER && (seen.came >= ENDLESS || (seen.came >= MUCH && pc.nearly_full()))
}

/// Whether the run has to end beside the given-up call `seen` describes,
/// before the PC runs out of memory. `working`: its thread has used the
/// processor since the last look.
///
/// Whose the memory is, nothing says. So the call has to be a compiler that
/// finds no end by its own thread's work ([`NEVER_DONE`], never by standing),
/// still at it, and the PC nearly full with [`MUCH_LATER`] come since the call
/// began. Its pipeline is on the list for that work, so the next start does
/// not come here again; ended any earlier, every start would.
pub(super) fn fills(seen: &Seen, pc: &Pc, working: bool) -> bool {
    working
        && seen.worked.is_some_and(|worked| worked >= NEVER_DONE)
        && seen.came >= MUCH_LATER
        && pc.nearly_full()
}

/// What a look found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Found {
    /// A call has lasted [`NAME_AFTER`]: said once for each call.
    Long { what: String, waited: Duration },
    /// The driver is never done with the call of pipeline worker `worker`
    /// ([`never_done`]). The call is given up from this look on.
    ///
    /// `listed`: its pipeline is to be left out in later runs too. One that
    /// worked without end always is. One that stood is only if it is the
    /// oldest call still in the driver: whatever came before it and is
    /// still there (a call given up earlier, a worker the compiler crashed
    /// under, another thread's compile) may hold what it waits for, and a
    /// driver that locked up as a whole would put a healthy shader on the
    /// list with every worker it stopped.
    NeverDone { worker: usize, what: String, seen: Seen, why: Why, listed: bool },
    /// Much memory came to the process while a worker's call ran
    /// ([`grows`]): said once for each call, and the call goes on.
    Grows { what: String, seen: Seen, pc: Pc },
    /// The run has to end beside the call of pipeline worker `worker`, given
    /// up at an earlier look ([`fills`]).
    Fills { worker: usize, what: String, seen: Seen, pc: Pc },
}

/// How a call ended for its thread ([`InDriver::leave`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Left {
    /// The driver returned in time: the thread goes on with the result.
    Done,
    /// The call was given up before the driver returned: everything the
    /// thread held is accounted for, and it must go no further.
    GivenUp,
}

/// What a look read at its first sight of a call.
#[derive(Clone, Copy)]
struct First {
    /// The thread's processor time so far.
    worked: Option<Duration>,
    /// The process's own memory.
    own: Option<u64>,
}

/// The worker's own time and the idle time on its allowed processors.
/// Only readings for the same processor mask can be compared.
#[derive(Clone, Copy, Default)]
struct Reading {
    worked: Option<Duration>,
    idle: Option<(usize, Duration)>,
}

/// One call into the driver's compiler.
struct Call {
    /// Unique per call, so the same shader set compiled twice is two calls
    /// rather than one that has already been named.
    id: u64,
    /// What the log names: the shader set.
    what: String,
    since: Instant,
    /// `true` once this call has been named, so the next look names the one
    /// behind it instead of this one again.
    named: bool,
    /// `true` once the log has said that memory came over it ([`grows`]).
    grew: bool,
    /// The pipeline worker (its slot) whose call it is ([`as_worker`]);
    /// `None` for any other thread.
    worker: Option<usize>,
    /// The system's number for the thread, to ask for its processor time.
    thread: u32,
    first: Option<First>,
    /// The worker's clocks at the last look.
    last: Reading,
    /// The last look at the call (when it began, before the first), and how
    /// long the looks have seen it in the driver ([`Seen::in_driver`]).
    looked: Instant,
    watched: Duration,
    given_up: bool,
}

struct Calls {
    /// The next call's number: they are numbered as they come, so the
    /// smaller number is the older call.
    next: u64,
    held: Vec<Call>,
}

/// The calls into the driver's compiler that have not returned.
///
/// Naming is per call, not per shader set: the call is removed when the
/// driver returns ([`InDriver::leave`]), so a set that stalls again later is
/// a new call and is named again. With two calls stuck at once a look names
/// the oldest unnamed one, so the second one is named at the next look
/// rather than never.
pub(super) struct InDriver(Mutex<Calls>);

impl InDriver {
    pub(super) const fn new() -> InDriver {
        InDriver(Mutex::new(Calls { next: 1, held: Vec::new() }))
    }

    fn calls(&self) -> MutexGuard<'_, Calls> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A call for `what` begins at `now` on thread `thread`, of pipeline
    /// worker `worker` if it is one's. Returns what [`InDriver::leave`] takes.
    pub(super) fn enter(&self, what: String, worker: Option<usize>, thread: u32, now: Instant) -> u64 {
        let mut calls = self.calls();
        let id = calls.next;
        calls.next += 1;
        calls.held.push(Call {
            id,
            what,
            since: now,
            named: false,
            grew: false,
            worker,
            thread,
            first: None,
            last: Reading::default(),
            looked: now,
            watched: Duration::ZERO,
            given_up: false,
        });
        id
    }

    /// The driver returned from call `id`. The caller does as [`Left`] says.
    pub(super) fn leave(&self, id: u64) -> Left {
        let mut calls = self.calls();
        let Some(at) = calls.held.iter().position(|call| call.id == id) else {
            return Left::Done;
        };
        if calls.held.swap_remove(at).given_up { Left::GivenUp } else { Left::Done }
    }

    /// Pipeline worker `worker` never leaves the call it is in for another
    /// reason (the driver's compiler crashed under it, and it sleeps there):
    /// the call is not judged any more, and stays as one the driver is not
    /// done with for those that came after it ([`Found::NeverDone`]).
    /// Whether it was given up before, so that what the worker held is
    /// accounted for already.
    pub(super) fn gone(&self, worker: usize) -> bool {
        let mut given_up = false;
        for call in self.calls().held.iter_mut().filter(|call| call.worker == Some(worker)) {
            given_up |= call.given_up;
            call.worker = None;
            call.given_up = true;
        }
        given_up
    }

    /// A scripted look with the same processor available to every worker.
    #[cfg(test)]
    pub(super) fn look(
        &self,
        now: Instant,
        acts: bool,
        pc: Option<Pc>,
        idle: Option<Duration>,
        worked: impl Fn(u32) -> Option<Duration>,
    ) -> Vec<Found> {
        self.sample(now, acts, pc, |thread| Reading { worked: worked(thread), idle: idle.map(|time| (1, time)) })
    }

    /// Judge calls and mark those given up under the lock taken by leave.
    /// Read the workers' clocks outside it. Calls that left meanwhile are
    /// gone and new ones wait for the next look.
    fn sample(&self, now: Instant, acts: bool, pc: Option<Pc>, read: impl Fn(u32) -> Reading) -> Vec<Found> {
        let asked: Vec<(u64, u32)> = if acts {
            self.calls()
                .held
                .iter()
                .filter(|call| call.worker.is_some())
                .map(|call| (call.id, call.thread))
                .collect()
        } else {
            Vec::new()
        };
        let read: Vec<_> = asked.into_iter().map(|(id, thread)| (id, read(thread))).collect();
        let mut found = Vec::new();
        let mut calls = self.calls();
        if let Some((waited, what)) = overdue(&mut calls.held, NAME_AFTER, now) {
            found.push(Found::Long { what, waited });
        }
        if !acts {
            return found;
        }
        // The given-up one the run ends beside, if any: the longest in the driver.
        let mut filling: Option<(usize, Seen, Pc)> = None;
        // Those given up at this look: where, and how the driver was not done.
        let mut never: Vec<(usize, Seen, Why)> = Vec::new();
        for (at, call) in calls.held.iter_mut().enumerate() {
            if call.worker.is_none() {
                continue;
            }
            let Some(&(_, reading)) = read.iter().find(|(id, _)| *id == call.id) else {
                continue;
            };
            let used = reading.worked;
            let since = |before: Option<Duration>| match (before, used) {
                (Some(before), Some(used)) => Some(used.saturating_sub(before)),
                _ => None,
            };
            // What its thread was given since the last look, and what of
            // that time counts against the call ([`Seen::in_driver`]).
            let given = since(call.last.worked);
            let idle = match (call.last.idle, reading.idle) {
                (Some((old, before)), Some((mask, time))) if old == mask => time.checked_sub(before),
                _ => None,
            };
            let elapsed = now.saturating_duration_since(call.looked);
            let free = idle.is_some_and(|idle| idle >= elapsed / 2);
            let gap = elapsed.min(LOOK * 2);
            call.watched += if free { gap } else { given.unwrap_or(Duration::ZERO).min(gap) };
            call.looked = now;
            call.last = reading;
            // A failed process query must not turn all existing commit
            // into growth. Start each counter at its first usable sample.
            let own = pc.map(|pc| pc.own).filter(|&bytes| bytes != 0);
            let Some(first) = &mut call.first else {
                call.first = Some(First { worked: used, own });
                continue;
            };
            first.own = first.own.or(own);
            if first.worked.is_none() && used.is_some() {
                first.worked = used;
                // Compare work and elapsed time over the same interval.
                call.watched = Duration::ZERO;
            }
            let seen = Seen {
                in_driver: call.watched,
                worked: since(first.worked),
                came: match (first.own, pc) {
                    (Some(before), Some(pc)) => pc.own.saturating_sub(before),
                    _ => 0,
                },
            };
            let working = given.is_some_and(|given| given >= WORKING);
            if call.given_up {
                if let Some(pc) = pc.filter(|pc| fills(&seen, pc, working))
                    && filling.is_none_or(|(_, longest, _)| seen.in_driver > longest.in_driver)
                {
                    filling = Some((at, seen, pc));
                }
            // One failed thread query cannot turn a working compile
            // into a standing one. Keep the absolute limit, and the
            // clock-only rule on systems that never supply thread time.
            } else if (used.is_some() || first.worked.is_none() || seen.in_driver >= AT_MOST)
                && let Some(why) = never_done(&seen)
                && (why == Why::Worked || idle.is_some())
            {
                call.given_up = true;
                never.push((at, seen, why));
            } else if !call.grew
                && let Some(pc) = pc.filter(|pc| grows(&seen, pc))
            {
                call.grew = true;
                found.push(Found::Grows { what: call.what.clone(), seen, pc });
            }
        }
        for (at, seen, why) in never {
            let call = &calls.held[at];
            // The oldest call still in the driver: none came before it.
            let oldest = !calls.held.iter().any(|other| other.id < call.id);
            if let Some(worker) = call.worker {
                let listed = why == Why::Worked || oldest;
                found.push(Found::NeverDone { worker, what: call.what.clone(), seen, why, listed });
            }
        }
        if let Some((at, seen, pc)) = filling {
            let call = &calls.held[at];
            if let Some(worker) = call.worker {
                found.push(Found::Fills { worker, what: call.what.clone(), seen, pc });
            }
        }
        found
    }
}

/// The oldest call that has been running past `threshold` and has not been
/// named yet, marked as named.
///
/// Split out from [`InDriver::sample`] so what counts as "too long" and which
/// call is picked can be tested without a driver: the caller decides the
/// threshold and when to look, and the answer is picked from the calls it
/// passes in.
///
/// Unnamed first, *then* oldest: picking the longest wait outright would
/// pin the answer to one call for as long as it hangs, and a second stuck
/// call behind it would never be named. Marking the call it returns is what
/// lets the next look move on to that second one.
fn overdue(held: &mut [Call], threshold: Duration, now: Instant) -> Option<(Duration, String)> {
    let mut worst: Option<(usize, Duration)> = None;
    for (i, call) in held.iter().enumerate() {
        if call.named {
            continue;
        }
        let waited = now.saturating_duration_since(call.since);
        if waited < threshold {
            continue;
        }
        if worst.is_none_or(|(_, w)| waited > w) {
            worst = Some((i, waited));
        }
    }
    let (i, waited) = worst?;
    held[i].named = true;
    Some((waited, held[i].what.clone()))
}

thread_local! {
    /// The pipeline worker this thread is while it makes a pipeline somebody
    /// can account for ([`as_worker`]).
    static WORKER: Cell<Option<usize>> = const { Cell::new(None) };
}

/// This thread is pipeline worker `slot` until the returned mark is dropped:
/// its calls into the driver are judged ([`InDriver::sample`]), and whoever is
/// told of one ([`on_found`]) can account for what the worker held.
pub(super) fn as_worker(slot: usize) -> AsWorker {
    WORKER.set(Some(slot));
    AsWorker(())
}

/// The pipeline worker this thread is now ([`as_worker`]).
#[cfg(test)]
pub(super) fn worker_now() -> Option<usize> {
    WORKER.get()
}

/// See [`as_worker`].
pub(super) struct AsWorker(());

impl Drop for AsWorker {
    fn drop(&mut self) {
        WORKER.set(None);
    }
}

// ---- This process's calls, and the thread that looks at them ----

/// The calls of this process.
pub(super) static IN_DRIVER: InDriver = InDriver::new();

/// Who is told of a worker's call that is never done or that the run ends beside.
static ON_FOUND: OnceLock<fn(&Found)> = OnceLock::new();

/// `act` is told of every [`Found::NeverDone`] and [`Found::Fills`] from now
/// on, on the looking thread. Until somebody is, calls are only named.
pub(super) fn on_found(act: fn(&Found)) {
    let _ = ON_FOUND.set(act);
}

/// Whether a worker's call that is never done is given up
/// (`LARP_STUCK_COMPILE`, off unless explicitly enabled). Off, calls
/// are only named.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on_for(larp_core::switch::asked("LARP_STUCK_COMPILE")))
}

/// [`on`]'s rule: require an explicit opt-in before abandoning a worker.
fn on_for(asked: Option<bool>) -> bool {
    asked.unwrap_or(false)
}

/// This thread's call into the driver for `what` begins: entered in
/// [`IN_DRIVER`] until [`InDriver::leave`] is given what this returns. Starts
/// (once) the thread that looks at the calls.
pub(super) fn entered(what: String) -> u64 {
    let id = IN_DRIVER.enter(what, WORKER.get(), crate::host::thread_id(), Instant::now());
    watch();
    id
}

/// Where a thread ends whose call was given up ([`Left::GivenUp`]): asleep
/// for good, as a worker the driver's compiler crashed under is. What it
/// held was accounted for when it was given up; going on, it would give its
/// compile permit back a second time and count its pipeline twice.
pub(super) fn sleep_for_good() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn watch() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("larp-pipeline-watch".into()).spawn(|| {
            loop {
                std::thread::sleep(LOOK);
                let act = ON_FOUND.get().filter(|_| on());
                let pc = act.and_then(|_| pc_now());
                let idle = act.and_then(|_| idle_time());
                for found in IN_DRIVER.sample(Instant::now(), act.is_some(), pc, |tid| thread_time(tid, idle.as_ref())) {
                    match (&found, act) {
                        (Found::Long { what, waited }, _) => tracing::warn!(
                            shaders = what,
                            seconds = waited.as_secs(),
                            "host pipeline: the driver has been compiling this one for too long (a run that \
                             stops at one pipeline names it here; LARP_STUCK_COMPILE=1 allows a worker to be \
                             given up if the driver never finishes; any other thread's shader hashes go in \
                             LARP_LEAVE_OUT)"
                        ),
                        (Found::Grows { what, seen, pc }, _) => tracing::warn!(
                            shaders = what,
                            seconds_in_the_driver = seen.in_driver.as_secs(),
                            processor_seconds = ?seen.worked.map(|worked| worked.as_secs()),
                            memory_come_mib = seen.came >> 20,
                            memory_free_mib = pc.free >> 20,
                            "host pipeline: much memory has come to larp while the driver compiles this one. It is \
                             the whole process's, so it may be another compile's or the title's: the compile goes on"
                        ),
                        (_, Some(act)) => act(&found),
                        (_, None) => {}
                    }
                }
            }
        });
        if spawned.is_err() {
            tracing::warn!("host pipeline: the compile watchdog did not start");
        }
    });
}

/// The memory now; `None` where the system does not say.
fn pc_now() -> Option<Pc> {
    let memory = crate::host::physical_memory()?;
    let (used, limit) = crate::host::system_commit()?;
    Some(Pc {
        own: crate::host::process_memory().private_commit?,
        all: memory.total_bytes,
        free: memory.available_bytes,
        promise: limit.saturating_sub(used),
    })
}

/// Idle time by logical processor in the single group we can map.
struct Idle {
    process: usize,
    times: Vec<Duration>,
}

impl Idle {
    fn allowed(&self, affinity: usize) -> Option<(usize, Duration)> {
        let mask = affinity & self.process;
        let mut left = mask;
        let mut time = Duration::ZERO;
        while left != 0 {
            time += *self.times.get(left.trailing_zeros() as usize)?;
            left &= left - 1;
        }
        (mask != 0).then_some((mask, time))
    }

    fn worker(&self, thread: windows_sys::Win32::Foundation::HANDLE) -> Option<(usize, Duration)> {
        use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;
        use windows_sys::Win32::System::Threading::{GetThreadGroupAffinity, GetThreadSelectedCpuSets};
        let mut affinity = GROUP_AFFINITY::default();
        let mut sets = 0;
        // SAFETY: the caller holds the query handle. Both outputs are local
        // and the zero-capacity query reads no CPU set IDs.
        unsafe {
            if GetThreadGroupAffinity(thread, &mut affinity) == 0 || affinity.Group != 0
                || GetThreadSelectedCpuSets(thread, std::ptr::null_mut(), 0, &mut sets) == 0 || sets != 0
            {
                return None;
            }
        }
        self.allowed(affinity.Mask)
    }
}

/// One snapshot per look. CPU sets and multiple groups need a different
/// mapping. Where the mask alone cannot tell us, count only actual work.
fn idle_time() -> Option<Idle> {
    use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessorPerformanceInformation};
    use windows_sys::Win32::System::Threading::{
        GetActiveProcessorGroupCount, GetCurrentProcess, GetProcessAffinityMask, GetProcessDefaultCpuSets,
    };
    use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION;
    if crate::host::on_wine() {
        return None;
    }
    let (mut process, mut system, mut sets) = (0, 0, 0);
    // SAFETY: current-process pseudo handle and writable locals. No IDs
    // are requested by the zero-capacity query.
    unsafe {
        let handle = GetCurrentProcess();
        if GetActiveProcessorGroupCount() != 1
            || GetProcessAffinityMask(handle, &mut process, &mut system) == 0
            || GetProcessDefaultCpuSets(handle, std::ptr::null_mut(), 0, &mut sets) == 0 || sets != 0
        {
            return None;
        }
    }
    let count = system.count_ones();
    if count == 0 || count != system.trailing_ones() {
        return None;
    }
    let mut info = [SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION::default(); usize::BITS as usize];
    let processors = &mut info[..count as usize];
    let bytes = u32::try_from(std::mem::size_of_val(processors)).ok()?;
    let mut written = 0;
    // SAFETY: one writable system record per processor and a local length.
    let status = unsafe {
        NtQuerySystemInformation(SystemProcessorPerformanceInformation, processors.as_mut_ptr().cast(), bytes, &mut written)
    };
    if status < 0 || written != bytes {
        return None;
    }
    let mut times = Vec::with_capacity(processors.len());
    for cpu in processors {
        let ticks = u64::try_from(cpu.IdleTime).ok()?;
        times.push(Duration::from_nanos(ticks.checked_mul(100)?));
    }
    Some(Idle { process, times })
}

/// A system time in its units of 100 ns.
fn ticks(time: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

/// Read both clocks through the same handle, independently of each other.
fn thread_time(tid: u32, idle: Option<&Idle>) -> Reading {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetThreadTimes, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
    // SAFETY: a plain call; the handle it returns is checked before it is owned.
    let thread = unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid) };
    if thread.is_null() {
        return Reading::default();
    }
    // SAFETY: a valid handle that nothing else owns.
    let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
    let [mut began, mut ended, mut kernel, mut user] = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    // SAFETY: a live handle and four writable times.
    let told = unsafe { GetThreadTimes(thread.as_raw_handle(), &mut began, &mut ended, &mut kernel, &mut user) };
    let worked = (told != 0).then(|| Duration::from_nanos(ticks(kernel).saturating_add(ticks(user)).saturating_mul(100)));
    Reading { worked, idle: idle.and_then(|idle| idle.worker(thread.as_raw_handle())) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Barrier, Condvar};

    const SECOND: Duration = Duration::from_secs(1);
    const GIB: u64 = 1 << 30;

    fn seen(in_driver: u64, worked: Option<u64>, came: u64) -> Seen {
        Seen { in_driver: SECOND * in_driver as u32, worked: worked.map(|s| SECOND * s as u32), came }
    }

    /// A PC of 32 GiB with half of it free and plenty left to promise.
    const ROOMY: Pc = Pc { own: 8 * GIB, all: 32 * GIB, free: 16 * GIB, promise: 24 * GIB };
    /// The same PC with less than an eighth free.
    const FULL: Pc = Pc { free: 3 * GIB, ..ROOMY };
    /// The same PC with memory free and little left to promise.
    const NO_PROMISE: Pc = Pc { promise: GIB, ..ROOMY };

    // ---- The rules ----

    #[test]
    fn a_slow_but_working_compile_is_not_never_done() {
        // An old processor: 20 to 60 s of work for one pipeline is usual.
        for worked in [20, 60, 120, 299] {
            assert_eq!(never_done(&seen(worked + 5, Some(worked), 0)), None, "{worked} s of work");
        }
        // The call has lasted past the limit, but its thread worked a third
        // of the time and is still at it.
        assert_eq!(never_done(&seen(600, Some(200), 0)), None);
        assert_eq!(never_done(&seen(899, Some(299), 0)), None);
    }

    #[test]
    fn a_compile_is_never_done_after_five_minutes_of_work_or_of_standing() {
        // The limits are the documented ones, not what the code happens to hold.
        assert_eq!((NEVER_DONE, AT_MOST), (SECOND * 300, SECOND * 900));
        // It worked the whole limit.
        assert_eq!(never_done(&seen(305, Some(300), 0)), Some(Why::Worked));
        // It stood: next to no processor time in five minutes.
        assert_eq!(never_done(&seen(300, Some(0), 0)), Some(Why::Stood));
        assert_eq!(never_done(&seen(300, Some(14), 0)), Some(Why::Stood));
        assert_eq!(never_done(&seen(299, Some(0), 0)), None, "not before the limit");
        assert_eq!(never_done(&seen(300, Some(15), 0)), None, "a twentieth of the time is work, not standing");
        // Whatever it did with the time, there is an end; and work without end counts as that.
        assert_eq!(never_done(&seen(900, Some(299), 0)), Some(Why::Stood));
        assert_eq!(never_done(&seen(900, Some(300), 0)), Some(Why::Worked));
    }

    #[test]
    fn without_processor_times_the_clock_decides() {
        assert_eq!(never_done(&seen(299, None, 0)), None);
        assert_eq!(never_done(&seen(300, None, 0)), Some(Why::Stood));
    }

    #[test]
    fn memory_over_a_compile_is_named_only_after_two_minutes_with_much_come_and_the_pc_nearly_full() {
        assert_eq!((GROWS_AFTER, MUCH, ENDLESS), (SECOND * 120, 4 * GIB, 16 * GIB));
        assert!(grows(&seen(120, Some(115), 4 * GIB), &FULL));
        assert!(grows(&seen(120, Some(115), 4 * GIB), &NO_PROMISE));
        // Each of the three alone is not enough.
        assert!(!grows(&seen(119, Some(115), 4 * GIB), &FULL), "under two minutes");
        assert!(!grows(&seen(120, Some(115), 4 * GIB - 1), &FULL), "little come");
        assert!(!grows(&seen(120, Some(115), 15 * GIB), &ROOMY), "the PC has room");
        // 16 GiB over one pipeline is enough on any PC, after the two minutes.
        assert!(grows(&seen(120, Some(115), 16 * GIB), &ROOMY));
        assert!(!grows(&seen(119, Some(115), 16 * GIB), &ROOMY));
        // A pipeline of a minute on an old processor, while the title loads
        // gigabytes on a PC that is nearly full, is no such compile.
        assert!(!grows(&seen(60, Some(58), 6 * GIB), &FULL));
    }

    #[test]
    fn a_given_up_compile_ends_the_run_only_by_its_own_work_and_with_the_pc_nearly_full() {
        let hours = seen(7200, Some(7000), 18 * GIB);
        // The title's own memory came in those hours: no end on a PC with room.
        assert!(!fills(&hours, &ROOMY, true));
        // A thread that stands takes no memory.
        assert!(!fills(&hours, &FULL, false));
        assert!(fills(&hours, &FULL, true));
        // From 8 GiB: what the title itself takes in play is not the driver's.
        assert!(!fills(&seen(7200, Some(7000), 8 * GIB - 1), &FULL, true));
        assert!(fills(&seen(7200, Some(7000), 8 * GIB), &FULL, true));
        // Given up for standing, and at work since: not before it has done the
        // five minutes of its own that put a pipeline on the list.
        assert!(!fills(&seen(7200, Some(299), 18 * GIB), &FULL, true));
        assert!(fills(&seen(7200, Some(300), 18 * GIB), &FULL, true));
        // Nor where the system does not say what its thread did.
        assert!(!fills(&seen(7200, None, 18 * GIB), &FULL, true));
    }

    #[test]
    fn giving_up_a_worker_requires_explicit_opt_in() {
        assert!(!on_for(None));
        assert!(on_for(Some(true)));
        assert!(!on_for(Some(false)));
    }

    // ---- Naming ----

    fn call(now: Instant, what: &str, since: Duration) -> Call {
        Call {
            id: 0,
            what: what.to_owned(),
            since: now - since,
            named: false,
            grew: false,
            worker: None,
            thread: 0,
            first: None,
            last: Reading::default(),
            looked: now - since,
            watched: Duration::ZERO,
            given_up: false,
        }
    }

    /// A `now` far enough from the clock's start to take calls' ages off it.
    fn later() -> Instant {
        Instant::now() + Duration::from_secs(40)
    }

    #[test]
    fn leaving_removes_only_the_calls_own_entry() {
        let calls = InDriver::new();
        let now = Instant::now();
        let first = calls.enter("same".to_owned(), None, 0, now);
        let second = calls.enter("same".to_owned(), None, 0, now);
        let held = |id| calls.calls().held.iter().any(|call| call.id == id);
        assert!(held(first));
        assert_eq!(calls.leave(first), Left::Done);
        assert!(!held(first));
        assert!(held(second));
    }

    #[test]
    fn nothing_is_overdue_when_every_compile_is_young() {
        let now = later();
        let mut held = [call(now, "[compute abc]", Duration::from_secs(1))];
        assert_eq!(overdue(&mut held, Duration::from_secs(20), now), None);
    }

    #[test]
    fn a_compile_past_the_threshold_is_named() {
        let now = later();
        let mut held = [call(now, "[compute abc]", Duration::from_secs(25))];
        assert_eq!(
            overdue(&mut held, Duration::from_secs(20), now).map(|(_, what)| what),
            Some("[compute abc]".to_owned())
        );
    }

    #[test]
    fn the_longest_waiting_compile_is_the_one_named() {
        let now = later();
        let mut held = [
            call(now, "young", Duration::from_secs(21)),
            call(now, "oldest", Duration::from_secs(40)),
            call(now, "middle", Duration::from_secs(30)),
        ];
        assert_eq!(
            overdue(&mut held, Duration::from_secs(20), now).map(|(_, w)| w),
            Some("oldest".to_owned())
        );
    }

    #[test]
    fn an_empty_set_has_nothing_overdue() {
        assert_eq!(overdue(&mut [], Duration::from_secs(20), later()), None);
    }

    #[test]
    fn a_second_stall_behind_the_first_is_named_on_the_next_scan() {
        let now = later();
        // A at 40 s and B at 30 s, both past the 20 s threshold. Naming the
        // longest wait outright would return A on every scan and B never.
        let mut held = [
            call(now, "A", Duration::from_secs(40)),
            call(now, "B", Duration::from_secs(30)),
        ];
        assert_eq!(
            overdue(&mut held, Duration::from_secs(20), now).map(|(_, w)| w),
            Some("A".to_owned())
        );
        assert_eq!(
            overdue(&mut held, Duration::from_secs(20), now).map(|(_, w)| w),
            Some("B".to_owned())
        );
        assert_eq!(
            overdue(&mut held, Duration::from_secs(20), now),
            None,
            "each compile is named once"
        );
    }

    #[test]
    fn the_same_shader_set_stalling_twice_is_named_twice() {
        let now = later();
        // The first compile of the set stalls and is named...
        let mut held = vec![call(now, "[compute abc]", Duration::from_secs(30))];
        assert_eq!(
            overdue(&mut held, Duration::from_secs(20), now).map(|(_, w)| w),
            Some("[compute abc]".to_owned())
        );
        // ...it returns (its guard drops, removing the entry), and a later
        // compile of the same set stalls too: a new entry, so named again.
        held.clear();
        held.push(call(now, "[compute abc]", Duration::from_secs(25)));
        assert_eq!(
            overdue(&mut held, Duration::from_secs(20), now).map(|(_, w)| w),
            Some("[compute abc]".to_owned())
        );
    }

    // ---- A made-up compile, with no driver ----

    /// A thread's number for [`InDriver::enter`]; the tests' `used` answers by it.
    const THREAD: u32 = 7;

    /// The made-up driver: a call into it returns when the test lets it.
    struct Driver {
        returns: Mutex<bool>,
        changed: Condvar,
    }

    impl Driver {
        fn new() -> Arc<Driver> {
            Arc::new(Driver { returns: Mutex::new(false), changed: Condvar::new() })
        }

        /// The call: it does not return until [`Driver::give_in`].
        fn compile(&self) {
            let mut returns = self.returns.lock().unwrap();
            while !*returns {
                returns = self.changed.wait(returns).unwrap();
            }
        }

        fn give_in(&self) {
            *self.returns.lock().unwrap() = true;
            self.changed.notify_all();
        }
    }

    /// A thread, numbered `thread`, that makes one pipeline with `driver`:
    /// it enters the call at `began`, and publishes into `made` only if
    /// [`InDriver::leave`] says the call was not given up, as the real one's
    /// guard does. Returns once the call is entered.
    fn worker_on(
        calls: &Arc<InDriver>,
        driver: &Arc<Driver>,
        made: &Arc<AtomicBool>,
        began: Instant,
        slot: Option<usize>,
        thread: u32,
    ) -> std::thread::JoinHandle<Left> {
        let entered = Arc::new(Barrier::new(2));
        let handle = {
            let (calls, driver, made, entered) = (calls.clone(), driver.clone(), made.clone(), entered.clone());
            std::thread::spawn(move || {
                let id = calls.enter("[pixel 0123456789abcdef]".to_owned(), slot, thread, began);
                entered.wait();
                driver.compile();
                let left = calls.leave(id);
                if left == Left::Done {
                    made.store(true, Ordering::Relaxed);
                }
                left
            })
        };
        entered.wait();
        handle
    }

    /// [`worker_on`] the thread numbered [`THREAD`].
    fn worker(
        calls: &Arc<InDriver>,
        driver: &Arc<Driver>,
        made: &Arc<AtomicBool>,
        began: Instant,
        slot: Option<usize>,
    ) -> std::thread::JoinHandle<Left> {
        worker_on(calls, driver, made, began, slot, THREAD)
    }

    /// One call, its driver and whether its pipeline was made.
    fn scene() -> (Arc<InDriver>, Arc<Driver>, Arc<AtomicBool>) {
        (Arc::new(InDriver::new()), Driver::new(), Arc::new(AtomicBool::new(false)))
    }

    // What a made-up PC says `s` seconds after the first call began.

    /// The system's idle time on a PC of eight processors with nothing to run.
    fn free(s: u64) -> Option<Duration> {
        Some(SECOND * 8 * s as u32)
    }
    /// The system's idle time on a PC whose processors are all busy.
    fn busy(_: u64) -> Option<Duration> {
        Some(Duration::ZERO)
    }
    /// A thread's processor time: it works the whole time.
    fn works(s: u64) -> Option<Duration> {
        Some(SECOND * s as u32)
    }
    /// A thread's processor time: it stands.
    fn stands(_: u64) -> Option<Duration> {
        Some(Duration::ZERO)
    }
    /// A thread's processor time: it is given a hundredth of the time.
    fn starved(s: u64) -> Option<Duration> {
        Some(Duration::from_millis(s * 10))
    }
    /// The system does not say.
    fn untold(_: u64) -> Option<Duration> {
        None
    }
    /// The process's memory stays as it is.
    fn level(_: u64) -> u64 {
        ROOMY.own
    }

    /// The looks of a watch over `calls`, every five seconds over `seconds`
    /// after `began`, with a made-up clock, processors and memory: `idle(s)`
    /// is the system's idle time, `used(s)` the processor time of [`THREAD`]
    /// and `own(s)` the process's memory `s` seconds after `began`. Stops at
    /// the first thing found that does more than name a call in the log.
    fn looks(
        calls: &InDriver,
        began: Instant,
        seconds: std::ops::RangeInclusive<u64>,
        pc: Pc,
        idle: impl Fn(u64) -> Option<Duration>,
        used: impl Fn(u64) -> Option<Duration>,
        own: impl Fn(u64) -> u64,
    ) -> Option<(u64, Found)> {
        for s in seconds.step_by(5) {
            let pc = Pc { own: own(s), ..pc };
            let found = calls.look(began + SECOND * s as u32, true, Some(pc), idle(s), |thread| {
                assert_eq!(thread, THREAD, "only the worker's thread is asked");
                used(s)
            });
            if let Some(found) = found.into_iter().find(|found| !matches!(found, Found::Long { .. } | Found::Grows { .. })) {
                return Some((s, found));
            }
        }
        None
    }

    #[test]
    fn a_compile_that_never_returns_is_given_up_once_and_its_thread_makes_nothing() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(3));
        // The thread works the whole time and takes no memory.
        let found = looks(&calls, began, 0..=3600, ROOMY, free, works, level);
        let Some((at, Found::NeverDone { worker: 3, what, seen, why: Why::Worked, listed: true })) = found else {
            panic!("the call was not given up as never done: {found:?}");
        };
        assert_eq!(at, 300);
        assert_eq!(what, "[pixel 0123456789abcdef]");
        assert_eq!(seen, Seen { in_driver: SECOND * 300, worked: Some(SECOND * 300), came: 0 });
        // Given up once: an hour more of the same finds nothing else on a PC with room.
        assert_eq!(looks(&calls, began, 305..=3900, ROOMY, free, works, level), None);
        // The driver gives in after all: the thread is told, and publishes nothing.
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::GivenUp);
        assert!(!made.load(Ordering::Relaxed), "a given-up worker went on with its pipeline");
        assert!(calls.calls().held.is_empty());
    }

    #[test]
    fn a_missing_thread_reading_does_not_turn_progress_into_a_stall() {
        for missed in [0u64, 300] {
            let calls = InDriver::new();
            let began = Instant::now();
            let id = calls.enter("working".into(), Some(1), THREAD, began);
            let used = |s: u64| if s == missed { None } else { works(s / 2) };
            assert_eq!(looks(&calls, began, 0..=310, ROOMY, free, used, level), None);
            assert_eq!(calls.leave(id), Left::Done);
        }
    }

    #[test]
    fn unknown_initial_commit_does_not_count_the_entire_process_as_growth() {
        let calls = InDriver::new();
        let began = Instant::now();
        let id = calls.enter("working".into(), Some(1), THREAD, began);
        let own = |s: u64| if s == 0 { 0 } else { 12 * GIB };
        let found = looks(&calls, began, 0..=300, FULL, free, works, own);
        assert!(matches!(found, Some((300, Found::NeverDone { seen: Seen { came: 0, .. }, .. }))));
        assert_eq!(looks(&calls, began, 305..=310, FULL, free, works, own), None);
        let real = looks(&calls, began, 315..=315, FULL, free, works, |_| 20 * GIB);
        assert!(matches!(real, Some((315, Found::Fills { .. }))));
        assert_eq!(calls.leave(id), Left::GivenUp);
    }

    #[test]
    fn a_compile_that_stands_with_processors_free_is_given_up_after_five_minutes() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(0));
        // No processor time at all since the call began, on a PC with nothing else to run.
        let found = looks(&calls, began, 0..=3600, ROOMY, free, stands, level);
        assert!(
            matches!(found, Some((300, Found::NeverDone { worker: 0, why: Why::Stood, listed: true, .. }))),
            "a standing call is given up at the limit: {found:?}"
        );
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::GivenUp);
        assert!(!made.load(Ordering::Relaxed));
    }

    #[test]
    fn a_worker_pinned_to_a_busy_processor_cannot_use_idle_time_elsewhere() {
        let calls = InDriver::new();
        let began = Instant::now();
        let pinned = calls.enter("pinned".into(), Some(0), 1, began);
        let other = calls.enter("other".into(), Some(1), 2, began);
        let mut lost = Vec::new();
        for s in (0..=1000u32).step_by(5) {
            let idle = Idle { process: 0b11, times: vec![SECOND * s, Duration::ZERO] };
            let found = calls.sample(began + SECOND * s, true, None, |tid| Reading {
                worked: starved(u64::from(s)),
                idle: idle.allowed(if tid == 1 { 0b10 } else { 0b11 }),
            });
            for one in found {
                if let Found::NeverDone { worker, why, listed, .. } = one {
                    lost.push((s, worker, why, listed));
                }
            }
        }
        assert_eq!(lost, [(300, 1, Why::Stood, false)]);
        assert_eq!(calls.calls().held[0].watched, SECOND * 10);
        assert_eq!(calls.leave(pinned), Left::Done);
        assert_eq!(calls.leave(other), Left::GivenUp);
    }

    #[test]
    fn unknown_or_changed_affinity_cannot_declare_a_compile_standing() {
        // At the limit, five seconds of real work take the clock to 300.
        // Neither a missing mask nor a different one proves a stall.
        for mask in [0b100, 0b10] {
            let calls = InDriver::new();
            let began = Instant::now();
            let id = calls.enter("changing".into(), Some(0), THREAD, began);
            for s in (0..=300u32).step_by(5) {
                let idle = Idle { process: 0b11, times: vec![SECOND * s, SECOND * (s + 500)] };
                let found = calls.sample(began + SECOND * s, true, None, |_| Reading {
                    worked: Some(SECOND * s.saturating_sub(295)),
                    idle: idle.allowed(if s == 300 { mask } else { 0b01 }),
                });
                assert!(found.iter().all(|one| matches!(one, Found::Long { .. })), "{found:?}");
            }
            assert_eq!(calls.leave(id), Left::Done);
        }
    }

    /// In play the workers run below the title's threads. On an old processor
    /// whose cores are all busy with the title, a compile of a minute's work
    /// gets a hundredth of the time: it is slow, and neither stuck nor what
    /// fills the memory the title's streaming takes meanwhile.
    #[test]
    fn a_compile_starved_on_a_busy_pc_is_made_and_ends_no_run() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(1));
        // 100 minutes for 60 s of work, while 2 MiB a second come to the
        // process (12 GiB in all) and the PC's memory is nearly full.
        let streaming = |s: u64| ROOMY.own + s * (2 << 20);
        assert_eq!(looks(&calls, began, 0..=6000, FULL, busy, starved, streaming), None);
        let seen = calls.calls().held[0].watched;
        assert_eq!(seen, SECOND * 60, "only what the thread was given counts against the call");
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::Done);
        assert!(made.load(Ordering::Relaxed), "a starved compile lost its pipeline");
    }

    #[test]
    fn a_compile_that_works_without_end_on_a_busy_pc_is_given_up_after_five_minutes_of_its_own_work() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(2));
        // Every processor is busy, and the thread gets half of one.
        let half = |s: u64| Some(SECOND * s as u32 / 2);
        let found = looks(&calls, began, 0..=7200, ROOMY, busy, half, level);
        let Some((at, Found::NeverDone { worker: 2, seen, why: Why::Worked, listed: true, .. })) = found else {
            panic!("a compiler that finds no end was not given up: {found:?}");
        };
        assert_eq!(at, 600);
        assert_eq!(seen, Seen { in_driver: SECOND * 300, worked: Some(SECOND * 300), came: 0 });
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::GivenUp);
        assert!(!made.load(Ordering::Relaxed));
    }

    #[test]
    fn a_slow_compile_that_returns_is_made_and_nothing_is_found() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(1));
        // Just under five minutes of work, on a PC that is nearly full with
        // memory the compile did not bring.
        assert_eq!(looks(&calls, began, 0..=295, FULL, free, works, level), None);
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::Done);
        assert!(made.load(Ordering::Relaxed), "a compile that returned in time lost its pipeline");
        // The call is gone: later looks have nothing to find.
        assert_eq!(looks(&calls, began, 300..=3900, FULL, free, works, level), None);
    }

    #[test]
    fn a_compile_that_works_without_end_while_memory_comes_is_listed_for_its_work_before_the_run_ends() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(2));
        // 100 MiB come every second since the call began, on a PC nearly full.
        let own = |s: u64| ROOMY.own + s * (100 << 20);
        let found = looks(&calls, began, 0..=3600, FULL, free, works, own);
        assert!(
            matches!(found, Some((300, Found::NeverDone { worker: 2, why: Why::Worked, listed: true, .. }))),
            "its own work gives it up, not the memory: {found:?}"
        );
        // It is on the list, works on, and the PC is still nearly full.
        let found = looks(&calls, began, 305..=3600, FULL, free, works, own);
        let Some((305, Found::Fills { worker: 2, seen, pc, .. })) = found else {
            panic!("the run did not end beside it: {found:?}");
        };
        assert_eq!(seen.came, 305 * (100 << 20));
        assert_eq!(pc.own, own(305));
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::GivenUp);
        assert!(!made.load(Ordering::Relaxed));
    }

    /// The memory is the whole process's: a call beside a title that loads,
    /// or behind an older call, sees the same growth as one that takes it.
    /// Such a call is made when the driver returns, and the run goes on.
    #[test]
    fn unrelated_growth_beside_a_compile_that_returns_costs_nothing() {
        // The compile stands the whole time, or works, for just under five minutes.
        for used in [stands as fn(u64) -> Option<Duration>, works] {
            let (calls, driver, made) = scene();
            let began = Instant::now();
            let thread = worker(&calls, &driver, &made, began, Some(2));
            let mut named = Vec::new();
            for s in (0..=295u64).step_by(5) {
                // 200 MiB a second come to the process from elsewhere, on a PC nearly full.
                let pc = Pc { own: ROOMY.own + s * (200 << 20), ..FULL };
                for found in calls.look(began + SECOND * s as u32, true, Some(pc), free(s), |_| used(s)) {
                    match found {
                        Found::Long { .. } => {}
                        Found::Grows { seen, .. } => named.push((s, seen.came)),
                        found => panic!("{s} s: a compile paid for memory that is not known to be its own: {found:?}"),
                    }
                }
            }
            assert_eq!(named, [(120, 120 * (200 << 20))], "said once in the log");
            driver.give_in();
            assert_eq!(thread.join().unwrap(), Left::Done);
            assert!(made.load(Ordering::Relaxed), "a healthy compile lost its pipeline to unrelated memory");
        }
    }

    /// One given up for standing works again: the run does not end beside it
    /// before its own thread has worked for as long as a listed one has.
    #[test]
    fn a_compile_given_up_for_standing_ends_no_run_until_it_has_worked_five_minutes_itself() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(2));
        let own = |s: u64| ROOMY.own + s * (100 << 20);
        let found = looks(&calls, began, 0..=3600, FULL, free, stands, own);
        assert!(matches!(found, Some((300, Found::NeverDone { why: Why::Stood, .. }))), "{found:?}");
        // From 400 s on it works.
        let used = |s: u64| works(s.saturating_sub(400));
        let found = looks(&calls, began, 305..=3600, FULL, free, used, own);
        assert!(matches!(found, Some((700, Found::Fills { worker: 2, .. }))), "{found:?}");
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::GivenUp);
    }

    #[test]
    fn a_given_up_compile_that_goes_on_growing_ends_the_run_when_the_pc_is_nearly_full() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(4));
        // 8 MiB a second: 2.4 GiB in five minutes, so it is given up for the time.
        let own = |s: u64| ROOMY.own + s * (8 << 20);
        let found = looks(&calls, began, 0..=3600, ROOMY, free, works, own);
        assert!(matches!(found, Some((300, Found::NeverDone { worker: 4, .. }))), "{found:?}");
        // It works on and the PC gets nearly full: the run ends once 8 GiB
        // have come, 1024 s after the call began.
        let found = looks(&calls, began, 305..=3600, FULL, free, works, own);
        assert!(
            matches!(found, Some((1025, Found::Fills { worker: 4, .. }))),
            "a given-up call that fills the PC ends the run: {found:?}"
        );
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::GivenUp);
        assert!(!made.load(Ordering::Relaxed));
    }

    #[test]
    fn a_call_of_another_thread_is_named_and_never_given_up() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        // No worker: a title thread's own compile.
        let thread = worker(&calls, &driver, &made, began, None);
        let asked = AtomicU64::new(0);
        let mut named = 0;
        for s in (0..=3600u64).step_by(5) {
            let pc = Pc { own: ROOMY.own + s * (512 << 20), ..FULL };
            let found = calls.look(began + SECOND * s as u32, true, Some(pc), free(s), |_| {
                asked.fetch_add(1, Ordering::Relaxed);
                works(s)
            });
            for found in found {
                assert!(matches!(found, Found::Long { .. }), "{found:?}");
                named += 1;
            }
        }
        assert_eq!(named, 1, "named once, at 20 s");
        assert_eq!(asked.load(Ordering::Relaxed), 0, "its thread's times are not asked for");
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::Done);
        assert!(made.load(Ordering::Relaxed));
    }

    #[test]
    fn switched_off_a_workers_call_is_named_and_never_given_up() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(5));
        let mut all = Vec::new();
        for s in (0..=3600u64).step_by(5) {
            let pc = Pc { own: ROOMY.own + s * (512 << 20), ..FULL };
            all.extend(calls.look(began + SECOND * s as u32, false, Some(pc), free(s), |_| stands(s)));
        }
        assert_eq!(
            all,
            [Found::Long { what: "[pixel 0123456789abcdef]".to_owned(), waited: SECOND * 20 }],
            "off, a call is named as before and nothing else"
        );
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::Done);
        assert!(made.load(Ordering::Relaxed));
    }

    #[test]
    fn without_the_threads_time_the_time_with_a_processor_free_decides() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(6));
        let mut found = None;
        for s in (0..=3600u64).step_by(5) {
            // No memory reading either.
            let now = calls.look(began + SECOND * s as u32, true, None, free(s), |_| None);
            if let Some(one) = now.into_iter().find(|found| !matches!(found, Found::Long { .. })) {
                found = Some((s, one));
                break;
            }
        }
        assert!(
            matches!(&found, Some((300, Found::NeverDone { worker: 6, seen, why: Why::Stood, .. })) if seen.worked.is_none() && seen.came == 0),
            "{found:?}"
        );
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::GivenUp);
    }

    /// Where the system does not say whether a processor was free, a call
    /// counts only by what its thread was given: one that works without end
    /// is still given up, and one that stands is named and nothing more,
    /// since it cannot be told from one that waits for a processor.
    #[test]
    fn without_the_idle_time_only_the_threads_own_work_counts() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(0));
        let found = looks(&calls, began, 0..=3600, ROOMY, untold, works, level);
        assert!(
            matches!(found, Some((300, Found::NeverDone { worker: 0, why: Why::Worked, listed: true, .. }))),
            "{found:?}"
        );
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::GivenUp);

        let (calls, driver, made) = scene();
        let thread = worker(&calls, &driver, &made, began, Some(0));
        assert_eq!(looks(&calls, began, 0..=7200, FULL, untold, stands, |s| ROOMY.own + s * (64 << 20)), None);
        // Nor without either reading.
        assert_eq!(looks(&calls, began, 7205..=14400, FULL, untold, untold, level), None);
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::Done);
        assert!(made.load(Ordering::Relaxed));
    }

    /// Giving up and leaving take one lock: whichever comes first decides,
    /// and a call is never both given up and made.
    #[test]
    fn a_call_that_returns_while_it_is_given_up_is_either_made_or_given_up() {
        let (mut done, mut given_up) = (0, 0);
        for round in 0..200u32 {
            let (calls, driver, made) = scene();
            let began = Instant::now();
            let thread = worker(&calls, &driver, &made, began, Some(0));
            // Seen for just under five minutes, so the next look gives it up if it is still there.
            assert_eq!(looks(&calls, began, 0..=295, ROOMY, free, untold, level), None);
            let start = Arc::new(Barrier::new(2));
            let returning = {
                let (driver, start) = (driver.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    driver.give_in();
                })
            };
            start.wait();
            if round % 2 == 0 {
                std::thread::yield_now();
            }
            let found = calls.look(began + SECOND * 300, true, None, free(300), |_| None);
            returning.join().unwrap();
            let left = thread.join().unwrap();
            let never_done = found.iter().any(|found| matches!(found, Found::NeverDone { .. }));
            assert_eq!(left == Left::GivenUp, never_done, "round {round}: left {left:?}, found {found:?}");
            assert_eq!(made.load(Ordering::Relaxed), left == Left::Done, "round {round}");
            if left == Left::Done { done += 1 } else { given_up += 1 }
        }
        assert_eq!(done + given_up, 200);
    }

    #[test]
    fn time_in_which_nobody_looked_is_not_time_in_the_driver() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(0));
        // `used`: the thread's processor time, in seconds.
        let look = |s: u64, used: u64| {
            let found = calls.look(began + SECOND * s as u32, true, Some(ROOMY), free(s), |_| works(used));
            found.into_iter().filter(|found| !matches!(found, Found::Long { .. })).collect::<Vec<_>>()
        };
        assert_eq!(look(0, 0), []);
        assert_eq!(look(5, 5), []);
        // The PC sleeps for an hour inside a compile of half a minute, and
        // its idle time ran on meanwhile: the thread had no processor in
        // that hour, and has not stood for it.
        assert_eq!(look(3605, 6), []);
        for s in (3610..=3625).step_by(5) {
            assert_eq!(look(s, 6 + (s - 3605)), [], "{s} s");
        }
        assert_eq!(calls.calls().held[0].watched, SECOND * 35, "the hour counts as two looks");
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::Done);
        assert!(made.load(Ordering::Relaxed), "a compile lost its pipeline to the PC's sleep");
    }

    // ---- Several calls in the driver at once ----

    /// One look at several threads' calls `s` seconds after `began`, on a PC
    /// with processors free and no memory reading: what was given up.
    /// `used` says a thread's processor time by its number.
    fn given_up_at(calls: &InDriver, began: Instant, s: u64, used: impl Fn(u32) -> Option<Duration>) -> Vec<(usize, Why, bool)> {
        let found = calls.look(began + SECOND * s as u32, true, None, free(s), used);
        found
            .into_iter()
            .filter_map(|found| match found {
                Found::NeverDone { worker, why, listed, .. } => Some((worker, why, listed)),
                Found::Long { .. } => None,
                Found::Grows { .. } | Found::Fills { .. } => panic!("no memory was read: {found:?}"),
            })
            .collect()
    }

    /// A driver that locks up as a whole: one call may hold what the others
    /// wait for, so only the oldest goes on the list for later runs. One
    /// that works without end is no waiter, and is listed whatever stands
    /// before it.
    #[test]
    fn where_several_calls_stand_only_the_oldest_is_listed() {
        let calls = Arc::new(InDriver::new());
        let began = Instant::now();
        let (driver, made) = (Driver::new(), Arc::new(AtomicBool::new(false)));
        // Thread 4 works the whole time from when its call began, at 400 s; the others stand.
        let used = |s: u64| move |thread: u32| if thread == 4 { works(s.saturating_sub(400)) } else { stands(s) };
        let mut threads = Vec::new();
        let mut all = Vec::new();
        for s in (0..=720u64).step_by(5) {
            // Workers 0, 1 and 2 come ten seconds apart, worker 3 at 400 s.
            for (slot, at) in [(0, 0), (1, 10), (2, 20), (3, 400)] {
                if s == at {
                    let thread = 1 + slot as u32;
                    threads.push(worker_on(&calls, &driver, &made, began + SECOND * s as u32, Some(slot), thread));
                }
            }
            all.extend(given_up_at(&calls, began, s, used(s)).into_iter().map(|found| (s, found)));
        }
        assert_eq!(
            all,
            [
                (300, (0, Why::Stood, true)),
                (310, (1, Why::Stood, false)),
                (320, (2, Why::Stood, false)),
                (700, (3, Why::Worked, true)),
            ]
        );
        driver.give_in();
        for thread in threads {
            assert_eq!(thread.join().unwrap(), Left::GivenUp);
        }
        assert!(!made.load(Ordering::Relaxed));
    }

    #[test]
    fn a_call_that_stands_behind_another_threads_compile_is_not_listed() {
        let calls = Arc::new(InDriver::new());
        let began = Instant::now();
        let (driver, made) = (Driver::new(), Arc::new(AtomicBool::new(false)));
        // A title thread's own compile came first and is still there.
        let title = worker_on(&calls, &driver, &made, began, None, 1);
        let waiter = worker_on(&calls, &driver, &made, began, Some(0), 2);
        let mut all = Vec::new();
        for s in (0..=600u64).step_by(5) {
            all.extend(given_up_at(&calls, began, s, |_| stands(s)).into_iter().map(|found| (s, found)));
        }
        assert_eq!(all, [(300, (0, Why::Stood, false))]);
        driver.give_in();
        assert_eq!(title.join().unwrap(), Left::Done);
        assert_eq!(waiter.join().unwrap(), Left::GivenUp);
    }

    #[test]
    fn a_worker_the_compiler_crashed_under_is_not_given_up_as_well() {
        let (calls, driver, made) = scene();
        let began = Instant::now();
        let thread = worker(&calls, &driver, &made, began, Some(3));
        assert_eq!(looks(&calls, began, 0..=100, ROOMY, free, stands, level), None);
        // The crash guard writes the worker off: not given up before, and
        // never after, nor does the run end beside it.
        assert!(!calls.gone(3));
        assert_eq!(looks(&calls, began, 105..=3600, FULL, free, works, |s| ROOMY.own + s * GIB), None);
        // A call that stands behind it is given up, and not listed: the
        // crashed one sleeps in the driver with whatever it held.
        let (later, later_made) = (Driver::new(), Arc::new(AtomicBool::new(false)));
        let behind = worker_on(&calls, &later, &later_made, began + SECOND * 3600, Some(5), 9);
        let mut all = Vec::new();
        for s in (3600..=4200u64).step_by(5) {
            all.extend(given_up_at(&calls, began, s, |_| stands(s)).into_iter().map(|found| (s, found)));
        }
        assert_eq!(all, [(3900, (5, Why::Stood, false))]);
        later.give_in();
        assert_eq!(behind.join().unwrap(), Left::GivenUp);
        // A thread the compiler crashed under never leaves its call; if it did, it would go no further.
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::GivenUp);
        assert!(!made.load(Ordering::Relaxed));

        // Given up first: the crash guard is told so, and leaves the accounting alone.
        let (calls, driver, made) = scene();
        let thread = worker(&calls, &driver, &made, began, Some(4));
        let found = looks(&calls, began, 0..=3600, ROOMY, free, stands, level);
        assert!(matches!(found, Some((300, Found::NeverDone { worker: 4, .. }))), "{found:?}");
        assert!(calls.gone(4));
        assert!(!calls.gone(5), "another worker's call is not this one's");
        driver.give_in();
        assert_eq!(thread.join().unwrap(), Left::GivenUp);
        assert!(!made.load(Ordering::Relaxed));
    }

    #[test]
    fn a_worker_is_one_only_while_its_mark_lives() {
        assert_eq!(WORKER.get(), None);
        {
            let _mark = as_worker(9);
            assert_eq!(WORKER.get(), Some(9));
        }
        assert_eq!(WORKER.get(), None);
    }
}
