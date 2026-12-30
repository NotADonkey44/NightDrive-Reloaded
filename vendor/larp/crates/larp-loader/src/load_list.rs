//! A list of the title's load queues that has run empty and is worked on all
//! the same (build 1.0.2.1), which ends the run in a move of memory called
//! from `+0x53feb76`, with `+0x53feb7b` on the stack.
//!
//! The function at `+0x53fea70` is given a list: a count at `+4` and, from
//! `+8`, the addresses of that many queues. It runs up to thirty jobs from the
//! queues in turn. A queue that has run empty is taken out of the list: the
//! addresses behind it move one place down and the count goes down by one. A
//! byte that all such lists share counts their queues together, and the loop
//! goes on while that byte is not 0.
//!
//! When the list's own last queue is taken out while another list still has
//! one, the loop goes on with a count of 0. The place it looks at still holds
//! the address of the queue just taken out, which is empty, so it is taken out
//! once more: the shared byte goes down a second time, and the move is asked
//! for `0 - 1` places, which is all of memory. Players met this after a
//! teleport, when many queues run empty at once.
//!
//! The function's first test is for a list with a count of 0, and such a list
//! goes straight to the function's end. The repair gives the place behind the
//! move the same test. Ten bytes of the title's code are written anew, in the
//! same ten bytes: the count goes down in memory, and the jump back into the
//! loop is taken only while the count is not 0. With a count of 0 the code
//! runs on into the function's end, which stands right behind it. For every
//! other count the registers, the flags and the memory are left as the title's
//! own ten bytes leave them.
//!
//! The place and that the function must end there were found by TrustNo1
//! (Darner, GPL-3.0-or-later).

const SWITCH: &str = "LARP_LOAD_LIST_GUARD";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// Behind the move's call.
const AT: usize = 0x53f_eb7b;
/// mov eax, [rsi+4]; dec eax; mov [rsi+4], eax; jmp +0x53feb34
const OLD: [u8; 10] = [0x8b, 0x46, 0x04, 0xff, 0xc8, 0x89, 0x46, 0x04, 0xeb, 0xaf];
/// dec dword [rsi+4]; mov eax, [rsi+4]; jnz +0x53feb34; a nop of two bytes
const NEW: [u8; 10] = [0xff, 0x4e, 0x04, 0x8b, 0x46, 0x04, 0x75, 0xb1, 0x66, 0x90];

/// What the repair leans on, compared before it is written.
const AROUND: &[(usize, &[u8])] = &[
    // The function's first test: cmp dword [rcx+4], 0; je +0x53feb85
    (0x53f_ea7e, &[0x83, 0x79, 0x04, 0x00, 0x0f, 0x84, 0xfd, 0x00, 0x00, 0x00]),
    // Where the loop is entered again: mov eax, eax; mov cl, [the shared byte]
    (0x53f_eb34, &[0x89, 0xc0, 0x8a, 0x0d, 0xfc, 0xbd, 0x23, 0x02]),
    // The move's call, which the repair stands behind.
    (0x53f_eb76, &[0xe8, 0xf5, 0x19, 0xb4, 0x00]),
    // The function's end: add rsp, 30h; pop rbx; pop rbp; pop rdi; pop rsi; pop r12; pop r14; pop r15; ret
    (0x53f_eb85, &[0x48, 0x83, 0xc4, 0x30, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5e, 0x41, 0x5f, 0xc3]),
];

