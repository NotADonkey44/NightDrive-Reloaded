//! Windows' commit limit: the system-wide sum of committed memory may not
//! pass the physical memory plus the paging files. A commit past it fails
//! with `ERROR_COMMITMENT_LIMIT` (os error 1455), whichever part of the
//! layer asked, and a page that should have been committed then faults on
//! first use.
//!
//! The parts that commit memory say such a refusal here
//! ([`record_failure`]), and the crash report reads the last one back
//! ([`last_failure`]) to tell the player why the process died and what to
//! do. Both work in a vectored exception handler and in an unhandled
//! exception filter: no lock, no allocation, no waiting.
//!
//! The messages ([`format_limit_message`], [`format_crash_note`]) are
//! pure, so every part that says a refusal says it the same way.
//!
//! The system's commit ([`system_commit`]) and the page files Windows may
//! still grow ([`page_files`], [`drive_free`], [`usable_growth`]) are read
//! in one place, `larp-pccheck`, for every part that weighs the commit still
//! to be had, the launcher's PC checks included.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, AtomicUsize, Ordering, fence};

#[cfg(windows)]
use larp_pccheck::system_page_size;
pub use larp_pccheck::{PAGE_FILE_DRIVE_RESERVE, PageFile, SystemCommit, drive_free, drive_of, system_commit, usable_growth};

/// The Win32 error a commit past the system's commit limit fails with
/// (`ERROR_COMMITMENT_LIMIT`), as `std::io::Error::raw_os_error` gives it.
pub const ERROR_COMMITMENT_LIMIT: i32 = 1455;

#[cfg(windows)]
const _: () = assert!(ERROR_COMMITMENT_LIMIT as u32 == windows_sys::Win32::Foundation::ERROR_COMMITMENT_LIMIT);

/// What the player can do about the commit limit, said with every message
/// about it.
const ADVICE: &str =
    "Close other applications, free disk space on the page file drive, or increase the Windows paging file size, then retry.";

/// The share of the commit limit in use, in percent, from which a crash
/// with no refusal recorded is still said to be likely a commit failure.
const NEAR_LIMIT_PERCENT: u64 = 90;

/// Whether `err` is a refusal for the commit limit.
pub fn is_commitment_limit(err: &std::io::Error) -> bool {
    is_commitment_limit_code(err.raw_os_error())
}

/// Whether the raw OS error `code` is a refusal for the commit limit.
pub fn is_commitment_limit_code(code: Option<i32>) -> bool {
    code == Some(ERROR_COMMITMENT_LIMIT)
}

/// The part of the layer whose commit was refused.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subsystem {
    /// Not known: nothing recorded, or a record cut off mid-write.
    None = 0,
    /// The streamed memory arena's hand-outs (`larp_gpu::pager`).
    Pager,
    /// An allocation of the title's write-combined heap
    /// (`larp_gpu::wcdemand`).
    WriteCombinedHeap,
    /// A page of the write-combined heap committed on first access.
    WriteCombinedFault,
    /// A page of the title's alias pool committed on first access.
    AliasPoolFault,
    /// The title's physical pages (`XMemAllocatePhysicalPages` views).
    PhysicalPages,
    /// A code page within `rel32` reach of the title's image.
    TlsNear,
}

impl Subsystem {
    /// Words for a player: what the memory was for.
    pub const fn label(self) -> &'static str {
        match self {
            Subsystem::None => "an unknown part of larp",
            Subsystem::Pager => "the streamed memory arena",
            Subsystem::WriteCombinedHeap => "the title's write-combined heap",
            Subsystem::WriteCombinedFault => "a write-combined heap page on first access",
            Subsystem::AliasPoolFault => "an alias pool page on first access",
            Subsystem::PhysicalPages => "the title's physical pages",
            Subsystem::TlsNear => "a code page near the title's image",
        }
    }

    /// The subsystem stored as `value`; [`Subsystem::None`] for any other.
    const fn from_u8(value: u8) -> Subsystem {
        match value {
            1 => Subsystem::Pager,
            2 => Subsystem::WriteCombinedHeap,
            3 => Subsystem::WriteCombinedFault,
            4 => Subsystem::AliasPoolFault,
            5 => Subsystem::PhysicalPages,
            6 => Subsystem::TlsNear,
            _ => Subsystem::None,
        }
    }
}

/// The last refused commit, and how many were refused in all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The part of the layer that asked.
    pub subsystem: Subsystem,
    /// The first byte of the refused range.
    pub at: usize,
    /// The refused range's bytes.
    pub len: usize,
    /// The Win32 error the commit failed with.
    pub os_error: i32,
    /// Refusals recorded in this process, this one included.
    pub count: u64,
}

