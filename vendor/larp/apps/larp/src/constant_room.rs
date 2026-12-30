//! Room in the title's heap for the constants of its materials.
//!
//! Every material of what is loaded keeps its numbers and its list of
//! textures in blocks of one heap in the graphics memory, 18 MiB as the
//! title makes it. A far view through a narrow lens (a scope, binoculars,
//! the phone's zoom) loads the finest models of a whole district and can
//! fill it. The title has no answer to that: it marks unit after unit as
//! taken, which holds the picture for seconds, and hands out the 16 bytes
//! before the heap. What is written there ends the game sooner or later, or
//! loses the graphics card.
//!
//! **More room.** The heap lies in a region that the title reserves and
//! commits whole. Behind it come only the draw records (`record_room`), and
//! behind those some 9 MiB that nothing uses. The heap is asked for that much
//! larger as the title makes it ([`make`]); the title lays the records behind
//! it by itself. Some 27 MiB are for the materials then, in memory the title
//! holds anyway. The bitmap, the search and the giving back stay the title's.
//! With a smaller draw record pool selected, whole pages left over from
//! its reservation go to materials too. Neither pool grows into the other.
//!
//! **No room at all** (`LARP_CONSTANT_ROOM_REUSE=1`, off by default). The last
//! MiB is in the bitmap but not in the count of units the search goes by.
//! Where the search finds nothing, a block comes from that MiB, the next one
//! each time, around and around ([`hand_out`]). Materials keep their blocks
//! while they are loaded, so one handed out again can still be in use: two
//! materials then write the same bytes. All of it stays inside the heap. Given
//! back, such a block sets bits that the search never takes. Without it a heap
//! that is full all the same goes the title's way.
//!
//! `play.log` says so once more is taken than the title has room for, and
//! when blocks come from the last MiB ([`look`]).
//!
//! The larger heap, the last MiB and the places are from OreoFR's Mandy
//! (GPL-3.0-or-later); the fault and the allocator's end without a find are
//! from PengVIn's authors (GPL-3.0-or-later).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use larp_game::hooks::RecordPool;

const SWITCH: &str = "LARP_CONSTANT_ROOM";
const REUSE_SWITCH: &str = "LARP_CONSTANT_ROOM_REUSE";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The bytes of a unit, the least the heap gives out.
const UNIT: usize = 16;
/// The title's largest block: what a shader can read of one buffer.
const LARGEST: usize = 64 << 10;
/// What is kept for blocks that find no room, a power of two each: in the
/// larger heap, and in one of the title's size.
const SPARE: usize = 1 << 20;
const LITTLE: usize = 64 << 10;
/// The heap grows by whole pages of the title's.
const PAGE: usize = 64 << 10;

/// The title's code this is built on: where, how long, and its FNV-1a.
const KNOWN: [(usize, usize, u64); 5] = [
    // The allocator, `(out, bytes)`, whole.
    (0xf_9f00, 0x1b0, 0xbac6_e52e_40ef_44cb),
    // What gives a block back, `(block, bytes, 16)`.
    (0x4fb_0330, 0x50, 0x1819_86e7_8645_f48e),
    // In the layout of the graphics memory: the heap's bytes stored, the call
    // that makes it, the bytes read again.
    (0xcc_883f, 0x30, 0x73e3_d4cf_2a50_bf65),
    // What that calls, and what sets the heap's words.
    (0x5ac_f0e0, 0x15, 0xef9b_c41f_1a07_68a9),
    (0x5ac_f100, 0x58, 0x4360_25b7_b9bb_f67f),
];

/// The call `(heap, bytes)` that makes the heap, and what it calls.
const MAKES_AT: usize = 0xcc_8863;
const MAKER: usize = 0x5ac_f0e0;
/// In the allocator, after its second time around with nothing found:
/// `mov r8d, -1; mov r14d, r15d`, entered at the first alone. `rcx` is where
/// the block goes, `rdx` the units asked for.
const NOTHING_AT: usize = 0xf_a018;
const NOTHING: [u8; 9] = [0x41, 0xb8, 0xff, 0xff, 0xff, 0xff, 0x45, 0x89, 0xfe];
/// The allocator's end, which hands out the block in `rax`.
const GIVEN: usize = 0xf_a09a;

