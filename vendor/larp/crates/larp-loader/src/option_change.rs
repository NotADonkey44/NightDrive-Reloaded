//! A shader object the title frees while a frame in work still draws with it
//! (build 1.0.2.1), which ends the run with a read at `+0x5387667` after a
//! graphics option was changed in the running game.
//!
//! At its set-up the renderer makes an object of 64 bytes for one of its
//! shaders and keeps its address in a global. The thread that builds a frame
//! copies that address into the frame (`+0x7b50d3`), and the render thread
//! later draws with the copy: it makes it its current shader (`+0x53748c`) and
//! reads the shader's tables through it (`+0x5387660`).
//!
//! When a graphics option changes, the title empties and frees the object
//! (`+0x328f9a1`) and makes a new one. Nothing holds that back for a frame
//! that is still to be drawn: its copy then names freed memory, which by then
//! holds something else.
//!
//! A release takes the pointer and clears the global in one exchange. Only
//! that caller can put this object in the ring, even if it stalls until the
//! ring has turned over. There is no later clear to erase a new object.
//!
//! What an object holds is more than its 64 bytes: its tables, and a use of
//! each texture it names, which keeps that texture too. So no more than the
//! last [`KEEP`] objects stay. When one more comes, the oldest goes through
//! the title's own two functions, on the thread and at the place where the
//! title calls them. They can run later than the title meant them to: they
//! work on the object's own fields and on its uses of textures, and the effect
//! they read the size of the tables from is one of the title's list, found
//! there by its name for the new object too.
//!
//! The count of later objects does not show that every frame that copied the
//! oldest one has been drawn: a frame can stall while options change. The
//! guard makes the crash less likely and does not rule it out, so it is
//! opt-in, and Safe Mode leaves the title's own way.
//!
//! The place and that the object must be kept were found by TrustNo1 (Darner,
//! GPL-3.0-or-later), who jumps over the two calls.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::{HookSet, HookSetError};

const SWITCH: &str = "LARP_OPTION_CHANGE_GUARD";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The title's code from the load of the global to its clearing.
const AT: usize = 0x328_f995;
const CODE: [u8; 44] = [
    // mov rsi, [the shader]; test rsi, rsi; je behind the clearing
    0x48, 0x8b, 0x35, 0x84, 0xd0, 0x24, 0x05, 0x48, 0x85, 0xf6, 0x74, 0x20,
    // mov rcx, rsi; call empty
    0x48, 0x89, 0xf1, 0xe8, 0x87, 0x06, 0xd2, 0x01,
    // mov edx, 40h; mov rcx, rsi; call free
    0xba, 0x40, 0x00, 0x00, 0x00, 0x48, 0x89, 0xf1, 0xe8, 0x7a, 0xc7, 0xb0, 0x01,
    // mov qword [the shader], 0
    0x48, 0xc7, 0x05, 0x5f, 0xd0, 0x24, 0x05, 0x00, 0x00, 0x00, 0x00,
];
/// The global read by the frame and cleared by the release.
const SHADER: usize = 0x84d_ca20;
/// The functions they call: empty(object) and free(memory, bytes).
const EMPTY: usize = 0x4fb_0030;
const FREE: usize = 0x4d9_c130;
/// The bytes the title frees.
const BYTES: usize = 0x40;

/// The frame's copy of the global: mov rax, [the shader]; mov [rsi+49e0h], rax
const COPY_AT: usize = 0x7b_50d3;
const COPY: [u8; 14] = [0x48, 0x8b, 0x05, 0x46, 0x79, 0xd2, 0x07, 0x48, 0x89, 0x86, 0xe0, 0x49, 0x00, 0x00];

/// Bounds the object count. A frame may still outlive the ring.
const KEEP: usize = 8;

/// The objects kept, in a ring.
struct Kept {
    objects: [usize; KEEP],
    /// How many were ever put in.
    all: u64,
}

impl Kept {
    /// Keeps `shader` and gives the object that is over [`KEEP`] with it.
    fn keep(&mut self, shader: usize) -> Option<usize> {
        let place = (self.all % KEEP as u64) as usize;
        self.all += 1;
        let oldest = std::mem::replace(&mut self.objects[place], shader);
        (oldest != 0).then_some(oldest)
    }
}

