use std::ptr::{from_ref, null};
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
    DXGI_FORMAT_R16G16B16A16_TYPELESS, DXGI_SAMPLE_DESC,
};
use windows::core::{IUnknown, Interface, PCSTR};

use super::{
    ACCESS_COPY_DEST, ACCESS_COPY_SOURCE, ACCESS_DEPTH_STENCIL_WRITE, ACCESS_NO_ACCESS,
    ACCESS_RENDER_TARGET, ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS, BufferRecord, GROUP_BUFFER, GROUP_TEXTURE, Group,
    LAYOUT_COPY_DEST, LAYOUT_COPY_SOURCE, LAYOUT_DEPTH_STENCIL_READ, LAYOUT_DEPTH_STENCIL_WRITE,
    LAYOUT_RENDER_TARGET, LAYOUT_SHADER_RESOURCE, LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS,
    SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING, SYNC_COPY, SYNC_DEPTH_STENCIL, SYNC_NONE,
    SYNC_RENDER_TARGET, TextureRecord, WHOLE, shares_memory, title_groups, title_transition,
};
use crate::copyback::{self, buffers};
use crate::host::{Host, HostList, host, transition, wait_test_support};
use crate::object::{S_OK, This};
use crate::resource::{self, HostTexture};

struct TitleTexture(IUnknown, Arc<HostTexture>);

/// Retain real GPU work through synchronous execution of a barrier test.
pub(crate) fn copy_work(list: &HostList) -> impl Sized {
    let [src, dst] = std::array::from_fn(|_| TitleTexture::new(
        DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE, 1, D3D12_RESOURCE_STATE_COMMON,
    ));
    dst.copy_from(list, &src);
    (src, dst)
}

/// A depth texture that shaders write too, in its layout for draws, and what keeps it.
pub(crate) fn depth_that_shaders_write() -> (usize, impl Sized) {
    let texture = TitleTexture::new(
        DXGI_FORMAT_D32_FLOAT,
        D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        1,
        D3D12_RESOURCE_STATE_DEPTH_WRITE,
    );
    (texture.guest() as usize, texture)
}

/// A depth texture with stencil that the title made with `more` flags, in its layout for draws: the title's object,
/// the host's texture, and what keeps them.
pub(crate) fn depth_and_stencil(more: i32) -> (This, ID3D12Resource, impl Sized) {
    let texture = TitleTexture::new(
        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
        D3D12_RESOURCE_FLAGS(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 | more),
        1,
        D3D12_RESOURCE_STATE_DEPTH_WRITE,
    );
    (texture.guest(), texture.1.texture.clone(), texture)
}

/// A texture of whole numbers that shaders write, in the common layout: the title's object, the
/// host's texture, and what keeps them.
pub(crate) fn texture_that_shaders_write() -> (usize, ID3D12Resource, impl Sized) {
    let texture = TitleTexture::new(
        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        1,
        D3D12_RESOURCE_STATE_COMMON,
    );
    (texture.guest() as usize, texture.1.texture.clone(), texture)
}

impl TitleTexture {
    fn new(
        format: DXGI_FORMAT,
        flags: D3D12_RESOURCE_FLAGS,
        mips: u16,
        initial: D3D12_RESOURCE_STATES,
    ) -> Self {
        Self::with_clear(format, flags, mips, initial, None)
    }

    fn with_clear(
        format: DXGI_FORMAT,
        flags: D3D12_RESOURCE_FLAGS,
        mips: u16,
        initial: D3D12_RESOURCE_STATES,
        clear: Option<&D3D12_CLEAR_VALUE>,
    ) -> Self {
        Self::of_size([64, 4], format, flags, mips, initial, clear)
    }

    fn of_size(
        [width, height]: [u32; 2],
        format: DXGI_FORMAT,
        flags: D3D12_RESOURCE_FLAGS,
        mips: u16,
        initial: D3D12_RESOURCE_STATES,
        clear: Option<&D3D12_CLEAR_VALUE>,
    ) -> Self {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(width),
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: mips,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: flags,
            ..Default::default()
        };
        let mut raw = null();
        assert_eq!(
            resource::create_committed(
                null(),
                from_ref(&heap).cast(),
                0,
                from_ref(&desc).cast(),
                initial.0 as u32,
                clear.map_or(null(), |value| from_ref(value).cast()),
                &resource::PAGEABLE_IIDS[0],
                &mut raw
            ),
            S_OK
        );
        assert!(!raw.is_null());
        // The returned guest interface owns one reference and has the IUnknown release slot.
        let owner = unsafe { IUnknown::from_raw(raw.cast_mut().cast()) };
        Self(owner, resource::host_copy(raw).expect("host texture"))
    }

    fn guest(&self) -> This {
        self.0.as_raw().cast()
    }
    fn key(&self) -> usize {
        Arc::as_ptr(&self.1) as usize
    }

    fn copy_from(&self, list: &HostList, src: &Self) {
        list.uses(
            src.guest(),
            &src.1,
            D3D12_RESOURCE_STATE_COPY_SOURCE.0 as u32,
        );
        list.uses(
            self.guest(),
            &self.1,
            D3D12_RESOURCE_STATE_COPY_DEST.0 as u32,
        );
        // Both textures have identical descriptions and outlive the synchronous submission.
        unsafe { list.list.CopyResource(&self.1.texture, &src.1.texture) };
    }
}

fn mip_one_barrier(list: &HostList, texture: This, from_undefined: bool) {
    let mut sync = [SYNC_NONE, SYNC_COPY];
    let mut access = [ACCESS_NO_ACCESS, ACCESS_COPY_DEST];
    let mut layout = [LAYOUT_UNDEFINED, LAYOUT_COPY_DEST];
    if !from_undefined {
        sync.reverse();
        access.reverse();
        layout.reverse();
    }
    title_barrier(
        list,
        TextureRecord {
            sync,
            access,
            layout,
            resource: texture as usize,
            sub: [1, 0, 0, 0, 0, 0],
            flags: 0,
            _pad: 0,
        },
    );
}

/// The title gives up what its render target `texture` holds, in no layout from
/// here on, or (`back`) takes it up again as one.
pub(crate) fn discard_target(list: &HostList, texture: This, back: bool) {
    let mut sync = [SYNC_RENDER_TARGET, SYNC_NONE];
    let mut access = [ACCESS_RENDER_TARGET, ACCESS_NO_ACCESS];
    let mut layout = [LAYOUT_RENDER_TARGET, LAYOUT_UNDEFINED];
    if back {
        sync.reverse();
        access.reverse();
        layout.reverse();
    }
    title_barrier(
        list,
        TextureRecord {
            sync,
            access,
            layout,
            resource: texture as usize,
            sub: WHOLE,
            flags: 0,
            _pad: 0,
        },
    );
}

fn title_barrier(list: &HostList, entry: TextureRecord) {
    title_barriers(list, &[entry]);
}

fn title_barriers(list: &HostList, entries: &[TextureRecord]) {
    let group = Group {
        kind: GROUP_TEXTURE,
        count: entries.len() as u32,
        records: entries.as_ptr().cast(),
    };
    title_groups(list, 1, from_ref(&group).cast());
}

// Host::execute drains its info queue before returning; observe messages as emitted.
unsafe extern "system" fn message(
    _: D3D12_MESSAGE_CATEGORY,
    severity: D3D12_MESSAGE_SEVERITY,
    id: D3D12_MESSAGE_ID,
    description: PCSTR,
    context: *mut std::ffi::c_void,
) {
    if severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0 || id == D3D12_MESSAGE_ID_INVALID_BARRIER_ACCESS
    {
        // Each registration passes its own static AtomicI32, valid even during teardown.
        let error = unsafe { &*context.cast::<AtomicI32>() };
        if error.compare_exchange(-1, id.0, Relaxed, Relaxed).is_ok() && !description.is_null() {
            use std::io::Write;
            // The info queue supplies a NUL-terminated description for this callback.
            let text = unsafe { std::ffi::CStr::from_ptr(description.as_ptr().cast()) };
            let _ = writeln!(
                std::io::stderr().lock(),
                "D3D12 ID {}: {}",
                id.0,
                text.to_string_lossy()
            );
        }
    }
}
/// Listens for the debug layer's errors from its making until it is dropped;
/// the static keeps the first one's number.
pub(crate) struct Callback<T: 'static = AtomicI32>(ID3D12InfoQueue1, u32, &'static T);
impl<T> Callback<T> {
    /// `handler` is given `state` with each message; `None` where the debug
    /// layer is not there.
    fn register(host: &Host, handler: D3D12MessageFunc, state: &'static T) -> Option<Self> {
        let queue = host.device.cast::<ID3D12InfoQueue1>().ok()?;
        let mut cookie = 0;
        unsafe {
            queue.RegisterMessageCallback(
                handler,
                D3D12_MESSAGE_CALLBACK_FLAG_NONE,
                from_ref(state).cast_mut().cast(),
                &mut cookie,
            )
        }
        .unwrap();
        Some(Self(queue, cookie, state))
    }
}
impl Callback<Mutex<Vec<i32>>> {
    pub(crate) fn strict(host: &Host) -> Option<Self> {
        static MESSAGES: Mutex<Vec<i32>> = Mutex::new(Vec::new());
        MESSAGES.lock().unwrap().clear();
        Self::register(host, Some(warned), &MESSAGES)
    }

    pub(crate) fn assert_no_warnings(&self) {
        self.assert_nothing_but(&[]);
    }

    /// No warnings or errors of other numbers than `known`.
    pub(crate) fn assert_nothing_but(&self, known: &[i32]) {
        let mut messages = self.2.lock().unwrap().clone();
        messages.retain(|id| !known.contains(id));
        assert!(messages.is_empty(), "D3D12 warning/error IDs: {messages:?}");
        eprintln!("D3D12 Debug Layer: 0 warnings/errors");
    }
}

impl Callback {
    pub(crate) fn listen(host: &Host, error: &'static AtomicI32) -> Option<Self> {
        error.store(-1, Relaxed);
        Self::register(host, Some(message), error)
    }

    pub(crate) fn assert_clean(&self) {
        assert_eq!(self.2.load(Relaxed), -1, "D3D12 validation message ID");
    }
}
impl<T> Drop for Callback<T> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.UnregisterMessageCallback(self.1) };
    }
}

// As `message`, of every message that is a warning or worse: its number.
unsafe extern "system" fn warned(
    _: D3D12_MESSAGE_CATEGORY,
    severity: D3D12_MESSAGE_SEVERITY,
    id: D3D12_MESSAGE_ID,
    description: PCSTR,
    context: *mut std::ffi::c_void,
) {
    if severity.0 > D3D12_MESSAGE_SEVERITY_WARNING.0 {
        return;
    }
    // The registration passes its own static, valid even during teardown.
    let seen = unsafe { &*context.cast::<Mutex<Vec<i32>>>() };
    seen.lock().unwrap_or_else(|e| e.into_inner()).push(id.0);
    if !description.is_null() {
        use std::io::Write;
        // The info queue supplies a NUL-terminated description for this callback.
        let text = unsafe { std::ffi::CStr::from_ptr(description.as_ptr().cast()) };
        let _ = writeln!(
            std::io::stderr().lock(),
            "D3D12 ID {}: {}",
            id.0,
            text.to_string_lossy()
        );
    }
}

