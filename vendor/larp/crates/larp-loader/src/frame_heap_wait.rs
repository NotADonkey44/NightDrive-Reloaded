//! A take from one of the title's frame heaps before the heaps are set up
//! (build 1.0.2.1), which ends the run with `0x80000003` at `+0x31f50` in the
//! first seconds of a start.
//!
//! The title has six frame heaps. Each has a word of two cursors, the top in
//! the upper half and the bottom in the lower, and a take moves one of them
//! with a `lock cmpxchg`. The set-up of the heaps writes the words, then the
//! heaps' addresses, and last a byte that says it is done. A thread that takes
//! before that reads a word of 0: no room. The take then goes the way of a full
//! heap: it takes a lock of its own, stops at an `int3`, and behind the `int3`
//! gives the lock back and tests its cursors again. That way on is for a
//! debugger; without one the `int3` ends the run. The take from the top stops
//! at `+0x31f50`, the take from the bottom at `+0x3202c`.
//!
//! The handler here catches those two breakpoints when the word the take read
//! was 0 and the registers are the take's own. It waits for the set-up, 1 ms at
//! a time for at most [`WAIT_MOST`], and then sends the take through the
//! title's own code behind the `int3`. It does not write the heap's word. It
//! gives the take a word no heap can hold ([`NO_SUCH_WORD`]) and cursors that
//! pass the take's test, so that the title gives its lock back, its
//! `lock cmpxchg` fails, loads the word that is there and starts the take anew.
//! Which take gets which bytes stays with that `lock cmpxchg`. The one value
//! the take worked out from the tables before they were written, its offset in
//! `rbx`, is worked out again as the take's head does it.
//!
//! A heap that is set up and has no room is the title's own matter and breaks
//! as before, as does a take whose set-up does not come within [`WAIT_MOST`].
//! While a thread waits it holds the take's lock, which only the way to these
//! two `int3` takes: another thread that comes there waits for the first.
//!
//! That the title must wait here was found by TrustNo1 (Darner,
//! GPL-3.0-or-later), whose guard goes on at the take's head. This one is our
//! own: it goes through the take's unlock, waits for the whole set-up and
//! knows the take from the bottom too.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{EXCEPTION_BREAKPOINT, GetLastError, NTSTATUS};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, CONTEXT, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
    EXCEPTION_RECORD,
};

use crate::frame_batch_take::{Doublings, LastErrorOnExit};

const SWITCH: &str = "LARP_FRAME_HEAP_WAIT";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// How long a take waits for the set-up. In a start that reaches it the
/// set-up is a few milliseconds away; one that has not come by then is not
/// coming, and the breakpoint goes on.
pub const WAIT_MOST: Duration = Duration::from_secs(10);

/// The title's frame heaps.
const HEAPS: u64 = 6;
/// Per heap: a `u32` the take adds to its offset, the heap's address, its
/// buffers (the first of each [`BUFFER_STRIDE`] bytes is read) and its word.
const OFFSETS: usize = 0x77a_e2a0;
const BASES: usize = 0x77a_e310;
const BUFFERS: usize = 0x77a_e1d0;
const BUFFER_STRIDE: usize = 0x18;
const WORDS: usize = 0x77a_e340;
/// The lock the take holds at its `int3`.
const LOCK: usize = 0x77a_e4a8;
/// The byte the set-up writes 1 to after all the tables above.
const SET_UP: usize = 0x77a_e1c0;

/// The two `int3`, and behind each the title's unlock and jump to its test.
const BREAKS: [usize; 2] = [0x3_1f50, 0x3_202c];
const BEHIND: [usize; 2] = [0x3_1f51, 0x3_202d];

