//! How much of the process's card memory Windows holds in the PC's memory
//! (`larp-memory-report`'s thread, `crate::memdiag`): when a card is full,
//! Windows moves heaps and textures off it without a word to the process, and
//! they can stay there after the card has room again. Every read of them then
//! goes over the bus, and frames get slower with nothing in DXGI's figures
//! (`Host::video_memory_groups`) to show why.
//!
//! The figure is Windows' own, from its graphics kernel
//! (`D3DKMTQueryStatistics`), for every vendor's card. It is asked for once a
//! minute and said at the first report and when it changed since it was last
//! said ([`worth_saying`]). Wine's graphics kernel keeps no such figure, so
//! nothing is asked there.

use std::ffi::c_void;
use std::sync::{Mutex, Once, OnceLock};

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_MEMORY_SEGMENT_GROUP_LOCAL, D3DKMT_QUERYSTATISTICS, D3DKMT_QUERYSTATISTICS_PROCESS_SEGMENT_GROUP,
};
use windows::Win32::Foundation::{HANDLE, LUID};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

// What Windows fills, in `d3dkmthk.h`'s layout.
const _: () = assert!(size_of::<D3DKMT_QUERYSTATISTICS>() == 0x328);

/// Windows' classes of residency priority, the lowest first, as its statistics
/// have them (`D3DKMT_QUERYSTATISTICS_ALLOCATION_PRIORITY_CLASS`).
const CLASSES: [&str; 5] = ["lowest", "low", "normal", "high", "highest"];

/// A change smaller than this is not worth a line.
const STEP: u64 = 64 << 20;

/// The process's memory of the card's own, in bytes, as Windows counts it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Count {
    budget: u64,
    on_card: u64,
    /// Held in the PC's memory instead, by [`CLASSES`].
    moved: [u64; CLASSES.len()],
}

impl Count {
    fn moved_in_all(&self) -> u64 {
        self.moved.iter().fold(0, |sum, &bytes| sum.saturating_add(bytes))
    }
}

/// Whether `now` moved off is to be said when `said` was the last time (`None`: nothing yet).
/// The first, one that begins or ends, and one that changed by [`STEP`].
fn worth_saying(said: Option<u64>, now: u64) -> bool {
    said.is_none_or(|said| (said == 0) != (now == 0) || said.abs_diff(now) >= STEP)
}

fn text(count: &Count) -> String {
    // Rounded up: a small piece is not nothing.
    let mb = |bytes: u64| bytes.div_ceil(1 << 20);
    let (on_card, budget) = (mb(count.on_card), mb(count.budget));
    if count.moved_in_all() == 0 {
        return format!("  card memory moved off: none; {on_card} MB on the card, budget {budget} MB");
    }
    let by_class: Vec<String> = CLASSES
        .iter()
        .zip(count.moved)
        .filter(|&(_, bytes)| bytes != 0)
        .map(|(class, bytes)| format!("{} MB {class}", mb(bytes)))
        .collect();
    format!(
        "  card memory moved off: Windows holds {} MB of larp's card memory in the PC's memory, which slows frames \
         that read it (by priority: {}); {on_card} MB on the card, budget {budget} MB",
        mb(count.moved_in_all()),
        by_class.join(", "),
    )
}

/// `D3DKMTQueryStatistics`, by name: a system without it still starts larp.
fn query_statistics() -> Option<unsafe extern "system" fn(*mut c_void) -> i32> {
    static CALL: OnceLock<Option<unsafe extern "system" fn(*mut c_void) -> i32>> = OnceLock::new();
    *CALL.get_or_init(|| {
        // SAFETY: plain lookups with NUL-terminated names; gdi32 is Windows' own and stays loaded.
        let call = unsafe {
            let library = GetModuleHandleA(c"gdi32.dll".as_ptr().cast());
            (!library.is_null()).then(|| GetProcAddress(library, c"D3DKMTQueryStatistics".as_ptr().cast())).flatten()
        }?;
        // SAFETY: the function of that name takes one pointer and gives an `NTSTATUS` (`d3dkmthk.h`).
        Some(unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(*mut c_void) -> i32>(call)
        })
    })
}

