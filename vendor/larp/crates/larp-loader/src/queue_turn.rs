//! A thread that waits for its turn to put an entry into one of the title's
//! queues lets others use the processor (build 1.0.2.1).
//!
//! The title's put (title+0x2425D0) takes a place with one counter, fills it,
//! and opens it with a second counter. The places are opened in the order
//! they were taken: the thread that has place 5 tries to move the second
//! counter from 5 to 6 until the thread with place 4 has moved it to 5. It
//! tries without a pause (title+0x2426C3, ten bytes that jump back to
//! themselves). On the console the thread it waits for has a processor. On a
//! PC it may have lost its own, and the threads that wait for it keep theirs
//! busy meanwhile.
//!
//! [`take_turn`] stands in for those ten bytes. The first try is the title's
//! own. After it come [`PAUSES`] tries with a pause between them, for a
//! thread that is nearly done, then [`YIELDS`] tries that let another thread
//! go first, then sleep until the counter moves. The order stays the title's:
//! the counter only ever goes from a thread's own place to the next one, by
//! that thread.
//!
//! A sleeper is woken by the thread that moves the counter: [`take_turn`]
//! ends with [`wake`], also when the thread itself had not to wait. Any other
//! code that moves it wakes nobody, so no sleep is longer than [`SLEEP_MS`].
//!
//! After the same repair in Clancy (`queue_put.rs`) and Hustler AMD
//! (`engine/queue_put.rs`), both GPL-3.0-or-later.

use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Threading::{WaitOnAddress, WakeByAddressAll};

use crate::frame_batch_take::LastErrorOnExit;

const SWITCH: &str = "LARP_QUEUE_TURN";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The put, from its start to where it has its place: push r14; push rsi;
/// push rdi; push rbp; push rbx; sub rsp, 20h; movzx edi, word [rcx+16h] (how
/// many places); mov ax, [rcx+12h] (the first counter); mov rbx, rdx; mov
/// rsi, rcx; movzx ecx, ax; xor edx, edx; lea eax, [rcx+1]; div edi; mov eax,
/// ecx; lock cmpxchg [rsi+12h], dx; cmp cx, ax; jne; test edx, edx; mov rcx,
/// [rsi]; cmovne edi, edx; dec edi. From here on `di` is the thread's own
/// place and `dx` the one after it.
const PUT_AT: usize = 0x24_25d0;
const PUT: [u8; 57] = [
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20, 0x0f, 0xb7, 0x79, 0x16, 0x66, 0x8b, 0x41, 0x12, 0x48,
    0x89, 0xd3, 0x48, 0x89, 0xce, 0x0f, 0xb7, 0xc8, 0x31, 0xd2, 0x8d, 0x41, 0x01, 0xf7, 0xf7, 0x89, 0xc8, 0x66, 0xf0,
    0x0f, 0xb1, 0x56, 0x12, 0x66, 0x39, 0xc1, 0x75, 0xe9, 0x85, 0xd2, 0x48, 0x8b, 0x0e, 0x0f, 0x45, 0xfa, 0xff, 0xcf,
];
/// The test for a full queue in front of the wait: movzx eax, word [rsi+10h];
/// cmp ax, dx; jne to [`WAIT_AT`]; int3.
const FULL_AT: usize = 0x24_26b9;
const FULL: [u8; 10] = [0x0f, 0xb7, 0x46, 0x10, 0x66, 0x39, 0xd0, 0x75, 0x01, 0xcc];
/// The wait: mov eax, edi; lock cmpxchg [rsi+14h], dx; jne to its own start.
const WAIT_AT: usize = 0x24_26c3;
const WAIT: [u8; 10] = [0x89, 0xf8, 0x66, 0xf0, 0x0f, 0xb1, 0x56, 0x14, 0x75, 0xf6];
/// What is left of the put: add rsp, 20h; pop rbx; pop rbp; pop rdi; pop rsi;
/// pop r14; ret. Nothing of the wait is used in it.
const END_AT: usize = 0x24_26cd;
const END: [u8; 11] = [0x48, 0x83, 0xc4, 0x20, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5e, 0xc3];

/// Tries with a pause in between, then tries that let another thread go
/// first; after both the thread sleeps between its tries.
const PAUSES: u32 = 64;
const YIELDS: u32 = 16;
/// The longest a sleep lasts when nobody wakes the thread (ms).
const SLEEP_MS: u32 = 2;