/// Where the title keeps the heap's bytes while it lays out the memory (u64),
/// the bitmap (a pointer; a set bit is a free unit), its words of 32 units and
/// its units (u32 each), and the byte it sets once the heap is made.
const LAID_BYTES: usize = 0x77a_e388;
const BITMAP: usize = 0x760_e170;
const WORDS: usize = 0x760_e178;
const UNITS: usize = 0x760_e17c;
const MADE: usize = 0x760_e1e0;

/// How the heap is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Plan {
    /// What the title makes it of, and lays the records behind.
    bytes: usize,
    /// The units the search goes by.
    units: usize,
    /// The bytes right behind them for blocks that find no room; behind those
    /// are [`LARGEST`] more, for a block that begins at their end. 0 where the
    /// title's search goes by the whole heap.
    spare: usize,
}

/// The heap of the title's `bytes` at `heap`, made to fill `region` (its first
/// byte and its bytes) but for `keep` at the end; of the title's size where
/// there is no room for more. With `reuse` its end is kept for blocks that find
/// no room.
fn plan(region: (usize, usize), heap: usize, bytes: usize, keep: usize, reuse: bool) -> Plan {
    // A size alone is no evidence that the reservation or heap exists.
    if region.0 == 0 || heap == 0 || bytes == 0 {
        return Plan { bytes, units: bytes / UNIT, spare: 0 };
    }
    let end = region.0.checked_add(region.1).and_then(|end| end.checked_sub(keep));
    let free = end.zip(heap.checked_add(bytes)).filter(|_| heap >= region.0);
    let more = free.map_or(0, |(end, used)| end.saturating_sub(used) / PAGE * PAGE);
    let (bytes, spare) = if more > 2 * (SPARE + LARGEST) { (bytes + more, SPARE) } else { (bytes, LITTLE) };
    match bytes.checked_sub(spare + LARGEST) {
        Some(rest) if reuse => Plan { bytes, units: rest / UNIT, spare },
        _ => Plan { bytes, units: bytes / UNIT, spare: 0 },
    }
}

/// What [`hand_out`] gives, read and written by it.
#[repr(C, align(64))]
struct Spare {
    /// Units handed out so far.
    units: AtomicU64,
    /// The first byte they come from; 0 while there is no stretch, and then
    /// [`hand_out`] gives nothing.
    first: AtomicUsize,
    /// Blocks handed out so far.
    blocks: AtomicU64,
    /// The units there are, less one.
    mask: AtomicU64,
}
// [`hand_out`] takes the places from the type; it counts on whole words of 8
// bytes in one line of the cache, on units of a power of two, and on a stretch
// whose last unit is its mask.
const _: () = {
    assert!(size_of::<Spare>() == 64 && align_of::<Spare>() == 64);
    assert!(std::mem::offset_of!(Spare, units) == 0 && std::mem::offset_of!(Spare, first) == 8);
    assert!(std::mem::offset_of!(Spare, blocks) == 16 && std::mem::offset_of!(Spare, mask) == 24);
    assert!(size_of::<AtomicUsize>() == 8 && UNIT.is_power_of_two());
    assert!((SPARE / UNIT).is_power_of_two() && (LITTLE / UNIT).is_power_of_two());
    assert!(MOST_UNITS * UNIT == LARGEST);
};

impl Spare {
    const fn new() -> Self {
        Self { units: AtomicU64::new(0), first: AtomicUsize::new(0), blocks: AtomicU64::new(0), mask: AtomicU64::new(0) }
    }

    /// The stretch `plan` keeps in the heap at `heap`: `None` where it keeps
    /// none, or one that is not whole units inside that heap with [`LARGEST`]
    /// behind them. Then there is none, whatever was before.
    fn is_of(&self, heap: usize, plan: &Plan) -> Option<()> {
        self.first.store(0, Ordering::Release);
        let (first, mask) = stretch(heap, plan)?;
        self.mask.store(mask, Ordering::Relaxed);
        // Last: with it the stretch is there.
        self.first.store(first, Ordering::Release);
        Some(())
    }
}

