//! A script's call of a method of an object that is not there (build
//! 1.0.2.1), answered with 0 where the script itself tests the answer next,
//! if `LARP_SCRIPT_CALL_GUARD=1` asks for it. Without it the title ends with a read of address 0 at `+0x3de5cea`.
//!
//! The title's script interpreter calls a method with the object as the first
//! of the call's values on the script's stack. It reads the object's class
//! (`mov rdi, [r15]`) to find the method, and an object that is gone, a
//! character or a vehicle that left the game, is a null address there.
//!
//! What a call leaves behind is known from the title's code for a method of
//! the engine: the call's values are off the script's stack, what the method
//! gave back is on it, and the interpreter goes on with the step behind the
//! call. How many values a method takes and gives back the title keeps in the
//! method's record. The object that would say which method runs is not there,
//! but the call itself names the class it is written for and the method's
//! number in it. So two things must hold before a call is answered:
//!
//! - The record of the method the call names says that it gives exactly one
//!   value, and that it takes as many as the call hands over ([`gives`]).
//! - The script's next steps test that value: a jump that takes one value off
//!   the stack, or one of the steps that put a small number on the stack and
//!   then a jump that takes two values off and compares them.
//!
//! When it runs a method of the engine, the title itself goes by that record:
//! it reads the count of values from it (`+0x3de22ba`) and puts that many on
//! the script's stack. When it runs a method of a script it does not: that one
//! ends with a step that has a count of its own (`+0x3de7a80`), and the
//! interpreter does not look at the record there. No count of what the caller
//! expects back is known in the call either. And a call that names a class of
//! the engine may be meant for an object of a script's class with its own
//! method in that place, which cannot be seen without the object. So for no
//! call is it shown that the method which would have run gives the one value
//! the record declares. That is why the guard is opt-in, and Safe Mode leaves
//! the title's own end.
//!
//! It could be on by default once a read of the title's scripts shows that
//! every method of a script ends with the count its record declares, also
//! where it stands in the place of an engine's.
//!
//! There the script has a way on for whatever the answer is, and it becomes 0:
//! "no", "none", "nothing". The object's own place on the stack, the first of
//! the call's values, is where the answer belongs, and it holds 0 already; the
//! stack's top is set behind it, and the interpreter goes on where it goes on
//! after a method that gave nothing more.
//!
//! Every other call ends the run as before: one that gives nothing or more
//! than one value, one whose record is not found, one whose answer is stored
//! or handed on, where a 0 could go on to damage the game's state.
//!
//! The method itself is not run. What it would have done besides its answer
//! does not happen, and what it would have written through addresses the
//! script gave it stays as the script left it. With no object the title has
//! no method to run either: without the answer the run ends at that read. So
//! the answer costs no effect that would have come, but the game goes on
//! without it. The reporting thread names the first distinct methods and
//! each doubling of the call count in `play.log`.
//!
//! Nothing of the title's code changes: `crash::handler` asks [`answer`] about
//! an access violation. A script that asks the same in a loop without end
//! holds the frame, and the title's own watchdog ends that as it ends any.
//!
//! That one such call can be answered, the place and the layout of the
//! interpreter's frame come from Vodka 0.8.1 by skuza (`parachute_guard.rs`,
//! GPL-3.0-or-later); TrustNo1 (Darner, GPL-3.0-or-later) made it every call
//! whose answer is tested next. The code here is our own: it asks the method's
//! record, and it compares the interpreter's table of steps and the code of
//! each step and each table it goes by.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, GetLastError};
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};

use crate::crash::{read_u32_if_readable, read_usize_if_readable};
use crate::frame_batch_take::LastErrorOnExit;

const SWITCH: &str = "LARP_SCRIPT_CALL_GUARD";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The read of the object's class.
const READ: usize = 0x3de_5cea;
/// Where the interpreter goes on after a method of the engine that gave
/// nothing back: `lea r12, [STEPS]; jmp` to the next step.
const GOES_ON: usize = 0x3de_5e47;
/// The interpreter's table of its steps' code, by number.
const STEPS: usize = 0x655_3900;
/// A step's number is its two bytes in the program times this, the low half.
const STEP_TIMES: u16 = 0x3315;

/// In the interpreter's frame, from `rsp`: the program and the script's state.
const PROGRAM: usize = 0x50;
const STATE: usize = 0x58;
/// In the state: the address of the place the script's frame keeps its next
/// step in, and the top of the script's stack.
const STATE_FRAME: usize = 0x48;
const STATE_TOP: usize = 0x90;
/// In the program: its classes, where its steps begin, and the programs whose
/// classes its calls name, with their count (32 bits).
const PROGRAM_CLASSES: usize = 0x30;
const PROGRAM_STEPS: usize = 0xe8;
const PROGRAM_USES_COUNT: usize = 0x144;
const PROGRAM_USES: usize = 0x148;
/// One of those programs: its address, and the numbers from the first of its
/// classes to behind the last (32 bits each).
const USE_LONG: usize = 0x18;
const USE_FIRST: usize = 0x10;
const USE_END: usize = 0x14;

/// In the number a call names its class by: a class of the engine.
const ENGINES: u32 = 0x8000_0000;
/// The engine's own classes, and how many there are.
const ENGINE_CLASSES: usize = 0xabc_3cb0;
const ENGINE_CLASS_COUNT: usize = 0x3630 / CLASS_LONG;
/// A class: its methods' records, their count (32 bits), and a word whose top
/// bit says that the class is made from another one while the game runs.
const CLASS_LONG: usize = 0x88;
const CLASS_METHODS: usize = 0x28;
const CLASS_METHOD_COUNT: usize = 0x30;
const CLASS_KIND: usize = 0x6c;
/// A method's record. It begins with a hash of the name (32 bits). The word at [`METHOD_WORD`] holds, from its low end:
/// 16 bits of flags, 16 bits of the method's number, 8 bits of how many values
/// it gives back and 8 bits of how many it takes, the object included.
const METHOD_LONG: usize = 0x20;
const METHOD_WORD: usize = 0x10;
/// The flag of a method that has a number; the title writes the number only
/// with it (`+0x3e0a650`).
const METHOD_NUMBERED: u16 = 0x10;

