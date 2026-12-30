//! How many storage workers unpack at normal priority at once.
//!
//! There can be a worker for every processor, and while much is loaded all of them unpack without a
//! pause. At normal priority they then hold every processor, and the title's own threads of normal
//! priority and below wait for one through whole turns of the scheduler. A sound that such a thread
//! has a part in breaks up. All workers below normal are no answer: while other threads keep the
//! processors busy, they get no time, and what a scene needs comes too late.
//!
//! So there are a few places at normal priority. An unpacking that finds one free takes it, which
//! is nearly every one while little is loaded. The others run below the title's threads, on what
//! these leave free. A place that is given back goes to the one that has run below for longest, so
//! that none is left there for long. Only the unpacking itself is done there, where a worker holds
//! no lock.

use std::collections::VecDeque;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST, THREAD_PRIORITY_NORMAL,
};

/// The places at normal priority, and who runs without one.
pub(in crate::modules) struct Places {
    state: Mutex<State>,
}

struct State {
    /// Below 0 while a thread that could not be put below runs at normal without a place.
    free: isize,
    under_way: usize,
    /// Those without a place, the one that began first in front.
    below: VecDeque<Arc<Below>>,
}

/// An unpacking without a place.
struct Below {
    /// Its thread.
    thread: Arc<OwnedHandle>,
    /// It was given a place.
    raised: AtomicBool,
}

/// One unpacking under way; `None` with a place from its start.
struct Unpacking<'a>(&'a Places, Option<Arc<Below>>);

impl Places {
    pub(in crate::modules) const fn new(places: usize) -> Self {
        let free = if places > isize::MAX as usize { isize::MAX } else { places as isize };
        Self { state: Mutex::new(State { free, under_way: 0, below: VecDeque::new() }) }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `unpack` on a worker's thread, which stands at normal priority before and after.
    pub(in crate::modules) fn run<T>(&self, unpack: impl FnOnce() -> T) -> T {
        let _under_way = self.enter();
        unpack()
    }

    fn enter(&self) -> Unpacking<'_> {
        let mut state = self.lock();
        state.under_way += 1;
        // (Without a handle nobody could raise it, so it stays at normal.)
        let thread = if state.free > 0 { None } else { this_thread() };
        let Some(thread) = thread else {
            state.free -= 1;
            return Unpacking(self, None);
        };
        let below = Arc::new(Below { thread, raised: AtomicBool::new(false) });
        state.below.push_back(below.clone());
        drop(state);
        // Its priority is changed without the lock: a thread below everything would hold it.
        step_down(|| below.raised.load(Ordering::Acquire), set_own_priority);
        Unpacking(self, Some(below))
    }
}

impl Drop for Unpacking<'_> {
    fn drop(&mut self) {
        if self.1.is_some() {
            set_own_priority(THREAD_PRIORITY_NORMAL);
        }
        self.0.leave(self.1.as_ref(), |next, priority| {
            // SAFETY: the thread's own handle, which `next` keeps open. Refused, it stays below.
            unsafe { _ = SetThreadPriority(next.thread.as_raw_handle(), priority) };
        });
    }
}

impl Places {
    fn leave(&self, own: Option<&Arc<Below>>, set: impl FnOnce(&Below, i32)) {
        let mut state = self.lock();
        state.under_way -= 1;
        if let Some(own) = own
            && let Some(at) = state.below.iter().position(|b| Arc::ptr_eq(b, own))
        {
            state.below.remove(at);
            return;
        }
        // It had a place, from the start or given.
        let next = if state.free < 0 { None } else { state.below.pop_front() };
        let Some(next) = next else {
            state.free += 1;
            return;
        };
        // The recipient must take this lock to leave. Finish the priority write before
        // it can start its next read, or NORMAL can undo that read's ABOVE_NORMAL.
        step_up(|| next.raised.store(true, Ordering::Release), |priority| set(&next, priority));
        drop(state);
    }
}

/// The thread that was put below lowers itself, unless it was given a place meanwhile. Whichever of
/// this and [`step_up`] sets the priority last, it ends at normal: if the other did first, its mark
/// was there before (its Release store, seen by our Acquire load).
fn step_down(raised: impl FnOnce() -> bool, set: impl Fn(i32)) {
    set(THREAD_PRIORITY_LOWEST);
    if raised() {
        set(THREAD_PRIORITY_NORMAL);
    }
}

