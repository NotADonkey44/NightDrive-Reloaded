//! How much of the time the card worked for this process, as Windows counts it: its graphics
//! kernel keeps the running time of each engine of a card by process (`D3DKMTQueryStatistics`,
//! the count behind the task manager's figure), for every vendor's card. Wine keeps none.

use std::ffi::c_void;
use std::time::Instant;

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_QUERYSTATISTICS, D3DKMT_QUERYSTATISTICS_ADAPTER, D3DKMT_QUERYSTATISTICS_PROCESS_NODE,
    D3DKMT_QUERYSTATISTICS_QUERY_NODE, D3DKMT_QUERYSTATISTICS_TYPE,
};
use windows::Win32::Foundation::{HANDLE, LUID};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

// What Windows fills, in `d3dkmthk.h`'s layout.
const _: () = assert!(size_of::<D3DKMT_QUERYSTATISTICS>() == 0x328);

type Query = unsafe extern "system" fn(*mut c_void) -> i32;

/// `D3DKMTQueryStatistics`, by name: a system without it still starts larp.
fn query() -> Option<Query> {
    // SAFETY: plain lookups with NUL-terminated names; gdi32 is Windows' own and stays loaded.
    let call = unsafe {
        let library = GetModuleHandleA(c"gdi32.dll".as_ptr().cast());
        (!library.is_null()).then(|| GetProcAddress(library, c"D3DKMTQueryStatistics".as_ptr().cast())).flatten()
    }?;
    // SAFETY: the function of that name takes one pointer and gives an `NTSTATUS` (`d3dkmthk.h`).
    Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, Query>(call) })
}

/// How busy the card is with this process, from one reading to the next.
pub(super) struct Share {
    query: Query,
    adapter: LUID,
    last: Times,
}

/// The running times of the card's engines for this process, all of one moment.
struct Times {
    at: Instant,
    /// Of each engine, in units of 100 ns.
    engines: Vec<u64>,
}

impl Times {
    /// The share of the time up to `now` that the busiest engine worked, 0 to 1. `now` is what the
    /// next one counts from; with `None`, an engine that could not be read, the last times stay.
    fn until(&mut self, now: Option<Times>) -> Option<f64> {
        let now = now?;
        let wall = now.at.saturating_duration_since(self.at).as_secs_f64();
        let ran = now.engines.iter().zip(&self.engines).map(|(now, before)| now.saturating_sub(*before));
        let most = ran.max().unwrap_or(0);
        *self = now;
        (wall > 0.0).then(|| (most as f64 / 1e7 / wall).min(1.0))
    }
}

impl Share {
    /// The count of the card `adapter`; `None` where Windows keeps none.
    pub(super) fn of(adapter: LUID) -> Option<Self> {
        if crate::host::on_wine() {
            return None;
        }
        let query = query()?;
        let told = ask(query, adapter, D3DKMT_QUERYSTATISTICS_ADAPTER, 0)?;
        // SAFETY: the part of the union this query fills; it holds numbers alone.
        let engines = unsafe { told.QueryResult.AdapterInformation.NodeCount };
        let last = times(query, adapter, engines.min(64))?;
        Some(Self { query, adapter, last })
    }

    /// The share of the time since the last reading that the card's busiest engine worked for this
    /// process, 0 to 1.
    pub(super) fn read(&mut self) -> Option<f64> {
        let now = times(self.query, self.adapter, self.last.engines.len() as u32);
        self.last.until(now)
    }
}

/// The running times of the first `engines` engines; `None` if one of them is not told.
fn times(query: Query, adapter: LUID, engines: u32) -> Option<Times> {
    let at = Instant::now();
    let ran = |engine| {
        let told = ask(query, adapter, D3DKMT_QUERYSTATISTICS_PROCESS_NODE, engine)?;
        // SAFETY: the part of the union this query fills; it holds numbers alone.
        Some(unsafe { told.QueryResult.ProcessNodeInformation.RunningTime } as u64)
    };
    Some(Times { at, engines: (0..engines).map(ran).collect::<Option<_>>()? })
}

