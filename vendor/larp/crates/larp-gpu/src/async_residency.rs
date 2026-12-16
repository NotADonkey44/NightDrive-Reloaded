//! Experimental committed-texture paging, adapted from AMER's async_residency
//! (itself adapted from iPixzl/larp a0267cf). Placed heaps are not involved.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::time::Instant;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{IUnknown, Interface};

struct Pending {
    // Canonical COM identity. The retained child resource keeps its device live.
    device: usize,
    resource: ID3D12Resource,
    fence: ID3D12Fence,
    waited: Vec<ID3D12CommandQueue>,
}

static PAGING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());
static PENDING: AtomicBool = AtomicBool::new(false);
// Synchronous creates/us, enqueue successes/fallbacks, queue waits, CPU waits/us.
static COUNTS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

fn lock() -> std::sync::MutexGuard<'static, Vec<Pending>> {
    PAGING.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn eligible(flags: D3D12_RESOURCE_FLAGS, clear: bool) -> bool {
    !clear && (flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
        | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
        | D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE | D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER)).0 == 0
}

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let requested = larp_core::switch::on("LARP_NIGHTDRIVE_ASYNC_TEXTURE_RESIDENCY");
        let enabled = requested && !crate::host::on_wine();
        tracing::info!(requested, enabled, "committed texture async residency");
        enabled
    })
}

/// On failure, discard the unpublished texture and retry resident creation.
pub(crate) fn create(
    device: &ID3D12Device,
    candidate: bool,
    mut make: impl FnMut(D3D12_HEAP_FLAGS) -> windows::core::Result<Option<ID3D12Resource>>,
) -> windows::core::Result<Option<ID3D12Resource>> {
    if !candidate {
        return make(D3D12_HEAP_FLAG_NONE);
    }
    if enabled() {
        let result = (|| {
            let paging = device.cast::<ID3D12Device3>()?;
            let identity = device.cast::<IUnknown>()?;
            let texture = make(D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT)?
                .ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
            enqueue(device, &paging, identity.as_raw() as usize, &texture)?;
            Ok::<_, windows::core::Error>(texture)
        })();
        match result {
            Ok(texture) => return Ok(Some(texture)),
            Err(error) => {
                if COUNTS[3].fetch_add(1, Relaxed) == 0 {
                    tracing::warn!(%error, "async residency unavailable for a texture; retrying synchronously (said once)");
                }
            }
        }
    }
    let start = Instant::now();
    let result = make(D3D12_HEAP_FLAG_NONE);
    COUNTS[0].fetch_add(1, Relaxed);
    record_time(1, start);
    result
}

fn enqueue(
    device: &ID3D12Device,
    paging: &ID3D12Device3,
    identity: usize,
    texture: &ID3D12Resource,
) -> windows::core::Result<()> {
    let pageable = texture.cast::<ID3D12Pageable>()?;
    // A fence per request: independent enqueues need not complete in order.
    // SAFETY: live device, local fence, and an unpublished committed texture.
    let fence = unsafe { device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }?;
    unsafe { paging.EnqueueMakeResident(D3D12_RESIDENCY_FLAG_NONE, &[Some(pageable)], &fence, 1) }?;
    let mut pending = lock();
    pending.push(Pending { device: identity, resource: texture.clone(), fence, waited: Vec::new() });
    PENDING.store(true, Release);
    COUNTS[2].fetch_add(1, Relaxed);
    Ok(())
}

fn snapshot<T>(read: impl FnOnce(&[Pending]) -> T) -> T {
    let mut done = Vec::new();
    let result = {
        let mut pending = lock();
        let mut i = 0;
        while i < pending.len() {
            // SAFETY: live fence; device removal also completes the lifetime
            // of queued GPU work (GetCompletedValue returns UINT64_MAX).
            if unsafe { pending[i].fence.GetCompletedValue() } >= 1 {
                done.push(pending.swap_remove(i));
            } else {
                i += 1;
            }
        }
        PENDING.store(!pending.is_empty(), Release);
        read(&pending)
    };
    drop(done); // COM destruction must not run under the paging lock.
    result
}

