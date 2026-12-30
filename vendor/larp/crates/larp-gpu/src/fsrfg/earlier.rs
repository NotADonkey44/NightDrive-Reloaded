//! Each frame's depth as the camera of the frame before saw it (`earlier.hlsl`),
//! for AMD's frame generation.
//!
//! The library moves a frame's depth back along the motion vectors and takes
//! the result for the depth of the frame before: every place counts as having
//! been as far away then as it is now. Under a chase camera that is wrong for
//! the road, which comes nearer all the time. Road that has just come out from
//! under the car is nearer by now than the car, so for the library it lay in
//! front of the car before, was seen in both frames, and is drawn with the
//! car's back on it. Given the depth of the camera before, it finds the car in
//! front of that road.
//!
//! On for FSR 3.1's generator; `LARP_FSR_FG_DEPTH=0` gives the library the
//! frame's own depth. What the fault is follows from how FSR 3.1's passes use
//! the depth; FSR 4's generator is another one, and gets the earlier depth only
//! when asked (`LARP_FSR_FG_DEPTH=1`).
//!
//! The idea is that of TrustNo1's Darner (GPL-3.0-or-later); the pass is our own.

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::transition;

const SOURCE: &str = include_str!("earlier.hlsl");

/// t0, t1: depth, motion; u0: the earlier depth.
const TABLE: u32 = 3;
const SRVS: u32 = 2;
/// The tables of an [`Earlier`], each in use until its list has run ([`Tables`]).
const TABLES: u32 = 32;

const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

#[repr(C)]
#[derive(Clone, Copy)]
struct Settings {
    to_before: [[f32; 4]; 4],
    render: [u32; 2],
    vectors_size: [u32; 2],
    motion_scale: [f32; 2],
}
const SETTINGS: u32 = (size_of::<Settings>() / 4) as u32;
const _: () = assert!(size_of::<Settings>() == 88);

/// Whether AMD's generator of version `provider` gets the earlier depth.
pub(crate) fn wanted(provider: &str) -> bool {
    static ASKED: OnceLock<Option<bool>> = OnceLock::new();
    wanted_for(*ASKED.get_or_init(|| larp_core::switch::asked("LARP_FSR_FG_DEPTH")), provider)
}

fn wanted_for(asked: Option<bool>, provider: &str) -> bool {
    asked.unwrap_or_else(|| provider.starts_with("3."))
}

struct Shared {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

fn shared(device: &ID3D12Device) -> Result<&'static Shared, String> {
    static SHARED: OnceLock<Result<Shared, String>> = OnceLock::new();
    SHARED.get_or_init(|| Shared::new(device)).as_ref().map_err(Clone::clone)
}

impl Shared {
    fn new(device: &ID3D12Device) -> Result<Shared, String> {
        let range = |kind, count, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: count,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        let ranges = [
            range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, SRVS, 0),
            range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, TABLE - SRVS, SRVS),
        ];
        let params = [
            crate::host::root_param_constants(0, SETTINGS),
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
        let root = crate::host::root_signature_from_params(device, &params)
            .map_err(|e| format!("its root signature ({e})"))?;
        let code = crate::host::compile(SOURCE, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .map_err(|e| format!("it did not compile ({e})"))?;
        // SAFETY: plain creation; the description points at the live code and
        // root signature through the call.
        let pipeline = unsafe {
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
        }
        .map_err(|e| format!("its pipeline ({e})"))?;
        Ok(Shared { root, pipeline })
    }
}

/// Which tables are free: they are taken in order, and none again before the
/// list that reads it has run ([`crate::mvfg::Held`]).
#[derive(Default)]
struct Tables {
    held: crate::mvfg::Held<TABLES>,
    next: u32,
    /// Taken by the list being recorded.
    taken: u32,
}

impl Tables {
    /// A free table, once lists up to `finished` have run; `None` with all of
    /// them held.
    fn take(&mut self, finished: u64) -> Option<u32> {
        if !crate::mvfg::Held::<TABLES>::fits(self.held.in_use(finished) + self.taken, 1) {
            return None;
        }
        let table = self.next;
        self.next = (table + 1) % TABLES;
        self.taken += 1;
        Some(table)
    }

    /// The tables taken since the last call are the list's that has run once
    /// the fence reaches `value`.
    fn sent(&mut self, value: u64) {
        self.held.hold(value, std::mem::take(&mut self.taken));
    }
}

/// Both inputs are bound as Texture2D, never as arrays or Texture2DMS.
fn single_texture(desc: &D3D12_RESOURCE_DESC) -> bool {
    desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && desc.DepthOrArraySize == 1 && desc.SampleDesc.Count == 1
}

