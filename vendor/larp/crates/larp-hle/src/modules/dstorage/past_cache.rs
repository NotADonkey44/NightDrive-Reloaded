//! Reads past Windows' file cache, on PCs short of RAM.
//!
//! The title streams from its archives all the time and reads most of it
//! once. Through the file cache every byte takes RAM on its way. Where RAM is
//! full, Windows makes that room from memory that was not used a moment ago,
//! the title's own included, and the title waits for the page file when it
//! needs that memory next.
//!
//! A handle opened with `FILE_FLAG_NO_BUFFERING` takes only whole sectors: the
//! offset, the length and the memory. [`read`] serves any range through an
//! aligned buffer of each thread's own. The callers keep a handle that reads
//! through the cache, for a host that refuses either the handle or a read.
//!
//! Only files on a drive known not to seek are read so
//! ([`super::seek_penalty`]): what is read a second time comes from the drive
//! again, which a hard disk pays for, and a network drive or one the host
//! can't tell has its own rules for such reads.
use std::cell::RefCell;
use std::io;
use std::os::windows::fs::FileExt;
use std::sync::OnceLock;

use super::io_tally::ReadTally;

/// The largest sector a Windows volume has, and a page.
const SECTOR: usize = 4096;
/// The most one call reads.
const PIECE: usize = 1 << 20;
/// PCs that report less than this read past the cache. Windows reports a
/// little under the installed size, so 16 GB counts as 15 and 24 GB as 23.
const ENOUGH_RAM_GIB: u64 = 22;

/// What `LARP_DSTORAGE_DIRECT` says, else whether this PC is short of RAM.
/// Wine takes the flag and reads through Linux's page cache all the same: only
/// the copy out of the buffer would be left. An unknown size counts as enough.
fn wanted(asked: Option<bool>, ram_gib: Option<u64>, wine: bool) -> bool {
    asked.unwrap_or(!wine && ram_gib.is_some_and(|gib| gib < ENOUGH_RAM_GIB))
}

/// Whether files on a drive that does not seek are read past the cache.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let ram_gib = super::total_ram_gib();
        let on = wanted(larp_core::switch::asked("LARP_DSTORAGE_DIRECT"), ram_gib, larp_core::wine::on_wine());
        if on {
            tracing::info!(
                ram_gib,
                "dstorage: the title's files on an SSD are read past Windows' file cache, to leave the RAM to the \
                 title; LARP_DSTORAGE_DIRECT=0 reads them through it"
            );
        }
        on
    })
}

/// Whether `error`, from opening a file past the cache or reading it so, says
/// that the host does not do that: not where it is short of resources for a
/// moment.
pub(super) fn refused(error: &io::Error) -> bool {
    // The aligned scratch reserve can fail before the host is asked for a read.
    let code = error.raw_os_error();
    !(code.is_none() && error.kind() == io::ErrorKind::OutOfMemory)
        && !super::is_retryable_resource_error(code, || true)
}

/// [`refused`] for a read of `size` bytes at `offset`: nor where the range runs
/// past the file's end.
pub(super) fn refused_read(
    error: &io::Error,
    offset: u64,
    size: usize,
    file_len: impl FnOnce() -> io::Result<u64>,
) -> bool {
    let end = offset.checked_add(size as u64);
    refused(error) && file_len().is_ok_and(|len| end.is_some_and(|end| end <= len))
}

/// The handle past the cache beside one that a thread keeps open.
pub(super) enum Beside {
    /// The file is read through the cache.
    No,
    /// To be opened with the next read.
    Wanted,
    Open(std::fs::File),
}

impl Beside {
    /// For `file`, whose drive has to be known not to seek.
    pub(super) fn of(file: &std::fs::File, wanted: bool) -> Self {
        if wanted && super::seek_penalty(file) == Some(false) { Self::Wanted } else { Self::No }
    }

