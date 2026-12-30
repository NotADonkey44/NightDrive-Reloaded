//! A search of the title that has no end (build 1.0.2.1): the picture stands
//! still, and the title's watchdog ends the run 30 seconds later.
//!
//! The title keeps what a frame draws in a table and looks things up in it by
//! a number. The table is made of groups of 16 places. A search starts at the
//! group the number names and goes on group by group until it meets the
//! number. A group with a place that was never used is the end: had the number
//! been put in, it would stand there. The other searches of this table look
//! for such a place. The one at `+0x50eb750` does not: for a number that is not
//! in the table it goes round for ever.
//!
//! It is asked for such a number when a thing was taken away, or its number
//! given to another, between the frame that drew it and the work left over
//! from that frame: at a teleport, while a part of the world loads, or as a
//! mission ends. The next frame then waits for the thread for ever.
//!
//! The one jump with which the search goes on to the next group goes by
//! [`next_group`]. If the group just looked at has a place that was never used,
//! the search leaves by its own way out, as for a thing it has nothing to do
//! for. Else the groups behind it are looked at in the title's order, each once:
//! one with the number is where the title's search goes on, and one with a place
//! never used is the end. A table whose places were all used once has no such
//! group; there the search ends after one round. So no search looks at a group
//! more than twice, however full the table is and however late the number comes.
//! One that finds its number in its first group does not come here.
//!
//! The fault was found by the PengVIn authors, hederbrian and dot-mike; the
//! place of the repair, where a search that finds its number pays nothing, is
//! that of OreoFR (Mandy) and PengVIn (all GPL-3.0-or-later).

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const SWITCH: &str = "LARP_DRAW_SEARCH_GUARD";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The look at a group: and eax, r10d; lea rbx, [rax+rax*8]; shl rbx, 4;
/// vpcmpeqb xmm1, xmm0, [rdx+rbx]; vpmovmskb r11d, xmm1; test r11d, r11d;
/// je [`MISSED_AT`]
const LOOK_AT: usize = 0x50e_b80f;
const LOOK: [u8; 29] = [
    0x44, 0x21, 0xd0, 0x48, 0x8d, 0x1c, 0xc0, 0x48, 0xc1, 0xe3, 0x04, 0xc5, 0xf9, 0x74, 0x0c, 0x1a, 0xc5, 0x79, 0xd7, 0xd9,
    0x45, 0x85, 0xdb, 0x0f, 0x84, 0xa5, 0x01, 0x00, 0x00,
];
/// Behind it, the places with the right mark: add rbx, rdx; movzx r14d, r11w;
/// tzcnt r11d, r14d; cmp [rbx+r11*8+10h], ecx; jne to the next of them. The
/// number of a place stands 8 bytes behind that of the one before it, from
/// 10h into the group.
const MET: [u8; 23] = [
    0x48, 0x01, 0xd3, 0x45, 0x0f, 0xb7, 0xf3, 0xf3, 0x45, 0x0f, 0xbc, 0xde, 0x42, 0x39, 0x4c, 0xdb, 0x10, 0x0f, 0x85,
    0x83, 0x01, 0x00, 0x00,
];
/// The function's end: add rsp, 28h; pop rbx; pop rbp; pop rdi; pop rsi;
/// pop r12; pop r13; pop r14; pop r15; ret
const LEAVE_AT: usize = 0x50e_b910;
const LEAVE: [u8; 17] =
    [0x48, 0x83, 0xc4, 0x28, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0xc3];
/// The number is not in the group: inc eax; jmp [`LOOK_AT`]
const MISSED_AT: usize = 0x50e_b9d1;
const MISSED: [u8; 7] = [0xff, 0xc0, 0xe9, 0x37, 0xfe, 0xff, 0xff];
/// Where the jump stands in [`MISSED`].
const JUMP: usize = 2;

/// Addresses of the look and of the function's end, written before the
/// title's jump is changed; no title thread is there yet.
static LOOKS: AtomicUsize = AtomicUsize::new(0);
static LEAVES: AtomicUsize = AtomicUsize::new(0);