/// The first byte of the stretch `plan` keeps in the heap at `heap`, and its
/// units less one.
fn stretch(heap: usize, plan: &Plan) -> Option<(usize, u64)> {
    let units = plan.spare / UNIT;
    if heap == 0 || !heap.is_multiple_of(UNIT) || !units.is_power_of_two() || !plan.spare.is_multiple_of(UNIT) {
        return None;
    }
    let from = plan.units.checked_mul(UNIT)?;
    let inside = from.checked_add(plan.spare)?.checked_add(LARGEST)? <= plan.bytes;
    heap.checked_add(plan.bytes)?;
    inside.then_some((heap.checked_add(from)?, units as u64 - 1))
}

static SPARE_OUT: Spare = Spare::new();

/// From behind the call at [`NOTHING_AT`] to [`GIVEN`].
const PAST: usize = GIVEN - (NOTHING_AT + 5);
const _: () = assert!(PAST < 0x80);
/// The units of the title's largest block: what lies behind the last MiB for a
/// block that begins at its end.
const MOST_UNITS: usize = LARGEST / UNIT;

/// Called where the search found nothing: the next units of [`SPARE_OUT`] in
/// `rax`, then on at the allocator's end, [`PAST`] bytes behind the call. Of the
/// other registers only `rcx` is read again; `rdx` holds the units asked for.
/// For more than [`MOST_UNITS`], and while there is no stretch, the title's two
/// instructions ([`NOTHING`]) are done and it goes on as it would.
#[unsafe(naked)]
extern "system" fn hand_out() {
    core::arch::naked_asm!(
        "cmp rdx, {most}",
        "ja 2f",
        "cmp qword ptr [rip + {spare} + {first}], 0",
        "je 2f",
        "lea rax, [rip + {spare}]",
        "lock inc qword ptr [rax + {blocks}]",
        "lock xadd [rax + {units}], rdx",
        "and rdx, [rax + {mask}]",
        "shl rdx, {shift}",
        "add rdx, [rax + {first}]",
        "mov rax, rdx",
        "add qword ptr [rsp], {past}",
        "ret",
        "2:",
        "mov r8d, -1",
        "mov r14d, r15d",
        "ret",
        most = const MOST_UNITS,
        spare = sym SPARE_OUT,
        blocks = const std::mem::offset_of!(Spare, blocks),
        units = const std::mem::offset_of!(Spare, units),
        mask = const std::mem::offset_of!(Spare, mask),
        first = const std::mem::offset_of!(Spare, first),
        shift = const UNIT.ilog2(),
        past = const PAST,
    )
}

/// The image the hooks are in, and the title's pool of draw records.
static PLACED: OnceLock<(usize, RecordPool)> = OnceLock::new();
/// The bytes the title wanted the heap of; 0 before it is made.
static STOCK: AtomicUsize = AtomicUsize::new(0);
/// Whether [`hand_out`] is in the title's code. Without it the heap keeps
/// nothing back.
static REUSE: AtomicBool = AtomicBool::new(false);

fn layout_plan(records: RecordPool, region: (usize, usize), heap: usize, bytes: usize, reuse: bool) -> Plan {
    // A region of another size may not be free behind the records.
    let known = if records.seen.contains(&region.1) { region } else { (heap, 0) };
    let keep = records.most.checked_mul(records.record).and_then(|n| n.checked_add(PAGE));
    plan(known, heap, bytes, keep.unwrap_or(usize::MAX), reuse)
}

