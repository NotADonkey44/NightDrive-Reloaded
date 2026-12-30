//! The hand-over behind every tick of the title's loading screen, build 1.0.2.1 only: off with
//! `LARP_LOAD_HAND_OVER=0`.
//!
//! **What is slow.** While it loads, the title's main thread gives its render thread a tick of the
//! loading screen (`0x23CF6A0`), and looks with a `Sleep(1)` between ([`MAIN_SLEEPS`]) until that
//! is through with it. The render thread looks for a tick only when it goes round, and as long as
//! the next picture is not due its limiter (`0x120530`) has it do a `Sleep(2)` first
//! ([`RENDER_SLEEPS`]). So every tick waits for the one sleep and its answer for the other.
//!
//! **What this does.** Each of the two sleeps also ends when the other thread has news for it: the
//! render thread's when a tick was posted that it has not looked for yet, the main thread's when
//! the render thread has looked. Nothing else is changed: a sleep that ends early makes its thread
//! look sooner, which it does after every sleep, and when a picture is due stays the limiter's.
//!
//! **Why it cannot spin.** News is counted ([`HandOver`]): a tick is posted once and answered at
//! most once, so at most two sleeps end early for each. Without a new tick both last their time.
//!
//! The idea and the two places are from Hustler (`naps.rs`, there from Tequila,
//! GPL-3.0-or-later), where each sleep ends the other's.

use std::sync::Mutex;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize};
use std::time::{Duration, Instant};

const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const SWITCH: &str = "LARP_LOAD_HAND_OVER";

/// Where the main thread's `Sleep(1)` returns to.
const MAIN_SLEEPS: usize = 0x23C_F729;
/// Where the render thread's `Sleep(2)` returns to.
const RENDER_SLEEPS: usize = 0x12_073E;
/// The time the main thread came to its last tick, written once at the start of each.
const TICK: usize = 0xA21_0D98;
/// The title's loading screen: 0 none.
const SCREEN: usize = 0x745_3ED0;

/// The code that makes the four above what they are.
const CODE: [(usize, &[u8]); 4] = [
    // mov [TICK], rax
    (0x23C_F6EA, &[0x48, 0x89, 0x05, 0xA7, 0x16, 0xE4, 0x07]),
    // Is it through with the tick? Sleep(1); a call; again.
    (
        0x23C_F716,
        &[
            0xE8, 0x65, 0xBB, 0xFF, 0xFF, 0x84, 0xC0, 0x75, 0x16, 0xB9, 0x01, 0x00, 0x00, 0x00, 0xE8, 0x77, 0xF5, 0x55,
            0xFE, 0xE8, 0x22, 0x3E, 0xF4, 0xFD, 0xEB, 0xE6,
        ],
    ),
    // Sleep(2); the answer "not yet".
    (0x12_0734, &[0xB9, 0x02, 0x00, 0x00, 0x00, 0xE8, 0x62, 0xE5, 0x80, 0x00, 0xB0, 0x01]),
    // mov eax, [SCREEN]
    (0x225_72D5, &[0x8B, 0x05, 0xF5, 0xCB, 0x1F, 0x05]),
];

/// A count one thread changes and the other sleeps on.
trait Count {
    fn get(&self) -> u32;
    /// Changes the count and wakes who sleeps on it.
    fn tell(&self, count: u32);
    /// Sleeps while the count is `seen`, and no longer than the title's own sleep would.
    fn sleep_while(&self, seen: u32);
}

/// The two counts, and what each thread saw of the other's before it last looked. A thread sleeps
/// while the other's count is still that: news between its look and its sleep is not missed, and
/// news it has looked for already does not wake it.
struct HandOver<C> {
    /// The ticks posted. Only the main thread changes it.
    posted: C,
    /// How many of those the render thread has looked for. Only the render thread changes it.
    looked: C,
    main_saw: AtomicU32,
    render_saw: AtomicU32,
}

impl<C: Count> HandOver<C> {
    /// The main thread comes to its sleep; `new_tick`: it posted one since the last time. Whether
    /// news ended the sleep.
    fn main_sleeps(&self, new_tick: bool) -> bool {
        if new_tick {
            // The answer to this tick follows its count: what is there now is an older one's.
            self.main_saw.store(self.looked.get(), Relaxed);
            self.posted.tell(self.posted.get().wrapping_add(1));
        }
        sleep(&self.looked, &self.main_saw)
    }

