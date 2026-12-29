//! Where every thread is: `LARP_STACKS=<seconds>[,<seconds>...]` prints
//! each thread's unwound stack as `module+rva` that many seconds after
//! [`dump_stacks_on_schedule`], to find what a title waits on.
//!
//! The title's own kill ([`dump_at_kill`]) has them too, from a thread made
//! before the title runs: the thread that kills only waits for it, a bounded
//! time, so that a lock a stopped thread holds cannot keep the process from
//! ending.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationThread, ThreadBasicInformation, ThreadQuerySetWin32StartAddress,
};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_FULL_AMD64, GetThreadContext, ReadProcessMemory,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetThreadDescription, OpenThread,
    ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION,
    THREAD_SUSPEND_RESUME,
};

use crate::crash::{MAX_FRAMES, locate, unwind_copy};

/// The most of a stack copied for a walk ([`frames_of`]), and the zeros after.
const COPY_BYTES: usize = 512 << 10;
const COPY_SLACK: usize = 64 << 10;

thread_local! {
    /// A walking thread's copy of the stack it walks, made before any suspend.
    static COPY: std::cell::RefCell<Vec<u8>> = std::cell::RefCell::new(vec![0; COPY_BYTES + COPY_SLACK]);
}

/// Reads `LARP_STACKS` and, if set, starts a thread that prints every
/// thread's stack at each listed time (seconds from now).
pub fn dump_stacks_on_schedule() {
    let Ok(list) = std::env::var("LARP_STACKS") else {
        return;
    };
    let times = parse_times(&list);
    let start = std::time::Instant::now();
    std::thread::spawn(move || {
        for at in times {
            std::thread::sleep(at.saturating_sub(start.elapsed()));
            dump_stacks();
        }
    });
}

/// Parses the comma-separated seconds of `LARP_STACKS` into sorted
/// durations. Non-finite or overflowing values saturate to
/// [`std::time::Duration::MAX`] instead of panicking (which would kill the
/// dump thread and print no stacks at all); finite negatives clamp to
/// zero, as before (non-finite values, including `-inf`, saturate to MAX).
fn parse_times(list: &str) -> Vec<std::time::Duration> {
    let mut times: Vec<std::time::Duration> = list
        .split(',')
        .filter_map(|t| t.trim().parse::<f64>().ok())
        .map(|t| {
            if !t.is_finite() {
                std::time::Duration::MAX
            } else if t <= 0.0 {
                std::time::Duration::ZERO
            } else if t >= u64::MAX as f64 {
                std::time::Duration::MAX
            } else {
                std::time::Duration::from_secs_f64(t)
            }
        })
        .collect();
    times.sort();
    times
}

/// `THREAD_BASIC_INFORMATION` (ntddk).
#[repr(C)]
struct BasicInfo {
    exit_status: i32,
    teb: *const usize,
    client_id: [usize; 2],
    affinity: usize,
    priority: i32,
    base_priority: i32,
}

/// `GetThreadContext` wants a 16-byte aligned context.
#[repr(C, align(16))]
struct Aligned(CONTEXT);

/// The ids of this process's threads, without the calling one.
fn other_threads() -> Option<Vec<u32>> {
    // SAFETY: plain queries and a snapshot of this process's threads.
    let (me, process, snapshot) = unsafe {
        (
            GetCurrentThreadId(),
            GetCurrentProcessId(),
            CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0),
        )
    };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut ids = Vec::new();
    // SAFETY: zeroed is a valid THREADENTRY32; its size is set before use.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    // SAFETY: `snapshot` is open; `entry` is sized.
    let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == process && entry.th32ThreadID != me {
            ids.push(entry.th32ThreadID);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    }
    // SAFETY: we opened it.
    unsafe { CloseHandle(snapshot) };
    Some(ids)
}

/// Where one thread is.
struct Stack {
    id: u32,
    name: String,
    start: usize,
    /// Its current and base scheduling priority (0-31).
    priority: (i32, i32),
    frames: Vec<u64>,
}