/// The last refused commit, published lock-free.
///
/// One writer at a time owns the details (`writing`); a writer that finds
/// another at work only counts. Readers check a sequence number around
/// their reads (a seqlock: odd while a writer is at work) and retry a few
/// times; they never wait for a writer, which may be the thread that
/// faulted and will not come back.
struct Recorder {
    writing: AtomicBool,
    seq: AtomicU64,
    subsystem: AtomicU8,
    at: AtomicUsize,
    len: AtomicUsize,
    os_error: AtomicI32,
    count: AtomicU64,
}

/// Reads of [`Recorder::last`] before it gives the values it read last,
/// consistent or not.
const READ_TRIES: usize = 8;

impl Recorder {
    const fn new() -> Recorder {
        Recorder {
            writing: AtomicBool::new(false),
            seq: AtomicU64::new(0),
            subsystem: AtomicU8::new(Subsystem::None as u8),
            at: AtomicUsize::new(0),
            len: AtomicUsize::new(0),
            os_error: AtomicI32::new(0),
            count: AtomicU64::new(0),
        }
    }

    fn record(&self, subsystem: Subsystem, at: usize, len: usize, os_error: i32) -> u64 {
        // Relaxed: a statistic; readers take it as it stands.
        let count = self.count.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        // Acquire: pairs with the Release store of `false` by the previous
        // writer, so its field stores come before ours. Never waits: a
        // writer at work keeps its own details.
        if self.writing.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            return count;
        }
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        // Release: orders the odd sequence above before the field stores
        // below; pairs with the Acquire fence in `last`, so a reader that
        // sees any of these fields sees the odd sequence or a later one.
        fence(Ordering::Release);
        self.subsystem.store(subsystem as u8, Ordering::Relaxed);
        self.at.store(at, Ordering::Relaxed);
        self.len.store(len, Ordering::Relaxed);
        self.os_error.store(os_error, Ordering::Relaxed);
        // Release: pairs with the Acquire load that starts `last`; a reader
        // that sees this even sequence sees the fields above.
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
        // Release: pairs with the next writer's Acquire exchange above.
        self.writing.store(false, Ordering::Release);
        count
    }

    fn last(&self) -> Option<Failure> {
        self.read_last().map(|(failure, _)| failure)
    }

    fn read_last(&self) -> Option<(Failure, bool)> {
        let count = self.count.load(Ordering::Relaxed);
        if count == 0 {
            return None;
        }
        let mut read = Failure { subsystem: Subsystem::None, at: 0, len: 0, os_error: 0, count };
        let mut consistent = false;
        for _ in 0..READ_TRIES {
            // Acquire: pairs with the writer's final Release store of the
            // sequence.
            let before = self.seq.load(Ordering::Acquire);
            read.subsystem = Subsystem::from_u8(self.subsystem.load(Ordering::Relaxed));
            read.at = self.at.load(Ordering::Relaxed);
            read.len = self.len.load(Ordering::Relaxed);
            read.os_error = self.os_error.load(Ordering::Relaxed);
            // Acquire: pairs with the writer's Release fence; a field read
            // from a write that began after `before` makes `after` differ.
            fence(Ordering::Acquire);
            let after = self.seq.load(Ordering::Relaxed);
            if before == after && before != 0 && before.is_multiple_of(2) {
                consistent = true;
                break;
            }
        }
        // If `consistent` is false, either the first writer has not finished
        // publishing yet (seq == 0, fields still zeroed) or a writer was
        // interrupted mid-record.
        Some((read, consistent))
    }
}

static RECORDER: Recorder = Recorder::new();

/// Records that `subsystem`'s commit of `len` bytes at `at` failed with the
/// Win32 error `os_error`, for the crash report ([`last_failure`]). Returns
/// the refusals recorded in this process, this one included. Safe in a
/// vectored exception handler: no lock, no allocation, no wait.
pub fn record_failure(subsystem: Subsystem, at: usize, len: usize, os_error: i32) -> u64 {
    RECORDER.record(subsystem, at, len, os_error)
}

/// The last commit [`record_failure`] was told of, with the count of all of
/// them; `None` if there was none. Safe where [`record_failure`] is.
pub fn last_failure() -> Option<Failure> {
    RECORDER.last()
}

/// The system's committed memory and its commit limit, in MiB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemCommitMib {
    /// Committed memory of every process, in MiB.
    pub committed_mib: u64,
    /// The most that can be committed (memory plus paging files), in MiB.
    pub limit_mib: u64,
}

impl From<SystemCommit> for SystemCommitMib {
    /// The same figures in whole MiB, rounded down.
    fn from(commit: SystemCommit) -> SystemCommitMib {
        SystemCommitMib { committed_mib: commit.used >> 20, limit_mib: commit.limit >> 20 }
    }
}

