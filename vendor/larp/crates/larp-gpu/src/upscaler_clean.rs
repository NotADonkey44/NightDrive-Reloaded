//! The colour and the motion vectors an upscaler is given, without texels
//! that are no number (`LARP_UPSCALER_CLEAN`, off unless it is an on word;
//! Safe Mode has it off).
//!
//! One NaN or infinite texel of the title's picture does not stay one pixel
//! of one frame in a temporal upscaler: FSR's shaders limit the colour to
//! 0..65504, which makes a NaN black and an infinity the brightest value,
//! take it for the whole footprint of output pixels round it, and keep it in
//! the history they blend the next frames with; DLSS spreads it over a block.
//! So both read copies of ours, made in the title's list right before the
//! dispatch by one compute pass over the render area: a colour texel that is
//! no number becomes the mean of the sound ones round it (black with none), a
//! motion vector 0 (the texel stood still). All others keep their bits.
//!
//! A copy has its original's size and format, and the pass writes all of it,
//! the part outside the render area too: whatever the upscaler reads of it,
//! and at whatever scale the vectors are, is the title's. A texture the pass
//! cannot copy whole ([`fits`]) is read as it is, and so is one the title has
//! read as anything but floats. So are both on a removed device, and while the
//! card has no room under its target: the copies go then and are asked for
//! again after [`IDLE_FRAMES`]. They also go when no upscaler has asked for
//! them that long.
//!
//! The card's room is looked at and the copies are made in [`before`], which a
//! dispatch calls before it takes the title's list. [`record`], on that list,
//! only uses what is there and notes what is missing: the dispatch reads that
//! as it is, and the next one finds it.
//!
//! Each of the two host queues the title's lists run on has copies of its
//! own ([`Side`]): the lists of one run one after another, in the order they
//! were submitted, and each takes the copies from [`REST`] and back, so none
//! is written while another list reads it.
//!
//! The pass counts what it mends, and the log says so now and then: whether
//! the title's pictures have such texels at all is what the count is for. A
//! list copies the count to words of its own, which are read when the list has
//! run and was let go ([`Pass::table`]).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::{HostList, transition};
use crate::ring::RingState;

const GROUP: u32 = 8;
/// t0 colour, t1 vectors, u0 and u1 their copies.
const VIEWS: u32 = 4;
/// The words of the shader's `Areas`.
const WORDS: u32 = 8;
/// Tables of views, each in use until its list is reset.
const TABLES: usize = 16;
/// The host queues ([`crate::queues::for_kind`]).
const SIDES: usize = crate::queues::COMPUTE + 1;
/// How the copies rest: what FSR and NGX read their inputs in.
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const IDLE_FRAMES: u64 = 300;
/// How often the count is said, if it grew.
const SAY_EVERY: u64 = 1800;

// By bits: a compiler may take `isfinite` for always true, and Wine's lacks
// `isnan`.
const SHADER: &str = r#"
cbuffer Areas : register(b0)
{
    uint2 colour_area; uint2 vector_area;
    uint2 colour_size; uint2 vector_size;
};
Texture2D<float4> colour : register(t0);
Texture2D<float4> vectors : register(t1);
RWTexture2D<float4> colour_out : register(u0);
RWTexture2D<float4> vectors_out : register(u1);
RWStructuredBuffer<uint> broken : register(u2);

bool4 sound(float4 v) { return (asuint(v) & 0x7f800000u) != 0x7f800000u; }

// Summed at a sixteenth, which nine of the largest numbers do not leave; the
// limit is for what the divisions round up.
float4 mended(int2 at, float4 v)
{
    precise float3 sum = 0.0;
    float count = 0.0;
    [unroll] for (int y = -1; y <= 1; ++y)
    {
        [unroll] for (int x = -1; x <= 1; ++x)
        {
            float3 beside = colour.Load(int3(clamp(at + int2(x, y), 0, int2(colour_area) - 1), 0)).rgb;
            if (all(sound(float4(beside, 0.0)))) { sum += beside * 0.0625; count += 1.0; }
        }
    }
    float most = asfloat(0x7f7fffffu);
    float3 mean = count > 0.0 ? clamp(sum / count * 16.0, -most, most) : 0.0;
    return float4(mean, sound(v).a ? v.a : 1.0);
}

[numthreads(8, 8, 1)]
void main(uint2 at : SV_DispatchThreadID)
{
    uint was;
    if (all(at < colour_size))
    {
        float4 v = colour.Load(int3(at, 0));
        [branch] if (!all(sound(v)))
        {
            [branch] if (all(at < colour_area)) { v = mended(int2(at), v); InterlockedAdd(broken[0], 1u, was); }
            else { v = float4(0.0, 0.0, 0.0, 1.0); }
        }
        colour_out[at] = v;
    }
    if (all(at < vector_size))
    {
        float4 v = vectors.Load(int3(at, 0));
        [branch] if (!all(sound(v)))
        {
            v = 0.0;
            [branch] if (all(at < vector_area)) { InterlockedAdd(broken[1], 1u, was); }
        }
        vectors_out[at] = v;
    }
}
"#;

/// The view a texture of `format` is read and written through, if a texel of
/// it can be no number.
fn view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_TYPELESS => Some(DXGI_FORMAT_R16G16B16A16_FLOAT),
        DXGI_FORMAT_R32G32B32A32_FLOAT | DXGI_FORMAT_R32G32B32A32_TYPELESS => Some(DXGI_FORMAT_R32G32B32A32_FLOAT),
        DXGI_FORMAT_R16G16_FLOAT | DXGI_FORMAT_R16G16_TYPELESS => Some(DXGI_FORMAT_R16G16_FLOAT),
        DXGI_FORMAT_R32G32_FLOAT | DXGI_FORMAT_R32G32_TYPELESS => Some(DXGI_FORMAT_R32G32_FLOAT),
        DXGI_FORMAT_R11G11B10_FLOAT => Some(DXGI_FORMAT_R11G11B10_FLOAT),
        _ => None,
    }
}

