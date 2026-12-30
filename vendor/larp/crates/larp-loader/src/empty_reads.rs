//! Reads through a null address that end the title (build 1.0.2.1), answered
//! where the title goes on from them soundly.
//!
//! Five kinds, all only at the addresses listed here, only for a read, and
//! only below [`NOTHING_IS_MAPPED_BELOW`], where no address is ever valid:
//!
//! - **A script's own read** ([`SCRIPT_READS`]). The title's script
//!   interpreter takes a value through an address its script holds, and puts
//!   it on the script's stack. A script that starts while a save or a mission
//!   loads can hold the address of something that is not there yet, or no
//!   longer. The read gives 0, as if the memory were there and empty. The
//!   engine's own state is not touched by any of them: the value goes to the
//!   script and nowhere else. For an element of a list the title reads the
//!   list's length first and has a way for "no such element", which a length
//!   of 0 takes.
//! - **A search with nothing to look at** ([`NOTHING_FOUND`]). Three functions
//!   go through the results of a query, or the model of an object, and read
//!   them without a look at whether there are any. Each has an end for
//!   "nothing found", and that end is taken.
//! - **A streaming request emptied while in work** ([`EMPTIED_REQUEST`]). The
//!   title's streaming goes through its requests and reads one's data a second
//!   time, behind calls that can empty the request. The read has a branch of
//!   its own for a request to pass over, to the next one, and that is taken.
//! - **An object that is gone** ([`GONE`]). A thread of the title takes an
//!   object away while another still goes through a list with it, and the code
//!   there does not look whether it is there. What the title does after its
//!   last work on an object is where it goes on.
//! - **A value of an object that is gone** ([`STAND_INS`]). There the title
//!   needs a number before it goes on with others. It reads the same field of
//!   an object that is all zeros, or a box with no room in it, which its next
//!   test leaves out.
//!
//! What is left to end the run as before: writes, a script's copy of a whole
//! block, and every read whose value the engine itself goes on with, but for
//! the few named here. There a 0 would only move the crash, or hide damage. A
//! script's call of a method of an object that is not there is
//! `crate::script_calls`' to answer.
//!
//! Nothing of the title's code changes: `crash::handler` asks [`answer`] about
//! an access violation. A script that asks the same in a loop without end
//! holds the frame, and the title's own watchdog ends that as it ends any.
//!
//! The addresses of the script reads and of the searches were first worked out
//! by the Coroq contributors (GPL-3.0-or-later). That a streaming request can
//! be emptied in work was found by TrustNo1 (Darner, GPL-3.0-or-later), who
//! writes other code over the read; here the read stays and its own branch
//! answers it. Most of the objects that are
//! gone, with why they are, were worked out by the PengVIn authors, and some by
//! OreoFR (Mandy), edwardteach247 (ButterCream) and the authors of
//! larp-more-better, all GPL-3.0-or-later. The effects of a sound mix come
//! from Suspect, by way of KittenSX, and the late helper from WingVIn (both
//! GPL-3.0-or-later too). The answers here are our own.

use std::sync::OnceLock;

use iced_x86::{Decoder, DecoderOptions, Mnemonic};
use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};

use crate::crash::{CMP_FLAGS, gpr, read_usize_if_readable};
use crate::frame_batch_take::Doublings;

const SWITCH: &str = "LARP_EMPTY_READS";
/// The BLAKE3 of the only build the addresses below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// Windows maps nothing in the first 64 KiB of a process.
const NOTHING_IS_MAPPED_BELOW: usize = 0x1_0000;

/// The interpreter's reads through an address of its script: the instruction,
/// and where it stands. Each is followed by the store of what was read to the
/// script's stack, the two compares by the branch to "no such element".
const SCRIPT_READS: &[(&[u8], &[usize])] = &[
    // mov edx, dword ptr [rdx]
    (&[0x8b, 0x12], &[0x3de_5030]),
    // movzx edx, byte ptr [rdx]
    (&[0x0f, 0xb6, 0x12], &[0x3de_45d8]),
    // movzx edx, word ptr [rdx]
    (&[0x0f, 0xb7, 0x12], &[0x3de_4ae7]),
    // movsx edx, byte ptr [rdx]
    (&[0x0f, 0xbe, 0x12], &[0x3de_4412]),
    // movsx edx, word ptr [rdx]
    (&[0x0f, 0xbf, 0x12], &[0x3de_475c]),
    // mov rdx, qword ptr [rdx]
    (&[0x48, 0x8b, 0x12], &[0x3de_5553]),
    // cmp ecx, dword ptr [rdx + 8]
    (&[0x3b, 0x4a, 0x08], &[0x3de_52cb]),
    // cmp edx, dword ptr [rax + 8]
    (&[0x3b, 0x50, 0x08], &[0x3de_27ee, 0x3de_29d2, 0x3de_2c30, 0x3de_2f54, 0x3de_39f1, 0x3de_9530]),
    // mov edx, dword ptr [rdx + 8]
    (&[0x8b, 0x52, 0x08], &[0x3de_915c, 0x3de_916c]),
    // mov eax, dword ptr [rax + rdx]
    (&[0x8b, 0x04, 0x10], &[0x3de_683b]),
    // mov ecx, dword ptr [rcx + rdx]
    (&[0x8b, 0x0c, 0x11], &[0x3de_3655, 0x3de_4797]),
    // movzx ecx, byte ptr [rcx + rdx]
    (&[0x0f, 0xb6, 0x0c, 0x11], &[0x3de_2b48, 0x3de_39b5]),
    // movzx ecx, word ptr [rcx + rdx]
    (&[0x0f, 0xb7, 0x0c, 0x11], &[0x3de_312e, 0x3de_6dc8]),
    // movsx ecx, byte ptr [rcx + rdx]
    (&[0x0f, 0xbe, 0x0c, 0x11], &[0x3de_2963, 0x3de_61cd]),
    // movsx ecx, word ptr [rcx + rdx]
    (&[0x0f, 0xbf, 0x0c, 0x11], &[0x3de_2dd7, 0x3de_508d]),
    // mov rax, qword ptr [rax + rdx]
    (&[0x48, 0x8b, 0x04, 0x10], &[0x3de_6899]),
    // mov rcx, qword ptr [rcx + rdx]
    (&[0x48, 0x8b, 0x0c, 0x11], &[0x3de_460a, 0x3de_5401]),
    // mov eax, dword ptr [rax + rdx + 8]
    (&[0x8b, 0x44, 0x10, 0x08], &[0x3de_62ca]),
    // mov ecx, dword ptr [rcx + rdx + 8]
    (&[0x8b, 0x4c, 0x11, 0x08], &[0x3de_298c, 0x3de_6d94]),
    // mov ecx, dword ptr [rcx + rdx + 0x18]
    (&[0x8b, 0x4c, 0x11, 0x18], &[0x3de_53eb]),
    // movzx ecx, byte ptr [rcx + rdx + 8]
    (&[0x0f, 0xb6, 0x4c, 0x11, 0x08], &[0x3de_527d, 0x3de_8e27]),
    // movzx ecx, byte ptr [rcx + rdx + 0x18]
    (&[0x0f, 0xb6, 0x4c, 0x11, 0x18], &[0x3de_49a5]),
    // movzx ecx, word ptr [rcx + rdx + 8]
    (&[0x0f, 0xb7, 0x4c, 0x11, 0x08], &[0x3de_792b, 0x3de_9724]),
    // movzx ecx, word ptr [rcx + rdx + 0x18]
    (&[0x0f, 0xb7, 0x4c, 0x11, 0x18], &[0x3de_4f10]),
    // movsx ecx, byte ptr [rcx + rdx + 8]
    (&[0x0f, 0xbe, 0x4c, 0x11, 0x08], &[0x3de_64b2, 0x3de_8a50]),
    // movsx ecx, byte ptr [rcx + rdx + 0x18]
    (&[0x0f, 0xbe, 0x4c, 0x11, 0x18], &[0x3de_498e]),
    // movsx ecx, word ptr [rcx + rdx + 8]
    (&[0x0f, 0xbf, 0x4c, 0x11, 0x08], &[0x3de_45c6, 0x3de_922e]),
    // movsx ecx, word ptr [rcx + rdx + 0x18]
    (&[0x0f, 0xbf, 0x4c, 0x11, 0x18], &[0x3de_4ad5]),
    // mov rax, qword ptr [rax + rdx + 8]
    (&[0x48, 0x8b, 0x44, 0x10, 0x08], &[0x3de_531d]),
    // mov rcx, qword ptr [rcx + rdx + 8]
    (&[0x48, 0x8b, 0x4c, 0x11, 0x08], &[0x3de_2b7b, 0x3de_5770]),
    // mov rcx, qword ptr [rcx + rdx + 0x18]
    (&[0x48, 0x8b, 0x4c, 0x11, 0x18], &[0x3de_591f]),
];

