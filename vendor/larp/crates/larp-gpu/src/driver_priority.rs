//! The AMD driver's own card memory at the residency priority HIGH
//! (`LARP_DRIVER_PRIORITY`, off by default, `1` enables it).
//!
//! Beside the resources and heaps it is asked for, a driver takes card memory
//! of its own: the scratch memory of shaders with large arrays, the pipelines'
//! code, its descriptor and command memory. When the card is full, Windows
//! moves the blocks with the lowest residency priority to the PC's memory, and
//! they can stay there after the card has room again. A block at priority 0 is
//! under the lowest step a title can give a heap, so it goes before every
//! texture, and each dispatch that spills then reads its scratch over the bus.
//! That AMD's driver asks for blocks of its own at 0, and that they can be
//! raised at the call they are made with, was found by the Sherex-AMD
//! contributors.
//!
//! D3D12 has no call for the priority of these blocks. Every request for card
//! memory, the runtime's and the driver's, leaves the process through one
//! system call, `NtGdiDdDDICreateAllocation` in `win32u.dll`, and that call
//! gets a detour of ours before the first device of an AMD card. The request
//! goes to Windows as it came. Of what Windows then made, the blocks that
//! belong to no D3D12 resource or heap are the driver's own ([`drivers_own`]);
//! where Windows holds a priority under D3D12's lowest step for one, it gets
//! HIGH, the step the render targets are in ([`raised`], `crate::residency`).
//!
//! The detour sees the requests of every device in the process. Only those of
//! the device larp runs on are looked at, and only where that is an AMD card's
//! ([`Watch`]). A request names its device by the graphics kernel's handle,
//! which D3D12 does not tell: larp makes one small heap on the device it has
//! taken and reads the handle in the heap's own request ([`kernel_device`]).
//! What the driver asked for before that waits in a list and is settled then.
//! A card that larp tried and did not take leaves nothing behind.
//!
//! Windows is asked, and the request not read, because a request's priority
//! counts only with its flag `OverridePriority`. Without that the kernel half
//! of the driver names the priority, and the field says nothing.
//!
//! The detour is placed only over a system call in the form Windows gives it
//! ([`plain_stub`]). Another program's hook, or anything else that is not as
//! expected, leaves the call alone, and a line in the log says so.

use std::ffi::{CStr, OsStr, c_void};
use std::mem::offset_of;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use windows::Wdk::Graphics::Direct3D::{
    D3DDDI_ALLOCATIONINFO2, D3DDDI_ALLOCATIONPRIORITY_HIGH, D3DDDI_ALLOCATIONPRIORITY_LOW,
    D3DDDI_ALLOCATIONPRIORITY_MAXIMUM, D3DDDI_ALLOCATIONPRIORITY_MINIMUM, D3DDDI_ALLOCATIONPRIORITY_NORMAL,
    D3DKMT_CREATEALLOCATION, D3DKMT_GETALLOCATIONPRIORITY, D3DKMT_MEMORY_SEGMENT_GROUP_LOCAL,
    D3DKMT_QUERYSTATISTICS, D3DKMT_QUERYSTATISTICS_PROCESS_SEGMENT_GROUP, D3DKMT_SETALLOCATIONPRIORITY,
};
use windows::Win32::Foundation::{HANDLE, LUID};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, ID3D12Device,
    ID3D12Heap,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId};

use crate::residency::Priority;

const SWITCH: &str = "LARP_DRIVER_PRIORITY";

/// `D3DKMT_CREATEALLOCATIONFLAGS.CreateResource`.
const CREATE_RESOURCE: u32 = 0x1;
/// `D3DKMT_CREATEALLOCATIONFLAGS.ExistingSysMem`.
const EXISTING_SYS_MEM: u32 = 0x20;
/// `D3DKMT_CREATEALLOCATIONFLAGS.StandardAllocation`.
const STANDARD_ALLOCATION: u32 = 0x1_0000;
/// `D3DKMT_CREATEALLOCATIONFLAGS.ExistingSection`.
const EXISTING_SECTION: u32 = 0x2_0000;

