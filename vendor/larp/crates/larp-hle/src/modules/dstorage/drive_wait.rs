//! A worker's priority while it waits for the drive.
//!
//! Where the title keeps every processor busy with threads above normal, a
//! worker of normal priority does not run again when the drive has answered:
//! it stands in line behind them, and a read of 64 KiB takes a millisecond
//! longer (`reads_on_a_full_processor`). Above normal it runs at once. Threads
//! of normal priority Windows itself passes over for one that waited.
//!
//! It is only for the read, which is nearly all waiting: the worker is back at
//! normal before it unpacks, so that it takes no more from the title than
//! before.
//!
//! After Darner's `reads.rs` by trustno1-coder (028244ff29, GPL-3.0-or-later).

use std::marker::PhantomData;
use std::sync::OnceLock;

use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_NORMAL,
};

/// Longer reads stay at normal: what Windows' file cache holds is copied
/// by this thread, and 1 MiB of it is done in a fraction of a millisecond.
const MOST: usize = 1 << 20;

/// `LARP_DSTORAGE_READ_PRIORITY`: on but under Wine, where each change is a
/// round trip to its server and Linux does not raise the thread for it.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        larp_core::switch::asked("LARP_DSTORAGE_READ_PRIORITY").unwrap_or_else(|| !larp_core::wine::on_wine())
    })
}

/// This thread stands above normal while it is there.
pub(super) struct Raised {
    /// It is this thread's: not `Send`.
    _here: PhantomData<*const ()>,
}

/// Raises this thread for a read of `bytes`, where it stands at normal.
pub(super) fn raised(bytes: usize) -> Option<Raised> {
    (bytes <= MOST && on()).then(raise).flatten()
}

fn raise() -> Option<Raised> {
    // SAFETY: the pseudo handle of this thread, for its own priority.
    let raised = unsafe {
        let this = GetCurrentThread();
        GetThreadPriority(this) == THREAD_PRIORITY_NORMAL && SetThreadPriority(this, THREAD_PRIORITY_ABOVE_NORMAL) != 0
    };
    #[cfg(test)]
    tests::RAISES.set(tests::RAISES.get() + u32::from(raised));
    // (not `then_some`: a guard made for nothing would end the raise)
    raised.then(|| Raised { _here: PhantomData })
}

impl Drop for Raised {
    fn drop(&mut self) {
        // SAFETY: as in `raise`, which only makes one where the thread stood at normal.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) };
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL;

    thread_local! {
        /// How often this thread was raised.
        pub(in super::super) static RAISES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    fn priority() -> i32 {
        // SAFETY: this thread's own priority.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    #[test]
    fn a_thread_stands_above_normal_for_the_read_only() {
        if larp_core::wine::on_wine() {
            return;
        }
        // A thread of its own: the test runner's may stand anywhere.
        std::thread::spawn(|| {
            assert_eq!(priority(), THREAD_PRIORITY_NORMAL);
            let read = raise().expect("raised");
            assert_eq!(priority(), THREAD_PRIORITY_ABOVE_NORMAL);
            // One inside another leaves the end to the outer one.
            assert!(raise().is_none());
            assert_eq!(priority(), THREAD_PRIORITY_ABOVE_NORMAL);
            drop(read);
            assert_eq!(priority(), THREAD_PRIORITY_NORMAL);
            // A read that panics leaves it at normal, too.
            let _ = std::panic::catch_unwind(|| {
                let _read = raise();
                std::panic::resume_unwind(Box::new(()));
            });
            assert_eq!(priority(), THREAD_PRIORITY_NORMAL);
            assert!(raised(MOST + 1).is_none(), "a long read is mostly copying where the cache has it");
            // SAFETY: this thread's own priority.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
            assert!(raise().is_none(), "somebody else has chosen this thread's priority");
            assert_eq!(priority(), THREAD_PRIORITY_BELOW_NORMAL);
        })
        .join()
        .unwrap();
    }

    /// How long a read of 64 KiB takes while every processor has a busy
    /// thread of normal priority or of one above, with and without the raise.
    /// At most 10 s for each load. In the folder
    /// `LARP_TEST_READ_DIR` (256 MiB, deleted afterwards), which has to be on
    /// an SSD. Run alone:
    /// `cargo test -p larp-hle --lib reads_on_a_full_processor -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore = "writes 256 MiB and keeps every processor busy; run alone"]
    fn reads_on_a_full_processor() {
        use super::super::joined::tests::BenchFile;
        use super::super::{file_io, io_tally, past_cache};
        use std::sync::atomic::{AtomicBool, Ordering};
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_NO_BUFFERING, FILE_SHARE_READ};
        const READ: usize = 64 << 10;
        const READS: usize = 6000;
        let Some(bench) = BenchFile::new(256 << 20) else { return };
        let file = file_io::reopen(&bench.open(), FILE_SHARE_READ, FILE_FLAG_NO_BUFFERING).expect("past the cache");
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        for (busy, above) in [(0, false), (threads, false), (threads, true)] {
            let stop = AtomicBool::new(false);
            let mut took = [Vec::new(), Vec::new()];
            std::thread::scope(|scope| {
                for _ in 0..busy {
                    scope.spawn(|| {
                        if above {
                            // SAFETY: this thread's own priority.
                            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
                        }
                        while !stop.load(Ordering::Relaxed) {
                            std::hint::spin_loop();
                        }
                    });
                }
                let mut out = vec![0; READ];
                let mut at = 0u64;
                let begun = std::time::Instant::now();
                for n in 0..READS {
                    if begun.elapsed().as_secs() >= 10 {
                        break;
                    }
                    at = (at + 7919 * READ as u64) % ((256 << 20) - READ as u64) / 4096 * 4096;
                    let raise_it = n % 2 == 1;
                    let since = std::time::Instant::now();
                    let raised = raise_it.then(raise).flatten();
                    let mut tally = io_tally::ReadTally::default();
                    past_cache::read(&file, &mut out, at, &mut tally).expect("the bench file");
                    drop(raised);
                    took[usize::from(raise_it)].push(since.elapsed().as_micros() as u64);
                }
                stop.store(true, Ordering::Relaxed);
            });
            for (what, took) in ["at normal", "above normal"].iter().zip(&mut took) {
                took.sort_unstable();
                let at = |q: usize| took[(took.len() - 1) * q / 100];
                let mean = took.iter().sum::<u64>() as f64 / took.len() as f64;
                println!(
                    "{busy} busy threads on {threads}{}, {} reads {what}: median {} us, 90% {}, 99% {}, mean {mean:.0}",
                    if above { " above normal" } else { "" },
                    took.len(),
                    at(50),
                    at(90),
                    at(99)
                );
            }
        }
    }
}