/// In place of the title's call that makes the heap: makes it larger.
extern "system" fn make(heap: usize, bytes: usize) {
    let Some(&(base, records)) = PLACED.get() else { return };
    // SAFETY: the function the call named, whose code was compared.
    let title: extern "system" fn(usize, usize) = unsafe { std::mem::transmute(base + MAKER) };
    // SAFETY: globals of this image. The layout, on this thread, has written
    // the region's before it comes here.
    let region = unsafe {
        let read = |at: usize| ((base + at) as *const usize).read_volatile();
        (read(records.region), read(records.region_size))
    };
    let plan = layout_plan(records, region, heap, bytes, REUSE.load(Ordering::Relaxed));
    // SAFETY: the layout reads it again behind this call and lays the records
    // by it.
    unsafe { ((base + LAID_BYTES) as *mut usize).write_volatile(plan.bytes) };
    title(heap, plan.bytes);
    if SPARE_OUT.is_of(heap, &plan).is_some() {
        // SAFETY: the count of units, which the call above has set. Nobody asks
        // for a block before the layout is done.
        unsafe { ((base + UNITS) as *mut u32).write_volatile(plan.units as u32) };
    }
    STOCK.store(bytes, Ordering::Relaxed);
    if plan.bytes > bytes {
        tracing::info!(
            "material constants: room for {:.1} MiB instead of {:.1}, in memory the title holds anyway",
            mib(plan.units * UNIT),
            mib(bytes)
        );
    } else {
        tracing::warn!("material constants: no more room than the title makes, its region is not as known");
    }
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / f64::from(1 << 20)
}

/// The free units among the first `units` of the bitmap `words`.
fn free(words: &[u32], units: usize) -> usize {
    let (whole, rest) = (units / 32, units % 32);
    let count = |word: &u32, mask: u32| (word & mask).count_ones() as usize;
    let last = words.get(whole).map_or(0, |word| count(word, (1 << rest) - 1));
    words.iter().take(whole).map(|word| count(word, u32::MAX)).sum::<usize>() + last
}

/// Looks this many frames apart, a few seconds.
const FRAMES: u32 = 256;
/// After a line, the next with so much more taken.
const STEP: usize = 1 << 20;

/// What the lines have said: the bytes taken and the blocks out of the last
/// MiB that the next line waits for.
static NEXT_TAKEN: AtomicUsize = AtomicUsize::new(0);
static NEXT_BLOCKS: AtomicU64 = AtomicU64::new(1);

/// Once a frame: a line when more is taken than the title's own heap has room
/// for, and one when a block found no room, with twice as many each time.
pub(crate) fn look() {
    let stock = STOCK.load(Ordering::Relaxed);
    if stock == 0 {
        return;
    }
    let blocks = SPARE_OUT.blocks.load(Ordering::Relaxed);
    if blocks >= NEXT_BLOCKS.load(Ordering::Relaxed) {
        NEXT_BLOCKS.store(blocks * 2, Ordering::Relaxed);
        tracing::warn!(
            "material constants: no room for {blocks} blocks so far; they share the end of the heap, and some things may show wrong colours"
        );
    }
    static FRAME: AtomicU32 = AtomicU32::new(0);
    if !FRAME.fetch_add(1, Ordering::Relaxed).is_multiple_of(FRAMES) {
        return;
    }
    let Some(&(base, _)) = PLACED.get() else { return };
    // SAFETY: the allocator's words in this image.
    let (units, words, bitmap) = unsafe {
        if (*((base + MADE) as *const std::sync::atomic::AtomicU8)).load(Ordering::Acquire) == 0 {
            return;
        }
        let word = |at: usize| (*((base + at) as *const AtomicU32)).load(Ordering::Relaxed) as usize;
        (word(UNITS), word(WORDS), (*((base + BITMAP) as *const AtomicUsize)).load(Ordering::Relaxed))
    };
    if bitmap == 0 || units == 0 || units.div_ceil(32) > words || units * UNIT > 64 << 20 {
        return;
    }
    let mut bits = vec![0u8; units.div_ceil(32) * 4];
    // SAFETY: the title's bitmap. A copy that fails where the title has given
    // it back at its end.
    if !unsafe { larp_hle::memcheck::read_bytes(bitmap, &mut bits) } {
        return;
    }
    let bits: Vec<_> = bits.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
    let free = free(&bits, units);
    if free == 0 {
        static FULL: std::sync::Once = std::sync::Once::new();
        FULL.call_once(|| {
            let bytes = units * UNIT;
            tracing::warn!(
                "material constants: no free units in a sample of {bytes} bytes, loading more may stall (said once)"
            );
        });
    }
    let taken = (units - free) * UNIT;
    if taken > stock.max(NEXT_TAKEN.load(Ordering::Relaxed)) {
        NEXT_TAKEN.store(taken + STEP, Ordering::Relaxed);
        tracing::info!(
            "material constants: {:.1} of {:.1} MiB taken, more than the {:.1} the title makes",
            mib(taken),
            mib(units * UNIT),
            mib(stock)
        );
    }
}