/// Only typeless depth resources can be reinterpreted as their shader-readable plane.
fn depth_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R32G8X24_TYPELESS => Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS),
        DXGI_FORMAT_R24G8_TYPELESS => Some(DXGI_FORMAT_R24_UNORM_X8_TYPELESS),
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => Some(DXGI_FORMAT_R32_FLOAT),
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_UNORM => Some(DXGI_FORMAT_R16_UNORM),
        _ => None,
    }
}

/// One frame's inputs, the textures in the state of a shader's read outside
/// the pixel stage.
pub(crate) struct Inputs<'a> {
    pub depth: &'a ID3D12Resource,
    pub vectors: &'a ID3D12Resource,
    pub render: [u32; 2],
    pub vectors_size: [u32; 2],
    pub vectors_scale: [f32; 2],
    /// This frame's clip space to that of the frame before (a point is a row
    /// at the matrix's left), both without jitter.
    pub to_before: [[f32; 4]; 4],
}

/// The texture the earlier depth goes into, as large as the title's, and the
/// tables the pass reads and writes it by. Both are named by the lists it was
/// recorded into, and kept by the caller until those have run.
pub(crate) struct Earlier {
    size: [u32; 2],
    texture: ID3D12Resource,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    tables: Tables,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Earlier {}

fn size_of_texture(texture: &ID3D12Resource) -> [u32; 2] {
    // SAFETY: a live resource.
    let desc = unsafe { texture.GetDesc() };
    [desc.Width as u32, desc.Height]
}

impl Earlier {
    /// For a depth texture like `depth`.
    pub(crate) fn like(depth: &ID3D12Resource) -> Result<Earlier, String> {
        let device = &crate::host::host().ok_or("no host device")?.device;
        let size = size_of_texture(depth);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let texture = crate::dlssfg::texture(&desc, REST).ok_or("no texture for it")?;
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: plain creation, and plain queries of a live heap and device.
        unsafe {
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: TABLE * TABLES,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("its heap ({e})"))?;
            Ok(Earlier {
                size,
                texture,
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                tables: Tables::default(),
            })
        }
    }

    /// Whether it holds a depth texture like `depth`.
    pub(crate) fn fits(&self, depth: &ID3D12Resource) -> bool {
        self.size == size_of_texture(depth)
    }

