//! The upscaled picture without an upscaler: the title's rendered picture
//! enlarged to its output with a bilinear read, for a frame the feature
//! that should write it cannot be had for (`crate::dlss`: NGX refused it, a
//! full card for one, or its evaluation failed). The title shows its output
//! whatever became of the dispatch, so a frame nothing wrote shows an older
//! picture, or memory's rests.
//!
//! One compute pass, in the title's list where the dispatch stands. Nothing
//! of it is made before the first such frame. The caller restores the
//! title's bindings.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::host::HostList;
use crate::ring::RingState;

const TILE: u32 = 8;

/// The picture's pixel centres are where it was rendered, moved by the
/// frame's jitter: the output's position is looked up with the jitter added,
/// as FidelityFX's upsampling does, so the picture stands still. `most` keeps
/// the read inside the rendered part of the texture.
const SOURCE: &str = "
cbuffer Constants : register(b0) { float2 scale; float2 jitter; float2 least; float2 most; float2 texel; uint2 size; };
Texture2D<float4> picture : register(t0);
RWTexture2D<float4> output : register(u0);
SamplerState linear_clamp : register(s0);
[numthreads(8, 8, 1)]
void main(uint2 at : SV_DispatchThreadID) {
    if (any(at >= size)) return;
    float2 from = clamp((float2(at) + 0.5) * scale + jitter, least, most);
    output[at] = float4(picture.SampleLevel(linear_clamp, from * texel, 0).rgb, 1);
}
";

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Constants {
    /// Rendered pixels to one of the output's.
    scale: [f32; 2],
    jitter: [f32; 2],
    /// The first and last rendered pixel's centre.
    least: [f32; 2],
    most: [f32; 2],
    /// One pixel of the picture's texture, whose top left is rendered.
    texel: [f32; 2],
    size: [u32; 2],
}

const CONSTANTS: u32 = (size_of::<Constants>() / 4) as u32;
const _: () = assert!(CONSTANTS == 12);

fn constants(texture: [u32; 2], render: [u32; 2], upscale: [u32; 2], jitter: [f32; 2]) -> Constants {
    let pair = |f: fn(f32, f32) -> f32, a: [u32; 2], b: [u32; 2]| std::array::from_fn(|i| f(a[i] as f32, b[i] as f32));
    Constants {
        scale: pair(|render, upscale| render / upscale, render, upscale),
        jitter,
        least: [0.5; 2],
        most: render.map(|side| side as f32 - 0.5),
        texel: texture.map(|side| 1.0 / side as f32),
        size: upscale,
    }
}

/// The format a picture of `format` is read in: a typeless one's floating
/// point or normalized view.
fn read_format(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R32G32B32A32_TYPELESS => DXGI_FORMAT_R32G32B32A32_FLOAT,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_TYPELESS => DXGI_FORMAT_B8G8R8A8_UNORM,
        typed => typed,
    }
}

/// Pairs of views, each kept by the list it was recorded into.
const PAIRS: usize = 16;

/// What the pass records with.
struct Pass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    ring: Mutex<RingState<PAIRS>>,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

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
        let sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let code = crate::host::compile(SOURCE, windows::core::s!("main"), windows::core::s!("cs_5_1"))?;
        // SAFETY: the descriptions point at the live parameters, ranges,
        // sampler, code and root signature through their calls; the blob's
        // bytes are used before it is dropped.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pipeline = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })?;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: 2 * PAIRS as u32,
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
                pipeline,
            })
        }
    }

    /// Records the pass into `list`: `picture`, readable by compute shaders,
    /// to `output`, in the unordered access layout, both plain 2D textures.
    /// What the list holds until it has run; None with every pair held.
    fn record(
        &self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList,
        picture: &ID3D12Resource,
        output: &ID3D12Resource,
        (render, upscale, jitter): ([u32; 2], [u32; 2], [f32; 2]),
    ) -> Option<Arc<()>> {
        let (pair, token) = self.ring.lock().unwrap_or_else(|e| e.into_inner()).acquire()?;
        let slot = 2 * pair as u32;
        // SAFETY: live resources.
        let (from, to) = unsafe { (picture.GetDesc(), output.GetDesc()) };
        let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + ((slot + at) * self.step) as usize };
        let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: read_format(from.Format),
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
            },
        };
        let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: read_format(to.Format),
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
        };
        let constants = constants([from.Width as u32, from.Height], render, upscale, jitter);
        // SAFETY: an open list; slots of our heap no list still to run
        // reads; textures the caller keeps; our heap, root signature and
        // pipeline live as long as the pass; constants of the root
        // signature's count.
        unsafe {
            device.CreateShaderResourceView(picture, Some(&read), cpu(0));
            crate::shows::wrote(cpu(0), Some(picture), "as the plain enlargement's view of the rendered picture");
            device.CreateUnorderedAccessView(output, None::<&ID3D12Resource>, Some(&write), cpu(1));
            crate::shows::wrote(cpu(1), Some(output), "as the plain enlargement's view of the upscaler's output");
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(&self.pipeline);
            list.SetComputeRoot32BitConstants(0, CONSTANTS, (&raw const constants).cast(), 0);
            list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(slot * self.step) });
            list.Dispatch(upscale[0].div_ceil(TILE), upscale[1].div_ceil(TILE), 1);
        }
        Some(token)
    }
}