const SWITCH: &str = "LARP_UPSCALER_CLEAN";

fn on_for(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in(SWITCH, value).unwrap_or(false)
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on_for(std::env::var_os(SWITCH).as_deref()))
}

/// What one host queue's lists use.
#[derive(Default)]
struct Side {
    /// Of the colour and of the vectors.
    copies: [Option<ID3D12Resource>; 2],
    // One matching input can stay in use while the other never fits again.
    used: [u64; 2],
    /// What the last dispatch went without, for [`before`] to make.
    wanted: [Option<D3D12_RESOURCE_DESC>; 2],
    /// The texels mended since the start, of the colour and of the vectors:
    /// two words the card counts in.
    on_card: Option<ID3D12Resource>,
    mended: Count,
}

/// The card's two running counts as far as they were read.
#[derive(Default)]
struct Count {
    last: [u32; 2],
    all: [u64; 2],
}

impl Count {
    /// Takes in the counts as a list left them. Lists are let go in any order,
    /// and one that never ran left what an earlier one did: an older count
    /// adds nothing. (The card's words wrap round.)
    fn take_in(&mut self, seen: [u32; 2]) {
        for ((last, all), seen) in self.last.iter_mut().zip(&mut self.all).zip(seen) {
            let more = seen.wrapping_sub(*last);
            if more < 1 << 31 {
                *last = seen;
                *all += u64::from(more);
            }
        }
    }
}

/// The tables of views, and by which host queue's list each was used last.
struct Tables {
    ring: RingState<TABLES>,
    by: [Option<usize>; TABLES],
}

impl Tables {
    fn new() -> Self {
        Self { ring: RingState::new(), by: [None; TABLES] }
    }

    /// A table no list holds, for one of `side`, its token, and whose list
    /// held it before.
    fn acquire(&mut self, side: usize) -> Option<(usize, Arc<()>, Option<usize>)> {
        let (table, token) = self.ring.acquire()?;
        Some((table, token, self.by[table].replace(side)))
    }
}

struct Readback {
    buffer: ID3D12Resource,
    seen: *const [u32; 2],
}

struct Pass {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    tables: Mutex<Tables>,
    sides: Mutex<[Side; SIDES]>,
    // Two queues cannot write one resource at once, even at different offsets.
    back: [Readback; SIDES],
    /// The frame from which a copy that could not be made is tried again.
    again_from: AtomicU64,
}

// SAFETY: D3D12 objects are free-threaded; the counts' memory stays mapped, and
// a word of it is read only while its table is taken ([`Pass::table`]).
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

static PASS: OnceLock<Option<Pass>> = OnceLock::new();

/// One of the two inputs as the title gives it, readable by compute shaders,
/// and the part of it the upscaler reads.
#[derive(Clone, Copy)]
pub(crate) struct Input<'a> {
    pub texture: &'a ID3D12Resource,
    pub area: [u32; 2],
    /// What its texels are read as (`FfxApiSurfaceFormat`).
    reads: u32,
}

impl<'a> Input<'a> {
    /// `named`: the format in the title's description of it, for a typeless
    /// texture ([`crate::ffx::resolve_typeless_format`]).
    pub(crate) fn new(texture: &'a ID3D12Resource, area: [u32; 2], named: u32, slot: crate::ffx::Slot) -> Self {
        // SAFETY: a live resource.
        let format = unsafe { texture.GetDesc() }.Format;
        Self { texture, area, reads: crate::ffx::resolve_typeless_format(format, named, slot) }
    }

    fn desc(&self) -> D3D12_RESOURCE_DESC {
        // SAFETY: a live resource.
        unsafe { self.texture.GetDesc() }
    }
}

/// The pass, where it may run: not on a removed device, on which nothing is
/// made or recorded.
fn ready() -> Option<(&'static crate::host::Host, &'static Pass)> {
    if crate::fsrfg::device_removed() {
        return None;
    }
    let host = crate::host::host()?;
    let made = PASS.get_or_init(|| {
        Pass::new(host).map_err(|e| tracing::warn!("upscaler: its inputs are not cleaned: {e}")).ok()
    });
    Some((host, made.as_ref()?))
}

/// Lets the copies go where the card has no room, or makes what the last
/// dispatch on this queue went without. Returns the queue to record on. To be
/// called before the title's list is taken: it asks for the card's figures,
/// which are not to be asked for under a lock of the title's
/// ([`crate::cardmem::headroom`]).
pub(crate) fn before(title_list: crate::object::This) -> Option<usize> {
    if !on() {
        return None;
    }
    let side = crate::queues::for_kind(crate::list::kind_of(title_list)?);
    let (host, pass) = ready()?;
    pass.make_wanted(&host.device, side, crate::cardmem::headroom() == Some(0));
    Some(side)
}

/// The clean copies of a dispatch's colour and motion vectors, recorded into
/// `list` on the queue `side` returned by [`before`], and kept
/// by it, readable by compute shaders; None for one that is to be read as it
/// is. Nothing is made here ([`before`]).
pub(crate) fn record(
    list: &HostList,
    side: usize,
    state: &mut crate::draw::State,
    colour: Input,
    vectors: Input,
) -> [Option<ID3D12Resource>; 2] {
    const AS_IT_IS: [Option<ID3D12Resource>; 2] = [None, None];
    if crate::fsrfg::device_removed() {
        return AS_IT_IS;
    }
    let (Some(host), Some(Some(pass))) = (crate::host::host(), PASS.get()) else { return AS_IT_IS };
    let inputs = [colour, vectors];
    let Some((copies, counted)) = pass.copies_of(side, inputs) else { return AS_IT_IS };
    let Some((table, token)) = pass.table(side) else { return AS_IT_IS };
    crate::cardzones::own(list, "layer: upscaler's inputs cleaned");
    pass.dispatch(&host.device, &list.list, [table, side], inputs, &copies, &counted);
    for copy in copies.iter().flatten().chain([&counted]) {
        list.keep(copy);
    }
    list.hold(Box::new(token));
    state.after_foreign(list);
    pass.say(crate::frame::current());
    copies
}

