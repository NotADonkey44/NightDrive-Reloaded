//! Whole dispatches of [`crate::draw::State`] on one list, of a stand-in program that traces two
//! of the title's structures: the ones that trace a structure the title has not built yet are
//! left out, and nothing else is. Under `pipeline::make` for its private fields, as
//! `window_visibility_test.rs`.

use super::*;
use crate::host::pix_test_support::{MockListPixOp, mock_host_list, mock_pso, mock_root_signature};
use crate::object::This;
use crate::pipeline::host::Stage;
use crate::rt::unbuilt_tests::{left_out, note_block, note_build, note_end};
use windows::Win32::Graphics::Direct3D12::*;

/// The title's structure memory, and the two places in it the program traces.
const MEMORY: u64 = 0x50_0000_0000;
const NEAR: u64 = MEMORY + 0x1000;
const FAR: u64 = MEMORY + 0x8000;
/// An address in no memory of ours.
const ELSEWHERE: u64 = 0x60_0000_0000;

/// The program that never ends on the empty structure on some Radeon cards, and another one.
const ENDLESS: &str = "3592426e3e9142d8";
const ANOTHER: &str = "2222222222222222";

/// A compute pipeline of the title's whose program binds nothing. `traces`: it is the program of
/// this hash and traces the structure views at entries 1 and 2 of the table at root parameter 1.
fn title_pipeline(traces: Option<&str>, pso: ID3D12PipelineState, root: ID3D12RootSignature) -> Box<super::super::Pipeline> {
    let mut host_shader = larp_shader::emit::HostShader {
        stage: larp_shader::HwStage::Cs,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0; 2],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
        promoted_srvs: Vec::new(),
    };
    let translated = super::super::Translated {
        code: super::super::Code::take(&mut host_shader),
        host: host_shader,
        used: Vec::new(),
        stores: true,
        stores_by_address: false,
        stores_images: false,
        threads: Some([64, 1, 1]),
        depth_first: false,
        diag: None,
        replaced: false,
        binding_plan: Default::default(),
    };
    let mut plan = crate::pipeline::host::Plan::of(&translated);
    if traces.is_some() {
        plan.structures = true;
        plan.structure_user[0] = Some((1, 8));
        plan.structure_user[1] = Some((1, 16));
    }
    let hash = traces.unwrap_or("1111111111111111");
    let shader = Shader::for_test("compute", hash, translated, None);
    let stages = vec![Stage {
        shader: shader.clone(),
        user_data: None,
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        promoted_srvs: Vec::new(),
        walks_listed: false,
        heap_structures: false,
        quad: false,
        fallback: false,
        plan: Arc::new(plan),
    }];
    let made = HostPipeline {
        first_bind: Default::default(),
        compute: true,
        group_base: None,
        mesh: false,
        pso_unk: windows::core::Interface::cast(&pso).ok(),
        root_unk: windows::core::Interface::cast(&root).ok(),
        pso,
        root,
        first_stage_facts: stages.first().map(crate::indirect::FirstStageFacts::new),
        stages,
        slots: 0,
        inputs: Arc::from([]),
        input_ranges: [(0, 0); 32],
        rects: false,
        name: format!("stand-in {hash}"),
        state: String::new(),
        samples: 1,
        sample_mask: u32::MAX,
        quad_stage: false,
        card_name: OnceLock::new(),
        plain: OnceLock::new(),
    };
    let pending = Pending::new(vec![shader.clone()], None);
    assert!(pending.made.set(Some(Box::new(made))).is_ok());
    Box::new(super::super::Pipeline {
        object: crate::object::Object::new(&super::super::FUNCTIONS),
        packet: [0; 8],
        shaders: vec![shader],
        bound: AtomicBool::new(false),
        host: Arc::new(pending),
        quad: OnceLock::new(),
        builder: false,
    })
}

/// Records dispatches of 1, 2, 3 .. groups in x on one list, with what the title does between
/// them: the groups of those the host list got. The table shows `NEAR` and `FAR`, which the
/// program `hash` traces.
fn recorded(hash: &str) -> Vec<u32> {
    crate::bvh::hooked_for_test();
    note_block(MEMORY, 0x10000);
    let heap = crate::descriptor::registered_test_view_heap();
    let table = heap.handle(0).expect("the heap's first slot");
    let show = |entry: u64, at: u64| {
        let view = [0, 11, 5768, 0, at as u32, (at >> 32) as u32, 0, 0, 0, 0];
        crate::descriptor::create_srv(std::ptr::null(), std::ptr::null(), &view, table + 32 * entry);
    };
    show(1, NEAR);
    show(2, FAR);
    let mut tracing = title_pipeline(Some(hash), mock_pso(), mock_root_signature());
    let mut other = title_pipeline(None, mock_pso(), mock_root_signature());
    let tracing: This = (&raw mut *tracing).cast();
    let other: This = (&raw mut *other).cast();

    let (list, log) = mock_host_list();
    let mut state = Box::<crate::draw::State>::default();
    state.set_table_noted(true, 1, table, None);
    let mut n = 0;
    let mut dispatch = |pipeline: This| {
        n += 1;
        state.set_pipeline(pipeline);
        state.dispatch(&list, n, 1, 1, false);
    };
    dispatch(tracing); // 1: neither is built
    dispatch(other); // 2
    note_build(NEAR, true);
    dispatch(tracing); // 3: the far one is not
    note_build(FAR, true);
    dispatch(tracing); // 4: both built on this list, before it
    dispatch(other); // 5
    note_end(FAR);
    dispatch(tracing); // 6: the title gave the far one back
    show(2, ELSEWHERE);
    dispatch(tracing); // 7: no memory of ours, nothing to wait for
    dispatch(other); // 8
    let ops = log.ops.lock().unwrap();
    ops.iter()
        .filter_map(|op| match op {
            MockListPixOp::Dispatch([x, 1, 1]) => Some(*x),
            _ => None,
        })
        .collect()
}

