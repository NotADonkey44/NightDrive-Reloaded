//! The frame pacer's wait for a picture's time (`LARP_FG_EXACT_WAIT`, on
//! unless an off word turns it off).
//!
//! The pacer shows each picture that waits at a time of its own, a step
//! after the one before. It waited for that time on its condition variable.
//! Windows counts such a timeout in whole milliseconds, rounded up, and ends
//! it on a tick of the system timer; and a thread that a timeout wakes gets
//! no lift in rank, so on a processor the title keeps busy it runs after the
//! title's threads. Each picture was then shown late by a part of a
//! millisecond to several, a different part each time, which at 3x and more
//! is a large share of a step.
//!
//! Here the pacer waits on a timer of its own that Windows keeps to about
//! half a millisecond whatever the system timer's tick, beside the event
//! that every new present signals ([`super::wake_pacer`]), for all of the
//! time but the last [`AWAKE`]; those it stays awake for, with an eye on
//! the event. While it has the timer its thread runs one rank above normal
//! ([`raise`]): it has a short list and a present to do for each picture,
//! and nothing between them.
//!
//! The times this is about are those at which a waiting picture is taken up
//! to be shown. When the screen shows it is the card's and the system's
//! matter after that, and is not measured here.
//!
//! Nothing here runs unless frames are generated on the layer's own path:
//! the pacer's thread is made with the first of them, and the timer and the
//! rank with the thread. The thread stays for the rest of the run. While
//! frame generation is off it sleeps on its condition variable with no time
//! set, until a frame is generated again, and its rank moves nothing while
//! it sleeps. While the mid-frame pacer watches the card finish pictures
//! the thread wakes every half millisecond on the condition variable, as
//! before, for a look that takes microseconds; it has the raised rank then
//! too.
//!
//! A timer that cannot be made leaves the wait and the rank as they were.
//! One that cannot be set or waited on, or does not signal within its time
//! and [`GUARD_MS`] more, is given up, and so is it when the event cannot
//! be asked in the part awake: the wait goes on on the condition variable,
//! and the thread is given the rank again that it had before, as far as
//! Windows lets it ([`put_back`]). Each is said once.
//!
//! Under Wine the wait stays as it was: the rounding and the tick are those
//! of Windows' own condition variable, and Wine's is not known to have them.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentThread, GetThreadPriority,
    SetThreadPriority, SetWaitableTimer, THREAD_PRIORITY, THREAD_PRIORITY_ABOVE_NORMAL, WaitForMultipleObjects,
    WaitForSingleObject,
};

/// The last part of a wait, which the thread stays awake for: what the
/// timer's own wake may be late by on a quiet processor
/// (`the_pacers_wait_on_this_pc`).
pub(super) const AWAKE: Duration = Duration::from_micros(300);

/// What a wait on the timer may take longer than asked before the timer is
/// given up for good, so that one Windows never signals holds one picture
/// for this long once, and none after it.
const GUARD_MS: u32 = 10;

/// `TIMER_MODIFY_STATE | SYNCHRONIZE`: to set the timer and to wait on it.
const TIMER_RIGHTS: u32 = 0x0002 | 0x0010_0000;

/// Whether the pacer waits this way; read once.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| value(std::env::var_os("LARP_FG_EXACT_WAIT").as_deref()))
}

/// [`on`] of a value already read.
fn value(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_FG_EXACT_WAIT", value).unwrap_or(true)
}

/// How a wait ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Woke {
    /// The time has come.
    Time,
    /// The event was signalled first: there is something new to look at.
    Asked,
    /// The timer ended early twice and more than [`AWAKE`] is left: the rest
    /// is the caller's to wait for, on the condition variable.
    Early,
    /// The timer could not be set or waited on, or did not signal within its
    /// time and the guard, or the event could not be asked: the timer is not
    /// to be used again.
    Failed,
}

/// What is left of a wait of `left`, in the order it is done: on the timer
/// (none where the time is as good as here), then awake.
pub(super) fn parts(left: Duration) -> (Option<Duration>, Duration) {
    match left.checked_sub(AWAKE) {
        Some(timer) if !timer.is_zero() => (Some(timer), AWAKE),
        _ => (None, left),
    }
}