/// The view must fit the resource and the dispatch. A sampleable format
/// alone does not allow a UAV on the output.
fn plain(device: &ID3D12Device, texture: &ID3D12Resource, size: [u32; 2], write: bool) -> bool {
    // SAFETY: a live resource.
    let desc = unsafe { texture.GetDesc() };
    if !fits(&desc, size, write) {
        return false;
    }
    let format = read_format(desc.Format);
    if write { crate::sharpen::usable(device, format) } else { sampled(device, format) }
}

fn fits(desc: &D3D12_RESOURCE_DESC, size: [u32; 2], write: bool) -> bool {
    desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.SampleDesc.Count == 1
        && desc.DepthOrArraySize == 1
        && desc.Width >= u64::from(size[0])
        && desc.Height >= size[1]
        && if write {
            desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
        } else {
            !desc.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
        }
}

/// Whether the host's shaders sample `format`.
fn sampled(device: &ID3D12Device, format: DXGI_FORMAT) -> bool {
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), size_of_val(&support) as u32)
    };
    asked.is_ok() && support.Support1.0 & D3D12_FORMAT_SUPPORT1_SHADER_SAMPLE.0 != 0
}

const RETRY_AFTER: u32 = 600;

struct Retry {
    tries: u32,
    wait: u32,
}

const FIRST: Retry = Retry { tries: 3, wait: 0 };

/// The same pressure that refused DLSS may refuse this pass too. Leave
/// no tries for another list while making the pass outside the lock.
fn ready<'a, T>(pass: &'a OnceLock<T>, retry: &Mutex<Retry>, make: impl FnOnce() -> Option<T>) -> Option<&'a T> {
    if let Some(p) = pass.get() {
        return Some(p);
    }
    let mut left = retry.lock().unwrap_or_else(|e| e.into_inner());
    if left.tries == 0 {
        return pass.get();
    }
    if left.wait != 0 {
        left.wait -= 1;
        return None;
    }
    let tries = std::mem::take(&mut left.tries);
    drop(left);
    let Some(p) = make() else {
        *retry.lock().unwrap_or_else(|e| e.into_inner()) = Retry { tries: tries - 1, wait: RETRY_AFTER - 1 };
        return None;
    };
    Some(pass.get_or_init(|| p))
}

