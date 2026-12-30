//! Threads that hand the software device lists with shaders it has not compiled yet, all at once: its
//! compiler crashes the process within a second of that if nothing makes them take turns
//! (`warp_turns`). In a process of its own, which can crash without the other tests. With
//! `LARP_TEST_WARP_TURNS=0` it does, and the test fails.

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_UINT, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIFactory4};
use windows::Win32::Foundation::RECT;
use windows::core::{Interface, PCSTR, s};

const CHILD: &str = "LARP_TEST_WARP_THREADS_CHILD";
const DONE: &str = "every list was run";
const THREADS: u32 = 8;
const LISTS: u32 = 12;

/// `SALT` makes each shader one of its own. Both write `SALT + 1`, after a loop and a branch.
const SHADERS: &str = r"
RWByteAddressBuffer dst : register(u0);
uint work(uint seed) {
    float a = seed;
    [loop] for (uint k = 0; k < 9 + seed % 5; ++k) { if (a > 40.5f + SALT) break; a += a * 0.25f + k; }
    return a < -1.0f ? 0 : SALT + 1;
}
groupshared uint held[16];
[numthreads(16, 1, 1)] void cs(uint i : SV_GroupIndex) {
    held[i] = work(i);
    GroupMemoryBarrierWithGroupSync();
    dst.Store(i * 4, held[(i + 5) % 16]);
}
float4 vs(uint i : SV_VertexID) : SV_Position { return float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, 0, 1); }
uint ps(float4 at : SV_Position) : SV_Target { return work((uint)at.x); }
";

fn software_device() -> Option<ID3D12Device> {
    let mut device = None;
    // SAFETY: plain DXGI and D3D12 calls into out pointers of ours.
    unsafe {
        let warp: IDXGIAdapter1 = CreateDXGIFactory1::<IDXGIFactory4>().ok()?.EnumWarpAdapter().ok()?;
        // (Under Wine a card can answer for the software adapter.)
        if warp.GetDesc1().ok()?.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
            return None;
        }
        let made = D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_11_0, &mut device);
        assert!(!made.as_ref().is_err_and(|e| e.code() == windows::Win32::Foundation::E_UNEXPECTED), "unprotected WARP");
        made.ok()?;
    }
    device
}

fn compiled(salt: u32, entry: PCSTR, target: PCSTR) -> ID3DBlob {
    let text = format!("#define SALT {salt}\n{SHADERS}");
    let mut code = None;
    // SAFETY: a plain compile of a live text.
    unsafe {
        D3DCompile(text.as_ptr().cast(), text.len(), None, None, None, entry, target, 0, 0, &mut code, None).unwrap();
    }
    code.unwrap()
}

fn bytecode(blob: &ID3DBlob) -> D3D12_SHADER_BYTECODE {
    // SAFETY: plain questions to a live blob.
    unsafe { D3D12_SHADER_BYTECODE { pShaderBytecode: blob.GetBufferPointer(), BytecodeLength: blob.GetBufferSize() } }
}

fn resource(
    device: &ID3D12Device,
    heap: D3D12_HEAP_TYPE,
    desc: D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..desc
    };
    let mut made = None;
    // SAFETY: plain creation from descriptions that outlive the call.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
    made.unwrap()
}

fn buffer(bytes: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    }
}

fn barrier(
    list: &ID3D12GraphicsCommandList,
    of: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) {
    let mut barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(of.clone())),
                Subresource: 0,
                StateBefore: before,
                StateAfter: after,
            }),
        },
        ..Default::default()
    };
    // SAFETY: a live list and resource; the barrier's reference is given back once.
    unsafe {
        list.ResourceBarrier(std::slice::from_ref(&barrier));
        ManuallyDrop::drop(&mut (*barrier.Anonymous.Transition).pResource);
    }
}

