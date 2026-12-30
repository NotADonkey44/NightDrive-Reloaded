//! Stops a build for newer processors on one that lacks what it was built with, before Rust's
//! `main` and the C and C++ initializers run, and says what is missing. TLS callbacks run
//! ahead of it. A Windows MSVC build with AVX has it (`main.rs`); the ordinary build, one for
//! x86-64-v2 and one with single features but no AVX don't.
//!
//! It is complete for `-C target-cpu=x86-64-v3` and `znver5`, the two that
//! `tools/pgo_windows.py` builds. Any other build with AVX, `native` too, is checked only for
//! the features in the table below: it can pass here and still lack one that isn't in it
//! (`avx512fp16` of `sapphirerapids`).
//!
//! Without it such a build ends with `0xC000001D` (invalid instruction) wherever the first
//! of these instructions is, often long after the start and without a word in the log.
//!
//! It is assembly, called by the C runtime ahead of Rust's `main`: the compiler may use every
//! instruction it was allowed in any Rust function, this one's checks too, and takes
//! `is_x86_feature_detected!` of such a feature for true without asking the processor.
//!
//! Of the features in the table, those are asked for that the compiler was told to use
//! (`cfg(target_feature)`), so these can't differ from the build.

/// The words of [`larp_cpu_guard_probe`], in its order. One the processor doesn't have is 0.
#[derive(Clone, Copy)]
#[repr(u8)]
enum Word {
    L1Ecx,
    L7Ebx,
    L7Ecx,
    L7Edx,
    L71Eax,
    LD1Eax,
    E1Ecx,
}
const WORDS: usize = 7;

/// The registers Windows has to save for a feature, as bits of XCR0.
type State = u16;
const ANY: State = 0;
const YMM: State = 0x06;
const ZMM: State = 0xE6;

const NAME: usize = 20;

/// One feature: its name for the message, and the bit that says it is there.
#[derive(Clone, Copy)]
#[repr(C)]
struct Row {
    name: [u8; NAME],
    state: State,
    word: Word,
    bit: u8,
}

const fn row(name: &str, word: Word, bit: u8, state: State) -> Row {
    let text = name.as_bytes();
    // With a NUL behind it.
    assert!(text.len() < NAME && bit < 32);
    let mut name = [0; NAME];
    let mut i = 0;
    while i < text.len() {
        name[i] = text[i];
        i += 1;
    }
    Row { name, state, word, bit }
}

macro_rules! features {
    ($($name:tt $word:ident $bit:literal $state:ident)*) => {
        /// Every feature that is asked about, and whether this build was made with it.
        const FEATURES: &[(Row, bool)] =
            &[$((row($name, Word::$word, $bit, $state), cfg!(target_feature = $name))),*];

        /// What the standard library finds, in the same order.
        #[cfg(test)]
        fn found_by_std() -> Vec<(&'static str, bool)> {
            vec![$(($name, std::arch::is_x86_feature_detected!($name))),*]
        }
    };
}

