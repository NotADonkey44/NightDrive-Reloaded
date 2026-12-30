//! The title's limit on texture upgrades at driving speed, relaxed while the reads and the card's
//! memory keep up. `LARP_STREAM_SPEED_RULE=title` (or an off word) leaves the title's function as
//! it is.
//!
//! **What the title does.** Every streamed texture is asked for by a band, one mip level each, 3
//! the finest. While the player drives at the streaming speed threshold or faster, a function of
//! the title (`larp_game::hooks` `Hooks::stream_speed`) lowers every band that would rise: to 0
//! for a small object, to 1 or 2 for a large one. The console's drive needs that. It can also ask
//! for less than the texture has: levels that were loaded are let go and read again when the car
//! slows down.
//!
//! **What this does.** The function is replaced whole. Its answer is the title's own ([`titles`])
//! under one of three caps ([`Cap`]), chosen once a frame ([`Gate`]):
//!
//! | reads | memory | cap |
//! |-------|--------|-----|
//! | on time | room over the streaming's reserve | up to two bands past the title's limit |
//! | behind | room | the title's limit, but no level a texture has is let go for it |
//! | any | little room; on a larger card also light pressure | the same |
//! | any | pressure on a small card, or hand-outs refused | the title's answer exactly |
//!
//! A band that does not rise, and every band under the threshold, is the title's in every case,
//! after the texture detail and the streaming pressure have had their say
//! (`larp_gpu::cardmem::band_drop`): this never asks for more than they left.
//!
//! The rule for a healthy queue, and where the function is and what it answers, come from the
//! VODKA contributors.

use std::ffi::OsStr;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use larp_core::foreign;
use larp_gpu::cardmem::{StreamingSpare, streaming_spare};

use crate::modules::dstorage::{self, Backlog};

const SWITCH: &str = "LARP_STREAM_SPEED_RULE";

/// Fields of the title's streaming motion state (`larp_game::hooks` `MipCounts::motion`): the
/// speed and the threshold (f32), whether the player is in a vehicle and whether large objects are
/// held to band 1 (bytes).
const SPEED: usize = 0x10;
const IN_VEHICLE: usize = 0x1D;
const LARGE_TO_ONE: usize = 0x20;
const THRESHOLD: usize = 0x30;
/// The size (f32) in the object a band is chosen for, and the least of a large one.
const OBJECT_SIZE: usize = 0xC8;
const LARGE: f32 = 7.0;

/// The finest band a small and a large object may rise to past the title's limit.
const SMALL_MOST: u8 = 2;
const LARGE_MOST: u8 = 3;

/// The reads are behind once the oldest unfinished one was submitted this long ago: three frames
/// at 60 a second, in which a fast car goes two or three metres.
const LATE: Duration = Duration::from_millis(50);
/// They are on time again while the oldest is no older than this.
const ON_TIME: Duration = Duration::from_millis(25);
/// The reads in flight for each worker from which on they will be [`LATE`], and up to which they
/// are [`ON_TIME`], at about a millisecond of a worker's time a read. The title submits up to 4,095
/// reads at once: their number tells before their age can.
const DEEP: usize = 48;
const SHALLOW: usize = 24;
/// How long the reads must have been on time, and the memory have had room, without a break before
/// the limit is relaxed. A backlog passes in a few frames; room that is given away is not soon
/// back.
const READS_CALM: Duration = Duration::from_millis(250);
const ROOM_CALM: Duration = Duration::from_secs(5);

/// Time at speed between two lines of the log.
const TELL_EVERY: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    /// The title's function, untouched.
    Title,
    Adaptive,
}

fn rule_of(value: Option<&OsStr>) -> Rule {
    let text = value.and_then(OsStr::to_str).map(larp_core::switch::unquoted);
    match text.and_then(larp_core::switch::on_off) {
        Some(true) => Rule::Adaptive,
        Some(false) => Rule::Title,
        None => match larp_core::switch::word_in(SWITCH, text.map(OsStr::new).or(value), &["adaptive", "title"]) {
            Some("title") => Rule::Title,
            _ => Rule::Adaptive,
        },
    }
}