/// Threads that sleep for a counter or are about to, all queues together.
static SLEEPERS: AtomicU32 = AtomicU32::new(0);
/// Waits that came to a sleep, and the longest of them (us).
static SLEPT: AtomicU64 = AtomicU64::new(0);
static LONGEST_US: AtomicU64 = AtomicU64::new(0);

/// What a thread does before its next try.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rest {
    Pause,
    Yield,
    Sleep,
}

fn rest_after(tries: u32) -> Rest {
    if tries < PAUSES {
        Rest::Pause
    } else if tries < PAUSES + YIELDS {
        Rest::Yield
    } else {
        Rest::Sleep
    }
}

/// Moves `counter` from `own` to `next` if it stands at `own`.
fn step(counter: &AtomicU16, own: u16, next: u16) -> Result<(), u16> {
    counter.compare_exchange(own, next, Ordering::SeqCst, Ordering::SeqCst).map(|_| ())
}

/// Sleeps while `counter` stands where it stands now, at most `most` ms, and
/// not at all if that is `own`. `looked` runs between the last look and the
/// sleep: nothing, but for a test.
///
/// A step there is not missed. The thread says that it sleeps before it looks,
/// and the one that steps asks for sleepers after its step ([`wake`]): it finds
/// this one, or the look finds the step. If it steps after the look and wakes
/// before the sleep has begun, the sleep does not begin: the system compares
/// the counter with what the look saw.
fn sleep(counter: &AtomicU16, own: u16, most: u32, looked: impl FnOnce()) {
    // Both and the step in the one order of `SeqCst`.
    SLEEPERS.fetch_add(1, Ordering::SeqCst);
    let seen = counter.load(Ordering::SeqCst);
    looked();
    if seen != own {
        // SAFETY: two live values of two bytes, which the call only reads; it
        // returns at once if they differ.
        unsafe { WaitOnAddress(counter.as_ptr().cast(), (&raw const seen).cast(), size_of::<u16>(), most) };
    }
    SLEEPERS.fetch_sub(1, Ordering::SeqCst);
}

/// Wakes who sleeps for `counter`, which the calling thread just moved.
fn wake(counter: &AtomicU16) {
    if SLEEPERS.load(Ordering::SeqCst) != 0 {
        // SAFETY: only the address is used.
        unsafe { WakeByAddressAll(counter.as_ptr().cast()) };
    }
}

/// In place of [`WAIT`]: moves the queue's second counter from the thread's
/// own place to the next one, once it is there.
///
/// # Safety
/// `counter` is the counter of a queue that stays while the call lasts.
unsafe extern "system" fn take_turn(counter: *const AtomicU16, own: u32, next: u32) {
    // SAFETY: by contract; the title changes it with a locked exchange of two
    // bytes only.
    let counter = unsafe { &*counter };
    // Both are the low halves of registers.
    let (own, next) = (own as u16, next as u16);
    if step(counter, own, next).is_err() {
        wait_and_step(counter, own, next);
    }
    wake(counter);
}

#[cold]
fn wait_and_step(counter: &AtomicU16, own: u16, next: u16) {
    // The title may look at its thread's last error after the put.
    // SAFETY: the calling thread's own value.
    let _last_error = unsafe { LastErrorOnExit(GetLastError()) };
    let mut tries = 0u32;
    let mut asleep: Option<Instant> = None;
    loop {
        match rest_after(tries) {
            Rest::Pause => std::hint::spin_loop(),
            Rest::Yield => std::thread::yield_now(),
            Rest::Sleep => {
                asleep.get_or_insert_with(Instant::now);
                sleep(counter, own, SLEEP_MS, || {});
            }
        }
        tries = tries.saturating_add(1);
        // Only a look until the turn has come: a locked exchange would take
        // the counter's memory from the thread that is to move it.
        if counter.load(Ordering::Relaxed) == own && step(counter, own, next).is_ok() {
            break;
        }
    }
    if let Some(since) = asleep {
        let us = u64::try_from(since.elapsed().as_micros()).unwrap_or(u64::MAX);
        // Relaxed: only counts.
        let longest = LONGEST_US.fetch_max(us, Ordering::Relaxed).max(us);
        let n = SLEPT.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!(
                "queue turn: a thread slept until the one before it had put its entry into a queue of the title \
                 ({n} times so far, the longest {:.2} ms)",
                longest as f64 / 1000.0
            );
        }
    }
}