/// Only the plan made from this image can reduce the space to keep.
/// The stock records still have to fit if their layout hook fails.
fn for_records(mut records: RecordPool, capacity: Option<usize>, fit: bool) -> RecordPool {
    if fit && let Some(count) = capacity.filter(|n| (records.stock..=records.most).contains(n)) {
        records.most = count;
    }
    records
}

/// Has the title make the larger heap in the image at `base`, whose original
/// BLAKE3 is `hash`, unless `LARP_CONSTANT_ROOM=0`.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
/// `draw` is the plan to be installed for this image, if any.
pub(crate) unsafe fn install(hash: &str, base: usize, draw: Option<&crate::record_room::Plan>) {
    const WITHOUT: &str = "the game may freeze or end when very much is loaded at once";
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("material constants: the title's heap as the title makes it ({SWITCH}=0); {WITHOUT}");
        return;
    }
    let events = larp_game::hooks::hooks(hash).and_then(|hooks| hooks.heap_events);
    let Some(events) = events.filter(|_| hash == BUILD) else {
        tracing::debug!("material constants: another build; {WITHOUT}");
        return;
    };
    let reuse = larp_core::switch::asked(REUSE_SWITCH) == Some(true);
    let fit = !reuse && larp_core::switch::asked("LARP_CONSTANT_FIT") != Some(false);
    let records = for_records(events.record_pool, draw.map(crate::record_room::Plan::capacity), fit);
    // SAFETY: by contract, the build the offsets are for.
    if let Err(why) = unsafe { place(base, records, reuse) } {
        tracing::warn!("material constants: {why}; {WITHOUT}");
    }
}

fn fnv(code: &[u8]) -> u64 {
    code.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3))
}

/// `call to` at `from`.
fn call(from: usize, to: usize) -> [u8; 5] {
    let [a, b, c, d] = (to.wrapping_sub(from + 5) as u32).to_le_bytes();
    [0xe8, a, b, c, d]
}

/// Makes the change `first` and then `second`, or neither: where `second`
/// fails, `undo` takes `first` back.
fn both(
    first: impl FnOnce() -> Result<(), String>,
    second: impl FnOnce() -> Result<(), String>,
    undo: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    first()?;
    second().map_err(|why| match undo() {
        Ok(()) => why,
        Err(stays) => format!("{why}; {stays}, so the heap is made larger all the same"),
    })
}