// What is read of a request, and handed to Windows, in `d3dkmthk.h`'s and `d3dukmdt.h`'s layout.
const _: () = assert!(size_of::<D3DKMT_CREATEALLOCATION>() == 72);
const _: () = assert!(offset_of!(D3DKMT_CREATEALLOCATION, hDevice) == 0);
const _: () = assert!(offset_of!(D3DKMT_CREATEALLOCATION, hResource) == 4);
const _: () = assert!(offset_of!(D3DKMT_CREATEALLOCATION, NumAllocations) == 44);
const _: () = assert!(offset_of!(D3DKMT_CREATEALLOCATION, Anonymous2) == 48);
const _: () = assert!(offset_of!(D3DKMT_CREATEALLOCATION, Flags) == 56);
const _: () = assert!(size_of::<D3DDDI_ALLOCATIONINFO2>() == 96);
const _: () = assert!(offset_of!(D3DDDI_ALLOCATIONINFO2, hAllocation) == 0);
const _: () = assert!(size_of::<D3DKMT_SETALLOCATIONPRIORITY>() == 32);
const _: () = assert!(offset_of!(D3DKMT_SETALLOCATIONPRIORITY, phAllocationList) == 8);
const _: () = assert!(offset_of!(D3DKMT_SETALLOCATIONPRIORITY, AllocationCount) == 16);
const _: () = assert!(offset_of!(D3DKMT_SETALLOCATIONPRIORITY, pPriorities) == 24);
const _: () = assert!(size_of::<D3DKMT_GETALLOCATIONPRIORITY>() == 32);
const _: () = assert!(offset_of!(D3DKMT_GETALLOCATIONPRIORITY, phAllocationList) == 8);
const _: () = assert!(offset_of!(D3DKMT_GETALLOCATIONPRIORITY, AllocationCount) == 16);
const _: () = assert!(offset_of!(D3DKMT_GETALLOCATIONPRIORITY, pPriorities) == 24);
const _: () = assert!(size_of::<D3DKMT_QUERYSTATISTICS>() == 0x328);

/// Whether the blocks of a request with these flags and this resource are the
/// driver's own. D3D12's runtime makes a resource of every heap and committed
/// resource, whose priority is the title's and `crate::residency`'s; a block
/// around memory that exists already is no card memory.
const fn drivers_own(flags: u32, resource: u32) -> bool {
    const NOT_OWN: u32 = CREATE_RESOURCE | EXISTING_SYS_MEM | STANDARD_ALLOCATION | EXISTING_SECTION;
    flags & NOT_OWN == 0 && resource == 0
}

/// The priority for a block of the driver's own that Windows holds at `held`:
/// HIGH, the render targets' step, where `held` is under D3D12's lowest step, none where
/// the driver chose one of the steps.
const fn raised(held: u32) -> Option<u32> {
    if held < D3DDDI_ALLOCATIONPRIORITY_MINIMUM {
        Some(Priority::Critical.raw().0 as u32)
    } else {
        None
    }
}

/// The steps of residency priority by their lowest value, as Windows' own
/// statistics class them (`D3DKMT_QUERYSTATISTICS_ALLOCATION_PRIORITY_CLASS`).
const STEPS: [(u32, &str); 5] = [
    (D3DDDI_ALLOCATIONPRIORITY_MINIMUM, "lowest"),
    (D3DDDI_ALLOCATIONPRIORITY_LOW, "low"),
    (D3DDDI_ALLOCATIONPRIORITY_NORMAL, "normal"),
    (D3DDDI_ALLOCATIONPRIORITY_HIGH, "high"),
    (D3DDDI_ALLOCATIONPRIORITY_MAXIMUM, "highest"),
];

/// The step `priority` is in; what lies under the lowest one counts as that.
fn step(priority: u32) -> usize {
    STEPS.iter().rposition(|&(from, _)| priority >= from).unwrap_or(0)
}

/// What became of blocks of the driver's own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Blocks {
    /// Given the priority HIGH, the step the render targets are in.
    raised: u32,
    /// Windows did not take the new priority, or did not say the old one.
    refused: u32,
    /// Left at the driver's choice, by [`STEPS`].
    left: [u32; STEPS.len()],
}

impl Blocks {
    /// Raises `block` of `device`, one of the driver's own, where it ranks under
    /// every other ([`raised`]). `held` asks Windows for the priority of a block
    /// of a device, `set` changes it.
    fn settle(
        &mut self,
        device: u32,
        block: u32,
        held: impl Fn(u32, u32) -> Option<u32>,
        set: impl Fn(u32, u32, u32) -> bool,
    ) {
        match held(device, block) {
            None => self.refused += 1,
            Some(held) => match raised(held) {
                None => self.left[step(held)] += 1,
                Some(priority) if set(device, block, priority) => self.raised += 1,
                Some(_) => self.refused += 1,
            },
        }
    }
}