/// Enlarges the rendered part (`render`) of `picture` to `upscale` pixels of
/// `output`, the host textures of an upscaler dispatch's colour and output in
/// the layouts it has them in, with the frame's `jitter` in rendered pixels.
/// Whether it was recorded into `list`; the caller then sets the title's
/// state again.
pub(crate) fn record(
    list: &HostList,
    picture: *mut c_void,
    output: *mut c_void,
    render: [u32; 2],
    upscale: [u32; 2],
    jitter: [f32; 2],
) -> bool {
    static PASS: OnceLock<Pass> = OnceLock::new();
    static RETRY: Mutex<Retry> = Mutex::new(FIRST);
    if picture == output || render.contains(&0) || upscale.contains(&0) {
        return false;
    }
    // SAFETY: the host textures of resources the title names in the dispatch
    // under way, alive through this call.
    let textures = unsafe { (ID3D12Resource::from_raw_borrowed(&picture), ID3D12Resource::from_raw_borrowed(&output)) };
    let (Some(picture), Some(output)) = textures else { return false };
    let Some(host) = crate::host::host() else { return false };
    if !plain(&host.device, picture, render, false) || !plain(&host.device, output, upscale, true) {
        return false;
    }
    let Some(pass) = ready(&PASS, &RETRY, || {
        Pass::new(&host.device).map_err(|e| {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(
                "upscaler: the plain enlargement could not be made ({e}), trying at most {} times in all (said once)",
                FIRST.tries
            ));
        }).ok()
    }) else {
        return false;
    };
    crate::cardzones::own(list, "layer: the rendered picture enlarged without an upscaler");
    let Some(token) = pass.record(&host.device, &list.list, picture, output, (render, upscale, jitter)) else {
        return false;
    };
    list.keep(picture);
    list.keep(output);
    list.hold(Box::new(token));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_pass_creation_is_retried_after_a_pause() {
        let pass = OnceLock::new();
        let wait = Mutex::new(FIRST);
        assert_eq!(ready(&pass, &wait, || None), None);
        for _ in 1..RETRY_AFTER {
            assert_eq!(ready(&pass, &wait, || Some(1)), None);
        }
        assert_eq!(ready(&pass, &wait, || Some(2)), Some(&2));
        assert_eq!(ready(&pass, &wait, || None), Some(&2));
    }

    #[test]
    fn a_pass_that_keeps_failing_is_given_up() {
        let pass = OnceLock::<()>::new();
        let retry = Mutex::new(FIRST);
        let mut attempts = Vec::new();
        for call in 0..=4 * RETRY_AFTER {
            assert!(ready(&pass, &retry, || {
                attempts.push(call);
                assert!(retry.try_lock().is_ok(), "no lock across device calls");
                None
            }).is_none());
        }
        assert_eq!(attempts, [0, RETRY_AFTER, 2 * RETRY_AFTER]);
    }

    #[test]
    fn the_views_need_one_slice_the_right_access_and_room_for_the_rectangle() {
        let size = [64, 32];
        let mut desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64,
            Height: 32,
            DepthOrArraySize: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        assert!(fits(&desc, size, false));
        assert!(!fits(&desc, size, true));
        desc.Flags = D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
        assert!(!fits(&desc, size, false));
        desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        for write in [false, true] {
            assert!(fits(&desc, size, write));
            assert!(!fits(&desc, [65, 32], write));
            assert!(!fits(&desc, [64, 33], write));
            assert!(!fits(&D3D12_RESOURCE_DESC { DepthOrArraySize: 2, ..desc }, size, write));
        }
    }

    #[test]
    fn the_read_stays_inside_the_rendered_part() {
        let c = constants([2560, 1440], [1280, 720], [2560, 1440], [0.25, -0.25]);
        assert_eq!((c.scale, c.jitter), ([0.5, 0.5], [0.25, -0.25]));
        assert_eq!((c.least, c.most), ([0.5, 0.5], [1279.5, 719.5]));
        assert_eq!((c.texel, c.size), ([1.0 / 2560.0, 1.0 / 1440.0], [2560, 1440]));
    }

    #[test]
    fn a_typeless_picture_is_read_as_the_family_it_is() {
        assert_eq!(read_format(DXGI_FORMAT_R16G16B16A16_TYPELESS), DXGI_FORMAT_R16G16B16A16_FLOAT);
        assert_eq!(read_format(DXGI_FORMAT_R11G11B10_FLOAT), DXGI_FORMAT_R11G11B10_FLOAT);
    }

    fn device() -> Option<ID3D12Device> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain queries and creation, into out pointers of ours.
        unsafe {
            let warp: IDXGIAdapter = CreateDXGIFactory1::<IDXGIFactory4>().ok()?.EnumWarpAdapter().ok()?;
            D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_11_0, &mut device).ok()?;
        }
        device
    }

    /// A picture whose rendered part is 8 x 8 of a 64 x 64 texture, red by
    /// column and green by row, the rest of the texture far brighter, enlarged
    /// to 32 x 32 of a 64 x 64 output: every pixel is the gradient there, with
    /// nothing of what lies beside the rendered part.
    #[test]
    fn the_shader_enlarges_the_rendered_part_alone() {
        use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
        const SIDE: usize = 64;
        const RENDER: u32 = 8;
        const UPSCALE: u32 = 32;
        const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R32G32B32A32_FLOAT;
        const PITCH: usize = SIDE * 16;
        let Some(device) = device() else {
            eprintln!("skipped: no software D3D12 device");
            return;
        };
        let pass = Pass::new(&device).expect("the pass");
        let made = |dimension, format, layout, size: [u32; 2], heap, flags, state| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: dimension,
                Width: size[0].into(),
                Height: size[1],
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: layout,
                Flags: flags,
                ..Default::default()
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
            let mut out: Option<ID3D12Resource> = None;
            // SAFETY: plain creation into an out pointer of ours.
            unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out) }
                .expect("a resource");
            out.expect("a resource")
        };
        let texture = |flags| {
            made(
                D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                FORMAT,
                D3D12_TEXTURE_LAYOUT_UNKNOWN,
                [SIDE as u32; 2],
                D3D12_HEAP_TYPE_DEFAULT,
                flags,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )
        };
        let buffer = |heap, state| {
            made(
                D3D12_RESOURCE_DIMENSION_BUFFER,
                DXGI_FORMAT_UNKNOWN,
                D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                [(PITCH * SIDE) as u32, 1],
                heap,
                D3D12_RESOURCE_FLAG_NONE,
                state,
            )
        };
        let picture = texture(D3D12_RESOURCE_FLAG_NONE);
        let output = texture(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        assert!(plain(&device, &picture, [RENDER; 2], false));
        assert!(!plain(&device, &picture, [UPSCALE; 2], true), "a sample-only output");
        assert!(!plain(&device, &output, [u32::MAX; 2], true));
        assert!(plain(&device, &output, [UPSCALE; 2], true));
        let upload = buffer(D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        let readback = buffer(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
        let in_buffer = |b: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(b) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: FORMAT,
                        Width: SIDE as u32,
                        Height: SIDE as u32,
                        Depth: 1,
                        RowPitch: PITCH as u32,
                    },
                },
            },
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
        let mut pixels = vec![[9.0f32, 9.0, 9.0, 9.0]; SIDE * SIDE];
        for y in 0..RENDER as usize {
            for x in 0..RENDER as usize {
                pixels[y * SIDE + x] = [x as f32, y as f32, 0.5, 0.0];
            }
        }
        let jitter = [0.25f32, -0.125];
        let out = {
            // SAFETY: a live device; the queue, list and fence are ours; every
            // resource lives past the fence's wait; the mapped ranges are the
            // buffers' own, rows of exactly SIDE pixels.
            unsafe {
                let mut mapped = std::ptr::null_mut();
                upload.Map(0, None, Some(&mut mapped)).expect("mapped");
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), mapped.cast::<[f32; 4]>(), pixels.len());
                upload.Unmap(0, None);
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                    .expect("a queue");
                let allocator: ID3D12CommandAllocator =
                    device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("an allocator");
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).expect("a list");
                list.CopyTextureRegion(&whole(&picture), 0, 0, 0, &in_buffer(&upload), None);
                list.ResourceBarrier(&[
                    transition(&picture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
                    transition(&output, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                ]);
                let sizes = ([RENDER; 2], [UPSCALE; 2], jitter);
                let _token = pass.record(&device, &list, &picture, &output, sizes).expect("a pair of views");
                list.ResourceBarrier(&[transition(
                    &output,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                list.CopyTextureRegion(&in_buffer(&readback), 0, 0, 0, &whole(&output), None);
                list.Close().expect("closed");
                queue.ExecuteCommandLists(&[Some(list.cast().expect("a command list"))]);
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
                queue.Signal(&fence, 1).expect("signalled");
                let event = CreateEventW(None, false, false, None).expect("an event");
                fence.SetEventOnCompletion(1, event).expect("the fence's event");
                assert_eq!(WaitForSingleObject(event, 30_000).0, 0, "the pass did not finish in 30 s");
                let _ = windows::Win32::Foundation::CloseHandle(event);
                readback.Map(0, None, Some(&mut mapped)).expect("mapped");
                let out = std::slice::from_raw_parts(mapped.cast::<[f32; 4]>(), SIDE * SIDE).to_vec();
                readback.Unmap(0, None);
                out
            }
        };
        let edge = (RENDER - 1) as f32;
        for y in 0..UPSCALE as usize {
            for x in 0..UPSCALE as usize {
                // A quarter of a rendered pixel a step, from the centre of
                // the first, and never past the last.
                let at = |k: usize, jitter: f32| ((k as f32 + 0.5) / 4.0 + jitter - 0.5).clamp(0.0, edge);
                let want = [at(x, jitter[0]), at(y, jitter[1]), 0.5, 1.0];
                let got = out[y * SIDE + x];
                assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.02), "({x}, {y}): {got:?}, not {want:?}");
            }
        }
    }
}