#[test]
#[ignore = "requires enhanced barriers and LARP_D3D12_DEBUG=1; run in isolation"]
fn depth_read_layout_on_hardware() {
    let Some(host) = host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    static SEEN: Mutex<Vec<i32>> = Mutex::new(Vec::new());
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let Some(_callback) = Callback::register(host, Some(warned), &SEEN) else {
        eprintln!("skipped: no D3D12 debug layer");
        return;
    };
    let depth = TitleTexture::new(
        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_D24_UNORM_S8_UINT,
        D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        1,
        D3D12_RESOURCE_STATE_COMMON,
    );
    assert_eq!(depth.1.shape(), [1, 1, 2]);
    let key = depth.guest() as usize;
    let shader = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 as u32;
    let combined = shader | D3D12_RESOURCE_STATE_DEPTH_READ.0 as u32;
    // Record the consumer first. Only submission establishes its incoming layout.
    let consumer = host.new_list().unwrap();
    let dest = TitleTexture::new(
        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_D24_UNORM_S8_UINT,
        D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        1,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let source = D3D12_RESOURCE_STATE_COPY_SOURCE.0 as u32;
    title_transition(&consumer, key, u32::MAX, shader, source);
    dest.copy_from(&consumer, &depth);
    title_transition(&consumer, key, u32::MAX, source, combined);
    title_transition(&consumer, key, u32::MAX, shader, 0);
    consumer.close();
    let producer = host.new_list().unwrap();
    title_transition(&producer, key, u32::MAX, 0, combined);
    producer.close();
    host.execute(&[&producer, &consumer]);
    for (sync, access) in [
        (SYNC_COMPUTE_SHADING | SYNC_COPY, ACCESS_SHADER_RESOURCE | ACCESS_COPY_SOURCE),
        (D3D12_BARRIER_SYNC_PIXEL_SHADING.0 as u32, super::ACCESS_COMMON),
        (SYNC_NONE, ACCESS_NO_ACCESS),
    ] {
        for inter in [false, true] {
            eprintln!("depth bridge: inter={inter}, sync={sync:#x}");
            let consumer = host.new_list().unwrap();
            if !inter {
                title_transition(&consumer, key, u32::MAX, 0, combined);
            }
            title_barrier(&consumer, depth.entry(
                (sync, access, super::LAYOUT_GENERIC_READ),
                (SYNC_COPY, ACCESS_COPY_SOURCE, LAYOUT_COPY_SOURCE),
                0,
            ));
            dest.copy_from(&consumer, &depth);
            title_transition(&consumer, key, u32::MAX, source, 0);
            consumer.close();
            if inter {
                let producer = host.new_list().unwrap();
                title_transition(&producer, key, u32::MAX, 0, source);
                dest.copy_from(&producer, &depth);
                title_transition(&producer, key, u32::MAX, source, combined);
                producer.close();
                host.execute(&[&producer, &consumer]);
            } else {
                host.execute(&[&consumer]);
            }
        }
    }

    eprintln!("depth bridge: read-only DSV draw before first barrier");
    // A read-only DSV draw precedes the consumer's first layout statement.
    use windows::core::s;
    let root = crate::host::root_signature_from_params(&host.device, &[]).unwrap();
    let vs = crate::host::compile(crate::host::PLANE_CORNERS, s!("corner"), s!("vs_5_1")).unwrap();
    let format = windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_D24_UNORM_S8_UINT;
    let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        pRootSignature: std::mem::ManuallyDrop::new(Some(root)),
        VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.as_ptr().cast(), BytecodeLength: vs.len() },
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        },
        DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
            DepthEnable: true.into(),
            DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ZERO,
            DepthFunc: D3D12_COMPARISON_FUNC_LESS,
            ..Default::default()
        },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        DSVFormat: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    // SAFETY: VS and root live through PSO creation.
    let pso: ID3D12PipelineState = unsafe { host.device.CreateGraphicsPipelineState(&desc) }.unwrap();
    let root = std::mem::ManuallyDrop::into_inner(desc.pRootSignature).unwrap();
    let dsv = host.dsv(&depth.1.texture, Some(&D3D12_DEPTH_STENCIL_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
        Flags: D3D12_DSV_FLAG_READ_ONLY_DEPTH | D3D12_DSV_FLAG_READ_ONLY_STENCIL,
        ..Default::default()
    }));
    for (narrow, producer_state) in [(false, combined), (true, combined), (true, shader)] {
        eprintln!("depth bridge: DSV draw narrow={narrow} producer={producer_state:#x}");
        let consumer = host.new_list().unwrap();
        consumer.uses(depth.guest(), &depth.1, D3D12_RESOURCE_STATE_DEPTH_READ.0 as u32);
        // SAFETY: the matching DSV, root, pipeline and texture outlive synchronous execution.
        unsafe {
            let list = &consumer.list;
            list.SetGraphicsRootSignature(&root);
            list.SetPipelineState(&pso);
            list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.RSSetViewports(&[D3D12_VIEWPORT { Width: 64., Height: 4., MaxDepth: 1., ..Default::default() }]);
            list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { right: 64, bottom: 4, ..Default::default() }]);
            list.OMSetRenderTargets(0, None, false, Some(&dsv));
            list.DrawInstanced(3, 1, 0, 0);
        }
        if narrow {
            title_barrier(&consumer, depth.entry(
                (SYNC_COMPUTE_SHADING | SYNC_COPY, ACCESS_SHADER_RESOURCE | ACCESS_COPY_SOURCE, super::LAYOUT_GENERIC_READ),
                (SYNC_COPY, ACCESS_COPY_SOURCE, LAYOUT_COPY_SOURCE),
                0,
            ));
            dest.copy_from(&consumer, &depth);
            title_transition(&consumer, key, u32::MAX, source, 0);
        } else {
            title_transition(&consumer, key, u32::MAX, shader, 0);
        }
        consumer.close();
        let producer = host.new_list().unwrap();
        title_transition(&producer, key, u32::MAX, 0, producer_state);
        producer.close();
        host.execute(&[&producer, &consumer]);
    }
    // SAFETY: the host retains the device throughout the test.
    unsafe { host.device.GetDeviceRemovedReason() }.unwrap();
    assert!(SEEN.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
}