/// The code called in place of [`WAIT`]: [`take_turn`] with the counter at
/// `rsi+14h`, `di` and `dx`, then `eax` as the wait leaves it. The stack is
/// aligned at the wait: the put is entered with it 8 bytes off, pushes five
/// registers and takes 20h.
fn stub() -> Vec<u8> {
    let mut code = vec![
        0x44, 0x0f, 0xb7, 0xc2, // movzx r8d, dx
        0x0f, 0xb7, 0xd7, // movzx edx, di
        0x48, 0x8d, 0x4e, 0x14, // lea rcx, [rsi+14h]
        0x48, 0x83, 0xec, 0x28, // sub rsp, 28h
        0x48, 0xb8, // mov rax, take_turn
    ];
    code.extend((take_turn as *const () as u64).to_le_bytes());
    code.extend([
        0xff, 0xd0, // call rax
        0x48, 0x83, 0xc4, 0x28, // add rsp, 28h
        0x89, 0xf8, // mov eax, edi
        0xc3, // ret
    ]);
    code
}

/// Places the wait in the image at `base`, whose original BLAKE3 is `hash`,
/// unless `LARP_QUEUE_TURN=0`.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
pub unsafe fn install(hash: &str, base: usize) {
    const WITHOUT: &str = "a thread that waits to put into a queue of the title keeps its processor busy";
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("queue turn: the title's code stays as it is ({SWITCH}=0); {WITHOUT}");
        return;
    }
    if hash != BUILD {
        tracing::debug!("queue turn: another build; {WITHOUT}");
        return;
    }
    // SAFETY: by contract, the build the offsets are for.
    match unsafe { place(base) } {
        Ok(()) => tracing::info!("hook: a thread that waits to put into a queue of the title pauses, then sleeps"),
        Err(why) => tracing::warn!("queue turn: {why}; {WITHOUT}"),
    }
}