/// New submissions wait on their own device's outstanding paging fences.
/// Previously submitted lists that observe descriptor rewrites use `settle`.
/// SAFETY: callers must meet the usual ExecuteCommandLists contract.
pub(crate) unsafe fn execute(queue: &ID3D12CommandQueue, lists: &[Option<ID3D12CommandList>]) {
    if PENDING.load(Acquire) {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: live queue and an output owned by this call.
        let identity = unsafe { queue.GetDevice(&mut device) }.ok()
            .and_then(|()| device?.cast::<IUnknown>().ok()).map(|d| d.as_raw() as usize);
        let waits = snapshot(|pending| pending.iter()
            .filter(|p| identity.is_none_or(|device| device == p.device) && !p.waited.contains(queue))
            .map(|p| p.fence.clone()).collect::<Vec<_>>());
        for fence in waits {
            // On an unknown queue identity or refused wait, finish paging on
            // the CPU rather than submitting an unsafe or cross-device wait.
            if identity.is_some() && unsafe { queue.Wait(&fence, 1) }.is_ok() {
                // Publish only once Wait is in the queue. Concurrent callers
                // may enqueue a redundant wait but cannot skip a required one.
                if let Some(entry) = lock().iter_mut().find(|p| p.fence == fence) {
                    if !entry.waited.contains(queue) {
                        entry.waited.push(queue.clone());
                    }
                }
                COUNTS[4].fetch_add(1, Relaxed);
            } else {
                wait_cpu(&fence);
            }
        }
    }
    // SAFETY: the caller supplied closed lists of this queue's type.
    unsafe { queue.ExecuteCommandLists(lists) };
}

pub(crate) fn settle(texture: &ID3D12Resource) {
    if PENDING.load(Acquire) {
        let fence = snapshot(|pending| pending.iter().find(|p| p.resource == *texture).map(|p| p.fence.clone()));
        if let Some(fence) = fence {
            wait_cpu(&fence);
        }
    }
}

fn wait_cpu(fence: &ID3D12Fence) {
    let start = Instant::now();
    // SAFETY: null event requests a synchronous wait on the live fence.
    if let Err(error) = unsafe { fence.SetEventOnCompletion(1, Default::default()) } {
        crate::host::fail(format_args!("committed texture residency fence wait failed ({error})"));
    }
    COUNTS[5].fetch_add(1, Relaxed);
    record_time(6, start);
}

fn record_time(index: usize, start: Instant) {
    COUNTS[index].fetch_add(start.elapsed().as_micros() as u64, Relaxed);
}

pub(crate) fn report() {
    if PENDING.load(Acquire) {
        snapshot(|_| ());
    }
    let [sync, sync_us, enqueued, fallback, queue_waits, cpu_waits, cpu_us] = COUNTS.each_ref().map(|v| v.swap(0, Relaxed));
    if sync != 0 || enqueued != 0 || fallback != 0 || queue_waits != 0 || cpu_waits != 0 {
        tracing::info!(sync, sync_us, enqueued, fallback, queue_waits, cpu_waits, cpu_us, "committed texture residency since last report");
    }
}

#[test]
fn writable_and_cross_adapter_textures_are_not_candidates() {
    assert!(eligible(D3D12_RESOURCE_FLAG_NONE, false));
    assert!(!eligible(D3D12_RESOURCE_FLAG_NONE, true));
    for flag in [D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE,
        D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER] {
        assert!(!eligible(flag, false));
    }
}

#[test]
#[cfg(windows)]
#[ignore = "requires a native D3D12 adapter with enqueue residency support"]
fn native_enqueue_and_queue_ordering() {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};

    // SAFETY: command objects share one device and remain live through completion.
    unsafe {
        let mut device = None::<ID3D12Device>;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
        let device = device.unwrap();
        let paging = device.cast::<ID3D12Device3>().unwrap();
        let identity = device.cast::<IUnknown>().unwrap().as_raw() as usize;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64, Height: 64, DepthOrArraySize: 1, MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut texture = None;
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT, &desc,
            D3D12_RESOURCE_STATE_COMMON, None, &mut texture).unwrap();
        let texture: ID3D12Resource = texture.unwrap();
        enqueue(&device, &paging, identity, &texture).unwrap();
        settle(&texture);
        assert!(snapshot(|p| p.iter().all(|e| e.resource != texture)));

        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT,
            &allocator, None::<&ID3D12PipelineState>).unwrap();
        list.Close().unwrap();
        let held: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let done: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        lock().push(Pending { resource: texture, device: identity, fence: held.clone(), waited: Vec::new() });
        PENDING.store(true, Release);
        let before = COUNTS[4].load(Relaxed);
        execute(&queue, &[Some(list.cast().unwrap())]);
        queue.Signal(&done, 1).unwrap();
        let observed_wait = COUNTS[4].load(Relaxed) == before + 1;
        let blocked = done.GetCompletedValue() == 0;
        held.Signal(1).unwrap();
        wait_cpu(&done);
        assert!(observed_wait && blocked, "the queue must wait before executing");
        assert!(snapshot(|p| p.is_empty()));
    }
}
