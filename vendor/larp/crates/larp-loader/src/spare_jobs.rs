//! The title's pool of jobs found empty by the workers that empty it (build
//! 1.0.2.1): the picture stands still, and the title breaks at `+0x54a19`.
//!
//! What the title gives to its workers it takes from a pool of a fixed count,
//! and a job goes back once a worker has done it. With the pool empty, the
//! function at `+0x548c0` waits for a job: up to 10,000 looks, most of them a
//! pause and every sixteenth a sleep, and then an `int3`. Workers ask for jobs
//! too: one that ends a task of a person in the game hands on what is left to
//! clean up. With the pool empty all of them can come to wait there. Nobody is
//! left to do a job then, and none ever goes back. More processors than the
//! console's and more frames a second make it likelier.
//!
//! **Off unless asked for** (`LARP_SPARE_JOBS=1`). What is said below of who
//! owns a job, ends it and gives it back is read from this one build by one
//! reader, and no run is known in which a job of ours stood in. Without the
//! switch nothing here is done: no hook, no memory.
//!
//! Where that wait begins, the function goes by [`empty`] and is given one of
//! [`COUNT`] jobs of our own. Where the title gives a job back, it goes by
//! [`done`], which keeps ours apart. The pool itself is taken from and given
//! to by the title's own code, as before. The wait stays for a caller that
//! also asks for the job's number in the pool, and for all once as many are out
//! as may be.
//!
//! **How many may be out.** A job waits for its worker in a ring of 2,048
//! places, one ring for each priority of a queue, and stands in one ring at a
//! time. Who puts a job into a full ring (`+0x4da41c0`) waits there without
//! end; nothing is written over and nothing left out. A worker does that from
//! inside a job, so with all of them there nobody is left to empty the ring.
//! Until now the count of the title's pool bounded what can stand in one.
//! So the jobs of the pool and ours that are out are never more than [`ROOM`]
//! together, whatever their priorities: every ring has places left even if all
//! of them stand in it, for what the title puts there that is not from its
//! pool. A pool of that many jobs or more gets none of ours.
//!
//! **Which pool, and who gives back.** The title has one pointer to this pool,
//! at `+0x764a8f0`. Five functions of the build name it:
//! - `+0x5b7b0e0` makes the pool, of jobs of 130h bytes, and stores it;
//! - `+0x548c0` takes a job, from this pool only, for all its 292 callers. It
//!   names the pool once more to work out a job's number, for a caller that
//!   asks for it;
//! - `+0x256fa70` runs a job, counts down the holders at 12Ch in it, and gives
//!   the job back at [`GIVE_AT`] when none is left. That is one for a job
//!   whose number nobody asked for;
//! - `+0x500a260` only looks whether there is a pool;
//! - `+0x258dcc0` takes the pool down at the end.
//!
//! So a job of ours comes back at [`GIVE_AT`] and nowhere else. [`lend`] still
//! looks that the pool is that one, and [`Places`] knows of every place
//! whether it is out: only one that is comes back, and only once. What else
//! points into our jobs is counted and goes nowhere, in particular not into the
//! title's pool.
//!
//! The fault and the two places were found by the PengVIn authors and by
//! OreoFR (Mandy), both GPL-3.0-or-later; the code is our own.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};

const SWITCH: &str = "LARP_SPARE_JOBS";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The function's look at the pool: mov rax, [r12+20h]; cmp eax, 1FFFEh;
/// je [`WAIT_AT`]
const LOOK_AT: usize = 0x5_4907;
const LOOK: [u8; 12] = [0x49, 0x8b, 0x44, 0x24, 0x20, 0x3d, 0xfe, 0xff, 0x01, 0x00, 0x74, 0x6f];
/// The wait's beginning: mov [rsp+28h], r14; mov [rsp+30h], rdi. The pool is
/// in `r12`, the request in `rsi`.
const WAIT_AT: usize = 0x5_4982;
const WAIT: [u8; 10] = [0x4c, 0x89, 0x74, 0x24, 0x28, 0x48, 0x89, 0x7c, 0x24, 0x30];
/// The wait's end, with the job in `rbx`: mov rdi, [rsp+30h];
/// mov r14, [rsp+28h]
const WAITED_AT: usize = 0x5_4a3b;
const WAITED: [u8; 10] = [0x48, 0x8b, 0x7c, 0x24, 0x30, 0x4c, 0x8b, 0x74, 0x24, 0x28];