    /// The render thread comes to its sleep. Whether a tick ended it.
    fn render_sleeps(&self) -> bool {
        self.render_looked();
        sleep(&self.posted, &self.render_saw)
    }

    /// Since its last sleep the render thread went round once, and so has looked for every tick
    /// it had seen the count of by then.
    fn render_looked(&self) {
        let saw = self.render_saw.load(Relaxed);
        if self.looked.get() != saw {
            self.looked.tell(saw);
        }
    }
}

fn sleep<C: Count>(on: &C, saw: &AtomicU32) -> bool {
    let before = saw.load(Relaxed);
    on.sleep_while(before);
    let now = on.get();
    saw.store(now, Relaxed);
    now != before
}

/// A count in the running program, slept on for the `ms` the title gives that sleep.
struct Slept {
    count: AtomicU32,
    ms: u32,
}

impl Count for Slept {
    fn get(&self) -> u32 {
        // Pairs with `tell`: what its thread did before is seen by the look that follows.
        self.count.load(Acquire)
    }

    fn tell(&self, count: u32) {
        self.count.store(count, Release);
        // SAFETY: the address is only a key; nothing is read or written there.
        unsafe { windows_sys::Win32::System::Threading::WakeByAddressAll(self.count.as_ptr().cast()) };
    }

    fn sleep_while(&self, seen: u32) {
        use windows_sys::Win32::Foundation::{ERROR_TIMEOUT, GetLastError, SetLastError};
        use windows_sys::Win32::System::Threading::{Sleep, WaitOnAddress};
        // SAFETY: both point to four live bytes for the whole call, which only compares them. The
        // thread's last error is put back: `Sleep` leaves it alone.
        unsafe {
            let error = GetLastError();
            let ended =
                WaitOnAddress(self.count.as_ptr().cast(), (&raw const seen).cast(), size_of::<u32>(), self.ms) != 0;
            // A system that does not wait: the loops around these sleeps must not run without any.
            if !ended && GetLastError() != ERROR_TIMEOUT {
                Sleep(self.ms);
            }
            SetLastError(error);
        }
    }
}

const fn hand_over() -> HandOver<Slept> {
    HandOver {
        posted: Slept { count: AtomicU32::new(0), ms: 2 },
        looked: Slept { count: AtomicU32::new(0), ms: 1 },
        main_saw: AtomicU32::new(0),
        render_saw: AtomicU32::new(0),
    }
}

/// Which of the two threads sleeps at a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Main,
    Render,
}

fn side(place: usize, ms: u32) -> Option<Side> {
    match (place, ms) {
        (MAIN_SLEEPS, 1) => Some(Side::Main),
        (RENDER_SLEEPS, 2) => Some(Side::Render),
        _ => None,
    }
}

/// One side's place, held by one thread at a time. A second thread there sleeps as the title
/// wrote it: it neither wakes anybody nor takes a wake.
struct Seat(AtomicBool);

struct Seated<'a>(&'a Seat);

impl Seat {
    fn take(&self) -> Option<Seated<'_>> {
        // Pairs with the drop: what the thread before noted of the counts is seen.
        // Constructing a guard on failure would drop it immediately and
        // release the place still held by the first sleeper.
        self.0.compare_exchange(false, true, Acquire, Relaxed).ok().map(|_| Seated(self))
    }
}

impl Drop for Seated<'_> {
    fn drop(&mut self) {
        self.0.0.store(false, Release);
    }
}

/// One stand of the loading screen, for its line in the log.
struct Stand {
    /// Read at every sleep of the title.
    up: AtomicBool,
    since: Mutex<Option<Instant>>,
    main_sleeps: AtomicU64,
    main_slept_us: AtomicU64,
    ended_early: AtomicU64,
}

/// What a stand came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stood {
    long: Duration,
    main_sleeps: u64,
    main_slept: Duration,
    ended_early: u64,
}

impl Stand {
    const fn new() -> Self {
        Self {
            up: AtomicBool::new(false),
            since: Mutex::new(None),
            main_sleeps: AtomicU64::new(0),
            main_slept_us: AtomicU64::new(0),
            ended_early: AtomicU64::new(0),
        }
    }