static KEPT: Mutex<Kept> = Mutex::new(Kept { objects: [0; KEEP], all: 0 });
static FREED: AtomicU64 = AtomicU64::new(0);

/// The title's two functions.
#[derive(Clone, Copy)]
struct Title {
    empty: extern "system" fn(usize),
    free: extern "system" fn(usize, usize),
}

static TITLE: OnceLock<Title> = OnceLock::new();

/// Takes the nonzero pointer claimed by the release.
extern "system" fn kept(shader: usize) {
    let (all, oldest) = {
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        // A pointer published again while still in the ring needs no second slot.
        if kept.objects.contains(&shader) {
            return;
        }
        let oldest = kept.keep(shader);
        (kept.all, oldest)
    };
    // The lock is given back: this goes into the title.
    if let (Some(oldest), Some(title)) = (oldest, TITLE.get()) {
        (title.empty)(oldest);
        (title.free)(oldest, BYTES);
        // Another caller can leave the ring lock and finish first. Only a
        // return from the title counts as a completed free.
        FREED.fetch_add(1, Ordering::Relaxed);
    }
    let now = all.min(KEEP as u64);
    tracing::info!(
        "option change: the title frees a shader object a frame in work may still draw with; it is kept ({now} kept now, {KEEP} at most; {} freed since)",
        FREED.load(Ordering::Relaxed)
    );
}

/// Replace the whole release, including the trailing store. A memory xchg
/// is atomic on x86-64. RSI still holds the old value and the call uses the
/// original shadow space. The null path skips the call as before.
fn release() -> [u8; CODE.len()] {
    let mut code = [0x90; CODE.len()];
    code[..5].copy_from_slice(&[0x31, 0xf6, 0x48, 0x87, 0x35]); // xor esi, esi; xchg rsi, [rip+disp32]
    const _: () = assert!(SHADER - (AT + 9) <= i32::MAX as usize && CODE.len() - 14 <= i8::MAX as usize);
    const DISP: i32 = (SHADER - (AT + 9)) as i32;
    code[5..9].copy_from_slice(&DISP.to_le_bytes());
    code[9..19].copy_from_slice(&[
        0x48, 0x85, 0xf6, 0x74, (CODE.len() - 14) as u8, // test rsi, rsi; je end
        0x48, 0x89, 0xf1, 0x48, 0xb8, // mov rcx, rsi; mov rax, kept
    ]);
    code[19..27].copy_from_slice(&(kept as *const () as usize).to_le_bytes());
    code[27..29].copy_from_slice(&[0xff, 0xd0]); // call rax
    code
}

/// Whether the switch, with this value, asks for the guard: only an on word
/// does.
fn wanted(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in(SWITCH, value) == Some(true)
}

/// Places the guard in the image of `size` bytes mapped at `base`, whose
/// original BLAKE3 is `hash`, if `LARP_OPTION_CHANGE_GUARD=1` asks for it.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
pub unsafe fn install(hash: &str, base: usize, size: usize) {
    const WITHOUT: &str = "a graphics option changed in the running game may end the title a frame later";
    if !wanted(std::env::var_os(SWITCH).as_deref()) {
        tracing::info!("option change: the title frees its shader object as before; {WITHOUT} ({SWITCH}=1 keeps the object)");
        return;
    }
    if hash != BUILD {
        tracing::debug!("option change: another build; {WITHOUT}");
        return;
    }
    // SAFETY: the mapped image; no title thread runs yet.
    match unsafe { place(base, size, hooks()) } {
        Ok(()) => tracing::info!("hook: the shader object freed at a graphics option change is kept (title+{AT:#x})"),
        Err(e) => tracing::warn!("option change: the release at title+{AT:#x} is unchanged ({e}), {WITHOUT}"),
    }
}

