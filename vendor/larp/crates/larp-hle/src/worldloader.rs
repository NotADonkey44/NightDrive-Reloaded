//! The title's thread that brings the world in, on time where the processor
//! is full.
//!
//! One thread of the title goes round and round: it looks where the player is,
//! asks for the files the world needs next there, and rests until there is
//! more to do. It runs below the normal priority. On the console it has a
//! processor all the same; on a PC with few of them, threads above it keep all
//! busy for as long as a fast drive lasts, its rounds take many times as long,
//! and the world is asked for when the player is there already.
//!
//! So its priority is raised, to normal, while it is late: from the moment a
//! round has taken more than [`LATE`] until the thread rests again. Raised for
//! good it would take that time from the threads the picture waits for.
//!
//! Two calls in that thread's loop are redirected, the one of a round and the
//! one of the rest behind it. A round that hangs behind busy threads does not
//! come to either, so the title's render thread looks at it as each frame
//! begins ([`frame`]) and never waits for it there.
//!
//! `LARP_WORLD_LOADER_PRIORITY` is off by default. `late` opts in, `auto` only
//! on native Windows with a known startup placement of fewer than
//! [`ROOM_FROM`] eligible logical processors. The floor and the cap it
//! works with are those of `LARP_TITLE_PRIORITY_MIN` and
//! `LARP_TITLE_PRIORITY_MAX` (`crate::modules::kernel`).
//!
//! The rule and the places are after those of the Coroq contributors
//! (GPL-3.0-or-later, `hooks/world_loader.rs`).

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use larp_loader::callhook::{self, Regs};
use windows_sys::Win32::Foundation::{
    CloseHandle, CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, GetLastError, SetLastError,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetCurrentThreadId, GetThreadPriority, SetThreadPriority,
};

use crate::modules::kernel::priority_while_late;

const SWITCH: &str = "LARP_WORLD_LOADER_PRIORITY";
/// The retail build these offsets are for (1.0.2.1, the BLAKE3 of the exe).
const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
/// The function of one round, and the call of it in the thread's loop.
const ROUND: usize = 0x1b_2b00;
const ROUND_CALL: usize = 0x259_324f;
/// The wait for a signal the thread rests in, and that call of it.
const REST: usize = 0x221_9570;
const REST_CALL: usize = 0x259_33d5;

/// How long a round may take: a frame of the console.
const LATE: Duration = Duration::from_millis(33);
/// The eligible title processors from which the thread gets one
/// without help.
const ROOM_FROM: u32 = 16;
/// How often [`frame`] says how the rounds went.
const SAID_EVERY: Duration = Duration::from_secs(60);

/// Both calls are redirected. Until then the hooks do nothing: one without the
/// other would raise the thread and not put it back.
static PLACED: AtomicBool = AtomicBool::new(false);
static LOADER: Mutex<Option<Loader>> = Mutex::new(None);

/// How the rounds go, apart from the thread that goes them.
#[derive(Default)]
struct Rounds {
    /// When the round under way began; `None` while the thread rests.
    began: Option<Instant>,
    /// A round was late since the last rest.
    late: bool,
    lately: Lately,
}

/// Since the last line of the log.
#[derive(Default)]
struct Lately {
    rounds: u32,
    late: u32,
    longest: Duration,
    raised: u32,
    raised_for: Duration,
}

impl Rounds {
    /// A round begins. Whether the thread is late with it from now on.
    fn round(&mut self, now: Instant) -> bool {
        let turned = self.ends(now);
        self.began = Some(now);
        turned
    }

    /// The thread has nothing left to do.
    fn rest(&mut self, now: Instant) {
        self.ends(now);
        self.began = None;
        self.late = false;
    }

    fn ends(&mut self, now: Instant) -> bool {
        let Some(began) = self.began else { return false };
        let took = now.saturating_duration_since(began);
        self.lately.rounds += 1;
        self.lately.late += u32::from(took > LATE);
        self.lately.longest = self.lately.longest.max(took);
        self.turns_late(took)
    }