/// How far a band may rise at speed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Cap {
    /// As the title answers.
    Title = 0,
    /// To the title's limit, and not under the band the texture has.
    Hold = 1,
    /// To [`SMALL_MOST`] or [`LARGE_MOST`].
    Open = 2,
}

impl Cap {
    fn from_bits(bits: u8) -> Option<Self> {
        match bits {
            0 => Some(Self::Title),
            1 => Some(Self::Hold),
            2 => Some(Self::Open),
            _ => None,
        }
    }
}

/// The cap of this frame, from the thread that begins it to those that choose bands. The word
/// says all there is to know and every value of it is an answer in its own right, so nothing
/// follows from the order in which it is seen: relaxed on both sides.
trait CapWord {
    fn put(&self, cap: Cap);
    fn bits(&self) -> u8;
    fn take(&self) -> Option<Cap>;
    fn cap(&self) -> Cap {
        Cap::from_bits(self.bits()).unwrap_or(Cap::Title)
    }
}

impl CapWord for AtomicU8 {
    fn put(&self, cap: Cap) {
        self.store(cap as u8, Relaxed);
    }
    fn bits(&self) -> u8 {
        self.load(Relaxed)
    }
    fn take(&self) -> Option<Cap> {
        Cap::from_bits(self.swap(NO_CAP, Relaxed))
    }
}

static CAP: AtomicU8 = AtomicU8::new(Cap::Title as u8);

// The last cap used at speed since the frame thread took it. The byte is the whole
// observation (Relaxed). A call on the frame boundary can count towards either frame.
const NO_CAP: u8 = u8::MAX;
static OBSERVED: AtomicU8 = AtomicU8::new(NO_CAP);

/// The title's motion state, once its function is replaced.
static MOTION: OnceLock<usize> = OnceLock::new();

/// The title's own answer for a band that rises at speed.
fn titles(wanted: u8, large: bool, large_to_one: bool) -> u8 {
    match (large, large_to_one) {
        (false, _) => 0,
        (true, true) => 1,
        (true, false) => wanted.min(2),
    }
}

