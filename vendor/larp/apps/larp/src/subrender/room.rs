//! Room in the title's ring of recording jobs.
//!
//! The render thread puts the jobs of a frame's parallel render phases into a
//! ring of 128 places, and at the end of each batch a zero for every recording
//! thread, which ends that thread's turn. With the ring full it gives the lock
//! back and goes on without the entry, at both places. A job left out is
//! waited for without end, and so is a thread that finds no zero: the picture
//! stands still, and the title's watchdog ends the run 30 seconds later. The
//! title is built for five recording threads, and larp gives it eight by
//! default, so there are more zeros in the ring than on the console.
//!
//! Both places read under the ring's lock how many entries wait. That read
//! goes by [`count_with_room`]: with the ring full, the lock is given back,
//! the recording threads get time to take an entry out, and the count is
//! looked at again under the lock. The entries and their order are the
//! title's. `play.log` says how full the ring got.
//!
//! The fault was found by Edynu (vodka-rdna2-21x9), and that a wait in front
//! of the title's own test is enough was shown by OreoFR (Mandy); the code is
//! our own.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const SWITCH: &str = "LARP_PHASE_RING_WAIT";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// How many entries wait (u32), and the title's lock and unlock.
const COUNT: usize = 0x9c3_be50;
const LOCK: usize = 0x4e9_b640;
const UNLOCK: usize = 0x4e9_b630;
/// The places of the ring.
const PLACES: u32 = 128;

/// Where the title puts an entry in: `mov rcx, rbx; call lock`, then the read
/// `mov eax, [COUNT]`, then `cmp eax, 80h; je` to its way for a full ring.
struct Push {
    read: usize,
    code: [u8; 6],
}
const PUSHES: [Push; 2] = [
    // A zero for a recording thread.
    Push { read: 0x43c_3b46, code: [0x8b, 0x05, 0x04, 0x83, 0x87, 0x05] },
    // A phase's job.
    Push { read: 0x43c_3c7c, code: [0x8b, 0x05, 0xce, 0x81, 0x87, 0x05] },
];
/// `mov rcx, rbx`, the lock, and its call (whose target the scheduler of
/// `LARP_REA_SCHED` may have changed) in front of the read.
const LOCKED: [u8; 4] = [0x48, 0x89, 0xd9, 0xe8];
const LOCKED_LEN: usize = 8;
const FULL_TEST: [u8; 7] = [0x3d, 0x80, 0x00, 0x00, 0x00, 0x0f, 0x84];

/// How long is looked for room, by the clock at each look. No bound on the
/// whole wait: between two looks the title's lock is taken, and whoever has it
/// may keep it. Without room by then the title goes its own way, and its
/// watchdog stays what ends a run that stands still.
const MOST: Duration = Duration::from_secs(10);
/// Counts that are told of when first reached, the last a full ring.
const MARKS: [u32; 4] = [96, 112, 120, PLACES];

/// Addresses in the title, written before its code is changed.
static COUNT_AT: AtomicUsize = AtomicUsize::new(0);
static LOCK_AT: AtomicUsize = AtomicUsize::new(0);
static UNLOCK_AT: AtomicUsize = AtomicUsize::new(0);
/// A count up to this one needs no look: below the next of [`MARKS`], and
/// never a full ring.
static QUIET: AtomicU32 = AtomicU32::new(MARKS[0] - 1);
/// The highest of [`MARKS`] told of.
static TOLD: AtomicU32 = AtomicU32::new(0);

/// In place of the title's read of the count into `eax`, with the ring's lock
/// held and in `rbx`. The title has just come back from the call of the lock,
/// so nothing a call may change is in use, and its stack lies on 16 bytes.
#[unsafe(naked)]
extern "system" fn count_with_room() {
    core::arch::naked_asm!(
        "mov rax, [rip + {count}]",
        "mov eax, [rax]",
        "cmp eax, [rip + {quiet}]",
        "ja 2f",
        "ret",
        "2:",
        "sub rsp, 0x28",
        "mov rcx, rbx",
        "call {look}",
        "add rsp, 0x28",
        "ret",
        count = sym COUNT_AT,
        quiet = sym QUIET,
        look = sym look,
    )
}