/// In place of the title's jump. As the title has it there: in `eax` the next
/// group's number (one more than that of the group just looked at), the groups
/// at `rdx` with 144 bytes each, whose first 16 are the marks of the places,
/// and in `ecx` the number searched for. The mark 80h is a place never used;
/// `vpsignb` with itself leaves only that one negative. `r10d` is the number of
/// groups less one, all bits set, and each byte of `xmm0` the mark searched
/// for. The look makes `rbx`, `r11`, `xmm1` and the flags anew, and the end
/// takes `rbx` from the stack.
///
/// From `3:` on the groups behind this one are looked at in the title's order,
/// each once: first for the number, as the title compares it, then for a place
/// never used. The title's look goes on at the group with the number.
#[unsafe(naked)]
extern "system" fn next_group() {
    core::arch::naked_asm!(
        "lea ebx, [rax - 1]",
        "lea rbx, [rbx + rbx*8]",
        "shl rbx, 4",
        "vmovdqu xmm1, xmmword ptr [rdx + rbx]",
        "vpsignb xmm1, xmm1, xmm1",
        "vpmovmskb r11d, xmm1",
        "test r11d, r11d",
        "jnz 2f",
        // The title already missed one group. The mask is exactly how
        // many remain, including zero for a table of one group.
        "test r10d, r10d",
        "jz 2f",
        "push r8",
        "push r9",
        "mov r11d, r10d",
        "3:",
        "and eax, r10d",
        "lea rbx, [rax + rax*8]",
        "shl rbx, 4",
        "add rbx, rdx",
        "vpcmpeqb xmm1, xmm0, xmmword ptr [rbx]",
        "vpmovmskb r8d, xmm1",
        "4:",
        "test r8d, r8d",
        "jz 5f",
        "tzcnt r9d, r8d",
        "cmp [rbx + r9*8 + 0x10], ecx",
        "je 6f",
        "lea r9d, [r8 - 1]",
        "and r8d, r9d",
        "jmp 4b",
        "5:",
        "vmovdqu xmm1, xmmword ptr [rbx]",
        "vpsignb xmm1, xmm1, xmm1",
        "vpmovmskb ebx, xmm1",
        "test ebx, ebx",
        "jnz 7f",
        "inc eax",
        "dec r11d",
        "jnz 3b",
        "7:",
        "pop r9",
        "pop r8",
        "jmp 2f",
        "6:",
        "pop r9",
        "pop r8",
        "jmp [rip + {looks}]",
        // The function's own stack lies on 16 bytes, and nothing a call may
        // change is needed on the way out.
        "2:",
        "sub rsp, 0x20",
        "call {said}",
        "add rsp, 0x20",
        "jmp [rip + {leaves}]",
        looks = sym LOOKS,
        leaves = sym LEAVES,
        said = sym ended,
    )
}

/// A search for `number` was ended.
extern "system" fn ended(number: u32) {
    static ENDED: AtomicU64 = AtomicU64::new(0);
    // Relaxed: only a count.
    let n = ENDED.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::warn!(
            "draw search: the title looked for something its frame no longer draws ({number:#x}), a search without end; {n} ended so far"
        );
    }
}

/// Places the guard in the image mapped at `base`, whose original BLAKE3 is
/// `hash`, unless `LARP_DRAW_SEARCH_GUARD=0`.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
pub unsafe fn install(hash: &str, base: usize) {
    const WITHOUT: &str = "a search for a thing that is gone may stop the picture and end the title";
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("draw search: the title's code stays as it is ({SWITCH}=0); {WITHOUT}");
        return;
    }
    if hash != BUILD {
        tracing::debug!("draw search: another build; {WITHOUT}");
        return;
    }
    // SAFETY: by contract, the build the offsets are for.
    match unsafe { place(base) } {
        Ok(()) => tracing::info!("hook: a search for what a frame no longer draws ends (title+{MISSED_AT:#x})"),
        Err(why) => tracing::warn!("draw search: {why}; {WITHOUT}"),
    }
}

