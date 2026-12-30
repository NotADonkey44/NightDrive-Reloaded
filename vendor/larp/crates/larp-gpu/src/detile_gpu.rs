//! GPU compute detiling of addressable, non-XOR streamed block-compressed mips.
//!
//! The compute shader and its address parameters are merller's, from an earlier
//! contribution to larp. They came back by way of vodka-continued
//! (GPL-3.0-or-later), whose version this one is adapted from for larp's
//! upload-arena and card-budget interfaces.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use larp_formats::texture::{Dimension, Layout, Swizzle};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{Interface, s};

use crate::hostmem::Pool;

const SHADER: &str = r#"
cbuffer Params : register(b0) {
    uint width, height, row_pitch, bpe;
    uint block_w_log2, block_h_log2, blocks_per_row, block_bytes;
    uint x0, x1, x2, x3, x4, x5, x6, x7;
    uint y0, y1, y2, y3, y4, y5, y6, y7;
};
ByteAddressBuffer tiled : register(t0);
RWByteAddressBuffer out_bytes : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = id.x, y = id.y;
    if (x >= width || y >= height) return;
    uint src = (((y >> block_h_log2) * blocks_per_row) + (x >> block_w_log2)) * block_bytes;
    src |= ((x & 1) != 0 ? x0 : 0) | ((x & 2) != 0 ? x1 : 0);
    src |= ((x & 4) != 0 ? x2 : 0) | ((x & 8) != 0 ? x3 : 0);
    src |= ((x & 16) != 0 ? x4 : 0) | ((x & 32) != 0 ? x5 : 0);
    src |= ((x & 64) != 0 ? x6 : 0) | ((x & 128) != 0 ? x7 : 0);
    src |= ((y & 1) != 0 ? y0 : 0) | ((y & 2) != 0 ? y1 : 0);
    src |= ((y & 4) != 0 ? y2 : 0) | ((y & 8) != 0 ? y3 : 0);
    src |= ((y & 16) != 0 ? y4 : 0) | ((y & 32) != 0 ? y5 : 0);
    src |= ((y & 64) != 0 ? y6 : 0) | ((y & 128) != 0 ? y7 : 0);
    uint dst = y * row_pitch + x * bpe;
    if (bpe == 8) out_bytes.Store2(dst, tiled.Load2(src));
    else out_bytes.Store4(dst, tiled.Load4(src));
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

static PASS: OnceLock<Option<Pass>> = OnceLock::new();

/// 16 MiB fits up to 4096x4096 BC7 mips without falling back to CPU detile.
const SCRATCH_BYTES: u64 = 16 * 1024 * 1024;
const SCRATCH_ARENAS_MAX: usize = 4;
const SCRATCH_ARENAS_TIGHT: usize = 3;
const SCRATCH_IDLE_MS: u64 = 10_000;

/// The smallest mip taken here where `LARP_GPU_DETILE_MIN_KB` does not say
/// otherwise: a small mip costs the card a dispatch and a copy of its own and
/// saves a worker little.
const MIN_KB: u64 = 2048;
/// The least `LARP_GPU_DETILE_MIN_KB` can ask for.
const MIN_KB_LEAST: u64 = 64;

/// Mips and bytes the graphics queue was given to detile ([`Prepared::note_sent`]).
static GPU_MIPS: AtomicU64 = AtomicU64::new(0);
static GPU_BYTES: AtomicU64 = AtomicU64::new(0);
static ELIGIBLE_CPU_FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// Takes `(gpu_mips, gpu_bytes, eligible_cpu_fallbacks)` since the last report line.
pub(crate) fn take_counts() -> (u64, u64, u64) {
    (
        GPU_MIPS.swap(0, Ordering::Relaxed),
        GPU_BYTES.swap(0, Ordering::Relaxed),
        ELIGIBLE_CPU_FALLBACKS.swap(0, Ordering::Relaxed),
    )
}

struct Scratch<T> {
    buffer: T,
    used: AtomicU64,
    frame: AtomicU64,
    idle_since: AtomicU64,
}

struct ScratchPool<T> {
    arenas: Vec<Arc<Scratch<T>>>,
    creating: bool,
}

impl<T> ScratchPool<T> {
    const fn new() -> Self {
        Self { arenas: Vec::new(), creating: false }
    }
}

static SCRATCH: Mutex<ScratchPool<ID3D12Resource>> = Mutex::new(ScratchPool::new());

fn arena_limit_for(tight: bool, figures: Option<crate::cardmem::Figures>) -> usize {
    match figures {
        Some(f) if f.over_budget() => 0,
        Some(f) if f.budget != 0 && f.used > f.target() => 1,
        _ => if tight { SCRATCH_ARENAS_TIGHT } else { SCRATCH_ARENAS_MAX },
    }
}

fn current_arena_limit() -> usize {
    arena_limit_for(crate::cardmem::small_card_full(), crate::cardmem::figures())
}

fn output_buffer(
    bytes: u64,
    make: impl FnOnce(u64) -> Option<ID3D12Resource>,
) -> Option<(u64, Arc<Scratch<ID3D12Resource>>)> {
    output_buffer_in(&SCRATCH, bytes, crate::frame::current(), current_arena_limit(), make)
}