/// A relative due time for `SetWaitableTimer` (negative, in 100 ns, rounded
/// up) and the wait's own limit in milliseconds; none for no time at all or
/// one too long to count.
fn request(wait: Duration) -> Option<(i64, u32)> {
    let ticks = i64::try_from(wait.as_nanos().div_ceil(100)).ok()?;
    let limit = u32::try_from(wait.as_nanos().div_ceil(1_000_000)).ok()?.checked_add(GUARD_MS)?;
    (ticks != 0 && limit != u32::MAX).then_some((-ticks, limit))
}

/// The pacer's timer: one, made by its thread and used and let go by it
/// alone, with the thread's rank raised for as long as the timer is there
/// (its way back: [`put_back`]).
pub(super) struct Exact {
    timer: OwnedHandle,
    /// The rank the thread had, where it was raised ([`raise`]).
    rank_before: Option<i32>,
}

impl Exact {
    /// None under Wine; none where the switch is off, or Windows has no such
    /// timer (before Windows 10 1803), said once. The thread's rank is
    /// raised only once the timer is there.
    pub(super) fn new() -> Option<Exact> {
        Self::make(true)
    }

    /// [`Exact::new`]; `ranked`: with the thread's rank raised.
    fn make(ranked: bool) -> Option<Exact> {
        if crate::host::on_wine() {
            return None;
        }
        if !on() {
            tracing::info!("frame generation: the pacer waits for a picture's time as before (LARP_FG_EXACT_WAIT=0)");
            return None;
        }
        // SAFETY: an unnamed timer of our own with default security.
        match unsafe { CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_RIGHTS) } {
            Ok(raw) => {
                // SAFETY: a handle just made, with this one owner.
                let timer = unsafe { OwnedHandle::from_raw_handle(raw.0) };
                Some(Exact { timer, rank_before: if ranked { raise() } else { None } })
            }
            Err(error) => {
                tracing::warn!(%error, "frame generation: no high-resolution timer; the pacer waits for a picture's time as before");
                None
            }
        }
    }

    fn sleep(&self, timer: Duration, wake: HANDLE) -> Option<Slept> {
        let (due, limit) = request(timer)?;
        let handles = [wake, self.handle()];
        // SAFETY: our timer and a live event. The due time is copied, no period, no routine.
        unsafe {
            SetWaitableTimer(self.handle(), &due, 0, None, None, false).ok()?;
            slept(WaitForMultipleObjects(&handles, false, limit).0)
        }
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.timer.as_raw_handle())
    }

    /// Waits until `at`, or until `wake` is signalled. The caller holds no
    /// lock. A wake consumes the event's signal, as the pacer's other waits
    /// on it do.
    pub(super) fn wait(&self, at: Instant, wake: HANDLE) -> Woke {
        wait_with(
            at,
            Instant::now,
            |timer| self.sleep(timer, wake),
            // SAFETY: the live event; nothing is waited for.
            || polled(unsafe { WaitForSingleObject(wake, 0) }.0),
            std::hint::spin_loop,
        )
    }
}

impl Drop for Exact {
    /// The rank from before is asked back with the timer's end. (The thread
    /// that made the timer is the one that lets go of it.)
    fn drop(&mut self) {
        if let Some(before) = self.rank_before {
            // SAFETY: the calling thread's own pseudo handle.
            put_back(before, |rank| unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY(rank)) });
        }
    }
}

/// Gives the pacer's thread the rank `before` again through `set`, as far as
/// Windows lets it: a refusal is said, and the thread keeps the raised rank
/// for the rest of the run. Whether it was put back.
fn put_back(before: i32, set: impl FnOnce(i32) -> windows::core::Result<()>) -> bool {
    match set(before) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(
                %error,
                "frame generation: the pacer's thread keeps its raised rank; the rank it had could not be put back"
            );
            false
        }
    }
}

/// Whether the wait until `at` is the one whose rest the timer left to the
/// condition variable ([`Woke::Early`]; `rest` has that wait's time). Asked
/// once before each wait, and what was kept is forgotten with it: the rest
/// is of that one wait, and a wait for another time is on the timer again,
/// also where the first was never waited out because its time had come.
pub(super) fn rest_is_of(rest: &mut Option<Instant>, at: Instant) -> bool {
    rest.take() == Some(at)
}

/// How the timer's part of a wait ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slept {
    Time,
    Asked,
}