    /// Looks at the round under way. Whether the thread is late from now on.
    fn look(&mut self, now: Instant) -> bool {
        self.began.is_some_and(|began| self.turns_late(now.saturating_duration_since(began)))
    }

    fn turns_late(&mut self, took: Duration) -> bool {
        took > LATE && !std::mem::replace(&mut self.late, true)
    }
}

impl Lately {
    /// The line of a while in which the thread was late; `None` for another.
    fn line(&self) -> Option<String> {
        (self.late != 0 || self.raised != 0 || !self.raised_for.is_zero()).then(|| {
            format!(
                "world loading thread: in the last minute {} rounds, {} of them longer than {} ms, the longest {} ms; \
                 its priority was raised {} times, for {} ms in all",
                self.rounds,
                self.late,
                LATE.as_millis(),
                self.longest.as_millis(),
                self.raised,
                self.raised_for.as_millis()
            )
        })
    }
}

struct Raised {
    own: i32,
    given: i32,
    since: Instant,
}

/// The thread, as [`LOADER`] holds it.
struct Loader {
    id: u32,
    /// A handle of our own, good for as long as this lives.
    thread: usize,
    rounds: Rounds,
    raised: Option<Raised>,
    said: Instant,
}

impl Loader {
    /// The calling thread.
    fn here(id: u32, now: Instant) -> Option<Self> {
        let mut thread = std::ptr::null_mut();
        // SAFETY: the pseudo-handles of this process and thread, and a handle to fill.
        let made = unsafe {
            let process = GetCurrentProcess();
            DuplicateHandle(process, GetCurrentThread(), process, &mut thread, 0, 0, DUPLICATE_SAME_ACCESS)
        };
        (made != 0).then(|| Self {
            id,
            thread: thread as usize,
            rounds: Rounds::default(),
            raised: None,
            said: now,
        })
    }

    fn handle(&self) -> *mut c_void {
        self.thread as *mut c_void
    }

    fn raise(&mut self, now: Instant) {
        // SAFETY: our own handle, open while `self` lives. An unreadable
        // priority reads as one that is not below normal.
        unsafe {
            let own = GetThreadPriority(self.handle());
            let given = priority_while_late(own);
            if given > own && SetThreadPriority(self.handle(), given) != 0 {
                self.raised = Some(Raised { own, given, since: now });
                self.rounds.lately.raised += 1;
            }
        }
    }

    fn report(&mut self, now: Instant) -> Lately {
        // A raise can span several reports. Charge each interval just its share.
        if let Some(raised) = &mut self.raised {
            self.rounds.lately.raised_for += now.saturating_duration_since(raised.since);
            raised.since = now;
        }
        self.said = now;
        std::mem::take(&mut self.rounds.lately)
    }

    fn end_raise(&mut self, now: Instant) {
        if let Some(raised) = self.raised.take() {
            self.rounds.lately.raised_for += now.saturating_duration_since(raised.since);
        }
    }

    fn put_back(&mut self, now: Instant) {
        if self.raised.is_none() {
            return;
        }
        let thread = self.handle();
        // SAFETY: our duplicate stays open through both calls under LOADER.
        let current = unsafe { GetThreadPriority(thread) };
        self.restore(now, current, |own| {
            // SAFETY: the same live duplicate, still under LOADER.
            unsafe { SetThreadPriority(thread, own) != 0 }
        });
    }

    fn restore(&mut self, now: Instant, current: i32, set: impl FnOnce(i32) -> bool) {
        let Some(raised) = &self.raised else { return };
        // A failed read or write leaves the original priority due. A successful
        // title write takes ownership even if it matches our raise (title_priority).
        if current != i32::MAX && (current != raised.given || set(raised.own)) {
            self.end_raise(now);
        }
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        // SAFETY: our own handle, closed once.
        unsafe { CloseHandle(self.handle()) };
    }
}

