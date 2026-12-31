//! Observations of published XMA blocks at the mixer's read command, not a
//! Windows endpoint underrun detector. The command may arrive after samples
//! were read or in a batch, so a shortfall is evidence to correlate, not proof
//! that the speaker ran dry. No sample or context state is changed here.

use std::cell::RefCell;
use std::time::Instant;

use super::{ContextWords, SLOT_ACTIVE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReadObservation {
    requested: u32,
    ready: u32,
    input_available: bool,
    active: bool,
    full: bool,
    capacity_us: u64,
    ready_us: u64,
}

impl ReadObservation {
    fn from_words(words: ContextWords, requested: u32, state: u8) -> Self {
        let size = words.field(0, 22, 5);
        let read = words.field(9, 0, 5);
        let write = words.field(0, 27, 5);
        let full = size != 0 && read % size == write % size && words.field(1, 31, 1) == 0;
        let ready = if size == 0 { 0 } else if full { size } else { (write % size + size - read % size) % size };
        let duration = |blocks| u64::from(blocks) * super::SAMPLES_PER_BLOCK as u64 * 1_000_000
            / words.channels() as u64 / u64::from(words.rate());
        Self { requested, ready, input_available: words.field(0, 20, 2) != 0,
            active: state == SLOT_ACTIVE && size != 0, full,
            capacity_us: duration(size), ready_us: duration(ready) }
    }
}

#[derive(Default)]
struct ReadCounts {
    commands: u64,
    requested_blocks: u64,
    shortfalls_with_input: u64,
    shortfalls_without_input: u64,
    empty_reads: u64,
    inactive_reads: u64,
    full_reads: u64,
    max_shortfall_blocks: u32,
    min_capacity_us: Option<u64>,
    min_ready_us: Option<u64>,
}

impl ReadCounts {
    fn record(&mut self, observation: ReadObservation) {
        if observation.requested == 0 { return; }
        self.commands = self.commands.saturating_add(1);
        self.requested_blocks = self.requested_blocks.saturating_add(u64::from(observation.requested));
        if !observation.active {
            self.inactive_reads = self.inactive_reads.saturating_add(1);
            return;
        }
        self.empty_reads = self.empty_reads.saturating_add(u64::from(observation.ready == 0));
        self.full_reads = self.full_reads.saturating_add(u64::from(observation.full));
        self.min_capacity_us = Some(self.min_capacity_us.map_or(observation.capacity_us, |n| n.min(observation.capacity_us)));
        self.min_ready_us = Some(self.min_ready_us.map_or(observation.ready_us, |n| n.min(observation.ready_us)));
        let shortfall = observation.requested.saturating_sub(observation.ready);
        if shortfall != 0 {
            let counter = if observation.input_available { &mut self.shortfalls_with_input } else { &mut self.shortfalls_without_input };
            *counter = counter.saturating_add(1);
            self.max_shortfall_blocks = self.max_shortfall_blocks.max(shortfall);
        }
    }
}

struct ReadReport { since: Instant, counts: ReadCounts }
thread_local! {
    static READS: RefCell<Option<ReadReport>> = const { RefCell::new(None) };
}

/// Captures words while the caller already holds the ring lock. Accumulation
/// is thread-local and never locks the voice or wakes/blocks the decoder.
pub(super) fn record_read(words: ContextWords, requested: u32, state: u8) {
    if requested == 0 { return; }
    let observation = ReadObservation::from_words(words, requested, state);
    let _ = READS.try_with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.get_or_insert_with(|| ReadReport { since: Instant::now(), counts: ReadCounts::default() })
            .counts.record(observation);
    });
}

/// Called after command completion and release of all coprocessor locks.
pub(super) fn report_reads() {
    if !super::diagnostics_enabled() { return; }
    let _ = READS.try_with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(report) = slot.as_mut() else { return; };
        if report.since.elapsed().as_secs() < 5 { return; }
        report.since = Instant::now();
        let counts = std::mem::take(&mut report.counts);
        #[cfg(windows)]
        // SAFETY: queries the identity of the calling thread only.
        let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        #[cfg(not(windows))]
        let thread = 0u32;
        tracing::info!(thread, commands = counts.commands, requested_blocks = counts.requested_blocks,
            shortfalls_with_input = counts.shortfalls_with_input, shortfalls_without_input = counts.shortfalls_without_input,
            empty_reads = counts.empty_reads, inactive_reads = counts.inactive_reads,
            full_reads = counts.full_reads, max_shortfall_blocks = counts.max_shortfall_blocks,
            min_capacity_us = ?counts.min_capacity_us, min_ready_us = ?counts.min_ready_us,
            "audio: XMA published blocks at mixer read since last report");
    });
}

#[derive(Default)]
struct WorkerCounts { passes: u64, max_pass_us: u64, max_service_gap_us: u64 }
struct WorkerReport { since: Instant, finished: Instant, active: bool, counts: WorkerCounts }
thread_local! { static WORKER: RefCell<Option<WorkerReport>> = const { RefCell::new(None) }; }