/// The answer under `cap` for a band that rises from `current` to `wanted` at speed: never under
/// the title's and never over `wanted`.
fn capped(cap: Cap, wanted: u8, current: u8, large: bool, large_to_one: bool) -> u8 {
    let title = titles(wanted, large, large_to_one);
    match cap {
        Cap::Title => title,
        Cap::Hold => title.max(current),
        Cap::Open => wanted.min(if large { LARGE_MOST } else { SMALL_MOST }).max(current),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Motion {
    vehicle: u8,
    speed: u32,
    threshold: u32,
    large_to_one: u8,
}

// A second look can reject a change. Even equal readings can mix updates.
// Whatever we read, the band cannot exceed the caller's request.
fn driving(mut read: impl FnMut() -> Motion) -> Option<Motion> {
    let first = read();
    let speed = f32::from_bits(first.speed);
    let threshold = f32::from_bits(first.threshold);
    if first.vehicle != 1 || !speed.is_finite() || !threshold.is_finite() || threshold < 0.0 || speed < threshold {
        return None;
    }
    (first == read()).then_some(first)
}

/// The whole of the title's function under `cap`. `wanted` goes back as the register came where
/// the title returns it so: a caller passes the whole register on.
///
/// # Safety
/// The caller keeps the title's 0x34-byte motion state readable through the call.
/// For a rising band at speed it also keeps any non-null object's size field readable.
unsafe fn choose(state: usize, cap: Cap, wanted: u32, current: u32, object: usize, observed: &AtomicU8) -> u32 {
    let (to, from) = (wanted as u8, current as u8);
    if to <= from || !state.is_multiple_of(align_of::<u32>()) {
        return wanted;
    }
    const _: () = assert!(SPEED.is_multiple_of(4) && THRESHOLD.is_multiple_of(4));
    // The title builds each update on its stack and copies it without a lock
    // using 32-byte vector stores at less than 32-byte alignment. Streaming
    // setup sets the threshold once with an 8-byte store. Match the original's
    // four plain loads here on the same thread. The original looks only once.
    // SAFETY: the caller keeps all four fields readable. Both dwords are
    // aligned as checked above and the flags are bytes.
    let read = || unsafe {
        Motion {
            vehicle: foreign::byte(state + IN_VEHICLE),
            speed: foreign::dword(state + SPEED),
            threshold: foreign::dword(state + THRESHOLD),
            large_to_one: foreign::byte(state + LARGE_TO_ONE),
        }
    };
    let Some(motion) = driving(read) else { return wanted };
    observed.put(cap);
    // Use the smaller limit if the size is unaligned or changes between
    // readings. The title counts NaN as large.
    let large = object != 0 && object.checked_add(OBJECT_SIZE).is_some_and(|at| {
        if !at.is_multiple_of(align_of::<u32>()) {
            return false;
        }
        // SAFETY: aligned above and kept readable by the caller for both loads.
        let size = || unsafe { foreign::dword(at) };
        let bits = size();
        let value = f32::from_bits(bits);
        (value >= LARGE || value.is_nan()) && bits == size()
    });
    u32::from(capped(cap, to, from, large, motion.large_to_one != 0))
}

/// In place of `tex_stream_band_motion_demote_q(wanted, current, object)`.
extern "system" fn band_at_speed(wanted: u32, current: u32, object: usize) -> u32 {
    let Some(&state) = MOTION.get() else { return wanted };
    // SAFETY: run keeps the main module loaded. The verified build's motion fields
    // are in its data section and the title owns the object throughout this call.
    unsafe { choose(state, CAP.cap(), wanted, current, object, &OBSERVED) }
}

/// What one look says of the reads or of the room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Good,
    /// Not good enough to begin, not bad enough to end.
    Between,
    Bad,
}

fn look_at_reads(backlog: Option<Backlog>) -> Look {
    let Some(b) = backlog.filter(|b| b.workers > 0) else { return Look::Bad };
    if b.oldest >= LATE || b.reads >= DEEP * b.workers {
        Look::Bad
    } else if b.oldest <= ON_TIME && b.reads <= SHALLOW * b.workers {
        Look::Good
    } else {
        Look::Between
    }
}

/// Bad at once, and good only after nothing but good looks for a while.
#[derive(Debug, Default)]
struct Settled {
    good: bool,
    since: Option<Instant>,
}

impl Settled {
    fn step(&mut self, look: Look, now: Instant, wait: Duration) -> bool {
        match look {
            Look::Good => {
                let since = *self.since.get_or_insert(now);
                self.good |= now.saturating_duration_since(since) >= wait;
            }
            Look::Between if self.good => {}
            Look::Between | Look::Bad => *self = Settled::default(),
        }
        self.good
    }
}

/// Chooses the frame's [`Cap`].
#[derive(Debug, Default)]
struct Gate {
    reads: Settled,
    room: Settled,
}

impl Gate {
    fn step(&mut self, now: Instant, spare: StreamingSpare, backlog: Option<Backlog>) -> Cap {
        let reads = self.reads.step(look_at_reads(backlog), now, READS_CALM);
        // (`spare` has a band between its own two limits)
        let look = if spare == StreamingSpare::Plenty { Look::Good } else { Look::Bad };
        let room = self.room.step(look, now, ROOM_CALM);
        match spare {
            StreamingSpare::Short => Cap::Title,
            _ if reads && room => Cap::Open,
            _ => Cap::Hold,
        }
    }
}

/// The time at speed under each cap since the last line of the log, with the most reads in flight
/// and the oldest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Tally {
    under: [Duration; 3],
    reads: usize,
    workers: usize,
    oldest: Duration,
}

impl Tally {
    /// Adds a frame of `took` at speed; what there is to tell once it is [`TELL_EVERY`].
    fn add(&mut self, took: Duration, cap: Cap, backlog: Option<Backlog>) -> Option<Tally> {
        self.under[cap as usize] += took;
        if let Some(b) = backlog {
            self.reads = self.reads.max(b.reads);
            self.workers = b.workers;
            self.oldest = self.oldest.max(b.oldest);
        }
        (self.under.iter().sum::<Duration>() >= TELL_EVERY).then(|| std::mem::take(self))
    }
}

