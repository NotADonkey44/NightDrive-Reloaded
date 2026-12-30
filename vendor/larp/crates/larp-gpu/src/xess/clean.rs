//! The colour XeSS reads, without the values that are no colour: a compute
//! pass of ours copies the title's linear HDR colour into a texture of ours
//! and replaces each pixel that holds an infinity or a NaN by the mean of
//! the neighbours left and right, above and below that hold neither (black
//! where all four do). XeSS keeps a history of what it is given, so one
//! such pixel would spread over the frames that follow; FSR and DLSS are
//! given the title's colour as it is, and so is XeSS for every other pixel.
//! Nothing else is changed: a bright pixel stays as the title drew it.
//!
//! Only where the context is HDR (FFX_HDR) and the colour's format holds
//! floats ([`typed`]); `LARP_XESS_CLEAN=0` leaves the pass out and gives
//! XeSS the title's colour. The texture has the colour's size and format
//! (16-bit floats where the host cannot store to that format), is made
//! again when either changes, and rests in the common layout, which holds
//! XeSS's read; it is taken to unordered access and back around the pass.
//! The pair of views a recording uses is its own until the list is reset
//! ([`crate::ring`]): a list still to run never reads views a later
//! recording wrote. With every pair held, or after a failure (said once),
//! XeSS reads the title's colour.
//!
//! The pass before XeSS is Battlemage Unified's idea (its
//! `crates/larp-gpu/src/xess.rs`, GPL-3.0-or-later); this one is written
//! on this tree's pass machinery (`crate::sharpen`, `crate::stabilise`) and
//! leaves bright pixels alone.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::barriers::{ACCESS_UNORDERED_ACCESS, LAYOUT_COMMON};
use crate::host::HostList;
use crate::ring::RingState;

/// Whether the pass runs: unless `LARP_XESS_CLEAN` says off.
pub(super) fn wanted() -> bool {
    static WANTED: OnceLock<bool> = OnceLock::new();
    *WANTED.get_or_init(|| larp_core::switch::asked("LARP_XESS_CLEAN") != Some(false))
}

/// The pass's shader. A value is odd by its bits (every exponent bit set):
/// a compiler may fold `x != x` away, and Wine's has no `isnan`.
const SHADER: &str = r"
cbuffer Constants : register(b0) {
    uint2 size;
};
Texture2D<float4> colour : register(t0);
RWTexture2D<float4> cleaned : register(u0);

static const uint EXPONENT = 0x7F800000u;

bool odd(float3 c) {
    uint3 bits = asuint(c) & EXPONENT;
    return bits.x == EXPONENT || bits.y == EXPONENT || bits.z == EXPONENT;
}

void add_sound(int2 at, inout float3 sum, inout float count) {
    int2 p = clamp(at, int2(0, 0), int2(size) - 1);
    float3 c = colour.Load(int3(p, 0)).rgb;
    if (!odd(c)) {
        // At most four neighbours. Even finite R32 channels can overflow
        // if summed at full weight before the division.
        sum += c * 0.25;
        count += 0.25;
    }
}

