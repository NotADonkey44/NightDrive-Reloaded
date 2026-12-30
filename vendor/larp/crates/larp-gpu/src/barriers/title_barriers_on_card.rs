//! Whether the title's barriers hold back, on a real card, what stands behind them.
//!
//! A shader stores behind a long loop, and right behind it a copy reads what it stored or a dispatch
//! takes its arguments from it. The bytes tell who came first. A card that was idle may order the
//! two for some seconds with nothing between them. So each case is tried, in turn with the same two
//! with nothing between, until those came in the wrong order 24 times. A card that does not get
//! there says nothing about the barriers, and the test fails as inconclusive.
//! No copy out of a texture came too early with nothing between. A copy of a buffer shows for it
//! that the card changes the order of the two at that time.
//! With `LARP_D3D12_DEBUG=1` the debug layer's messages fail it too.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT;
use windows::core::{Interface, s};

use super::*;
use crate::host::{Host, compile, host, wait_test_support};
use crate::hostmem::Pool;

const SIZE: u64 = 64 << 10;

const SHADERS: &str = r#"
#define ROOT "UAV(u0), RootConstants(num32BitConstants=1, b0), DescriptorTable(UAV(u1))"
RWByteAddressBuffer object : register(u0);
RWTexture2D<uint> image : register(u1);
cbuffer Turn : register(b0) { uint steps; };
uint4 walked() {
    // Each step needs the one before it. A word that is not 0 never becomes 0.
    uint word = steps;
    [loop] for (uint i = 0; i < steps; ++i) { word ^= word << 13; word ^= word >> 17; word ^= word << 5; }
    return uint4(word == 0 ? 0 : 1, 1, 1, word);
}
[RootSignature(ROOT)] [numthreads(1, 1, 1)] void late() { object.Store4(0, walked()); }
[RootSignature(ROOT)] [numthreads(1, 1, 1)] void late_image() {
    uint4 words = walked();
    [unroll] for (uint i = 0; i < 4; ++i) image[uint2(i, 0)] = words[i];
}
[RootSignature(ROOT)] [numthreads(1, 1, 1)] void mark() { object.Store(0, steps); }
"#;

/// What stands behind the store of a dispatch's arguments and a word.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Behind {
    /// A copy of them.
    Copy,
    /// The dispatch, which marks that it ran.
    Dispatch,
    /// A copy of them into a texture.
    CopyIntoTexture,
    /// A copy of them out of a texture: the store is to that.
    CopyOutOfTexture,
}

struct Rig<'a> {
    host: &'a Host,
    queue: ID3D12CommandQueue,
    root: ID3D12RootSignature,
    late: ID3D12PipelineState,
    late_image: ID3D12PipelineState,
    mark: ID3D12PipelineState,
    signature: ID3D12CommandSignature,
    object: ID3D12Resource,
    marked: ID3D12Resource,
    /// In the common layout between the lists.
    image: ID3D12Resource,
    images: ID3D12DescriptorHeap,
    zeros: ID3D12Resource,
    back: (ID3D12Resource, *const [u32; 4]),
    turn: u32,
}