/// The count of a ring that fills up, once there is room in it.
extern "system" fn look(lock: usize) -> u32 {
    // SAFETY: the title's count, which it changes under the lock held here.
    let count = || unsafe { &*(COUNT_AT.load(Ordering::Relaxed) as *const AtomicU32) }.load(Ordering::Relaxed);
    let now = count();
    // Only a thread with the ring's lock comes here, so this is no race. A full
    // ring comes here every time, so what is told goes by its own mark.
    if first_time(now, &TOLD) {
        tracing::info!("recording jobs: {now} waited at once in the title's ring of {PLACES}");
        QUIET.store(quiet_from(now), Ordering::Relaxed);
    }
    if now < PLACES {
        return now;
    }
    // Wake-ups the scheduler holds back: a sleeping thread takes nothing out.
    super::schedule::flush();
    let call = |function: &AtomicUsize| {
        // SAFETY: the title's lock or unlock, `fn(lock)`, as it calls both here.
        let function: extern "system" fn(usize) -> usize =
            unsafe { std::mem::transmute(function.load(Ordering::Relaxed)) };
        function(lock);
    };
    let began = Instant::now();
    let after = wait_for_room(count, || call(&UNLOCK_AT), || call(&LOCK_AT), MOST);
    let waited = began.elapsed();
    // Both are told of with the title's lock held: the first and at each doubling.
    static LEFT: AtomicU64 = AtomicU64::new(0);
    static WAITS: AtomicU64 = AtomicU64::new(0);
    if after >= PLACES {
        if let Some(n) = to_tell(&LEFT) {
            tracing::error!(
                "recording jobs: the title's ring stayed full for {} s; the title leaves an entry out ({n} so far)",
                waited.as_secs()
            );
        }
        return after;
    }
    if let Some(n) = to_tell(&WAITS) {
        tracing::warn!(
            "recording jobs: the title's ring was full; the next entry waited {} us for room ({n} so far)",
            waited.as_micros()
        );
    }
    after
}

/// Counts one more in `count`, and gives the number where it is to be told of.
fn to_tell(count: &AtomicU64) -> Option<u64> {
    // Relaxed: only a count.
    let n = count.fetch_add(1, Ordering::Relaxed) + 1;
    n.is_power_of_two().then_some(n)
}

/// Whether `now` reaches one of [`MARKS`] above the highest in `told`, which
/// it then becomes. Called with the ring's lock held.
fn first_time(now: u32, told: &AtomicU32) -> bool {
    let reached = MARKS.into_iter().rfind(|&mark| mark <= now).unwrap_or(0);
    let first = reached > told.load(Ordering::Relaxed);
    if first {
        told.store(reached, Ordering::Relaxed);
    }
    first
}

/// The highest count that needs no look once `now` was told of.
fn quiet_from(now: u32) -> u32 {
    MARKS.into_iter().find(|&mark| mark > now).unwrap_or(PLACES) - 1
}

/// Looks at `count` with the lock held until it says there is room or a look
/// comes `most` after the first, and gives back what it said last. Between two
/// looks the lock is free, and `lock` waits for as long as another has it.
fn wait_for_room(count: impl Fn() -> u32, unlock: impl Fn(), lock: impl Fn(), most: Duration) -> u32 {
    let began = Instant::now();
    let mut turn = 0u32;
    loop {
        let now = count();
        if now < PLACES || began.elapsed() >= most {
            return now;
        }
        unlock();
        if turn < 64 {
            std::thread::yield_now();
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
        lock();
        turn += 1;
    }
}

/// Has both places wait for room in the image at `base`, whose original
/// BLAKE3 is `hash`, unless `LARP_PHASE_RING_WAIT=0`. Call after
/// [`super::recording_threads`], which aims instructions of the image anew.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
pub unsafe fn install(hash: &str, base: usize) {
    const WITHOUT: &str = "a full ring of recording jobs may stop the picture and end the title";
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("recording jobs: the title's code stays as it is ({SWITCH}=0); {WITHOUT}");
        return;
    }
    if hash != BUILD {
        tracing::debug!("recording jobs: another build; {WITHOUT}");
        return;
    }
    // SAFETY: by contract, the build the offsets are for.
    match unsafe { place(base) } {
        Ok(()) => tracing::info!("hook: an entry waits for room in the title's ring of {PLACES} recording jobs"),
        Err(why) => tracing::warn!("recording jobs: {why}; {WITHOUT}"),
    }
}