/// The title's code this goes by, compared before the handler is put in.
const CODE: &[(usize, &[u8])] = &[
    // lea rcx, [OFFSETS]; lea rsi, [BASES]
    (0x3_1eb2, &[0x48, 0x8d, 0x0d, 0xe7, 0xc3, 0x77, 0x07, 0x48, 0x8d, 0x35, 0x50, 0xc4, 0x77, 0x07]),
    // mov ebx, [rcx+r12*4]; add rbx, [rsi+r12*8]; lea rcx, [BUFFERS]; mov rdi, rax; lea rax, [r12+r12*2];
    // sub rbx, [rcx+rax*8]; lea rax, [WORDS]; mov r14, [rax+r12*8]
    (
        0x3_1ec6,
        &[
            0x42, 0x8b, 0x1c, 0xa1, 0x4a, 0x03, 0x1c, 0xe6, 0x48, 0x8d, 0x0d, 0xfb, 0xc2, 0x77, 0x07, 0x48, 0x89, 0xc7,
            0x4b, 0x8d, 0x04, 0x64, 0x48, 0x2b, 0x1c, 0xc1, 0x48, 0x8d, 0x05, 0x59, 0xc4, 0x77, 0x07, 0x4e, 0x8b, 0x34,
            0xe0,
        ],
    ),
    // lea rbp, [LOCK]
    (0x3_1efb, &[0x48, 0x8d, 0x2d, 0xa6, 0xc5, 0x77, 0x07]),
    // The take from the top. Its test: cmp r14d, r15d; jle +0x31fa7
    (0x3_1f1e, &[0x45, 0x39, 0xfe, 0x0f, 0x8e, 0x80, 0x00, 0x00, 0x00]),
    // mov rcx, rbp; call lock; int3; mov rcx, rbp; call unlock; jmp +0x31f1e
    (
        0x3_1f48,
        &[
            0x48, 0x89, 0xe9, 0xe8, 0xf0, 0x2b, 0xfd, 0xff, 0xcc, 0x48, 0x89, 0xe9, 0xe8, 0x57, 0xbb, 0xd6, 0x04, 0xeb,
            0xc3,
        ],
    ),
    // mov rax, r15; movsxd rcx, r14d; lea rdx, [WORDS]; shl rax, 20h; or rcx, rax; mov rax, r14;
    // lock cmpxchg [rdx+r12*8], rcx; cmp r14, rax; mov r14, rax; je done; jmp +0x31f02 (the take's head)
    (
        0x3_1fa7,
        &[
            0x4c, 0x89, 0xf8, 0x49, 0x63, 0xce, 0x48, 0x8d, 0x15, 0x8c, 0xc3, 0x77, 0x07, 0x48, 0xc1, 0xe0, 0x20, 0x48,
            0x09, 0xc1, 0x4c, 0x89, 0xf0, 0xf0, 0x4a, 0x0f, 0xb1, 0x0c, 0xe2, 0x49, 0x39, 0xc6, 0x49, 0x89, 0xc6, 0x0f,
            0x84, 0xf4, 0x00, 0x00, 0x00, 0xe9, 0x2d, 0xff, 0xff, 0xff,
        ],
    ),
    // The take from the bottom. Its head: mov rbp, r14; mov ecx, r14d; mov rdx, rbx; mov r8, rdi; mov r13, rsi;
    // shr rbp, 20h
    (
        0x3_1fd5,
        &[0x4c, 0x89, 0xf5, 0x44, 0x89, 0xf1, 0x48, 0x89, 0xda, 0x49, 0x89, 0xf8, 0x49, 0x89, 0xf5, 0x48, 0xc1, 0xed, 0x20],
    ),
    // Its test: cmp esi, ebp; jle +0x3208f
    (0x3_1ff7, &[0x39, 0xee, 0x0f, 0x8e, 0x90, 0x00, 0x00, 0x00]),
    // lea rcx, [LOCK]; call lock; int3; lea rcx, [LOCK]; call unlock; jmp +0x31ff7
    (
        0x3_2020,
        &[
            0x48, 0x8d, 0x0d, 0x81, 0xc4, 0x77, 0x07, 0xe8, 0x14, 0x2b, 0xfd, 0xff, 0xcc, 0x48, 0x8d, 0x0d, 0x74, 0xc4,
            0x77, 0x07, 0xe8, 0x77, 0xba, 0xd6, 0x04, 0xeb, 0xbc,
        ],
    ),
    // mov rax, r14; mov rcx, 0ffffffff00000000h; movsxd r8, esi; lea rdx, [WORDS]; mov rsi, r13; and rax, rcx;
    // or r8, rax; mov rax, r14; lock cmpxchg [rdx+r12*8], r8; cmp r14, rax; mov r14, rax; jne +0x31fd5
    (
        0x3_208f,
        &[
            0x4c, 0x89, 0xf0, 0x48, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x4c, 0x63, 0xc6, 0x48, 0x8d,
            0x15, 0x9a, 0xc2, 0x77, 0x07, 0x4c, 0x89, 0xee, 0x48, 0x21, 0xc8, 0x49, 0x09, 0xc0, 0x4c, 0x89, 0xf0, 0xf0,
            0x4e, 0x0f, 0xb1, 0x04, 0xe2, 0x49, 0x39, 0xc6, 0x49, 0x89, 0xc6, 0x0f, 0x85, 0x11, 0xff, 0xff, 0xff,
        ],
    ),
    // The set-up's last write: mov byte [SET_UP], 1
    (0xcc_88f6, &[0xc6, 0x05, 0xc3, 0x58, 0xae, 0x06, 0x01]),
];

/// A top of 0 over a bottom of 2 GiB less one: the set-up writes a heap's size
/// over a bottom of 0, and every take keeps the bottom at or below the top, so
/// no heap's word is ever this. A take that is given it for the word it read
/// passes its own test and fails its own `lock cmpxchg`.
const NO_SUCH_WORD: u64 = 0x7fff_ffff;

/// Which of the take's two ways stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Take {
    FromTop,
    FromBottom,
}

