//! How long a frame of the title stands waiting for the card or for its pace, for the medium
//! performance panel's processor time: the frame's time less that is what the processor needs, an
//! estimate and no execution time or critical path measured. And why it stands there ([`Cause`]),
//! for the sentence on what holds the frames back ([`super::limit`]).
//!
//! The title's frame goes through three of its threads (`crate::framewaits` says how they follow
//! each other): the update thread, which the driver's low latency mode puts to sleep before a
//! frame's simulation; the render thread, which waits for the card's fence; and the submit thread,
//! which waits for the frame event, for the card behind a submission and in the swap chain's
//! `Present`. Each of these waits is added to the thread it is made on ([`waited`], [`wait`]); a
//! wait on any other thread (streaming, the pacer) is not a frame's and is not counted.
//!
//! An estimate, since not every wait is known and not all that is counted is one. A thread that
//! stands at a lock or for another thread of the title's counts as working. The call of `Present`
//! is counted whole, and nothing around it: what DXGI, the driver, Streamline or AMD's proxy compute
//! in it cannot be told from their waiting there. The same goes for the call Anti-Lag 2 holds a
//! frame back in.
//!
//! Counted only while the medium or the full panel shows: without them a wait reads one atomic here
//! and no clock.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// The title's threads a frame goes through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Thread {
    Update,
    Render,
    Submit,
}

/// How many threads that are.
pub(super) const THREADS: usize = 3;

/// What a thread waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Cause {
    /// The card: a fence of its work, or the end of a submission.
    Card,
    /// The next frame's time, by the title's own frame limit (`crate::frame`).
    Pace,
    /// The swap chain's `Present`, in which the driver may hold the caller.
    Present,
    /// The low latency modes' sleep. The driver means it: that a frame waits here does not say
    /// what makes it wait.
    Sleep,
}

/// How many causes there are.
pub(super) const CAUSES: usize = 4;

/// Microseconds waited: of each [`Thread`], by [`Cause`].
pub(super) type Waited = [[u64; CAUSES]; THREADS];

/// Whether waits are counted: from one second of the frame line to the next, so that a second
/// counted is a whole one.
static COUNTING: AtomicBool = AtomicBool::new(false);
/// What was [`Waited`] since the last [`second`].
static WAITED: [[AtomicU64; CAUSES]; THREADS] = [const { [const { AtomicU64::new(0) }; CAUSES] }; THREADS];
/// The system's number of each [`Thread`], 0 before it was seen.
static NUMBERS: [AtomicU32; THREADS] = [const { AtomicU32::new(0) }; THREADS];
/// Whether the render thread's waits come here at all ([`render_seen`]).
static RENDER_SEEN: AtomicBool = AtomicBool::new(false);

thread_local! {
    static HERE: Cell<Option<Thread>> = const { Cell::new(None) };
}

/// This is the title's `thread`: said once a frame, where its part of the frame begins.
#[inline]
pub fn on(thread: Thread) {
    if COUNTING.load(Relaxed) {
        HERE.set(Some(thread));
        // SAFETY: a plain call.
        NUMBERS[thread as usize].store(unsafe { GetCurrentThreadId() }, Relaxed);
    }
}

/// The system's number of each [`Thread`] last seen, 0 for none.
pub(super) fn numbers() -> [u32; THREADS] {
    NUMBERS.each_ref().map(|number| number.load(Relaxed))
}

/// The title's fence wait is replaced by one that says its waits here. Without it the render
/// thread's wait for the card is not known, and with it the processor's time is not either.
pub fn render_seen() {
    RENDER_SEEN.store(true, Relaxed);
}

/// This thread waited for `us` microseconds for `cause`.
#[inline]
pub(crate) fn waited(cause: Cause, us: u64) {
    if COUNTING.load(Relaxed) {
        add(&WAITED, HERE.get(), cause, us);
    }
}

fn add(sums: &[[AtomicU64; CAUSES]; THREADS], thread: Option<Thread>, cause: Cause, us: u64) {
    if let Some(thread) = thread {
        sums[thread as usize][cause as usize].fetch_add(us, Relaxed);
    }
}

/// A wait on this thread, from [`wait`] until it is dropped.
pub struct Wait(Cause, Option<Instant>);

/// A wait for `cause` begins on this thread. (The clock is read only on a thread whose waits are counted.)
#[inline]
pub fn wait(cause: Cause) -> Wait {
    Wait(cause, (COUNTING.load(Relaxed) && HERE.get().is_some()).then(Instant::now))
}

impl Drop for Wait {
    fn drop(&mut self) {
        if let Some(since) = self.1 {
            waited(self.0, since.elapsed().as_micros() as u64);
        }
    }
}

/// A second of the frame line ended: what was waited in it, if the whole second was counted; the
/// next one is if `wanted`.
pub(super) fn second(wanted: bool) -> Option<Waited> {
    if !wanted && !COUNTING.load(Relaxed) {
        return None;
    }
    let waited = WAITED.each_ref().map(|causes| causes.each_ref().map(|us| us.swap(0, Relaxed)));
    COUNTING.swap(wanted, Relaxed).then_some(waited)
}

/// Whether the render thread's waits are known ([`render_seen`]).
pub(super) fn render_known() -> bool {
    RENDER_SEEN.load(Relaxed)
}

/// The microseconds the thread that waited longest did. The three run side by side and a wait of
/// one holds the ones before it up in turn, so the sum would count one wait of the card's twice.
fn longest(waited: &Waited) -> u64 {
    waited.iter().map(|causes| causes.iter().sum()).max().unwrap_or(0)
}

/// A frame's wait in ms, from what was `waited` over `frames` frames.
pub(super) fn frame_waited(waited: &Waited, frames: f64, render_known: bool) -> Option<f64> {
    (render_known && frames > 0.0).then(|| longest(waited) as f64 / 1000.0 / frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_waits_as_long_as_its_longest_waiting_thread() {
        // 50 frames: the render thread stood 600 ms at the card's fence, the submit thread 100 ms.
        assert_eq!(frame_waited(&[[0; 4], [600_000, 0, 0, 0], [0, 40_000, 60_000, 0]], 50.0, true), Some(12.0));
        // One thread's waits, one after the other, add up.
        assert_eq!(frame_waited(&[[0, 0, 0, 750_000], [0; 4], [300_000, 400_000, 200_000, 0]], 50.0, true), Some(18.0));
        assert_eq!(frame_waited(&[[0; 4]; 3], 50.0, true), Some(0.0));
    }

    #[test]
    fn no_figure_without_the_render_threads_waits_or_without_a_frame() {
        let waited = [[0; 4], [0; 4], [100_000, 0, 0, 0]];
        assert_eq!(frame_waited(&waited, 50.0, false), None);
        assert_eq!(frame_waited(&waited, 0.0, true), None);
    }

    #[test]
    fn only_the_frames_own_threads_are_counted() {
        let sums = [const { [const { AtomicU64::new(0) }; CAUSES] }; THREADS];
        add(&sums, None, Cause::Card, 5);
        add(&sums, Some(Thread::Render), Cause::Card, 7);
        add(&sums, Some(Thread::Render), Cause::Card, 4);
        add(&sums, Some(Thread::Submit), Cause::Pace, 2);
        add(&sums, Some(Thread::Submit), Cause::Present, 3);
        add(&sums, Some(Thread::Update), Cause::Sleep, 6);
        assert_eq!(sums.map(|causes| causes.map(AtomicU64::into_inner)), [[0, 0, 0, 6], [11, 0, 0, 0], [0, 2, 3, 0]]);
    }
}