#[derive(Default)]
struct Watch {
    gate: Gate,
    tally: Tally,
    last: Option<Instant>,
}

/// The title's render thread begins a frame: chooses its cap. Nothing before [`install`] placed
/// the hook.
pub fn frame() {
    static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
    if MOTION.get().is_none() {
        return;
    }
    let backlog = dstorage::backlog();
    let spare = streaming_spare();
    let now = Instant::now();
    let told = {
        let mut watch = WATCH.lock().unwrap_or_else(|e| e.into_inner());
        let watch = watch.get_or_insert_with(Watch::default);
        let observed = OBSERVED.take();
        CAP.put(watch.gate.step(now, spare, backlog));
        // (a loading screen or a pause between two frames is no drive)
        let took = watch.last.replace(now).map_or(Duration::ZERO, |last| now - last).min(Duration::from_millis(500));
        observed.and_then(|cap| watch.tally.add(took, cap, backlog))
    };
    if let Some(t) = told {
        let [title, hold, open] = t.under.map(|d| d.as_secs_f32());
        tracing::info!(
            "stream speed: in {:.0} s at driving speed the title's limit on texture upgrades was relaxed for {open:.0} s, \
             kept without letting levels go for {hold:.0} s and the title's own for {title:.0} s; at most {} reads in \
             flight for {} workers, the oldest {} ms",
            title + hold + open,
            t.reads,
            t.workers,
            t.oldest.as_millis()
        );
    }
}

