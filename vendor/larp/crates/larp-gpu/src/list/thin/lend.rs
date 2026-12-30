//! A thread of ours that translates a list a title thread waits for runs
//! at that thread's priority until it lets the list go
//! (`LARP_LEND_PRIORITY`, on).
//!
//! The threads that translate lists run at normal priority; a thread of the
//! title may run above it. Windows does not raise a thread that another
//! waits for. On a processor that is full, a translating thread then stands
//! behind every thread of the title's priority, the one that waits for it
//! among them, and the frame waits as long.
//!
//! The waiter lends: before it sleeps it raises the thread that has its list
//! to its own priority, up to [`MOST`]. The translating thread goes back to
//! the priority it started with when it lets the list go.
//!
//! What a translating thread has and owes is one [`Loan`] behind one short
//! lock. The thread takes and lets go of a list under it, and a waiter
//! raises under it, so a raise reaches a thread only while it has that very
//! list: a thread with no list or with another one is never raised. Two
//! waiters leave the higher of their two priorities whichever comes first.
//! Only a raise the system made is owed, and a give-back the system refused
//! stays owed and is tried again with the next list taken and let go.
//!
//! Nobody who has the list is missed. A thread takes a list from the queue
//! and says so here under the queue's lock, so whoever finds the list gone
//! from the queue finds its thread. And the waiter asks under the lock of
//! the recording: a thread that takes the list after that needs this lock
//! for its first chunk and wakes the waiter there, which asks again.
//!
//! And one thread at a time has a list. A list is named by the address of
//! its recording, which the waiter and the translating thread each hold, so
//! one address is one recording for as long as either looks at it. But the
//! same recording comes back to the queue when more of it is handed over,
//! and may go to another thread then. So a thread that has run out of
//! chunks lets the list go here ([`lets_go_of`]) under the recording's lock
//! and before the recording says that nobody has it: only after that can it
//! be queued again. A waiter, which asks under that same lock, finds the
//! thread that still has the list, or nobody yet, and never the one that
//! has left.
//!
//! The locks, outermost first: the queue's or the recording's, then a
//! thread's state here. Nothing takes one of those two under a state.
//!
//! What is not held: Windows' answer. A give-back it refuses leaves the
//! thread raised while it has no list, until its next list is taken; the
//! log says so once.
//!
//! The same principle is in Mandy and in the VODKA line of forks (OreoFR,
//! InternalEXE, Sanjxz; GPL-3.0-or-later). No code was taken.

use std::cell::Cell;
use std::sync::atomic::{
    AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, GetThreadPriority, OpenThread, SetThreadPriority, THREAD_PRIORITY,
    THREAD_PRIORITY_HIGHEST, THREAD_SET_INFORMATION,
};

use super::held;

/// The highest priority lent: a waiter above it (time critical) lends this.
const MOST: i32 = THREAD_PRIORITY_HIGHEST.0;
/// What `GetThreadPriority` gives when it fails.
const NO_PRIORITY: i32 = 0x7FFF_FFFF;

/// The priority a thread at `now` is raised to for a waiter at `waiter`, if
/// any: the waiter's, up to [`MOST`], and only above where the thread is.
fn raised(waiter: i32, now: i32) -> Option<i32> {
    if waiter == NO_PRIORITY {
        return None;
    }
    let to = waiter.min(MOST);
    (to > now).then_some(to)
}

/// What one translating thread has and owes. No call of the system is in
/// it: each step gets `set`, which asks the system for a priority of the
/// thread and says whether it gave it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Loan {
    /// The list the thread translates now, as the address of its recording
    /// (0: none).
    list: usize,
    /// The priority the thread started with.
    base: i32,
    /// The priority a waiter raised it to and it has not given back.
    lent: Option<i32>,
}

impl Loan {
    const fn new(base: i32) -> Self {
        Self { list: 0, base, lent: None }
    }

    /// The thread takes `list`, in place of the one it had if it had one.
    /// What it was lent for that one, or still owes from one before (a
    /// give-back the system refused), it gives back first.
    fn takes(&mut self, list: usize, set: impl FnOnce(i32) -> bool) {
        self.gives_back(set);
        self.list = list;
    }