fn output_buffer_in<T>(
    scratch: &Mutex<ScratchPool<T>>,
    bytes: u64,
    frame: u64,
    limit: usize,
    make: impl FnOnce(u64) -> Option<T>,
) -> Option<(u64, Arc<Scratch<T>>)> {
    let len = bytes.checked_next_multiple_of(512)?;
    if len == 0 || len > SCRATCH_BYTES {
        return None;
    }
    let mut pool = scratch.lock().unwrap_or_else(|e| e.into_inner());
    let mut best = None;
    for arena in &pool.arenas {
        if Arc::strong_count(arena) > 1 && arena.frame.load(Ordering::Relaxed) == frame {
            let at = arena.used.load(Ordering::Relaxed);
            if at + len <= SCRATCH_BYTES && best.is_none_or(|(_, used)| at > used) {
                best = Some((arena, at));
                if at + len == SCRATCH_BYTES {
                    break;
                }
            }
        }
    }
    if let Some((arena, at)) = best {
        arena.used.store(at + len, Ordering::Relaxed);
        arena.idle_since.store(0, Ordering::Relaxed);
        return Some((at, arena.clone()));
    }
    for arena in &pool.arenas {
        if Arc::strong_count(arena) == 1 {
            arena.used.store(len, Ordering::Relaxed);
            arena.frame.store(frame, Ordering::Relaxed);
            arena.idle_since.store(0, Ordering::Relaxed);
            return Some((0, arena.clone()));
        }
    }
    if !pool.creating && pool.arenas.len() < limit {
        pool.creating = true;
        drop(pool);
        let buffer = make(SCRATCH_BYTES);
        let mut pool = scratch.lock().unwrap_or_else(|e| e.into_inner());
        pool.creating = false;
        let arena = Arc::new(Scratch {
            buffer: buffer?,
            used: AtomicU64::new(len),
            frame: AtomicU64::new(frame),
            idle_since: AtomicU64::new(0),
        });
        pool.arenas.push(arena.clone());
        return Some((0, arena));
    }
    for arena in &pool.arenas {
        let at = if Arc::strong_count(arena) == 1 { 0 } else { arena.used.load(Ordering::Relaxed) };
        if at < SCRATCH_BYTES / 2 && at + len <= SCRATCH_BYTES {
            arena.used.store(at + len, Ordering::Relaxed);
            arena.frame.store(frame, Ordering::Relaxed);
            arena.idle_since.store(0, Ordering::Relaxed);
            return Some((at, arena.clone()));
        }
    }
    None
}

/// Releases idle scratch arenas beyond the warm reserve (or all idle arenas
/// when VRAM is over budget) via `host::retire_release`, outside the `SCRATCH`
/// mutex, charging the arena byte size to the reaper. Called from `host::sweep`.
pub(crate) fn trim_idle() {
    if !enabled() {
        return;
    }
    let over_budget = crate::cardmem::figures().is_some_and(|f| f.over_budget());
    let limit = current_arena_limit();
    let keep = if over_budget { 0 } else { 1 };
    let dropped = trim_idle_in(&SCRATCH, crate::host::now_ms(), limit, keep, SCRATCH_IDLE_MS);
    if !dropped.is_empty() {
        let bytes = dropped.len().saturating_mul(SCRATCH_BYTES as usize);
        crate::host::retire_release(bytes, dropped);
    }
}

fn trim_idle_in<T>(
    scratch: &Mutex<ScratchPool<T>>,
    now_ms: u64,
    limit: usize,
    keep: usize,
    idle_ms: u64,
) -> Vec<Arc<Scratch<T>>> {
    let mut dropped = Vec::new();
    let mut pool = scratch.lock().unwrap_or_else(|e| e.into_inner());
    let mut kept_idle = 0usize;
    let mut total_remaining = pool.arenas.len();
    let stamp = now_ms.max(1);
    pool.arenas.retain(|arena| {
        if Arc::strong_count(arena) > 1 {
            arena.idle_since.store(0, Ordering::Relaxed);
            return true;
        }
        let since = arena.idle_since.load(Ordering::Relaxed);
        if since == 0 {
            arena.idle_since.store(stamp, Ordering::Relaxed);
        }
        let over_limit = total_remaining > limit;
        let expired = since != 0 && stamp.saturating_sub(since) >= idle_ms;
        if keep == 0 || over_limit || (kept_idle >= keep && expired) {
            total_remaining -= 1;
            dropped.push(arena.clone());
            return false;
        }
        kept_idle += 1;
        true
    });
    dropped
}

/// Compiles the pass and makes the first scratch arena on a thread of its own,
/// so that the storage worker with the first eligible mip finds both instead of
/// holding up the first streaming burst. Called while the host is being made.
pub(crate) fn prewarm() {
    // The test program's many tests that make a host need none of this.
    if cfg!(test) || !enabled() {
        return;
    }
    let spawned = std::thread::Builder::new().name("larp-mip-detile".into()).spawn(|| {
        // (Waits for the host being made, which started this thread.)
        if crate::host::host().is_some() && pass().is_some() {
            warm_arena_in(&SCRATCH, current_arena_limit(), make_scratch);
        }
    });
    if let Err(error) = spawned {
        tracing::warn!(%error, "GPU mip detile: no thread to prepare it; the first mip does");
    }
}

/// Leaves one idle arena in `scratch`, unless `limit` allows none.
fn warm_arena_in<T>(scratch: &Mutex<ScratchPool<T>>, limit: usize, make: impl FnOnce(u64) -> Option<T>) {
    drop(output_buffer_in(scratch, SCRATCH_BYTES, 0, limit.min(1), make));
}

fn pass() -> Option<&'static Pass> {
    PASS.get_or_init(|| {
        let made = make_pass();
        if let Err(e) = &made {
            tracing::warn!(error = %e, "GPU mip detile unavailable; using CPU detile");
        }
        made.ok()
    })
    .as_ref()
}

fn make_pass() -> windows::core::Result<Pass> {
    let host = crate::host::host().ok_or_else(windows::core::Error::empty)?;
    make_pass_for(&host.device)
}

fn make_pass_for(device: &ID3D12Device) -> windows::core::Result<Pass> {
    let params = [
        crate::host::root_param_constants(0, 24),
        crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
        crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
    ];
    let root = crate::host::root_signature_from_params(device, &params)?;
    // SAFETY: the descriptions and compiled bytes live through their calls.
    unsafe {
        let code = crate::host::compile(SHADER, s!("main"), s!("cs_5_1"))?;
        let pipeline = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: code.as_ptr().cast(),
                BytecodeLength: code.len(),
            },
            ..Default::default()
        })?;
        Ok(Pass { root, pipeline })
    }
}

