//! Levels a streamed texture was just given stay for a moment.
//!
//! The title gives each streamed texture as many levels as its distance asks
//! for, and asks anew all the time. Where the camera turns or passes something,
//! the answer goes to and fro: a texture that took a finer level is told to let
//! it go again within the second, and then to take it once more. Each time the
//! layer makes another texture, copies the levels on the card and writes the
//! slots that show it, on the thread that sends the frame's work.
//!
//! With an explicit duration, a request for fewer levels can return the same
//! 0 as a job at its limit. This relies on the title retrying a deferred drop.
//! Forced requests and requests under memory pressure go through.
//!
//! A request the title grants is not yet a finer texture: its job can be
//! refused or its read fail. So what is held is a texture that has more levels
//! than when it asked ([`Raise`]). Time runs from the grant. A request that
//! brings none neither begins a hold nor makes one longer. And it is held only
//! while its slot is its own: the title gives a slot to another one when the
//! first is gone. The title answers on several threads at once, and an answer
//! can come back after others looked at the slot. It counts only if nobody saw
//! another texture, other levels or nothing there since it was asked for
//! ([`Raise::epoch`]).
//!
//! The idea and the second are Ryuki's (YukiRyuu); that it asks for room is
//! Visix's.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use larp_core::foreign;
use larp_game::hooks::MipCounts;

const SWITCH: &str = "LARP_LEVEL_HOLD_MS";
/// The one-second window used in the examples below.
#[cfg(test)]
const HOLD_MS: u32 = 1_000;
/// The most [`SWITCH`] asks for.
const HOLD_MOST_MS: u32 = 10_000;
/// What the card has left under its budget for levels to be held.
const CARD_ROOM: u64 = 512 << 20;

/// The function as it was.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static HOLD: OnceLock<Hold> = OnceLock::new();
/// The title's texture slots: a slot is named by 16 bits.
const SLOTS: usize = 1 << 16;
/// The low bits of the class key that name the class.
const CLASS: u64 = 0xFFF;

/// What is known of the texture in a slot: the levels it got ("got") and the request for more the
/// title granted that has brought none yet ("due").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Raise {
    /// Whose it is: the slot's texture (its address in the title's memory, never followed here; 0:
    /// nobody's) and its class. Forgotten at the first request that finds another in the slot
    /// ([`Raise::seen`]). One made at the same address, of the same class and in the same slot
    /// within the hold, with no request for the slot in between, would pass for it; it would keep
    /// levels it has for the rest of that time.
    texture: u64,
    /// When the request that got it its levels was granted ([`now_ms`]).
    got_at: u64,
    /// When the one still due was.
    due_at: u64,
    class: u16,
    /// The levels it had when each was granted ([`NONE`]: there is no such request).
    got_from: u8,
    due_from: u8,
    /// The levels it had when last looked at.
    has: u8,
    /// Goes up whenever a look finds another texture, other levels or no slots: what was asked for
    /// before is of another state, even where the first one is back. Kept for the slot, not for the
    /// texture.
    epoch: u32,
}

/// More levels than a texture has.
const NONE: u8 = u8::MAX;

/// What the title says of a slot in a call: the texture there, its class and the levels it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Now {
    texture: u64,
    class: u16,
    has: u8,
}

impl Now {
    // The notes lock orders our looks only. Equal reads can still miss a change and back.
    fn sample(mut read: impl FnMut() -> Now) -> Option<Now> {
        let first = read();
        (first == read()).then_some(first)
    }
}

impl Raise {
    const EMPTY: Raise =
        Raise { texture: 0, got_at: 0, due_at: 0, class: 0, got_from: NONE, due_from: NONE, has: 0, epoch: 0 };

    /// The slot has `now` at this moment: another texture's note is forgotten, and a request that
    /// was due has brought its levels if there are more than when it was granted. Never with what a
    /// look before the last one found.
    fn seen(&mut self, now: Now) {
        if (self.texture, self.class) != (now.texture, now.class) {
            self.gone();
            (self.texture, self.class, self.has) = (now.texture, now.class, now.has);
        } else if self.has != now.has {
            (self.has, self.epoch) = (now.has, self.epoch.wrapping_add(1));
        }
        if now.has > self.due_from {
            (self.got_from, self.got_at, self.due_from) = (self.due_from, self.due_at, NONE);
        }
    }