/// A worker gives the job in `rsi` back: mov rcx, [the pool]; mov rax, rsi;
/// xor edx, edx; mov r9d, 0FFFE0000h; sub rax, [rcx]; mov r8d, [rcx+8];
/// div r8
const GIVE_AT: usize = 0x256_fd63;
const GIVE: [u8; 28] = [
    0x48, 0x8b, 0x0d, 0x86, 0xab, 0x0d, 0x05, 0x48, 0x89, 0xf0, 0x31, 0xd2, 0x41, 0xb9, 0x00, 0x00, 0xfe, 0xff, 0x48, 0x2b,
    0x01, 0x44, 0x8b, 0x41, 0x08, 0x49, 0xf7, 0xf0,
];
/// The load of the pool in it, which our jump replaces.
const GIVE_LOAD: usize = 7;
/// The end of the giving: lock cmpxchg [rcx+20h], r9; jne back;
/// cmp qword [rcx+18h], 0; jne to a call for who watches the pool
const GIVEN_AT: usize = 0x256_fde6;
const GIVEN: [u8; 15] = [0xf0, 0x4c, 0x0f, 0xb1, 0x49, 0x20, 0x75, 0xd7, 0x48, 0x83, 0x79, 0x18, 0x00, 0x75, 0x2a];

/// In a request's flags (at 8): the caller wants the job's number too.
const NUMBERED: u8 = 0x10;
/// The bytes of a job, and where the pool has them.
const JOB: usize = 0x130;
const JOB_BYTES_AT: usize = 8;

/// In the pool, the count of its jobs (u32).
const JOBS_AT: usize = 0xc;

/// The places of a ring, and those kept free of the pool's jobs and ours.
const RING: usize = 2_048;
const KEPT: usize = 256;
/// The most jobs of the pool and of ours together.
const ROOM: usize = RING - KEPT;
/// Jobs of our own, each on cache lines of its own as the title's are.
const COUNT: usize = ROOM;
const PLACE: usize = JOB.next_multiple_of(64);

/// The first of our jobs and the bytes of all, the address of the title's
/// pointer to its pool, and where the title goes on. All are written before
/// the title's code is changed; no title thread is there yet.
static FIRST: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
static POOL: AtomicUsize = AtomicUsize::new(0);
static WAITS: AtomicUsize = AtomicUsize::new(0);
static TAKEN: AtomicUsize = AtomicUsize::new(0);
static GIVES: AtomicUsize = AtomicUsize::new(0);
static GAVE: AtomicUsize = AtomicUsize::new(0);

/// Places that came back, how many were ever taken from the end (only places
/// that were used are ever in memory), and a bit for each that is out.
struct Places {
    back: Vec<u32>,
    used: u32,
    out: [u64; COUNT / 64],
}

impl Places {
    const fn new() -> Self {
        Self { back: Vec::new(), used: 0, out: [0; COUNT / 64] }
    }

    /// A place that is not out, which it is from now on, unless `most` are out.
    fn take(&mut self, most: usize) -> Option<u32> {
        if self.out() >= most {
            return None;
        }
        let place = match self.back.pop() {
            Some(place) => place,
            None if (self.used as usize) < COUNT => {
                self.used += 1;
                self.used - 1
            }
            None => return None,
        };
        self.out[place as usize / 64] |= 1 << (place % 64);
        Some(place)
    }

    /// Takes back the job that begins `at` bytes into ours. `false`: none
    /// begins there, or it is not out.
    fn give(&mut self, at: usize) -> bool {
        let place = at / PLACE;
        if !at.is_multiple_of(PLACE) || place >= COUNT || self.out[place / 64] >> (place % 64) & 1 == 0 {
            return false;
        }
        self.out[place / 64] &= !(1 << (place % 64));
        self.back.push(place as u32);
        true
    }

    fn out(&self) -> usize {
        self.used as usize - self.back.len()
    }
}

