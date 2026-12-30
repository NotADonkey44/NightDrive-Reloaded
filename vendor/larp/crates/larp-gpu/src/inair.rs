//! How many host lists may be in the air (sent to the card and not landed)
//! before the submitting thread waits for fewer.
//!
//! A list holds its dynamic descriptor slots, its upload memory, its scratch
//! chunks and its own command memory until it lands, and a frame's lists held
//! all at once ran the slots out: what asks for a slot then is not made. So
//! there is a limit. A low one costs time: the thread stands there with the
//! frame while the card works through what it has.
//!
//! [`LEAST`] is the default. More only where what the lists hold is there
//! twice over: by the card's and the PC's memory ([`ceiling`], fixed for the
//! run), and by what is held and free right now ([`allowed`], looked at with
//! every submission and every landing). Where that runs short, the thread waits at
//! the lower limit again, and only until enough came back.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

/// Always allowed. (128 stopped the submitting thread twice a frame for
/// 92-103 ms in all while the card stood idle 64-113 ms a frame, in three
/// runs; 32 settled the flights three times a frame in one run and 64 still
/// 1.3-1.7 times in another, with 12,919 tables asked and none refused; watch
/// "tables asked, N refused".)
const LEAST: usize = 256;
/// While at least a quarter of the dynamic slots is free.
const MORE: usize = 384;
/// While at least half of them is.
const MOST: usize = 512;

/// What `LARP_LISTS_IN_AIR` may ask for.
const ASKED: std::ops::RangeInclusive<usize> = 64..=1024;

/// Under this much PC memory only [`LEAST`]: a host list alone is some
/// 0.7 MB of it. (Windows reports a little under the installed size.)
const RAM_FOR_MORE: u64 = 14 << 30;
/// From this much, a PC of 24 GB, [`MOST`].
const RAM_FOR_MOST: u64 = 22 << 30;

/// The most this PC may have, whatever is free: `card` and `ram` are the
/// card's and the PC's memory in bytes (0: not known, which is little).
/// List scratch lies in the card's memory where the CPU can write there, and
/// what the title let go of stays there until the lists before it landed.
fn ceiling(asked: Option<&std::ffi::OsStr>, card: u64, ram: u64) -> usize {
    use larp_core::switch::{match_word, number_in};
    if asked.and_then(|v| v.to_str()).and_then(|s| match_word(s, &["auto"])).is_none() {
        return number_in::<usize>("LARP_LISTS_IN_AIR", asked)
            .map_or(LEAST, |n| n.clamp(*ASKED.start(), *ASKED.end()));
    }
    if card < crate::cardmem::SMALL_CARD || ram < RAM_FOR_MORE {
        LEAST
    } else if ram < RAM_FOR_MOST {
        MORE
    } else {
        MOST
    }
}

/// How much of a view heap's dynamic slots is free.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum Free {
    /// Under a quarter.
    Little = 0,
    /// A quarter and more.
    Quarter = 1,
    /// Half and more.
    Half = 2,
}

impl Free {
    fn of(free: u32, all: u32) -> Self {
        if free >= all.div_ceil(2) {
            Self::Half
        } else if free >= all.div_ceil(4) {
            Self::Quarter
        } else {
            Self::Little
        }
    }
}

/// The most lists in the air now: `ceiling`, less where the fullest view heap
/// has too few slots `free`, and [`LEAST`] once the lists `hold` more than a
/// thirty-second of the `card`'s memory in scratch and uploads (384 MB of
/// 12 GB), or while the card is full whatever it holds: no `room` is left under
/// its target ([`crate::cardmem::list_room`]; `None`, not known, changes nothing).
fn allowed(ceiling: usize, free: Free, hold: u64, card: u64, room: Option<u64>) -> usize {
    let most = match free {
        _ if room == Some(0) => LEAST,
        _ if hold > card / 32 => LEAST,
        Free::Little => LEAST,
        Free::Quarter => MORE,
        Free::Half => usize::MAX,
    };
    ceiling.min(most)
}

/// The run's [`ceiling`], and the card's memory.
static LIMITS: OnceLock<(usize, u64)> = OnceLock::new();

