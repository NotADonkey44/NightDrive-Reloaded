//! On a card: updates without `ALLOW_COMPACTION` of a structure compacted with it, as
//! `LARP_RT_UPDATE_DROP_COMPACTION=1` makes them ([`card_flags`](super::card_flags)), under the
//! D3D12 debug layer, beside a second copy updated with the title's own flags. Rays hit both where
//! they hit a full build of the same triangles, and the layer says the same of both: message 1158,
//! for it wants the room of a full build where the compacted structure is updated. That holds for
//! the card and driver it is run on; the layer does not say that it compares an update's flags
//! with its source's.

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use super::*;

/// One ray for each.
const TRIANGLES: u32 = 256;
/// The shapes the triangles take, one after the other; the first is built.
const PHASES: u32 = 6;
const VERTICES: u64 = TRIANGLES as u64 * 36;
const HITS: u64 = TRIANGLES as u64 * 8;

/// Triangle `i` in shape `phase`: further away each time, and every third one out of the ray's
/// way in odd shapes.
fn triangle(i: u32, phase: u32) -> [f32; 9] {
    let (x, z) = (i as f32, phase as f32 * 1.5);
    let y = if away(i, phase) { 5.0 } else { 0.0 };
    [x, y, z, x + 0.5, y, z, x, y + 0.5, z + 1.0]
}
fn away(i: u32, phase: u32) -> bool {
    phase % 2 == 1 && (i + phase) % 3 == 0
}
/// Where the ray on it ends: the triangle and the distance. The ray is 0.1 up a slope of 2.
fn expected(i: u32, phase: u32) -> Option<(u32, f32)> {
    (!away(i, phase)).then_some((i, 10.0 + phase as f32 * 1.5 + 0.2))
}

struct Card {
    device: ID3D12Device5,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    ran: std::cell::Cell<u64>,
    root: ID3D12RootSignature,
    rays: ID3D12PipelineState,
}