static PLACES: Mutex<Places> = Mutex::new(Places::new());

fn places() -> MutexGuard<'static, Places> {
    PLACES.lock().unwrap_or_else(|e| e.into_inner())
}

/// How many of ours may be out beside a pool of `count` jobs of `bytes` each:
/// none for jobs of another size, or for a pool without a count.
fn beside(bytes: u32, count: u32) -> usize {
    if bytes as usize != JOB || count == 0 { 0 } else { ROOM.saturating_sub(count as usize) }
}

/// The bytes of a job and the count of jobs in `pool`.
///
/// # Safety
/// `pool` is a pool of the title's that it has made and not taken down.
unsafe fn made(pool: *const u8) -> (u32, u32) {
    // SAFETY: two words of the pool, written once as it is made.
    unsafe { (pool.add(JOB_BYTES_AT).cast::<u32>().read(), pool.add(JOBS_AT).cast::<u32>().read()) }
}

/// Once a frame: a line, the first time the pool is there, with its count and
/// how many of ours may be out beside it.
pub fn look() {
    static SAID: AtomicBool = AtomicBool::new(false);
    let at = POOL.load(Ordering::Relaxed);
    if at == 0 || SAID.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: the title's pointer to its pool, in the image; it stays 0 until
    // the pool is made, and the pool stays until the title's end.
    let (bytes, count) = unsafe {
        let pool = (at as *const *const u8).read_volatile();
        if pool.is_null() {
            return;
        }
        made(pool)
    };
    SAID.store(true, Ordering::Relaxed);
    let room = beside(bytes, count);
    tracing::info!("spare jobs: the title's pool has {count} jobs of {bytes} bytes; up to {room} of ours may be out beside them");
}

/// A job of ours for the title, whose pool `pool` is empty; 0 where the
/// title is to wait: another pool than the one a job goes back to, jobs of
/// another size than ours, or as many of ours out as may be ([`beside`]).
extern "system" fn lend(pool: *const u8) -> usize {
    static LENT: AtomicU64 = AtomicU64::new(0);
    // SAFETY: the title's pointer to its pool, written once as the pool is made.
    if unsafe { (POOL.load(Ordering::Relaxed) as *const *const u8).read_volatile() } != pool {
        return 0;
    }
    // SAFETY: the pool the title just looked at.
    let (bytes, count) = unsafe { made(pool) };
    let most = beside(bytes, count);
    let (place, out) = {
        let mut places = places();
        let Some(place) = places.take(most) else { return 0 };
        (place, places.out())
    };
    // Relaxed: only a count.
    let n = LENT.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::warn!("spare jobs: the title's pool of jobs is empty; {n} of ours stood in so far, {out} are out now");
    }
    FIRST.load(Ordering::Relaxed) + place as usize * PLACE
}

/// Jobs that were not taken back.
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// One of our jobs is done.
extern "system" fn take_back(job: usize) {
    let at = job - FIRST.load(Ordering::Relaxed);
    if places().give(at) {
        return;
    }
    // Relaxed: only a count.
    let n = REFUSED.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::error!("spare jobs: a job came back that is not out ({at:#x} bytes into ours) and is left alone; {n} so far");
    }
}

/// Where the title begins to wait for a job. The wait begins with a call on
/// every way, so nothing a call may change is needed here, and the stack lies
/// on 16 bytes. With a job of ours the title goes on behind its wait, which
/// has not yet put `r14` and `rdi` aside.
#[unsafe(naked)]
extern "system" fn empty() {
    core::arch::naked_asm!(
        "test byte ptr [rsi + 8], {numbered}",
        "jnz 2f",
        "sub rsp, 0x20",
        "mov rcx, r12",
        "call {lend}",
        "add rsp, 0x20",
        "test rax, rax",
        "jz 2f",
        "mov rbx, rax",
        "jmp [rip + {taken}]",
        "2:",
        "mov [rsp + 0x28], r14",
        "mov [rsp + 0x30], rdi",
        "jmp [rip + {waits}]",
        numbered = const NUMBERED,
        lend = sym lend,
        taken = sym TAKEN,
        waits = sym WAITS,
    )
}

