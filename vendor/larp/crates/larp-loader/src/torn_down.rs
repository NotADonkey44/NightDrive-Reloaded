//! Three places where the title takes something down, or makes it, while it is
//! still in use, and dies of it.
//!
//! - **An entry of a pool counts as there before it is made** ([`EntryMade`],
//!   end at title+0x43B750). The title takes a free place of its pool for the
//!   people and things that stand around, marks it as in use, then gives it
//!   memory, makes the entry in it and stores the addresses it goes by. A
//!   clearing of the world on another thread, which a teleport asks for, goes
//!   through the pool by the marks, meets the entry in between and writes
//!   through an address that is not there yet. The mark is now set by the last
//!   step. The place has left the list of free ones by then, so nobody else
//!   gets it.
//! - **The scripts' objects are collected once as a session ends**
//!   ([`collect`], end at title+0x3DDE8AD). Loading a save or leaving the game
//!   takes the scripts down, collects their objects, and stops if a pool of
//!   them still has one. An object with something to do at its end keeps all
//!   it names until the next collection. At nine of its fifteen other calls
//!   the title collects until no object had anything to do, and here too now.
//! - **A bone that is gone since an object broke** ([`bone`], end at
//!   title+0x4DA10D5). What was fixed to an object that breaks in two goes over
//!   to the other half by the name of its bone. The title looks that name up
//!   by the bone's number from before. A skeleton is put together anew as the
//!   object breaks, often of fewer pieces, whose old addresses stay behind,
//!   and the look has no test of the number, as the title's others have. A
//!   number the skeleton has no bone for now gets the name for no bone, and a
//!   half without a skeleton has none of any name.
//!
//! What each relies on is what the title's own code relies on at that place:
//!
//! - The function that makes an entry (`+0xe50f40`) has one way out, behind the
//!   last step, so each entry made is marked once. Its other end is the
//!   title's stop for a pool without a free place. Until the mark is set the
//!   place is neither free nor in use for the others, and the clearing
//!   (`+0x4a6cd00`), which gives back what it finds marked, passes it. Its
//!   entry stays then, like one made right after the clearing. The pool's
//!   address is read once more for the mark, as the title itself does a few
//!   instructions before (`+0xe50fc9`).
//! - The skeleton is asked for right before the question for a bone, on the
//!   same thread, and [`has_bone`] reads of it what the title's function reads
//!   next: the pieces' addresses and their counts, of the pieces that are there.
//!
//! The faults were worked out by the PengVIn authors and OreoFR (Mandy), both
//! GPL-3.0-or-later, whose guards these follow.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::hookset::{HookSet, HookSetError};

const SWITCH: &str = "LARP_TORN_DOWN_GUARDS";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// Where the title keeps the address of the pool. In the pool: the address of
/// a word for each place 28h into it, and the mark for "in use" 30h into it.
const POOL: usize = 0xa04_ec10;
/// mov eax, [rcx+30h]; mov r8, [rcx+28h]; or [r8+r9*4], eax: the mark, right
/// after the place was taken; then mov rdi, [rcx]; test rdi, rdi.
const MARK_AT: usize = 0xe5_0f92;
const MARK: [u8; 11] = [0x8b, 0x41, 0x30, 0x4c, 0x8b, 0x41, 0x28, 0x43, 0x09, 0x04, 0x88];
const MARK_TAKEN: [u8; 12] = [0xf0, 0x4c, 0x0f, 0xb1, 0x59, 0x20, 0x75, 0xd0, 0xf0, 0xff, 0x41, 0x10];
const MARK_THEN: [u8; 6] = [0x48, 0x8b, 0x39, 0x48, 0x85, 0xff];
/// Leaves the title's code as it is but for the mark.
const NOTHING: [u8; 11] = [0x90; 11];
/// The last step: a call of [`STORED_BY`] with the place's number in `rdx`,
/// then mov rax, rdi; add rsp, 28h; pop rdi; pop rsi; ret.
const LAST_AT: usize = 0xe5_1040;
const LAST: [u8; 5] = [0xe8, 0xbb, 0x2e, 0x05, 0x04];
/// mov edx, eax; mov rcx, [what is kept beside the pool]; mov rax, rdx.
const LAST_PLACE_AT: usize = 0xe5_1011;
const LAST_PLACE: [u8; 12] = [0x89, 0xc2, 0x48, 0x8b, 0x0d, 0xbe, 0x92, 0x30, 0x09, 0x48, 0x89, 0xd0];
const LAST_THEN: [u8; 10] = [0x48, 0x89, 0xf8, 0x48, 0x83, 0xc4, 0x28, 0x5f, 0x5e, 0xc3];
/// mov [rcx], rdx; ret
const STORED_BY: usize = 0x4ea_3f00;
const STORES: [u8; 4] = [0x48, 0x89, 0x11, 0xc3];

