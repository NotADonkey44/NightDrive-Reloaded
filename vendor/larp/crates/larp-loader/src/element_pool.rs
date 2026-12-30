//! A full pool of the title answers "none" and does not end the game (build
//! 1.0.2.1).
//!
//! The function at title+0xC32580 looks up what it is asked for, takes a free
//! element from a pool, fills it in and returns it. When the pool has no free
//! element left it runs into a breakpoint of the title's. The same function
//! answers "none" when it does not know what it is asked for, and all its
//! callers take that answer: they leave out the one thing.
//!
//! The jump for "no free element" now goes to where "none" is answered. It is
//! the first thing after the look into the pool, before anything is taken.
//!
//! After the same repair in QFV (`fixes/element_pool.rs`, GPL-3.0-or-later).

const SWITCH: &str = "LARP_ELEMENT_POOL_GUARD";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The look into the pool: mov rax, [rcx+20h] (the first free element); cmp
/// eax, 1FFFEh (there is none); je to the breakpoint at title+0xC32642.
const LOOK_AT: usize = 0xc3_25da;
const LOOK: [u8; 11] = [0x48, 0x8b, 0x41, 0x20, 0x3d, 0xfe, 0xff, 0x01, 0x00, 0x74, 0x5d];
/// The same with the jump to [`NONE_AT`].
const REPAIRED: [u8; 11] = [0x48, 0x8b, 0x41, 0x20, 0x3d, 0xfe, 0xff, 0x01, 0x00, 0x74, 0x56];
/// Where the function answers "none": xor edi, edi; jmp to [`END_AT`]; then
/// the breakpoint.
const NONE_AT: usize = 0xc3_263b;
const NONE: [u8; 8] = [0x31, 0xff, 0xe9, 0xa6, 0x00, 0x00, 0x00, 0xcc];
/// The function's end: mov rax, rdi; add rsp, 28h; pop rbx; pop rbp; pop rdi;
/// pop rsi; pop r14; pop r15; ret.
const END_AT: usize = 0xc3_26e8;
const END: [u8; 16] =
    [0x48, 0x89, 0xf8, 0x48, 0x83, 0xc4, 0x28, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5e, 0x41, 0x5f, 0xc3];

/// Places the repair in the image at `base`, whose original BLAKE3 is `hash`,
/// unless `LARP_ELEMENT_POOL_GUARD=0`.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
pub unsafe fn install(hash: &str, base: usize) {
    const WITHOUT: &str = "the game ends when this pool of its own is full";
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("element pool: the title's code stays as it is ({SWITCH}=0); {WITHOUT}");
        return;
    }
    if hash != BUILD {
        tracing::debug!("element pool: another build; {WITHOUT}");
        return;
    }
    // SAFETY: by contract, the build the offsets are for.
    match unsafe { place(base) } {
        Ok(()) => tracing::info!("hook: a full element pool of the title answers \"none\""),
        Err(why) => tracing::warn!("element pool: {why}; {WITHOUT}"),
    }
}