    /// A thread at priority `waiter` is about to sleep for `list`: the
    /// thread is raised if it has that list now and runs lower. Whether it
    /// was raised.
    fn asked(&mut self, list: usize, waiter: i32, set: impl FnOnce(i32) -> bool) -> bool {
        // No list, or another by now: nothing of this waiter's is with it.
        if list == 0 || self.list != list {
            return false;
        }
        // Above what it runs at, a loan of another waiter included: a loan
        // is never lowered.
        let Some(to) = raised(waiter, self.lent.unwrap_or(self.base)) else { return false };
        // Only a raise the system made is owed back.
        if !set(to) {
            return false;
        }
        self.lent = Some(to);
        true
    }

    /// The thread lets its list go, and gives back what it was lent.
    fn lets_go(&mut self, set: impl FnOnce(i32) -> bool) {
        self.list = 0;
        self.gives_back(set);
    }

    /// The thread is done with `list`: it lets its list go if that is the
    /// one it has. (A thread may translate a second list to its end while
    /// it has one: that leaves the first and its loan as they are.)
    fn lets_go_of(&mut self, list: usize, set: impl FnOnce(i32) -> bool) {
        if list != 0 && self.list == list {
            self.lets_go(set);
        }
    }

    /// Back to its own priority, if it was raised. A give-back the system
    /// refuses stays owed.
    fn gives_back(&mut self, set: impl FnOnce(i32) -> bool) {
        if self.lent.is_some() && set(self.base) {
            self.lent = None;
        }
    }
}

/// One translating thread, as the waiters see it.
struct Translator {
    /// The list it has, for a look without the lock (0: none, or nothing is
    /// lent to this thread). [`State::loan`] under the lock decides.
    list: AtomicUsize,
    state: Mutex<State>,
}

struct State {
    loan: Loan,
    /// A handle of the thread that may set its priority (0: none).
    handle: usize,
}

static TRANSLATORS: [Translator; super::MOST_THREADS] = [const {
    Translator { list: AtomicUsize::new(0), state: Mutex::new(State { loan: Loan::new(0), handle: 0 }) }
}; super::MOST_THREADS];
/// Times a waiter raised a translating thread.
static LENT: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// The calling thread's place among [`TRANSLATORS`], if it is a
    /// translating thread a priority can be lent to.
    static MINE: Cell<Option<usize>> = const { Cell::new(None) };
}

/// The calling thread's own entry, if it is such a thread.
fn my_own() -> Option<&'static Translator> {
    TRANSLATORS.get(MINE.get()?)
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::asked("LARP_LEND_PRIORITY") != Some(false))
}

/// The calling thread at priority `to`, if the system gives it.
fn set_mine(to: i32) -> bool {
    // SAFETY: the calling thread's pseudo handle.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY(to)) }.is_ok()
}

/// Translating thread `i` begins: called by it, once. With the switch off
/// no handle is opened, and the other functions here do nothing. Nor do
/// they on a thread that has not been here.
pub(super) fn started(i: usize) {
    if !on() {
        return;
    }
    let Some(me) = TRANSLATORS.get(i) else { return };
    // SAFETY: the calling thread's pseudo handle.
    let base = unsafe { GetThreadPriority(GetCurrentThread()) };
    if base == NO_PRIORITY {
        tracing::debug!(thread = i, "deferred lists: a translating thread's priority is not known; none is lent to it");
        return;
    }
    // SAFETY: the calling thread's own id. The handle is kept for as long as
    // the process runs, as the thread is.
    match unsafe { OpenThread(THREAD_SET_INFORMATION, false, GetCurrentThreadId()) } {
        Ok(handle) => {
            *held(&me.state) = State { loan: Loan::new(base), handle: handle.0 as usize };
            MINE.set(Some(i));
        }
        Err(e) => tracing::debug!(
            thread = i,
            error = %e,
            "deferred lists: no handle of a translating thread; no priority is lent to it"
        ),
    }
}