/// The interpreter's code this goes by, compared before anything is answered.
const CODE: &[(usize, &[u8])] = &[
    // In front of the call's head, the program: mov r8, [rsp+50h]
    (0x3de_5c0a, &[0x4c, 0x8b, 0x44, 0x24, 0x50]),
    // The call's head: mov rcx, [rsp+58h]; add rsi, rax; lea edx, [r14*8]; mov r12, r14; neg r12; mov rdi, rsi;
    // mov rax, [rcx+48h]; mov rcx, [rcx+90h]; sub rcx, rdx; mov r15, [rcx]; mov [rax], rsi
    (
        0x3de_5c6e,
        &[
            0x48, 0x8b, 0x4c, 0x24, 0x58, 0x48, 0x01, 0xc6, 0x42, 0x8d, 0x14, 0xf5, 0x00, 0x00, 0x00, 0x00, 0x4d, 0x89,
            0xf4, 0x49, 0xf7, 0xdc, 0x48, 0x89, 0xf7, 0x48, 0x8b, 0x41, 0x48, 0x48, 0x8b, 0x89, 0x90, 0x00, 0x00, 0x00,
            0x48, 0x29, 0xd1, 0x4c, 0x8b, 0x39, 0x48, 0x89, 0x30,
        ],
    ),
    // What the read's call is handed: mov r8, [rsp+50h] (the program); mov rax, gs:[58h], which the loader has made
    // a call by now (`tls.rs`) and is not compared; mov edx, ebx (the class); mov r9d, ebp (the method's number)
    (0x3de_5cc6, &[0x4c, 0x8b, 0x44, 0x24, 0x50]),
    (0x3de_5cd4, &[0x89, 0xda, 0x41, 0x89, 0xe9]),
    // That function, for a class of a program: mov rax, [r8+148h]; mov edx, [r8+144h]
    (0x53f_357e, &[0x49, 0x8b, 0x80, 0x48, 0x01, 0x00, 0x00, 0x41, 0x8b, 0x90, 0x44, 0x01, 0x00, 0x00]),
    // The search for the first program that ends behind the class: lea r10, [rax+r10*8+18h]; add r11, rdx;
    // cmp [r10-4], esi; cmova r11, r8; cmovbe rax, r10
    (
        0x53f_35a1,
        &[
            0x4e, 0x8d, 0x54, 0xd0, 0x18, 0x49, 0x01, 0xd3, 0x41, 0x39, 0x72, 0xfc, 0x4d, 0x0f, 0x47, 0xd8, 0x49, 0x0f,
            0x46, 0xc2,
        ],
    ),
    // sub esi, [rax+10h]; mov rax, [rax]; mov rax, [rax+30h]; rdx = rsi * 88h; cmp dword [rax+rdx+6ch], 0;
    // lea rdi, [rax+rdx]; js (a class made while the game runs)
    (
        0x53f_35bd,
        &[
            0x2b, 0x70, 0x10, 0x48, 0x8b, 0x00, 0x48, 0x8b, 0x40, 0x30, 0x48, 0x89, 0xf2, 0x48, 0xc1, 0xe2, 0x07, 0x48,
            0x8d, 0x14, 0xf2, 0x83, 0x7c, 0x10, 0x6c, 0x00, 0x48, 0x8d, 0x3c, 0x10, 0x0f, 0x88, 0xd5, 0x01, 0x00, 0x00,
        ],
    ),
    // For a class of the engine: mov eax, esi; lea rdi, [ENGINE_CLASSES]; and eax, 3fffffffh; rdi += rax * 88h
    (
        0x53f_36c9,
        &[
            0x89, 0xf0, 0x48, 0x8d, 0x3d, 0xde, 0x05, 0x7d, 0x05, 0x25, 0xff, 0xff, 0xff, 0x3f, 0x48, 0x89, 0xc2, 0x48,
            0xc1, 0xe2, 0x07, 0x48, 0x8d, 0x04, 0xc2, 0x48, 0x01, 0xc7,
        ],
    ),
    // The engine's classes at the start: add rdi, 88h; cmp rdi, 3630h
    (0x3dd_d7c1, &[0x48, 0x81, 0xc7, 0x88, 0x00, 0x00, 0x00, 0x48, 0x81, 0xff, 0x30, 0x36, 0x00, 0x00]),
    // The title's search of a class for a method of the engine: the count at +30h, the records at +28h, 20h long,
    // the flags at +10h, and movzx eax, word [rcx+12h] (the number)
    (
        0x128_79ec,
        &[
            0x44, 0x8b, 0x51, 0x30, 0xb8, 0xff, 0xff, 0xff, 0xff, 0x4d, 0x85, 0xd2, 0x74, 0x3d, 0x48, 0x8b, 0x49, 0x28,
            0x49, 0xc1, 0xe2, 0x05, 0x44, 0x8b, 0x59, 0x10, 0x41, 0xf7, 0xd3, 0x41, 0xf7, 0xc3, 0x10, 0x04, 0x00, 0x00,
            0x75, 0x04, 0x39, 0x11, 0x74, 0x0c, 0x48, 0x83, 0xc1, 0x20, 0x49, 0x83, 0xc2, 0xe0, 0x75, 0xe2, 0xeb, 0x15,
            0x4c, 0x8b, 0x59, 0x08, 0x4d, 0x3b, 0x18, 0x75, 0xeb, 0x4d, 0x85, 0xc9, 0x74, 0x03, 0x49, 0x89, 0x09, 0x0f,
            0xb7, 0x41, 0x12, 0xc3,
        ],
    ),
    // A record of the engine's gets its class and, by the flag, its number: mov [rcx+4], r8d; mov [rcx+1ch], edx;
    // test byte [rcx+10h], 10h; je; mov [rcx+12h], r9w
    (
        0x3e0_a650,
        &[
            0x44, 0x89, 0x41, 0x04, 0x89, 0x51, 0x1c, 0xf6, 0x41, 0x10, 0x10, 0x74, 0x05, 0x66, 0x44, 0x89, 0x49, 0x12,
            0xc3,
        ],
    ),
    // The call of a method of the engine finds its record in the same tables: ... add rax, [r8+rcx+28h]
    (
        0x3de_2272,
        &[
            0xb8, 0x10, 0x0e, 0x00, 0x00, 0x4c, 0x8d, 0x05, 0x32, 0x1a, 0xde, 0x06, 0xc4, 0xe2, 0x78, 0xf7, 0xcf, 0x0f,
            0xb7, 0xc7, 0x89, 0xca, 0xc1, 0xe0, 0x05, 0xc1, 0xe2, 0x07, 0x48, 0x8d, 0x0c, 0xca, 0x49, 0x03, 0x44, 0x08,
            0x28, 0xeb, 0x07,
        ],
    ),
    // movzx ebp, byte [rax+15h] (takes); mov [rsp+38h], ebp; movzx eax, byte [rax+14h] (gives); mov [rsp+3ch], eax
    (0x3de_22b2, &[0x0f, 0xb6, 0x68, 0x15, 0x89, 0x6c, 0x24, 0x38, 0x0f, 0xb6, 0x40, 0x14, 0x89, 0x44, 0x24, 0x3c]),
    // ... and returns the second: mov eax, [rsp+3ch]
    (0x3de_2376, &[0x8b, 0x44, 0x24, 0x3c]),
    // As many values the interpreter then puts on the script's stack: ... inc rcx; mov [rdx], r8; cmp rax, rcx; jne
    (
        0x3de_5e23,
        &[
            0x49, 0x8b, 0x55, 0x00, 0x4c, 0x8d, 0x42, 0x08, 0x4d, 0x89, 0x45, 0x00, 0x4c, 0x8b, 0x84, 0xcc, 0xc0, 0x02,
            0x00, 0x00, 0x48, 0xff, 0xc1, 0x4c, 0x89, 0x02, 0x48, 0x39, 0xc8, 0x75, 0xe1, 0xe9, 0xde, 0x37, 0x00, 0x00,
        ],
    ),
    // sub rdi, [r8+0e8h], with the program in r8: the step's place in its program
    (0x3de_5caa, &[0x49, 0x2b, 0xb8, 0xe8, 0x00, 0x00, 0x00]),
    // The read: mov rdi, [r15]; mov rcx, rdi; vzeroupper; call; mov rbp, [rsp+58h]
    (
        READ,
        &[0x49, 0x8b, 0x3f, 0x48, 0x89, 0xf9, 0xc5, 0xf8, 0x77, 0xe8, 0x18, 0xd8, 0x60, 0x01, 0x48, 0x8b, 0x6c, 0x24, 0x58],
    ),
    // Behind a method of the engine: sub [rbp+90h], rdi (the call's values); test eax, eax; je GOES_ON
    (0x3de_5e0d, &[0x48, 0x29, 0xbd, 0x90, 0x00, 0x00, 0x00, 0x85, 0xc0, 0x74, 0x2f]),
    // lea r12, [STEPS]; jmp +0x3de9625
    (GOES_ON, &[0x4c, 0x8d, 0x25, 0xb2, 0xda, 0x76, 0x02, 0xe9, 0xd2, 0x37, 0x00, 0x00]),
    // The next step: vmovq xmm0, [rsi+2]; lea r15, [rsi+2]; jmp +0x3de264b
    (0x3de_9625, &[0xc5, 0xfa, 0x7e, 0x46, 0x02, 0x4c, 0x8d, 0x7e, 0x02, 0xe9, 0x18, 0x90, 0xff, 0xff]),
    // movzx eax, word [rsi]; mov rsi, r15; imul eax, eax, 3315h; movzx ebx, ax; jmp [r12+rbx*8]
    (
        0x3de_266b,
        &[0x0f, 0xb7, 0x06, 0x4c, 0x89, 0xfe, 0x69, 0xc0, 0x15, 0x33, 0x00, 0x00, 0x0f, 0xb7, 0xd8, 0x41, 0xff, 0x24, 0xdc],
    ),
    // Behind a step that put a value on the stack: add qword [r13], 8; jmp +0x3de9625
    (0x3de_7099, &[0x49, 0x83, 0x45, 0x00, 0x08, 0xe9, 0x82, 0x25, 0x00, 0x00]),
];