/// Another thread gives it a place: the mark first, then the priority.
fn step_up(mark: impl FnOnce(), set: impl FnOnce(i32)) {
    mark();
    set(THREAD_PRIORITY_NORMAL);
}

/// A handle of this thread's that others can use, made once; `None` if Windows gave none.
fn this_thread() -> Option<Arc<OwnedHandle>> {
    thread_local! {
        static HANDLE: Option<Arc<OwnedHandle>> = {
            // SAFETY: the pseudo handle of this thread is always valid here.
            unsafe { BorrowedHandle::borrow_raw(GetCurrentThread()) }.try_clone_to_owned().ok().map(Arc::new)
        };
    }
    HANDLE.with(Clone::clone)
}

fn set_own_priority(priority: i32) {
    // SAFETY: this thread's own priority. Refused, it stays as it is: slower for others, not wrong.
    unsafe { SetThreadPriority(GetCurrentThread(), priority) };
}

/// The places for a PC of so many logical processors: a third of them, at least 2.
pub(in crate::modules) fn default_places(processors: usize) -> usize {
    (processors / 3).max(2)
}

fn places_for(asked: Option<usize>, processors: usize, wine: bool) -> usize {
    if wine { usize::MAX } else { asked.unwrap_or_else(|| default_places(processors)) }
}

static PLACES: OnceLock<Places> = OnceLock::new();

