//! Room in the title's pool of world objects.
//!
//! What stands in the world far away is only a short entry. As the player
//! comes near, the title makes it in full, in a pool of 1,500 places that it
//! sets up once at its start. It does not ask whether a place is free: with
//! none left the game ends at title+0x515566B.
//!
//! The title asks its table of pool sizes for the count just before it makes
//! the pool ([`places`]). With the switch on, the title is asked first and gets 3,000
//! where the answer is less. That takes 2.7 MiB more.
//!
//! **What goes by the count.** The title has one pointer to this pool, at
//! `+0x98f1478`, which 34 places in the code name. All of them go by the words
//! of the pool itself, or only ask whether there is one:
//! - `+0x5bb10c0` makes the pool and then stores the pointer; `+0x5bb0fe0`
//!   makes two tables beside it, of the count it reads from the pool;
//! - `+0x5155340` takes a place and `+0x5444d70` gives one back, by the list of
//!   free places in the pool. They also keep two tables by name, which grow by
//!   themselves;
//! - handles are made from an address and followed to one by the pool's first
//!   byte, the bytes of a place and 17 bits for its number, of which the last
//!   two are marks;
//! - `+0x3104690`, and through `+0x5550930`, which gives the count,
//!   `+0x3102b40`, `+0x3104070` and `+0x31045f0` go over all places up to it;
//! - `+0x264200` and `+0x3e585d0` ask whether a place is free, and how many;
//! - `+0x134ee00` lists objects on its stack, 20 bytes for each place: 60 KB
//!   instead of 30. The title asks Windows for its threads without a reserve of
//!   their own, so each has the 1 MiB of the program's header at the least;
//! - `+0x3102b40` takes the pool down at the end. It gives the memory back
//!   before it clears the pointer, so [`look`] reads by a copy that may fail.
//!
//! Why the pool fills up is not known, so `play.log` says when more objects
//! are in use than the title has room for ([`look`]).
//!
//! The fault, its cause and the count are from trustno1-coder (Darner,
//! GPL-3.0-or-later).

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const SWITCH: &str = "LARP_OBJECT_ROOM";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The title's question for the count: a call of [`SIZES`] with the table, its
/// length, the pool's name and the count for a name that is not in it.
const ASKS_AT: usize = 0x5bb_10e0;
const ASKS: [u8; 5] = [0xe8, 0x5b, 0xde, 0x51, 0xff];
/// The title's look into its table of pool sizes, which changes nothing.
const SIZES: usize = 0x50c_ef40;

/// The fewest places the title makes now, for the 1,500 of this build's data.
const PLACES: u32 = 3_000;
/// More than a handle can name: 17 bits, of which the last two are marks.
const TOO_MANY: u32 = 0x1_fffe;

/// Where the title keeps the pool's address, and in a pool the count of
/// places and of those in use (u32 each).
const POOL: usize = 0x98f_1478;
const COUNT: usize = 0xc;
const USED: usize = 0x10;
const _: () = assert!(PLACES < TOO_MANY && USED == COUNT + 4);

/// The image whose question goes by [`places`], set before it is changed.
static IMAGE: AtomicUsize = AtomicUsize::new(0);
/// What the title's table said, and what the title got; 0 before it asked.
static STOCK: AtomicU32 = AtomicU32::new(0);
static GIVEN: AtomicU32 = AtomicU32::new(0);
/// The objects in use that the next line waits for.
static NEXT: AtomicU32 = AtomicU32::new(0);
/// How many more there have to be for another line.
const STEP: u32 = 250;
/// Looks this many frames apart.
const FRAMES: u32 = 16;

/// In place of the title's question for the count: asks it, and gives
/// [`PLACES`] where the answer is less.
extern "system" fn places(table: usize, len: u32, name: u32, without: u32) -> u32 {
    // SAFETY: the function the call named, with the arguments of that call.
    let title: extern "system" fn(usize, u32, u32, u32) -> u32 =
        unsafe { std::mem::transmute(IMAGE.load(Ordering::Relaxed) + SIZES) };
    let stock = title(table, len, name, without);
    let given = stock.max(PLACES);
    STOCK.store(stock, Ordering::Relaxed);
    NEXT.store(stock.saturating_add(1), Ordering::Relaxed);
    // Publish the stock count and first threshold to the flip reader.
    GIVEN.store(given, Ordering::Release);
    tracing::info!("world objects: requested {given} places, original request {stock}");
    given
}

