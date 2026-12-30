//! The empty top level ([`super::make_empty`]) with its one instance and without.

use super::*;

#[test]
fn only_amd_cards_under_windows_get_the_instance_by_themselves() {
    assert!(empty_holds_one(None, true) && !empty_holds_one(None, false));
    for amd in [true, false] {
        assert!(empty_holds_one(Some(true), amd) && !empty_holds_one(Some(false), amd));
    }
}

#[test]
fn the_instance_leaves_its_triangle_in_place_and_is_seen_by_every_mask() {
    let i = instance_of(0x1234_5600);
    assert_eq!(i.Transform, [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    assert_eq!((i._bitfield1, i._bitfield2, i.AccelerationStructure), (0xff << 24, 0, 0x1234_5600));
}

#[test]
fn the_far_triangle_is_whole_and_far_off() {
    let [a, b, c]: [[f32; 3]; 3] = std::array::from_fn(|k| std::array::from_fn(|i| FAR_OFF[3 * k + i]));
    assert_eq!(a, OUT_OF_REACH);
    assert_eq!([b[0] - a[0], c[1] - a[1]], [FAR_OFF_SIDE; 2], "corners an f32 can tell apart");
    assert_eq!(([b[1], b[2]], [c[0], c[2]]), ([a[1], a[2]], [a[0], a[2]]));
    // The map is some ten kilometres wide.
    assert!(a.iter().all(|p| p.abs() > 1.0e6), "{a:?}");
    let [x, y, z] = a.map(f32::abs);
    assert!(x != y && y != z && x != z, "a ray along a diagonal from the middle would meet it");
}

/// The newest `dxc.exe` of the Windows Kits, or the one `DXC` names.
fn dxc() -> std::path::PathBuf {
    if let Some(named) = std::env::var_os("DXC") {
        return named.into();
    }
    let kits = std::fs::read_dir(r"C:\Program Files (x86)\Windows Kits\10\bin").expect("the Windows Kits");
    kits.flatten().map(|v| v.path().join(r"x64\dxc.exe")).filter(|p| p.is_file()).max().expect("dxc.exe")
}

/// Traces the rays at `t1`, two `float4` each (from and least way, along and longest way): what
/// each committed, and how many triangles it was asked about.
const TRACE: &str = "
RaytracingAccelerationStructure scene : register(t0);
StructuredBuffer<float4> rays : register(t1);
RWStructuredBuffer<uint2> hits : register(u0);
[RootSignature(\"SRV(t0), SRV(t1), UAV(u0)\")]
[numthreads(64, 1, 1)]
void main(uint id : SV_DispatchThreadID) {
    RayDesc ray;
    ray.Origin = rays[2 * id].xyz;
    ray.TMin = rays[2 * id].w;
    ray.Direction = rays[2 * id + 1].xyz;
    ray.TMax = rays[2 * id + 1].w;
    RayQuery<RAY_FLAG_NONE> q;
    q.TraceRayInline(scene, RAY_FLAG_NONE, 0xff, ray);
    uint asked = 0;
    while (q.Proceed()) asked++;
    hits[id] = uint2(q.CommittedStatus(), asked);
}
";

fn tracer(device: &ID3D12Device) -> (ID3D12PipelineState, ID3D12RootSignature) {
    let dir = std::env::temp_dir().join(format!("larp-empty-structure-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (source, to) = (dir.join("trace.hlsl"), dir.join("trace.dxil"));
    std::fs::write(&source, TRACE).unwrap();
    let run = std::process::Command::new(dxc())
        .args(["-nologo", "-T", "cs_6_5", "-E", "main", "-Fo"])
        .args([&to, &source])
        .output()
        .expect("dxc");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let code = std::fs::read(&to).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    // SAFETY: a signed program with its root signature in it.
    unsafe {
        let root: ID3D12RootSignature = device.CreateRootSignature(0, &code).expect("root signature");
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        (device.CreateComputePipelineState(&desc).expect("pipeline"), root)
    }
}

/// `count` rays from all over the map and far above and below it, in all directions, some from
/// the middle along an axis or a diagonal, each as long as a ray can be.
fn rays(count: usize) -> Vec<[f32; 8]> {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut number = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    };
    let even = (0..27).filter(|n| *n != 13).map(|n: i32| [n % 3 - 1, n / 3 % 3 - 1, n / 9 - 1].map(|v| v as f32));
    let mut rays: Vec<_> = even.map(|[x, y, z]| [0.0, 0.0, 0.0, 0.0, x, y, z, f32::MAX]).collect();
    while rays.len() < count {
        let [from, along] = std::array::from_fn(|_| std::array::from_fn::<f32, 3, _>(|_| number()));
        if along.iter().any(|v| v.abs() > 0.01) {
            let from = from.map(|v| v * 20_000.0);
            rays.push([from[0], from[1], from[2], 0.0, along[0], along[1], along[2], f32::MAX]);
        }
    }
    rays
}

/// What `rays` met in the structure `scene`.
fn traced_in(
    host: &'static crate::host::Host,
    (pso, root): &(ID3D12PipelineState, ID3D12RootSignature),
    scene: &ID3D12Resource,
    rays: &[[f32; 8]],
) -> Vec<[u32; 2]> {
    let bytes = 8 * rays.len() as u64;
    let pool = crate::hostmem::Pool::RayTracing;
    let hits = host.uav_buffer(pool, bytes).unwrap();
    let back = host.read_back_buffer(pool, bytes).unwrap();
    let list = host.new_list().unwrap();
    let (at, data) = list.scratch(size_of_val(rays) as u64).unwrap();
    // SAFETY: that much upload memory; an open list of ours and live buffers, which it keeps.
    unsafe {
        std::ptr::copy_nonoverlapping(rays.as_ptr().cast::<u8>(), data, size_of_val(rays));
        list.list.SetComputeRootSignature(root);
        list.list.SetPipelineState(pso);
        list.list.SetComputeRootShaderResourceView(0, scene.GetGPUVirtualAddress());
        list.list.SetComputeRootShaderResourceView(1, at);
        list.list.SetComputeRootUnorderedAccessView(2, hits.GetGPUVirtualAddress());
        list.list.Dispatch((rays.len() / 64) as u32, 1, 1);
        let to = D3D12_RESOURCE_STATE_COPY_SOURCE;
        list.list.ResourceBarrier(&[transition(&hits, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, to)]);
        list.list.CopyBufferRegion(&back, 0, &hits, 0, bytes);
    }
    for kept in [&hits, &back, scene] {
        list.keep(kept);
    }
    list.close();
    host.execute(&[&list]);
    crate::host::settle_for_fence();
    let mut mapped = std::ptr::null_mut();
    // SAFETY: the list has run; the buffer has these bytes.
    unsafe {
        back.Map(0, None, Some(&mut mapped)).unwrap();
        let met = std::slice::from_raw_parts(mapped.cast::<[u32; 2]>(), rays.len()).to_vec();
        back.Unmap(0, None);
        met
    }
}

/// `cargo test -p larp-gpu --lib rt::empty_tests -- --ignored`
#[test]
#[ignore = "requires a ray-tracing D3D12 card, Graphics Tools and dxc.exe"]
fn no_ray_meets_anything_in_the_empty_structure_with_and_without_its_instance() {
    crate::host::alone_in_process::alone(
        module_path!(),
        "no_ray_meets_anything_in_the_empty_structure_with_and_without_its_instance",
        &[("LARP_D3D12_DEBUG", "1")],
        || {
            let host = host().expect("a D3D12 card");
            let device = host.device.cast::<ID3D12Device5>().unwrap();
            let messages = host.device.cast::<ID3D12InfoQueue>().expect("Graphics Tools");
            // SAFETY: this process runs this test alone.
            unsafe { messages.ClearStoredMessages() };
            let tracer = tracer(&host.device);
            let far_off = make_triangle(host, &device, &FAR_OFF).unwrap();
            // SAFETY: a live buffer.
            let bottom = unsafe { far_off.GetGPUVirtualAddress() };

            let rays = rays(1 << 16);
            // From 64 m beside the triangle at a point inside it, and at one a metre outside.
            let [x, y, z] = OUT_OF_REACH;
            let beside = |at: f32| [[x + at, y + at, z - 64.0, 0.0, 0.0, 0.0, 1.0, 128.0]; 64];
            for holds in [None, Some(bottom)] {
                let empty = make_empty(host, &device, holds).unwrap();
                let met = traced_in(host, &tracer, &empty, &rays);
                assert!(met.iter().all(|m| *m == [0, 0]), "holds {holds:x?}");
                let met = |at| traced_in(host, &tracer, &empty, &beside(at));
                let there = u32::from(holds.is_some());
                assert!(met(1.0).iter().all(|m| m[0] == there), "the far triangle is there: {there}");
                assert!(met(-1.0).iter().all(|m| *m == [0, 0]), "holds {holds:x?}");
            }

            // SAFETY: plain queries.
            let said = unsafe { messages.GetNumStoredMessages() };
            assert_eq!(said, 0, "the debug layer has nothing to say");
        },
    );
}
