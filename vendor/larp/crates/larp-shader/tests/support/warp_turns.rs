//! In a test program, lists for Windows' software graphics device (WARP) are handed over one at a
//! time.
//!
//! WARP compiles a shader when a list first uses it: inside `ExecuteCommandLists`, on that thread and
//! on threads of its own that it waits for. Its compiler does not bear being used by two such calls at
//! once and then crashes the process (`d3d10warp.dll` 10.0.26100.10248, access violation in
//! `PixelJitProgram::ClassifyVars`), also in a program that has nothing of ours in it. Making pipelines
//! side by side is fine, and so is running lists that were handed over.
//!
//! Tests run side by side in one process, so this holds one lock during `ExecuteCommandLists` of a
//! software device's queue, and nothing else: not while a list runs, so a test may still wait for
//! another's fence. It is there for every device a test makes, without a word in the test: the program
//! loads `d3d12.dll` late (`build.rs`), which lets [`__pfnDliNotifyHook2`] put [`create`] in the place
//! of `D3D12CreateDevice`. Even a hardware queue may share WARP's table. The first device call
//! probes WARP through the real export, before any test can get a device. Later calls only read
//! the tables. This keeps the runtime choice and any debug setup before the first device call.
//!
//! Only test programs have this module: larp-shader's (`emit/buffer_tests.rs`) and larp-gpu's.

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_void};
use std::sync::{Mutex, Once, OnceLock, PoisonError, RwLock};

use windows::Win32::Foundation::E_UNEXPECTED;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE, D3D12_COMMAND_LIST_TYPE_COMPUTE, D3D12_COMMAND_LIST_TYPE_COPY, D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_COMMAND_QUEUE_DESC, ID3D12CommandQueue, ID3D12CommandQueue_Vtbl, ID3D12Device,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIFactory4};
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// `0` leaves the software device as Windows made it, to see its fault.
pub(crate) const SWITCH: &str = "LARP_TEST_WARP_TURNS";

/// `DelayLoadInfo` of `delayimp.h`.
#[repr(C)]
pub struct Loading {
    size: u32,
    descriptor: *const c_void,
    entry: *mut *mut c_void,
    library: *const c_char,
    by_name: i32,
    name: *const c_char,
    module: *mut c_void,
    found: *mut c_void,
    error: u32,
}

/// `dliNotePreGetProcAddress`: what the hook returns, if not null, is the function.
const BEFORE_LOOKUP: u32 = 2;

type Notify = unsafe extern "system" fn(u32, *const Loading) -> *mut c_void;
type Create = unsafe extern "system" fn(*mut c_void, i32, *const GUID, *mut *mut c_void) -> HRESULT;
type Execute = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void);

unsafe extern "system" {
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn VirtualProtect(at: *mut c_void, bytes: usize, protection: u32, before: *mut u32) -> i32;
}
const PAGE_READWRITE: u32 = 4;

/// Called by the linker's delay-load helper (`delayimp.lib`), whose own is null.
#[unsafe(no_mangle)]
#[used]
#[allow(non_upper_case_globals)]
pub static __pfnDliNotifyHook2: Notify = loading;

/// Windows' `D3D12CreateDevice`.
static CREATE: OnceLock<Create> = OnceLock::new();
static PREPARE: Once = Once::new();

/// Whether the test process asked for turns at its first device call.
pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| !std::env::var(SWITCH).is_ok_and(|v| v == "0"))
}

/// Whether the first device call finished installing at least one queue entry.
pub(crate) fn prepared() -> bool {
    PREPARE.is_completed() && ORIGINAL.iter().any(|slot| slot.get().is_some())
}

