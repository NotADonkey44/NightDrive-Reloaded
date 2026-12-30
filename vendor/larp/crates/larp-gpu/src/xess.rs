//! Intel XeSS super resolution in place of the title's FidelityFX upscaler:
//! the fourth answer of [`crate::dlss`], whose entry points pass a context
//! made for XeSS here. It answers only where the settings name it; no card's
//! default is XeSS.
//!
//! # The library
//!
//! `libxess.dll` is Intel's, published in its XeSS SDK under the Intel
//! Simplified Software License. Every release package includes it in
//! `xess\` beside `larp.exe`. `LARP_XESS_PATH` overrides that folder.
//! It is loaded the first time XeSS is asked for ([`prepare`]):
//! a run that never asks loads nothing. Its interface is declared here by
//! hand from Intel's published documentation of SDK 3.0.2 (the XeSS-SR
//! developer guide and the API reference of `xess.h` and `xess_d3d12.h`),
//! with the layouts checked at build time. The library reports its own
//! XeSS-SR version (see [`MAJOR`]). XeSS runs on any card with shader
//! model 6.4, with kernels of its own on Intel's cards (the guide,
//! "Requirements").
//!
//! # One thread
//!
//! "XeSS-SR is not thread safe. [...] In general, all calls to the XeSS-SR
//! API must be done from the same thread where XeSS-SR was initialized"
//! (the guide, "Thread safety"). The title records its lists on more than
//! one thread, so every call into the library is made on one thread of
//! ours ([`on_worker`]), and the caller waits for it. `xessD3D12Execute`
//! only records into the list it is given, which the waiting caller leaves
//! alone meanwhile.
//!
//! # A dispatch ([`dispatch`])
//!
//! As on the FSR path ([`crate::fsr`]), whose description, placed views and
//! moves this reads with: XeSS asks for its inputs readable by a compute
//! shader and its output in unordered access, and records no barriers of
//! its own (the guide, "Resource States"). What it is given:
//!
//! - colour, depth and motion vectors, at the title's render size from the
//!   corner of each texture; the depth as inverted, and the vectors as of
//!   the output's size or as jittered, where the title's context says so;
//! - the signed motion scale from FidelityFX and the projection jitter
//!   in input pixels. The opposite sign in the guide's "Jitter" section
//!   describes the displacement of sample points;
//! - exposure: with an HDR context, XeSS's own where the title asks for
//!   automatic exposure, else the title's exposure texture; the reciprocal
//!   of the title's pre-exposure as XeSS's multiplier in both modes.
//!   An LDR context gets neither (the guide, "Color");
//! - the title's reactive mask as XeSS's responsive pixel mask, or its
//!   transparency and composition mask where it names no reactive one, if
//!   the texture has one channel; `LARP_XESS_REACTIVE=0` gives none. A
//!   mask the title names again after frames without one is left out until
//!   the title's next context, and the log says so ([`mask_left_out`]);
//! - a reset of the history where the title asks one, the dispatch
//!   before this one never reached XeSS ([`ffx::History`]), or the XeSS
//!   context is a new one ([`Runtime::starts`]);
//! - with an HDR context the colour through [`clean`], without infinities
//!   and NaNs.
//!
//! XeSS writes the title's output; the layer's sharpening pass follows it
//! as it follows DLSS (`crate::sharpen`), XeSS having none of its own, and
//! frame generation is told the frame as on the other paths.
//!
//! # The preset
//!
//! The render size is the settings' ([`crate::dlss::render_size`]), not a
//! preset's. A context is made for the output size and the preset whose
//! range of input sizes, asked of the library, holds the render size and
//! whose optimal size is nearest ([`pick_quality`]); the size is then the
//! dynamic input size XeSS allows within that range (the guide, "Dynamic
//! Resolution").
//!
//! # Lifetime and failures
//!
//! The title makes a new FidelityFX context at every frame reset, so a
//! change of mode or output is a new context here. Within one, a size or
//! flags the XeSS context does not serve make a new XeSS context: one in
//! use is never initialised again, since the lists recorded with it must
//! have run first (the guide, "Initialization"). Each list that names a
//! context holds it from before `xessD3D12Execute` until it is reset
//! (`HostList::hold`); the last share destroys it, on the worker.
//!
//! On a refusal or failed dispatch, try plain enlargement with the same
//! colour and output before restoring their states. With the device removed the
//! host's own handling ends the run. On a sound device the XeSS context is
//! let go and made again at the next dispatch; after [`ROW_LIMIT`] failed
//! dispatches in a row or [`ALL_LIMIT`] in the life of the title's context,
//! or at once where the result says the card, the driver or the library
//! cannot run it, XeSS answers no more in this run and the title's own
//! upscaler takes over at its next frame reset
//! ([`crate::dlss::xess_refused`]).
//!
//! # Credit
//!
//! The worker thread that owns the library, the choice of the preset by
//! the ranges the library gives, the flags of an LDR context, the
//! reciprocal of the pre-exposure as multiplier, the second source of the
//! mask and the limits of the recovery follow the XeSS path of Battlemage
//! Unified (`crates/larp-gpu/src/xess.rs`, GPL-3.0-or-later), written anew
//! on this tree's FSR path.

use std::ffi::{CStr, c_void};
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R8_TYPELESS, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R16_FLOAT, DXGI_FORMAT_R16_TYPELESS,
    DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32_TYPELESS,
};
use windows::core::Interface;

use crate::ffx;
use crate::fsr::{DEPTH, DispatchUpscale, Held, MOTION_VECTORS, OUTPUT, Placed, REQUIRED, RESOURCE_COUNT};
use crate::object::This;

mod clean;

/// The library's file.
const DLL: &str = larp_core::xess_files::UPSCALER.file;

/// `xess_2d_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Size2 {
    x: u32,
    y: u32,
}

impl Size2 {
    fn of([x, y]: [u32; 2]) -> Size2 {
        Size2 { x, y }
    }
}

/// `xess_coord_t`: a texture's corner, always 0 0 here (read by the library
/// alone, from the bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
struct Coord {
    x: u32,
    y: u32,
}

/// `xess_version_t` returned by `xessGetVersion`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
struct Version {
    major: u16,
    minor: u16,
    patch: u16,
    reserved: u16,
}

/// `xess_d3d12_init_params_t` (read by the library alone, from the bytes).
/// The heaps and the pipeline library are optional: none given, XeSS makes
/// its own.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
struct InitParams {
    output: Size2,
    /// `xess_quality_settings_t`.
    quality: i32,
    /// `xess_init_flags_t` bits.
    flags: u32,
    creation_node_mask: u32,
    visible_node_mask: u32,
    temp_buffer_heap: *mut c_void,
    buffer_heap_offset: u64,
    temp_texture_heap: *mut c_void,
    texture_heap_offset: u64,
    pipeline_library: *mut c_void,
}

/// `xess_d3d12_execute_params_t` (read by the library, from the bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
struct ExecuteParams {
    color: *mut c_void,
    velocity: *mut c_void,
    depth: *mut c_void,
    exposure: *mut c_void,
    mask: *mut c_void,
    output: *mut c_void,
    jitter: [f32; 2],
    exposure_scale: f32,
    reset_history: u32,
    input_width: u32,
    input_height: u32,
    color_base: Coord,
    velocity_base: Coord,
    depth_base: Coord,
    mask_base: Coord,
    reserved0: Coord,
    output_base: Coord,
    /// With `XESS_INIT_FLAG_EXTERNAL_DESCRIPTOR_HEAP` alone, which is not
    /// set: XeSS binds a heap of its own.
    descriptor_heap: *mut c_void,
    descriptor_heap_offset: u32,
}

// SAFETY: addresses of D3D12 objects the caller holds through the call. The
// library reads them on the worker while the caller that wrote them waits.
unsafe impl Sync for ExecuteParams {}

// Both headers cap alignment at 8. No field needs more on x64.
const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<Size2>() == 8 && align_of::<Size2>() == 4);
    assert!(offset_of!(Size2, x) == 0 && offset_of!(Size2, y) == 4);
    assert!(size_of::<Coord>() == 8 && align_of::<Coord>() == 4);
    assert!(offset_of!(Coord, x) == 0 && offset_of!(Coord, y) == 4);
    assert!(size_of::<Version>() == 8 && align_of::<Version>() == 2);
    assert!(offset_of!(Version, major) == 0 && offset_of!(Version, minor) == 2);
    assert!(offset_of!(Version, patch) == 4 && offset_of!(Version, reserved) == 6);
    assert!(size_of::<InitParams>() == 64 && align_of::<InitParams>() == 8);
    assert!(offset_of!(InitParams, output) == 0);
    assert!(offset_of!(InitParams, quality) == 8);
    assert!(offset_of!(InitParams, flags) == 12);
    assert!(offset_of!(InitParams, creation_node_mask) == 16);
    assert!(offset_of!(InitParams, visible_node_mask) == 20);
    assert!(offset_of!(InitParams, temp_buffer_heap) == 24);
    assert!(offset_of!(InitParams, buffer_heap_offset) == 32);
    assert!(offset_of!(InitParams, temp_texture_heap) == 40);
    assert!(offset_of!(InitParams, texture_heap_offset) == 48);
    assert!(offset_of!(InitParams, pipeline_library) == 56);
    assert!(size_of::<ExecuteParams>() == 136 && align_of::<ExecuteParams>() == 8);
    assert!(offset_of!(ExecuteParams, color) == 0);
    assert!(offset_of!(ExecuteParams, velocity) == 8);
    assert!(offset_of!(ExecuteParams, depth) == 16);
    assert!(offset_of!(ExecuteParams, exposure) == 24);
    assert!(offset_of!(ExecuteParams, mask) == 32);
    assert!(offset_of!(ExecuteParams, output) == 40);
    assert!(offset_of!(ExecuteParams, jitter) == 48);
    assert!(offset_of!(ExecuteParams, exposure_scale) == 56);
    assert!(offset_of!(ExecuteParams, reset_history) == 60);
    assert!(offset_of!(ExecuteParams, input_width) == 64);
    assert!(offset_of!(ExecuteParams, input_height) == 68);
    assert!(offset_of!(ExecuteParams, color_base) == 72);
    assert!(offset_of!(ExecuteParams, velocity_base) == 80);
    assert!(offset_of!(ExecuteParams, depth_base) == 88);
    assert!(offset_of!(ExecuteParams, mask_base) == 96);
    assert!(offset_of!(ExecuteParams, reserved0) == 104);
    assert!(offset_of!(ExecuteParams, output_base) == 112);
    assert!(offset_of!(ExecuteParams, descriptor_heap) == 120);
    assert!(offset_of!(ExecuteParams, descriptor_heap_offset) == 128);
};

/// `xess_quality_settings_t`, from the largest factor to none, with the
/// factor each has from XeSS 1.3 on (the guide, "Update from XeSS 1.2 and
/// older versions").
const ULTRA_PERFORMANCE: i32 = 100;
const PERFORMANCE: i32 = 101;
const BALANCED: i32 = 102;
const QUALITY: i32 = 103;
const ULTRA_QUALITY: i32 = 104;
const ULTRA_QUALITY_PLUS: i32 = 105;
const NATIVE_AA: i32 = 106;

/// The presets in the order they are asked for: of two equally near, the
/// one of the smaller factor is taken.
const QUALITIES: [i32; 7] =
    [NATIVE_AA, ULTRA_QUALITY_PLUS, ULTRA_QUALITY, QUALITY, BALANCED, PERFORMANCE, ULTRA_PERFORMANCE];

fn quality_name(quality: i32) -> &'static str {
    match quality {
        ULTRA_PERFORMANCE => "Ultra Performance (3.0x)",
        PERFORMANCE => "Performance (2.3x)",
        BALANCED => "Balanced (2.0x)",
        QUALITY => "Quality (1.7x)",
        ULTRA_QUALITY => "Ultra Quality (1.5x)",
        ULTRA_QUALITY_PLUS => "Ultra Quality Plus (1.3x)",
        NATIVE_AA => "Native Anti-Aliasing (1.0x)",
        _ => "a preset this layer does not know",
    }
}

/// `xess_init_flags_t`.
const HIGH_RES_MV: u32 = 1 << 0;
const INVERTED_DEPTH: u32 = 1 << 1;
const EXPOSURE_SCALE_TEXTURE: u32 = 1 << 2;
const RESPONSIVE_PIXEL_MASK: u32 = 1 << 3;
const LDR_INPUT_COLOR: u32 = 1 << 6;
const JITTERED_MV: u32 = 1 << 7;
const ENABLE_AUTOEXPOSURE: u32 = 1 << 8;

/// `xess_result_t`: 0 is success, above it a warning with the call done,
/// below it an error.
const UNSUPPORTED_DEVICE: i32 = -1;
const UNSUPPORTED_DRIVER: i32 = -2;
const INVALID_ARGUMENT: i32 = -4;
const NOT_IMPLEMENTED: i32 = -7;
const UNSUPPORTED: i32 = -10;
const CANT_LOAD_LIBRARY: i32 = -11;
const UNKNOWN: i32 = -1000;