/// Where the title gives the job in `rsi` back. The title's next
/// instructions write `rax` and the flags anew, so a job of the title's own
/// finds all it needs as it was. One of ours was never in the pool: the title
/// goes on behind the giving. There a job of the title's comes from a call or
/// from the loop, which leave nothing in the general registers a call may
/// change; the vector registers are kept.
#[unsafe(naked)]
extern "system" fn done() {
    core::arch::naked_asm!(
        "mov rax, rsi",
        "sub rax, [rip + {first}]",
        "cmp rax, [rip + {bytes}]",
        "jb 2f",
        "mov rcx, [rip + {pool}]",
        "mov rcx, [rcx]",
        "jmp [rip + {gives}]",
        "2:",
        "sub rsp, 0x80",
        "movups [rsp + 0x20], xmm0",
        "movups [rsp + 0x30], xmm1",
        "movups [rsp + 0x40], xmm2",
        "movups [rsp + 0x50], xmm3",
        "movups [rsp + 0x60], xmm4",
        "movups [rsp + 0x70], xmm5",
        "mov rcx, rsi",
        "call {take_back}",
        "movups xmm0, [rsp + 0x20]",
        "movups xmm1, [rsp + 0x30]",
        "movups xmm2, [rsp + 0x40]",
        "movups xmm3, [rsp + 0x50]",
        "movups xmm4, [rsp + 0x60]",
        "movups xmm5, [rsp + 0x70]",
        "add rsp, 0x80",
        "jmp [rip + {gave}]",
        first = sym FIRST,
        bytes = sym BYTES,
        pool = sym POOL,
        gives = sym GIVES,
        take_back = sym take_back,
        gave = sym GAVE,
    )
}

/// Places both in the image mapped at `base`, whose original BLAKE3 is
/// `hash`, with `LARP_SPARE_JOBS=1`.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
pub unsafe fn install(hash: &str, base: usize) {
    // SAFETY: by contract.
    unsafe { install_as(larp_core::switch::asked(SWITCH), hash, base) };
}

/// [`install`] of what the switch says: only an on word does anything.
///
/// # Safety
/// As [`install`]. Without an on word `base` is not looked at.
unsafe fn install_as(asked: Option<bool>, hash: &str, base: usize) {
    const WITHOUT: &str = "the title may stop once its pool of jobs runs empty";
    if asked != Some(true) {
        tracing::info!("spare jobs: off, the title's code stays as it is ({SWITCH}=1 turns them on)");
        return;
    }
    if hash != BUILD {
        tracing::info!("spare jobs: another build; {WITHOUT}");
        return;
    }
    // SAFETY: by contract, the build the offsets are for.
    match unsafe { place(base) } {
        Ok(()) => tracing::info!("hook: jobs of ours stand in when the title's pool of jobs is empty (title+{WAIT_AT:#x})"),
        Err(why) => tracing::warn!("spare jobs: {why}; {WITHOUT}"),
    }
}