#[test]
fn only_dispatches_that_trace_an_unbuilt_structure_are_left_out() {
    crate::host::alone_in_process::alone(
        module_path!(),
        "only_dispatches_that_trace_an_unbuilt_structure_are_left_out",
        &[("LARP_DROP_UNBUILT_RT", "1")],
        || {
            assert_eq!(recorded(ANOTHER), [2, 4, 5, 7, 8]);
            assert_eq!(left_out(), 3);
        },
    );
}

/// Without the switch, on a Radeon under Windows.
#[test]
fn by_itself_only_the_endless_program_is_left_out() {
    if crate::host::on_wine() {
        return;
    }
    crate::host::alone_in_process::alone(
        module_path!(),
        "by_itself_only_the_endless_program_is_left_out",
        &[],
        || {
            crate::host::host_vendor_for_test(0x1002);
            assert_eq!(recorded(ENDLESS), [2, 4, 5, 7, 8]);
            assert_eq!(left_out(), 3);
        },
    );
}

#[test]
fn by_itself_another_program_runs_on_the_empty_structure() {
    if crate::host::on_wine() {
        return;
    }
    crate::host::alone_in_process::alone(
        module_path!(),
        "by_itself_another_program_runs_on_the_empty_structure",
        &[],
        || {
            crate::host::host_vendor_for_test(0x1002);
            assert_eq!(recorded(ANOTHER), [1, 2, 3, 4, 5, 6, 7, 8]);
            assert_eq!(left_out(), 0);
        },
    );
}

#[test]
fn switched_off_every_dispatch_runs() {
    crate::host::alone_in_process::alone(
        module_path!(),
        "switched_off_every_dispatch_runs",
        &[("LARP_DROP_UNBUILT_RT", "0")],
        || {
            assert_eq!(recorded(ENDLESS), [1, 2, 3, 4, 5, 6, 7, 8]);
            assert_eq!(left_out(), 0);
        },
    );
}

/// The way 3592426e3e9142d8 is dispatched: its groups come from a record of the title's.
/// (Needs a D3D12 device.)
#[test]
fn an_indirect_dispatch_is_left_out_until_its_structures_are_built() {
    crate::host::alone_in_process::alone(
        module_path!(),
        "an_indirect_dispatch_is_left_out_until_its_structures_are_built",
        &[("LARP_DROP_UNBUILT_RT", "1")],
        || {
            use crate::draw::Prepare;
            const CS: &str = "RWByteAddressBuffer o : register(u0); [numthreads(64, 1, 1)] void main(uint3 i : SV_DispatchThreadID) {}";
            let Some(host) = crate::host::host() else {
                eprintln!("skipped: no host GPU here");
                return;
            };
            crate::bvh::hooked_for_test();
            note_block(MEMORY, 0x10000);
            let root = crate::host::root_signature_from_params(&host.device, &[]).unwrap();
            let dxbc = crate::host::compile(CS, windows::core::s!("main"), windows::core::s!("cs_5_1")).unwrap();
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: dxbc.as_ptr().cast(), BytecodeLength: dxbc.len() },
                ..Default::default()
            };
            // SAFETY: the root signature and code stay live through the call.
            let pso: windows::core::Result<ID3D12PipelineState> =
                unsafe { host.device.CreateComputePipelineState(&desc) };
            drop(std::mem::ManuallyDrop::into_inner(desc.pRootSignature));
            let mut title = title_pipeline(Some(ENDLESS), pso.unwrap(), root);

            let heap = crate::descriptor::registered_test_view_heap();
            let table = heap.handle(0).expect("the heap's first slot");
            for (entry, at) in [(1, NEAR), (2, FAR)] {
                let view = [0, 11, 5768, 0, at as u32, (at >> 32) as u32, 0, 0, 0, 0];
                crate::descriptor::create_srv(std::ptr::null(), std::ptr::null(), &view, table + 32 * entry);
            }
            const BYTES: usize = 65536;
            let mut memory = vec![0u32; 2 * BYTES / 4];
            let skip = memory.as_ptr().align_offset(BYTES);
            memory[skip..][..3].copy_from_slice(&[1, 1, 1]);
            let record = memory[skip..].as_ptr() as u64;
            crate::shadow::register(1, record, BYTES as u64);

            let list = host.new_list().unwrap();
            let mut state = Box::<crate::draw::State>::default();
            state.set_table_noted(true, 1, table, None);
            state.set_pipeline((&raw mut *title).cast());
            let mut run = || state.execute_indirect(&list, (2, 12, 1), record, None);
            assert!(run() == Prepare::Dropped, "nothing is built");
            note_build(NEAR, true);
            assert!(run() == Prepare::Dropped, "the far one is not built");
            note_build(FAR, true);
            assert!(run() == Prepare::Ready, "both are built");
            assert_eq!(left_out(), 2);
            list.close();
            list.release();
        },
    );
}