/// A result with its name in Intel's header.
fn result_text(code: i32) -> String {
    let name = match code {
        0 => "XESS_RESULT_SUCCESS",
        1 => "XESS_RESULT_WARNING_NONEXISTING_FOLDER",
        2 => "XESS_RESULT_WARNING_OLD_DRIVER",
        UNSUPPORTED_DEVICE => "XESS_RESULT_ERROR_UNSUPPORTED_DEVICE",
        UNSUPPORTED_DRIVER => "XESS_RESULT_ERROR_UNSUPPORTED_DRIVER",
        -3 => "XESS_RESULT_ERROR_UNINITIALIZED",
        INVALID_ARGUMENT => "XESS_RESULT_ERROR_INVALID_ARGUMENT",
        -5 => "XESS_RESULT_ERROR_DEVICE_OUT_OF_MEMORY",
        -6 => "XESS_RESULT_ERROR_DEVICE",
        NOT_IMPLEMENTED => "XESS_RESULT_ERROR_NOT_IMPLEMENTED",
        -8 => "XESS_RESULT_ERROR_INVALID_CONTEXT",
        -9 => "XESS_RESULT_ERROR_OPERATION_IN_PROGRESS",
        UNSUPPORTED => "XESS_RESULT_ERROR_UNSUPPORTED",
        CANT_LOAD_LIBRARY => "XESS_RESULT_ERROR_CANT_LOAD_LIBRARY",
        -12 => "XESS_RESULT_ERROR_WRONG_CALL_ORDER",
        UNKNOWN => "XESS_RESULT_ERROR_UNKNOWN",
        _ => "a result this layer does not know",
    };
    format!("{name} ({code})")
}

/// Whether a result is of the card, the driver or the library, which no
/// other size or flags change.
fn for_the_run(code: i32) -> bool {
    matches!(code, UNSUPPORTED_DEVICE | UNSUPPORTED_DRIVER | NOT_IMPLEMENTED | UNSUPPORTED | CANT_LOAD_LIBRARY)
}

/// `FFX_UPSCALE_ENABLE_*`, the flags of the title's context.
const FFX_HDR: u32 = 1 << 0;
const FFX_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const FFX_MV_JITTERED: u32 = 1 << 2;
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_AUTO_EXPOSURE: u32 = 1 << 5;

/// Where the dispatch description names the optional inputs
/// ([`DispatchUpscale`]).
const COLOR: usize = 0;
const EXPOSURE: usize = 3;
const REACTIVE: usize = 4;
const TRANSPARENCY: usize = 5;

type Handle = *mut c_void;

/// The library's functions this module calls.
#[derive(Clone, Copy)]
struct Api {
    get_version: unsafe extern "C" fn(version: *mut Version) -> i32,
    create: unsafe extern "C" fn(device: *mut c_void, context: *mut Handle) -> i32,
    init: unsafe extern "C" fn(context: Handle, params: *const InitParams) -> i32,
    execute: unsafe extern "C" fn(context: Handle, list: *mut c_void, params: *const ExecuteParams) -> i32,
    optimal: unsafe extern "C" fn(
        context: Handle,
        output: *const Size2,
        quality: i32,
        optimal: *mut Size2,
        min: *mut Size2,
        max: *mut Size2,
    ) -> i32,
    set_velocity_scale: unsafe extern "C" fn(context: Handle, x: f32, y: f32) -> i32,
    set_exposure_multiplier: unsafe extern "C" fn(context: Handle, scale: f32) -> i32,
    destroy: unsafe extern "C" fn(context: Handle) -> i32,
}

/// The exports behind [`Api`]'s fields, in their order.
const EXPORTS: [&CStr; 8] = [
    c"xessGetVersion",
    c"xessD3D12CreateContext",
    c"xessD3D12Init",
    c"xessD3D12Execute",
    c"xessGetOptimalInputResolution",
    c"xessSetVelocityScale",
    c"xessSetExposureMultiplier",
    c"xessDestroyContext",
];

impl Api {
    /// The functions at the addresses `export` gives for [`EXPORTS`]; Err
    /// names the first it has none for.
    ///
    /// # Safety
    ///
    /// Each address given is the function of that name of a loaded XeSS
    /// library, or one of its signature, and stays callable for the run.
    unsafe fn resolve(export: impl Fn(&CStr) -> Option<usize>) -> Result<Api, String> {
        let mut at = [0usize; EXPORTS.len()];
        for (slot, name) in at.iter_mut().zip(EXPORTS) {
            *slot = export(name).ok_or_else(|| format!("{DLL} has no {}", name.to_string_lossy()))?;
        }
        // SAFETY: the caller's: each address is the function its name
        // declares in `xess.h` or `xess_d3d12.h`, of the field's signature.
        unsafe {
            Ok(Api {
                get_version: std::mem::transmute::<usize, unsafe extern "C" fn(*mut Version) -> i32>(at[0]),
                create: std::mem::transmute::<usize, unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32>(at[1]),
                init: std::mem::transmute::<usize, unsafe extern "C" fn(Handle, *const InitParams) -> i32>(at[2]),
                execute: std::mem::transmute::<
                    usize,
                    unsafe extern "C" fn(Handle, *mut c_void, *const ExecuteParams) -> i32,
                >(at[3]),
                optimal: std::mem::transmute::<
                    usize,
                    unsafe extern "C" fn(Handle, *const Size2, i32, *mut Size2, *mut Size2, *mut Size2) -> i32,
                >(at[4]),
                set_velocity_scale: std::mem::transmute::<usize, unsafe extern "C" fn(Handle, f32, f32) -> i32>(at[5]),
                set_exposure_multiplier: std::mem::transmute::<usize, unsafe extern "C" fn(Handle, f32) -> i32>(at[6]),
                destroy: std::mem::transmute::<usize, unsafe extern "C" fn(Handle) -> i32>(at[7]),
            })
        }
    }
}

/// Intel XeSS SDK 3.0.2 ships XeSS-SR 2.0.2. `xessGetVersion` reports
/// the SR library version. Only its major selects the API (`xess.h`,
/// `xess_version_t`).
const MAJOR: u16 = 2;

fn version_usable(version: Version) -> Result<(), String> {
    if version.major != MAJOR {
        return Err(format!(
            "{DLL} reports XeSS-SR {}. Use XeSS-SR {MAJOR}.x (2.0.2 ships in SDK 3.0.2).",
            version_text(version)
        ));
    }
    Ok(())
}

/// The library where [`prepare`] looks for it: in the folder
/// `LARP_XESS_PATH` names (`named`, none for unset), else in `xess\` in
/// `exe_dir`, the folder of `larp.exe`.
fn library_path_in(named: Option<&str>, exe_dir: Option<&std::path::Path>) -> Result<String, String> {
    let folder = match named {
        Some(folder) => folder.trim_end_matches(['\\', '/']).to_owned(),
        None => exe_dir
            .ok_or("the executable's folder is not known")?
            .join(larp_core::xess_files::UPSCALER.folder)
            .display()
            .to_string(),
    };
    Ok(format!(r"{folder}\{DLL}"))
}

fn missing_library(overridden: bool) -> String {
    if overridden {
        return format!("{DLL} is missing from LARP_XESS_PATH. Clear it to use the packaged copy");
    }
    let folder = larp_core::xess_files::UPSCALER.folder;
    format!("bin/{folder}/{DLL} is missing. The package is incomplete. Unzip the matching FULL zip again")
}

/// The library's file if it is where [`prepare`] looks for it, without
/// loading it; Err: why there is none.
pub fn there() -> Result<String, String> {
    let named = larp_core::config::env_path("LARP_XESS_PATH").and_then(|p| p.to_str().map(str::to_owned));
    let exe = std::env::current_exe().ok();
    let path = library_path_in(named.as_deref(), exe.as_deref().and_then(std::path::Path::parent))?;
    if std::path::Path::new(&path).is_file() { Ok(path) } else { Err(missing_library(named.is_some())) }
}

/// What is known of the library without loading it, for the start's lines:
/// what [`prepare`] said if XeSS was asked for already, else the file where
/// it is looked for. Err: why XeSS is not there.
pub fn found() -> Result<String, String> {
    match LIBRARY.get() {
        Some(_) => prepare(),
        None => Ok(format!("{}, loaded when XeSS is chosen", there()?)),
    }
}

/// The library, loaded, with the version it gives.
struct Library {
    api: Api,
    version: Version,
    path: String,
}

static LIBRARY: OnceLock<Result<Library, String>> = OnceLock::new();

fn load() -> Result<Library, String> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    let path = there()?;
    let module = ffx::load_library(&path).map_err(|code| format!("{path} could not be loaded (system error {code})"))?;
    // SAFETY: a loaded module, which stays loaded for the run, and its
    // exports by their terminated names.
    let api = unsafe {
        Api::resolve(|name| GetProcAddress(module as _, name.as_ptr().cast()).map(|f| f as usize))
    }?;
    let (code, version) = on_worker(move || {
        let mut version = Version::default();
        // SAFETY: the library's call into a struct of its type; it needs no
        // context (`xess.h`).
        let code = unsafe { (api.get_version)(&mut version) };
        (code, version)
    })
    .ok_or("the thread that owns the XeSS library could not be started")?;
    if code < 0 {
        return Err(format!("{path} gave no version: {}", result_text(code)));
    }
    version_usable(version)?;
    Ok(Library { api, version, path })
}

/// Loads the library, at the first ask, and checks its exports and its
/// version. Ok: the line to print; Err: why XeSS is not there. Asking again
/// gives the first answer.
pub fn prepare() -> Result<String, String> {
    match LIBRARY.get_or_init(load) {
        Ok(library) => Ok(format!("XeSS {} ({})", version_text(library.version), library.path)),
        Err(why) => Err(why.clone()),
    }
}

fn version_text(version: Version) -> String {
    format!("{}.{}.{}", version.major, version.minor, version.patch)
}

/// The library can answer: [`prepare`] was asked and found it usable.
pub(crate) fn ready() -> bool {
    LIBRARY.get().is_some_and(Result::is_ok)
}

/// The library's version, once it is loaded.
pub(crate) fn version() -> Option<String> {
    LIBRARY.get()?.as_ref().ok().map(|library| version_text(library.version))
}

fn api() -> Option<&'static Api> {
    LIBRARY.get()?.as_ref().ok().map(|library| &library.api)
}

/// One call for the worker: the caller's closure and the flag that tells
/// the caller it has run, both by address, and the caller to wake.
struct Job {
    run: *mut (dyn FnMut() + Send),
    done: *const AtomicBool,
    caller: std::thread::Thread,
}

// SAFETY: the closure is `Send`, and the caller keeps it and the flag alive
// until the flag is set ([`on_worker`]).
unsafe impl Send for Job {}

/// The thread every call into the library is made on (module comment).
struct Worker {
    jobs: std::sync::mpsc::SyncSender<Job>,
    id: std::thread::ThreadId,
}

fn worker() -> Option<&'static Worker> {
    static WORKER: OnceLock<Option<Worker>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            // No room in the channel: a job is handed over, not queued.
            let (jobs, taken) = std::sync::mpsc::sync_channel::<Job>(0);
            let spawned = std::thread::Builder::new().name("larp-xess".to_owned()).spawn(move || {
                for job in taken {
                    // SAFETY: the caller waits for `done` before it lets go
                    // of the closure, and nothing else runs it.
                    let run = unsafe { &mut *job.run };
                    // A panic stays on this thread: the caller sees a call
                    // that gave nothing, and the next job is served.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
                    // SAFETY: the caller keeps the flag until it reads it
                    // set, which this store makes it; not touched after.
                    unsafe { &*job.done }.store(true, Release);
                    job.caller.unpark();
                }
            });
            match spawned {
                Ok(handle) => Some(Worker { jobs, id: handle.thread().id() }),
                Err(e) => {
                    tracing::warn!("XeSS: the thread that owns the library could not be started ({e}) (said once)");
                    None
                }
            }
        })
        .as_ref()
}

/// Runs `f` on the thread that owns the library and waits for it: what it
/// gave, or None where there is no such thread or `f` panicked. Nothing is
/// allocated for a call: the closure stays on the caller's stack.
fn on_worker<R: Send>(f: impl FnOnce() -> R + Send) -> Option<R> {
    let worker = worker()?;
    if std::thread::current().id() == worker.id {
        return Some(f());
    }
    let mut f = Some(f);
    let mut out = None;
    let mut run = || {
        if let Some(f) = f.take() {
            out = Some(f());
        }
    };
    let done = AtomicBool::new(false);
    {
        let run: *mut (dyn FnMut() + Send + '_) = &mut run;
        // SAFETY: the lifetime alone changes. The worker runs the closure
        // only before it sets `done`, and this function does not return,
        // nor use what the closure borrows, before it has read `done` set.
        let run = unsafe { std::mem::transmute::<*mut (dyn FnMut() + Send + '_), *mut (dyn FnMut() + Send + 'static)>(run) };
        let job = Job { run, done: &raw const done, caller: std::thread::current() };
        if worker.jobs.send(job).is_err() {
            return None;
        }
        while !done.load(Acquire) {
            std::thread::park();
        }
    }
    out
}

/// The input sizes the library takes for a preset at an output size
/// (`xessGetOptimalInputResolution`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Range {
    optimal: [u32; 2],
    min: [u32; 2],
    max: [u32; 2],
}

impl Range {
    /// Whether the library's answer is one: sizes above 0, in order, within
    /// the output.
    fn sound(&self, output: [u32; 2]) -> bool {
        (0..2).all(|i| {
            self.min[i] > 0 && self.min[i] <= self.optimal[i] && self.optimal[i] <= self.max[i] && self.max[i] <= output[i]
        })
    }