/// A function's read of something that is not there, and its end for that.
struct Search {
    at: usize,
    code: &'static [u8],
    /// The field it reads, so the address of the read when there is nothing.
    field: usize,
    /// Its own end for "nothing found", in the same frame, which gives back 0
    /// or takes the 0 that `rax` gets here.
    end: usize,
    end_code: &'static [u8],
    /// Where the return address lies above `rsp` at the read, and the callers
    /// (behind their call) that take "nothing found". `None`: all callers do.
    callers: Option<(usize, &'static [usize])>,
}

/// The second read of a streaming request's data, `cmp byte [rax+28h], 0`.
const EMPTIED_REQUEST: usize = 0x1ec_8c3d;

const NOTHING_FOUND: [Search; 6] = [
    // Whether an object fits a query, asked for each hit of an explosion or a
    // shot: the object's model is not in, so its parts cannot be gone through.
    // The end answers "does not fit"; its four callers go on with the next hit.
    // mov rcx, [r14+8] | xor ebp, ebp; mov eax, ebp; add rsp, 78h
    Search {
        at: 0x4aa_d563,
        code: &[0x49, 0x8b, 0x4e, 0x08],
        field: 8,
        end: 0x4aa_d5e9,
        end_code: &[0x31, 0xed, 0x89, 0xe8, 0x48, 0x83, 0xc4, 0x78],
        callers: None,
    },
    // The same question for a part of an object, whose archetype is gone. Both
    // of its callers go on with the next.
    // mov rax, [rax+650h] | xor edi, edi; mov eax, edi; add rsp, 28h
    Search {
        at: 0x4be_bb60,
        code: &[0x48, 0x8b, 0x80, 0x50, 0x06, 0x00, 0x00],
        field: 0x650,
        end: 0x4be_bbb1,
        end_code: &[0x31, 0xff, 0x89, 0xf8, 0x48, 0x83, 0xc4, 0x28],
        callers: None,
    },
    // The best of the ground hits under a point, where their array was given
    // back. The end answers "the first", which only the two callers below read
    // next, each at one of the two reads that follow here.
    // vmulps xmm0, xmm0, [rax+rdi+10h], entered with rdi = 20h | xor ebp, ebp
    Search {
        at: 0x33a_db05,
        code: &[0xc5, 0xf8, 0x59, 0x44, 0x38, 0x10],
        field: 0x30,
        end: 0x33a_dee9,
        end_code: &[0x31, 0xed, 0xc5, 0xf8, 0x28, 0xb4, 0x24, 0x90, 0x00, 0x00, 0x00],
        callers: Some((0x178, &[0x33a_e34d, 0x33a_e997])),
    },
    // The ground under a point from those hits: "no ground", the outputs left
    // as they are when the count of hits is 0.
    // vmovss xmm0, [rcx+rax+8] | add rsp, 70h; pop rbx; pop rdi
    Search {
        at: 0x33a_e9a0,
        code: &[0xc5, 0xfa, 0x10, 0x44, 0x01, 0x08],
        field: 8,
        end: 0x33a_e9d9,
        end_code: &[0x48, 0x83, 0xc4, 0x70, 0x5b, 0x5f],
        callers: None,
    },
    // The same in the function around it, which then empties the query.
    // vmovss xmm0, [rcx+rax+8] | mov edi, eax; jmp +7fh
    Search {
        at: 0x33a_e356,
        code: &[0xc5, 0xfa, 0x10, 0x44, 0x01, 0x08],
        field: 8,
        end: 0x33a_e309,
        end_code: &[0x89, 0xc7, 0xeb, 0x7f],
        callers: None,
    },
    // No search: the title's streaming, at one of its requests. It took the
    // request's data (`mov rax, [rdi+10h]`) and found it there, made calls,
    // and takes it again here: null, when the request was emptied meanwhile.
    // The `js` that follows the read is its branch for a request to pass
    // over, and leads to the count of the next request, which is the end
    // taken. `rax` is loaded anew there; the loop's two constants (`r12`,
    // `rbp`) are set on every way to the read. At the top of its loop the
    // title itself tests a request's data for null.
    // cmp byte [rax+28h], 0; js +10ch | mov eax, [requests]; inc r13d; cmp r13d, eax
    Search {
        at: EMPTIED_REQUEST,
        code: &[0x80, 0x78, 0x28, 0x00, 0x0f, 0x88, 0x0c, 0x01, 0x00, 0x00],
        field: 0x28,
        end: 0x1ec_8d53,
        end_code: &[0x8b, 0x05, 0x67, 0xa0, 0x74, 0x05, 0x41, 0xff, 0xc5, 0x41, 0x39, 0xc5],
        callers: None,
    },
];

/// A read of an object that is gone, and what the title does when it is
/// through with one.
struct Gone {
    at: usize,
    code: &'static [u8],
    /// The addresses that are read there of nothing.
    reads: &'static [usize],
    end: usize,
    /// The code there.
    end_code: &'static [u8],
    /// Where it goes on instead with `eax` not 0.
    or_else: Option<(usize, &'static [u8])>,
}

/// Behind the work on a pair of bodies: nop; add rsp, 0B0h; pop rbx.
const PAIR_DONE: (usize, &[u8]) = (0x51c_3539, &[0x90, 0x48, 0x81, 0xc4, 0xb0, 0x00, 0x00, 0x00, 0x5b]);
/// A pair that did not meet gives its place back: call; then [`PAIR_DONE`].
const PAIR_ENDS: (usize, &[u8]) = (0x51c_3534, &[0xe8, 0x17, 0x01, 0x00, 0x00]);
/// The next thing that was fixed to an object that broke in two:
/// mov rbp, [rsp+88h]; inc edi; jmp.
const NEXT_FIXED: (usize, &[u8]) = (0x131_ab2a, &[0x48, 0x8b, 0xac, 0x24, 0x88, 0x00, 0x00, 0x00, 0xff, 0xc7, 0xe9]);

/// The next of a mix's effects: inc rdi; cmp rdi, 24h; jne. Two loops have it.
const NEXT_EFFECT: &[u8] = &[0x48, 0xff, 0xc7, 0x48, 0x83, 0xff, 0x24, 0x75, 0xea];
/// The end of the function that hands commands to a mix's effects, where one
/// for an empty place goes: nop; add rsp, 90h.
const COMMAND_DONE: (usize, &[u8]) = (0x4ee_e5ce, &[0x90, 0x48, 0x81, 0xc4, 0x90, 0x00, 0x00, 0x00]);

/// A question to an effect that is gone, through its table of functions, whose
/// address is 0 now: `mov rax, [rax+field]` or `call [rax+field]`.
const fn effect(
    at: usize,
    code: &'static [u8],
    reads: &'static [usize],
    end: usize,
    end_code: &'static [u8],
) -> Gone {
    Gone { at, code, reads, end, end_code, or_else: None }
}

const GONE: [Gone; 18] = [
    // An object made of others hands its state on to each, and later asks each
    // what it is. One of them is gone: the call through its table of functions
    // finds none. The loops go on with their next.
    // call [rax+28h] | mov eax, [rsi+16Ch] (how many); cmp rdi, rax; jb
    Gone {
        at: 0xda_b0f1,
        code: &[0xff, 0x50, 0x28],
        reads: &[0x28],
        end: 0xda_b11f,
        end_code: &[0x8b, 0x86, 0x6c, 0x01, 0x00, 0x00, 0x48, 0x39, 0xc7, 0x72, 0x96],
        or_else: None,
    },
    // call [rax+90h] | add r15, 8; cmp rbx, r15; jne
    Gone {
        at: 0xda_b162,
        code: &[0xff, 0x90, 0x90, 0x00, 0x00, 0x00],
        reads: &[0x90],
        end: 0xda_b196,
        end_code: &[0x49, 0x83, 0xc7, 0x08, 0x4c, 0x39, 0xfb, 0x75, 0xb4],
        or_else: None,
    },
    // Two fast bodies that may have met, one of them taken away since the pair
    // was noted. Without a meeting (eax is 0) the pair ends as it always does.
    // cmp byte ptr [rdx+156h], 3 | cmp byte ptr [r8+156h], 3
    Gone {
        at: 0x51c_3516,
        code: &[0x80, 0xba, 0x56, 0x01, 0x00, 0x00, 0x03],
        reads: &[0x156],
        end: PAIR_ENDS.0,
        end_code: PAIR_ENDS.1,
        or_else: Some(PAIR_DONE),
    },
    Gone {
        at: 0x51c_351f,
        code: &[0x41, 0x80, 0xb8, 0x56, 0x01, 0x00, 0x00, 0x03],
        reads: &[0x156],
        end: PAIR_ENDS.0,
        end_code: PAIR_ENDS.1,
        or_else: Some(PAIR_DONE),
    },
    // What was fixed to an object that broke in two goes over to its other
    // half, and one of the halves is gone.
    // mov rax, [rcx], both
    Gone {
        at: 0x131_a8c5,
        code: &[0x48, 0x8b, 0x01],
        reads: &[0],
        end: NEXT_FIXED.0,
        end_code: NEXT_FIXED.1,
        or_else: None,
    },
    Gone {
        at: 0x131_a90e,
        code: &[0x48, 0x8b, 0x01],
        reads: &[0],
        end: NEXT_FIXED.0,
        end_code: NEXT_FIXED.1,
        or_else: None,
    },
    // The scripts' collector marks an object whose first word is empty, or has
    // only the mark (2) for which its other branch leaves the function here.
    // mov rbx, [rax+8] | add rsp, 28h; pop rbx; pop rdi; pop rsi; pop r12;
    // pop r14; pop r15; vzeroupper; ret
    Gone {
        at: 0x6e_03db,
        code: &[0x48, 0x8b, 0x58, 0x08],
        reads: &[0x8, 0xa],
        end: 0x6e_039a,
        end_code: &[
            0x48, 0x83, 0xc4, 0x28, 0x5b, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5e, 0x41, 0x5f, 0xc5, 0xf8, 0x77, 0xc3,
        ],
        or_else: None,
    },
    // A mix of sounds has 36 places for effects. An effect is taken down
    // before its place is emptied (title+0x7AD20), and in between it can be
    // without a table of functions. Each of these goes on as for an empty place.
    // Whether every effect is done: it has nothing left to do.
    // mov rax, [rax+40h]
    effect(0x4e5_984b, &[0x48, 0x8b, 0x40, 0x40], &[0x40], 0x4e5_983d, NEXT_EFFECT),
    // All are done, and each is told: call [rax+18h]
    effect(0x4e5_978c, &[0xff, 0x50, 0x18], &[0x18], 0x4e5_977b, NEXT_EFFECT),
    // A step of the mix. The first is in a function of its own that has put
    // nothing on the stack yet: any `ret` is its end, here that of its caller.
    // The second is what its caller asks the same effect next: mov rax,
    // [rax+50h] | ret; then mov rax, [rax+48h] | inc r14; cmp r14, 24h; je
    effect(
        0x4e5_9bca,
        &[0x48, 0x8b, 0x40, 0x50],
        &[0x50],
        0x4e5_9b3f,
        &[0xc3, 0x8b, 0x96, 0xf8, 0x07, 0x00, 0x00],
    ),
    effect(
        0x4e5_9ae4,
        &[0x48, 0x8b, 0x40, 0x48],
        &[0x48],
        0x4e5_9aa0,
        &[0x49, 0xff, 0xc6, 0x49, 0x83, 0xfe, 0x24, 0x74, 0x61],
    ),
    // An effect is taken out: its place is emptied and gets the number for no
    // effect, as after the title's own taking down. Its memory is not given
    // back here: who took it down has done so, or does.
    // call [rax+20h] | mov qword ptr [rsi+rdi*8+508h], 0
    effect(
        0x7_acf6,
        &[0xff, 0x50, 0x20],
        &[0x20],
        0x7_ad3d,
        &[0x48, 0xc7, 0x84, 0xfe, 0x08, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    ),
    // Commands to an effect: a number, a whole number, many of both, data.
    // mov rax, [rax+28h], [rax+30h] or [rax+38h]
    effect(0x4ee_e4ec, &[0x48, 0x8b, 0x40, 0x28], &[0x28], COMMAND_DONE.0, COMMAND_DONE.1),
    effect(0x4ee_e543, &[0x48, 0x8b, 0x40, 0x30], &[0x30], COMMAND_DONE.0, COMMAND_DONE.1),
    effect(0x4ee_e65a, &[0x48, 0x8b, 0x40, 0x28], &[0x28], COMMAND_DONE.0, COMMAND_DONE.1),
    effect(0x4ee_e682, &[0x48, 0x8b, 0x40, 0x30], &[0x30], COMMAND_DONE.0, COMMAND_DONE.1),
    effect(0x4ee_e6ed, &[0x48, 0x8b, 0x40, 0x38], &[0x38], COMMAND_DONE.0, COMMAND_DONE.1),
    // A thread shares its work on moving bodies with helpers, works on it too,
    // and waits for them only then. Its own work can end the sharing and take
    // away what is shared (title+0x1C888FD) before a helper has begun. The
    // helper leaves by the title's own way for one that comes when the work is
    // over. Until here it has set two marks and three counters of its own
    // thread, and that way takes back these five.
    // Behind that way's first instruction stands `mov rcx, gs:[58h]`, which
    // the loader has made a call by now (`tls.rs`), so it is not compared.
    // mov eax, [rdi+170h] | mov eax, [the thread's number]
    Gone {
        at: 0x4ba_e4fb,
        code: &[0x8b, 0x87, 0x70, 0x01, 0x00, 0x00],
        reads: &[0x170],
        end: 0x4ba_e5ff,
        end_code: &[0x8b, 0x05, 0x27, 0xa5, 0x25, 0x02],
        or_else: None,
    },
];

/// Memory the title reads in place of an object that is gone, on a boundary
/// for any of its reads.
#[repr(C, align(64))]
struct StandIn<const N: usize>([f32; N]);

/// An object that is all zeros, as long as the farthest field read.
static ZEROS: StandIn<{ 0xe80 / 4 }> = StandIn([0.0; 0xe80 / 4]);
/// A box whose least corner is past its most: nothing is in it.
static NO_ROOM: StandIn<16> =
    StandIn([1.0, 1.0, 1.0, 0.0, -1.0, -1.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);

/// A read through `rax` of an object that is gone; it is done again with `rax`
/// at `instead`.
struct Value {
    at: usize,
    code: &'static [u8],
    /// What `rax` holds of nothing.
    holds: usize,
    field: usize,
    instead: fn() -> usize,
}

const fn zero_at(at: usize, code: &'static [u8], field: usize) -> Value {
    Value { at, code, holds: 0, field, instead: || &raw const ZEROS as usize }
}

const STAND_INS: [Value; 9] = [
    // How high a character's shape stands, as its legs are set on the ground
    // (six functions). The shape is taken away while a character is put
    // together anew. None of them reads `rax` again: behind the read each
    // comes, on every way, to a load of another value into `rax`
    // (+0xd6327, +0xcaaea, +0x2026f91), to a call, whose answer it is then
    // (+0x340a48e, +0xd1828, +0x2027016), or to its end (+0x20216dc,
    // +0xd63d6, +0x20270a8), where `rax` holds the shape's address otherwise.
    // vaddss xmm0, xmm1, [rax+28h]
    zero_at(0x202_1665, &[0xc5, 0xf2, 0x58, 0x40, 0x28], 0x28),
    zero_at(0xd_6458, &[0xc5, 0xf2, 0x58, 0x40, 0x28], 0x28),
    // vmovss xmm11, [rax+28h]
    zero_at(0x340_a489, &[0xc5, 0x7a, 0x10, 0x58, 0x28], 0x28),
    // vmovss xmm10, [rax+28h]
    zero_at(0xd_1823, &[0xc5, 0x7a, 0x10, 0x50, 0x28], 0x28),
    // vbroadcastss xmm1, [rax+28h]
    zero_at(0xc_aa81, &[0xc4, 0xe2, 0x79, 0x18, 0x48, 0x28], 0x28),
    // vaddss xmm0, xmm0, [rax+28h]
    zero_at(0x202_6fde, &[0xc5, 0xfa, 0x58, 0x40, 0x28], 0x28),
    // Two flags of a part an object does not have: not set. The answer is made
    // of the flag right after, and then the function ends.
    // test byte ptr [rax+20h], 1 (sete al; add rsp, 28h; ret)
    zero_at(0x69_af23, &[0xf6, 0x40, 0x20, 0x01], 0x20),
    // mov al, [rax+0E5Dh] (and al, 40h; shr al, 6; add rsp, 28h; ret)
    zero_at(0x44f_41a4, &[0x8a, 0x80, 0x5d, 0x0e, 0x00, 0x00], 0xe5d),
    // The box of a loaded room, 70h into it, at a place without a room. The
    // walk's next test passes over a box with nothing in it. That box's other
    // corner is all that is read through `rax` after this, and `rax` is written
    // next.
    // vmovaps xmm1, [rax] (vmovaps xmm2, [rax+10h]; vcmpleps xmm0, xmm1, xmm2;
    // vmovmskps eax, xmm0; not al; test al, 7; jne to the next place)
    Value {
        at: 0x50e_732e,
        code: &[0xc5, 0xf8, 0x28, 0x08],
        holds: 0x70,
        field: 0,
        instead: || &raw const NO_ROOM as usize,
    },
];

/// What the thread goes on with behind a script's read.
#[derive(Clone, Copy)]
enum Gives {
    /// 0 in this register.
    Zero(u8),
    /// The flags of comparing this register's low half with 0.
    ComparedWithZero(u8),
}

struct ScriptRead {
    at: usize,
    len: usize,
    gives: Gives,
}

/// Reads that are answered together or not at all: an answer at one of them
/// leads the title to the next, or they are about the same object, which the
/// title would only end at a moment later. Every other read stands for itself.
const TOGETHER: &[&[usize]] = &[
    // The ground under a point: the best hit, and its two callers' next read.
    &[0x33a_db05, 0x33a_e9a0, 0x33a_e356],
    // An object made of others.
    &[0xda_b0f1, 0xda_b162],
    // Two bodies that may have met.
    &[0x51c_3516, 0x51c_351f],
    // An object that broke in two.
    &[0x131_a8c5, 0x131_a90e],
    // An effect of a mix.
    &[
        0x4e5_984b, 0x4e5_978c, 0x4e5_9bca, 0x4e5_9ae4, 0x7_acf6, 0x4ee_e4ec, 0x4ee_e543, 0x4ee_e65a, 0x4ee_e682,
        0x4ee_e6ed,
    ],
];

/// The mapped image, its script reads by their place, and the reads that are
/// not answered, in order.
struct Image {
    base: usize,
    script: Vec<ScriptRead>,
    left_out: Vec<usize>,
}

/// None: another build, other code everywhere, or switched off.
static IMAGE: OnceLock<Image> = OnceLock::new();
static ANSWERED: Doublings = Doublings::new();

/// Answers the reads from now on in the image of `size` bytes mapped at
/// `base`, whose original BLAKE3 is `hash`, unless `LARP_EMPTY_READS=0`.
/// Safe Mode excludes the streaming request. Call before the title runs.
pub fn install(hash: &str, base: usize, size: usize, safe_mode: bool) {
    const WITHOUT: &str = "a script's read through a null address ends the title";
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("empty reads: {WITHOUT} ({SWITCH}=0)");
        return;
    }
    if hash != BUILD {
        tracing::debug!("empty reads: another build; {WITHOUT}");
        return;
    }
    let (image, other) = Image::with(base, |rva, code| {
        rva.checked_add(code.len()).is_some_and(|end| end <= size)
            // SAFETY: inside the mapped image; only read.
            && unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } == code
    });
    if !other.is_empty() {
        tracing::warn!("empty reads: {}", missing(&image, &other));
    }
    if let Some(image) = image.for_start(safe_mode) {
        let _ = IMAGE.set(image);
        crate::frame_batch_take::start_reporter();
    }
}

/// How many reads are listed.
fn reads() -> usize {
    NOTHING_FOUND.len() + GONE.len() + STAND_INS.len() + SCRIPT_READS.iter().map(|(_, at)| at.len()).sum::<usize>()
}

/// What the log says of an image with other code at the places `other`.
fn missing(image: &Image, other: &[usize]) -> String {
    let named = |places: &[usize]| {
        // An image with other code everywhere would fill the log.
        let first: Vec<_> = places.iter().take(12).map(|at| format!("title+{at:#x}")).collect();
        let more = if places.len() > first.len() { ", ..." } else { "" };
        format!("{}{more}", first.join(", "))
    };
    format!(
        "the code at {} is not the code expected; {} of {} reads through a null address still end the title: {}",
        named(other),
        image.left_out.len(),
        reads(),
        named(&image.left_out)
    )
}

/// Whether the exception was one of the reads. `context` then goes on as the
/// module's text says.
///
/// `record` and `context` are those of an exception being dispatched on this
/// thread.
pub(crate) fn answer(record: &EXCEPTION_RECORD, context: &mut CONTEXT) -> bool {
    let Some(image) = IMAGE.get() else { return false };
    answer_in(image, &ANSWERED, record, context)
}

fn answer_in(image: &Image, answered: &Doublings, record: &EXCEPTION_RECORD, context: &mut CONTEXT) -> bool {
    let Some(rva) = image.answer(record, context) else { return false };
    answered.record(rva as u64);
    true
}

#[cfg(not(test))]
pub(crate) fn report_pending() {
    ANSWERED.report(say);
}

/// A line for a crash report, if anything was answered before it: what ends
/// the run may come from there.
pub(crate) fn note() -> Option<String> {
    note_of(ANSWERED.total())
}

fn note_of(times: u64) -> Option<String> {
    (times != 0).then(|| {
        format!("  before this, {times} read(s) through a null address were answered ({SWITCH}, \"empty reads:\" in play.log)")
    })
}

fn say(sample: u64, times: u64) {
    let rva = sample as usize;
    let what = if rva == EMPTIED_REQUEST {
        "a streaming request of the title was emptied while it was in work and is passed over"
    } else if NOTHING_FOUND.iter().any(|s| s.at == rva) {
        "a search of the title had nothing to look at and goes on as if it found nothing"
    } else if GONE.iter().any(|g| g.at == rva) || STAND_INS.iter().any(|v| v.at == rva) {
        "an object of the title was gone while it was still in use, and is left out"
    } else {
        "a script read through a null address and goes on with 0"
    };
    tracing::warn!(
        "empty reads: {what}, where the title would end at title+{rva:#x} ({times} so far, said at each doubling). If something in the mission does not go on, load the last save"
    );
}

impl Image {
    /// Leave the new streaming path out of Safe Mode without disabling the
    /// existing script and object recoveries or reporting a code mismatch.
    fn for_start(mut self, safe_mode: bool) -> Option<Self> {
        if safe_mode && let Err(i) = self.left_out.binary_search(&EMPTIED_REQUEST) {
            self.left_out.insert(i, EMPTIED_REQUEST);
        }
        (self.left_out.len() < reads()).then_some(self)
    }