/// # Safety
/// The function's code at its offset from `base` is mapped, stays so, and no
/// thread runs it.
unsafe fn place(base: usize) -> Result<(), String> {
    let code: [(usize, &[u8]); 2] = [(NONE_AT, &NONE), (END_AT, &END)];
    for (at, bytes) in code {
        // SAFETY: by contract.
        if unsafe { std::slice::from_raw_parts((base + at) as *const u8, bytes.len()) } != bytes {
            return Err(format!("the code at title+{at:#x} is not the code expected"));
        }
    }
    // SAFETY: whole instructions of the same length, compared before the
    // write; the jump goes to code of the same function, compared above.
    unsafe { crate::patch(base + LOOK_AT, &LOOK, &REPAIRED) }.map_err(|e| format!("title+{LOOK_AT:#x} not changed: {e}"))
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

    use super::*;

    const TRAP_AT: usize = 0xc3_2642;
    const ELEMENT: usize = 0x1234;
    const TRAPPED: usize = 0xdead;

    /// `mov edi, answer; jmp END_AT`, for code at `at`.
    fn answer(at: usize, answer: usize) -> Vec<u8> {
        let mut code = vec![0xbf];
        code.extend((answer as u32).to_le_bytes());
        code.push(0xe9);
        code.extend(((END_AT - at - 10) as i32).to_le_bytes());
        code
    }

    /// The function's code at the look, at "none" and at its end, in memory of
    /// the test's own, never freed. An element taken answers [`ELEMENT`].
    fn image() -> usize {
        // SAFETY: the test's own memory, which nothing runs yet.
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), LOOK_AT + 0x2000, MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!base.is_null());
            assert!(!VirtualAlloc(base.byte_add(LOOK_AT & !0xfff), 0x1000, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
            let taken = LOOK_AT + LOOK.len();
            let element = answer(taken, ELEMENT);
            let pieces: [(usize, &[u8]); 4] =
                [(LOOK_AT, &LOOK), (taken, &element), (NONE_AT, &NONE), (END_AT, &END)];
            for (at, code) in pieces {
                std::ptr::copy_nonoverlapping(code.as_ptr(), base.byte_add(at).cast(), code.len());
            }
            base as usize
        }
    }

    /// What the function answers with `free` for the pool's first free element.
    fn ask(base: usize, free: u64) -> usize {
        // push r15; push r14; push rsi; push rdi; push rbp; push rbx; sub rsp,
        // 28h, as the function starts, and on to the look.
        const ENTER: [u8; 12] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28];
        let pool = [0, 0, 0, 0, free];
        // SAFETY: in front of the look; then the trap's place, which answers
        // here instead of ending the test. Nothing runs either yet.
        unsafe {
            std::ptr::copy_nonoverlapping(ENTER.as_ptr(), (base + LOOK_AT - ENTER.len()) as *mut u8, ENTER.len());
            let trap = answer(TRAP_AT, TRAPPED);
            std::ptr::copy_nonoverlapping(trap.as_ptr(), (base + TRAP_AT) as *mut u8, trap.len());
        }
        // SAFETY: the function written above; it reads `pool` only.
        let ask: extern "system" fn(*const u64) -> usize =
            unsafe { std::mem::transmute(base + LOOK_AT - ENTER.len()) };
        ask(pool.as_ptr())
    }

    #[test]
    fn the_jump_goes_to_none_and_not_to_the_trap() {
        let to = |code: &[u8; 11]| LOOK_AT + LOOK.len() + usize::from(code[10]);
        assert_eq!((to(&LOOK), to(&REPAIRED)), (TRAP_AT, NONE_AT));
        assert_eq!(LOOK[..10], REPAIRED[..10]);
        assert_eq!(NONE_AT + 7 + usize::from(NONE[3]), END_AT);
        assert_eq!(NONE_AT + NONE.len() - 1, TRAP_AT);
    }

    #[test]
    fn a_full_pool_answers_none_and_one_with_room_an_element() {
        const FULL: u64 = 0x1_fffe;
        // The title's own.
        let base = image();
        assert_eq!((ask(base, FULL), ask(base, 0)), (TRAPPED, ELEMENT));
        let base = image();
        // SAFETY: the code above, which nothing runs yet.
        unsafe { place(base) }.unwrap();
        // The upper half counts how often the pool was used.
        for uses in [0, 7 << 32] {
            assert_eq!((ask(base, uses | FULL), ask(base, uses), ask(base, uses | 5)), (0, ELEMENT, ELEMENT));
        }
    }

    #[test]
    fn other_code_and_another_build_are_left_alone() {
        // SAFETY: another build's image is not read or written.
        unsafe { install("0000", 0) };
        for at in [LOOK_AT, NONE_AT, END_AT] {
            let base = image();
            // SAFETY: a byte of the test's own code, which nothing runs.
            unsafe { *((base + at) as *mut u8) ^= 1 };
            // SAFETY: the test's own code.
            let why = unsafe { place(base) }.unwrap_err();
            assert!(why.contains(&format!("{at:#x}")), "{why}");
            // SAFETY: as above.
            assert_eq!(unsafe { *((base + LOOK_AT + 10) as *const u8) }, LOOK[10], "nothing was written");
        }
    }
}