/// Each unused copy ages out independently. A list still to run keeps it.
pub(crate) fn reclaim_idle() {
    let Some(pass) = PASS.get().and_then(Option::as_ref) else { return };
    let now = crate::frame::current();
    let Ok(mut sides) = pass.sides.try_lock() else { return };
    let old = take_copies(&mut *sides, Some(now));
    drop(sides);
    retire(old);
}

/// Under pressure (`None`) take even the copies in use.
fn take_copies(sides: &mut [Side], now: Option<u64>) -> Vec<ID3D12Resource> {
    let mut old = Vec::new();
    for side in sides {
        for (copy, used) in side.copies.iter_mut().zip(side.used) {
            if now.is_none_or(|now| now.saturating_sub(used) > IDLE_FRAMES) {
                old.extend(copy.take());
            }
        }
    }
    old
}

fn retire(old: Vec<ID3D12Resource>) {
    if !old.is_empty() {
        crate::host::retire_references(old);
    }
}

/// The format of the copy of a texture `original` of which the upscaler reads
/// `area` as `reads` (`FfxApiSurfaceFormat`): one flat picture that shaders may
/// read, of a format that can hold no number and is read as that, with the area
/// inside it. None: it is read as it is.
fn fits(original: &D3D12_RESOURCE_DESC, area: [u32; 2], reads: u32) -> Option<DXGI_FORMAT> {
    let flat = original.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && (original.DepthOrArraySize, original.MipLevels, original.SampleDesc.Count) == (1, 1, 1)
        && !original.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE);
    let inside = area[0] != 0 && area[1] != 0 && u64::from(area[0]) <= original.Width && area[1] <= original.Height;
    view(original.Format).filter(|&v| flat && inside && crate::ffx::surface_format(v) == reads)
}

/// The copy of a texture `original`, in `format` ([`fits`]).
fn copy_desc(original: &D3D12_RESOURCE_DESC, format: DXGI_FORMAT) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: original.Width,
        Height: original.Height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    }
}

/// Whether the texture `there` is one made for `wanted` ([`copy_desc`]); the
/// device fills in its alignment.
fn stands_for(there: &D3D12_RESOURCE_DESC, wanted: &D3D12_RESOURCE_DESC) -> bool {
    D3D12_RESOURCE_DESC { Alignment: 0, ..*there } == *wanted
}