    fn holds(&self, render: [u32; 2]) -> bool {
        (0..2).all(|i| self.min[i] <= render[i] && render[i] <= self.max[i])
    }

    /// How far `render` is from the preset's optimal size, in pixels of
    /// both sides.
    fn distance(&self, render: [u32; 2]) -> u64 {
        (0..2).map(|i| u64::from(self.optimal[i].abs_diff(render[i]))).sum()
    }
}

/// Only sizes inside the range returned by XeSS can be dispatched.
/// Among those presets take the nearest optimum, in query order on ties.
fn pick_quality(offered: &[(i32, Range)], render: [u32; 2]) -> Option<(i32, Range)> {
    offered.iter().filter(|(_, range)| range.holds(render)).min_by_key(|(_, range)| range.distance(render)).copied()
}

/// XeSS's flags for a context of the title's `ctx_flags`, with the title's
/// exposure texture (`exposure`) and a mask (`mask`) at hand or not. An LDR
/// context gets neither XeSS's automatic exposure nor an exposure texture
/// (the guide, "Color": "it is recommended to set the exposure value to 1.0
/// and avoid using auto-exposure"); an HDR one XeSS's automatic exposure
/// where the title asks FidelityFX for it, else the title's texture.
fn init_flags(ctx_flags: u32, exposure: bool, mask: bool) -> u32 {
    let mut flags = 0;
    if ctx_flags & FFX_DEPTH_INVERTED != 0 {
        flags |= INVERTED_DEPTH;
    }
    if ctx_flags & FFX_DISPLAY_RESOLUTION_MV != 0 {
        flags |= HIGH_RES_MV;
    }
    if ctx_flags & FFX_MV_JITTERED != 0 {
        flags |= JITTERED_MV;
    }
    if ctx_flags & FFX_HDR == 0 {
        flags |= LDR_INPUT_COLOR;
    } else if ctx_flags & FFX_AUTO_EXPOSURE != 0 {
        flags |= ENABLE_AUTOEXPOSURE;
    } else if exposure {
        flags |= EXPOSURE_SCALE_TEXTURE;
    }
    if mask {
        flags |= RESPONSIVE_PIXEL_MASK;
    }
    flags
}

/// The projection offset is bounded to half an input pixel on each axis
/// (`xess_d3d12_execute_params_t`). Keep the sign on both axes.
fn projection_jitter(offset: [f32; 2]) -> ([f32; 2], bool) {
    let (finite, odd) = ffx::sanitize_jitter(offset);
    let bounded = finite.map(|v| v.clamp(-0.5, 0.5));
    (bounded, odd || bounded != finite)
}

/// XeSS applies the multiplier after selecting the exposure, including
/// its own automatic exposure (XeSS-SR guide, "Color").
fn exposure_multiplier(flags: u32, pre_exposure: f32) -> f32 {
    if flags & LDR_INPUT_COLOR != 0 { 1.0 } else { 1.0 / pre_exposure }
}

/// XeSS reads exposure from a single texel. A larger image is not an
/// exposure map even if the title named it in the same slot.
fn exposure_usable(desc: &D3D12_RESOURCE_DESC) -> bool {
    desc.Width == 1 && desc.Height == 1 && readable_picture(desc, [1, 1])
}

/// Whether the title's masks are given to XeSS: unless `LARP_XESS_REACTIVE`
/// says off.
pub(crate) fn masks_wanted() -> bool {
    static WANTED: OnceLock<bool> = OnceLock::new();
    *WANTED.get_or_init(|| larp_core::switch::asked("LARP_XESS_REACTIVE") != Some(false))
}

/// Whether a texture of `format` can be XeSS's responsive pixel mask: one
/// channel "read as a float value" (the guide, "Responsive Pixel Mask"),
/// the typeless ones as XeSS reads them ("Resource Formats").
fn mask_format(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R8_UNORM
            | DXGI_FORMAT_R8_TYPELESS
            | DXGI_FORMAT_R16_UNORM
            | DXGI_FORMAT_R16_FLOAT
            | DXGI_FORMAT_R16_TYPELESS
            | DXGI_FORMAT_R32_FLOAT
            | DXGI_FORMAT_R32_TYPELESS
    )
}

/// XeSS uses the top-left rectangle. A larger texture is allowed.
fn covers(desc: &D3D12_RESOURCE_DESC, size: [u32; 2]) -> bool {
    desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.DepthOrArraySize == 1
        && desc.SampleDesc.Count == 1
        && !size.contains(&0)
        && desc.Width >= u64::from(size[0])
        && desc.Height >= size[1]
}

fn readable_picture(desc: &D3D12_RESOURCE_DESC, render: [u32; 2]) -> bool {
    covers(desc, render) && !desc.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
}

fn writable_picture(desc: &D3D12_RESOURCE_DESC, output: [u32; 2]) -> bool {
    covers(desc, output) && desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
}

/// Whether the host texture can be the mask of
/// a dispatch of `render` pixels: a 2D texture of a mask's format that
/// covers them.
fn mask_usable(texture: &ID3D12Resource, render: [u32; 2]) -> bool {
    // SAFETY: a live resource.
    let desc = unsafe { texture.GetDesc() };
    readable_picture(&desc, render) && mask_format(desc.Format)
}

/// The resources XeSS reads and writes of those the title named: colour,
/// depth, motion vectors and output always; the exposure texture only for
/// an HDR context without automatic exposure ([`init_flags`]); as mask the
/// reactive one, else the transparency and composition one, whichever is
/// first named, is not the output and is `usable`, and none with `masks`
/// off. The others are not named: nothing is moved or read for them.
fn inputs_named(
    title: &[This; RESOURCE_COUNT],
    ctx_flags: u32,
    masks: bool,
    mut usable: impl FnMut(This) -> bool,
) -> [This; RESOURCE_COUNT] {
    let mut named = *title;
    if ctx_flags & FFX_HDR == 0 || ctx_flags & FFX_AUTO_EXPOSURE != 0 {
        named[EXPOSURE] = std::ptr::null();
    }
    let mask = [REACTIVE, TRANSPARENCY]
        .into_iter()
        .find(|&i| masks && !title[i].is_null() && title[i] != title[OUTPUT] && usable(title[i]));
    for i in [REACTIVE, TRANSPARENCY] {
        if mask != Some(i) {
            named[i] = std::ptr::null();
        }
    }
    named
}

/// What a dispatch asks of an XeSS context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Want {
    output: [u32; 2],
    render: [u32; 2],
    /// [`init_flags`].
    flags: u32,
}

/// An XeSS context, initialised for an output size, a preset and flags.
/// Destroyed, on the worker, when the last share goes: the title's
/// context's, and each host list's that recorded a dispatch of it, let go
/// once the list is reset.
struct Runtime {
    api: &'static Api,
    /// `xess_context_handle_t`.
    handle: usize,
    output: [u32; 2],
    flags: u32,
    range: Range,
    /// The vectors' scale and the exposure multiplier the library was last
    /// told, as bits; [`UNTOLD`] before the first. Set on the worker, with
    /// the dispatch that needs them.
    told_scale: AtomicU64,
    told_multiplier: AtomicU64,
    /// Whether the library has taken a dispatch of this context: until
    /// then it has no history of its own.
    begun: AtomicBool,
}

/// No value told yet: the bits of no pair of floats in use and of no float.
const UNTOLD: u64 = u64::MAX;

impl Runtime {
    /// Whether a dispatch that wants `want` runs on this context: the same
    /// output, a render size it takes, and its flags, or its flags but for
    /// the mask's, which it then goes without (a mask that comes and goes
    /// must not make a context each time).
    fn serves(&self, want: &Want) -> bool {
        self.output == want.output
            && self.range.holds(want.render)
            && (self.flags == want.flags || self.flags == want.flags & !RESPONSIVE_PIXEL_MASK)
    }

    /// Whether the next dispatch is this context's first. A context made
    /// in the middle of the title's (another size, other flags, or after a
    /// failure) has seen none of what the title's context has
    /// ([`Context::history`]): its first dispatch starts anew, whatever the
    /// title asks.
    fn starts(&self) -> bool {
        !self.begun.load(Relaxed)
    }
}

/// Whether a dispatch leaves out a mask the title names: its context was
/// made in a frame without one ([`Runtime::serves`]), and goes on without
/// until the title makes its next context.
fn mask_left_out(context_flags: u32, mask_at_hand: bool) -> bool {
    mask_at_hand && context_flags & RESPONSIVE_PIXEL_MASK == 0
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let (api, handle) = (self.api, self.handle);
        // SAFETY: a context this made, named by no list still to run.
        let code = on_worker(move || unsafe { (api.destroy)(handle as Handle) });
        if code.is_none_or(|code| code < 0) {
            tracing::warn!(
                result = %code.map_or("not called".to_owned(), result_text),
                "XeSS: a context could not be destroyed"
            );
        }
        DESTROYED.fetch_add(1, Relaxed);
    }
}

/// The XeSS context of a title's context, if one is made.
enum Slot {
    Empty,
    Made(Arc<Runtime>),
    /// The library refused to make one for this: not asked again.
    Refused(Want, Refusal),
    /// XeSS answers no more in this run ([`Context::failed`]).
    GivenUp,
}

/// The XeSS side of a context the title made.
pub(crate) struct Context {
    /// Held only for lookup and publication. The worker serializes creation.
    slot: Mutex<Slot>,
    /// The title's dispatches so far, those that recorded nothing included.
    dispatches: AtomicU64,
    /// Whether the next dispatch can reproject from the last one.
    history: ffx::History,
    /// Failed dispatches in a row, and in all.
    failures: [AtomicU32; 2],
}

/// Failed dispatches in a row, and in the life of a title's context, after
/// which XeSS answers no more in this run.
const ROW_LIMIT: u32 = 3;
const ALL_LIMIT: u32 = 12;

/// Since the start: XeSS contexts made, destroyed and refused.
static MADE: AtomicU64 = AtomicU64::new(0);
static DESTROYED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
/// Since the last report: dispatches recorded, failed, with nothing
/// recorded (no host list, resource or context), and recorded with the
/// history reset.
static EVALUATED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static RESETS: AtomicU64 = AtomicU64::new(0);

/// Upscaled frames so far (a diagnostics build's reports begin the count
/// anew).
pub(crate) fn evaluated() -> u64 {
    EVALUATED.load(Relaxed)
}

/// What the card's time in XeSS's dispatch goes under (`crate::cardzones`).
pub(crate) const CARD_UPSCALING: &str = "layer: XeSS upscaling";

/// What a failed dispatch leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    /// The device is removed: nothing here; the host ends the run.
    DeviceLost,
    /// The next dispatch makes a context again.
    Again,
    /// XeSS answers no more in this run.
    GiveUp,
}

/// What follows a dispatch that failed with `code`, the `row`-th in a row
/// and the `all`-th of its context.
fn after_failure(code: i32, row: u32, all: u32, device_removed: bool) -> After {
    if device_removed {
        After::DeviceLost
    } else if for_the_run(code) || row >= ROW_LIMIT || all >= ALL_LIMIT {
        After::GiveUp
    } else {
        After::Again
    }
}

impl Context {
    fn new() -> Context {
        Context {
            slot: Mutex::new(Slot::Empty),
            dispatches: AtomicU64::new(0),
            history: ffx::History::default(),
            failures: Default::default(),
        }
    }

    /// A dispatch failed in `what` with `code`: counted, and what
    /// [`after_failure`] says done. Only the runtime that failed execution
    /// is let go for a retry. A later runtime, a remembered refusal or a
    /// decision to give up may already have taken its place. The
    /// lists that named it hold it until they are reset. With the device
    /// removed nothing is counted against XeSS.
    fn failed(&self, what: &str, code: i32, failed_runtime: Option<&Arc<Runtime>>, device_removed: bool) -> After {
        FAILED.fetch_add(1, Relaxed);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::error!(
                what,
                result = %result_text(code),
                device_removed,
                "XeSS: a call failed, trying plain enlargement on a working device (said once)"
            );
        }
        if device_removed {
            return After::DeviceLost;
        }
        let row = self.failures[0].fetch_add(1, Relaxed).saturating_add(1);
        let all = self.failures[1].fetch_add(1, Relaxed).saturating_add(1);
        let after = after_failure(code, row, all, false);
        let let_go = {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            match after {
                After::DeviceLost => None,
                After::GiveUp => Some(std::mem::replace(&mut *slot, Slot::GivenUp)),
                After::Again => match (&*slot, failed_runtime) {
                    (Slot::Made(current), Some(failed)) if Arc::ptr_eq(current, failed) => {
                        Some(std::mem::replace(&mut *slot, Slot::Empty))
                    }
                    _ => None,
                },
            }
        };
        // Outside the lock: the last share's drop waits for the worker.
        drop(let_go);
        after
    }

    fn succeeded(&self) {
        self.failures[0].store(0, Relaxed);
    }
}

/// A dispatch of `ctx` failed ([`Context::failed`]) on the host's device:
/// where that gives XeSS up, the settings' side is told, and the title's
/// own upscaler takes over at its next frame reset.
fn failed(ctx: &Context, what: &str, code: i32, failed_runtime: Option<&Arc<Runtime>>) {
    if ctx.failed(what, code, failed_runtime, crate::host::device_removed()) == After::GiveUp {
        crate::dlss::xess_refused(&format!("{what} failed with {}", result_text(code)));
    }
}

