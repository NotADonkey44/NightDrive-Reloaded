//! Reads of the title that end before their bytes are in, inside a file.
//!
//! The title's reader of a file opened without buffering (title+0x314200)
//! reads in a loop. It tries again after most errors, but takes three
//! answers for the file's end and stops there: a read of 0 bytes,
//! `ERROR_HANDLE_EOF` and `ERROR_INVALID_PARAMETER`. Its callers do not look
//! at how much came and use the memory as if it were filled. At the file's
//! end that is right. Inside the file the title goes on with what the memory
//! held before, and ends later at a place that says nothing of the read.
//!
//! So such a read is said in play.log, and what is missing is read beside:
//! through a second handle of the same file that has no rules for the
//! address, the offset and the length, into a buffer of the layer's own.
//! The title gets its own read's answer where that brings nothing either.
//!
//! After any other error the title reads the same bytes again, a millisecond
//! later and without an end: a drive that never gives them holds the game
//! still. That is left to the title and only said.
use std::ffi::c_void;
use std::io;
use std::mem::ManuallyDrop;
use std::os::windows::fs::FileExt;
use std::os::windows::io::FromRawHandle;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_HANDLE_EOF, ERROR_INVALID_PARAMETER, ERROR_IO_PENDING};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_BEGIN, FILE_CURRENT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
    GetFileSizeEx, GetFileType, GetFinalPathNameByHandleW, SetFilePointerEx,
};
use windows_sys::Win32::System::IO::OVERLAPPED;

use super::host;
use crate::modules::dstorage::file_io::reopen;

const SWITCH: &str = "LARP_READ_AGAIN";
/// The most one read beside asks for.
const PIECE: usize = 1 << 20;
/// Before each further try after one that brought nothing.
const PAUSES: [Duration; 3] = [Duration::from_millis(5), Duration::from_millis(20), Duration::from_millis(80)];

/// What `FileModeInformation` says of a handle (`FILE_*` options of its open).
const NO_INTERMEDIATE_BUFFERING: u32 = 0x8;
const SYNCHRONOUS_IO: u32 = 0x10 | 0x20;

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::asked(SWITCH) != Some(false))
}

/// The arguments of the title's `ReadFile`.
#[derive(Clone, Copy)]
pub(super) struct Read {
    pub file: *mut c_void,
    pub buffer: *mut u8,
    pub len: u32,
    pub read: *mut u32,
    pub overlapped: *mut c_void,
}

/// The read's answer to the title, given that the host's was `done` and
/// `error`: the same, or that of the whole read where what was missing came
/// from the second handle.
pub(super) fn answer(asked: &Read, done: i32, error: u32) -> (i32, u32) {
    answer_with(asked, done, error, on())
}

pub(super) fn answer_with(asked: &Read, done: i32, error: u32, again: bool) -> (i32, u32) {
    // SAFETY: the title's own count, if it asked for one.
    let count = unsafe { asked.read.as_ref() }.copied();
    let got = match (done != 0, count) {
        (true, Some(n)) if n < asked.len => n,
        (false, _) if matches!(error, ERROR_HANDLE_EOF | ERROR_INVALID_PARAMETER) => 0,
        (false, _) => {
            static FAILED: AtomicU64 = AtomicU64::new(0);
            say_failed(asked, error, &FAILED);
            return (done, error);
        }
        _ => return (done, error),
    };
    if asked.buffer.is_null() {
        return (done, error);
    }
    let Some(ended) = Ended::inside(asked, done != 0, got) else {
        return (done, error);
    };
    let more = if again { ended.read_beside(asked) } else { 0 };
    ended.say(asked, done, error, more, again);
    if more > 0 && ended.tell(asked, more) { (1, 0) } else { (done, error) }
}

/// A synchronous read that ended inside its file.
struct Ended {
    /// Where in the file it began.
    at: u64,
    /// The bytes it brought.
    got: u32,
    /// The bytes the file holds for it.
    held: u32,
    size: u64,
    mode: Option<u32>,
}