impl Pass {
    fn new(host: &crate::host::Host) -> Result<Self, String> {
        let device = &host.device;
        let range = |kind, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: 2,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        // The areas, the views, the counts.
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 2)];
        let params = [
            crate::host::root_param_constants(0, WORDS),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: ranges.len() as u32,
                        pDescriptorRanges: ranges.as_ptr(),
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 2),
        ];
        let root = crate::host::root_signature_from_params(device, &params).map_err(|e| format!("its root signature ({e})"))?;
        let code = crate::host::compile(SHADER, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .map_err(|e| format!("its shader did not compile ({e})"))?;
        let readback = || -> Result<Readback, String> {
            let words = COUNTS * TABLES as u64;
            let buffer = host.read_back_buffer(crate::hostmem::Pool::Stabilise, words).ok_or("no memory to read its count from")?;
            let mut seen = std::ptr::null_mut();
            // SAFETY: a fresh buffer of that many bytes, kept mapped until
            // destruction. Clear any words left by a previous heap user.
            unsafe {
                buffer.Map(0, None, Some(&mut seen)).map_err(|e| format!("its count ({e})"))?;
                seen.cast::<u8>().write_bytes(0, words as usize);
            }
            Ok(Readback { buffer, seen: seen.cast_const().cast() })
        };
        let back = [readback()?, readback()?];
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: plain creations and queries; the descriptions point at the
        // live code and root signature through the calls.
        unsafe {
            let pipeline = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
                .map_err(|e| format!("its pipeline ({e})"))?;
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: VIEWS * TABLES as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("its heap ({e})"))?;
            Ok(Pass {
                root,
                pipeline,
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                tables: Mutex::new(Tables::new()),
                sides: Default::default(),
                back,
                again_from: AtomicU64::new(0),
            })
        }
    }

    fn sides(&self) -> MutexGuard<'_, [Side; SIDES]> {
        self.sides.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The copies there are for `inputs` of the lists of host queue `side`, and
    /// that queue's count. What is missing is noted for [`Pass::make_wanted`].
    /// None with nothing to clean, or no copy.
    fn copies_of(&self, side: usize, inputs: [Input; 2]) -> Option<([Option<ID3D12Resource>; 2], ID3D12Resource)> {
        let fitting = inputs.map(|i| {
            let original = i.desc();
            fits(&original, i.area, i.reads).map(|format| copy_desc(&original, format))
        });
        let mut sides = self.sides();
        let side = sides.get_mut(side)?;
        let there: [Option<ID3D12Resource>; 2] = std::array::from_fn(|i| {
            // SAFETY: a live resource.
            side.copies[i].clone().filter(|c| fitting[i].is_some_and(|f| stands_for(&unsafe { c.GetDesc() }, &f)))
        });
        let now = crate::frame::current();
        for (used, copy) in side.used.iter_mut().zip(&there) {
            if copy.is_some() {
                *used = now;
            }
        }
        side.wanted = std::array::from_fn(|i| fitting[i].filter(|_| there[i].is_none()));
        if there.iter().all(Option::is_none) {
            return None;
        }
        Some((there, side.on_card.clone()?))
    }

    /// Makes what the last dispatch of host queue `side` went without, or, on a
    /// card that is `full`, lets the copies of both queues go: what is optional
    /// goes first. Nothing is made for a while after either did not work out.
    fn make_wanted(&self, device: &ID3D12Device, side: usize, full: bool) {
        let now = crate::frame::current();
        if full {
            let old = take_copies(&mut *self.sides(), None);
            retire(old);
            self.again_from.store(now + IDLE_FRAMES, Relaxed);
            return;
        }
        if now < self.again_from.load(Relaxed) {
            return;
        }
        let (wanted, counts) = {
            let mut sides = self.sides();
            let Some(side) = sides.get_mut(side) else { return };
            (std::mem::take(&mut side.wanted), side.on_card.is_some())
        };
        if wanted.iter().all(Option::is_none) {
            return;
        }
        // Made with no lock held: another thread's dispatch goes without meanwhile.
        let on_card = if counts { None } else { counter(device) };
        // (Without its count the pass does not run, so no copy is made for it.)
        let counted = counts || on_card.is_some();
        let new = wanted.map(|w| w.filter(|_| counted).and_then(|w| made(device, &w)));
        let lacking = new.iter().zip(&wanted).any(|(n, w)| n.is_none() && w.is_some());
        if lacking {
            self.again_from.store(now + IDLE_FRAMES, Relaxed);
        }
        let mut old = Vec::new();
        {
            let mut sides = self.sides();
            let side = &mut sides[side];
            for ((copy, used), new) in side.copies.iter_mut().zip(&mut side.used).zip(new) {
                if new.is_some() {
                    *used = now;
                    old.extend(std::mem::replace(copy, new));
                }
            }
            if side.on_card.is_none() {
                side.on_card = on_card;
            }
        }
        retire(old);
    }

    /// A table of views for a list of host queue `side`, and its token, which
    /// the list holds until it has run and is let go
    /// ([`HostList::hold`]). The card is then done with the table and with
    /// its words of `back`, so what the list before counted is read here.
    fn table(&self, side: usize) -> Option<(usize, Arc<()>)> {
        let mut tables = self.tables.lock().unwrap_or_else(|e| e.into_inner());
        let (table, token, before) = tables.acquire(side)?;
        if let Some(before) = before {
            // SAFETY: two words inside the mapped buffer, which only a list that
            // holds this table writes: none does.
            let seen = unsafe { self.back[before].seen.add(table).read_volatile() };
            self.sides()[before].mended.take_in(seen);
        }
        Some((table, token))
    }

    /// Says how many texels were mended so far: at the first time asked after
    /// a while, whatever it is, then where it grew.
    fn say(&self, now: u64) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        static SAID: AtomicU64 = AtomicU64::new(u64::MAX);
        let next = NEXT.load(Relaxed);
        if now < next || NEXT.compare_exchange(next, now + SAY_EVERY, Relaxed, Relaxed).is_err() || next == 0 {
            return;
        }
        let [colour, vectors] = self.mended_so_far();
        if SAID.swap(colour + vectors, Relaxed) != colour + vectors {
            tracing::info!(
                "upscaler: {colour} pixels of the picture and {vectors} motion vectors were no number so far and were mended (LARP_UPSCALER_CLEAN)"
            );
        }
    }

    /// The counts of both queues, as far as they were read.
    fn mended_so_far(&self) -> [u64; 2] {
        self.sides().iter().fold([0; 2], |sum, side| [0, 1].map(|i| sum[i] + side.mended.all[i]))
    }

    /// Records the pass for a list of host queue `side` with a table of its
    /// own: `inputs` to `copies`, which rest in [`REST`], and what was mended so
    /// far from `counted` to the table's words.
    fn dispatch(
        &self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList,
        [table, side]: [usize; 2],
        inputs: [Input; 2],
        copies: &[Option<ID3D12Resource>; 2],
        counted: &ID3D12Resource,
    ) {
        let first = table as u32 * VIEWS;
        let cpu = |at: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + (first as usize + at) * self.step as usize };
        // As the shader has them: what is read of the two, then their sizes.
        let mut areas = [[0u32; 2]; 4];
        for (i, (input, copy)) in inputs.iter().zip(copies).enumerate() {
            // SAFETY: a live resource.
            let format = copy.as_ref().map_or(DXGI_FORMAT_R16G16B16A16_FLOAT, |c| unsafe { c.GetDesc() }.Format);
            let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
                },
            };
            let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
            };
            let source = copy.as_ref().map(|_| input.texture);
            // SAFETY: slots of our heap no list in flight uses, and live
            // resources or none (a null view of the format).
            unsafe {
                device.CreateShaderResourceView(source, Some(&read), cpu(i));
                device.CreateUnorderedAccessView(copy.as_ref(), None::<&ID3D12Resource>, Some(&write), cpu(2 + i));
            }
            if copy.is_some() {
                let desc = input.desc();
                areas[i] = input.area;
                areas[2 + i] = [desc.Width as u32, desc.Height];
            }
        }
        let moved = |from, to| copies.iter().flatten().map(|c| transition(c, from, to)).collect::<Vec<_>>();
        let groups = [0, 1].map(|axis| areas[2][axis].max(areas[3][axis]).div_ceil(GROUP));
        let written = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        // SAFETY: an open list; our heap, root signature and pipeline live as
        // long as the process; the caller has the list keep the copies.
        unsafe {
            list.ResourceBarrier(&moved(REST, written));
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(&self.pipeline);
            list.SetComputeRoot32BitConstants(0, WORDS, areas.as_ptr().cast(), 0);
            let ptr = self.gpu + u64::from(first * self.step);
            list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr });
            // (In the common state when a submission begins, promoted by this use.)
            list.SetComputeRootUnorderedAccessView(2, counted.GetGPUVirtualAddress());
            list.Dispatch(groups[0], groups[1], 1);
            let mut after = moved(written, REST);
            after.push(transition(counted, written, D3D12_RESOURCE_STATE_COPY_SOURCE));
            list.ResourceBarrier(&after);
            list.CopyBufferRegion(&self.back[side].buffer, COUNTS * table as u64, counted, 0, COUNTS);
            list.ResourceBarrier(&[transition(counted, D3D12_RESOURCE_STATE_COPY_SOURCE, written)]);
        }
    }
}