/// # Safety
/// The code at the offsets above from `base` is mapped, stays so, and no
/// thread runs it.
unsafe fn place(base: usize) -> Result<(), String> {
    for push in &PUSHES {
        // SAFETY: by contract.
        let found = unsafe {
            std::slice::from_raw_parts((base + push.read - LOCKED_LEN) as *const u8, LOCKED_LEN + push.code.len() + FULL_TEST.len())
        };
        let (locked, rest) = found.split_at(LOCKED_LEN);
        let (read, test) = rest.split_at(push.code.len());
        if !locked.starts_with(&LOCKED) || read != push.code || test != FULL_TEST {
            return Err(format!("the code at title+{:#x} is not the code expected", push.read));
        }
    }
    COUNT_AT.store(base + COUNT, Ordering::Relaxed);
    LOCK_AT.store(base + LOCK, Ordering::Relaxed);
    UNLOCK_AT.store(base + UNLOCK, Ordering::Relaxed);
    // jmp [rip+0]; the address
    let mut stub = vec![0xff, 0x25, 0, 0, 0, 0];
    stub.extend((count_with_room as *const () as u64).to_le_bytes());
    let change = |push: &Push| {
        // SAFETY: one whole instruction, compared above and by `call_stub`,
        // that the title enters from the call in front of it; what stands in
        // for it gives the same count in `eax`, or a later one.
        unsafe { larp_loader::call_stub(base + push.read, &push.code, &stub) }
            .map_err(|e| format!("title+{:#x} not changed: {e}", push.read))
    };
    all_or_none(&PUSHES, change, |push| {
        let at = base + push.read;
        // SAFETY: the instruction changed above, whose own bytes go back.
        unsafe {
            let now = std::slice::from_raw_parts(at as *const u8, push.code.len()).to_vec();
            larp_loader::patch(at, &now, &push.code)
        }
        .map_err(|e| format!("title+{:#x} not changed back: {e}", push.read))
    })
}