/// Read the adapter and system memory before publishing the host. The
/// first submission already holds locks when it asks for its limit.
pub(crate) fn start(host: &crate::host::Host) {
    LIMITS.get_or_init(|| {
        let card = crate::cardmem::known_card_memory(host);
        let ram = crate::host::physical_memory().map_or(0, |m| m.total_bytes);
        let ceiling = ceiling(std::env::var_os("LARP_LISTS_IN_AIR").as_deref(), card, ram);
        tracing::info!(
            most = ceiling,
            card_mb = card >> 20,
            ram_mb = ram >> 20,
            "submissions: up to {ceiling} command lists, at most {} with no card room (LARP_LISTS_IN_AIR)",
            ceiling.min(LEAST)
        );
        (ceiling, card)
    });
}

/// How many lists may be in the air now. The line can be locked here.
pub(crate) fn most() -> usize {
    let Some(&(ceiling, card)) = LIMITS.get() else { return LEAST };
    if ceiling <= LEAST {
        return ceiling;
    }
    let hold = HELD.now();
    // The room as of the frame's last look at the card: one load, no look here.
    allowed(ceiling, slots_free(&HEAPS), hold, card, crate::cardmem::list_room())
}

// A spare trim updates the total and spare bytes separately. Subtracting
// those statistics mid-trim can hide scratch that a list still holds.
// Relaxed suffices here and below: the count publishes no buffer contents.
static HELD: AtomicU64 = AtomicU64::new(0);

/// Scratch or upload bytes charged to one list until reset or drop.
#[derive(Default)]
pub(crate) struct Held(u64);

impl Held {
    /// Charge a buffer once when the list takes it. Smaller limits never
    /// read HELD and need no shared counter updates.
    pub(crate) fn add(&mut self, bytes: u64) {
        if LIMITS.get().is_some_and(|&(ceiling, _)| ceiling > LEAST) {
            self.set(&HELD, self.0 + bytes);
        }
    }

    /// A twinned chunk keeps an equal-sized upload buffer until the same reset.
    /// Count what was acquired, including chunks reused from the spare pool.
    pub(crate) fn add_scratch(&mut self, size: u64, has_upload: bool) {
        self.add(if has_upload { size.saturating_mul(2) } else { size });
    }

    /// Release all the bytes of this list together at reset.
    pub(crate) fn clear(&mut self) {
        if self.0 != 0 {
            self.set(&HELD, 0);
        }
    }

    fn set(&mut self, total: &impl Word, bytes: u64) {
        total.add(bytes.wrapping_sub(self.0));
        self.0 = bytes;
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.clear();
    }
}

/// One counter per outcome. A report between two increments of the same
/// submission could otherwise show more limited submissions than total.
static SENT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn record(counts: &[AtomicU64; 2], limited: bool) {
    counts[usize::from(limited)].fetch_add(1, Relaxed);
}

fn totals(mut take: impl FnMut(usize) -> u64) -> [u64; 2] {
    let at_ceiling = take(0);
    let less = take(1);
    [at_ceiling.saturating_add(less), less]
}

/// A submission was sent with `most` allowed ([`most`]).
pub(crate) fn sent(most: usize) {
    record(&SENT, LIMITS.get().is_some_and(|&(ceiling, _)| most < ceiling));
}

/// For the frame-rate line: how often less was allowed than the PC may have.
pub(crate) fn line() {
    let [all, less] = totals(|i| SENT[i].swap(0, Relaxed));
    if let Some((ceiling, _)) = LIMITS.get()
        && all != 0
    {
        tracing::debug!(
            "lists in the air: at most {ceiling} on this PC; less in {less} of {all} submissions, for want of \
             descriptor slots or memory"
        );
    }
}

/// View heaps with less than half of their dynamic slots free, and from bit 32
/// on those with less than a quarter. One word: [`most`] reads it with no lock
/// while a heap goes from one level to another, and finds one of the two, never
/// one between them that allows more lists than either.
static HEAPS: AtomicU64 = AtomicU64::new(0);

/// [`HEAPS`] and [`HELD`]. A trait so that `loom` can model the functions below.
trait Word {
    fn add(&self, n: u64);
    fn now(&self) -> u64;
}

impl Word for AtomicU64 {
    fn add(&self, n: u64) {
        self.fetch_add(n, Relaxed);
    }

    fn now(&self) -> u64 {
        self.load(Relaxed)
    }
}

/// The level of the fullest heap.
fn slots_free(heaps: &impl Word) -> Free {
    let heaps = heaps.now();
    if heaps >> 32 != 0 {
        Free::Little
    } else if heaps != 0 {
        Free::Quarter
    } else {
        Free::Half
    }
}

