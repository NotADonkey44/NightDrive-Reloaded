//! Keeps background work off the title's cores while it is played, on a hybrid
//! processor (`LARP_BACKGROUND_EFFICIENT`, off unless asked for).
//!
//! `larp-hle`'s placement binds the title's threads to the fast cores. The
//! threads that unpack textures are free, so the system runs them there too,
//! and a title thread then shares a core with one or waits for it. For a piece
//! of work that no frame waits for such a thread takes a [`Seat`]: until that
//! is dropped it runs on the efficient cores only. It has none while the title
//! loads, where the player waits for that very work.
//!
//! The limit is a selection of CPU sets, not an affinity mask:
//! - The thread's mask is never touched. A narrower one stays in force, and
//!   there is none to put back.
//! - Another thread can end it without knowing what was before
//!   ([`end_seat`]), as one that waits for a seated thread must.
//!
//! The system keeps a thread on its sets even when others keep them busy and
//! the fast cores are idle. So there are half as many seats as processors in
//! the sets: the others are left to the threads that translate the title's
//! lists, which run there as well and which every frame waits for. A thread
//! that finds no seat left runs on every core, as without this.

use std::marker::PhantomData;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetProcessDefaultCpuSets, SetThreadSelectedCpuSets,
};

struct Cores {
    /// The ids of the efficient cores' CPU sets.
    sets: Vec<u32>,
    /// Seats nobody has. Only a count: what a thread does under its seat is
    /// ordered by nothing here.
    free: AtomicUsize,
    /// Pipelines nothing asked for take seats too.
    pipelines: bool,
}

static CORES: OnceLock<Cores> = OnceLock::new();

/// Has background work run on the processors in `cpus` (processor group 0),
/// the efficient cores the title's threads are not bound to; with `pipelines`
/// also the pipelines made in play that nothing asked for. Whether it will:
/// not under Wine, which has no CPU sets, nor where the system has none free
/// for each of `cpus` or the user gave the whole process some. Called once,
/// before any title code runs.
pub fn set_efficient_cpus(cpus: usize, pipelines: bool) -> bool {
    if crate::host::on_wine() || process_has_sets() {
        return false;
    }
    let Some(sets) = crate::driverthreads::sets_of(cpus) else { return false };
    CORES.set(Cores::new(sets, pipelines)).is_ok()
}

/// Whether the process was given CPU sets of its own (by the user, from
/// outside). Not to be asked under Wine.
fn process_has_sets() -> bool {
    let mut n = 0;
    // SAFETY: the process's own pseudo handle and a writable count, for a
    // query that reads no ids.
    let told = unsafe { GetProcessDefaultCpuSets(GetCurrentProcess(), std::ptr::null_mut(), 0, &mut n) };
    told == 0 || n != 0
}

/// Whether there may be a seat to take now. Cheap: for the caller to ask
/// before it finds out whether its work is of the kind.
pub fn seats_given() -> bool {
    CORES.get().is_some() && crate::pipeline::in_play()
}

/// A seat for unpacking what no frame and no script waits for.
pub fn unpacking() -> Option<Seat<'static>> {
    CORES.get()?.seat(crate::pipeline::in_play(), None)
}

/// Whether pipelines take seats: then a thread that waits for one has the
/// workers' ended ([`end_seat`]).
pub(crate) fn pipelines() -> bool {
    CORES.get().is_some_and(|cores| cores.pipelines)
}

/// A seat for making a pipeline that nothing asked for. `held` is the worker's
/// own mark, by which [`lost`] knows of the seat.
pub(crate) fn making(held: &'static Mutex<bool>) -> Option<Seat<'static>> {
    CORES.get().filter(|cores| cores.pipelines)?.seat(crate::pipeline::in_play(), Some(held))
}

/// The worker whose mark `held` is never returns: the driver's compiler
/// crashed under it, so its seat is not dropped. Given back here if it had one.
pub(crate) fn lost(held: &Mutex<bool>) {
    if let Some(cores) = CORES.get() {
        cores.lost(held);
    }
}

/// Lets `thread` run on every core again. Its seat stays taken until it drops
/// it. Nothing happens to a thread without one.
pub(crate) fn end_seat(thread: HANDLE) {
    select(thread, &[]);
}

/// Has `thread` run on the CPU `sets` only; with none of them, on every one it
/// may. Whether the system took it.
fn select(thread: HANDLE, sets: &[u32]) -> bool {
    let ids = if sets.is_empty() { std::ptr::null() } else { sets.as_ptr() };
    // SAFETY: a thread handle of this process and as many ids as are named; a
    // null pointer with 0 ids takes the selection away.
    unsafe { SetThreadSelectedCpuSets(thread, ids, sets.len() as u32) != 0 }
}

fn this_thread() -> HANDLE {
    // SAFETY: a plain call; the pseudo handle needs no close.
    unsafe { GetCurrentThread() }
}

/// While it lives, its thread runs on the efficient cores only.
#[must_use]
pub struct Seat<'a> {
    cores: &'a Cores,
    /// Set while the seat is taken, for one whose thread may never return:
    /// who clears it gives the seat back ([`Cores::lost`]).
    held: Option<&'a Mutex<bool>>,
    /// Dropped on the thread it was given to.
    _thread: PhantomData<*const ()>,
}