    /// What was in the slot is not there any more.
    fn gone(&mut self) {
        *self = Raise { epoch: self.epoch.wrapping_add(1), ..Raise::EMPTY };
    }

    /// The title grants what is in the slot `now` ([`Raise::seen`]) more levels at `at`. One that
    /// is due already keeps its time for `hold` ms: asking again brings nothing by itself. What
    /// the texture got before stands until the new levels are there.
    fn granted(&mut self, now: Now, at: u64, hold: u32) {
        if self.due_from == NONE || !within(self.due_at, at, hold) {
            (self.due_from, self.due_at) = (now.has, at);
        }
    }

    /// Whether a request for `target` levels of what is in the slot `now` ([`Raise::seen`]) is put
    /// off at `at`: it got more levels by a request less than `hold` ms ago, and has them.
    fn puts_off(&self, now: Now, target: u8, forced: bool, at: u64, hold: u32) -> bool {
        target < now.has && !forced && self.texture != 0 && now.has > self.got_from && within(self.got_at, at, hold)
    }
}

/// Whether less than `hold` ms went by from `since` to `at`.
fn within(since: u64, at: u64, hold: u32) -> bool {
    at.checked_sub(since).is_some_and(|gone| gone < u64::from(hold))
}

/// [`Raise`] by slot, made at the first one.
static RAISES: Mutex<Vec<Raise>> = Mutex::new(Vec::new());

fn raises() -> MutexGuard<'static, Vec<Raise>> {
    let mut raises = RAISES.lock().unwrap_or_else(|e| e.into_inner());
    if raises.is_empty() {
        raises.resize(SLOTS, Raise::EMPTY);
    }
    raises
}

/// Looks at `slot` and notes what is there, both under the lock of the notes, so that they are made
/// in the order of the looks: what was found and the note, `None` while the title has no slots.
fn look(hold: &Hold, class: Option<u16>, slot: u16) -> (Option<Now>, MutexGuard<'static, Vec<Raise>>) {
    let mut raises = raises();
    let raise = &mut raises[usize::from(slot)];
    // Only a new request supplies a class. A late return can see a new
    // occupant and must not overwrite its class before checking the epoch.
    let now = hold.now(class.unwrap_or(raise.class), slot);
    match now {
        Some(now) => raise.seen(now),
        None => raise.gone(),
    }
    (now, raises)
}

/// Where the title keeps what is asked here, in the mapped image.
struct Hold {
    ms: u32,
    /// The pointer to the 16-byte slots; +0 of one is its texture, +14 the levels it has.
    slots: usize,
    /// Set while the title's streaming finds no memory.
    starved: usize,
    /// Persists across the per-frame reset of the failed request flag.
    pressure: usize,
    used: usize,
    budget: usize,
    /// Whether the card has room ([`card_has_room`]).
    card: fn() -> bool,
}

/// Whether the title's pool, `used` of `budget` bytes, has a twelfth left.
fn pool_has_room(used: u64, budget: u64) -> bool {
    budget != 0 && used <= budget - budget / 12
}

/// Whether the card has [`CARD_ROOM`] under its budget, by the last look at the system, and no far
/// texture is thinned for want of memory. Asks nobody and waits for no lock.
fn card_has_room() -> bool {
    larp_hle::cardmem::pressure_level() == 0 && larp_hle::cardmem::has_left(CARD_ROOM)
}

/// Milliseconds since the first call.
fn now_ms() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

impl Hold {
    /// Whether there is memory for levels nobody asked to keep. Four reads of the title's globals
    /// and [`Hold::card`]: nothing is kept from an earlier answer, so a request goes through from
    /// the moment one of them says no.
    fn has_room(&self) -> bool {
        // SAFETY: these aligned fields in the installed image stay mapped. The pager and
        // title write under other locks. Every bit pattern is usable as a pressure hint.
        let (starved, pressure, used, budget) = unsafe {
            (
                foreign::byte(self.starved),
                foreign::byte(self.pressure),
                foreign::qword(self.used),
                foreign::qword(self.budget),
            )
        };
        starved == 0 && pressure == 0 && pool_has_room(used, budget) && (self.card)()
    }

