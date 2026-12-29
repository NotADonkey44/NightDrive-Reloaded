//! Whether the layer's waits hold back, on a real card, what follows them.
//!
//! Each turn sends two pieces of work that touch the same memory: one that gets to it late, behind
//! a long loop or a large copy, and one that would be there at once. The bytes tell who came first.
//! A card that was idle may order the two for some seconds with nothing between them. So a round
//! counts only if the same two with nothing between came in the wrong order right before it.
//! With `LARP_D3D12_DEBUG=1` the debug layer's messages fail it too.

use super::*;
use crate::barriers::{Wait, global_compute_read, record_global, wait};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT;

/// Bytes of the buffer and of a copy that takes long enough to be overtaken, and the side of the
/// texture.
const SIZE: u64 = 64 << 10;
const LARGE: u64 = 128 << 20;
const SIDE: u32 = 64;

const SHADERS: &str = r#"
#define ROOT "UAV(u0), SRV(t0), UAV(u1), RootConstants(num32BitConstants=2, b0), DescriptorTable(UAV(u2), SRV(t1))"
RWByteAddressBuffer object : register(u0);
ByteAddressBuffer read : register(t0);
RWByteAddressBuffer result : register(u1);
RWTexture2D<uint> image : register(u2);
Texture2D<uint> shown : register(t1);
cbuffer Turn : register(b0) { uint steps; uint tail; };
// Each step needs the one before it.
uint walk() {
    uint word = steps;
    [loop] for (uint i = 0; i < steps; ++i) { word ^= word << 13; word ^= word >> 17; word ^= word << 5; }
    return word;
}
[RootSignature(ROOT)] [numthreads(1, 1, 1)] void late_store() {
    uint word = walk();
    object.Store(0, word);
    object.Store(tail, ~word);
}
[RootSignature(ROOT)] [numthreads(1, 1, 1)] void load() {
    result.Store2(0, uint2(read.Load(0), read.Load(tail)));
}
// The title's exposure histograms: one group clears the bins, 15 groups add into them.
[RootSignature(ROOT)] [numthreads(256, 1, 1)] void late_clear(uint bin : SV_GroupIndex) {
    uint word = walk();
    object.Store(bin * 4, word == steps ? 0 : tail);
}
[RootSignature(ROOT)] [numthreads(256, 1, 1)] void add(uint bin : SV_GroupIndex) {
    object.InterlockedAdd(bin * 4, 1);
}
[RootSignature(ROOT)] [numthreads(1, 1, 1)] void late_draw() {
    uint word = walk();
    image[uint2(0, 0)] = word;
    image[uint2(63, 63)] = ~word;
}
[RootSignature(ROOT)] [numthreads(1, 1, 1)] void look() {
    result.Store2(0, uint2(shown.Load(int3(0, 0, 0)), shown.Load(int3(63, 63, 0))));
}
"#;

const LATE_STORE: usize = 0;
const LOAD: usize = 1;
const LATE_DRAW: usize = 2;
const LOOK: usize = 3;
const LATE_CLEAR: usize = 4;
const ADD: usize = 5;

/// What `late_store` and `late_draw` leave for `steps`, with its complement.
fn walked(steps: u32) -> [u32; 2] {
    let word = (0..steps).fold(steps, |mut word, _| {
        word ^= word << 13;
        word ^= word >> 17;
        word ^ (word << 5)
    });
    [word, !word]
}

/// The two pieces of work, the late one first.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Meet {
    /// A shader stores to a buffer, a copy reads it.
    StoreCopy,
    /// A shader stores to a buffer, a shader reads it.
    StoreLoad,
    /// The same, the second in the next list of the call.
    StoreLoadNext,
    /// A large copy writes a buffer, a shader reads it.
    CopyLoad,
    /// A shader stores to a texture, a shader reads it.
    DrawLook,
}

struct Rig<'a> {
    host: &'a Host,
    queue: ID3D12CommandQueue,
    root: ID3D12RootSignature,
    shaders: [ID3D12PipelineState; 6],
    object: ID3D12Resource,
    result: ID3D12Resource,
    large: [ID3D12Resource; 2],
    texture: ID3D12Resource,
    views: ID3D12DescriptorHeap,
    upload: (ID3D12Resource, *mut u32),
    back: (ID3D12Resource, *const u32),
    turn: u32,
}