impl<'a> Rig<'a> {
    fn new(host: &'a Host, image: ID3D12Resource) -> Self {
        let device = &host.device;
        let codes = [s!("late"), s!("late_image"), s!("mark")]
            .map(|entry| compile(SHADERS, entry, s!("cs_5_1")).unwrap());
        // SAFETY: plain creations on the live device; every description and code lives through its
        // call, and the readback buffer stays mapped with the rig.
        unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &codes[0]).unwrap();
            let [late, late_image, mark] = codes.each_ref().map(|code| {
                let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                };
                let made = device.CreateComputePipelineState::<ID3D12PipelineState>(&desc);
                std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
                made.unwrap()
            });
            let argument =
                D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default() };
            let mut signature: Option<ID3D12CommandSignature> = None;
            device
                .CreateCommandSignature(
                    &D3D12_COMMAND_SIGNATURE_DESC {
                        ByteStride: 12,
                        NumArgumentDescs: 1,
                        pArgumentDescs: &argument,
                        NodeMask: 0,
                    },
                    None,
                    &mut signature,
                )
                .unwrap();
            let images: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .unwrap();
            let view = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_UINT,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            device.CreateUnorderedAccessView(&image, None, Some(&view), images.GetCPUDescriptorHandleForHeapStart());
            let back = host.read_back_buffer(Pool::Copies, SIZE).unwrap();
            let mut seen = std::ptr::null_mut();
            back.Map(0, None, Some(&mut seen)).unwrap();
            let zeros = host.upload_buffer(Pool::Upload, SIZE).unwrap();
            zeros.1.write_bytes(0, 16);
            Self {
                host,
                queue: device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .unwrap(),
                root,
                late,
                late_image,
                mark,
                signature: signature.unwrap(),
                object: host.uav_buffer(Pool::Copies, SIZE).unwrap(),
                marked: host.uav_buffer(Pool::Copies, SIZE).unwrap(),
                image,
                images,
                zeros: zeros.0,
                back: (back, seen.cast_const().cast()),
                turn: 0,
            }
        }
    }

    /// Records a list and runs it to its end.
    fn run(&self, record: impl FnOnce(&HostList)) {
        let list = self.host.new_list().unwrap();
        record(&list);
        list.close();
        // SAFETY: a closed list, which lives with its resources through the wait, as the fence does.
        unsafe {
            let done: ID3D12Fence = self.host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            self.queue.ExecuteCommandLists(&[list.list.cast().ok()]);
            self.queue.Signal(&done, 1).unwrap();
            let start = std::time::Instant::now();
            while done.GetCompletedValue() == 0 {
                assert!(start.elapsed().as_secs() < 30, "the list did not run");
                std::thread::yield_now();
            }
            self.host.device.GetDeviceRemovedReason().unwrap();
        }
    }

    /// Copies the 16 bytes from `buffer` into the texture, or the other way.
    fn copy_image(&self, list: &HostList, buffer: &ID3D12Resource, into: bool) {
        // SAFETY (all of it): an open list, and four texels and their bytes inside live resources.
        // The locations borrow those.
        let bytes = D3D12_TEXTURE_COPY_LOCATION {
            pResource: unsafe { std::mem::transmute_copy(buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R32_UINT,
                        Width: 4,
                        Height: 1,
                        Depth: 1,
                        RowPitch: 256,
                    },
                },
            },
        };
        let texels = D3D12_TEXTURE_COPY_LOCATION {
            pResource: unsafe { std::mem::transmute_copy(&self.image) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let (to, from) = if into { (&texels, &bytes) } else { (&bytes, &texels) };
        let part = D3D12_BOX { left: 0, top: 0, front: 0, right: 4, bottom: 1, back: 1 };
        unsafe { list.list.CopyTextureRegion(to, 0, 0, 0, from, Some(&part)) };
    }

    /// `ahead`, the late store, `between`, what stands `behind`, and `after`: whether the store came last.
    fn early(&mut self, behind: Behind, [ahead, between, after]: [&dyn Fn(&HostList); 3]) -> bool {
        self.turn += 1;
        let steps = 800_000 + self.turn;
        // SAFETY (all of them): open lists, and ranges inside live buffers.
        let copy = |list: &HostList, to: &ID3D12Resource, from: &ID3D12Resource| unsafe {
            list.list.CopyBufferRegion(to, 0, from, 0, 16);
        };
        let bind = |list: &HostList, shader: &ID3D12PipelineState, buffer: &ID3D12Resource| unsafe {
            list.list.SetComputeRootSignature(&self.root);
            list.list.SetPipelineState(shader);
            list.list.SetComputeRootUnorderedAccessView(0, buffer.GetGPUVirtualAddress());
            list.list.SetComputeRoot32BitConstants(1, 1, std::ptr::from_ref(&steps).cast(), 0);
            list.list.SetDescriptorHeaps(&[Some(self.images.clone())]);
            list.list.SetComputeRootDescriptorTable(2, self.images.GetGPUDescriptorHandleForHeapStart());
        };
        self.run(|list| {
            copy(list, &self.object, &self.zeros);
            copy(list, &self.marked, &self.zeros);
            self.copy_image(list, &self.zeros, true);
        });
        self.run(|list| {
            ahead(list);
            bind(list, if behind == Behind::CopyOutOfTexture { &self.late_image } else { &self.late }, &self.object);
            unsafe { list.list.Dispatch(1, 1, 1) };
            between(list);
            match behind {
                Behind::CopyIntoTexture => self.copy_image(list, &self.object, true),
                Behind::CopyOutOfTexture => self.copy_image(list, &self.back.0, false),
                Behind::Copy => copy(list, &self.back.0, &self.object),
                Behind::Dispatch => {
                    bind(list, &self.mark, &self.marked);
                    unsafe { list.list.ExecuteIndirect(&self.signature, 1, &self.object, 0, None, 0) };
                }
            }
            after(list);
        });
        match behind {
            Behind::Dispatch => self.run(|list| copy(list, &self.back.0, &self.marked)),
            Behind::CopyIntoTexture => self.run(|list| self.copy_image(list, &self.back.0, false)),
            _ => {}
        }
        // SAFETY: the mapped readback buffer; the card is done with it.
        let seen = unsafe { self.back.1.read_volatile() };
        match behind {
            Behind::Copy | Behind::CopyIntoTexture | Behind::CopyOutOfTexture => {
                let word = (0..steps).fold(steps, |mut word, _| {
                    word ^= word << 13;
                    word ^= word >> 17;
                    word ^ (word << 5)
                });
                seen != [1, 1, 1, word]
            }
            Behind::Dispatch => seen[0] != steps,
        }
    }
}