impl Stack {
    /// The stack of the thread `id`; `None` if it is gone. The thread is
    /// suspended only while its context and stack are read, into a buffer
    /// allocated beforehand (it may hold the heap lock).
    fn of(id: u32) -> Option<Stack> {
        // SAFETY: opens a thread of our own process.
        let thread = unsafe {
            OpenThread(
                THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                0,
                id,
            )
        };
        if thread.is_null() {
            return None;
        }
        let (frames, priority) = frames_of(thread);
        let stack = Stack { id, name: name_of(thread), start: start_of(thread), priority, frames };
        // SAFETY: we opened it.
        unsafe { CloseHandle(thread) };
        Some(stack)
    }

    fn text(&self) -> String {
        use std::fmt::Write;
        let (priority, base) = self.priority;
        let mut text = format!(
            "  thread {} \"{}\" start {} priority {priority} (base {base})",
            self.id,
            self.name,
            locate(self.start)
        );
        for (i, &pc) in self.frames.iter().enumerate() {
            let _ = write!(text, "\n    #{i:<2} {}", locate(pc as usize));
        }
        text
    }
}

/// Prints every other thread's stack to stderr, each in one write once its
/// thread runs again, so a slow pipe takes the stderr lock once per thread.
pub fn dump_stacks() {
    let Some(ids) = other_threads() else { return };
    eprintln!("larp: stacks of {} threads", ids.len());
    for stack in ids.into_iter().filter_map(Stack::of) {
        eprintln!("{}", stack.text());
    }
}

/// The most the stacks at the title's own kill add to the log, all lines.
const KILL_BYTES: usize = 256 << 10;
/// Of it, kept for the line that counts what was left out and the last one.
const END_BYTES: usize = 256;
/// How long the thread that kills the process waits for them.
const KILL_WAIT: Duration = Duration::from_secs(5);

/// The stacks at the title's own kill, made short: a thread that stands where
/// one before it does is only named ([`Listing::end`]), and what is past the
/// room is counted.
struct Listing {
    room: usize,
    /// The first thread at each stack, by the stack, and the others there.
    seen: HashMap<Vec<u64>, usize>,
    alike: Vec<(u32, Vec<String>)>,
    left_out: usize,
}

impl Listing {
    fn new(room: usize) -> Self {
        let room = room.saturating_sub(END_BYTES);
        Self { room, seen: HashMap::new(), alike: Vec::new(), left_out: 0 }
    }

    /// The line before the first stack.
    fn head(&mut self, threads: usize) -> String {
        let text = format!("larp: stacks of {threads} threads as the title ends itself, each place once");
        self.room = self.room.saturating_sub(text.len() + 1);
        text
    }

    /// What the names of the threads where `first` is too are listed after.
    fn group(first: u32) -> String {
        format!("  where thread {first} is: ")
    }

    /// Whether `bytes` more still fit; they are then taken.
    fn takes(&mut self, bytes: usize) -> bool {
        let fits = bytes <= self.room;
        if fits {
            self.room -= bytes;
        } else {
            self.left_out += 1;
        }
        fits
    }

    /// What to print for `stack` now, if anything.
    fn add(&mut self, stack: Stack) -> Option<String> {
        if let Some(&at) = self.seen.get(&stack.frames) {
            let name = format!("{} \"{}\"", stack.id, stack.name);
            let (first, others) = &self.alike[at];
            // The group's line and its end come with its first name, a comma with each other.
            let around = if others.is_empty() { Self::group(*first).len() + 1 } else { 2 };
            if self.takes(name.len() + around) {
                self.alike[at].1.push(name);
            }
            return None;
        }
        let text = stack.text();
        if !self.takes(text.len() + 1) {
            return None;
        }
        // One that could not be read is alike to no other.
        if !stack.frames.is_empty() {
            self.seen.insert(stack.frames, self.alike.len());
            self.alike.push((stack.id, Vec::new()));
        }
        Some(text)
    }

    /// The lines after the last stack.
    fn end(self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .alike
            .into_iter()
            .filter(|(_, others)| !others.is_empty())
            .map(|(first, others)| Self::group(first) + &others.join(", "))
            .collect();
        if self.left_out != 0 {
            lines.push(format!("  {} more threads left out, the list is long enough", self.left_out));
        }
        lines
    }
}

/// The thread that writes the stacks at the title's own kill, and how far it
/// is. Atomics only: a crash handler waits for no lock.
struct AtKill {
    writer: std::sync::OnceLock<std::thread::Thread>,
    /// The writer's thread id while it writes, else 0: Windows gives the id
    /// of a thread that ended to another one ([`Self::write`]).
    writer_id: AtomicU32,
    /// The thread that kills the process: its own report has its stack.
    killer: AtomicU32,
    asked: AtomicBool,
    done: AtomicBool,
    /// The killer waits no longer.
    late: AtomicBool,
}