/// What a step of the script does with the script's stack, as far as it
/// matters here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    /// Puts a small number on it, and has no more bytes than its number.
    PutsSmall,
    /// Takes one value off and jumps by it.
    TestsOne,
    /// Takes two values off and jumps by how they compare.
    ComparesTwo,
}

/// What the step of this number does, by the title's numbering.
fn does(step: u16) -> Option<Does> {
    match step {
        0x21..=0x2b => Some(Does::PutsSmall),
        0x9f..=0xa4 => Some(Does::TestsOne),
        0xa5..=0xb5 => Some(Does::ComparesTwo),
        _ => None,
    }
}

/// How the code of such a step begins.
/// mov rax, [r13]; add rbx, -21h; mov [rax], rbx; jmp +0x3de7099: the step's number less 0x21
const PUTS_DIGIT: &[u8] = &[0x49, 0x8b, 0x45, 0x00, 0x48, 0x83, 0xc3, 0xdf, 0x48, 0x89, 0x18, 0xe9, 0x64, 0x1b, 0x00, 0x00];
/// mov rax, [r13]; mov qword [rax], -1; jmp +0x3de7099
const PUTS_MINUS_ONE: &[u8] =
    &[0x49, 0x8b, 0x45, 0x00, 0x48, 0xc7, 0x00, 0xff, 0xff, 0xff, 0xff, 0xe9, 0xac, 0x1f, 0x00, 0x00];
/// mov rax, [r13]; lea rcx, [rax-8]; mov [r13], rcx
const TAKES_ONE: &[u8] = &[0x49, 0x8b, 0x45, 0x00, 0x48, 0x8d, 0x48, 0xf8, 0x49, 0x89, 0x4d, 0x00];
/// mov rax, [r13]; lea rcx, [rax-10h]; mov [r13], rcx, and the same with rcx and rax changed over
const TAKES_TWO: &[u8] = &[0x49, 0x8b, 0x45, 0x00, 0x48, 0x8d, 0x48, 0xf0, 0x49, 0x89, 0x4d, 0x00];
const TAKES_TWO_TOO: &[u8] = &[0x49, 0x8b, 0x4d, 0x00, 0x48, 0x8d, 0x41, 0xf0, 0x49, 0x89, 0x45, 0x00];

/// The steps gone by: the number, where the table sends it, and how the code
/// there begins.
const STEP_CODE: &[(u16, usize, &[u8])] = &[
    (0x21, 0x3de_5525, PUTS_DIGIT),
    (0x22, 0x3de_5525, PUTS_DIGIT),
    (0x23, 0x3de_5525, PUTS_DIGIT),
    (0x24, 0x3de_5525, PUTS_DIGIT),
    (0x25, 0x3de_5525, PUTS_DIGIT),
    (0x26, 0x3de_5525, PUTS_DIGIT),
    (0x27, 0x3de_5525, PUTS_DIGIT),
    (0x28, 0x3de_5525, PUTS_DIGIT),
    (0x29, 0x3de_5525, PUTS_DIGIT),
    (0x2a, 0x3de_5525, PUTS_DIGIT),
    (0x2b, 0x3de_50dd, PUTS_MINUS_ONE),
    (0x9f, 0x3de_7a08, TAKES_ONE),
    (0xa0, 0x3de_4b57, TAKES_ONE),
    (0xa1, 0x3de_6ee9, TAKES_ONE),
    (0xa2, 0x3de_43ea, TAKES_ONE),
    (0xa3, 0x3de_6624, TAKES_ONE),
    (0xa4, 0x3de_3eab, TAKES_ONE),
    (0xa5, 0x3de_62d5, TAKES_TWO_TOO),
    (0xa6, 0x3de_3db5, TAKES_TWO),
    (0xa7, 0x3de_659c, TAKES_TWO),
    (0xa8, 0x3de_7e0a, TAKES_TWO),
    (0xa9, 0x3de_453e, TAKES_TWO_TOO),
    (0xaa, 0x3de_546a, TAKES_TWO),
    (0xab, 0x3de_6a18, TAKES_TWO),
    (0xac, 0x3de_7e0a, TAKES_TWO),
    (0xad, 0x3de_402c, TAKES_TWO_TOO),
    (0xae, 0x3de_540e, TAKES_TWO_TOO),
    (0xaf, 0x3de_6d60, TAKES_TWO),
    (0xb0, 0x3de_3613, TAKES_TWO),
    (0xb1, 0x3de_4818, TAKES_TWO),
    (0xb2, 0x3de_644b, TAKES_TWO),
    (0xb3, 0x3de_8248, TAKES_TWO_TOO),
    (0xb4, 0x3de_4732, TAKES_TWO_TOO),
    (0xb5, 0x3de_65e2, TAKES_TWO),
];

/// The mapped image's base. Not set: not asked for, another build, or other
/// code.
static IMAGE: OnceLock<usize> = OnceLock::new();
static ANSWERED: Calls = Calls::new();

/// A call that was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Answered {
    /// The place in its program of the step behind the call.
    place: usize,
    /// The number the call names the class by.
    class: u32,
    /// The hash of the method's name.
    name: u32,
}

/// Up to `N` methods, without a lock: it is asked while an exception is
/// handled.
struct Named<const N: usize>([AtomicU64; N]);

impl<const N: usize> Named<N> {
    /// Whether this method is new here. With all places taken none is.
    fn is_new(&self, class: u32, name: u32) -> bool {
        // Never 0, which is a free place.
        let method = u64::from(class) << 32 | u64::from(name.max(1));
        for place in &self.0 {
            // Relaxed: the word is all there is to see.
            match place.compare_exchange(0, method, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return true,
                Err(there) if there == method => return false,
                Err(_) => {}
            }
        }
        false
    }
}

