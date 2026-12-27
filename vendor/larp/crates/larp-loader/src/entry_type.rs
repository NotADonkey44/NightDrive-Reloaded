//! An entry of a game pack that has no type in any of the title's tables
//! (build 1.0.2.1): the title's own "no type" for an answer, in place of the
//! read of address 0xe at `+0x56edab` that ends the run.
//!
//! The getter at `+0x56ed70` gives an entry's type, one byte. It asks three
//! tables of the pack in turn; it compares the first two answers with null
//! and reads the third unchecked (`mov al, [rax+0xe]`).
//!
//! The title has a "no type" of its own, 0xff, and the readers of the type in
//! [`READERS`] take it:
//!
//! - The two that register or list entries (`+0x258e220`, `+0x258fb20`) hand
//!   the type to `+0x55aec90`, whose first compare is with 0xff and whose
//!   answer then is null. On null the first stores its "no handle" and
//!   leaves, the second goes on to the next entry.
//! - The two searches by name (`+0x56ec70`, `+0x56f130`) compare the type with
//!   the one asked for.
//! - The search by text (`+0x28cd5b0`) has a case for 0xff.
//!
//! Registering has three callers. The two that walk the entries of a pack
//! skip "no handle" or do not look at it. The third registers the pack itself
//! and makes an array index of the handle: "no handle" there would be a write
//! in front of the array. That call, and any reader not listed, is left as the
//! title has it.
//!
//! Nothing of the title's code changes: the vectored handler
//! (`crash::handler`) asks [`answer`] about an access violation, and only this
//! one read, with these callers on the stack, is answered.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, GetLastError};
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};

use crate::crash::read_usize_if_readable;
use crate::frame_batch_take::LastErrorOnExit;

const SWITCH: &str = "LARP_ENTRY_TYPE_GUARD";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The unchecked read, `mov al, [rax+0xe]`, and what follows it, where the
/// getter's other two answers go too: `movzx eax, al`, then the end of its
/// frame (`add rsp, 0x28; pop rdi; pop rsi; ret`).
const READ: usize = 0x56_edab;
const RESUME: usize = 0x56_edae;
const READ_BYTES: [u8; 13] = [0x8a, 0x40, 0x0e, 0x0f, 0xb6, 0xc0, 0x48, 0x83, 0xc4, 0x28, 0x5f, 0x5e, 0xc3];
/// The type's place in the third table's record.
const FIELD: usize = 0xe;
/// The title's own "no type".
const NO_TYPE: u64 = 0xff;

/// Where the getter's return address lies above `rsp` at the read: its frame
/// (0x28) and two registers.
const READER_AT: usize = 0x38;
/// Where the return address of `+0x258e220` lies when it is the reader: the
/// getter's return address, its frame (0x48) and eight registers further up.
const REGISTRANT_AT: usize = READER_AT + 8 + 0x48 + 8 * 8;

/// `+0x258e220` behind its call of the getter.
const REGISTERS: usize = 0x258_e252;
/// Its two callers that walk the entries of a pack, behind the call.
const WALKS: [usize; 2] = [0x1de_f358, 0x1de_f3d3];
/// The other readers that take "no type", each behind its call of the getter.
const READERS: [usize; 6] = [0x258_fc01, 0x56_ecf2, 0x56_ed49, 0x56_f212, 0x56_f234, 0x28c_d645];

/// The mapped image of [`BUILD`]; 0: none, or switched off.
static BASE: AtomicUsize = AtomicUsize::new(0);
static SAID: AtomicBool = AtomicBool::new(false);

/// Answers "no type" from now on in the image at `base`, whose original
/// BLAKE3 is `hash`, unless `LARP_ENTRY_TYPE_GUARD=0`. Call before the title
/// runs, with the image mapped.
pub fn install(hash: &str, base: usize) {
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("entry types: an entry of a game pack with no type ends the title ({SWITCH}=0)");
        return;
    }
    if hash != BUILD {
        tracing::debug!("entry types: another build; an entry of a game pack with no type ends it");
        return;
    }
    // SAFETY: code inside the mapped image of the build the offsets are for;
    // only read.
    let found = unsafe { std::slice::from_raw_parts((base + READ) as *const u8, READ_BYTES.len()) };
    if found != READ_BYTES {
        tracing::warn!(
            "entry types: the code at title+{READ:#x} is not the code expected; an entry of a game pack with no type ends the title"
        );
        return;
    }
    BASE.store(base, Ordering::Release);
}

/// Whether the exception was the unchecked read for a reader that takes "no
/// type". `context` then goes on behind the read with that answer.
///
/// `record` and `context` are those of an exception being dispatched on this
/// thread.
pub(crate) fn answer(record: &EXCEPTION_RECORD, context: &mut CONTEXT) -> bool {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || !answer_in(base, record, context) {
        return false;
    }
    if !SAID.swap(true, Ordering::Relaxed) {
        say(context.Rsi as u16);
    }
    true
}