/// The XeSS side of a context the title makes. Nothing is asked of the
/// library yet: the output and render size are the first dispatch's.
pub(crate) fn create() -> Context {
    Context::new()
}

/// Why the library made no context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Refusal {
    what: &'static str,
    code: i32,
}

/// An XeSS context on `device` (an `ID3D12Device`'s address) for `want`:
/// created, asked for its presets' ranges, and initialised for the preset
/// [`pick_quality`] gives, all on the worker.
fn make(api: &'static Api, device: usize, want: Want) -> Result<Runtime, Refusal> {
    let started = std::time::Instant::now();
    let made = on_worker(move || {
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: the host's device, alive for the run, and an out pointer
        // of ours.
        let code = unsafe { (api.create)(device as *mut c_void, &mut handle) };
        if code < 0 || handle.is_null() {
            return Err(Refusal { what: "xessD3D12CreateContext", code: if code < 0 { code } else { UNKNOWN } });
        }
        let refuse = |what, code| {
            // SAFETY: the context made above, named by nothing.
            unsafe { (api.destroy)(handle) };
            Err(Refusal { what, code })
        };
        let output = Size2::of(want.output);
        let mut offered = [(0, Range::default()); QUALITIES.len()];
        let (mut count, mut last) = (0, UNKNOWN);
        for quality in QUALITIES {
            let (mut optimal, mut min, mut max) = (Size2::default(), Size2::default(), Size2::default());
            // SAFETY: the context, and pointers to structs of ours of the
            // call's types.
            let code = unsafe { (api.optimal)(handle, &output, quality, &mut optimal, &mut min, &mut max) };
            let range = Range { optimal: [optimal.x, optimal.y], min: [min.x, min.y], max: [max.x, max.y] };
            if code >= 0 && range.sound(want.output) {
                offered[count] = (quality, range);
                count += 1;
            } else if code < 0 {
                last = code;
            }
        }
        let Some((quality, range)) = pick_quality(&offered[..count], want.render) else {
            if count != 0 {
                return refuse("render size outside all XeSS input ranges", INVALID_ARGUMENT);
            }
            return refuse("xessGetOptimalInputResolution", last);
        };
        let params = InitParams {
            output,
            quality,
            flags: want.flags,
            creation_node_mask: 0,
            visible_node_mask: 0,
            temp_buffer_heap: std::ptr::null_mut(),
            buffer_heap_offset: 0,
            temp_texture_heap: std::ptr::null_mut(),
            texture_heap_offset: 0,
            pipeline_library: std::ptr::null_mut(),
        };
        // SAFETY: the context and parameters of the call's type; no list
        // names the context yet.
        let code = unsafe { (api.init)(handle, &params) };
        if code < 0 {
            return refuse("xessD3D12Init", code);
        }
        Ok((handle as usize, quality, range, code))
    });
    let (handle, quality, range, warning) =
        made.unwrap_or(Err(Refusal { what: "the thread that owns the library", code: UNKNOWN }))?;
    MADE.fetch_add(1, Relaxed);
    tracing::info!(
        output = format_args!("{}x{}", want.output[0], want.output[1]),
        render = format_args!("{}x{}", want.render[0], want.render[1]),
        preset = quality_name(quality),
        optimal = format_args!("{}x{}", range.optimal[0], range.optimal[1]),
        takes = format_args!("{}x{} to {}x{}", range.min[0], range.min[1], range.max[0], range.max[1]),
        flags = format_args!("{:#x}", want.flags),
        ms = started.elapsed().as_millis() as u64,
        "XeSS: a context made for the title's upscaler dispatches"
    );
    if warning > 0 {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(result = %result_text(warning), "XeSS: the library initialised with a warning (said once)");
        }
    }
    Ok(Runtime {
        api,
        handle,
        output: want.output,
        flags: want.flags,
        range,
        told_scale: AtomicU64::new(UNTOLD),
        told_multiplier: AtomicU64::new(UNTOLD),
        begun: AtomicBool::new(false),
    })
}

/// The XeSS context that serves `want` for `ctx`: the one it has, else a
/// new one in its place; None where XeSS was given up, and Err with the
/// library's refusal, which is remembered: the library is not asked for
/// the same again.
fn find_or_make(ctx: &Context, api: &'static Api, device: usize, want: &Want) -> Result<Option<Arc<Runtime>>, Refusal> {
    // As for FSR and NGX, do not call the library on a lost device.
    // Even a cached context would otherwise reach Execute.
    if crate::fsrfg::device_removed() {
        return Ok(None);
    }
    let lookup = || {
        let slot = ctx.slot.lock().unwrap_or_else(|e| e.into_inner());
        match &*slot {
            Slot::Made(runtime) if runtime.serves(want) => Some(Ok(Some(runtime.clone()))),
            Slot::Refused(refused, refusal) if refused == want => Some(Err(*refusal)),
            Slot::GivenUp => Some(Ok(None)),
            _ => None,
        }
    };
    if let Some(answer) = lookup() {
        return answer;
    }
    // Once on the worker, check for a preceding job's answer. Neither the
    // wait nor the driver's calls take place under the slot lock.
    on_worker(|| lookup().unwrap_or_else(|| install(ctx, want, || make(api, device, *want))))
        .unwrap_or(Err(Refusal { what: "the thread that owns the library", code: UNKNOWN }))
}

fn install(
    ctx: &Context,
    want: &Want,
    create: impl FnOnce() -> Result<Runtime, Refusal>,
) -> Result<Option<Arc<Runtime>>, Refusal> {
    // A change of size or flags: a new context. The one there is is not
    // initialised again, which Intel's guide allows only once the lists
    // recorded with it have run; they hold it until then.
    let (now, result) = match create() {
        Ok(runtime) => {
            let runtime = Arc::new(runtime);
            (Slot::Made(runtime.clone()), Ok(Some(runtime)))
        }
        Err(refusal) => {
            REFUSED.fetch_add(1, Relaxed);
            (Slot::Refused(*want, refusal), Err(refusal))
        }
    };
    let mut slot = ctx.slot.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(*slot, Slot::GivenUp) {
        // A prior dispatch failed while the new context was being made.
        drop(slot);
        return Ok(None);
    }
    let old = std::mem::replace(&mut *slot, now);
    drop(slot);
    // Outside the lock: the last share's drop waits for the worker.
    drop(old);
    result
}

/// What a dispatch gives XeSS, with the host's textures in place of the
/// title's.
struct Frame {
    color: *mut c_void,
    velocity: *mut c_void,
    depth: *mut c_void,
    exposure: *mut c_void,
    mask: *mut c_void,
    output: *mut c_void,
    render: [u32; 2],
    jitter: [f32; 2],
    vectors_scale: [f32; 2],
    multiplier: f32,
    reset: bool,
}

fn bits_of([x, y]: [f32; 2]) -> u64 {
    u64::from(x.to_bits()) << 32 | u64::from(y.to_bits())
}

/// Records XeSS's work for `frame` into `list` with `runtime`: the result
/// of the first call that failed, else `xessD3D12Execute`'s. The list holds
/// the context from before any call, a failed one's too: what a call
/// recorded before it failed runs with the list.
fn execute(runtime: &Arc<Runtime>, list: &crate::host::HostList, frame: &Frame) -> i32 {
    list.hold(Box::new(runtime.clone()));
    let flags = runtime.flags;
    let params = ExecuteParams {
        color: frame.color,
        velocity: frame.velocity,
        depth: frame.depth,
        exposure: if flags & EXPOSURE_SCALE_TEXTURE != 0 { frame.exposure } else { std::ptr::null_mut() },
        mask: if flags & RESPONSIVE_PIXEL_MASK != 0 { frame.mask } else { std::ptr::null_mut() },
        output: frame.output,
        jitter: frame.jitter,
        exposure_scale: 1.0,
        reset_history: u32::from(frame.reset || runtime.starts()),
        input_width: frame.render[0],
        input_height: frame.render[1],
        color_base: Coord::default(),
        velocity_base: Coord::default(),
        depth_base: Coord::default(),
        mask_base: Coord::default(),
        reserved0: Coord::default(),
        output_base: Coord::default(),
        descriptor_heap: std::ptr::null_mut(),
        descriptor_heap_offset: 0,
    };
    let (api, handle, raw_list) = (runtime.api, runtime.handle, list.list.as_raw() as usize);
    let (scale, multiplier) = (frame.vectors_scale, frame.multiplier);
    let (told_scale, told_multiplier) = (&runtime.told_scale, &runtime.told_multiplier);
    let params = &params;
    let code = on_worker(move || {
        let handle = handle as Handle;
        if told_scale.load(Relaxed) != bits_of(scale) {
            // SAFETY: the context, alive while the list holds it.
            let code = unsafe { (api.set_velocity_scale)(handle, scale[0], scale[1]) };
            if code < 0 {
                return code;
            }
            told_scale.store(bits_of(scale), Relaxed);
        }
        if told_multiplier.load(Relaxed) != u64::from(multiplier.to_bits()) {
            // SAFETY: as above.
            let code = unsafe { (api.set_exposure_multiplier)(handle, multiplier) };
            if code < 0 {
                return code;
            }
            told_multiplier.store(u64::from(multiplier.to_bits()), Relaxed);
        }
        // SAFETY: the context; the host's open list, which the waiting
        // caller leaves alone; parameters of the call's type that name
        // live textures in the states XeSS asks for.
        unsafe { (api.execute)(handle, raw_list as *mut c_void, params) }
    })
    .unwrap_or(UNKNOWN);
    if code >= 0 {
        runtime.begun.store(true, Relaxed);
    }
    code
}

/// Sharpen a successful frame or try plain enlargement when XeSS could
/// not write it. Both need the output in unordered access until done.
fn finish_output(
    result: Option<i32>,
    list: &crate::host::HostList,
    held: &Held,
    moves: &[Option<crate::fsr::Move>; RESOURCE_COUNT],
    finish: impl FnOnce(bool),
) {
    finish(result.is_some_and(|code| code >= 0));
    held.move_back(list, moves);
}

