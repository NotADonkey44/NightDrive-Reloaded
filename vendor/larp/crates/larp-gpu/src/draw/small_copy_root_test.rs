//! What a program reads of small title buffers through root views, which have no end, and through
//! views that have one, with the host copies made and bound as in a run: found by address
//! ([`crate::shadow::find`]), their place chosen by the driver and `LARP_TIGHT_COPIES`, the root
//! view's address given by [`State::root_srv`].

use super::State;
use crate::host::{Host, compile, root_param_descriptor, root_signature_from_params};
use crate::hostmem::Pool;
use crate::tightcopies::{TAIL, width};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS;
use windows::core::s;

const K64: u64 = 64 << 10;
/// A place well past a tight copy's room.
const STEP: u64 = 4 << 10;
/// The buffers' bytes; each kind of copy in turn.
const LENS: [u64; 8] = [5000, 5000, 100, 100, 4096, 4096, 44 << 10, 44 << 10];
/// Dwords one dispatch reads.
const READ: usize = 24;

/// Reads 24 dwords from byte `first` on, through the root view or the table's.
const SOURCE: &str = "ByteAddressBuffer bounded : register(t0);\n\
    ByteAddressBuffer root : register(t1);\n\
    RWByteAddressBuffer result : register(u0);\n\
    cbuffer at : register(b0) { uint first; uint rooted; };\n\
    [numthreads(1, 1, 1)]\n\
    void main() {\n\
        for (uint k = 0; k < 24; k++) {\n\
            uint value;\n\
            if (rooted != 0) value = root.Load(first + 4 * k); else value = bounded.Load(first + 4 * k);\n\
            result.Store(4 * k, value);\n\
        }\n\
    }\n";

/// What the title's buffer `buffer` holds at its dword `k`: never 0.
fn dword(buffer: usize, k: u64) -> u32 {
    0xC000_0000 | (buffer as u32) << 16 | k as u32
}

struct Rig {
    host: &'static Host,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    result: ID3D12Resource,
    back: ID3D12Resource,
}

impl Rig {
    fn new(host: &'static Host) -> Rig {
        let device = &host.device;
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let table = D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let constants = D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 2 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let params = [
            table,
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            constants,
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 1),
        ];
        let root = root_signature_from_params(device, &params).expect("a root signature");
        let code = compile(SOURCE, s!("main"), s!("cs_5_1")).expect("the program");
        let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        // SAFETY: plain creations on a live device; the description's code and root signature live
        // through the call, and the reference it holds is let go once.
        let (pipeline, views) = unsafe {
            let pipeline = device.CreateComputePipelineState(&desc);
            std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
            let views = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            });
            (pipeline.expect("a pipeline"), views.expect("a view heap"))
        };
        let result = host.uav_buffer(Pool::Copies, K64).expect("a buffer");
        let back = host.read_back_buffer(Pool::Copies, K64).expect("a readback buffer");
        Rig { host, root, pipeline, views, result, back }
    }

    /// 24 dwords from byte `first` of the title buffer at `address` on: through a root view of its
    /// first byte, or through a raw view of its first `view` bytes.
    fn read(&self, address: u64, view: Option<u64>, first: u64) -> [u32; READ] {
        let list = self.host.new_list().expect("a list");
        let mut fast = false;
        let at = State::default().root_srv(&list, address, 0, false, &mut fast).expect("a root view's address");
        let copy = crate::shadow::find(address, 1).expect("a copy");
        assert_eq!(at, copy.gpu(address), "the root view is bound in the copy, by its address");
        // SAFETY: an open list; live buffers and heap, which outlive the run (`execute`).
        unsafe {
            // The program declares both SRVs even on a root-only read.
            // Bind a valid table on every list, including the first one.
            {
                let bytes = view.unwrap_or(4);
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_SRV {
                            FirstElement: (at - copy.buffer.GetGPUVirtualAddress()) / 4,
                            NumElements: (bytes / 4) as u32,
                            StructureByteStride: 0,
                            Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                        },
                    },
                };
                let slot = self.views.GetCPUDescriptorHandleForHeapStart();
                self.host.device.CreateShaderResourceView(&copy.buffer, Some(&desc), slot);
            }
            let to = &list.list;
            to.SetDescriptorHeaps(&[Some(self.views.clone())]);
            to.SetComputeRootSignature(&self.root);
            to.SetPipelineState(&self.pipeline);
            to.SetComputeRootDescriptorTable(0, self.views.GetGPUDescriptorHandleForHeapStart());
            to.SetComputeRootUnorderedAccessView(1, self.result.GetGPUVirtualAddress());
            to.SetComputeRoot32BitConstant(2, first as u32, 0);
            to.SetComputeRoot32BitConstant(2, u32::from(view.is_none()), 1);
            to.SetComputeRootShaderResourceView(3, at);
            to.Dispatch(1, 1, 1);
        }
        self.run(list);
        self.copy(&self.back, &self.result, 4 * READ as u64);
        let mut from = std::ptr::null_mut();
        // SAFETY: a readback buffer of more bytes than are read, which the card is done with.
        unsafe {
            self.back.Map(0, None, Some(&mut from)).expect("mapped readback memory");
            let got = from.cast::<[u32; READ]>().read();
            self.back.Unmap(0, None);
            got
        }
    }

    fn copy(&self, to: &ID3D12Resource, from: &ID3D12Resource, bytes: u64) {
        let list = self.host.new_list().expect("a list");
        // SAFETY: an open list and live buffers of at least that many bytes.
        unsafe { list.list.CopyBufferRegion(to, 0, from, 0, bytes) };
        self.run(list);
    }

    fn run(&self, list: crate::host::HostList) {
        list.close();
        self.host.execute(&[&list]);
        list.release();
    }
}