    /// The texture in `slot` and the levels it has.
    fn now(&self, class: u16, slot: u16) -> Option<Now> {
        // SAFETY: the aligned global in the installed image holds zero or the base of
        // the title's slot array. The array must stay live through the eligibility call.
        let slots = unsafe { foreign::qword(self.slots) } as usize;
        if slots == 0 || !slots.is_multiple_of(align_of::<u64>()) {
            return None;
        }
        let at = slots.checked_add(16 * usize::from(slot))?;
        let resident = at.checked_add(14)?;
        // SAFETY: the title supplies the index of its live 16-byte slot (it reads
        // +10 and +12). Only compare the texture bits, never follow the address.
        Now::sample(|| unsafe {
            Now { texture: foreign::qword(at), class, has: foreign::byte(resident) }
        })
    }
}

/// `original`'s answer for these arguments of `tex_mip_request_eligible_q`, or
/// 0 where the request is put off.
pub(crate) fn asked(class: u64, slot: u64, target: u64, force: u64, original: impl FnOnce() -> u64) -> u64 {
    let Some(hold) = HOLD.get() else { return original() };
    asked_of(hold, class, slot, target, force, now_ms, original)
}

fn asked_of(
    hold: &Hold,
    class: u64,
    slot: u64,
    target: u64,
    force: u64,
    clock: impl Fn() -> u64,
    original: impl FnOnce() -> u64,
) -> u64 {
    let (class, slot, target) = ((class & CLASS) as u16, slot as u16, target as u8);
    let (now, raise) = {
        let (now, raises) = look(hold, Some(class), slot);
        (now, raises[usize::from(slot)])
    };
    let Some(now) = now else { return original() };
    if raise.puts_off(now, target, force as u8 != 0, clock(), hold.ms) && hold.has_room() {
        // A newer observation can end this hold while we check for room. As on
        // a late grant, never put the caller's old class back into the slot.
        let (_, raises) = look(hold, None, slot);
        if raises[usize::from(slot)].epoch == raise.epoch {
            return 0;
        }
    }
    // (With no lock held: the title's function may call on.)
    let answer = original();
    if target > now.has && answer as u8 != 0 {
        // Other threads' requests may have come between. The slot is looked at anew, and the answer
        // is dropped where anything in it is or was another than when this was asked for.
        let (_, mut raises) = look(hold, None, slot);
        let raise_now = &mut raises[usize::from(slot)];
        if raise_now.epoch == raise.epoch {
            raise_now.granted(now, clock(), hold.ms);
        }
    }
    answer
}