    /// The handle, opened by `reopen` where there is none yet.
    pub(super) fn get(&mut self, reopen: impl FnOnce() -> io::Result<std::fs::File>) -> Option<&std::fs::File> {
        if matches!(self, Self::Wanted) {
            match reopen() {
                Ok(file) => *self = Self::Open(file),
                Err(error) if refused(&error) => self.stop(&error),
                Err(_) => {}
            }
        }
        match self {
            Self::Open(file) => Some(file),
            Self::No | Self::Wanted => None,
        }
    }

    /// The host does not do it for this file.
    pub(super) fn stop(&mut self, error: &io::Error) {
        tracing::debug!(%error, "dstorage store: not read past the file cache from now on");
        *self = Self::No;
    }
}

#[derive(Clone, Copy)]
#[repr(align(4096))]
struct Sector(#[allow(dead_code)] [u8; SECTOR]);

thread_local! {
    /// [`PIECE`] bytes, from the thread's first such read on.
    static ROOM: RefCell<Vec<Sector>> = const { RefCell::new(Vec::new()) };
}

/// Fills `out` from `offset` of `file`, a handle opened past the cache. After
/// an error `out` holds anything.
pub(super) fn read(file: &std::fs::File, out: &mut [u8], offset: u64, tally: &mut ReadTally) -> io::Result<()> {
    ROOM.with_borrow_mut(|room| {
        if room.is_empty() {
            room.try_reserve_exact(PIECE / SECTOR).map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
            room.resize(PIECE / SECTOR, Sector([0; SECTOR]));
        }
        // SAFETY: initialized arrays of bytes, one after another, with no padding.
        let room = unsafe { std::slice::from_raw_parts_mut(room.as_mut_ptr().cast::<u8>(), size_of_val(&room[..])) };
        fill(room, out, offset, |buf, at| tally.read(buf, |buf| file.seek_read(buf, at)))
    })
}

/// Fills `out` from `offset` with reads of whole sectors into `room`, itself
/// whole sectors. The last sector of a file comes short.
fn fill(
    room: &mut [u8],
    out: &mut [u8],
    offset: u64,
    mut read: impl FnMut(&mut [u8], u64) -> io::Result<usize>,
) -> io::Result<()> {
    let mut done = 0;
    while done < out.len() {
        let at = offset.checked_add(done as u64).ok_or(io::ErrorKind::UnexpectedEof)?;
        let skip = (at % SECTOR as u64) as usize;
        let want = (skip + (out.len() - done).min(room.len())).next_multiple_of(SECTOR).min(room.len());
        let got = read(&mut room[..want], at - skip as u64)?.min(want);
        // A short read is taken up again at the sector it ended in. One that
        // brings nothing new is the file's end.
        let new = got.saturating_sub(skip).min(out.len() - done);
        if new == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        out[done..done + new].copy_from_slice(&room[skip..skip + new]);
        done += new;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_scratch_oom_is_not_a_file_refusal() {
        // This is the error returned by read() if its aligned scratch reserve fails.
        let error = io::Error::from(io::ErrorKind::OutOfMemory);
        assert_eq!(error.raw_os_error(), None);
        assert!(!refused_read(&error, 0, 100, || panic!("transient errors need no file length")));
        for code in [1450, 8, 14, 1451, 1452, 1453, 1455] {
            assert!(!refused_read(&io::Error::from_raw_os_error(code), 0, 100, || Ok(100)));
        }
        let refusal = io::Error::from_raw_os_error(87);
        assert!(refused_read(&refusal, 0, 100, || Ok(100)));
        assert!(!refused_read(&refusal, 1, 100, || Ok(100)));
    }

    #[test]
    fn only_a_pc_short_of_ram_reads_past_the_cache_unless_told() {
        for (ram, short) in [
            (Some(7), true),
            (Some(15), true),
            (Some(16), true),
            (Some(19), true),
            // Two modules of 12 GB.
            (Some(23), false),
            (Some(31), false),
            (None, false),
        ] {
            assert_eq!(wanted(None, ram, false), short, "{ram:?} GiB");
            assert!(!wanted(None, ram, true), "{ram:?} GiB under Wine");
            for wine in [false, true] {
                assert!(wanted(Some(true), ram, wine));
                assert!(!wanted(Some(false), ram, wine));
            }
        }
    }

    fn content(len: usize) -> Vec<u8> {
        (0..len as u32).map(|i| i.wrapping_mul(2_654_435_761).to_be_bytes()[0]).collect()
    }

    /// A drive that refuses what is not whole sectors, and gives at most
    /// `most` bytes at once.
    fn drive(content: &[u8], most: usize) -> impl FnMut(&mut [u8], u64) -> io::Result<usize> {
        move |buf, at| {
            assert!(at.is_multiple_of(SECTOR as u64) && buf.len().is_multiple_of(SECTOR) && !buf.is_empty());
            let from = &content[content.len().min(at as usize)..];
            let n = from.len().min(buf.len()).min(most);
            buf[..n].copy_from_slice(&from[..n]);
            Ok(n)
        }
    }

    #[test]
    fn any_range_comes_from_whole_sectors() {
        // Three rooms of four sectors, and a last sector of 100 bytes.
        let content = content(12 * SECTOR + 100);
        let end = content.len();
        let mut room = vec![0xEE; 4 * SECTOR];
        for most in [usize::MAX, SECTOR, SECTOR + 512, 3 * SECTOR + 1] {
            for (at, len) in [
                (0, 0), (0, 1), (0, SECTOR), (1, SECTOR), (SECTOR - 1, 2), (511, 513), (SECTOR, 4 * SECTOR),
                (3, 4 * SECTOR), (4 * SECTOR - 1, 2), (100, 9 * SECTOR), (end - 1, 1), (end - 5000, 5000), (0, end),
            ] {
                let mut out = vec![0xA5; len];
                fill(&mut room, &mut out, at as u64, drive(&content, most))
                    .unwrap_or_else(|e| panic!("{len} bytes at {at}, {most} at once: {e}"));
                assert!(out == content[at..at + len], "{len} bytes at {at}, {most} at once");
            }
        }
    }

    #[test]
    fn past_the_end_and_a_refused_read_are_errors() {
        let content = content(2 * SECTOR + 100);
        let end = content.len();
        let mut room = vec![0; 4 * SECTOR];
        for (at, len) in [(end, 1), (end - 1, 2), (0, end + 1), (4 * SECTOR, 1), (3 * SECTOR + 5, 9)] {
            let error = fill(&mut room, &mut vec![0; len], at as u64, drive(&content, usize::MAX)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof, "{len} bytes at {at}");
        }
        let error = fill(&mut room, &mut vec![0; 6 * SECTOR], u64::MAX - 5000, |buf, _| Ok(buf.len())).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof, "no wrapped offset");
        // The second call fails: what the first brought does not make it good.
        let mut calls = 0;
        let error = fill(&mut room, &mut vec![0; 6 * SECTOR], 0, |buf, _| {
            calls += 1;
            if calls == 1 { Ok(buf.len()) } else { Err(io::Error::from_raw_os_error(87)) }
        })
        .unwrap_err();
        assert_eq!((calls, error.raw_os_error()), (2, Some(87)));
    }

    /// The real flag, with ranges longer than a piece.
    #[test]
    fn a_handle_past_the_cache_gives_the_files_bytes() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_NO_BUFFERING;
        let path = std::env::temp_dir().join(format!("larp-dstorage-past-cache-{}", std::process::id()));
        let content = content(2 * PIECE + 12_345);
        let end = content.len();
        std::fs::write(&path, &content).unwrap();
        let file = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_NO_BUFFERING).open(&path).unwrap();
        for (at, len) in [(0, 1), (511, 513), (3, PIECE), (PIECE - 5, 10), (100, 2 * PIECE), (end - 5000, 5000), (0, end)] {
            let mut out = vec![0xA5; len];
            read(&file, &mut out, at as u64, &mut ReadTally::default()).unwrap();
            assert!(out == content[at..at + len], "{len} bytes at {at}");
        }
        assert!(read(&file, &mut [0; 2], end as u64 - 1, &mut ReadTally::default()).is_err());
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }
}