impl Card {
    fn buffer(&self, kind: D3D12_HEAP_TYPE, size: u64, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: if kind == D3D12_HEAP_TYPE_DEFAULT {
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
            } else {
                D3D12_RESOURCE_FLAG_NONE
            },
            ..Default::default()
        };
        let mut out: Option<ID3D12Resource> = None;
        // SAFETY: a plain buffer.
        unsafe { self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out) }
            .unwrap();
        out.unwrap()
    }

    fn structure(&self, size: u64) -> ID3D12Resource {
        let state = D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE;
        self.buffer(D3D12_HEAP_TYPE_DEFAULT, size.next_multiple_of(256), state)
    }

    fn filled<T: Copy>(&self, data: &[T]) -> ID3D12Resource {
        let made = self.buffer(D3D12_HEAP_TYPE_UPLOAD, size_of_val(data) as u64, D3D12_RESOURCE_STATE_GENERIC_READ);
        let mut at = std::ptr::null_mut();
        // SAFETY: a mapped upload buffer of these bytes, which nothing reads yet.
        unsafe {
            made.Map(0, None, Some(&mut at)).unwrap();
            std::ptr::copy_nonoverlapping(data.as_ptr(), at.cast(), data.len());
            made.Unmap(0, None);
        }
        made
    }

    /// Records a list, runs it to its end, and gives the first `bytes` of the buffer it wrote.
    fn run(&self, bytes: u64, record: impl FnOnce(&ID3D12GraphicsCommandList4, &ID3D12Resource)) -> Vec<u8> {
        let out = self.buffer(D3D12_HEAP_TYPE_DEFAULT, bytes, D3D12_RESOURCE_STATE_COMMON);
        let back = self.buffer(D3D12_HEAP_TYPE_READBACK, bytes, D3D12_RESOURCE_STATE_COPY_DEST);
        // SAFETY: objects of this test, all alive until the list has run.
        unsafe {
            let allocator: ID3D12CommandAllocator =
                self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList4 =
                self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            list.ResourceBarrier(&[transition(
                &out,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
            record(&list, &out);
            list.ResourceBarrier(&[transition(
                &out,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.CopyBufferRegion(&back, 0, &out, 0, bytes);
            list.Close().unwrap();
            let event = CreateEventW(None, false, false, None).unwrap();
            self.queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            let run = self.ran.get() + 1;
            self.ran.set(run);
            let asked = self.queue.Signal(&self.fence, run).and_then(|()| self.fence.SetEventOnCompletion(run, event));
            let ended = (0..30).any(|_| {
                WaitForSingleObject(event, 1_000);
                self.fence.GetCompletedValue() >= run || self.device.GetDeviceRemovedReason().is_err()
            });
            if !ended {
                // The card may still use all of it: nothing is let go before the process ends.
                eprintln!("the card is not known to have finished the list after 30 s ({asked:?})");
                std::process::exit(101);
            }
            CloseHandle(event).unwrap();
            self.device.GetDeviceRemovedReason().expect("the device was removed");
            asked.unwrap();
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data)).unwrap();
            let got = std::slice::from_raw_parts(data.cast::<u8>(), bytes as usize).to_vec();
            back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            got
        }
    }

    /// Builds or updates a structure of `inputs` in `to`, from `from` for an update, and gives its
    /// compacted size where the flags let the card be asked.
    fn build(&self, inputs: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS, from: u64, to: u64) -> u64 {
        let info = self.sizes(&inputs);
        let scratch = info.ScratchDataSizeInBytes.max(info.UpdateScratchDataSizeInBytes).max(256);
        let scratch = self.buffer(D3D12_HEAP_TYPE_DEFAULT, scratch, D3D12_RESOURCE_STATE_COMMON);
        let got = self.run(8, |list, out| {
            // SAFETY: inputs and buffers alive until the list has run.
            unsafe {
                let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: to,
                    Inputs: inputs,
                    SourceAccelerationStructureData: from,
                    ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
                };
                let size = [D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                    DestBuffer: out.GetGPUVirtualAddress(),
                    InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
                }];
                let asks = inputs.Flags.0 as u32 & ALLOW_COMPACTION != 0;
                list.BuildRaytracingAccelerationStructure(&desc, asks.then_some(&size[..]));
                list.ResourceBarrier(&[uav_barrier()]);
            }
        });
        u64::from_le_bytes(got.try_into().unwrap())
    }

    fn sizes(
        &self,
        inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS,
    ) -> D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO {
        let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        // SAFETY: inputs whose descriptions live through the call.
        unsafe { self.device.GetRaytracingAccelerationStructurePrebuildInfo(inputs, &mut info) };
        info
    }

    /// What each ray hits in the bottom level at `bottom`.
    fn trace(&self, bottom: u64) -> Vec<Option<(u32, f32)>> {
        let mut instance = D3D12_RAYTRACING_INSTANCE_DESC {
            Transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            AccelerationStructure: bottom,
            ..Default::default()
        };
        instance._bitfield1 = 0xff << 24;
        let instances = self.filled(&[instance]);
        // SAFETY: a live buffer.
        let inputs = host_inputs(true, 0, 1, &[], unsafe { instances.GetGPUVirtualAddress() });
        let top = self.structure(self.sizes(&inputs).ResultDataMaxSizeInBytes);
        // SAFETY: a live buffer.
        let top_gpu = unsafe { top.GetGPUVirtualAddress() };
        self.build(inputs, 0, top_gpu);
        let got = self.run(HITS, |list, out| {
            // SAFETY: the pipeline's own root signature and live buffers.
            unsafe {
                list.SetComputeRootSignature(&self.root);
                list.SetPipelineState(&self.rays);
                list.SetComputeRootShaderResourceView(0, top_gpu);
                list.SetComputeRootUnorderedAccessView(1, out.GetGPUVirtualAddress());
                list.Dispatch(TRIANGLES / 64, 1, 1);
            }
        });
        let word = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        got.chunks_exact(8)
            .map(|h| (word(&h[..4]) != u32::MAX).then(|| (word(&h[..4]), f32::from_bits(word(&h[4..])))))
            .collect()
    }
}

/// The same triangles hit, at the same distances but for the rounding of one more or less step.
fn same(got: &[Option<(u32, f32)>], want: &[Option<(u32, f32)>], what: &str) {
    assert_eq!(got.len(), want.len());
    for (ray, (got, want)) in got.iter().zip(want).enumerate() {
        let alike = match (got, want) {
            (Some(a), Some(b)) => a.0 == b.0 && (a.1 - b.1).abs() < 1e-3,
            (None, None) => true,
            _ => false,
        };
        assert!(alike, "{what}, ray {ray}: {got:?}, not {want:?}");
    }
}

/// What the debug layer has said since the last ask, of the severity of a warning or worse.
fn said(messages: &ID3D12InfoQueue) -> Vec<String> {
    let mut found = Vec::new();
    // SAFETY: each message is read into words of the length the queue gave for it.
    unsafe {
        assert_eq!(messages.GetNumMessagesDiscardedByMessageCountLimit(), 0);
        for n in 0..messages.GetNumStoredMessages() {
            let mut len = 0;
            messages.GetMessage(n, None, &mut len).unwrap();
            let mut words = vec![0u64; len.div_ceil(8)];
            let message = words.as_mut_ptr().cast::<D3D12_MESSAGE>();
            messages.GetMessage(n, Some(message), &mut len).unwrap();
            let message = &*message;
            if message.Severity.0 <= D3D12_MESSAGE_SEVERITY_WARNING.0 {
                let text = std::ffi::CStr::from_ptr(message.pDescription.cast()).to_string_lossy();
                found.push(format!("D3D12 ID {}: {text}", message.ID.0));
            }
        }
        messages.ClearStoredMessages();
    }
    found
}

/// A message without the addresses in it.
fn without_addresses(message: &str) -> String {
    let mut parts = message.split("0x");
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |text, part| text + "0x" + part.trim_start_matches(|c: char| c.is_ascii_hexdigit()))
}