/// The blocks of `request` that are the driver's own, all of them or none.
///
/// # Safety
/// Windows has carried `request` out: its list holds as many blocks as it says.
unsafe fn own_blocks(request: &D3DKMT_CREATEALLOCATION) -> impl Iterator<Item = u32> {
    let own = drivers_own(request.Flags._bitfield, request.hResource);
    // SAFETY: the system call takes the list in this form alone; `D3DKMTCreateAllocation`
    // makes it from the older one.
    let list = unsafe { request.Anonymous2.pAllocationInfo2 };
    // SAFETY: as this function's contract.
    (0..if own { request.NumAllocations as usize } else { 0 }).map(move |at| unsafe { (*list.add(at)).hAllocation })
}

/// The process's sums of [`Blocks`], for the log. Statistics: nothing is read by them.
struct Sums {
    raised: AtomicU32,
    refused: AtomicU32,
    left: [AtomicU32; STEPS.len()],
}

impl Sums {
    fn add(&self, blocks: Blocks) {
        self.raised.fetch_add(blocks.raised, Ordering::Relaxed);
        self.refused.fetch_add(blocks.refused, Ordering::Relaxed);
        for (sum, blocks) in self.left.iter().zip(blocks.left) {
            sum.fetch_add(blocks, Ordering::Relaxed);
        }
    }

    fn now(&self) -> Blocks {
        Blocks {
            raised: self.raised.load(Ordering::Relaxed),
            refused: self.refused.load(Ordering::Relaxed),
            left: std::array::from_fn(|at| self.left[at].load(Ordering::Relaxed)),
        }
    }
}

/// How many of the driver's own blocks wait for the device to be taken. More
/// than this keep the driver's priority. Their device is unknown.
const EARLY: usize = 1024;
/// [`Watch::named`] where the requests did not name one device.
const SEVERAL: u32 = u32::MAX;

/// Whose requests are looked at: those of one device of the graphics kernel,
/// the one larp runs on. Every other device's pass through, an unknown one's
/// too. It takes no lock: [`create_allocation`] works on it inside the driver.
struct Watch {
    /// The handle of that device; 0: none, and nothing is looked at.
    device: AtomicU32,
    /// Its adapter ([`packed`]), for the statistics.
    adapter: AtomicU64,
    /// An AMD card's device is being made: whether it is the one is not known
    /// yet, and the blocks made meanwhile wait in `early`.
    trying: AtomicBool,
    /// A device and its block, or 0.
    early: [AtomicU64; EARLY],
    early_len: AtomicUsize,
    /// The thread that makes a heap of ours to learn the device's handle.
    asking: AtomicU32,
    /// The device that heap's request named, or [`SEVERAL`].
    named: AtomicU32,
    sums: Sums,
}

static WATCH: Watch = Watch::new();

/// None while the trial is open. Otherwise the accepted handle, or zero
/// if the trial ended without a device.
fn selected(device: impl Fn() -> u32, trying: impl Fn() -> bool) -> Option<u32> {
    let taken = device();
    if taken != 0 {
        return Some(taken);
    }
    if trying() {
        return None;
    }
    // Seeing the trial close also makes the preceding publication in
    // Watch::take visible. The first read can predate both stores.
    Some(device())
}

impl Watch {
    const fn new() -> Self {
        Watch {
            device: AtomicU32::new(0),
            adapter: AtomicU64::new(0),
            trying: AtomicBool::new(false),
            early: [const { AtomicU64::new(0) }; EARLY],
            early_len: AtomicUsize::new(0),
            asking: AtomicU32::new(0),
            named: AtomicU32::new(0),
            sums: Sums {
                raised: AtomicU32::new(0),
                refused: AtomicU32::new(0),
                left: [const { AtomicU32::new(0) }; STEPS.len()],
            },
        }
    }

    /// The device tried last is not larp's.
    fn give_up(&self) {
        self.trying.store(false, Ordering::SeqCst);
    }

    /// Looks at nothing any more: another device is larp's, or none yet.
    fn forget(&self) {
        self.give_up();
        self.device.store(0, Ordering::SeqCst);
        self.adapter.store(0, Ordering::Relaxed);
    }