/// # Safety
/// The code [`KNOWN`] names from `base` is mapped, stays so, and no thread
/// runs it.
unsafe fn place(base: usize, records: RecordPool, reuse: bool) -> Result<(), String> {
    for (at, len, is) in KNOWN {
        // SAFETY: mapped code, by contract.
        if fnv(unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) }) != is {
            return Err(format!("title+{at:#x} is not the code this is for"));
        }
    }
    let (makes, nothing) = (base + MAKES_AT, base + NOTHING_AT);
    let title = call(MAKES_AT, MAKER);
    // SAFETY: mapped code, by contract.
    if unsafe { std::slice::from_raw_parts(makes as *const u8, 5) } != title {
        return Err(format!("title+{MAKES_AT:#x} is not the call this is for"));
    }
    if PLACED.set((base, records)).is_err() {
        return Err("placed before".into());
    }
    let larger = || {
        // SAFETY: a whole call, compared; what it calls now has its arguments.
        unsafe { larp_loader::call_site(makes, &title, make as *const () as usize) }
            .map_err(|e| format!("title+{MAKES_AT:#x} not changed: {e}"))
    };
    if !reuse {
        return larger();
    }
    // jmp [rip+0]; the address
    let mut stub = vec![0xff, 0x25, 0, 0, 0, 0];
    stub.extend((hand_out as *const () as u64).to_le_bytes());
    both(
        larger,
        || {
            // SAFETY: whole instructions entered at their first alone, compared.
            // What stands in for them leaves the stack as it was and goes on at
            // the allocator's end, with the block in the register it takes it
            // from. No block is asked for before [`make`] made the heap.
            unsafe { larp_loader::call_stub(nothing, &NOTHING, &stub) }
                .map_err(|e| format!("title+{NOTHING_AT:#x} not changed: {e}"))
        },
        || {
            // SAFETY: the call changed above, whose own bytes go back.
            unsafe {
                let now = std::slice::from_raw_parts(makes as *const u8, 5).to_vec();
                larp_loader::patch(makes, &now, &title)
            }
            .map_err(|e| format!("title+{MAKES_AT:#x} not changed back: {e}"))
        },
    )?;
    REUSE.store(true, Ordering::Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGION: usize = 49_283_072;
    const TITLE: usize = 18 << 20;

    #[test]
    fn the_heap_fills_the_region_but_for_the_records() {
        let records = larp_game::hooks::hooks(BUILD).unwrap().heap_events.unwrap().record_pool;
        assert!(records.seen.contains(&REGION));
        let keep = records.most * records.record + PAGE;
        // The title's own records end some 9 MiB before the region does.
        let region = (0x1000_0000, REGION);
        let heap = region.0 + REGION - (9 << 20) - records.stock * records.record - TITLE;
        let made = plan(region, heap, TITLE, keep, false);
        let plan = plan(region, heap, TITLE, keep, true);
        // By default all of it is the search's.
        assert_eq!(made, Plan { bytes: plan.bytes, units: plan.bytes / UNIT, spare: 0 });
        assert!(plan.bytes > TITLE + (7 << 20) && (plan.bytes - TITLE).is_multiple_of(PAGE));
        assert!(heap + plan.bytes + keep <= region.0 + region.1);
        // The spare stretch and a block at its end are inside the heap.
        assert_eq!((plan.spare, plan.units * UNIT + SPARE + LARGEST), (SPARE, plan.bytes));
    }

    #[test]
    fn materials_use_only_the_pages_left_by_the_selected_record_count() {
        let records = larp_game::hooks::hooks(BUILD).unwrap().heap_events.unwrap().record_pool;
        // The stock records begin at 36 MiB in a 47 MiB region.
        let region = (0x4ebd_0000, REGION);
        let heap = 0x50fd_0000 - TITLE;
        let layout = |count, fit| {
            let r = for_records(records, count, fit);
            let keep = r.most * r.record + PAGE;
            let made = layout_plan(r, region, heap, TITLE, false);
            let unknown = (region.0, region.1 + PAGE);
            assert_eq!(layout_plan(r, unknown, heap, TITLE, false).bytes, TITLE);
            assert!(heap + made.bytes + keep <= region.0 + region.1);
            assert!(heap + made.bytes + keep + PAGE > region.0 + region.1);
            assert_eq!((made.units * UNIT, made.spare), (made.bytes, 0));
            made.bytes
        };
        // Of the last 176 pages, 30, 22 or 15 hold the records. One
        // further page is always kept for alignment.
        let default_bytes = TITLE + 145 * PAGE;
        assert_eq!(layout(Some(30_000), true), TITLE + 153 * PAGE);
        assert_eq!(layout(Some(20_000), true), TITLE + 160 * PAGE);
        assert_eq!(layout(Some(20_000), false), default_bytes);
        for count in [None, Some(19_999), Some(40_000), Some(40_001)] {
            assert_eq!(layout(count, true), default_bytes);
        }
    }

    #[test]
    fn without_a_known_region_the_heap_keeps_the_titles_size() {
        for region in [(0x1000, 0), (0x1000, TITLE + PAGE), (0x9000_0000, REGION), (0x1000, usize::MAX)] {
            let own = plan(region, 0x1000, TITLE, PAGE, false);
            assert_eq!(own, Plan { bytes: TITLE, units: TITLE / UNIT, spare: 0 });
            let kept = plan(region, 0x1000, TITLE, PAGE, true);
            assert_eq!(kept, Plan { bytes: TITLE, units: (TITLE - LITTLE - LARGEST) / UNIT, spare: LITTLE });
        }
        for reuse in [false, true] {
            for (region, heap, bytes) in [(0, 0x1000, TITLE), (0, 0, TITLE), (0x1000, 0x2000, 0)] {
                assert_eq!(
                    plan((region, REGION), heap, bytes, PAGE, reuse),
                    Plan { bytes, units: bytes / UNIT, spare: 0 }
                );
            }
        }
        // A heap that is no larger than what would be kept keeps nothing.
        assert_eq!(plan((0, 0), 0x1000, LARGEST, PAGE, true), Plan { bytes: LARGEST, units: MOST_UNITS, spare: 0 });
    }

    #[test]
    fn the_free_units_are_those_the_search_goes_by() {
        let words = [u32::MAX, 0b1011, u32::MAX];
        assert_eq!(free(&words, 96), 32 + 3 + 32);
        assert_eq!(free(&words, 64), 32 + 3);
        assert_eq!(free(&words, 34), 32 + 2);
        assert_eq!(free(&words, 0), 0);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn a_search_that_finds_nothing_ends_with_a_block_of_the_spare_stretch() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        // The fallback writes r14d. Save the caller's nonvolatile r14
        // as the title's enclosing function would, and restore it on both exits.
        let mut code = vec![0x41, 0x56]; // push r14
        let site = code.len();
        code.extend(NOTHING);
        code.extend([0x44, 0x89, 0x01, 0x41, 0x5e, 0xc3]); // mov [rcx], r8d; pop r14; ret
        code.resize(site + 5 + PAST, 0xcc);
        code.extend([0x48, 0x89, 0x01, 0x41, 0x5e, 0xc3]); // mov [rcx], rax; pop r14; ret
        // SAFETY: a page for the code above, never given back; run as what it
        // is, a function of two arguments.
        let search = unsafe {
            let at = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!at.is_null());
            std::ptr::copy_nonoverlapping(code.as_ptr(), at.cast::<u8>(), code.len());
            at as usize
        };
        let heap = 0x5000_0000;
        let plan = Plan { bytes: 256 << 10, units: 0x2000, spare: LITTLE };
        let mut stub = vec![0xff, 0x25, 0, 0, 0, 0];
        stub.extend((hand_out as *const () as u64).to_le_bytes());
        // SAFETY: the code above, which nothing runs yet.
        let search: extern "system" fn(&mut usize, usize) = unsafe {
            larp_loader::call_stub(search + site, &NOTHING, &stub).unwrap();
            std::mem::transmute(search)
        };
        let first = heap + 0x2000 * UNIT;
        // Without a stretch, and after one that was refused, the title goes its
        // own way, and nothing is counted. (No other test has a heap made.)
        let mut given = 0;
        let mut own_way = || {
            for units in [0, 1, 3, MOST_UNITS] {
                given = 0;
                search(&mut given, units);
                assert_eq!(given, u32::MAX as usize, "{units} units without a stretch");
            }
        };
        own_way();
        SPARE_OUT.is_of(heap, &plan).unwrap();
        assert_eq!(SPARE_OUT.is_of(heap, &Plan { spare: 0, ..plan }), None);
        own_way();
        let counted = [&SPARE_OUT.units, &SPARE_OUT.blocks].map(|n| n.load(Ordering::Relaxed));
        assert_eq!(counted, [0, 0]);
        SPARE_OUT.is_of(heap, &plan).unwrap();
        for want in [first, first + 3 * UNIT, first + 6 * UNIT] {
            search(&mut given, 3);
            assert_eq!(given, want);
        }
        // Around and around, and never past the end of the heap.
        for _ in 0..40 {
            search(&mut given, LARGEST / UNIT - 1);
            assert!(given >= first && given + LARGEST <= heap + plan.bytes);
        }
        // The largest there is has room behind the stretch; for a larger one the
        // title goes its own way, with the word its own instruction sets.
        search(&mut given, MOST_UNITS);
        assert!(given >= first && given + LARGEST <= heap + plan.bytes);
        for units in [MOST_UNITS + 1, 1 << 40] {
            given = 0;
            search(&mut given, units);
            assert_eq!(given, u32::MAX as usize);
        }
        assert_eq!(SPARE_OUT.blocks.load(Ordering::Relaxed), 44);
    }

    #[test]
    fn a_stretch_that_is_none_or_has_no_address_is_refused() {
        let spare = Spare::new();
        let none = Plan { bytes: TITLE, units: TITLE / UNIT, spare: 0 };
        assert_eq!(spare.is_of(0x5000_0000, &none), None);
        let some = Plan { bytes: 256 << 10, units: 0x2000, spare: LITTLE };
        let (heap, there) = (0x5000_0000, || spare.first.load(Ordering::Relaxed));
        for (heap, plan) in [
            ((usize::MAX & !15) - 0x2_0000, some), // no address
            (0, some),
            (heap + 8, some),                             // not at a unit
            (heap, Plan { spare: LITTLE - UNIT, ..some }), // no power of two
            (heap, Plan { spare: 8, ..some }),
            (heap, Plan { units: 0x2001, ..some }), // past the heap's end
            (heap, Plan { units: usize::MAX / 8, ..some }),
            // The heap fits, but its invalid offset would wrap the address.
            ((usize::MAX & !15) - some.bytes, Plan { units: some.bytes / UNIT + 1, ..some }),
            (heap, none),
        ] {
            assert_eq!(spare.is_of(heap, &plan), None, "{heap:#x} {plan:?}");
            assert_eq!(there(), 0);
            // One that stood before is gone with it.
            assert_eq!(spare.is_of(0x5000_0000, &some), Some(()));
            assert_eq!(there(), 0x5000_0000 + 0x2000 * UNIT);
            assert_eq!(spare.is_of(heap, &plan), None);
            assert_eq!(there(), 0);
        }
    }

    #[test]
    fn both_changes_are_made_or_none() {
        // (the first fails, the second fails, the first cannot be taken back; what is changed)
        for (first, second, stays, left) in [
            (false, false, false, (true, true)),
            (true, false, false, (false, false)),
            (false, true, false, (false, false)),
            (false, true, true, (true, false)),
        ] {
            let changed = std::cell::Cell::new((false, false));
            let set = |fails: bool, to: (bool, bool), what: &str| {
                if fails {
                    return Err(what.to_owned());
                }
                changed.set(to);
                Ok(())
            };
            let done = both(
                || set(first, (true, false), "the first fails"),
                || set(second, (true, true), "the second fails"),
                || set(stays, (false, false), "the first stays"),
            );
            assert_eq!(changed.get(), left);
            assert_eq!(done.is_ok(), !first && !second);
            assert_eq!(done.is_err_and(|why| why.contains("the first stays")), stays);
        }
    }

    #[test]
    fn the_call_is_the_titles_and_other_code_is_left_alone() {
        assert_eq!(fnv(&NOTHING), 0x0e2e_d979_c092_aa1c);
        let to = i32::from_le_bytes(call(MAKES_AT, MAKER)[1..].try_into().unwrap());
        assert_eq!((MAKES_AT + 5).wrapping_add_signed(to as isize), MAKER);
        // SAFETY: another build's image is not read or written.
        unsafe { install("0000", 0, None) };
        let page = vec![0u8; KNOWN[0].1];
        let records = larp_game::hooks::hooks(BUILD).unwrap().heap_events.unwrap().record_pool;
        // SAFETY: only read, and refused at the first look.
        let refused = unsafe { place((page.as_ptr() as usize).wrapping_sub(KNOWN[0].0), records, true) };
        assert!(refused.unwrap_err().contains("0xf9f00"));
        assert!(page.iter().all(|&byte| byte == 0));
        assert!(!REUSE.load(Ordering::Relaxed));
    }
}