/// Replaces the title's limit in the image at `base` (BLAKE3 `blake3_hex`), if it is a build we
/// have it for and its entry is the one expected. One line in the log either way; with the switch
/// at `title`, on another build or with other code there nothing is changed or read.
///
/// # Safety
/// `base` is the mapped title image, never unmapped; no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "the title's own limit on texture upgrades at driving speed stays";
    if rule_of(std::env::var_os(SWITCH).as_deref()) == Rule::Title {
        tracing::info!("stream speed: {WITHOUT} ({SWITCH})");
        return;
    }
    let Some((f, m)) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.stream_speed.zip(h.mip_counts)) else {
        tracing::warn!("hook: none for this build (tex_stream_band_motion_demote_q): {WITHOUT}");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, its entry compared by
    // the call; the replacement has the function's signature and no title code runs yet.
    match unsafe { larp_loader::replace(base + f.rva, f.entry, band_at_speed as *const () as usize) } {
        Ok(()) => {
            let _ = MOTION.set(base + m.motion);
            dstorage::watch_backlog();
            tracing::info!(
                "stream speed: the title's limit on texture upgrades at driving speed is relaxed while reads and card \
                 memory keep up ({SWITCH}=title leaves it as it is)"
            );
        }
        Err(e) => tracing::warn!("hook: tex_stream_band_motion_demote_q at title+{:#x} not replaced: {e}; {WITHOUT}", f.rva),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPS: [Cap; 3] = [Cap::Title, Cap::Hold, Cap::Open];

    /// The motion state's bytes, aligned.
    #[repr(align(4))]
    struct State([u8; 0x34]);

    impl State {
        fn new(vehicle: u8, speed: f32, large_to_one: u8) -> State {
            let mut s = State([0xFF; 0x34]); // (what is read nowhere is no zero)
            s.0[SPEED..SPEED + 4].copy_from_slice(&speed.to_le_bytes());
            s.0[THRESHOLD..].copy_from_slice(&28f32.to_le_bytes());
            s.0[IN_VEHICLE] = vehicle;
            s.0[LARGE_TO_ONE] = large_to_one;
            s
        }
        fn at(&mut self) -> usize {
            self.0.as_mut_ptr() as usize
        }
    }

    fn object(size: f32) -> [u32; OBJECT_SIZE / 4 + 1] {
        let mut o = [u32::MAX; OBJECT_SIZE / 4 + 1];
        o[OBJECT_SIZE / 4] = size.to_bits();
        o
    }

    #[test]
    fn adaptive_unless_the_titles_own_is_asked_for() {
        let rule = |value: Option<&str>| rule_of(value.map(OsStr::new));
        for value in [None, Some(""), Some(" "), Some("adaptive"), Some("1"), Some("on"), Some("\"adaptive\""), Some("soft")] {
            assert_eq!(rule(value), Rule::Adaptive, "{value:?}");
        }
        for value in ["title", " Title ", "\"title\"", "0", "off", "no", "false", "\"0\""] {
            assert_eq!(rule(Some(value)), Rule::Title, "{value:?}");
        }
    }

    #[test]
    fn bands_at_speed_under_each_cap() {
        // wanted, current, large, held to one: the title's, held, open.
        for (wanted, current, large, to_one, answers) in [
            (3, 0, false, false, [0, 0, 2]),
            (3, 0, false, true, [0, 0, 2]),
            (3, 0, true, false, [2, 2, 3]),
            (3, 0, true, true, [1, 1, 3]),
            (1, 0, false, false, [0, 0, 1]),
            (1, 0, true, false, [1, 1, 1]),
            // Levels a texture has: the title lets them go, the others do not.
            (3, 2, false, false, [0, 2, 2]),
            (2, 1, false, false, [0, 1, 2]),
            (3, 2, true, true, [1, 2, 3]),
            (3, 2, true, false, [2, 2, 3]),
        ] {
            assert_eq!(CAPS.map(|cap| capped(cap, wanted, current, large, to_one)), answers, "{current} to {wanted}, {large} {to_one}");
        }
    }

    #[test]
    fn no_cap_asks_for_more_than_was_wanted_or_less_than_the_title() {
        for wanted in 1..=u8::MAX {
            for current in 0..wanted {
                for (large, to_one) in [(false, false), (false, true), (true, false), (true, true)] {
                    let [title, hold, open] = CAPS.map(|cap| capped(cap, wanted, current, large, to_one));
                    assert_eq!(title, titles(wanted, large, to_one));
                    assert!(title <= hold && hold <= wanted && title <= open && open <= wanted);
                    assert!(open >= current && hold >= current, "{current} to {wanted}: levels let go");
                    assert!(hold <= title.max(current), "held asks for new levels");
                }
            }
        }
    }

    #[test]
    fn only_a_rising_band_at_speed_in_a_vehicle_is_changed() {
        let mut small = object(6.9);
        let at = small.as_mut_ptr() as usize;
        let observed = AtomicU8::new(NO_CAP);
        let ask = |state: &mut State, wanted, current, object| {
            // SAFETY: the test's own state and object, or an address that must not be read.
            CAPS.map(|cap| unsafe { choose(state.at(), cap, wanted, current, object, &observed) })
        };
        let mut fast = State::new(1, 28.0, 0);
        assert_eq!(ask(&mut fast, 3, 1, at), [0, 1, 2], "at the threshold");
        // Not rising, too slow, no speed at all, on foot: as wanted, and the object is not read.
        assert_eq!(ask(&mut fast, 2, 2, 1), [2; 3]);
        assert_eq!(ask(&mut fast, 1, 3, 1), [1; 3]);
        for mut state in [
            State::new(1, 27.9, 0), State::new(1, f32::NAN, 0), State::new(1, f32::INFINITY, 0),
            State::new(0, 60.0, 0), State::new(2, 60.0, 0),
        ] {
            assert_eq!(ask(&mut state, 3, 1, 1), [3; 3]);
        }
        // The register goes back as it came: only its low byte is the band.
        assert_eq!(ask(&mut fast, 0xAABB_CC02, 0x1122_3302, 1), [0xAABB_CC02; 3]);
        assert_eq!(ask(&mut fast, 0xAABB_CC03, 0x1122_3301, at), [0, 1, 2]);
    }

    #[test]
    fn both_looks_must_agree_even_when_both_speeds_are_high() {
        let fast = Motion { vehicle: 1, speed: 40f32.to_bits(), threshold: 28f32.to_bits(), large_to_one: 0 };
        assert!(driving(|| fast).is_some());
        for changed in [
            Motion { vehicle: 0, ..fast },
            Motion { speed: 41f32.to_bits(), ..fast },
            Motion { threshold: 29f32.to_bits(), ..fast },
            Motion { large_to_one: 1, ..fast },
        ] {
            let mut next = fast;
            assert!(driving(|| std::mem::replace(&mut next, changed)).is_none());
        }
        assert!(driving(|| Motion { threshold: (-1f32).to_bits(), ..fast }).is_none());
    }

    #[test]
    fn an_unaligned_size_cannot_raise_the_limit() {
        let mut words = [0u32; OBJECT_SIZE / 4 + 2];
        let at = words.as_mut_ptr() as usize + 1;
        // SAFETY: room for the whole unaligned size, in the test's own object.
        unsafe { ((at + OBJECT_SIZE) as *mut f32).write_unaligned(10.0) };
        let mut state = State::new(1, 40.0, 0);
        let observed = AtomicU8::new(NO_CAP);
        // SAFETY: both buffers remain live through the call.
        assert_eq!(unsafe { choose(state.at(), Cap::Title, 3, 0, at, &observed) }, 0);
        assert_eq!(observed.take(), Some(Cap::Title));
    }

    #[test]
    fn the_objects_size_and_the_states_byte_choose_the_titles_limit() {
        let ask = |to_one, size: Option<f32>| {
            let mut object = size.map(object);
            let at = object.as_mut().map_or(0, |o| o.as_mut_ptr() as usize);
            // SAFETY: the test's own state and object, or none.
            unsafe { choose(State::new(1, 40.0, to_one).at(), Cap::Title, 3, 0, at, &AtomicU8::new(NO_CAP)) }
        };
        assert_eq!([None, Some(6.999), Some(-1.0)].map(|size| ask(0, size)), [0; 3]);
        assert_eq!([Some(7.0), Some(500.0), Some(f32::NAN)].map(|size| ask(0, size)), [2; 3]);
        assert_eq!([None, Some(6.999)].map(|size| ask(1, size)), [0; 2]);
        assert_eq!([Some(7.0), Some(f32::NAN)].map(|size| ask(1, size)), [1; 2]);
    }

    fn reads(reads: usize, oldest_ms: u64) -> Option<Backlog> {
        Some(Backlog { reads, workers: 4, oldest: Duration::from_millis(oldest_ms) })
    }

    #[test]
    fn reads_are_behind_by_their_age_or_their_number() {
        for (backlog, look) in [
            (reads(0, 0), Look::Good),
            (reads(96, 25), Look::Good),
            (reads(97, 25), Look::Between),
            (reads(96, 26), Look::Between),
            (reads(191, 49), Look::Between),
            (reads(192, 0), Look::Bad),
            (reads(1, 50), Look::Bad),
            (reads(193, 0), Look::Bad),
            (reads(1, 51), Look::Bad),
            (None, Look::Bad),
            (Some(Backlog { reads: 0, workers: 0, oldest: Duration::ZERO }), Look::Bad),
        ] {
            assert_eq!(look_at_reads(backlog), look, "{backlog:?}");
        }
    }

    /// Steps `gate` by frames of 16 ms; the caps, runs of the same one put together.
    fn drive(gate: &mut Gate, now: &mut Instant, frames: u32, mut at: impl FnMut(u32) -> (StreamingSpare, Option<Backlog>)) -> Vec<(Cap, u32)> {
        let mut caps: Vec<(Cap, u32)> = Vec::new();
        for frame in 0..frames {
            *now += Duration::from_millis(16);
            let (spare, backlog) = at(frame);
            let cap = gate.step(*now, spare, backlog);
            match caps.last_mut() {
                Some((last, n)) if *last == cap => *n += 1,
                _ => caps.push((cap, 1)),
            }
        }
        caps
    }

    #[test]
    fn a_backlog_ends_the_relaxed_limit_at_once_and_a_quarter_second_on_time_brings_it_back() {
        use StreamingSpare::Plenty;
        let (mut gate, mut now) = (Gate::default(), Instant::now());
        // Five seconds of room come first: the 314th frame of 16 ms is that long after the first.
        assert_eq!(drive(&mut gate, &mut now, 400, |_| (Plenty, reads(10, 5))), [(Cap::Hold, 313), (Cap::Open, 87)]);
        // Between the two limits it stays as it is.
        assert_eq!(drive(&mut gate, &mut now, 50, |_| (Plenty, reads(150, 40))), [(Cap::Open, 50)]);
        assert_eq!(drive(&mut gate, &mut now, 1, |_| (Plenty, reads(10, 60))), [(Cap::Hold, 1)]);
        assert_eq!(drive(&mut gate, &mut now, 50, |_| (Plenty, reads(150, 40))), [(Cap::Hold, 50)]);
        // 250 ms on time: the 17th frame after the first.
        assert_eq!(drive(&mut gate, &mut now, 20, |_| (Plenty, reads(10, 5))), [(Cap::Hold, 16), (Cap::Open, 4)]);
    }

    #[test]
    fn a_queue_that_is_late_every_few_frames_does_not_make_the_cap_flip() {
        use StreamingSpare::Plenty;
        let (mut gate, mut now) = (Gate::default(), Instant::now());
        drive(&mut gate, &mut now, 400, |_| (Plenty, reads(10, 5)));
        let caps = drive(&mut gate, &mut now, 600, |frame| (Plenty, if frame % 8 == 0 { reads(10, 60) } else { reads(10, 5) }));
        assert_eq!(caps, [(Cap::Hold, 600)]);
    }

    #[test]
    fn little_room_holds_and_no_room_is_the_titles_own_until_there_was_room_for_five_seconds() {
        use StreamingSpare::{Little, Plenty, Short};
        let (mut gate, mut now) = (Gate::default(), Instant::now());
        drive(&mut gate, &mut now, 400, |_| (Plenty, reads(10, 5)));
        assert_eq!(drive(&mut gate, &mut now, 10, |_| (Little, reads(10, 5))), [(Cap::Hold, 10)]);
        assert_eq!(drive(&mut gate, &mut now, 320, |_| (Plenty, reads(10, 5))), [(Cap::Hold, 313), (Cap::Open, 7)]);
        assert_eq!(drive(&mut gate, &mut now, 10, |_| (Short, reads(10, 5))), [(Cap::Title, 10)]);
        assert_eq!(drive(&mut gate, &mut now, 320, |_| (Plenty, reads(10, 5))), [(Cap::Hold, 313), (Cap::Open, 7)]);
        // Without room no state of the reads changes the title's own answer.
        assert_eq!(drive(&mut gate, &mut now, 2, |i| (Short, if i == 0 { None } else { reads(900, 900) })), [(Cap::Title, 2)]);
        // No queue known: never past the title's limit.
        assert_eq!(drive(&mut gate, &mut now, 400, |_| (Plenty, None)), [(Cap::Hold, 400)]);
    }

    #[test]
    fn the_log_line_comes_after_a_minute_at_speed_with_its_own_figures() {
        let mut tally = Tally::default();
        let s = Duration::from_secs;
        assert_eq!(tally.add(s(40), Cap::Open, reads(12, 9)), None);
        assert_eq!(tally.add(s(15), Cap::Hold, reads(300, 70)), None);
        let told = tally.add(s(5), Cap::Title, reads(1, 2)).expect("a minute");
        assert_eq!(told, Tally { under: [s(5), s(15), s(40)], reads: 300, workers: 4, oldest: Duration::from_millis(70) });
        assert_eq!(tally, Tally::default());
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn the_replaced_entry_answers_in_the_titles_registers() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
        };
        let f = larp_game::hooks::hooks(larp_game::KNOWN_BUILDS[0].blake3).unwrap().stream_speed.unwrap();
        // The entry as the title has it, and traps where the rest of the function would be.
        // SAFETY: a page of the test's own, never freed: the jump in it stays.
        let code = unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as usize;
            assert_ne!(page, 0);
            std::ptr::write_bytes(page as *mut u8, 0xCC, 0x1000);
            std::ptr::copy_nonoverlapping(f.entry.as_ptr(), page as *mut u8, f.entry.len());
            let mut old = 0;
            assert_ne!(VirtualProtect(page as *const _, 0x1000, PAGE_EXECUTE_READ, &mut old), 0);
            page
        };
        // SAFETY: the entry of a function of these arguments. The registers are wider than the
        // bands, as at the title's calls.
        let call: extern "system" fn(u64, u64, usize) -> u32 = unsafe { std::mem::transmute(code) };
        assert_eq!(call(0x5500_0001, 2, 0), 0x5500_0001, "the title's own early return");

        // SAFETY: other code is refused with nothing written.
        assert!(unsafe { larp_loader::replace(code + 1, f.entry, band_at_speed as *const () as usize) }.is_err());
        // SAFETY: the page's function, which no other thread runs.
        unsafe { larp_loader::replace(code, f.entry, band_at_speed as *const () as usize) }.unwrap();
        // This test alone calls the hook and sets its statics.
        let state = Box::leak(Box::new(State::new(1, 40.0, 1)));
        MOTION.set(state.at()).expect("set by no other test");
        let sizes = [object(1.0), object(10.0)].map(|o| Box::leak(Box::new(o)).as_mut_ptr() as usize);
        for (cap, small, large) in [(Cap::Title, 0, 1), (Cap::Hold, 1, 1), (Cap::Open, 2, 3)] {
            CAP.put(cap);
            let answers = sizes.map(|object| call(0xDEAD_BEEF_7700_0003, 0xDEAD_BEEF_7700_0001, object));
            assert_eq!(answers, [small, large], "{cap:?}");
            assert_eq!(OBSERVED.take(), Some(cap));
            assert_eq!(call(0xDEAD_BEEF_7700_0002, 0x02, sizes[0]), 0x7700_0002, "{cap:?}: not rising");
            assert_eq!(OBSERVED.take(), None, "no rising band");
        }
        CAP.put(Cap::Title);
    }

    impl CapWord for loom::sync::atomic::AtomicU8 {
        fn put(&self, cap: Cap) {
            self.store(cap as u8, loom::sync::atomic::Ordering::Relaxed);
        }
        fn bits(&self) -> u8 {
            self.load(loom::sync::atomic::Ordering::Relaxed)
        }
        fn take(&self) -> Option<Cap> {
            Cap::from_bits(self.swap(NO_CAP, loom::sync::atomic::Ordering::Relaxed))
        }
    }

    #[test]
    fn loom_a_call_at_the_frame_boundary_counts_once() {
        loom::model(|| {
            use loom::sync::Arc;
            let seen = Arc::new(loom::sync::atomic::AtomicU8::new(NO_CAP));
            let hook = {
                let seen = seen.clone();
                // The hook stores. Here it swaps, since loom does not know that no store falls between
                // the read and the write of another thread's swap.
                loom::thread::spawn(move || {
                    seen.swap(Cap::Hold as u8, loom::sync::atomic::Ordering::Relaxed);
                })
            };
            let before = seen.take();
            hook.join().unwrap();
            let after = seen.take();
            assert!(matches!((before, after), (Some(Cap::Hold), None) | (None, Some(Cap::Hold))));
        });
    }

    /// Whatever the thread that chooses a band sees of the frame thread's word, its answer is one
    /// of a cap that was put there, no newer cap is followed by an older one, and the last one
    /// put is what everybody sees once the threads have met.
    #[test]
    fn loom_a_band_is_chosen_by_a_cap_that_was_put_there() {
        loom::model(|| {
            use loom::sync::Arc;
            let word = Arc::new(loom::sync::atomic::AtomicU8::new(Cap::Title as u8));
            let frames = {
                let word = word.clone();
                loom::thread::spawn(move || {
                    word.put(Cap::Hold);
                    word.put(Cap::Open);
                })
            };
            // From band 1 to 3, a small object: 0, 1 and 2 under the three caps, in the order put.
            let seen = [(); 2].map(|()| capped(word.cap(), 3, 1, false, false));
            assert!(seen[0] <= seen[1] && seen[1] <= 2, "{seen:?}");
            frames.join().unwrap();
            assert_eq!(word.cap(), Cap::Open);
        });
    }
}