static AT_KILL: AtKill = AtKill::new();

impl AtKill {
    const fn new() -> Self {
        Self {
            writer: std::sync::OnceLock::new(),
            writer_id: AtomicU32::new(0),
            killer: AtomicU32::new(0),
            asked: AtomicBool::new(false),
            done: AtomicBool::new(false),
            late: AtomicBool::new(false),
        }
    }

    /// Runs `list` as the writer, which is the calling thread, `id`.
    fn write(&self, id: u32, list: impl FnOnce()) {
        /// Dropped by a panic in `list` too (a closed console): the thread ends then.
        struct Writing<'a>(&'a AtKill);
        impl Drop for Writing<'_> {
            fn drop(&mut self) {
                self.0.writer_id.store(0, Ordering::Relaxed);
                // Release: pairs with `wait_done`, after the last line and the id.
                self.0.done.store(true, Ordering::Release);
            }
        }
        self.writer_id.store(id, Ordering::Relaxed);
        let _writing = Writing(self);
        list();
    }

    /// Whether the thread `id` is the one that writes now.
    fn is_writer(&self, id: u32) -> bool {
        self.writer_id.load(Ordering::Relaxed) == id
    }

    /// Waits at most `most` for the writer; tells it to stop if that was not enough.
    fn wait_done(&self, most: Duration) -> bool {
        let since = Instant::now();
        // Acquire: pairs with the writer's Release store, after its last line.
        while !self.done.load(Ordering::Acquire) {
            if since.elapsed() >= most {
                self.late.store(true, Ordering::Relaxed);
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }
}

/// Makes the thread [`dump_at_kill`] wakes; call once, before the title runs.
/// Starting it at the kill would need the loader's lock, which a stopped
/// thread can hold.
pub(crate) fn prepare_at_kill() {
    let spawned = std::thread::Builder::new().name("larp-kill-stacks".into()).spawn(|| {
        // Its copy buffer now, not from a heap the kill finds locked.
        COPY.with(|_| ());
        // Acquire: pairs with the killer's Release store, after its id.
        while !AT_KILL.asked.load(Ordering::Acquire) {
            std::thread::park();
        }
        // SAFETY: a plain query.
        AT_KILL.write(unsafe { GetCurrentThreadId() }, write_at_kill);
    });
    match spawned {
        Ok(writer) => {
            let _ = AT_KILL.writer.set(writer.thread().clone());
        }
        Err(e) => tracing::warn!("crash reports: no thread for the stacks at the title's own kill: {e}"),
    }
}

/// Prints where every thread of the process is, for the calling thread, which
/// is about to end it, and returns when that is done or [`KILL_WAIT`] is over.
pub(crate) fn dump_at_kill() {
    let Some(writer) = AT_KILL.writer.get() else { return };
    // SAFETY: a plain query.
    AT_KILL.killer.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
    AT_KILL.asked.store(true, Ordering::Release);
    writer.unpark();
    AT_KILL.wait_done(KILL_WAIT);
}

fn write_at_kill() {
    let since = Instant::now();
    let Some(mut ids) = other_threads() else { return };
    let killer = AT_KILL.killer.load(Ordering::Relaxed);
    ids.retain(|&id| id != killer);
    let mut listing = Listing::new(KILL_BYTES);
    eprintln!("{}", listing.head(ids.len()));
    for id in ids {
        if AT_KILL.late.load(Ordering::Relaxed) {
            eprintln!("larp: stacks: cut off, they took more than {} s", KILL_WAIT.as_secs());
            return;
        }
        if let Some(text) = Stack::of(id).and_then(|stack| listing.add(stack)) {
            eprintln!("{text}");
        }
    }
    for line in listing.end() {
        eprintln!("{line}");
    }
    eprintln!("larp: stacks: done in {} ms", since.elapsed().as_millis());
}

/// Whether the calling thread is writing the stacks at the kill now.
pub(crate) fn writing_at_kill() -> bool {
    // SAFETY: a plain query.
    AT_KILL.is_writer(unsafe { GetCurrentThreadId() })
}

/// For a fault in the thread that writes the stacks: it stops there for good,
/// and the kill goes on. Reported as any other, the fault would end the
/// process in the place of the title's own reason.
pub(crate) fn give_up_at_kill() -> ! {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        eprintln!("larp: stacks: cut off, a stack could not be read");
    }
    AT_KILL.done.store(true, Ordering::Release);
    loop {
        std::thread::park();
    }
}