#[test]
#[ignore = "requires a hardware D3D12 adapter with enhanced barriers"]
fn the_titles_barriers_hold_back_what_follows_on_hardware() {
    const NAME: &str = "the_titles_barriers_hold_back_what_follows_on_hardware";
    crate::host::alone_in_process::alone(module_path!(), NAME, &[], barriers_hold);
}

/// Wrong orders with nothing between that a case needs before it says anything.
const REQUIRED_CONTROL: u32 = 24;

/// A quiet control cannot distinguish a working wait from an idle card that
/// happened to execute the two operations in order without one.
fn case_failure(early: u32, without: u32) -> Option<&'static str> {
    if early != 0 {
        Some("too early")
    } else if without < REQUIRED_CONTROL {
        Some("INCONCLUSIVE: with nothing between, the card kept the order")
    } else {
        None
    }
}

#[test]
fn no_barrier_control_must_be_sensitive_before_a_case_passes() {
    for without in 0..REQUIRED_CONTROL {
        assert!(case_failure(0, without).unwrap().starts_with("INCONCLUSIVE"));
        assert_eq!(case_failure(1, without), Some("too early"));
    }
    assert_eq!(case_failure(0, REQUIRED_CONTROL), None);
    assert_eq!(case_failure(0, REQUIRED_CONTROL + 1), None);
    assert_eq!(case_failure(1, REQUIRED_CONTROL), Some("too early"));
}