#[test]
#[ignore = "requires a hardware D3D12 adapter and native compute, run in isolation"]
fn native_compute_texture_copyback() {
    let Some(host) = host() else {
        eprintln!("SKIPPED: no D3D12 host");
        return;
    };
    if matches!(crate::host::host_vendor(), 0 | 0x1414) || crate::queues::compute_type() != crate::queues::COMPUTE_TYPE {
        eprintln!("SKIPPED: no native hardware compute route");
        return;
    }
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    let debug = Callback::strict(host);
    assert!(!crate::host::d3d12_debug_on() || debug.is_some());
    let colour = [0.0, 1.0, 0.0, 1.0];
    let clear = D3D12_CLEAR_VALUE {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        Anonymous: D3D12_CLEAR_VALUE_0 { Color: colour },
    };
    let [src, dst] = std::array::from_fn(|_| TitleTexture::with_clear(
        DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1, D3D12_RESOURCE_STATE_COMMON, Some(&clear),
    ));
    let bytes = buffers::texture_buffer(dst.guest() as usize, buffers::Case::ReadMap).unwrap();
    let mut direct = host.new_list().unwrap();
    direct.mark_title();
    let target = D3D12_RESOURCE_STATE_RENDER_TARGET.0 as u32;
    title_transition(&direct, src.guest() as usize, u32::MAX, 0, target);
    direct.uses(src.guest(), &src.1, target);
    let rtv = host.rtv(0, Some(&src.1.texture), None);
    // SAFETY: the live RTV names src in render-target layout on an open DIRECT list.
    unsafe { direct.list.ClearRenderTargetView(rtv, &colour, None) };
    title_transition(&direct, src.guest() as usize, u32::MAX, target, 0);
    let mut compute = host.counted_list(true, crate::allocators::COMPUTE).unwrap();
    compute.mark_title();
    assert_eq!(compute.shader_read_state(), 0x40);
    // A handle stays in the DIRECT producer's read superset. A twin
    // transitions from UAV to compute SRV and back again at close.
    let resting = [crate::texevents::shader_read(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS].map(|state| {
        let texture = TitleTexture::new(
            DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, 1, D3D12_RESOURCE_STATE_COMMON,
        );
        // SAFETY: the live texture starts in COMMON, the legacy interop
        // point. The open DIRECT producer establishes its resting state.
        unsafe { direct.list.ResourceBarrier(&[transition(&texture.1.texture, D3D12_RESOURCE_STATE_COMMON, state)]) };
        let own = resource::copyback_tests::resting_texture(texture.1.texture.clone(), state.0 as u32);
        compute.uses(texture.guest(), &own, compute.shader_read_state());
        (texture, own)
    });
    direct.close();
    compute.uses(src.guest(), &src.1, compute.shader_read_state());
    dst.copy_from(&compute, &src);
    compute.close();
    host.execute(&[&direct, &compute]);
    drop(resting);
    // SAFETY: synchronous execution has completed and the readback remains mapped.
    assert_eq!(unsafe { (bytes as *const [u8; 4]).read() }, [0, 255, 0, 255]);
    // SAFETY: the host retains the device throughout the test.
    unsafe { host.device.GetDeviceRemovedReason() }.unwrap();
    if let Some(callback) = debug {
        callback.assert_no_warnings();
    }
}

#[test]
#[ignore = "requires a hardware D3D12 adapter with enhanced barriers; run in isolation with GPU timing off"]
fn generated_copyback_scopes_on_hardware() {
    let host = host().expect("D3D12 host with enhanced barriers");
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    static ERROR: AtomicI32 = AtomicI32::new(-1);
    let callback = Callback::listen(host, &ERROR);
    assert!(
        !larp_core::switch::on("LARP_D3D12_DEBUG") || callback.is_some(),
        "install Windows Graphics Tools for debug validation"
    );

    let [plain, mixed] = std::array::from_fn(|_| {
        TitleTexture::new(
            DXGI_FORMAT_R8G8B8A8_UNORM,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            2,
            D3D12_RESOURCE_STATE_COMMON,
        )
    });
    let bytes = buffers::texture_buffer(plain.guest() as usize, buffers::Case::ReadMap).unwrap();
    buffers::texture_buffer(mixed.guest() as usize, buffers::Case::ReadMap).unwrap();

    let mut read = host.new_list().unwrap();
    read.mark_title();
    plain.copy_from(&read, &mixed); // mixed is read without a barrier in this list.
    let target = D3D12_RESOURCE_STATE_RENDER_TARGET.0 as u32;
    title_transition(&read, plain.guest() as usize, u32::MAX, 0, target);
    read.uses(plain.guest(), &plain.1, target);
    let rtv = host.rtv(0, Some(&plain.1.texture), None);
    unsafe {
        read.list
            .ClearRenderTargetView(rtv, &[1.0, 0.0, 0.0, 1.0], None)
    };
    title_transition(&read, plain.guest() as usize, u32::MAX, target, 0);
    read.close();

    let mut discard = host.new_list().unwrap();
    discard.mark_title();
    mip_one_barrier(&discard, mixed.guest(), true);
    mixed.copy_from(&discard, &plain);
    // Mip zero also needs a bracket, but only the second bracket has NONE sides.
    title_transition(&discard, mixed.guest() as usize, 0, 0, target);
    mip_one_barrier(&discard, mixed.guest(), false);
    discard.close();

    let runs = [&read, &discard];
    let fence = || wait_test_support::queue_state(host, crate::queues::GRAPHICS).signalled;
    let before = fence();
    host.execute(&runs);
    assert_eq!(
        fence() - before,
        1,
        "scope cuts must not add fences (LARP_GPU_TIMING=0)"
    );
    // The readback is mapped and the submission has completed. Only plain's defined mip zero is checked.
    assert_eq!(
        unsafe { (bytes as *const [u8; 4]).read() },
        [255, 0, 0, 255],
        "production copyback did not land"
    );

    // Re-record the producer after the writer has finished, with its real submitted layouts.
    let mut moved = Vec::new();
    let mut behind = copyback::behind(host, &runs, crate::host::finished() + 1, &mut moved, None)
        .expect("generated texture copyback");
    behind.sources.sort_unstable();
    let mut expected = [(plain.key(), false, false), (mixed.key(), true, true)];
    expected.sort_unstable();
    assert_eq!(behind.sources, expected);
    assert_eq!(moved, [mixed.key()]);

    // Submit the inspected list separately and balance the producer's readback bookkeeping.
    let done: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
    host.run_own(&behind.list.cast().unwrap(), &done, 1, &[], None)
        .unwrap();
    unsafe { done.SetEventOnCompletion(1, Default::default()) }.unwrap(); // null event waits synchronously
    discard.land_readbacks_for_test();
    unsafe { host.device.GetDeviceRemovedReason() }.unwrap();
    if let Some(callback) = callback {
        callback.assert_clean();
    }
}

fn read_twin_texel(host: &Host, depth: &TitleTexture) -> u32 {
    let (_, twin) = resource::host_side(depth.guest()).expect("host depth texture");
    let twin = twin.expect("the barrier made the D32 colour twin");
    let texture = &twin.colour.texture;
    let (rest, source) = (
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
    );
    let mut texel = [0u8; 4];
    let probe = host.new_list().unwrap();
    // Only the native twin is named in this separate submission. Return it to its resting state.
    unsafe {
        probe
            .list
            .ResourceBarrier(&[transition(texture, rest, source)])
    };
    let (buffer, _) = crate::capture::read_back(&host.device, &probe.list, texture)
        .expect("copy twin to readback");
    unsafe {
        probe
            .list
            .ResourceBarrier(&[transition(texture, source, rest)])
    };
    probe.defer_read_back(buffer, texel.as_mut_ptr(), [4, 1, 4]);
    probe.close();
    host.execute(&[&probe]);
    u32::from_le_bytes(texel)
}

/// A barrier between unordered accesses of a depth texture is recorded before
/// the colour twin is made: the list that makes and writes the twin can be
/// recorded later and run first. A global barrier still orders the twin's
/// accesses. (With `LARP_LAZY_DEPTH_TWIN=1`; without it the twin is there from
/// the start, and the barrier is the same.)
#[test]
#[ignore = "requires a D3D12 device; run with and without LARP_LAZY_DEPTH_TWIN=1"]
fn an_unordered_barrier_ahead_of_the_twin_still_orders_it() {
    let host = host().expect("D3D12 host");
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    let texture = |flags| TitleTexture::new(DXGI_FORMAT_D32_FLOAT, flags, 1, D3D12_RESOURCE_STATE_DEPTH_WRITE);
    let unordered = D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    let twin = |t: &TitleTexture| resource::host_side(t.guest()).expect("host texture").1;
    let read = |t: &TitleTexture, from: u32, sync: [u32; 2], access: [u32; 2]| {
        let entry = TextureRecord {
            sync,
            access,
            layout: [from, LAYOUT_UNORDERED_ACCESS],
            resource: t.guest() as usize,
            sub: WHOLE,
            flags: 0,
            _pad: 0,
        };
        let mut read = super::Read::default();
        read.texture(&entry);
        assert_eq!(read.refused, 0);
        read.kept
    };
    let scope = ([SYNC_COMPUTE_SHADING; 2], [ACCESS_UNORDERED_ACCESS; 2]);
    let expected = super::Global { sync: scope.0, access: scope.1 };
    for from in [LAYOUT_UNORDERED_ACCESS, LAYOUT_UNDEFINED] {
        let depth = texture(unordered);
        assert_eq!(twin(&depth).is_none(), resource::lazy_twins(), "waits for its first need only if asked to");
        assert!(read(&depth, from, scope.0, scope.1).contains(&expected), "from layout {from}");
        assert_eq!(twin(&depth).is_none(), resource::lazy_twins(), "this barrier copies nothing, so it makes no twin");
    }
    // A depth texture with no unordered access has no twin to order.
    let plain = texture(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
    let depth_write = ([SYNC_DEPTH_STENCIL; 2], [ACCESS_DEPTH_STENCIL_WRITE; 2]);
    let entry = TextureRecord {
        sync: depth_write.0,
        access: depth_write.1,
        layout: [LAYOUT_DEPTH_STENCIL_WRITE; 2],
        resource: plain.guest() as usize,
        sub: WHOLE,
        flags: 0,
        _pad: 0,
    };
    let mut other = super::Read::default();
    other.texture(&entry);
    assert!(other.kept.is_empty());

    // A use that needs the twin gets it, made then.
    let viewed = texture(unordered);
    assert!(resource::host_side_with_twin(viewed.guest()).expect("host texture").1.is_some());
    assert!(twin(&viewed).is_some());
    assert!(resource::host_side_with_twin(plain.guest()).expect("host texture").1.is_none());
}

#[test]
#[ignore = "requires hardware D3D12 enhanced barriers and LARP_D3D12_DEBUG=1; run in isolation"]
fn terminal_depth_uav_twin_copy_on_hardware() {
    const CLEAR: f32 = 0.25;
    let host = host().expect("D3D12 host with enhanced barriers");
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    static ERROR: AtomicI32 = AtomicI32::new(-1);
    let callback = Callback::listen(host, &ERROR)
        .expect("enable LARP_D3D12_DEBUG=1 with Windows Graphics Tools installed");
    for (extra_flag, after, inbound) in [
        (
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            LAYOUT_UNORDERED_ACCESS,
            true,
        ),
        (D3D12_RESOURCE_FLAG_NONE, LAYOUT_DEPTH_STENCIL_READ, false),
    ] {
        eprintln!("Terminal depth barrier: guest layout {after}, inbound twin copy {inbound}");
        let depth = TitleTexture::new(
            DXGI_FORMAT_D32_FLOAT,
            D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL | extra_flag,
            1,
            D3D12_RESOURCE_STATE_DEPTH_WRITE,
        );
        let mut list = host.new_list().unwrap();
        list.mark_title();
        list.uses(
            depth.guest(),
            &depth.1,
            D3D12_RESOURCE_STATE_DEPTH_WRITE.0 as u32,
        );
        let view = D3D12_DEPTH_STENCIL_VIEW_DESC {
            Format: DXGI_FORMAT_D32_FLOAT,
            ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let dsv = host.dsv(&depth.1.texture, Some(&view));
        unsafe {
            list.list
                .ClearDepthStencilView(dsv, D3D12_CLEAR_FLAG_DEPTH, CLEAR, 0, None)
        };

        // The inbound counter advances inside record_twin_copy, not at submission or readback.
        let copies = || resource::TWINS[3].load(Relaxed);
        let before = copies();
        title_barrier(
            &list,
            TextureRecord {
                sync: [SYNC_DEPTH_STENCIL, SYNC_NONE],
                access: [ACCESS_DEPTH_STENCIL_WRITE, ACCESS_NO_ACCESS],
                layout: [LAYOUT_DEPTH_STENCIL_WRITE, after],
                resource: depth.guest() as usize,
                sub: WHOLE,
                flags: 0,
                _pad: 0,
            },
        );
        assert_eq!(
            copies(),
            before + u64::from(inbound),
            "inbound copies recorded by the final title barrier (layout {after})"
        );
        callback.assert_clean();
        list.close();
        host.execute(&[&list]);
        callback.assert_clean();
        if inbound {
            assert_eq!(
                read_twin_texel(host, &depth),
                CLEAR.to_bits(),
                "depth bits in the native twin"
            );
            callback.assert_clean();
        }
    }
}

/// Copies between a depth texture and its twin that have nothing to bring are
/// counted with `LARP_TWIN_COPY_SKIP=count`, and left out too with `1`; every
/// other one is recorded, and the texels are the same in each case.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers and LARP_D3D12_DEBUG=1; run in isolation, without LARP_TWIN_COPY_SKIP, with count and with 1"]
fn twin_copies_with_nothing_to_bring_can_be_left_out() {
    let host = host().expect("D3D12 host with enhanced barriers");
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    static ERROR: AtomicI32 = AtomicI32::new(-1);
    let callback = Callback::listen(host, &ERROR)
        .expect("enable LARP_D3D12_DEBUG=1 with Windows Graphics Tools installed");
    let mode = crate::twinsides::Mode::asked();
    let depth = TitleTexture::new(
        DXGI_FORMAT_D32_FLOAT,
        D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        1,
        D3D12_RESOURCE_STATE_DEPTH_WRITE,
    );
    let twin = resource::host_side_with_twin(depth.guest()).expect("host texture").1.expect("D32 colour twin");
    let view = D3D12_DEPTH_STENCIL_VIEW_DESC {
        Format: DXGI_FORMAT_D32_FLOAT,
        ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
        ..Default::default()
    };
    let dsv = host.dsv(&depth.1.texture, Some(&view));
    const WRITE: (u32, u32, u32) = (SYNC_DEPTH_STENCIL, ACCESS_DEPTH_STENCIL_WRITE, LAYOUT_DEPTH_STENCIL_WRITE);
    const UNORDERED: (u32, u32, u32) = (SYNC_COMPUTE_SHADING, ACCESS_UNORDERED_ACCESS, LAYOUT_UNORDERED_ACCESS);
    const READ: (u32, u32, u32) = (SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE, LAYOUT_SHADER_RESOURCE);
    let clear = |list: &HostList, value: f32| {
        list.count_command();
        list.uses(depth.guest(), &depth.1, D3D12_RESOURCE_STATE_DEPTH_WRITE.0 as u32);
        // SAFETY: an open list and a view of a live texture in DEPTH_STENCIL_WRITE.
        unsafe { list.list.ClearDepthStencilView(dsv, D3D12_CLEAR_FLAG_DEPTH, value, 0, None) };
    };
    // A shader's write of the twin, through a view no list is told of.
    let heap = |flags| {
        let desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: 1,
            Flags: flags,
            NodeMask: 0,
        };
        // SAFETY: plain object creation.
        unsafe { host.device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&desc) }.unwrap()
    };
    let (seen, plain) = (heap(D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE), heap(D3D12_DESCRIPTOR_HEAP_FLAG_NONE));
    let colour = &twin.colour.texture;
    let unordered = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        ..Default::default()
    };
    for heap in [&seen, &plain] {
        // SAFETY: a live texture with unordered access and a heap of one slot.
        unsafe {
            host.device.CreateUnorderedAccessView(colour, None, Some(&unordered), heap.GetCPUDescriptorHandleForHeapStart())
        };
    }
    let shade = |list: &HostList, value: f32| {
        list.count_command();
        // SAFETY: an open list; the twin rests in unordered access.
        unsafe {
            list.list.SetDescriptorHeaps(&[Some(seen.clone())]);
            list.list.ClearUnorderedAccessViewUint(
                seen.GetGPUDescriptorHandleForHeapStart(),
                plain.GetCPUDescriptorHandleForHeapStart(),
                colour,
                &[value.to_bits(); 4],
                &[],
            );
        }
    };
    let counts = || [2, 3, 4].map(|i| resource::TWINS[i].load(Relaxed));
    // What `run` records of copies out, copies in and copies with nothing to bring.
    let run = |record: &dyn Fn(&HostList)| {
        let mut list = host.new_list().unwrap();
        list.mark_title();
        let before = counts();
        record(&list);
        let after = counts();
        callback.assert_clean();
        list.close();
        host.execute(&[&list]);
        callback.assert_clean();
        std::array::from_fn::<u64, 3, _>(|i| after[i] - before[i])
    };
    let recorded = |all: [u64; 2], equal: [u64; 2]| {
        let left_out = if mode == crate::twinsides::Mode::Skip { equal } else { [0; 2] };
        let counted = if mode.follows() { equal[0] + equal[1] } else { 0 };
        [all[0] - left_out[0], all[1] - left_out[1], counted]
    };
    let to = |list: &HostList, from, to| title_barrier(list, depth.entry(from, to, 0));

    // In, out with nothing between, in again after reads: one copy of three brings anything.
    let first = run(&|list| {
        clear(list, 0.25);
        to(list, WRITE, UNORDERED);
        to(list, UNORDERED, READ);
        to(list, READ, UNORDERED);
    });
    assert_eq!(first, recorded([1, 2], [1, 1]));
    assert_eq!(read_twin_texel(host, &depth), 0.25f32.to_bits());

    // The twin is written between: that copy out counts, the copy in behind it does not.
    let second = run(&|list| {
        shade(list, 0.5);
        to(list, UNORDERED, READ);
        to(list, READ, UNORDERED);
    });
    assert_eq!(second, recorded([1, 1], [0, 1]));
    // A list knows nothing of the one before: its first copies are recorded.
    let third = run(&|list| {
        to(list, UNORDERED, READ);
        list.count_command();
        to(list, READ, WRITE);
        to(list, WRITE, UNORDERED);
    });
    assert_eq!(third, recorded([1, 1], [0, 0]));
    assert_eq!(read_twin_texel(host, &depth), 0.5f32.to_bits(), "the depth texture was given the twin's texels");

    // The depth texture is cleared between: the copy in counts.
    let fourth = run(&|list| {
        to(list, UNORDERED, READ);
        to(list, READ, WRITE);
        clear(list, 0.75);
        to(list, WRITE, READ);
        to(list, READ, UNORDERED);
    });
    assert_eq!(fourth, recorded([1, 1], [0, 0]));
    assert_eq!(read_twin_texel(host, &depth), 0.75f32.to_bits());
}

/// A pool of parts of `POOL_PART` bytes that show the same pages.
static POOL_PART: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static POOL_AT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn parts_share(from: usize, to: usize, out: &mut Vec<(usize, [usize; 2])>) -> bool {
    let (base, part) = (POOL_AT.load(Relaxed), POOL_PART.load(Relaxed));
    out.extend(
        (from..to)
            .step_by(64 << 10)
            .map(|at| (at, [1, (at - base) % part])),
    );
    true
}

impl TitleTexture {
    /// The title's objects of `descs` at `addresses` of its alias pool, in
    /// no layout: all made before the first has a host copy, as the title
    /// does.
    fn in_pool<const N: usize>(members: [(usize, &D3D12_RESOURCE_DESC1); N]) -> [Self; N] {
        members
            .map(|(address, desc)| Self::made_in_pool(address, desc))
            .map(|owner| {
                let copy = resource::host_copy(owner.as_raw().cast()).expect("host texture");
                Self(owner, copy)
            })
    }

    /// The title's object of `desc` at `address` of its alias pool, with no
    /// host copy.
    fn made_in_pool(address: usize, desc: &D3D12_RESOURCE_DESC1) -> IUnknown {
        Self::made_in_pool_for(address, desc, None)
    }

    /// [`Self::made_in_pool`], given a clear value as the title gives one.
    fn made_in_pool_for(
        address: usize,
        desc: &D3D12_RESOURCE_DESC1,
        clear: Option<&D3D12_CLEAR_VALUE>,
    ) -> IUnknown {
        let mut raw = null();
        let device = std::ptr::without_provenance::<u8>(8); // Only compared with null.
        let made = resource::create_at_address(
            device.cast(),
            address as u64,
            from_ref(desc).cast(),
            LAYOUT_UNDEFINED,
            clear.map_or(null(), |c| from_ref(c).cast()),
            &resource::PAGEABLE_IIDS[0],
            &mut raw,
        );
        assert_eq!(made, S_OK);
        // As in `new`.
        unsafe { IUnknown::from_raw(raw.cast_mut().cast()) }
    }

    fn entry(&self, from: (u32, u32, u32), to: (u32, u32, u32), flags: u32) -> TextureRecord {
        TextureRecord {
            sync: [from.0, to.0],
            access: [from.1, to.1],
            layout: [from.2, to.2],
            resource: self.guest() as usize,
            sub: WHOLE,
            flags,
            _pad: 0,
        }
    }
}

/// The title places its pool at `base`, of `parts` parts.
fn place_pool(base: usize, parts: usize) {
    let (kind, flags, protect) = crate::regions::POOL;
    let len = parts * POOL_PART.load(Relaxed);
    crate::regions::reserved(base, len, kind, flags, protect, false);
}