/// # Safety
/// The code at the offsets above from `base` is mapped, stays so, and no
/// thread runs it.
unsafe fn place(base: usize) -> Result<(), String> {
    for (rva, code) in [(LOOK_AT, &LOOK[..]), (LOOK_AT + LOOK.len(), &MET), (LEAVE_AT, &LEAVE), (MISSED_AT, &MISSED)] {
        // SAFETY: by contract.
        if unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } != code {
            return Err(format!("the code at title+{rva:#x} is not the code expected"));
        }
    }
    LOOKS.store(base + LOOK_AT, Ordering::Relaxed);
    LEAVES.store(base + LEAVE_AT, Ordering::Relaxed);
    let jump = MISSED[JUMP..].try_into().expect("five bytes");
    // SAFETY: a direct jump inside one function, compared above and by
    // `jmp_site`; `next_group` goes on where it went or at the function's own
    // end, with the stack as it was and all that either of them reads.
    unsafe { crate::jmp_site(base + MISSED_AT + JUMP, &jump, next_group as *const () as usize) }
        .map_err(|e| format!("title+{MISSED_AT:#x} not guarded: {e}"))
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

    use super::*;

    /// A group of the title's table: 16 marks, then 16 numbers, each with
    /// what goes with it.
    #[repr(C, align(16))]
    #[derive(Clone, Copy)]
    struct Group([u8; 16], [[u32; 2]; 16]);

    const NEVER: u8 = 0x80;
    /// A place that was used and is free again.
    const AGAIN: u8 = 0xfe;

    fn group(marks: [u8; 16], numbers: u32) -> Group {
        Group(marks, std::array::from_fn(|i| [numbers + i as u32, 0]))
    }

    #[test]
    fn the_jumps_are_those_between_the_three_places() {
        let to = |at: usize, code: &[u8]| {
            let by = i32::from_le_bytes(code[code.len() - 4..].try_into().unwrap());
            (at + code.len()).wrapping_add_signed(by as isize)
        };
        assert_eq!(to(LOOK_AT, &LOOK), MISSED_AT);
        assert_eq!(to(MISSED_AT, &MISSED), LOOK_AT);
        assert_eq!(MISSED[JUMP], 0xe9);
        assert_eq!(*LEAVE.last().unwrap(), 0xc3);
    }

    /// The title's own loop on tables of four groups, with the guard placed
    /// as in the title. The number searched for also stands behind a place
    /// never used, where the title never puts one: the loop as it was goes on
    /// and meets it there.
    #[test]
    fn a_search_ends_at_a_place_never_used_and_nowhere_else() {
        // vmovd xmm0, r11d; vpbroadcastb xmm0, xmm0, in front of the look.
        const TAG: [u8; 10] = [0xc4, 0xc1, 0x79, 0x6e, 0xc3, 0xc4, 0xe2, 0x79, 0x78, 0xc0];
        // blsr r14d, r14d; jne to the tzcnt.
        const NEXT_PLACE: [u8; 11] = [0xc4, 0xc2, 0x08, 0xf3, 0xce, 0x0f, 0x85, 0x62, 0xfe, 0xff, 0xff];
        // The function's eight pushes and sub rsp, 28h.
        const ENTRY: [u8; 16] =
            [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28];
        // Found: mov [r8], eax; then the function's end.
        const FOUND: [u8; 3] = [0x41, 0x89, 0x00];
        const START: usize = 0x50e_b7f5;
        const { assert!(START + ENTRY.len() == LOOK_AT - TAG.len()) };
        // A second entry starts at a known miss. A match in that group
        // alone then detects a second trip through it.
        const MISS: usize = START - ENTRY.len() - TAG.len() - 5;
        let mut missed = [0xe9; 5];
        missed[1..].copy_from_slice(&i32::try_from(MISSED_AT - START).unwrap().to_le_bytes());

        // SAFETY: a page of the test's own, never freed, that stands for the
        // page of the title with the search in it.
        let base = unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE) as usize;
            assert_ne!(page, 0);
            std::ptr::write_bytes(page as *mut u8, 0xcc, 0x1000);
            let base = page.wrapping_sub(0x50e_b000);
            let after = LOOK_AT + LOOK.len() + MET.len();
            for (at, code) in [
                (MISS, &ENTRY[..]),
                (MISS + ENTRY.len(), &TAG),
                (START - missed.len(), &missed),
                (START, &ENTRY),
                (LOOK_AT - TAG.len(), &TAG),
                (LOOK_AT, &LOOK),
                (LOOK_AT + LOOK.len(), &MET),
                (after, &FOUND),
                (after + FOUND.len(), &LEAVE),
                (LEAVE_AT, &LEAVE),
                (MISSED_AT - NEXT_PLACE.len(), &NEXT_PLACE),
                (MISSED_AT, &MISSED),
            ] {
                std::ptr::copy_nonoverlapping(code.as_ptr(), base.wrapping_add(at) as *mut u8, code.len());
            }
            base
        };
        // SAFETY: the code above, which nothing runs yet.
        unsafe { place(base) }.unwrap();
        let run = |start: usize, mask: u64, groups: &[Group; 4], first: u64, tag: u8, number: u32| {
            let mut found = u32::MAX;
            // SAFETY: the function above: it keeps what a function must keep,
            // reads the groups and writes `found`.
            unsafe {
                std::arch::asm!(
                    "call {start}",
                    start = in(reg) base.wrapping_add(start),
                    inout("rax") first => _,
                    inout("rcx") u64::from(number) => _,
                    inout("rdx") groups.as_ptr() => _,
                    inout("r8") &raw mut found => _,
                    out("r9") _,
                    inout("r10") mask => _,
                    inout("r11") u64::from(tag) => _,
                    out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _,
                );
            }
            (found != u32::MAX).then_some(found)
        };

        let search = |groups: &[Group; 4], first, tag, number| run(START, 3, groups, first, tag, number);

        const FULL: [u8; 16] = [0x11; 16];
        let mut given_back = FULL;
        given_back[7] = AGAIN;
        let mut open = FULL;
        open[15] = NEVER;
        // The numbers of each group are its own hundred.
        let groups = [group(FULL, 100), group(given_back, 200), group(open, 300), group(FULL, 400)];
        // In the first group; past a full one; past one with a place given back.
        assert_eq!(search(&groups, 0, 0x11, 103), Some(0));
        assert_eq!(search(&groups, 0, 0x11, 205), Some(1));
        assert_eq!(search(&groups, 1, 0x11, 304), Some(2));
        // Round the end of the table.
        assert_eq!(search(&groups, 3, 0x11, 109), Some(0));
        // Behind a place never used: with marks that match and with none.
        assert_eq!(search(&groups, 0, 0x11, 401), None);
        assert_eq!(search(&groups, 2, 0x11, 401), None);
        let mut other = groups;
        other[3].0 = [0x22; 16];
        assert_eq!(search(&other, 0, 0x22, 401), None);
        assert_eq!(search(&other, 3, 0x22, 401), Some(3));

        // No place never used in the whole table: every number that is there is
        // found from every group, and the search for any other one ends.
        let full = [group(FULL, 100), group(given_back, 200), group([AGAIN; 16], 300), group([0x22; 16], 400)];
        for first in 0..4 {
            assert_eq!(search(&full, first, 0x11, 115), Some(0));
            assert_eq!(search(&full, first, 0x11, 200), Some(1));
            assert_eq!(search(&full, first, 0x22, 409), Some(3));
            assert_eq!(search(&full, first, 0x11, 999), None);
            assert_eq!(search(&full, first, 0x33, 999), None);
            // Its number is left in a place that was given back, and one with
            // another mark.
            assert_eq!(search(&full, first, 0x11, 207), None);
            assert_eq!(search(&full, first, 0x11, 409), None);
        }

        // The number in the last group of the round, behind marks that match in
        // every group before it: the title's look goes on right there.
        let late = [group(FULL, 100), group(FULL, 200), group(FULL, 300), group(FULL, 400)];
        assert_eq!(run(MISS, 3, &late, 0, 0x11, 415), Some(3));
        assert_eq!(run(MISS, 3, &late, 0, 0x11, 115), None);
        assert_eq!(run(MISS, 0, &late, 0, 0x11, 115), None);
        for first in 0..4u64 {
            let last = (first as u32 + 3) % 4;
            assert_eq!(search(&late, first, 0x11, 100 * (last + 1) + 15), Some(last));
        }
    }

    #[test]
    fn other_code_and_another_build_are_left_alone() {
        // SAFETY: another build's image is not read or written.
        unsafe { install("0000", 0) };
        let page = vec![0u8; 0x1000];
        let base = (page.as_ptr() as usize).wrapping_sub(0x50e_b000);
        // SAFETY: only read, and refused at the first look.
        assert!(unsafe { place(base) }.unwrap_err().contains("0x50eb80f"));
    }
}
