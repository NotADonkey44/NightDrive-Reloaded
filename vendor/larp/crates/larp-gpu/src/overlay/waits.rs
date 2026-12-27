//! How long a frame of the title stands waiting for the card or for its pace, for the medium
//! performance panel's processor time: the frame's time less that is what the processor needs, an
//! estimate and no execution time or critical path measured.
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
//! Counted only while the medium panel shows: without it a wait reads one atomic here and no clock.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// The title's threads a frame goes through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Thread {
    Update,
    Render,
    Submit,
}

/// Whether waits are counted: from one second of the frame line to the next, so that a second
/// counted is a whole one.
static COUNTING: AtomicBool = AtomicBool::new(false);
/// The microseconds each [`Thread`] waited since the last [`second`].
static WAITED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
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
    }
}

/// The title's fence wait is replaced by one that says its waits here. Without it the render
/// thread's wait for the card is not known, and with it the processor's time is not either.
pub fn render_seen() {
    RENDER_SEEN.store(true, Relaxed);
}

/// This thread waited for `us` microseconds.
#[inline]
pub(crate) fn waited(us: u64) {
    if COUNTING.load(Relaxed) {
        add(&WAITED, HERE.get(), us);
    }
}

fn add(sums: &[AtomicU64; 3], thread: Option<Thread>, us: u64) {
    if let Some(thread) = thread {
        sums[thread as usize].fetch_add(us, Relaxed);
    }
}

/// A wait on this thread, from [`wait`] until it is dropped.
pub struct Wait(Option<Instant>);

/// A wait begins on this thread. (The clock is read only on a thread whose waits are counted.)
#[inline]
pub fn wait() -> Wait {
    Wait((COUNTING.load(Relaxed) && HERE.get().is_some()).then(Instant::now))
}

impl Drop for Wait {
    fn drop(&mut self) {
        if let Some(since) = self.0 {
            waited(since.elapsed().as_micros() as u64);
        }
    }
}

/// A second of the frame line ended, with `frames` of the title's in it: how long a frame of it
/// waited, in ms, if the whole second was counted; the next one is if `wanted`.
pub(super) fn second(frames: f64, wanted: bool) -> Option<f64> {
    if !wanted && !COUNTING.load(Relaxed) {
        return None;
    }
    let waited = WAITED.each_ref().map(|us| us.swap(0, Relaxed));
    let whole = COUNTING.swap(wanted, Relaxed);
    if !whole {
        return None;
    }
    frame_waited(waited, frames, RENDER_SEEN.load(Relaxed))
}

/// A frame's wait in ms, from each thread's microseconds over `frames` frames: the longest of the
/// three. They run side by side and a wait of one holds the ones before it up in turn, so the sum
/// would count one wait of the card's twice.
fn frame_waited(waited: [u64; 3], frames: f64, render_seen: bool) -> Option<f64> {
    let longest = waited.into_iter().max().unwrap_or(0);
    (render_seen && frames > 0.0).then(|| longest as f64 / 1000.0 / frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_waits_as_long_as_its_longest_waiting_thread() {
        // 50 frames: the render thread stood 600 ms at the card's fence, the submit thread 100 ms.
        assert_eq!(frame_waited([0, 600_000, 100_000], 50.0, true), Some(12.0));
        assert_eq!(frame_waited([750_000, 0, 0], 50.0, true), Some(15.0));
        assert_eq!(frame_waited([0, 0, 0], 50.0, true), Some(0.0));
    }

    #[test]
    fn no_figure_without_the_render_threads_waits_or_without_a_frame() {
        assert_eq!(frame_waited([0, 0, 100_000], 50.0, false), None);
        assert_eq!(frame_waited([0, 0, 100_000], 0.0, true), None);
    }

    #[test]
    fn only_the_frames_own_threads_are_counted() {
        let sums = [const { AtomicU64::new(0) }; 3];
        add(&sums, None, 5);
        add(&sums, Some(Thread::Render), 7);
        add(&sums, Some(Thread::Render), 4);
        add(&sums, Some(Thread::Submit), 2);
        assert_eq!(sums.map(AtomicU64::into_inner), [0, 11, 2]);
    }
}