/// A skipped dispatch can have recorded alias copies. End its zone even
/// when no runtime or no complete set of textures was available.
fn in_dispatch_zone(mut mark: impl FnMut(&'static str), record: impl FnOnce()) {
    mark("layer: upscaler (XeSS)");
    record();
    mark(crate::cardzones::AFTER_UPSCALER);
}

/// `ffxDispatch` on an XeSS context: the title's description recorded by
/// XeSS into the title's host list where the dispatch stands (module
/// comment).
pub(crate) fn dispatch(ctx: &Context, ctx_flags: u32, desc: *const u8, title_list: This) -> u32 {
    let _zone = larp_tracy::zone!("upscaler: XeSS dispatch");
    // Numbered before anything can skip it, so the dispatch after a skipped
    // one is known not to follow the history ([`ffx::History`]).
    let dispatch = ctx.dispatches.fetch_add(1, Relaxed).wrapping_add(1);
    // SAFETY: the title's description of this type.
    let title = unsafe { desc.cast::<DispatchUpscale>().read_unaligned() };
    let (Some(api), Some(host)) = (api(), crate::host::host()) else {
        SKIPPED.fetch_add(1, Relaxed);
        return ffx::ERROR;
    };
    let device = host.device.as_raw() as usize;
    let mut code = ffx::ERROR;
    let mut ran = false;
    let mut record = |list: &crate::host::HostList, state: &mut crate::draw::State| {
        ran = true;
        let stated = title.resources.map(|r| r.state);
        // Only prepare the selected mask. A replacement between its format
        // check and the dispatch must not inherit that check.
        let mut mask = None;
        let named = inputs_named(&title.resources.map(|r| r.resource as This), ctx_flags, masks_wanted(), |r| {
            mask = crate::resource::host_copy(r).filter(|t| mask_usable(&t.texture, title.render));
            mask.is_some()
        });
        // The copies into placed views first: a copy writes the view in the
        // common layout, and reads its source as the title left it.
        let placed = std::array::from_fn(|i| if i == OUTPUT { Placed::No } else { crate::fsr::place(list, named[i]) });
        let mut read = crate::fsr::readable(&named, &placed);
        let held = Held::of(&read, &stated);
        if let Some(output) = held.get(read[OUTPUT]) {
            // SAFETY: held pins the same resource through recording.
            let desc = unsafe { output.GetDesc() };
            // Plain enlargement needs the same writable rectangle.
            if !writable_picture(&desc, title.upscale) {
                SKIPPED.fetch_add(1, Relaxed);
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Relaxed) {
                    tracing::warn!(
                        requested = ?title.upscale,
                        width = desc.Width,
                        height = desc.Height,
                        "XeSS: skipping a frame without a writable output of the requested size (said once)"
                    );
                }
                return;
            }
        }
        for i in [REACTIVE, TRANSPARENCY] {
            if !held.get(read[i]).zip(mask.as_ref()).is_some_and(|(h, checked)| Arc::ptr_eq(h.copy(), checked)) {
                read[i] = std::ptr::null();
            }
        }
        // Validate the same texture that will be passed to Execute before
        // committing the context to texture exposure.
        if !held.get(read[EXPOSURE]).is_some_and(|texture| {
            // SAFETY: held pins the host resource across this query.
            let desc = unsafe { texture.GetDesc() };
            exposure_usable(&desc)
        }) {
            read[EXPOSURE] = std::ptr::null();
        }
        let mask_at = [REACTIVE, TRANSPARENCY].into_iter().find(|&i| !read[i].is_null());
        let want = Want {
            output: title.upscale,
            render: title.render,
            flags: init_flags(ctx_flags, !read[EXPOSURE].is_null(), mask_at.is_some()),
        };
        let runtime = match find_or_make(ctx, api, device, &want) {
            Ok(runtime) => runtime,
            Err(refusal) => {
                failed(ctx, refusal.what, refusal.code, None);
                None
            }
        };
        if runtime.is_none() {
            if crate::fsrfg::device_removed() {
                SKIPPED.fetch_add(1, Relaxed);
                return;
            }
            // The title presents this output even after a refusal. Only
            // colour and output are needed for the plain enlargement.
            read[DEPTH] = std::ptr::null();
            read[MOTION_VECTORS] = std::ptr::null();
        }
        let flags = runtime.as_ref().map_or(0, |r| r.flags);
        if runtime.is_some() && mask_left_out(flags, mask_at.is_some()) {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::info!(
                    "XeSS: the title names a mask again after frames without one; the context in use was made without \
                     it and goes on without it until the title makes its next context (said once)"
                );
            }
        }
        if flags & RESPONSIVE_PIXEL_MASK == 0 {
            read[REACTIVE] = std::ptr::null();
            read[TRANSPARENCY] = std::ptr::null();
        }
        if flags & EXPOSURE_SCALE_TEXTURE == 0 {
            read[EXPOSURE] = std::ptr::null();
        }
        // Each texture stays as the title states it where that holds
        // XeSS's use; else it is moved for the dispatch and back.
        let moved = crate::fsr::moves(&read, &stated, &placed, |r| held.get(r).is_some());
        held.move_there(list, &moved);
        let textures = held.given(list, &read, &placed);
        let mut slots = [0; REQUIRED.len()];
        let missing = crate::fsr::missing_slots(&textures, &mut slots);
        let mut result = None;
        if let Some(runtime) = runtime.as_ref().filter(|_| missing.is_empty()) {
            let raw = |i: usize| textures[i].map_or(std::ptr::null_mut(), |t| t.as_raw());
            let (jitter, odd_jitter) = projection_jitter(title.jitter);
            let (vectors_scale, odd_scale) = ffx::sanitize_motion_scale(title.vectors_scale);
            let (pre_exposure, odd_pre_exposure) = ffx::sanitize_pre_exposure(title.pre_exposure);
            if odd_jitter || odd_scale || odd_pre_exposure {
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Relaxed) {
                    tracing::warn!(
                        jitter = ?title.jitter,
                        vectors_scale = ?title.vectors_scale,
                        pre_exposure = title.pre_exposure,
                        "XeSS: dispatch scalars that were not finite or out of range were replaced (said once)"
                    );
                }
            }
            if ctx.history.skipped(dispatch) && title.reset == 0 {
                // Said for the first few: a release build counts resets nowhere else.
                static SAID: AtomicU64 = AtomicU64::new(0);
                if SAID.fetch_add(1, Relaxed) < 3 {
                    tracing::info!(
                        dispatch,
                        "XeSS: history restarted, the upscaler did not get the dispatch before this one (said 3 times at most)"
                    );
                }
            }
            let reset = ctx.history.needs_reset(dispatch, title.reset != 0) || runtime.starts();
            let hdr = ctx_flags & FFX_HDR != 0;
            let cleaned = match textures[COLOR] {
                Some(colour) if hdr && clean::wanted() => clean::record(list, colour, title.render),
                _ => None,
            };
            crate::cardzones::own(list, CARD_UPSCALING);
            let frame = Frame {
                color: cleaned.as_ref().map_or(raw(COLOR), ID3D12Resource::as_raw),
                velocity: raw(MOTION_VECTORS),
                depth: raw(DEPTH),
                exposure: raw(EXPOSURE),
                mask: mask_at.map_or(std::ptr::null_mut(), |i| raw(i)),
                output: raw(OUTPUT),
                render: title.render,
                jitter,
                vectors_scale,
                multiplier: exposure_multiplier(runtime.flags, pre_exposure),
                reset,
            };
            {
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Relaxed) {
                    let mask = match mask_at {
                        _ if frame.mask.is_null() => "none",
                        Some(REACTIVE) => "reactive",
                        _ => "transparency and composition",
                    };
                    let format = |i: usize| {
                        // SAFETY: a live resource.
                        textures[i].map_or(0, |t| unsafe { t.GetDesc() }.Format.0)
                    };
                    tracing::info!(
                        hdr,
                        colour_format = format(COLOR),
                        vectors_format = format(MOTION_VECTORS),
                        depth_format = format(DEPTH),
                        output_format = format(OUTPUT),
                        exposure_texture = runtime.flags & EXPOSURE_SCALE_TEXTURE != 0,
                        automatic_exposure = runtime.flags & ENABLE_AUTOEXPOSURE != 0,
                        mask,
                        colour_cleaned = cleaned.is_some(),
                        multiplier = frame.multiplier,
                        "XeSS: the first dispatch given to the library"
                    );
                }
            }
            let r = execute(runtime, list, &frame);
            ctx.history.evaluated(dispatch, r >= 0);
            result = Some((r, frame));
        } else if runtime.is_some() {
            SKIPPED.fetch_add(1, Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    missing = ?missing,
                    "XeSS: skipping the library, a resource the title named (by its place: colour 0, depth 1, motion \
                     vectors 2, output 6) has no host copy or an out of date placed view \
                     (said once; counted)"
                );
            }
        }
        if result.is_some() {
            // XeSS and the clean-up pass left the list in a state of their own.
            state.after_foreign(list);
        }
        finish_output(result.as_ref().map(|(r, _)| *r), list, &held, &moved, |success| {
            let Some(output) = textures[OUTPUT] else { return };
            if success {
                crate::sharpen::record_after_xess(list, state, output.as_raw(), ctx_flags & FFX_HDR != 0);
            } else if let Some(colour) = textures[COLOR]
                && !crate::fsrfg::device_removed()
                && crate::plainscale::record(
                    list, colour.as_raw(), output.as_raw(), title.render, title.upscale, ffx::sanitize_jitter(title.jitter).0,
                )
            {
                state.after_foreign(list);
                code = ffx::OK;
            }
        });
        let Some((result, frame)) = result else { return };
        if result < 0 {
            failed(ctx, "xessD3D12Execute", result, runtime.as_ref());
            return;
        }
        ctx.succeeded();
        EVALUATED.fetch_add(1, Relaxed);
        RESETS.fetch_add(u64::from(frame.reset), Relaxed);
        code = ffx::OK;
        // The frame's depth, motion vectors and camera, for the frame
        // generated at its present.
        let mut told = title;
        told.jitter = frame.jitter;
        told.vectors_scale = frame.vectors_scale;
        told.reset = u8::from(frame.reset);
        crate::dlssfg::dispatched(list, title_list, &crate::fsr::frame_gen_dispatch(&title, &told, ctx_flags));
    };
    crate::list::with_state_for_upscaler(title_list, |list, state| {
        in_dispatch_zone(|name| crate::cardzones::own(list, name), || record(list, state));
    });
    if !ran {
        SKIPPED.fetch_add(1, Relaxed);
    }
    code
}