/// The calling translating thread takes the list whose recording is at
/// `list`. Called under the lock of the queue it took the list from, so a
/// thread that finds the list gone from the queue finds who has it.
pub(super) fn takes(list: usize) {
    let Some(me) = my_own() else { return };
    let mut state = held(&me.state);
    // (A call of the system here only after a give-back it refused.)
    state.loan.takes(list, set_mine);
    // Release: a waiter that sees the list here asks under the lock.
    me.list.store(list, Release);
}

/// The calling thread has no chunk left of the list whose recording is at
/// `list`: if it is a translating thread and that is the list it has, it
/// lets the list go and goes back to its own priority. Called under the
/// recording's lock, before the recording says that no thread has it: from
/// then on the list may be queued again and go to another thread, and a
/// waiter must not find this one for it.
pub(super) fn lets_go_of(list: usize) {
    let Some(me) = my_own() else { return };
    let mut state = held(&me.state);
    if state.loan.list != list {
        return;
    }
    me.list.store(0, Release);
    state.loan.lets_go_of(list, set_mine);
    still_owed(&state.loan);
}

/// The calling translating thread has no list any more, whichever way it
/// came out of the last one: it goes back to its own priority if a waiter
/// raised it.
pub(super) fn lets_go() {
    let Some(me) = my_own() else { return };
    let mut state = held(&me.state);
    me.list.store(0, Release);
    state.loan.lets_go(set_mine);
    still_owed(&state.loan);
}

/// Says once that a thread with no list is still raised, which it is only
/// when the system refused the give-back.
fn still_owed(loan: &Loan) {
    static SAID: std::sync::Once = std::sync::Once::new();
    if let Some(lent) = loan.lent {
        SAID.call_once(|| {
            tracing::debug!(
                lent,
                own = loan.base,
                "deferred lists: Windows refused to give a translating thread its own priority back; it stays raised \
                 until its next list, when that is tried again (said once)"
            );
        });
    }
}