/// Windows' count for this process on the card `adapter`; `None` where it has none.
fn count(adapter: LUID) -> Option<Count> {
    let call = query_statistics()?;
    let mut request = D3DKMT_QUERYSTATISTICS {
        Type: D3DKMT_QUERYSTATISTICS_PROCESS_SEGMENT_GROUP,
        AdapterLuid: adapter,
        // SAFETY: a constant.
        hProcess: HANDLE(unsafe { GetCurrentProcess() }),
        ..Default::default()
    };
    request.Anonymous.QueryProcessSegmentGroup = D3DKMT_MEMORY_SEGMENT_GROUP_LOCAL;
    // SAFETY: the structure this call takes, live and writable for its length.
    if unsafe { call((&raw mut request).cast()) } < 0 {
        return None;
    }
    // SAFETY: the part of the union that this query fills; it holds numbers alone.
    let told = unsafe { request.QueryResult.ProcessSegmentGroupInformation };
    Some(Count { budget: told.Budget, on_card: told.Usage, moved: told.Demoted })
}

/// The line, where there is something to say. Once a minute, off the frame threads.
pub(crate) fn line() {
    static SAID: Mutex<Option<u64>> = Mutex::new(None);
    static NONE: Once = Once::new();
    if crate::host::on_wine() {
        return;
    }
    let Some(host) = crate::host::host_if_initialized() else { return };
    // SAFETY: a plain query of a live device.
    let Some(count) = count(unsafe { host.device.GetAdapterLuid() }) else {
        NONE.call_once(|| tracing::info!("  card memory moved off: this Windows does not say (said once)"));
        return;
    };
    let now = count.moved_in_all();
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if worth_saying(*said, now) {
        *said = Some(now);
        drop(said);
        tracing::info!("{}", text(&count));
    }
}

#[cfg(test)]
mod tests {
    use super::{Count, STEP, count, text, worth_saying};

    const MB: u64 = 1 << 20;

    #[test]
    fn a_minute_is_said_when_the_figure_changed_since_it_was_said() {
        let mut said = None;
        let mut lines = Vec::new();
        // One look a minute. The slow climb from 814 counts from what was said, not from the look before.
        for now in [0, 0, 1, 1, 814, 814, 840, 870, 877, 878, 300, 0, 0].map(|mb| mb * MB) {
            if worth_saying(said, now) {
                said = Some(now);
                lines.push(now / MB);
            }
        }
        assert_eq!(lines, [0, 1, 814, 878, 300, 0]);
        assert!(!worth_saying(Some(STEP), 2 * STEP - 1));
    }

    #[test]
    fn the_line_says_how_much_was_moved_and_of_what_priority() {
        let count = Count { budget: 7022 * MB, on_card: 6301 * MB, moved: [0, 0, 700 * MB, 114 * MB, 0] };
        let said = text(&count);
        for part in ["holds 814 MB", "700 MB normal, 114 MB high)", "6301 MB on the card", "budget 7022 MB"] {
            assert!(said.contains(part), "{part:?} is not in {said:?}");
        }
        assert!(!said.contains("MB low"), "a class without memory is left out: {said}");
        let none = text(&Count { moved: [0; 5], ..count });
        assert!(none.contains("moved off: none") && none.contains("6301 MB on the card"), "{none}");
        // A piece under a megabyte is not nothing.
        assert!(text(&Count { moved: [0, 0, 0, 1, 0], ..count }).contains("holds 1 MB"));
    }

    /// Windows' own answer for the device the tests run on, with a heap of a known size.
    #[test]
    fn windows_counts_a_heap_this_process_made() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipped: no D3D12 device");
            return;
        };
        if crate::host::on_wine() {
            eprintln!("skipped: Wine's graphics kernel keeps no such figure");
            return;
        }
        const BYTES: u64 = 64 * MB;
        let Some(_heap) = host.buffer_heap(crate::hostmem::Pool::FedHeap, BYTES) else {
            eprintln!("skipped: no room for the heap");
            return;
        };
        // SAFETY: a plain query of a live device.
        let Some(count) = count(unsafe { host.device.GetAdapterLuid() }).filter(|count| count.budget != 0) else {
            eprintln!("skipped: this adapter has no such figure");
            return;
        };
        // Wherever Windows has put it, and whatever else runs beside.
        assert!(count.on_card + count.moved_in_all() >= BYTES, "{count:?}");
    }
}