[numthreads(TILE, TILE, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    int2 at = int2(id.xy);
    float4 c = colour.Load(int3(at, 0));
    if (odd(c.rgb)) {
        precise float3 sum = float3(0.0, 0.0, 0.0);
        float count = 0.0;
        add_sound(at + int2(-1, 0), sum, count);
        add_sound(at + int2(1, 0), sum, count);
        add_sound(at + int2(0, -1), sum, count);
        add_sound(at + int2(0, 1), sum, count);
        c.rgb = float3(0.0, 0.0, 0.0);
        if (count > 0.0) {
            c.rgb = sum / count;
        }
    }
    if ((asuint(c.a) & EXPONENT) == EXPONENT) {
        c.a = 1.0;
    }
    cleaned[id.xy] = c;
}
";

/// The side of a thread group, in pixels.
const TILE: u32 = 8;

/// The shader's source with its options ahead.
fn source() -> String {
    format!("#define TILE {TILE}\n{SHADER}")
}

/// The shader's constants (`cbuffer Constants`): the render size.
const CONSTANTS: u32 = 2;

/// A pair of views in our heap for each recording (the colour's shader
/// view and our texture's unordered access view), kept unchanged until the
/// recording's list is reset.
const PAIRS: usize = 16;
const VIEWS: u32 = 2 * PAIRS as u32;

/// The first subresource, as a barrier's range.
const FIRST: [u32; 6] = [0; 6];

/// Why the pass was given up for the run.
static GIVEN_UP: OnceLock<String> = OnceLock::new();
/// Since the last report: passes recorded, and passes left out with every
/// pair of views held. Since the start: textures made.
static PASSES: AtomicU64 = AtomicU64::new(0);
static RING_FULL: AtomicU64 = AtomicU64::new(0);
static MADE: AtomicU64 = AtomicU64::new(0);

fn give_up(why: String) {
    if GIVEN_UP.set(why.clone()).is_ok() {
        tracing::warn!("XeSS: the colour clean-up pass is given up for the run; XeSS reads the title's colour as it is: {why} (said once)");
    }
}

/// The format a float colour texture of `format` is read as; None for a
/// format that holds no floats, which has no infinity or NaN to clean. The
/// typeless ones as XeSS reads them (Intel's XeSS-SR developer guide,
/// "Resource Formats").
fn typed(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_TYPELESS => Some(DXGI_FORMAT_R16G16B16A16_FLOAT),
        DXGI_FORMAT_R32G32B32A32_FLOAT | DXGI_FORMAT_R32G32B32A32_TYPELESS => Some(DXGI_FORMAT_R32G32B32A32_FLOAT),
        DXGI_FORMAT_R11G11B10_FLOAT => Some(DXGI_FORMAT_R11G11B10_FLOAT),
        _ => None,
    }
}

/// The format of our texture for a colour read as `read_as`: the same where
/// shaders can store to it. Only 11- and 10-bit channels can fall back
/// to 16-bit floats without losing range.
fn stored_as(read_as: DXGI_FORMAT, storable: impl Fn(DXGI_FORMAT) -> bool) -> Option<DXGI_FORMAT> {
    if storable(read_as) {
        Some(read_as)
    } else if read_as == DXGI_FORMAT_R11G11B10_FLOAT && storable(DXGI_FORMAT_R16G16B16A16_FLOAT) {
        Some(DXGI_FORMAT_R16G16B16A16_FLOAT)
    } else {
        None
    }
}

/// What the pass records with: the heap of its views, the root signature,
/// the pipeline (made at the first pass, None if it could not be) and our
/// texture.
struct Pass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    ring: Mutex<RingState<PAIRS>>,
    root: ID3D12RootSignature,
    pipeline: OnceLock<Option<ID3D12PipelineState>>,
    texture: Mutex<Option<Arc<ID3D12Resource>>>,
}

// SAFETY: D3D12 objects are free-threaded; the ring and the texture are
// behind their locks.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| Pass::new(device).map_err(|e| give_up(format!("its heap or root signature ({e})"))).ok())
        .as_ref()
}

/// The first descriptor of a free pair and the token that keeps the pair
/// unchanged; None with every pair held (the heap never grows).
fn take_views(ring: &Mutex<RingState<PAIRS>>) -> Option<(u32, Arc<()>)> {
    let (pair, token) = ring.lock().unwrap_or_else(|e| e.into_inner()).acquire()?;
    Some((pair as u32 * 2, token))
}