/// The bytes a file of `size` bytes holds for a read of `len` at `at`.
fn held(size: u64, at: u64, len: u32) -> u32 {
    u32::try_from(size.saturating_sub(at)).unwrap_or(u32::MAX).min(len)
}

/// Where in its file a synchronous read began that has moved the file pointer
/// by `moved` bytes; `None` for a read of an asynchronous handle.
fn place(asked: &Read, mode: Option<u32>, moved: u32) -> Option<u64> {
    // SAFETY: the title's structure, which its read was given.
    let overlapped = unsafe { asked.overlapped.cast::<OVERLAPPED>().as_ref() };
    let synchronous = match mode {
        Some(mode) => mode & SYNCHRONOUS_IO != 0,
        // Not known: an event is only of use to an asynchronous read.
        None => overlapped.is_none_or(|o| o.hEvent.is_null()),
    };
    if !synchronous {
        return None;
    }
    match overlapped {
        // SAFETY: the offset is what a read of a file takes from it.
        Some(o) => Some(unsafe {
            (u64::from(o.Anonymous.Anonymous.OffsetHigh) << 32) | u64::from(o.Anonymous.Anonymous.Offset)
        }),
        None => {
            let mut now = 0i64;
            // SAFETY: moves nothing.
            if unsafe { SetFilePointerEx(asked.file, 0, &mut now, FILE_CURRENT) } == 0 {
                return None;
            }
            u64::try_from(now).ok()?.checked_sub(u64::from(moved))
        }
    }
}

/// Says that a read of a file failed with an error the title tries again
/// after, at each power of two of their `count`; whether it did.
fn say_failed(asked: &Read, error: u32, count: &AtomicU64) -> bool {
    // SAFETY: a plain query; a handle that is none is no file on a disk.
    if error == ERROR_IO_PENDING || unsafe { GetFileType(asked.file) } != FILE_TYPE_DISK {
        return false;
    }
    let mode = mode(asked.file);
    let Some(at) = place(asked, mode, 0) else {
        return false;
    };
    let n = count.fetch_add(1, Relaxed) + 1;
    if !n.is_power_of_two() {
        return false;
    }
    tracing::warn!(
        n,
        file = ?name(asked.file),
        offset = at,
        len = asked.len,
        error,
        why = %io::Error::from_raw_os_error(error as i32),
        address = format_args!("{:#x}", asked.buffer as usize),
        unbuffered = mode.map(|mode| mode & NO_INTERMEDIATE_BUFFERING != 0),
        "file reads: a read of the title failed (its readers of files try again)"
    );
    true
}

impl Ended {
    /// `None` where the file ends there too, and for what is no file on a
    /// disk or is read asynchronously (its end is told in another way).
    fn inside(asked: &Read, done: bool, got: u32) -> Option<Self> {
        // SAFETY: plain queries of the title's handle; a handle that is none
        // fails them.
        let size = unsafe {
            if GetFileType(asked.file) != FILE_TYPE_DISK {
                return None;
            }
            let mut size = 0i64;
            (GetFileSizeEx(asked.file, &mut size) != 0).then_some(u64::try_from(size).ok()?)?
        };
        let mode = mode(asked.file);
        let at = place(asked, mode, if done { got } else { 0 })?;
        let held = held(size, at, asked.len);
        (got < held).then_some(Self { at, got, held, size, mode })
    }