/// The places in use in the pool whose address stands at `at`. `None` before
/// the title made it, and where the memory is gone or its words are not those of
/// a pool of `places`.
///
/// # Safety
/// `at` is the title's place for the pool's address, which stays mapped.
unsafe fn in_use(at: usize, places: u32) -> Option<u32> {
    // SAFETY: by contract.
    let pool = unsafe { (*(at as *const AtomicUsize)).load(Ordering::Relaxed) };
    if pool == 0 {
        return None;
    }
    // SAFETY: the title's memory; the copy fails where it has been given back.
    let words: [u32; 2] = unsafe { larp_hle::memcheck::read(pool.checked_add(COUNT)?) }?;
    // ([`USED`] is right behind [`COUNT`])
    let [count, used] = words;
    (count == places && used <= count).then_some(used)
}

/// The objects in use that the line after one at `used` waits for.
fn after(used: u32) -> u32 {
    used.saturating_add(STEP)
}

/// Once a frame: a line when there are more objects than the title's own pool
/// holds, and again with every [`STEP`] more.
pub(crate) fn look() {
    static FRAME: AtomicU32 = AtomicU32::new(0);
    // Acquire the counts published by places before sampling the pool.
    let given = GIVEN.load(Ordering::Acquire);
    if given == 0 || !FRAME.fetch_add(1, Ordering::Relaxed).is_multiple_of(FRAMES) {
        return;
    }
    // SAFETY: the image whose question was answered, which stays mapped.
    let Some(used) = (unsafe { in_use(IMAGE.load(Ordering::Relaxed) + POOL, given) }) else { return };
    if used >= NEXT.load(Ordering::Relaxed) {
        NEXT.store(after(used), Ordering::Relaxed);
        let stock = STOCK.load(Ordering::Relaxed);
        tracing::info!("world objects: {used} of {given} places in use, more than the {stock} the title makes");
    }
}

// Keep the original count until the side tables and stack walk are verified above 1,500.
fn requested(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in(SWITCH, value) == Some(true)
}

/// Requests a larger pool in the image at `base` only with `LARP_OBJECT_ROOM=1`.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
pub(crate) unsafe fn install(hash: &str, base: usize) {
    if !requested(std::env::var_os(SWITCH).as_deref()) {
        return;
    }
    // SAFETY: the caller guarantees a mapped image before startup.
    unsafe { install_requested(hash, base) };
}

/// # Safety
/// The image must meet the requirements of [`install`].
unsafe fn install_requested(hash: &str, base: usize) {
    const WITHOUT: &str = "the game may end where very many objects are near";
    if hash != BUILD {
        tracing::debug!("world objects: another build; {WITHOUT}");
        return;
    }
    // SAFETY: by contract, the build the offsets are for.
    match unsafe { place(base) } {
        Ok(()) => tracing::debug!("world objects: the title's pool gets {PLACES} places or more"),
        Err(why) => tracing::warn!("world objects: {why}; {WITHOUT}"),
    }
}