    /// The image at `base`, without the reads whose code is not the code
    /// expected, as `holds` says of a place and the bytes there, and without
    /// those that go [`TOGETHER`] with one of them; and the places with other
    /// code.
    fn with(base: usize, holds: impl Fn(usize, &[u8]) -> bool) -> (Self, Vec<usize>) {
        let (mut left_out, mut other) = (Vec::new(), Vec::new());
        // The read at `at`, by all the code it goes by.
        let mut compare = |at: usize, places: &[(usize, &[u8])]| {
            let differ = places.iter().filter(|(rva, code)| !holds(*rva, code)).map(|(rva, _)| *rva);
            let before = other.len();
            other.extend(differ);
            if other.len() != before {
                left_out.push(at);
            }
        };
        for search in &NOTHING_FOUND {
            compare(search.at, &[(search.at, search.code), (search.end, search.end_code)]);
        }
        for gone in &GONE {
            let ends = [Some((gone.at, gone.code)), Some((gone.end, gone.end_code)), gone.or_else];
            compare(gone.at, &ends.into_iter().flatten().collect::<Vec<_>>());
        }
        for value in &STAND_INS {
            compare(value.at, &[(value.at, value.code)]);
        }
        for (code, places) in SCRIPT_READS {
            for &at in *places {
                compare(at, &[(at, *code)]);
            }
        }
        for group in TOGETHER {
            if group.iter().any(|at| left_out.contains(at)) {
                left_out.extend(*group);
            }
        }
        for places in [&mut left_out, &mut other] {
            places.sort_unstable();
            places.dedup();
        }
        let mut script = Vec::new();
        for (code, places) in SCRIPT_READS {
            let i = Decoder::new(64, code, DecoderOptions::NONE).decode();
            let register = i.op0_register().full_register().number() as u8;
            let gives = match i.mnemonic() {
                Mnemonic::Cmp => Gives::ComparedWithZero(register),
                _ => Gives::Zero(register),
            };
            script.extend(places.iter().map(|&at| ScriptRead { at, len: code.len(), gives }));
        }
        script.sort_unstable_by_key(|r| r.at);
        (Self { base, script, left_out }, other)
    }