/// The bytes of a list's counts: of the colour and of the vectors.
const COUNTS: u64 = size_of::<[u32; 2]>() as u64;

/// A host queue's counts on the card. (New committed memory is zero.)
fn counter(device: &ID3D12Device) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: COUNTS,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    committed(device, &desc, D3D12_RESOURCE_STATE_COMMON)
}

/// A copy's texture of `desc` ([`copy_desc`]); None where the host cannot
/// store its format or the card has no room for it (said once).
fn made(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC) -> Option<ID3D12Resource> {
    static SAID: std::sync::Once = std::sync::Once::new();
    let without = |why: &str| {
        SAID.call_once(|| tracing::warn!("upscaler: an input is not cleaned for now: {why} ({desc:?}; said once)"))
    };
    if !crate::sharpen::usable(device, desc.Format) {
        without("its format cannot be stored by shaders on this host");
        return None;
    }
    let texture = committed(device, desc, REST);
    if texture.is_none() {
        without("no room on the card under its target, or the copy was refused");
    }
    texture
}

/// A resource of `desc` on the card, only while there is room under the
/// target: not at the price of the title's own memory.
fn committed(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
    // SAFETY: a plain query.
    let size = unsafe { device.GetResourceAllocationInfo(0, &[*desc]) }.SizeInBytes;
    let room = crate::cardmem::reserve_picture_under_target(size)?;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a resource; an out pointer of ours.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }.ok()?;
    room.commit();
    made.inspect(|r| {
        crate::hostmem::committed(crate::hostmem::Pool::Stabilise, &heap, r);
        crate::residency::set_resource(device, r, crate::residency::Priority::Critical);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_on_word_enables_the_clean_pass() {
        assert!(!on_for(None));
        for word in ["0", "off", "false", "no", "", "disabled", "2", "  unknown  "] {
            assert!(!on_for(Some(word.as_ref())), "{word:?}");
        }
        for word in ["1", "on", "true", "yes", "  YeS  "] {
            assert!(on_for(Some(word.as_ref())), "{word:?}");
        }
    }

    #[test]
    fn the_shader_compiles_without_what_wines_compiler_lacks() {
        let code = crate::host::compile(SHADER, windows::core::s!("main"), windows::core::s!("cs_5_1"));
        assert!(!code.unwrap_or_else(|e| panic!("the pass does not compile: {e}")).is_empty());
        for missing in ["isnan(", "isfinite(", "isinf("] {
            assert!(!SHADER.contains(missing), "{missing}");
        }
    }

    fn flat(format: DXGI_FORMAT, width: u64) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: width,
            Height: 960,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        }
    }

    const HALF4: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;

    #[test]
    fn only_a_flat_texture_that_can_hold_no_number_is_copied() {
        let area = [1706, 960];
        // As the title leaves the format unnamed.
        let fits = |desc: &D3D12_RESOURCE_DESC, area| {
            fits(desc, area, crate::ffx::resolve_typeless_format(desc.Format, 0, crate::ffx::Slot::Color))
        };
        assert_eq!(fits(&flat(HALF4, 1706), area), Some(HALF4));
        for whole in [DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16_UNORM, DXGI_FORMAT_R16G16_SNORM] {
            assert_eq!(fits(&flat(whole, 1706), area), None, "{whole:?}");
        }
        let good = flat(HALF4, 1706);
        for (what, other) in [
            ("an array", D3D12_RESOURCE_DESC { DepthOrArraySize: 2, ..good }),
            ("smaller levels", D3D12_RESOURCE_DESC { MipLevels: 2, ..good }),
            ("samples", D3D12_RESOURCE_DESC { SampleDesc: DXGI_SAMPLE_DESC { Count: 2, Quality: 0 }, ..good }),
            ("a volume", D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D, ..good }),
            ("not for shaders", D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE, ..good }),
        ] {
            assert_eq!(fits(&other, area), None, "{what}");
        }
        for outside in [[1707, 960], [1706, 961], [0, 960], [1706, 0]] {
            assert_eq!(fits(&good, outside), None, "{outside:?}");
        }
        assert_eq!(fits(&good, [1280, 720]), Some(HALF4), "a part of it");
    }

    #[test]
    fn a_typeless_texture_is_copied_only_where_floats_are_read() {
        use crate::ffx::Slot::{Color, MotionVectors};
        // `FfxApiSurfaceFormat`s, 0 for none named.
        const FLOAT4_16: u32 = 4;
        const FLOAT4_32: u32 = 3;
        const FLOAT2: u32 = 18;
        const UINT2: u32 = 19;
        const SINT2: u32 = 20;
        const UINT4_32: u32 = 2;
        let (whole2, whole4) = (DXGI_FORMAT_R16G16_TYPELESS, DXGI_FORMAT_R32G32B32A32_TYPELESS);
        for (format, named, slot, copied) in [
            (DXGI_FORMAT_R16G16B16A16_TYPELESS, FLOAT4_16, Color, Some(HALF4)),
            (DXGI_FORMAT_R16G16B16A16_TYPELESS, 0, Color, None),
            (whole4, FLOAT4_32, Color, Some(DXGI_FORMAT_R32G32B32A32_FLOAT)),
            (whole4, UINT4_32, Color, None),
            (whole2, FLOAT2, MotionVectors, Some(DXGI_FORMAT_R16G16_FLOAT)),
            (whole2, 0, MotionVectors, Some(DXGI_FORMAT_R16G16_FLOAT)),
            (whole2, UINT2, MotionVectors, None),
            (whole2, SINT2, MotionVectors, None),
            // What a typed one holds does not depend on the name.
            (HALF4, SINT2, Color, Some(HALF4)),
        ] {
            let reads = crate::ffx::resolve_typeless_format(format, named, slot);
            assert_eq!(fits(&flat(format, 1706), [1706, 960], reads), copied, "{format:?} named {named}");
        }
    }

    #[test]
    fn a_count_is_read_when_its_list_was_let_go() {
        let mut tables = Tables::new();
        let (first, held, before) = tables.acquire(crate::queues::COMPUTE).unwrap();
        assert_eq!(before, None, "nothing counted in it yet");
        for _ in 0..2 * TABLES {
            let (table, ..) = tables.acquire(crate::queues::GRAPHICS).unwrap();
            assert_ne!(table, first, "a list has it");
        }
        drop(held);
        let again = (0..TABLES).find_map(|_| tables.acquire(crate::queues::GRAPHICS).filter(|t| t.0 == first));
        assert_eq!(again.map(|t| t.2), Some(Some(crate::queues::COMPUTE)), "and whose count it holds");
    }

    #[test]
    fn counts_add_up_in_any_order_and_past_the_end_of_a_word() {
        let mut count = Count::default();
        for (seen, all) in [
            ([0, 0], [0, 0]),
            ([10, 1], [10, 1]),
            ([7, 1], [10, 1]),
            ([10, 3], [10, 3]),
            ([0x7fff_0000, 3], [0x7fff_0000, 3]),
            ([0xf000_0000, 3], [0xf000_0000, 3]),
            ([0xffff_fff0, 3], [0xffff_fff0, 3]),
            ([0x10, 3], [0x1_0000_0010, 3]),
            ([0xffff_fff0, 3], [0x1_0000_0010, 3]),
        ] {
            count.take_in(seen);
            assert_eq!(count.all, all, "{seen:x?}");
        }
    }

    #[test]
    fn a_copy_is_read_again_only_for_a_texture_it_is_made_for() {
        let wanted = copy_desc(&flat(HALF4, 1706), HALF4);
        // As the device says it back.
        let there = D3D12_RESOURCE_DESC { Alignment: 0x10000, ..wanted };
        assert!(stands_for(&there, &wanted));
        for other in [
            copy_desc(&flat(HALF4, 1280), HALF4),
            copy_desc(&flat(HALF4, 1706), DXGI_FORMAT_R11G11B10_FLOAT),
            D3D12_RESOURCE_DESC { Height: 720, ..wanted },
            D3D12_RESOURCE_DESC { DepthOrArraySize: 2, ..wanted },
            D3D12_RESOURCE_DESC { MipLevels: 2, ..wanted },
            D3D12_RESOURCE_DESC { SampleDesc: DXGI_SAMPLE_DESC { Count: 2, Quality: 0 }, ..wanted },
            D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, ..wanted },
        ] {
            assert!(!stands_for(&other, &wanted), "{other:?}");
        }
    }

    #[test]
    fn on_a_removed_device_not_even_the_pass_is_made() {
        crate::fsrfg::REMOVED_FOR_TEST.set(true);
        let there = ready().is_some();
        crate::fsrfg::REMOVED_FOR_TEST.set(false);
        assert!(!there && PASS.get().is_none());
    }

    /// A list run on a queue of its own.
    fn run(host: &crate::host::Host, record: impl FnOnce(&HostList)) {
        let list = host.new_list().unwrap();
        record(&list);
        list.close();
        // SAFETY: a closed list, which lives with its resources through the wait, as the fence does.
        unsafe {
            let queue: ID3D12CommandQueue = host
                .device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                .unwrap();
            let done: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            queue.ExecuteCommandLists(&[windows::core::Interface::cast(&list.list).ok()]);
            queue.Signal(&done, 1).unwrap();
            let start = std::time::Instant::now();
            while done.GetCompletedValue() == 0 {
                assert!(start.elapsed().as_secs() < 30, "the list did not run");
                std::thread::yield_now();
            }
            host.device.GetDeviceRemovedReason().unwrap();
        }
    }

    fn texture(host: &crate::host::Host, format: DXGI_FORMAT, [width, height]: [u32; 2]) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: width.into(),
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        made(&host.device, &copy_desc(&desc, format)).expect("a texture")
    }

    fn inputs_of<'a>(colour: &'a ID3D12Resource, vectors: &'a ID3D12Resource, area: [u32; 2]) -> [Input<'a>; 2] {
        use crate::ffx::Slot;
        [Input::new(colour, area, 0, Slot::Color), Input::new(vectors, area, 0, Slot::MotionVectors)]
    }

    /// The copies for `inputs`, made as a dispatch before would have it.
    fn made_for(
        pass: &Pass,
        host: &crate::host::Host,
        side: usize,
        inputs: [Input; 2],
    ) -> ([Option<ID3D12Resource>; 2], ID3D12Resource) {
        assert!(pass.copies_of(side, inputs).is_none());
        pass.make_wanted(&host.device, side, false);
        pass.copies_of(side, inputs).unwrap()
    }

    /// `texture`, whose texels have `texel` bytes, into `buffer`, or the other way.
    fn copy(list: &HostList, texture: &ID3D12Resource, buffer: &ID3D12Resource, at: u64, texel: u32, into: bool) {
        // SAFETY: live resources; the locations borrow them.
        let desc = unsafe { texture.GetDesc() };
        let bytes = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: at,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: desc.Format,
                        Width: desc.Width as u32,
                        Height: desc.Height,
                        Depth: 1,
                        RowPitch: (desc.Width as u32 * texel).next_multiple_of(256),
                    },
                },
            },
        };
        let texels = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let (to, from, state) = if into {
            (&texels, &bytes, D3D12_RESOURCE_STATE_COPY_DEST)
        } else {
            (&bytes, &texels, D3D12_RESOURCE_STATE_COPY_SOURCE)
        };
        // SAFETY: an open list and live resources that rest in `REST`.
        unsafe {
            list.list.ResourceBarrier(&[transition(texture, REST, state)]);
            list.list.CopyTextureRegion(to, 0, 0, 0, from, None);
            list.list.ResourceBarrier(&[transition(texture, state, REST)]);
        }
    }

    const NAN: u16 = 0x7E00;
    const INFINITE: u16 = 0x7C00;
    const ONE: u16 = 0x3C00;
    const TWO: u16 = 0x4000;

    /// On the card: the broken texels alone change, all of the texture is written, and those
    /// inside the area are counted.
    #[test]
    #[ignore = "requires a hardware D3D12 adapter"]
    fn only_broken_texels_change_on_hardware() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipped: no host GPU here");
            return;
        };
        const SIZE: [u32; 2] = [32, 16];
        const AREA: [u32; 2] = [20, 12];
        const HALF: u64 = 32 * 256;
        let pass = Pass::new(host).unwrap();
        let colour = texture(host, DXGI_FORMAT_R16G16B16A16_FLOAT, SIZE);
        let vectors = texture(host, DXGI_FORMAT_R16G16_FLOAT, SIZE);
        let (upload, bytes) = host.upload_buffer(crate::hostmem::Pool::Upload, 2 * HALF).unwrap();
        let back = host.read_back_buffer(crate::hostmem::Pool::Copies, 2 * HALF).unwrap();
        // Each row 256 bytes in both.
        let mut given = vec![0u16; HALF as usize];
        let (words, half) = (|x: usize, y: usize, per: usize| y * 128 + x * per, HALF as usize / 2);
        for y in 0..16 {
            for x in 0..32 {
                let odd = ONE + (y * 32 + x) as u16;
                given[words(x, y, 4)..][..4].copy_from_slice(&[odd, 0x8000 | odd, 0, ONE]);
                given[half + words(x, y, 2)..][..2].copy_from_slice(&[odd, 0x8000 | odd]);
            }
        }
        // Red 2 round one with a NaN, and a lone sound one far from it.
        for y in 4..7 {
            for x in 4..7 {
                given[words(x, y, 4)..][..4].copy_from_slice(&[TWO, ONE, 0, ONE]);
            }
        }
        given[words(5, 5, 4)] = NAN;
        // A block with nothing sound round its middle.
        for y in 8..11 {
            for x in 9..12 {
                given[words(x, y, 4) + 2] = INFINITE;
            }
        }
        given[half + words(3, 3, 2) + 1] = 0x8000 | INFINITE;
        // Outside the area: not read by the upscaler.
        given[words(25, 5, 4)] = NAN;
        given[half + words(25, 5, 2)] = NAN;
        // SAFETY: the mapped upload buffer of that many bytes.
        unsafe { std::ptr::copy_nonoverlapping(given.as_ptr().cast(), bytes, 2 * HALF as usize) };
        let inputs = inputs_of(&colour, &vectors, AREA);
        let side = crate::queues::GRAPHICS;
        assert!(pass.copies_of(side, inputs).is_none(), "nothing is made while a list is recorded");
        pass.make_wanted(&host.device, side, false);
        let (copies, counted) = pass.copies_of(side, inputs).unwrap();
        let (others, other_count) = made_for(&pass, host, crate::queues::COMPUTE, inputs);
        assert_ne!(counted, other_count);
        assert_ne!(pass.back[side].buffer, pass.back[crate::queues::COMPUTE].buffer, "independent GPU writers");
        for (one, other) in copies.iter().zip(&others) {
            assert!(one.is_some() && one != other, "each queue has its own");
        }
        let (table, token) = pass.table(side).unwrap();
        run(host, |list| {
            copy(list, &colour, &upload, 0, 8, true);
            copy(list, &vectors, &upload, HALF, 4, true);
            pass.dispatch(&host.device, &list.list, [table, side], inputs, &copies, &counted);
            copy(list, copies[0].as_ref().unwrap(), &back, 0, 8, false);
            copy(list, copies[1].as_ref().unwrap(), &back, HALF, 4, false);
        });
        let mut seen = vec![0u16; given.len()];
        let mut mapped = std::ptr::null_mut();
        // SAFETY: the read-back buffer of that many bytes; the card is done with it.
        unsafe {
            back.Map(0, None, Some(&mut mapped)).unwrap();
            std::ptr::copy_nonoverlapping(mapped.cast_const().cast(), seen.as_mut_ptr(), seen.len());
            back.Unmap(0, None);
        }
        let mut expected = given.clone();
        expected[words(5, 5, 4)..][..4].copy_from_slice(&[TWO, ONE, 0, ONE]);
        expected[half + words(3, 3, 2)..][..2].copy_from_slice(&[0, 0]);
        expected[words(25, 5, 4)..][..4].copy_from_slice(&[0, 0, 0, ONE]);
        expected[half + words(25, 5, 2)..][..2].copy_from_slice(&[0, 0]);
        for y in 0..SIZE[1] as usize {
            for x in 0..SIZE[0] as usize {
                let at = words(x, y, 4);
                let got = &seen[at..at + 4];
                if (x, y) == (10, 9) {
                    assert_eq!(got, [0, 0, 0, ONE], "nothing sound round it");
                } else if (8..11).contains(&y) && (9..12).contains(&x) {
                    assert!(got.iter().all(|w| w & 0x7C00 != 0x7C00), "{x} {y}: {got:x?}");
                } else {
                    assert_eq!(got, &expected[at..at + 4], "colour {x} {y}");
                }
                let at = half + words(x, y, 2);
                assert_eq!(seen[at..at + 2], expected[at..at + 2], "vector {x} {y}");
            }
        }
        let round = || (0..TABLES).for_each(|_| drop(pass.table(side)));
        round();
        assert_eq!(pass.mended_so_far(), [0, 0], "not read while the list has its table");
        drop(token);
        round();
        assert_eq!(pass.mended_so_far(), [10, 1], "those outside the area are not counted");
        round();
        assert_eq!(pass.mended_so_far(), [10, 1], "and none twice");
        // The other queue's count must come from its own buffer, even
        // when a graphics list next takes the table.
        let other = crate::queues::COMPUTE;
        let (table, token) = pass.table(other).unwrap();
        run(host, |list| {
            pass.dispatch(&host.device, &list.list, [table, other], inputs, &others, &other_count);
        });
        drop(token);
        round();
        assert_eq!(pass.mended_so_far(), [20, 2]);
        // After a resize the old colour no longer fits. Retrying it under
        // pressure and still reading the vectors must not pin it forever.
        {
            let mut sides = pass.sides();
            let one = &mut sides[side];
            one.used = [0, IDLE_FRAMES];
            let old = take_copies(std::slice::from_mut(one), Some(IDLE_FRAMES + 1));
            assert_eq!(old.first(), copies[0].as_ref());
            assert_eq!(one.copies, [None, copies[1].clone()]);
        }
        pass.make_wanted(&host.device, side, true);
        assert!(pass.copies_of(side, inputs).is_none(), "a full card has them back");
    }

    /// On the card: beside the largest numbers there are, a broken texel still becomes a number.
    #[test]
    #[ignore = "requires a hardware D3D12 adapter"]
    fn the_mean_of_the_largest_numbers_is_a_number_on_hardware() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipped: no host GPU here");
            return;
        };
        const SIZE: [u32; 2] = [16, 8];
        const BYTES: u64 = 16 * 16 * 8;
        let pass = Pass::new(host).unwrap();
        let colour = texture(host, DXGI_FORMAT_R32G32B32A32_FLOAT, SIZE);
        let vectors = texture(host, DXGI_FORMAT_R16G16_FLOAT, SIZE);
        let (upload, bytes) = host.upload_buffer(crate::hostmem::Pool::Upload, BYTES).unwrap();
        let back = host.read_back_buffer(crate::hostmem::Pool::Copies, BYTES).unwrap();
        let mut given: Vec<[f32; 4]> = (0..128).map(|i| [f32::MAX, f32::MIN, if i % 2 == 0 { f32::MAX } else { f32::MIN }, 1.0]).collect();
        let broken = [3 * 16 + 5, 0, 7 * 16 + 15];
        for at in broken {
            given[at][0] = f32::NAN;
        }
        // SAFETY: the mapped upload buffer of that many bytes.
        unsafe { std::ptr::copy_nonoverlapping(given.as_ptr().cast(), bytes, BYTES as usize) };
        let inputs = inputs_of(&colour, &vectors, SIZE);
        let side = crate::queues::GRAPHICS;
        let (copies, counted) = made_for(&pass, host, side, inputs);
        run(host, |list| {
            copy(list, &colour, &upload, 0, 16, true);
            pass.dispatch(&host.device, &list.list, [0, side], inputs, &copies, &counted);
            copy(list, copies[0].as_ref().unwrap(), &back, 0, 16, false);
        });
        let mut seen = vec![[0f32; 4]; given.len()];
        let mut mapped = std::ptr::null_mut();
        // SAFETY: the read-back buffer of that many bytes; the card is done with it.
        unsafe {
            back.Map(0, None, Some(&mut mapped)).unwrap();
            std::ptr::copy_nonoverlapping(mapped.cast_const().cast(), seen.as_mut_ptr(), seen.len());
            back.Unmap(0, None);
        }
        for (at, (got, was)) in seen.iter().zip(&given).enumerate() {
            if broken.contains(&at) {
                assert!(got.iter().all(|v| v.is_finite()), "{at}: {got:?}");
                assert!(got[0] > f32::MAX * 0.99 && got[1] < f32::MIN * 0.99 && got[3] == 1.0, "{at}: {got:?}");
            } else {
                assert_eq!(got, was, "{at}");
            }
        }
    }

    /// The pass's time on this card, printed.
    #[test]
    #[ignore = "a measurement on a hardware D3D12 adapter"]
    fn the_pass_is_timed_on_hardware() {
        let Some(host) = crate::host::host() else { return };
        let pass = Pass::new(host).unwrap();
        for size in [[1280, 720], [1706, 960], [2560, 1440]] {
            let colour = texture(host, DXGI_FORMAT_R16G16B16A16_FLOAT, size);
            let vectors = texture(host, DXGI_FORMAT_R16G16_FLOAT, size);
            let inputs = inputs_of(&colour, &vectors, size);
            let side = crate::queues::GRAPHICS;
            let (copies, counted) = made_for(&pass, host, side, inputs);
            let back = host.read_back_buffer(crate::hostmem::Pool::Copies, 256).unwrap();
            const PASSES: u32 = 400;
            // SAFETY: plain creation, an open list and live resources.
            unsafe {
                let mut heap: Option<ID3D12QueryHeap> = None;
                let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 };
                host.device.CreateQueryHeap(&desc, &mut heap).unwrap();
                let heap = heap.unwrap();
                run(host, |list| {
                    let all = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
                    pass.dispatch(&host.device, &list.list, [0, side], inputs, &copies, &counted);
                    list.list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                    for _ in 0..PASSES {
                        pass.dispatch(&host.device, &list.list, [0, side], inputs, &copies, &counted);
                    }
                    list.list.ResourceBarrier(&[all]);
                    list.list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                    list.list.ResolveQueryData(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &back, 0);
                });
                let mut mapped = std::ptr::null_mut();
                back.Map(0, None, Some(&mut mapped)).unwrap();
                let ticks = *mapped.cast_const().cast::<[u64; 2]>();
                back.Unmap(0, None);
                let queue: ID3D12CommandQueue = host
                    .device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                    .unwrap();
                let rate = queue.GetTimestampFrequency().unwrap() as f64;
                let each = (ticks[1] - ticks[0]) as f64 / rate / f64::from(PASSES) * 1e6;
                eprintln!("inputs of {}x{} cleaned in {each:.1} microseconds", size[0], size[1]);
            }
        }
    }
}