/// Whether a pool shares by what it needs is decided once for a placement
/// of it, before a host copy of any member is made; a placement after one
/// that shares does too.
#[test]
#[ignore = "requires a discrete NVIDIA or an AMD card with a budget of 10 GiB to under 16 GiB on Windows; run in isolation without LARP_ALIAS_SHARE"]
fn a_placement_of_the_pool_shares_by_its_need_on_hardware() {
    if host().is_none() {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    }
    let Some(budget) = crate::cardmem::figures().map(|f| f.budget) else {
        eprintln!("skipped: the card gives no memory figures");
        return;
    };
    // Under 10 GiB the pool shares by the card alone; from 16 GiB on, on
    // another vendor's card, under Wine or with LARP_ALIAS_SHARE set, it
    // never shares by its need.
    if !crate::cardmem::may_share_by_need() || !(10 << 30..16 << 30).contains(&budget) {
        eprintln!(
            "skipped: needs a discrete NVIDIA or an AMD card with a budget of 10 GiB to under 16 GiB on Windows, \
             without LARP_ALIAS_SHARE (budget here: {} MB)",
            budget >> 20
        );
        return;
    }
    // Keep this budget-only probe independent of the live commit threshold
    // (128 GiB keeps both the < 3 GiB floor and > 50% pool share clear).
    let _commit_headroom = crate::cardmem::test_commit_headroom(128 << 30);
    // 512 MiB at 8 bytes a texel, as many as come to about a third of the budget.
    const PART: usize = 1 << 30;
    let member = |side: u32| D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(side),
        Height: side,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let (small, large) = (member(64), member(8192));
    let many = (budget / 3).div_ceil(512 << 20) as usize;
    // Addresses no one else has; nothing reads or writes them.
    let base = 0x7000_0000_0000usize;
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(PART, Relaxed);
    crate::regions::mapped_pages_from(parts_share);

    place_pool(base, many + 2);
    let [first] = TitleTexture::in_pool([(base, &small)]);
    assert!(!first.1.pooled() && !crate::cardmem::share_pool());
    assert_eq!(crate::cardmem::share_pool_why(), None);
    // Members made later do not change what was decided for this placement.
    let late: Vec<_> = (2..many + 2)
        .map(|part| TitleTexture::made_in_pool(base + part * PART, &large))
        .collect();
    let [second] = TitleTexture::in_pool([(base + PART, &small)]);
    assert!(!second.1.pooled() && !crate::cardmem::share_pool());
    assert_eq!(crate::cardmem::share_pool_why(), None);
    drop((first, second));

    // The next placement holds the large ones from the start.
    place_pool(base, many + 2);
    let [first] = TitleTexture::in_pool([(base, &small)]);
    assert!(first.1.pooled() && crate::cardmem::share_pool());
    assert_eq!(
        crate::cardmem::share_pool_why(),
        Some("memory of their own each would take too much of the card's budget")
    );
    drop((first, late));

    // One with little in it, after it.
    place_pool(base, many + 2);
    let [first] = TitleTexture::in_pool([(base, &small)]);
    assert!(first.1.pooled() && crate::cardmem::share_pool());
    assert_eq!(
        crate::cardmem::share_pool_why(),
        Some("memory of their own each would take too much of the card's budget")
    );

    // Exercise live commit pressure in a fresh process because the card-budget
    // decision above is intentionally latched once for this process.
    let child = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "barriers::scope_hardware_test::tight_commit_headroom_shares_in_a_fresh_process",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .output()
        .expect("run isolated commit-headroom probe");
    let stdout = String::from_utf8_lossy(&child.stdout);
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(
        child.status.success()
            && stdout.contains("1 passed;")
            && !stderr.contains("skipped:"),
        "{stdout}\n{stderr}"
    );
}

#[test]
#[ignore = "requires a native non-UMA Windows D3D12 host with a budget of at least 10 GiB and no LARP_ALIAS_SHARE; run in a fresh process"]
fn tight_commit_headroom_shares_in_a_fresh_process() {
    let _commit_headroom = crate::cardmem::test_commit_headroom(2 << 30);
    let Some(host) = host() else {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    };
    let Some(budget) = crate::cardmem::figures().map(|f| f.budget) else {
        eprintln!("skipped: the card gives no memory figures");
        return;
    };
    if host.is_uma()
        || !crate::cardmem::may_share_by_commit()
        || budget < 10 << 30
    {
        eprintln!(
            "skipped: needs a native non-UMA Windows host with a budget of at least 10 GiB and no LARP_ALIAS_SHARE \
             (uma={}, wine={}, budget={} MB)",
            host.is_uma(),
            crate::host::on_wine(),
            budget >> 20
        );
        return;
    }
    assert!(crate::cardmem::share_pool());
    assert_eq!(
        crate::cardmem::share_pool_why(),
        Some("live system commit headroom is under 3 GiB")
    );
}

/// The title's members of a pool that shares memory, through the calls the
/// title makes: one is filled, another of the same pages is discarded into
/// a layout shaders read, part of it is written, and the rest must be zero.
/// With no discard it holds the first one's texels, which shows the two do
/// share memory here.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers and LARP_D3D12_DEBUG=1; run in isolation"]
fn a_pooled_texture_discarded_for_shaders_reads_zero_on_hardware() {
    // Read once, at the first host copy in a pool. (Run in isolation.)
    unsafe { std::env::set_var("LARP_ALIAS_SHARE", "1") };
    let host = host().expect("D3D12 host with enhanced barriers");
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    static ERROR: AtomicI32 = AtomicI32::new(-1);
    let callback = Callback::listen(host, &ERROR)
        .expect("enable LARP_D3D12_DEBUG=1 with Windows Graphics Tools installed");
    const HALF: usize = 64 << 20;
    // Never given back: the title's memory outlives its resources.
    let room = std::alloc::Layout::from_size_align(2 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);

    const NOTHING: (u32, u32, u32) = (SYNC_NONE, ACCESS_NO_ACCESS, LAYOUT_UNDEFINED);
    const TARGET: (u32, u32, u32) = (
        SYNC_RENDER_TARGET,
        ACCESS_RENDER_TARGET,
        LAYOUT_RENDER_TARGET,
    );
    const UNORDERED: (u32, u32, u32) = (
        SYNC_COMPUTE_SHADING,
        ACCESS_UNORDERED_ACCESS,
        LAYOUT_UNORDERED_ACCESS,
    );
    const READ: (u32, u32, u32) = (
        SYNC_ALL_SHADING,
        ACCESS_SHADER_RESOURCE,
        LAYOUT_SHADER_RESOURCE,
    );
    const COPY_TO: (u32, u32, u32) = (SYNC_COPY, ACCESS_COPY_DEST, LAYOUT_COPY_DEST);
    const COPY_FROM: (u32, u32, u32) = (SYNC_COPY, ACCESS_COPY_SOURCE, LAYOUT_COPY_SOURCE);
    let (rt, ua) = (
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    );
    let (typed, typeless) = (
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R16G16B16A16_TYPELESS,
    );
    // 8 bytes a texel: 16 MiB flat, past one copy of zeros; 16 MiB deep.
    let shaped = |deep: bool, format, flags| D3D12_RESOURCE_DESC1 {
        Dimension: if deep {
            D3D12_RESOURCE_DIMENSION_TEXTURE3D
        } else {
            D3D12_RESOURCE_DIMENSION_TEXTURE2D
        },
        Width: if deep { 256 } else { 2048 },
        Height: if deep { 256 } else { 1024 },
        DepthOrArraySize: if deep { 32 } else { 1 },
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: flags,
        ..Default::default()
    };
    let filler = D3D12_RESOURCE_DESC1 {
        Height: 3072,
        ..shaped(false, typed, rt | ua)
    };
    const DISCARD: u32 = 1;
    const WRITTEN: usize = 512;
    for (what, desc, to, flags, zero) in [
        // The typed UAV must not gain ALLOW_RENDER_TARGET: a copy before
        // any discard or clear on such a target triggers debug-layer ID 1422.
        ("no discard", shaped(false, typed, ua), UNORDERED, 0, false),
        (
            "target, unordered",
            shaped(false, typed, rt | ua),
            UNORDERED,
            DISCARD,
            true,
        ),
        (
            "target, read",
            shaped(false, typed, rt | ua),
            READ,
            DISCARD,
            true,
        ),
        (
            "unordered only",
            shaped(false, typed, ua),
            UNORDERED,
            DISCARD,
            true,
        ),
        (
            "volume, unordered only",
            shaped(true, typed, ua),
            UNORDERED,
            DISCARD,
            true,
        ),
        (
            "volume, unordered only, flags retained",
            shaped(true, typed, ua),
            UNORDERED,
            DISCARD,
            true,
        ),
        (
            "typeless, unordered only",
            shaped(false, typeless, ua),
            UNORDERED,
            DISCARD,
            true,
        ),
    ] {
        // The copy-zeroing route never adds render-target flags to UAV-only textures.
        // The title's pool is placed anew, and its members made, before one is used.
        place_pool(base, 2);
        let [first, second] = TitleTexture::in_pool([(base, &filler), (base + HALF, &desc)]);
        assert!(
            first.1.pooled() && second.1.pooled(),
            "placed in the pool's heap"
        );
        if desc.Flags & rt == D3D12_RESOURCE_FLAGS(0) {
            // SAFETY: a plain query on a live resource.
            assert_eq!(unsafe { second.1.texture.GetDesc() }.Flags, ua, "{what}");
        }

        let mut list = host.new_list().unwrap();
        list.mark_title();
        title_barrier(&list, first.entry(NOTHING, TARGET, DISCARD));
        let rtv = host.rtv(0, Some(&first.1.texture), None);
        unsafe { list.list.ClearRenderTargetView(rtv, &[0.75; 4], None) };
        // One is let go and the other taken into use in one call, with no
        // wait for the first's draws but its own.
        title_barriers(
            &list,
            &[
                first.entry(TARGET, NOTHING, 0),
                second.entry(NOTHING, to, flags),
            ],
        );
        callback.assert_clean();
        // What the title writes then stands: a run of texels of the first's.
        title_barriers(&list, &[second.entry(to, COPY_TO, 0)]);
        let written = [0x3Cu8; WRITTEN];
        let (source, bytes) = list.upload(host, WRITTEN as u64).unwrap();
        unsafe { bytes.copy_from(written.as_ptr(), WRITTEN) };
        let at = D3D12_TEXTURE_COPY_LOCATION {
            pResource: unsafe { std::mem::transmute_copy(&second.1.texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: unsafe { std::mem::transmute_copy(&source) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: desc.Format,
                        Width: (WRITTEN / 8) as u32,
                        Height: 1,
                        Depth: 1,
                        RowPitch: WRITTEN as u32,
                    },
                },
            },
        };
        // Both are borrowed, and outlive the synchronous submission.
        unsafe { list.list.CopyTextureRegion(&at, 0, 0, 0, &from, None) };
        title_barrier(&list, second.entry(COPY_TO, COPY_FROM, 0));
        let (buffer, placed) =
            crate::capture::read_back(&host.device, &list.list, &second.1.texture).unwrap();
        let shape = placed.Footprint;
        let rows = (shape.Height * shape.Depth) as usize;
        let (row, pitch) = (shape.Width as usize * 8, shape.RowPitch as usize);
        let mut texels = vec![0xAAu8; row * rows];
        list.defer_read_back(buffer, texels.as_mut_ptr(), [row, rows, pitch]);
        list.close();
        host.execute(&[&list]);
        callback.assert_clean();
        assert_eq!(texels[..WRITTEN], written, "{what}: what the title wrote");
        let stale = texels[WRITTEN..].iter().filter(|&&b| b != 0).count();
        eprintln!("{what}: {stale} of {} bytes not zero", texels.len());
        if zero {
            assert_eq!(stale, 0, "{what}: bytes that hold another member's texels");
        } else {
            assert_ne!(stale, 0, "{what}: the two members do not share memory");
        }
    }
}

/// A buffer and a texture of a pool that shares memory, handed over in one
/// call each way with no wait of the title's: the pool is asked which buffer
/// is its own, and the debug layer takes the waits given in their place.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers and the debug layer (Graphics Tools)"]
fn direct3d_takes_the_waits_given_in_shared_memory_on_hardware() {
    crate::host::alone_in_process::alone(
        module_path!(),
        "direct3d_takes_the_waits_given_in_shared_memory_on_hardware",
        &[("LARP_D3D12_DEBUG", "1"), ("LARP_ALIAS_SHARE", "1")],
        shared_memory_waits,
    );
}

fn shared_memory_waits() {
    let Some(host) = host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    static ERROR: AtomicI32 = AtomicI32::new(-1);
    let Some(callback) = Callback::listen(host, &ERROR) else {
        eprintln!("skipped: no D3D12 debug layer here (Windows Graphics Tools)");
        return;
    };
    const HALF: usize = 64 << 20;
    // Never given back: the title's memory outlives its resources. The last part is outside the pool.
    let room = std::alloc::Layout::from_size_align(3 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);
    place_pool(base, 2);

    let one = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
    let bytes = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: 1 << 20,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: one,
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let target = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 256,
        Height: 256,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: one,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let [inside, outside] = [base, base + 2 * HALF].map(|at| TitleTexture::made_in_pool(at, &bytes));
    let [texture] = TitleTexture::in_pool([(base + HALF, &target)]);
    assert!(texture.1.pooled(), "placed in the pool's heap");
    assert!(shares_memory(inside.as_raw() as usize) && !shares_memory(outside.as_raw() as usize));

    const NOTHING: (u32, u32, u32) = (SYNC_NONE, ACCESS_NO_ACCESS, LAYOUT_UNDEFINED);
    const TARGET: (u32, u32, u32) = (SYNC_RENDER_TARGET, ACCESS_RENDER_TARGET, LAYOUT_RENDER_TARGET);
    const WRITTEN: (u32, u32) = (SYNC_COMPUTE_SHADING, ACCESS_UNORDERED_ACCESS);
    let mut list = host.new_list().unwrap();
    list.mark_title();
    let hand_over = |from: (u32, u32), to: (u32, u32), texture: TextureRecord| {
        let buffer = BufferRecord {
            sync: [from.0, to.0],
            access: [from.1, to.1],
            resource: inside.as_raw() as usize,
            offset: 0,
            size: u64::MAX,
        };
        let groups = [
            Group { kind: GROUP_BUFFER, count: 1, records: from_ref(&buffer).cast() },
            Group { kind: GROUP_TEXTURE, count: 1, records: from_ref(&texture).cast() },
        ];
        title_groups(&list, 2, groups.as_ptr().cast());
    };
    let none = (SYNC_NONE, ACCESS_NO_ACCESS);
    hand_over(WRITTEN, none, texture.entry(NOTHING, TARGET, 1));
    let rtv = host.rtv(0, Some(&texture.1.texture), None);
    unsafe { list.list.ClearRenderTargetView(rtv, &[0.0; 4], None) };
    hand_over(none, WRITTEN, texture.entry(TARGET, NOTHING, 0));
    list.close();
    host.execute(&[&list]);
    callback.assert_clean();
}