/// The one collection as a session ends, whose answer is not looked at.
const ENDS_AT: usize = 0x29d_fb69;
const ENDS: [u8; 5] = [0xe8, 0xb2, 0x70, 0x66, 0x01];
/// `fn() -> bool`: collects, and says whether an object had something to do:
/// sub rsp, 28h; mov ecx, 1; xor edx, edx; two calls; nop; add rsp, 28h; jmp.
const COLLECT: usize = 0x404_6c20;
const COLLECTS: [u8; 31] = [
    0x48, 0x83, 0xec, 0x28, 0xb9, 0x01, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xe8, 0xc0, 0xeb, 0x9b, 0xfc, 0xe8, 0xbb, 0x64,
    0xc9, 0xfc, 0x90, 0x48, 0x83, 0xc4, 0x28, 0xe9, 0x71, 0x9c, 0xd1, 0xfd,
];
/// Objects that make others at their end could go on without end.
const MOST_COLLECTIONS: u32 = 64;

/// mov edx, [rsp+74h]; mov rcx, rax; lea r8, [rsp+0A0h]; call [`BONE`]; mov
/// ecx, [rax+1Ch].
const BONE_BEFORE_AT: usize = 0x131_a8eb;
const BONE_BEFORE: [u8; 15] =
    [0x8b, 0x54, 0x24, 0x74, 0x48, 0x89, 0xc1, 0x4c, 0x8d, 0x84, 0x24, 0xa0, 0x00, 0x00, 0x00];
const BONE_AT: usize = 0x131_a8fa;
const BONE_CALL: [u8; 5] = [0xe8, 0x91, 0x67, 0xa8, 0x03];
const BONE_THEN: [u8; 3] = [0x8b, 0x48, 0x1c];
const BONE: usize = 0x4da_1090;
/// lea rdx, [rsp+0A0h]; call [`NAMED`].
const NAMED_BEFORE_AT: usize = 0x131_a938;
const NAMED_BEFORE: [u8; 8] = [0x48, 0x8d, 0x94, 0x24, 0xa0, 0x00, 0x00, 0x00];
const NAMED_AT: usize = 0x131_a940;
const NAMED_CALL: [u8; 5] = [0xe8, 0xfb, 0x3e, 0xd5, 0xfe];
const NAMED: usize = 0x6_e840;

/// In a skeleton: how many pieces it is of, their addresses, how many bones.
const PIECES: usize = 0x14;
const PIECE: usize = 0x18;
const BONES: usize = 0x1d4;
const MOST_PIECES: u32 = 48;
/// In a piece: the address of its bones, 80 bytes each, and how many (u16).
const PIECE_BONES: usize = 0x28;
const PIECE_COUNT: usize = 0x6c;

/// A bone whose name, 1Ch into it, is 0: the title's for no bone.
#[repr(C, align(16))]
struct Bone([u8; 80]);
static NO_BONE: Bone = Bone([0; 80]);

/// Addresses in the title, written before its code is changed.
static POOL_AT: AtomicUsize = AtomicUsize::new(0);
static COLLECT_AT: AtomicUsize = AtomicUsize::new(0);
static BONE_FN: AtomicUsize = AtomicUsize::new(0);
static NAMED_FN: AtomicUsize = AtomicUsize::new(0);