/// The longest thread name printed.
const NAME_CHARS: usize = 64;

/// A thread's name as the log gets it: one short line, and of a path only the
/// file name, as for modules.
fn plain_name(name: &str) -> String {
    let file = name.rsplit(['\\', '/']).next().unwrap_or(name);
    file.chars().take(NAME_CHARS).map(|c| if c.is_control() { '?' } else { c }).collect()
}

/// Reads `(StackBase, StackLimit)` from a thread's `NT_TIB` (`teb + 8`,
/// `teb + 0x10`) through `ReadProcessMemory`, so an unmapped TEB of an
/// exiting thread fails cleanly instead of faulting inside the stack dumper.
fn read_stack_bounds(teb: *const usize) -> Option<(usize, usize)> {
    if teb.is_null() {
        return None;
    }
    let base_ptr = (teb as usize).checked_add(size_of::<usize>())?;
    let mut bounds = [0usize; 2];
    let mut read = 0usize;
    // SAFETY: reads our own process through the kernel into a stack buffer;
    // fails cleanly with 0 if `teb` was unmapped as the thread exited.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            base_ptr as *const c_void,
            bounds.as_mut_ptr().cast(),
            size_of::<[usize; 2]>(),
            &mut read,
        )
    } != 0;
    (ok && read == size_of::<[usize; 2]>()).then_some((bounds[0], bounds[1]))
}

/// The thread's frames and its current and base scheduling priority (0-31).
fn frames_of(thread: HANDLE) -> (Vec<u64>, (i32, i32)) {
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    // The copy's buffer is made now, before the suspend below (a suspended
    // thread may hold the heap's lock).
    COPY.with(|_| ());
    let mut info: BasicInfo = BasicInfo {
        exit_status: 0,
        teb: std::ptr::null(),
        client_id: [0; 2],
        affinity: 0,
        priority: 0,
        base_priority: 0,
    };
    // SAFETY: writes `info`, whose layout and size are the system's.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            ThreadBasicInformation,
            (&raw mut info).cast(),
            size_of::<BasicInfo>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status != 0 || info.teb.is_null() {
        return (frames, (0, 0));
    }
    // SAFETY: zeroed is a valid CONTEXT.
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    context.0.ContextFlags = CONTEXT_FULL_AMD64;
    // The stack is copied while the thread is suspended and unwound after
    // the resume, in the copy (`unwind_copy`): unwinding the live stack can
    // read pages the thread never committed and fault. The read goes through
    // the kernel, which fails where memory is missing instead of faulting;
    // the buffer was made before the suspend.
    COPY.with(|copy| {
        let mut copy = copy.borrow_mut();
        let mut got = None;
        // SAFETY: suspends, reads and resumes a thread that is not this one;
        // nothing between suspend and resume allocates or takes a lock the
        // thread could hold.
        unsafe {
            if SuspendThread(thread) == u32::MAX {
                return;
            }
            if GetThreadContext(thread, &mut context.0) != 0
                && let Some((high, low)) = read_stack_bounds(info.teb)
            {
                let rsp = context.0.Rsp as usize;
                let want = high.saturating_sub(rsp).min(COPY_BYTES);
                let mut read = 0usize;
                let ok = rsp >= low
                    && want > 0
                    && ReadProcessMemory(
                        GetCurrentProcess(),
                        rsp as *const c_void,
                        copy.as_mut_ptr().cast(),
                        want,
                        &mut read,
                    ) != 0;
                got = Some(if ok { want } else { read });
            }
            ResumeThread(thread);
        }
        if let Some(len) = got {
            copy[len..].fill(0);
            unwind_copy(context.0, &copy, len, &mut frames);
        }
    });
    (frames, (info.priority, info.base_priority))
}

fn start_of(thread: HANDLE) -> usize {
    let mut start = 0usize;
    // SAFETY: writes one pointer-sized start address.
    unsafe {
        NtQueryInformationThread(
            thread,
            ThreadQuerySetWin32StartAddress,
            (&raw mut start).cast(),
            size_of::<usize>() as u32,
            std::ptr::null_mut(),
        )
    };
    start
}