/// # Safety
/// The code at [`ASKS_AT`] from `base` is mapped, stays so, and no thread
/// runs it.
unsafe fn place(base: usize) -> Result<(), String> {
    IMAGE.store(base, Ordering::Relaxed);
    // SAFETY: a whole call, compared first. What it calls now has its arguments
    // and its answer, and calls what it called.
    unsafe { larp_loader::call_site(base + ASKS_AT, &ASKS, places as *const () as usize) }
        .map_err(|e| format!("title+{ASKS_AT:#x} not changed: {e}"))
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

    use super::*;

    #[test]
    fn a_larger_pool_requires_an_explicit_on_word() {
        use std::ffi::OsStr;
        assert!(!requested(None));
        for value in ["", "0", "off", "auto", "invalid"] {
            assert!(!requested(Some(OsStr::new(value))), "{value}");
        }
        for value in ["1", " On "] {
            assert!(requested(Some(OsStr::new(value))), "{value}");
        }
    }

    #[test]
    fn the_question_goes_to_the_titles_table() {
        let by = i32::from_le_bytes(ASKS[1..].try_into().unwrap());
        assert_eq!((ASKS_AT + ASKS.len()).wrapping_add_signed(by as isize), SIZES);
    }

    /// The title's question, with a table that answers its last argument, and
    /// the pool made of what the title got.
    #[test]
    fn the_title_is_asked_and_gets_the_larger_count() {
        // SAFETY: the test's own memory, never freed, laid out as the title.
        let base = unsafe {
            let base = VirtualAlloc(std::ptr::null(), POOL + 0x1000, MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!base.is_null());
            for page in [SIZES & !0xfff, ASKS_AT & !0xfff, POOL & !0xfff] {
                assert!(!VirtualAlloc(base.byte_add(page), 0x1000, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
            }
            base as usize
        };
        let write = |at: usize, code: &[u8]| {
            // SAFETY: inside the pages above, which nothing runs yet.
            unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len()) };
        };
        // mov eax, r9d; ret
        write(SIZES, &[0x44, 0x89, 0xc8, 0xc3]);
        // sub rsp, 28h; the call; add rsp, 28h; ret
        write(ASKS_AT - 4, &[0x48, 0x83, 0xec, 0x28]);
        write(ASKS_AT, &ASKS);
        write(ASKS_AT + ASKS.len(), &[0x48, 0x83, 0xc4, 0x28, 0xc3]);
        // SAFETY: the code above, which nothing runs yet.
        let ask: extern "system" fn(usize, u32, u32, u32) -> u32 = unsafe {
            place(base).unwrap();
            std::mem::transmute(base + ASKS_AT - 4)
        };
        // A title that wants more than we give keeps its own count.
        assert_eq!(ask(1, 2, 3, 4_096), 4_096);
        assert_eq!(ask(1, 2, 3, 1_500), PLACES);
        assert_eq!([&STOCK, &GIVEN, &NEXT].map(|n| n.load(Ordering::Relaxed)), [1_500, PLACES, 1_501]);

        // SAFETY: the title's place for the pool's address, in the pages above.
        let pointer = unsafe { &*((base + POOL) as *const AtomicUsize) };
        look();
        assert_eq!(NEXT.load(Ordering::Relaxed), 1_501, "no pool yet");
        let pool = [0u32, 0, 0x730, PLACES, 1_501, 0];
        pointer.store(pool.as_ptr() as usize, Ordering::Relaxed);
        for _ in 0..FRAMES {
            look();
        }
        assert_eq!(NEXT.load(Ordering::Relaxed), 1_501 + STEP);
        pointer.store(0, Ordering::Relaxed);
    }

    #[test]
    fn words_that_are_not_the_pools_are_not_believed() {
        let read = |pool: usize| {
            let at = AtomicUsize::new(pool);
            // SAFETY: the variable stands for the title's place.
            unsafe { in_use(&raw const at as usize, PLACES) }
        };
        let pool = |count: u32, used: u32| {
            let words = [0u32, 0, 0x730, count, used, 0];
            read(words.as_ptr() as usize)
        };
        assert_eq!(pool(PLACES, 1_234), Some(1_234));
        assert_eq!(pool(PLACES, PLACES), Some(PLACES));
        assert_eq!(pool(PLACES, PLACES + 1), None);
        assert_eq!(pool(PLACES, u32::MAX), None);
        assert_eq!(pool(1_500, 1_234), None);
        assert_eq!(pool(0, 0), None);
        // Not made yet; memory that was given back; no address at all.
        assert_eq!(read(0), None);
        // Keep the address reserved until after the failed read. Otherwise a
        // parallel test could have a live allocation there by the time we look.
        // SAFETY: our page holds both aligned fields and no reference survives
        // decommit. The watched copy may fail while the page is absent.
        unsafe {
            use windows_sys::Win32::System::Memory::{MEM_DECOMMIT, MEM_RELEASE, PAGE_READWRITE, VirtualFree};
            let at = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!at.is_null());
            at.byte_add(COUNT).cast::<[u32; 2]>().write([PLACES, 1_501]);
            assert_eq!(read(at as usize), Some(1_501));
            assert_ne!(VirtualFree(at, 0x1000, MEM_DECOMMIT), 0);
            assert_eq!(read(at as usize), None);
            // Commit alone succeeds only if we still own the reservation.
            assert_eq!(VirtualAlloc(at, 0x1000, MEM_COMMIT, PAGE_READWRITE), at);
            assert_ne!(VirtualFree(at, 0, MEM_RELEASE), 0);
        }
        assert_eq!(read(usize::MAX), None);
        assert_eq!(after(u32::MAX - 1), u32::MAX);
    }

    #[test]
    fn other_code_and_another_build_are_left_alone() {
        // SAFETY: another build's image is not read or written.
        unsafe { install_requested("0000", 0) };
        let page = [0u8; 8];
        // SAFETY: only read, and refused at the first look.
        let refused = unsafe { larp_loader::call_site(page.as_ptr() as usize, &ASKS, places as *const () as usize) };
        assert!(refused.is_err());
        assert_eq!(page, [0; 8]);
    }
}