/// Only copy or swap an Arc under the lock. Inspecting, creating and
/// retiring a resource can all enter the driver.
fn texture_for<T>(
    slot: &Mutex<Option<Arc<T>>>,
    fits: impl FnOnce(&T) -> bool,
    create: impl FnOnce() -> Option<T>,
    retire: impl FnOnce(&T),
) -> Option<Arc<T>> {
    let current = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(found) = current.filter(|t| fits(t)) {
        return Some(found);
    }
    let made = Arc::new(create()?);
    let old = slot.lock().unwrap_or_else(|e| e.into_inner()).replace(made.clone());
    if let Some(old) = old {
        retire(&old);
    }
    Some(made)
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let range = |kind, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        // t0, then u0.
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)];
        let params = [
            crate::host::root_param_constants(0, CONSTANTS),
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
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        // SAFETY: the description points at the live parameters and ranges;
        // the blob's bytes are used before it is dropped; plain heap
        // creation and queries.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            Ok(Pass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                ring: Mutex::new(RingState::new()),
                root,
                pipeline: OnceLock::new(),
                texture: Mutex::new(None),
            })
        }
    }

    fn pipeline(&self, device: &ID3D12Device) -> Option<&ID3D12PipelineState> {
        self.pipeline
            .get_or_init(|| self.make(device).map_err(|e| give_up(format!("its pipeline ({e})"))).ok())
            .as_ref()
    }

    fn make(&self, device: &ID3D12Device) -> windows::core::Result<ID3D12PipelineState> {
        use windows::core::s;
        let code = crate::host::compile(&source(), s!("main"), s!("cs_5_1"))?;
        // SAFETY: the description points at the live code and root
        // signature through the call.
        unsafe {
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
        }
    }

    /// Our texture for a colour of `desc`, stored as `format`: the one there
    /// is if it has the colour's size and that format, else a new one in
    /// the common layout; the old one goes once the lists that keep it have
    /// run.
    fn texture(&self, device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, format: DXGI_FORMAT) -> Option<ID3D12Resource> {
        let texture = texture_for(
            &self.texture,
            |t| {
                // SAFETY: the snapshot holds a live resource.
                let d = unsafe { t.GetDesc() };
                (d.Width, d.Height, d.Format) == (desc.Width, desc.Height, format)
            },
            || Self::make_texture(device, desc, format),
            |old| crate::host::retire_references(vec![old.clone()]),
        )?;
        Some((*texture).clone())
    }

    fn make_texture(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, format: DXGI_FORMAT) -> Option<ID3D12Resource> {
        let made_desc = D3D12_RESOURCE_DESC {
            Format: format,
            MipLevels: 1,
            Alignment: 0,
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..*desc
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a texture; the common state is the
        // common layout.
        let result = unsafe {
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &made_desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)
        };
        let made = match (result, made) {
            (Ok(()), Some(t)) => t,
            (result, _) => {
                give_up(format!("its texture ({}x{}, format {}: {result:?})", desc.Width, desc.Height, format.0));
                return None;
            }
        };
        crate::hostmem::committed(crate::hostmem::Pool::Sharpen, &heap, &made);
        crate::residency::set_resource(device, &made, crate::residency::Priority::Critical);
        MADE.fetch_add(1, Relaxed);
        tracing::info!(
            size = format_args!("{}x{}", desc.Width, desc.Height),
            colour_format = desc.Format.0,
            format = format.0,
            "XeSS: a texture made for the colour without infinities and NaNs, which XeSS reads in place of the title's"
        );
        Some(made)
    }
}

/// The scratch texture has no title object. Record both barriers on the
/// host list so each drains pending barriers and invalidates earlier reads.
/// XeSS reads the result in COMMON after the dispatch.
fn write_colour(list: &HostList, texture: &ID3D12Resource, dispatch: impl FnOnce()) {
    let [there, back] = crate::barriers::around(texture, FIRST, LAYOUT_COMMON, ACCESS_UNORDERED_ACCESS);
    list.keep(texture);
    crate::barriers::record_global(list, None, &[there]);
    dispatch();
    crate::barriers::record_global(list, None, &[back]);
}