/// How a wait on the event and the timer, in that order, ended, by what
/// `WaitForMultipleObjects` returned. None: by neither of them. That is a
/// wait that failed, and it is `WAIT_TIMEOUT` too: the wait's limit is the
/// timer's time and [`GUARD_MS`] more, so the timer did not signal when it
/// had to.
fn slept(returned: u32) -> Option<Slept> {
    match returned.checked_sub(WAIT_OBJECT_0.0) {
        Some(0) => Some(Slept::Asked),
        Some(1) => Some(Slept::Time),
        _ => None,
    }
}

/// Whether the event is signalled, by what a `WaitForSingleObject` that
/// waits for nothing returned. None: it could not say (`WAIT_FAILED`, or
/// anything else), and that is a wait that failed.
fn polled(returned: u32) -> Option<bool> {
    match returned {
        r if r == WAIT_OBJECT_0.0 => Some(true),
        r if r == WAIT_TIMEOUT.0 => Some(false),
        _ => None,
    }
}

/// [`Exact::wait`] on its parts: `sleep` waits on the timer for the time it
/// is given (none: it failed), `asked` says whether the event is signalled
/// now (none: it could not be asked), `idle` passes a moment awake.
fn wait_with(
    at: Instant,
    mut now: impl FnMut() -> Instant,
    mut sleep: impl FnMut(Duration) -> Option<Slept>,
    mut asked: impl FnMut() -> Option<bool>,
    mut idle: impl FnMut(),
) -> Woke {
    // Twice at most: a timer that came early by more than the part awake is
    // set again for the rest.
    for _ in 0..2 {
        let (Some(timer), _) = parts(at.saturating_duration_since(now())) else { break };
        match sleep(timer) {
            Some(Slept::Time) => {}
            Some(Slept::Asked) => return Woke::Asked,
            None => return Woke::Failed,
        }
    }
    // Awake for the last part and never for more than that, and not past a
    // new present.
    if at.saturating_duration_since(now()) > AWAKE {
        return Woke::Early;
    }
    while now() < at {
        match asked() {
            Some(false) => idle(),
            Some(true) => return Woke::Asked,
            None => return Woke::Failed,
        }
    }
    Woke::Time
}

/// What `GetThreadPriority` returns where it cannot say
/// (`THREAD_PRIORITY_ERROR_RETURN`).
const NO_RANK: i32 = i32::MAX;