fn reads(asked: bool) {
    let Some(host) = crate::host::host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    // On a driver that does not place buffers tightly the switch changes nothing.
    let tight = asked && crate::tightcopies::supported(&host.device);
    eprintln!("small copies: vendor {:#x}, asked for: {asked}, placed on 4 KiB: {tight}", crate::host::host_vendor());
    let rig = Rig::new(host);

    // Title memory: each buffer at the front of 64 KiB of its own.
    let mut memory = vec![0u32; (LENS.len() + 1) * K64 as usize / 4];
    let skip = memory.as_ptr().align_offset(K64 as usize);
    let base = memory[skip..].as_ptr() as u64;
    let start = |i: usize| base + i as u64 * K64;
    let (fill, filled) = host.upload_buffer(Pool::Upload, K64).expect("an upload buffer");
    let mut copies = Vec::new();
    for (i, &len) in LENS.iter().enumerate() {
        let owned = i % 2 == 0;
        for k in 0..len / 4 {
            memory[skip + i * K64 as usize / 4 + k as usize] = dword(i, k);
        }
        if owned {
            // Memory the GPU owns: what it holds, the card wrote.
            crate::shadow::register_taken_for_test(i + 1, start(i), len);
        } else {
            let heap = crate::bufobj::Heap::WcHeap;
            let object = crate::bufobj::Object::new(start(i) as usize, len as usize, 0, 0, heap, false, false);
            crate::shadow::register_object(object);
        }
        let copy = crate::shadow::find(start(i), 1).expect("a copy");
        assert_eq!(copy.span(), (start(i), len));
        assert_eq!(copy.owned(), owned);
        assert_eq!(copy.tight(), tight, "copy {i} of {len} bytes");
        assert_eq!(copy.host_shape().0, if tight { width(len).expect("small") } else { K64 }, "copy {i}");
        if owned {
            for k in 0..len / 4 {
                // SAFETY: inside the mapped upload buffer; the card is done with it (`run`).
                unsafe { filled.cast::<u32>().add(k as usize).write(dword(i, k)) };
            }
            rig.copy(&copy.buffer, &fill, len);
        }
        copies.push(copy);
    }

    let mut foreign = 0;
    for (i, &len) in LENS.iter().enumerate() {
        let own = |at: u64| if at < len { dword(i, at / 4) } else { 0 };
        let want = |first: u64| -> [u32; READ] { std::array::from_fn(|k| own(first + 4 * k as u64)) };
        let end = len.saturating_sub(32);
        // The title's bytes, and past them what a view may reach (`TAIL`): the same in either
        // place, through a view with an end and through a root view.
        for first in [0, end, len + TAIL - 4 * READ as u64] {
            assert_eq!(rig.read(start(i), Some(len + TAIL), first), want(first), "copy {i}, view, byte {first}");
            assert_eq!(rig.read(start(i), None, first), want(first), "copy {i}, root view, byte {first}");
        }
        // Past the end of the view: zeros, whatever lies there.
        assert_eq!(rig.read(start(i), Some(len + TAIL), len + TAIL), [0; READ], "copy {i}, past the view");
        // Past the room, to the end of the 64 KiB a copy has of its own when nothing is asked for:
        // zeros through a root view too.
        let room = width(len).expect("small");
        for first in [room, room + STEP, K64 - 4 * READ as u64] {
            let got = rig.read(start(i), None, first);
            if tight {
                // The copies behind it in the heap: why this is asked for, and not the default.
                foreign += got.iter().filter(|&&v| v != 0).count();
            } else {
                assert_eq!(got, [0; READ], "copy {i} of {len} bytes, root view, byte {first}");
            }
        }
    }
    if tight {
        eprintln!("small copies: past their room root views read {foreign} dwords of other copies");
    }
    // SAFETY: a live device.
    unsafe { host.device.GetDeviceRemovedReason() }.expect("a live device");
    drop(copies);
    // (Title memory outlives the table's entries: the process ends with the test.)
    std::mem::forget(memory);
    eprintln!("small copies: done");
}

fn alone(name: &str, asked: &str) {
    let envs = [("LARP_TIGHT_COPIES", asked), (crate::tightcopies::TEST_SDK_HOST, "1")];
    crate::host::alone_in_process::alone(module_path!(), name, &envs, || reads(asked == "1"));
}

/// With nothing asked for, a small copy has 64 KiB of its own, also where the driver could place it
/// closer: a root view reads the title's bytes and zeros behind them.
#[test]
fn root_views_of_small_copies_read_zeros_past_them_by_default() {
    alone("root_views_of_small_copies_read_zeros_past_them_by_default", "");
}

/// Asked for, the same buffers go through the run's own allocator onto 4 KiB, and what stays inside
/// the title's bytes and a view's slack reads the same.
#[test]
fn small_copies_placed_tightly_read_the_same_inside_their_room() {
    alone("small_copies_placed_tightly_read_the_same_inside_their_room", "1");
}