/// Records the pass into `list` for the `render` pixels of `colour`, the
/// host texture of the title's colour, which compute shaders can read where
/// the list stands: our texture, for XeSS to read in its place and kept by
/// the list; None where the pass is left out (module comment), and XeSS
/// reads `colour`. The list's heaps, root signature and pipeline are ours
/// after it: the caller sets the title's state again
/// (`crate::draw::State::after_foreign`).
pub(super) fn record(list: &HostList, colour: &ID3D12Resource, render: [u32; 2]) -> Option<ID3D12Resource> {
    if GIVEN_UP.get().is_some() {
        return None;
    }
    // SAFETY: a live resource.
    let desc = unsafe { colour.GetDesc() };
    // Check the source even when a prior frame's scratch texture fits.
    if !super::readable_picture(&desc, render) {
        return None;
    }
    let read_as = typed(desc.Format)?;
    let host = crate::host::host()?;
    let pass = pass(&host.device)?;
    let pipeline = pass.pipeline(&host.device)?;
    let Some((slot, token)) = take_views(&pass.ring) else {
        RING_FULL.fetch_add(1, Relaxed);
        return None;
    };
    let format = stored_as(read_as, |f| crate::sharpen::usable(&host.device, f))?;
    let texture = pass.texture(&host.device, &desc, format)?;
    let constants = render;
    let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + ((slot + at) * pass.step) as usize };
    let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: read_as,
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
    crate::cardzones::own(list, "layer: XeSS's colour without infinities and NaNs");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("XeSS colour clean-up (ours): {}x{} of the colour into our texture", constants[0], constants[1]));
    let l = &list.list;
    // SAFETY: an open list; slots of our heap, the list's until it is
    // reset; the colour, live, and our texture, which the list keeps; our
    // heap, root signature and pipeline, live as long as the process;
    // constants of the root signature's count.
    unsafe {
        host.device.CreateShaderResourceView(colour, Some(&read), cpu(0));
        crate::shows::wrote(cpu(0), Some(colour), "as the clean-up pass's view of the colour XeSS is to read");
        host.device.CreateUnorderedAccessView(&texture, None::<&ID3D12Resource>, Some(&write), cpu(1));
        crate::shows::wrote(cpu(1), Some(&texture), "as the clean-up pass's view of its texture");
        write_colour(list, &texture, || {
            l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
            l.SetComputeRootSignature(&pass.root);
            l.SetPipelineState(pipeline);
            l.SetComputeRoot32BitConstants(0, CONSTANTS, constants.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) });
            l.Dispatch(constants[0].div_ceil(TILE), constants[1].div_ceil(TILE), 1);
        });
    }
    list.hold(Box::new(token));
    PASSES.fetch_add(1, Relaxed);
    Some(texture)
}

/// The pass's part of XeSS's report line (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(super) fn report(frames: f64) -> String {
    format!(
        "colour clean-up {:.2} passes, {:.2} left out with all view pairs held; since the start {} textures made{}",
        PASSES.swap(0, Relaxed) as f64 / frames,
        RING_FULL.swap(0, Relaxed) as f64 / frames,
        MADE.load(Relaxed),
        GIVEN_UP.get().map_or(String::new(), |why| format!("; given up: {why}")),
    )
}

#[cfg(test)]
mod tests {
    use windows::core::Interface;

    use super::*;

    #[test]
    fn the_list_tracks_both_scratch_barriers_and_keeps_the_clean_colour() {
        use crate::barriers::{SYNC_ALL, SYNC_COMPUTE_SHADING};
        use crate::host::pix_test_support::{mock_host_list, mock_resource};
        use crate::host::references;

        let (list, log) = mock_host_list();
        let texture = mock_resource();
        let before = list.read_key();
        let mut during = None;
        write_colour(&list, &texture, || {
            assert_eq!(*log.texture_syncs.lock().unwrap(), [[SYNC_ALL, SYNC_COMPUTE_SHADING]]);
            during = Some(list.read_key());
        });
        let during = during.expect("the pass ran");
        assert_ne!(before, during);
        assert_ne!(during, list.read_key());
        assert_eq!(*log.texture_syncs.lock().unwrap(), [[SYNC_ALL, SYNC_COMPUTE_SHADING], [SYNC_COMPUTE_SHADING, SYNC_ALL]]);
        assert_eq!(references(&texture), 2);
        list.release_collecting(&mut Default::default());
        assert_eq!(references(&texture), 1);
        log.assert_no_failures();
    }

    #[test]
    fn the_clean_up_pass_compiles_under_fxc() {
        let code = crate::host::compile(&source(), windows::core::s!("main"), windows::core::s!("cs_5_1"));
        let code = code.unwrap_or_else(|e| panic!("XeSS's clean-up pass does not compile: {e}"));
        assert!(!code.is_empty());
    }

    #[test]
    fn the_shader_calls_no_intrinsic_wines_compiler_lacks() {
        // vkd3d-shader, Wine's own d3dcompiler_47, fails the whole compile on these.
        for missing in ["isnan(", "isinf(", "isfinite(", "ByteAddressBuffer"] {
            assert!(!SHADER.contains(missing), "{missing}");
        }
        assert!(source().starts_with("#define TILE 8\n"));
        assert_eq!(SHADER.matches("uint2 size;").count(), 1, "the constants are the render size alone");
    }