/// In place of the last step of making an entry (`rcx`: where its number goes,
/// `rdx`: the number of its place): that step, then the mark, with an
/// instruction that lets no store before it come later for another thread.
#[unsafe(naked)]
extern "system" fn made() {
    core::arch::naked_asm!(
        "mov [rcx], rdx",
        "mov rax, [rip + {pool}]",
        "mov rax, [rax]",
        "mov r8d, [rax + 0x30]",
        "mov rax, [rax + 0x28]",
        "lock or dword ptr [rax + rdx * 4], r8d",
        "ret",
        pool = sym POOL_AT,
    )
}

/// In place of the one collection as a session ends.
extern "system" fn collect() -> u8 {
    // SAFETY: the title's function, on the thread and at the point where the
    // title calls it; set before the call was changed.
    let once: extern "system" fn() -> u8 = unsafe { std::mem::transmute(COLLECT_AT.load(Ordering::Relaxed)) };
    match until_none(|| once() != 0) {
        Collected::Drained(1) => {}
        Collected::Drained(times) => {
            tracing::info!("script objects: collected {times} times as the session ended, until no object had anything to do");
        }
        Collected::Capped => tracing::warn!(
            "script objects: objects still had something to do after {MOST_COLLECTIONS} collections as the session ended; the title goes on as it is"
        ),
    }
    0
}

/// How the collecting ended.
#[derive(Debug, PartialEq, Eq)]
enum Collected {
    /// This many collections, and nothing had to be done in the last.
    Drained(u32),
    /// [`MOST_COLLECTIONS`], and there was something to do in each.
    Capped,
}

/// Repeats `once` until it says that nothing had to be done.
fn until_none(mut once: impl FnMut() -> bool) -> Collected {
    (1..=MOST_COLLECTIONS).find(|_| !once()).map_or(Collected::Capped, Collected::Drained)
}

/// Whether the skeleton has a bone of this number, by the title's own way
/// through its pieces.
///
/// # Safety
/// `skeleton` is null or one of the title's; its pieces up to its count are
/// there.
unsafe fn has_bone(skeleton: *const u8, number: u32) -> bool {
    if skeleton.is_null() {
        return false;
    }
    // SAFETY: by contract.
    unsafe {
        let pieces = skeleton.add(PIECES).cast::<u32>().read();
        // A signed count, so that one below 0 has none.
        let bones = skeleton.add(BONES).cast::<i32>().read();
        if pieces > MOST_PIECES || i64::from(number) >= i64::from(bones) {
            return false;
        }
        let mut left = number;
        for i in 0..pieces as usize {
            let piece = skeleton.add(PIECE + 8 * i).cast::<*const u8>().read();
            if piece.is_null() {
                return false;
            }
            let count = u32::from(piece.add(PIECE_COUNT).cast::<u16>().read());
            if left < count {
                return !piece.add(PIECE_BONES).cast::<*const u8>().read().is_null();
            }
            left -= count;
        }
    }
    false
}

fn left_out() {
    static TIMES: AtomicU64 = AtomicU64::new(0);
    // Relaxed: only a count.
    let n = TIMES.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::warn!("broken objects: something was fixed to a bone that is gone and stays behind ({n} so far)");
    }
}

/// In place of the question for the bone of a number in the first half.
unsafe extern "system" fn bone(skeleton: *const u8, number: u32, out: *mut u32) -> *const u8 {
    // SAFETY: the arguments are the title's, for its own function, whose
    // address was set before the call was changed.
    unsafe {
        if has_bone(skeleton, number) {
            let title: unsafe extern "system" fn(*const u8, u32, *mut u32) -> *const u8 =
                std::mem::transmute(BONE_FN.load(Ordering::Relaxed));
            return title(skeleton, number, out);
        }
        out.write(0);
    }
    left_out();
    NO_BONE.0.as_ptr()
}

/// In place of the question for the bone of a name in the other half: `out`
/// gets whether there is one (u8), then its number.
unsafe extern "system" fn named(skeleton: *const u8, out: *mut u32, name: u32) -> u8 {
    // SAFETY: as in `bone`; `out` is the title's, two words.
    unsafe {
        if !skeleton.is_null() {
            let title: unsafe extern "system" fn(*const u8, *mut u32, u32) -> u8 =
                std::mem::transmute(NAMED_FN.load(Ordering::Relaxed));
            return title(skeleton, out, name);
        }
        out.write(0);
        out.add(1).write(0);
    }
    left_out();
    0
}