fn now() -> Instant {
    #[cfg(test)]
    let later = tests::later();
    #[cfg(not(test))]
    let later = Duration::ZERO;
    Instant::now() + later
}

/// Runs `f` with the thread's last error as the title left it afterwards.
fn error_kept(f: impl FnOnce()) {
    // SAFETY: the calling thread's own value.
    unsafe {
        let error = GetLastError();
        f();
        SetLastError(error);
    }
}

/// Serialize the title's priority write with raise and restore. Even a write of
/// the same value as our boost gives the priority back to the title.
pub(crate) fn title_priority(thread: *mut c_void, set: impl FnOnce() -> i32) -> i32 {
    if !PLACED.load(Ordering::Relaxed) {
        return set();
    }
    let mut loader = LOADER.lock().unwrap_or_else(|e| e.into_inner());
    let result = set();
    if result != 0 && let Some(loader) = loader.as_mut().filter(|l| l.raised.is_some()) {
        error_kept(|| {
            // SAFETY: our duplicate stays open under LOADER. A successful setter may
            // have only set rights on a real handle, too little for GetThreadId.
            let same = unsafe {
                if thread == GetCurrentThread() {
                    GetCurrentThreadId() == loader.id
                } else {
                    CompareObjectHandles(thread, loader.handle()) != 0
                }
            };
            if same {
                loader.end_raise(now());
            }
        });
    }
    result
}

/// The title's thread is about to go round.
unsafe extern "C" fn before_round(_regs: *mut Regs) {
    if !PLACED.load(Ordering::Relaxed) {
        return;
    }
    error_kept(|| {
        let now = now();
        // SAFETY: a plain question.
        let id = unsafe { GetCurrentThreadId() };
        let mut loader = LOADER.lock().unwrap_or_else(|e| e.into_inner());
        // The first round of all, or of a thread that took the first one's place.
        if loader.as_ref().is_none_or(|loader| loader.id != id) {
            if let Some(mut before) = loader.take() {
                before.put_back(now);
            }
            *loader = Loader::here(id, now);
        }
        if let Some(loader) = loader.as_mut()
            && loader.rounds.round(now)
        {
            loader.raise(now);
        }
    });
}

/// The title's thread is about to rest.
unsafe extern "C" fn before_rest(_regs: *mut Regs) {
    if !PLACED.load(Ordering::Relaxed) {
        return;
    }
    error_kept(|| {
        let now = now();
        // SAFETY: a plain question.
        let id = unsafe { GetCurrentThreadId() };
        let mut loader = LOADER.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(loader) = loader.as_mut().filter(|loader| loader.id == id) {
            loader.rounds.rest(now);
            loader.put_back(now);
        }
    });
}

/// The title's render thread begins a frame: raises the world loading thread
/// where its round under way is late. Leaves it for the next frame where that
/// thread is at one of its two calls just now. Does nothing before [`install`]
/// redirected them.
pub fn frame() {
    if !PLACED.load(Ordering::Relaxed) {
        return;
    }
    let report = {
        let Ok(mut loader) = LOADER.try_lock() else { return };
        let Some(loader) = loader.as_mut() else { return };
        let now = now();
        if loader.rounds.look(now) {
            error_kept(|| loader.raise(now));
        } else if !loader.rounds.late && loader.raised.is_some() {
            // A refused restore at rest gets another chance even during a long sleep.
            error_kept(|| loader.put_back(now));
        }
        if now.saturating_duration_since(loader.said) < SAID_EVERY {
            return;
        }
        loader.report(now)
    };
    if let Some(line) = report.line() {
        tracing::info!("{line} ({SWITCH})");
    }
}