/// # Safety
/// Called by delayimp with the information for this notification.
unsafe extern "system" fn loading(note: u32, info: *const Loading) -> *mut c_void {
    if note != BEFORE_LOOKUP {
        return std::ptr::null_mut();
    }
    // SAFETY: at this note the helper gives a whole `DelayLoadInfo`, its name a string where the import
    // is by name, and the loaded library.
    unsafe {
        let info = &*info;
        if info.by_name == 0 || CStr::from_ptr(info.name) != c"D3D12CreateDevice" {
            return std::ptr::null_mut();
        }
        let real = GetProcAddress(info.module, info.name);
        if real.is_null() || !enabled() {
            return real;
        }
        let _ = CREATE.get_or_init(|| std::mem::transmute::<*mut c_void, Create>(real));
        create as *mut c_void
    }
}

/// # Safety
/// The arguments and ownership of the result are those of D3D12CreateDevice.
unsafe extern "system" fn create(adapter: *mut c_void, level: i32, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    let Some(&real) = CREATE.get() else { return E_UNEXPECTED };
    // Every test device goes through this import. Concurrent first callers all
    // wait here. The probe calls the export directly so it cannot re-enter us.
    PREPARE.call_once(|| prepare(real));
    // SAFETY: the caller's arguments, and on success a live reference in
    // `out` if given. Give it back exactly once if we must refuse the device.
    unsafe {
        let result = real(adapter, level, iid, out);
        if result.is_ok()
            && !out.is_null()
            && let Some(made) = IUnknown::from_raw_borrowed(&*out)
            && let Ok(device) = made.cast::<ID3D12Device>()
            && is_software(&device)
            && !covered(&device)
        {
            // A different runtime table, or a failed probe. It is too late
            // to patch now and unsafe to let this device submit without turns.
            drop(IUnknown::from_raw(out.replace(std::ptr::null_mut())));
            return E_UNEXPECTED;
        }
        result
    }
}

static KNOWN: RwLock<Vec<((i32, u32), bool)>> = RwLock::new(Vec::new());

fn software_adapter(d: DXGI_ADAPTER_DESC1) -> bool {
    d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || (d.VendorId, d.DeviceId) == (0x1414, 0x8c)
}

/// Whether the device must take turns. Only a known hardware adapter is exempt.
pub(crate) fn is_software(device: &ID3D12Device) -> bool {
    // SAFETY: a plain question to a live device.
    let luid = unsafe { device.GetAdapterLuid() };
    let key = (luid.HighPart, luid.LowPart);
    let known = KNOWN.read().unwrap_or_else(PoisonError::into_inner).iter().find(|(k, _)| *k == key).map(|&(_, is)| is);
    known.unwrap_or_else(|| {
        // SAFETY: plain DXGI questions; everything returned is owned.
        let desc = unsafe {
            CreateDXGIFactory1::<IDXGIFactory4>()
                .and_then(|factory| factory.EnumAdapterByLuid::<IDXGIAdapter1>(luid))
                .and_then(|adapter| adapter.GetDesc1())
        };
        let Ok(desc) = desc else { return true };
        let is = software_adapter(desc);
        KNOWN.write().unwrap_or_else(PoisonError::into_inner).push((key, is));
        is
    })
}

const KINDS: [D3D12_COMMAND_LIST_TYPE; 3] = [
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE, D3D12_COMMAND_LIST_TYPE_COPY,
];

// At most one distinct table per probe queue. Each entry carries its own
// original even when a layer copies the table to a new address.
static HOOKS: [Execute; KINDS.len()] = [execute::<0>, execute::<1>, execute::<2>];
static ORIGINAL: [OnceLock<Execute>; KINDS.len()] = [const { OnceLock::new() }; KINDS.len()];

fn hooked(entry: Execute) -> bool {
    HOOKS.iter().any(|&hook| std::ptr::fn_addr_eq(entry, hook))
}

fn queue_of(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE) -> Option<ID3D12CommandQueue> {
    // SAFETY: a live device and a description valid for the call.
    unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }) }.ok()
}

fn covered(device: &ID3D12Device) -> bool {
    KINDS.into_iter().all(|kind| queue_of(device, kind).is_some_and(|q| hooked(q.vtable().ExecuteCommandLists)))
}

