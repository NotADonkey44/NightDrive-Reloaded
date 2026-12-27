//! How much memory Windows can still hand out (the commit limit) and the
//! page files that raise it. `larp-core`'s `commit` gives these on to the
//! rest of LARP.

/// The system's committed memory and its commit limit, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemCommit {
    /// Committed memory of every process together.
    pub used: u64,
    /// The most that can be committed now: the physical memory and the
    /// page files at their size now.
    pub limit: u64,
}

impl SystemCommit {
    /// From the total and available commit bytes Windows reports
    /// (`MEMORYSTATUSEX::ullTotalPageFile`, `ullAvailPageFile`); `None` when
    /// `total` is 0 (no answer to trust).
    pub fn from_pagefile_bytes(total: u64, avail: u64) -> Option<SystemCommit> {
        if total == 0 {
            return None;
        }
        Some(SystemCommit { used: total.saturating_sub(avail), limit: total })
    }
}

/// The system's commit now, or `None` if Windows does not say. One call, no
/// allocation and no lock: safe in an exception handler.
///
/// Uses `GlobalMemoryStatusEx` rather than `K32GetPerformanceInfo`: the
/// performance query gives the same commit total and limit (outside a job
/// that caps commit) but also counts every process, thread and handle
/// (~4 ms a call with ~380 processes), and pipeline creations read this.
#[cfg(windows)]
pub fn system_commit() -> Option<SystemCommit> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: MEMORYSTATUSEX is plain POD data where all-zero is valid.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `m` is a writable MEMORYSTATUSEX on this stack with `dwLength` set.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return None;
    }
    SystemCommit::from_pagefile_bytes(m.ullTotalPageFile, m.ullAvailPageFile)
}

/// The system's commit now: never known outside Windows.
#[cfg(not(windows))]
pub fn system_commit() -> Option<SystemCommit> {
    None
}

/// One page file: the drive it is on, its size now and the most Windows
/// may grow it to, in bytes. A system-managed page file's most is the
/// size Windows may grow it to on demand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageFile {
    /// Its drive's letter, upper-case ASCII (`b'A'..=b'Z'`, [`drive_of`]);
    /// `None` when the system names it without one: its growth is not
    /// counted, its drive's free space being unknown.
    pub drive: Option<u8>,
    /// Its size now.
    pub size: u64,
    /// The most Windows may grow it to; its size for a fixed page file.
    pub most: u64,
}

/// The drive letter, upper case, of a file named as the system names page
/// files (`\??\C:\pagefile.sys`, or without the `\??\` prefix); `None`
/// for a name without one (a volume device path).
pub fn drive_of(nt_path: &str) -> Option<u8> {
    let path = nt_path.strip_prefix("\\??\\").unwrap_or(nt_path);
    match path.as_bytes() {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => Some(letter.to_ascii_uppercase()),
        _ => None,
    }
}

/// Free space left on a page-file drive before page-file growth is counted
/// into Windows commit headroom (2 GiB).
///
/// Windows does not grow `pagefile.sys` down to the last byte of a volume,
/// so a drive under 2 GiB free cannot be counted on to raise the commit
/// limit. Kept smaller than the DirectStorage store's 10 GiB keep-free
/// reserve so healthy drives with tens of GiB free do not lose a
/// world-load retention tier or trip commit pressure prematurely.
pub const PAGE_FILE_DRIVE_RESERVE: u64 = 2 << 30;

/// The commit the page files `files` can still add: per drive, what its
/// page files may grow together, never past what leaves `reserve` bytes of
/// the drive's free space (`free_for`, asked once per drive whose files can
/// grow; `None`, unknown, counts as none free). A file with no drive adds
/// nothing. Callers weighing Windows commit headroom pass
/// [`PAGE_FILE_DRIVE_RESERVE`].
pub fn usable_growth(files: &[PageFile], mut free_for: impl FnMut(u8) -> Option<u64>, reserve: u64) -> u64 {
    let mut per_drive: Vec<(u8, u64)> = Vec::new();
    for file in files {
        let Some(drive) = file.drive else { continue };
        let grows = file.most.saturating_sub(file.size);
        match per_drive.iter_mut().find(|d| d.0 == drive) {
            Some(d) => d.1 = d.1.saturating_add(grows),
            None => per_drive.push((drive, grows)),
        }
    }
    per_drive.into_iter().fold(0u64, |sum, (drive, grows)| {
        if grows == 0 {
            // Fixed page files: no growth to cap, no drive to ask.
            return sum;
        }
        let free = free_for(drive).unwrap_or(0);
        sum.saturating_add(grows.min(free.saturating_sub(reserve)))
    })
}