fn name_of(thread: HANDLE) -> String {
    let mut name = std::ptr::null_mut();
    // SAFETY: the system allocates the string; we free it with LocalFree.
    unsafe {
        if GetThreadDescription(thread, &mut name) < 0 || name.is_null() {
            return String::new();
        }
        let len = (0..).take_while(|&i| *name.add(i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
        LocalFree(name.cast::<c_void>());
        plain_name(&text)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CloseHandle, OpenThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION,
        THREAD_SUSPEND_RESUME, frames_of, parse_times, read_stack_bounds,
    };
    use std::sync::{Arc, Condvar, Mutex, mpsc};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc, VirtualFree,
    };
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;

    /// Valid inputs are unchanged by the clamp: sorted, exact durations.
    #[test]
    fn parse_times_keeps_valid_values() {
        assert_eq!(
            parse_times("5,2.5"),
            vec![
                std::time::Duration::from_secs_f64(2.5),
                std::time::Duration::from_secs_f64(5.0)
            ]
        );
    }

    /// Non-finite or overflowing values saturate instead of panicking:
    /// pre-fix, `Duration::from_secs_f64(inf)` panicked and killed the dump
    /// thread, so no stacks were ever printed.
    #[test]
    fn parse_times_saturates_non_finite() {
        assert_eq!(
            parse_times("inf,1e30"),
            vec![std::time::Duration::MAX, std::time::Duration::MAX]
        );
    }

    #[test]
    fn read_stack_bounds_reads_valid_tib_and_rejects_null() {
        assert_eq!(read_stack_bounds(std::ptr::null()), None);
        assert_eq!(read_stack_bounds(usize::MAX as *const usize), None);

        let tib: [usize; 3] = [0x1111, 0x7fff_0000, 0x7ffe_0000];
        assert_eq!(
            read_stack_bounds(tib.as_ptr()),
            Some((0x7fff_0000, 0x7ffe_0000))
        );
    }

    #[test]
    fn read_stack_bounds_returns_none_for_unmapped_teb() {
        // SAFETY: reserves and commits one inaccessible page for this test,
        // then frees it before returning.
        let page = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_NOACCESS,
            )
        };
        assert!(!page.is_null());
        assert_eq!(read_stack_bounds(page.cast()), None);
        // SAFETY: `page` was returned by `VirtualAlloc` above.
        assert_ne!(unsafe { VirtualFree(page, 0, MEM_RELEASE) }, 0);
    }

    #[inline(never)]
    fn grow_stack_and_wait(
        depth: usize,
        tid_tx: &mpsc::Sender<u32>,
        gate: &(Mutex<bool>, Condvar),
    ) {
        let mut buf = [0u8; 4096];
        std::hint::black_box(&mut buf);
        if depth > 0 {
            grow_stack_and_wait(depth - 1, tid_tx, gate);
            return;
        }
        // SAFETY: plain query of the calling thread's id.
        let tid = unsafe { GetCurrentThreadId() };
        tid_tx.send(tid).unwrap();
        let (lock, cv) = gate;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            ready = cv.wait(ready).unwrap();
        }
    }

    #[test]
    fn frames_of_unwinds_live_worker_after_stack_growth_and_survives_exited_thread() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (tid_tx, tid_rx) = mpsc::channel();
        let worker_gate = Arc::clone(&gate);
        let worker = std::thread::spawn(move || {
            grow_stack_and_wait(6, &tid_tx, &worker_gate);
        });

        let tid = tid_rx.recv().unwrap();
        // SAFETY: opens a live worker thread owned by this test.
        let handle = unsafe {
            OpenThread(
                THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                0,
                tid,
            )
        };
        assert!(!handle.is_null());

        let (frames, _) = frames_of(handle);
        assert!(
            frames.len() >= 2,
            "expected multi-frame unwind after stack growth, got {}",
            frames.len()
        );

        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        worker.join().unwrap();

        let (after_exit, _) = frames_of(handle);
        assert!(after_exit.is_empty());
        // SAFETY: `handle` was opened above.
        unsafe { CloseHandle(handle) };
    }
}