fn barriers_hold() {
    let Some(host) = host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    let debug = scope_hardware_test::Callback::strict(host);
    let (image, texture, _image_held) = scope_hardware_test::texture_that_shaders_write();
    let mut rig = Rig::new(host, texture);
    let (depth, _held) = scope_hardware_test::depth_that_shaders_write();
    // A call of the title's: entries of buffers and of textures.
    let call = |list: &HostList, buffers: &[Global], textures: &[TextureRecord]| {
        let buffers: Vec<_> = buffers
            .iter()
            .map(|g| BufferRecord { sync: g.sync, access: g.access, resource: 0, offset: 0, size: u64::MAX })
            .collect();
        let groups = [
            Group { kind: GROUP_TEXTURE, count: textures.len() as u32, records: textures.as_ptr().cast() },
            Group { kind: GROUP_BUFFER, count: buffers.len() as u32, records: buffers.as_ptr().cast() },
        ];
        let from = usize::from(textures.is_empty());
        let to = 1 + usize::from(!buffers.is_empty());
        title_groups(list, (to - from) as u32, groups[from..to].as_ptr().cast());
    };
    let entry = |resource: usize, from: (u32, u32, u32), to: (u32, u32, u32)| TextureRecord {
        sync: [from.0, to.0],
        access: [from.1, to.1],
        layout: [from.2, to.2],
        resource,
        sub: WHOLE,
        flags: 0,
        _pad: 0,
    };
    let common = (SYNC_ALL, ACCESS_COMMON, LAYOUT_COMMON);
    let shaders = (SYNC_COMPUTE_SHADING, ACCESS_UNORDERED_ACCESS, LAYOUT_UNORDERED_ACCESS);
    let source = (SYNC_COPY, ACCESS_COPY_SOURCE, LAYOUT_COPY_SOURCE);
    let dest = (SYNC_COPY, ACCESS_COPY_DEST, LAYOUT_COPY_DEST);
    // The depth texture on its way to the shaders names no access, and is taken back behind the call.
    let draws = (SYNC_DEPTH_STENCIL, ACCESS_DEPTH_STENCIL_WRITE, LAYOUT_DEPTH_STENCIL_WRITE);
    let given = entry(depth, draws, shaders);
    let taken_back = |list: &HostList| call(list, &[], &[entry(depth, shaders, draws)]);

    let written =
        |sync, access| Global { sync: [SYNC_COMPUTE_SHADING, sync], access: [ACCESS_UNORDERED_ACCESS, access] };
    let any = |sync, access| Global { sync: [SYNC_ALL, sync], access: [ACCESS_COMMON, access] };
    let (to_copy, to_dispatch) = ((SYNC_COPY, ACCESS_COPY_SOURCE), (SYNC_EXECUTE_INDIRECT, ACCESS_INDIRECT_ARGUMENT));
    let stored = written(SYNC_COPY, ACCESS_COPY_SOURCE);
    let nothing: &dyn Fn(&HostList) = &|_| {};
    let mut cases: Vec<(Behind, &str, [Box<dyn Fn(&HostList) + '_>; 3])> = Vec::new();
    for (behind, (sync, access)) in [(Behind::Copy, to_copy), (Behind::Dispatch, to_dispatch)] {
        cases.push((behind, "written by a shader", [
            Box::new(nothing), Box::new(move |list| call(list, &[written(sync, access)], &[])), Box::new(nothing),
        ]));
        cases.push((behind, "out of the common state", [
            Box::new(nothing), Box::new(move |list| call(list, &[any(sync, access)], &[])), Box::new(nothing),
        ]));
        cases.push((behind, "written by a shader, beside a depth texture that shaders write next", [
            Box::new(nothing),
            Box::new(move |list| call(list, &[written(sync, access)], &[given])),
            Box::new(taken_back),
        ]));
    }
    cases.push((Behind::CopyIntoTexture, "written by a shader, beside that depth texture", [
        Box::new(nothing),
        Box::new(move |list| call(list, &[stored], &[entry(image, common, dest), given])),
        Box::new(move |list| call(list, &[], &[entry(image, dest, common), entry(depth, shaders, draws)])),
    ]));
    cases.push((Behind::CopyOutOfTexture, "written by a shader, beside that depth texture", [
        Box::new(move |list| call(list, &[], &[entry(image, common, shaders)])),
        Box::new(move |list| call(list, &[], &[entry(image, shaders, source), given])),
        Box::new(move |list| call(list, &[], &[entry(image, source, common), entry(depth, shaders, draws)])),
    ]));
    let mut failed = Vec::new();
    for (behind, name, [ahead, between, after]) in &cases {
        // (Nothing between is no choice for a texture that has to change its layout.)
        let control = if *behind == Behind::CopyOutOfTexture { Behind::Copy } else { *behind };
        let (mut tries, mut without, mut early) = (0, 0, 0);
        while tries < 1000 && without < REQUIRED_CONTROL {
            tries += 1;
            without += u32::from(rig.early(control, [nothing; 3]));
            early += u32::from(rig.early(*behind, [&**ahead, &**between, &**after]));
        }
        eprintln!("{behind:?}, {name}: {early} of {tries} too early; with nothing between {without} ({control:?})");
        if let Some(reason) = case_failure(early, without) {
            failed.push((reason, behind, name));
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
    if let Some(debug) = &debug {
        debug.assert_no_warnings();
    }
}