/// The only writer, inside [`PREPARE`], before any test can submit.
fn prepare(real: Create) {
    // SAFETY: the delay hook supplied the D3D12CreateDevice export. Request
    // the base device interface and own the one reference it returns.
    let device = unsafe {
        let Ok(warp) = CreateDXGIFactory1::<IDXGIFactory4>().and_then(|f| f.EnumWarpAdapter::<IDXGIAdapter1>()) else {
            return;
        };
        // Wine can return a card here. For WARP remember the adapter we
        // actually got, without depending on a second enumeration by LUID.
        let Ok(desc) = warp.GetDesc1() else { return };
        if !software_adapter(desc) {
            return;
        }
        let luid = desc.AdapterLuid;
        KNOWN.write().unwrap_or_else(PoisonError::into_inner).push(((luid.HighPart, luid.LowPart), true));
        let mut out = std::ptr::null_mut();
        if real(warp.as_raw(), D3D_FEATURE_LEVEL_11_0.0, &ID3D12Device::IID, &mut out).is_err() || out.is_null() {
            return;
        }
        ID3D12Device::from_raw(out)
    };
    for (i, kind) in KINDS.into_iter().enumerate() {
        let Some(queue) = queue_of(&device, kind) else { continue };
        // SAFETY: a live queue's first word points to the runtime table.
        // No caller has a queue yet. Publish the matching original before
        // writing its typed entry, once even when several kinds share it.
        unsafe {
            let table = *queue.as_raw().cast::<*mut ID3D12CommandQueue_Vtbl>();
            let entry = &raw mut (*table).ExecuteCommandLists;
            let original = entry.read();
            if hooked(original) {
                continue;
            }
            let mut before = 0;
            if VirtualProtect(entry.cast(), size_of::<Execute>(), PAGE_READWRITE, &mut before) == 0 {
                continue;
            }
            if ORIGINAL[i].set(original).is_ok() {
                entry.write(HOOKS[i]);
            }
            VirtualProtect(entry.cast(), size_of::<Execute>(), before, &mut before);
        }
    }
}

static TURN: Mutex<()> = Mutex::new(());

thread_local! {
    /// Whether this thread has the turn (the debug layer's queue calls the runtime's).
    static MINE: Cell<bool> = const { Cell::new(false) };
}

/// # Safety
/// A live queue and list array for the method replaced by entry I.
unsafe extern "system" fn execute<const I: usize>(queue: *mut c_void, count: u32, lists: *const *mut c_void) {
    let Some(&real) = ORIGINAL[I].get() else { return };
    // SAFETY: the caller's own live queue and arguments, passed on once.
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        // Only a known hardware queue can bypass the turn. A nested call
        // through a debug queue already holds it on this thread.
        if MINE.get()
            || (ID3D12CommandQueue::from_raw_borrowed(&queue).is_some_and(|q| q.GetDevice(&mut device).is_ok())
                && device.as_ref().is_some_and(|d| !is_software(d)))
        {
            return real(queue, count, lists);
        }
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        MINE.set(true);
        real(queue, count, lists);
        MINE.set(false);
    }
}

#[test]
fn every_queue_of_a_software_device_takes_turns() {
    use windows::Win32::Graphics::Direct3D12::D3D12CreateDevice;

    if !enabled() {
        eprintln!("skipped: turns disabled");
        return;
    }
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain creation into an out pointer of ours.
    let made = unsafe {
        CreateDXGIFactory1::<IDXGIFactory4>()
            .and_then(|factory| factory.EnumWarpAdapter::<IDXGIAdapter1>())
            .and_then(|warp| D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_11_0, &mut device))
    };
    assert!(!made.as_ref().is_err_and(|e| e.code() == E_UNEXPECTED), "unprotected software queue");
    let Some(device) = device.filter(|device| made.is_ok() && is_software(device)) else {
        eprintln!("skipped: no software device here");
        return;
    };
    assert!(prepared(), "device creation returned without preparing the WARP queues");
    for kind in KINDS {
        let queue = queue_of(&device, kind).expect("a queue");
        assert!(hooked(queue.vtable().ExecuteCommandLists), "a queue of type {} is handed lists without a turn", kind.0);
    }
}