    /// Reads the missing bytes into the title's memory; how many came.
    fn read_beside(&self, asked: &Read) -> u32 {
        // SAFETY: the title's handle, open during its call and never closed here.
        let file = ManuallyDrop::new(unsafe { std::fs::File::from_raw_handle(asked.file) });
        let mut second = None;
        fill(
            (self.held - self.got) as usize,
            |from, out| {
                if second.is_none() {
                    second = Some(reopen(&file, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, 0)?);
                }
                let handle = second.as_ref().ok_or(io::ErrorKind::NotFound)?;
                handle.seek_read(out, self.at + u64::from(self.got) + from as u64)
            },
            |from, bytes| {
                let to = asked.buffer as usize + self.got as usize + from;
                // Written from user mode, where a guarded block faults into
                // the guard like the title's own writes (as `fread` does).
                larp_gpu::kernel_write_begins(to, bytes.len());
                // SAFETY: the title's buffer holds `len` bytes, of which
                // `got + from + bytes.len()` is at most `held`.
                unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, bytes.len()) };
                larp_gpu::kernel_wrote(to, bytes.len());
            },
            std::thread::sleep,
        ) as u32
    }

    /// Makes the title's own results say `more` bytes more; whether it could.
    fn tell(&self, asked: &Read, more: u32) -> bool {
        let total = self.got + more;
        let end = i64::try_from(self.at + u64::from(total)).unwrap_or(i64::MAX);
        // SAFETY: the title's handle; where the pointer cannot be put behind
        // the bytes, a read that goes by it keeps its own answer.
        let moved = unsafe { SetFilePointerEx(asked.file, end, std::ptr::null_mut(), FILE_BEGIN) } != 0;
        // SAFETY: the title's structure and count, which its read was given.
        unsafe {
            match asked.overlapped.cast::<OVERLAPPED>().as_mut() {
                Some(o) => {
                    o.Internal = 0;
                    o.InternalHigh = total as usize;
                }
                None if !moved => return false,
                None => {}
            }
            if let Some(read) = asked.read.as_mut() {
                *read = total;
            }
        }
        true
    }

    /// Says it, at each power of two of their count.
    fn say(&self, asked: &Read, done: i32, error: u32, more: u32, again: bool) {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let n = COUNT.fetch_add(1, Relaxed) + 1;
        if !n.is_power_of_two() {
            return;
        }
        tracing::warn!(
            n,
            file = ?name(asked.file),
            file_size = self.size,
            offset = self.at,
            len = asked.len,
            got = self.got,
            error = if done != 0 { 0 } else { error },
            address = format_args!("{:#x}", asked.buffer as usize),
            in_page = asked.buffer as usize & 0xFFF,
            unbuffered = self.mode.map(|mode| mode & NO_INTERMEDIATE_BUFFERING != 0),
            read_beside = more,
            missing = self.held - self.got - more,
            again,
            "file reads: a read of the title ended inside the file; what is missing is read through a second handle \
             (LARP_READ_AGAIN=0: only this line)"
        );
    }
}

/// Reads `missing` bytes in pieces with `read` (from which of them, into
/// what) and gives each to `put`; how many came. Gives up after a try and
/// [`PAUSES`] that bring nothing in a row.
fn fill(
    missing: usize,
    mut read: impl FnMut(usize, &mut [u8]) -> io::Result<usize>,
    mut put: impl FnMut(usize, &[u8]),
    mut pause: impl FnMut(Duration),
) -> usize {
    let mut beside = vec![0u8; missing.min(PIECE)];
    let (mut came, mut empty) = (0, 0);
    while came < missing {
        let want = (missing - came).min(PIECE);
        let n = read(came, &mut beside[..want]).unwrap_or(0).min(want);
        if n > 0 {
            put(came, &beside[..n]);
            came += n;
            empty = 0;
        } else if let Some(&time) = PAUSES.get(empty) {
            pause(time);
            empty += 1;
        } else {
            break;
        }
    }
    came
}

/// How the handle was opened, `None` where the host does not say.
fn mode(file: *mut c_void) -> Option<u32> {
    const FILE_MODE_INFORMATION: i32 = 16;
    let (mut status, mut mode) = ([0usize; 2], 0u32);
    let answer = host!("ntdll.dll", "NtQueryInformationFile": extern "system" fn(*mut c_void, *mut usize, *mut u32, u32, i32) -> i32)(
        file,
        status.as_mut_ptr(),
        &mut mode,
        size_of::<u32>() as u32,
        FILE_MODE_INFORMATION,
    );
    (answer >= 0).then_some(mode)
}