/// The mark set by the last step.
fn entry_made() -> HookSet {
    let mut set = HookSet::new();
    set.within("the pool's address", POOL, 8);
    set.expect("the taking of a place", MARK_AT - MARK_TAKEN.len(), &MARK_TAKEN);
    set.expect("what follows the mark", MARK_AT + MARK.len(), &MARK_THEN);
    set.expect("the place's number", LAST_PLACE_AT, &LAST_PLACE);
    set.expect("what follows the last step", LAST_AT + LAST.len(), &LAST_THEN);
    set.expect("the last step", STORED_BY, &STORES);
    set.call_site("the last step's call", LAST_AT, &LAST, made as *const () as usize);
    set.patch("the mark", MARK_AT, &MARK, &NOTHING);
    set
}

/// The collection repeated.
fn session_end() -> HookSet {
    let mut set = HookSet::new();
    set.expect("the collection", COLLECT, &COLLECTS);
    set.call_site("the collection's call", ENDS_AT, &ENDS, collect as *const () as usize);
    set
}

/// The two questions for a bone.
fn broken_object() -> HookSet {
    let mut set = HookSet::new();
    set.expect("the bone's number", BONE_BEFORE_AT, &BONE_BEFORE);
    set.expect("the bone's name", BONE_AT + BONE_CALL.len(), &BONE_THEN);
    set.expect("the other half's bone", NAMED_BEFORE_AT, &NAMED_BEFORE);
    set.call_site("the first half's question", BONE_AT, &BONE_CALL, bone as *const () as usize);
    set.call_site("the other half's question", NAMED_AT, &NAMED_CALL, named as *const () as usize);
    set
}

/// Places the three in the image of `size` bytes at `base`, whose original
/// BLAKE3 is `hash`, unless `LARP_TORN_DOWN_GUARDS=0`. One whose code is not
/// the code expected is left out, the others go in.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
pub unsafe fn install(hash: &str, base: usize, size: usize) {
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("torn down: the title's code stays as it is ({SWITCH}=0)");
        return;
    }
    if hash != BUILD {
        tracing::debug!("torn down: another build; the title's code stays as it is");
        return;
    }
    // SAFETY: by contract, the build the offsets are for.
    for (what, placed) in unsafe { place(base, size) } {
        match placed {
            Ok(()) => tracing::info!("hook: {what}"),
            Err(why) => tracing::warn!("torn down: not placed ({what}): {why}"),
        }
    }
}