/// One question about this process on the card `adapter`, `engine` where it is about one.
fn ask(query: Query, adapter: LUID, kind: D3DKMT_QUERYSTATISTICS_TYPE, engine: u32) -> Option<D3DKMT_QUERYSTATISTICS> {
    let mut request = D3DKMT_QUERYSTATISTICS {
        Type: kind,
        AdapterLuid: adapter,
        // SAFETY: a constant.
        hProcess: HANDLE(unsafe { GetCurrentProcess() }),
        ..Default::default()
    };
    request.Anonymous.QueryProcessNode = D3DKMT_QUERYSTATISTICS_QUERY_NODE { NodeId: engine };
    // SAFETY: the structure this call takes, live and writable for its length.
    (unsafe { query((&raw mut request).cast()) } >= 0).then_some(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::core::Interface;

    /// An engine that could not be read leaves a longer time to the next reading, and no engine's
    /// work of two seconds is held against one.
    #[test]
    fn a_reading_that_failed_moves_no_engines_start() {
        let from = Instant::now();
        let after = |seconds: u64, engines: [u64; 2]| Times {
            at: from + std::time::Duration::from_secs(seconds),
            engines: engines.map(|ms| ms * 10_000).to_vec(),
        };
        let mut last = after(0, [0, 0]);
        assert_eq!(last.until(Some(after(1, [250, 500]))), Some(0.5));
        assert_eq!(last.until(None), None);
        assert_eq!(last.until(Some(after(3, [750, 1500]))), Some(0.5));
        assert_eq!(last.until(Some(after(4, [1500, 1500]))), Some(0.75));
    }

    /// The count follows the card: near the whole time while a queue always has a copy to run,
    /// near none without work. Windows counts a piece of work when it is over, up to some tenths of
    /// a second late: that of the start (the device, the buffers) is over before the first reading
    /// that counts. Prints what a reading costs.
    /// `cargo test -p larp-gpu --lib windows_share -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a card on Windows that no other program works on"]
    fn windows_share_follows_the_cards_work() {
        const BYTES: u64 = 256 << 20;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: a device on the first card, and plain work of copies between two buffers of its
        // own, which live until the fence says that the card is done.
        unsafe {
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).expect("a device");
            let device = device.expect("a device");
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: BYTES,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let buffer = || {
                let mut made: Option<ID3D12Resource> = None;
                let state = D3D12_RESOURCE_STATE_COMMON;
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).expect("a buffer");
                made.expect("a buffer")
            };
            let (from, to) = (buffer(), buffer());
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).expect("a queue");
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("an allocator");
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).expect("a list");
            for _ in 0..20 {
                list.CopyBufferRegion(&to, 0, &from, 0, BYTES);
            }
            list.Close().expect("a closed list");
            let list = [Some(list.cast::<ID3D12CommandList>().expect("a list"))];
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");

            let mut share = Share::of(device.GetAdapterLuid()).expect("Windows' count");
            let mut sent = 0;
            // As the panel reads it: once a second, and the mean of the last seconds counts.
            let seconds: [f64; super::super::SECONDS + 1] = std::array::from_fn(|_| {
                let started = Instant::now();
                while started.elapsed().as_millis() < 1000 {
                    if sent < fence.GetCompletedValue() + 3 {
                        queue.ExecuteCommandLists(&list);
                        sent += 1;
                        queue.Signal(&fence, sent).expect("a signal");
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                share.read().expect("a share")
            });
            println!("busy, each second: {seconds:.3?}");
            let busy = seconds[1..].iter().sum::<f64>() / super::super::SECONDS as f64;
            fence.SetEventOnCompletion(sent, HANDLE::default()).expect("the end of the work");
            std::thread::sleep(std::time::Duration::from_millis(500));
            share.read().expect("a share");
            std::thread::sleep(std::time::Duration::from_millis(1000));
            let idle = share.read().expect("a share");
            let started = Instant::now();
            for _ in 0..100 {
                share.read().expect("a share");
            }
            println!("idle {idle:.3}, busy {busy:.3}, {} engines, {:?} a reading", share.last.engines.len(), started.elapsed() / 100);
            assert!(idle < 0.05 && busy > 0.9, "idle {idle}, busy {busy}");
        }
    }
}