/// The file's name without its folder, which can hold the player's.
fn name(file: *mut c_void) -> String {
    let mut path = vec![0u16; 1024];
    // SAFETY: the buffer holds its length.
    let n = unsafe { GetFinalPathNameByHandleW(file, path.as_mut_ptr(), path.len() as u32, 0) } as usize;
    let path = path.get(..n).unwrap_or_default();
    let start = path.iter().rposition(|&c| c == u16::from(b'\\')).map_or(0, |at| at + 1);
    String::from_utf16_lossy(&path[start..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_NO_BUFFERING, FILE_FLAG_OVERLAPPED};

    const PAGE: usize = 4096;

    /// Memory at the start of a page, as the title's destinations are.
    #[repr(align(4096))]
    struct Page([u8; 3 * PAGE]);

    fn byte(at: usize) -> u8 {
        (at * 31 + at / 251) as u8
    }

    struct Temp(std::path::PathBuf);

    impl Temp {
        fn new(test: &str, len: usize) -> Self {
            let path = std::env::temp_dir().join(format!("larp-read-again-{}-{test}", std::process::id()));
            std::fs::write(&path, (0..len).map(byte).collect::<Vec<_>>()).unwrap();
            Self(path)
        }

        fn open(&self, flags: u32) -> std::fs::File {
            std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).custom_flags(flags).open(&self.0).unwrap()
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    type HostRead = extern "system" fn(*mut c_void, *mut u8, u32, *mut u32, *mut c_void) -> i32;

    /// A host read that says it is done and brought nothing.
    extern "system" fn nothing(_: *mut c_void, _: *mut u8, _: u32, read: *mut u32, _: *mut c_void) -> i32 {
        // SAFETY: the test's count.
        unsafe { *read = 0 };
        1
    }

    extern "system" fn fails<const ERROR: u32>(
        _: *mut c_void, _: *mut u8, _: u32, _: *mut u32, _: *mut c_void,
    ) -> i32 {
        // SAFETY: plain call.
        unsafe { windows_sys::Win32::Foundation::SetLastError(ERROR) };
        0
    }

    /// A host read that brings only the first page of what was asked.
    extern "system" fn a_page(file: *mut c_void, to: *mut u8, _: u32, read: *mut u32, o: *mut c_void) -> i32 {
        host!("kernel32.dll", "ReadFile": extern "system" fn(*mut c_void, *mut u8, u32, *mut u32, *mut c_void) -> i32)(
            file, to, PAGE as u32, read, o,
        )
    }

    /// The title's read of `len` bytes at `at` (`None`: at the file pointer)
    /// where the host's read is `host`: its answer, error and count, and the
    /// memory, 0xEE where nothing was written.
    fn title_reads(file: &std::fs::File, at: Option<u64>, len: usize, host: HostRead) -> (i32, u32, u32, Box<Page>) {
        let mut memory = Box::new(Page([0xEE; 3 * PAGE]));
        let mut count = 0u32;
        // SAFETY: plain data.
        let mut o: OVERLAPPED = unsafe { std::mem::zeroed() };
        o.Anonymous.Anonymous.Offset = at.unwrap_or(0) as u32;
        let overlapped = if at.is_some() { (&raw mut o).cast() } else { std::ptr::null_mut() };
        let done = super::super::read_file_by(
            host, file.as_raw_handle(), memory.0.as_mut_ptr(), len as u32, &mut count, overlapped,
        );
        // SAFETY: plain call.
        let error = unsafe { GetLastError() };
        (done, error, count, memory)
    }

    #[test]
    fn a_read_that_ends_inside_the_file_is_read_through() {
        let temp = Temp::new("inside", 4 * PAGE);
        let hosts: [HostRead; 4] = [nothing, fails::<ERROR_HANDLE_EOF>, fails::<ERROR_INVALID_PARAMETER>, a_page];
        for (i, host) in hosts.into_iter().enumerate() {
            let file = temp.open(FILE_FLAG_NO_BUFFERING);
            let (done, _, count, memory) = title_reads(&file, Some(PAGE as u64), 2 * PAGE, host);
            assert_eq!((done, count), (1, 2 * PAGE as u32), "host {i}");
            assert!((0..2 * PAGE).all(|k| memory.0[k] == byte(PAGE + k)), "host {i}");
            assert!(memory.0[2 * PAGE..].iter().all(|&b| b == 0xEE), "host {i}: past what was asked");
        }
    }

    /// Without an offset the read goes by the file pointer: the next read
    /// starts where this one ended.
    #[test]
    fn the_file_pointer_stands_behind_the_bytes() {
        let temp = Temp::new("pointer", 4 * PAGE);
        let hosts: [HostRead; 4] = [nothing, fails::<ERROR_HANDLE_EOF>, fails::<ERROR_INVALID_PARAMETER>, a_page];
        for (i, host) in hosts.into_iter().enumerate() {
            let file = temp.open(FILE_FLAG_NO_BUFFERING);
            for part in 0..2 {
                let (done, _, count, memory) = title_reads(&file, None, 2 * PAGE, host);
                assert_eq!((done, count), (1, 2 * PAGE as u32), "host {i}, part {part}");
                let from = part * 2 * PAGE;
                assert!((0..2 * PAGE).all(|k| memory.0[k] == byte(from + k)), "host {i}, part {part}");
            }
        }
    }

    /// What the file holds is all there is: the host's answer stays.
    #[test]
    fn the_end_of_the_file_stays_the_end() {
        let temp = Temp::new("end", 2 * PAGE + 100);
        let file = temp.open(FILE_FLAG_NO_BUFFERING);
        extern "system" fn real(file: *mut c_void, to: *mut u8, len: u32, read: *mut u32, o: *mut c_void) -> i32 {
            host!("kernel32.dll", "ReadFile": extern "system" fn(*mut c_void, *mut u8, u32, *mut u32, *mut c_void) -> i32)(
                file, to, len, read, o,
            )
        }
        let (done, _, count, memory) = title_reads(&file, Some(PAGE as u64), 2 * PAGE, real);
        assert_eq!((done, count), (1, PAGE as u32 + 100));
        assert!((0..PAGE + 100).all(|k| memory.0[k] == byte(PAGE + k)));
        // Behind the end.
        let (done, error, count, memory) = title_reads(&file, Some(3 * PAGE as u64), PAGE, real);
        assert_eq!((done, error, count), (0, ERROR_HANDLE_EOF, 0));
        assert!(memory.0.iter().all(|&b| b == 0xEE));
        let (done, _, count, _) = title_reads(&file, Some(3 * PAGE as u64), PAGE, nothing);
        assert_eq!((done, count), (1, 0));
    }

    /// Other errors are the title's to try again.
    #[test]
    fn other_errors_are_left_to_the_title() {
        const ERROR_NOACCESS: u32 = 998;
        let temp = Temp::new("other", 2 * PAGE);
        let file = temp.open(FILE_FLAG_NO_BUFFERING);
        let (done, error, _, memory) = title_reads(&file, Some(0), PAGE, fails::<ERROR_NOACCESS>);
        assert_eq!((done, error), (0, ERROR_NOACCESS));
        assert!(memory.0.iter().all(|&b| b == 0xEE));
    }

    #[test]
    fn an_asynchronous_handle_and_the_switch_leave_the_answer() {
        let temp = Temp::new("left", 2 * PAGE);
        let file = temp.open(FILE_FLAG_OVERLAPPED);
        if mode(file.as_raw_handle()).is_some() {
            let (done, error, _, _) = title_reads(&file, Some(0), PAGE, fails::<ERROR_INVALID_PARAMETER>);
            assert_eq!((done, error), (0, ERROR_INVALID_PARAMETER));
        }
        let file = temp.open(0);
        let mut memory = [0xEEu8; 16];
        let mut read = 0;
        let asked = Read {
            file: file.as_raw_handle(),
            buffer: memory.as_mut_ptr(),
            len: 16,
            read: &mut read,
            overlapped: std::ptr::null_mut(),
        };
        assert_eq!(answer_with(&asked, 0, ERROR_HANDLE_EOF, false), (0, ERROR_HANDLE_EOF));
        assert_eq!(answer_with(&asked, 1, 0, false), (1, 0));
        assert_eq!((memory, read), ([0xEE; 16], 0));
        assert_eq!(answer_with(&asked, 1, 0, true), (1, 0));
        assert_eq!(read, 16);
        assert!((0..16).all(|k| memory[k] == byte(k)));
    }

    /// Failures the title tries again after are said at the first and at each
    /// doubling, and not those of an asynchronous handle.
    #[test]
    fn failures_the_title_retries_are_said() {
        const ERROR_NO_SYSTEM_RESOURCES: u32 = 1450;
        let temp = Temp::new("failed", PAGE);
        let mut memory = [0u8; 16];
        let mut asked = |file: &std::fs::File| Read {
            file: file.as_raw_handle(),
            buffer: memory.as_mut_ptr(),
            len: 16,
            read: std::ptr::null_mut(),
            overlapped: std::ptr::null_mut(),
        };
        let count = AtomicU64::new(0);
        let file = temp.open(FILE_FLAG_NO_BUFFERING);
        let said: Vec<bool> =
            (0..5).map(|_| say_failed(&asked(&file), ERROR_NO_SYSTEM_RESOURCES, &count)).collect();
        assert_eq!(said, [true, true, false, true, false]);
        let count = AtomicU64::new(0);
        assert!(!say_failed(&asked(&file), ERROR_IO_PENDING, &count));
        let file = temp.open(FILE_FLAG_OVERLAPPED);
        if mode(file.as_raw_handle()).is_some() {
            assert!(!say_failed(&asked(&file), ERROR_NO_SYSTEM_RESOURCES, &count));
        }
        assert_eq!(count.load(Relaxed), 0);
    }

    #[test]
    fn a_few_tries_and_then_what_came() {
        // Two tries fail, a short one, the rest.
        let (mut calls, mut out, mut slept) = (0, Vec::new(), Vec::new());
        let came = fill(
            10,
            |from, to| {
                calls += 1;
                match calls {
                    1 => Err(io::Error::from_raw_os_error(ERROR_INVALID_PARAMETER as i32)),
                    2 => Ok(0),
                    3 => {
                        to[..4].fill(from as u8);
                        Ok(4)
                    }
                    _ => {
                        to.fill(from as u8);
                        Ok(to.len())
                    }
                }
            },
            |from, bytes| {
                assert_eq!(from, out.len());
                out.extend_from_slice(bytes);
            },
            |time| slept.push(time),
        );
        assert_eq!((came, calls), (10, 4));
        assert_eq!(out, [0, 0, 0, 0, 4, 4, 4, 4, 4, 4]);
        assert_eq!(slept, PAUSES[..2]);
        // Nothing ever comes: one try and one after each pause.
        let mut calls = 0;
        let came = fill(
            10,
            |_, _| {
                calls += 1;
                Ok(0)
            },
            |_, _| panic!("nothing came"),
            |_| {},
        );
        assert_eq!((came, calls), (0, 1 + PAUSES.len()));
    }

    #[test]
    fn what_a_file_holds_for_a_read() {
        assert_eq!(held(100, 0, 40), 40);
        assert_eq!(held(100, 80, 40), 20);
        assert_eq!(held(100, 100, 40), 0);
        assert_eq!(held(100, 200, 40), 0);
        assert_eq!(held(u64::MAX, 0, u32::MAX), u32::MAX);
    }
}
