//! Which dropped kept textures the title asks for again: the measure of a
//! limit on the kept side. A drop that is asked for again within a minute was a
//! read and a copy to the card that room for it would have saved. Only the last
//! [`NAMES_MOST`] drops are remembered, so with more than that in a minute the
//! count is less than the true one.

use std::collections::{HashMap, VecDeque};

use super::Name;
use crate::cardmem::KeptDrop;

/// A name asked for again later than this after its drop is not counted.
const AGAIN_MS: u64 = 60_000;
/// The most names remembered; the oldest goes first.
const NAMES_MOST: usize = 4096;
/// How long a re-requested name stays eligible for eviction pass-over (5 min).
const PROTECT_MS: u64 = 300_000;
/// The most protected names remembered at once; the oldest goes first.
const PROTECT_MOST: usize = 4096;
/// At most this many protected entries are passed over in a single frame.
const PASS_OVERS_PER_FRAME: usize = 16;

/// A remembered drop, consumed by the first request within the time window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "diagnostics"), repr(transparent))]
pub(super) struct Asked {
    /// Why the texture was dropped.
    pub(super) why: KeptDrop,
    /// Bytes of its dropped allocation, not measured reads or copies.
    #[cfg(feature = "diagnostics")]
    pub(super) bytes: u64,
}

/// The names of the kept textures dropped last. Under the handles' lock.
#[derive(Default)]
pub(super) struct Dropped {
    /// The last drop of each name: its place in `order`, when, and why.
    names: HashMap<Name, (u64, u64, Asked)>,
    /// Every drop remembered, oldest first: its number and name.
    order: VecDeque<(u64, Name)>,
    drops: u64,
    /// Bounded SLRU/2Q protected segment: names re-requested within [`AGAIN_MS`]
    /// of eviction, storing `(seq, last_touch_ms)`.
    protected: HashMap<Name, (u64, u64)>,
    protected_order: VecDeque<(u64, Name)>,
    protected_seq: u64,
    /// Frame number and count for [`PASS_OVERS_PER_FRAME`].
    pass_frame: u64,
    pass_count: usize,
}

impl Dropped {
    /// `name`'s kept texture was dropped at `now` (ms).
    pub(super) fn note(&mut self, name: Name, drop: Asked, now: u64) {
        if self.order.len() >= NAMES_MOST
            && let Some((drop, oldest)) = self.order.pop_front()
            // Dropped again since: that drop has a place of its own.
            && self.names.get(&oldest).is_some_and(|last| last.0 == drop)
        {
            self.names.remove(&oldest);
        }
        self.drops += 1;
        self.order.push_back((self.drops, name));
        self.names.insert(name, (self.drops, now, drop));
    }

    /// `name` is asked for at `now` (ms) and is not on the card: why it was
    /// dropped and (in diagnostics) its old bytes, if within the last minute. Told once a drop.
    pub(super) fn asked(&mut self, name: Name, now: u64) -> Option<Asked> {
        let (_, at, drop) = self.names.remove(&name)?;
        (now.saturating_sub(at) <= AGAIN_MS).then_some(drop)
    }

    /// Marks `name` as recently re-requested at `now` (ms), bounding table size
    /// to [`PROTECT_MOST`].
    pub(super) fn protect(&mut self, name: Name, now: u64) {
        if self.protected_order.len() >= PROTECT_MOST
            && let Some((seq, oldest)) = self.protected_order.pop_front()
            && self.protected.get(&oldest).is_some_and(|last| last.0 == seq)
        {
            self.protected.remove(&oldest);
        }
        self.protected_seq += 1;
        self.protected_order.push_back((self.protected_seq, name));
        self.protected.insert(name, (self.protected_seq, now));
    }

    /// Whether `name` is currently in the protected map (cheap lookup before
    /// querying the monotonic clock on cache hits).
    pub(super) fn is_protected(&self, name: Name) -> bool {
        self.protected.contains_key(&name)
    }

    /// Refreshes `name`'s protection timestamp in place if it is currently
    /// active, or drops it if its [`PROTECT_MS`] window has already elapsed.
    pub(super) fn refresh_if_protected(&mut self, name: Name, now: u64) {
        let Some((_, at)) = self.protected.get_mut(&name) else { return };
        if now.saturating_sub(*at) > PROTECT_MS {
            self.protected.remove(&name);
        } else {
            *at = now;
        }
    }

    /// Ends `name`'s current protection when it is evicted, replaced, or retired.
    pub(super) fn clear_protection(&mut self, name: Name) {
        self.protected.remove(&name);
    }

    /// Whether `name` at the head of the eviction queue should be passed over
    /// once on `frame` at `now` (ms). Consumes `name`'s protection on a
    /// successful pass-over (second-chance demotion) so idle protected names
    /// cannot repeatedly evict an active texture. Respects [`PROTECT_MS`] and
    /// the per-frame [`PASS_OVERS_PER_FRAME`] cap.
    pub(super) fn try_pass_over(&mut self, name: Name, now: u64, frame: u64) -> bool {
        if self.protected.is_empty() {
            return false;
        }
        if self.pass_frame != frame {
            self.pass_frame = frame;
            self.pass_count = 0;
        }
        if self.pass_count >= PASS_OVERS_PER_FRAME {
            return false;
        }
        let Some((_, at)) = self.protected.remove(&name) else { return false };
        if now.saturating_sub(at) > PROTECT_MS {
            return false;
        }
        self.pass_count += 1;
        true
    }