/// A heap goes from one level ([`Free`]) to another.
fn publish(heaps: &impl Word, was: u8, now: u8) {
    let part = |level: u8| u64::from(level < Free::Half as u8) | (u64::from(level < Free::Quarter as u8) << 32);
    heaps.add(part(now).wrapping_sub(part(was)));
}

/// One view heap's part in [`HEAPS`]. A heap that goes takes it back.
pub(crate) struct Slots {
    /// As [`Free`].
    level: AtomicU8,
    heaps: &'static AtomicU64,
}

impl Default for Slots {
    fn default() -> Self {
        Self::among(&HEAPS)
    }
}

impl Slots {
    fn among(heaps: &'static AtomicU64) -> Self {
        Self { level: AtomicU8::new(Free::Half as u8), heaps }
    }

    /// `free` of the heap's `all` dynamic slots are left. Called under the
    /// lock the slots are taken and given back under.
    #[inline]
    pub(crate) fn note(&self, free: u32, all: u32) {
        let now = Free::of(free, all) as u8;
        if self.level.load(Relaxed) != now {
            self.change(now);
        }
    }

    #[cfg(test)]
    pub(crate) fn free(&self) -> Free {
        [Free::Little, Free::Quarter, Free::Half][usize::from(self.level.load(Relaxed))]
    }

    #[cold]
    fn change(&self, now: u8) {
        publish(self.heaps, self.level.swap(now, Relaxed), now);
    }
}