    /// Records the pass into `list`; returns the earlier depth, left in the
    /// state of a shader's read outside the pixel stage. Lists up to the
    /// fence's value `finished` have run: with every table still named by a
    /// later one nothing is recorded, and nothing is waited for. Behind the
    /// list, [`Self::sent`] is to be called.
    pub(crate) fn record(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        f: &Inputs,
        finished: u64,
    ) -> Result<&ID3D12Resource, String> {
        let host = crate::host::host().ok_or("no host device")?;
        let device = &host.device;
        let shared = shared(device)?;
        if !f.to_before.as_flattened().iter().all(|v| v.is_finite()) {
            return Err("the way to the camera before is not finite".to_owned());
        }
        // SAFETY: live resources.
        let (depth_desc, vectors_desc) = unsafe { (f.depth.GetDesc(), f.vectors.GetDesc()) };
        if !single_texture(&depth_desc) || !single_texture(&vectors_desc) {
            return Err("depth and motion must each be a single, non-multisampled 2D texture".to_owned());
        }
        let depth_format =
            depth_view(depth_desc.Format).ok_or_else(|| format!("a depth of format {}", depth_desc.Format.0))?;
        let motion_format = crate::fgcar::mask::motion_view(vectors_desc.Format)
            .ok_or_else(|| format!("motion vectors of format {}", vectors_desc.Format.0))?;
        if !self.fits(f.depth) || f.render.contains(&0) || self.size[0] < f.render[0] || self.size[1] < f.render[1] {
            return Err(format!("a depth of {:?} for a render size of {:?}", self.size, f.render));
        }
        let within = vectors_desc.Width >= u64::from(f.vectors_size[0]) && vectors_desc.Height >= f.vectors_size[1];
        if !within || f.vectors_size.contains(&0) {
            return Err(format!("motion vectors of {}x{} for {:?}", vectors_desc.Width, vectors_desc.Height, f.vectors_size));
        }
        let settings = Settings {
            to_before: f.to_before,
            render: f.render,
            vectors_size: f.vectors_size,
            // (Zero is read as one, as for the library: `crate::ffx::sanitize_motion_scale`.)
            motion_scale: crate::ffx::sanitize_motion_scale(f.vectors_scale).0,
        };
        let table = self.tables.take(finished).ok_or("the card has yet to run the lists that hold its tables")?;
        let slot = table * TABLE;
        let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + ((slot + at) * self.step) as usize };
        let srv = |resource: &ID3D12Resource, format: DXGI_FORMAT, at: u32| {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
                },
            };
            // SAFETY: a live resource and a slot of our heap.
            unsafe { device.CreateShaderResourceView(resource, Some(&desc), cpu(at)) };
        };
        srv(f.depth, depth_format, 0);
        srv(f.vectors, motion_format, 1);
        let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_FLOAT,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
        };
        // SAFETY: a live resource and a slot of our heap; an open list; every
        // texture is in its resting state, left there, and kept by the caller
        // until the list has run.
        unsafe {
            device.CreateUnorderedAccessView(&self.texture, None::<&ID3D12Resource>, Some(&uav), cpu(SRVS));
            list.ResourceBarrier(&[transition(&self.texture, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetComputeRootSignature(&shared.root);
            list.SetPipelineState(&shared.pipeline);
            list.SetComputeRoot32BitConstants(0, SETTINGS, (&raw const settings).cast(), 0);
            let table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(slot * self.step) };
            list.SetComputeRootDescriptorTable(1, table);
            list.Dispatch(f.render[0].div_ceil(8), f.render[1].div_ceil(8), 1);
            list.ResourceBarrier(&[transition(&self.texture, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST)]);
        }
        Ok(&self.texture)
    }

    /// The list recorded into last has run once the fence reaches `value`.
    pub(crate) fn sent(&mut self, value: u64) {
        self.tables.sent(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pass_needs_single_sample_views_and_shader_readable_depth() {
        let mut desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            DepthOrArraySize: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        assert!(single_texture(&desc));
        desc.SampleDesc.Count = 4;
        assert!(!single_texture(&desc));
        desc.SampleDesc.Count = 1;
        desc.DepthOrArraySize = 2;
        assert!(!single_texture(&desc));
        assert_eq!(depth_view(DXGI_FORMAT_R32G8X24_TYPELESS), Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS));
        assert_eq!(depth_view(DXGI_FORMAT_R32_FLOAT), Some(DXGI_FORMAT_R32_FLOAT));
        for format in [DXGI_FORMAT_D32_FLOAT_S8X24_UINT, DXGI_FORMAT_D24_UNORM_S8_UINT, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D16_UNORM] {
            assert_eq!(depth_view(format), None);
        }
    }

    #[test]
    fn the_earlier_depth_is_on_for_fsr_3_and_follows_the_switch() {
        for (provider, unset) in [("3.1.6", true), ("3.1.4", true), ("4.0.0", false), ("?", false)] {
            assert_eq!(wanted_for(None, provider), unset, "{provider}");
            assert!(wanted_for(Some(true), provider) && !wanted_for(Some(false), provider), "{provider}");
        }
    }

    /// Three times round the ring with the card up to a ring's length and more
    /// behind: no list gets a table that one still to run names, and without a
    /// free one it gets none.
    #[test]
    fn a_table_is_not_taken_again_before_its_list_has_run() {
        for behind in [0, 1, 5, TABLES - 1, TABLES, TABLES + 7] {
            let mut tables = Tables::default();
            let mut pending: Vec<(u64, u32)> = Vec::new();
            let mut without = 0;
            for list in 1..=u64::from(3 * TABLES) {
                let finished = (list - 1).saturating_sub(u64::from(behind));
                pending.retain(|&(value, _)| value > finished);
                match tables.take(finished) {
                    Some(table) => {
                        assert!(table < TABLES);
                        let theirs = pending.iter().find(|&&(_, t)| t == table);
                        assert_eq!(theirs, None, "list {list} rewrites a table, the card {behind} behind");
                        pending.push((list, table));
                    }
                    None => {
                        assert_eq!(pending.len(), TABLES as usize, "list {list} got none with one free");
                        without += 1;
                    }
                }
                tables.sent(list);
            }
            assert_eq!(without > 0, behind >= TABLES, "the card {behind} behind");
        }
    }

    /// With the card standing still all are held after a ring's length; each
    /// list that runs then frees its own. The table of a list that was not
    /// submitted is held until the next one has run.
    #[test]
    fn a_full_ring_frees_a_table_with_each_list_that_runs() {
        let mut tables = Tables::default();
        for list in 1..=TABLES {
            assert_eq!(tables.take(0), Some(list - 1));
            // (The third was not submitted: the fourth is sent with its value.)
            tables.sent(u64::from(if list < 4 { list } else { list - 1 }));
        }
        for _ in 0..3 {
            assert_eq!(tables.take(0), None);
            tables.sent(u64::from(TABLES));
        }
        assert_eq!(tables.take(1), Some(0));
        tables.sent(u64::from(TABLES));
        assert_eq!(tables.take(1), None);
        assert_eq!(tables.take(2), Some(1));
        assert_eq!(tables.take(2), None, "taken by the list being recorded");
        tables.sent(u64::from(TABLES) + 1);
        assert_eq!([(); 3].map(|()| tables.take(3)), [Some(2), Some(3), None]);
    }
}