const METHODS: usize = 64;
/// Each of the first distinct methods and each power of two can add at
/// most one line over the whole run. No slot ever needs a second writer.
const LINES: usize = METHODS + u64::BITS as usize;

struct Line {
    method: AtomicU64,
    place: AtomicUsize,
    times: AtomicU64,
}

struct Calls {
    total: AtomicU64,
    named: Named<METHODS>,
    next: AtomicUsize,
    lines: [Line; LINES],
}

impl Calls {
    const fn new() -> Self {
        Self {
            total: AtomicU64::new(0),
            named: Named([const { AtomicU64::new(0) }; METHODS]),
            next: AtomicUsize::new(0),
            lines: [const {
                Line { method: AtomicU64::new(0), place: AtomicUsize::new(0), times: AtomicU64::new(0) }
            }; LINES],
        }
    }

    fn answer(&self, base: usize, record: &EXCEPTION_RECORD, context: &mut CONTEXT) -> bool {
        let Some(call) = answer_in(base, record, context) else { return false };
        let times = self.total.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if self.named.is_new(call.class, call.name) || times.is_power_of_two() {
            let index = self.next.fetch_add(1, Ordering::Relaxed);
            if let Some(line) = self.lines.get(index) {
                line.method.store(u64::from(call.class) << 32 | u64::from(call.name), Ordering::Relaxed);
                line.place.store(call.place, Ordering::Relaxed);
                // Release pairs with the Acquire swap in report. Until then a
                // reporter that sees the reserved slot simply skips it.
                line.times.store(times, Ordering::Release);
            }
        }
        true
    }

    fn report(&self, mut say: impl FnMut(Answered, u64)) {
        for line in self.lines.iter().take(self.next.load(Ordering::Relaxed)) {
            if line.times.load(Ordering::Relaxed) == 0 {
                continue;
            }
            // Acquire the method and place published by answer's Release store.
            let times = line.times.swap(0, Ordering::Acquire);
            if times != 0 {
                let method = line.method.load(Ordering::Relaxed);
                let place = line.place.load(Ordering::Relaxed);
                say(Answered { place, class: (method >> 32) as u32, name: method as u32 }, times);
            }
        }
    }
}

#[cfg(not(test))]
pub(crate) fn report_pending() {
    ANSWERED.report(say);
}

/// The first place where the image at `base` does not hold what this goes by,
/// as `holds` says of an offset and the bytes expected there.
fn other_code(base: usize, holds: impl Fn(usize, &[u8]) -> bool) -> Option<usize> {
    if let Some((rva, _)) = CODE.iter().find(|(rva, code)| !holds(*rva, code)) {
        return Some(*rva);
    }
    for (step, code_at, code) in STEP_CODE {
        // The table holds addresses, which the loader made the image's own.
        let entry = STEPS + usize::from(*step) * 8;
        if !holds(entry, &(base + code_at).to_le_bytes()) {
            return Some(entry);
        }
        if !holds(*code_at, code) {
            return Some(*code_at);
        }
    }
    None
}

const WITHOUT: &str = "a script's call of a method of an object that is not there ends the title";

/// Whether the switch, with this value, asks for the guard: only an on word
/// does.
fn wanted(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in(SWITCH, value) == Some(true)
}

/// Answers such calls from now on in the image of `size` bytes mapped at
/// `base`, whose original BLAKE3 is `hash`, if `LARP_SCRIPT_CALL_GUARD=1` asks
/// for it. Call before the title runs.
///
/// # Safety
/// The title image of this hash is mapped at `base` for `size` bytes and
/// stays mapped. The code and step table being compared must be readable
/// and unchanged during installation, before any title thread runs.
///
/// ```compile_fail,E0133
/// fn unchecked(hash: &str, base: usize, size: usize) {
///     larp_loader::script_calls::install(hash, base, size);
/// }
/// ```
pub unsafe fn install(hash: &str, base: usize, size: usize) {
    if wanted(std::env::var_os(SWITCH).as_deref()) {
        // SAFETY: the caller supplies the mapped title image before it runs.
        unsafe { compare_and_set(hash, base, size) };
    } else {
        tracing::info!("script calls: {WITHOUT} ({SWITCH}=1 answers some of them)");
    }
}

/// # Safety
/// The checked ranges within the mapping at `base` must be readable and
/// stable. If all checks match, the image must meet [`install`]'s contract.
unsafe fn compare_and_set(hash: &str, base: usize, size: usize) {
    if hash != BUILD {
        tracing::debug!("script calls: another build; {WITHOUT}");
        return;
    }
    let other = other_code(base, |rva, code| {
        rva.checked_add(code.len()).is_some_and(|end| end <= size)
            // SAFETY: inside the mapped image; only read.
            && unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } == code
    });
    match other {
        None => {
            let _ = IMAGE.set(base);
            crate::frame_batch_take::start_reporter();
            tracing::info!("script calls: one whose answer the script tests next gets 0 where its object is not there ({SWITCH}=1)");
        }
        Some(rva) => tracing::warn!("script calls: title+{rva:#x} does not hold what is expected there; {WITHOUT}"),
    }
}

/// Whether the exception was such a call. `context` then goes on as the
/// module's text says.
///
/// `record` and `context` are those of an exception being dispatched on this
/// thread.
pub(crate) fn answer(record: &EXCEPTION_RECORD, context: &mut CONTEXT) -> bool {
    let Some(&base) = IMAGE.get() else { return false };
    ANSWERED.answer(base, record, context)
}

/// A line for a crash report, if anything was answered before it: what ends
/// the run may come from there.
pub(crate) fn note() -> Option<String> {
    note_of(ANSWERED.total.load(Ordering::Relaxed))
}

fn note_of(times: u64) -> Option<String> {
    (times != 0).then(|| {
        format!(
            "  before this, {times} call(s) of a script on an object that is not there were answered with 0 ({SWITCH}, \"script calls:\" in play.log)"
        )
    })
}

fn say(Answered { place, class, name }: Answered, times: u64) {
    tracing::warn!(
        "script calls: a script called method {name:#010x} of class {class:#010x} on an object that is not there and tests the answer, which is 0, where the title would end at title+{READ:#x} (step {place:#x} of its program; {times} calls so far, said once for each of the first {METHODS} methods and at each doubling). The method did not run; if something in the mission does not go on, load the last save"
    );
}

/// Whether a value can be written at `at`: memory that is there, and takes a
/// write as it is.
fn takes_a_write(at: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_READWRITE, VirtualQuery,
    };
    // SAFETY: integers and pointers; filled by the system.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a query about an address; `info` is ours and of the size given.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    n != 0
        && info.State == MEM_COMMIT
        && info.Protect & PAGE_GUARD == 0
        && matches!(info.Protect & 0xff, PAGE_READWRITE | PAGE_EXECUTE_READWRITE)
        && at.is_multiple_of(8)
}

/// The word `offset` bytes behind `at`.
fn word(at: usize, offset: usize) -> Option<usize> {
    read_usize_if_readable(at.checked_add(offset)?)
}

/// The 32 bits `offset` bytes behind `at`.
fn half(at: usize, offset: usize) -> Option<usize> {
    read_u32_if_readable(at.checked_add(offset)?).map(|half| half as usize)
}