/// # Safety
/// The put's code at its offset from `base` is mapped, stays so, and no
/// thread runs it.
unsafe fn place(base: usize) -> Result<(), String> {
    let code: [(usize, &[u8]); 3] = [(PUT_AT, &PUT), (FULL_AT, &FULL), (END_AT, &END)];
    for (at, bytes) in code {
        // SAFETY: by contract.
        if unsafe { std::slice::from_raw_parts((base + at) as *const u8, bytes.len()) } != bytes {
            return Err(format!("the code at title+{at:#x} is not the code expected"));
        }
    }
    // SAFETY: three whole instructions, compared; the two jumps to them go to
    // the first. The stub does what they do; the put ends right after them and
    // uses none of the registers a call may change.
    unsafe { crate::call_stub(base + WAIT_AT, &WAIT, &stub()) }
        .map_err(|e| format!("title+{WAIT_AT:#x} not changed: {e}"))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::SetLastError;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

    use super::*;

    /// The title's queue: 0xA8 bytes a place; the reader's counter and the
    /// two of the put.
    #[repr(C, align(16))]
    #[allow(dead_code)] // the title's code reads them
    struct Queue {
        places: usize,
        pad: u64,
        read: AtomicU16,
        taken: AtomicU16,
        open: AtomicU16,
        len: u16,
    }

    const _: () = {
        use std::mem::offset_of;
        assert!(offset_of!(Queue, read) == FULL[3] as usize && offset_of!(Queue, taken) == PUT[17] as usize);
        assert!(offset_of!(Queue, open) == WAIT[7] as usize && offset_of!(Queue, len) == PUT[13] as usize);
    };

    /// The put in memory of the test's own, never freed: the title's code
    /// where it takes the place and from the test for a full queue on. A jump
    /// stands for what lies between, which fills the place and leaves `di`,
    /// `dx` and `rsi` as they are.
    fn image() -> usize {
        let filled = PUT_AT + PUT.len();
        let mut over = vec![0xe9];
        over.extend(((FULL_AT - filled - 5) as i32).to_le_bytes());
        // SAFETY: the test's own memory, which nothing runs yet.
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), PUT_AT + 0x1000, MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!base.is_null());
            assert!(!VirtualAlloc(base.byte_add(PUT_AT & !0xfff), 0x1000, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
            let pieces: [(usize, &[u8]); 5] =
                [(PUT_AT, &PUT), (filled, &over), (FULL_AT, &FULL), (WAIT_AT, &WAIT), (END_AT, &END)];
            for (at, code) in pieces {
                std::ptr::copy_nonoverlapping(code.as_ptr(), base.byte_add(at).cast(), code.len());
            }
            base as usize
        }
    }

    #[test]
    fn the_pieces_are_one_function() {
        assert_eq!(FULL_AT + FULL.len(), WAIT_AT);
        assert_eq!(WAIT_AT + WAIT.len(), END_AT);
        // The test for a full queue goes over its `int3`, the wait to itself.
        assert_eq!(FULL_AT + 9 + usize::from(FULL[8]), WAIT_AT);
        assert_eq!(END_AT.wrapping_add_signed(isize::from(WAIT[9] as i8)), WAIT_AT);
    }

    #[test]
    fn a_wait_pauses_then_yields_then_sleeps() {
        let of = |r| (0..1_000).filter(|&n| rest_after(n) == r).count() as u32;
        assert_eq!((of(Rest::Pause), of(Rest::Yield)), (PAUSES, YIELDS));
        assert_eq!((rest_after(0), rest_after(PAUSES), rest_after(PAUSES + YIELDS)), (Rest::Pause, Rest::Yield, Rest::Sleep));
        assert_eq!(rest_after(u32::MAX), Rest::Sleep);
    }

    /// The title's put with the wait in it, from eight threads at once: every
    /// place is opened, and the last one leads back to the first.
    #[test]
    fn the_titles_put_opens_every_place() {
        const LEN: usize = 1_000;
        let base = image();
        // SAFETY: the code above, which nothing runs yet.
        unsafe { place(base) }.unwrap();
        // SAFETY: the bytes of the wait.
        assert_eq!(unsafe { *((base + WAIT_AT) as *const u8) }, 0xe8, "a call stands there now");
        // SAFETY: the function copied above.
        let put: extern "system" fn(*const Queue, *const u64) = unsafe { std::mem::transmute(base + PUT_AT) };
        let q = Queue {
            places: 0,
            pad: 0,
            read: AtomicU16::new(LEN as u16 - 1),
            taken: AtomicU16::new(0),
            open: AtomicU16::new(0),
            len: LEN as u16,
        };
        let queue = &raw const q as usize;
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(move || {
                    let entry = [0u64; 4];
                    for _ in 0..100 {
                        put(queue as *const Queue, entry.as_ptr());
                    }
                });
            }
        });
        assert_eq!((q.taken.load(Ordering::SeqCst), q.open.load(Ordering::SeqCst)), (800, 800));
        // Round the end of the places: the one after the last is the first.
        for c in [&q.taken, &q.open] {
            c.store(LEN as u16 - 1, Ordering::SeqCst);
        }
        q.read.store(500, Ordering::SeqCst);
        put(&q, [0u64; 4].as_ptr());
        assert_eq!((q.taken.load(Ordering::SeqCst), q.open.load(Ordering::SeqCst)), (0, 0));
    }

    /// First come, first served: threads with the places 2, 4, 6 and 8 come to
    /// the wait in the opposite order and sleep there. Each time the test puts
    /// the place in front of one of them, that one goes and the others stay.
    #[test]
    fn who_took_a_place_first_goes_first() {
        const OWN: [u16; 4] = [8, 6, 4, 2];
        let counter = AtomicU16::new(1);
        std::thread::scope(|s| {
            let waiting = OWN.map(|own| {
                let counter = &counter;
                // SAFETY: the test's own counter.
                let thread = s.spawn(move || unsafe { take_turn(counter, own.into(), (own + 1).into()) });
                std::thread::sleep(Duration::from_millis(20));
                (own, thread)
            });
            for (n, (own, thread)) in waiting.iter().enumerate().rev() {
                assert_eq!(counter.load(Ordering::SeqCst), own - 1);
                assert!(waiting[..=n].iter().all(|(_, t)| !t.is_finished()), "nobody before place {own}");
                // SAFETY: as above.
                unsafe { take_turn(&counter, (own - 1).into(), (*own).into()) };
                while !thread.is_finished() {
                    std::thread::yield_now();
                }
                std::thread::sleep(Duration::from_millis(20));
                assert!(waiting[..n].iter().all(|(_, t)| !t.is_finished()), "only place {own}");
            }
        });
        assert_eq!(counter.load(Ordering::SeqCst), 9);
    }

    /// A thread whose turn has not come does not go, however long it waits,
    /// and goes when it has.
    #[test]
    fn nobody_goes_before_the_turn() {
        let counter = AtomicU16::new(3);
        std::thread::scope(|s| {
            // SAFETY: the test's own counter.
            let later = s.spawn(|| unsafe { take_turn(&counter, 4, 5) });
            std::thread::sleep(Duration::from_millis(50));
            assert!(!later.is_finished());
            assert_eq!(counter.load(Ordering::SeqCst), 3);
            // SAFETY: as above.
            unsafe { take_turn(&counter, 3, 4) };
        });
        assert_eq!(counter.load(Ordering::SeqCst), 5);
    }

    /// The step wakes the sleepers; they do not sleep to the end of their time.
    #[test]
    fn a_sleeper_is_woken_by_the_step() {
        const LONG_MS: u32 = 20_000;
        let counter = AtomicU16::new(0);
        let began = Instant::now();
        std::thread::scope(|s| {
            let sleeper = s.spawn(|| {
                while counter.load(Ordering::SeqCst) != 1 {
                    sleep(&counter, 1, LONG_MS, || {});
                }
            });
            std::thread::sleep(Duration::from_millis(50));
            assert!(!sleeper.is_finished());
            // SAFETY: the test's own counter.
            unsafe { take_turn(&counter, 0, 1) };
        });
        assert!(began.elapsed() < Duration::from_millis(u64::from(LONG_MS) / 2));
    }

    /// The wake that comes too early: the thread before is done after this
    /// one's last look and before its sleep. The sleep does not begin.
    #[test]
    fn a_step_between_the_last_look_and_the_sleep_is_not_missed() {
        const LONG_MS: u32 = 20_000;
        let counter = AtomicU16::new(0);
        let began = Instant::now();
        // SAFETY: the test's own counter.
        sleep(&counter, 1, LONG_MS, || unsafe { take_turn(&counter, 0, 1) });
        assert!(began.elapsed() < Duration::from_millis(u64::from(LONG_MS) / 2));
        // And one before the last look: no sleep either.
        sleep(&counter, 1, LONG_MS, || {});
        assert!(began.elapsed() < Duration::from_millis(u64::from(LONG_MS) / 2));
    }

    /// A turn handed on by code that wakes nobody is seen when the sleep's
    /// time is over.
    #[test]
    fn a_turn_handed_on_without_a_wake_is_seen() {
        let counter = AtomicU16::new(0);
        std::thread::scope(|s| {
            // SAFETY: the test's own counter.
            let thread = s.spawn(|| unsafe { take_turn(&counter, 1, 2) });
            std::thread::sleep(Duration::from_millis(50));
            assert!(!thread.is_finished());
            counter.store(1, Ordering::SeqCst);
        });
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_wait_leaves_the_last_error_as_it_was() {
        let counter = AtomicU16::new(0);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                // SAFETY: the test's own counter.
                unsafe { take_turn(&counter, 0, 1) };
            });
            // SAFETY: this thread's own value, and the test's own counter.
            unsafe {
                SetLastError(1234);
                take_turn(&counter, 1, 2);
                assert_eq!(GetLastError(), 1234);
            }
        });
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn other_code_and_another_build_are_left_alone() {
        // SAFETY: another build's image is not read or written.
        unsafe { install("0000", 0) };
        for at in [PUT_AT, FULL_AT, WAIT_AT, END_AT] {
            let base = image();
            // SAFETY: a byte of the test's own code, which nothing runs.
            unsafe { *((base + at) as *mut u8) ^= 1 };
            // SAFETY: the test's own code.
            let why = unsafe { place(base) }.unwrap_err();
            assert!(why.contains(&format!("{at:#x}")), "{why}");
            // SAFETY: as above.
            let wait = unsafe { std::slice::from_raw_parts((base + WAIT_AT + 1) as *const u8, WAIT.len() - 1) };
            assert_eq!(wait, &WAIT[1..], "nothing was written");
        }
    }
}