/// Has `change` change every one of `places`, or none: where one fails, `back`
/// changes those before it back. What could not be changed back is in the error.
fn all_or_none<T>(
    places: &[T],
    mut change: impl FnMut(&T) -> Result<(), String>,
    mut back: impl FnMut(&T) -> Result<(), String>,
) -> Result<(), String> {
    for (done, place) in places.iter().enumerate() {
        if let Err(mut why) = change(place) {
            for changed in places[..done].iter().rev() {
                if let Err(stays) = back(changed) {
                    why = format!("{why}; {stays}, so a full ring is waited for there alone");
                }
            }
            return Err(why);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

    use super::*;

    #[test]
    fn both_places_read_the_one_count() {
        for push in &PUSHES {
            assert_eq!(push.code[..2], [0x8b, 0x05]);
            let by = i32::from_le_bytes(push.code[2..].try_into().unwrap());
            assert_eq!((push.read + push.code.len()).wrapping_add_signed(by as isize), COUNT);
        }
        assert_eq!(u32::from_le_bytes(FULL_TEST[1..5].try_into().unwrap()), PLACES);
    }

    #[test]
    fn each_mark_is_told_of_once_and_a_full_ring_is_always_looked_at() {
        assert_eq!(quiet_from(96), 111);
        assert_eq!(quiet_from(111), 111);
        assert_eq!(quiet_from(112), 119);
        for now in 120..=PLACES {
            assert_eq!(quiet_from(now), PLACES - 1);
        }
    }

    #[test]
    fn a_ring_that_is_full_again_and_again_is_told_of_once() {
        let told = AtomicU32::new(0);
        let seen = [95, 96, 100, 111, 96, 119, 112, 120, 127, PLACES, PLACES, 100, PLACES];
        let first: Vec<_> = seen.into_iter().filter(|&now| first_time(now, &told)).collect();
        assert_eq!(first, [96, 119, 120, PLACES]);
        // Full at the first look: the marks below it are not told of any more.
        let told = AtomicU32::new(0);
        assert!(first_time(PLACES, &told));
        assert!((0..=PLACES).all(|now| !first_time(now, &told)));
        // What comes again and again is told of at the first and each doubling.
        let count = AtomicU64::new(0);
        let lines: Vec<_> = (0..1000).filter_map(|_| to_tell(&count)).collect();
        assert_eq!(lines, [1, 2, 4, 8, 16, 32, 64, 128, 256, 512]);
    }

    #[test]
    fn both_places_are_changed_or_none() {
        // (which change fails, which way back fails, what is changed at the end)
        for (fails, stays, left) in [(None, None, 3), (Some(0), None, 0), (Some(1), None, 0), (Some(2), None, 0), (Some(2), Some(0), 1)] {
            let changed = std::cell::RefCell::new(Vec::new());
            let done = all_or_none(
                &[0, 1, 2],
                |&place| {
                    if Some(place) == fails {
                        return Err(format!("{place} fails"));
                    }
                    changed.borrow_mut().push(place);
                    Ok(())
                },
                |&place| {
                    if Some(place) == stays {
                        return Err(format!("{place} stays"));
                    }
                    changed.borrow_mut().retain(|&p| p != place);
                    Ok(())
                },
            );
            assert_eq!(changed.borrow().len(), left);
            assert_eq!(done.is_ok(), fails.is_none());
            let why = done.err().unwrap_or_default();
            assert_eq!(why.contains("stays"), stays.is_some(), "{why}");
        }
    }

    #[test]
    fn a_ring_that_stays_full_is_given_up_with_the_lock_held() {
        let held = std::cell::Cell::new(true);
        let looks = std::cell::Cell::new(0);
        let full = wait_for_room(
            || {
                assert!(held.get());
                looks.set(looks.get() + 1);
                PLACES
            },
            || assert!(held.replace(false)),
            || assert!(!held.replace(true)),
            Duration::from_millis(5),
        );
        assert_eq!(full, PLACES);
        assert!(held.get() && looks.get() > 1);
    }

    static HELD: AtomicBool = AtomicBool::new(false);

    extern "system" fn lock(_: usize) -> usize {
        while HELD.swap(true, Ordering::Acquire) {
            std::thread::yield_now();
        }
        0
    }

    extern "system" fn unlock(_: usize) -> usize {
        assert!(HELD.swap(false, Ordering::Release));
        0
    }

    /// The title's code at a place, with its lock, its read and its test: it
    /// gives 1 where it goes the way for a full ring, else 0. The lock is
    /// given back by the caller.
    #[test]
    fn an_entry_waits_until_a_thread_took_one_out() {
        // SAFETY: the test's own memory, never freed, laid out as the title.
        let base = unsafe {
            let base = VirtualAlloc(std::ptr::null(), 0x9c3_c000, MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!base.is_null());
            for page in [0x43c_3000, 0x4e9_b000, 0x9c3_b000] {
                assert!(!VirtualAlloc(base.byte_add(page), 0x1000, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
            }
            base as usize
        };
        let write = |at: usize, code: &[u8]| {
            // SAFETY: inside the pages above, which nothing runs yet.
            unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len()) };
        };
        let jump = |to: extern "system" fn(usize) -> usize| {
            let mut code = vec![0xff, 0x25, 0, 0, 0, 0];
            code.extend((to as *const () as u64).to_le_bytes());
            code
        };
        write(UNLOCK, &jump(unlock)[..]);
        write(LOCK, &jump(lock)[..]);
        for push in &PUSHES {
            let at = push.read - LOCKED_LEN;
            // push rbx; sub rsp, 20h; mov rbx, rcx
            write(at - 8, &[0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xcb]);
            write(at, &LOCKED);
            let by = i32::try_from(LOCK as i64 - push.read as i64).unwrap();
            write(at + LOCKED.len(), &by.to_le_bytes());
            write(push.read, &push.code);
            write(push.read + push.code.len(), &FULL_TEST);
            let test_end = push.read + push.code.len() + FULL_TEST.len();
            // je +8; xor eax, eax; add rsp, 20h; pop rbx; ret;
            // mov eax, 1; add rsp, 20h; pop rbx; ret
            write(test_end, &8i32.to_le_bytes());
            write(test_end + 4, &[0x31, 0xc0, 0x48, 0x83, 0xc4, 0x20, 0x5b, 0xc3]);
            write(test_end + 12, &[0xb8, 1, 0, 0, 0, 0x48, 0x83, 0xc4, 0x20, 0x5b, 0xc3]);
        }
        // SAFETY: the code above, which nothing runs yet.
        unsafe { place(base) }.unwrap();
        // SAFETY: the title's count in the pages above.
        let count = unsafe { &*((base + COUNT) as *const AtomicU32) };
        for push in &PUSHES {
            // SAFETY: the function written above.
            let full: extern "system" fn(usize) -> u32 =
                unsafe { std::mem::transmute(base + push.read - LOCKED_LEN - 8) };
            // With room, right away.
            for some in [0, 95, 100, PLACES - 1] {
                count.store(some, Ordering::Relaxed);
                assert_eq!(full(7), 0);
                assert_eq!(count.load(Ordering::Relaxed), some);
                unlock(7);
            }
            // Full, until another thread takes an entry out under the lock.
            count.store(PLACES, Ordering::Relaxed);
            std::thread::scope(|threads| {
                threads.spawn(|| {
                    std::thread::sleep(Duration::from_millis(20));
                    lock(7);
                    count.store(PLACES - 1, Ordering::Relaxed);
                    unlock(7);
                });
                assert_eq!(full(7), 0, "the title's way for a full ring is not taken");
            });
            assert_eq!(count.load(Ordering::Relaxed), PLACES - 1);
            assert!(HELD.load(Ordering::Relaxed), "the title goes on with the lock");
            unlock(7);
        }
    }

    #[test]
    fn other_code_and_another_build_are_left_alone() {
        // SAFETY: another build's image is not read or written.
        unsafe { install("0000", 0) };
        let page = vec![0u8; 0x1000];
        // SAFETY: only read, and refused at the first look.
        let refused = unsafe { place((page.as_ptr() as usize).wrapping_sub(0x43c_3000)) };
        assert!(refused.unwrap_err().contains("0x43c3b46"));
    }
}