/// What a look at a heap finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heap {
    /// The set-up has not written it all yet.
    NotSetUp,
    /// Set up, and its word says there is room to try for.
    Ready,
    /// Set up with a word of 0: a heap of no size, or one taken to its last
    /// byte from the top. The title's own matter.
    NoRoom,
}

/// The title's tables and code, as addresses.
#[derive(Debug, Clone, Copy)]
struct Places {
    offsets: usize,
    bases: usize,
    buffers: usize,
    words: usize,
    lock: usize,
    set_up: usize,
    breaks: [usize; 2],
    behind: [usize; 2],
}

impl Places {
    fn of(base: usize) -> Self {
        Self {
            offsets: base + OFFSETS,
            bases: base + BASES,
            buffers: base + BUFFERS,
            words: base + WORDS,
            lock: base + LOCK,
            set_up: base + SET_UP,
            breaks: BREAKS.map(|at| base + at),
            behind: BEHIND.map(|at| base + at),
        }
    }

    /// Whether a breakpoint at `at` with these registers is a take's that read
    /// a word of 0, and which heap it is for. At the first `int3` the take
    /// still has the lock's address in `rbp` and the table of the heaps'
    /// addresses in `rsi`; at the second that table is in `r13` and the top it
    /// read, 0, in `rbp`.
    fn take(&self, at: usize, c: &CONTEXT) -> Option<(Take, usize)> {
        // Reported at the int3 or just past it.
        let stopped_at = |n: usize| at == self.breaks[n] || at == self.breaks[n] + 1;
        let take = if stopped_at(0) && c.Rbp == self.lock as u64 && c.Rsi == self.bases as u64 {
            Take::FromTop
        } else if stopped_at(1) && c.R13 == self.bases as u64 && c.Rbp == 0 {
            Take::FromBottom
        } else {
            return None;
        };
        (c.R14 == 0 && c.R12 < HEAPS).then_some((take, c.R12 as usize))
    }

    /// # Safety
    /// The tables are those of the mapped image, or memory laid out like them,
    /// and `heap` is below [`HEAPS`]. Each word is read as an atomic of its
    /// size: the title writes them from another thread.
    unsafe fn look(&self, heap: usize) -> Heap {
        // SAFETY: by contract, aligned and readable.
        let (set_up, base, word) = unsafe {
            (
                (*(self.set_up as *const AtomicU8)).load(Ordering::Acquire),
                (*((self.bases + heap * 8) as *const AtomicUsize)).load(Ordering::Acquire),
                (*((self.words + heap * 8) as *const AtomicU64)).load(Ordering::Acquire),
            )
        };
        if set_up == 0 || base == 0 {
            Heap::NotSetUp
        } else if word == 0 || word == NO_SUCH_WORD {
            Heap::NoRoom
        } else {
            Heap::Ready
        }
    }

    /// The take's offset as its head works it out: the heap's `u32`, plus its
    /// address, less its first buffer.
    ///
    /// # Safety
    /// As [`Places::look`].
    unsafe fn offset(&self, heap: usize) -> u64 {
        // SAFETY: by contract, aligned and readable.
        let (offset, base, buffer) = unsafe {
            (
                (*((self.offsets + heap * 4) as *const AtomicU32)).load(Ordering::Acquire),
                (*((self.bases + heap * 8) as *const AtomicUsize)).load(Ordering::Acquire),
                (*((self.buffers + heap * BUFFER_STRIDE) as *const AtomicUsize)).load(Ordering::Acquire),
            )
        };
        u64::from(offset).wrapping_add(base as u64).wrapping_sub(buffer as u64)
    }

    /// Sends the take on behind its `int3`: through the unlock, a test that
    /// passes, and a `lock cmpxchg` that fails and loads the heap's word.
    ///
    /// # Safety
    /// As [`Places::look`].
    unsafe fn send_on(&self, take: Take, heap: usize, c: &mut CONTEXT) {
        // SAFETY: forwarded.
        c.Rbx = unsafe { self.offset(heap) };
        c.R14 = NO_SUCH_WORD;
        match take {
            // cmp r14d, r15d; jle
            Take::FromTop => {
                c.R15 = NO_SUCH_WORD;
                c.Rip = self.behind[0] as u64;
            }
            // cmp esi, ebp; jle. The title puts `rsi` back from `r13` before
            // it starts anew, and makes `rbp` from the word it loads.
            Take::FromBottom => {
                c.Rsi = 0;
                c.Rbp = 0;
                c.Rip = self.behind[1] as u64;
            }
        }
    }
}

/// Looks at most `most` long, 1 ms apart, for the set-up to be done. Returns
/// how long it waited and what the last look found.
fn wait_for_set_up(look: &mut dyn FnMut() -> Heap, most: Duration) -> (Duration, Heap) {
    let start = Instant::now();
    wait_for_set_up_with(look, most, || start.elapsed(), std::thread::sleep)
}