impl SystemCommitMib {
    /// Whether the commit in use is within reach of the limit
    /// ([`NEAR_LIMIT_PERCENT`]).
    fn near_limit(self) -> bool {
        self.limit_mib != 0
            && self.committed_mib.saturating_mul(100) >= self.limit_mib.saturating_mul(NEAR_LIMIT_PERCENT)
    }
}

/// The system's commit now in MiB ([`system_commit`]), or `None` if Windows
/// does not say. Safe where [`record_failure`] is.
pub fn system_commit_mib() -> Option<SystemCommitMib> {
    system_commit().map(SystemCommitMib::from)
}

/// System-wide page-file bytes currently in use and current total page-file
/// size across every page file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageFileUsage {
    /// Bytes currently in use across all page files (`TotalInUse`).
    pub in_use: u64,
    /// Current total size of all page files (`TotalSize`).
    pub size: u64,
    /// Number of page files reported (0 when paging is disabled).
    pub count: usize,
}

/// Sums `(in_use, size)` pairs across page files.
fn page_file_usage_of(files: &[(u64, u64)]) -> PageFileUsage {
    let mut in_use = 0u64;
    let mut size = 0u64;
    for &(used, total) in files {
        in_use = in_use.saturating_add(used);
        size = size.saturating_add(total);
    }
    PageFileUsage { in_use, size, count: files.len() }
}

/// System-wide page-file bytes in use and total size
/// (`SystemPageFileInformationEx`); `None` when the system does not report its
/// page files (e.g. under Wine).
#[cfg(windows)]
pub fn page_file_usage() -> Option<PageFileUsage> {
    let rows = query_page_files()?;
    let pairs: Vec<(u64, u64)> = rows.into_iter().map(|(pf, used)| (used, pf.size)).collect();
    Some(page_file_usage_of(&pairs))
}

/// System-wide page-file usage: never known outside Windows.
#[cfg(not(windows))]
pub fn page_file_usage() -> Option<PageFileUsage> {
    None
}

/// What the system's page files can still add to the commit limit
/// ([`page_files`], each drive keeping `reserve` bytes free,
/// [`usable_growth`]); 0 when the page files cannot be read, the reading
/// without growth being the safe side.
pub fn page_file_growth(reserve: u64) -> u64 {
    page_files().map_or(0, |files| usable_growth(&files, drive_free, reserve))
}

/// `STATUS_INFO_LENGTH_MISMATCH`: the buffer passed to
/// `NtQuerySystemInformation` is too small.
#[cfg(windows)]
const LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

#[cfg(windows)]
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(
        class: u32,
        info: *mut std::ffi::c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

/// The system's page files (`SystemPageFileInformationEx`: each file's size
/// now and the most Windows may grow it to, a system-managed one's
/// included). `Some` of an empty list when there is no page file; `None`
/// when the list cannot be read.
#[cfg(windows)]
pub fn page_files() -> Option<Vec<PageFile>> {
    query_page_files().map(|rows| rows.into_iter().map(|(pf, _)| pf).collect())
}

/// Each [`PageFile`] paired with its bytes currently in use, with what could
/// not be read said in the log.
#[cfg(windows)]
fn query_page_files() -> Option<Vec<(PageFile, u64)>> {
    static UNNAMED_SAID: AtomicBool = AtomicBool::new(false);
    let rows = match larp_pccheck::read_page_files() {
        Ok(rows) => rows,
        Err(status) => {
            tracing::debug!(
                status = format_args!("{status:#x}"),
                "commit: the page files' sizes are not read; their growth is not counted"
            );
            return None;
        }
    };
    if rows.iter().any(|(file, _)| file.drive.is_none()) && !UNNAMED_SAID.swap(true, Ordering::Relaxed) {
        tracing::debug!("commit: a page file named without a drive letter; its growth is not counted (said once)");
    }
    Some(rows)
}

/// The system's page files: never known outside Windows.
#[cfg(not(windows))]
pub fn page_files() -> Option<Vec<PageFile>> {
    None
}

/// System-wide paging activity counters since boot, from
/// `NtQuerySystemInformation(SystemPerformanceInformation)`.
///
/// The four OS counters are 32-bit wrapping totals; use [`Self::delta_since`]
/// to measure activity across an interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemPaging {
    /// Host memory page size in bytes (`GetSystemInfo::dwPageSize`).
    pub page_size: u64,
    /// Modified pages written to page files (`DirtyPagesWriteCount`).
    pub pagefile_write_pages: u32,
    /// Page-file write I/O operations (`DirtyWriteIoCount`).
    pub pagefile_write_ios: u32,
    /// Pages read from disk to resolve hard page faults (`PageReadCount`).
    pub hard_fault_read_pages: u32,
    /// Hard-fault page-read I/O operations (`PageReadIoCount`).
    pub hard_fault_read_ios: u32,
}