/// Keep detiling on the workers until image quality and scratch pressure are verified.
/// Remove once multi-vendor Windows/Linux soak runs confirm no regressions.
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    // A mip must fit in one arena, including its row padding. Avoid even prewarming an unusable pass.
    *ON.get_or_init(|| larp_core::switch::asked("LARP_GPU_DETILE").unwrap_or(false) && min_bytes() <= SCRATCH_BYTES)
}

fn batch_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::asked("LARP_GPU_DETILE_BATCH").unwrap_or(true))
}

/// The fewest bytes a mip is taken here with: `LARP_GPU_DETILE_MIN_KB`.
/// Remove together with `LARP_GPU_DETILE`.
fn min_bytes() -> u64 {
    static BYTES: OnceLock<u64> = OnceLock::new();
    *BYTES.get_or_init(|| min_bytes_of(larp_core::switch::number("LARP_GPU_DETILE_MIN_KB")))
}

/// [`min_bytes`] of the KiB asked for.
fn min_bytes_of(asked: Option<u64>) -> u64 {
    asked.unwrap_or(MIN_KB).max(MIN_KB_LEAST).saturating_mul(1024)
}

/// Whether the visible elements of `mip` hold at least `least` bytes.
fn large_enough(layout: &Layout, mip: u32, least: u64) -> bool {
    layout.mips.get(mip as usize).is_some_and(|m| {
        u64::from(m.width) * u64::from(m.height) * u64::from(layout.desc.element_bytes) >= least
    })
}

fn make_scratch(size: u64) -> Option<ID3D12Resource> {
    let host = crate::host::host()?;
    crate::heaps::card_buffer_if_available(
        &host.device,
        Pool::Streamed,
        size,
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    )
    .or_else(|| {
        let reservation = crate::cardmem::reserve_card_under_target(size)?;
        host.uav_buffer_with_reservation(Pool::Streamed, size, reservation)
    })
}

/// Prepared GPU detile operation; holds upload arena pin and scratch arena until
/// `mips_send` submits and retires them. All buffer/offset fields are private so
/// `prepare` upholds `dispatch`'s bounds invariants.
pub(crate) struct Prepared {
    raw: ID3D12Resource,
    raw_at: u64,
    raw_arena: Option<usize>,
    _raw_pin: Option<crate::staging::Pin>,
    scratch: Arc<Scratch<ID3D12Resource>>,
    output_end: u64,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    params: [u32; 24],
}

impl Prepared {
    pub(crate) fn raw_arena(&self) -> Option<usize> {
        self.raw_arena
    }

    pub(crate) fn unique_raw(&self) -> Option<ID3D12Resource> {
        self.raw_arena.is_none().then(|| self.raw.clone())
    }

    pub(crate) fn output(&self) -> &ID3D12Resource {
        &self.scratch.buffer
    }

    pub(crate) fn footprint(&self) -> D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
        self.footprint
    }

    pub(crate) fn scratch_hold(&self) -> impl Send + 'static {
        self.scratch.clone()
    }

    /// Counts this mip as detiled on the card. Called once its dispatch and
    /// copy are recorded: a mip prepared and then dropped is not counted.
    pub(crate) fn note_sent(&self) {
        GPU_MIPS.fetch_add(1, Ordering::Relaxed);
        GPU_BYTES.fetch_add(self.output_end - self.footprint.Offset, Ordering::Relaxed);
    }
}

// SAFETY: D3D12 resources are free-threaded, Pin is Send, and the source upload
// mapping is filled before Prepared is returned.
unsafe impl Send for Prepared {}

pub(crate) fn prepare(
    layout: &Layout,
    mip: u32,
    source: &[u8],
    mut footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    output_bytes: u64,
) -> Option<Prepared> {
    if !enabled() || !supports(layout, mip) || !large_enough(layout, mip, min_bytes()) {
        return None;
    }
    let prepared = (|| {
        if pass().is_none() || source.len() > u32::MAX as usize {
            return None;
        }
        let m = layout.mips.get(mip as usize)?;
        let min_src = u64::from(m.pitch)
            .checked_mul(u64::from(m.rows))?
            .checked_mul(u64::from(layout.desc.element_bytes))?;
        if (source.len() as u64) < min_src {
            return None;
        }
        let params = parameters(layout, mip, footprint.Footprint.RowPitch)?;
        let row = u64::from(params[0]) * u64::from(params[3]);
        let pitch = u64::from(params[2]);
        let last = u64::from(params[1].checked_sub(1)?) * pitch;
        if row > pitch || last.checked_add(row)? > output_bytes {
            return None;
        }
        let (output_at, scratch) = output_buffer(output_bytes, make_scratch)?;
        let cut = crate::texevents::upload_memory(source.len() as u64)?;
        // SAFETY: upload_memory maps at least source.len() writable bytes at cut.data.
        unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), cut.data, source.len()) };
        footprint.Offset = output_at;
        Some(Prepared {
            raw: cut.buffer,
            raw_at: cut.offset,
            raw_arena: cut.arena,
            _raw_pin: cut.pin,
            scratch,
            output_end: output_at + output_bytes,
            footprint,
            params,
        })
    })();
    if prepared.is_none() {
        ELIGIBLE_CPU_FALLBACKS.fetch_add(1, Ordering::Relaxed);
    }
    prepared
}

fn parameters(layout: &Layout, mip: u32, row_pitch: u32) -> Option<[u32; 24]> {
    if !supports(layout, mip) {
        return None;
    }
    let m = &layout.mips[mip as usize];
    let base = layout.offset(mip, 0, 0, 0).ok()?;
    let mut params = [0u32; 24];
    params[..8].copy_from_slice(&[
        m.width,
        m.height,
        row_pitch,
        layout.desc.element_bytes,
        layout.block[0].trailing_zeros(),
        layout.block[1].trailing_zeros(),
        m.pitch / layout.block[0],
        layout.alignment.try_into().ok()?,
    ]);
    for bit in 0..8 {
        let x = 1 << bit;
        if x < m.width.min(layout.block[0]) {
            params[8 + bit] = (layout.offset(mip, x, 0, 0).ok()? - base).try_into().ok()?;
        }
        if x < m.height.min(layout.block[1]) {
            params[16 + bit] = (layout.offset(mip, 0, x, 0).ok()? - base).try_into().ok()?;
        }
    }
    Some(params)
}