/// # Safety
/// The code at the offsets above from `base` is mapped, stays so, and no
/// thread runs it.
unsafe fn place(base: usize) -> Result<(), String> {
    for (rva, code) in
        [(LOOK_AT, &LOOK[..]), (WAIT_AT, &WAIT), (WAITED_AT, &WAITED), (GIVE_AT, &GIVE), (GIVEN_AT, &GIVEN)]
    {
        // SAFETY: by contract.
        if unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } != code {
            return Err(format!("the code at title+{rva:#x} is not the code expected"));
        }
    }
    // SAFETY: a new allocation of zeros, never freed.
    let first = unsafe { VirtualAlloc(std::ptr::null(), COUNT * PLACE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
    if first == 0 {
        return Err("no memory for jobs of ours".into());
    }
    let load = GIVE_AT + GIVE_LOAD;
    let pool = i32::from_le_bytes(GIVE[3..GIVE_LOAD].try_into().expect("four bytes"));
    for (to, value) in [
        (&FIRST, first),
        (&BYTES, COUNT * PLACE),
        (&POOL, (base + load).wrapping_add_signed(pool as isize)),
        (&WAITS, base + WAIT_AT + WAIT.len()),
        (&TAKEN, base + WAITED_AT + WAITED.len()),
        (&GIVES, base + load),
        (&GAVE, base + GIVEN_AT + GIVEN.len()),
    ] {
        to.store(value, Ordering::Relaxed);
    }
    // The way back first: without it no job of ours may go out.
    // SAFETY: whole instructions, compared above and by `replace`, which the
    // title enters at the first alone; each of ours does what they did or goes
    // on where the title does with its job, on the same stack.
    unsafe {
        crate::replace(base + GIVE_AT, &GIVE[..GIVE_LOAD], done as *const () as usize)
            .map_err(|e| format!("title+{GIVE_AT:#x} not changed: {e}"))?;
        crate::replace(base + WAIT_AT, &WAIT, empty as *const () as usize)
            .map_err(|e| format!("title+{WAIT_AT:#x} not changed: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Memory::PAGE_EXECUTE_READWRITE;

    use super::*;

    #[test]
    fn the_places_are_those_the_titles_code_names() {
        assert_eq!(LOOK[10], 0x74, "je rel8");
        assert_eq!(LOOK_AT + LOOK.len() + LOOK[11] as usize, WAIT_AT);
        let pool = i32::from_le_bytes(GIVE[3..7].try_into().unwrap());
        assert_eq!((GIVE_AT + GIVE_LOAD).wrapping_add_signed(pool as isize), 0x764_a8f0);
        assert_eq!(GIVEN[6], 0x75, "the loop behind the exchange");
        assert!(COUNT <= u32::MAX as usize && PLACE >= JOB);
    }

    /// `call` runs a piece of the title's code at `at` with a request in
    /// `rsi`, a pool in `r12`, and marks in `rdi` and `r14`; `rbx` is 0. It
    /// comes back through one of the two ends below with `rax`.
    #[unsafe(naked)]
    unsafe extern "system" fn call(_rsi: usize, _r12: usize, _at: usize) -> usize {
        core::arch::naked_asm!(
            "push rbx",
            "push rsi",
            "push rdi",
            "push r12",
            "push r14",
            "sub rsp, 0x40",
            "mov rsi, rcx",
            "mov r12, rdx",
            "mov edi, 0xd1",
            "mov r14d, 0x14",
            "xor ebx, ebx",
            "jmp r8",
        )
    }

    /// The end of [`call`] with a job: `rbx`, or 1 if a mark is not as it was.
    #[unsafe(naked)]
    extern "system" fn with_job() {
        core::arch::naked_asm!(
            "mov rax, rbx",
            "cmp edi, 0xd1",
            "jne 2f",
            "cmp r14d, 0x14",
            "je 3f",
            "2:",
            "mov eax, 1",
            "3:",
            "add rsp, 0x40",
            "pop r14",
            "pop r12",
            "pop rdi",
            "pop rsi",
            "pop rbx",
            "ret",
        )
    }

    /// The end of [`call`] in the title's wait: the sum of the two marks the
    /// wait put aside on the stack.
    #[unsafe(naked)]
    extern "system" fn in_wait() {
        core::arch::naked_asm!(
            "mov rax, [rsp + 0x28]",
            "add rax, [rsp + 0x30]",
            "add rsp, 0x40",
            "pop r14",
            "pop r12",
            "pop rdi",
            "pop rsi",
            "pop rbx",
            "ret",
        )
    }
    const WAITING: usize = 0xd1 + 0x14;

    /// Behind the load of the pool: the pool in `rcx`.
    #[unsafe(naked)]
    extern "system" fn to_the_pool() {
        core::arch::naked_asm!("mov rbx, rcx", "jmp {end}", end = sym with_job)
    }

    /// Behind the giving back: 2.
    #[unsafe(naked)]
    extern "system" fn gave() {
        core::arch::naked_asm!("mov ebx, 2", "jmp {end}", end = sym with_job)
    }

    /// Memory laid out as the title, with its code at the two places and ends
    /// of the test's own where that code goes on.
    fn title() -> usize {
        let commit = |at: usize, len: usize, kind| {
            // SAFETY: the test's own memory, never freed.
            let got = unsafe { VirtualAlloc(at as *const _, len, kind, PAGE_EXECUTE_READWRITE) };
            assert!(!got.is_null());
            got as usize
        };
        let base = commit(0, 0x764_c000, MEM_RESERVE);
        for page in [0x5_4000, 0x256_f000, 0x764_a000] {
            commit(base + page, 0x1000, MEM_COMMIT);
        }
        let jump = |to: extern "system" fn()| {
            let mut code = vec![0xff, 0x25, 0, 0, 0, 0];
            code.extend((to as *const () as u64).to_le_bytes());
            code
        };
        for (at, code) in [
            (LOOK_AT, LOOK.to_vec()),
            (WAIT_AT, WAIT.to_vec()),
            (WAIT_AT + WAIT.len(), jump(in_wait)),
            (WAITED_AT, WAITED.to_vec()),
            (WAITED_AT + WAITED.len(), jump(with_job)),
            (GIVE_AT, GIVE.to_vec()),
            (GIVEN_AT, GIVEN.to_vec()),
            (GIVEN_AT + GIVEN.len(), jump(gave)),
        ] {
            // SAFETY: inside the pages above.
            unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len()) };
        }
        base
    }

    /// One test, as all of it is about the same jobs of ours.
    #[test]
    fn an_empty_pool_lends_ours_and_each_comes_back_to_us() {
        let base = title();
        // SAFETY: the memory above, which nothing runs yet.
        unsafe { place(base) }.unwrap();
        // The load of the pool alone, in place of the giving that follows it.
        GIVES.store(to_the_pool as *const () as usize, Ordering::Relaxed);

        // A pool: its first job, a job's bytes and the count, and at 20h the
        // first free one.
        const JOBS: usize = 1_000;
        let words = |bytes: usize, jobs: usize| bytes as u64 | (jobs as u64) << 32;
        let mut pool = [0x1000u64, words(JOB, JOBS), 0, 0, 0x1_fffe, 0, 0];
        let pool_at = pool.as_ptr() as usize;
        // SAFETY: the title's pointer to its pool.
        unsafe { ((base + 0x764_a8f0) as *mut usize).write(pool_at) };
        let request = |flags: u64| [0u64, flags];
        let (plain, numbered) = (request(0x0f), request(u64::from(NUMBERED)));
        // SAFETY: the title's code as above, with what it reads.
        let want = |request: &[u64; 2]| unsafe { call(request.as_ptr() as usize, pool_at, base + LOOK_AT) };
        // SAFETY: as above.
        let give = |job: usize| unsafe { call(job, pool_at, base + GIVE_AT) };

        // A job of the title's own goes to its pool.
        assert_eq!(give(0x1000 + JOB), pool_at);
        // A caller that wants the job's number waits as before.
        assert_eq!(want(&numbered), WAITING);

        let a = want(&plain);
        let first = FIRST.load(Ordering::Relaxed);
        assert_eq!(a, first);
        let b = want(&plain);
        assert_eq!(b, first + PLACE);
        // SAFETY: a job of ours, all of it.
        unsafe { std::ptr::write_bytes(b as *mut u8, 0xff, JOB) };
        assert_eq!(give(a), 2, "behind the title's giving back");
        assert_eq!(want(&plain), a, "and free again");

        // A pool of jobs of another size is waited for, and one of so many jobs
        // that two of ours are too many. One is out.
        for (bytes, jobs) in [(JOB + 1, JOBS), (JOB - 1, JOBS), (PLACE, JOBS), (JOB, ROOM - 1), (JOB, ROOM), (JOB, 0)] {
            pool[1] = words(bytes, jobs);
            std::hint::black_box(&mut pool);
            assert_eq!(give(b), 2);
            assert_eq!(places().out(), 1);
            assert_eq!(want(&plain), WAITING, "{bytes} {jobs}");
            pool[1] = words(JOB, JOBS);
            std::hint::black_box(&mut pool);
            assert_eq!(want(&plain), b);
        }

        // Another pool, just like it but not the one jobs go back to.
        let twin = pool;
        // SAFETY: as `want`, with the other pool.
        let other = unsafe { call(plain.as_ptr() as usize, twin.as_ptr() as usize, base + LOOK_AT) };
        assert_eq!(other, WAITING);
        // A job comes back once, and only from where one begins.
        let refused = || REFUSED.load(Ordering::Relaxed);
        assert_eq!(refused(), 0);
        assert_eq!(give(b), 2);
        assert_eq!(give(b), 2, "behind the title's giving back, not into its pool");
        assert_eq!(give(a + 8), 2);
        assert_eq!(give(first + 9 * PLACE), 2, "never lent");
        assert_eq!(refused(), 3);
        assert_eq!(places().back, [1]);
        assert_eq!(want(&plain), b, "lent to one at a time");

        // As many as fit beside the pool's, and then the wait.
        const BESIDE: usize = ROOM - JOBS;
        let mut all = vec![a, b];
        all.extend((2..BESIDE).map(|_| want(&plain)));
        assert_eq!(want(&plain), WAITING);
        assert_eq!(JOBS + places().out() + KEPT, RING, "places are left in a ring with all of them");
        all.sort_unstable();
        assert!(all.iter().enumerate().all(|(i, &job)| job == first + i * PLACE));
        // One comes back, and one more may go out.
        assert_eq!(give(all[7]), 2);
        assert_eq!(want(&plain), all[7]);
        assert_eq!(want(&plain), WAITING);
        // The first and the last come back to us, their neighbours do not.
        assert_eq!(give(first), 2);
        assert_eq!(give(first + (BESIDE - 1) * PLACE), 2);
        assert_eq!(give(first - JOB), pool_at);
        assert_eq!(give(first + COUNT * PLACE), pool_at);
        assert_eq!(places().back.len(), 2);
        assert_eq!(refused(), 3);
    }

    #[test]
    fn the_pool_and_ours_never_fill_a_ring() {
        for jobs in 1..=2 * RING {
            let most = beside(JOB as u32, jobs as u32);
            assert!(most == 0 || jobs + most <= RING - KEPT);
            let mut places = Places::new();
            if [1, 1_000, ROOM - 1, ROOM, RING].contains(&jobs) {
                assert_eq!(std::iter::from_fn(|| places.take(most)).count(), ROOM.saturating_sub(jobs));
            }
        }
        assert_eq!(beside(JOB as u32, u32::MAX), 0);
        assert_eq!(beside(JOB as u32, 0), 0, "a pool that says nothing of its count");
        assert_eq!(beside(0, 1), 0);
        const { assert!(COUNT.is_multiple_of(64) && KEPT > 0) };
    }

    #[test]
    fn a_place_is_out_from_its_taking_to_its_giving_back() {
        let mut places = Box::new(Places::new());
        assert!(!places.give(0), "never taken");
        let all: Vec<u32> = std::iter::from_fn(|| places.take(COUNT)).collect();
        assert_eq!(all, (0..COUNT as u32).collect::<Vec<_>>());
        assert_eq!(places.out(), COUNT);
        for at in [1, PLACE - 1, COUNT * PLACE, COUNT * PLACE + 7, usize::MAX] {
            assert!(!places.give(at), "{at:#x}");
        }
        for place in [0, 63, 64, COUNT - 1] {
            assert!(places.give(place * PLACE));
            assert!(!places.give(place * PLACE), "a second time");
        }
        assert_eq!(places.out(), COUNT - 4);
        let mut again: Vec<u32> = std::iter::from_fn(|| places.take(COUNT)).collect();
        again.sort_unstable();
        assert_eq!(again, [0, 63, 64, COUNT as u32 - 1]);
    }

    /// Nothing is mapped at 0: a look at the title's code there would end the
    /// process, and the memory for our jobs is asked for only behind that look.
    #[test]
    fn without_an_on_word_nothing_is_done() {
        for asked in [None, Some(false)] {
            // SAFETY: not looked at without an on word.
            unsafe { install_as(asked, BUILD, 0) };
        }
    }

    #[test]
    fn other_code_and_another_build_are_left_alone() {
        // SAFETY: another build's image is not read or written.
        unsafe { install_as(Some(true), "0000", 0) };
        let page = vec![0u8; 0x1000];
        // SAFETY: only read, and refused at the first look.
        let refused = unsafe { place((page.as_ptr() as usize).wrapping_sub(0x5_4000)) };
        assert!(refused.unwrap_err().contains("0x54907"));
    }
}