    #[test]
    fn only_float_colour_is_cleaned_and_stored_where_the_host_can() {
        assert_eq!(typed(DXGI_FORMAT_R16G16B16A16_TYPELESS), Some(DXGI_FORMAT_R16G16B16A16_FLOAT));
        assert_eq!(typed(DXGI_FORMAT_R16G16B16A16_FLOAT), Some(DXGI_FORMAT_R16G16B16A16_FLOAT));
        assert_eq!(typed(DXGI_FORMAT_R32G32B32A32_TYPELESS), Some(DXGI_FORMAT_R32G32B32A32_FLOAT));
        assert_eq!(typed(DXGI_FORMAT_R11G11B10_FLOAT), Some(DXGI_FORMAT_R11G11B10_FLOAT));
        // No floats, so no infinity or NaN: left to XeSS as they are.
        for format in [DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB] {
            assert_eq!(typed(format), None, "{format:?}");
        }
        let half = DXGI_FORMAT_R16G16B16A16_FLOAT;
        assert_eq!(stored_as(DXGI_FORMAT_R11G11B10_FLOAT, |_| true), Some(DXGI_FORMAT_R11G11B10_FLOAT));
        assert_eq!(stored_as(DXGI_FORMAT_R11G11B10_FLOAT, |f| f == half), Some(half));
        assert_eq!(stored_as(DXGI_FORMAT_R11G11B10_FLOAT, |_| false), None);
        assert_eq!(stored_as(half, |_| false), None);
        assert_eq!(stored_as(DXGI_FORMAT_R32G32B32A32_FLOAT, |f| f == half), None);
    }

    #[test]
    fn texture_lookup_creation_and_retirement_leave_the_cache_unlocked() {
        let held = Arc::new(1);
        let slot = Mutex::new(Some(held.clone()));
        let free = || assert!(slot.try_lock().is_ok());
        let mut retired = None;
        let next = texture_for(
            &slot,
            |t| {
                free();
                *t == 2
            },
            || {
                free();
                Some(2)
            },
            |old| {
                free();
                retired = Some(*old);
            },
        );
        assert_eq!(retired, Some(1));
        assert_eq!(*held, 1);
        assert_eq!(next.as_deref(), Some(&2));
        let again = texture_for(&slot, |t| *t == 2, || None, |_| panic!("still in use"));
        assert_eq!(again.as_deref(), Some(&2));
    }

    #[test]
    fn a_recording_keeps_its_views_until_its_list_lets_go() {
        let ring = Mutex::new(RingState::new());
        let (first, held) = take_views(&ring).expect("a pair");
        assert_eq!(first, 0);
        // Recordings that come and go around a list still to run never get
        // its pair.
        for _ in 0..4 * PAIRS {
            let (next, _short) = take_views(&ring).expect("another pair");
            assert_ne!(next, first);
        }
        let others: Vec<_> = (1..PAIRS).map(|_| take_views(&ring).expect("a pair")).collect();
        assert!(take_views(&ring).is_none(), "every pair held: the pass is left out");
        drop(held);
        assert_eq!(take_views(&ring).map(|(slot, _)| slot), Some(first));
        drop(others);
    }

    const W: usize = 16;
    const H: usize = 16;