/// Change in [`SystemPaging`] between two samples, wrapping cleanly across the
/// 32-bit OS counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemPagingDelta {
    /// Modified pages written to page files in the interval.
    pub pagefile_write_pages: u64,
    /// Page-file write I/O operations in the interval.
    pub pagefile_write_ios: u64,
    /// Pages read from disk for hard page faults in the interval.
    pub hard_fault_read_pages: u64,
    /// Hard-fault page-read I/O operations in the interval.
    pub hard_fault_read_ios: u64,
}

impl SystemPaging {
    /// Activity between `earlier` and `self`.
    pub const fn delta_since(self, earlier: SystemPaging) -> SystemPagingDelta {
        SystemPagingDelta {
            pagefile_write_pages: self.pagefile_write_pages.wrapping_sub(earlier.pagefile_write_pages) as u64,
            pagefile_write_ios: self.pagefile_write_ios.wrapping_sub(earlier.pagefile_write_ios) as u64,
            hard_fault_read_pages: self.hard_fault_read_pages.wrapping_sub(earlier.hard_fault_read_pages) as u64,
            hard_fault_read_ios: self.hard_fault_read_ios.wrapping_sub(earlier.hard_fault_read_ios) as u64,
        }
    }
}

/// Leading 312-byte layout of `SYSTEM_PERFORMANCE_INFORMATION`
/// (`SystemPerformanceInformation = 2`). Windows SDK `10.0.22621.0`:
/// `um\winternl.h` declares it only as 312 opaque bytes, which gives the
/// size; the fields and their offsets are taken from
/// `MINIDUMP_SYSTEM_PERFORMANCE_INFORMATION` in `um\minidumpapiset.h`.
#[cfg(any(windows, test))]
#[repr(C)]
#[derive(Clone, Copy)]
struct SystemPerformanceInfo {
    _timers_and_io_bytes: [u64; 4],
    _io_ops_commit_and_faults: [u32; 12],
    page_read_count: u32,
    page_read_io_count: u32,
    _cache_reads: [u32; 2],
    dirty_pages_write_count: u32,
    dirty_write_io_count: u32,
    _rest: [u32; 52],
}

#[cfg(any(windows, test))]
const _: () = {
    assert!(size_of::<SystemPerformanceInfo>() == 312);
    assert!(std::mem::offset_of!(SystemPerformanceInfo, page_read_count) == 0x50);
    assert!(std::mem::offset_of!(SystemPerformanceInfo, page_read_io_count) == 0x54);
    assert!(std::mem::offset_of!(SystemPerformanceInfo, dirty_pages_write_count) == 0x60);
    assert!(std::mem::offset_of!(SystemPerformanceInfo, dirty_write_io_count) == 0x64);
};

/// Minimum bytes required from `SystemPerformanceInformation` to cover every
/// field read into [`SystemPaging`] (through `dirty_write_io_count`).
#[cfg(any(windows, test))]
const PAGING_REQUIRED_BYTES: usize =
    std::mem::offset_of!(SystemPerformanceInfo, dirty_write_io_count) + size_of::<u32>();

#[cfg(any(windows, test))]
fn decode_system_paging(bytes: &[u8], page_size: u64) -> Option<SystemPaging> {
    if page_size == 0 || bytes.len() < PAGING_REQUIRED_BYTES {
        return None;
    }
    let u32_at = |offset: usize| -> u32 {
        let slice: [u8; 4] = bytes[offset..offset + 4].try_into().expect("bounds checked above");
        u32::from_ne_bytes(slice)
    };
    Some(SystemPaging {
        page_size,
        pagefile_write_pages: u32_at(std::mem::offset_of!(SystemPerformanceInfo, dirty_pages_write_count)),
        pagefile_write_ios: u32_at(std::mem::offset_of!(SystemPerformanceInfo, dirty_write_io_count)),
        hard_fault_read_pages: u32_at(std::mem::offset_of!(SystemPerformanceInfo, page_read_count)),
        hard_fault_read_ios: u32_at(std::mem::offset_of!(SystemPerformanceInfo, page_read_io_count)),
    })
}

/// System-wide page-file write and hard-fault read counters
/// (`NtQuerySystemInformation(SystemPerformanceInformation)`), or `None` when
/// the system does not report them or returns fewer bytes than the fields
/// read.
///
/// `None` under Wine too. Wine answers the query, but fills only the idle
/// time, the available pages and the commit figures: these four counters
/// stay 0, and a 0 here would read as "nothing is paged".
#[cfg(windows)]
pub fn system_paging() -> Option<SystemPaging> {
    if crate::wine::on_wine() {
        return None;
    }
    query_system_paging()
}