/// Whether the thread is raised while it is late, for a value of
/// `LARP_WORLD_LOADER_PRIORITY`: `auto` asks `pc` for the title's eligible
/// logical processors and whether this is Wine, where a thread's priority changes
/// nothing without further rights.
fn wanted(value: Option<&std::ffi::OsStr>, pc: impl FnOnce() -> (u32, bool)) -> bool {
    match larp_core::switch::word_in(SWITCH, value, &["late", "auto", "off", "0"]) {
        Some("late") => true,
        Some("auto") => {
            let (processors, wine) = pc();
            let few = (1..ROOM_FROM).contains(&processors);
            if wine || !few {
                tracing::info!(
                    processors,
                    wine,
                    "world loading thread: keeps the title's own priority here ({SWITCH}=auto)"
                );
            }
            few && !wine
        }
        _ => false,
    }
}

/// Redirects the two calls of the image at `base`, if both are as expected;
/// changes nothing otherwise.
///
/// # Safety
/// `base` is a mapped title image of [`RETAIL_BUILD`]; no title thread runs yet.
unsafe fn place(base: usize) -> Result<(), String> {
    let calls: [(usize, usize, callhook::Before); 2] =
        [(ROUND_CALL, ROUND, before_round), (REST_CALL, REST, before_rest)];
    for (call, target, _) in calls {
        // SAFETY: the retail image's mapped code (the caller's).
        let found = unsafe { std::slice::from_raw_parts((base + call) as *const u8, 5) };
        if !callhook::is_call_to(found, base + call, base + target) {
            return Err(format!("the code at +{call:#x} is {found:02x?}, not the call expected there"));
        }
    }
    for (call, target, before) in calls {
        // SAFETY: as above; no title thread runs yet (the caller's).
        unsafe { callhook::redirect_call(base + call, base + target, before) }.map_err(|e| format!("+{call:#x}: {e}"))?;
    }
    PLACED.store(true, Ordering::Relaxed);
    Ok(())
}