impl Drop for Slots {
    fn drop(&mut self) {
        self.change(Free::Half as u8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    #[test]
    fn a_limited_submission_is_reported_in_full_even_between_counter_reads() {
        let counts = [const { AtomicU64::new(0) }; 2];
        let first = totals(|i| {
            let value = counts[i].swap(0, Relaxed);
            if i == 0 {
                record(&counts, true);
                record(&counts, false);
            }
            value
        });
        let second = totals(|i| counts[i].swap(0, Relaxed));
        assert_eq!(first, [1, 1]);
        assert_eq!(second, [1, 0]);
    }

    #[test]
    fn twinned_scratch_counts_both_buffers_until_reset() {
        const NAME: &str = "twinned_scratch_counts_both_buffers_until_reset";
        crate::host::alone_in_process::alone(module_path!(), NAME, &[], || {
            LIMITS.set((MOST, 12 * GB)).expect("fresh process");
            let mut scratch = Held::default();
            for _ in 0..47 {
                scratch.add_scratch(4 << 20, true);
            }
            scratch.add_scratch(4 << 20, false);
            scratch.add_scratch(4 << 20, false);
            assert_eq!(HELD.load(Relaxed), 384 << 20);
            assert_eq!(most(), MOST);
            scratch.add_scratch(256 << 10, true);
            assert_eq!(most(), LEAST);
            scratch.clear();
            assert_eq!(HELD.load(Relaxed), 0);
            assert_eq!(most(), MOST);
        });
    }

    #[test]
    fn a_spare_trim_cannot_hide_bytes_held_by_lists() {
        crate::host::alone_in_process::alone(module_path!(), "a_spare_trim_cannot_hide_bytes_held_by_lists", &[], || {
            use crate::host::ALIVE;
            LIMITS.set((MOST, 12 * GB)).expect("fresh process");
            let mut scratch = Held::default();
            let mut uploads = Held::default();
            scratch.add(384 << 20);
            uploads.add(1 << 20);
            // 384 MiB in use and a 4 MiB spare, plus 1 MiB of uploads.
            ALIVE[2].store(388 << 20, Relaxed);
            ALIVE[4].store(4 << 20, Relaxed);
            ALIVE[7].store(1 << 20, Relaxed);
            assert_eq!(most(), LEAST);
            ALIVE[2].fetch_sub(4 << 20, Relaxed);
            assert_eq!(most(), LEAST, "trim has only updated the total so far");
            ALIVE[4].fetch_sub(4 << 20, Relaxed);
            assert_eq!(most(), LEAST);
            uploads.clear();
            assert_eq!(most(), MOST, "exactly a thirty-second");
            uploads.add(1);
            assert_eq!(most(), LEAST);
            drop(uploads);
            assert_eq!(most(), MOST);
            drop(scratch);
            assert_eq!(HELD.load(Relaxed), 0);
        });
    }

    #[test]
    fn the_host_publishes_list_limits_before_the_first_submission() {
        crate::host::alone_in_process::alone(
            module_path!(),
            "the_host_publishes_list_limits_before_the_first_submission",
            &[("LARP_LISTS_IN_AIR", "128")],
            || {
                if crate::host::host().is_none() {
                    eprintln!("skipped: no host GPU here");
                    return;
                }
                assert_eq!(LIMITS.get().map(|limits| limits.0), Some(128));
                assert_eq!(most(), 128);
            },
        );
    }

    #[test]
    fn a_large_card_needs_an_explicit_request_for_more_lists() {
        for ram in [16 * GB, 32 * GB] {
            assert_eq!(ceiling(None, 12 * GB, ram), 256);
            assert_eq!(ceiling(Some(" ".as_ref()), 12 * GB, ram), 256);
            assert_eq!(ceiling(Some("128".as_ref()), 12 * GB, ram), 128);
        }
        assert_eq!(ceiling(Some(" AUTO ".as_ref()), 12 * GB, 32 * GB), 512);
    }

    #[test]
    fn more_lists_need_a_larger_card_and_the_pcs_memory() {
        // (Reported sizes: an 8 GB card, one of 10, 12 and 24; PCs of 8, 12, 16, 24 and 32 GB.)
        for (card, ram, most) in [
            (8 * GB, 32 * GB, LEAST),
            (10 * GB - 1, 32 * GB, LEAST),
            (12 * GB, 8 * GB, LEAST),
            (12 * GB, 12 * GB, LEAST),
            (12 * GB, 15 * GB, MORE),
            (12 * GB, 16 * GB, MORE),
            (12 * GB, 23 * GB, MOST),
            (24 * GB, 32 * GB, MOST),
            // Not known.
            (0, 32 * GB, LEAST),
            (12 * GB, 0, LEAST),
        ] {
            assert_eq!(ceiling(Some("auto".as_ref()), card, ram), most, "card {card}, PC {ram}");
        }
        for (asked, most) in [(256, 256), (64, 64), (1, 64), (640, 640), (5000, 1024)] {
            assert_eq!(ceiling(Some(asked.to_string().as_ref()), 0, 0), most);
        }
    }

    #[test]
    fn short_slots_or_memory_lower_it_and_nothing_goes_under_the_least() {
        let card = 12 * GB;
        let allowed = |ceiling, free, hold, card| {
            // With room on the card, and where the system does not say.
            let known = super::allowed(ceiling, free, hold, card, Some(64 << 10));
            assert_eq!(super::allowed(ceiling, free, hold, card, None), known);
            known
        };
        for (free, most) in [(Free::Little, LEAST), (Free::Quarter, MORE), (Free::Half, MOST)] {
            assert_eq!(allowed(MOST, free, 384 << 20, card), most, "{free:?}");
            assert_eq!(allowed(MOST, free, (384 << 20) + 1, card), LEAST, "{free:?}, the lists hold too much");
            assert_eq!(allowed(LEAST, free, 0, card), LEAST);
            // Asked for: a lower number holds, a higher one only with the slots for it.
            assert_eq!(allowed(100, free, u64::MAX, card), 100);
        }
        assert_eq!(allowed(MORE, Free::Half, 0, card), MORE);
        assert_eq!(allowed(1024, Free::Half, 0, card), 1024);
        assert_eq!(allowed(1024, Free::Quarter, 0, card), MORE);
    }

    /// A large card can be full too: with other programs on it, or by the
    /// textures the title streams.
    #[test]
    fn a_full_card_gets_the_least_whatever_its_size() {
        for card in [10 * GB, 12 * GB, 24 * GB] {
            for ceiling in [MORE, MOST, 1024] {
                assert_eq!(allowed(ceiling, Free::Half, 0, card, Some(0)), LEAST, "{card}, {ceiling}");
                assert_eq!(allowed(ceiling, Free::Half, 0, card, Some(64 << 10)), ceiling, "{card}, {ceiling}");
            }
            // A lower number asked for holds.
            assert_eq!(allowed(100, Free::Half, 0, card, Some(0)), 100);
        }
    }

    #[test]
    fn a_quarter_and_a_half_are_of_the_heaps_own_slots() {
        let all = 1 << 17;
        for (free, is) in [
            (all, Free::Half),
            (65_536, Free::Half),
            (65_535, Free::Quarter),
            (32_768, Free::Quarter),
            (32_767, Free::Little),
            (0, Free::Little),
        ] {
            assert_eq!(Free::of(free, all), is, "{free}");
        }
    }

    #[test]
    fn the_fullest_heap_counts_until_it_has_room_or_goes() {
        static OURS: AtomicU64 = AtomicU64::new(0);
        let now = || slots_free(&OURS);
        let (a, b) = (Slots::among(&OURS), Slots::among(&OURS));
        assert_eq!(now(), Free::Half);
        a.note(49, 100);
        assert_eq!(now(), Free::Quarter);
        b.note(24, 100);
        b.note(10, 100);
        assert_eq!(now(), Free::Little);
        a.note(100, 100);
        assert_eq!(now(), Free::Little, "the other one is still short");
        b.note(25, 100);
        assert_eq!(now(), Free::Quarter);
        a.note(0, 100);
        assert_eq!(now(), Free::Little);
        drop(a);
        assert_eq!(now(), Free::Quarter, "a heap that is gone is short of nothing");
        b.note(50, 100);
        assert_eq!(now(), Free::Half);
        drop(b);
        assert_eq!(OURS.load(Relaxed), 0);
    }

    impl Word for loom::sync::atomic::AtomicU64 {
        fn add(&self, n: u64) {
            self.fetch_add(n, loom::sync::atomic::Ordering::Relaxed);
        }

        fn now(&self) -> u64 {
            self.load(loom::sync::atomic::Ordering::Relaxed)
        }
    }

    #[test]
    fn loom_a_list_reset_cannot_lose_another_lists_charge() {
        loom::model(|| {
            let total = loom::sync::Arc::new(loom::sync::atomic::AtomicU64::new(0));
            let mut scratch = Held::default();
            scratch.set(&*total, 384 << 20);
            let reset = loom::sync::Arc::clone(&total);
            let list = loom::thread::spawn(move || scratch.set(&*reset, 0));
            let mut uploads = Held::default();
            uploads.set(&*total, 1 << 20);
            let bytes = total.now();
            assert!(bytes == 1 << 20 || bytes == 385 << 20);
            list.join().unwrap();
            assert_eq!(total.now(), 1 << 20);
            uploads.set(&*total, 0);
            assert_eq!(total.now(), 0);
        });
    }

    /// A submission that reads the level while a heap changes its own finds
    /// the one before or the one after, wherever it reads: with half free and
    /// then less than a quarter never "a quarter", which allows more lists
    /// than there are slots for.
    #[test]
    fn loom_a_level_is_never_seen_half_changed() {
        const ALL: [Free; 3] = [Free::Little, Free::Quarter, Free::Half];
        for (was, now) in ALL.into_iter().flat_map(|was| ALL.map(|now| (was, now))) {
            loom::model(move || {
                let heaps = loom::sync::Arc::new(loom::sync::atomic::AtomicU64::new(0));
                publish(&*heaps, Free::Half as u8, was as u8);
                let changes = loom::sync::Arc::clone(&heaps);
                let heap = loom::thread::spawn(move || publish(&*changes, was as u8, now as u8));
                let seen = slots_free(&*heaps);
                assert!(seen == was || seen == now, "{seen:?} between {was:?} and {now:?}");
                heap.join().unwrap();
                assert_eq!(slots_free(&*heaps), now);
            });
        }
    }

    /// Two heaps at once: nothing of either is lost.
    #[test]
    fn loom_two_heaps_change_at_once() {
        loom::model(|| {
            let heaps = loom::sync::Arc::new(loom::sync::atomic::AtomicU64::new(0));
            publish(&*heaps, Free::Half as u8, Free::Quarter as u8);
            let (one, other) = (loom::sync::Arc::clone(&heaps), loom::sync::Arc::clone(&heaps));
            let one = loom::thread::spawn(move || publish(&*one, Free::Half as u8, Free::Little as u8));
            let other = loom::thread::spawn(move || publish(&*other, Free::Quarter as u8, Free::Half as u8));
            one.join().unwrap();
            other.join().unwrap();
            assert_eq!(slots_free(&*heaps), Free::Little);
            assert_eq!(heaps.now(), 1 | (1 << 32), "one heap, under half and under a quarter");
        });
    }
}