/// [`system_paging`]'s query, with whatever the system filled in.
#[cfg(windows)]
fn query_system_paging() -> Option<SystemPaging> {
    const SYSTEM_PERFORMANCE_INFORMATION: u32 = 2;
    let page_size = system_page_size()?;
    // 512 bytes (8-byte aligned) fits both the 312-byte base struct and the
    // 344-byte Windows 10/11 extension on the first call without allocating.
    let mut stack = [0u64; 64];
    let mut returned = 0u32;
    // SAFETY: `stack` is 512 bytes of writable aligned memory and `returned` is
    // a writable u32 on this stack for the duration of the call.
    let status = unsafe {
        NtQuerySystemInformation(
            SYSTEM_PERFORMANCE_INFORMATION,
            stack.as_mut_ptr().cast(),
            (stack.len() * size_of::<u64>()) as u32,
            &mut returned,
        )
    };
    if status >= 0 {
        let len = (returned as usize).min(stack.len() * size_of::<u64>());
        // SAFETY: `stack` is initialized `u64`s and `len <= 512`.
        let raw = unsafe { std::slice::from_raw_parts(stack.as_ptr().cast::<u8>(), len) };
        return decode_system_paging(raw, page_size);
    }
    if status != LENGTH_MISMATCH {
        return None;
    }
    // Retry once if a newer OS returns a larger `SYSTEM_PERFORMANCE_INFORMATION`.
    let words = (returned as usize).div_ceil(size_of::<u64>()).clamp(64, 4096);
    let mut heap = vec![0u64; words];
    let length = u32::try_from(heap.len().checked_mul(size_of::<u64>())?).ok()?;
    let mut returned2 = 0u32;
    // SAFETY: `heap` and `length` describe writable memory and `returned2` is
    // a writable u32 for the call.
    let status2 = unsafe {
        NtQuerySystemInformation(
            SYSTEM_PERFORMANCE_INFORMATION,
            heap.as_mut_ptr().cast(),
            length,
            &mut returned2,
        )
    };
    if status2 < 0 {
        return None;
    }
    let len = (returned2 as usize).min(heap.len() * size_of::<u64>());
    // SAFETY: `heap` is initialized `u64`s and `len <= heap.len() * 8`.
    let raw = unsafe { std::slice::from_raw_parts(heap.as_ptr().cast::<u8>(), len) };
    decode_system_paging(raw, page_size)
}

/// System-wide paging counters: never known outside Windows.
#[cfg(not(windows))]
pub fn system_paging() -> Option<SystemPaging> {
    None
}

fn commit_line(commit: SystemCommitMib) -> String {
    format!("System commit: {} MiB of {} MiB in use.\n", commit.committed_mib, commit.limit_mib)
}

/// The message for a commit of `len` bytes for `subject` refused with
/// `error` at the commit limit, with the system's commit when known and
/// what the player can do. Lines end in `\n`.
pub fn format_limit_message(
    subject: &str,
    len: usize,
    error: &std::io::Error,
    commit: Option<SystemCommitMib>,
) -> String {
    let mut message =
        format!("larp: Windows commit limit reached while committing {len} bytes for {subject}: {error}.\n");
    if let Some(commit) = commit {
        message.push_str(&commit_line(commit));
    }
    message.push_str(ADVICE);
    message.push('\n');
    message
}