    /// The place of the read that was answered.
    fn answer(&self, record: &EXCEPTION_RECORD, context: &mut CONTEXT) -> Option<usize> {
        let [kind, address] = [record.ExceptionInformation[0], record.ExceptionInformation[1]];
        let at_nothing = record.ExceptionCode == EXCEPTION_ACCESS_VIOLATION
            && record.NumberParameters >= 2
            && kind == 0
            && address < NOTHING_IS_MAPPED_BELOW
            && record.ExceptionAddress as u64 == context.Rip;
        if !at_nothing {
            return None;
        }
        let rva = (context.Rip as usize).checked_sub(self.base)?;
        if self.left_out.binary_search(&rva).is_ok() {
            return None;
        }
        if let Ok(i) = self.script.binary_search_by_key(&rva, |r| r.at) {
            let read = &self.script[i];
            match read.gives {
                Gives::Zero(n) => *gpr(context, n) = 0,
                Gives::ComparedWithZero(n) => {
                    let flags = flags_of_comparing_with_zero(*gpr(context, n) as u32);
                    context.EFlags = context.EFlags & !CMP_FLAGS | flags;
                }
            }
            context.Rip += read.len as u64;
            return Some(rva);
        }
        if let Some(gone) = GONE.iter().find(|g| g.at == rva && g.reads.contains(&address)) {
            let end = match gone.or_else {
                Some((end, _)) if context.Rax as u32 != 0 => end,
                _ => gone.end,
            };
            context.Rip = (self.base + end) as u64;
            return Some(rva);
        }
        if let Some(value) = STAND_INS.iter().find(|v| v.at == rva) {
            if context.Rax as usize != value.holds || address != value.holds + value.field {
                return None;
            }
            context.Rax = (value.instead)() as u64;
            return Some(rva);
        }
        let search = NOTHING_FOUND.iter().find(|s| s.at == rva && s.field == address)?;
        if let Some((above, callers)) = search.callers {
            let returns_to = read_usize_if_readable((context.Rsp as usize).checked_add(above)?)?;
            if !callers.contains(&returns_to.checked_sub(self.base)?) {
                return None;
            }
        }
        context.Rax = 0;
        context.Rip = (self.base + search.end) as u64;
        Some(rva)
    }
}

/// `cmp <a>, 0`: no carry, no overflow, no borrow into the upper half of a
/// byte; zero, sign and the parity of the low byte are `a`'s own.
fn flags_of_comparing_with_zero(a: u32) -> u32 {
    u32::from((a as u8).count_ones().is_multiple_of(2)) << 2 | u32::from(a == 0) << 6 | (a >> 31) << 7
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BASE: usize = 0x1_4000_0000;

    fn image() -> Image {
        let (image, other) = Image::with(BASE, |_, _| true);
        assert!(image.left_out.is_empty() && other.is_empty());
        image
    }

    fn read_of(address: usize, at: usize) -> EXCEPTION_RECORD {
        // SAFETY: integers, a pointer and an array of integers.
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_ACCESS_VIOLATION;
        record.ExceptionAddress = (BASE + at) as *mut _;
        record.NumberParameters = 2;
        record.ExceptionInformation[1] = address;
        record
    }

    /// All general registers `!0`, at `at`, over `stack`.
    fn context(at: usize, stack: &[usize]) -> CONTEXT {
        // SAFETY: integers and arrays of integers.
        let mut context: CONTEXT = unsafe { std::mem::zeroed() };
        for n in 0..16 {
            *gpr(&mut context, n) = !0;
        }
        context.Rsp = stack.as_ptr() as u64;
        context.Rip = (BASE + at) as u64;
        context
    }

    /// The three places of players' crash reports, by hand: what the register
    /// holds and where the next instruction is.
    #[test]
    fn a_scripts_read_of_nothing_gives_zero() {
        type Register = fn(&CONTEXT) -> u64;
        let seen: [(usize, usize, usize, Register); 3] = [
            (0x3de_5030, 0x2c, 0x3de_5032, |c| c.Rdx),
            (0x3de_527d, 0x8, 0x3de_5282, |c| c.Rcx),
            (0x3de_915c, 0x8, 0x3de_915f, |c| c.Rdx),
        ];
        for (at, address, next, register) in seen {
            let mut c = context(at, &[]);
            assert_eq!(image().answer(&read_of(address, at), &mut c), Some(at), "{at:#x}");
            assert_eq!((c.Rip, register(&c)), ((BASE + next) as u64, 0), "{at:#x}");
            assert_eq!(c.Rbx, !0, "{at:#x}: another register");
        }
    }

    #[test]
    fn only_reads_below_64_kib_at_the_listed_places_count() {
        type Change = fn(&mut EXCEPTION_RECORD, &mut CONTEXT);
        let changes: [(&str, bool, Change); 8] = [
            ("the read itself", true, |_, _| {}),
            ("the last address nothing is mapped at", true, |r, _| r.ExceptionInformation[1] = 0xffff),
            ("a stale address", false, |r, _| r.ExceptionInformation[1] = 0x1_0000),
            ("a write", false, |r, _| r.ExceptionInformation[0] = 1),
            ("another exception", false, |r, _| r.ExceptionCode += 1),
            ("no details", false, |r, _| r.NumberParameters = 0),
            ("reported elsewhere", false, |r, _| r.ExceptionAddress = (BASE + 0x3de_5032) as *mut _),
            // The interpreter's read for a call of a method: not listed here
            // (`crate::script_calls` answers some of those).
            ("the read of a call", false, |r, c| {
                r.ExceptionAddress = (BASE + 0x3de_5cea) as *mut _;
                c.Rip = (BASE + 0x3de_5cea) as u64;
            }),
        ];
        for (what, expected, change) in changes {
            let (mut record, mut c) = (read_of(0x2c, 0x3de_5030), context(0x3de_5030, &[]));
            change(&mut record, &mut c);
            let before = c.Rip;
            assert_eq!(image().answer(&record, &mut c).is_some(), expected, "{what}");
            assert_eq!(c.Rip == before, !expected, "{what}: where it goes on");
        }
    }

    #[test]
    fn a_search_with_nothing_to_look_at_ends_as_if_it_found_nothing() {
        // The place, the field and the end, read from the title's code.
        let ends = [
            (0x4aa_d563, 0x8, 0x4aa_d5e9),
            (0x4be_bb60, 0x650, 0x4be_bbb1),
            (0x33a_db05, 0x30, 0x33a_dee9),
            (0x33a_e9a0, 0x8, 0x33a_e9d9),
            (0x33a_e356, 0x8, 0x33a_e309),
        ];
        let mut stack = [0x5555; 64];
        stack[0x178 / 8] = BASE + 0x33a_e34d;
        for (at, field, end) in ends {
            let mut c = context(at, &stack);
            assert_eq!(image().answer(&read_of(field, at), &mut c), Some(at), "{at:#x}");
            assert_eq!((c.Rip, c.Rax, c.Rbx), ((BASE + end) as u64, 0, !0), "{at:#x}");
            // The address is that of another field: something was there.
            let mut c = context(at, &stack);
            assert_eq!(image().answer(&read_of(field + 8, at), &mut c), None, "{at:#x}: another field");
        }
        // The best of no hits, for a caller that reads on elsewhere.
        for returns_to in [BASE + 0x1bd_59a9, 0x33a_e34d, 0] {
            stack[0x178 / 8] = returns_to;
            let mut c = context(0x33a_db05, &stack);
            assert_eq!(image().answer(&read_of(0x30, 0x33a_db05), &mut c), None, "{returns_to:#x}");
        }
    }

    /// Every listed read, with the places of the code it goes by.
    fn listed() -> Vec<(usize, Vec<usize>)> {
        let mut listed: Vec<_> = NOTHING_FOUND.iter().map(|s| (s.at, vec![s.at, s.end])).collect();
        listed.extend(GONE.iter().map(|g| {
            (g.at, [Some(g.at), Some(g.end), g.or_else.map(|e| e.0)].into_iter().flatten().collect())
        }));
        listed.extend(STAND_INS.iter().map(|v| (v.at, vec![v.at])));
        listed.extend(SCRIPT_READS.iter().flat_map(|(_, at)| at.iter().map(|&at| (at, vec![at]))));
        listed
    }

    #[test]
    fn safe_mode_excludes_only_the_emptied_request() {
        for safe in [false, true] {
            let start = image().for_start(safe).expect("existing reads stay enabled");
            let mut c = context(EMPTIED_REQUEST, &[]);
            c.Rax = 0;
            let answer = start.answer(&read_of(0x28, EMPTIED_REQUEST), &mut c);
            assert_eq!(answer, (!safe).then_some(EMPTIED_REQUEST));
            assert_eq!(start.left_out.len(), usize::from(safe));
            let at = 0x3de_5030;
            assert_eq!(start.answer(&read_of(0x2c, at), &mut context(at, &[])), Some(at));
        }
        let (missing, _) = Image::with(BASE, |at, _| at != EMPTIED_REQUEST);
        let start = missing.for_start(true).expect("other reads remain");
        assert_eq!(start.left_out, [EMPTIED_REQUEST]);
        let (only, _) = Image::with(BASE, |at, _| matches!(at, EMPTIED_REQUEST | 0x1ec_8d53));
        assert_eq!(only.left_out.len(), reads() - 1);
        assert!(only.for_start(true).is_none());
    }

    #[test]
    fn empty_reads_leave_tracing_to_the_reporter_and_keep_the_crash_count() {
        let image = image();
        let answered = Doublings::new();
        let record = read_of(0x28, EMPTIED_REQUEST);
        // Three answers between reports give lines for the first and second.
        crate::frame_batch_take::tests::check_deferred(2, || {
            for _ in 0..3 {
                let mut c = context(EMPTIED_REQUEST, &[]);
                assert!(answer_in(&image, &answered, &record, &mut c));
                assert_eq!(c.Rip, (BASE + 0x1ec_8d53) as u64);
            }
        }, || answered.report(say));
        assert_eq!(answered.total(), 3);
    }

    #[test]
    fn an_emptied_streaming_request_is_passed_over() {
        let request = NOTHING_FOUND.iter().find(|s| s.at == EMPTIED_REQUEST).expect("listed");
        // The end is where the read's own branch goes: js rel32, behind the
        // four bytes of the compare.
        assert_eq!(request.code[4..6], [0x0f, 0x88]);
        let branch = i32::from_le_bytes(request.code[6..].try_into().unwrap());
        assert_eq!((0x1ec_8c3d + request.code.len()).wrapping_add_signed(branch as isize), 0x1ec_8d53);
        assert_eq!(request.end, 0x1ec_8d53);
        // And loads rax anew, which is all the answer changes: mov eax, [rip+d].
        assert_eq!(request.end_code[..2], [0x8b, 0x05]);

        type Change = fn(&mut EXCEPTION_RECORD, &mut CONTEXT);
        let changes: [(&str, bool, Change); 5] = [
            ("the read of an emptied request", true, |_, _| {}),
            ("a request with data at a stale address", false, |r, _| r.ExceptionInformation[1] = 0x1_0028),
            ("another field of nothing", false, |r, _| r.ExceptionInformation[1] = 0x29),
            ("a write", false, |r, _| r.ExceptionInformation[0] = 1),
            ("the read in front of it", false, |r, c| {
                r.ExceptionAddress = (BASE + 0x1ec_8c2f) as *mut _;
                c.Rip = (BASE + 0x1ec_8c2f) as u64;
            }),
        ];
        for (what, expected, change) in changes {
            let (mut record, mut c) = (read_of(0x28, EMPTIED_REQUEST), context(EMPTIED_REQUEST, &[]));
            c.Rax = 0;
            change(&mut record, &mut c);
            let before = c.Rip;
            assert_eq!(image().answer(&record, &mut c), expected.then_some(EMPTIED_REQUEST), "{what}");
            let next = if expected { (BASE + 0x1ec_8d53) as u64 } else { before };
            // The request, its number and the loop's constants stay.
            assert_eq!((c.Rip, c.Rdi, c.R13, c.R12, c.Rbp), (next, !0, !0, !0, !0), "{what}");
        }
    }

    /// Other code at a place takes away the reads that go by it and those that
    /// belong to them, and no other.
    #[test]
    fn other_code_at_a_place_leaves_out_only_what_goes_by_it() {
        let listed = listed();
        assert_eq!(listed.len(), reads());
        assert_eq!(reads(), 49 + 6 + 18 + 9);
        let places: Vec<usize> = listed.iter().flat_map(|(_, by)| by.iter().copied()).collect();
        assert_eq!(places.len(), 49 + 12 + 38 + 9);
        for place in places {
            let (image, other) = Image::with(BASE, |rva, _| rva != place);
            assert_eq!(other, [place]);
            let by = |at: &usize| listed.iter().any(|(read, by)| read == at && by.contains(&place));
            for (at, _) in &listed {
                let group = TOGETHER.iter().find(|group| group.contains(at));
                let expected = by(at) || group.is_some_and(|group| group.iter().any(by));
                assert_eq!(image.left_out.contains(at), expected, "{at:#x} with other code at {place:#x}");
            }
        }
        // Each of those that go together is a listed read, and in one group.
        let mut together: Vec<usize> = TOGETHER.concat();
        assert!(together.iter().all(|at| listed.iter().any(|(read, _)| read == at)));
        together.sort_unstable();
        assert!(together.is_sorted_by(|a, b| a < b));
    }

    /// The way out of a late helper has other code: the helper ends the title,
    /// and a script's read, a search and an effect of a mix are answered.
    #[test]
    fn a_read_that_is_left_out_takes_no_other_with_it() {
        let (image, other) = Image::with(BASE, |rva, _| rva != 0x4ba_e5ff);
        let asked = |at: usize, address: usize| {
            let mut c = context(at, &[]);
            let answered = image.answer(&read_of(address, at), &mut c).is_some();
            assert_eq!(c.Rip != (BASE + at) as u64, answered, "{at:#x}");
            answered
        };
        assert!(!asked(0x4ba_e4fb, 0x170));
        assert!(asked(0x3de_5030, 0x2c) && asked(0x4aa_d563, 8) && asked(0x4e5_984b, 0x40));
        assert_eq!(
            missing(&image, &other),
            "the code at title+0x4bae5ff is not the code expected; 1 of 82 reads through a null address still end the \
             title: title+0x4bae4fb"
        );
        // Other code everywhere: none is left, and the line stays short.
        let (image, other) = Image::with(BASE, |_, _| false);
        assert_eq!(image.left_out.len(), reads());
        let line = missing(&image, &other);
        assert!(line.contains("82 of 82 reads") && line.len() < 600, "{line}");
    }

    /// A place without its code would be taken whatever is there.
    #[test]
    fn every_place_has_code_to_compare() {
        let places = SCRIPT_READS
            .iter()
            .map(|(code, at)| (at[0], *code))
            .chain(NOTHING_FOUND.iter().flat_map(|s| [(s.at, s.code), (s.end, s.end_code)]))
            .chain(GONE.iter().flat_map(|g| [(g.at, g.code), (g.end, g.end_code)]))
            .chain(GONE.iter().filter_map(|g| g.or_else))
            .chain(STAND_INS.iter().map(|v| (v.at, v.code)));
        for (at, code) in places {
            assert!(!code.is_empty(), "{at:#x}");
            // Whole instructions, the first of them at least.
            let i = Decoder::new(64, code, DecoderOptions::NONE).decode();
            assert!(!i.is_invalid() && i.len() <= code.len(), "{at:#x}");
        }
    }

    #[test]
    fn an_object_that_is_gone_is_left_out() {
        // The place, the address, `eax` and where the title goes on.
        let ends = [
            (0xda_b0f1, 0x28, 0, 0xda_b11f),
            (0xda_b162, 0x90, 0, 0xda_b196),
            // No meeting: the pair gives its place back. A meeting: done.
            (0x51c_3516, 0x156, 0, 0x51c_3534),
            (0x51c_3516, 0x156, 1, 0x51c_3539),
            (0x51c_351f, 0x156, 0, 0x51c_3534),
            (0x51c_351f, 0x156, 1, 0x51c_3539),
            (0x131_a8c5, 0, 5, 0x131_ab2a),
            (0x131_a90e, 0, 5, 0x131_ab2a),
            (0x6e_03db, 0x8, 0, 0x6e_039a),
            (0x6e_03db, 0xa, 2, 0x6e_039a),
            // An effect of a mix: done, told, asked twice in a step, taken out.
            (0x4e5_984b, 0x40, 0, 0x4e5_983d),
            (0x4e5_978c, 0x18, 0, 0x4e5_977b),
            (0x4e5_9bca, 0x50, 0, 0x4e5_9b3f),
            (0x4e5_9ae4, 0x48, 0, 0x4e5_9aa0),
            (0x7_acf6, 0x20, 0, 0x7_ad3d),
            // The commands to one: all to the same end.
            (0x4ee_e4ec, 0x28, 0, 0x4ee_e5ce),
            (0x4ee_e543, 0x30, 0, 0x4ee_e5ce),
            (0x4ee_e65a, 0x28, 0, 0x4ee_e5ce),
            (0x4ee_e682, 0x30, 0, 0x4ee_e5ce),
            (0x4ee_e6ed, 0x38, 0, 0x4ee_e5ce),
            // A helper that begins after the work was taken away.
            (0x4ba_e4fb, 0x170, 5, 0x4ba_e5ff),
        ];
        for (at, address, eax, end) in ends {
            let mut c = context(at, &[]);
            c.Rax = eax;
            assert_eq!(image().answer(&read_of(address, at), &mut c), Some(at), "{at:#x}");
            assert_eq!((c.Rip, c.Rax, c.Rbx), ((BASE + end) as u64, eax, !0), "{at:#x}");
            // Another field: something else is wrong.
            let mut c = context(at, &[]);
            assert_eq!(image().answer(&read_of(address + 0x10, at), &mut c), None, "{at:#x}: another field");
            assert_eq!(c.Rip, (BASE + at) as u64);
        }
        // Every place in the table is one of those above.
        assert!(GONE.iter().all(|g| ends.iter().any(|e| e.0 == g.at)));
    }

    /// The address of a read of nothing is the field in the instruction, but
    /// for the collector's, whose object can hold a mark.
    #[test]
    fn each_gone_objects_read_is_the_one_its_instruction_makes() {
        for gone in &GONE {
            let i = Decoder::new(64, gone.code, DecoderOptions::NONE).decode();
            assert_eq!(i.memory_displacement64() as usize, gone.reads[0], "{:#x}", gone.at);
            assert_eq!(i.len(), gone.code.len(), "{:#x}", gone.at);
        }
    }

    /// The reads run by the processor, first of nothing and then, after the
    /// answer, of what stands in: each instruction as the title has it.
    #[test]
    fn a_value_of_an_object_that_is_gone_is_read_from_a_stand_in() {
        for value in &STAND_INS {
            let i = Decoder::new(64, value.code, DecoderOptions::NONE).decode();
            assert_eq!(i.len(), value.code.len(), "{:#x}", value.at);
            assert_eq!(i.memory_base().number(), 0, "{:#x}: rax", value.at);
            assert_eq!(i.memory_displacement64() as usize, value.field, "{:#x}", value.at);
            let mut c = context(value.at, &[]);
            c.Rax = value.holds as u64;
            let address = value.holds + value.field;
            assert_eq!(image().answer(&read_of(address, value.at), &mut c), Some(value.at));
            // The same read again, of memory that is there.
            assert_eq!(c.Rip, (BASE + value.at) as u64);
            let field = c.Rax as usize + value.field;
            assert_eq!(field % 16, address % 16, "{:#x}: the boundary", value.at);
            // SAFETY: inside the stand-ins, which are longer than any field.
            let found = unsafe { std::slice::from_raw_parts((field & !3) as *const f32, 8) };
            if value.holds == 0 {
                assert_eq!(found, [0.0; 8], "{:#x}", value.at);
            } else {
                assert!((0..3).all(|n| found[n] > found[n + 4]), "the walk would go into the box");
            }
            // `rax` holds something else: not what this is for.
            let mut c = context(value.at, &[]);
            c.Rax = value.holds as u64 + 8;
            assert_eq!(image().answer(&read_of(address, value.at), &mut c), None, "{:#x}", value.at);
        }
    }

    #[test]
    fn a_crash_report_says_what_was_answered_before() {
        assert_eq!(note_of(0), None);
        assert!(note_of(3).is_some_and(|n| n.contains(" 3 read(s)")));
    }

    /// Every one of the interpreter's reads run by the processor at its place:
    /// once over memory that is there and holds zeros, once through a null
    /// address. Both must leave the same behind, but for the address itself.
    #[test]
    fn a_read_of_nothing_is_a_read_of_zeros() {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            AddVectoredExceptionHandler, EXCEPTION_POINTERS, FlushInstructionCache, RemoveVectoredExceptionHandler,
        };
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_NOACCESS, VirtualAlloc, VirtualFree,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        static PLACED: OnceLock<Image> = OnceLock::new();
        static ANSWERS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
            // SAFETY: the system's record and context for this exception.
            let done = unsafe {
                PLACED.get().and_then(|i| i.answer(&*(*info).ExceptionRecord, &mut *(*info).ContextRecord))
            };
            ANSWERS.fetch_add(usize::from(done.is_some()), Ordering::Relaxed);
            if done.is_some() { -1 } else { 0 }
        }