    /// One of the two sleeps ended under the loading screen.
    fn slept(&self, side: Side, began: Instant, ended: Instant, early: bool) {
        if !self.up.load(Relaxed) {
            let mut since = self.since.lock().unwrap_or_else(|e| e.into_inner());
            if since.is_none() {
                *since = Some(began);
                [&self.main_sleeps, &self.main_slept_us, &self.ended_early].into_iter().for_each(|n| n.store(0, Relaxed));
                self.up.store(true, Relaxed);
            }
        }
        if side == Side::Main {
            self.main_sleeps.fetch_add(1, Relaxed);
            self.main_slept_us.fetch_add(ended.duration_since(began).as_micros() as u64, Relaxed);
        }
        self.ended_early.fetch_add(u64::from(early), Relaxed);
    }

    /// The loading screen is gone. `None`: another thread said so first.
    fn over(&self, now: Instant) -> Option<Stood> {
        let since = self.since.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        self.up.store(false, Relaxed);
        Some(Stood {
            long: now.duration_since(since),
            main_sleeps: self.main_sleeps.load(Relaxed),
            main_slept: Duration::from_micros(self.main_slept_us.load(Relaxed)),
            ended_early: self.ended_early.load(Relaxed),
        })
    }
}

/// Shorter stands, and those without a tick, are no load.
fn is_a_load(stood: &Stood) -> bool {
    stood.long >= Duration::from_secs(1) && stood.main_sleeps > 0
}

static HAND_OVER: HandOver<Slept> = hand_over();
static SEATS: [Seat; 2] = [const { Seat(AtomicBool::new(false)) }; 2];
static STAND: Stand = Stand::new();
/// The title's image, once its code was found as [`CODE`] has it; 0: every sleep is the title's.
static IMAGE: AtomicUsize = AtomicUsize::new(0);
/// The sleeps end early; else they are only counted.
static ENDS_EARLY: AtomicBool = AtomicBool::new(false);

/// The title sleeps `ms`, called from `place` in its image. False: nobody has slept yet.
pub(crate) fn sleeps(place: usize, ms: u32) -> bool {
    let side = side(place, ms);
    if side.is_none() && !STAND.up.load(Relaxed) {
        return false;
    }
    // Either loading loop may be the first (or only) caller to see it gone.
    if screen() == 0 {
        if STAND.up.load(Relaxed) {
            say_over();
        }
        return false;
    }
    let Some(side) = side else { return false };
    let base = IMAGE.load(Acquire);
    let Some(_seat) = SEATS[side as usize].take() else {
        return false;
    };
    let began = Instant::now();
    let early = if !ENDS_EARLY.load(Relaxed) {
        // SAFETY: a plain wait, the title's own.
        unsafe { windows_sys::Win32::System::Threading::Sleep(ms) };
        false
    } else if side == Side::Render {
        HAND_OVER.render_sleeps()
    } else {
        static LAST: AtomicU64 = AtomicU64::new(0);
        // SAFETY: an aligned word of the mapped image's data (`install`).
        let tick = unsafe { ((base + TICK) as *const u64).read_volatile() };
        HAND_OVER.main_sleeps(LAST.swap(tick, Relaxed) != tick)
    };
    STAND.slept(side, began, Instant::now(), early);
    true
}

fn screen() -> u32 {
    match IMAGE.load(Acquire) {
        0 => 0,
        // SAFETY: an aligned word of the mapped image's data (`install`).
        base => unsafe { ((base + SCREEN) as *const u32).read_volatile() },
    }
}

#[cold]
fn say_over() {
    if let Some(stood) = STAND.over(Instant::now()).filter(is_a_load) {
        tracing::info!(
            seconds = format_args!("{:.1}", stood.long.as_secs_f64()),
            main_thread_slept_s = format_args!("{:.2}", stood.main_slept.as_secs_f64()),
            in_sleeps = stood.main_sleeps,
            ended_early = stood.ended_early,
            hand_over = ENDS_EARLY.load(Relaxed),
            "loading: the title's loading screen is gone"
        );
    }
}

/// What [`install`] does, from the switch and the build alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    OtherBuild,
    /// The sleeps last as the title has them and are only counted, for the log's line.
    Count,
    EndEarly,
}

fn start(asked: Option<bool>, blake3_hex: &str) -> Start {
    if !blake3_hex.eq_ignore_ascii_case(RETAIL_BUILD) {
        Start::OtherBuild
    } else if asked == Some(false) {
        Start::Count
    } else {
        Start::EndEarly
    }
}

/// The first place whose code `at` does not find as [`CODE`] has it.
fn other_code(at: impl Fn(usize, usize) -> Vec<u8>) -> Option<usize> {
    CODE.iter().find(|(place, code)| at(*place, code.len()) != *code).map(|(place, _)| *place)
}