    /// An AMD card's device is about to be made.
    fn try_one(&self) {
        self.forget();
        self.early.iter().for_each(|early| early.store(0, Ordering::SeqCst));
        self.early_len.store(0, Ordering::SeqCst);
        self.trying.store(true, Ordering::SeqCst);
    }

    // A callback can keep a reservation while the next trial resets early_len.
    // Claim only an empty slot. The claim pairs with take's swap before made checks the device.
    fn queue(&self, mut at: usize, word: u64) -> Option<&AtomicU64> {
        loop {
            let early = self.early.get(at)?;
            if early.compare_exchange(0, word, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                return Some(early);
            }
            at = self.early_len.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// `request` was carried out on the thread `thread` ([`Blocks::settle`] has `held` and `set`).
    ///
    /// # Safety
    /// As [`own_blocks`].
    unsafe fn made(
        &self,
        request: &D3DKMT_CREATEALLOCATION,
        thread: u32,
        held: impl Fn(u32, u32) -> Option<u32>,
        set: impl Fn(u32, u32, u32) -> bool,
    ) {
        let device = request.hDevice;
        let settle = |block| {
            let mut blocks = Blocks::default();
            blocks.settle(device, block, &held, &set);
            self.sums.add(blocks);
        };
        if device == 0 {
            return;
        }
        // Paired with take's publication and the check after queuing below.
        if let Some(taken) = selected(|| self.device.load(Ordering::SeqCst), || self.trying.load(Ordering::SeqCst)) {
            if taken == device {
                // SAFETY: as this function's contract.
                unsafe { own_blocks(request) }.for_each(settle);
            }
            return;
        }
        if request.Flags._bitfield & CREATE_RESOURCE != 0 && self.asking.load(Ordering::Relaxed) == thread {
            let before = self.named.load(Ordering::Relaxed);
            let named = if before == 0 || before == device { device } else { SEVERAL };
            self.named.store(named, Ordering::Relaxed);
        }
        // SAFETY: as this function's contract.
        for block in unsafe { own_blocks(request) } {
            let at = self.early_len.fetch_add(1, Ordering::SeqCst);
            let word = u64::from(device) << 32 | u64::from(block);
            let Some(early) = self.queue(at, word) else { continue };
            // Taken meanwhile: `take` may have gone past this place already.
            if self.device.load(Ordering::SeqCst) == device
                && early.compare_exchange(word, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok()
            {
                settle(block);
            }
        }
    }

    /// The device tried last is larp's: from here on its requests are looked at,
    /// and of the blocks that wait its own are settled.
    fn take(
        &self,
        adapter: LUID,
        device: u32,
        held: impl Fn(u32, u32) -> Option<u32>,
        set: impl Fn(u32, u32, u32) -> bool,
    ) {
        self.adapter.store(packed(adapter), Ordering::Relaxed);
        // Publish before closing the trial (selected). The store followed
        // by the slot swaps pairs with made's slot store and device load.
        self.device.store(device, Ordering::SeqCst);
        self.trying.store(false, Ordering::SeqCst);
        let mut blocks = Blocks::default();
        for early in &self.early {
            let word = early.swap(0, Ordering::SeqCst);
            // (A block the driver has freed since is no longer known to Windows: nothing was
            // refused.)
            if (word >> 32) as u32 == device && held(device, word as u32).is_some() {
                blocks.settle(device, word as u32, &held, &set);
            }
        }
        self.sums.add(blocks);
    }

    // The waiting list is shared by all devices until selection.
    fn unclassified_blocks(&self) -> usize {
        self.early_len.load(Ordering::Relaxed).saturating_sub(EARLY)
    }

    /// The device that the requests for resources name which `make` leads to on
    /// this thread. Only a successful probe with a heap and a single device counts.
    fn named_by<T, E>(&self, thread: u32, make: impl FnOnce() -> Result<Option<T>, E>) -> Option<u32> {
        self.named.store(0, Ordering::Relaxed);
        self.asking.store(thread, Ordering::Relaxed);
        let result = make();
        self.asking.store(0, Ordering::Relaxed);
        // Close the observation before releasing the heap, even on an empty result.
        let _heap = result.ok()??;
        Some(self.named.load(Ordering::Relaxed)).filter(|&named| named != 0 && named != SEVERAL)
    }
}

/// A call of Windows' graphics kernel: one pointer to a request, an `NTSTATUS` back.
type KernelCall = unsafe extern "system" fn(*mut c_void) -> i32;

/// The system call as it was, from its second instruction on ([`original`]). 0 until the detour is placed.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// `D3DKMTGetAllocationPriority` and `D3DKMTSetAllocationPriority`, there before the detour is.
static GET_PRIORITY: AtomicUsize = AtomicUsize::new(0);
static SET_PRIORITY: AtomicUsize = AtomicUsize::new(0);
/// `D3DKMTQueryStatistics`, there once the detour is placed.
static QUERY_STATISTICS: AtomicUsize = AtomicUsize::new(0);

/// The system call as Windows made it. The detour displaced its second
/// instruction, so the first (`mov r10, rcx`) is done here again.
#[unsafe(naked)]
unsafe extern "system" fn original(request: *mut c_void) -> i32 {
    core::arch::naked_asm!("mov r10, rcx", "jmp qword ptr [rip + {original}]", original = sym ORIGINAL)
}

/// Calls the function of the graphics kernel at `call`, whose address one of the statics above holds.
///
/// # Safety
/// `call` is such a function, and `request` the structure it takes.
unsafe fn ask<T>(call: &AtomicUsize, request: &mut T) -> bool {
    // Acquire: pairs with the store in `hook`.
    let call = call.load(Ordering::Acquire);
    // SAFETY: as this function's contract; 0 is no function.
    call != 0 && unsafe { std::mem::transmute::<usize, KernelCall>(call)((&raw mut *request).cast()) } >= 0
}

/// The priority Windows holds for a block.
fn held(device: u32, block: u32) -> Option<u32> {
    let mut priority = 0;
    let mut request = D3DKMT_GETALLOCATIONPRIORITY {
        hDevice: device,
        hResource: 0,
        phAllocationList: &block,
        AllocationCount: 1,
        pPriorities: &mut priority,
    };
    // SAFETY: one block and room for its priority; a handle that is none is refused.
    unsafe { ask(&GET_PRIORITY, &mut request) }.then_some(priority)
}

/// Changes the priority of a block, and says whether Windows took it.
fn set(device: u32, block: u32, priority: u32) -> bool {
    let mut request = D3DKMT_SETALLOCATIONPRIORITY {
        hDevice: device,
        hResource: 0,
        phAllocationList: &block,
        AllocationCount: 1,
        pPriorities: &priority,
    };
    // SAFETY: one block and its priority; a handle that is none is refused.
    unsafe { ask(&SET_PRIORITY, &mut request) }
}

/// In place of `NtGdiDdDDICreateAllocation`. It takes no lock and allocates
/// nothing: it runs inside the driver, on any thread, until the process ends.
///
/// # Safety
/// A call of the system call, with its argument.
unsafe extern "system" fn create_allocation(request: *mut c_void) -> i32 {
    // SAFETY: the caller's argument, as it came.
    let status = unsafe { original(request) };
    if status >= 0 {
        // SAFETY: Windows read the request and wrote the blocks' handles into it.
        unsafe { WATCH.made(&*request.cast::<D3DKMT_CREATEALLOCATION>(), GetCurrentThreadId(), held, set) };
    }
    status
}

/// A system call's code in `win32u.dll`, as long as it is looked at.
const STUB: usize = 24;
/// Its second instruction, `mov eax, <number>`: what the detour displaces.
const NUMBER: std::ops::Range<usize> = 3..8;

/// Whether `code` is a system call as Windows makes it: `mov r10, rcx`, `mov
/// eax, <number>`, then `test byte ptr [0x7ffe0308], 1`, `jne` to the `int
/// 2eh`, `syscall`, `ret`, `int 2eh`, `ret`.
fn plain_stub(code: &[u8; STUB]) -> bool {
    code[..4] == [0x4c, 0x8b, 0xd1, 0xb8]
        && code[NUMBER.end..]
            == [0xf6, 0x04, 0x25, 0x08, 0x03, 0xfe, 0x7f, 0x01, 0x75, 0x03, 0x0f, 0x05, 0xc3, 0xcd, 0x2e, 0xc3]
}

/// Puts `hook` in place of the system call at `stub`, and stores in `original`
/// what follows its first instruction. Changes nothing where the code is not
/// [`plain_stub`]'s. Threads may be in the call meanwhile: one whole
/// instruction inside an aligned word is replaced ([`larp_loader::detour`]).
///
/// # Safety
/// `stub` is mapped code of [`STUB`] bytes or more, `hook` a function of the
/// system call's form that lives as long as the process.
unsafe fn place(stub: usize, hook: KernelCall, original: &AtomicUsize) -> Result<(), String> {
    // SAFETY: mapped code, by contract.
    let code = unsafe { std::ptr::read_unaligned(stub as *const [u8; STUB]) };
    if !plain_stub(&code) || !stub.is_multiple_of(8) {
        return Err("the system call is not in Windows' own form (another program may have changed it)".to_owned());
    }
    // SAFETY: one instruction of five bytes without a relative operand, which no branch of the stub targets.
    let placed = unsafe {
        larp_loader::detour(stub + NUMBER.start, &code[NUMBER], &[], hook as *const () as usize, original)
    };
    placed.map_err(|e| e.to_string())
}

/// The address of `name` in the loaded library `library`.
fn address(library: &CStr, name: &CStr) -> Result<usize, String> {
    // SAFETY: plain lookups with NUL-terminated names; both libraries are Windows' own and stay loaded.
    unsafe {
        let library = GetModuleHandleA(library.as_ptr().cast());
        (!library.is_null()).then(|| GetProcAddress(library, name.as_ptr().cast())).flatten()
    }
    .map(|call| call as usize)
    .ok_or_else(|| format!("{}: {} is not there", library.to_string_lossy(), name.to_string_lossy()))
}

/// The system call every request for card memory goes through.
fn system_call() -> Result<usize, String> {
    address(c"win32u.dll", c"NtGdiDdDDICreateAllocation")
}

/// Finds what is needed and places the detour. On an error nothing is changed.
fn hook() -> Result<(), String> {
    let call = system_call()?;
    // Release: pairs with `ask`. By name and not as imports: a Windows without them still starts larp.
    GET_PRIORITY.store(address(c"gdi32.dll", c"D3DKMTGetAllocationPriority")?, Ordering::Release);
    SET_PRIORITY.store(address(c"gdi32.dll", c"D3DKMTSetAllocationPriority")?, Ordering::Release);
    let statistics = address(c"gdi32.dll", c"D3DKMTQueryStatistics")?;
    // SAFETY: a function of `win32u.dll`, longer than `STUB`; ours has its form and is never unloaded.
    unsafe { place(call, create_allocation, &ORIGINAL)? };
    QUERY_STATISTICS.store(statistics, Ordering::Release);
    Ok(())
}

/// Whether a card's blocks are for this module: AMD's, on AMD's own Windows driver.
fn applies(vendor: u32, wine: bool) -> bool {
    crate::hwinfo::Vendor::of(vendor) == crate::hwinfo::Vendor::Amd && !wine
}

/// What [`SWITCH`] says with this value: only an explicit on word enables the detour.
fn switched_on(value: Option<&OsStr>) -> bool {
    larp_core::switch::asked_in(SWITCH, value).unwrap_or(false)
}

/// An adapter's number in one word, for [`Watch::adapter`].
fn packed(adapter: LUID) -> u64 {
    u64::from(adapter.HighPart as u32) << 32 | u64::from(adapter.LowPart)
}

/// The graphics kernel's handle of `device`: the one that the request for a
/// small heap of ours names. The heap goes again at once.
fn kernel_device(device: &ID3D12Device) -> Option<u32> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: 1 << 16,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    // SAFETY: plain call.
    WATCH.named_by(unsafe { GetCurrentThreadId() }, || {
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: a live device, and a description that outlives the call.
        unsafe { device.CreateHeap(&desc, &mut heap) }
            .inspect_err(|e| tracing::debug!(error = %e, "driver memory: no heap to learn the device by"))
            .map(|()| heap)
    })
}

/// A card whose device is about to be made. Dropped without [`Self::take`] the
/// card is not larp's: nothing of its devices, or of the next card's, is
/// looked at.
#[must_use]
pub(crate) struct Trial {
    /// The detour is in place and watches.
    on: bool,
}

impl Drop for Trial {
    fn drop(&mut self) {
        if self.on {
            WATCH.give_up();
        }
    }
}

impl Trial {
    fn start() -> Self {
        WATCH.try_one();
        Self { on: true }
    }

    /// `device`, made on the card `adapter`, is the one larp runs on.
    pub(crate) fn take(self, adapter: LUID, device: &ID3D12Device) {
        if !self.on {
            // One taken before is larp's no more.
            WATCH.forget();
            return;
        }
        match kernel_device(device) {
            Some(kernel) => {
                WATCH.take(adapter, kernel, held, set);
                tracing::info!(
                    "driver memory: blocks the driver leaves without a priority get HIGH ({SWITCH})"
                );
            }
            None => tracing::warn!(
                "driver memory: the driver's own blocks keep its priorities, because the device's requests could not be \
                 told from others"
            ),
        }
    }
}

/// Called before a device is made on a card of this vendor, as the driver makes
/// its first blocks there. Places the detour, once, where the card is AMD's. No
/// failure reaches the caller: without the detour larp runs as it would with
/// the switch off.
pub(crate) fn trial(vendor: u32) -> Trial {
    static ONCE: Once = Once::new();
    if !applies(vendor, crate::host::on_wine()) {
        return Trial { on: false };
    }
    ONCE.call_once(|| {
        if !switched_on(std::env::var_os(SWITCH).as_deref()) {
            tracing::info!("driver memory: the driver's own blocks keep its priorities ({SWITCH}=0)");
            return;
        }
        if let Err(why) = hook() {
            tracing::warn!(
                "driver memory: the driver's own blocks keep its priorities, because {why}; on a full card \
                 Windows may move them to the PC's memory first (said once)"
            );
        }
    });
    // Acquire: pairs with the store in `hook`, the last thing it does.
    if QUERY_STATISTICS.load(Ordering::Acquire) == 0 {
        return Trial { on: false };
    }
    Trial::start()
}

/// How many bytes of the process's card memory Windows holds in the PC's
/// memory instead, by [`STEPS`]. None before the detour is placed.
fn moved_off() -> Option<[u64; STEPS.len()]> {
    let adapter = WATCH.adapter.load(Ordering::Relaxed);
    let mut request = D3DKMT_QUERYSTATISTICS {
        Type: D3DKMT_QUERYSTATISTICS_PROCESS_SEGMENT_GROUP,
        AdapterLuid: LUID { LowPart: adapter as u32, HighPart: (adapter >> 32) as i32 },
        // SAFETY: a constant.
        hProcess: HANDLE(unsafe { GetCurrentProcess() }),
        ..Default::default()
    };
    request.Anonymous.QueryProcessSegmentGroup = D3DKMT_MEMORY_SEGMENT_GROUP_LOCAL;
    // SAFETY: the structure this query takes; the part of the union it fills holds numbers alone.
    unsafe {
        ask(&QUERY_STATISTICS, &mut request).then(|| request.QueryResult.ProcessSegmentGroupInformation.Demoted)
    }
}

/// `numbers` of [`STEPS`] as text, those that are not 0; "none" without any.
fn by_step(numbers: [u64; STEPS.len()], unit: &str) -> String {
    let said: Vec<String> = STEPS
        .iter()
        .zip(numbers)
        .filter(|&(_, number)| number != 0)
        .map(|((_, name), number)| format!("{number}{unit} {name}"))
        .collect();
    if said.is_empty() { "none".to_owned() } else { said.join(", ") }
}

/// The line of the memory report.
fn line(blocks: Blocks, moved: Option<[u64; STEPS.len()]>) -> String {
    let megabytes = |bytes: [u64; STEPS.len()]| by_step(bytes.map(|b| b.div_ceil(1 << 20)), " MB");
    let moved = moved.map_or_else(|| "not known".to_owned(), megabytes);
    format!(
        "  driver memory: {} blocks of the driver's own raised to the priority HIGH, \
         {} refused; left at the driver's: {}; card memory of larp now in the PC's memory, by \
         priority: {moved}",
        blocks.raised,
        blocks.refused,
        by_step(blocks.left.map(u64::from), ""),
    )
}

/// Logs [`line`] with the memory report, where larp's device is looked after.
pub(crate) fn log_line() {
    if WATCH.device.load(Ordering::Relaxed) != 0 {
        tracing::info!("{}", line(WATCH.sums.now(), moved_off()));
        let extra = WATCH.unclassified_blocks();
        if extra != 0 {
            tracing::info!("  driver memory: {extra} blocks across all devices exceeded the waiting list at startup");
        }
    }
}

#[cfg(test)]
mod tests;