impl<'a> Rig<'a> {
    fn new(host: &'a Host) -> Self {
        let device = &host.device;
        let codes = [
            windows::core::s!("late_store"),
            windows::core::s!("load"),
            windows::core::s!("late_draw"),
            windows::core::s!("look"),
            windows::core::s!("late_clear"),
            windows::core::s!("add"),
        ]
        .map(|entry| compile(SHADERS, entry, windows::core::s!("cs_5_1")).unwrap());
        // SAFETY: plain creations on the live device; every description and code lives through its
        // call, the views lie inside the heap, and the readback buffer stays mapped with the rig.
        unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &codes[0]).unwrap();
            let shaders = codes.each_ref().map(|code| {
                let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                };
                let made = device.CreateComputePipelineState::<ID3D12PipelineState>(&desc);
                std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
                made.unwrap()
            });
            let mut texture: Option<ID3D12Resource> = None;
            device
                .cast::<ID3D12Device10>()
                .unwrap()
                .CreateCommittedResource3(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC1 {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: SIDE.into(),
                        Height: SIDE,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: DXGI_FORMAT_R32_UINT,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                        ..Default::default()
                    },
                    D3D12_BARRIER_LAYOUT_COMMON,
                    None,
                    None,
                    None,
                    &mut texture,
                )
                .unwrap();
            let texture = texture.unwrap();
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 2,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    ..Default::default()
                })
                .unwrap();
            let mut at = views.GetCPUDescriptorHandleForHeapStart();
            device.CreateUnorderedAccessView(&texture, None, None, at);
            at.ptr += device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            device.CreateShaderResourceView(&texture, None, at);
            let back = host.read_back_buffer(Pool::Copies, SIZE).unwrap();
            let mut seen = std::ptr::null_mut();
            back.Map(0, None, Some(&mut seen)).unwrap();
            let upload = host.upload_buffer(Pool::Upload, SIZE).unwrap();
            let buffer = |size| host.uav_buffer(Pool::Copies, size).unwrap();
            Self {
                host,
                queue: device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .unwrap(),
                root,
                shaders,
                object: buffer(SIZE),
                result: buffer(SIZE),
                large: [buffer(LARGE), buffer(LARGE)],
                texture,
                views,
                upload: (upload.0, upload.1.cast()),
                back: (back, seen.cast_const().cast()),
                turn: 0,
            }
        }
    }

    fn list(&self) -> HostList {
        self.host.new_list().unwrap()
    }

    /// Runs the closed `lists` in one call, to their end.
    fn run(&self, lists: &[Option<ID3D12CommandList>]) {
        // SAFETY: closed lists, which live with their resources through the wait, as the fence does.
        unsafe {
            let done: ID3D12Fence = self.host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            self.queue.ExecuteCommandLists(lists);
            self.queue.Signal(&done, 1).unwrap();
            let start = std::time::Instant::now();
            while done.GetCompletedValue() == 0 {
                assert!(start.elapsed().as_secs() < 30, "the lists did not run");
                std::thread::yield_now();
            }
            self.host.device.GetDeviceRemovedReason().unwrap();
        }
    }

    fn run_one(&self, list: &HostList) {
        list.close();
        self.run(&[Some(list.list.cast().unwrap())]);
    }

    /// One dispatch of `shader` over `object`, whose last word is at `tail`.
    fn dispatch(&self, list: &HostList, shader: usize, object: &ID3D12Resource, tail: u64, steps: u32) {
        self.dispatch_groups(list, shader, object, tail, steps, 1);
    }

    fn dispatch_groups(&self, list: &HostList, shader: usize, object: &ID3D12Resource, tail: u64, steps: u32, groups: u32) {
        // SAFETY: an open list; every buffer, view and pipeline outlives the wait for it.
        unsafe {
            let list = &list.list;
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(&self.shaders[shader]);
            list.SetComputeRootUnorderedAccessView(0, object.GetGPUVirtualAddress());
            list.SetComputeRootShaderResourceView(1, object.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(2, self.result.GetGPUVirtualAddress());
            list.SetComputeRoot32BitConstants(3, 2, [steps, tail as u32].as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(4, self.views.GetGPUDescriptorHandleForHeapStart());
            list.Dispatch(groups, 1, 1);
        }
    }

    /// Writes `words` to `to` at 0 and `tail`, in a call of its own.
    fn put(&self, to: &ID3D12Resource, tail: u64, words: [u32; 2]) {
        let list = self.list();
        // SAFETY: a mapped buffer the card is done with, an open list, ranges inside live buffers.
        unsafe {
            self.upload.1.cast::<[u32; 2]>().write(words);
            list.list.CopyBufferRegion(to, 0, &self.upload.0, 0, 4);
            list.list.CopyBufferRegion(to, tail, &self.upload.0, 4, 4);
        }
        self.run_one(&list);
    }

    /// Records the copy of the words of `from` at 0 and `tail` to the CPU.
    fn take(&self, list: &HostList, from: &ID3D12Resource, at: u64, tail: u64) {
        // SAFETY: an open list, ranges inside live buffers.
        unsafe {
            list.list.CopyBufferRegion(&self.back.0, 0, from, at, 4);
            list.list.CopyBufferRegion(&self.back.0, 4, from, at + tail, 4);
        }
    }

    fn taken(&self) -> [u32; 2] {
        // SAFETY: the mapped readback buffer; the card is done with it.
        unsafe { self.back.1.cast::<[u32; 2]>().read_volatile() }
    }

    /// The words of `from` at `at` and `at + tail`, taken in a call of its own.
    fn look_at(&self, from: &ID3D12Resource, at: u64, tail: u64) -> [u32; 2] {
        let list = self.list();
        self.take(&list, from, at, tail);
        self.run_one(&list);
        self.taken()
    }

    /// Another number of steps than any turn before, and what a late shader leaves for it.
    fn next(&mut self) -> (u32, [u32; 2]) {
        self.turn += 1;
        let steps = 800_000 + self.turn;
        (steps, walked(steps))
    }

    /// The two pieces of `meet` with `between` recorded between them: whether they came in the wrong order.
    fn wrong(&mut self, meet: Meet, between: &dyn Fn(&HostList)) -> bool {
        let (steps, stored) = self.next();
        let list = self.list();
        let tail = if meet == Meet::CopyLoad { LARGE - 4 } else { SIZE - 4 };
        match meet {
            Meet::StoreCopy | Meet::StoreLoad | Meet::StoreLoadNext => {
                self.put(&self.object, tail, [0; 2]);
                self.dispatch(&list, LATE_STORE, &self.object, tail, steps);
            }
            Meet::CopyLoad => {
                let [from, to] = &self.large;
                self.put(from, tail, stored);
                self.put(to, tail, [0; 2]);
                // SAFETY: an open list and two live buffers of LARGE bytes.
                unsafe { list.list.CopyBufferRegion(to, 0, from, 0, LARGE) };
            }
            Meet::DrawLook => self.dispatch(&list, LATE_DRAW, &self.object, tail, steps),
        }
        let mut lists = Vec::new();
        let list = if meet == Meet::StoreLoadNext {
            list.close();
            lists.push(list);
            self.list()
        } else {
            list
        };
        between(&list);
        match meet {
            Meet::StoreCopy => self.take(&list, &self.object, 0, tail),
            Meet::StoreLoad | Meet::StoreLoadNext => self.dispatch(&list, LOAD, &self.object, tail, steps),
            Meet::CopyLoad => self.dispatch(&list, LOAD, &self.large[1], tail, steps),
            Meet::DrawLook => self.dispatch(&list, LOOK, &self.object, tail, steps),
        }
        list.close();
        lists.push(list);
        self.run(&lists.iter().map(|l| l.list.cast().ok()).collect::<Vec<_>>());
        let seen = if meet == Meet::StoreCopy { self.taken() } else { self.look_at(&self.result, 0, 4) };
        seen != stored
    }

    /// A list's constants copied on the card ([`HostList::card_constants_at`]) behind a shader of the
    /// list that stores them: whether the copy came too early.
    fn constants_early(&mut self, shadow: &crate::shadow::Shadow) -> bool {
        const TAIL: u64 = 252;
        let (steps, stored) = self.next();
        self.put(&shadow.buffer, TAIL, [0; 2]);
        let list = self.list();
        self.dispatch(&list, LATE_STORE, &shadow.buffer, TAIL, steps);
        let (constants, at) = list.card_constants_at(shadow, shadow.span().0, TAIL + 4).expect("room for constants");
        self.run_one(&list);
        self.look_at(&constants, at, TAIL) != stored
    }

    /// A fill done on the card ([`HostList::prelude`]) behind a shader of a list sent in the same call:
    /// whether it came too early. With `None` a copy with nothing ahead of it, in the fill's place.
    fn fill_early(&mut self, shadow: Option<&std::sync::Arc<crate::shadow::Shadow>>) -> bool {
        const TAIL: u64 = 252;
        let (steps, stored) = self.next();
        let object = shadow.map_or(&self.object, |s| &s.buffer).clone();
        self.put(&object, TAIL, [0; 2]);
        let [writer, list] = [self.list(), self.list()];
        self.dispatch(&writer, LATE_STORE, &object, TAIL, steps);
        writer.close();
        let behind = if let Some(shadow) = shadow {
            list.card_fills.lock().unwrap().push((self.result.clone(), 0, shadow.clone(), 0, TAIL + 4));
            list.close();
            list.prelude(&mut PreludeNotes::default(), false, &mut FastSet::default())
        } else {
            // SAFETY: an open list, ranges inside live buffers.
            unsafe { list.list.CopyBufferRegion(&self.result, 0, &object, 0, TAIL + 4) };
            list.close();
            list.list.cast().ok()
        };
        assert!(behind.is_some(), "a list with the fill");
        self.run(&[writer.list.cast().ok(), behind]);
        self.look_at(&self.result, 0, TAIL) != stored
    }
}

#[test]
#[ignore = "requires a hardware D3D12 adapter with enhanced barriers"]
fn the_waits_of_the_layer_hold_back_what_follows_on_hardware() {
    const NAME: &str = "the_waits_of_the_layer_hold_back_what_follows_on_hardware";
    alone_in_process::alone(module_path!(), NAME, &[], waits_hold);
}

fn waits_hold() {
    let Some(host) = host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    let debug = crate::barriers::scope_hardware_test::Callback::strict(host);
    let mut rig = Rig::new(host);
    // Title memory of no resource: its constants wait for all memory. The fill's wait is for its buffer.
    static BYTES: [u8; 2 << 16] = [0; 2 << 16];
    let start = (BYTES.as_ptr() as u64).next_multiple_of(1 << 16);
    let shadow = crate::shadow::Shadow::test_owned_uav_buffer(host, start, 1 << 16).expect("a card buffer");
    fn compute_read(list: &HostList) {
        record_global(list, Some(&global_compute_read()[0]), &[]);
    }
    // The barrier ahead of the compare of the card's copies, which reads them through a shader's view.
    fn compare(list: &HostList) {
        // SAFETY: an open list; the barrier names no resource.
        unsafe { list.list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]) };
    }
    type Turn<'t> = Box<dyn Fn(&mut Rig) -> bool + 't>;
    fn ordered(meet: Meet, between: fn(&HostList)) -> Turn<'static> {
        Box::new(move |r: &mut Rig| r.wrong(meet, &between))
    }
    #[cfg_attr(not(feature = "diagnostics"), allow(unused_mut))]
    let mut ours: Vec<(&str, Meet, Turn)> = vec![
        ("before a copy on the card", Meet::StoreCopy, ordered(Meet::StoreCopy, |l| wait(l, Wait::CopyBefore))),
        ("before constants copied on the card", Meet::StoreCopy, Box::new(|r: &mut Rig| r.constants_early(&shadow))),
        ("after a copy on the card", Meet::CopyLoad, ordered(Meet::CopyLoad, |l| wait(l, Wait::CopyAfter))),
        ("before a compute read, behind a store", Meet::StoreLoad, ordered(Meet::StoreLoad, compute_read)),
        ("before a compute read, behind a copy", Meet::CopyLoad, ordered(Meet::CopyLoad, compute_read)),
        ("before a compute read of a texture", Meet::DrawLook, ordered(Meet::DrawLook, compute_read)),
        ("before the compare of card copies", Meet::StoreLoadNext, ordered(Meet::StoreLoadNext, compare)),
        ("the same in one list", Meet::StoreLoad, ordered(Meet::StoreLoad, compare)),
    ];
    #[cfg(feature = "diagnostics")]
    ours.push(("before the dump's copies", Meet::StoreCopy, ordered(Meet::StoreCopy, |l| wait(l, Wait::Dump))));
    let mut failed = Vec::new();
    let mut count = |rig: &mut Rig, name: &str, control: &dyn Fn(&mut Rig) -> bool, ours: &dyn Fn(&mut Rig) -> bool| {
        let (mut rounds, mut wrong) = (0, 0);
        for _ in 0..200 {
            rounds += u32::from(control(rig));
            wrong += u32::from(ours(rig));
            if rounds == 24 {
                break;
            }
        }
        eprintln!("{name}: {wrong} in the wrong order; with nothing between in {rounds} rounds");
        if wrong > 0 {
            failed.push(name.to_owned());
        }
    };
    for (name, meet, turn) in &ours {
        count(&mut rig, name, &|r: &mut Rig| r.wrong(*meet, &|_| {}), turn);
    }
    let fills = |r: &mut Rig| r.fill_early(Some(&shadow));
    count(&mut rig, "before a prelude's fills", &|r: &mut Rig| r.fill_early(None), &fills);
    assert!(failed.is_empty(), "in the wrong order: {failed:?}");
    if let Some(debug) = &debug {
        // 538: a buffer read by a root view behind a copy into it. The copy left it in a legacy state,
        // which a global barrier does not change.
        debug.assert_nothing_but(&[538]);
    }
}

