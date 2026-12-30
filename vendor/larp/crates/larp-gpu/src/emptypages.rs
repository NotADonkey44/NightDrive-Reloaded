//! Empty pages of the title's heaps leave RAM while the PC is short of it.
//!
//! The title's heaps are sized for the console. Large parts of them sit in RAM
//! holding only zeros (often over 2 GiB on the write-combined and committed
//! heaps). Windows would eventually page them out alongside pages the title
//! actively uses.
//!
//! When available physical RAM falls below [`WANT`] (6 GiB), a dedicated
//! idle-priority thread walks committed heaps and calls `VirtualUnlock` only
//! on contiguous resident, unlocked, small-page runs containing only zeros
//! (never crossing a decommitted or non-resident hole). Residency is re-queried
//! after `VirtualUnlock` so only measured `VALID -> !VALID` transitions credit
//! freed bytes or update return/backoff state.
//!
//! Adapted from vodka-continued (`emptypages.rs`). NOTE: The production hook in
//! `host::sweep()` is intentionally disconnected until eligible spans have
//! synchronized ownership through release, decommit, reuse, and shutdown.
#![allow(dead_code)]


use std::collections::HashMap;


const KERNEL_PAGE: usize = 4096;
const BLOCK: usize = 64 << 10;
const BLOCK_PAGES: usize = BLOCK / KERNEL_PAGE;
const _: () = assert!(BLOCK_PAGES == u16::BITS as usize);
/// Bytes queried and unlocked per step.
const STEP: usize = 1 << 20;
/// Available physical RAM below which walks start, and above which they stop.
const WANT: u64 = 6 << 30;
const ENOUGH: u64 = 8 << 30;
const BACK_MOST: u8 = 2;

const VALID: usize = 1;
const LOCKED_OR_LARGE: usize = 3 << 22;



#[cfg(test)]
fn wanted(previous: bool, available_ram: Option<u64>) -> bool {
    available_ram.map_or(previous, |physical| {
        physical < if previous { ENOUGH } else { WANT }
    })
}

