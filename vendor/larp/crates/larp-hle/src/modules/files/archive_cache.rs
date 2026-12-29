//! The title's own reads of its archives, through Windows' file cache.
//!
//! The title streams through DirectStorage, but while it loads it also reads
//! its archives itself: tens of thousands of reads, most of 4 KiB, one after
//! another. It opens them for that with `FILE_FLAG_NO_BUFFERING`, which on the
//! console's drive costs little. Here each of them waits for the drive. With
//! the cache Windows reads ahead, and most of them are a copy.
//!
//! The bytes are the same, and so is the end of the file. Only a read of a
//! part of a sector, an error past the cache, works through it.
//!
//! Where DirectStorage reads past the cache to leave the RAM to the title
//! ([`super::super::dstorage::past_cache_wanted`], on an SSD), so do these, unless
//! `LARP_ARCHIVE_CACHE` says otherwise.
//!
//! After aidanthehorrible's `title_io` in Darner (def7cda6ad, 2b6069155a,
//! GPL-3.0-or-later).

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{GENERIC_READ, GetLastError, INVALID_HANDLE_VALUE, SetLastError};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY, FILE_FLAG_NO_BUFFERING,
    FILE_FLAG_RANDOM_ACCESS, FILE_FLAG_SEQUENTIAL_SCAN, FILE_GENERIC_READ, GetFileInformationByHandle, OPEN_EXISTING,
};

use super::super::dstorage;
use super::Handle;

/// `LARP_ARCHIVE_CACHE`; none: as DirectStorage reads the file.
fn asked() -> Option<bool> {
    static ASKED: OnceLock<Option<bool>> = OnceLock::new();
    *ASKED.get_or_init(|| larp_core::switch::asked("LARP_ARCHIVE_CACHE"))
}

/// What the title asks of an open by name.
#[derive(Clone, Copy)]
pub(super) struct Ask {
    pub(super) access: u32,
    pub(super) share: u32,
    pub(super) security: *const c_void,
    pub(super) disposition: u32,
    pub(super) flags: u32,
}

/// The flags an archive's open may have beside `FILE_FLAG_NO_BUFFERING`: they
/// say how it is read ahead, or nothing for a file that is there. Any other
/// flag (overlapped, deleted on close, a link opened itself, ...) leaves the
/// open as the title asks for it.
const HINTS: u32 =
    FILE_FLAG_RANDOM_ACCESS | FILE_FLAG_SEQUENTIAL_SCAN | FILE_ATTRIBUTE_NORMAL | FILE_ATTRIBUTE_READONLY;

/// Whether an open is one of those: of a file that is there, to read and
/// nothing else, past the cache, with no flag but [`HINTS`].
fn is_archive(ask: &Ask) -> bool {
    (ask.access == GENERIC_READ || ask.access == FILE_GENERIC_READ)
        && ask.disposition == OPEN_EXISTING
        && ask.flags & !HINTS == FILE_FLAG_NO_BUFFERING
}

/// Opens a file for the title: `open` with the flags to use.
pub(super) fn open(ask: Ask, open: impl Fn(u32) -> Handle) -> Handle {
    if is_archive(&ask) {
        open_archive(asked(), dstorage::past_cache_wanted, |file| dstorage::seek_penalty(file) == Some(false), ask, open)
    } else {
        open(ask.flags)
    }
}

/// The volume of an open file and its number there: no other file has both
/// while this one is open. (Wine answers with the inode of the open file, not
/// of its name.)
fn identity(file: &std::fs::File) -> Option<[u32; 3]> {
    let mut of = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: an open handle, and room for the answer.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut of) };
    (ok != 0).then_some([of.dwVolumeSerialNumber, of.nFileIndexHigh, of.nFileIndexLow])
}

/// The handle that `reopen` makes from `file`, if it is one of the same file.
/// Windows' `ReOpenFile` gives no other. Wine's opens the name again, which
/// may be another file's by then.
fn second_handle(
    file: &std::fs::File,
    reopen: impl FnOnce(&std::fs::File) -> std::io::Result<std::fs::File>,
) -> Option<std::fs::File> {
    let first = identity(file)?;
    reopen(file).ok().filter(|second| identity(second) == Some(first))
}