const SUMMING_GROUPS: u32 = 15;

/// What the first and the last bin of the exposure's histograms hold after a clear that comes to
/// its stores late and the groups that add, with `between` recorded between the two.
fn histograms(rig: &mut Rig, between: &dyn Fn(&HostList)) -> [u32; 2] {
    const LAST: u64 = 255 * 4;
    let (steps, _) = rig.next();
    rig.put(&rig.object, LAST, [7; 2]);
    let list = rig.list();
    // (The clear stores 0 either way, as `tail` is 0; the compiler does not know.)
    rig.dispatch(&list, LATE_CLEAR, &rig.object, 0, steps);
    between(&list);
    rig.dispatch_groups(&list, ADD, &rig.object, 0, 0, SUMMING_GROUPS);
    rig.run_one(&list);
    rig.look_at(&rig.object, 0, LAST)
}

/// Nanoseconds the card takes for `frames` pairs of a clear and the sums, a barrier after each pair,
/// with or without the exposure's wait inside it.
fn histograms_take(rig: &Rig, frames: u32, waits: bool) -> f64 {
    let list = rig.list();
    // SAFETY: an open list on the live device; the heap, the buffers and the list live through `run_one`;
    // two stamps of 8 bytes fit the mapped readback buffer.
    unsafe {
        let mut heap: Option<ID3D12QueryHeap> = None;
        rig.host
            .device
            .CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut heap)
            .unwrap();
        let heap = heap.unwrap();
        list.list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0);
        for _ in 0..frames {
            rig.dispatch(&list, LATE_CLEAR, &rig.object, 0, 1);
            if waits {
                crate::barriers::exposure_wait(&list, crate::barriers::EXPOSURE_SUMS);
            }
            rig.dispatch_groups(&list, ADD, &rig.object, 0, 0, SUMMING_GROUPS);
            list.list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
        }
        list.list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
        list.list.ResolveQueryData(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &rig.back.0, 0);
        rig.run_one(&list);
        let [from, to] = rig.back.1.cast::<[u64; 2]>().read_volatile();
        (to - from) as f64 * 1e9 / rig.queue.GetTimestampFrequency().unwrap() as f64
    }
}