    /// A device: the software one where there is one (the same arithmetic
    /// on every machine), else the machine's; none where there is neither.
    fn device() -> Option<ID3D12Device> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain queries and creation, into out pointers of ours.
        unsafe {
            let warp: Option<IDXGIAdapter> = CreateDXGIFactory1::<IDXGIFactory4>().ok().and_then(|f| f.EnumWarpAdapter().ok());
            if let Some(warp) = warp
                && D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_11_0, &mut device).is_ok()
            {
                return device;
            }
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device).ok()?;
        }
        device
    }

    /// Runs the pass's shader once on `device` over the `render` pixels of
    /// a `W` x `H` picture of RGBA32F `pixels`, into a texture cleared to
    /// -1: the texture read back.
    fn run(device: &ID3D12Device, pixels: &[[f32; 4]], render: [u32; 2]) -> Vec<[f32; 4]> {
        use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
        const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R32G32B32A32_FLOAT;
        let pitch = (W * 16) as u32;
        assert_eq!(pitch % D3D12_TEXTURE_DATA_PITCH_ALIGNMENT, 0);
        let bytes = u64::from(pitch) * H as u64;
        let pass = Pass::new(device).expect("the pass's heap and root signature");
        let pipeline = pass.make(device).expect("the pass's pipeline");
        let heap = |kind| D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let texture = |flags, state| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: W as u64,
                Height: H as u32,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: flags,
                ..Default::default()
            };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: plain creation into an out pointer of ours.
            unsafe { device.CreateCommittedResource(&heap(D3D12_HEAP_TYPE_DEFAULT), D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }
                .expect("a texture");
            made.expect("a texture")
        };
        let buffer = |kind, state| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: bytes,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: as above.
            unsafe { device.CreateCommittedResource(&heap(kind), D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }
                .expect("a buffer");
            made.expect("a buffer")
        };
        let colour = texture(D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let cleaned = texture(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST);
        let upload = buffer(D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        let untouched = buffer(D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        let readback = buffer(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: FORMAT, Width: W as u32, Height: H as u32, Depth: 1, RowPitch: pitch },
        };
        let in_buffer = |b: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(b) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        let whole = |t: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(t) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let transition = |t: &ID3D12Resource, from, to| D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // SAFETY: as above.
                    pResource: unsafe { std::mem::transmute_copy(t) },
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: from,
                    StateAfter: to,
                }),
            },
        };
        let cpu = |at: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + at * pass.step as usize };
        let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: FORMAT,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
        };
        let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: FORMAT,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV::default() },
        };
        let fill = |b: &ID3D12Resource, rows: &[[f32; 4]]| {
            // SAFETY: the buffer's own mapped range, of `H` rows of `pitch`
            // bytes, each holding `W` pixels.
            unsafe {
                let mut mapped = std::ptr::null_mut();
                b.Map(0, None, Some(&mut mapped)).expect("the upload buffer mapped");
                for (row, chunk) in rows.chunks(W).enumerate() {
                    let at = mapped.cast::<u8>().add(row * pitch as usize).cast::<[f32; 4]>();
                    std::ptr::copy_nonoverlapping(chunk.as_ptr(), at, W);
                }
                b.Unmap(0, None);
            }
        };
        fill(&upload, pixels);
        fill(&untouched, &vec![[-1.0; 4]; W * H]);
        // SAFETY: a live device; the queue, list and fence are ours; every
        // resource lives to the end of the function, past the fence's wait;
        // the mapped range is the buffer's own.
        unsafe {
            device.CreateShaderResourceView(&colour, Some(&read), cpu(0));
            device.CreateUnorderedAccessView(&cleaned, None::<&ID3D12Resource>, Some(&write), cpu(1));
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).expect("a queue");
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("an allocator");
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).expect("a list");
            list.CopyTextureRegion(&whole(&colour), 0, 0, 0, &in_buffer(&upload), None);
            list.CopyTextureRegion(&whole(&cleaned), 0, 0, 0, &in_buffer(&untouched), None);
            list.ResourceBarrier(&[
                transition(&colour, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
                transition(&cleaned, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            ]);
            list.SetDescriptorHeaps(&[Some(pass.views.clone())]);
            list.SetComputeRootSignature(&pass.root);
            list.SetPipelineState(&pipeline);
            list.SetComputeRoot32BitConstants(0, CONSTANTS, render.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu });
            list.Dispatch(render[0].div_ceil(TILE), render[1].div_ceil(TILE), 1);
            list.ResourceBarrier(&[transition(&cleaned, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            list.CopyTextureRegion(&in_buffer(&readback), 0, 0, 0, &whole(&cleaned), None);
            list.Close().expect("the list closed");
            queue.ExecuteCommandLists(&[Some(list.cast().expect("a command list"))]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            queue.Signal(&fence, 1).expect("the fence signalled");
            let event = CreateEventW(None, false, false, None).expect("an event");
            fence.SetEventOnCompletion(1, event).expect("the fence's event");
            // Bounded: a hung pass fails the test instead of hanging it.
            assert_eq!(WaitForSingleObject(event, 30_000).0, 0, "the pass did not finish in 30 s");
            let _ = windows::Win32::Foundation::CloseHandle(event);
            let mut mapped = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut mapped)).expect("the read-back buffer mapped");
            let mut out = vec![[0.0; 4]; W * H];
            for (row, chunk) in out.chunks_mut(W).enumerate() {
                let at = mapped.cast::<u8>().add(row * pitch as usize).cast::<[f32; 4]>();
                std::ptr::copy_nonoverlapping(at, chunk.as_mut_ptr(), W);
            }
            readback.Unmap(0, None);
            out
        }
    }

    #[test]
    fn the_pass_replaces_infinities_and_nans_and_nothing_else() {
        let Some(device) = device() else {
            eprintln!("skipped: no D3D12 device, not even the software one");
            return;
        };
        // A picture with a value of its own at every pixel, a very bright
        // one among them, which stays.
        let at = |x: usize, y: usize| y * W + x;
        let mut pixels: Vec<[f32; 4]> =
            (0..W * H).map(|i| [0.25 + i as f32, 0.5 + (i % W) as f32, 2.0 * (i / W) as f32, 0.75]).collect();
        pixels[at(9, 9)] = [60000.0, 50000.0, 40000.0, 0.5];
        for (x, y) in [(3, 4), (5, 4), (4, 3), (4, 5)] {
            pixels[at(x, y)][0] = 2.0e38;
        }
        let sound = pixels.clone();
        // A NaN inside the picture, an infinity at its corner, a pair of
        // odd neighbours, a negative infinity in one channel, an odd alpha,
        // and one outside the render size.
        pixels[at(4, 4)][1] = f32::NAN;
        pixels[at(0, 0)][0] = f32::INFINITY;
        pixels[at(7, 2)] = [f32::NAN; 4];
        pixels[at(8, 2)][2] = f32::INFINITY;
        pixels[at(3, 9)][2] = f32::NEG_INFINITY;
        pixels[at(5, 6)][3] = f32::NAN;
        pixels[at(14, 3)][0] = f32::NAN;
        let render = [12u32, 11];
        let out = run(&device, &pixels, render);
        let mean = |near: &[(usize, usize)]| -> [f32; 3] {
            let mut sum = [0.0f64; 3];
            for &(x, y) in near {
                for (s, v) in sum.iter_mut().zip(sound[at(x, y)]) {
                    *s += f64::from(v);
                }
            }
            sum.map(|s| (s / near.len() as f64) as f32)
        };
        let close = |got: [f32; 4], want: [f32; 3], alpha: f32, what: &str| {
            for (g, w) in got.iter().zip(want.iter().chain([&alpha])) {
                assert!((g - w).abs() <= 1e-3 * w.abs().max(1.0), "{what}: {got:?}, wanted {want:?} {alpha}");
            }
        };
        // Its four neighbours' mean, the alpha its own.
        close(out[at(4, 4)], mean(&[(3, 4), (5, 4), (4, 3), (4, 5)]), 0.75, "a NaN inside");
        // At the corner the neighbours past the edge are the pixel itself,
        // which is odd: the two inside count.
        close(out[at(0, 0)], mean(&[(1, 0), (0, 1)]), 0.75, "an infinity at the corner");
        // An odd neighbour is left out of the mean.
        close(out[at(7, 2)], mean(&[(6, 2), (7, 1), (7, 3)]), 1.0, "a NaN beside an infinity, its alpha odd too");
        close(out[at(8, 2)], mean(&[(9, 2), (8, 1), (8, 3)]), 0.75, "an infinity beside a NaN");
        close(out[at(3, 9)], mean(&[(2, 9), (4, 9), (3, 8), (3, 10)]), 0.75, "a negative infinity");
        // An odd alpha alone leaves the colour.
        assert_eq!(out[at(5, 6)], [sound[at(5, 6)][0], sound[at(5, 6)][1], sound[at(5, 6)][2], 1.0]);
        // Every sound pixel of the render size is the title's, the bright
        // one too; past the render size nothing is written.
        let odd = [at(4, 4), at(0, 0), at(7, 2), at(8, 2), at(3, 9), at(5, 6)];
        let mut same = 0;
        for y in 0..H {
            for x in 0..W {
                let i = at(x, y);
                if x >= render[0] as usize || y >= render[1] as usize {
                    assert_eq!(out[i], [-1.0; 4], "outside the render size at {x},{y}");
                } else if !odd.contains(&i) {
                    assert_eq!(out[i], sound[i], "a sound pixel at {x},{y}");
                    same += 1;
                }
            }
        }
        assert_eq!(same, 12 * 11 - odd.len());
        assert_eq!(out[at(9, 9)], [60000.0, 50000.0, 40000.0, 0.5], "a bright pixel stays");
        assert!(out.iter().flatten().all(|v| v.is_finite()));
    }
}