    /// Maximum pass-overs allowed during one eviction scan of `kept_len` entries
    /// (at most 3/4 of current kept entries per eviction and at most
    /// [`PASS_OVERS_PER_FRAME`]).
    pub(super) const fn scan_budget(kept_len: usize) -> usize {
        let cap = (kept_len * 3) / 4;
        if cap < PASS_OVERS_PER_FRAME { cap } else { PASS_OVERS_PER_FRAME }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(index: u32) -> Name {
        Name { path: 7, index, first: 0 }
    }

    fn info(why: KeptDrop, _bytes: u64) -> Asked {
        Asked {
            why,
            #[cfg(feature = "diagnostics")]
            bytes: _bytes,
        }
    }

    #[cfg(not(feature = "diagnostics"))]
    #[test]
    fn ordinary_history_has_no_bytes_field_cost() {
        assert_eq!(std::mem::size_of::<(u64, u64, Asked)>(), std::mem::size_of::<(u64, u64, KeptDrop)>());
        assert_eq!(std::mem::size_of::<Option<Asked>>(), std::mem::size_of::<Option<KeptDrop>>());
    }

    #[test]
    fn a_drop_is_told_once_with_its_reason_within_a_minute() {
        let mut dropped = Dropped::default();
        dropped.note(name(1), info(KeptDrop::Target, 12_345), 1_000);
        dropped.note(name(2), info(KeptDrop::Ceiling, 67_890), 1_000);
        dropped.note(name(3), info(KeptDrop::Ceiling, 987), 1_000);
        assert_eq!(dropped.asked(name(9), 1_000), None, "never dropped");
        assert_eq!(dropped.asked(name(1), 61_000), Some(info(KeptDrop::Target, 12_345)));
        assert_eq!(dropped.asked(name(1), 61_000), None, "told once");
        assert_eq!(dropped.asked(name(2), 5_000), Some(info(KeptDrop::Ceiling, 67_890)));
        assert_eq!(dropped.asked(name(3), 61_001), None, "too long ago");
        assert!(dropped.is_empty());
    }

    #[test]
    fn the_oldest_name_goes_first_and_a_later_drop_of_it_stays() {
        let mut dropped = Dropped::default();
        dropped.note(name(0), info(KeptDrop::Target, 10), 0);
        for index in 1..NAMES_MOST as u32 {
            dropped.note(name(index), info(KeptDrop::Target, u64::from(index) + 10), 0);
        }
        // Full: name 0's first drop goes for its second, then name 1's only one.
        dropped.note(name(0), info(KeptDrop::Ceiling, 42), 0);
        dropped.note(name(5_000), info(KeptDrop::Target, 50), 0);
        assert_eq!(dropped.order.len(), NAMES_MOST);
        assert_eq!(dropped.asked(name(0), 0), Some(info(KeptDrop::Ceiling, 42)));
        assert_eq!(dropped.asked(name(1), 0), None);
        assert_eq!(dropped.asked(name(2), 0), Some(info(KeptDrop::Target, 12)));
    }

    #[test]
    fn protected_names_pass_over_once_until_timeout_drop_or_frame_cap() {
        let mut dropped = Dropped::default();
        dropped.protect(name(1), 10_000);
        // Pass-over succeeds once and consumes protection (second-chance demotion).
        assert!(dropped.try_pass_over(name(1), 10_000, 1));
        assert!(!dropped.try_pass_over(name(1), 10_000, 1));
        assert!(!dropped.is_protected(name(1)));
        assert!(!dropped.try_pass_over(name(2), 10_000, 1));

        // Refresh extends the window; expires after PROTECT_MS.
        dropped.protect(name(2), 10_000);
        dropped.refresh_if_protected(name(2), 10_000 + PROTECT_MS - 1);
        assert!(dropped.is_protected(name(2)));
        assert!(!dropped.try_pass_over(name(2), 10_000 + 2 * PROTECT_MS, 2));
        assert!(!dropped.is_protected(name(2)));

        // Drop clears protection immediately.
        dropped.protect(name(3), 20_000);
        dropped.clear_protection(name(3));
        assert!(!dropped.try_pass_over(name(3), 20_000, 3));

        // Per-frame pass-over bound stops after PASS_OVERS_PER_FRAME distinct names.
        for i in 0..=(PASS_OVERS_PER_FRAME as u32) {
            dropped.protect(name(100 + i), 30_000);
        }
        for i in 0..(PASS_OVERS_PER_FRAME as u32) {
            assert!(dropped.try_pass_over(name(100 + i), 30_000, 4));
        }
        assert!(
            !dropped.try_pass_over(name(100 + PASS_OVERS_PER_FRAME as u32), 30_000, 4),
            "frame cap hit"
        );
        // Still protected because frame cap stopped before consuming it; succeeds on next frame.
        assert!(dropped.try_pass_over(name(100 + PASS_OVERS_PER_FRAME as u32), 30_000, 5));

        // 3/4 per-eviction scan cap never blocks eviction of a single entry.
        assert_eq!(Dropped::scan_budget(0), 0);
        assert_eq!(Dropped::scan_budget(1), 0);
        assert_eq!(Dropped::scan_budget(4), 3);
        assert_eq!(Dropped::scan_budget(100), PASS_OVERS_PER_FRAME);
    }

    #[test]
    fn protected_table_is_bounded_and_evicts_oldest() {
        let mut dropped = Dropped::default();
        for i in 0..=PROTECT_MOST as u32 {
            dropped.protect(name(i), 1_000);
        }
        assert_eq!(dropped.protected_order.len(), PROTECT_MOST);
        assert!(!dropped.protected.contains_key(&name(0)));
        assert!(dropped.protected.contains_key(&name(PROTECT_MOST as u32)));
    }
}