/// The exposure's bins are cleared before anything is added to them, and what the wait costs.
#[test]
#[ignore = "requires a hardware D3D12 adapter with enhanced barriers"]
fn the_exposure_is_summed_behind_its_clear_on_hardware() {
    const NAME: &str = "the_exposure_is_summed_behind_its_clear_on_hardware";
    alone_in_process::alone(module_path!(), NAME, &[], || {
        let Some(host) = host() else {
            eprintln!("skipped: no host GPU here");
            return;
        };
        eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
        let mut rig = Rig::new(host);
        let whole = [SUMMING_GROUPS; 2];
        let (mut early, mut wrong) = (0, 0);
        for _ in 0..50 {
            early += u32::from(histograms(&mut rig, &|_| {}) != whole);
            let wait = |list: &HostList| crate::barriers::exposure_wait(list, crate::barriers::EXPOSURE_SUMS);
            wrong += u32::from(histograms(&mut rig, &wait) != whole);
        }
        eprintln!("sums of 50 that lost to the clear: {early} with nothing between, {wrong} with the wait");
        assert_eq!(wrong, 0);
        assert!(early > 0, "the control: the clear is late enough to be overtaken");
        const FRAMES: u32 = 1000;
        histograms_take(&rig, FRAMES, true);
        let mut took = [Vec::new(), Vec::new()];
        for _ in 0..15 {
            for (waits, took) in [false, true].into_iter().zip(&mut took) {
                took.push(histograms_take(&rig, FRAMES, waits) / f64::from(FRAMES));
            }
        }
        let [without, with] = took.map(|mut t| {
            t.sort_by(f64::total_cmp);
            t[t.len() / 2]
        });
        eprintln!("a frame's clear and sums: {without:.0} ns without the wait, {with:.0} ns with it");
    });
}