/// Writes the repair into the image mapped at `base`, whose original BLAKE3 is
/// `hash`, unless `LARP_LOAD_LIST_GUARD=0`.
///
/// # Safety
/// The image is mapped at `base`, and no title thread runs yet.
pub unsafe fn install(hash: &str, base: usize) {
    const WITHOUT: &str = "a list of load queues that runs empty while another list has work may end the title";
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("load lists: the title's code stays as it is ({SWITCH}=0); {WITHOUT}");
        return;
    }
    if hash != BUILD {
        tracing::debug!("load lists: another build; {WITHOUT}");
        return;
    }
    for (rva, code) in AROUND {
        // SAFETY: by contract, code of the image named by its hash.
        if unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } != *code {
            tracing::warn!("load lists: the code at title+{rva:#x} is not the code expected; {WITHOUT}");
            return;
        }
    }
    // SAFETY: whole instructions of the image, which `patch` compares with
    // `OLD` before it writes; `NEW` is the same work with the function's own
    // test for an empty list in it, and no thread of the title runs yet.
    match unsafe { crate::patch(base + AT, &OLD, &NEW) } {
        Ok(()) => tracing::info!("hook: a list of load queues that has run empty ends its work (title+{AT:#x})"),
        Err(e) => tracing::warn!("load lists: title+{AT:#x} not repaired: {e}; {WITHOUT}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn around(rva: usize) -> &'static [u8] {
        AROUND.iter().find(|(at, _)| *at == rva).expect("in AROUND").1
    }

    /// Both jumps go where the loop is entered again, the new code is as long
    /// as the old, and what stands behind it is the end the function's first
    /// test goes to.
    #[test]
    fn the_repair_jumps_where_the_title_did_and_runs_on_into_the_functions_end() {
        let end = AT + OLD.len();
        assert_eq!(OLD[8], 0xeb, "jmp rel8");
        assert_eq!(end.wrapping_add_signed(OLD[9] as i8 as isize), 0x53f_eb34);
        assert_eq!(NEW[6], 0x75, "jnz rel8");
        assert_eq!((AT + 8).wrapping_add_signed(NEW[7] as i8 as isize), 0x53f_eb34);
        assert_eq!(NEW[8..], [0x66, 0x90]);

        let first_test = around(0x53f_ea7e);
        let to = i32::from_le_bytes(first_test[6..].try_into().unwrap());
        assert_eq!((0x53f_ea7e + first_test.len()).wrapping_add_signed(to as isize), end);
        assert_eq!(*around(end).last().unwrap(), 0xc3, "the end returns");
        // The repair starts where the move's call returns to.
        assert_eq!(0x53f_eb76 + around(0x53f_eb76).len(), AT);
    }

    /// Both codes run by the processor on lists of three queues and of one.
    /// In place of the loop stands code that returns `eax` as it finds it, and
    /// in place of the function's end code that returns 0x99.
    #[test]
    fn the_last_queue_taken_out_ends_the_work_and_any_other_goes_on_as_before() {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        const CODE_AT: usize = 0x80;
        // push rsi; mov rsi, rcx; jmp CODE_AT
        const ENTRY: [u8; 6] = [0x56, 0x48, 0x89, 0xce, 0xeb, (CODE_AT - 6) as u8];
        // pop rsi; ret
        const LOOP: [u8; 2] = [0x5e, 0xc3];
        // mov eax, 99h; pop rsi; ret
        const END: [u8; 7] = [0xb8, 0x99, 0x00, 0x00, 0x00, 0x5e, 0xc3];
        // The jumps' distance, as in the title.
        let loop_at = CODE_AT + OLD.len() - (0x53f_eb85 - 0x53f_eb34);

        // SAFETY: a page of ours, released below.
        let page = unsafe { VirtualAlloc(std::ptr::null(), 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE) };
        assert!(!page.is_null());
        let page = page as usize;
        let run = |code: &[u8; 10], count: u32| -> (u64, u32) {
            let mut list = [7u32, count];
            // SAFETY: inside the page, which nothing else runs in; the code is
            // a function of one pointer that keeps `rsi`, and reads and writes
            // the second of the two words it is given.
            unsafe {
                for (at, bytes) in [(0, &ENTRY[..]), (loop_at, &LOOP[..]), (CODE_AT, &code[..]), (CODE_AT + 10, &END[..])] {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), (page + at) as *mut u8, bytes.len());
                }
                FlushInstructionCache(GetCurrentProcess(), page as *const _, 0x1000);
                let placed: extern "system" fn(*mut [u32; 2]) -> u64 = std::mem::transmute(page);
                let result = placed(&mut list);
                assert_eq!(list[0], 7);
                (result, list[1])
            }
        };
        // What is returned, and the count left in the list.
        assert_eq!(run(&OLD, 3), (2, 2));
        assert_eq!(run(&NEW, 3), (2, 2));
        assert_eq!(run(&OLD, 2), (1, 1));
        assert_eq!(run(&NEW, 2), (1, 1));
        // The title's code goes on in the loop with a list of no queues.
        assert_eq!(run(&OLD, 1), (0, 0));
        assert_eq!(run(&NEW, 1), (0x99, 0));
        // SAFETY: the page reserved above; its code no longer runs.
        unsafe { VirtualFree(page as *mut _, 0, MEM_RELEASE) };
    }

    #[test]
    fn another_build_is_left_alone() {
        let mut code = OLD;
        // SAFETY: another build's image is not read or written.
        unsafe { install("0000", code.as_mut_ptr() as usize) };
        assert_eq!(code, OLD);
    }
}