/// Has the world loading thread raised while it is late, where
/// `LARP_WORLD_LOADER_PRIORITY` asks for it and the image (BLAKE3 `blake3_hex`
/// at `base`) is the retail build with the two calls as expected.
///
/// # Safety
/// `base` is the mapped title image; no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if !blake3_hex.eq_ignore_ascii_case(RETAIL_BUILD) {
        tracing::debug!("world loading thread: not for this game build (1.0.2.1 only), nothing changed");
        return;
    }
    let pc = || (larp_core::processors::title_logical(), larp_core::wine::on_wine());
    if !wanted(std::env::var_os(SWITCH).as_deref(), pc) {
        return;
    }
    // SAFETY: the caller's; the build was checked.
    match unsafe { place(base) } {
        Ok(()) => tracing::info!(
            "world loading thread: its priority is raised to normal while a round of it takes longer than {} ms ({SWITCH})",
            LATE.as_millis()
        ),
        Err(why) => tracing::warn!("world loading thread: keeps the title's own priority: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;

    use windows_sys::Win32::System::Threading::{
        THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_LOWEST, THREAD_PRIORITY_NORMAL,
    };

    use super::*;

    const MS: Duration = Duration::from_millis(1);

    static LATER_MS: AtomicU64 = AtomicU64::new(0);

    /// How far the tests have put the clock forward.
    pub(super) fn later() -> Duration {
        Duration::from_millis(LATER_MS.load(Ordering::Relaxed))
    }

    #[test]
    fn it_is_late_from_a_frame_of_the_console_until_it_rests() {
        let start = Instant::now();
        let at = |ms: u32| start + ms * MS;
        let mut rounds = Rounds::default();
        assert!(!rounds.look(at(500)), "nothing is late before its first round");
        assert!(!rounds.round(at(500)));
        assert!(!rounds.look(at(533)), "one frame of the console");
        assert!(rounds.look(at(534)), "in the middle of its round");
        assert!(!rounds.look(at(560)), "once");
        assert!(!rounds.round(at(570)) && !rounds.round(at(575)), "there is more to do");
        rounds.rest(at(576));
        assert!(!rounds.look(at(5_000)), "a rest is not lateness");
        // The next round counts from its own begin. Where no frame looks, its end tells.
        assert!(!rounds.round(at(5_000)) && !rounds.look(at(5_033)));
        assert!(rounds.round(at(5_040)));
        let Lately { rounds: went, late, longest, .. } = rounds.lately;
        assert_eq!((went, late, longest), (4, 2, 70 * MS));
    }

    #[test]
    fn a_minute_without_a_late_round_says_nothing() {
        let mut lately = Lately { rounds: 2_400, longest: 20 * MS, ..Lately::default() };
        assert_eq!(lately.line(), None);
        lately = Lately { rounds: 900, late: 12, longest: 210 * MS, raised: 9, raised_for: 3_400 * MS };
        let line = lately.line().expect("late rounds");
        for part in ["900 rounds, 12 of them longer than 33 ms, the longest 210 ms", "raised 9 times, for 3400 ms"] {
            assert!(line.contains(part), "{part:?} in {line}");
        }
    }

    #[test]
    fn a_refused_restore_keeps_the_original_priority_until_success_or_a_title_write() {
        let start = Instant::now();
        let mut loader = Loader::here(0, start).expect("duplicate of this thread");
        let raise = || Some(Raised { own: -2, given: 0, since: start });
        loader.raised = raise();
        loader.restore(start + MS, i32::MAX, |_| panic!("unreadable priority"));
        assert!(loader.raised.is_some());
        loader.restore(start + 2 * MS, 0, |_| false);
        assert!(loader.raised.is_some());
        assert_eq!(loader.rounds.lately.raised_for, Duration::ZERO);
        loader.restore(start + 3 * MS, 0, |own| {
            assert_eq!(own, -2);
            true
        });
        assert!(loader.raised.is_none());
        assert_eq!(loader.rounds.lately.raised_for, 3 * MS);
        loader.raised = raise();
        loader.restore(start + MS, 0, |_| false);
        loader.restore(start + 2 * MS, 1, |_| panic!("title changed the priority"));
        assert!(loader.raised.is_none());
    }

    #[test]
    fn a_raise_across_reports_counts_only_time_in_each_interval() {
        let start = Instant::now();
        let mut loader = Loader::here(0, start).expect("duplicate of this thread");
        loader.raised = Some(Raised { own: -1, given: 0, since: start + SAID_EVERY - 20 * MS });
        loader.rounds.lately.raised = 1;
        let first = loader.report(start + SAID_EVERY);
        assert_eq!((first.raised, first.raised_for), (1, 20 * MS));
        let next = start + 2 * SAID_EVERY;
        let middle = loader.report(next);
        assert_eq!((middle.raised, middle.raised_for), (0, SAID_EVERY));
        assert!(middle.line().is_some());
        loader.end_raise(next + 5 * MS);
        let last = loader.report(next + SAID_EVERY);
        assert_eq!((last.raised, last.raised_for), (0, 5 * MS));
        assert!(last.line().is_some());
        assert!(loader.report(next + 2 * SAID_EVERY).line().is_none());
    }

    #[test]
    fn auto_is_for_native_pcs_with_few_eligible_processors() {
        let word = |value: &str, pc| wanted(Some(value.as_ref()), || pc);
        for (fast, wine, on) in
            [(0, false, false), (4, false, true), (12, false, true), (15, false, true), (16, false, false), (32, false, false), (12, true, false)]
        {
            assert_eq!(word("auto", (fast, wine)), on, "{fast} processors, wine {wine}");
            assert!(word(" Late ", (fast, wine)));
            assert!(!word("off", (fast, wine)) && !word("0", (fast, wine)) && !word("high", (fast, wine)));
        }
        assert!(!wanted(None, || panic!("unset asks nothing")));
    }

    #[test]
    fn it_gets_the_floor_and_the_cap_of_the_titles_priorities() {
        // The cap is cached process-wide. A player's -1 or auto would change these answers.
        alone(|| {
            for own in [-15, THREAD_PRIORITY_LOWEST, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_NORMAL] {
                assert_eq!(priority_while_late(own), THREAD_PRIORITY_NORMAL, "{own}");
            }
            // Above normal, or not to be read: as it is.
            for own in [THREAD_PRIORITY_ABOVE_NORMAL, 2, 15, i32::MAX] {
                assert_eq!(priority_while_late(own), own);
            }
        });
    }

    /// Runs `test` in a process of its own: the hooks and the clock are the process's.
    fn alone(test: impl FnOnce()) {
        const ALONE: &str = "TEST_WORLD_LOADER_CHILD";
        if std::env::var_os(ALONE).is_some() {
            return test();
        }
        let current = std::thread::current();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", current.name().expect("named libtest thread")])
            .env(ALONE, "1")
            .env("LARP_TITLE_PRIORITY_MAX", "off")
            .env("LARP_TITLE_PRIORITY_MIN", "off")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed"),
            "{stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    static WENT: AtomicU64 = AtomicU64::new(0);

    /// The title's functions: what they are given and give back stays theirs.
    extern "system" fn a_round(add: u64) -> u64 {
        WENT.fetch_add(add, Ordering::Relaxed);
        add + 1
    }
    extern "system" fn a_rest(signal: u64) -> u64 {
        signal + 2
    }

    /// An image with the two functions and, at the two places, a function each that calls one.
    fn a_title() -> crate::testtitle::Title {
        let title = crate::testtitle::Title::new();
        title.put_function(ROUND, a_round as *const () as usize);
        title.put_function(REST, a_rest as *const () as usize);
        for (call, target) in [(ROUND_CALL, ROUND), (REST_CALL, REST)] {
            title.put(call - 4, [0x48u8, 0x83, 0xec, 0x28]); // sub rsp, 0x28
            title.put(call, 0xe8u8);
            title.put(call + 1, (target as i64 - (call as i64 + 5)) as i32);
            title.put(call + 5, [0x48u8, 0x83, 0xc4, 0x28, 0xc3]); // add rsp, 0x28; ret
        }
        title
    }

    #[test]
    fn the_calls_are_those_read_in_the_retail_build() {
        for (call, target, bytes) in
            [(ROUND_CALL, ROUND, [0xe8, 0xac, 0xf8, 0xc1, 0xfd]), (REST_CALL, REST, [0xe8, 0x96, 0x61, 0xc8, 0xff])]
        {
            assert!(callhook::is_call_to(&bytes, call, target), "+{call:#x}");
        }
    }

    #[test]
    fn a_thread_is_raised_from_the_render_thread_while_it_is_late_and_rests_at_its_own_priority() {
        alone(|| {
            let title = a_title();
            // SAFETY: an image of ours that nothing runs yet.
            unsafe { place(title.base) }.expect("the calls are there");
            // SAFETY: the two functions of `a_title`, called as the title would.
            let (round, rest) = unsafe {
                let at = |call: usize| std::mem::transmute::<usize, extern "system" fn(u64) -> u64>(title.base + call - 4);
                (at(ROUND_CALL), at(REST_CALL))
            };
            // SAFETY: this thread's own pseudo-handle.
            let mine = || unsafe { GetThreadPriority(GetCurrentThread()) };
            let a_frame_after = |ms| {
                LATER_MS.fetch_add(ms, Ordering::Relaxed);
                std::thread::spawn(frame).join().unwrap();
            };
            // SAFETY: as above.
            assert_ne!(unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) }, 0);
            assert_eq!(rest(40), 42, "a rest before the first round");
            for turn in 1..=2 {
                assert_eq!(round(7), 8, "the title's own function ran with what it was given");
                assert_eq!(WENT.load(Ordering::Relaxed), 7 * turn);
                assert_eq!(mine(), THREAD_PRIORITY_BELOW_NORMAL);
                // Long after its begin, with this thread at one of its two calls: the frame goes on.
                let held = LOADER.lock().unwrap();
                a_frame_after(10_000);
                assert_eq!(mine(), THREAD_PRIORITY_BELOW_NORMAL);
                drop(held);
                a_frame_after(0);
                assert_eq!(mine(), THREAD_PRIORITY_NORMAL, "raised in the middle of its round");
                round(0);
                assert_eq!(mine(), THREAD_PRIORITY_NORMAL, "there is more to do");
                // SAFETY: this thread's own value.
                unsafe { SetLastError(1234) };
                assert_eq!(rest(40), 42);
                // SAFETY: as above.
                assert_eq!(unsafe { GetLastError() }, 1234, "the title reads its own last error");
                assert_eq!(mine(), THREAD_PRIORITY_BELOW_NORMAL);
                a_frame_after(10_000);
                assert_eq!(mine(), THREAD_PRIORITY_BELOW_NORMAL, "a long rest is not lateness");
            }
            // What the title asks for while the thread is raised stands.
            round(0);
            a_frame_after(10_000);
            // SAFETY: as above.
            assert_ne!(unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) }, 0);
            rest(0);
            assert_eq!(mine(), THREAD_PRIORITY_LOWEST);
            // The title can choose the very value the boost has already set.
            // SAFETY: this thread's pseudo-handle and ID.
            let (thread, id) = unsafe { (GetCurrentThread(), GetCurrentThreadId()) };
            let duplicate = Loader::here(id, now()).expect("duplicate of this thread");
            for handle in [thread, duplicate.handle()] {
                round(0);
                a_frame_after(10_000);
                assert_eq!(mine(), THREAD_PRIORITY_NORMAL);
                assert_ne!(crate::modules::kernel::SetThreadPriority(handle, THREAD_PRIORITY_NORMAL), 0);
                rest(0);
                assert_eq!(mine(), THREAD_PRIORITY_NORMAL, "the title now owns this priority");
                assert_ne!(crate::modules::kernel::SetThreadPriority(handle, THREAD_PRIORITY_LOWEST), 0);
            }
            round(0);
            a_frame_after(10_000);
            assert_eq!(mine(), THREAD_PRIORITY_NORMAL);
            {
                let mut held = LOADER.lock().unwrap();
                let loader = held.as_mut().expect("round registered this thread");
                loader.rounds.rest(now());
                loader.restore(now(), mine(), |_| false);
            }
            a_frame_after(0);
            assert_eq!(mine(), THREAD_PRIORITY_LOWEST, "the next frame retries a failed restore");
            // Another thread that rests in the same place, and one that takes the first one's place.
            round(0);
            a_frame_after(10_000);
            assert_eq!(mine(), THREAD_PRIORITY_NORMAL);
            std::thread::spawn(move || rest(0)).join().unwrap();
            assert_eq!(mine(), THREAD_PRIORITY_NORMAL, "it was not this one that rests");
            std::thread::spawn(move || round(0)).join().unwrap();
            assert_eq!(mine(), THREAD_PRIORITY_LOWEST, "put back as another goes the rounds");
        });
    }

    #[test]
    fn an_image_with_other_code_at_either_place_is_left_alone() {
        for (at, other) in [(ROUND_CALL, REST), (REST_CALL, ROUND)] {
            let title = a_title();
            title.put(at + 1, (other as i64 - (at as i64 + 5)) as i32);
            // SAFETY: the image of `a_title`, mapped for good.
            let bytes = |call: usize| unsafe { ((title.base + call) as *const [u8; 5]).read_unaligned() };
            let before = [ROUND_CALL, REST_CALL].map(bytes);
            // SAFETY: an image of ours that nothing runs.
            assert!(unsafe { place(title.base) }.is_err(), "+{at:#x}");
            assert_eq!([ROUND_CALL, REST_CALL].map(bytes), before, "neither call is changed");
        }
        // Nor is any of another build, whatever is asked for.
        // SAFETY: no address of it is read.
        unsafe { install("another build", 0) };
        assert!(!PLACED.load(Ordering::Relaxed));
        frame();
    }
}