// What `rustc --print cfg` names for x86-64-v3 and znver5. Not in it: `fxsr`, `sse` and
// `sse2`, which every x86-64 processor has, and `xsaves`, which only Windows itself can use.
features! {
    "sse3" L1Ecx 0 ANY
    "pclmulqdq" L1Ecx 1 ANY
    "ssse3" L1Ecx 9 ANY
    "fma" L1Ecx 12 YMM
    "cmpxchg16b" L1Ecx 13 ANY
    "sse4.1" L1Ecx 19 ANY
    "sse4.2" L1Ecx 20 ANY
    "movbe" L1Ecx 22 ANY
    "popcnt" L1Ecx 23 ANY
    "aes" L1Ecx 25 ANY
    "xsave" L1Ecx 26 YMM
    "avx" L1Ecx 28 YMM
    "f16c" L1Ecx 29 YMM
    "rdrand" L1Ecx 30 ANY
    "bmi1" L7Ebx 3 ANY
    "avx2" L7Ebx 5 YMM
    "bmi2" L7Ebx 8 ANY
    "avx512f" L7Ebx 16 ZMM
    "avx512dq" L7Ebx 17 ZMM
    "rdseed" L7Ebx 18 ANY
    "adx" L7Ebx 19 ANY
    "avx512ifma" L7Ebx 21 ZMM
    "avx512cd" L7Ebx 28 ZMM
    "sha" L7Ebx 29 ANY
    "avx512bw" L7Ebx 30 ZMM
    "avx512vl" L7Ebx 31 ZMM
    "avx512vbmi" L7Ecx 1 ZMM
    "avx512vbmi2" L7Ecx 6 ZMM
    "gfni" L7Ecx 8 ANY
    "vaes" L7Ecx 9 YMM
    "vpclmulqdq" L7Ecx 10 YMM
    "avx512vnni" L7Ecx 11 ZMM
    "avx512bitalg" L7Ecx 12 ZMM
    "avx512vpopcntdq" L7Ecx 14 ZMM
    "avx512vp2intersect" L7Edx 8 ZMM
    "avxvnni" L71Eax 4 YMM
    "avx512bf16" L71Eax 5 ZMM
    "xsaveopt" LD1Eax 0 YMM
    "xsavec" LD1Eax 1 YMM
    "lzcnt" E1Ecx 5 ANY
    "sse4a" E1Ecx 6 ANY
}

const NEEDED: usize = {
    let (mut n, mut i) = (0, 0);
    while i < FEATURES.len() {
        n += FEATURES[i].1 as usize;
        i += 1;
    }
    n
};

/// The features this build was made with.
static ROWS: [Row; NEEDED] = {
    let mut rows = [FEATURES[0].0; NEEDED];
    let (mut n, mut i) = (0, 0);
    while i < FEATURES.len() {
        if FEATURES[i].1 {
            rows[n] = FEATURES[i].0;
            n += 1;
        }
        i += 1;
    }
    rows
};

const HEADER_TEXT: &str = "This build of LarpCity does not run on the processor of this PC.\r\n\r\nMissing: ";
const FOOTER_TEXT: &str = ".\r\n\r\nPlease use the ordinary build of LarpCity.\r\n\0";
static HEADER: [u8; HEADER_TEXT.len()] = *HEADER_TEXT.as_bytes().first_chunk().unwrap();
static FOOTER: [u8; FOOTER_TEXT.len()] = *FOOTER_TEXT.as_bytes().first_chunk().unwrap();
static TITLE: [u8; 9] = *b"LarpCity\0";
static NO_MESSAGEBOX: [u8; 19] = *b"LARP_NO_MESSAGEBOX\0";

/// The code the program ends with ("PCON" in its bytes).
const EXIT_CODE: u32 = 0x4E4F_4350;

const TEXT: usize = 1024;
// All names, each with the two characters between them, fit with the rest.
const _: () = assert!(HEADER_TEXT.len() + FEATURES.len() * (NAME + 1) + FOOTER_TEXT.len() <= TEXT);