/// [`wait_for_set_up`] with the clock and the pause passed in, so that a test
/// needs neither.
fn wait_for_set_up_with(
    look: &mut dyn FnMut() -> Heap,
    most: Duration,
    mut elapsed: impl FnMut() -> Duration,
    mut pause: impl FnMut(Duration),
) -> (Duration, Heap) {
    loop {
        let found = look();
        let waited = elapsed();
        if found != Heap::NotSetUp || waited >= most {
            return (waited, found);
        }
        pause(Duration::from_millis(1));
    }
}

/// How often a take was sent on, and how often the set-up did not come.
struct Counts {
    sent_on: Doublings,
    not_set_up: Doublings,
}

impl Counts {
    const fn new() -> Self {
        Self { sent_on: Doublings::new(), not_set_up: Doublings::new() }
    }

    fn report(&self) {
        self.sent_on.report(|sample, times| {
            let (heap, ms) = (sample >> 32, sample as u32);
            tracing::warn!(
                "frame heaps: a take from heap {heap} came before the title's heaps were set up; it waited {ms} ms for them and goes on ({times} so far, said at each doubling)"
            );
        });
        self.not_set_up.report(|sample, times| {
            let (heap, ms) = (sample >> 32, sample as u32);
            tracing::error!(
                "frame heaps: a take from heap {heap} came before the title's heaps were set up, and the set-up did not come in {ms} ms; the title breaks ({times} so far)"
            );
        });
    }
}

#[cfg(not(test))]
pub(crate) fn report_pending() {
    COUNTS.report();
}

/// Whether the exception was a take before the set-up that now goes on.
///
/// # Safety
/// `places` is as [`Places::look`] asks; `record` and `context` are those of
/// an exception being dispatched on this thread.
unsafe fn answer(
    places: &Places,
    counts: &Counts,
    record: &EXCEPTION_RECORD,
    context: &mut CONTEXT,
    most: Duration,
    wait: impl FnOnce(&mut dyn FnMut() -> Heap, Duration) -> (Duration, Heap),
) -> bool {
    if record.ExceptionCode != EXCEPTION_BREAKPOINT as NTSTATUS {
        return false;
    }
    let Some((take, heap)) = places.take(record.ExceptionAddress as usize, context) else {
        return false;
    };
    // SAFETY: by contract; `heap` is below HEAPS.
    let mut look = || unsafe { places.look(heap) };
    // Set up and no room: not a take that came too early.
    if look() == Heap::NoRoom {
        return false;
    }
    // The wait runs between two of the title's instructions:
    // its thread's last error stays what it was.
    // SAFETY: reads the calling thread's own value.
    let _last_error = unsafe { LastErrorOnExit(GetLastError()) };
    let (waited, found) = wait(&mut look, most);
    // The title still holds its lock. Save the heap (0..6) and elapsed
    // milliseconds together so the reporter cannot mix two takes.
    let sample = ((heap as u64) << 32) | waited.as_millis().min(u32::MAX as u128) as u64;
    match found {
        Heap::NotSetUp => {
            counts.not_set_up.record(sample);
            return false;
        }
        Heap::NoRoom => return false,
        Heap::Ready => {}
    }
    // SAFETY: by contract.
    unsafe { places.send_on(take, heap, context) };
    counts.sent_on.record(sample);
    true
}

/// The image the handler acts for. Set before the handler is registered.
static PLACES: OnceLock<Places> = OnceLock::new();
static COUNTS: Counts = Counts::new();

unsafe extern "system" fn on_break(info: *mut EXCEPTION_POINTERS) -> i32 {
    let Some(places) = PLACES.get() else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    // SAFETY: the system passes the exception being dispatched, with its
    // record and the context of the thread that raised it; the places are
    // those of the image `install` compared, which stays mapped.
    let sent_on = unsafe {
        answer(places, &COUNTS, &*(*info).ExceptionRecord, &mut *(*info).ContextRecord, WAIT_MOST, |look, most| {
            wait_for_set_up(look, most)
        })
    };
    if sent_on { EXCEPTION_CONTINUE_EXECUTION } else { EXCEPTION_CONTINUE_SEARCH }
}

/// The first place in [`CODE`] where `holds` does not find the code expected.
fn other_code(holds: impl Fn(usize, &[u8]) -> bool) -> Option<usize> {
    CODE.iter().find(|(rva, code)| !holds(*rva, code)).map(|(rva, _)| *rva)
}