/// Built and compacted with the flag, updated with and without it in place and into other memory.
#[test]
#[ignore = "requires a ray tracing card of tier 1.1 and Windows Graphics Tools; in a process of its own"]
fn updates_without_the_flag_of_a_compacted_structure_are_hit_as_full_builds_on_the_card() {
    const NAME: &str = "updates_without_the_flag_of_a_compacted_structure_are_hit_as_full_builds_on_the_card";
    crate::host::alone_in_process::alone(module_path!(), NAME, &[("LARP_D3D12_DEBUG", "1")], on_card);
}

fn on_card() {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4};
    assert!(larp_core::switch::on("LARP_D3D12_DEBUG"));
    let mut made: Option<ID3D12Device5> = None;
    // SAFETY: plain creation, with the layer on before the process has a device.
    let (device, adapter) = unsafe {
        let mut layer: Option<ID3D12Debug> = None;
        D3D12GetDebugInterface(&mut layer).expect("Windows Graphics Tools");
        layer.unwrap().EnableDebugLayer();
        D3D12CreateDevice(None, windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0, &mut made).unwrap();
        let device = made.unwrap();
        let factory: IDXGIFactory4 = CreateDXGIFactory1().unwrap();
        let adapter = factory.EnumAdapterByLuid::<IDXGIAdapter1>(device.GetAdapterLuid()).unwrap().GetDesc1().unwrap();
        (device, adapter)
    };
    let base: ID3D12Device = device.cast().unwrap();
    assert!(crate::host::raytracing_tier(&base) >= Some(D3D12_RAYTRACING_TIER_1_1.0), "no inline rays");
    let messages: ID3D12InfoQueue = device.cast().expect("the debug layer is on");
    // SAFETY: what the message queue keeps, for this process.
    unsafe { messages.SetMessageCountLimit(u64::MAX).unwrap() };

    let view = |kind| D3D12_ROOT_PARAMETER {
        ParameterType: kind,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let params = [view(D3D12_ROOT_PARAMETER_TYPE_SRV), view(D3D12_ROOT_PARAMETER_TYPE_UAV)];
    let root = crate::host::root_signature_from_params(&base, &params).unwrap();
    static RAYS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/test-rays.dxil"));
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: RAYS.as_ptr().cast(), BytecodeLength: RAYS.len() },
        ..Default::default()
    };
    // SAFETY: valid descriptions, alive through the calls.
    let card = unsafe {
        let rays = device.CreateComputePipelineState(&desc).unwrap();
        drop(std::mem::ManuallyDrop::into_inner(desc.pRootSignature));
        let direct = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() };
        let queue = device.CreateCommandQueue(&direct).unwrap();
        let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        Card { device, queue, fence, ran: Default::default(), root, rays }
    };

    let shapes: Vec<f32> = (0..PHASES).flat_map(|p| (0..TRIANGLES).flat_map(move |i| triangle(i, p))).collect();
    let vertices = card.filled(&shapes);
    // SAFETY: a live buffer.
    let vertices_gpu = unsafe { vertices.GetGPUVirtualAddress() };
    let geometry: Vec<_> = (0..u64::from(PHASES))
        .map(|phase| {
            [D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                        VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                        VertexCount: TRIANGLES * 3,
                        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                            StartAddress: vertices_gpu + phase * VERTICES,
                            StrideInBytes: 12,
                        },
                        ..Default::default()
                    },
                },
            }]
        })
        .collect();
    let of = |phase: u32, flags: u32| host_inputs(false, flags, 1, &geometry[phase as usize], 0);
    let gpu = |r: &ID3D12Resource| {
        // SAFETY: a live buffer.
        unsafe { r.GetGPUVirtualAddress() }
    };
    let both = ALLOW_UPDATE | ALLOW_COMPACTION;
    let full = |phase: u32| {
        let made = card.structure(card.sizes(&of(phase, both)).ResultDataMaxSizeInBytes);
        let compacted = card.build(of(phase, both), 0, gpu(&made));
        (made, compacted)
    };

    // Built and compacted as the title does.
    let (first, bytes) = full(0);
    let most = card.sizes(&of(0, both)).ResultDataMaxSizeInBytes;
    assert!(bytes > 0 && bytes <= most, "{bytes} of {most}");
    let copies = [(); 2].map(|()| card.structure(bytes));
    card.run(8, |list, _| {
        for copy in &copies {
            // SAFETY: a structure built with the flag, and as many bytes as the card asked for.
            unsafe {
                list.CopyRaytracingAccelerationStructure(
                    gpu(copy),
                    gpu(&first),
                    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT,
                );
                list.ResourceBarrier(&[uav_barrier()]);
            }
        }
    });
    drop(first);
    let wanted = |phase: u32| -> Vec<_> { (0..TRIANGLES).map(|i| expected(i, phase)).collect() };
    for copy in &copies {
        same(&card.trace(gpu(copy)), &wanted(0), "compacted");
    }
    let silent = |when: &str| {
        let heard = said(&messages);
        assert!(heard.is_empty(), "the debug layer, {when}: {heard:#?}");
    };
    silent("before the updates");

    // The flags each update gets with the switch off, as the title gives them, and on.
    let mut on_card = [both; 2];
    let others = [(); 2].map(|()| card.structure(bytes));
    let mut at = [gpu(&copies[0]), gpu(&copies[1])];
    let mut all = Vec::new();
    for phase in 1..PHASES {
        let (built, _) = full(phase);
        let built = card.trace(gpu(&built));
        same(&built, &wanted(phase), "a full build");
        silent("a full build");
        let heard = [false, true].map(|without| {
            let way = usize::from(without);
            let flags = card_flags(both | 0x20, false, false, Some(on_card[way]), without);
            assert_eq!(flags, if without { ALLOW_UPDATE | 0x20 } else { both | 0x20 });
            // In place, but for the fourth, which goes to other memory.
            let to = if phase == 4 { gpu(&others[way]) } else { at[way] };
            card.build(of(phase, flags), at[way], to);
            let heard = said(&messages);
            (at[way], on_card[way]) = (to, flags & !0x20);
            let updated = card.trace(to);
            silent("the rays");
            same(&updated, &built, if without { "an update without the flag" } else { "the title's update" });
            let hits = updated.iter().flatten().count();
            assert!(hits > 100 && (phase % 2 == 0 || hits < TRIANGLES as usize), "{hits} hits in shape {phase}");
            heard
        });
        let [title, without] = heard.each_ref().map(|way| way.iter().map(|m| without_addresses(m)).collect::<Vec<_>>());
        assert_eq!(title, without, "the debug layer tells the two ways apart in shape {phase}: {heard:#?}");
        assert!(title.iter().all(|m| m.starts_with("D3D12 ID 1158:")), "the debug layer: {heard:#?}");
        all.push(heard);
    }
    // The layer was listening: it has something to say of a buffer without a byte.
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let empty = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut none: Option<ID3D12Resource> = None;
    // SAFETY: a description the runtime refuses.
    let refused = unsafe {
        let state = D3D12_RESOURCE_STATE_COMMON;
        card.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &empty, state, None, &mut none)
    };
    assert!(refused.is_err() && !said(&messages).is_empty(), "the debug layer does not listen");
    let (driver, name) = (
        // SAFETY: a plain query.
        unsafe {
            CreateDXGIFactory1::<IDXGIFactory4>()
                .and_then(|f| f.EnumAdapterByLuid::<IDXGIAdapter1>(card.device.GetAdapterLuid()))
                .and_then(|a| a.CheckInterfaceSupport(&windows::Win32::Graphics::Dxgi::IDXGIDevice::IID))
        },
        String::from_utf16_lossy(&adapter.Description),
    );
    let name = name.trim_end_matches('\0');
    eprintln!(
        "{name}, driver {driver:x?}: {} updates each way hit as full builds; a full build takes {most} bytes, \
         compacted {bytes}; the debug layer, the title's flags first: {all:#?}",
        PHASES - 1
    );
}