/// [`answer`] in the image at `base`.
fn answer_in(base: usize, record: &EXCEPTION_RECORD, context: &mut CONTEXT) -> bool {
    let null_field_read = record.ExceptionCode == EXCEPTION_ACCESS_VIOLATION
        && record.NumberParameters >= 2
        && record.ExceptionInformation[..2] == [0, FIELD]
        && record.ExceptionAddress as usize == base + READ
        && context.Rip as usize == base + READ
        && context.Rax == 0;
    if !null_field_read || !reader_takes_no_type(base, context.Rsp as usize) {
        return false;
    }
    context.Rax = NO_TYPE;
    context.Rip = (base + RESUME) as u64;
    true
}

/// Whether the getter whose frame starts at `rsp` was called by a reader that
/// takes "no type".
fn reader_takes_no_type(base: usize, rsp: usize) -> bool {
    let returns_to = |at: usize| {
        let address = rsp.checked_add(at).and_then(read_usize_if_readable)?;
        address.checked_sub(base)
    };
    match returns_to(READER_AT) {
        Some(REGISTERS) => returns_to(REGISTRANT_AT).is_some_and(|walk| WALKS.contains(&walk)),
        Some(reader) => READERS.contains(&reader),
        None => false,
    }
}

/// Tells of the first entry passed over. The title goes on behind this, so its
/// thread's last error stays what it was.
#[cold]
fn say(entry: u16) {
    // SAFETY: reads the calling thread's own value.
    let _last_error = unsafe { LastErrorOnExit(GetLastError()) };
    tracing::warn!(
        "entry types: entry {entry} of a game pack has no type in any of the title's tables; it is passed over, where the title would end at title+{READ:#x} (said once). `larp.exe check-files` looks for damaged game files"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: usize = 0x1_4000_0000;

    /// The stack at the read: the getter's return address, and that of
    /// `+0x258e220` where it is the reader.
    fn stack(reader: usize, registrant: usize) -> [usize; 32] {
        let mut words = [0x5555; 32];
        words[READER_AT / 8] = reader;
        words[REGISTRANT_AT / 8] = registrant;
        words
    }

    fn fault() -> EXCEPTION_RECORD {
        // SAFETY: integers, a pointer and an array of integers.
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_ACCESS_VIOLATION;
        record.ExceptionAddress = (IMAGE + READ) as *mut _;
        record.NumberParameters = 2;
        record.ExceptionInformation[1] = 0xe;
        record
    }

    fn at_the_read(stack: &[usize; 32]) -> CONTEXT {
        // SAFETY: integers and arrays of integers.
        let mut context: CONTEXT = unsafe { std::mem::zeroed() };
        context.Rip = (IMAGE + READ) as u64;
        context.Rsp = stack.as_ptr() as u64;
        context
    }

    /// The type the getter goes on with, if the read was answered.
    fn answered(reader: usize, registrant: usize) -> Option<u64> {
        let stack = stack(reader, registrant);
        let mut context = at_the_read(&stack);
        if !answer_in(IMAGE, &fault(), &mut context) {
            assert_eq!((context.Rip, context.Rax), ((IMAGE + READ) as u64, 0), "changed without an answer");
            return None;
        }
        assert_eq!(context.Rip, (IMAGE + 0x56_edae) as u64);
        Some(context.Rax)
    }

    /// Each expected value is what the title's code has behind its call.
    #[test]
    fn each_reader_that_takes_no_type_is_answered() {
        for walk in [0x1de_f358, 0x1de_f3d3] {
            assert_eq!(answered(IMAGE + 0x258_e252, IMAGE + walk), Some(0xff), "{walk:#x}");
        }
        for reader in [0x258_fc01, 0x56_ecf2, 0x56_ed49, 0x56_f212, 0x56_f234, 0x28c_d645] {
            assert_eq!(answered(IMAGE + reader, 0), Some(0xff), "{reader:#x}");
        }
    }

    #[test]
    fn registering_the_pack_itself_is_left_alone() {
        // Behind the third call of the registration, whose handle becomes an
        // array index.
        assert_eq!(answered(IMAGE + 0x258_e252, IMAGE + 0x1de_eaef), None);
        assert_eq!(answered(IMAGE + 0x258_e252, IMAGE + 0x1de_f3ce), None, "the call, not behind it");
        // A walk's address where the reader is another one says nothing.
        assert_eq!(answered(IMAGE + 0x103_38a3, IMAGE + 0x1de_f3d3), None, "a reader not checked");
        assert_eq!(answered(0x258_fc01, 0), None, "not in the image");
    }

    #[test]
    fn only_the_unchecked_read_of_a_null_answer_counts() {
        let stack = stack(IMAGE + 0x258_fc01, 0);
        type Change = fn(&mut EXCEPTION_RECORD, &mut CONTEXT);
        let changes: [(&str, bool, Change); 8] = [
            ("the read itself", true, |_, _| {}),
            ("a write", false, |r, _| r.ExceptionInformation[0] = 1),
            ("another field", false, |r, _| r.ExceptionInformation[1] = 0xf),
            ("another exception", false, |r, _| r.ExceptionCode += 1),
            ("no details", false, |r, _| r.NumberParameters = 0),
            ("a record that is there", false, |_, c| c.Rax = 0x1000),
            ("reported elsewhere", false, |r, _| r.ExceptionAddress = (IMAGE + READ + 3) as *mut _),
            ("run elsewhere", false, |_, c| c.Rip += 3),
        ];
        for (what, expected, change) in changes {
            let (mut record, mut context) = (fault(), at_the_read(&stack));
            change(&mut record, &mut context);
            assert_eq!(answer_in(IMAGE, &record, &mut context), expected, "{what}");
        }
        // A stack that cannot be read is no reader.
        let mut context = at_the_read(&stack);
        context.Rsp = 0x10;
        assert!(!answer_in(IMAGE, &fault(), &mut context));
    }

    /// The frames of the title's getter and of its registration, run: the
    /// return addresses lie where the handler looks for them, and the thread
    /// goes on with 0xff.
    #[test]
    fn a_real_read_goes_on_with_no_type() {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            AddVectoredExceptionHandler, EXCEPTION_POINTERS, RemoveVectoredExceptionHandler,
        };
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_NOACCESS, VirtualAlloc, VirtualFree,
        };

        static TEST_BASE: AtomicUsize = AtomicUsize::new(0);
        static ANSWERS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
            // SAFETY: the system's record and context for this exception.
            let done = unsafe {
                answer_in(TEST_BASE.load(Ordering::Acquire), &*(*info).ExceptionRecord, &mut *(*info).ContextRecord)
            };
            ANSWERS.fetch_add(usize::from(done), Ordering::Relaxed);
            if done { -1 } else { 0 }
        }

        const SIZE: usize = 0x290_0000;
        // SAFETY: address space of ours, released below.
        let base = unsafe { VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS) } as usize;
        assert_ne!(base, 0, "no address space");
        let place = |at: usize, code: &[u8]| {
            assert!(at + code.len() <= SIZE);
            // SAFETY: inside the reservation; the pages are ours to write.
            unsafe {
                assert!(!VirtualAlloc((base + at) as *const _, code.len(), MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
                std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len());
            }
        };
        let call = |at: usize, to: usize| {
            let mut code = [0xe8; 5];
            code[1..].copy_from_slice(&(to.wrapping_sub(at + 5) as u32).to_le_bytes());
            place(at, &code);
        };
        // sub rsp, 28h | call | add rsp, 28h; ret
        place(0x1de_f3ca, &[0x48, 0x83, 0xec, 0x28]);
        call(0x1de_f3ce, 0x258_e220);
        place(0x1de_f3d3, &[0x48, 0x83, 0xc4, 0x28, 0xc3]);
        // The registration's own prologue, nops up to the call of the getter,
        // its result returned.
        place(
            0x258_e220,
            &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x48],
        );
        place(0x258_e230, &[0x90; 0x1d]);
        call(0x258_e24d, 0x56_ed70);
        place(
            0x258_e252,
            &[0x48, 0x83, 0xc4, 0x48, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0xc3],
        );
        // The getter's prologue, nops, the third table's null and the read.
        place(0x56_ed70, &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28]);
        place(0x56_ed76, &[0x90; 0x30]);
        call(0x56_eda6, 0x28c_d220);
        place(READ, &READ_BYTES);
        // xor eax, eax; ret
        place(0x28c_d220, &[0x31, 0xc0, 0xc3]);

        TEST_BASE.store(base, Ordering::Release);
        // SAFETY: the handler answers this image's read and passes the rest on.
        let added = unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
        assert!(!added.is_null());
        // SAFETY: the code placed above: a function of no arguments that keeps
        // the registers it must.
        let walk: extern "system" fn() -> u32 = unsafe { std::mem::transmute(base + 0x1de_f3ca) };
        let got = walk();
        // SAFETY: the handler added above; the code no longer runs.
        unsafe {
            RemoveVectoredExceptionHandler(added);
            VirtualFree(base as *mut _, 0, MEM_RELEASE);
        }
        assert_eq!(got, 0xff);
        assert_eq!(ANSWERS.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn another_build_or_other_code_is_not_installed() {
        // Another build: its image is not even looked at.
        install("0000", 0x10);
        assert_eq!(BASE.load(Ordering::Acquire), 0);
        // The build's name, but not its code at the read.
        let mut code = READ_BYTES;
        code[2] ^= 1;
        install(BUILD, (code.as_ptr() as usize).wrapping_sub(READ));
        assert_eq!(BASE.load(Ordering::Acquire), 0);
        let code = READ_BYTES;
        let base = (code.as_ptr() as usize).wrapping_sub(READ);
        install(BUILD, base);
        assert_eq!(BASE.swap(0, Ordering::AcqRel), base);
    }
}