enum Command<'a, O, D> {
    Transition(&'a [&'a D], D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES),
    BindPass,
    Dispatch(&'a D),
    Copy(&'a O),
}

fn schedule_wave<'a, O, D: 'a>(
    ops: &'a [O],
    batch: bool,
    detile: impl Fn(&'a O) -> Option<&'a D>,
    region: impl Fn(&D) -> (usize, u64, u64),
    mut emit: impl FnMut(Command<'_, O, D>),
) {
    use Command::*;
    let common = D3D12_RESOURCE_STATE_COMMON;
    let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    let source = D3D12_RESOURCE_STATE_COPY_SOURCE;
    if batch && ops.len() > 1 {
        let mut arenas = smallvec::SmallVec::<[&D; SCRATCH_ARENAS_MAX]>::new();
        let mut spans = smallvec::SmallVec::<[(usize, u64, u64); 16]>::new();
        for d in ops.iter().filter_map(&detile) {
            let span = region(d);
            if !arenas.iter().any(|a| region(a).0 == span.0) {
                arenas.push(d);
            }
            spans.push(span);
        }
        if arenas.is_empty() {
            for op in ops {
                emit(Copy(op));
            }
            return;
        }
        spans.sort_unstable();
        if spans.windows(2).all(|w| w[0].0 != w[1].0 || w[0].2 <= w[1].1) {
            emit(Transition(&arenas, common, uav));
            emit(BindPass);
            for d in ops.iter().filter_map(&detile) {
                emit(Dispatch(d));
            }
            emit(Transition(&arenas, uav, source));
            for op in ops {
                emit(Copy(op));
            }
            emit(Transition(&arenas, source, common));
            return;
        }
    }
    let mut bound_pass = false;
    for op in ops {
        if let Some(d) = detile(op) {
            emit(Transition(&[d], common, uav));
            if !bound_pass {
                emit(BindPass);
                bound_pass = true;
            }
            emit(Dispatch(d));
            emit(Transition(&[d], uav, source));
            emit(Copy(op));
            emit(Transition(&[d], source, common));
        } else {
            emit(Copy(op));
        }
    }
}

/// Records a destination-compatible mip wave, returning every scratch arena to COMMON.
///
/// # Safety
///
/// The caller provides an open graphics list, retains resources through execution,
/// and records only the corresponding texture copies in `copy`.
pub(crate) unsafe fn record_wave<'a, O>(
    list: &ID3D12GraphicsCommandList,
    ops: &'a [O],
    detile: impl Fn(&'a O) -> Option<&'a Prepared>,
    copy: impl FnMut(&O),
) {
    // Only prepare can create a GPU upload, and it uses this same process-wide switch.
    if !enabled() {
        ops.iter().for_each(copy);
        return;
    }
    let pass = PASS.get().and_then(Option::as_ref);
    // SAFETY: forward caller's open list, resource holds, and copy contract.
    unsafe { record_wave_with(pass, list, ops, batch_enabled(), detile, copy) };
}

/// Records a mip wave against an explicit `Pass` (also used by device tests).
///
/// # Safety
///
/// `list` must be an open direct/compute command list created on the same device
/// as `pass` and every `Prepared` resource; the caller must keep all referenced
/// resources alive through GPU execution and leave every scratch buffer in
/// `D3D12_RESOURCE_STATE_COMMON` on entry.
unsafe fn record_wave_with<'a, O>(
    pass: Option<&Pass>,
    list: &ID3D12GraphicsCommandList,
    ops: &'a [O],
    batch: bool,
    detile: impl Fn(&'a O) -> Option<&'a Prepared>,
    mut copy: impl FnMut(&O),
) {
    schedule_wave(
        ops,
        batch,
        detile,
        |d| (d.scratch.buffer.as_raw() as usize, d.footprint.Offset, d.output_end),
        |command| match command {
            Command::Transition(arenas, before, after) => {
                let barriers: smallvec::SmallVec<[_; SCRATCH_ARENAS_MAX]> =
                    arenas.iter().map(|d| crate::host::transition(&d.scratch.buffer, before, after)).collect();
                // SAFETY: the caller holds each arena through submission.
                unsafe { list.ResourceBarrier(&barriers) };
            }
            Command::BindPass => {
                let pass = pass.expect("prepared detile pass");
                // SAFETY: prepare initialized this pass for the open list's device.
                unsafe {
                    list.SetComputeRootSignature(&pass.root);
                    list.SetPipelineState(&pass.pipeline);
                }
            }
            Command::Dispatch(d) => {
                // SAFETY: the wave bound the pass and prepare reserved this UAV range.
                unsafe { dispatch(list, d) };
            }
            Command::Copy(op) => copy(op),
        },
    );
}

/// Records the root bindings and compute dispatch for one `Prepared` mip.
///
/// # Safety
///
/// `list` must be open with the detile compute root signature and PSO bound,
/// `prepared.scratch.buffer` must be in `D3D12_RESOURCE_STATE_UNORDERED_ACCESS`,
/// and both `prepared.raw` and `prepared.scratch.buffer` must remain live
/// through GPU execution.
unsafe fn dispatch(list: &ID3D12GraphicsCommandList, prepared: &Prepared) {
    // SAFETY: the list is open, the resources live through execution, and
    // prepare established row, source, and output bounds.
    unsafe {
        list.SetComputeRoot32BitConstants(0, 24, prepared.params.as_ptr().cast(), 0);
        list.SetComputeRootShaderResourceView(1, prepared.raw.GetGPUVirtualAddress() + prepared.raw_at);
        list.SetComputeRootUnorderedAccessView(
            2,
            prepared.scratch.buffer.GetGPUVirtualAddress() + prepared.footprint.Offset,
        );
        list.Dispatch(prepared.params[0].div_ceil(64), prepared.params[1], 1);
    }
}

/// Whether the shader can detile `mip`: only layouts whose addresses the format
/// library can calculate. How large it has to be is [`min_bytes`]'s to say.
/// The caller retains the CPU detile path for every other layout.
fn supports(layout: &Layout, mip: u32) -> bool {
    let d = &layout.desc;
    let Some(m) = layout.mips.get(mip as usize) else {
        return false;
    };
    d.dimension == Dimension::Tex2d
        && d.depth == 1
        && !layout.thick
        && d.samples == 1
        && d.block == 4
        && matches!(d.element_bytes, 8 | 16)
        && d.swizzle != Swizzle::LINEAR
        && !d.swizzle.xor()
        && layout.addressable()
        && m.tail.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_formats::texture::Desc;

    fn layout(swizzle: Swizzle, dimension: Dimension, size: (u32, u32, u32), element_bytes: u32, mips: u32) -> Layout {
        let (width, height, depth) = size;
        Layout::new(&Desc { dimension, width, height, depth, mips, element_bytes, block: 4, samples: 1, swizzle })
            .expect("valid test layout")
    }

    #[test]
    fn supports_only_addressable_2d_bc_mips() {
        use Dimension::{Tex2d, Tex3d};
        for swizzle in [
            Swizzle::SW_256B_S,
            Swizzle::SW_256B_D,
            Swizzle::SW_4KB_S,
            Swizzle::SW_4KB_D,
            Swizzle::SW_64KB_S,
            Swizzle::SW_64KB_D,
        ] {
            for element_bytes in [8, 16] {
                assert!(supports(&layout(swizzle, Tex2d, (2048, 2048, 1), element_bytes, 1), 0), "{swizzle:?}");
            }
        }
        for (swizzle, dimension, size, mip) in [
            (Swizzle::SW_64KB_S_X, Tex2d, (2048, 2048, 1), 0),
            (Swizzle::LINEAR, Tex2d, (2048, 2048, 1), 0),
            (Swizzle::SW_64KB_S, Tex3d, (2048, 2048, 8), 0),
            // An array.
            (Swizzle::SW_64KB_S, Tex2d, (2048, 2048, 2), 0),
            // No such mip.
            (Swizzle::SW_64KB_S, Tex2d, (2048, 2048, 1), 1),
        ] {
            assert!(!supports(&layout(swizzle, dimension, size, 16, 1), mip), "{swizzle:?} {dimension:?} {size:?}");
        }
        // The mips of the tail share one block; the one before it does not.
        let tailed = layout(Swizzle::SW_64KB_S, Tex2d, (2048, 2048, 1), 16, 12);
        let first = tailed.first_tail_mip;
        assert!(first > 0 && (first as usize) < tailed.mips.len(), "a mip tail");
        assert!(supports(&tailed, first - 1) && !supports(&tailed, first));
        let uncompressed = Layout::new(&Desc { block: 1, element_bytes: 8, ..tailed.desc }).expect("valid test layout");
        assert!(!supports(&uncompressed, 0));
    }

    #[test]
    fn batching_and_a_low_limit_do_not_enable_gpu_detiling() {
        crate::host::alone_in_process::alone(
            module_path!(),
            "batching_and_a_low_limit_do_not_enable_gpu_detiling",
            &[("LARP_GPU_DETILE", ""), ("LARP_GPU_DETILE_BATCH", "1"), ("LARP_GPU_DETILE_MIN_KB", "64")],
            || {
                assert!(batch_enabled());
                assert_eq!(min_bytes(), 64 << 10);
                assert!(!enabled());
            },
        );
    }

    #[test]
    fn detile_limit_above_one_arena_disables_the_pass() {
        crate::host::alone_in_process::alone(
            module_path!(), "detile_limit_above_one_arena_disables_the_pass",
            &[("LARP_GPU_DETILE", "1"), ("LARP_GPU_DETILE_MIN_KB", "16385")],
            || assert!(!enabled()),
        );
    }

    #[test]
    fn detile_limit_of_one_arena_keeps_an_exact_fit() {
        crate::host::alone_in_process::alone(
            module_path!(), "detile_limit_of_one_arena_keeps_an_exact_fit",
            &[("LARP_GPU_DETILE", "1"), ("LARP_GPU_DETILE_MIN_KB", "16384")],
            || {
                let mip = layout(Swizzle::SW_64KB_S, Dimension::Tex2d, (4096, 4096, 1), 16, 1);
                assert!(enabled() && supports(&mip, 0) && large_enough(&mip, 0, min_bytes()));
            },
        );
    }

    #[test]
    fn small_mips_stay_with_the_workers_below_the_limit() {
        let least = min_bytes_of(None);
        assert_eq!(least, 2 << 20);
        let at = |width, height, element_bytes| {
            layout(Swizzle::SW_64KB_S, Dimension::Tex2d, (width, height, 1), element_bytes, 2)
        };
        // 512x256 blocks of 16 bytes, and 512x512 of 8, are 2 MiB.
        for (width, height, element_bytes) in [(2048, 1024, 16), (2048, 2048, 8)] {
            let layout = at(width, height, element_bytes);
            assert!(large_enough(&layout, 0, least), "{width}x{height}");
            assert!(!large_enough(&layout, 1, least), "a quarter of it");
            assert!(supports(&layout, 1), "the size alone keeps it out");
        }
        // Too small in elements shown, although its padded blocks hold 2 MiB.
        let padded = at(2044, 1024, 16);
        let m = &padded.mips[0];
        assert!(u64::from(m.pitch) * u64::from(m.rows) * 16 >= least);
        assert!(!large_enough(&padded, 0, least));

        assert_eq!(min_bytes_of(Some(64)), 64 << 10);
        assert!(large_enough(&at(2048, 1024, 16), 1, min_bytes_of(Some(64))));
        assert_eq!(min_bytes_of(Some(0)), 64 << 10, "never below the least");
        assert_eq!(min_bytes_of(Some(u64::MAX)), u64::MAX);
    }

    /// The shader's address of an element, worked out here from its parameters,
    /// against the format library's.
    #[test]
    fn shader_addresses_match_layout_across_swizzles_and_mips() {
        for swizzle in [
            Swizzle::SW_256B_S,
            Swizzle::SW_256B_D,
            Swizzle::SW_4KB_S,
            Swizzle::SW_4KB_D,
            Swizzle::SW_64KB_S,
            Swizzle::SW_64KB_D,
        ] {
            for (width, height, mip, bpe) in [
                (4096, 3072, 0, 8),
                (4096, 3072, 0, 16),
                (4096, 3072, 1, 16),
                (2052, 2052, 0, 8),
                (2052, 2052, 0, 16),
                // One element short of a 64 KiB block's width.
                (508, 16384, 0, 8),
                (252, 16384, 0, 16),
                // Mip 1 has 1024 visible columns but placement rounds up to 1025.
                (8193, 4097, 1, 8),
                (8193, 4097, 1, 16),
            ] {
                let layout = layout(swizzle, Dimension::Tex2d, (width, height, 1), bpe, 4);
                let m = &layout.mips[mip as usize];
                let p = parameters(&layout, mip, 0).expect("shader parameters");
                let base = layout.offset(mip, 0, 0, 0).expect("base");
                // Every column and every row, each against some of the other.
                let elements = (0..m.height)
                    .flat_map(|y| (0..m.width).map(move |x| (x, y)))
                    .filter(|(x, y)| x % 61 == 0 || y % 61 == 0);
                for (x, y) in elements {
                    let mut offset = ((y >> p[5]) * p[6] + (x >> p[4])) * p[7];
                    for bit in 0..8 {
                        if x & (1 << bit) != 0 {
                            offset |= p[8 + bit];
                        }
                        if y & (1 << bit) != 0 {
                            offset |= p[16 + bit];
                        }
                    }
                    assert_eq!(
                        u64::from(offset),
                        layout.offset(mip, x, y, 0).unwrap() - base,
                        "{swizzle:?} {width}x{height} {bpe}B mip {mip} ({x},{y})"
                    );
                }
            }
        }
    }

    #[test]
    fn a_warmed_arena_serves_the_first_mip_without_making_one() {
        let pool = Mutex::new(ScratchPool::<u32>::new());
        warm_arena_in(&pool, 0, |_| panic!("no arena while the card is over budget"));
        assert!(pool.lock().unwrap().arenas.is_empty());

        warm_arena_in(&pool, SCRATCH_ARENAS_MAX, |bytes| {
            assert_eq!(bytes, SCRATCH_BYTES);
            Some(7)
        });
        let (at, hold) = output_buffer_in(&pool, 4096, 3, SCRATCH_ARENAS_MAX, |_| panic!("an arena is there")).unwrap();
        assert_eq!((at, hold.buffer), (0, 7));
        // Warmed again beside a mip that already uses it: nothing more is made.
        warm_arena_in(&pool, SCRATCH_ARENAS_MAX, |_| panic!("an arena is there"));
        assert_eq!(pool.lock().unwrap().arenas.len(), 1);
    }

    /// A host made for a test does not prewarm, so its place is read from the source.
    #[test]
    fn the_host_prepares_the_pass_when_it_is_made() {
        let source = include_str!("host.rs");
        let made = source.split("\npub(crate) fn host() -> Option<&'static Host> {").nth(1).expect("host()");
        let made = made.split("\n}").next().unwrap();
        assert!(made.contains("crate::detile_gpu::prewarm();"), "the first streamed mip would compile the pass");
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Op {
        Gpu(usize, u64, u64),
        Upload,
    }

    #[derive(Debug, PartialEq)]
    enum Event {
        Barrier(Vec<usize>, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES),
        BindPass,
        Dispatch(Op),
        Copy(Op),
    }

    fn trace(ops: &[Op], batch: bool) -> Vec<Event> {
        let mut events = Vec::new();
        let region = |op: &Op| match *op {
            Op::Gpu(arena, start, end) => (arena, start, end),
            Op::Upload => panic!("only GPU uploads use scratch"),
        };
        schedule_wave(
            ops,
            batch,
            |op| matches!(op, Op::Gpu(..)).then_some(op),
            region,
            |cmd| {
                events.push(match cmd {
                    Command::Transition(arenas, before, after) => {
                        Event::Barrier(arenas.iter().map(|d| region(d).0).collect(), before, after)
                    }
                    Command::BindPass => Event::BindPass,
                    Command::Dispatch(d) => Event::Dispatch(*d),
                    Command::Copy(op) => Event::Copy(*op),
                });
            },
        );
        events
    }

    #[test]
    fn detile_wave_batches_disjoint_ranges_and_serializes_overlaps() {
        let disjoint = [Op::Gpu(1, 0, 512), Op::Upload, Op::Gpu(1, 512, 1024)];
        let batched = trace(&disjoint, true);
        assert_eq!(
            batched,
            vec![
                Event::Barrier(vec![1], D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                Event::BindPass,
                Event::Dispatch(Op::Gpu(1, 0, 512)),
                Event::Dispatch(Op::Gpu(1, 512, 1024)),
                Event::Barrier(vec![1], D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
                Event::Copy(Op::Gpu(1, 0, 512)),
                Event::Copy(Op::Upload),
                Event::Copy(Op::Gpu(1, 512, 1024)),
                Event::Barrier(vec![1], D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON),
            ]
        );

        let overlap = [Op::Gpu(1, 0, 512), Op::Gpu(1, 256, 768)];
        assert_eq!(trace(&overlap, true), trace(&overlap, false));
    }

    #[test]
    fn scratch_pool_reuses_same_frame_and_trims_idle_arenas() {
        let pool = Mutex::new(ScratchPool::<u32>::new());
        let mut next = 1u32;
        let (off_a, hold_a) = output_buffer_in(&pool, 4096, 1, 2, |_| {
            let id = next;
            next += 1;
            Some(id)
        })
        .unwrap();
        let (off_b, hold_b) = output_buffer_in(&pool, 4096, 1, 2, |_| {
            let id = next;
            next += 1;
            Some(id)
        })
        .unwrap();
        assert_eq!((hold_a.buffer, off_a, hold_b.buffer, off_b), (1, 0, 1, 4096));

        // Allocate a second arena on a new frame while arena 1 is still held.
        let (off_c, hold_c) = output_buffer_in(&pool, 4096, 2, 2, |_| {
            let id = next;
            next += 1;
            Some(id)
        })
        .unwrap();
        assert_eq!((hold_c.buffer, off_c), (2, 0));
        drop(hold_a);
        drop(hold_b);
        drop(hold_c);

        // First trim stamps idle_since; second after SCRATCH_IDLE_MS drops excess beyond keep=1.
        assert!(trim_idle_in(&pool, 1_000, 2, 1, SCRATCH_IDLE_MS).is_empty());
        assert!(trim_idle_in(&pool, 1_000 + SCRATCH_IDLE_MS - 1, 2, 1, SCRATCH_IDLE_MS).is_empty());
        assert_eq!(trim_idle_in(&pool, 1_000 + SCRATCH_IDLE_MS, 2, 1, SCRATCH_IDLE_MS).len(), 1);
        // Over-budget keep=0 releases the last warm reserve immediately.
        assert_eq!(trim_idle_in(&pool, 1_000 + SCRATCH_IDLE_MS, 0, 0, SCRATCH_IDLE_MS).len(), 1);

        // Over-budget admission denies new arena allocations (returns 0 limit).
        let over = crate::cardmem::Figures { used: 10 << 30, budget: 8 << 30, system: 0 };
        assert_eq!(arena_limit_for(false, Some(over)), 0);
    }

    #[test]
    fn gpu_detile_matches_layout_detile_on_device() {
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4,
        };
        use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        let device: ID3D12Device = {
            let mut hw: Option<ID3D12Device> = None;
            // SAFETY: None selects default adapter; &mut hw is a valid out pointer.
            if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut hw) }.is_ok()
                && let Some(d) = hw
            {
                d
            } else {
                let mut warp: Option<ID3D12Device> = None;
                // SAFETY: valid DXGI flags and stack out-pointers.
                let ok = unsafe {
                    (|| -> windows::core::Result<ID3D12Device> {
                        let factory: IDXGIFactory4 =
                            CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
                        let adapter: IDXGIAdapter1 = factory.EnumWarpAdapter()?;
                        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut warp)?;
                        warp.ok_or_else(windows::core::Error::empty)
                    })()
                };
                match ok {
                    Ok(d) => d,
                    Err(e) => {
                        eprintln!("skipping gpu_detile_matches_layout_detile_on_device: no D3D12/WARP device ({e})");
                        return;
                    }
                }
            }
        };

        let pass = make_pass_for(&device).expect("compile detile compute pass");

        let make_buf = |heap_type: D3D12_HEAP_TYPE,
                        size: u64,
                        state: D3D12_RESOURCE_STATES,
                        flags: D3D12_RESOURCE_FLAGS|
         -> ID3D12Resource {
            let hp = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
            let bd = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            };
            let mut out: Option<ID3D12Resource> = None;
            // SAFETY: valid buffer desc and out-pointer on live device.
            unsafe {
                device
                    .CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &bd, state, None, &mut out)
                    .expect("test buffer");
            }
            out.expect("buffer resource")
        };

        // Cover 8B and 16B elements, 4KB/64KB S and D swizzles, odd non-block-aligned
        // dimensions (516x260 = 129x65 blocks), and mip > 0 (mip 1 of 1024x1024).
        let cases: &[(&str, Desc, u32)] = &[
            (
                "bc1_64kb_s_mip0",
                Desc {
                    dimension: Dimension::Tex2d,
                    width: 512,
                    height: 512,
                    depth: 1,
                    mips: 1,
                    element_bytes: 8,
                    block: 4,
                    samples: 1,
                    swizzle: Swizzle::SW_64KB_S,
                },
                0,
            ),
            (
                "bc1_4kb_d_odd_mip0",
                Desc {
                    dimension: Dimension::Tex2d,
                    width: 515,
                    height: 259,
                    depth: 1,
                    mips: 1,
                    element_bytes: 8,
                    block: 4,
                    samples: 1,
                    swizzle: Swizzle::SW_4KB_D,
                },
                0,
            ),
            (
                "bc7_64kb_d_mip1",
                Desc {
                    dimension: Dimension::Tex2d,
                    width: 1024,
                    height: 1024,
                    depth: 1,
                    mips: 3,
                    element_bytes: 16,
                    block: 4,
                    samples: 1,
                    swizzle: Swizzle::SW_64KB_D,
                },
                1,
            ),
            (
                "bc7_4kb_s_mip0",
                Desc {
                    dimension: Dimension::Tex2d,
                    width: 256,
                    height: 256,
                    depth: 1,
                    mips: 1,
                    element_bytes: 16,
                    block: 4,
                    samples: 1,
                    swizzle: Swizzle::SW_4KB_S,
                },
                0,
            ),
        ];

        struct TestJob {
            name: &'static str,
            prepared: Prepared,
            expected: Vec<u8>,
            row_pitch: usize,
            row_bytes: usize,
            rows: usize,
            readback_offset: u64,
            out_bytes: u64,
        }

        let upload_size = 4 * 1024 * 1024u64;
        let scratch_size = 4 * 1024 * 1024u64;
        let upload_buf = make_buf(
            D3D12_HEAP_TYPE_UPLOAD,
            upload_size,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            D3D12_RESOURCE_FLAG_NONE,
        );
        let scratch_buf = make_buf(
            D3D12_HEAP_TYPE_DEFAULT,
            scratch_size,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        );
        let readback_buf = make_buf(
            D3D12_HEAP_TYPE_READBACK,
            scratch_size,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_FLAG_NONE,
        );
        let scratch_arc = Arc::new(Scratch {
            buffer: scratch_buf,
            used: AtomicU64::new(0),
            frame: AtomicU64::new(0),
            idle_since: AtomicU64::new(0),
        });

        // Exercise both batched (batch=true) and serialized (batch=false) execution
        // with distinct non-repeating source patterns per pass so stale readback
        // bytes from the first pass can never satisfy the second pass.
        for (pass_idx, batch) in [(0u32, true), (1u32, false)] {
            let mut jobs = Vec::new();
            let mut raw_cursor = 512u64;
            let mut out_cursor = 1024u64;
            let mut upload_data = vec![0u8; upload_size as usize];

            for (idx, &(name, desc, mip)) in cases.iter().enumerate() {
                let layout = Layout::new(&desc).expect("valid layout");
                assert!(supports(&layout, mip), "{name} should be supported by GPU detile");
                let m = &layout.mips[mip as usize];
                let mip_size = (u64::from(m.pitch) * u64::from(m.rows) * u64::from(desc.element_bytes)) as usize;
                let mut full_tiled = vec![0u8; layout.size as usize];
                let mip_start = m.offset as usize;
                let salt = (pass_idx.wrapping_mul(0x9e37_79b1)) ^ ((idx as u32).wrapping_mul(0x85eb_ca6b));
                for (w_idx, chunk) in full_tiled[mip_start..mip_start + mip_size].chunks_exact_mut(4).enumerate() {
                    let mut x = (w_idx as u32).wrapping_add(1) ^ salt;
                    x ^= x >> 16;
                    x = x.wrapping_mul(0x7feb_352d);
                    x ^= x >> 15;
                    x = x.wrapping_mul(0x846c_a68b);
                    x ^= x >> 16;
                    chunk.copy_from_slice(&x.to_le_bytes());
                }
                let row_bytes = (m.width * desc.element_bytes) as usize;
                let row_pitch = row_bytes.next_multiple_of(256);
                let out_bytes = (row_pitch * m.height as usize) as u64;
                let mut expected = vec![0u8; out_bytes as usize];
                layout
                    .detile(&full_tiled, mip, 0, &mut expected, row_pitch, out_bytes as usize)
                    .expect("CPU reference detile");

                let raw_at = raw_cursor;
                upload_data[raw_at as usize..raw_at as usize + mip_size]
                    .copy_from_slice(&full_tiled[mip_start..mip_start + mip_size]);
                raw_cursor = (raw_at + mip_size as u64).next_multiple_of(512);

                let out_at = out_cursor;
                out_cursor = (out_at + out_bytes).next_multiple_of(512);
                let params = parameters(&layout, mip, row_pitch as u32).expect("detile params");
                let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: out_at,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: Default::default(),
                        Width: m.width * 4,
                        Height: m.height * 4,
                        Depth: 1,
                        RowPitch: row_pitch as u32,
                    },
                };
                jobs.push(TestJob {
                    name,
                    prepared: Prepared {
                        raw: upload_buf.clone(),
                        raw_at,
                        raw_arena: None,
                        _raw_pin: None,
                        scratch: scratch_arc.clone(),
                        output_end: out_at + out_bytes,
                        footprint,
                        params,
                    },
                    expected,
                    row_pitch,
                    row_bytes,
                    rows: m.height as usize,
                    readback_offset: out_at,
                    out_bytes,
                });
            }

            // SAFETY: upload_buf is CPU-mappable and sized to upload_size.
            unsafe {
                let mut ptr = std::ptr::null_mut();
                upload_buf.Map(0, None, Some(&mut ptr)).expect("map upload");
                std::ptr::copy_nonoverlapping(upload_data.as_ptr(), ptr.cast::<u8>(), upload_data.len());
                upload_buf.Unmap(0, None);
            }

            // SAFETY: live device, queue, allocator, list, fence, and buffers.
            unsafe {
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .expect("queue");
                let alloc: ID3D12CommandAllocator = device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                    .expect("allocator");
                let list: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                    .expect("list");
                let fence: ID3D12Fence = device
                    .CreateFence(0, D3D12_FENCE_FLAG_NONE)
                    .expect("fence");

                record_wave_with(
                    Some(&pass),
                    &list,
                    &jobs,
                    batch,
                    |j| Some(&j.prepared),
                    |j| {
                        list.CopyBufferRegion(
                            &readback_buf,
                            j.readback_offset,
                            j.prepared.output(),
                            j.prepared.footprint().Offset,
                            j.out_bytes,
                        );
                    },
                );
                list.Close().expect("close");
                let cmd: ID3D12CommandList = list.cast().expect("cast list");
                queue.ExecuteCommandLists(&[Some(cmd)]);
                queue.Signal(&fence, 1).expect("signal");
                let event = CreateEventW(None, false, false, None).expect("event");
                fence.SetEventOnCompletion(1, event).expect("event completion");
                assert_eq!(WaitForSingleObject(event, 15_000), WAIT_OBJECT_0);
                let _ = CloseHandle(event);

                let mut ptr = std::ptr::null_mut();
                readback_buf.Map(0, None, Some(&mut ptr)).expect("map readback");
                let full = std::slice::from_raw_parts(ptr.cast::<u8>(), scratch_size as usize);
                for job in &jobs {
                    let base = job.readback_offset as usize;
                    for row in 0..job.rows {
                        let off = row * job.row_pitch;
                        let actual = &full[base + off..base + off + job.row_bytes];
                        let expect = &job.expected[off..off + job.row_bytes];
                        assert_eq!(
                            actual, expect,
                            "GPU detile mismatch for {} (batch={batch}) at row {row}",
                            job.name
                        );
                    }
                }
                readback_buf.Unmap(0, None);
            }
        }
    }
}