core::arch::global_asm!(
    ".text",
    // fn larp_cpu_guard_probe(words: *mut [u32; WORDS]) -> u64: the features the processor
    // names, and XCR0 (0 where Windows doesn't use XSAVE).
    ".p2align 4",
    ".globl larp_cpu_guard_probe",
    "larp_cpu_guard_probe:",
    ".seh_proc larp_cpu_guard_probe",
    "push rbx",
    ".seh_pushreg rbx",
    ".seh_endprologue",
    "mov r8, rcx",
    "xor eax, eax",
    "mov qword ptr [r8], rax",
    "mov qword ptr [r8 + 8], rax",
    "mov qword ptr [r8 + 16], rax",
    "mov dword ptr [r8 + 24], eax",
    "xor r11d, r11d",
    "xor ecx, ecx",
    "cpuid",
    "mov r9d, eax",
    "cmp r9d, 1",
    "jb 2f",
    "mov eax, 1",
    "xor ecx, ecx",
    "cpuid",
    "mov dword ptr [r8], ecx",
    "bt ecx, 27", // OSXSAVE
    "jnc 5f",
    "xor ecx, ecx",
    "xgetbv",
    "mov r11d, eax",
    "5:",
    "cmp r9d, 7",
    "jb 2f",
    "mov eax, 7",
    "xor ecx, ecx",
    "cpuid",
    "mov dword ptr [r8 + 4], ebx",
    "mov dword ptr [r8 + 8], ecx",
    "mov dword ptr [r8 + 12], edx",
    "test eax, eax", // The highest subleaf.
    "jz 3f",
    "mov eax, 7",
    "mov ecx, 1",
    "cpuid",
    "mov dword ptr [r8 + 16], eax",
    "3:",
    "cmp r9d, 0xD",
    "jb 2f",
    "mov eax, 0xD",
    "mov ecx, 1",
    "cpuid",
    "mov dword ptr [r8 + 20], eax",
    "2:",
    "mov eax, 0x80000000",
    "xor ecx, ecx",
    "cpuid",
    "cmp eax, 0x80000001",
    "jb 4f",
    "mov eax, 0x80000001",
    "xor ecx, ecx",
    "cpuid",
    "mov dword ptr [r8 + 24], ecx",
    "4:",
    "mov rax, r11",
    "pop rbx",
    "ret",
    ".seh_endproc",
    // fn larp_cpu_guard_missing(words, xcr0, rows, count, out) -> end: writes the names of
    // the rows that are not there, with ", " between them and a NUL behind.
    ".p2align 4",
    ".globl larp_cpu_guard_missing",
    "larp_cpu_guard_missing:",
    "mov rax, qword ptr [rsp + 40]",
    "2:",
    "test r9, r9",
    "jz 7f",
    "movzx r10d, byte ptr [r8 + {word}]",
    "mov r10d, dword ptr [rcx + r10 * 4]",
    "movzx r11d, byte ptr [r8 + {bit}]",
    "bt r10d, r11d",
    "jnc 3f",
    "movzx r10d, word ptr [r8 + {state}]",
    "mov r11d, r10d",
    "and r11d, edx",
    "cmp r11d, r10d",
    "je 6f",
    "3:",
    "mov r10, r8",
    "4:",
    "movzx r11d, byte ptr [r10]",
    "test r11d, r11d",
    "jz 5f",
    "mov byte ptr [rax], r11b",
    "inc r10",
    "inc rax",
    "jmp 4b",
    "5:",
    "mov word ptr [rax], 0x202C", // ", "
    "add rax, 2",
    "6:",
    "add r8, {row}",
    "dec r9",
    "jmp 2b",
    "7:",
    "cmp rax, qword ptr [rsp + 40]",
    "je 8f",
    "sub rax, 2",
    "8:",
    "mov byte ptr [rax], 0",
    "ret",
    word = const std::mem::offset_of!(Row, word),
    bit = const std::mem::offset_of!(Row, bit),
    state = const std::mem::offset_of!(Row, state),
    row = const size_of::<Row>(),
);

// SAFETY: the declarations of the Windows SDK. The assembly below passes them static texts
// with their NUL, a buffer with its length, and handles that Windows gave it.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> isize;
    fn WriteFile(file: isize, buf: *const u8, len: u32, written: *mut u32, overlapped: *mut u8) -> i32;
    fn GetEnvironmentVariableA(name: *const u8, buf: *mut u8, len: u32) -> u32;
    fn ExitProcess(code: u32) -> !;
}
// SAFETY: as above.
#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxA(owner: isize, text: *const u8, caption: *const u8, kind: u32) -> i32;
}