/// One thread's lists, each with a new compute shader and a new pixel shader, waited for one by one.
fn hand_over(device: &ID3D12Device, root: &ID3D12RootSignature, thread: u32) {
    const ROW: u64 = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT as u64;
    // SAFETY: a live device; everything a list uses is held until its fence value is reached.
    unsafe {
        let direct = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let queue: ID3D12CommandQueue =
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: direct, ..Default::default() }).unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let targets: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                ..Default::default()
            })
            .unwrap();
        let target = resource(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 16,
                Height: 16,
                Format: DXGI_FORMAT_R32_UINT,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        );
        let rtv = targets.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&target, None, rtv);
        let written = resource(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            buffer(64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_COMMON,
        );
        let read = resource(
            device,
            D3D12_HEAP_TYPE_READBACK,
            buffer(ROW * 17, D3D12_RESOURCE_FLAG_NONE),
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        for at in 0..LISTS {
            let salt = thread * LISTS + at;
            let (cs, vs, ps) = (
                compiled(salt, s!("cs"), s!("cs_5_1")),
                compiled(salt, s!("vs"), s!("vs_5_1")),
                compiled(salt, s!("ps"), s!("ps_5_1")),
            );
            let compute: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    // (A borrowed pointer, which the description never releases.)
                    pRootSignature: std::mem::transmute_copy(root),
                    CS: bytecode(&cs),
                    ..Default::default()
                })
                .unwrap();
            let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(root),
                VS: bytecode(&vs),
                PS: bytecode(&ps),
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
            desc.RTVFormats[0] = DXGI_FORMAT_R32_UINT;
            let draw: ID3D12PipelineState = device.CreateGraphicsPipelineState(&desc).unwrap();

            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(direct).unwrap();
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, direct, &allocator, &compute).unwrap();
            list.SetComputeRootSignature(root);
            list.SetComputeRootUnorderedAccessView(0, written.GetGPUVirtualAddress());
            list.Dispatch(1, 1, 1);
            barrier(&list, &target, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET);
            list.SetPipelineState(&draw);
            list.SetGraphicsRootSignature(root);
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.RSSetViewports(&[D3D12_VIEWPORT { Width: 16.0, Height: 16.0, MaxDepth: 1.0, ..Default::default() }]);
            list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: 16, bottom: 16 }]);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.DrawInstanced(3, 1, 0, 0);
            barrier(&list, &target, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
            barrier(&list, &written, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
            list.CopyBufferRegion(&read, ROW * 16, &written, 0, 64);
            let mut to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(read.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R32_UINT,
                            Width: 16,
                            Height: 16,
                            Depth: 1,
                            RowPitch: ROW as u32,
                        },
                    },
                },
            };
            let mut from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(target.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            ManuallyDrop::drop(&mut to.pResource);
            ManuallyDrop::drop(&mut from.pResource);
            list.Close().unwrap();

            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            let value = u64::from(at) + 1;
            queue.Signal(&fence, value).unwrap();
            let begun = Instant::now();
            while fence.GetCompletedValue() < value {
                assert!(begun.elapsed() < Duration::from_secs(60), "thread {thread}: list {at} does not end");
                std::thread::sleep(Duration::from_micros(200));
            }
            device.GetDeviceRemovedReason().unwrap();
            let mut data = std::ptr::null_mut();
            read.Map(0, None, Some(&mut data)).unwrap();
            let words = std::slice::from_raw_parts(data.cast::<u32>(), ROW as usize * 17 / 4);
            for row in 0..=16 {
                let row = &words[row * ROW as usize / 4..][..16];
                assert!(row.iter().all(|&word| word == salt + 1), "thread {thread}, list {at}: {row:?}");
            }
            read.Unmap(0, Some(&D3D12_RANGE::default()));
        }
    }
}

fn in_child(name: &str) -> bool {
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let run = std::process::Command::new(std::env::current_exe().expect("this test binary"))
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1")
        .output()
        .expect("a process of its own");
    let said = String::from_utf8_lossy(&run.stdout) + String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.success() && said.contains("test result: ok.") && (said.contains(DONE) || said.contains("skipped: ")),
        "{}: {said}", run.status
    );
    false
}

#[test]
fn hardware_submits_during_the_first_software_device_call() {
    use crate::warp_turns;

    if !warp_turns::enabled() || !in_child("warp_turns_test::hardware_submits_during_the_first_software_device_call") {
        return;
    }
    // This child has made no devices. A hardware device must finish the
    // installation even if the first explicit WARP request comes later.
    let mut card: Option<ID3D12Device> = None;
    // SAFETY: a plain creation into our out pointer.
    let made = unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut card) };
    let Some(card) = card.filter(|d| made.is_ok() && !warp_turns::is_software(d)) else {
        eprintln!("skipped: no hardware device here");
        return;
    };
    let prepared = warp_turns::prepared();
    // SAFETY: a closed direct list, with its queue and allocator kept through
    // the fence. Only the worker submits. The caller makes the WARP device.
    unsafe {
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let desc = D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() };
        let queue: ID3D12CommandQueue = card.CreateCommandQueue(&desc).expect("hardware queue");
        let allocator: ID3D12CommandAllocator = card.CreateCommandAllocator(kind).expect("allocator");
        let list: ID3D12GraphicsCommandList = card.CreateCommandList(0, kind, &allocator, None).expect("direct list");
        list.Close().expect("close");
        let lists = [Some(list.cast::<ID3D12CommandList>().expect("command list"))];
        let fence: ID3D12Fence = card.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
        // On a failed signal or timeout leave the child's in-flight objects
        // to process exit. Only the completed fence permits dropping them.
        let mut submitted = ManuallyDrop::new((allocator, list, lists));
        let before = queue.vtable().ExecuteCommandLists;
        let start = std::sync::Barrier::new(2);
        let warp = std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                queue.ExecuteCommandLists(&submitted.2);
                queue.Signal(&fence, 1).expect("hardware signal");
            });
            start.wait();
            software_device()
        });
        let begun = Instant::now();
        while fence.GetCompletedValue() < 1 {
            assert!(begun.elapsed() < Duration::from_secs(60), "the hardware list did not finish");
            std::thread::sleep(Duration::from_micros(200));
        }
        card.GetDeviceRemovedReason().expect("hardware device still present");
        ManuallyDrop::drop(&mut submitted);
        if warp.is_none() {
            eprintln!("skipped: no software device here");
            return;
        }
        assert!(prepared, "a hardware device escaped before WARP was protected");
        assert!(std::ptr::fn_addr_eq(before, queue.vtable().ExecuteCommandLists), "hardware dispatch changed");
    }
    eprintln!("{DONE}");
}

#[test]
fn new_shaders_of_many_threads_run_on_the_software_device() {
    if !in_child("warp_turns_test::new_shaders_of_many_threads_run_on_the_software_device") {
        return;
    }
    let Some(device) = software_device() else {
        eprintln!("skipped: no software device here");
        return;
    };
    let written = crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0);
    let root = crate::host::root_signature_from_params(&device, &[written]).expect("the root signature");
    let start = std::sync::Barrier::new(THREADS as usize);
    std::thread::scope(|scope| {
        for thread in 0..THREADS {
            let (device, root, start) = (&device, &root, &start);
            scope.spawn(move || {
                start.wait();
                hand_over(device, root, thread);
            });
        }
    });
    eprintln!("{DONE}");
}
