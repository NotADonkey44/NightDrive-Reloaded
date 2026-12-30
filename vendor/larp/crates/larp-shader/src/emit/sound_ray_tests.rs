//! The check a ray passes before a translated program traces it (`rayquery.rs`
//! `emit_ray_valid`), run on the host GPU and on WARP with a structure of one triangle: a sound
//! ray hits or misses as it does without the check, an unsound one meets nothing and is never
//! given to the card.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::bitcode::{Attr, Cast, Term, pred};
use super::buffer_tests::gpu::{buffer, device, execute_and_wait, transition};
use super::host::{GPU_TEST_LOCK, Host};
use super::lower::int_image_load_tests::dxil_records;
use super::lower::rayquery::{emit_ray_valid, emit_trace_ray_inline};
use super::shader::Shader;
use super::sites::{SLOT_RTAS, TEST_SOUND_RAYS};
use super::{HostShader, UserData, validator};
use crate::native::{HwStage, RootType};

/// t min, t max, origin, direction.
type Ray = [u32; 8];

/// Every candidate opaque, triangles only.
const FLAGS: u32 = 0x201;
const HIT: u32 = 1;

fn ray(tmin: f32, tmax: f32, origin: [f32; 3], direction: [f32; 3]) -> Ray {
    let [a, b, c] = origin;
    let [x, y, z] = direction;
    [tmin, tmax, a, b, c, x, y, z].map(f32::to_bits)
}

/// A program that takes a ray from its root constants, checks it, traces it where the check
/// lets it, and stores whether it was let, the committed status and the committed t.
fn program(sound: bool) -> HostShader {
    crate::scope::with_cell(&TEST_SOUND_RAYS, Some(sound), || {
        let mut s = Shader::new(false);
        s.threads = Some([1, 1, 1]);
        s.user_data = 8;
        let b = s.entry;
        let (i32t, f32t, void) = (s.t.i32, s.t.f32, s.t.void);
        let (user, out, structure) = (s.user_data_handle(), s.root_uav_handle(0), s.rtas_handle(SLOT_RTAS));
        let mut f = Vec::new();
        for row in 0..2 {
            let at = s.m.i32(row);
            let row = s.op(b, "cbufferLoadLegacy.i32", Attr::ReadOnly, s.t.cbuf_ret, 59, &[user, at]);
            for c in 0..4 {
                let v = s.m.extract(b, row, c);
                f.push(s.m.cast(b, Cast::Bitcast, v, f32t));
            }
        }
        let (origin, direction) = ([f[2], f[3], f[4]], [f[5], f[6], f[7]]);
        let (valid, tmin) = emit_ray_valid(&mut s, b, f[0], true, f[1], origin, direction);
        let [trace, walk, done, on_hit, join] = std::array::from_fn(|_| s.m.new_block());
        s.m.terminate(b, Term::CondBr(valid, trace, join));
        let (flags, mask) = (s.m.i32(FLAGS), s.m.i32(0xFF));
        let rq = s.op(trace, "allocateRayQuery", Attr::NoUnwind, i32t, 178, &[flags]);
        emit_trace_ray_inline(&mut s, trace, rq, structure, flags, mask, origin, tmin, direction, f[1]);
        s.m.terminate(trace, Term::Br(walk));
        let i1 = s.t.i1;
        let more = s.op(walk, "rayQuery_Proceed.i1", Attr::NoUnwind, i1, 180, &[rq]);
        s.m.terminate(walk, Term::CondBr(more, walk, done));
        let status = s.op(done, "rayQuery_StateScalar.i32", Attr::ReadOnly, i32t, 184, &[rq]);
        let (zero, one) = (s.m.i32(0), s.m.i32(1));
        let hit = s.m.cmp(done, pred::EQ, status, one);
        s.m.terminate(done, Term::CondBr(hit, on_hit, join));
        let t = s.op(on_hit, "rayQuery_StateScalar.f32", Attr::ReadOnly, f32t, 200, &[rq]);
        let t = s.m.cast(on_hit, Cast::Bitcast, t, i32t);
        s.m.terminate(on_hit, Term::Br(join));
        let phi = |s: &mut Shader, from: [super::bitcode::V; 3]| {
            let phi = s.m.phi(join, i32t);
            s.m.set_phi(phi, from.into_iter().zip([b, done, on_hit]).collect());
            phi
        };
        let (status, t) = (phi(&mut s, [zero, status, status]), phi(&mut s, [zero, zero, t]));
        let valid = s.m.select(join, valid, one, zero);
        let (undef, four, all) = (s.m.undef(i32t), s.m.i32(4), s.m.i8(0xF));
        s.op(join, "rawBufferStore.i32", Attr::NoUnwind, void, 140, &[out, zero, undef, valid, status, t, zero, all, four]);
        s.m.terminate(join, Term::Ret);
        let mut dxil = s.finish();
        if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
            v.validate(&mut dxil).expect("DXIL validation failed");
        }
        HostShader {
            stage: HwStage::Cs,
            dxil,
            user_data: (0..8).map(|i| UserData { index: i, slot: 0, root: RootType::Constants, dword: i }).collect(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: vec![SLOT_RTAS],
            root_uavs: vec![0],
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
            half_accesses: 0,
            lds_meetings: [0; 2],
            constant_reads: Vec::new(),
            slot_views: Vec::new(),
            promoted_srvs: Vec::new(),
        }
    })
}