/// The crash report's note on commit, for a crash a refused commit may
/// explain: the last refusal recorded (`failure`) and the system's commit.
/// With no refusal recorded, a note only while the commit is near its limit
/// ([`NEAR_LIMIT_PERCENT`]); `None` otherwise. Lines end in `\n`.
pub fn format_crash_note(failure: Option<Failure>, commit: Option<SystemCommitMib>) -> Option<String> {
    let near = commit.is_some_and(SystemCommitMib::near_limit);
    let mut note = match failure {
        Some(f) => {
            let times = if f.count == 1 { "time" } else { "times" };
            if f.subsystem == Subsystem::None && f.os_error == 0 && f.at == 0 && f.len == 0 {
                format!("larp: Windows refused to commit memory {} {times} in this run.\n", f.count)
            } else {
                let reason = if f.os_error == ERROR_COMMITMENT_LIMIT { ", the commit limit" } else { "" };
                format!(
                    "larp: Windows refused to commit memory {} {times} in this run; the last: {} bytes at {:#x} for \
                     {} (os error {}{reason}).\n",
                    f.count,
                    f.len,
                    f.at,
                    f.subsystem.label(),
                    f.os_error,
                )
            }
        }
        None if near => {
            "larp: no refused commit was recorded, but the system's commit is near its limit, which can cause \
             this crash.\n"
                .to_owned()
        }
        None => return None,
    };
    if let Some(commit) = commit {
        note.push_str(&commit_line(commit));
    }
    if near || failure.is_some_and(|f| f.os_error == ERROR_COMMITMENT_LIMIT) {
        note.push_str(ADVICE);
        note.push('\n');
    }
    Some(note)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Subsystem; 7] = [
        Subsystem::None,
        Subsystem::Pager,
        Subsystem::WriteCombinedHeap,
        Subsystem::WriteCombinedFault,
        Subsystem::AliasPoolFault,
        Subsystem::PhysicalPages,
        Subsystem::TlsNear,
    ];

    #[test]
    fn only_error_1455_is_the_commit_limit() {
        // ERROR_COMMITMENT_LIMIT is 1455 (winerror.h); 8 is
        // ERROR_NOT_ENOUGH_MEMORY and 487 ERROR_INVALID_ADDRESS, decoys.
        assert!(is_commitment_limit_code(Some(1455)));
        for decoy in [None, Some(0), Some(8), Some(487), Some(1454), Some(1456)] {
            assert!(!is_commitment_limit_code(decoy), "{decoy:?}");
        }
        assert!(is_commitment_limit(&std::io::Error::from_raw_os_error(1455)));
        assert!(!is_commitment_limit(&std::io::Error::from_raw_os_error(8)));
        assert!(!is_commitment_limit(&std::io::Error::other("not an OS error")));
    }

    #[test]
    fn every_subsystem_round_trips_through_its_stored_byte_and_has_its_own_label() {
        for s in ALL {
            assert_eq!(Subsystem::from_u8(s as u8), s);
            assert!(!s.label().is_empty());
        }
        let mut labels: Vec<&str> = ALL.iter().map(|s| s.label()).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), ALL.len(), "labels are distinct");
        // A byte no subsystem is stored as reads as unknown.
        assert_eq!(Subsystem::from_u8(7), Subsystem::None);
        assert_eq!(Subsystem::from_u8(u8::MAX), Subsystem::None);
    }

    #[test]
    fn a_recorder_gives_back_the_last_refusal_and_counts_all_of_them() {
        let r = Recorder::new();
        assert_eq!(r.last(), None, "nothing recorded");
        assert_eq!(r.record(Subsystem::Pager, 0x1000, 0x2000, 1455), 1);
        assert_eq!(
            r.last(),
            Some(Failure { subsystem: Subsystem::Pager, at: 0x1000, len: 0x2000, os_error: 1455, count: 1 })
        );
        assert_eq!(r.record(Subsystem::TlsNear, 0x7000, 0x1000, 8), 2);
        assert_eq!(
            r.last(),
            Some(Failure { subsystem: Subsystem::TlsNear, at: 0x7000, len: 0x1000, os_error: 8, count: 2 })
        );
    }

    #[test]
    fn a_writer_at_work_is_counted_past_and_never_waited_for() {
        let r = Recorder::new();
        r.record(Subsystem::Pager, 0x1000, 0x10, 1455);
        // A writer that stopped mid-record (its thread faulted): the
        // sequence stays odd and the writer flag set.
        r.writing.store(true, Ordering::Relaxed);
        r.seq.fetch_add(1, Ordering::Relaxed);
        // A second writer counts and leaves the details alone.
        assert_eq!(r.record(Subsystem::PhysicalPages, 0x9000, 0x20, 1455), 2);
        // The reader gives up retrying and returns what is there.
        let last = r.last().expect("refusals were recorded");
        assert_eq!((last.subsystem, last.at, last.len, last.count), (Subsystem::Pager, 0x1000, 0x10, 2));
    }

    #[test]
    fn concurrent_writers_leave_one_whole_record() {
        // Each writer stores fields derived from one value, so a record
        // mixed from two writers is told by its fields disagreeing.
        let r = Recorder::new();
        const WRITERS: usize = 4;
        const EACH: usize = 50;
        std::thread::scope(|s| {
            for w in 1..=WRITERS {
                let r = &r;
                s.spawn(move || {
                    for k in 0..EACH {
                        let v = w * 1000 + k;
                        r.record(Subsystem::from_u8(w as u8), v, v * 2, v as i32);
                    }
                });
            }
            let r = &r;
            s.spawn(move || {
                for _ in 0..EACH {
                    if let Some((f, consistent)) = r.read_last() {
                        assert!(f.count >= 1);
                        if consistent {
                            assert_eq!(f.len, f.at * 2, "{f:?}");
                            assert_eq!(f.os_error as usize, f.at, "{f:?}");
                            assert_eq!(f.subsystem as usize, f.at / 1000, "{f:?}");
                        }
                    }
                }
            });
        });
        let last = r.last().expect("refusals were recorded");
        assert_eq!(last.count, (WRITERS * EACH) as u64);
        // After every writer stopped, the record is one writer's whole.
        assert_eq!(last.len, last.at * 2, "{last:?}");
        assert_eq!(last.os_error as usize, last.at, "{last:?}");
        assert_eq!(last.subsystem as usize, last.at / 1000, "{last:?}");
    }

    const GIB: u64 = 1 << 30;

    #[test]
    fn system_commit_comes_from_pagefile_bytes_and_refuses_zero_limit() {
        assert_eq!(
            SystemCommit::from_pagefile_bytes(32 * GIB, 2 * GIB),
            Some(SystemCommit { used: 30 * GIB, limit: 32 * GIB })
        );
        assert_eq!(
            SystemCommit::from_pagefile_bytes(32 * GIB, 2 * GIB).map(SystemCommitMib::from),
            Some(SystemCommitMib { committed_mib: 30 * 1024, limit_mib: 32 * 1024 })
        );
        // Nothing in use is an answer; a zero limit is none; avail > total saturates to 0 used.
        assert_eq!(
            SystemCommit::from_pagefile_bytes(4096, 4096),
            Some(SystemCommit { used: 0, limit: 4096 })
        );
        assert_eq!(
            SystemCommit::from_pagefile_bytes(4096, 8192),
            Some(SystemCommit { used: 0, limit: 4096 })
        );
        assert_eq!(SystemCommit::from_pagefile_bytes(0, 0), None, "a zero limit is no answer");
        assert_eq!(SystemCommit::from_pagefile_bytes(0, 4096), None);
        // Whole MiB, rounded down.
        let rounded = SystemCommitMib::from(SystemCommit { used: (3 << 20) - 1, limit: 5 << 20 });
        assert_eq!(rounded, SystemCommitMib { committed_mib: 2, limit_mib: 5 });
    }

    #[test]
    fn the_page_files_and_drives_read_on_this_machine() {
        // Whatever the setup, the queries answer without fault: a system
        // without the page-file query (Wine) gives `None`, and a drive
        // letter that is none is refused before Windows is asked.
        if let Some(files) = page_files() {
            for f in &files {
                assert!(f.drive.is_none_or(|d| d.is_ascii_uppercase()), "{f:?}");
            }
            let _ = page_file_growth(PAGE_FILE_DRIVE_RESERVE);
        }
        assert_eq!(drive_free(0), None);
        assert_eq!(drive_free(b'1'), None);
        let _ = system_commit();
        let _ = page_file_usage();
        #[cfg(windows)]
        {
            if crate::wine::on_wine() {
                // Wine answers the query with the four paging counters left
                // 0. Counters nobody counts are not available, and never 0.
                assert_eq!(system_paging(), None);
            } else {
                let paging = system_paging().expect("Windows reports SystemPerformanceInformation");
                assert!(paging.page_size >= 4096, "{paging:?}");
            }
        }
    }

    #[test]
    fn page_file_usage_sums_in_use_and_size_and_saturates() {
        assert_eq!(
            page_file_usage_of(&[(2 * GIB, 8 * GIB), (GIB, 4 * GIB)]),
            PageFileUsage { in_use: 3 * GIB, size: 12 * GIB, count: 2 }
        );
        assert_eq!(
            page_file_usage_of(&[]),
            PageFileUsage { in_use: 0, size: 0, count: 0 }
        );
        assert_eq!(
            page_file_usage_of(&[(u64::MAX, u64::MAX), (u64::MAX, u64::MAX)]),
            PageFileUsage { in_use: u64::MAX, size: u64::MAX, count: 2 }
        );
    }

    #[test]
    fn system_paging_decodes_sdk_offsets_rejects_short_buffers_and_wraps_deltas() {
        // Fill a buffer matching SYSTEM_PERFORMANCE_INFORMATION with distinct
        // values at the verified SDK offsets (0x50, 0x54, 0x60, 0x64) and
        // decoy bytes elsewhere.
        let mut raw = [0xAAu8; 312];
        raw[0x50..0x54].copy_from_slice(&111u32.to_ne_bytes());
        raw[0x54..0x58].copy_from_slice(&222u32.to_ne_bytes());
        raw[0x60..0x64].copy_from_slice(&333u32.to_ne_bytes());
        raw[0x64..0x68].copy_from_slice(&444u32.to_ne_bytes());
        let decoded = decode_system_paging(&raw, 4096).expect("full buffer decodes");
        assert_eq!(
            decoded,
            SystemPaging {
                page_size: 4096,
                pagefile_write_pages: 333,
                pagefile_write_ios: 444,
                hard_fault_read_pages: 111,
                hard_fault_read_ios: 222,
            }
        );
        // Short buffer or zero page size returns None rather than partial data.
        assert_eq!(decode_system_paging(&raw[..PAGING_REQUIRED_BYTES - 1], 4096), None);
        assert_eq!(decode_system_paging(&raw, 0), None);
        // Exact required length decodes.
        assert_eq!(decode_system_paging(&raw[..PAGING_REQUIRED_BYTES], 4096), Some(decoded));
        // 32-bit wraparound delta.
        let earlier = SystemPaging {
            page_size: 4096,
            pagefile_write_pages: u32::MAX - 9,
            pagefile_write_ios: u32::MAX,
            hard_fault_read_pages: 100,
            hard_fault_read_ios: u32::MAX - 2,
        };
        let later = SystemPaging {
            page_size: 4096,
            pagefile_write_pages: 5,
            pagefile_write_ios: 3,
            hard_fault_read_pages: 150,
            hard_fault_read_ios: 1,
        };
        assert_eq!(
            later.delta_since(earlier),
            SystemPagingDelta {
                pagefile_write_pages: 15,
                pagefile_write_ios: 4,
                hard_fault_read_pages: 50,
                hard_fault_read_ios: 4,
            }
        );
    }

    #[test]
    fn near_limit_starts_at_ninety_percent() {
        let at = |committed_mib, limit_mib| SystemCommitMib { committed_mib, limit_mib }.near_limit();
        assert!(at(9_000, 10_000));
        assert!(at(10_000, 10_000));
        assert!(!at(8_999, 10_000));
        assert!(!at(0, 0), "an unknown limit is never near");
        assert!(at(u64::MAX, u64::MAX), "saturates, never panics");
    }

    #[test]
    fn the_limit_message_names_the_subject_the_size_the_figures_and_the_fix() {
        let error = std::io::Error::from_raw_os_error(1455);
        let commit = SystemCommitMib { committed_mib: 31_900, limit_mib: 32_000 };
        let message = format_limit_message("physical pages", 65_536, &error, Some(commit));
        assert!(message.starts_with("larp: Windows commit limit reached while committing 65536 bytes for physical pages: "));
        assert!(message.contains("(os error 1455)"), "{message}");
        assert!(message.contains("System commit: 31900 MiB of 32000 MiB in use.\n"), "{message}");
        assert!(message.ends_with(&format!("{ADVICE}\n")), "{message}");
        // Without figures, no figures line, the fix still said.
        let bare = format_limit_message("a code page", 4096, &error, None);
        assert!(!bare.contains("System commit"), "{bare}");
        assert!(bare.contains(ADVICE), "{bare}");
    }

    #[test]
    fn the_crash_note_says_the_last_refusal_and_the_fix() {
        let failure = Failure { subsystem: Subsystem::WriteCombinedFault, at: 0x2_0000, len: 4096, os_error: 1455, count: 3 };
        let commit = SystemCommitMib { committed_mib: 20_000, limit_mib: 32_000 };
        let note = format_crash_note(Some(failure), Some(commit)).expect("a refusal is always said");
        assert!(note.contains("refused to commit memory 3 times"), "{note}");
        assert!(note.contains("4096 bytes at 0x20000 for a write-combined heap page on first access"), "{note}");
        assert!(note.contains("(os error 1455, the commit limit)"), "{note}");
        assert!(note.contains("System commit: 20000 MiB of 32000 MiB in use.\n"), "{note}");
        assert!(note.contains(ADVICE), "{note}");
        // One refusal reads in the singular.
        let once = format_crash_note(Some(Failure { count: 1, ..failure }), None).unwrap();
        assert!(once.contains("1 time in this run"), "{once}");
        assert!(!once.contains("System commit"), "{once}");
    }

    #[test]
    fn the_crash_note_gives_no_commit_advice_for_another_error() {
        let failure = Failure { subsystem: Subsystem::Pager, at: 0x1000, len: 0x1_0000, os_error: 487, count: 1 };
        let far = SystemCommitMib { committed_mib: 1_000, limit_mib: 32_000 };
        let note = format_crash_note(Some(failure), Some(far)).unwrap();
        assert!(note.contains("(os error 487)"), "{note}");
        assert!(!note.contains("the commit limit"), "{note}");
        assert!(!note.contains(ADVICE), "{note}");
    }

    #[test]
    fn with_no_refusal_the_crash_note_needs_commit_near_its_limit() {
        let near = SystemCommitMib { committed_mib: 31_000, limit_mib: 32_000 };
        let far = SystemCommitMib { committed_mib: 1_000, limit_mib: 32_000 };
        let note = format_crash_note(None, Some(near)).expect("near the limit is said");
        assert!(note.contains("near its limit"), "{note}");
        assert!(note.contains("System commit: 31000 MiB of 32000 MiB in use.\n"), "{note}");
        assert!(note.contains(ADVICE), "{note}");
        assert_eq!(format_crash_note(None, Some(far)), None);
        assert_eq!(format_crash_note(None, None), None);
    }
}