/// The stacks at the title's own kill.
#[cfg(test)]
mod at_kill_tests {
    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
    };

    fn stack(id: u32, name: &str, frames: &[u64]) -> Stack {
        Stack { id, name: name.into(), start: 0, priority: (8, 0), frames: frames.to_vec() }
    }

    #[test]
    fn threads_at_the_same_place_are_listed_once_and_named() {
        let mut listing = Listing::new(10_000);
        let main = listing.add(stack(1, "main", &[0x10, 0x20])).unwrap();
        assert!(main.contains("thread 1 \"main\"") && main.contains("#1  0x20"), "{main}");
        assert!(listing.add(stack(2, "worker", &[0x10, 0x30])).is_some());
        assert_eq!(listing.add(stack(3, "idle", &[0x10, 0x20])), None);
        // Two that could not be read are not at the same place.
        assert!(listing.add(stack(4, "", &[])).is_some());
        assert!(listing.add(stack(5, "", &[])).is_some());
        assert_eq!(listing.add(stack(6, "idle", &[0x10, 0x20])), None);
        assert_eq!(listing.end(), ["  where thread 1 is: 3 \"idle\", 6 \"idle\""]);
    }

    #[test]
    fn the_list_keeps_to_its_room_and_says_how_many_threads_are_missing() {
        // All at places of their own; then two at each place, a group's line for each pair.
        for threads_at_a_place in [1, 2] {
            const ROOM: usize = 4_000;
            let mut listing = Listing::new(ROOM);
            let mut lines = vec![listing.head(400)];
            // The pairs' first threads leave room for some of the second ones.
            let places = if threads_at_a_place == 1 { 400 } else { 35 };
            for id in 0..places * threads_at_a_place {
                let frames = [u64::from(id % places) + 1, 2, 3];
                lines.extend(listing.add(stack(id, "", &frames)));
            }
            lines.extend(listing.end());
            assert!(lines.last().unwrap().contains("more threads left out"), "{lines:?}");
            assert_eq!(lines.iter().any(|l| l.starts_with("  where thread")), threads_at_a_place == 2, "{lines:?}");
            // The longest last line still fits.
            lines.push(format!("larp: stacks: done in {} ms", u128::MAX));
            let printed: usize = lines.iter().map(|line| line.len() + 1).sum();
            assert!(printed > ROOM / 2 && printed <= ROOM, "{printed} at {threads_at_a_place} a place");
        }
    }

    /// Windows gives the id of a thread that ended to the next one. The kill
    /// can be taken by another handler, and the game then goes on.
    #[test]
    fn a_later_thread_with_the_writers_id_is_not_the_writer() {
        let at_kill = AtKill::new();
        assert!(!at_kill.is_writer(7), "nothing is written yet");
        at_kill.write(7, || {
            assert!(at_kill.is_writer(7) && !at_kill.is_writer(8));
            assert!(!at_kill.done.load(Ordering::Relaxed));
        });
        assert!(at_kill.wait_done(Duration::ZERO));
        assert!(!at_kill.is_writer(7), "the writer has ended");
        // A list that panics ends the writer too.
        let at_kill = AtKill::new();
        let list = || std::panic::resume_unwind(Box::new("no console"));
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| at_kill.write(7, list)));
        assert!(ended.is_err() && !at_kill.is_writer(7) && at_kill.wait_done(Duration::ZERO));
    }

    #[test]
    fn a_threads_name_is_one_short_line_without_a_path() {
        assert_eq!(plain_name("larp-relay"), "larp-relay");
        assert_eq!(plain_name("C:\\Users\\Somebody\\tool.exe"), "tool.exe");
        assert_eq!(plain_name("one\ntwo"), "one?two");
        assert_eq!(plain_name(&"x".repeat(500)).len(), NAME_CHARS);
    }

    #[test]
    fn the_kill_goes_on_without_a_writer_that_does_not_answer() {
        let at_kill = AtKill::new();
        assert!(!at_kill.wait_done(Duration::from_millis(1)));
        assert!(at_kill.late.load(Ordering::Relaxed), "the writer is told to stop");
        at_kill.done.store(true, Ordering::Release);
        assert!(at_kill.wait_done(Duration::ZERO));
    }

    const CASE: &str = "LARP_TEST_AT_KILL_CASE";
    const THREADS: usize = 200;

    /// Stands `depth` calls deep, so that not all threads are at one place.
    #[inline(never)]
    fn stand(depth: usize, ready: &std::sync::Barrier) {
        if depth > 0 {
            stand(depth - 1, ready);
            std::hint::black_box(depth);
            return;
        }
        ready.wait();
        loop {
            std::thread::park();
        }
    }

    /// The process that kills itself; does nothing in a normal test run.
    #[test]
    fn killed_child() {
        let Ok(case) = std::env::var(CASE) else { return };
        // SAFETY: no error box for this child.
        unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
        crate::report_crashes();
        if case == "writer faults" {
            // Another thread in the writer's place: the real one was not asked.
            let faulting = std::thread::spawn(|| {
                // SAFETY: a plain query; then a read of nothing, which the
                // handler answers by keeping this thread.
                unsafe {
                    AT_KILL.write(GetCurrentThreadId(), || {
                        std::ptr::without_provenance::<u8>(8).read_volatile();
                    });
                }
            });
            let answered = AT_KILL.wait_done(Duration::from_secs(30));
            assert!(answered && !faulting.is_finished());
            std::process::exit(7);
        }
        if case == "goes on" {
            // The list is written and the kill was taken by somebody: a fault
            // on a thread that got the writer's id is reported as any other.
            dump_at_kill();
            assert!(AT_KILL.done.load(Ordering::Relaxed));
            assert_eq!(AT_KILL.writer_id.load(Ordering::Relaxed), 0);
            std::process::exit(8);
        }
        let ready = std::sync::Arc::new(std::sync::Barrier::new(THREADS + 1));
        for i in 0..THREADS {
            let ready = ready.clone();
            std::thread::Builder::new()
                .name(format!("stands-{i}"))
                .spawn(move || stand(i % 25, &ready))
                .unwrap();
        }
        ready.wait();
        // SAFETY: `mov dword ptr [0], 0x4d8bd421`, the title's kill; ends this child.
        unsafe { std::arch::asm!(".byte 0xc7, 0x04, 0x25, 0, 0, 0, 0, 0x21, 0xd4, 0x8b, 0x4d") };
    }

    /// The child's exit code and what it printed.
    fn child(case: &str, switch: Option<&str>) -> (i32, String) {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "stacks::at_kill_tests::killed_child", "--nocapture", "--test-threads=1"])
            .env(CASE, case)
            .env_remove("LARP_STACKS_AT_KILL");
        if let Some(value) = switch {
            command.env("LARP_STACKS_AT_KILL", value);
        }
        let output = command.output().unwrap();
        (output.status.code().unwrap(), String::from_utf8_lossy(&output.stderr).into_owned())
    }

    const ACCESS_VIOLATION: i32 = 0xC000_0005_u32 as i32;

    #[test]
    fn the_titles_own_kill_lists_every_threads_place_unasked() {
        let (code, said) = child("kill", None);
        assert_eq!(code, ACCESS_VIOLATION, "{said}");
        let from = said.find("threads as the title ends itself").expect(&said);
        let list = &said[from..];
        for i in 0..THREADS {
            assert!(list.contains(&format!("\"stands-{i}\"")), "stands-{i} is missing: {list}");
        }
        let done = list.lines().find(|l| l.starts_with("larp: stacks: done in")).expect(list);
        // The kill itself is still what the log ends with.
        assert!(said.contains("larp: first-chance exception 0xc0000005"), "{said}");
        assert!(list.contains("larp: unhandled exception 0xc0000005"), "{list}");
        println!("{THREADS} threads: {done}, {} bytes", list.find(done).unwrap());
    }

    #[test]
    fn switched_off_the_kill_lists_nothing() {
        let (code, said) = child("kill", Some("0"));
        assert_eq!(code, ACCESS_VIOLATION, "{said}");
        assert!(said.contains("larp: unhandled exception 0xc0000005"), "{said}");
        assert!(!said.contains("larp: stacks"), "{said}");
    }

    #[test]
    fn the_writer_is_nobody_once_the_list_is_written() {
        let (code, said) = child("goes on", None);
        assert_eq!(code, 8, "{said}");
        assert!(said.contains("larp: stacks: done in"), "{said}");
    }

    #[test]
    fn a_fault_while_reading_stacks_does_not_become_the_crash() {
        let (code, said) = child("writer faults", None);
        assert_eq!(code, 7, "{said}");
        assert!(said.contains("larp: stacks: cut off"), "{said}");
        assert!(!said.contains("exception"), "{said}");
    }
}