// The stack: 32 bytes for the called functions, the fifth argument, the count that
// `WriteFile` writes (40), the words (48), the text (80), and 8 to keep it aligned by 16.
core::arch::global_asm!(
    ".text",
    ".p2align 4",
    ".globl larp_cpu_guard_entry",
    "larp_cpu_guard_entry:",
    ".seh_proc larp_cpu_guard_entry",
    "push rsi",
    ".seh_pushreg rsi",
    "push rdi",
    ".seh_pushreg rdi",
    "sub rsp, {frame}",
    ".seh_stackalloc {frame}",
    ".seh_endprologue",
    "lea rcx, [rsp + 48]",
    "call larp_cpu_guard_probe",
    "lea rcx, [rsp + 48]",
    "mov rdx, rax",
    "lea r8, [rip + {rows}]",
    "mov r9d, {needed}",
    "lea rsi, [rsp + 80 + {header_len}]",
    "mov qword ptr [rsp + 32], rsi",
    "call larp_cpu_guard_missing",
    "cmp rax, rsi",
    "je 9f",
    // The rest of the text around the names.
    "mov rdi, rax",
    "lea rsi, [rip + {footer}]",
    "mov ecx, {footer_len}",
    "rep movsb",
    "lea r8, [rdi - 1]",
    "lea rdi, [rsp + 80]",
    "sub r8, rdi",
    "lea rsi, [rip + {header}]",
    "mov ecx, {header_len}",
    "rep movsb",
    "lea rsi, [rsp + 80]",
    "mov edi, r8d",
    "mov ecx, 0xFFFFFFF4", // STD_ERROR_HANDLE
    "call {get_std_handle}",
    "lea rcx, [rax - 1]", // Neither 0 nor -1.
    "cmp rcx, -2",
    "jae 2f",
    "mov rcx, rax",
    "mov rdx, rsi",
    "mov r8d, edi",
    "lea r9, [rsp + 40]",
    "mov qword ptr [rsp + 32], 0",
    "call {write_file}",
    "2:",
    "lea rcx, [rip + {no_box}]",
    "xor edx, edx",
    "xor r8d, r8d",
    "call {get_env}",
    "test eax, eax",
    "jnz 3f",
    "xor ecx, ecx",
    "mov rdx, rsi",
    "lea r8, [rip + {title}]",
    "mov r9d, 0x10", // MB_ICONERROR
    "call {message_box}",
    "3:",
    "mov ecx, {exit_code}",
    "call {exit_process}",
    "int3",
    "9:",
    "xor eax, eax",
    "add rsp, {frame}",
    "pop rdi",
    "pop rsi",
    "ret",
    ".seh_endproc",
    frame = const 80 + TEXT + 8,
    rows = sym ROWS,
    needed = const NEEDED,
    header = sym HEADER,
    header_len = const HEADER_TEXT.len(),
    footer = sym FOOTER,
    footer_len = const FOOTER_TEXT.len(),
    no_box = sym NO_MESSAGEBOX,
    title = sym TITLE,
    exit_code = const EXIT_CODE,
    get_std_handle = sym GetStdHandle,
    write_file = sym WriteFile,
    get_env = sym GetEnvironmentVariableA,
    message_box = sym MessageBoxA,
    exit_process = sym ExitProcess,
);
// The words fit between the count and the text, and no page of the stack is skipped.
const _: () = assert!(48 + WORDS * 4 <= 80 && 80 + TEXT + 8 < 4096);

// SAFETY: defined in the assembly above, with the signature the C runtime calls.
unsafe extern "C" {
    fn larp_cpu_guard_entry() -> i32;
}

/// The first of the C runtime's own initializers; one that returns 0 lets the start go on.
#[used]
// SAFETY: the section holds pointers of this type, which the C runtime calls once.
#[unsafe(link_section = ".CRT$XIAA")]
static CPU_GUARD: unsafe extern "C" fn() -> i32 = larp_cpu_guard_entry;

#[cfg(test)]
mod tests {
    use super::*;

    // SAFETY: defined in the assembly above. `words` has `WORDS` words, `rows` `count` rows,
    // and `out` room for their names with two characters each and a NUL.
    unsafe extern "win64" {
        fn larp_cpu_guard_probe(words: *mut u32) -> u64;
        fn larp_cpu_guard_missing(words: *const u32, xcr0: u64, rows: *const Row, count: usize, out: *mut u8) -> *mut u8;
    }