/// The layer's clears to zero of pooled textures, through the calls the title
/// makes, are the clears the host made those textures for: the debug layer
/// says nothing, of the creation, the clear or the submission. A clear value
/// of the title's own stands, and a texture outside the pool is given none,
/// which shows the layer does report such a clear here.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers and the debug layer (Graphics Tools)"]
fn a_pooled_textures_zero_clear_is_the_one_it_is_made_for_on_hardware() {
    crate::host::alone_in_process::alone(
        module_path!(),
        "a_pooled_textures_zero_clear_is_the_one_it_is_made_for_on_hardware",
        &[("LARP_D3D12_DEBUG", "1"), ("LARP_ALIAS_SHARE", "1")],
        pooled_zero_clears,
    );
}

fn pooled_zero_clears() {
    let Some(host) = host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    static SEEN: Mutex<Vec<i32>> = Mutex::new(Vec::new());
    let Some(_callback) = Callback::register(host, Some(warned), &SEEN) else {
        eprintln!("skipped: no D3D12 debug layer here (Windows Graphics Tools)");
        return;
    };
    let said = || std::mem::take(&mut *SEEN.lock().unwrap_or_else(|e| e.into_inner()));
    const PART: usize = 64 << 20;
    // Never given back: the title's memory outlives its resources.
    let room = std::alloc::Layout::from_size_align(PART, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(PART, Relaxed);
    crate::regions::mapped_pages_from(parts_share);

    const NOTHING: (u32, u32, u32) = (SYNC_NONE, ACCESS_NO_ACCESS, LAYOUT_UNDEFINED);
    const TARGET: (u32, u32, u32) = (
        SYNC_RENDER_TARGET,
        ACCESS_RENDER_TARGET,
        LAYOUT_RENDER_TARGET,
    );
    const READ: (u32, u32, u32) = (
        SYNC_ALL_SHADING,
        ACCESS_SHADER_RESOURCE,
        LAYOUT_SHADER_RESOURCE,
    );
    const DISCARD: u32 = 1;
    const MISMATCH: i32 = D3D12_MESSAGE_ID_CLEARRENDERTARGETVIEW_MISMATCHINGCLEARVALUE.0;
    let (rt, ua) = (
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    );
    let typed = DXGI_FORMAT_R16G16B16A16_FLOAT;
    let flat = |format, flags| D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 256,
        Height: 256,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: flags,
        ..Default::default()
    };
    let made = |desc: &D3D12_RESOURCE_DESC1, clear: Option<&D3D12_CLEAR_VALUE>| {
        place_pool(base, 1);
        let owner = TitleTexture::made_in_pool_for(base, desc, clear);
        let copy = resource::host_copy(owner.as_raw().cast()).expect("host texture");
        let texture = TitleTexture(owner, copy);
        assert!(texture.1.pooled(), "placed in the pool's heap");
        texture
    };
    // The layer's own device work until here is not what is asked about.
    said();

    // Control: outside the pool the texture has no clear value.
    let plain = TitleTexture::new(typed, rt | ua, 1, D3D12_RESOURCE_STATE_COMMON);
    let mut list = host.new_list().unwrap();
    list.mark_title();
    title_barrier(&list, plain.entry(NOTHING, TARGET, DISCARD));
    let rtv = host.rtv(0, Some(&plain.1.texture), None);
    unsafe { list.list.ClearRenderTargetView(rtv, &[0.0; 4], None) };
    list.close();
    host.execute(&[&list]);
    assert_eq!(
        said(),
        [MISMATCH],
        "the debug layer reports a clear the texture was not made for"
    );

    for (what, desc, target) in [
        ("unordered only", flat(typed, ua), false),
        (
            "unordered only, another format",
            flat(DXGI_FORMAT_R8G8B8A8_UNORM, ua),
            false,
        ),
        ("the title's target", flat(typed, rt), true),
        ("the title's target, unordered", flat(typed, rt | ua), true),
        (
            "levels and slices",
            D3D12_RESOURCE_DESC1 {
                MipLevels: 3,
                DepthOrArraySize: 2,
                ..flat(typed, ua)
            },
            false,
        ),
        (
            "volume",
            D3D12_RESOURCE_DESC1 {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D,
                DepthOrArraySize: 8,
                ..flat(typed, ua)
            },
            false,
        ),
        // Given zeros by a copy: no target, and no clear value.
        (
            "typeless",
            flat(DXGI_FORMAT_R16G16B16A16_TYPELESS, ua),
            false,
        ),
    ] {
        let texture = made(&desc, None);
        let flags = unsafe { texture.1.texture.GetDesc() }.Flags;
        assert_eq!(
            flags.contains(rt),
            target,
            "{what}: made as a render target"
        );
        let mut list = host.new_list().unwrap();
        list.mark_title();
        title_barrier(&list, texture.entry(NOTHING, READ, DISCARD));
        list.close();
        host.execute(&[&list]);
        assert_eq!(said(), [], "{what}");
    }

    // The title's clear value: its own clear matches, one to zero does not.
    let colour = [0.25, 0.5, 0.75, 1.0];
    let clear = D3D12_CLEAR_VALUE {
        Format: typed,
        Anonymous: D3D12_CLEAR_VALUE_0 { Color: colour },
    };
    let texture = made(&flat(typed, rt | ua), Some(&clear));
    let mut list = host.new_list().unwrap();
    list.mark_title();
    title_barrier(&list, texture.entry(NOTHING, TARGET, DISCARD));
    let rtv = host.rtv(0, Some(&texture.1.texture), None);
    unsafe { list.list.ClearRenderTargetView(rtv, &colour, None) };
    assert_eq!(
        said(),
        [],
        "the title's clear value is the one the texture has"
    );
    unsafe { list.list.ClearRenderTargetView(rtv, &[0.0; 4], None) };
    assert_eq!(
        said(),
        [MISMATCH],
        "the title's clear value is not replaced by zero"
    );
    list.close();
    host.execute(&[&list]);
    assert_eq!(said(), []);
}