/// Lets the two sleeps end early when the image (BLAKE3 `blake3_hex` at `base`) is the retail
/// build and the code around them is the one expected; one line in the log either way. Nothing of
/// the title is written.
///
/// # Safety
/// `base` is the mapped title image, for good; no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    let start = start(larp_core::switch::asked(SWITCH), blake3_hex);
    if start == Start::OtherBuild {
        tracing::info!("loading: the loading screen's hand-over is the title's (1.0.2.1 only)");
        return;
    }
    // SAFETY: inside the retail image, by its hash.
    let read = |place: usize, len: usize| unsafe { std::slice::from_raw_parts((base + place) as *const u8, len) }.to_vec();
    if let Some(place) = other_code(read) {
        tracing::warn!("loading: the loading screen's hand-over is left as the title has it: other code at {place:#x}");
        return;
    }
    let early = start == Start::EndEarly;
    ENDS_EARLY.store(early, Relaxed);
    IMAGE.store(base, Release);
    if early {
        tracing::info!("loading: the title's main and render thread wake each other for the loading screen's ticks");
    } else {
        tracing::info!("loading: the loading screen's hand-over is the title's ({SWITCH}=0)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_for_the_retail_build_unless_an_off_word() {
        assert_eq!(start(None, RETAIL_BUILD), Start::EndEarly);
        assert_eq!(start(Some(true), &RETAIL_BUILD.to_ascii_uppercase()), Start::EndEarly);
        assert_eq!(start(Some(false), RETAIL_BUILD), Start::Count);
        assert_eq!(start(None, "00"), Start::OtherBuild);
        assert_eq!(start(Some(false), "00"), Start::OtherBuild);
    }

    #[test]
    fn one_other_byte_anywhere_leaves_the_title_alone() {
        let title = |place: usize, _: usize| CODE.iter().find(|c| c.0 == place).unwrap().1.to_vec();
        assert_eq!(other_code(title), None);
        for (place, code) in CODE {
            for i in 0..code.len() {
                let other = |at: usize, len: usize| {
                    let mut found = title(at, len);
                    if at == place {
                        found[i] ^= 1;
                    }
                    found
                };
                assert_eq!(other_code(other), Some(place), "{place:#x} byte {i}");
            }
        }
    }

    /// The displacements in [`CODE`] lead to the addresses of the constants, and its two calls of
    /// `Sleep` return to the two places.
    #[test]
    fn the_code_names_the_places_and_words() {
        let leads_to = |code: usize, from: usize| {
            let (place, bytes) = CODE[code];
            let by = i32::from_le_bytes(bytes[from..from + 4].try_into().unwrap());
            (place + from + 4).wrapping_add_signed(by as isize)
        };
        assert_eq!(leads_to(0, 3), TICK);
        assert_eq!(leads_to(3, 2), SCREEN);
        assert_eq!(CODE[1].0 + 19, MAIN_SLEEPS);
        assert_eq!(CODE[2].0 + 10, RENDER_SLEEPS);
        assert_eq!(leads_to(1, 15), leads_to(2, 6), "the same Sleep");
    }

    #[test]
    fn only_the_two_sleeps_are_a_side() {
        assert_eq!(side(MAIN_SLEEPS, 1), Some(Side::Main));
        assert_eq!(side(RENDER_SLEEPS, 2), Some(Side::Render));
        for (place, ms) in [(MAIN_SLEEPS, 2), (RENDER_SLEEPS, 1), (MAIN_SLEEPS + 1, 1), (0, 1), (0, 2)] {
            assert_eq!(side(place, ms), None, "{place:#x}, {ms} ms");
        }
        // Without a known title they are nobody's, and nobody has slept.
        assert!(!sleeps(MAIN_SLEEPS, 1) && !sleeps(RENDER_SLEEPS, 2) && !sleeps(0, 1));
    }

    #[test]
    fn a_second_thread_at_a_place_sleeps_for_itself() {
        let seat = Seat(AtomicBool::new(false));
        let first = seat.take().expect("free");
        assert!(seat.take().is_none());
        assert!(seat.take().is_none(), "a failed second attempt must not let a third sleeper in");
        drop(first);
        assert!(seat.take().is_some());
    }

    /// A count whose sleeps end at once and are noted: slept at all, or news was there already.
    #[derive(Default)]
    struct Noted {
        count: std::cell::Cell<u32>,
        slept: std::cell::Cell<u32>,
        told: std::cell::Cell<u32>,
    }

    impl Count for Noted {
        fn get(&self) -> u32 {
            self.count.get()
        }
        fn tell(&self, count: u32) {
            self.count.set(count);
            self.told.set(self.told.get() + 1);
        }
        fn sleep_while(&self, seen: u32) {
            self.slept.set(self.slept.get() + u32::from(self.count.get() == seen));
        }
    }

    fn noted() -> HandOver<Noted> {
        let zero = || AtomicU32::new(0);
        HandOver { posted: Noted::default(), looked: Noted::default(), main_saw: zero(), render_saw: zero() }
    }

    #[test]
    fn a_tick_is_told_once_and_answered_once() {
        let h = noted();
        assert!(!h.main_sleeps(true), "posted; nobody has looked");
        assert!(h.render_sleeps(), "the tick is there: it looks at once");
        assert!(!h.render_sleeps(), "it has looked: the answer, and its whole sleep");
        assert!(h.main_sleeps(false), "the answer is there: it looks at once");
        // The tick is not through yet: both go round, and every sleep lasts its time.
        for _ in 0..100 {
            assert!(!h.main_sleeps(false) && !h.render_sleeps());
        }
        assert_eq!((h.posted.told.get(), h.looked.told.get()), (1, 1));
        assert_eq!((h.looked.slept.get(), h.posted.slept.get()), (101, 101));
    }

    #[test]
    fn old_news_ends_no_later_sleep() {
        let h = noted();
        h.main_sleeps(true);
        h.render_sleeps();
        h.render_sleeps();
        // The main thread was through without another sleep. A load later it comes with a new tick.
        assert!(!h.main_sleeps(true), "the answer to the tick before");
        // And a render thread that has looked for all sleeps its time.
        h.render_sleeps();
        assert!(!h.render_sleeps());
    }

    #[test]
    fn a_stand_is_said_once_with_what_it_came_to() {
        let stand = Stand::new();
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        stand.slept(Side::Render, at(0), at(2), false);
        stand.slept(Side::Main, at(3), at(5), true);
        stand.slept(Side::Main, at(6), at(7), false);
        assert!(stand.up.load(Relaxed));
        let stood = stand.over(at(9_000)).expect("said");
        let expected = Stood {
            long: Duration::from_secs(9),
            main_sleeps: 2,
            main_slept: Duration::from_millis(3),
            ended_early: 1,
        };
        assert_eq!(stood, expected);
        assert!(is_a_load(&stood));
        assert_eq!(stand.over(at(9_001)), None, "said once");
        // The next one begins from nothing.
        stand.slept(Side::Render, at(20_000), at(20_002), false);
        let short = stand.over(at(20_500)).expect("another");
        assert_eq!((short.main_sleeps, short.ended_early, short.long), (0, 0, Duration::from_millis(500)));
        assert!(!is_a_load(&short));
        assert!(!is_a_load(&Stood { main_sleeps: 0, ..stood }));
        assert!(!is_a_load(&Stood { long: Duration::from_millis(999), ..stood }));
    }

    /// The two threads as the title has them, by the real counts. Their sleeps are made a minute
    /// long: a tick that waited for the end of one would take that.
    #[test]
    fn no_tick_waits_for_the_end_of_a_sleep() {
        let long = |ms| Slept { count: AtomicU32::new(0), ms };
        let h = HandOver { posted: long(60_000), looked: long(60_000), main_saw: AtomicU32::new(0), render_saw: AtomicU32::new(0) };
        let began = Instant::now();
        let (main, render) = ticks(&h, 200);
        assert!(began.elapsed() < Duration::from_secs(50), "{:?}", began.elapsed());
        assert!(main <= 200 && render <= 201, "a tick ended more than a sleep of each: {main}, {render}");
    }

    /// `n` ticks handed over; how many sleeps of the main and the render thread ended early.
    fn ticks<C: Count + Sync>(h: &HandOver<C>, n: u32) -> (u32, u32) {
        let (post, done) = (AtomicU32::new(0), AtomicU32::new(0));
        std::thread::scope(|s| {
            let render = s.spawn(|| {
                let mut early = 0;
                loop {
                    let tick = post.load(Acquire);
                    if tick > n {
                        return early;
                    }
                    done.store(tick, Release);
                    early += u32::from(h.render_sleeps());
                }
            });
            let mut early = 0;
            for tick in 1..=n {
                post.store(tick, Release);
                let mut new = true;
                while done.load(Acquire) != tick {
                    early += u32::from(h.main_sleeps(std::mem::take(&mut new)));
                }
            }
            // The render thread's end is news as a tick is.
            post.store(n + 1, Release);
            h.posted.tell(h.posted.get().wrapping_add(1));
            (early, render.join().unwrap())
        })
    }

    mod model {
        use super::*;
        use loom::sync::atomic::AtomicU32 as Shared;
        use loom::sync::{Arc, Condvar, Mutex};

        /// The count is compared, and the thread lies down, under the lock a wake takes too, as
        /// the system does it. No sleep ends by itself: a lost wake is a deadlock.
        struct Forever {
            count: Shared,
            lock: Mutex<()>,
            change: Condvar,
        }

        impl Forever {
            fn new() -> Self {
                Self { count: Shared::new(0), lock: Mutex::new(()), change: Condvar::new() }
            }
        }

        impl Count for Forever {
            fn get(&self) -> u32 {
                self.count.load(Acquire)
            }
            fn tell(&self, count: u32) {
                self.count.store(count, Release);
                drop(self.lock.lock());
                self.change.notify_all();
            }
            fn sleep_while(&self, seen: u32) {
                let mut lock = self.lock.lock().unwrap();
                while self.count.load(Acquire) == seen {
                    lock = self.change.wait(lock).unwrap();
                }
            }
        }

        /// In every order of the two threads: no tick is missed, none waits for the end of a
        /// sleep, and each ends at most one sleep of either.
        #[test]
        fn two_ticks_are_handed_over_in_every_order() {
            const TICKS: u32 = 2;
            let mut model = loom::model::Builder::new();
            model.preemption_bound = Some(3);
            model.check(|| {
                let zero = || AtomicU32::new(0);
                let h = HandOver { posted: Forever::new(), looked: Forever::new(), main_saw: zero(), render_saw: zero() };
                let all = Arc::new((h, Shared::new(0), Shared::new(0)));
                let theirs = Arc::clone(&all);
                let render = loom::thread::spawn(move || {
                    let (h, post, done) = &*theirs;
                    let mut early = 0;
                    loop {
                        let tick = post.load(Acquire);
                        if tick > TICKS {
                            break;
                        }
                        done.store(tick, Release);
                        early += u32::from(h.render_sleeps());
                    }
                    assert!(early <= TICKS + 1);
                });
                let (h, post, done) = &*all;
                let mut early = 0;
                for tick in 1..=TICKS {
                    post.store(tick, Release);
                    let mut new = true;
                    while done.load(Acquire) != tick {
                        early += u32::from(h.main_sleeps(std::mem::take(&mut new)));
                    }
                }
                assert!(early <= TICKS);
                // The render thread's end is news as a tick is.
                post.store(TICKS + 1, Release);
                h.posted.tell(h.posted.get().wrapping_add(1));
                render.join().unwrap();
            });
        }
    }

    /// How long a tick takes from the main to the render thread and back, by the title's sleeps
    /// and by the hand-over.
    /// `cargo test -p larp-hle --release loadwait::tests::what_a_tick_waits -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn what_a_tick_waits() {
        struct Titles(Slept);
        impl Count for Titles {
            fn get(&self) -> u32 {
                0
            }
            fn tell(&self, _: u32) {}
            fn sleep_while(&self, _: u32) {
                // SAFETY: a plain wait.
                unsafe { windows_sys::Win32::System::Threading::Sleep(self.0.ms) };
            }
        }
        // As in the game: without them a sleep of 1 ms takes up to 15.6.
        crate::runtime::use_console_timers();
        const TICKS: u32 = 1000;
        let each = |took: Duration| took.as_secs_f64() * 1e6 / f64::from(TICKS);
        let ours = hand_over();
        let titles = HandOver {
            posted: Titles(ours.posted),
            looked: Titles(ours.looked),
            main_saw: AtomicU32::new(0),
            render_saw: AtomicU32::new(0),
        };
        let began = Instant::now();
        ticks(&titles, TICKS);
        let by_sleeps = began.elapsed();
        let began = Instant::now();
        ticks(&hand_over(), TICKS);
        println!("a tick: {:.0} us by the title's sleeps, {:.0} us handed over", each(by_sleeps), each(began.elapsed()));
    }
}