        const SIZE: usize = 0x3df_0000;
        const CODE: usize = 0x3de_2000;
        // push rbx; mov rbx, rcx; push 0ad7h; popfq (every flag of a compare);
        // mov rax, [rbx]; mov rcx, [rbx+8]; mov rdx, [rbx+10h]
        const BEFORE: &[u8] = &[
            0x53, 0x48, 0x89, 0xcb, 0x68, 0xd7, 0x0a, 0x00, 0x00, 0x9d, 0x48, 0x8b, 0x03, 0x48, 0x8b, 0x4b, 0x08, 0x48,
            0x8b, 0x53, 0x10,
        ];
        // mov [rbx], rax; mov [rbx+8], rcx; mov [rbx+10h], rdx; pushfq;
        // pop rax; mov [rbx+18h], rax; pop rbx; ret
        const AFTER: &[u8] = &[
            0x48, 0x89, 0x03, 0x48, 0x89, 0x4b, 0x08, 0x48, 0x89, 0x53, 0x10, 0x9c, 0x58, 0x48, 0x89, 0x43, 0x18, 0x5b,
            0xc3,
        ];
        // SAFETY: address space of ours, released below; the pages of the
        // interpreter's part are ours to write and run.
        let base = unsafe {
            let base = VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS) as usize;
            assert_ne!(base, 0, "no address space");
            let code = VirtualAlloc((base + CODE) as *const _, SIZE - CODE, MEM_COMMIT, PAGE_EXECUTE_READWRITE);
            assert!(!code.is_null());
            base
        };
        assert!(PLACED.set(Image::with(base, |_, _| true).0).is_ok());
        // SAFETY: the handler answers this image's reads and passes the rest on.
        let added = unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
        assert!(!added.is_null());