impl Cores {
    fn new(sets: Vec<u32>, pipelines: bool) -> Self {
        Self { free: AtomicUsize::new((sets.len() / 2).max(1)), sets, pipelines }
    }

    /// A seat for this thread, while the title is in play and one is left.
    fn seat<'a>(&'a self, in_play: bool, held: Option<&'a Mutex<bool>>) -> Option<Seat<'a>> {
        if !in_play || self.free.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1)).is_err() {
            return None;
        }
        if let Some(held) = held {
            *held.lock().unwrap_or_else(|e| e.into_inner()) = true;
        }
        // Given back by its drop if the system refuses.
        let seat = Seat { cores: self, held, _thread: PhantomData };
        select(this_thread(), &self.sets).then_some(seat)
    }

    /// Gives back the seat `held` marks as taken, if it does.
    fn lost(&self, held: &Mutex<bool>) {
        if std::mem::take(&mut *held.lock().unwrap_or_else(|e| e.into_inner())) {
            self.free.fetch_add(1, Relaxed);
        }
    }
}

impl Drop for Seat<'_> {
    fn drop(&mut self) {
        select(this_thread(), &[]);
        match self.held {
            Some(held) => self.cores.lost(held),
            None => _ = self.cores.free.fetch_add(1, Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::{
        GetProcessAffinityMask, GetThreadSelectedCpuSets, OpenThread, SetThreadAffinityMask,
        THREAD_SET_LIMITED_INFORMATION,
    };

    /// No limit: what [`selected`] gives without a seat.
    const EVERY: Vec<u32> = Vec::new();

    /// The CPU sets this thread is limited to.
    fn selected() -> Vec<u32> {
        let (mut ids, mut n) = ([0; 64], 0);
        // SAFETY: this thread's pseudo handle and room for as many ids as named.
        let told = unsafe { GetThreadSelectedCpuSets(this_thread(), ids.as_mut_ptr(), 64, &mut n) };
        assert_ne!(told, 0);
        ids[..n as usize].to_vec()
    }

    /// The first two processors this process may use, and their sets; none
    /// where the system has no CPU sets to give.
    fn two() -> Option<(usize, Vec<u32>)> {
        if crate::host::on_wine() {
            return None;
        }
        let (mut process, mut system) = (0, 0);
        // SAFETY: the process's own pseudo handle and two writable masks.
        assert_ne!(unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system) }, 0);
        let first = process & process.wrapping_neg();
        let rest = process & !first;
        let cpus = first | rest & rest.wrapping_neg();
        let sets = crate::driverthreads::sets_of(cpus);
        if sets.as_ref().is_none_or(|sets| sets.len() != 2) {
            eprintln!("skipped: no CPU sets for processors {cpus:#x}");
            return None;
        }
        Some((cpus, sets?))
    }

    #[test]
    fn half_as_many_seats_as_processors_and_none_out_of_play() {
        let Some((_, sets)) = two() else { return };
        let cores = Cores::new(sets.clone(), false);
        assert!(cores.seat(false, None).is_none(), "while the title loads");
        assert_eq!(selected(), EVERY);
        let first = cores.seat(true, None).expect("a seat");
        assert_eq!(selected(), sets);
        let on_another = |work: &(dyn Fn() + Sync)| std::thread::scope(|s| s.spawn(work).join().unwrap());
        on_another(&|| {
            assert!(cores.seat(true, None).is_none(), "a second one for two processors");
            assert_eq!(selected(), EVERY, "it runs on every core");
        });
        drop(first);
        assert_eq!(selected(), EVERY);
        on_another(&|| {
            let _again = cores.seat(true, None).expect("the seat is free again");
            assert_eq!(selected(), sets);
        });
        for (processors, seats) in [(1, 1), (4, 2), (5, 2), (16, 8)] {
            assert_eq!(Cores::new(vec![0; processors], false).free.into_inner(), seats, "{processors}");
        }
    }

    /// A set the system does not know: it refuses, and the seat is free again.
    #[test]
    fn a_seat_the_system_refuses_is_given_back() {
        if crate::host::on_wine() {
            return;
        }
        let cores = Cores::new(vec![u32::MAX], false);
        for _ in 0..3 {
            assert!(cores.seat(true, None).is_none());
        }
        assert_eq!(cores.free.load(Relaxed), 1);
        assert_eq!(selected(), EVERY);
    }

    #[test]
    fn a_seat_ends_with_a_panic_in_the_work() {
        let Some((_, sets)) = two() else { return };
        let cores = Cores::new(sets, false);
        let work = std::panic::AssertUnwindSafe(|| {
            let _seat = cores.seat(true, None).expect("a seat");
            // No message and no backtrace.
            std::panic::resume_unwind(Box::new(()));
        });
        assert!(std::panic::catch_unwind(work).is_err());
        assert_eq!((selected(), cores.free.load(Relaxed)), (EVERY, 1));
    }

    /// A worker the compiler crashed under never drops its seat: it is given
    /// back for it, and one that was dropped is not given back again.
    #[test]
    fn a_lost_workers_seat_is_given_back_once() {
        let Some((_, sets)) = two() else { return };
        let cores = Cores::new(sets, true);
        let held = Mutex::new(false);
        let free = || cores.free.load(Relaxed);
        cores.lost(&held);
        assert_eq!(free(), 1, "it had none");
        for returns in [false, true, false] {
            std::thread::scope(|s| {
                s.spawn(|| {
                    let seat = cores.seat(true, Some(&held)).expect("a seat");
                    assert_eq!(free(), 0);
                    if returns { drop(seat) } else { std::mem::forget(seat) }
                });
            });
            assert_eq!(free(), usize::from(returns));
            cores.lost(&held);
            cores.lost(&held);
            assert_eq!(free(), 1, "returned: {returns}");
        }
        // Counted as lost while it still works: its own drop adds nothing.
        let seat = cores.seat(true, Some(&held)).expect("a seat");
        cores.lost(&held);
        drop(seat);
        assert_eq!(free(), 1);
        // One the system refuses leaves no mark.
        let none = Cores::new(vec![u32::MAX], true);
        assert!(none.seat(true, Some(&held)).is_none());
        none.lost(&held);
        assert_eq!(none.free.load(Relaxed), 1);
    }

    #[test]
    fn a_narrower_mask_outlives_the_seat() {
        let Some((cpus, sets)) = two() else { return };
        std::thread::spawn(move || {
            let narrow = cpus & cpus.wrapping_neg();
            // SAFETY: this thread's own pseudo handle; the call gives the mask before it.
            let set = |mask| unsafe { SetThreadAffinityMask(this_thread(), mask) };
            assert_ne!(set(narrow), 0);
            let cores = Cores::new(sets, false);
            let seat = cores.seat(true, None).expect("a seat");
            assert_eq!(set(narrow), narrow, "under the seat");
            drop(seat);
            assert_eq!(set(narrow), narrow, "after it");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_waiting_thread_ends_anothers_seat() {
        let Some((_, sets)) = two() else { return };
        let cores = Cores::new(sets.clone(), true);
        let (told, tid) = std::sync::mpsc::channel();
        let (ended, wait) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|s| {
            let cores = &cores;
            let worker = s.spawn(move || {
                let seat = cores.seat(true, None).expect("a seat");
                assert_eq!(selected(), sets);
                // SAFETY: a plain call.
                told.send(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }).unwrap();
                wait.recv().unwrap();
                assert_eq!(selected(), EVERY, "it still works, now on every core");
                drop(seat);
                assert_eq!(selected(), EVERY);
            });
            // SAFETY: the thread lives until it is told below.
            let thread = unsafe { OpenThread(THREAD_SET_LIMITED_INFORMATION, 0, tid.recv().unwrap()) };
            assert!(!thread.is_null());
            end_seat(thread);
            // SAFETY: the handle opened above, closed once.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(thread) };
            ended.send(()).unwrap();
            worker.join().unwrap();
        });
        assert_eq!(cores.free.load(Relaxed), 1);
    }
}