/// Kept disconnected from `host::sweep()` until span ownership is synchronized
/// across decommit, reuse, and shutdown.
#[allow(dead_code)]
pub(crate) fn second(available_ram: Option<u64>) {
    let _ = (available_ram, WANT, ENOUGH);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BlockState {
    /// Measured times this block returned to RAM after actually leaving it.
    returns: u8,
    /// Pages observed leaving this block. A partial trim can leave other pages resident.
    out_pages: u16,
}

trait MemoryOps {
    fn in_ram(&mut self, from: usize, to: usize, asked: &mut Vec<[usize; 2]>) -> bool;
    fn zeros(&mut self, at: usize, len: usize, bytes: &mut [u128]) -> bool;
    fn take_out(&mut self, from: usize, to: usize);
}

struct Walk {
    /// Per 64 KiB block eviction/return state, updated only on measured transitions.
    out: HashMap<usize, BlockState>,
    asked: Vec<[usize; 2]>,
    after: Vec<[usize; 2]>,
    bytes: Vec<u128>,
}

impl Default for Walk {
    fn default() -> Self {
        Self {
            out: HashMap::new(),
            asked: Vec::with_capacity(STEP / KERNEL_PAGE),
            after: Vec::with_capacity(STEP / KERNEL_PAGE),
            bytes: vec![0; BLOCK / size_of::<u128>()],
        }
    }
}

impl Walk {
    /// Unlocks contiguous resident zero-only runs inside `[base, base + len)`
    /// without crossing non-resident/decommitted holes, and returns only the
    /// bytes confirmed to leave RAM.
    fn heap<O: MemoryOps>(&mut self, ops: &mut O, base: usize, len: usize, go_on: impl Fn() -> bool) -> u64 {
        let end = base.saturating_add(len) & !(BLOCK - 1);
        let mut at = base.next_multiple_of(BLOCK);
        let mut given = 0;
        while at < end && go_on() {
            let to = at.saturating_add(STEP).min(end);
            given += self.step(ops, at, to);
            at = to;
        }
        given
    }

    fn step<O: MemoryOps>(&mut self, ops: &mut O, from: usize, to: usize) -> u64 {
        if !ops.in_ram(from, to, &mut self.asked) {
            return 0;
        }
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut candidate_blocks: Vec<usize> = Vec::new();

        for at in (from..to).step_by(BLOCK) {
            let first = (at - from) / KERNEL_PAGE;
            let block_runs = self.block_runs(ops, at, first);
            if block_runs.is_empty() {
                continue;
            }
            candidate_blocks.push(at);
            for (r_start, r_end) in block_runs {
                if let Some((_, prev_end)) = runs.last_mut()
                    && *prev_end == r_start
                {
                    *prev_end = r_end;
                } else {
                    runs.push((r_start, r_end));
                }
            }
        }

        if runs.is_empty() {
            return 0;
        }

        for &(r_start, r_end) in &runs {
            ops.take_out(r_start, r_end);
        }

        // Re-query residency to separate attempted unlocks from measured
        // transitions. If the OS left pages resident, credit zero bytes and
        // do not advance backoff/suppression state.
        if !ops.in_ram(from, to, &mut self.after) || self.after.len() != self.asked.len() {
            return 0;
        }

        let mut released_pages = 0usize;
        for at in candidate_blocks {
            let first = (at - from) / KERNEL_PAGE;
            let mut present = 0u16;
            let mut released = 0u16;
            for i in 0..BLOCK_PAGES {
                let before_valid = self.asked[first + i][1] & VALID != 0;
                let after_valid = self.after[first + i][1] & VALID != 0;
                if before_valid {
                    present |= 1 << i;
                    if !after_valid {
                        released |= 1 << i;
                    }
                }
            }
            if released == 0 {
                continue;
            }
            released_pages += released.count_ones() as usize;
            let entry = self.out.entry(at).or_default();
            if entry.out_pages & present != 0 {
                entry.returns = entry.returns.saturating_add(1);
            }
            entry.out_pages = (entry.out_pages & !present) | released;
        }

        (released_pages * KERNEL_PAGE) as u64
    }

    /// Returns exact contiguous resident, unlocked, small-page, zero-only 4 KiB
    /// page runs inside the 64 KiB block at `at`. Empty if any resident page is
    /// locked/large, non-zero, or the block is suppressed by `BACK_MOST`.
    fn block_runs<O: MemoryOps>(&mut self, ops: &mut O, at: usize, first: usize) -> Vec<(usize, usize)> {
        let pages: [usize; BLOCK_PAGES] = std::array::from_fn(|i| self.asked[first + i][1]);
        let present = pages.iter().filter(|&&p| p & VALID != 0).count();
        if present == 0 || pages.iter().any(|&p| p & VALID != 0 && p & LOCKED_OR_LARGE != 0) {
            return Vec::new();
        }
        if self.out.get(&at).is_some_and(|s| s.returns >= BACK_MOST) {
            return Vec::new();
        }

        let mut runs = Vec::new();
        let mut i = 0;
        while i < BLOCK_PAGES {
            if pages[i] & VALID == 0 {
                i += 1;
                continue;
            }
            let run_len = pages[i..].iter().take_while(|&&p| p & VALID != 0).count();
            // Probe first page alone on the first run to reject live blocks quickly.
            if i == 0 && run_len > 1 && !ops.zeros(at, KERNEL_PAGE, &mut self.bytes) {
                return Vec::new();
            }
            let start = at + i * KERNEL_PAGE;
            let len = run_len * KERNEL_PAGE;
            if !ops.zeros(start, len, &mut self.bytes) {
                return Vec::new();
            }
            runs.push((start, start + len));
            i += run_len;
        }
        runs
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
struct WinMem;

#[cfg(all(windows, target_arch = "x86_64"))]
impl MemoryOps for WinMem {
    fn in_ram(&mut self, from: usize, to: usize, asked: &mut Vec<[usize; 2]>) -> bool {
        use windows_sys::Win32::System::ProcessStatus::K32QueryWorkingSetEx;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        asked.clear();
        asked.extend((from..to).step_by(KERNEL_PAGE).map(|at| [at, 0]));
        // SAFETY: our own process; two machine words per PSAPI_WORKING_SET_EX_INFORMATION.
        unsafe {
            K32QueryWorkingSetEx(
                GetCurrentProcess(),
                asked.as_mut_ptr().cast(),
                size_of_val(&asked[..]) as u32,
            ) != 0
        }
    }

    fn zeros(&mut self, at: usize, len: usize, bytes: &mut [u128]) -> bool {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let bytes = &mut bytes[..len / size_of::<u128>()];
        let mut got = 0usize;
        // SAFETY: the kernel validates the source address; `bytes` holds `len` bytes.
        let read = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                at as *const _,
                bytes.as_mut_ptr().cast(),
                len,
                &mut got,
            )
        };
        read != 0 && got == len && bytes.iter().all(|&b| b == 0)
    }

    fn take_out(&mut self, from: usize, to: usize) {
        use windows_sys::Win32::System::Memory::VirtualUnlock;
        // SAFETY: changes no bytes or protection. On unlocked memory VirtualUnlock
        // returns ERROR_NOT_LOCKED after trimming the pages from the working set.
        unsafe { VirtualUnlock(from as *const _, to - from) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeMem {
        base: usize,
        pages: Vec<usize>,
        nonzero: Vec<bool>,
        unlock_calls: Vec<(usize, usize)>,
        evict_pages: usize,
    }

    impl FakeMem {
        fn new(blocks: usize, evict_on_unlock: bool) -> Self {
            let n = blocks * BLOCK_PAGES;
            Self {
                base: 0x1000_0000,
                pages: vec![VALID; n],
                nonzero: vec![false; n],
                unlock_calls: Vec::new(),
                evict_pages: if evict_on_unlock { n } else { 0 },
            }
        }

        fn idx(&self, addr: usize) -> usize {
            (addr - self.base) / KERNEL_PAGE
        }
    }

    impl MemoryOps for FakeMem {
        fn in_ram(&mut self, from: usize, to: usize, asked: &mut Vec<[usize; 2]>) -> bool {
            asked.clear();
            for at in (from..to).step_by(KERNEL_PAGE) {
                asked.push([at, self.pages[self.idx(at)]]);
            }
            true
        }

        fn zeros(&mut self, at: usize, len: usize, _bytes: &mut [u128]) -> bool {
            let start = self.idx(at);
            let count = len / KERNEL_PAGE;
            (start..start + count).all(|i| self.pages[i] & VALID != 0 && !self.nonzero[i])
        }

        fn take_out(&mut self, from: usize, to: usize) {
            self.unlock_calls.push((from, to));
            let start = self.idx(from);
            let end = self.idx(to);
            for page in self.pages[start..end].iter_mut().take(self.evict_pages) {
                *page &= !VALID;
            }
        }
    }

    #[test]
    fn decommitted_hole_splits_unlock_runs() {
        let mut mem = FakeMem::new(3, true);
        let hole = mem.base + 7 * KERNEL_PAGE;
        mem.pages[7] = 0; // decommitted 4 KiB page inside middle of 3 adjacent blocks
        let mut walk = Walk::default();
        let base = mem.base; let given = walk.heap(&mut mem, base, 3 * BLOCK, || true);
        assert_eq!(given, (3 * BLOCK_PAGES - 1) as u64 * KERNEL_PAGE as u64);
        assert_eq!(
            mem.unlock_calls,
            vec![
                (mem.base, hole),
                (hole + KERNEL_PAGE, mem.base + 3 * BLOCK),
            ]
        );
    }

    #[test]
    fn unchanged_residency_credits_zero_and_never_suppresses() {
        let mut mem = FakeMem::new(4, false);
        let mut walk = Walk::default();
        for scan in 0..4 {
            let base = mem.base; let given = walk.heap(&mut mem, base, 4 * BLOCK, || true);
            assert_eq!(given, 0, "scan {scan} must not credit unchanged pages");
        }
        assert!(walk.out.is_empty(), "failed evictions must not advance backoff");
        assert_eq!(mem.unlock_calls.len(), 4, "blocks must not be suppressed");
    }

    #[test]
    fn distinct_partial_evictions_do_not_count_as_returns() {
        let mut mem = FakeMem::new(1, true);
        mem.evict_pages = 1;
        let base = mem.base;
        let mut walk = Walk::default();
        for _ in 0..4 {
            assert_eq!(walk.heap(&mut mem, base, BLOCK, || true), KERNEL_PAGE as u64);
            assert_eq!(walk.out[&base].returns, 0);
        }
        // Page zero returns while the other three are still out.
        mem.pages[0] = VALID;
        assert_eq!(walk.heap(&mut mem, base, BLOCK, || true), 2 * KERNEL_PAGE as u64);
        assert_eq!(walk.out[&base].returns, 1);
    }

    #[test]
    fn measured_eviction_and_return_backoff() {
        let mut mem = FakeMem::new(1, true);
        let mut walk = Walk::default();
        // The first eviction covers every page.
        let base = mem.base; assert_eq!(walk.heap(&mut mem, base, BLOCK, || true), BLOCK as u64);
        assert_eq!(walk.out[&mem.base], BlockState { returns: 0, out_pages: u16::MAX });
        // Returns to RAM and leaves again -> returns = 1, then 2 (suppressed).
        for expected_returns in 1..=BACK_MOST {
            mem.pages.fill(VALID);
            let base = mem.base; assert_eq!(walk.heap(&mut mem, base, BLOCK, || true), BLOCK as u64);
            assert_eq!(walk.out[&mem.base].returns, expected_returns);
        }
        mem.pages.fill(VALID);
        let calls_before = mem.unlock_calls.len();
        let base = mem.base; assert_eq!(walk.heap(&mut mem, base, BLOCK, || true), 0);
        assert_eq!(mem.unlock_calls.len(), calls_before);
    }

    #[test]
    fn walks_start_under_six_gigabytes_and_end_at_eight() {
        assert!(!wanted(false, Some(WANT)));
        assert!(wanted(false, Some(WANT - 1)));
        assert!(wanted(true, Some(ENOUGH - 1)));
        assert!(!wanted(true, Some(ENOUGH)));
        assert!(wanted(true, None) && !wanted(false, None));

    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn native_empty_blocks_keep_every_byte_and_evict_when_supported() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
            VirtualFree,
        };
        const MEM_WRITE_WATCH: u32 = 0x20_0000;
        let len = 8 * BLOCK;
        // SAFETY: fresh reservation owned by this test.
        let at = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                len,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            )
        };
        assert!(!at.is_null());
        // SAFETY: committed above.
        unsafe { std::ptr::write_bytes(at.cast::<u8>(), 0, len) };
        let base = at as usize;
        // SAFETY: inside allocation.
        unsafe {
            ((base + 3 * BLOCK) as *mut u8).write_volatile(0x5a);
            VirtualFree((base + 5 * BLOCK) as *mut _, BLOCK, MEM_DECOMMIT);
        }
        let mut ops = WinMem;
        let given = Walk::default().heap(&mut ops, base, len, || true);
        if !larp_core::wine::on_wine() {
            assert_eq!(given, 6 * BLOCK as u64);
        }
        // SAFETY: byte at 3 * BLOCK stays intact; clean up whole reservation.
        unsafe {
            assert_eq!(((base + 3 * BLOCK) as *const u8).read_volatile(), 0x5a);
            assert_eq!((base as *const u8).read_volatile(), 0);
            VirtualFree(at, 0, MEM_RELEASE);
        }
    }
}