    fn all() -> Vec<Row> {
        FEATURES.iter().map(|(row, _)| *row).collect()
    }

    fn name(row: &Row) -> &str {
        str::from_utf8(&row.name).unwrap().trim_end_matches('\0')
    }

    fn missing(rows: &[Row], words: [u32; WORDS], xcr0: u64) -> String {
        let mut out = vec![0xAA; rows.len() * (NAME + 2) + 1];
        // SAFETY: as declared, with the lengths taken from the slices.
        let end = unsafe { larp_cpu_guard_missing(words.as_ptr(), xcr0, rows.as_ptr(), rows.len(), out.as_mut_ptr()) };
        let len = end as usize - out.as_ptr() as usize;
        assert_eq!(out[len], 0);
        out.truncate(len);
        String::from_utf8(out).unwrap()
    }

    /// The words of a processor with every feature but these.
    fn without(names: &[&str]) -> [u32; WORDS] {
        let mut words = [u32::MAX; WORDS];
        for row in all().iter().filter(|row| names.contains(&name(row))) {
            words[row.word as usize] &= !(1 << row.bit);
        }
        words
    }

    #[test]
    fn this_processor_has_what_the_standard_library_finds() {
        let mut words = [0xDEAD_BEEF; WORDS];
        // SAFETY: as declared.
        let xcr0 = unsafe { larp_cpu_guard_probe(words.as_mut_ptr()) };
        let (rows, found) = (all(), found_by_std());
        assert_eq!(rows.len(), found.len());
        for (row, (feature, found)) in rows.iter().zip(found) {
            assert_eq!(name(row), feature);
            assert_eq!(missing(&[*row], words, xcr0).is_empty(), found, "{feature}");
        }
    }

    #[test]
    fn each_feature_is_told_by_its_own_bit() {
        assert_eq!(missing(&all(), [u32::MAX; WORDS], 0xE7), "");
        for row in &all() {
            assert_eq!(missing(&all(), without(&[name(row)]), 0xE7), name(row));
        }
        let names: Vec<_> = FEATURES.iter().map(|(row, _)| name(row)).collect();
        assert_eq!(missing(&all(), [0; WORDS], 0xE7), names.join(", "));
    }

    /// A Zen 4 has AVX-512 and still not everything a build for Zen 5 uses.
    #[test]
    fn what_a_zen_4_lacks_of_a_zen_5_is_named() {
        let zen4 = without(&["avxvnni", "avx512vp2intersect"]);
        assert_eq!(missing(&all(), zen4, 0xE7), "avx512vp2intersect, avxvnni");
    }

    /// Registers that Windows doesn't save can't be used, whatever the processor has.
    #[test]
    fn registers_windows_does_not_save_count_as_missing() {
        for xcr0 in [0u64, 0x3, 0x7, 0x67, 0xE7] {
            let expected: Vec<_> = FEATURES
                .iter()
                .filter(|(row, _)| u64::from(row.state) & xcr0 != u64::from(row.state))
                .map(|(row, _)| name(row))
                .collect();
            assert_eq!(missing(&all(), [u32::MAX; WORDS], xcr0), expected.join(", "), "{xcr0:#x}");
        }
        assert!(missing(&all(), [u32::MAX; WORDS], 0x7).starts_with("avx512f, "));
    }

    /// This test program has the guard as well and got past it.
    #[test]
    fn the_build_asks_for_what_it_was_made_with() {
        let made_with: Vec<_> = FEATURES.iter().filter(|(_, with)| *with).map(|(row, _)| name(row)).collect();
        assert_eq!(ROWS.iter().map(name).collect::<Vec<_>>(), made_with);
        assert_eq!(cfg!(target_feature = "avx2"), made_with.contains(&"avx2"));
    }
}