/// The class that a call in `program` names by `class`, looked up as the title
/// does (`+0x53f3510`). `None` also for a class made while the game runs.
fn named_class(base: usize, program: usize, class: u32) -> Option<usize> {
    if class & ENGINES != 0 {
        // Bit 30 is for one made while the game runs.
        let at = (class & !ENGINES) as usize;
        return (at < ENGINE_CLASS_COUNT).then(|| base + ENGINE_CLASSES + at * CLASS_LONG);
    }
    let class = class as usize;
    let uses = word(program, PROGRAM_USES)?;
    let count = half(program, PROGRAM_USES_COUNT)?;
    let (mut first, mut left) = (uses, count);
    while left > 0 {
        let middle = first.checked_add(left / 2 * USE_LONG)?;
        if half(middle, USE_END)? > class {
            left /= 2;
        } else {
            first = middle.checked_add(USE_LONG)?;
            left -= left / 2 + 1;
        }
    }
    if first == uses.checked_add(count * USE_LONG)? {
        return None;
    }
    let at = class.checked_sub(half(first, USE_FIRST)?)?;
    let class = word(word(first, 0)?, PROGRAM_CLASSES)?.checked_add(at * CLASS_LONG)?;
    (half(class, CLASS_KIND)? & 0x8000_0000 == 0).then_some(class)
}

/// How many values the method of this `number` in `class` gives back and how
/// many it takes, by its record, and the hash of its name.
fn gives(class: usize, number: usize) -> Option<(usize, usize, u32)> {
    let methods = word(class, CLASS_METHODS)?;
    // The number has 16 bits, and each has its own.
    let count = half(class, CLASS_METHOD_COUNT)?.min(0x1_0000);
    for i in 0..count {
        let method = word(methods, i * METHOD_LONG + METHOD_WORD)?;
        if method as u16 & METHOD_NUMBERED != 0 && method >> 16 & 0xffff == number {
            return Some((method >> 32 & 0xff, method >> 40 & 0xff, half(methods, i * METHOD_LONG)? as u32));
        }
    }
    None
}