/// `past`: whether DirectStorage reads files on an SSD past the cache;
/// `on_ssd`: whether the file is on one.
///
/// The name is opened once, whatever the answers are. Only `on_ssd` needs the
/// file, and it is asked only where `past` says yes: there the file is opened
/// as the title asks, and one that is not on an SSD gets a second handle
/// through the cache from the first one, which stays open until then
/// ([`second_handle`]). So the title never gets another file than the one its
/// name led to, and nobody can take the file in between.
fn open_archive(
    asked: Option<bool>,
    past: impl FnOnce() -> bool,
    on_ssd: impl FnOnce(&std::fs::File) -> bool,
    ask: Ask,
    open: impl Fn(u32) -> Handle,
) -> Handle {
    // (with FILE_FLAG_RANDOM_ACCESS Windows would not read ahead)
    let through = ask.flags & !(FILE_FLAG_NO_BUFFERING | FILE_FLAG_RANDOM_ACCESS);
    if asked == Some(false) {
        return open(ask.flags);
    }
    if asked == Some(true) || !past() {
        return open(through);
    }
    let handle = open(ask.flags);
    if handle == INVALID_HANDLE_VALUE {
        return handle;
    }
    // SAFETY: plain call.
    let error = unsafe { GetLastError() };
    // SAFETY: a handle just opened that nobody else has. The title gets it,
    // unless it is closed here.
    let file = ManuallyDrop::new(unsafe { std::fs::File::from_raw_handle(handle) });
    // A handle made from another has no security attributes, so an open with
    // some keeps its own. So does one whose share mode allows no second
    // handle, or whose second is another file's: it reads past the cache, as
    // the title asked.
    let cached = (ask.security.is_null() && !on_ssd(&file))
        .then(|| second_handle(&file, |file| dstorage::reopen(file, ask.share, through & FILE_FLAG_SEQUENTIAL_SCAN)))
        .flatten();
    let handle = match cached {
        Some(cached) => {
            drop(ManuallyDrop::into_inner(file));
            cached.into_raw_handle()
        }
        None => handle,
    };
    // The title reads the open's own error, not one of the calls since.
    // SAFETY: plain call.
    unsafe { SetLastError(error) };
    handle
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_HANDLE_EOF, ERROR_INVALID_PARAMETER, GENERIC_WRITE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_ALWAYS, DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_FLAG_OVERLAPPED, FILE_FLAG_WRITE_THROUGH, FILE_SHARE_DELETE, FILE_SHARE_READ,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    use super::*;

    const PAST: u32 = FILE_FLAG_NO_BUFFERING;

    fn ask(access: u32, disposition: u32, flags: u32) -> Ask {
        Ask { access, share: FILE_SHARE_READ, security: std::ptr::null(), disposition, flags }
    }

    #[test]
    fn only_reads_past_the_cache_are_archives() {
        let archive = |access, disposition, flags| is_archive(&ask(access, disposition, flags));
        assert!(archive(GENERIC_READ, OPEN_EXISTING, PAST));
        assert!(archive(FILE_GENERIC_READ, OPEN_EXISTING, PAST));
        assert!(archive(GENERIC_READ, OPEN_EXISTING, PAST | FILE_FLAG_RANDOM_ACCESS | 0x80));
        assert!(archive(GENERIC_READ, OPEN_EXISTING, PAST | FILE_FLAG_SEQUENTIAL_SCAN | 1));
        assert!(!archive(GENERIC_READ, OPEN_EXISTING, 0));
        assert!(!archive(GENERIC_READ, OPEN_EXISTING, FILE_FLAG_RANDOM_ACCESS));
        assert!(!archive(GENERIC_READ, CREATE_ALWAYS, PAST));
        for access in [0, 1, GENERIC_READ | GENERIC_WRITE, GENERIC_READ | DELETE, 0x1000_0000, 2, 4] {
            assert!(!archive(access, OPEN_EXISTING, PAST), "{access:#x}");
        }
        for other in [
            FILE_FLAG_OVERLAPPED,
            FILE_FLAG_WRITE_THROUGH,
            FILE_FLAG_DELETE_ON_CLOSE,
            FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT,
            0x0010_0000,
            0x4000,
        ] {
            assert!(!archive(GENERIC_READ, OPEN_EXISTING, PAST | other), "{other:#x}");
        }
    }

    /// The flags of the opens by name, for what the switch and DirectStorage
    /// say, and whether the title's handle reads through the cache.
    fn opens(asked: Option<bool>, past: bool, on_ssd: bool, share: u32) -> (Vec<u32>, bool) {
        const LAST: u32 = 0x1234;
        let seen = RefCell::new(Vec::new());
        let source = Source::new("opens", &[1; 0x1000]);
        let path = source.wide();
        let ask = Ask { share, ..ask(GENERIC_READ, OPEN_EXISTING, PAST | FILE_FLAG_RANDOM_ACCESS | 0x80) };
        let handle = open_archive(asked, || past, |_| on_ssd, ask, |flags| {
            seen.borrow_mut().push(flags);
            let handle = super::super::host_create_file(path.as_ptr(), GENERIC_READ, share, OPEN_EXISTING, flags);
            // SAFETY: plain call. An error to find again.
            unsafe { SetLastError(LAST) };
            handle
        });
        // SAFETY: plain call.
        assert_eq!(unsafe { GetLastError() }, LAST, "the open's own error");
        assert_ne!(handle, INVALID_HANDLE_VALUE);
        // Only the cache serves a part of a sector (Wine: either way).
        let cached = host_read(handle, 1, 7).is_ok();
        // The handle shares the file as the title said, and no other handle is left.
        let second = super::super::host_create_file(path.as_ptr(), GENERIC_READ, 7, OPEN_EXISTING, 0);
        assert_eq!(second != INVALID_HANDLE_VALUE, share & FILE_SHARE_READ != 0, "shared as asked");
        if second != INVALID_HANDLE_VALUE {
            // SAFETY: the handle just opened.
            unsafe { CloseHandle(second) };
        }
        // SAFETY: the handle just opened. It fails if it was closed already.
        assert_ne!(unsafe { CloseHandle(handle) }, 0);
        let alone = super::super::host_create_file(path.as_ptr(), GENERIC_READ, 0, OPEN_EXISTING, 0);
        assert_ne!(alone, INVALID_HANDLE_VALUE, "a handle was left open");
        // SAFETY: the handle just opened.
        unsafe { CloseHandle(alone) };
        (seen.into_inner(), cached)
    }

    #[test]
    fn archives_go_the_way_of_direct_storage_and_their_name_is_opened_once() {
        let both = PAST | FILE_FLAG_RANDOM_ACCESS | 0x80;
        let wine = larp_core::wine::on_wine();
        for share in [0, FILE_SHARE_READ, FILE_SHARE_READ | FILE_SHARE_DELETE] {
            for on_ssd in [false, true] {
                assert_eq!(opens(None, false, on_ssd, share), (vec![0x80], true));
                for past in [false, true] {
                    assert_eq!(opens(Some(true), past, on_ssd, share), (vec![0x80], true));
                    assert_eq!(opens(Some(false), past, on_ssd, share), (vec![both], wine));
                }
            }
            assert_eq!(opens(None, true, true, share), (vec![both], wine), "on an SSD");
            // Off one it is read through the cache, where the title shares the
            // file with readers: the handle for that is made from the first.
            assert_eq!(opens(None, true, false, share), (vec![both], wine || share != 0), "not on an SSD");
        }
    }

    /// While the file is asked for its drive another one takes its name: the
    /// title keeps the file it opened.
    #[test]
    fn a_file_put_in_an_archives_place_meanwhile_is_not_what_the_title_reads() {
        let source = Source::new("place", &[1; 0x1000]);
        let moved = Source::new("moved", &[]);
        std::fs::remove_file(&moved.0).unwrap();
        let path = source.wide();
        let share = FILE_SHARE_READ | FILE_SHARE_DELETE;
        let swap = |_: &std::fs::File| {
            std::fs::rename(&source.0, &moved.0).unwrap();
            std::fs::write(&source.0, [2; 0x1000]).unwrap();
            false
        };
        let ask = Ask { share, ..ask(GENERIC_READ, OPEN_EXISTING, PAST) };
        let handle = open_archive(None, || true, swap, ask, |flags| {
            super::super::host_create_file(path.as_ptr(), GENERIC_READ, share, OPEN_EXISTING, flags)
        });
        assert_ne!(handle, INVALID_HANDLE_VALUE);
        assert_eq!(read(handle, 0, 0x1000).as_deref(), Ok(&[1; 0x1000][..]));
        // SAFETY: opened above.
        unsafe { CloseHandle(handle) };
    }

    /// A second handle is used only if it is of the same file: not one that
    /// was opened by the name, as Wine does it, after another file of the same
    /// size and bytes took that.
    #[test]
    fn a_second_handle_of_another_file_is_not_used() {
        let source = Source::new("second", &[1; 0x1000]);
        let moved = Source::new("second-moved", &[]);
        std::fs::remove_file(&moved.0).unwrap();
        let by_name = |_: &std::fs::File| std::fs::File::open(&source.0);
        let first = std::fs::File::open(&source.0).unwrap();
        assert!(second_handle(&first, by_name).is_some(), "the name is still the file's");
        std::fs::rename(&source.0, &moved.0).unwrap();
        assert!(second_handle(&first, by_name).is_none(), "no file has the name");
        std::fs::write(&source.0, [1; 0x1000]).unwrap();
        assert!(second_handle(&first, by_name).is_none(), "another file has the name");
        assert!(second_handle(&first, |_| std::fs::File::open(&moved.0)).is_some(), "the same file, by its new name");
    }

    /// An open with security attributes keeps the handle made with them.
    #[test]
    fn an_open_with_security_attributes_keeps_its_handle() {
        let source = Source::new("security", &[1; 0x1000]);
        let path = source.wide();
        let some = 0u32;
        let ask = Ask { security: (&raw const some).cast(), ..ask(GENERIC_READ, OPEN_EXISTING, PAST) };
        let first = std::cell::Cell::new(INVALID_HANDLE_VALUE);
        let handle = open_archive(None, || true, |_| panic!("nothing depends on the drive"), ask, |flags| {
            first.set(super::super::host_create_file(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING, flags));
            first.get()
        });
        assert_eq!(handle, first.get());
        // SAFETY: opened above; it fails if it was closed already.
        assert_ne!(unsafe { CloseHandle(handle) }, 0);
    }

    /// A file of ours, deleted with it.
    struct Source(PathBuf);

    impl Source {
        fn new(name: &str, bytes: &[u8]) -> Source {
            let path = std::env::temp_dir().join(format!("larp-archive-{name}-{}", std::process::id()));
            std::fs::write(&path, bytes).unwrap();
            Source(path)
        }

        fn wide(&self) -> Vec<u16> {
            self.0.as_os_str().encode_wide().chain([0]).collect()
        }
    }

    impl Drop for Source {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[repr(C, align(4096))]
    struct Pages([u8; 0x8000]);

    /// One of the title's reads: what it brought, or the error.
    fn read(file: Handle, at: u64, len: usize) -> Result<Vec<u8>, u32> {
        read_by(super::super::ReadFile, file, at, len)
    }

    /// The same read as the host answers it. Only that tells a handle past the
    /// cache by its refusal: the title's is finished then (`read_again`).
    fn host_read(file: Handle, at: u64, len: usize) -> Result<Vec<u8>, u32> {
        read_by(super::super::host_read_file, file, at, len)
    }

    fn read_by(by: super::super::HostRead, file: Handle, at: u64, len: usize) -> Result<Vec<u8>, u32> {
        let mut pages = Box::new(Pages([0; 0x8000]));
        let mut place = OVERLAPPED::default();
        place.Anonymous.Anonymous.Offset = at as u32;
        place.Anonymous.Anonymous.OffsetHigh = (at >> 32) as u32;
        let mut n = 0u32;
        let done = by(file, pages.0.as_mut_ptr(), len as u32, &mut n, (&raw mut place).cast());
        // SAFETY: plain call.
        if done == 0 { Err(unsafe { GetLastError() }) } else { Ok(pages.0[..n as usize].to_vec()) }
    }

    #[test]
    fn an_archive_reads_the_same_through_the_cache() {
        let bytes: Vec<u8> = (0..0x5123u32).map(|i| (i * 7 + i / 256) as u8).collect();
        let source = Source::new("same", &bytes);
        let path = source.wide();
        let open_as = |asked| {
            open_archive(asked, || panic!("the switch was asked"), |_| panic!("the switch was asked"), ask(GENERIC_READ, OPEN_EXISTING, PAST), |flags| {
                super::super::host_create_file(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING, flags)
            })
        };
        let (past, cached) = (open_as(Some(false)), open_as(Some(true)));
        for (at, len) in [(0, 0x1000), (0x1000, 0x4000), (0x4000, 0x4000), (0x5000, 0x1000)] {
            let wanted = &bytes[at..bytes.len().min(at + len)];
            assert_eq!(read(past, at as u64, len).as_deref(), Ok(wanted), "past the cache at {at:#x}");
            assert_eq!(read(cached, at as u64, len).as_deref(), Ok(wanted), "through the cache at {at:#x}");
        }
        // Behind the end both say so.
        for file in [past, cached] {
            let end = read(file, 0x6000, 0x1000);
            assert!(matches!(end.as_deref(), Err(&ERROR_HANDLE_EOF) | Ok([])), "{end:?}");
        }
        // What tells the two apart: only the cache serves a part of a sector.
        // (Wine serves it past the cache, too.)
        if !larp_core::wine::on_wine() {
            assert_eq!(host_read(past, 1, 7), Err(ERROR_INVALID_PARAMETER));
        }
        assert_eq!(host_read(cached, 1, 7).as_deref(), Ok(&bytes[1..8]));
        for file in [past, cached] {
            // SAFETY: opened above.
            unsafe { CloseHandle(file) };
        }
    }

    #[test]
    fn the_titles_imports_open_archives_so() {
        if std::env::var_os("LARP_ARCHIVE_CACHE").is_some() {
            return;
        }
        let source = Source::new("import", &[5; 0x3000]);
        let wide = source.wide();
        let narrow = std::ffi::CString::new(source.0.to_str().unwrap()).unwrap();
        let null = std::ptr::null;
        // (a file on an SSD of a PC short of RAM stays past the cache)
        let past = dstorage::past_cache_wanted()
            && dstorage::seek_penalty(&std::fs::File::open(&source.0).unwrap()) == Some(false);
        for handle in [
            super::super::CreateFileW(wide.as_ptr(), GENERIC_READ, 1, null(), OPEN_EXISTING, PAST, std::ptr::null_mut()),
            super::super::CreateFileA(narrow.as_ptr(), GENERIC_READ, 1, null(), OPEN_EXISTING, PAST, std::ptr::null_mut()),
        ] {
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            // (Wine serves a part of a sector past the cache, too.)
            assert_eq!(host_read(handle, 1, 7).is_err(), past && !larp_core::wine::on_wine());
            // SAFETY: opened above.
            unsafe { CloseHandle(handle) };
        }
    }

    #[test]
    fn a_file_that_is_not_there_keeps_its_error() {
        let path: Vec<u16> = std::env::temp_dir().join("larp-no-such-archive").as_os_str().encode_wide().chain([0]).collect();
        for (asked, past) in [(None, false), (None, true), (Some(true), false), (Some(false), false)] {
            let handle = open_archive(asked, || past, |_| panic!("no file to ask for"), ask(GENERIC_READ, OPEN_EXISTING, PAST), |flags| {
                super::super::host_create_file(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING, flags)
            });
            // SAFETY: plain call.
            let error = unsafe { GetLastError() };
            assert_eq!((handle, error), (INVALID_HANDLE_VALUE, ERROR_FILE_NOT_FOUND));
        }
    }

    /// Loading as the title does it, both ways: entries of 4 to 64 KiB, read
    /// in pages of 4 KiB one after another, with gaps between the entries. And
    /// what reads past the cache of the same file, as DirectStorage makes on a
    /// PC short of RAM, cost while the cache holds a part of it.
    ///
    /// For each folder in `LARP_TEST_READ_DIR` (`;` between them), and so for
    /// its drive. Each turn has a part of the file that nothing has read before.
    #[test]
    #[ignore = "reads a file of 512 MiB; run alone in release mode with --nocapture"]
    fn archive_reads_both_ways() {
        let Some(dirs) = std::env::var_os("LARP_TEST_READ_DIR") else {
            println!("skipped: LARP_TEST_READ_DIR names no folder");
            return;
        };
        for dir in std::env::split_paths(&dirs) {
            println!("{}", dir.display());
            read_both_ways(&dir);
        }
    }

    fn read_both_ways(dir: &std::path::Path) {
        use std::io::Write;
        use std::os::windows::fs::{FileExt, OpenOptionsExt};
        use std::os::windows::io::AsRawHandle;
        use std::time::Instant;

        const MIB: usize = 1 << 20;
        const SIZE: usize = 512 * MIB;
        const TURN: usize = 32 * MIB;
        let source = Source(dir.join(format!("larp-archive-bench-{}", std::process::id())));
        let mut random = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random
        };
        {
            // Written past the cache, so that no part of it is in RAM.
            let mut file =
                std::fs::OpenOptions::new().write(true).create_new(true).custom_flags(PAST).open(&source.0).unwrap();
            let mut room = vec![0u8; MIB + 4096];
            let skip = room.as_ptr().align_offset(4096);
            for _ in 0..SIZE / MIB {
                for word in room[skip..skip + MIB].chunks_exact_mut(8) {
                    word.copy_from_slice(&next().to_le_bytes());
                }
                file.write_all(&room[skip..skip + MIB]).unwrap();
            }
            file.sync_all().unwrap();
        }
        let open = |flags| {
            std::fs::OpenOptions::new().read(true).share_mode(1).custom_flags(flags).open(&source.0).unwrap()
        };
        println!("the drive pays for seeks: {:?}", dstorage::seek_penalty(&open(0)));

        let mut speeds = [Vec::new(), Vec::new()];
        for turn in 0..12 {
            let through = turn % 2 == 1;
            let file = open(if through { 0 } else { PAST });
            let (mut at, end) = (turn * TURN, (turn + 1) * TURN);
            let (mut reads, since) = (0u32, Instant::now());
            while at < end && since.elapsed().as_secs() < 20 {
                let pages = 1 + next() as usize % 16;
                for _ in 0..pages {
                    read(file.as_raw_handle(), at as u64, 4096).unwrap();
                    at += 4096;
                    reads += 1;
                }
                at += next() as usize % 16 * 4096;
            }
            speeds[usize::from(through)].push(since.elapsed().as_secs_f64() * 1e6 / f64::from(reads));
        }
        for (name, mut of) in ["past the cache", "through the cache"].into_iter().zip(speeds) {
            of.sort_by(f64::total_cmp);
            println!("{name}: {:.0} us for each read of 4 KiB ({:.0} to {:.0})", (of[2] + of[3]) / 2.0, of[0], of[5]);
        }

        // Four threads past the cache on the last 128 MiB: with no page of the
        // file in RAM, with each eighth page of them, and with a thread that
        // goes on reading through the cache.
        let direct = |busy: bool| {
            let stop = std::sync::atomic::AtomicBool::new(false);
            std::thread::scope(|scope| {
                if busy {
                    scope.spawn(|| {
                        let file = open(0);
                        let mut page = [0; 4096];
                        let mut at = 0;
                        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                            file.seek_read(&mut page, at).unwrap();
                            at = (at + 4096) % (SIZE / 2) as u64;
                        }
                    });
                }
                let since = Instant::now();
                let readers: Vec<_> = (0..4)
                    .map(|i| {
                        scope.spawn(move || {
                            let file = open(PAST);
                            for piece in (i..128 * 16).step_by(4) {
                                read(file.as_raw_handle(), (SIZE - 128 * MIB + piece * 65536) as u64, 0x8000).unwrap();
                            }
                        })
                    })
                    .collect();
                for reader in readers {
                    reader.join().unwrap();
                }
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                128.0 * 16.0 / since.elapsed().as_secs_f64()
            })
        };
        // (the drive's own memory has them after the first)
        direct(false);
        for round in 0..3 {
            let alone = direct(false);
            let held = open(0);
            for page in (0..128 * 256).step_by(8) {
                held.seek_read(&mut [0; 4096], (SIZE - 128 * MIB + page * 4096) as u64).unwrap();
            }
            let beside = direct(false);
            let busy = direct(true);
            drop(held);
            println!(
                "round {round}: reads of 32 KiB past the cache in a second: {alone:.0} alone, {beside:.0} with pages of the file in it, {busy:.0} beside reads through it"
            );
        }
    }
}