/// Puts the calling thread, the pacer's, one rank above normal and says the
/// rank it had. None where it is left as it is: its rank could not be read
/// or set (said), or is that high already. Not called under Wine
/// ([`Exact::make`]), where a thread's rank needs rights most players'
/// systems do not give.
fn raise() -> Option<i32> {
    // SAFETY: the calling thread's own pseudo handle.
    let before = unsafe { GetThreadPriority(GetCurrentThread()) };
    if before == NO_RANK || before >= THREAD_PRIORITY_ABOVE_NORMAL.0 {
        return None;
    }
    // SAFETY: as above.
    match unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) } {
        Ok(()) => Some(before),
        Err(error) => {
            tracing::warn!(%error, "frame generation: the pacer's thread stays at the rank it has");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn the_exact_wait_is_on_until_an_off_word_turns_it_off() {
        let on = |v: Option<&str>| value(v.map(std::ffi::OsStr::new));
        for keeps in [None, Some(""), Some("sometimes"), Some("1")] {
            assert!(on(keeps), "{keeps:?}");
        }
        for off in ["0", "off", "False", "no"] {
            assert!(!on(Some(off)), "{off:?} turns it off");
        }
    }

    #[test]
    fn a_wait_is_on_the_timer_for_all_but_the_last_part() {
        let us = Duration::from_micros;
        assert_eq!(parts(us(8_300)), (Some(us(8_000)), AWAKE));
        assert_eq!(parts(AWAKE + us(1)), (Some(us(1)), AWAKE));
        // As good as here: no timer, the whole of it awake.
        assert_eq!(parts(AWAKE), (None, AWAKE));
        assert_eq!(parts(us(120)), (None, us(120)));
        assert_eq!(parts(Duration::ZERO), (None, Duration::ZERO));
    }

    #[test]
    fn a_timer_request_rounds_up_and_has_a_limit() {
        assert_eq!(request(Duration::ZERO), None);
        assert_eq!(request(Duration::from_nanos(1)), Some((-1, 1 + GUARD_MS)));
        assert_eq!(request(Duration::from_nanos(101)), Some((-2, 1 + GUARD_MS)));
        assert_eq!(request(Duration::from_micros(8_000)), Some((-80_000, 8 + GUARD_MS)));
        assert_eq!(request(Duration::MAX), None);
    }

    /// A clock the test moves, and what a wait did with it.
    struct Run {
        start: Instant,
        at: Cell<Duration>,
        slept: Cell<Vec<Duration>>,
        idled: Cell<u32>,
        /// From when the event is signalled, if ever.
        asked_from: Cell<Option<Duration>>,
        /// The event cannot be asked.
        asked_fails: Cell<bool>,
    }

    impl Run {
        fn new() -> Run {
            Run {
                start: Instant::now(),
                at: Cell::new(Duration::ZERO),
                slept: Cell::new(Vec::new()),
                idled: Cell::new(0),
                asked_from: Cell::new(None),
                asked_fails: Cell::new(false),
            }
        }

        /// Waits until `due` after the start; the timer ends `off_us` from
        /// the time it was set for (negative: early; the first of them for
        /// the first time it is set, the last for every time after), or as
        /// `ends` says.
        fn wait(&self, due: Duration, off_us: &[i64], ends: Option<Slept>) -> Woke {
            wait_with(
                self.start + due,
                || self.start + self.at.get(),
                |timer| {
                    let mut slept = self.slept.take();
                    let off = off_us[slept.len().min(off_us.len() - 1)];
                    slept.push(timer);
                    self.slept.set(slept);
                    let to = (self.at.get() + timer).as_micros() as i64 + off;
                    self.at.set(Duration::from_micros(to.max(0) as u64));
                    ends
                },
                || (!self.asked_fails.get()).then(|| self.asked_from.get().is_some_and(|from| self.at.get() >= from)),
                || {
                    self.idled.set(self.idled.get() + 1);
                    self.at.set(self.at.get() + Duration::from_micros(10));
                },
            )
        }
    }

    #[test]
    fn the_wait_ends_at_its_time_and_never_before() {
        let us = Duration::from_micros;
        // The timer on time: the last part awake, in steps of the test's clock.
        let run = Run::new();
        assert_eq!(run.wait(us(8_300), &[0], Some(Slept::Time)), Woke::Time);
        assert_eq!(run.slept.take(), [us(8_000)]);
        assert_eq!(run.at.get(), us(8_300));
        assert_eq!(run.idled.get(), 30);
        // The timer a little late, within the part awake: less of it is left.
        let run = Run::new();
        assert_eq!(run.wait(us(8_300), &[200], Some(Slept::Time)), Woke::Time);
        assert_eq!((run.at.get(), run.idled.get()), (us(8_300), 10));
        // Later than that: the picture is due, nothing is waited for awake.
        let run = Run::new();
        assert_eq!(run.wait(us(8_300), &[900], Some(Slept::Time)), Woke::Time);
        assert_eq!((run.at.get(), run.idled.get()), (us(8_900), 0));
        // Early by 2 ms, then on time: set once more for the rest, then awake for the last part.
        let run = Run::new();
        assert_eq!(run.wait(us(8_300), &[-2_000, 0], Some(Slept::Time)), Woke::Time);
        assert_eq!(run.slept.take(), [us(8_000), us(2_000)]);
        assert_eq!((run.at.get(), run.idled.get()), (us(8_300), 30));
        // A time that has passed, or is as good as here: no timer.
        for due in [0, 250] {
            let run = Run::new();
            assert_eq!(run.wait(us(due), &[0], None), Woke::Time);
            assert!(run.slept.take().is_empty());
            assert!(run.at.get() >= us(due));
            assert!(run.idled.get() <= 30, "awake for the last part at most");
        }
    }

    #[test]
    fn a_timer_early_twice_leaves_the_rest_to_the_caller_and_is_not_waited_out_awake() {
        let us = Duration::from_micros;
        // Early by 2 ms both times: 2.3 ms are left. Never a third time, and none of it awake.
        let run = Run::new();
        assert_eq!(run.wait(us(8_300), &[-2_000], Some(Slept::Time)), Woke::Early);
        assert_eq!(run.slept.take(), [us(8_000), us(2_000)]);
        assert_eq!((run.at.get(), run.idled.get()), (us(6_000), 0));
        // Early the second time by a fifth of a millisecond: half a millisecond is left, more than the last part.
        let run = Run::new();
        assert_eq!(run.wait(us(8_300), &[-2_000, -200], Some(Slept::Time)), Woke::Early);
        assert_eq!((run.at.get(), run.idled.get()), (us(7_800), 0));
        // By one step of the test's clock: still more than the last part, and not awake.
        let run = Run::new();
        assert_eq!(run.wait(us(8_300), &[-2_000, -10], Some(Slept::Time)), Woke::Early);
        assert_eq!((run.at.get(), run.idled.get()), (us(7_990), 0));
    }

    #[test]
    fn a_wake_or_a_failed_timer_ends_the_wait_at_once() {
        let us = Duration::from_micros;
        let run = Run::new();
        assert_eq!(run.wait(us(8_300), &[-5_000], Some(Slept::Asked)), Woke::Asked);
        assert_eq!((run.at.get(), run.idled.get()), (us(3_000), 0));
        let run = Run::new();
        assert_eq!(run.wait(us(8_300), &[-8_000], None), Woke::Failed);
        assert_eq!(run.idled.get(), 0);
    }

    #[test]
    fn a_timer_that_does_not_signal_within_its_guard_has_failed() {
        use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_FAILED, WAIT_TIMEOUT};
        // What the wait on the event and the timer returns.
        assert_eq!(slept(WAIT_OBJECT_0.0), Some(Slept::Asked));
        assert_eq!(slept(WAIT_OBJECT_0.0 + 1), Some(Slept::Time));
        for not_signalled in [WAIT_TIMEOUT.0, WAIT_FAILED.0, WAIT_ABANDONED.0, WAIT_ABANDONED.0 + 1, WAIT_OBJECT_0.0 + 2] {
            assert_eq!(slept(not_signalled), None, "{not_signalled:#x}");
        }
        // The guard ran out, 10 ms after the picture's time: a failure, said to the caller at once, with
        // nothing waited for awake after it.
        let us = Duration::from_micros;
        let run = Run::new();
        assert_eq!(run.wait(us(8_300), &[i64::from(GUARD_MS) * 1_000], None), Woke::Failed);
        assert_eq!(run.slept.take(), [us(8_000)]);
        assert_eq!((run.at.get(), run.idled.get()), (us(18_000), 0));
        // A time too long to ask the timer for is a failure too, not a wait awake.
        assert_eq!(request(Duration::from_secs(u64::from(u32::MAX))), None);
    }

    #[test]
    fn a_new_present_ends_the_last_part_awake() {
        let us = Duration::from_micros;
        // The timer on time; the event is signalled 100 us into the last 300.
        let run = Run::new();
        run.asked_from.set(Some(us(8_100)));
        assert_eq!(run.wait(us(8_300), &[0], Some(Slept::Time)), Woke::Asked);
        assert_eq!((run.at.get(), run.idled.get()), (us(8_100), 10));
        // The same in a wait that is all awake.
        let run = Run::new();
        run.asked_from.set(Some(us(100)));
        assert_eq!(run.wait(us(250), &[0], None), Woke::Asked);
        assert_eq!((run.at.get(), run.idled.get()), (us(100), 10));
        // Never signalled: the time.
        let run = Run::new();
        assert_eq!(run.wait(us(250), &[0], None), Woke::Time);
        assert_eq!((run.at.get(), run.idled.get()), (us(250), 25));
    }

    #[test]
    fn an_event_that_cannot_be_asked_in_the_last_part_is_a_failure() {
        use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_FAILED};
        // What the look at the event returns.
        assert_eq!(polled(WAIT_OBJECT_0.0), Some(true));
        assert_eq!(polled(WAIT_TIMEOUT.0), Some(false));
        for no_answer in [WAIT_FAILED.0, WAIT_ABANDONED.0, WAIT_OBJECT_0.0 + 1] {
            assert_eq!(polled(no_answer), None, "{no_answer:#x}");
        }
        // The timer on time, then the event cannot be asked: said at once, nothing waited out awake.
        let us = Duration::from_micros;
        let run = Run::new();
        run.asked_fails.set(true);
        assert_eq!(run.wait(us(8_300), &[0], Some(Slept::Time)), Woke::Failed);
        assert_eq!((run.at.get(), run.idled.get()), (us(8_000), 0));
        // The same in a wait that is all awake.
        let run = Run::new();
        run.asked_fails.set(true);
        assert_eq!(run.wait(us(250), &[0], None), Woke::Failed);
        assert_eq!((run.at.get(), run.idled.get()), (Duration::ZERO, 0));
        // A time that has come needs no look at the event.
        let run = Run::new();
        run.asked_fails.set(true);
        assert_eq!(run.wait(Duration::ZERO, &[0], None), Woke::Time);
    }

    #[test]
    fn the_rest_on_the_condition_variable_is_of_one_wait_only() {
        let start = Instant::now();
        let (first, next) = (start + Duration::from_millis(8), start + Duration::from_millis(16));
        let mut rest = None;
        assert!(!rest_is_of(&mut rest, first), "nothing was left");
        // The timer left the rest of the first wait: that wait goes on on the condition variable, once.
        rest = Some(first);
        assert!(rest_is_of(&mut rest, first));
        assert_eq!(rest, None);
        assert!(!rest_is_of(&mut rest, first), "a second look at the same time is on the timer again");
        // The first picture's time had come before its rest was waited for: the next picture's wait is
        // not the one, and nothing is kept for a later one.
        rest = Some(first);
        assert!(!rest_is_of(&mut rest, next));
        assert_eq!(rest, None);
        assert!(!rest_is_of(&mut rest, first));
    }

    #[test]
    fn a_rank_that_cannot_be_put_back_is_said_and_the_thread_goes_on() {
        let asked = Cell::new(None);
        assert!(put_back(-1, |rank| {
            asked.set(Some(rank));
            Ok(())
        }));
        assert_eq!(asked.get(), Some(-1), "the rank from before is the one asked for");
        let refused = windows::core::Error::from(windows::Win32::Foundation::E_ACCESSDENIED);
        assert!(!put_back(0, |_| Err(refused)));
    }

    #[test]
    fn the_rank_is_raised_with_the_timer_and_put_back_at_its_end() {
        // On a thread of the test's own, as the pacer's is.
        std::thread::spawn(|| {
            // SAFETY: the calling thread's own pseudo handle, here and below.
            let rank = || unsafe { GetThreadPriority(GetCurrentThread()) };
            let before = rank();
            assert_ne!(before, NO_RANK);
            // Without a timer (Wine, or the switch off) nothing was raised.
            let Some(exact) = Exact::new() else {
                assert_eq!(rank(), before);
                return;
            };
            assert_eq!((rank(), exact.rank_before), (THREAD_PRIORITY_ABOVE_NORMAL.0, Some(before)));
            drop(exact);
            assert_eq!(rank(), before);
            // A timer made without the rank leaves it alone, at its end too.
            let plain = Exact::make(false).expect("a timer, as just before");
            assert_eq!((rank(), plain.rank_before), (before, None));
            drop(plain);
            assert_eq!(rank(), before);
            // A thread that is ranked higher already is not lowered to it, nor at the end.
            let high = windows::Win32::System::Threading::THREAD_PRIORITY_HIGHEST;
            // SAFETY: as above.
            unsafe { SetThreadPriority(GetCurrentThread(), high) }.expect("the test's own thread");
            let exact = Exact::new().expect("a timer, as just before");
            assert_eq!((rank(), exact.rank_before), (high.0, None));
            drop(exact);
            assert_eq!(rank(), high.0);
        })
        .join()
        .expect("the thread's checks");
    }

    fn event() -> OwnedHandle {
        use windows::Win32::System::Threading::CreateEventW;
        // SAFETY: a new auto-reset event with a single owner.
        unsafe { OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None).expect("an event").0) }
    }

    #[test]
    fn the_real_timer_waits_and_the_event_ends_it() {
        use windows::Win32::System::Threading::SetEvent;
        let Some(exact) = Exact::new() else { return };
        let event = event();
        let wake = HANDLE(event.as_raw_handle());
        // A busy PC can let the limit of a wait pass before the timer signals:
        // no answer then, as the pacer expects. Not every time, though.
        let sleeps = |ms| (0..50).find_map(|_| exact.sleep(Duration::from_millis(ms), wake));
        assert_eq!(sleeps(6), Some(Slept::Time));
        // The first signalled handle wins even if this thread is descheduled.
        // SAFETY: the live event.
        unsafe { SetEvent(wake) }.expect("signalled");
        assert_eq!(exact.sleep(Duration::from_millis(200), wake), Some(Slept::Asked));
        assert_eq!(sleeps(3), Some(Slept::Time));
    }

    /// How late a wait of the pacer's ends on this PC, the way before and
    /// this one, on a quiet processor and with every processor kept busy by
    /// threads of normal rank. With the system timer at 1 ms, as the layer
    /// sets it for the whole run of a title (`timeBeginPeriod(1)`): without
    /// that the way before is late by a tick of 15.6 ms, which no player
    /// has. Run alone:
    /// `cargo test -p larp-gpu --lib the_pacers_wait_on_this_pc -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore = "timing on this PC; run alone"]
    fn the_pacers_wait_on_this_pc() {
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
        use std::sync::{Arc, Condvar, Mutex};

        #[link(name = "winmm")]
        unsafe extern "system" {
            fn timeBeginPeriod(period: u32) -> u32;
            fn timeEndPeriod(period: u32) -> u32;
        }
        // SAFETY: winmm's call of that name, ended below.
        assert_eq!(unsafe { timeBeginPeriod(1) }, 0, "the system timer at 1 ms");

        fn late(mut waits: Vec<u128>) -> (u128, u128, u128) {
            waits.sort_unstable();
            (waits[waits.len() / 2], waits[waits.len() * 95 / 100], waits[waits.len() - 1])
        }
        fn before(step: Duration, n: usize) -> (u128, u128, u128) {
            let (lock, told) = (Mutex::new(()), Condvar::new());
            let mut guard = lock.lock().unwrap();
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                let at = Instant::now() + step;
                loop {
                    let now = Instant::now();
                    if now >= at {
                        break;
                    }
                    guard = told.wait_timeout(guard, at - now).unwrap().0;
                }
                out.push(at.elapsed().as_micros());
            }
            late(out)
        }
        fn exact(step: Duration, n: usize, ranked: bool) -> (u128, u128, u128, f64) {
            std::thread::spawn(move || {
                let timer = Exact::make(ranked).expect("a timer");
                let event = event();
                let wake = HANDLE(event.as_raw_handle());
                let mut out = Vec::with_capacity(n);
                let mut awake = Duration::ZERO;
                for _ in 0..n {
                    let at = Instant::now() + step;
                    assert_eq!(timer.wait(at, wake), Woke::Time);
                    let ended = Instant::now();
                    out.push(ended.duration_since(at).as_micros());
                    awake += AWAKE.min(step);
                }
                let (a, b, c) = late(out);
                (a, b, c, awake.as_secs_f64() * 1e3 / n as f64)
            })
            .join()
            .unwrap()
        }
        let processors = std::thread::available_parallelism().map_or(4, |n| n.get());
        for busy in [false, true] {
            let stop = Arc::new(AtomicBool::new(false));
            let workers: Vec<_> = (0..if busy { processors } else { 0 })
                .map(|_| {
                    let stop = stop.clone();
                    std::thread::spawn(move || {
                        let mut x = 1u64;
                        while !stop.load(Relaxed) {
                            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                            std::hint::black_box(x);
                        }
                    })
                })
                .collect();
            for us in [4_170u64, 8_330, 16_670, 20_000] {
                let step = Duration::from_micros(us);
                let n = 300;
                let old = before(step, n);
                let new = exact(step, n, false);
                let ranked = exact(step, n, true);
                eprintln!(
                    "{} step {:.2} ms: late by us median/95 %/most: before {old:?}, timer {:?}, timer and rank {:?}; awake at most {:.2} ms a wait",
                    if busy { "busy" } else { "quiet" },
                    us as f64 / 1e3,
                    (new.0, new.1, new.2),
                    (ranked.0, ranked.1, ranked.2),
                    ranked.3,
                );
            }
            stop.store(true, Relaxed);
            for w in workers {
                let _ = w.join();
            }
        }
        // SAFETY: as above.
        unsafe { timeEndPeriod(1) };
    }
}