/// In place of `tex_mip_request_eligible_q(class, slot, job, target, force)`;
/// the fifth argument is on the stack and is passed on there.
extern "system" fn eligible(class: u64, slot: u64, job: u64, target: u64, force: u64) -> u64 {
    // SAFETY: the function as it was, stored before the first call got here.
    let original: extern "system" fn(u64, u64, u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    asked(class, slot, target, force, || original(class, slot, job, target, force))
}

/// Only an explicit positive duration enables the hold.
fn hold_of(asked: Option<u32>) -> Option<u32> {
    asked.filter(|&ms| ms != 0).map(|ms| ms.min(HOLD_MOST_MS))
}

/// Has the levels held in the image at `base`. A diagnostics build has the
/// same function replaced for its counts, and asks [`asked`] from there.
///
/// # Safety
/// The image is mapped and no title thread runs yet.
pub(crate) unsafe fn install(hash: &str, base: usize) {
    let Some(ms) = hold_of(larp_core::switch::number(SWITCH)) else {
        tracing::info!("streamed textures: levels are let go as soon as the title asks ({SWITCH}=0)");
        return;
    };
    let Some(m) = larp_game::hooks::hooks(hash).and_then(|h| h.mip_counts) else {
        tracing::debug!("streamed textures: this build's level requests are not known, none is put off");
        return;
    };
    let MipCounts { eligible: f, slots, starved, pressure, used, budget, .. } = m;
    let _ = HOLD.set(Hold {
        ms,
        slots: base + slots,
        starved: base + starved,
        pressure: base + pressure,
        used: base + used,
        budget: base + budget,
        card: card_has_room,
    });
    if cfg!(feature = "diagnostics") {
        return;
    }
    // SAFETY: the table is for this exact image (its hash), mapped at `base`; no title thread runs yet, by
    // contract, and the bytes are compared first.
    match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, eligible as *const () as usize, &ORIGINAL) } {
        Ok(()) => tracing::info!(ms, "streamed textures: finer levels stay this long where there is room ({SWITCH})"),
        Err(e) => tracing::warn!("streamed textures: level requests at title+{:#x} not reached: {e}; none is put off", f.rva),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

    const TEXTURE: u64 = 0x1_4000;

    fn with(has: u8) -> Now {
        Now { texture: TEXTURE, class: 3, has }
    }

    #[test]
    fn a_changing_slot_cannot_supply_a_raise() {
        let first = with(5);
        assert_eq!(Now::sample(|| first), Some(first));
        for other in [with(8), Now { texture: TEXTURE + 64, ..first }, Now { texture: 0, ..first }] {
            let mut next = first;
            assert_eq!(Now::sample(|| std::mem::replace(&mut next, other)), None);
        }
    }

    /// A raise from five levels, granted at 5,000 ms, and the texture with eight since.
    fn raised() -> (Raise, Now) {
        let mut raise = Raise::EMPTY;
        raise.seen(with(5));
        raise.granted(with(5), 5_000, HOLD_MS);
        raise.seen(with(8));
        (raise, with(8))
    }

    #[test]
    fn only_a_request_for_less_right_after_one_for_more_is_put_off() {
        let (raise, now) = raised();
        assert!(raise.puts_off(now, 7, false, 5_000, HOLD_MS));
        assert!(raise.puts_off(now, 1, false, 5_999, HOLD_MS));
        assert!(!raise.puts_off(now, 7, false, 6_000, HOLD_MS), "a second later");
        assert!(!raise.puts_off(now, 7, true, 5_001, HOLD_MS), "forced");
        for target in [8, 9] {
            assert!(!raise.puts_off(now, target, false, 5_001, HOLD_MS), "as many or more");
        }
        assert!(!raise.puts_off(with(5), 3, false, 5_001, HOLD_MS), "they are gone again");
        let mut nobody = Raise::EMPTY;
        let empty = |has| Now { texture: 0, class: 0, has };
        nobody.seen(empty(5));
        nobody.granted(empty(5), 0, HOLD_MS);
        nobody.seen(empty(8));
        assert!(!nobody.puts_off(empty(8), 7, false, 0, HOLD_MS), "nobody's");
        // An old one stays old: 49 days and a moment on, where a clock of 32 bits begins anew.
        assert!(!raise.puts_off(now, 7, false, 5_010 + (1 << 32), HOLD_MS));
        assert!(!raise.puts_off(now, 7, false, 4_999, HOLD_MS), "a clock that went back");
    }

    #[test]
    fn another_texture_seen_in_the_slot_ends_the_hold_for_good() {
        for other in [Now { texture: TEXTURE + 64, ..with(8) }, Now { class: 4, ..with(8) }] {
            let (mut raise, now) = raised();
            raise.seen(other);
            assert!(!raise.puts_off(other, 7, false, 5_001, HOLD_MS), "not its levels");
            raise.seen(now);
            assert!(!raise.puts_off(now, 7, false, 5_001, HOLD_MS), "the first address again: a new texture");
        }
        // One that was due is forgotten with it.
        let mut raise = Raise::EMPTY;
        raise.seen(with(5));
        raise.granted(with(5), 5_000, HOLD_MS);
        raise.seen(Now { texture: TEXTURE + 64, ..with(5) });
        raise.seen(with(8));
        assert!(!raise.puts_off(with(8), 7, false, 5_001, HOLD_MS));
    }

    #[test]
    fn a_grant_that_brings_no_levels_begins_no_hold_and_makes_none_longer() {
        // Granted, and nothing came.
        let mut raise = Raise::EMPTY;
        raise.seen(with(5));
        raise.granted(with(5), 5_000, HOLD_MS);
        for has in [4, 5] {
            raise.seen(with(has));
            assert!(!raise.puts_off(with(has), 3, false, 5_001, HOLD_MS), "granted and not there");
        }
        // Asked for again and again, then there: the time is the first one's.
        for at in [5_300, 5_600, 5_900] {
            raise.granted(with(5), at, HOLD_MS);
        }
        raise.seen(with(8));
        assert!(raise.puts_off(with(8), 7, false, 5_999, HOLD_MS));
        assert!(!raise.puts_off(with(8), 7, false, 6_000, HOLD_MS));

        // More asked for beyond a hold: it neither ends nor grows by that,
        let (mut raise, now) = raised();
        raise.granted(now, 5_800, HOLD_MS);
        raise.seen(now);
        assert!(raise.puts_off(now, 7, false, 5_999, HOLD_MS));
        assert!(!raise.puts_off(now, 7, false, 6_000, HOLD_MS));
        // and the levels it brings begin their own.
        raise.seen(with(9));
        assert!(raise.puts_off(with(9), 7, false, 6_799, HOLD_MS));
        assert!(!raise.puts_off(with(9), 7, false, 6_800, HOLD_MS));

        // One that failed long ago does not stand in the way of the next.
        let mut raise = Raise::EMPTY;
        raise.seen(with(5));
        raise.granted(with(5), 5_000, HOLD_MS);
        raise.granted(with(5), 6_000, HOLD_MS);
        raise.seen(with(8));
        assert!(raise.puts_off(with(8), 7, false, 6_999, HOLD_MS));
    }

    /// A title with one slot in use, a clock, and room for everything. The notes are the process's:
    /// each test has a slot of its own.
    struct Title {
        slot: usize,
        slots: Vec<[AtomicU64; 2]>,
        at: AtomicUsize,
        pool: [AtomicU64; 3],
        clock: AtomicU64,
    }

    impl Title {
        fn new(slot: usize) -> Title {
            Title {
                slot,
                slots: (0..=slot).map(|_| [AtomicU64::new(0), AtomicU64::new(0)]).collect(),
                at: AtomicUsize::new(0),
                pool: [AtomicU64::new(0), AtomicU64::new(1 << 30), AtomicU64::new(4 << 30)],
                clock: AtomicU64::new(5_000),
            }
        }

        fn put(&self, texture: u64, has: u64) {
            self.slots[self.slot][0].store(texture, Relaxed);
            self.slots[self.slot][1].store(has << 48, Relaxed);
            self.at.store(self.slots.as_ptr() as usize, Relaxed);
        }

        fn at(&self, ms: u64) {
            self.clock.store(ms, Relaxed);
        }

        /// A request for `target` levels which the title grants after `meanwhile`; whether it got
        /// that far.
        fn grants(&self, target: u64, meanwhile: impl FnOnce()) -> bool {
            self.grants_for(3, target, meanwhile)
        }

        fn hold(&self) -> Hold {
            Hold {
                ms: HOLD_MS,
                slots: self.at.as_ptr() as usize,
                starved: self.pool[0].as_ptr() as usize,
                pressure: self.pool[0].as_ptr() as usize,
                used: self.pool[1].as_ptr() as usize,
                budget: self.pool[2].as_ptr() as usize,
                card: || true,
            }
        }

        fn grants_for(&self, class: u64, target: u64, meanwhile: impl FnOnce()) -> bool {
            let hold = self.hold();
            let title = || {
                meanwhile();
                1
            };
            asked_of(&hold, class, self.slot as u64, target, 0, || self.clock.load(Relaxed), title) != 0
        }

        fn lets_go(&self) -> bool {
            self.grants(4, || ())
        }
    }

    #[test]
    fn a_drop_cannot_use_a_hold_ended_during_the_decision() {
        let title = Title::new(5);
        title.put(TEXTURE, 5);
        assert!(title.grants(8, || ()));
        title.put(TEXTURE, 8);
        assert!(!title.lets_go(), "the hold is active");
        let between = || {
            title.put(TEXTURE + 64, 8);
            assert!(title.lets_go());
            title.put(TEXTURE, 8);
            5_010
        };
        let answer = asked_of(&title.hold(), 3, 5, 4, 0, between, || 0x101);
        assert_eq!(answer, 0x101, "the title decides even if the first address is back");
        assert!(title.lets_go());
    }

    /// Two requests at five levels, and the first one's answer comes back when the second one's
    /// levels are there: the hold is the second one's and ends with it.
    #[test]
    fn an_answer_that_comes_late_makes_no_hold_longer() {
        let title = Title::new(2);
        title.put(TEXTURE, 5);
        let granted = title.grants(8, || {
            title.at(5_010);
            assert!(title.grants(8, || ()));
            title.put(TEXTURE, 8);
            assert!(!title.lets_go(), "the second one's levels");
            title.at(5_900);
        });
        assert!(granted);
        assert!(!title.lets_go());
        title.at(6_009);
        assert!(!title.lets_go());
        title.at(6_010);
        assert!(title.lets_go(), "a second after the one that brought them");
    }

    #[test]
    fn a_late_answer_cannot_cancel_the_next_occupants_hold() {
        let title = Title::new(4);
        title.put(TEXTURE, 5);
        assert!(title.grants(8, || {
            title.put(TEXTURE + 64, 5);
            assert!(title.grants_for(4, 8, || ()));
            title.put(TEXTURE + 64, 8);
            assert!(!title.grants_for(4, 4, || ()));
        }));
        assert!(!title.grants_for(4, 4, || ()), "the new class still owns the hold");
        title.at(6_000);
        assert!(title.grants_for(4, 4, || ()));
    }

    /// The answer finds the slot as it was asked for, and it was another in between.
    #[test]
    fn an_answer_for_what_was_in_the_slot_before_begins_no_hold() {
        let title = Title::new(3);
        let looks = || assert!(title.grants(1, || ()));
        let back = || title.put(TEXTURE, 5);
        let between: [(&str, &dyn Fn()); 6] = [
            ("another texture and back", &|| {
                title.put(TEXTURE + 64, 5);
                looks();
                back();
            }),
            ("other levels and back", &|| {
                title.put(TEXTURE, 6);
                looks();
                back();
            }),
            ("nobody's and back", &|| {
                title.put(0, 5);
                looks();
                back();
            }),
            ("no slots and back", &|| {
                title.at.store(0, Relaxed);
                looks();
                back();
            }),
            ("another texture, and nobody looked", &|| title.put(TEXTURE + 64, 5)),
            ("more levels, and nobody looked", &|| title.put(TEXTURE, 8)),
        ];
        for (i, (what, meanwhile)) in between.into_iter().enumerate() {
            title.at(10_000 * (i as u64 + 1));
            back();
            assert!(title.grants(8, meanwhile), "{what}");
            title.put(TEXTURE, 8);
            assert!(title.lets_go(), "{what}: no hold by it");
        }
        // Control: nothing happened in between.
        title.at(100_000);
        back();
        assert!(title.grants(8, looks));
        title.put(TEXTURE, 8);
        assert!(!title.lets_go(), "looked at and unchanged");
    }

    #[test]
    fn level_hold_requires_an_explicit_positive_duration() {
        assert_eq!(hold_of(None), None);
        assert_eq!(hold_of(larp_core::switch::number_in(SWITCH, Some(std::ffi::OsStr::new("bad")))), None);
        assert_eq!(hold_of(Some(1_000)), Some(1_000));
        assert_eq!(hold_of(Some(0)), None);
        assert_eq!(hold_of(Some(250)), Some(250));
        assert_eq!(hold_of(Some(u32::MAX)), Some(HOLD_MOST_MS));
    }

    #[test]
    fn a_nearly_full_pool_has_no_room() {
        const MB: u64 = 1 << 20;
        assert!(pool_has_room(2_800 * MB, 3_092 * MB));
        assert!(!pool_has_room(2_900 * MB, 3_092 * MB));
        assert!(!pool_has_room(0, 0), "not known");
    }

    /// A texture at the edge of two distances: the title wants eight levels and
    /// seven by turns, ten times a second, and what it is given is there at the
    /// next tick. Each change is another texture.
    #[test]
    fn a_texture_that_flickers_between_two_sizes_changes_once() {
        let run = |hold: u32| {
            let (mut now, mut raise, mut changes) = (with(7), Raise::EMPTY, 0);
            for tick in 0..100u64 {
                let (at, target) = (tick * 100, if tick % 2 == 0 { 8 } else { 7 });
                raise.seen(now);
                if target == now.has || raise.puts_off(now, target, false, at, hold) {
                    continue;
                }
                if target > now.has {
                    raise.granted(now, at, hold);
                }
                (now.has, changes) = (target, changes + 1);
            }
            changes
        };
        assert_eq!(run(0), 100);
        // Let go once the second is over, and taken again at the next tick.
        assert!(run(HOLD_MS) <= 20, "{}", run(HOLD_MS));
    }

    /// The slots, the pool and the flag as the title has them, and a function in
    /// place of the title's.
    #[test]
    fn the_request_reaches_the_title_unless_it_is_put_off() {
        static CARD: AtomicBool = AtomicBool::new(true);
        // The slots as words of eight bytes: the texture, then the bytes from +8 on.
        let slots = vec![[AtomicU64::new(0), AtomicU64::new(0)], [AtomicU64::new(TEXTURE), AtomicU64::new(0)]];
        let put = |texture: u64, has: u64| {
            slots[1][0].store(texture, Relaxed);
            slots[1][1].store(has << 48, Relaxed);
        };
        let at = slots.as_ptr() as usize;
        let (starved, used, budget) = (AtomicU64::new(0), AtomicU64::new(1 << 30), AtomicU64::new(4 << 30));
        let pressure = AtomicBool::new(false);
        let hold = Hold {
            ms: HOLD_MS,
            slots: &raw const at as usize,
            starved: starved.as_ptr() as usize,
            pressure: pressure.as_ptr() as usize,
            used: used.as_ptr() as usize,
            budget: budget.as_ptr() as usize,
            card: || CARD.load(Relaxed),
        };
        let clock = std::cell::Cell::new(10_000u64);
        let ask = |class: u64, target: u64, force: u64, title: u64| {
            asked_of(&hold, class, 1, target, force, || clock.get(), || title + 0x100) != 0
        };
        // (The title's answer is al alone: 0x100 is a no that shows it was asked.)
        let grants = |class, target| ask(class, target, 0, 1);

        put(TEXTURE, 5);
        assert!(grants(3, 4), "never raised: let go at once");
        assert!(ask(3, 8, 0, 0), "the title puts more levels off itself");
        put(TEXTURE, 8);
        assert!(grants(3, 4), "which is no raise");
        put(TEXTURE, 5);
        assert!(grants(3, 8));
        assert!(grants(3, 4), "granted, and the levels are not there");
        put(TEXTURE, 8);
        assert!(!grants(3, 4), "there now: put off, and the title is not asked");
        assert!(ask(3, 4, 1, 1), "forced");
        assert!(!grants(0x7003, 4), "the class is the key's low 12 bits");
        let again = || {
            put(TEXTURE, 5);
            assert!(grants(3, 8));
            put(TEXTURE, 8);
            assert!(!grants(3, 4));
        };
        assert!(grants(4, 4), "of another class");
        assert!(grants(3, 4), "and the first one's hold is over");
        again();
        put(TEXTURE + 64, 8);
        assert!(grants(3, 8), "another texture in the slot, asked for as many as it has");
        put(TEXTURE, 8);
        assert!(grants(3, 4), "seen there once, it ended the hold");
        again();

        // Each sign of want lets it through at once, and none is remembered.
        CARD.store(false, Relaxed);
        assert!(grants(3, 4), "the card is full");
        CARD.store(true, Relaxed);
        assert!(!grants(3, 4));
        starved.store(1, Relaxed);
        assert!(grants(3, 4), "the title finds no memory");
        pressure.store(true, Relaxed);
        starved.store(0, Relaxed);
        assert!(grants(3, 4), "the frame flag cleared while pressure remains");
        pressure.store(false, Relaxed);
        assert!(!grants(3, 4));
        used.store((4 << 30) - 1, Relaxed);
        assert!(grants(3, 4), "its pool is full");
        used.store(1 << 30, Relaxed);
        assert!(!grants(3, 4));
        clock.set(11_000);
        assert!(grants(3, 4), "the second is over");
    }
}