#[cfg(test)]
thread_local! {
    /// How often this thread came through [`unpacking`].
    pub(super) static UNPACKINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Runs `unpack`, the work of a storage worker on one request, by the rule above
/// (`LARP_DSTORAGE_NORMAL_WORKERS`). Under Wine all unpack at normal priority: Linux lets a thread
/// lower its priority, and by default not raise it again.
pub(super) fn unpacking<T>(unpack: impl FnOnce() -> T) -> T {
    #[cfg(test)]
    UNPACKINGS.set(UNPACKINGS.get() + 1);
    PLACES
        .get_or_init(|| {
            let processors = std::thread::available_parallelism().map_or(4, |n| n.get());
            let asked = larp_core::switch::number("LARP_DSTORAGE_NORMAL_WORKERS");
            let places = places_for(asked, processors, larp_core::wine::on_wine());
            tracing::info!(places, "dstorage: workers that unpack at normal priority at once, others below");
            Places::new(places)
        })
        .run(unpack)
}

/// How many requests are being unpacked now.
pub(in crate::modules) fn under_way() -> usize {
    PLACES.get().map_or(0, |places| places.lock().under_way)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use windows_sys::Win32::System::Threading::GetThreadPriority;

    fn priority() -> i32 {
        // SAFETY: this thread's own pseudo handle.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    /// Wine takes a thread's priority and may not keep it.
    fn on_windows() -> bool {
        !larp_core::wine::on_wine()
    }

    #[test]
    fn who_finds_no_place_unpacks_below_the_title_and_is_at_normal_again_after() {
        let places = Places::new(2);
        let inside = Barrier::new(5);
        let mut seen: Vec<i32> = std::thread::scope(|s| {
            let workers: Vec<_> = (0..5)
                .map(|_| {
                    s.spawn(|| {
                        let within = places.run(|| {
                            inside.wait();
                            assert_eq!(places.lock().under_way, 5);
                            let within = priority();
                            inside.wait();
                            within
                        });
                        if on_windows() {
                            assert_eq!(priority(), THREAD_PRIORITY_NORMAL);
                        }
                        within
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        seen.sort_unstable();
        if on_windows() {
            assert_eq!(seen, [-2, -2, -2, 0, 0]);
        }
        assert_eq!(places.lock().free, 2);
        assert_eq!(places.lock().under_way, 0);
    }

    #[test]
    fn a_place_given_back_goes_to_the_one_below_for_longest() {
        use std::sync::mpsc;
        let places = &Places::new(1);
        std::thread::scope(|s| {
            // Three unpackings that begin one after the other and end when told.
            let mut started = Vec::new();
            for _ in 0..3 {
                let (begun, has_begun) = mpsc::channel();
                let (ask, asked) = mpsc::channel::<bool>();
                let (say, said) = mpsc::channel();
                s.spawn(move || {
                    places.run(|| {
                        begun.send(()).unwrap();
                        while asked.recv().unwrap() {
                            say.send(priority()).unwrap();
                        }
                    });
                    say.send(priority()).unwrap();
                });
                has_begun.recv().unwrap();
                started.push((ask, said));
            }
            let now = |n: usize| {
                started[n].0.send(true).unwrap();
                started[n].1.recv().unwrap()
            };
            let end = |n: usize| {
                started[n].0.send(false).unwrap();
                started[n].1.recv().unwrap()
            };
            if on_windows() {
                assert_eq!([now(0), now(1), now(2)], [0, -2, -2]);
            }
            assert_eq!(end(0), THREAD_PRIORITY_NORMAL);
            if on_windows() {
                assert_eq!([now(1), now(2)], [0, -2], "the one that began first");
            }
            end(1);
            if on_windows() {
                assert_eq!(now(2), 0, "a given place is passed on");
            }
            end(2);
        });
        let state = places.lock();
        assert_eq!((state.free, state.under_way, state.below.len()), (1, 0, 0));
    }

    #[test]
    fn a_promotion_cannot_overwrite_the_next_read_boost() {
        let places = Places::new(1);
        let below = Arc::new(Below {
            thread: this_thread().expect("a handle for this thread"),
            raised: AtomicBool::new(false),
        });
        {
            let mut state = places.lock();
            state.free = 0;
            state.under_way = 2;
            state.below.push_back(below.clone());
        }
        // Leaving is the last step before the recipient can boost its next read.
        // Try that step at the last possible instant before the NORMAL write.
        let mut promoted = false;
        places.leave(None, |next, priority| {
            assert!(std::ptr::eq(next, &*below));
            assert_eq!(priority, THREAD_PRIORITY_NORMAL);
            assert!(matches!(places.state.try_lock(), Err(std::sync::TryLockError::WouldBlock)));
            promoted = true;
        });
        assert!(promoted);
        places.leave(Some(&below), |_, _| panic!("nobody else waiting"));
        assert_eq!(places.lock().free, 1);
    }

    #[test]
    fn a_thread_given_a_place_while_it_lowers_itself_ends_at_normal() {
        loom::model(|| {
            use loom::sync::atomic::AtomicBool;
            use loom::sync::{Arc, Mutex};
            // The system's record of the thread's priority: changed by one at a time.
            let thread = Arc::new((AtomicBool::new(false), Mutex::new(THREAD_PRIORITY_NORMAL)));
            let other = thread.clone();
            let giver = loom::thread::spawn(move || {
                step_up(|| other.0.store(true, Ordering::Release), |p| *other.1.lock().unwrap() = p);
            });
            step_down(|| thread.0.load(Ordering::Acquire), |p| *thread.1.lock().unwrap() = p);
            giver.join().unwrap();
            assert_eq!(*thread.1.lock().unwrap(), THREAD_PRIORITY_NORMAL);
        });
    }

    #[test]
    fn a_panic_gives_the_place_and_the_priority_back() {
        for of in [0, 1] {
            let places = Places::new(of);
            std::thread::scope(|s| {
                s.spawn(|| {
                    let run = std::panic::AssertUnwindSafe(|| places.run(|| panic!("a bad stream")));
                    assert!(std::panic::catch_unwind(run).is_err());
                    if on_windows() {
                        assert_eq!(priority(), THREAD_PRIORITY_NORMAL);
                    }
                });
            });
            assert_eq!(places.lock().free, of as isize);
            assert_eq!(places.lock().under_way, 0);
        }
    }

    #[test]
    fn a_third_of_the_processors_unpack_at_normal_and_two_at_least() {
        assert_eq!([1, 4, 6, 8, 12, 16, 32].map(default_places), [2, 2, 2, 2, 4, 5, 10]);
        assert_eq!(places_for(None, 12, false), 4);
        assert_eq!(places_for(Some(0), 12, false), 0);
        assert_eq!(places_for(Some(64), 12, false), 64);
        assert_eq!(places_for(None, 12, true), usize::MAX, "no thread is lowered under Wine");
    }
}