/// Measures worker work and the interval between passes while voices remain
/// active. Service gaps include the intentional park, not just scheduler delay.
pub(super) fn record_worker(started: Instant, active: bool, worker: usize) {
    let finished = Instant::now();
    let micros = |duration: std::time::Duration| u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
    let _ = WORKER.try_with(|slot| {
        let mut slot = slot.borrow_mut();
        let report = slot.get_or_insert_with(|| WorkerReport {
            since: finished, finished, active: false, counts: WorkerCounts::default(),
        });
        if active {
            report.counts.passes = report.counts.passes.saturating_add(1);
            report.counts.max_pass_us = report.counts.max_pass_us.max(micros(finished.duration_since(started)));
            if report.active {
                report.counts.max_service_gap_us = report.counts.max_service_gap_us.max(
                    micros(started.saturating_duration_since(report.finished)));
            }
        }
        report.active = active;
        report.finished = finished;
        if finished.duration_since(report.since).as_secs() < 5 { return; }
        report.since = finished;
        let counts = std::mem::take(&mut report.counts);
        tracing::info!(worker, active_passes = counts.passes, max_pass_us = counts.max_pass_us,
            max_service_gap_us = counts.max_service_gap_us,
            "audio: XMA decoder service since last report");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(size: u32, read: u32, write: u32, writable: bool, valid: u32) -> ContextWords {
        let mut words = ContextWords([0; 16]);
        words.set_field(0, 22, 5, size);
        words.set_field(0, 27, 5, write);
        words.set_field(0, 20, 2, valid);
        words.set_field(1, 31, 1, u32::from(writable));
        words.set_field(9, 0, 5, read);
        words
    }

    #[test]
    fn equal_positions_distinguish_full_from_empty_using_the_writable_bit() {
        assert_eq!(ReadObservation::from_words(words(4, 2, 2, false, 1), 2, SLOT_ACTIVE).ready, 4);
        assert_eq!(ReadObservation::from_words(words(4, 2, 2, true, 1), 2, SLOT_ACTIVE).ready, 0);
        assert_eq!(ReadObservation::from_words(words(1, 0, 0, false, 1), 1, SLOT_ACTIVE).ready, 1);
    }

    #[test]
    fn ring_headroom_uses_sample_rate_and_channel_count_not_graphics_frames() {
        let mut stereo = words(30, 0, 0, false, 1);
        stereo.set_field(1, 27, 2, 3); // 48 kHz.
        stereo.set_field(1, 29, 1, 1); // Two channels.
        let observed = ReadObservation::from_words(stereo, 1, SLOT_ACTIVE);
        // Thirty blocks of 128 i16 samples = 1920 stereo frames = 40 ms.
        assert_eq!(observed.capacity_us, 40_000);
        assert_eq!(observed.ready_us, 40_000);
        stereo.set_field(0, 27, 5, 3);
        stereo.set_field(1, 31, 1, 1);
        assert_eq!(ReadObservation::from_words(stereo, 1, SLOT_ACTIVE).ready_us, 4_000);
    }

    #[test]
    fn wrapped_and_out_of_range_positions_stay_within_the_ring() {
        assert_eq!(ReadObservation::from_words(words(4, 3, 1, true, 1), 2, SLOT_ACTIVE).ready, 2);
        assert_eq!(ReadObservation::from_words(words(4, 7, 5, true, 1), 2, SLOT_ACTIVE).ready, 2);
        assert!(!ReadObservation::from_words(words(0, 3, 1, true, 1), 2, SLOT_ACTIVE).active);
    }

    #[test]
    fn shortfalls_distinguish_available_input_and_inactive_or_ended_voices() {
        let mut counts = ReadCounts::default();
        counts.record(ReadObservation::from_words(words(4, 0, 0, true, 1), 2, SLOT_ACTIVE));
        counts.record(ReadObservation::from_words(words(4, 0, 1, true, 0), 2, SLOT_ACTIVE));
        counts.record(ReadObservation::from_words(words(4, 0, 0, true, 1), 2, super::super::SLOT_DRAINED));
        counts.record(ReadObservation::from_words(words(4, 0, 0, false, 1), 2, SLOT_ACTIVE));
        assert_eq!(counts.commands, 4);
        assert_eq!(counts.requested_blocks, 8);
        assert_eq!(counts.shortfalls_with_input, 1);
        assert_eq!(counts.shortfalls_without_input, 1);
        assert_eq!(counts.inactive_reads, 1);
        assert_eq!(counts.empty_reads, 1);
        assert_eq!(counts.full_reads, 1);
        assert_eq!(counts.max_shortfall_blocks, 2);
    }

    #[test]
    fn a_zero_read_is_not_a_shortfall_and_the_snapshot_is_unchanged() {
        let before = words(4, 0, 0, true, 1);
        let mut counts = ReadCounts::default();
        counts.record(ReadObservation::from_words(before, 0, SLOT_ACTIVE));
        assert_eq!(counts.commands, 0);
        assert_eq!(counts.shortfalls_with_input, 0);
        assert_eq!(before.field(0, 20, 2), 1);
        assert_eq!(before.field(9, 0, 5), 0);
    }

    #[test]
    fn observing_a_real_read_preserves_the_existing_context_update_contract() {
        use super::super::{Slot, Xma};
        use std::sync::atomic::Ordering;
        let mut backing = words(4, 3, 1, true, 1).0;
        let xma = Xma { array: backing.as_mut_ptr() as usize, slots: vec![Slot::default()] };
        xma.slots[0].state.store(SLOT_ACTIVE, Ordering::Release);
        let context = xma.context(0).expect("one context");
        let before = context.snapshot(&super::super::lock(&xma.slots[0].ring));
        assert_eq!(ReadObservation::from_words(before, 2, SLOT_ACTIVE).ready, 2);
        assert!(xma.advance_read_no_wake(0, 2));
        let after = context.snapshot(&super::super::lock(&xma.slots[0].ring));
        let mut expected = before;
        expected.set_field(9, 0, 5, 1);
        expected.set_field(1, 31, 1, 1);
        assert_eq!(after.0, expected.0, "observation must not modify samples, input flags or write position");
    }
}
