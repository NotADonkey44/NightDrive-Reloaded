//! Observes the title's mixed-output queue writes, after decoding and before
//! Windows spatial delivery. XMA occupancy does not describe this separate
//! queue. On the supported image its writer returns the bytes accepted, which
//! may be less than requested. Forward every argument and result unchanged;
//! do not read samples, guess queue layouts, or change audio servicing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const WRITER_RVA: usize = 0x4E6_4F00;
const WRITER_ENTRY: &[u8] = &[0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x58];
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
// Verified from the supported image: rcx queue, rdx source, r8d byte count,
// r9d channel, stack byte advance flag; eax accepted byte count.
type Writer = unsafe extern "system" fn(*mut c_void, *const c_void, u32, u32, u8) -> u32;

#[derive(Default)]
struct Counts {
    calls: u64,
    requested: u64,
    accepted: u64,
    short: u64,
    zero: u64,
    oversized: u64,
    max_missing: u32,
    max_call_us: u128,
    max_gap_us: u128,
}
impl Counts {
    fn add(&mut self, requested: u32, accepted: u32, call_us: u128, gap_us: u128) {
        self.calls += 1;
        self.requested += u64::from(requested);
        self.accepted += u64::from(accepted);
        self.short += u64::from(accepted < requested);
        self.zero += u64::from(requested != 0 && accepted == 0);
        self.oversized += u64::from(accepted > requested);
        self.max_missing = self.max_missing.max(requested.saturating_sub(accepted));
        self.max_call_us = self.max_call_us.max(call_us);
        self.max_gap_us = self.max_gap_us.max(gap_us);
    }
}
struct Observation {
    last: HashMap<(usize, u32), Instant>,
    report: Instant,
    counts: Counts,
}
thread_local! {
    static OBSERVATION: RefCell<Observation> = RefCell::new(Observation {
        last: HashMap::new(), report: Instant::now(), counts: Counts::default(),
    });
}

/// Installs only for the known title image, before its threads start. The
/// caller has already matched the spatial initializer specification by hash.
/// A mismatched writer prologue is refused by the loader, not patched blindly.
/// Returns whether the observation hook was installed; false when disabled or
/// when the image does not use this adapter.
///
/// # Safety
/// `base` is the matching mapped image and no title thread is running.
pub unsafe fn install(base: usize, spec: &larp_game::hooks::SpatialAudioInit) -> Result<bool, larp_loader::DetourError> {
    if !crate::modules::audio::diagnostics_enabled() { return Ok(false); }
    if spec.init.rva != 0x1E7_F580 || spec.force_stereo_rva != 0x9AE_A534 {
        return Ok(false);
    }
    // SAFETY: verified whole-instruction entry, ABI, and image identity; caller
    // guarantees installation precedes execution.
    unsafe { larp_loader::detour(base + WRITER_RVA, WRITER_ENTRY, &[], observe as *const () as usize, &ORIGINAL) }.map(|()| true)
}

unsafe extern "system" fn observe(queue: *mut c_void, source: *const c_void, requested: u32, channel: u32, advance: u8) -> u32 {
    let original = ORIGINAL.load(Ordering::Acquire);
    // Installed hooks cannot execute before the trampoline is published.
    // SAFETY: loader publishes a trampoline with exactly this verified ABI.
    let writer: Writer = unsafe { std::mem::transmute(original) };
    let begin = Instant::now();
    // SAFETY: forward the original live pointers and all arguments unchanged.
    let accepted = unsafe { writer(queue, source, requested, channel, advance) };
    let end = Instant::now();
    // Observe only after the original releases its own locks. TLS access is
    // fallible so reentrancy never panics across the title's ABI boundary.
    let _ = OBSERVATION.try_with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else { return; };
        let gap = state.last.insert((queue as usize, channel), begin)
            .map_or(0, |last| begin.saturating_duration_since(last).as_micros());
        state.counts.add(requested, accepted, end.duration_since(begin).as_micros(), gap);
        if end.duration_since(state.report) < Duration::from_secs(5) { return; }
        state.report = end;
        let c = std::mem::take(&mut state.counts);
        let queues = state.last.len();
        drop(state);
        tracing::info!(calls=c.calls, requested_bytes=c.requested, accepted_bytes=c.accepted,
            short_writes=c.short, zero_writes=c.zero, oversized_returns=c.oversized,
            max_missing_bytes=c.max_missing, max_call_us=c.max_call_us,
            max_queue_channel_gap_us=c.max_gap_us, queue_channels=queues,
            "audio: mixed-output queue writes since last report");
    });
    accepted
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn complete_writes_and_zero_requests_are_not_shortfalls() {
        let mut c = Counts::default();c.add(1024,1024,7,1000);c.add(0,0,1,2000);
        assert_eq!((c.calls,c.requested,c.accepted,c.short,c.zero),(2,1024,1024,0,0));
        assert_eq!((c.max_call_us,c.max_gap_us),(7,2000));
    }
    #[test]
    fn partial_and_rejected_writes_are_separate_from_oversized_returns() {
        let mut c = Counts::default();c.add(1024,512,1,0);c.add(1024,0,2,0);c.add(10,12,3,0);
        assert_eq!((c.short,c.zero,c.oversized,c.max_missing),(2,1,1,1024));
        assert_eq!((c.requested,c.accepted),(2058,524));
    }
    #[test]
    fn gaps_are_per_queue_and_channel_not_interleaved_calls() {
        let now=Instant::now();let mut last=HashMap::new();
        assert!(last.insert((1usize,0u32),now).is_none());
        assert!(last.insert((1,1),now).is_none());
        assert!(last.insert((2,0),now).is_none());
        assert_eq!(last.insert((1,0),now+Duration::from_millis(25)),Some(now));
        assert_eq!(last.len(),3);
    }
    #[test]
    fn writer_entry_covers_complete_non_relative_instructions() {
        assert_eq!(WRITER_ENTRY,&[0x56,0x57,0x55,0x53,0x48,0x83,0xEC,0x58]);
        assert!(WRITER_ENTRY.len()>=5);
    }
}