/// The instructions of a program that work something out: arithmetic, comparisons, selections
/// and calls (changes of type are none on a card).
fn instructions(shader: &HostShader) -> usize {
    let mut n = 0;
    dxil_records(&shader.dxil, |block, code, _| n += usize::from(block == Some(12) && matches!(code, 2 | 28 | 29 | 34)));
    n
}

/// What `shader` stores for each of `rays` traced against one triangle at z = 5 (corners
/// (-1, -1), (3, -1), (-1, 3)): whether the ray was let, the committed status, the committed t.
/// `None` where the device has no inline ray tracing.
fn trace(host: &Host, shader: &HostShader, rays: &[Ray]) -> Result<Option<Vec<[u32; 3]>>, String> {
    let e = |e: windows::core::Error| e.to_string();
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
    let device = &host.device;
    // SAFETY: D3D12 calls on live objects with valid descriptions; every object the list uses goes
    // to `execute_and_wait`, which keeps it until the list finishes, and the readback buffer is
    // read only after it returns `Ok`.
    unsafe {
        let size = size_of_val(&options) as u32;
        device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut options).cast(), size).map_err(e)?;
        if options.RaytracingTier.0 < D3D12_RAYTRACING_TIER_1_1.0 {
            return Ok(None);
        }
        let device5: ID3D12Device5 = device.cast().map_err(e)?;
        let (root, pso) = host.compute_pipeline(shader)?;
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
            .map_err(e)?;
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).map_err(e)?;
        let list: ID3D12GraphicsCommandList4 =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None).map_err(e)?;
        let filled = |words: &[u32]| -> Result<ID3D12Resource, String> {
            let b = buffer(device, 4 * words.len() as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
            let mut p = std::ptr::null_mut();
            b.Map(0, None, Some(&mut p)).map_err(e)?;
            std::ptr::copy_nonoverlapping(words.as_ptr(), p.cast::<u32>(), words.len());
            b.Unmap(0, None);
            Ok(b)
        };
        let corners = filled(&[-1.0f32, -1.0, 5.0, 3.0, -1.0, 5.0, -1.0, 3.0, 5.0].map(f32::to_bits))?;
        let triangle = D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    VertexCount: 3,
                    VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                        StartAddress: corners.GetGPUVirtualAddress(),
                        StrideInBytes: 12,
                    },
                    ..Default::default()
                },
            },
        };
        let mut keep: Vec<windows::core::IUnknown> = vec![corners.cast().map_err(e)?];
        let written = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
        let mut build = |inputs: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS| -> Result<u64, String> {
            let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            device5.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info);
            let made = |bytes: u64, state| buffer(device, bytes.max(256), D3D12_HEAP_TYPE_DEFAULT, state);
            let scratch = made(info.ScratchDataSizeInBytes, D3D12_RESOURCE_STATE_COMMON);
            let to = made(info.ResultDataMaxSizeInBytes, D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE);
            let at = to.GetGPUVirtualAddress();
            let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: at,
                Inputs: inputs,
                SourceAccelerationStructureData: 0,
                ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
            };
            list.BuildRaytracingAccelerationStructure(&desc, None);
            list.ResourceBarrier(std::slice::from_ref(&written));
            keep.extend([scratch.cast().map_err(e)?, to.cast().map_err(e)?]);
            Ok(at)
        };
        let inputs = |ty, what| D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: ty,
            NumDescs: 1,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: what,
            ..Default::default()
        };
        let bottom = build(inputs(
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
            D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: &triangle },
        ))?;
        // One instance where it is: three rows of the transform, the mask of all, the structure.
        let one = 1.0f32.to_bits();
        let instance =
            filled(&[one, 0, 0, 0, 0, one, 0, 0, 0, 0, one, 0, 0xFF << 24, 0, bottom as u32, (bottom >> 32) as u32])?;
        let top = build(inputs(
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
            D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: instance.GetGPUVirtualAddress() },
        ))?;
        let target = buffer(device, 64, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        let back = buffer(device, 16 * rays.len() as u64, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
        list.SetComputeRootSignature(&root);
        list.SetPipelineState(&pso);
        list.SetComputeRootUnorderedAccessView(1, target.GetGPUVirtualAddress());
        list.SetComputeRootShaderResourceView(2, top);
        for (k, ray) in rays.iter().enumerate() {
            list.SetComputeRoot32BitConstants(0, 8, ray.as_ptr().cast(), 0);
            list.Dispatch(1, 1, 1);
            let (written, read) = (D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
            list.ResourceBarrier(&[transition(&target, written, read)]);
            list.CopyBufferRegion(&back, 16 * k as u64, &target, 0, 16);
            list.ResourceBarrier(&[transition(&target, read, written)]);
        }
        list.Close().map_err(e)?;
        for r in [&instance, &target, &back] {
            keep.push(r.cast().map_err(e)?);
        }
        for o in [root.cast(), pso.cast(), alloc.cast(), list.cast()] {
            keep.push(o.map_err(e)?);
        }
        let plain: ID3D12GraphicsCommandList = list.cast().map_err(e)?;
        execute_and_wait(device, &queue, &plain, keep)?;
        let mut p = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p)).map_err(e)?;
        let out = std::slice::from_raw_parts(p.cast::<[u32; 4]>(), rays.len()).to_vec();
        back.Unmap(0, None);
        Ok(Some(out.into_iter().map(|[let_through, status, t, _]| [let_through, status, t]).collect()))
    }
}