/// The free space on drive `drive` (an ASCII letter) for this process, in
/// bytes; `None` when the letter is none or Windows does not say.
#[cfg(windows)]
pub fn drive_free(drive: u8) -> Option<u64> {
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    // `X:\`, NUL-terminated.
    let root = [u16::from(drive.to_ascii_uppercase()), u16::from(b':'), u16::from(b'\\'), 0];
    let mut free = 0u64;
    // SAFETY: `root` is a NUL-terminated wide string and `free` a writable
    // u64, both on this stack for the call; the other outputs are optional
    // and passed as null.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            root.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

/// The free space on a drive: never known outside Windows.
#[cfg(not(windows))]
pub fn drive_free(_drive: u8) -> Option<u64> {
    None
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

/// The host's memory page size in bytes (`GetSystemInfo::dwPageSize`), or
/// `None` if Windows reports 0.
#[cfg(windows)]
pub fn system_page_size() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
    // SAFETY: SYSTEM_INFO is plain POD data; `info` is a writable stack local
    // filled by `GetSystemInfo`.
    let page = unsafe {
        let mut info: SYSTEM_INFO = std::mem::zeroed();
        GetSystemInfo(&mut info);
        u64::from(info.dwPageSize)
    };
    (page != 0).then_some(page)
}

/// The system's page files (`SystemPageFileInformationEx`: each file's size
/// now and the most Windows may grow it to, a system-managed one's
/// included), each with the bytes of it in use (`TotalInUse`). An empty list
/// when there is no page file.
///
/// # Errors
/// The `NTSTATUS` Windows refused the list with (Wine does not have it).
#[cfg(windows)]
pub fn read_page_files() -> Result<Vec<(PageFile, u64)>, i32> {
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }
    #[repr(C)]
    struct PageFileInformationEx {
        next_entry_offset: u32,
        total_size: u32,
        total_in_use: u32,
        peak_usage: u32,
        page_file_name: UnicodeString,
        minimum_size: u32,
        maximum_size: u32,
    }
    // The system's layout of the entry on 64-bit Windows.
    #[cfg(target_pointer_width = "64")]
    const _: () = {
        assert!(size_of::<PageFileInformationEx>() == 40);
        assert!(std::mem::offset_of!(PageFileInformationEx, total_in_use) == 8);
        assert!(std::mem::offset_of!(PageFileInformationEx, page_file_name) == 16);
        assert!(std::mem::offset_of!(PageFileInformationEx, maximum_size) == 36);
    };
    const SYSTEM_PAGE_FILE_INFORMATION_EX: u32 = 144;

    let page = system_page_size().ok_or(LENGTH_MISMATCH)?;
    // u64s keep the entries (pointers inside) aligned. 4 KiB holds about a
    // hundred files; a longer list is asked for again in a buffer its size.
    let mut buffer = vec![0u64; 512];
    let mut returned = 0u32;
    let mut status = LENGTH_MISMATCH;
    for _ in 0..3 {
        let length = buffer.len().checked_mul(8).and_then(|n| u32::try_from(n).ok()).ok_or(LENGTH_MISMATCH)?;
        // SAFETY: the buffer and its byte length describe writable memory,
        // and `returned` a writable u32, for the call.
        status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PAGE_FILE_INFORMATION_EX,
                buffer.as_mut_ptr().cast(),
                length,
                &mut returned,
            )
        };
        if status != LENGTH_MISMATCH {
            break;
        }
        let wanted = (returned as usize).div_ceil(8).max(buffer.len().saturating_mul(2));
        buffer = vec![0u64; wanted];
    }
    if status < 0 {
        return Err(status);
    }
    let bytes = (returned as usize).min(buffer.len() * 8);
    let base = buffer.as_ptr().cast::<u8>();
    let start = base as usize;
    let end = start.checked_add(bytes).ok_or(LENGTH_MISMATCH)?;
    let entries = entry_offsets(bytes, size_of::<PageFileInformationEx>(), |at| {
        // SAFETY: `entry_offsets` asks only at offsets where a whole entry
        // lies inside the `bytes` the system wrote; read as a copy, whatever
        // its alignment.
        unsafe { base.add(at).cast::<u32>().read_unaligned() }
    });
    let mut files = Vec::with_capacity(entries.len());
    for at in entries {
        // SAFETY: as above: a whole entry inside the part of the buffer the
        // system wrote, read as a copy whatever its alignment.
        let entry = unsafe { base.add(at).cast::<PageFileInformationEx>().read_unaligned() };
        let name_at = entry.page_file_name.buffer as usize;
        let name_len = usize::from(entry.page_file_name.length);
        // The system puts each name in the buffer after the entries; a
        // pointer anywhere else (null included) is not followed.
        let inside = name_at >= start
            && name_at.is_multiple_of(align_of::<u16>())
            && name_at.checked_add(name_len).is_some_and(|name_end| name_end <= end);
        let drive = if inside && name_len > 0 {
            // SAFETY: `name_len` bytes at a non-null address aligned for u16,
            // inside the buffer the system wrote (checked above), which
            // outlives this borrow.
            let name = unsafe { std::slice::from_raw_parts(entry.page_file_name.buffer, name_len / 2) };
            drive_of(&String::from_utf16_lossy(name))
        } else {
            None
        };
        files.push((
            PageFile {
                drive,
                size: u64::from(entry.total_size).saturating_mul(page),
                most: u64::from(entry.maximum_size).saturating_mul(page),
            },
            u64::from(entry.total_in_use).saturating_mul(page),
        ));
    }
    Ok(files)
}