/// Lets a take that comes before the set-up wait for it, from now on, in the
/// image of `size` bytes mapped at `base`, whose original BLAKE3 is `hash`,
/// unless `LARP_FRAME_HEAP_WAIT=0`. Call before the title runs.
///
/// # Safety
/// The image is mapped at `base` and stays so.
pub unsafe fn install(hash: &str, base: usize, size: usize) {
    const WITHOUT: &str = "a take from a frame heap before the heaps are set up ends the title";
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("frame heaps: {WITHOUT} ({SWITCH}=0)");
        return;
    }
    if hash != BUILD {
        tracing::debug!("frame heaps: another build; {WITHOUT}");
        return;
    }
    let other = other_code(|rva, code| {
        rva.checked_add(code.len()).is_some_and(|end| end <= size)
            // SAFETY: inside the mapped image; only read.
            && unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } == code
    });
    if let Some(rva) = other {
        tracing::warn!("frame heaps: the code at title+{rva:#x} is not the code expected; {WITHOUT}");
        return;
    }
    if PLACES.set(Places::of(base)).is_err() {
        return;
    }
    // Ahead of the crash report's handler, which reports the breakpoint.
    // SAFETY: the handler reads the record and the title's tables, and changes
    // the context only of the two breakpoints it knows.
    if unsafe { AddVectoredExceptionHandler(1, Some(on_break)) }.is_null() {
        tracing::warn!("frame heaps: the system did not take the handler; {WITHOUT}");
        return;
    }
    crate::frame_batch_take::start_reporter();
    tracing::debug!("hook: a take from a frame heap before the set-up waits for it (title+{:#x}, +{:#x})", BREAKS[0], BREAKS[1]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// The tables of an image in memory of the test's own, 8 bytes aligned.
    #[derive(Default)]
    struct Tables {
        offsets: [AtomicU32; 6],
        bases: [AtomicUsize; 6],
        buffers: [[AtomicUsize; 3]; 6],
        words: [AtomicU64; 6],
        set_up: AtomicU64,
    }

    const IMAGE: usize = 0x1_4000_0000;

    fn places(tables: &Tables) -> Places {
        Places {
            offsets: tables.offsets.as_ptr() as usize,
            bases: tables.bases.as_ptr() as usize,
            buffers: tables.buffers.as_ptr() as usize,
            words: tables.words.as_ptr() as usize,
            lock: IMAGE + LOCK,
            set_up: &raw const tables.set_up as usize,
            breaks: BREAKS.map(|at| IMAGE + at),
            behind: BEHIND.map(|at| IMAGE + at),
        }
    }

    /// The set-up as the title does it: the words, the tables, the byte.
    fn set_up(tables: &Tables, heap: usize, size: u32) {
        tables.words[heap].store(u64::from(size) << 32, Ordering::Release);
        tables.offsets[heap].store(0x40, Ordering::Release);
        tables.bases[heap].store(0x7000_0000, Ordering::Release);
        tables.buffers[heap][0].store(0x7000_0000, Ordering::Release);
        tables.set_up.store(1, Ordering::Release);
    }

    fn breakpoint(at: usize) -> EXCEPTION_RECORD {
        // SAFETY: integers, a pointer and an array of integers.
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_BREAKPOINT as NTSTATUS;
        record.ExceptionAddress = at as *mut _;
        record
    }

    /// The registers of a take of 0x100 bytes from `heap` at its `int3`, after
    /// it read a word of 0.
    fn stopped(p: &Places, take: Take, heap: u64) -> CONTEXT {
        // SAFETY: integers and arrays of integers.
        let mut c: CONTEXT = unsafe { std::mem::zeroed() };
        c.R12 = heap;
        c.Rbx = 0xdead;
        c.Rdi = 0x10;
        match take {
            Take::FromTop => {
                c.Rip = p.breaks[0] as u64;
                c.Rbp = p.lock as u64;
                c.Rsi = p.bases as u64;
                // The new top: 0 less 0x100, rounded down to 128.
                c.R15 = u64::from(0u32.wrapping_sub(0x100));
            }
            Take::FromBottom => {
                c.Rip = p.breaks[1] as u64;
                c.R13 = p.bases as u64;
                c.Rsi = 0x100;
            }
        }
        c
    }

    fn no_wait(_: &mut dyn FnMut() -> Heap, _: Duration) -> (Duration, Heap) {
        panic!("no wait here")
    }

    #[test]
    fn only_a_take_that_read_no_word_is_caught() {
        let tables = Tables::default();
        let p = places(&tables);
        type Change = fn(&mut CONTEXT, &Places);
        let changes: [(&str, bool, Change); 9] = [
            ("the take itself", true, |_, _| {}),
            ("reported just past the int3", true, |c, _| c.Rip += 1),
            ("the last heap", true, |c, _| c.R12 = 5),
            ("a word that was read", false, |c, _| c.R14 = 0x1000_0000_0000),
            ("no heap of the title's", false, |c, _| c.R12 = 6),
            ("another place", false, |c, _| c.Rip += 2),
            ("the other take's place", false, |c, p| {
                let other = if c.Rip == p.breaks[0] as u64 { p.breaks[1] } else { p.breaks[0] };
                c.Rip = other as u64;
            }),
            ("not the take's lock or table", false, |c, _| {
                c.Rbp ^= 8;
                c.R13 ^= 8;
            }),
            ("not the take's table", false, |c, _| {
                c.Rsi ^= 8;
                c.R13 ^= 8;
            }),
        ];
        for take in [Take::FromTop, Take::FromBottom] {
            for (what, expected, change) in changes {
                let mut c = stopped(&p, take, 2);
                change(&mut c, &p);
                assert_eq!(p.take(c.Rip as usize, &c), expected.then_some((take, c.R12 as usize)), "{take:?}: {what}");
            }
        }
    }

    #[test]
    fn a_heap_is_ready_once_all_of_the_set_up_is_written() {
        let tables = Tables::default();
        let p = places(&tables);
        // SAFETY: the test's own tables.
        let look = |heap| unsafe { p.look(heap) };
        assert_eq!(look(1), Heap::NotSetUp);
        // The title's order: the word is there first, the rest is not.
        tables.words[1].store(0x800 << 32, Ordering::Release);
        assert_eq!(look(1), Heap::NotSetUp, "a word alone");
        tables.bases[1].store(0x7000_0000, Ordering::Release);
        assert_eq!(look(1), Heap::NotSetUp, "the byte is written last");
        tables.set_up.store(1, Ordering::Release);
        assert_eq!(look(1), Heap::Ready);
        // Another heap of the same set-up, of no size, and one whose address
        // the title writes later.
        tables.bases[2].store(0x7100_0000, Ordering::Release);
        assert_eq!(look(2), Heap::NoRoom);
        tables.words[0].store(0x800 << 32, Ordering::Release);
        assert_eq!(look(0), Heap::NotSetUp);
        tables.words[1].store(NO_SUCH_WORD, Ordering::Release);
        assert_eq!(look(1), Heap::NoRoom, "the word no heap holds is not taken for room");
    }

    #[test]
    fn the_wait_ends_with_the_set_up_or_the_time() {
        // A clock that the pause moves: nothing sleeps.
        let now = Cell::new(Duration::ZERO);
        let looks = Cell::new(0);
        let mut ready_at_fourth = || {
            looks.set(looks.get() + 1);
            if looks.get() == 4 { Heap::Ready } else { Heap::NotSetUp }
        };
        let waited = wait_for_set_up_with(&mut ready_at_fourth, WAIT_MOST, || now.get(), |d| now.set(now.get() + d));
        assert_eq!(waited, (Duration::from_millis(3), Heap::Ready));

        now.set(Duration::ZERO);
        looks.set(0);
        let mut never = || {
            looks.set(looks.get() + 1);
            Heap::NotSetUp
        };
        let waited = wait_for_set_up_with(&mut never, Duration::from_millis(5), || now.get(), |d| now.set(now.get() + d));
        assert_eq!(waited, (Duration::from_millis(5), Heap::NotSetUp));
        assert_eq!(looks.get(), 6, "a look each millisecond and one at the end");

        // A heap of no size ends the wait at once: no set-up will change it.
        let waited = wait_for_set_up_with(&mut || Heap::NoRoom, WAIT_MOST, || Duration::ZERO, |_| panic!("no pause"));
        assert_eq!(waited, (Duration::ZERO, Heap::NoRoom));
    }

    /// What the title does behind an `int3`, written down from its code in
    /// [`CODE`]: the unlock, the test, the `lock cmpxchg`.
    #[derive(Debug, PartialEq, Eq)]
    enum Then {
        /// Back at the `int3`, the lock taken again.
        Breaks,
        /// The take got its bytes.
        Took,
        /// At the take's head, to start anew with the word in `r14`.
        Anew,
    }

    fn behind_the_break(take: Take, c: &mut CONTEXT, p: &Places, tables: &Tables, locked: &mut u32) -> Then {
        let word = &tables.words[c.R12 as usize];
        match take {
            Take::FromTop => {
                assert_eq!(c.Rip, p.behind[0] as u64);
                // mov rcx, rbp; call unlock
                assert_eq!(c.Rbp, p.lock as u64, "the unlock is given the lock");
                *locked -= 1;
                // cmp r14d, r15d; jle
                if c.R14 as i32 > c.R15 as i32 {
                    *locked += 1;
                    return Then::Breaks;
                }
                let new = c.R15 << 32 | c.R14 as i32 as i64 as u64;
                let was = word.compare_exchange(c.R14, new, Ordering::SeqCst, Ordering::SeqCst).unwrap_or_else(|w| w);
                let took = c.R14 == was;
                c.R14 = was;
                if took { Then::Took } else { Then::Anew }
            }
            Take::FromBottom => {
                assert_eq!(c.Rip, p.behind[1] as u64);
                // lea rcx, [LOCK]; call unlock
                *locked -= 1;
                // cmp esi, ebp; jle
                if c.Rsi as i32 > c.Rbp as i32 {
                    *locked += 1;
                    return Then::Breaks;
                }
                let new = c.Rsi as i32 as i64 as u64 | c.R14 & 0xffff_ffff_0000_0000;
                // mov rsi, r13
                c.Rsi = c.R13;
                let was = word.compare_exchange(c.R14, new, Ordering::SeqCst, Ordering::SeqCst).unwrap_or_else(|w| w);
                let took = c.R14 == was;
                c.R14 = was;
                if took { Then::Took } else { Then::Anew }
            }
        }
    }

    #[test]
    fn a_take_before_the_set_up_waits_and_starts_anew_with_the_heaps_word() {
        for take in [Take::FromTop, Take::FromBottom] {
            let tables = Tables::default();
            let p = places(&tables);
            let counts = Counts::new();
            let at = match take {
                Take::FromTop => p.breaks[0],
                Take::FromBottom => p.breaks[1],
            };

            // Left as it is, the take is back at its int3 and holds its lock.
            let mut c = stopped(&p, take, 3);
            c.Rip += 1;
            let mut locked = 1;
            assert_eq!(behind_the_break(take, &mut c, &p, &tables, &mut locked), Then::Breaks, "{take:?}");
            assert_eq!(locked, 1);

            // The set-up comes while the take waits.
            let mut c = stopped(&p, take, 3);
            let wait = |look: &mut dyn FnMut() -> Heap, most: Duration| {
                assert_eq!((look(), most), (Heap::NotSetUp, WAIT_MOST));
                set_up(&tables, 3, 0x8_0000);
                (Duration::from_millis(7), look())
            };
            // SAFETY: the test's own tables, record and context.
            assert!(unsafe { answer(&p, &counts, &breakpoint(at), &mut c, WAIT_MOST, wait) }, "{take:?}");
            assert_eq!(counts.sent_on.total(), 1);
            // The offset as the take's head works it out, now from the tables.
            assert_eq!(c.Rbx, 0x40, "{take:?}");
            assert_eq!((c.R12, c.Rdi), (3, 0x10), "{take:?}: what the take keeps");

            // The title's own code then gives the lock back, leaves the word
            // as the set-up wrote it, and starts anew with that word.
            let mut locked = 1;
            assert_eq!(behind_the_break(take, &mut c, &p, &tables, &mut locked), Then::Anew, "{take:?}");
            assert_eq!(locked, 0, "{take:?}");
            assert_eq!(tables.words[3].load(Ordering::Relaxed), 0x8_0000 << 32, "{take:?}");
            assert_eq!(c.R14, 0x8_0000 << 32, "{take:?}");
            if take == Take::FromBottom {
                assert_eq!(c.Rsi, p.bases as u64, "the table is back in rsi for the take's head");
            }
        }
    }

    #[test]
    fn a_retry_and_a_timeout_leave_tracing_to_the_reporter() {
        let tables = Tables::default();
        let p = places(&tables);
        let counts = Counts::new();
        let at = breakpoint(p.breaks[0]);
        crate::frame_batch_take::tests::check_deferred(2, || {
            let mut c = stopped(&p, Take::FromTop, 0);
            // SAFETY: both calls use the test's own tables, record and context.
            unsafe {
                assert!(!answer(&p, &counts, &at, &mut c, WAIT_MOST, |look, _| (WAIT_MOST, look())));
                set_up(&tables, 0, 0x1000);
                assert!(answer(&p, &counts, &at, &mut c, WAIT_MOST, |look, _| (Duration::ZERO, look())));
            }
        }, || counts.report());
    }

    #[test]
    fn a_full_heap_and_a_set_up_that_does_not_come_are_left_to_the_title() {
        let tables = Tables::default();
        let p = places(&tables);
        let counts = Counts::new();
        let answer_with = |c: &mut CONTEXT, record: &EXCEPTION_RECORD, wait: fn(&mut dyn FnMut() -> Heap, Duration) -> (Duration, Heap)| {
            let before = (c.Rip, c.Rbx, c.R14, c.R15, c.Rsi, c.Rbp);
            // SAFETY: the test's own tables, record and context.
            let answered = unsafe { answer(&p, &counts, record, c, WAIT_MOST, wait) };
            assert_eq!(answered, before != (c.Rip, c.Rbx, c.R14, c.R15, c.Rsi, c.Rbp), "registers change only with an answer");
            answered
        };
        let at = breakpoint(p.breaks[0]);

        // The set-up does not come.
        let mut c = stopped(&p, Take::FromTop, 1);
        assert!(!answer_with(&mut c, &at, |look, _| (WAIT_MOST, look())));
        assert_eq!(counts.not_set_up.total(), 1);

        // The set-up finishes during the wait but gives this heap no room.
        // The title still breaks, with no second timeout to report.
        let mut c = stopped(&p, Take::FromTop, 1);
        let wait = |look: &mut dyn FnMut() -> Heap, _: Duration| {
            assert_eq!(look(), Heap::NotSetUp);
            set_up(&tables, 1, 0);
            (Duration::from_millis(1), look())
        };
        // SAFETY: the test's own tables, record and context.
        assert!(!unsafe { answer(&p, &counts, &at, &mut c, WAIT_MOST, wait) });
        assert_eq!(c.Rip, p.breaks[0] as u64);
        assert_eq!((counts.sent_on.total(), counts.not_set_up.total()), (0, 1));

        // Already set up with no room: no wait at all.
        let mut c = stopped(&p, Take::FromTop, 1);
        assert!(!answer_with(&mut c, &at, no_wait));

        // Another exception at the same place, and a breakpoint elsewhere.
        set_up(&tables, 1, 0x1000);
        let mut other = breakpoint(p.breaks[0]);
        other.ExceptionCode += 1;
        let mut c = stopped(&p, Take::FromTop, 1);
        assert!(!answer_with(&mut c, &other, no_wait));
        let mut c = stopped(&p, Take::FromTop, 1);
        assert!(!answer_with(&mut c, &breakpoint(p.breaks[0] + 0x40), no_wait));

        // The same take is sent on once the set-up is there: the control.
        let mut c = stopped(&p, Take::FromTop, 1);
        assert!(answer_with(&mut c, &at, |look, _| (Duration::ZERO, look())));
        assert_eq!((counts.sent_on.total(), counts.not_set_up.total()), (1, 1));
    }

    /// Where an instruction of [`CODE`] points with its 32-bit displacement
    /// that ends `end` bytes into the code at `rva`.
    fn names(rva: usize, end: usize) -> usize {
        let code = CODE.iter().find(|(at, _)| *at == rva).expect("in CODE").1;
        let displacement = i32::from_le_bytes(code[end - 4..end].try_into().unwrap());
        (rva + end).wrapping_add_signed(displacement as isize)
    }

    /// The tables, the lock, the byte and the jumps are those the title's own
    /// instructions name.
    #[test]
    fn the_places_are_what_the_titles_code_names() {
        assert_eq!(names(0x3_1eb2, 7), OFFSETS);
        assert_eq!(names(0x3_1eb2, 14), BASES);
        assert_eq!(names(0x3_1ec6, 15), BUFFERS);
        assert_eq!(names(0x3_1ec6, 33), WORDS);
        assert_eq!(names(0x3_1efb, 7), LOCK);
        assert_eq!(names(0x3_1fa7, 13), WORDS);
        assert_eq!(names(0x3_2020, 7), LOCK);
        assert_eq!(names(0x3_2020, 20), LOCK);
        assert_eq!(names(0x3_208f, 23), WORDS);
        // mov byte [rip+d], 1: the displacement ends one byte before the code.
        assert_eq!(names(0xcc_88f6, 6) + 1, SET_UP);
        // Three words to a heap's buffers: lea rax, [r12+r12*2]; [rcx+rax*8].
        assert_eq!(BUFFER_STRIDE, 3 * 8);

        // Each int3 stands behind its lock's call, and the code behind it
        // calls the same unlock and jumps to the take's test.
        for (n, (code, int3)) in [(0x3_1f48, 8), (0x3_2020, 12)].into_iter().enumerate() {
            let bytes = CODE.iter().find(|(at, _)| *at == code).unwrap().1;
            assert_eq!((code + int3, bytes[int3]), (BREAKS[n], 0xcc));
            assert_eq!(BEHIND[n], BREAKS[n] + 1);
            assert_eq!(bytes[int3 - 5], 0xe8, "a call in front of the int3");
            assert_eq!(names(code, int3), 0x4b40, "the title's lock");
            assert_eq!(names(code, bytes.len() - 2), 0x4d9_dab0, "the title's unlock");
            let back = bytes[bytes.len() - 1] as i8;
            let test = [0x3_1f1e, 0x3_1ff7][n];
            assert_eq!((code + bytes.len()).wrapping_add_signed(back as isize), test);
        }
        // A failed store goes to the take's head, where the tables are read no
        // more: `rbx` is the only thing of theirs the take keeps.
        assert_eq!(names(0x3_1fa7, 46), 0x3_1f02);
        assert_eq!(names(0x3_208f, 53), 0x3_1fd5);
        // The tests' jumps go to the two stores.
        assert_eq!(names(0x3_1f1e, 9), 0x3_1fa7);
        assert_eq!(names(0x3_1ff7, 8), 0x3_208f);
    }

    #[test]
    fn other_code_at_any_place_is_found() {
        assert_eq!(other_code(|_, _| true), None);
        for (other, _) in CODE {
            assert_eq!(other_code(|rva, _| rva != *other), Some(*other), "{other:#x}");
        }
    }

    #[test]
    fn another_build_or_other_code_is_not_installed() {
        // SAFETY: another build's image is not looked at; the build's own name
        // with an image that ends before the code reads nothing either.
        unsafe {
            install("0000", 0x10, usize::MAX);
            install(BUILD, 0x10, 0x1000);
        }
        assert!(PLACES.get().is_none());
    }
}