/// # Safety
/// `[base, base + size)` is the mapped image, and no thread runs its code.
unsafe fn place(base: usize, size: usize) -> [(&'static str, Result<(), HookSetError>); 3] {
    POOL_AT.store(base + POOL, Ordering::Relaxed);
    COLLECT_AT.store(base + COLLECT, Ordering::Relaxed);
    BONE_FN.store(base + BONE, Ordering::Relaxed);
    NAMED_FN.store(base + NAMED, Ordering::Relaxed);
    [
        ("an entry of the pool of what stands around counts as there once it is made", entry_made()),
        ("the scripts' objects are collected until none has anything to do as a session ends", session_end()),
        ("what was fixed to a broken object goes by bones that are there", broken_object()),
    ]
    // SAFETY: each hook has the arguments and the answer of the function it
    // stands for at its call; the mark's instructions are whole, no branch
    // enters them, and what they load is not read after them.
    .map(|(what, set)| (what, unsafe { set.place(base, size) }.map(drop)))
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

    use super::*;

    fn target(at: usize, call: &[u8; 5]) -> usize {
        assert_eq!(call[0], 0xe8);
        (at + 5).wrapping_add_signed(i32::from_le_bytes(call[1..].try_into().unwrap()) as isize)
    }

    #[test]
    fn the_calls_go_to_the_functions_named() {
        assert_eq!(target(LAST_AT, &LAST), STORED_BY);
        assert_eq!(target(ENDS_AT, &ENDS), COLLECT);
        assert_eq!(target(BONE_AT, &BONE_CALL), BONE);
        assert_eq!(target(NAMED_AT, &NAMED_CALL), NAMED);
        assert_eq!(BONE_BEFORE_AT + BONE_BEFORE.len(), BONE_AT);
        assert_eq!(NAMED_BEFORE_AT + NAMED_BEFORE.len(), NAMED_AT);
        for set in [entry_made(), session_end(), broken_object()] {
            assert_eq!(set.conflicts(), [""; 0]);
        }
    }

    #[test]
    fn a_collection_is_repeated_until_nothing_had_to_be_done() {
        // Something to do in the first `busy` collections: how it ended, and
        // how often the title's function ran.
        let ended = |busy: u32| {
            let mut ran = 0;
            let how = until_none(|| {
                ran += 1;
                ran <= busy
            });
            (how, ran)
        };
        assert_eq!(ended(0), (Collected::Drained(1), 1));
        assert_eq!(ended(2), (Collected::Drained(3), 3));
        // Both sides of the most: the last one finds nothing, or something.
        assert_eq!(ended(MOST_COLLECTIONS - 1), (Collected::Drained(MOST_COLLECTIONS), MOST_COLLECTIONS));
        assert_eq!(ended(MOST_COLLECTIONS), (Collected::Capped, MOST_COLLECTIONS));
        assert_eq!(ended(u32::MAX), (Collected::Capped, MOST_COLLECTIONS));
    }

    /// A skeleton of `counts` bones in pieces, as the title lays it out, with
    /// `gone` more pieces whose addresses stayed behind.
    fn skeleton(counts: &[u16], gone: usize) -> (Vec<u64>, Vec<Vec<u64>>) {
        let mut pieces: Vec<Vec<u64>> = Vec::new();
        let mut whole = vec![0u64; 0x200 / 8];
        let at = whole.as_mut_ptr().cast::<u8>();
        for (i, &count) in counts.iter().enumerate() {
            let mut piece = vec![0u64; 0x70 / 8];
            piece[PIECE_BONES / 8] = 0x1000;
            // SAFETY: inside the piece and the skeleton.
            unsafe {
                piece.as_mut_ptr().cast::<u8>().add(PIECE_COUNT).cast::<u16>().write(count);
                at.add(PIECE + 8 * i).cast::<*const u64>().write(piece.as_ptr());
            }
            pieces.push(piece);
        }
        // SAFETY: inside the skeleton.
        unsafe {
            at.add(PIECES).cast::<u32>().write(counts.len() as u32);
            at.add(BONES).cast::<i32>().write(counts.iter().map(|&n| i32::from(n)).sum());
            for i in counts.len()..counts.len() + gone {
                at.add(PIECE + 8 * i).cast::<usize>().write(0xdead_0000);
            }
        }
        (whole, pieces)
    }

    #[test]
    fn only_a_bone_that_is_there_is_asked_for() {
        let (whole, _pieces) = skeleton(&[30, 12, 4], 2);
        let at = whole.as_ptr().cast::<u8>();
        // SAFETY: a skeleton of the test's, whose pieces up to its count are there.
        unsafe {
            assert!((0..46).all(|n| has_bone(at, n)));
            for number in [46, 47, 500, 0x7fff_ffff, u32::MAX] {
                assert!(!has_bone(at, number), "{number}");
            }
            assert!(!has_bone(std::ptr::null(), 0));
            let (none, _) = skeleton(&[], 3);
            assert!(!has_bone(none.as_ptr().cast(), 0));
        }
    }

    /// The title's own code around each place, in memory laid out as the
    /// title, before and after the guards went in.
    #[test]
    fn the_guards_stand_in_for_the_titles_code() {
        const SIZE: usize = 0xa04_f000;
        // SAFETY: the test's own memory, never freed.
        let base = unsafe {
            let base = VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!base.is_null());
            for at in [MARK_AT, LAST_AT, STORED_BY, ENDS_AT, COLLECT, BONE_AT, BONE, NAMED, POOL] {
                assert!(!VirtualAlloc(base.byte_add(at & !0xfff), 0x1000, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
            }
            base as usize
        };
        let write = |at: usize, code: &[u8]| {
            // SAFETY: inside the pages above, which nothing runs yet.
            unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len()) };
        };
        // SAFETY: the pages above; nothing is written without the title's code.
        for (what, placed) in unsafe { place(base, SIZE) } {
            assert!(placed.is_err(), "{what}: without the title's code");
        }
        let code: [(usize, &[u8]); 16] = [
            (MARK_AT - MARK_TAKEN.len(), &MARK_TAKEN),
            (MARK_AT, &MARK),
            (MARK_AT + MARK.len(), &MARK_THEN),
            (LAST_PLACE_AT, &LAST_PLACE),
            (LAST_AT, &LAST),
            (LAST_AT + LAST.len(), &LAST_THEN),
            (STORED_BY, &STORES),
            (ENDS_AT, &ENDS),
            (COLLECT, &COLLECTS),
            (BONE_BEFORE_AT, &BONE_BEFORE),
            (BONE_AT, &BONE_CALL),
            (BONE_AT + BONE_CALL.len(), &BONE_THEN),
            (NAMED_BEFORE_AT, &NAMED_BEFORE),
            (NAMED_AT, &NAMED_CALL),
            // mov eax, edx; ret: the bone's number, for a bone that is there.
            (BONE, &[0x89, 0xd0, 0xc3]),
            // mov al, 1; ret
            (NAMED, &[0xb0, 0x01, 0xc3]),
        ];
        for (at, bytes) in code {
            write(at, bytes);
        }
        // SAFETY: the code above, which nothing runs yet.
        for (what, placed) in unsafe { place(base, SIZE) } {
            placed.unwrap_or_else(|e| panic!("{what}: {e}"));
        }

        // The mark: what is left of the title's code does not set it, and the
        // last step does, for its own place only.
        write(MARK_AT + MARK.len(), &[0xc3]);
        let mut words = [0u32, 0x55, 0, 0];
        let mut pool = [0u64; 8];
        pool[0x28 / 8] = words.as_mut_ptr() as u64;
        pool[0x30 / 8] = 0x1_ffff;
        // SAFETY: the title's place for the pool's address, in the page above.
        unsafe { ((base + POOL) as *mut *const u64).write(pool.as_ptr()) };
        let mut number = 0u64;
        // SAFETY: the code written above: the mark's instructions, and a call
        // of the last step in front of `mov rax, rdi; add rsp, 28h; ...`.
        unsafe {
            let mark: extern "system" fn(*const u64) = std::mem::transmute(base + MARK_AT);
            mark(pool.as_ptr());
            assert_eq!((&raw const words).read_volatile(), [0, 0x55, 0, 0]);
            let call = &*((base + LAST_AT) as *const [u8; 5]);
            let last: extern "system" fn(*mut u64, u64) = std::mem::transmute(target(base + LAST_AT, call));
            last(&mut number, 2);
            assert_eq!((&raw const words).read_volatile(), [0, 0x55, 0x1_ffff, 0]);
        }
        assert_eq!(number, 2);

        // The bones: the title's answer for one that is there, else no name.
        let (whole, _pieces) = skeleton(&[30, 12], 1);
        let mut out = [!0u32; 2];
        // SAFETY: the two calls as they now go, with a skeleton of the test's.
        unsafe {
            let bone: extern "system" fn(*const u64, u32, *mut u32) -> usize =
                std::mem::transmute(target(base + BONE_AT, &*((base + BONE_AT) as *const [u8; 5])));
            assert_eq!(bone(whole.as_ptr(), 41, out.as_mut_ptr()), 41);
            let none = bone(whole.as_ptr(), 42, out.as_mut_ptr());
            assert_eq!(((none + 0x1c) as *const u32).read(), 0);
            assert_eq!(out, [0, !0]);
            let named: extern "system" fn(*const u64, *mut u32, u32) -> u8 =
                std::mem::transmute(target(base + NAMED_AT, &*((base + NAMED_AT) as *const [u8; 5])));
            assert_eq!(named(whole.as_ptr(), out.as_mut_ptr(), 5), 1);
            out = [!0; 2];
            assert_eq!(named(std::ptr::null(), out.as_mut_ptr(), 5), 0);
            assert_eq!(out, [0, 0]);
        }
    }

    #[test]
    fn another_build_is_left_alone() {
        // SAFETY: another build's image is not read or written.
        unsafe { install("0000", 0, 0) };
    }
}