/// The calling thread is about to wait for the list whose recording is at
/// `list`: the translating thread that has it runs at the caller's priority
/// until it lets the list go, if that is higher than what it runs at.
pub(super) fn to_the_one_with(list: usize) {
    if !on() {
        return;
    }
    let Some(translator) = TRANSLATORS.iter().find(|t| t.list.load(Acquire) == list) else { return };
    // SAFETY: the calling thread's pseudo handle.
    let waiter = unsafe { GetThreadPriority(GetCurrentThread()) };
    // The thread takes and lets go under this lock: it is raised with the
    // list still its own, or not at all.
    let mut state = held(&translator.state);
    let handle = HANDLE(state.handle as _);
    // SAFETY: a handle `started` opened and nothing closes.
    let lent = state.loan.asked(list, waiter, |to| unsafe { SetThreadPriority(handle, THREAD_PRIORITY(to)) }.is_ok());
    drop(state);
    if lent && LENT.fetch_add(1, Relaxed) == 0 {
        tracing::debug!(
            waiter,
            "deferred lists: a translating thread runs at the priority of the thread that waits for its list (said \
             once; LARP_LEND_PRIORITY)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::{
        THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_NORMAL, THREAD_PRIORITY_TIME_CRITICAL,
    };

    const NORMAL: i32 = 0;
    const ABOVE: i32 = 1;
    const HIGHEST: i32 = 2;
    const CRITICAL: i32 = THREAD_PRIORITY_TIME_CRITICAL.0;
    const A: usize = 0xA000;
    const B: usize = 0xB000;

    #[test]
    fn only_a_higher_waiter_raises_and_never_past_the_most() {
        assert_eq!(raised(ABOVE, NORMAL), Some(ABOVE));
        assert_eq!(raised(HIGHEST, ABOVE), Some(HIGHEST));
        assert_eq!(raised(CRITICAL, NORMAL), Some(MOST));
        // As high or higher already: left where it is.
        assert_eq!(raised(NORMAL, NORMAL), None);
        assert_eq!(raised(ABOVE, HIGHEST), None);
        assert_eq!(raised(CRITICAL, HIGHEST), None);
        assert_eq!(raised(-1, NORMAL), None);
        assert_eq!(raised(NO_PRIORITY, NORMAL), None);
    }

    /// The system as the steps of a [`Loan`] see it: the thread's priority,
    /// and whether the next call is refused.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct System {
        priority: i32,
        refuses: bool,
        /// The last give-back was refused.
        owed: bool,
    }

    impl System {
        const fn new() -> Self {
            Self { priority: NORMAL, refuses: false, owed: false }
        }

        fn set(&mut self) -> impl FnOnce(i32) -> bool + '_ {
            move |to| {
                let done = !std::mem::take(&mut self.refuses);
                if done {
                    self.priority = to;
                }
                if to == NORMAL {
                    self.owed = !done;
                }
                done
            }
        }
    }

    /// Two waiters for one list leave the thread at the higher of their
    /// priorities, whichever asks first, and it is back at its own when it
    /// lets the list go.
    #[test]
    fn two_waiters_in_either_order_leave_the_higher_loan() {
        for order in [[HIGHEST, ABOVE], [ABOVE, HIGHEST]] {
            let (mut loan, mut system) = (Loan::new(NORMAL), System::new());
            loan.takes(A, system.set());
            let lent = order.map(|waiter| loan.asked(A, waiter, system.set()));
            // The lower one raises only where it comes first.
            assert_eq!(lent, [true, order[0] == ABOVE], "{order:?}");
            assert_eq!((system.priority, loan.lent), (HIGHEST, Some(HIGHEST)), "{order:?}");
            // One at the same priority, or a lower one, changes nothing.
            assert!(!loan.asked(A, HIGHEST, system.set()) && !loan.asked(A, NORMAL, system.set()));
            assert_eq!(system.priority, HIGHEST);
            loan.lets_go(system.set());
            assert_eq!((system.priority, loan), (NORMAL, Loan::new(NORMAL)), "{order:?}");
        }
        // A waiter above the most lends the most.
        let (mut loan, mut system) = (Loan::new(NORMAL), System::new());
        loan.takes(A, system.set());
        assert!(loan.asked(A, CRITICAL, system.set()));
        assert_eq!(system.priority, MOST);
    }

    /// A waiter whose list the thread does not have raises nothing: not a
    /// thread that never had it, not one that let it go and has no next
    /// list, not one that has another list by now. A thread that took the
    /// same list again has what the waiter waits for.
    #[test]
    fn a_thread_without_the_waiters_list_is_not_raised() {
        let (mut loan, mut system) = (Loan::new(NORMAL), System::new());
        assert!(!loan.asked(A, HIGHEST, system.set()));
        assert!(!loan.asked(0, HIGHEST, system.set()));
        loan.takes(A, system.set());
        assert!(loan.asked(A, ABOVE, system.set()));
        // It lets the list go, and no list follows: at its own priority,
        // and a waiter that still names the list changes nothing.
        loan.lets_go(system.set());
        assert_eq!((system.priority, loan), (NORMAL, Loan::new(NORMAL)));
        assert!(!loan.asked(A, HIGHEST, system.set()));
        assert!(!loan.asked(0, HIGHEST, system.set()));
        assert_eq!((system.priority, loan), (NORMAL, Loan::new(NORMAL)));
        // Another list: the waiter for the first one is too late.
        loan.takes(B, system.set());
        assert!(!loan.asked(A, HIGHEST, system.set()));
        assert_eq!((system.priority, loan.lent), (NORMAL, None));
        loan.lets_go(system.set());
        // The first list again (it came back to the queue).
        loan.takes(A, system.set());
        assert!(loan.asked(A, HIGHEST, system.set()));
        assert_eq!(system.priority, HIGHEST);
        loan.lets_go(system.set());
        assert_eq!((system.priority, loan), (NORMAL, Loan::new(NORMAL)));
    }

    /// A give-back the system refuses stays owed and is tried again when the
    /// thread takes its next list and when it lets that one go; a waiter
    /// meanwhile neither lowers what the thread runs at nor loses its own
    /// raise. A raise the system refuses is not owed.
    #[test]
    fn a_refused_give_back_is_owed_until_the_system_takes_it() {
        let (mut loan, mut system) = (Loan::new(NORMAL), System::new());
        loan.takes(A, system.set());
        assert!(loan.asked(A, ABOVE, system.set()));
        system.refuses = true;
        loan.lets_go(system.set());
        assert_eq!((system.priority, loan.list, loan.lent), (ABOVE, 0, Some(ABOVE)));
        // Still raised and with no list: nobody raises it further.
        assert!(!loan.asked(A, HIGHEST, system.set()));
        // The next list: refused once more, and the thread runs it raised.
        system.refuses = true;
        loan.takes(B, system.set());
        assert_eq!((system.priority, loan.lent), (ABOVE, Some(ABOVE)));
        // A waiter no higher than that changes nothing; a higher one raises.
        assert!(!loan.asked(B, ABOVE, system.set()));
        assert!(loan.asked(B, HIGHEST, system.set()));
        assert_eq!((system.priority, loan.lent), (HIGHEST, Some(HIGHEST)));
        // Now the system takes the give-back: all of it, down to its own.
        loan.lets_go(system.set());
        assert_eq!((system.priority, loan), (NORMAL, Loan::new(NORMAL)));

        // Owed from one list, given back when the next is taken.
        loan.takes(A, system.set());
        assert!(loan.asked(A, ABOVE, system.set()));
        system.refuses = true;
        loan.lets_go(system.set());
        loan.takes(B, system.set());
        assert_eq!((system.priority, loan.lent), (NORMAL, None));
        loan.lets_go(system.set());

        // A raise the system refused: nothing is owed, nothing is given back.
        loan.takes(A, system.set());
        system.refuses = true;
        assert!(!loan.asked(A, HIGHEST, system.set()));
        assert_eq!((system.priority, loan.lent), (NORMAL, None));
        // (Nothing to give back: the system is not asked at all.)
        system.refuses = true;
        loan.lets_go(system.set());
        assert!(system.refuses);
    }

    /// A list that came back to the queue goes to another thread. The thread
    /// that had it lets it go before the list can be queued again, so at
    /// every step at most one thread has it, and a waiter raises the new
    /// thread and never the one that left. What the old thread does
    /// afterwards changes nothing for the new one.
    #[test]
    fn a_list_that_changes_threads_is_one_threads_at_every_step() {
        let mut loans = [Loan::new(NORMAL); 2];
        let mut systems = [System::new(); 2];
        let with_it = |loans: &[Loan; 2]| loans.iter().filter(|loan| loan.list == A).count();
        // A waiter that asks every thread, in whichever order it meets them.
        let asked = |loans: &mut [Loan; 2], systems: &mut [System; 2], waiter: i32| {
            [0, 1].map(|i| loans[i].asked(A, waiter, systems[i].set()))
        };

        loans[0].takes(A, systems[0].set());
        assert_eq!(asked(&mut loans, &mut systems, ABOVE), [true, false]);
        // The first thread has no chunk left: it lets the list go, and only
        // then can the list be queued again and taken by the second.
        loans[0].lets_go_of(A, systems[0].set());
        assert_eq!((with_it(&loans), systems[0].priority), (0, NORMAL));
        assert_eq!(asked(&mut loans, &mut systems, HIGHEST), [false, false]);
        loans[1].takes(A, systems[1].set());
        assert_eq!(with_it(&loans), 1);
        assert_eq!(asked(&mut loans, &mut systems, HIGHEST), [false, true]);
        assert_eq!(systems.map(|system| system.priority), [NORMAL, HIGHEST]);
        // The first thread comes to the end of its round, and takes another
        // list: the second keeps the list and its loan.
        loans[0].lets_go(systems[0].set());
        loans[0].takes(B, systems[0].set());
        loans[0].lets_go_of(A, systems[0].set());
        assert_eq!((loans[0].list, loans[1].list, loans[1].lent), (B, A, Some(HIGHEST)));
        assert_eq!(asked(&mut loans, &mut systems, HIGHEST), [false, false]);
        assert_eq!(systems.map(|system| system.priority), [NORMAL, HIGHEST]);
        loans[1].lets_go_of(A, systems[1].set());
        assert_eq!((with_it(&loans), systems[1].priority), (0, NORMAL));
    }

    /// A thread that translates a second list to its end while it has one
    /// keeps the first and what it was lent for it.
    #[test]
    fn the_end_of_another_list_leaves_the_threads_own_and_its_loan() {
        let (mut loan, mut system) = (Loan::new(NORMAL), System::new());
        loan.takes(A, system.set());
        assert!(loan.asked(A, ABOVE, system.set()));
        loan.lets_go_of(B, system.set());
        loan.lets_go_of(0, system.set());
        assert_eq!((loan.list, loan.lent, system.priority), (A, Some(ABOVE), ABOVE));
        loan.lets_go_of(A, system.set());
        assert_eq!((loan, system.priority), (Loan::new(NORMAL), NORMAL));
        // With no list, nothing is let go either.
        loan.lets_go_of(0, system.set());
        assert_eq!(loan, Loan::new(NORMAL));
    }

    /// One step of a thread, a waiter or the system.
    #[derive(Debug, Clone, Copy)]
    enum Step {
        Takes(usize),
        LetsGo,
        LetsGoOf(usize),
        Asked(usize, i32),
        /// The system refuses the next call.
        Refuses,
    }

    /// Every order of up to `left` more steps from `loan` and `system`,
    /// where the thread lets go only of a list it has. After each step: the
    /// loan says what the thread runs at; a waiter never lowers it, never
    /// raises it past the most, and changes nothing unless the thread has
    /// its list; and a thread with no list, or with one it has just taken,
    /// is at its own priority unless the system refused the last give-back.
    fn walk(loan: Loan, system: System, left: u32, path: &mut Vec<Step>, walked: &mut u64) {
        const STEPS: [Step; 11] = [
            Step::Takes(A),
            Step::Takes(B),
            Step::LetsGo,
            Step::LetsGoOf(A),
            Step::LetsGoOf(B),
            Step::Asked(A, ABOVE),
            Step::Asked(A, HIGHEST),
            Step::Asked(A, CRITICAL),
            Step::Asked(B, ABOVE),
            Step::Asked(B, NORMAL),
            Step::Refuses,
        ];
        *walked += 1;
        if left == 0 {
            return;
        }
        for step in STEPS {
            let (mut after, mut then) = (loan, system);
            match step {
                Step::LetsGo if loan.list == 0 => continue,
                Step::Refuses if system.refuses => continue,
                Step::Takes(list) => after.takes(list, then.set()),
                Step::LetsGo => after.lets_go(then.set()),
                Step::LetsGoOf(list) => {
                    after.lets_go_of(list, then.set());
                    // Only the list it has is let go.
                    assert_eq!(after.list, if list == loan.list { 0 } else { loan.list }, "{path:?} {step:?}");
                }
                Step::Asked(list, waiter) => {
                    let lent = after.asked(list, waiter, then.set());
                    assert!(then.priority >= system.priority, "lowered by a waiter: {path:?} {step:?}");
                    if list != loan.list {
                        let same = then.priority == system.priority;
                        assert!(!lent && same, "raised without the list: {path:?} {step:?}");
                    }
                }
                Step::Refuses => then.refuses = true,
            }
            path.push(step);
            assert_eq!(then.priority, after.lent.unwrap_or(after.base), "{path:?}");
            assert!(then.priority <= MOST && then.priority >= NORMAL, "{path:?}");
            if (after.list == 0 || matches!(step, Step::Takes(_))) && !then.owed {
                assert_eq!((then.priority, after.lent), (NORMAL, None), "raised with no waiter: {path:?}");
            }
            walk(after, then, left - 1, path, walked);
            path.pop();
        }
    }

    #[test]
    fn no_order_of_steps_leaves_a_thread_raised_without_a_list_or_lowers_a_loan() {
        let mut walked = 0;
        walk(Loan::new(NORMAL), System::new(), 6, &mut Vec::new(), &mut walked);
        assert!(walked > 100_000, "{walked}");
    }

    /// The calling thread's priority.
    fn mine() -> i32 {
        // SAFETY: the calling thread's pseudo handle.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    /// The calling thread at `priority`.
    fn at(priority: THREAD_PRIORITY) {
        // SAFETY: the calling thread's pseudo handle.
        unsafe { SetThreadPriority(GetCurrentThread(), priority) }.unwrap();
    }

    /// With real threads: a translating thread with a list is raised to its
    /// waiter's priority and has its own back when it lets the list go;
    /// without the list, or for a waiter no higher than it, nothing changes.
    #[test]
    fn a_waiter_lends_and_the_thread_takes_its_own_back() {
        // (Wine keeps a thread's priority only where the system lets it.)
        if crate::host::on_wine() {
            return;
        }
        // The last slot: no translating thread of another test has it.
        const I: usize = super::super::MOST_THREADS - 1;
        const LIST: usize = 0x1157_0000;
        let (go, went) = (std::sync::Barrier::new(2), std::sync::Barrier::new(2));
        std::thread::scope(|scope| {
            let translator = scope.spawn(|| {
                started(I);
                let mut seen = vec![mine()];
                for takes_it in [false, true, true] {
                    if takes_it {
                        takes(LIST);
                    }
                    go.wait();
                    // The waiter has done what it does.
                    went.wait();
                    seen.push(mine());
                    lets_go();
                    seen.push(mine());
                }
                seen
            });
            let waiter = scope.spawn(|| {
                for priority in [THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_NORMAL] {
                    go.wait();
                    at(priority);
                    to_the_one_with(LIST);
                    went.wait();
                }
            });
            waiter.join().unwrap();
            // No list: not raised. The list and a higher waiter: raised, then
            // its own again. A waiter at its own priority: not touched.
            assert_eq!(translator.join().unwrap(), [NORMAL, NORMAL, NORMAL, ABOVE, NORMAL, NORMAL, NORMAL]);
        });
    }

    /// With real threads: two waiters leave the higher priority in either
    /// order, and a waiter for a list the thread has let go, or for another
    /// than the one it has, does not reach it.
    #[test]
    fn real_waiters_in_either_order_and_one_that_comes_too_late() {
        if crate::host::on_wine() {
            return;
        }
        // A slot no translating thread of another test has.
        const I: usize = super::super::MOST_THREADS - 2;
        const LIST: usize = 0x1157_1000;
        const NEXT: usize = 0x1157_2000;
        let (go, went) = (std::sync::Barrier::new(2), std::sync::Barrier::new(2));
        std::thread::scope(|scope| {
            let translator = scope.spawn(|| {
                started(I);
                let mut seen = Vec::new();
                for list in [LIST, LIST, 0, NEXT] {
                    if list != 0 {
                        takes(list);
                    }
                    go.wait();
                    // The waiters have done what they do.
                    went.wait();
                    seen.push(mine());
                    if list != 0 {
                        lets_go();
                    }
                    seen.push(mine());
                }
                seen
            });
            let highest = THREAD_PRIORITY_HIGHEST;
            let above = THREAD_PRIORITY_ABOVE_NORMAL;
            // Each round: the waiters' priorities, one after the other, all
            // of them waiting for LIST.
            for waiters in [[highest, above], [above, highest], [highest, highest], [highest, above]] {
                go.wait();
                for priority in waiters {
                    scope
                        .spawn(move || {
                            at(priority);
                            to_the_one_with(LIST);
                        })
                        .join()
                        .unwrap();
                }
                went.wait();
            }
            // With LIST: highest in either order, and its own after it. With
            // no list, and with the next one: never raised by a waiter for
            // LIST.
            let seen = translator.join().unwrap();
            assert_eq!(seen, [HIGHEST, NORMAL, HIGHEST, NORMAL, NORMAL, NORMAL, NORMAL, NORMAL]);
        });
    }
}