/// XeSS's part of the upscaler's report line (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) -> String {
    let per = |v: &AtomicU64| v.swap(0, Relaxed) as f64 / frames;
    format!(
        "XeSS {:.2} dispatched, {:.2} failed, {:.2} resets, {:.2} with nothing recorded (no host list, resource or \
         context); since the start {} contexts made, {} destroyed, {} refused; {}",
        per(&EVALUATED),
        per(&FAILED),
        per(&RESETS),
        per(&SKIPPED),
        MADE.load(Relaxed),
        DESTROYED.load(Relaxed),
        REFUSED.load(Relaxed),
        clean::report(frames),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up XeSS library. A [`Script`] says what its calls answer and
    /// keeps what they were given; its address stands for the device and
    /// for the context made on it. The calls arrive on the worker thread,
    /// so what they note is behind a lock, not in thread-locals.
    mod fake {
        use std::ffi::c_void;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
        use std::thread::ThreadId;

        use super::super::{Api, ExecuteParams, Handle, InitParams, Range, Size2, Version};

        /// What `xessD3D12Execute` was given, the addresses as numbers.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub(super) struct Executed {
            pub(super) list: usize,
            pub(super) color: usize,
            pub(super) velocity: usize,
            pub(super) depth: usize,
            pub(super) exposure: usize,
            pub(super) mask: usize,
            pub(super) output: usize,
            pub(super) jitter: [f32; 2],
            pub(super) exposure_scale: f32,
            pub(super) reset: u32,
            pub(super) input: [u32; 2],
            /// The corners the inputs and the output are read and written
            /// from, the reserved one among them.
            pub(super) bases: [[u32; 2]; 6],
            pub(super) heap: (usize, u32),
        }

        #[derive(Clone, Debug, Default)]
        pub(super) struct Said {
            pub(super) created: u32,
            pub(super) destroyed: u32,
            /// Output size, preset and flags of each `xessD3D12Init`.
            pub(super) inits: Vec<([u32; 2], i32, u32)>,
            pub(super) scales: Vec<[f32; 2]>,
            pub(super) multipliers: Vec<f32>,
            pub(super) executed: Vec<Executed>,
            /// The thread of each call, in their order.
            pub(super) threads: Vec<ThreadId>,
        }

        pub(super) struct Script {
            said: Mutex<Said>,
            /// What the calls answer.
            pub(super) create: AtomicI32,
            pub(super) init: AtomicI32,
            pub(super) scale: AtomicI32,
            pub(super) execute: AtomicI32,
            /// The sizes a preset takes at an output size; None: the call fails.
            ranges: fn([u32; 2], i32) -> Option<Range>,
        }

        impl Script {
            pub(super) fn new(ranges: fn([u32; 2], i32) -> Option<Range>) -> Script {
                Script {
                    said: Mutex::default(),
                    create: AtomicI32::new(0),
                    init: AtomicI32::new(0),
                    scale: AtomicI32::new(0),
                    execute: AtomicI32::new(0),
                    ranges,
                }
            }

            /// What the library was called with so far. A copy: the worker
            /// must find the lock free at its next call.
            pub(super) fn said(&self) -> Said {
                self.said.lock().unwrap_or_else(|e| e.into_inner()).clone()
            }

            fn note(&self) -> std::sync::MutexGuard<'_, Said> {
                let mut said = self.said.lock().unwrap_or_else(|e| e.into_inner());
                said.threads.push(std::thread::current().id());
                said
            }
        }

        /// The script behind a device or a context of the made-up library.
        ///
        /// # Safety
        ///
        /// `at` is a [`Script`] the test keeps past every call.
        unsafe fn script<'a>(at: *mut c_void) -> &'a Script {
            // SAFETY: the caller's.
            unsafe { &*at.cast::<Script>() }
        }

        /// XeSS 1.3's factors, each preset taking any size from a third of
        /// the output to all of it.
        pub(super) fn wide(output: [u32; 2], quality: i32) -> Option<Range> {
            let factor = match quality {
                100 => 3.0,
                101 => 2.3,
                102 => 2.0,
                103 => 1.7,
                104 => 1.5,
                105 => 1.3,
                106 => 1.0,
                _ => return None,
            };
            let side = |output: u32, factor: f64| (f64::from(output) / factor).ceil() as u32;
            Some(Range { optimal: output.map(|o| side(o, factor)), min: output.map(|o| side(o, 3.0)), max: output })
        }

        /// The same factors, each preset taking its optimal size alone.
        pub(super) fn narrow(output: [u32; 2], quality: i32) -> Option<Range> {
            wide(output, quality).map(|r| Range { min: r.optimal, max: r.optimal, ..r })
        }

        /// A library that names no size for any preset.
        pub(super) fn none(_: [u32; 2], _: i32) -> Option<Range> {
            None
        }

        unsafe extern "C" fn get_version(version: *mut Version) -> i32 {
            // SAFETY: the caller's struct.
            unsafe { version.write(Version { major: 2, minor: 0, patch: 2, reserved: 0 }) };
            0
        }

        unsafe extern "C" fn create(device: *mut c_void, context: *mut Handle) -> i32 {
            // SAFETY: the test's script as the device; the caller's out pointer.
            let script = unsafe { script(device) };
            let mut said = script.note();
            let code = script.create.load(Relaxed);
            if code >= 0 {
                said.created += 1;
                // SAFETY: as above.
                unsafe { context.write(device) };
            }
            code
        }

        unsafe extern "C" fn init(context: Handle, params: *const InitParams) -> i32 {
            // SAFETY: the script as the context; the caller's parameters.
            let (script, params) = unsafe { (script(context), params.read()) };
            script.note().inits.push(([params.output.x, params.output.y], params.quality, params.flags));
            script.init.load(Relaxed)
        }

        unsafe extern "C" fn execute(context: Handle, list: *mut c_void, params: *const ExecuteParams) -> i32 {
            // SAFETY: the script as the context; the caller's parameters.
            let (script, p) = unsafe { (script(context), params.read()) };
            let bases = [p.color_base, p.velocity_base, p.depth_base, p.mask_base, p.reserved0, p.output_base];
            script.note().executed.push(Executed {
                list: list as usize,
                color: p.color as usize,
                velocity: p.velocity as usize,
                depth: p.depth as usize,
                exposure: p.exposure as usize,
                mask: p.mask as usize,
                output: p.output as usize,
                jitter: p.jitter,
                exposure_scale: p.exposure_scale,
                reset: p.reset_history,
                input: [p.input_width, p.input_height],
                bases: bases.map(|base| [base.x, base.y]),
                heap: (p.descriptor_heap as usize, p.descriptor_heap_offset),
            });
            script.execute.load(Relaxed)
        }

        unsafe extern "C" fn optimal(
            context: Handle,
            output: *const Size2,
            quality: i32,
            optimal: *mut Size2,
            min: *mut Size2,
            max: *mut Size2,
        ) -> i32 {
            // SAFETY: the script as the context; the caller's structs.
            let (script, output) = unsafe { (script(context), output.read()) };
            let _said = script.note();
            let Some(range) = (script.ranges)([output.x, output.y], quality) else { return -4 };
            // SAFETY: the caller's out pointers.
            unsafe {
                optimal.write(Size2::of(range.optimal));
                min.write(Size2::of(range.min));
                max.write(Size2::of(range.max));
            }
            0
        }

        unsafe extern "C" fn set_velocity_scale(context: Handle, x: f32, y: f32) -> i32 {
            // SAFETY: the script as the context.
            let script = unsafe { script(context) };
            script.note().scales.push([x, y]);
            script.scale.load(Relaxed)
        }

        unsafe extern "C" fn set_exposure_multiplier(context: Handle, scale: f32) -> i32 {
            // SAFETY: the script as the context.
            unsafe { script(context) }.note().multipliers.push(scale);
            0
        }

        unsafe extern "C" fn destroy(context: Handle) -> i32 {
            // SAFETY: the script as the context.
            unsafe { script(context) }.note().destroyed += 1;
            0
        }

        pub(super) static API: Api = Api {
            get_version,
            create,
            init,
            execute,
            optimal,
            set_velocity_scale,
            set_exposure_multiplier,
            destroy,
        };
    }

    const OUTPUT_SIZE: [u32; 2] = [2560, 1440];

    fn want(render: [u32; 2], flags: u32) -> Want {
        Want { output: OUTPUT_SIZE, render, flags }
    }

    fn device(script: &fake::Script) -> usize {
        std::ptr::from_ref(script) as usize
    }

    /// The presets a library of `ranges` offers at the test's output size.
    fn offered(ranges: fn([u32; 2], i32) -> Option<Range>) -> Vec<(i32, Range)> {
        QUALITIES.into_iter().filter_map(|q| Some((q, ranges(OUTPUT_SIZE, q)?))).collect()
    }

    #[test]
    fn the_flags_follow_the_titles_context() {
        assert_eq!(init_flags(FFX_HDR | FFX_AUTO_EXPOSURE, true, false), ENABLE_AUTOEXPOSURE);
        assert_eq!(init_flags(FFX_HDR, true, false), EXPOSURE_SCALE_TEXTURE);
        // No exposure texture and no automatic exposure asked: by value.
        assert_eq!(init_flags(FFX_HDR, false, false), 0);
        // An LDR context gets neither, whatever the title has.
        assert_eq!(init_flags(0, true, false), LDR_INPUT_COLOR);
        assert_eq!(init_flags(FFX_AUTO_EXPOSURE, true, false), LDR_INPUT_COLOR);
        assert_eq!(init_flags(FFX_HDR | FFX_DEPTH_INVERTED, false, false), INVERTED_DEPTH);
        assert_eq!(init_flags(FFX_HDR | FFX_DISPLAY_RESOLUTION_MV, false, false), HIGH_RES_MV);
        assert_eq!(init_flags(FFX_HDR | FFX_MV_JITTERED, false, false), JITTERED_MV);
        assert_eq!(init_flags(FFX_HDR, false, true), RESPONSIVE_PIXEL_MASK);
        assert_eq!(
            init_flags(FFX_HDR | FFX_AUTO_EXPOSURE | FFX_DEPTH_INVERTED | FFX_MV_JITTERED, true, true),
            ENABLE_AUTOEXPOSURE | INVERTED_DEPTH | JITTERED_MV | RESPONSIVE_PIXEL_MASK
        );
        // The numbers of `xess_init_flags_t`.
        assert_eq!(
            [HIGH_RES_MV, INVERTED_DEPTH, EXPOSURE_SCALE_TEXTURE, RESPONSIVE_PIXEL_MASK, LDR_INPUT_COLOR, JITTERED_MV, ENABLE_AUTOEXPOSURE],
            [1, 2, 4, 8, 64, 128, 256]
        );
    }

    #[test]
    fn projection_jitter_keeps_the_sign_and_stays_within_half_a_pixel() {
        assert_eq!(projection_jitter([-0.25, 0.375]), ([-0.25, 0.375], false));
        assert_eq!(projection_jitter([0.5, -0.5]), ([0.5, -0.5], false));
        assert_eq!(projection_jitter([-0.75, 1.0]), ([-0.5, 0.5], true));
        assert_eq!(projection_jitter([f32::NAN, f32::INFINITY]), ([0.0, 0.0], true));
    }

    #[test]
    fn every_hdr_exposure_mode_accounts_for_pre_exposure() {
        assert_eq!(exposure_multiplier(EXPOSURE_SCALE_TEXTURE, 0.5), 2.0);
        assert_eq!(exposure_multiplier(0, 4.0), 0.25);
        assert_eq!(exposure_multiplier(ENABLE_AUTOEXPOSURE, 0.5), 2.0);
        assert_eq!(exposure_multiplier(LDR_INPUT_COLOR, 0.5), 1.0);
        // The title's unset pre-exposure is sanitized to 1 before this.
        assert_eq!(exposure_multiplier(0, ffx::sanitize_pre_exposure(0.0).0), 1.0);
    }

    #[test]
    fn each_mode_of_the_settings_lands_on_the_preset_nearest_its_size() {
        let modes: [(f64, i32); 6] = [
            (1.0, NATIVE_AA),
            (f64::from(0.77f32), ULTRA_QUALITY_PLUS),
            (f64::from(2.0f32 / 3.0), ULTRA_QUALITY),
            (f64::from(0.58f32), QUALITY),
            (0.5, BALANCED),
            (f64::from(1.0f32 / 3.0), ULTRA_PERFORMANCE),
        ];
        for output in [[1920u32, 1080], [2560, 1440], [3440, 1440], [3840, 2160]] {
            let offered: Vec<_> = QUALITIES.into_iter().filter_map(|q| Some((q, fake::wide(output, q)?))).collect();
            assert_eq!(offered.len(), QUALITIES.len());
            for (scale, preset) in modes {
                let (w, h) = larp_core::upscale::xess_render_size(output[0] as i32, output[1] as i32, scale);
                let picked = pick_quality(&offered, [w as u32, h as u32]).expect("a preset");
                assert_eq!(picked.0, preset, "{output:?} at {scale}: {w}x{h} got {}", quality_name(picked.0));
            }
        }
        // The size every other upscaler gets at Ultra Performance of a
        // 2560-pixel output is under what any preset takes; XeSS's is not.
        let offered = offered(fake::wide);
        assert_eq!(pick_quality(&offered, [848, 480]), None);
        assert_eq!(pick_quality(&offered, [864, 480]).map(|p| p.0), Some(ULTRA_PERFORMANCE));
    }

    #[test]
    fn a_size_no_preset_holds_is_refused() {
        let offered = offered(fake::narrow);
        // Balanced's own size is held by it alone.
        assert_eq!(pick_quality(&offered, [1280, 720]).map(|p| p.0), Some(BALANCED));
        assert_eq!(pick_quality(&offered, [1488, 832]), None);
        assert_eq!(pick_quality(&[], [1280, 720]), None);
        // Of two equally near, the first asked for: the smaller factor.
        let range = |optimal| Range { optimal, min: [1, 1], max: OUTPUT_SIZE };
        let two = [(ULTRA_QUALITY, range([1300, 700])), (QUALITY, range([1260, 740]))];
        assert_eq!(pick_quality(&two, [1280, 720]).map(|p| p.0), Some(ULTRA_QUALITY));
        // A range the library gave out of order is not offered at all.
        assert!(range([1280, 720]).sound(OUTPUT_SIZE));
        assert!(!Range { optimal: [1280, 720], min: [1300, 720], max: OUTPUT_SIZE }.sound(OUTPUT_SIZE));
        assert!(!Range { optimal: [1280, 720], min: [0, 0], max: OUTPUT_SIZE }.sound(OUTPUT_SIZE));
        assert!(!Range { optimal: [1280, 720], min: [1, 1], max: [2561, 1440] }.sound(OUTPUT_SIZE));
    }

    #[test]
    fn the_library_major_is_that_of_xess_sr_in_the_sdk() {
        let version = |major, minor, patch| Version { major, minor, patch, reserved: 0 };
        let mut shipped = Version::default();
        // SAFETY: the fake writes one Version into our live out parameter.
        assert_eq!(unsafe { (fake::API.get_version)(&mut shipped) }, 0);
        assert_eq!(shipped, version(2, 0, 2));
        for known in [shipped, version(2, 0, 0), version(2, 1, 1)] {
            assert_eq!(version_usable(known), Ok(()), "{known:?}");
        }
        for other in [version(0, 9, 0), version(1, 3, 0), version(3, 0, 2), version(4, 0, 0), version(u16::MAX, 0, 0)] {
            let why = version_usable(other).expect_err("another library major");
            assert!(why.contains(&format!("reports XeSS-SR {}", version_text(other))) && why.contains("XeSS-SR 2.x"), "{why}");
        }
    }

    #[test]
    fn a_library_without_one_of_the_exports_is_not_used() {
        let all = |_: &CStr| Some(fake::API.destroy as usize);
        // SAFETY: never called through: the addresses are only compared.
        let api = unsafe { Api::resolve(all) }.expect("every export there");
        assert_eq!(api.execute as usize, fake::API.destroy as usize);
        for missing in EXPORTS {
            // SAFETY: as above.
            let api = unsafe { Api::resolve(|name| (name != missing).then_some(fake::API.destroy as usize)) };
            let why = api.err().expect("an export missing");
            assert_eq!(why, format!("libxess.dll has no {}", missing.to_string_lossy()));
        }
        assert_eq!(EXPORTS.len(), 8);
    }

    #[test]
    fn missing_library_advice_distinguishes_a_folder_override() {
        let packaged = missing_library(false);
        assert!(packaged.contains("bin/xess/libxess.dll") && packaged.contains("Unzip"), "{packaged}");
        let custom = missing_library(true);
        assert!(custom.contains("LARP_XESS_PATH") && !custom.contains("incomplete"), "{custom}");
    }

    #[test]
    fn the_library_is_looked_for_in_the_named_folder_else_beside_the_executable() {
        let exe = std::path::Path::new(r"D:\Games\Larp\bin");
        assert_eq!(library_path_in(None, Some(exe)), Ok(r"D:\Games\Larp\bin\xess\libxess.dll".to_owned()));
        assert_eq!(library_path_in(Some(r"E:\sdk\xess\"), Some(exe)), Ok(r"E:\sdk\xess\libxess.dll".to_owned()));
        assert_eq!(library_path_in(Some("E:/sdk/xess"), None), Ok(r"E:/sdk/xess\libxess.dll".to_owned()));
        assert!(library_path_in(None, None).is_err());
    }

    #[test]
    fn a_skipped_dispatch_ends_its_card_zone() {
        for ready in [false, true] {
            let mut marks = Vec::new();
            let mut recorded = false;
            in_dispatch_zone(
                |name| marks.push(name),
                || {
                    if !ready {
                        return;
                    }
                    recorded = true;
                },
            );
            assert_eq!(recorded, ready);
            assert_eq!(marks, ["layer: upscaler (XeSS)", crate::cardzones::AFTER_UPSCALER]);
        }
    }

    #[test]
    fn the_list_keeps_the_inputs_and_output_and_restores_them_after_sharpening_or_failure() {
        use crate::barriers::{LAYOUT_GENERIC_READ, LAYOUT_RENDER_TARGET, LAYOUT_UNORDERED_ACCESS};
        use crate::resource::copyback_tests::{host_texture, title_texture_hosted_by};

        for (result, success) in [(Some(0), true), (Some(2), true), (Some(-6), false), (None, false)] {
            let (list, log) = crate::host::pix_test_support::mock_host_list();
            let copies: [_; RESOURCE_COUNT] = std::array::from_fn(|_| host_texture());
            let titles = copies.each_ref().map(|copy| title_texture_hosted_by(copy.clone()));
            let mut read = titles.each_ref().map(|t| -> This { t.as_raw().cast_const().cast() });
            read[TRANSPARENCY] = std::ptr::null();
            read[REACTIVE] = read[DEPTH];
            let mut stated = [ffx::STATE_COMPUTE_READ; RESOURCE_COUNT];
            stated[DEPTH] = 1 << 8; // Render target, named twice.
            stated[REACTIVE] = stated[DEPTH];
            let placed = [Placed::No; RESOURCE_COUNT];
            let held = Held::of(&read, &stated);
            let moves = crate::fsr::moves(&read, &stated, &placed, |r| held.get(r).is_some());
            held.move_there(&list, &moves);
            let given = held.given(&list, &read, &placed);
            assert_eq!(given[REACTIVE].unwrap().as_raw(), copies[DEPTH].texture.as_raw());
            assert!(given[TRANSPARENCY].is_none());
            assert_eq!(list.own_layout_of(&copies[DEPTH], 0), Some(LAYOUT_GENERIC_READ));
            assert_eq!(list.own_layout_of(&copies[OUTPUT], 0), Some(LAYOUT_UNORDERED_ACCESS));
            let mut sharpened = None;
            finish_output(result, &list, &held, &moves, |sharpen| {
                assert_eq!(list.own_layout_of(&copies[OUTPUT], 0), Some(LAYOUT_UNORDERED_ACCESS));
                sharpened = Some(sharpen);
            });
            assert_eq!(sharpened, Some(success), "a refusal or error needs plain enlargement");
            assert_eq!(list.own_layout_of(&copies[OUTPUT], 0), Some(LAYOUT_GENERIC_READ));
            assert_eq!(list.own_layout_of(&copies[DEPTH], 0), Some(LAYOUT_RENDER_TARGET));
            assert_eq!(log.texture_syncs.lock().unwrap().len(), 4, "each moved once each way");
            drop(held);
            // Keep the title objects alive so no retirement queue can hold a copy for the list.
            for i in [COLOR, DEPTH, MOTION_VECTORS, EXPOSURE, OUTPUT] {
                assert!(Arc::strong_count(&copies[i]) > 2, "list must hold slot {i}");
            }
            assert_eq!(Arc::strong_count(&copies[TRANSPARENCY]), 2, "unused mask");
            list.release_collecting(&mut Default::default());
            for copy in &copies {
                assert_eq!(Arc::strong_count(copy), 2, "only the fixture and title remain");
            }
            log.assert_no_failures();
        }
    }

    #[test]
    fn xess_reads_only_what_it_has_an_input_for() {
        let title = |i: usize| (0x1000 * (i + 1)) as This;
        let all: [This; RESOURCE_COUNT] = std::array::from_fn(title);
        let null: This = std::ptr::null();
        let named = |flags, masks, usable: &dyn Fn(This) -> bool| inputs_named(&all, flags, masks, usable);
        // HDR without automatic exposure: the exposure texture, and the
        // reactive mask before the transparency one.
        let got = named(FFX_HDR, true, &|_| true);
        assert_eq!(got, [all[0], all[1], all[2], all[3], all[4], null, all[6]]);
        // Automatic exposure, or LDR: no exposure texture.
        assert_eq!(named(FFX_HDR | FFX_AUTO_EXPOSURE, true, &|_| true)[EXPOSURE], null);
        assert_eq!(named(0, true, &|_| true)[EXPOSURE], null);
        // A reactive mask XeSS cannot read: the transparency one.
        let got = named(FFX_HDR, true, &|r| r != all[REACTIVE]);
        assert_eq!((got[REACTIVE], got[TRANSPARENCY]), (null, all[TRANSPARENCY]));
        // Neither usable, or masks switched off: none, and nothing else changes.
        for got in [named(FFX_HDR, true, &|_| false), named(FFX_HDR, false, &|_| true)] {
            assert_eq!(got, [all[0], all[1], all[2], all[3], null, null, all[6]]);
        }
        // A mask that is the output is not read.
        let mut same = all;
        same[REACTIVE] = same[OUTPUT];
        let got = inputs_named(&same, FFX_HDR, true, |_| true);
        assert_eq!((got[REACTIVE], got[TRANSPARENCY]), (null, same[TRANSPARENCY]));
    }

    #[test]
    fn a_matching_size_and_format_do_not_make_a_readable_picture() {
        let good = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 1280,
            Height: 720,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R16_FLOAT,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let output = D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, ..good };
        assert!(writable_picture(&output, [1280, 720]));
        assert!(writable_picture(&output, [960, 540]));
        assert!(!writable_picture(&output, [1281, 720]));
        assert!(!writable_picture(&output, [1280, 721]));
        assert!(!writable_picture(&output, [0, 720]));
        assert!(!writable_picture(&good, [1280, 720]));
        let exposure = D3D12_RESOURCE_DESC { Width: 1, Height: 1, ..good };
        assert!(exposure_usable(&exposure));
        assert!(!exposure_usable(&D3D12_RESOURCE_DESC { Width: 2, ..exposure }));
        assert!(!exposure_usable(&D3D12_RESOURCE_DESC { Height: 2, ..exposure }));
        assert!(!exposure_usable(&D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE, ..exposure }));
        let fits = |d: &D3D12_RESOURCE_DESC| readable_picture(d, [1280, 720]);
        assert!(fits(&good));
        assert!(!fits(&D3D12_RESOURCE_DESC { DepthOrArraySize: 2, ..good }));
        assert!(!fits(&D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE, ..good }));
        let mut msaa = good;
        msaa.SampleDesc.Count = 4;
        assert!(!fits(&msaa));
        assert!(!readable_picture(&good, [1281, 720]));
        assert!(!readable_picture(&good, [1280, 0]));
    }

    #[test]
    fn a_mask_has_one_channel() {
        for format in [DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R16_FLOAT, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R8_TYPELESS] {
            assert!(mask_format(format), "{format:?}");
        }
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8_UINT, DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_UNKNOWN,
        };
        for format in [DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R8_UINT, DXGI_FORMAT_UNKNOWN] {
            assert!(!mask_format(format), "{format:?}");
        }
    }

    #[test]
    fn a_call_on_the_worker_borrows_from_its_caller_and_a_panic_stays_there() {
        let mut seen = Vec::new();
        let thread = on_worker(|| {
            seen.push(1);
            std::thread::current().id()
        });
        let thread = thread.expect("the worker");
        assert_ne!(thread, std::thread::current().id());
        assert_eq!(seen, [1]);
        // The same thread every time.
        assert_eq!(on_worker(|| std::thread::current().id()), Some(thread));
        assert_eq!(on_worker(|| -> u32 { panic!("made up for the test") }), None);
        assert_eq!(on_worker(|| 7), Some(7), "the worker serves the call after a panic");
        // A call from the worker itself runs in place.
        assert_eq!(on_worker(|| on_worker(|| std::thread::current().id())), Some(Some(thread)));
    }

    #[test]
    fn a_removed_device_is_not_given_to_xess_even_with_a_cached_context() {
        let script = fake::Script::new(fake::wide);
        let ctx = Context::new();
        let ask = |flags| find_or_make(&ctx, &fake::API, device(&script), &want([1280, 720], flags));
        assert!(ask(0).is_ok_and(|made| made.is_some()));
        crate::fsrfg::REMOVED_FOR_TEST.set(true);
        let cached = ask(0);
        let changed = ask(INVERTED_DEPTH);
        crate::fsrfg::REMOVED_FOR_TEST.set(false);
        assert!(cached.is_ok_and(|made| made.is_none()));
        assert!(changed.is_ok_and(|made| made.is_none()));
        assert_eq!(script.said().created, 1);
        assert!(ask(0).is_ok_and(|made| made.is_some()));
    }

    #[test]
    fn a_context_is_made_for_the_preset_of_the_render_size_on_the_worker_alone() {
        let script = fake::Script::new(fake::wide);
        let flags = INVERTED_DEPTH | ENABLE_AUTOEXPOSURE;
        let runtime = make(&fake::API, device(&script), want([1280, 720], flags)).ok().expect("a context");
        let said = script.said();
        assert_eq!(said.inits, [(OUTPUT_SIZE, BALANCED, flags)]);
        assert_eq!((said.created, said.destroyed), (1, 0));
        // The making, a question for each preset and the initialisation,
        // all on one thread that is not the caller's.
        assert_eq!(said.threads.len(), 1 + QUALITIES.len() + 1);
        let worker = said.threads[0];
        assert!(said.threads.iter().all(|&t| t == worker));
        assert_ne!(worker, std::thread::current().id());
        assert_eq!(Some(runtime.range), fake::wide(OUTPUT_SIZE, BALANCED));
        assert_eq!((runtime.output, runtime.flags), (OUTPUT_SIZE, flags));
        drop(runtime);
        let said = script.said();
        assert_eq!(said.destroyed, 1);
        assert_eq!(said.threads.last(), Some(&worker), "destroyed on the worker too");
    }

    fn frame(reset: bool, vectors_scale: [f32; 2]) -> Frame {
        Frame {
            color: 0x10 as *mut c_void,
            velocity: 0x20 as *mut c_void,
            depth: 0x30 as *mut c_void,
            exposure: 0x40 as *mut c_void,
            mask: 0x50 as *mut c_void,
            output: 0x60 as *mut c_void,
            render: [1488, 832],
            jitter: [0.25, -0.375],
            vectors_scale,
            multiplier: 2.0,
            reset,
        }
    }

    #[test]
    fn a_dispatch_gives_the_library_the_titles_frame_and_the_list_keeps_the_context() {
        let script = fake::Script::new(fake::wide);
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let flags = init_flags(FFX_HDR | FFX_DEPTH_INVERTED, true, true);
        let runtime = Arc::new(make(&fake::API, device(&script), want([1488, 832], flags)).ok().expect("a context"));
        assert_eq!(execute(&runtime, &list, &frame(true, [-1488.0, 832.0])), 0);
        assert_eq!(execute(&runtime, &list, &frame(false, [-1488.0, 832.0])), 0);
        assert_eq!(execute(&runtime, &list, &frame(false, [-1472.0, 832.0])), 0);
        let said = script.said();
        // The scale and the multiplier once, and again only when changed.
        assert_eq!(said.scales, [[-1488.0, 832.0], [-1472.0, 832.0]]);
        assert_eq!(said.multipliers, [2.0]);
        assert_eq!(
            said.executed[0],
            fake::Executed {
                list: list.list.as_raw() as usize,
                color: 0x10,
                velocity: 0x20,
                depth: 0x30,
                exposure: 0x40,
                mask: 0x50,
                output: 0x60,
                jitter: [0.25, -0.375],
                exposure_scale: 1.0,
                reset: 1,
                input: [1488, 832],
                bases: [[0; 2]; 6],
                heap: (0, 0),
            }
        );
        assert_eq!(said.executed.iter().map(|e| e.reset).collect::<Vec<_>>(), [1, 0, 0]);
        let worker = said.threads[0];
        assert!(said.threads.iter().all(|&t| t == worker) && worker != std::thread::current().id());
        // The title destroys its context: the lists that named the XeSS
        // context keep it until they are done.
        let weak = Arc::downgrade(&runtime);
        drop(runtime);
        assert_eq!((weak.strong_count(), script.said().destroyed), (3, 0), "a share for each dispatch on the list");
        drop(list);
        assert_eq!((weak.strong_count(), script.said().destroyed), (0, 1));
    }

    #[test]
    fn a_context_without_a_mask_or_an_exposure_texture_is_given_neither() {
        let script = fake::Script::new(fake::wide);
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let runtime = Arc::new(make(&fake::API, device(&script), want([1488, 832], LDR_INPUT_COLOR)).ok().expect("a context"));
        assert_eq!(execute(&runtime, &list, &frame(false, [1.0, 1.0])), 0);
        let given = script.said().executed[0];
        assert_eq!((given.exposure, given.mask), (0, 0));
        // The rest as it was given.
        assert_eq!((given.color, given.velocity, given.depth, given.output), (0x10, 0x20, 0x30, 0x60));
    }

    #[test]
    fn a_failed_call_gives_its_result_and_a_refused_scale_is_told_again() {
        let script = fake::Script::new(fake::wide);
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let runtime = Arc::new(make(&fake::API, device(&script), want([1488, 832], 0)).ok().expect("a context"));
        script.scale.store(-4, Relaxed);
        assert_eq!(execute(&runtime, &list, &frame(false, [2.0, 2.0])), -4);
        assert!(script.said().executed.is_empty(), "executed with a scale the library refused");
        script.scale.store(0, Relaxed);
        script.execute.store(-6, Relaxed);
        assert_eq!(execute(&runtime, &list, &frame(false, [2.0, 2.0])), -6);
        let said = script.said();
        assert_eq!(said.scales, [[2.0, 2.0], [2.0, 2.0]]);
        assert_eq!(said.executed.len(), 1);
        // A warning is a call done.
        script.execute.store(2, Relaxed);
        assert_eq!(execute(&runtime, &list, &frame(false, [2.0, 2.0])), 2);
    }

    #[test]
    fn a_size_the_context_takes_keeps_it_and_another_output_or_size_makes_a_new_one() {
        let script = fake::Script::new(fake::wide);
        let ctx = Context::new();
        let made = |w: &Want| find_or_make(&ctx, &fake::API, device(&script), w).ok().flatten().expect("a context");
        let first = made(&want([1280, 720], 0));
        // Any size of the range, as a dynamic size is.
        assert!(Arc::ptr_eq(&first, &made(&want([1200, 672], 0))));
        assert!(Arc::ptr_eq(&first, &made(&want([2560, 1440], 0))));
        assert_eq!(script.said().created, 1);
        // Another output: a new context; the old one goes with its last share.
        let second = made(&Want { output: [3840, 2160], render: [1920, 1088], flags: 0 });
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(script.said().inits.last(), Some(&([3840, 2160], BALANCED, 0)));
        assert_eq!(script.said().destroyed, 0, "the caller's share is a list's: not destroyed under it");
        drop(first);
        assert_eq!((script.said().created, script.said().destroyed), (2, 1));
        // Other flags: a new context.
        let third = made(&Want { output: [3840, 2160], render: [1920, 1088], flags: INVERTED_DEPTH });
        assert!(!Arc::ptr_eq(&second, &third));
        drop((second, third, ctx));
        assert_eq!((script.said().created, script.said().destroyed), (3, 3));

        // Fixed sizes only. A gap between presets must never reach Init.
        let script = fake::Script::new(fake::narrow);
        let ctx = Context::new();
        let ask = |render| find_or_make(&ctx, &fake::API, device(&script), &want(render, 0));
        let balanced = ask([1280, 720]).unwrap().unwrap();
        for _ in 0..2 {
            assert_eq!(ask([1488, 832]).err().expect("outside all ranges").code, -4);
        }
        assert_eq!((script.said().created, script.said().destroyed), (2, 1));
        assert_eq!(script.said().inits, [(OUTPUT_SIZE, BALANCED, 0)]);
        let native = ask(OUTPUT_SIZE).unwrap().unwrap();
        assert!(!Arc::ptr_eq(&balanced, &native));
        assert_eq!(script.said().inits.last(), Some(&(OUTPUT_SIZE, NATIVE_AA, 0)));
    }

    #[test]
    fn a_new_context_starts_its_history_anew_whatever_the_title_asks() {
        let script = fake::Script::new(fake::wide);
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let ctx = Context::new();
        let made = |w: &Want| find_or_make(&ctx, &fake::API, device(&script), w).ok().flatten().expect("a context");
        let unasked = || frame(false, [1.0, 1.0]);
        let first = made(&want([1280, 720], 0));
        assert!(first.starts());
        assert_eq!(execute(&first, &list, &unasked()), 0);
        assert!(!first.starts());
        assert_eq!(execute(&first, &list, &unasked()), 0);
        // Other flags in the middle of the title's context: an XeSS context that has seen nothing.
        let flagged = made(&want([1280, 720], INVERTED_DEPTH));
        assert!(!Arc::ptr_eq(&first, &flagged) && flagged.starts());
        assert_eq!(execute(&flagged, &list, &unasked()), 0);
        assert_eq!(execute(&flagged, &list, &unasked()), 0);
        // Another output size, likewise.
        let larger = made(&Want { output: [3840, 2160], render: [1920, 1088], flags: INVERTED_DEPTH });
        assert!(!Arc::ptr_eq(&flagged, &larger) && larger.starts());
        assert_eq!(execute(&larger, &list, &unasked()), 0);
        assert_eq!(execute(&larger, &list, &unasked()), 0);
        assert_eq!(script.said().executed.iter().map(|e| e.reset).collect::<Vec<_>>(), [1, 0, 1, 0, 1, 0]);
        // A first dispatch the library fails leaves the start to the next one.
        let again = made(&want([1280, 720], LDR_INPUT_COLOR));
        script.execute.store(-6, Relaxed);
        assert_eq!(execute(&again, &list, &unasked()), -6);
        assert!(again.starts());
        script.execute.store(0, Relaxed);
        assert_eq!(execute(&again, &list, &unasked()), 0);
        assert_eq!(execute(&again, &list, &unasked()), 0);
        assert_eq!(script.said().executed.iter().skip(6).map(|e| e.reset).collect::<Vec<_>>(), [1, 1, 0]);
    }

    #[test]
    fn a_mask_named_again_is_left_out_by_a_context_made_without_one() {
        // The context has the mask's flag: the mask is given.
        assert!(!mask_left_out(RESPONSIVE_PIXEL_MASK | INVERTED_DEPTH, true));
        // No mask at hand: none to leave out.
        assert!(!mask_left_out(RESPONSIVE_PIXEL_MASK, false));
        assert!(!mask_left_out(INVERTED_DEPTH, false));
        // Made without, and the title names one again.
        assert!(mask_left_out(INVERTED_DEPTH, true));
        assert!(mask_left_out(0, true));
    }

    #[test]
    fn a_mask_that_comes_and_goes_makes_one_more_context_not_one_each_time() {
        let script = fake::Script::new(fake::wide);
        let ctx = Context::new();
        let made = |flags| find_or_make(&ctx, &fake::API, device(&script), &want([1280, 720], flags)).ok().flatten().expect("a context");
        let with = made(RESPONSIVE_PIXEL_MASK);
        assert_eq!(with.flags, RESPONSIVE_PIXEL_MASK);
        // A frame without the mask: a context that needs none.
        let without = made(0);
        assert_eq!(without.flags, 0);
        // The mask is back: the context there is serves, without it.
        for flags in [RESPONSIVE_PIXEL_MASK, 0, RESPONSIVE_PIXEL_MASK] {
            assert!(Arc::ptr_eq(&without, &made(flags)));
        }
        assert_eq!(script.said().created, 2);
        // Any other flag that differs is another context.
        assert!(!with.serves(&want([1280, 720], RESPONSIVE_PIXEL_MASK | INVERTED_DEPTH)));
        assert!(!without.serves(&want([1280, 720], EXPOSURE_SCALE_TEXTURE)));
    }

    #[test]
    fn a_refused_context_is_remembered_and_not_asked_for_again() {
        let script = fake::Script::new(fake::wide);
        script.create.store(UNSUPPORTED_DEVICE, Relaxed);
        let ctx = Context::new();
        let ask = |w: &Want| find_or_make(&ctx, &fake::API, device(&script), w);
        let refusal = Refusal { what: "xessD3D12CreateContext", code: UNSUPPORTED_DEVICE };
        assert_eq!(ask(&want([1280, 720], 0)).err(), Some(refusal));
        let calls = script.said().threads.len();
        assert_eq!(calls, 1);
        assert_eq!(ask(&want([1280, 720], 0)).err(), Some(refusal));
        assert_eq!(script.said().threads.len(), calls, "the library was asked for the same again");
        // Another size is asked for, and made once the library takes it.
        script.create.store(0, Relaxed);
        assert!(ask(&want([1712, 960], 0)).is_ok_and(|made| made.is_some()));
        assert_eq!(script.said().created, 1);
    }

    #[test]
    fn a_context_the_library_will_not_initialise_is_destroyed_again() {
        let script = fake::Script::new(fake::wide);
        script.init.store(-4, Relaxed);
        let refused = make(&fake::API, device(&script), want([1280, 720], 0)).err();
        assert_eq!(refused, Some(Refusal { what: "xessD3D12Init", code: -4 }));
        assert_eq!((script.said().created, script.said().destroyed), (1, 1));
        // A library that names no size for any preset.
        let script = fake::Script::new(fake::none);
        let refused = make(&fake::API, device(&script), want([1280, 720], 0)).err();
        assert_eq!(refused, Some(Refusal { what: "xessGetOptimalInputResolution", code: -4 }));
        assert_eq!((script.said().created, script.said().destroyed), (1, 1));
        assert!(script.said().inits.is_empty());
        // Positive control: the same request is made where both answer.
        let script = fake::Script::new(fake::wide);
        assert!(make(&fake::API, device(&script), want([1280, 720], 0)).is_ok());
    }

    #[test]
    fn creating_a_runtime_leaves_the_slot_free_and_respects_give_up_during_creation() {
        let script = fake::Script::new(fake::wide);
        let ctx = Context::new();
        let request = want([1280, 720], 0);
        let answer = install(&ctx, &request, || {
            assert!(ctx.slot.try_lock().is_ok());
            assert_eq!(ctx.failed("execute", UNSUPPORTED_DEVICE, None, false), After::GiveUp);
            make(&fake::API, device(&script), request)
        });
        assert!(answer.is_ok_and(|made| made.is_none()));
        assert_eq!(script.said().destroyed, 1);
        assert!(find_or_make(&ctx, &fake::API, device(&script), &request).is_ok_and(|made| made.is_none()));
    }

    #[test]
    fn a_late_execution_failure_cannot_discard_the_next_context_or_undo_give_up() {
        let script = fake::Script::new(fake::wide);
        let ctx = Context::new();
        let ask = |flags| find_or_make(&ctx, &fake::API, device(&script), &want([1280, 720], flags));
        let old = ask(0).ok().flatten().expect("first context");
        // Adding a mask can reuse the first runtime. Changing depth cannot.
        let next = ask(INVERTED_DEPTH).ok().flatten().expect("replacement");
        assert!(!Arc::ptr_eq(&old, &next));
        assert_eq!(ctx.failed("execute", -6, Some(&old), false), After::Again);
        let kept = ask(INVERTED_DEPTH).ok().flatten().expect("kept");
        assert!(Arc::ptr_eq(&next, &kept));
        ctx.succeeded();
        assert_eq!(ctx.failed("execute", UNSUPPORTED_DEVICE, Some(&next), false), After::GiveUp);
        assert_eq!(ctx.failed("execute", -6, Some(&old), false), After::Again);
        assert!(ask(0).is_ok_and(|made| made.is_none()));
        assert_eq!(script.said().created, 2);
    }

    #[test]
    fn failures_let_the_context_go_and_end_xess_after_three_in_a_row_or_twelve() {
        assert_eq!(after_failure(-4, 1, 1, false), After::Again);
        assert_eq!(after_failure(-4, ROW_LIMIT - 1, ALL_LIMIT - 1, false), After::Again);
        assert_eq!(after_failure(-4, ROW_LIMIT, ROW_LIMIT, false), After::GiveUp);
        assert_eq!(after_failure(-4, 1, ALL_LIMIT, false), After::GiveUp);
        for code in [UNSUPPORTED_DEVICE, UNSUPPORTED_DRIVER, NOT_IMPLEMENTED, UNSUPPORTED, CANT_LOAD_LIBRARY] {
            assert_eq!(after_failure(code, 1, 1, false), After::GiveUp, "{}", result_text(code));
            assert_eq!(after_failure(code, 1, 1, true), After::DeviceLost);
        }
        assert_eq!((ROW_LIMIT, ALL_LIMIT), (3, 12));

        let script = fake::Script::new(fake::wide);
        let ctx = Context::new();
        let ask = || find_or_make(&ctx, &fake::API, device(&script), &want([1280, 720], 0));
        let first = ask().ok().flatten().expect("a context");
        assert_eq!(ctx.failed("xessD3D12Execute", -6, Some(&first), false), After::Again);
        // Let go: with the last share it is destroyed, and the next
        // dispatch makes another.
        drop(first);
        assert_eq!(script.said().destroyed, 1);
        let second = ask().ok().flatten().expect("a context made again");
        assert_eq!(script.said().created, 2);
        // A success between starts the row again.
        ctx.succeeded();
        assert_eq!(ctx.failed("xessD3D12Execute", -6, Some(&second), false), After::Again);
        drop(second);
        assert_eq!(ctx.failed("xessD3D12Execute", -6, None, false), After::Again);
        assert_eq!(ctx.failed("xessD3D12Execute", -6, None, false), After::GiveUp);
        assert!(ask().is_ok_and(|made| made.is_none()), "given up: no context is made any more");
        assert_eq!(script.said().created, 2);

        // Twelve in the life of a context, however many succeed between.
        let ctx = Context::new();
        for n in 1..ALL_LIMIT {
            ctx.succeeded();
            assert_eq!(ctx.failed("xessD3D12Execute", -6, None, false), After::Again, "failure {n}");
        }
        ctx.succeeded();
        assert_eq!(ctx.failed("xessD3D12Execute", -6, None, false), After::GiveUp);

        // With the device removed nothing counts against XeSS.
        let ctx = Context::new();
        for _ in 0..2 * ALL_LIMIT {
            assert_eq!(ctx.failed("xessD3D12Execute", -6, None, true), After::DeviceLost);
        }
        assert_eq!(ctx.failed("xessD3D12Execute", -6, None, false), After::Again);

        // A refusal to make a context stays remembered while it counts.
        let script = fake::Script::new(fake::wide);
        script.init.store(-4, Relaxed);
        let ctx = Context::new();
        let ask = || find_or_make(&ctx, &fake::API, device(&script), &want([1280, 720], 0));
        for n in 1..=ROW_LIMIT {
            let refusal = ask().err().expect("refused");
            let after = ctx.failed(refusal.what, refusal.code, None, false);
            assert_eq!(after, if n < ROW_LIMIT { After::Again } else { After::GiveUp }, "dispatch {n}");
        }
        assert_eq!(script.said().inits.len(), 1, "asked once, counted three times");
        assert!(ask().is_ok_and(|made| made.is_none()));
    }

    #[test]
    fn results_have_their_names_and_the_cards_own_end_xess_at_once() {
        assert_eq!(result_text(0), "XESS_RESULT_SUCCESS (0)");
        assert_eq!(result_text(-1), "XESS_RESULT_ERROR_UNSUPPORTED_DEVICE (-1)");
        assert_eq!(result_text(-12), "XESS_RESULT_ERROR_WRONG_CALL_ORDER (-12)");
        assert_eq!(result_text(-1000), "XESS_RESULT_ERROR_UNKNOWN (-1000)");
        assert_eq!(result_text(77), "a result this layer does not know (77)");
        // Of the request or the moment: not for the run.
        for code in [-3, -4, -5, -6, -8, -9, -12, -1000] {
            assert!(!for_the_run(code), "{}", result_text(code));
        }
        assert_eq!(
            [ULTRA_PERFORMANCE, PERFORMANCE, BALANCED, QUALITY, ULTRA_QUALITY, ULTRA_QUALITY_PLUS, NATIVE_AA],
            [100, 101, 102, 103, 104, 105, 106]
        );
    }
}