/// As the last of these four tests, where each member has memory of its own: a slot the
/// title left as it was lets go of a texture of the placement before once
/// its view has ended, so nothing keeps the texture.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation"]
fn a_replaced_placement_lets_go_of_textures_with_memory_of_their_own_on_hardware() {
    use crate::{descriptor, hostmem};
    // Read once, at the first host copy in a pool. (Run in isolation.)
    unsafe { std::env::set_var("LARP_ALIAS_SHARE", "0") };
    let Some(host) = host() else {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    };
    const HALF: usize = 64 << 20;
    // Never given back: the title's memory outlives its resources.
    let room = std::alloc::Layout::from_size_align(2 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);
    // 32 MiB: a texture of this size is committed.
    let member = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 2048,
        Height: 2048,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let members = [(base, &member), (base + HALF, &member)];

    // The title's description is followed by words of its own (zeros here).
    let desc = [descriptor::HeapDesc::views(8); 2];
    let mut views = null();
    let made = descriptor::create_heap(
        null(),
        desc.as_ptr(),
        &resource::PAGEABLE_IIDS[0],
        &mut views,
    );
    assert_eq!(made, S_OK);
    // As in `TitleTexture::new`.
    let _views = unsafe { IUnknown::from_raw(views.cast_mut().cast()) };
    let views = descriptor::heap(views);
    let slots = views.host().expect("a host view heap");
    let show = |slot: u32, texture: &TitleTexture| {
        descriptor::create_srv(null(), texture.guest(), null(), views.handle(slot).unwrap());
        assert_eq!(
            slots.kept_by(slot).as_ref(),
            Some(&texture.1.texture),
            "slot {slot}"
        );
    };
    let held = || {
        let held = hostmem::now().largest(hostmem::Place::Card);
        let textures = |p: &&(hostmem::Pool, u64)| matches!(p.0, hostmem::Pool::Textures);
        held.iter().find(textures).map_or(0, |p| p.1)
    };
    // Until `bytes` less than `from` are held: what was let go is dropped by
    // the reaper.
    let falls = |from: u64, bytes: u64| {
        let waiting = std::time::Instant::now();
        while held() + bytes > from {
            assert!(waiting.elapsed() < std::time::Duration::from_secs(10), "{} of {from} bytes held", held());
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    const ENDED: u32 = 1;
    const LIVE: u32 = 2;
    const ALONE: u32 = 3;
    const ONE: u64 = 32 << 20;

    place_pool(base, 2);
    let [ended, live] = TitleTexture::in_pool(members);
    let alone = TitleTexture::new(
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        D3D12_RESOURCE_FLAG_NONE,
        1,
        D3D12_RESOURCE_STATE_COMMON,
    );
    assert_eq!(crate::poolheap::heap_of(&ended.1.texture), None);
    assert!(crate::poolheap::place_of(&ended.1.texture).is_some());
    assert_eq!(
        crate::poolheap::place_of(&ended.1.texture),
        crate::poolheap::place_of(&live.1.texture)
    );
    assert_eq!(crate::poolheap::place_of(&alone.1.texture), None);
    show(ENDED, &ended);
    show(LIVE, &live);
    show(ALONE, &alone);
    let both = held();
    assert!(both >= 2 * ONE);

    // The title lets the texture go and does not write the slot again.
    drop(ended);
    let now = crate::host::now_ms();
    host.let_replaced_pools_go_at(now);
    assert!(slots.keeps(ENDED), "the placement stands: nothing looks at its slots");

    place_pool(base, 2);
    host.let_replaced_pools_go_at(now + 1);
    assert_eq!(slots.kept_by(ENDED), None);
    falls(both, ONE);
    assert_eq!(slots.kept_by(LIVE).as_ref(), Some(&live.1.texture), "its view is live");
    assert_eq!(slots.kept_by(ALONE).as_ref(), Some(&alone.1.texture), "not the pool's");

    // The release of the last one makes a look due at once.
    drop(live);
    host.let_replaced_pools_go_at(now + 2);
    assert_eq!(slots.kept_by(LIVE), None);
    falls(both, 2 * ONE);
    assert_eq!(slots.kept_by(ALONE).as_ref(), Some(&alone.1.texture));
}

/// As the test before, for an object whose texture is made only once the
/// title has placed its pool again, with another object at its address: the
/// texture is of the placement of its object, so the slot that shows it lets
/// go of it, and the one that shows the other's does not.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation"]
fn a_texture_made_after_its_placement_was_replaced_is_let_go_of_on_hardware() {
    use crate::{descriptor, poolheap};
    // Read once, at the first host copy in a pool. (Run in isolation.)
    unsafe { std::env::set_var("LARP_ALIAS_SHARE", "0") };
    let Some(host) = host() else {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    };
    const HALF: usize = 64 << 20;
    // Never given back: the title's memory outlives its resources.
    let room = std::alloc::Layout::from_size_align(HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);
    let member = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 2048,
        Height: 2048,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    // The title's description is followed by words of its own (zeros here).
    let desc = [descriptor::HeapDesc::views(8); 2];
    let mut views = null();
    let made = descriptor::create_heap(
        null(),
        desc.as_ptr(),
        &resource::PAGEABLE_IIDS[0],
        &mut views,
    );
    assert_eq!(made, S_OK);
    // As in `TitleTexture::new`.
    let _views = unsafe { IUnknown::from_raw(views.cast_mut().cast()) };
    let views = descriptor::heap(views);
    let slots = views.host().expect("a host view heap");
    let show = |slot: u32, texture: &TitleTexture| {
        descriptor::create_srv(null(), texture.guest(), null(), views.handle(slot).unwrap());
        assert_eq!(slots.kept_by(slot).as_ref(), Some(&texture.1.texture), "slot {slot}");
    };
    const OLD: u32 = 1;
    const NEW: u32 = 2;

    place_pool(base, 1);
    let old = TitleTexture::made_in_pool(base, &member);
    place_pool(base, 1);
    let [new] = TitleTexture::in_pool([(base, &member)]);
    let copy = resource::host_copy(old.as_raw().cast()).expect("host texture");
    let old = TitleTexture(old, copy);
    let (of_old, of_new) = (poolheap::place_of(&old.1.texture), poolheap::place_of(&new.1.texture));
    assert!(of_old.is_some() && of_new.is_some());
    assert_ne!(of_old, of_new, "each is of its own object's placement");
    show(OLD, &old);
    show(NEW, &new);

    let now = crate::host::now_ms();
    host.let_replaced_pools_go_at(now);
    assert_eq!(slots.kept_by(OLD).as_ref(), Some(&old.1.texture), "its view is live");
    drop(old);
    host.let_replaced_pools_go_at(now + 1);
    assert_eq!(slots.kept_by(OLD), None);
    assert_eq!(slots.kept_by(NEW).as_ref(), Some(&new.1.texture), "of the placement that stands");
}

/// As the test before, where the members share memory: the heap is laid out
/// for the object that stands at the address now, and the texture of the one
/// before, of the same description, gets memory of its own.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation"]
fn a_texture_made_after_its_placement_was_replaced_takes_no_place_of_the_next_on_hardware() {
    use crate::poolheap;
    // Read once, at the first host copy in a pool. (Run in isolation.)
    unsafe { std::env::set_var("LARP_ALIAS_SHARE", "1") };
    if host().is_none() {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    }
    const HALF: usize = 64 << 20;
    // Never given back: the title's memory outlives its resources.
    let room = std::alloc::Layout::from_size_align(2 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);
    let member = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 2048,
        Height: 2048,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let members = [(base, &member), (base + HALF, &member)];
    let copy = |object: &IUnknown| resource::host_copy(object.as_raw().cast()).expect("host texture");

    place_pool(base, 2);
    let old = members.map(|(at, desc)| TitleTexture::made_in_pool(at, desc));
    place_pool(base, 2);
    let new = members.map(|(at, desc)| TitleTexture::made_in_pool(at, desc));
    // The old one's first, so that it cannot begin the new layout either.
    let late = [copy(&old[0]), copy(&new[0]), copy(&new[1]), copy(&old[1])];
    let heaps = late.each_ref().map(|t| poolheap::heap_of(&t.texture));
    assert_eq!((heaps[0], heaps[3]), (None, None), "the old objects' have memory of their own");
    assert!(heaps[1].is_some() && heaps[2].is_some(), "the new objects' share the pool's");
    let places = late.each_ref().map(|t| poolheap::place_of(&t.texture));
    assert!(places[0].is_some() && places[0] == places[3], "and are looked for as their placement's");
}

/// The pages a layout is made from are read after the look at the placement. The title
/// places its pool again just then: the old object's texture gets memory of its own, no
/// layout is made from the next placement's pages under the old one's number, and the
/// next one's objects are laid out by their own.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation"]
fn a_pool_placed_again_while_its_pages_are_read_is_not_laid_out_on_hardware() {
    static AGAIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    fn placed_meanwhile(from: usize, to: usize, out: &mut Vec<(usize, [usize; 2])>) -> bool {
        if AGAIN.swap(false, Relaxed) {
            place_pool(POOL_AT.load(Relaxed), 2);
        }
        parts_share(from, to, out)
    }
    placed_again_during_a_layout(placed_meanwhile, || AGAIN.store(true, Relaxed));
}

/// As above, with the pool placed again once the layout is made and before it is
/// known: it is let go of unused.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation"]
fn a_pool_placed_again_once_its_layout_is_made_is_not_laid_out_on_hardware() {
    placed_again_during_a_layout(parts_share, || {
        let again = || place_pool(POOL_AT.load(Relaxed), 2);
        *crate::poolheap::LAID_OUT_NOW.lock().unwrap() = Some(again);
    });
}

/// `arm` has the pool placed again during the next layout, with `pages` its pages.
fn placed_again_during_a_layout(pages: crate::regions::MappedPages, arm: fn()) {
    use crate::poolheap;
    // Read once, at the first host copy in a pool. (Run in isolation.)
    unsafe { std::env::set_var("LARP_ALIAS_SHARE", "1") };
    if host().is_none() {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    }
    const HALF: usize = 64 << 20;
    // Never given back: the title's memory outlives its resources.
    let room = std::alloc::Layout::from_size_align(2 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(pages);
    let member = pool_target();
    let members = [(base, &member), (base + HALF, &member)];
    let copy = |object: &IUnknown| resource::host_copy(object.as_raw().cast()).expect("host texture");

    place_pool(base, 2);
    let old = members.map(|(at, desc)| TitleTexture::made_in_pool(at, desc));
    let first = crate::regions::pool_placements();
    arm();
    let late = copy(&old[0]);
    assert_eq!(crate::regions::pool_placements(), first + 1, "placed again meanwhile");
    assert_eq!(poolheap::heap_of(&late.texture), None, "the old object's has memory of its own");
    let new = members.map(|(at, desc)| TitleTexture::made_in_pool(at, desc));
    let copies = [copy(&new[0]), copy(&new[1])];
    let heaps = copies.each_ref().map(|t| poolheap::heap_of(&t.texture));
    assert!(heaps[0].is_some() && heaps[0] == heaps[1], "the new objects' share the pool's");
}

/// An object the title made at an address before it had a pool there is of no placement.
/// Its texture, made once the pool stands there with a member of the same description,
/// takes no place of that one's.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation"]
fn a_texture_of_an_object_older_than_the_pool_takes_no_place_in_it_on_hardware() {
    use crate::poolheap;
    // Read once, at the first host copy in a pool. (Run in isolation.)
    unsafe { std::env::set_var("LARP_ALIAS_SHARE", "1") };
    if host().is_none() {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    }
    const HALF: usize = 64 << 20;
    // Never given back: the title's memory outlives its resources.
    let room = std::alloc::Layout::from_size_align(2 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);
    let member = pool_target();
    let copy = |object: &IUnknown| resource::host_copy(object.as_raw().cast()).expect("host texture");

    let before = TitleTexture::made_in_pool(base, &member);
    assert_eq!(poolheap::placement_of(before.as_raw() as usize), None);
    place_pool(base, 2);
    let new = [base, base + HALF].map(|at| TitleTexture::made_in_pool(at, &member));
    let copies = [copy(&before), copy(&new[0]), copy(&new[1])];
    let heaps = copies.each_ref().map(|t| poolheap::heap_of(&t.texture));
    assert_eq!(heaps[0], None, "the older object's has memory of its own");
    assert!(heaps[1].is_some() && heaps[1] == heaps[2], "the members' share the pool's");
}

/// A 2048 by 2048 render target of 32 MiB, as members of the title's pool are.
fn pool_target() -> D3D12_RESOURCE_DESC1 {
    D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 2048,
        Height: 2048,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    }
}

/// The title places its pool again while view slots still show members of
/// the one before: a slot whose view has ended lets go of its resource, one
/// whose view is live goes on showing it, and the old heap goes with the
/// last of them. Its heap is evicted only after a look that follows the
/// release of the last of them. Slots that show anything else are left as
/// they are.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation, with LARP_D3D12_DEBUG=1 for the debug layer's checks"]
fn a_replaced_pool_goes_once_no_live_view_shows_it_on_hardware() {
    use crate::{descriptor, hostmem};
    // Read once, at the first host copy in a pool. (Run in isolation.)
    unsafe { std::env::set_var("LARP_ALIAS_SHARE", "1") };
    let Some(host) = host() else {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    };
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    const HALF: usize = 64 << 20;
    // Never given back: the title's memory outlives its resources.
    let room = std::alloc::Layout::from_size_align(2 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);
    let member = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 256,
        Height: 256,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    // Two members with pages of their own, in either placement.
    let members = [(base, &member), (base + (16 << 20), &member)];

    // The title's description is followed by words of its own (zeros here).
    let desc = [descriptor::HeapDesc::views(8); 2];
    let mut views = null();
    let made = descriptor::create_heap(
        null(),
        desc.as_ptr(),
        &resource::PAGEABLE_IIDS[0],
        &mut views,
    );
    assert_eq!(made, S_OK);
    // As in `TitleTexture::new`.
    let _views = unsafe { IUnknown::from_raw(views.cast_mut().cast()) };
    let views = descriptor::heap(views);
    let slots = views.host().expect("a host view heap");
    // Listened to from here: the layer reports the size of the host's view
    // heap, past what D3D12 promises and taken by the driver.
    static ERROR: AtomicI32 = AtomicI32::new(-1);
    let callback = Callback::listen(host, &ERROR);
    assert!(
        !larp_core::switch::on("LARP_D3D12_DEBUG") || callback.is_some(),
        "install Windows Graphics Tools for debug validation"
    );
    if callback.is_none() {
        eprintln!("D3D12 debug layer off: its checks are skipped (LARP_D3D12_DEBUG=1 turns them on)");
    }
    let assert_clean = || callback.iter().for_each(Callback::assert_clean);
    let show = |slot: u32, texture: &TitleTexture| {
        descriptor::create_srv(null(), texture.guest(), null(), views.handle(slot).unwrap());
        assert_eq!(
            slots.kept_by(slot).as_ref(),
            Some(&texture.1.texture),
            "slot {slot}"
        );
    };
    const ENDED: u32 = 1;
    const LIVE: u32 = 2;
    const ALONE: u32 = 3;
    const NEXT: u32 = 4;

    place_pool(base, 2);
    let [ended, live] = TitleTexture::in_pool(members);
    let alone = TitleTexture::new(
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        D3D12_RESOURCE_FLAG_NONE,
        1,
        D3D12_RESOURCE_STATE_COMMON,
    );
    show(ENDED, &ended);
    show(LIVE, &live);
    show(ALONE, &alone);
    let at = crate::poolheap::heap_of(&live.1.texture).expect("placed in the pool's heap");
    assert_eq!(crate::poolheap::heap_of(&ended.1.texture), Some(at));
    assert_eq!(crate::poolheap::heap_of(&alone.1.texture), None);
    // The memory report's figure for the pool's heaps: one counts until the
    // host destroys it.
    let shared = || {
        let held = hostmem::now().largest(hostmem::Place::Card);
        let pool = |p: &&(hostmem::Pool, u64)| matches!(p.0, hostmem::Pool::AliasPool);
        held.iter().find(pool).map_or(0, |p| p.1)
    };
    let one = shared();
    assert_ne!(one, 0);
    // The isolated fixture respects the actual switch. Default verifies
    // zero discards; the experimental ON path needs separate ownership proof.
    let alias_init = crate::poolheap::first_uses_on();
    let first_uses = || crate::host::POOL_FIRST_USES.load(Relaxed);
    assert_eq!(first_uses(), 0, "nothing was submitted yet");

    // The live one has texels to be found after the pool is placed again.
    const NOTHING: (u32, u32, u32) = (SYNC_NONE, ACCESS_NO_ACCESS, LAYOUT_UNDEFINED);
    const TARGET: (u32, u32, u32) = (
        SYNC_RENDER_TARGET,
        ACCESS_RENDER_TARGET,
        LAYOUT_RENDER_TARGET,
    );
    const COPY_FROM: (u32, u32, u32) = (SYNC_COPY, ACCESS_COPY_SOURCE, LAYOUT_COPY_SOURCE);
    let mut list = host.new_list().unwrap();
    list.mark_title();
    title_barrier(&list, live.entry(NOTHING, TARGET, 1));
    let rtv = host.rtv(0, Some(&live.1.texture), None);
    unsafe { list.list.ClearRenderTargetView(rtv, &[1.0; 4], None) };
    title_barrier(&list, live.entry(TARGET, COPY_FROM, 0));
    list.close();
    host.execute(&[&list]);
    drop(list);
    assert_clean();
    assert_eq!(first_uses(), 2 * u64::from(alias_init), "only ON discards both members ahead of the first submission");

    drop(ended);
    place_pool(base, 2);
    let [next, _other] = TitleTexture::in_pool(members);
    show(NEXT, &next);
    assert_ne!(crate::poolheap::heap_of(&next.1.texture), Some(at));
    assert_eq!(shared(), 2 * one);

    // A submission looks at the slots.
    let mut list = host.new_list().unwrap();
    list.mark_title();
    let (buffer, placed) =
        crate::capture::read_back(&host.device, &list.list, &live.1.texture).unwrap();
    let shape = placed.Footprint;
    let (row, rows) = (shape.Width as usize * 8, shape.Height as usize);
    let mut texels = vec![0u16; row / 2 * rows];
    list.defer_read_back(
        buffer,
        texels.as_mut_ptr().cast(),
        [row, rows, shape.RowPitch as usize],
    );
    list.close();
    host.execute(&[&list]);
    drop(list);
    assert_clean();
    let white = 0x3C00;
    assert!(
        texels.iter().all(|&t| t == white),
        "the live member's texels"
    );
    assert_eq!(first_uses(), 4 * u64::from(alias_init), "only ON discards the new placement's members");
    assert_eq!(slots.kept_by(ENDED), None);
    let still = |slot: u32, texture: &TitleTexture| {
        assert_eq!(
            slots.kept_by(slot).as_ref(),
            Some(&texture.1.texture),
            "slot {slot}"
        );
    };
    still(LIVE, &live);
    still(ALONE, &alone);
    still(NEXT, &next);

    // The next look changes nothing while the live one is there.
    let later = crate::host::now_ms() + 10_000;
    host.let_replaced_pools_go_at(later);
    still(LIVE, &live);
    assert_eq!(shared(), 2 * one);

    // The title releases it: its view ends, but slot LIVE still shows it
    // until a look makes the slot again, so its heap stays resident.
    let (handed, evicted) = crate::poolheap::evictions();
    drop(live);
    assert_eq!(
        crate::poolheap::evictions(),
        (handed, evicted),
        "(handed to retirement, evicted): the old heap at the release, before a look let go of slot {LIVE}"
    );
    host.let_replaced_pools_go_at(later + 10_000);
    assert_eq!(slots.kept_by(LIVE), None);
    assert_eq!(
        crate::poolheap::evictions().0,
        handed + 1,
        "the old heap is handed to retirement by the look after the release"
    );
    // The driver call is the worker's: wait for it, bounded.
    let waiting = std::time::Instant::now();
    while crate::poolheap::evictions().1 == evicted {
        assert!(
            waiting.elapsed() < std::time::Duration::from_secs(10),
            "the old heap was not evicted within 10 s of its retirement"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    host.let_replaced_pools_go_at(later + 20_000);
    assert_eq!(shared(), one);
    still(ALONE, &alone);
    still(NEXT, &next);
    assert!(next.1.pooled());
    assert_clean();
}

/// The title let go of its pool's members and places the pool again while a
/// list it began after that is live: the old heap is off the card when the
/// new one is made, not once the list has run, and is evicted that once.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation"]
fn a_replaced_pool_leaves_the_card_ahead_of_the_next_ones_heaps_on_hardware() {
    use crate::{descriptor::stage::Live, poolheap};
    // SAFETY: this fixture runs alone before the host starts its threads.
    unsafe {
        std::env::set_var("LARP_ALIAS_SHARE", "1");
        std::env::set_var("LARP_ALIAS_EVICT_FIRST", "1");
    }
    if host().is_none() {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    }
    const HALF: usize = 64 << 20;
    // Never given back: the title's memory outlives its resources.
    let room = std::alloc::Layout::from_size_align(2 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);
    let member = pool_target();
    let members = [(base, &member), (base + HALF, &member)];

    place_pool(base, 2);
    let old = TitleTexture::in_pool(members);
    let at = poolheap::heap_of(&old[0].1.texture).expect("placed in the pool's heap");
    let mut before = Live::default();
    before.begin();
    drop(old);
    let mut after = Live::default();
    after.begin();

    // A list begun before the release may name them: the heap stays.
    place_pool(base, 2);
    let next = TitleTexture::in_pool(members);
    assert_ne!(poolheap::heap_of(&next[0].1.texture), Some(at));
    assert_eq!(poolheap::evictions(), (0, 0), "a list begun before the release is live");

    // With the lists live at the placement ended it goes as before, on the worker.
    before.end();
    drop(next);
    let mut last = Live::default();
    last.begin();
    after.end();
    let waiting = std::time::Instant::now();
    while poolheap::evictions() != (1, 1) {
        assert!(waiting.elapsed() < std::time::Duration::from_secs(10), "{:?}", poolheap::evictions());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    // Only a list begun after the release is live: the second goes ahead of the next.
    place_pool(base, 2);
    let _third = TitleTexture::in_pool(members);
    assert_eq!(poolheap::evictions(), (1, 2), "(handed to retirement, evicted) while a list begun since is live");
    last.end();
    assert_eq!(poolheap::evictions().0, 2);
    // The worker, should it still run, evicts neither again.
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(poolheap::evictions(), (2, 2));
}

/// A title list names a member of the pool with a command that binds nothing,
/// the title lets go of the pool's members, and only then the list comes to
/// its first draw. While the list is not submitted the old heap stays on the
/// card at the next placement: the list, submitted after that, copies what the
/// old member held. One that only set a member as its target holds the heap
/// too, until the title drops it.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers"]
fn a_list_that_named_a_replaced_pool_before_its_first_draw_keeps_the_heap_on_hardware() {
    // The title's calls are recorded as it makes them.
    crate::host::alone_in_process::alone(
        module_path!(),
        "a_list_that_named_a_replaced_pool_before_its_first_draw_keeps_the_heap_on_hardware",
        &[("LARP_ALIAS_SHARE", "1"), ("LARP_DEFER_LISTS", "0"), ("LARP_ALIAS_EVICT_FIRST", "1")],
        named_before_its_first_draw,
    );
}

fn named_before_its_first_draw() {
    use crate::{descriptor::stage::Live, list::wait_tests as title, poolheap};
    const DIRECT: u32 = D3D12_COMMAND_LIST_TYPE_DIRECT.0 as u32;
    const HALF: usize = 64 << 20;
    let Some(host) = host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    // Never given back: the title's memory outlives its resources.
    let room = std::alloc::Layout::from_size_align(2 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);
    let member = D3D12_RESOURCE_DESC1 { Width: 64, Height: 4, ..pool_target() };
    let members = [(base, &member), (base + HALF, &member)];
    let evicted = |both: (u64, u64)| {
        let waiting = std::time::Instant::now();
        while poolheap::evictions() != both {
            assert!(waiting.elapsed() < std::time::Duration::from_secs(10), "{:?}", poolheap::evictions());
            title::pump();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };

    // The old member is white.
    place_pool(base, 2);
    let old = TitleTexture::in_pool(members);
    let at = poolheap::heap_of(&old[0].1.texture).expect("placed in the pool's heap");
    const NOTHING: (u32, u32, u32) = (SYNC_NONE, ACCESS_NO_ACCESS, LAYOUT_UNDEFINED);
    const TARGET: (u32, u32, u32) = (SYNC_RENDER_TARGET, ACCESS_RENDER_TARGET, LAYOUT_RENDER_TARGET);
    const COPY_FROM: (u32, u32, u32) = (SYNC_COPY, ACCESS_COPY_SOURCE, LAYOUT_COPY_SOURCE);
    let list = host.new_list().unwrap();
    title_barrier(&list, old[0].entry(NOTHING, TARGET, 1));
    let rtv = host.rtv(0, Some(&old[0].1.texture), None);
    unsafe { list.list.ClearRenderTargetView(rtv, &[1.0; 4], None) };
    title_barrier(&list, old[0].entry(TARGET, COPY_FROM, 0));
    list.close();
    host.execute(&[&list]);
    drop(list);

    // The title's list copies from it, and nothing else yet.
    let kept = TitleTexture::new(
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        1,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let list = title::list(DIRECT, false);
    // SAFETY: slot 17 of the list's table is CopyResource.
    let copy: extern "system" fn(This, This, This) = unsafe { std::mem::transmute(list.slot(17)) };
    copy(list.0, kept.guest(), old[0].guest());
    assert!(crate::listgate::direct_lists());
    assert_ne!(crate::list::host_list(list.0).unwrap().order_place(), 0, "the copy already counts");
    drop(old);
    // Its first draw or dispatch.
    let mut bound = Live::default();
    bound.begin();

    place_pool(base, 2);
    let next = TitleTexture::in_pool(members);
    assert_ne!(poolheap::heap_of(&next[0].1.texture), Some(at));
    assert_eq!(poolheap::evictions(), (0, 0), "a list that copies from the old member is not submitted yet");
    // Retirement declines eviction while any direct list exists. Keep
    // the later serial until the title has released its list, even if
    // submission completes inline. It cannot block early eviction.
    let queue = title::queue(DIRECT);
    title::submit_now(&queue, &list);
    drop(list);
    assert!(!crate::listgate::direct_lists());
    bound.end();
    evicted((1, 1));
    let list = host.new_list().unwrap();
    let (from, to) = (D3D12_RESOURCE_STATE_COPY_DEST.0 as u32, D3D12_RESOURCE_STATE_COPY_SOURCE.0 as u32);
    title_transition(&list, kept.guest() as usize, u32::MAX, from, to);
    let (buffer, placed) = crate::capture::read_back(&host.device, &list.list, &kept.1.texture).unwrap();
    let shape = placed.Footprint;
    let (row, rows) = (shape.Width as usize * 8, shape.Height as usize);
    let mut texels = vec![0u16; row / 2 * rows];
    list.defer_read_back(buffer, texels.as_mut_ptr().cast(), [row, rows, shape.RowPitch as usize]);
    list.close();
    host.execute(&[&list]);
    drop(list);
    let white = 0x3C00;
    assert!(texels.iter().all(|&t| t == white), "what the old member held");

    // A list that set a member as its target and drew nothing yet.
    let list = title::list(DIRECT, false);
    let mut view = [0u64; 14];
    let view = view.as_mut_ptr() as u64;
    crate::descriptor::create_rtv(null(), next[0].guest(), null(), view);
    // SAFETY: slot 50 of the list's table is OMSetRenderTargets.
    let targets: extern "system" fn(This, u32, *const u64, i32, *const u64) =
        unsafe { std::mem::transmute(list.slot(50)) };
    let before = Arc::strong_count(&next[0].1);
    targets(list.0, 1, &view, 0, null());
    targets(list.0, 0, null(), 0, null());
    assert!(Arc::strong_count(&next[0].1) > before, "the recording still names the first target");
    assert_ne!(crate::list::host_list(list.0).unwrap().order_place(), 0, "binding alone counts");
    drop(next);
    bound.begin();
    place_pool(base, 2);
    let _third = TitleTexture::in_pool(members);
    assert_eq!(poolheap::evictions(), (1, 1), "a list that has the old member as its target is not submitted yet");
    drop(list);
    assert!(!crate::listgate::direct_lists());
    bound.end();
    evicted((2, 2));
}

/// After a frame reset (alias pool replacement) with `LARP_ALIAS_SHARE=0`,
/// descriptor slots that still hold released non-pool committed textures
/// (ended object views) are cleared by the post-reset sweep, while live
/// committed textures remain pinned in their slots.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation, with LARP_D3D12_DEBUG=1 for the debug layer's checks"]
fn non_pool_released_textures_are_let_go_after_pool_replacement_on_hardware() {
    use crate::descriptor;
    // Run in isolation with pool sharing off: `poolheap::replaced_due` is None.
    unsafe { std::env::set_var("LARP_ALIAS_SHARE", "0") };
    // The sweep is off by default.
    unsafe { std::env::set_var("LARP_RESET_STALE_SWEEP", "1") };
    let Some(host) = host() else {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    };
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    const HALF: usize = 64 << 20;
    let room = std::alloc::Layout::from_size_align(2 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);

    let desc = [descriptor::HeapDesc::views(8); 2];
    let mut views = null();
    let made = descriptor::create_heap(
        null(),
        desc.as_ptr(),
        &resource::PAGEABLE_IIDS[0],
        &mut views,
    );
    assert_eq!(made, S_OK);
    let _views = unsafe { IUnknown::from_raw(views.cast_mut().cast()) };
    let views = descriptor::heap(views);
    let slots = views.host().expect("a host view heap");
    static ERROR: AtomicI32 = AtomicI32::new(-1);
    let callback = Callback::listen(host, &ERROR);
    let assert_clean = || callback.iter().for_each(Callback::assert_clean);

    let show = |slot: u32, texture: &TitleTexture| {
        descriptor::create_srv(null(), texture.guest(), null(), views.handle(slot).unwrap());
        assert_eq!(
            slots.kept_by(slot).as_ref(),
            Some(&texture.1.texture),
            "slot {slot}"
        );
    };

    const ENDED_BEFORE: u32 = 1;
    const ENDED_LATE: u32 = 2;
    const LIVE: u32 = 3;

    // Initial placement (placement 1) with three committed non-pool textures.
    place_pool(base, 2);
    let ended_before = TitleTexture::new(
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        1,
        D3D12_RESOURCE_STATE_COMMON,
    );
    let ended_late = TitleTexture::new(
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        1,
        D3D12_RESOURCE_STATE_COMMON,
    );
    let live = TitleTexture::new(
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        1,
        D3D12_RESOURCE_STATE_COMMON,
    );
    assert_eq!(crate::poolheap::heap_of(&ended_before.1.texture), None);
    show(ENDED_BEFORE, &ended_before);
    show(ENDED_LATE, &ended_late);
    show(LIVE, &live);

    let t0 = crate::host::now_ms();
    // First look on initial placement does nothing.
    host.let_replaced_pools_go_at_frame(t0, 10);
    assert_eq!(slots.kept_by(ENDED_BEFORE).as_ref(), Some(&ended_before.1.texture));

    // Title drops one texture and replaces its alias pool (frame reset).
    // Sweep waits 3 frames (matching slotfree::FRAMES) so pre-reset recorded
    // lists have been submitted before any stale slot is cleared.
    let ended_before_tex = ended_before.1.texture.clone();
    drop(ended_before);
    place_pool(base, 2);
    host.let_replaced_pools_go_at_frame(t0 + 100, 10);
    assert_eq!(
        slots.kept_by(ENDED_BEFORE).as_ref(),
        Some(&ended_before_tex),
        "sweep must defer until 3 frames after reset so pre-reset recorded lists stay intact"
    );
    drop(ended_before_tex);
    host.let_replaced_pools_go_at_frame(t0 + 150, 13);
    assert_eq!(
        slots.kept_by(ENDED_BEFORE),
        None,
        "released non-pool texture must be cleared once 3 frames pass after pool replacement even with LARP_ALIAS_SHARE=0"
    );
    assert_eq!(slots.kept_by(ENDED_LATE).as_ref(), Some(&ended_late.1.texture));
    assert_eq!(slots.kept_by(LIVE).as_ref(), Some(&live.1.texture));

    // A texture released right before the +1s follow-up look keeps its slot
    // there: a list recorded before the release may not be submitted yet and
    // read the slot by its index. The look after that clears it.
    let ended_late_tex = ended_late.1.texture.clone();
    crate::frame::set_current(15);
    drop(ended_late);
    host.let_replaced_pools_go_at_frame(t0 + 1_150, 15);
    assert_eq!(
        slots.kept_by(ENDED_LATE).as_ref(),
        Some(&ended_late_tex),
        "a texture released in this frame stays in its slot"
    );
    drop(ended_late_tex);
    host.let_replaced_pools_go_at_frame(t0 + 3_150, 18);
    assert_eq!(
        slots.kept_by(ENDED_LATE),
        None,
        "late-released non-pool texture must be cleared on the follow-up look"
    );
    assert_eq!(
        slots.kept_by(LIVE).as_ref(),
        Some(&live.1.texture),
        "live non-pool texture must stay in its slot"
    );
    assert_clean();
}

/// The title releases render targets with no reset near, as it does with old
/// ones it held on to for minutes, and leaves their views in slots it does
/// not write again: they leave the card, the colour twin of a depth texture
/// among them, while a target the title keeps goes on being shown.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation, with LARP_D3D12_DEBUG=1 for the debug layer's checks"]
fn targets_released_long_after_a_reset_leave_the_card_on_hardware() {
    use crate::{descriptor, hostmem};
    // The sweep is off by default. (Read once; run in isolation.)
    unsafe { std::env::set_var("LARP_RESET_STALE_SWEEP", "1") };
    let Some(host) = host() else {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    };
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    const ROUNDS: u32 = 6;
    const LIVE: u32 = ROUNDS;
    let desc = [descriptor::HeapDesc::views(8); 2];
    let mut views = null();
    let made = descriptor::create_heap(null(), desc.as_ptr(), &resource::PAGEABLE_IIDS[0], &mut views);
    assert_eq!(made, S_OK);
    // As in `TitleTexture::new`.
    let _views = unsafe { IUnknown::from_raw(views.cast_mut().cast()) };
    let views = descriptor::heap(views);
    let slots = views.host().expect("a host view heap");
    static ERROR: AtomicI32 = AtomicI32::new(-1);
    let callback = Callback::listen(host, &ERROR);
    let assert_clean = || callback.iter().for_each(Callback::assert_clean);

    let ua = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    // 32 MB each: as much as a look at the slots is made for.
    let target = |height, format, flags| TitleTexture::of_size([2048, height], format, flags, 1, D3D12_RESOURCE_STATE_COMMON, None);
    let colour = || target(2048, DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | ua);
    let textures = || {
        let held = hostmem::now().largest(hostmem::Place::Card);
        let pool = |p: &&(hostmem::Pool, u64)| matches!(p.0, hostmem::Pool::Textures);
        held.iter().find(pool).map_or(0, |p| p.1 >> 20)
    };
    let submit = || {
        let mut list = host.new_list().unwrap();
        list.mark_title();
        list.close();
        host.execute(&[&list]);
    };

    let live = colour();
    descriptor::create_srv(null(), live.guest(), null(), views.handle(LIVE).unwrap());
    submit();
    let before = textures();
    assert!(before >= 32, "{before} MB");
    let started = crate::host::now_ms();
    let mut after = Vec::new();
    for round in 0..ROUNDS {
        let handle = views.handle(round).unwrap();
        // Every second one a depth texture, written through its colour twin.
        let old = if round % 2 == 0 {
            let old = colour();
            descriptor::create_srv(null(), old.guest(), null(), handle);
            old
        } else {
            let old = target(4096, DXGI_FORMAT_D32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL | ua);
            const R32_FLOAT: u32 = 41;
            const TEXTURE_2D: u32 = 4;
            descriptor::create_uav(null(), old.guest(), null(), &[R32_FLOAT, TEXTURE_2D, 0, 0, 0, 0, 0, 0, 0, 0], handle);
            assert_ne!(slots.kept_by(round).as_ref(), Some(&old.1.texture), "the twin");
            old
        };
        assert!(slots.kept_by(round).is_some(), "slot {round}");
        submit();
        let (now, frame) = (started + 60_000 * u64::from(round + 1), 10 * u64::from(round + 1));
        crate::frame::set_current(frame);
        drop(old);
        host.let_replaced_pools_go_at_frame(now, frame + 2);
        assert!(slots.kept_by(round).is_some(), "slot {round}: a list from before the release may read it");
        host.let_replaced_pools_go_at_frame(now + 50, frame + 3);
        submit();
        // What was let go is freed by a worker: wait for it, bounded.
        let waiting = std::time::Instant::now();
        while textures() > before && waiting.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        after.push(textures());
    }
    eprintln!("MB of textures on the card: {before} before, {after:?} after each round");
    assert!(after.iter().all(|&mb| mb <= before), "MB of textures on the card: {before} before, {after:?} after each round");
    for round in 0..ROUNDS {
        assert_eq!(slots.kept_by(round), None, "slot {round}");
    }
    assert_eq!(slots.kept_by(LIVE).as_ref(), Some(&live.1.texture));
    assert_clean();
}

/// A list recorded before the title releases a texture, and not submitted
/// yet, reads the texture's slot by its place in the heap, as the title's
/// shaders do: nothing tells the layer which slot it reads. The looks that
/// follow a reset leave the slot alone for three frames from the release
/// (`crate::released`), so the list still reads what the texture held. The
/// look after that makes the slot null, the texture leaves the card, and a
/// list recorded then reads zeros there.
#[test]
#[ignore = "requires hardware D3D12 enhanced barriers; run in isolation, with LARP_D3D12_DEBUG=1 for the debug layer's checks"]
fn a_list_recorded_before_a_release_reads_its_slot_through_the_stale_sweep_on_hardware() {
    use crate::{descriptor, hostmem};
    // As in `non_pool_released_textures_are_let_go_after_pool_replacement_on_hardware`.
    unsafe { std::env::set_var("LARP_ALIAS_SHARE", "0") };
    unsafe { std::env::set_var("LARP_RESET_STALE_SWEEP", "1") };
    let Some(host) = host() else {
        eprintln!("skipped: no D3D12 host with enhanced barriers here");
        return;
    };
    eprintln!("D3D12 adapter: {}", wait_test_support::adapter_name(host));
    const HALF: usize = 64 << 20;
    let room = std::alloc::Layout::from_size_align(2 * HALF, 64 << 10).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(room) } as usize;
    assert_ne!(base, 0);
    POOL_AT.store(base, Relaxed);
    POOL_PART.store(HALF, Relaxed);
    crate::regions::mapped_pages_from(parts_share);

    let desc = [descriptor::HeapDesc::views(8); 2];
    let mut views = null();
    let made = descriptor::create_heap(null(), desc.as_ptr(), &resource::PAGEABLE_IIDS[0], &mut views);
    assert_eq!(made, S_OK);
    // As in `TitleTexture::new`.
    let _views = unsafe { IUnknown::from_raw(views.cast_mut().cast()) };
    let views = descriptor::heap(views);
    let slots = views.host().expect("a host view heap");
    static ERROR: AtomicI32 = AtomicI32::new(-1);
    let callback = Callback::listen(host, &ERROR);
    let assert_clean = || callback.iter().for_each(Callback::assert_clean);
    let held = || {
        let held = hostmem::now().largest(hostmem::Place::Card);
        let textures = |p: &&(hostmem::Pool, u64)| matches!(p.0, hostmem::Pool::Textures);
        held.iter().find(textures).map_or(0, |p| p.1)
    };

    // What reads slot `READ` of the title's heap by its place: a table that
    // begins there, and the texel's four bytes written to a buffer.
    const READ: u32 = 1;
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    let range = D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 1,
        ..Default::default()
    };
    let root = crate::host::root_signature_from_params(&host.device, &[
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
    ])
    .expect("a root signature");
    let shader = "Texture2D<float4> shown : register(t0); RWByteAddressBuffer dst : register(u0);
        [numthreads(1, 1, 1)] void main() {
            float4 texel = shown.Load(int3(0, 0, 0));
            dst.Store(0, uint(texel.r * 255.0 + 0.5) | uint(texel.g * 255.0 + 0.5) << 8
                | uint(texel.b * 255.0 + 0.5) << 16 | uint(texel.a * 255.0 + 0.5) << 24); }";
    let code = crate::host::compile(shader, windows::core::s!("main"), windows::core::s!("cs_5_1")).expect("the shader");
    // SAFETY: the signature and the code live through the call.
    let pipeline: ID3D12PipelineState = unsafe {
        host.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })
    }
    .expect("a pipeline");
    // A list that reads the slot, recorded and closed, with where its answer
    // goes once it has run, and the buffer it writes, to be kept until then.
    // It names no texture: only the heap.
    let record = |read: &mut [u8; 4]| {
        let out = host.uav_buffer(hostmem::Pool::FedHeap, 4).expect("a buffer to write");
        let back = host.read_back_buffer(hostmem::Pool::FedHeap, 4).expect("a buffer to read back");
        let list = host.new_list().expect("a list");
        // SAFETY: the view, the signature and the shader match; the dispatch
        // writes four bytes of `out`; `read` outlives the list's execution.
        unsafe {
            list.list.SetPipelineState(&pipeline);
            list.list.SetComputeRootSignature(&root);
            list.list.SetDescriptorHeaps(&[Some(slots.heap.clone())]);
            list.list.SetComputeRootDescriptorTable(0, slots.gpu_handle(READ));
            list.list.SetComputeRootUnorderedAccessView(1, out.GetGPUVirtualAddress());
            list.list.Dispatch(1, 1, 1);
            list.list.ResourceBarrier(&[transition(&out, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            list.list.CopyBufferRegion(&back, 0, &out, 0, 4);
        }
        list.defer_read_back(back, read.as_mut_ptr(), [4, 1, 4]);
        list.close();
        (list, out)
    };

    // 32 MiB, so that its leaving the card shows; green all over.
    const BYTES: u64 = 32 << 20;
    let colour = [0.0, 1.0, 0.0, 1.0];
    let clear = D3D12_CLEAR_VALUE {
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        Anonymous: D3D12_CLEAR_VALUE_0 { Color: colour },
    };
    place_pool(base, 2);
    let before = held();
    let texture = TitleTexture::of_size(
        [2048, 2048],
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        1,
        D3D12_RESOURCE_STATE_COMMON,
        Some(&clear),
    );
    assert_eq!(crate::poolheap::place_of(&texture.1.texture), None, "not the pool's");
    assert!(held() >= before + BYTES, "{} bytes of textures after {before}", held());
    {
        let mut painted = host.new_list().unwrap();
        painted.mark_title();
        let target = D3D12_RESOURCE_STATE_RENDER_TARGET.0 as u32;
        title_transition(&painted, texture.guest() as usize, u32::MAX, 0, target);
        painted.uses(texture.guest(), &texture.1, target);
        let rtv = host.rtv(0, Some(&texture.1.texture), None);
        // SAFETY: the live view names the texture as a render target on an open list.
        unsafe { painted.list.ClearRenderTargetView(rtv, &colour, None) };
        title_transition(&painted, texture.guest() as usize, u32::MAX, target, 0);
        painted.close();
        host.execute(&[&painted]);
        painted.release();
    }
    descriptor::create_srv(null(), texture.guest(), null(), views.handle(READ).unwrap());
    let shown = texture.1.texture.as_raw() as usize;
    let shows = || slots.kept_by(READ).map(|kept| kept.as_raw() as usize);
    assert_eq!(shows(), Some(shown));
    // The instrument: the slot's texel is the texture's.
    let mut read = [0u8; 4];
    let (list, written) = record(&mut read);
    host.execute(&[&list]);
    list.release();
    drop(written);
    assert_eq!(read, GREEN, "the slot shows the texture");

    // The title places its pool again in frame 10; the first look comes
    // three frames later and finds the texture alive.
    let t0 = crate::host::now_ms();
    host.let_replaced_pools_go_at_frame(t0, 10);
    place_pool(base, 2);
    host.let_replaced_pools_go_at_frame(t0 + 100, 10);
    host.let_replaced_pools_go_at_frame(t0 + 150, 13);
    assert_eq!(shows(), Some(shown));

    // Frame 15: a list that reads the slot is recorded, then the title
    // releases the texture, and the look of that frame comes before the list
    // is submitted. So does the look two frames later.
    crate::frame::set_current(15);
    let mut read = [0u8; 4];
    let (list, written) = record(&mut read);
    drop(texture);
    host.let_replaced_pools_go_at_frame(t0 + 1_150, 15);
    assert_eq!(shows(), Some(shown), "released in this frame");
    crate::frame::set_current(17);
    host.let_replaced_pools_go_at_frame(t0 + 3_150, 17);
    assert_eq!(shows(), Some(shown), "released two frames ago");
    assert!(held() >= before + BYTES, "the slot keeps the texture on the card");
    host.execute(&[&list]);
    list.release();
    drop(written);
    assert_eq!(read, GREEN, "the list recorded before the release reads what the texture held");

    // Three frames after the release the slot lets go, and the texture
    // leaves the card (a worker frees it: waited for, bounded).
    crate::frame::set_current(18);
    host.let_replaced_pools_go_at_frame(t0 + 7_150, 18);
    assert_eq!(shows(), None, "the look three frames after the release");
    let waiting = std::time::Instant::now();
    while held() > before {
        assert!(waiting.elapsed() < std::time::Duration::from_secs(10), "{} of {before} bytes of textures held", held());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // A list recorded now reads the null view: zeros.
    let mut read = [0xffu8; 4];
    let (list, written) = record(&mut read);
    host.execute(&[&list]);
    list.release();
    drop(written);
    assert_eq!(read, [0; 4], "the slot is null");
    drop(pipeline);
    assert_clean();
}