#[test]
fn a_ray_with_no_place_or_no_direction_meets_nothing_and_every_other_hits_as_before() {
    const INF: f32 = f32::INFINITY;
    let zero = [0.0; 3];
    let ahead = [0.0, 0.0, 1.0];
    // Each with the t it hits the triangle at, if it does.
    let sound = [
        (ray(0.0, 100.0, zero, ahead), Some(5.0)),
        (ray(0.0, INF, zero, ahead), Some(5.0)),
        (ray(-1.0, INF, zero, ahead), Some(5.0)),
        (ray(0.0, 100.0, zero, [0.0, 0.0, 2.0]), Some(2.5)),
        (ray(0.0, 100.0, zero, [-0.0, -0.0, 0.5]), Some(10.0)),
        (ray(0.0, 100.0, [0.5, 0.25, 6.0], [0.0, 0.0, -1.0]), Some(1.0)),
        (ray(0.0, 4.0, zero, ahead), None),
        (ray(6.0, 100.0, zero, ahead), None),
        (ray(0.0, INF, [-2.0, 0.0, 0.0], ahead), None),
        (ray(0.0, INF, zero, [0.0, 0.0, -1.0]), None),
        (ray(0.0, INF, [1.0e18, 0.0, 0.0], ahead), None),
    ];
    let mut unsound = vec![
        ray(0.0, 100.0, zero, zero),
        ray(0.0, 100.0, zero, [-0.0, 0.0, -0.0]),
        // (a card may take a denormal for zero)
        ray(0.0, 100.0, zero, [0.0, 0.0, f32::from_bits(0x007F_FFFF)]),
        ray(f32::NAN, 100.0, zero, ahead),
        ray(0.0, f32::NAN, zero, ahead),
        ray(0.0, f32::from_bits(0xFFC0_0000), zero, ahead),
        ray(2.0, 1.0, zero, ahead),
    ];
    for bad in [INF, -INF, f32::NAN, f32::from_bits(0xFF80_0001)] {
        for k in 0..6 {
            let mut r = ray(0.0, 100.0, zero, ahead);
            r[2 + k] = bad.to_bits();
            unsound.push(r);
        }
    }
    let [without, with] = [false, true].map(program);
    eprintln!("instructions: {} without the check on bits, {} with it", instructions(&without), instructions(&with));
    for (backend, warp) in [("hardware", false), ("WARP", true)] {
        let _one = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let host = match device(warp) {
            Ok(host) => host,
            Err(e) => {
                eprintln!("{backend}: no device: {e}");
                continue;
            }
        };
        let rays: Vec<Ray> = sound.iter().map(|s| s.0).collect();
        // (the program without the check is given the sound rays alone)
        let Some(before) = trace(&host, &without, &rays).unwrap_or_else(|e| panic!("{backend}: {e}")) else {
            eprintln!("{backend}: no inline ray tracing");
            continue;
        };
        let after = trace(&host, &with, &rays).unwrap_or_else(|e| panic!("{backend}: {e}")).expect("as before");
        assert_eq!(after, before, "{backend}: a sound ray meets what it met");
        for ((ray, t), got) in sound.iter().zip(&after) {
            let hit = got[1] == HIT;
            assert_eq!((got[0], hit), (1, t.is_some()), "{backend}: {:?}", ray.map(f32::from_bits));
            if let Some(t) = t {
                assert!((f32::from_bits(got[2]) - t).abs() < 1e-3, "{backend}: {} for {t}", f32::from_bits(got[2]));
            }
        }
        let none = trace(&host, &with, &unsound).unwrap_or_else(|e| panic!("{backend}: {e}")).expect("as before");
        for (ray, got) in unsound.iter().zip(none) {
            assert_eq!(got, [0; 3], "{backend}: {:x?}", ray);
        }
        eprintln!("{backend}: {} sound rays, {} unsound", sound.len(), unsound.len());
    }
}