        let run = |at: usize, code: &[u8], registers: [u64; 3]| -> [u64; 4] {
            let start = base + at - BEFORE.len();
            let whole = [BEFORE, code, AFTER].concat();
            // SAFETY: inside the committed pages, which nothing else runs in;
            // the code is a function of one pointer to four words that keeps
            // what it must.
            unsafe {
                std::ptr::copy_nonoverlapping(whole.as_ptr(), start as *mut u8, whole.len());
                FlushInstructionCache(GetCurrentProcess(), start as *const _, whole.len());
                let placed: extern "system" fn(*mut [u64; 4]) = std::mem::transmute(start);
                let mut words = [registers[0], registers[1], registers[2], 0];
                placed(&mut words);
                words
            }
        };

        // Which of rax, rcx, rdx holds the address; the other one of the pair
        // is an offset or an index.
        let holder = |code: &[u8]| {
            let i = Decoder::new(64, code, DecoderOptions::NONE).decode();
            i.memory_base().number()
        };
        let zeros = [0u64; 32];
        let mut reads = 0;
        for (code, places) in SCRIPT_READS {
            let held = holder(code);
            assert!(held < 3);
            for &at in *places {
                for other in [0u64, 3, 0x40] {
                    let registers = |address: u64| {
                        let mut r = [other; 3];
                        r[held] = address;
                        r
                    };
                    let there = registers(zeros.as_ptr() as u64);
                    let real = run(at, code, there);
                    let nothing = run(at, code, registers(0));
                    reads += 1;
                    for n in 0..4 {
                        // The register with the address, where the read leaves it.
                        if n == held && real[n] == there[n] {
                            assert_eq!(nothing[n], 0, "{at:#x} {other:#x}: the address");
                        } else {
                            assert_eq!(nothing[n], real[n], "{at:#x} {other:#x}: word {n}");
                        }
                    }
                }
            }
        }
        // A compare takes its register, whatever is in it: also a negative.
        for index in [0x8000_0001u64, 0xffff_ffff_0000_0000] {
            let code = SCRIPT_READS.iter().find(|(c, _)| *c == [0x3b, 0x50, 0x08]).unwrap();
            let there = run(code.1[0], code.0, [zeros.as_ptr() as u64, 0, index]);
            let nothing = run(code.1[0], code.0, [0, 0, index]);
            reads += 1;
            assert_eq!(nothing[1..], there[1..], "{index:#x}");
        }
        // SAFETY: the handler added above; the code no longer runs.
        unsafe {
            RemoveVectoredExceptionHandler(added);
            VirtualFree(base as *mut _, 0, MEM_RELEASE);
        }
        assert_eq!(reads, 49 * 3 + 2);
        assert_eq!(ANSWERS.load(Ordering::Relaxed), reads);
    }

    #[test]
    fn another_build_or_other_code_is_not_installed() {
        // Another build: its image is not even looked at.
        install("0000", 0x10, usize::MAX, false);
        assert!(IMAGE.get().is_none());
        // The build's name, but an image that ends before the code.
        install(BUILD, 0x10, 0x1000, false);
        assert!(IMAGE.get().is_none());
    }
}