/// The call that was answered.
fn answer_in(base: usize, record: &EXCEPTION_RECORD, context: &mut CONTEXT) -> Option<Answered> {
    let [kind, address] = [record.ExceptionInformation[0], record.ExceptionInformation[1]];
    let the_read = record.ExceptionCode == EXCEPTION_ACCESS_VIOLATION
        && record.NumberParameters >= 2
        && kind == 0
        && address == 0
        && record.ExceptionAddress as u64 == context.Rip
        && context.Rip == (base + READ) as u64
        && context.R15 == 0;
    if !the_read {
        return None;
    }
    // SAFETY: preserve the calling thread's own last error across the memory queries.
    let _last_error = unsafe { LastErrorOnExit(GetLastError()) };
    // The object and the values handed to the method.
    let values = usize::try_from(context.R14).ok().filter(|n| (1..=0xff).contains(n))?;
    let rsp = context.Rsp as usize;
    let program = read_usize_if_readable(rsp.checked_add(PROGRAM)?)?;
    let state = read_usize_if_readable(rsp.checked_add(STATE)?)?;
    // The interpreter keeps the address of the stack's top in r13, and the
    // call's head has put the next step into the script's frame.
    let top_at = state.checked_add(STATE_TOP)?;
    let next = context.Rsi as usize;
    if context.R13 != top_at as u64 || read_usize_if_readable(read_usize_if_readable(state.checked_add(STATE_FRAME)?)?)? != next {
        return None;
    }
    let object_at = read_usize_if_readable(top_at)?.checked_sub(values * 8)?;
    if !object_at.is_multiple_of(8) || read_usize_if_readable(object_at)? != 0 {
        return None;
    }
    // The next two steps: each number is two bytes of the program.
    let steps = read_usize_if_readable(next)?;
    let step = |n: u32| does(((steps >> (16 * n)) as u16).wrapping_mul(STEP_TIMES));
    let new_top = object_at.checked_add(8)?;
    // At each dispatch the interpreter loads eight bytes after the two-byte
    // step number. A small number also writes the slot above the answer,
    // which can be on the next page even when the object was readable.
    let fetched = match step(0) {
        Some(Does::TestsOne) => 2 + 8,
        Some(Does::PutsSmall) if step(1) == Some(Does::ComparesTwo) && takes_a_write(new_top) => 4 + 8,
        _ => return None,
    };
    if !crate::crash::readable(next, fetched) {
        return None;
    }
    let class = context.Rbx as u32;
    let (given, taken, name) = gives(named_class(base, program, class)?, context.Rbp as u32 as usize)?;
    if (given, taken) != (1, values) || !takes_a_write(top_at) {
        return None;
    }
    let place = next.wrapping_sub(read_usize_if_readable(program.checked_add(PROGRAM_STEPS)?)?);
    // SAFETY: the top of the script's stack, which the interpreter writes at
    // every step through this same address; aligned and writable as looked
    // up just now, and only this thread runs this script.
    unsafe { (top_at as *mut usize).write(new_top) };
    // As behind a method of the engine: the script's state in rbp.
    context.Rbp = state as u64;
    context.Rip = (base + GOES_ON) as u64;
    Some(Answered { place, class, name })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: usize = 0x1_4000_0000;

    /// The two bytes a program holds for the step of this number.
    fn bytes_of(step: u16) -> [u8; 2] {
        // What the title's constant is undone with, found by trying.
        static BACK: OnceLock<u16> = OnceLock::new();
        let back = BACK.get_or_init(|| (0..=u16::MAX).find(|n| n.wrapping_mul(STEP_TIMES) == 1).expect("an odd constant"));
        step.wrapping_mul(*back).to_le_bytes()
    }

    /// The number the call names its method by, in the class [`CLASS`].
    const NUMBER: usize = 7;
    /// The second class of the second program.
    const CLASS: u64 = 4;
    /// The hash of the name of that method.
    const NAME: u32 = 0x9ab3_12ce;

    /// The word of a method's record.
    fn method(flags: usize, number: usize, gives: usize, takes: usize) -> usize {
        flags | number << 16 | gives << 32 | takes << 40
    }

    /// Two programs with two and three classes, and the methods of the class
    /// the call names. The records around the one it means say otherwise.
    struct Tables {
        /// Three words each: the address, one of no matter here, and the
        /// numbers from the first class to behind the last.
        uses: [usize; 6],
        others: [usize; 7],
        /// 17 words each.
        classes: [usize; 3 * 17],
        /// Four words each, the third is [`METHOD_WORD`]'s.
        methods: [usize; 4 * 4],
    }

    impl Tables {
        fn new(values: usize) -> Box<Self> {
            let mut t = Box::new(Self { uses: [0; 6], others: [0; 7], classes: [0; 3 * 17], methods: [0; 4 * 4] });
            // Classes 0 and 1 are of a program that has none here.
            t.uses = [8, 0, 2 << 32, t.others.as_ptr() as usize, 0, 3 | 6 << 32];
            t.others[PROGRAM_CLASSES / 8] = t.classes.as_ptr() as usize;
            let class = 17;
            t.classes[class + CLASS_METHODS / 8] = t.methods.as_ptr() as usize;
            t.classes[class + CLASS_METHOD_COUNT / 8] = 4;
            for (i, word) in [
                // The same bits where the number stands, but no number: the flag is not there.
                method(0x40f, NUMBER, 0, values),
                // One of the engine and two of a script.
                method(0x41c, NUMBER - 1, 2, values),
                method(0x14, NUMBER, 1, values),
                method(0x14, NUMBER + 1, 0, values),
            ]
            .into_iter()
            .enumerate()
            {
                t.methods[i * 4] = 0x7777_0000_0000 + i;
                t.methods[i * 4 + 2] = word;
            }
            t.methods[2 * 4] = 0x7777 << 32 | NAME as usize;
            t
        }
    }

    /// A script at a call of a method with `values` values, the object first,
    /// laid out as the interpreter has it.
    struct Script {
        tables: Box<Tables>,
        /// The interpreter's frame from `rsp`.
        frame: [usize; 12],
        state: [usize; 19],
        /// Where the script's frame keeps its next step.
        next: [usize; 1],
        program: [usize; 42],
        steps: [u8; 24],
        stack: [usize; 8],
    }

    impl Script {
        /// Boxed: the parts name each other by address.
        fn new(values: usize, behind_the_call: &[u8]) -> Box<Self> {
            let mut s = Box::new(Self {
                frame: [0x5555; 12],
                state: [0x6666; 19],
                next: [0],
                program: [0x7777; 42],
                tables: Tables::new(values),
                steps: [0; 24],
                stack: [0x1111, 0x2222, 0, 0x3333, 0x4444, 0x5555, 0x6666, 0x7777],
            });
            // Eight bytes in, behind a call's own bytes.
            s.steps[8..8 + behind_the_call.len()].copy_from_slice(behind_the_call);
            s.next[0] = s.steps.as_ptr() as usize + 8;
            s.program[PROGRAM_STEPS / 8] = s.steps.as_ptr() as usize;
            s.program[PROGRAM_USES_COUNT / 8] = 2 << 32;
            s.program[PROGRAM_USES / 8] = s.tables.uses.as_ptr() as usize;
            s.state[STATE_FRAME / 8] = s.next.as_ptr() as usize;
            // The object, null, is the third word; the call's other values
            // lie above it.
            s.state[STATE_TOP / 8] = s.stack.as_ptr() as usize + (2 + values) * 8;
            s.frame[PROGRAM / 8] = s.program.as_ptr() as usize;
            s.frame[STATE / 8] = s.state.as_mut_ptr() as usize;
            s
        }

        fn top(&self) -> usize {
            (self.state[STATE_TOP / 8] - self.stack.as_ptr() as usize) / 8
        }

        /// The exception and the registers at the read.
        fn at_the_read(&self, values: usize) -> (EXCEPTION_RECORD, CONTEXT) {
            // SAFETY: integers, pointers and arrays of integers.
            let (mut record, mut c): (EXCEPTION_RECORD, CONTEXT) = unsafe { std::mem::zeroed() };
            record.ExceptionCode = EXCEPTION_ACCESS_VIOLATION;
            record.ExceptionAddress = (BASE + READ) as *mut _;
            record.NumberParameters = 2;
            c.Rip = (BASE + READ) as u64;
            c.Rsp = self.frame.as_ptr() as u64;
            c.Rsi = self.next[0] as u64;
            c.R13 = self.state.as_ptr() as u64 + STATE_TOP as u64;
            c.R14 = values as u64;
            c.Rbp = NUMBER as u64;
            c.Rbx = CLASS;
            (record, c)
        }
    }

    /// The step numbers of three pairs of bytes, worked out by hand from the
    /// title's `imul eax, eax, 3315h`: 0x1457 * 0x3315 = 0x40f_0023.
    #[test]
    fn a_steps_number_is_its_two_bytes_times_the_titles_constant() {
        for (bytes, step) in [([0x57, 0x14], 0x23), ([0x45, 0x4c], 0xa9), ([0x20, 0xa6], 0xa0)] {
            assert_eq!(u16::from_le_bytes(bytes).wrapping_mul(STEP_TIMES), step);
            assert_eq!(bytes_of(step), bytes);
        }
        let imul = CODE.iter().find(|(at, _)| *at == 0x3de_266b).unwrap().1;
        assert_eq!(imul[6..8], [0x69, 0xc0]);
        assert_eq!(u32::from_le_bytes(imul[8..12].try_into().unwrap()), u32::from(STEP_TIMES));
    }

    #[test]
    fn a_tested_answer_is_zero_in_the_objects_place() {
        // `if (object.method(a))`, and `if (object.method() == 2)`.
        let jump = bytes_of(0xa0);
        let two_then_compare = [bytes_of(0x23), bytes_of(0xa9)].concat();
        for (values, behind) in [(2, &jump[..]), (1, &two_then_compare[..]), (5, &jump[..])] {
            let s = Script::new(values, behind);
            let (record, mut c) = s.at_the_read(values);
            assert_eq!(s.top(), 2 + values);
            let call = Answered { place: 8, class: CLASS as u32, name: NAME };
            assert_eq!(answer_in(BASE, &record, &mut c), Some(call), "{values}");
            // The call's values are off the stack and one value, 0, is on it,
            // where the object stood; nothing else of the stack changed.
            assert_eq!(s.top(), 3, "{values}");
            assert_eq!(s.stack, [0x1111, 0x2222, 0, 0x3333, 0x4444, 0x5555, 0x6666, 0x7777], "{values}");
            assert_eq!((c.Rip, c.Rbp), ((BASE + GOES_ON) as u64, s.state.as_ptr() as u64), "{values}");
            // The next step, the stack's address and the rest stay.
            assert_eq!((c.Rsi, c.R13, c.R14, c.Rbx), (s.next[0] as u64, s.state.as_ptr() as u64 + 0x90, values as u64, CLASS));
        }
    }

    #[test]
    fn the_next_steps_must_fit_before_the_call_is_answered() {
        let pages = crate::crash::HalfCommittedPages::new();
        let jump = bytes_of(0xa0);
        let compare = [bytes_of(0x23), bytes_of(0xa9)].concat();
        let stack = crate::crash::HalfCommittedPages::new();
        // With two arguments the push can reuse the second slot. With one
        // the object is the last word of the committed page.
        for (steps, left, values, expected) in [
            (&jump[..], 8, 2, false),
            (&jump[..], 10, 1, true),
            (&compare[..], 10, 2, false),
            (&compare[..], 12, 1, false),
            (&compare[..], 12, 2, true),
        ] {
            let mut s = Script::new(values, steps);
            pages.put_bytes(0x1000 - left, steps);
            s.program[PROGRAM_STEPS / 8] = pages.page0();
            s.next[0] = pages.page1() - left;
            s.state[STATE_TOP / 8] = stack.page1();
            let (record, mut c) = s.at_the_read(values);
            let was = (c.Rip, c.Rbp, s.state[STATE_TOP / 8]);
            let answered = answer_in(BASE, &record, &mut c).is_some();
            assert_eq!(answered, expected, "{steps:?}, {left} bytes, {values} arguments");
            if !answered {
                assert_eq!((c.Rip, c.Rbp, s.state[STATE_TOP / 8]), was);
            }
        }
    }

    #[test]
    fn only_the_steps_that_test_an_answer_count() {
        let mut answered = Vec::new();
        for first in 0..=0xffu16 {
            for second in [0x00u16, 0x21, 0x9f, 0xa4, 0xa5, 0xb5, 0xb6] {
                let behind = [bytes_of(first), bytes_of(second)].concat();
                let s = Script::new(1, &behind);
                let (record, mut c) = s.at_the_read(1);
                let was = (c.Rip, c.Rbp, s.top());
                if answer_in(BASE, &record, &mut c).is_some() {
                    answered.push((first, second));
                } else {
                    assert_eq!((c.Rip, c.Rbp, s.top()), was, "{first:#x} {second:#x}: nothing changes without an answer");
                }
            }
        }
        // A jump on one value, whatever follows; a small number only in front
        // of a jump on two. The numbers are those of the title's table.
        let mut expected = Vec::new();
        for first in 0x9f..=0xa4u16 {
            expected.extend([0x00u16, 0x21, 0x9f, 0xa4, 0xa5, 0xb5, 0xb6].map(|second| (first, second)));
        }
        for first in 0x21..=0x2bu16 {
            expected.extend([(first, 0xa5u16), (first, 0xb5)]);
        }
        expected.sort_unstable();
        answered.sort_unstable();
        assert_eq!(answered, expected);
    }

    /// A script that tests a value next is not enough: it could be one that
    /// was on its stack before.
    #[test]
    fn a_method_that_does_not_give_one_value_is_not_answered() {
        type Change = fn(&mut Script, &mut CONTEXT);
        // The word of the record the call means.
        const RECORD: usize = 2 * 4 + 2;
        let changes: [(&str, bool, Change); 15] = [
            ("one value", true, |_, _| {}),
            ("no value", false, |s, _| s.tables.methods[RECORD] = method(0x14, NUMBER, 0, 2)),
            ("two values", false, |s, _| s.tables.methods[RECORD] = method(0x14, NUMBER, 2, 2)),
            ("takes more than the call hands over", false, |s, _| {
                s.tables.methods[RECORD] = method(0x14, NUMBER, 1, 3);
            }),
            ("a record with the flags of the engine's", true, |s, _| s.tables.methods[RECORD] = method(0x41c, NUMBER, 1, 2)),
            ("the method before it", false, |_, c| c.Rbp -= 1),
            ("a number no method has", false, |_, c| c.Rbp = 99),
            ("its record is behind the last", false, |s, _| s.tables.classes[17 + CLASS_METHOD_COUNT / 8] = 2),
            ("a class without records", false, |s, _| s.tables.classes[17 + CLASS_METHOD_COUNT / 8] = 0),
            ("records that cannot be read", false, |s, _| s.tables.classes[17 + CLASS_METHODS / 8] = 8),
            ("a class made while the game runs", false, |s, _| {
                s.tables.classes[17 + CLASS_KIND / 8] = 0x8000_0000 << 32;
            }),
            ("the class before it", false, |_, c| c.Rbx -= 1),
            ("a class of no program", false, |_, c| c.Rbx = 6),
            ("a class between two programs", false, |_, c| c.Rbx = 2),
            ("a program that cannot be read", false, |_, c| c.Rbx = 0),
        ];
        for (what, expected, change) in changes {
            for behind in [bytes_of(0xa0).to_vec(), [bytes_of(0x23), bytes_of(0xa9)].concat()] {
                let mut s = Script::new(2, &behind);
                let (record, mut c) = s.at_the_read(2);
                change(&mut s, &mut c);
                let was = (c.Rip, c.Rbp, s.top());
                assert_eq!(answer_in(BASE, &record, &mut c).is_some(), expected, "{what}");
                assert_eq!((c.Rip, c.Rbp, s.top()) == was, !expected, "{what}: what changes");
            }
        }
    }

    #[test]
    fn only_an_on_word_asks_for_it() {
        for off in [None, Some(""), Some("0"), Some("off"), Some("maybe")] {
            assert!(!wanted(off.map(std::ffi::OsStr::new)), "{off:?}");
        }
        for on in ["1", "on", "true", "yes"] {
            assert!(wanted(Some(std::ffi::OsStr::new(on))), "{on}");
        }
    }

    /// The log's number of the class says whether it is the engine's.
    #[test]
    fn a_class_of_the_engine_and_one_of_a_script_are_told_apart() {
        for class in [0x8000_0001, CLASS] {
            let s = Script::new(2, &bytes_of(0xa0));
            // The engine's table where the image would have it: the class the
            // call means is the second in it too.
            let base = (s.tables.classes.as_ptr() as usize).wrapping_sub(ENGINE_CLASSES);
            let (mut record, mut c) = s.at_the_read(2);
            record.ExceptionAddress = (base + READ) as *mut _;
            c.Rip = (base + READ) as u64;
            c.Rbx = class;
            let call = Answered { place: 8, class: class as u32, name: NAME };
            assert_eq!(answer_in(base, &record, &mut c), Some(call), "{class:#x}");
            assert_eq!((c.Rip, s.top()), ((base + GOES_ON) as u64, 3), "{class:#x}");
        }
    }

    #[test]
    fn answered_calls_leave_each_method_and_doubling_to_the_reporter() {
        let calls = Calls::new();
        let mut script = Script::new(1, &bytes_of(0xa0));
        // The same call twice, then another method at the third call.
        // The fourth is a doubling and the fifth needs no line.
        crate::frame_batch_take::tests::check_deferred(4, || {
            for name in [NAME, NAME, 42, 42, 42] {
                script.tables.methods[2 * 4] = name as usize;
                let (record, mut c) = script.at_the_read(1);
                assert!(calls.answer(BASE, &record, &mut c));
                assert_eq!(c.Rip, (BASE + GOES_ON) as u64);
            }
        }, || calls.report(|call, times| {
            assert_eq!(call.place, 8);
            assert_eq!(call.class, CLASS as u32);
            assert_eq!(call.name, if times <= 2 { NAME } else { 42 });
            say(call, times);
        }));
        assert_eq!(calls.total.load(Ordering::Relaxed), 5);
    }

    #[test]
    fn a_report_skips_a_reserved_line_until_its_count_is_published() {
        let calls = Calls::new();
        calls.next.store(1, Ordering::Relaxed);
        let line = &calls.lines[0];
        line.method.store(0x1234_5678_0000_000a, Ordering::Relaxed);
        calls.report(|_, _| panic!("the place is not written yet"));
        line.place.store(17, Ordering::Relaxed);
        // Publish to the reporter's Acquire swap, as in Calls::answer.
        line.times.store(1, Ordering::Release);
        let mut seen = None;
        calls.report(|call, times| seen = Some((call, times)));
        assert_eq!(seen, Some((Answered { place: 17, class: 0x1234_5678, name: 10 }, 1)));
    }

    #[test]
    fn each_method_is_named_once() {
        let named = Named([const { AtomicU64::new(0) }; 3]);
        assert!(named.is_new(1, 0xa) && !named.is_new(1, 0xa));
        assert!(named.is_new(2, 0xa) && named.is_new(1, 0xb));
        assert!(!named.is_new(2, 0xa) && !named.is_new(1, 0xb) && !named.is_new(1, 0xa));
        assert!(!named.is_new(9, 0xc), "no place is left");
    }

    #[test]
    fn a_class_of_the_engine_is_looked_up_in_the_engines_table() {
        let t = Tables::new(2);
        // The table where the image would have it, with the class second.
        let base = (t.classes.as_ptr() as usize).wrapping_sub(ENGINE_CLASSES);
        let class = |class| named_class(base, 0, class);
        assert_eq!(class(0x8000_0001).map(|class| gives(class, NUMBER)), Some(Some((1, 2, NAME))));
        assert_eq!(class(0x8000_0000).map(|class| gives(class, NUMBER)), Some(None));
        // 0x3630 bytes of classes 0x88 long.
        assert!(class(0x8000_0065).is_some() && class(0x8000_0066).is_none());
        assert_eq!(class(0xc000_0001), None, "one made while the game runs");
    }

    /// Where the title's own instructions point is where the tables are.
    #[test]
    fn the_tables_are_those_the_titles_code_names() {
        let points = |at: usize, end: usize| {
            let code = CODE.iter().find(|(a, _)| *a == at).unwrap().1;
            (at + end).wrapping_add_signed(i32::from_le_bytes(code[end - 4..end].try_into().unwrap()) as isize)
        };
        assert_eq!(points(READ, 14), 0x53f_3510, "the function that is handed the class and the number");
        assert_eq!(points(0x53f_36c9, 9), ENGINE_CLASSES);
        assert_eq!(points(0x3de_2272, 12), ENGINE_CLASSES);
        assert_eq!(ENGINE_CLASS_COUNT, 102);
    }

    #[test]
    fn anything_else_at_the_read_is_left_to_end_the_run() {
        type Change = fn(&mut EXCEPTION_RECORD, &mut CONTEXT, &mut Script);
        let changes: [(&str, bool, Change); 15] = [
            ("the call itself", true, |_, _, _| {}),
            ("an object at a small address", false, |r, c, _| {
                r.ExceptionInformation[1] = 8;
                c.R15 = 8;
            }),
            ("a read of 0 with another object in the register", false, |_, c, _| c.R15 = 0x1000),
            ("a write", false, |r, _, _| r.ExceptionInformation[0] = 1),
            ("another exception", false, |r, _, _| r.ExceptionCode += 1),
            ("no details", false, |r, _, _| r.NumberParameters = 0),
            ("another place", false, |r, c, _| {
                r.ExceptionAddress = (BASE + READ + 3) as *mut _;
                c.Rip += 3;
            }),
            ("reported elsewhere", false, |r, _, _| r.ExceptionAddress = (BASE + READ + 3) as *mut _),
            ("no values at all", false, |_, c, _| c.R14 = 0),
            ("more values than a byte counts", false, |_, c, _| c.R14 = 0x100),
            ("not the stack the register names", false, |_, c, _| c.R13 += 8),
            ("not the step the script's frame keeps", false, |_, _, s| s.next[0] += 2),
            ("an object that is there", false, |_, _, s| s.stack[2] = 0x1_0000),
            ("no script's state in the frame", false, |_, _, s| s.frame[STATE / 8] = 8),
            ("a stack that is not on a boundary of a word", false, |_, _, s| s.state[STATE_TOP / 8] += 4),
        ];
        for (what, expected, change) in changes {
            let mut s = Script::new(2, &bytes_of(0xa0));
            let (mut record, mut c) = s.at_the_read(2);
            change(&mut record, &mut c, &mut s);
            let was = (c.Rip, c.Rbp, s.state[STATE_TOP / 8]);
            assert_eq!(answer_in(BASE, &record, &mut c).is_some(), expected, "{what}");
            assert_eq!((c.Rip, c.Rbp, s.state[STATE_TOP / 8]) == was, !expected, "{what}: what changes");
        }
    }

    /// Every step gone by has its code compared, and that code begins as its
    /// kind of step must: the takers move the stack's top down by one value
    /// or by two, the others write one value and leave through the code that
    /// moves the top up by one.
    #[test]
    fn the_steps_are_those_whose_code_is_compared() {
        let mut numbers = Vec::new();
        for (step, _, code) in STEP_CODE {
            numbers.push(*step);
            let kinds: &[&[u8]] = match does(*step).expect("a step gone by") {
                Does::PutsSmall => &[PUTS_DIGIT, PUTS_MINUS_ONE],
                Does::TestsOne => &[TAKES_ONE],
                Does::ComparesTwo => &[TAKES_TWO, TAKES_TWO_TOO],
            };
            assert!(kinds.contains(code), "{step:#x}");
        }
        let gone_by: Vec<u16> = (0..=0xffffu16).filter(|step| does(*step).is_some()).collect();
        assert_eq!(numbers, gone_by);
        assert_eq!(gone_by.len(), 11 + 6 + 17);

        // lea rcx, [rax-8] and [rax-10h]: one value, two values.
        assert_eq!((TAKES_ONE[7] as i8, TAKES_TWO[7] as i8, TAKES_TWO_TOO[7] as i8), (-8, -0x10, -0x10));
        // Both steps that put a number on the stack jump to the code that
        // moves the top up by 8, and that code to the next step.
        let up = CODE.iter().find(|(at, _)| *at == 0x3de_7099).unwrap().1;
        assert_eq!(up[..5], [0x49, 0x83, 0x45, 0x00, 0x08]);
        for (at, code) in [(0x3de_5525usize, PUTS_DIGIT), (0x3de_50dd, PUTS_MINUS_ONE)] {
            let jump = i32::from_le_bytes(code[12..].try_into().unwrap());
            assert_eq!((code[11], (at + 16).wrapping_add_signed(jump as isize)), (0xe9, 0x3de_7099));
        }
        let jump = |at: usize, end: usize| {
            let code = CODE.iter().find(|(a, _)| *a == at).unwrap().1;
            (at + end).wrapping_add_signed(i32::from_le_bytes(code[end - 4..end].try_into().unwrap()) as isize)
        };
        assert_eq!(jump(0x3de_7099, 10), 0x3de_9625);
        assert_eq!(jump(GOES_ON, 12), 0x3de_9625);
        assert_eq!(jump(GOES_ON, 7), STEPS, "the table the next step is looked up in");
        // Behind a method of the engine that gave nothing back: je GOES_ON.
        assert_eq!(0x3de_5e0d + 11 + 0x2f, GOES_ON);
    }

    #[test]
    fn other_code_or_another_table_at_any_place_is_found() {
        let holds_all = |_: usize, _: &[u8]| true;
        assert_eq!(other_code(BASE, holds_all), None);
        let mut places: Vec<usize> = CODE.iter().map(|(at, _)| *at).collect();
        places.extend(STEP_CODE.iter().flat_map(|(step, code_at, _)| [STEPS + usize::from(*step) * 8, *code_at]));
        places.sort_unstable();
        places.dedup();
        assert_eq!(places.len(), 22 + 34 + 24);
        for other in places {
            assert_eq!(other_code(BASE, |rva, _| rva != other), Some(other), "{other:#x}");
        }
        // A table entry is compared with the address in this image.
        let entry = STEPS + 0xa0 * 8;
        let moved = |rva: usize, code: &[u8]| rva != entry || code == (BASE + 0x1000 + 0x3de_4b57).to_le_bytes();
        assert_eq!(other_code(BASE, moved), Some(entry));
        assert_eq!(other_code(BASE + 0x1000, moved), None);
    }

    #[test]
    fn a_crash_report_says_what_was_answered_before() {
        assert_eq!(note_of(0), None);
        assert!(note_of(3).is_some_and(|n| n.contains(" 3 call(s)")));
    }

    #[test]
    fn another_build_or_other_code_is_not_installed() {
        static SHORT: [u8; 0x1000] = [0; 0x1000];
        // SAFETY: a readable static mapping too short to pass the first code check.
        unsafe {
            compare_and_set("0000", SHORT.as_ptr() as usize, SHORT.len());
            assert!(IMAGE.get().is_none());
            compare_and_set(BUILD, SHORT.as_ptr() as usize, SHORT.len());
            assert!(IMAGE.get().is_none());
        }
    }
}