/// The system's page files; `None` when the list cannot be read
/// ([`read_page_files`]).
#[cfg(windows)]
pub fn page_files() -> Option<Vec<PageFile>> {
    let rows = read_page_files().ok()?;
    Some(rows.into_iter().map(|(file, _)| file).collect())
}

/// The system's page files: never known outside Windows.
#[cfg(not(windows))]
pub fn page_files() -> Option<Vec<PageFile>> {
    None
}

/// Where the entries of a list the system wrote lie: `bytes` long, entries
/// of `entry` bytes, each giving (`next`, from its place) how far on the
/// next one begins (0: the last). Only entries that fit whole are given;
/// an offset that would not move past the entry (a loop or an overlap)
/// ends the walk.
#[cfg(any(windows, test))]
fn entry_offsets(bytes: usize, entry: usize, next: impl Fn(usize) -> u32) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at.checked_add(entry).is_some_and(|end| end <= bytes) {
        out.push(at);
        let step = next(at) as usize;
        if step < entry {
            break;
        }
        let Some(next_at) = at.checked_add(step) else { break };
        at = next_at;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn a_page_file_is_placed_on_its_drive_by_the_systems_name() {
        assert_eq!(drive_of(r"\??\C:\pagefile.sys"), Some(b'C'));
        assert_eq!(drive_of(r"\??\d:\pagefile.sys"), Some(b'D'), "upper case");
        assert_eq!(drive_of(r"e:\pagefile.sys"), Some(b'E'), "without the prefix");
        assert_eq!(drive_of("Z:"), Some(b'Z'));
        // Decoys: a volume device path, a digit, a colon not second, nothing.
        assert_eq!(drive_of(r"\Device\HarddiskVolume3\pagefile.sys"), None);
        assert_eq!(drive_of(r"\??\1:\pagefile.sys"), None);
        assert_eq!(drive_of(r"\??\:C\pagefile.sys"), None);
        assert_eq!(drive_of("C"), None);
        assert_eq!(drive_of(r"\??\"), None);
        assert_eq!(drive_of(""), None);
        // A non-ASCII first character is no drive (and is not split).
        assert_eq!(drive_of("\u{e9}:"), None);
    }

    /// A page file on `drive` of `size`, growable to `most`, all GiB.
    fn file(drive: u8, size: u64, most: u64) -> PageFile {
        PageFile { drive: Some(drive), size: size * GIB, most: most * GIB }
    }

    /// Free space per drive, GiB; drives not listed are unknown.
    fn free(drives: &'static [(u8, u64)]) -> impl FnMut(u8) -> Option<u64> {
        move |drive| drives.iter().find(|d| d.0 == drive).map(|d| d.1 * GIB)
    }

    #[test]
    fn page_file_growth_leaves_each_drive_its_reserve() {
        const RESERVE: u64 = 2 * GIB;
        assert_eq!(PAGE_FILE_DRIVE_RESERVE, RESERVE);
        // A page file of 8 GiB that may grow to 32 GiB: 24 GiB it could grow.
        let pf = [file(b'C', 8, 32)];
        // Under 2 GiB free: nothing counted.
        assert_eq!(usable_growth(&pf, free(&[(b'C', 0)]), RESERVE), 0);
        assert_eq!(usable_growth(&pf, free(&[(b'C', 1)]), RESERVE), 0);
        assert_eq!(usable_growth(&pf, free(&[(b'C', 2)]), RESERVE), 0, "at the reserve: nothing past it");
        // 5 GiB free: 3 GiB of it past the reserve.
        assert_eq!(usable_growth(&pf, free(&[(b'C', 5)]), RESERVE), 3 * GIB);
        // 25 GiB free (healthy drive): 23 GiB counted, not truncated by 10 GiB.
        assert_eq!(usable_growth(&pf, free(&[(b'C', 25)]), RESERVE), 23 * GIB);
        // 100 GiB free: the file's own maximum caps it.
        assert_eq!(usable_growth(&pf, free(&[(b'C', 100)]), RESERVE), 24 * GIB);
        // No reserve: the free space itself.
        assert_eq!(usable_growth(&pf, free(&[(b'C', 15)]), 0), 15 * GIB);
        // An unknown drive counts as full.
        assert_eq!(usable_growth(&pf, free(&[(b'D', 500)]), RESERVE), 0);
    }

    #[test]
    fn page_file_growth_is_summed_per_drive_each_with_its_own_reserve() {
        const RESERVE: u64 = PAGE_FILE_DRIVE_RESERVE;
        // C: two files that may grow 16 + 4 GiB share 20 GiB free past the
        // reserve; D: 4 GiB of growth with 100 GiB free; E: full (1 GiB < 2 GiB);
        // F: a fixed file on an empty drive adds nothing.
        let files = [file(b'C', 8, 24), file(b'C', 1, 5), file(b'D', 1, 5), file(b'E', 1, 9), file(b'F', 8, 8)];
        let drives = free(&[(b'C', 22), (b'D', 100), (b'E', 1), (b'F', 500)]);
        assert_eq!(usable_growth(&files, drives, RESERVE), (20 + 4) * GIB);
        // A drive is asked once however many files it holds, and a drive
        // whose files cannot grow is not asked at all.
        let mut asked = Vec::new();
        usable_growth(
            &files,
            |d| {
                asked.push(d);
                Some(100 * GIB)
            },
            RESERVE,
        );
        assert_eq!(asked, [b'C', b'D', b'E']);
        // A file named without a drive adds nothing, the others still count.
        let unnamed = PageFile { drive: None, size: 0, most: 64 * GIB };
        assert_eq!(usable_growth(&[unnamed, file(b'D', 1, 5)], free(&[(b'D', 100)]), RESERVE), 4 * GIB);
        // No page file, nothing added.
        assert_eq!(usable_growth(&[], free(&[(b'C', 100)]), RESERVE), 0);
    }

    #[test]
    fn page_file_growth_saturates_and_never_counts_a_shrink() {
        // A file larger than its most (a maximum lowered since) grows by none.
        let shrunk = [file(b'C', 16, 8)];
        assert_eq!(usable_growth(&shrunk, free(&[(b'C', 100)]), 0), 0);
        // Sums past 64 bits saturate.
        let huge = PageFile { drive: Some(b'C'), size: 0, most: u64::MAX };
        let other = PageFile { drive: Some(b'D'), ..huge };
        assert_eq!(usable_growth(&[huge, huge], |_| Some(u64::MAX), 0), u64::MAX);
        assert_eq!(usable_growth(&[huge, other], |_| Some(u64::MAX), 0), u64::MAX);
        assert_eq!(usable_growth(&[huge], |_| Some(u64::MAX), 10 * GIB), u64::MAX - 10 * GIB);
    }

    #[test]
    fn the_page_file_list_is_walked_only_over_whole_entries() {
        // Entries of 48 bytes; `next` gives each entry's offset to the next.
        let chain = |nexts: &'static [(usize, u32)]| {
            move |at: usize| nexts.iter().find(|n| n.0 == at).map_or(0, |n| n.1)
        };
        // Nothing written.
        assert_eq!(entry_offsets(0, 48, chain(&[])), Vec::<usize>::new());
        // Less than one entry.
        assert_eq!(entry_offsets(40, 48, chain(&[])), Vec::<usize>::new());
        // One entry, the last.
        assert_eq!(entry_offsets(48, 48, chain(&[(0, 0)])), vec![0]);
        // Three chained.
        assert_eq!(entry_offsets(160, 48, chain(&[(0, 56), (56, 56), (112, 0)])), vec![0, 56, 112]);
        // The second entry is cut off by the end of what was written.
        assert_eq!(entry_offsets(80, 48, chain(&[(0, 56)])), vec![0]);
        // An offset that does not move past its entry (a loop, an overlap).
        assert_eq!(entry_offsets(200, 48, chain(&[(0, 8)])), vec![0]);
        // An offset far past the end.
        assert_eq!(entry_offsets(100, 48, chain(&[(0, u32::MAX)])), vec![0]);
    }
}