/// The claim and the removal of both calls and the late clear go in together.
fn hooks() -> HookSet {
    let mut set = HookSet::new();
    set.patch("the release of the shader object", AT, &CODE, &release());
    set.expect("the frame's copy of the shader object", COPY_AT, &COPY);
    set.within("the title's free function", FREE, 1);
    set.within("the title's empty function", EMPTY, 1);
    set.within("the shader pointer", SHADER, size_of::<usize>());
    set
}

/// Places `set`, whole or not at all.
///
/// # Safety
/// `[base, base + size)` is the title's image, or one of its layout with
/// functions of the same signatures at [`EMPTY`] and [`FREE`], and no thread
/// runs its code.
unsafe fn place(base: usize, size: usize, set: HookSet) -> Result<(), HookSetError> {
    // SAFETY: the image is idle. The patch spans the checked release through
    // its final store, leaves the pointer in RSI and uses the same call frame. The global
    // and both original targets are checked before any code changes.
    let placed = unsafe { set.place(base, size) }?;
    // SAFETY: the title's functions, by contract: both take what the two
    // calls give them, and nothing reads a result of theirs.
    let title = unsafe {
        Title {
            empty: std::mem::transmute::<usize, extern "system" fn(usize)>(base + EMPTY),
            free: std::mem::transmute::<usize, extern "system" fn(usize, usize)>(base + FREE),
        }
    };
    // Before a thread of the title can call one of ours.
    let _ = TITLE.set(title);
    // They stay for the whole run.
    drop(placed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the instruction that ends `end` bytes into `code` at `rva`
    /// points with its 32-bit displacement, `tail` bytes before its end.
    fn names(rva: usize, code: &[u8], end: usize, tail: usize) -> usize {
        let displacement = i32::from_le_bytes(code[end - tail - 4..end - tail].try_into().unwrap());
        (rva + end).wrapping_add_signed(displacement as isize)
    }

    /// The load, the clearing and the frame's copy name one global; the two
    /// calls are calls of the functions that empty and free; the free is for
    /// 64 bytes of the object the first call was given.
    #[test]
    fn the_code_is_the_free_of_the_object_the_frames_copy_names() {
        assert_eq!(names(AT, &CODE, 7, 0), SHADER);
        assert_eq!(names(AT, &CODE, CODE.len(), 4), SHADER);
        assert_eq!(CODE[CODE.len() - 4..], [0; 4], "the global is cleared");
        assert_eq!(names(COPY_AT, &COPY, 7, 0), SHADER);

        for (at, function) in [(EMPTIES, EMPTY), (FREES, FREE)] {
            assert_eq!(CODE[at], 0xe8);
            assert_eq!(names(AT, &CODE, at + 5, 0), function);
            // mov rcx, rsi in front of each.
            assert_eq!(CODE[at - 3..at], [0x48, 0x89, 0xf1]);
        }
        assert_eq!(CODE[FREES - 8..FREES - 3], [0xba, BYTES as u8, 0x00, 0x00, 0x00]);
        // The jump for "no object" goes behind the clearing.
        assert_eq!(CODE[10], 0x74);
        assert_eq!(12 + usize::from(CODE[11]), CODE.len());
        let new = release();
        assert_eq!(names(AT, &new, 9, 0), SHADER);
        assert_eq!(14 + usize::from(new[13]), CODE.len());
    }

    const EMPTIES: usize = 15;
    const FREES: usize = 28;
    const SIZE: usize = SHADER + 8;
    // push rsi; sub rsp, 20h, as the title's function begins, and its end,
    // with a return for the jump the title ends with.
    const BEGIN: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x20];
    const END: [u8; 6] = [0x48, 0x83, 0xc4, 0x20, 0x5e, 0xc3];

    /// Address space laid out as the title's image, with memory only where
    /// the guard's places are: the code, the frame's copy, the global and the
    /// title's two functions, which here jump to the test's own.
    struct Image(usize);

    impl Image {
        fn new() -> Self {
            use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc};
            // SAFETY: fresh address space of our own.
            let base = unsafe { VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS) } as usize;
            assert_ne!(base, 0, "no address space");
            let image = Self(base);
            image.write(AT - BEGIN.len(), &[&BEGIN[..], &CODE[..], &END[..]].concat());
            image.write(COPY_AT, &COPY);
            image.write(SHADER, &[0; 8]);
            for (at, to) in [(EMPTY, emptied as *const () as usize), (FREE, freed as *const () as usize)] {
                // jmp [rip+0]; the address
                image.write(at, &[&[0xff, 0x25, 0, 0, 0, 0][..], &to.to_le_bytes()].concat());
            }
            image
        }

        fn write(&self, at: usize, bytes: &[u8]) {
            use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
            use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_EXECUTE_READWRITE, VirtualAlloc};
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let to = (self.0 + at) as *mut u8;
            // SAFETY: inside the space of `new`; a page that is there already
            // keeps what it holds. No code of it runs meanwhile.
            unsafe {
                assert!(!VirtualAlloc(to as *const _, bytes.len(), MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
                FlushInstructionCache(GetCurrentProcess(), to as *const _, bytes.len());
            }
        }

        fn code(&self) -> [u8; CODE.len()] {
            // SAFETY: written by `new`.
            unsafe { ((self.0 + AT) as *const [u8; CODE.len()]).read() }
        }

        /// Runs the title's release with `object` in the global.
        fn release(&self, object: usize) {
            let global = (self.0 + SHADER) as *mut usize;
            // SAFETY: the page of the global, and the code written by `new`,
            // a function of no arguments that keeps what it must.
            unsafe {
                global.write(object);
                std::mem::transmute::<usize, extern "system" fn()>(self.0 + AT - BEGIN.len())();
                assert_eq!(global.read(), 0, "the release clears the global");
            }
        }
    }

    impl Drop for Image {
        fn drop(&mut self) {
            use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
            // SAFETY: the space of `new`; its code no longer runs.
            unsafe { VirtualFree(self.0 as *mut _, 0, MEM_RELEASE) };
        }
    }

    /// What reached the title's two functions: the object, and the bytes for
    /// the free.
    static CALLS: Mutex<Vec<(usize, Option<usize>)>> = Mutex::new(Vec::new());

    extern "system" fn emptied(shader: usize) {
        CALLS.lock().unwrap_or_else(|e| e.into_inner()).push((shader, None));
    }

    extern "system" fn freed(shader: usize, bytes: usize) {
        CALLS.lock().unwrap_or_else(|e| e.into_inner()).push((shader, Some(bytes)));
    }

    /// The title's code run by the processor with the guard placed in it: the
    /// last objects stay whole, and one more sends the oldest, and only it,
    /// through the title's emptying and then its free.
    #[test]
    fn the_last_objects_stay_whole_and_the_oldest_goes_the_titles_way() {
        let calls = || std::mem::take(&mut *CALLS.lock().unwrap_or_else(|e| e.into_inner()));
        let image = Image::new();
        // The title's own way, as the control.
        image.release(0x9990);
        assert_eq!(calls(), [(0x9990, None), (0x9990, Some(0x40))]);

        // SAFETY: the space above, which no other thread runs.
        unsafe { place(image.0, SIZE, hooks()) }.expect("the release is replaced");
        let object = |n: usize| 0x1000 + n * 0x40;
        for n in 0..KEEP {
            image.release(object(n));
            assert_eq!(calls(), [], "object {n} is kept");
        }
        // Even if the title publishes a pointer still in the ring again,
        // it takes no second slot.
        image.release(object(0));
        assert_eq!(calls(), []);
        for n in KEEP..3 * KEEP {
            image.release(object(n));
            let oldest = object(n - KEEP);
            assert_eq!(calls(), [(oldest, None), (oldest, Some(0x40))], "object {n}");
        }
        // No object: the title's own jump passes both calls.
        image.release(0);
        assert_eq!(calls(), []);
        assert_eq!(KEPT.lock().unwrap_or_else(|e| e.into_inner()).all, 3 * KEEP as u64);

        // Stop a caller after eviction but before it enters the title. A
        // second release finishes while the first free is still pending.
        let pending = KEPT.lock().unwrap_or_else(|e| e.into_inner()).keep(object(3 * KEEP));
        assert_eq!(pending, Some(object(2 * KEEP)));
        image.release(object(3 * KEEP + 1));
        let done = object(2 * KEEP + 1);
        assert_eq!(calls(), [(done, None), (done, Some(0x40))]);
        assert_eq!(FREED.load(Ordering::Relaxed), (2 * KEEP + 1) as u64);
    }

    /// Stop two callers just after they take the pointer. Resume the second
    /// only after the first object has left the ring.
    #[test]
    fn a_delayed_duplicate_cannot_put_a_freed_object_back_in_the_ring() {
        let image = Image::new();
        // SAFETY: only this test runs the fixture and it stops before the call.
        let _placed = unsafe { hooks().place(image.0, SIZE) }.expect("release patch");
        let code = image.code();
        let test = code.windows(3).position(|w| w == [0x48, 0x85, 0xf6]).expect("test rsi, rsi");
        // Return RSI at the test, in both the original and the patched code.
        image.write(AT + test, &[&[0x48, 0x89, 0xf0][..], &END[..]].concat());
        image.write(SHADER, &1usize.to_le_bytes());
        // SAFETY: the fixture's prologue, load and epilogue now return RSI in RAX.
        let take = unsafe { std::mem::transmute::<usize, extern "system" fn() -> usize>(image.0 + AT - BEGIN.len()) };
        let first = take();
        let delayed = take();
        assert_eq!(first, 1);
        let mut ring = Kept { objects: [0; KEEP], all: 0 };
        assert_eq!(ring.keep(first), None);
        for n in 2..=KEEP {
            assert_eq!(ring.keep(n), None);
        }
        assert_eq!(ring.keep(KEEP + 1), Some(first));
        if delayed != 0 {
            let _ = ring.keep(delayed);
        }
        assert!(!ring.objects.contains(&first), "a delayed release queued the freed pointer again");
        // Reuse of the address by a new allocation is valid.
        image.write(SHADER, &first.to_le_bytes());
        assert_eq!(ring.keep(take()), Some(2));
        assert!(ring.objects.contains(&first));
    }

    /// Either the whole release is ours or the title's code is as it was.
    #[test]
    fn a_failed_check_leaves_the_whole_release_as_it_was() {
        let image = Image::new();
        for end in [FREE, EMPTY, SHADER] {
            // SAFETY: the call sites and copy fit in this prefix of the fixture.
            let checked = unsafe { hooks().check(image.0, end) };
            assert!(matches!(checked, Err(HookSetError::Outside { at, .. }) if at == end));
        }
        // The other call is not the one expected.
        image.write(AT + EMPTIES + 1, &[0x88]);
        let before = image.code();
        // SAFETY: the space above, which no other thread runs.
        let refused = unsafe { place(image.0, SIZE, hooks()) };
        assert!(matches!(refused, Err(HookSetError::Unexpected { .. })), "{refused:?}");
        assert_eq!(image.code(), before);

        // A later failure rolls back the entire release.
        let image = Image::new();
        let mut set = hooks();
        set.patch("too long", COPY_AT, &COPY, &[0x90; COPY.len() + 1]);
        // SAFETY: as above.
        let refused = unsafe { place(image.0, SIZE, set) };
        assert!(matches!(refused, Err(HookSetError::NotPlaced { what: "too long", .. })), "{refused:?}");
        assert_eq!(image.code(), CODE);
    }

    #[test]
    fn only_an_on_word_asks_for_it() {
        for (value, asked) in [(None, false), (Some(""), false), (Some("0"), false), (Some("off"), false), (Some("maybe"), false)]
            .into_iter()
            .chain(["1", "on", "true", "yes"].map(|on| (Some(on), true)))
        {
            assert_eq!(wanted(value.map(std::ffi::OsStr::new)), asked, "{value:?}");
        }
    }

    #[test]
    fn another_build_is_left_alone() {
        let mut code = CODE;
        // SAFETY: another build's image is not read or written.
        unsafe { install("0000", code.as_mut_ptr() as usize, code.len()) };
        assert_eq!(code, CODE);
    }
}
