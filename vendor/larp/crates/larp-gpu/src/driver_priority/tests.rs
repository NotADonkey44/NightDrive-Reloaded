use std::cell::RefCell;
use std::sync::Mutex;

use super::*;

/// `D3D12_RESIDENCY_PRIORITY_HIGH`, as `d3d12.h` has it.
const RENDER_TARGETS: u32 = 0xa001_0000;
/// `D3DDDI_ALLOCATIONINFO2.Flags.OverridePriority`.
const OVERRIDE_PRIORITY: u32 = 0x4;

/// `NtGdiDdDDICreateAllocation` as Windows has it.
const CODE: [u8; STUB] = [
    0x4c, 0x8b, 0xd1, 0xb8, 0xc7, 0x11, 0, 0, 0xf6, 0x04, 0x25, 0x08, 0x03, 0xfe, 0x7f, 0x01, //
    0x75, 0x03, 0x0f, 0x05, 0xc3, 0xcd, 0x2e, 0xc3,
];

#[test]
fn only_a_request_without_resource_or_memory_of_its_own_is_the_drivers() {
    // As the driver sends it; with `CreateShared`, `Zeroed`, `AllowNotZeroed`: still its own.
    for flags in [0, 0x2, 0x4000, 0x4_0000] {
        assert!(drivers_own(flags, 0), "{flags:#x}");
        // A heap or a committed resource, and a block for a resource that exists.
        assert!(!drivers_own(flags | 0x1, 0), "{flags:#x}");
        assert!(!drivers_own(flags, 0x4000_0140), "{flags:#x}");
    }
    // Memory of the PC's that exists already.
    for flags in [0x20, 0x1_0000, 0x1_0020, 0x3_0000] {
        assert!(!drivers_own(flags, 0), "{flags:#x}");
    }
}

#[test]
fn only_a_priority_under_every_step_is_raised() {
    for held in [0, 1, 0x27ff_ffff] {
        assert_eq!(raised(held), Some(RENDER_TARGETS), "{held:#x}");
    }
    // The steps, NVIDIA's values between them, and the render targets' own.
    for held in [0x2800_0000, 0x5000_0000, 0x7800_0000, 0x7810_0000, 0xa000_0000, RENDER_TARGETS, 0xc800_0000] {
        assert_eq!(raised(held), None, "{held:#x}");
    }
}

#[test]
fn the_steps_are_those_of_windows_statistics() {
    for (priority, at) in [
        (0, 0),
        (0x2800_0000, 0),
        (0x4fff_ffff, 0),
        (0x5000_0000, 1),
        (0x7800_0000, 2),
        (0x9000_0000, 2),
        (0xa000_0000, 3),
        (RENDER_TARGETS, 3),
        (0xc800_0000, 4),
        (u32::MAX, 4),
    ] {
        assert_eq!(step(priority), at, "{priority:#x}");
    }
}

const OURS: LUID = LUID { LowPart: 0x77, HighPart: 1 };

/// A request of `device`'s for blocks that Windows holds at `held` (None: it does not say), carried
/// out on the thread `thread` under `watch`; Windows refuses a new priority for the blocks `refused`.
/// Block `n` has the handle `0x40 + n`. The blocks whose priority was changed, and to what.
fn carried_out(
    watch: &Watch,
    (device, thread): (u32, u32),
    (flags, resource): (u32, u32),
    held: &[Option<u32>],
    refused: &[u32],
) -> Vec<(u32, u32)> {
    let block = |n| D3DDDI_ALLOCATIONINFO2 { hAllocation: 0x40 + n, ..Default::default() };
    let mut list: Vec<D3DDDI_ALLOCATIONINFO2> = (0..held.len() as u32).map(block).collect();
    let mut request = D3DKMT_CREATEALLOCATION {
        hDevice: device,
        hResource: resource,
        NumAllocations: list.len() as u32,
        ..Default::default()
    };
    request.Flags._bitfield = flags;
    request.Anonymous2.pAllocationInfo2 = list.as_mut_ptr();
    let changed = RefCell::new(Vec::new());
    // SAFETY: the list holds as many blocks as the request says.
    unsafe {
        watch.made(
            &request,
            thread,
            |of, block| {
                assert_eq!(of, device);
                held[(block - 0x40) as usize]
            },
            |of, block, priority| {
                assert_eq!(of, device);
                changed.borrow_mut().push((block - 0x40, priority));
                !refused.contains(&(block - 0x40))
            },
        )
    };
    changed.into_inner()
}

/// `watch` takes `device`; the blocks that waited, all at priority 0, whose priority was changed.
fn taken(watch: &Watch, device: u32) -> Vec<u32> {
    let changed = RefCell::new(Vec::new());
    watch.take(
        OURS,
        device,
        |of, _| {
            assert_eq!(of, device, "another device's block is asked about");
            Some(0)
        },
        |of, block, priority| {
            assert_eq!((of, priority), (device, RENDER_TARGETS));
            changed.borrow_mut().push(block - 0x40);
            true
        },
    );
    changed.into_inner()
}

/// A request of larp's own device, as [`carried_out`] has it.
fn settled(flags: u32, resource: u32, held: &[Option<u32>], refused: &[u32]) -> (Blocks, Vec<(u32, u32)>) {
    let watch = Watch::new();
    assert!(taken(&watch, 7).is_empty());
    let changed = carried_out(&watch, (7, 1), (flags, resource), held, refused);
    (watch.sums.now(), changed)
}

/// AMD's card is tried and not taken (no device, or one without what larp needs), and another
/// one is: NVIDIA's or Intel's, for which no [`Trial`] watches.
#[test]
fn nothing_of_the_card_taken_after_amds_was_refused_is_touched() {
    let watch = Watch::new();
    const ZERO: &[Option<u32>] = &[Some(0), Some(0)];
    let untouched = |watch: &Watch| {
        assert_eq!(watch.sums.now(), Blocks::default());
        assert_eq!((watch.adapter.load(Ordering::Relaxed), watch.device.load(Ordering::Relaxed)), (0, 0));
    };
    // Before any card, AMD's while it is tried, and the next card's.
    assert!(carried_out(&watch, (0x11, 1), (0, 0), ZERO, &[]).is_empty());
    watch.try_one();
    assert!(carried_out(&watch, (0x11, 1), (0, 0), ZERO, &[]).is_empty(), "not taken yet");
    watch.give_up();
    for device in [0x22, 0x33, 0x11, 0] {
        assert!(carried_out(&watch, (device, 1), (0, 0), ZERO, &[]).is_empty(), "{device:#x}");
    }
    untouched(&watch);

    // The next AMD card is taken: its own blocks only, those from before too.
    watch.try_one();
    assert!(carried_out(&watch, (0x44, 2), (0, 0), ZERO, &[]).is_empty(), "not taken yet");
    assert!(carried_out(&watch, (0x22, 1), (0, 0), ZERO, &[]).is_empty());
    assert_eq!(taken(&watch, 0x44), [0, 1]);
    assert_eq!(watch.adapter.load(Ordering::Relaxed), packed(OURS));
    assert_eq!(watch.sums.now(), Blocks { raised: 2, ..Default::default() });

    // Another card's device becomes larp's: AMD's is let go of.
    watch.forget();
    assert!(carried_out(&watch, (0x44, 1), (0, 0), ZERO, &[]).is_empty());
    assert_eq!((watch.adapter.load(Ordering::Relaxed), watch.device.load(Ordering::Relaxed)), (0, 0));
}

#[test]
fn an_allocation_racing_acceptance_either_waits_or_sees_the_device() {
    loom::model(|| {
        use loom::sync::Arc;
        use loom::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

        let device = Arc::new(AtomicU32::new(0));
        let trying = Arc::new(AtomicBool::new(true));
        let allocation = {
            let device = Arc::clone(&device);
            let trying = Arc::clone(&trying);
            loom::thread::spawn(move || selected(|| device.load(SeqCst), || trying.load(SeqCst)))
        };
        // Watch::take can publish and close between the two reads in made.
        device.store(0x44, SeqCst);
        trying.store(false, SeqCst);
        let seen = allocation.join().unwrap();
        assert!(matches!(seen, None | Some(0x44)), "a closed trial lost its device: {seen:?}");
    });
}

#[test]
fn a_late_callback_cannot_replace_the_next_trials_block() {
    for late_first in [false, true] {
        let watch = Watch::new();
        watch.try_one();
        let old = watch.early_len.fetch_add(1, Ordering::SeqCst);
        watch.give_up();
        watch.try_one();
        let late = || assert!(watch.queue(old, (0x22_u64 << 32) | 0x41).is_some());
        if late_first {
            late();
        }
        assert!(carried_out(&watch, (0x44, 2), (0, 0), &[Some(0)], &[]).is_empty());
        if !late_first {
            late();
        }
        assert_eq!(taken(&watch, 0x44), [0], "late first: {late_first}");
        assert_eq!(watch.sums.now(), Blocks { raised: 1, ..Default::default() });
    }
}

#[test]
fn a_second_device_beside_the_amd_card_is_left_alone() {
    let watch = Watch::new();
    watch.try_one();
    assert!(taken(&watch, 0x44).is_empty());
    for (device, changed) in [(0x22, 0), (0x44, 1), (0, 0), (0x45, 0), (0x44, 1)] {
        let done = carried_out(&watch, (device, 1), (0, 0), &[Some(0)], &[]);
        assert_eq!(done, vec![(0, RENDER_TARGETS); changed], "{device:#x}");
    }
    assert_eq!(watch.sums.now(), Blocks { raised: 2, ..Default::default() });
}

#[test]
fn the_device_is_the_one_the_heap_of_ours_names() {
    let watch = Watch::new();
    let asks = |device, thread, flags| {
        carried_out(&watch, (device, thread), (flags, 0), &[Some(0)], &[]);
    };
    let probe = |requests: &dyn Fn()| watch.named_by(5, || {
        requests();
        Ok::<_, ()>(Some(()))
    });
    // Outside a trial nothing is learnt.
    assert_eq!(probe(&|| asks(0x44, 5, 1)), None);
    watch.try_one();
    // On another thread, and for a block of the driver's own.
    assert_eq!(probe(&|| asks(0x22, 6, 1)), None);
    assert_eq!(probe(&|| asks(0x44, 5, 0)), None);
    let named = probe(&|| {
        asks(0x44, 5, 1);
        asks(0x22, 6, 1);
        asks(0x44, 5, 1);
    });
    assert_eq!(named, Some(0x44));
    for order in [[0x44, 0x22, 0x22], [0x44, 0x22, 0x44]] {
        assert_eq!(probe(&|| order.into_iter().for_each(|device| asks(device, 5, 1))), None);
    }
    assert_eq!(probe(&|| ()), None, "an earlier answer does not stay");
    assert_eq!(watch.sums.now(), Blocks::default());
}

#[test]
fn a_failed_or_empty_heap_probe_cannot_select_a_device() {
    for (device, result, expected) in [(42, Err(()), None), (42, Ok(None), None), (7, Ok(Some(())), Some(7))] {
        let watch = Watch::new();
        watch.try_one();
        assert!(carried_out(&watch, (device, 5), (0, 0), &[Some(0); 2], &[]).is_empty());
        let selected = watch.named_by(5, || {
            carried_out(&watch, (device, 5), (CREATE_RESOURCE, 0), &[Some(0)], &[]);
            result
        });
        assert_eq!(watch.asking.load(Ordering::Relaxed), 0);
        let changed = selected.map(|d| taken(&watch, d));
        assert_eq!(changed, expected.map(|_| vec![0, 1]));
        assert_eq!(selected, expected);
    }
}

#[test]
fn a_full_waiting_list_is_not_a_refusal_on_the_selected_device() {
    let watch = Watch::new();
    watch.try_one();
    assert!(carried_out(&watch, (0x44, 1), (0, 0), &[Some(0); EARLY], &[]).is_empty());
    assert_eq!(watch.unclassified_blocks(), 0);
    assert!(carried_out(&watch, (0x22, 2), (0, 0), &[Some(0); 3], &[]).is_empty());
    assert_eq!(taken(&watch, 0x44).len(), EARLY);
    assert_eq!(watch.sums.now(), Blocks { raised: EARLY as u32, ..Default::default() });
    assert_eq!(watch.unclassified_blocks(), 3);
    carried_out(&watch, (0x44, 1), (0, 0), &[Some(0)], &[0]);
    assert_eq!(watch.sums.now().refused, 1);
}

/// A queue made and let go of while the device is made leaves such blocks.
#[test]
fn a_block_freed_before_the_device_is_taken_does_not_count() {
    let watch = Watch::new();
    watch.try_one();
    assert!(carried_out(&watch, (0x44, 1), (0, 0), &[Some(0); 3], &[]).is_empty());
    let changed = RefCell::new(Vec::new());
    watch.take(
        OURS,
        0x44,
        |_, block| (block - 0x40 != 1).then_some(0),
        |_, block, _| {
            changed.borrow_mut().push(block - 0x40);
            true
        },
    );
    assert_eq!(changed.into_inner(), [0, 2]);
    assert_eq!(watch.sums.now(), Blocks { raised: 2, ..Default::default() });
}

#[test]
fn each_block_of_the_drivers_is_settled_by_what_windows_holds() {
    let held = [Some(0), Some(0x7810_0000), None, Some(0), Some(0xa000_0000), Some(0), Some(0x7800_0000)];
    let (blocks, changed) = settled(0x4000, 0, &held, &[3]);
    assert_eq!(changed, [(0, RENDER_TARGETS), (3, RENDER_TARGETS), (5, RENDER_TARGETS)]);
    assert_eq!(blocks, Blocks { raised: 2, refused: 2, left: [0, 0, 2, 1, 0] });
    // The same blocks in a heap, and in a resource that exists: Windows is not asked for anything.
    for (flags, resource) in [(0x4001, 0), (0x4000, 0x4000_0140)] {
        assert_eq!(settled(flags, resource, &held, &[]), (Blocks::default(), Vec::new()));
    }
    assert_eq!(settled(0, 0, &[], &[]), (Blocks::default(), Vec::new()));
}

#[test]
fn only_an_explicit_opt_in_enables_priority_on_native_amd() {
    assert!(applies(0x1002, false));
    assert!(!applies(0x1002, true), "Wine's graphics kernel is not Windows'");
    for vendor in [0x10de, 0x8086, 0x1414, 0] {
        assert!(!applies(vendor, false), "{vendor:#x}");
    }
    for on in ["1", "on", " YES "] {
        assert!(switched_on(Some(OsStr::new(on))), "{on:?}");
    }
    assert!(!switched_on(None));
    for off in ["", "perhaps", "0", "off", "0 ", "\"0\"", "No"] {
        assert!(!switched_on(Some(OsStr::new(off))), "{off:?}");
    }
}

#[test]
fn the_line_names_what_was_raised_what_was_left_and_what_windows_moved() {
    let blocks = Blocks { raised: 12, refused: 1, left: [0, 0, 84, 3, 0] };
    assert_eq!(
        line(blocks, Some([0, 0, 300 << 20, 0, 1])),
        "  driver memory: 12 blocks of the driver's own raised to the priority HIGH, \
         1 refused; left at the driver's: 84 normal, 3 high; card memory of larp now in the PC's \
         memory, by priority: 300 MB normal, 1 MB highest"
    );
    let nothing = line(Blocks::default(), Some([0; 5]));
    assert!(nothing.contains("0 blocks") && nothing.ends_with("by priority: none"), "{nothing}");
    assert!(line(Blocks::default(), None).ends_with("by priority: not known"));
}

#[test]
fn code_in_another_form_is_not_touched() {
    assert!(plain_stub(&CODE), "the control");
    let refused = |code: [u8; STUB], offset: usize, what: &str| {
        let mut memory = [0u64; 4];
        let at = memory.as_mut_ptr() as usize + offset;
        let place_at = || {
            let original = AtomicUsize::new(0);
            // SAFETY: readable memory of the test's; nothing is written where the code is refused.
            let placed = unsafe { place(at, create_allocation, &original) };
            (placed, original.into_inner())
        };
        // SAFETY: `offset` is 4 at the most, so the code ends inside the array.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, STUB) };
        let (placed, original) = place_at();
        let why = placed.expect_err(what);
        assert!(why.contains("another program"), "{what}: {why}");
        assert_eq!(original, 0, "{what}");
        // SAFETY: as above.
        assert_eq!(unsafe { std::ptr::read_unaligned(at as *const [u8; STUB]) }, code, "{what}");
    };
    for at in (0..STUB).filter(|at| !NUMBER.contains(at)) {
        let mut code = CODE;
        code[at] ^= 0x10;
        refused(code, 0, &format!("byte {at} changed"));
    }
    // A jump over the first instructions, as other programs place it.
    let mut hooked = CODE;
    hooked[..5].copy_from_slice(&[0xe9, 1, 2, 3, 4]);
    refused(hooked, 0, "a jump");
    refused(CODE, 4, "not at an aligned address");
    // The number is the one thing that differs between Windows builds.
    let mut other = CODE;
    other[NUMBER.start + 1] = 0x55;
    assert!(plain_stub(&other));
}

/// The system call from its second instruction on, under [`over`] or [`watching`].
static UNDER: AtomicUsize = AtomicUsize::new(0);
static CALLS: AtomicU32 = AtomicU32::new(0);

/// [`original`], for [`UNDER`].
#[unsafe(naked)]
unsafe extern "system" fn under(request: *mut c_void) -> i32 {
    core::arch::naked_asm!("mov r10, rcx", "jmp qword ptr [rip + {under}]", under = sym UNDER)
}

/// Another program's detour of the call.
unsafe extern "system" fn over(request: *mut c_void) -> i32 {
    CALLS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: the caller's argument.
    unsafe { under(request) }
}

/// Puts `hook` in front of [`place`]'s detour of `stub`, as a program that comes after larp would.
///
/// # Safety
/// As [`place`]'s; `code` is what stood there before.
unsafe fn place_in_front(stub: usize, code: &[u8; STUB], hook: KernelCall) {
    // SAFETY: the code of `stub`, with our jump in it.
    unsafe {
        let (now, relative) = larp_loader::entry_now(stub + NUMBER.start, &code[NUMBER]).expect("our jump");
        larp_loader::detour(stub + NUMBER.start, &now, relative, hook as *const () as usize, &UNDER).unwrap();
    }
}

/// Where Windows' system call is, and its code. None, with a word on it, where it is not found or
/// not in the form this module knows (Wine, another program's hook, another Windows): a test must
/// neither run a copy of such code nor change it.
fn known_stub() -> Option<(usize, [u8; STUB])> {
    if crate::host::on_wine() {
        eprintln!("skipped: Wine's system calls have another form");
        return None;
    }
    let Ok(at) = system_call() else {
        eprintln!("skipped: the system call is not found here");
        return None;
    };
    // SAFETY: `win32u.dll`'s code.
    let code = unsafe { std::ptr::read_unaligned(at as *const [u8; STUB]) };
    let known = plain_stub(&code) && at.is_multiple_of(8);
    if !known {
        eprintln!("skipped: the system call here has another form: {code:02x?}");
    }
    known.then_some((at, code))
}

/// A page of the test's with each of `codes` at a multiple of 64. It is never freed.
fn page_of(codes: &[&[u8]]) -> usize {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
    };
    // SAFETY: a new page, longer than the codes together.
    unsafe {
        let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        assert!(!page.is_null() && codes.len() <= 64);
        for (at, code) in codes.iter().enumerate() {
            assert!(code.len() <= 64);
            std::ptr::copy_nonoverlapping(code.as_ptr(), page.cast::<u8>().add(at * 64), code.len());
        }
        assert_ne!(VirtualProtect(page, 0x1000, PAGE_EXECUTE_READ, &mut 0), 0);
        page as usize
    }
}

#[test]
fn a_detoured_system_call_answers_as_before() {
    let name = "a_detoured_system_call_answers_as_before";
    crate::host::alone_in_process::alone(module_path!(), name, &[], || {
        // Stand-ins: the real call's code, in a page of the test's. Windows' own stays as it is.
        let Some((_, code)) = known_stub() else { return };
        let page = page_of(&[&code, &code, &code]);
        // Windows refuses a request for a device that is none, so no card memory is made.
        let call = |at: usize| {
            let mut block = D3DDDI_ALLOCATIONINFO2::default();
            let mut request = D3DKMT_CREATEALLOCATION { hDevice: 7, NumAllocations: 1, ..Default::default() };
            request.Anonymous2.pAllocationInfo2 = &mut block;
            // SAFETY: a system call's code, with the structure it takes.
            unsafe { std::mem::transmute::<usize, KernelCall>(page + at)((&raw mut request).cast()) }
        };
        // SAFETY: inside the page.
        let now = |at: usize| unsafe { std::ptr::read_unaligned((page + at) as *const [u8; STUB]) };
        let refusal = call(0);
        assert!(refusal < 0, "{refusal:#x}");

        // SAFETY: the stand-ins; no thread runs them meanwhile.
        unsafe { place(page + 64, over, &UNDER) }.unwrap();
        assert_eq!((call(64), CALLS.load(Ordering::Relaxed)), (refusal, 1));

        // SAFETY: as above.
        unsafe { place(page + 128, create_allocation, &ORIGINAL) }.unwrap();
        WATCH.device.store(7, Ordering::SeqCst);
        assert_eq!(call(128), refusal);
        assert_eq!(WATCH.sums.now(), Blocks::default(), "a refused request is not looked at");
        // One instruction changed, and only that.
        let placed = now(128);
        assert_eq!(placed[NUMBER.start], 0xe9);
        assert_eq!(
            (&placed[..NUMBER.start], &placed[NUMBER.end..]),
            (&code[..NUMBER.start], &code[NUMBER.end..])
        );

        // A second one of ours is refused; another program's goes in front, and both run.
        // SAFETY: as above.
        assert!(unsafe { place(page + 128, create_allocation, &AtomicUsize::new(0)) }.is_err());
        assert_eq!(now(128), placed);
        // SAFETY: as above; the stand-in at 64 is not called again.
        unsafe { place_in_front(page + 128, &code, over) };
        assert_eq!((call(128), CALLS.load(Ordering::Relaxed)), (refusal, 2));
        assert_eq!((now(0), call(0)), (code, refusal), "the control");
    });
}

#[test]
fn the_argument_is_where_a_system_call_reads_it() {
    let name = "the_argument_is_where_a_system_call_reads_it";
    crate::host::alone_in_process::alone(module_path!(), name, &[], || {
        /// [`original`] from code that has used the register meanwhile, as a hook may.
        #[unsafe(naked)]
        unsafe extern "system" fn with_r10_used(request: *mut c_void) -> i32 {
            core::arch::naked_asm!("xor r10d, r10d", "jmp {original}", original = sym original)
        }
        // `mov eax, r10d; ret`: what Windows would take as the argument.
        ORIGINAL.store(page_of(&[&[0x44, 0x89, 0xd0, 0xc3]]), Ordering::Release);
        // SAFETY: the code above, which reads no memory.
        assert_eq!(unsafe { with_r10_used(0x1234_5678 as *mut c_void) }, 0x1234_5678);
    });
}

/// A block of card memory as [`watching`] saw it made.
#[derive(Clone, Copy, Debug)]
struct Made {
    device: u32,
    block: u32,
    /// Of the driver's own, [`drivers_own`].
    own: bool,
}

static MADE: Mutex<Vec<Made>> = Mutex::new(Vec::new());
/// Whether [`watching`] has the driver ask for its own blocks at priority 0.
static ZERO: AtomicBool = AtomicBool::new(false);

/// Notes every block that is made.
unsafe extern "system" fn watching(argument: *mut c_void) -> i32 {
    let request = argument.cast::<D3DKMT_CREATEALLOCATION>();
    // SAFETY: the driver's request, whose list holds as many blocks as it says.
    unsafe {
        let own = drivers_own((*request).Flags._bitfield, (*request).hResource);
        let list = (*request).Anonymous2.pAllocationInfo2;
        let blocks = 0..(*request).NumAllocations as usize;
        if own && ZERO.load(Ordering::Relaxed) {
            for at in blocks.clone() {
                (*list.add(at)).Anonymous2.Priority = 0;
                (*list.add(at)).Flags.Value |= OVERRIDE_PRIORITY;
            }
        }
        let status = under(argument);
        if status >= 0 {
            let made = |at| Made { device: (*request).hDevice, block: (*list.add(at)).hAllocation, own };
            MADE.lock().unwrap_or_else(|e| e.into_inner()).extend(blocks.map(made));
        }
        status
    }
}

/// The priorities Windows holds for the blocks that [`watching`] noted and that still are.
fn priorities(own: bool) -> Vec<u32> {
    priorities_of(own, |_| true)
}

/// Those of the devices `whose`.
fn priorities_of(own: bool, whose: impl Fn(u32) -> bool) -> Vec<u32> {
    priorities_in(&MADE, own, whose, held)
}

fn priorities_in(
    recorded: &Mutex<Vec<Made>>,
    own: bool,
    whose: impl Fn(u32) -> bool,
    query: impl Fn(u32, u32) -> Option<u32>,
) -> Vec<u32> {
    // The driver's allocation callback needs the same lock during a query.
    let made = recorded.lock().unwrap().clone();
    let of_them = made.iter().filter(|made| made.own == own && whose(made.device));
    of_them.filter_map(|made| query(made.device, made.block)).collect()
}

#[test]
fn a_priority_query_leaves_the_recorder_free_for_callbacks() {
    let block = Made { device: 7, block: 42, own: true };
    let recorded = Mutex::new(vec![block, Made { own: false, ..block }]);
    let priorities = priorities_in(&recorded, true, |device| device == 7, |device, handle| {
        assert_eq!((device, handle), (7, 42));
        recorded.try_lock().expect("callback can record another block").push(block);
        Some(17)
    });
    assert_eq!(priorities, [17]);
    assert_eq!(recorded.into_inner().unwrap().len(), 3);
}

/// [`priorities_of`] the device larp took, once they are the render targets', or as they are after
/// ten seconds: Windows takes a new priority at once and tells of it a little later.
fn raised_ones() -> Vec<u32> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let own = priorities_of(true, |device| device == WATCH.device.load(Ordering::Relaxed));
        if own.iter().all(|&held| held == RENDER_TARGETS) || std::time::Instant::now() > end {
            break own;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Windows' software adapter leaves its blocks without a priority, too, so what is done on an
/// AMD card shows without one.
#[test]
fn blocks_without_a_priority_are_raised_and_resources_are_not() {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::*;

    let name = "blocks_without_a_priority_are_raised_and_resources_are_not";
    crate::host::alone_in_process::alone(module_path!(), name, &[], || {
        let Some((stub, code)) = known_stub() else { return };
        // SAFETY: `win32u.dll`'s code, which no other thread of this process runs yet.
        unsafe {
            hook().unwrap();
            place_in_front(stub, &code, watching);
        }
        // SAFETY: a live factory; plain calls.
        let (factory, software, luid) = unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
            let adapter: IDXGIAdapter1 = factory.EnumWarpAdapter().unwrap();
            let luid = crate::adapter_ids::desc(&adapter).unwrap().AdapterLuid;
            (factory, adapter, luid)
        };
        let device_of = |adapter: &IDXGIAdapter1| {
            let mut device: Option<ID3D12Device> = None;
            // SAFETY: a live adapter, and room for the device.
            unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }.map(|()| device.unwrap())
        };
        // A queue and a heap: more blocks of the driver's own, and one that is not.
        let used = |device: &ID3D12Device| {
            let heap = D3D12_HEAP_DESC {
                SizeInBytes: 1 << 20,
                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                Alignment: 0,
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
            };
            // SAFETY: calls on a live device, with descriptors that outlive them.
            unsafe {
                let queue: ID3D12CommandQueue =
                    device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
                let mut made: Option<ID3D12Heap> = None;
                device.CreateHeap(&heap, &mut made).unwrap();
                (queue, made.unwrap())
            }
        };
        let untouched = |what: &str, whose: &dyn Fn(u32) -> bool| {
            let own = priorities_of(true, whose);
            assert!(!own.is_empty() && own.iter().all(|&held| held == 0), "{what}: {own:x?}");
        };

        // A card is tried and not taken, and the next one is NVIDIA's by its number. The software
        // adapter stands for both, one after the other: Windows keeps one device for an adapter.
        let trial = Trial::start();
        let refused = device_of(&software).unwrap();
        untouched("tried", &|_| true);
        drop((trial, refused));
        MADE.lock().unwrap().clear();
        let trial = super::trial(0x10de);
        let next = device_of(&software).unwrap();
        trial.take(luid, &next);
        let things = used(&next);
        untouched("the next card", &|_| true);
        assert_eq!(WATCH.sums.now(), Blocks::default());
        assert_eq!((WATCH.device.load(Ordering::Relaxed), WATCH.adapter.load(Ordering::Relaxed)), (0, 0));
        drop((things, next));
        MADE.lock().unwrap().clear();

        // One is taken: its blocks from before that are raised, and those after it. Those of a queue
        // that is gone by then are nobody's.
        let trial = Trial::start();
        let device = device_of(&software).unwrap();
        drop(used(&device));
        let before = priorities(true).len();
        trial.take(luid, &device);
        assert_eq!(WATCH.adapter.load(Ordering::Relaxed), packed(luid));
        let first = raised_ones();
        assert!(before != 0 && first.len() >= before, "{before} blocks: {first:x?}");
        let _things = used(&device);
        let own = raised_ones();
        assert!(own.len() > first.len() && own.iter().all(|&held| held == RENDER_TARGETS), "{own:x?}");
        let heaps = priorities(false);
        assert!(!heaps.is_empty() && !heaps.contains(&RENDER_TARGETS), "{heaps:x?}");
        let sums = WATCH.sums.now();
        assert!(sums.raised as usize >= own.len() && sums.refused == 0, "{sums:?}");
        assert!(line(sums, moved_off()).contains(&format!("{} blocks", sums.raised)));

        // A second device beside it, on a card of this PC, whose driver is made to ask for priority 0.
        let ours = WATCH.device.load(Ordering::Relaxed);
        // SAFETY: a live factory; a plain call.
        let card = unsafe { factory.EnumAdapters1(0) }.ok().filter(|card| {
            crate::adapter_ids::desc(card).is_ok_and(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
        });
        ZERO.store(true, Ordering::Relaxed);
        let Some(second) = card.and_then(|card| device_of(&card).ok()) else {
            eprintln!("(no card here for a second device)");
            return;
        };
        let _more = used(&second);
        untouched("the second device", &|device| device != ours);
        assert_eq!(raised_ones(), own, "ours are as they were");
        eprintln!("second device: {} blocks left alone", priorities_of(true, |device| device != ours).len());
    });
}

/// Times a dispatch that works in much scratch: before the card is full, while
/// heaps at the priority HIGH fill it past its budget, and after a
/// quarter of them is let go. Four times, each in a process of its own: with
/// the driver's own blocks as it asks for them and at priority 0, both without
/// and with the detour. Takes about half a minute. The timings are for the
/// reader, and one run of each is no comparison: two runs with the same
/// priorities can end differently. Asserted is what priority the blocks asked
/// for at 0 have, and that with the detour nothing of the lowest step is off
/// the card.
#[test]
#[ignore = "fills the card for half a minute: run it alone, with no game open"]
fn scratch_on_a_full_card() {
    const ARM: &str = "TEST_DRIVER_BLOCKS";
    if let Ok(arm) = std::env::var(ARM) {
        full_card::measure(arm.starts_with("zero"), arm.ends_with("raised"));
        return;
    }
    let path = concat!(module_path!(), "::scratch_on_a_full_card").split_once("::").unwrap().1;
    for arm in ["asked", "asked, raised", "zero", "zero, raised"] {
        let mut child = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", path, "--include-ignored", "--nocapture", "--test-threads=1"])
            .env(ARM, arm)
            .spawn()
            .expect("the test binary started again");
        // The card is not held longer than this, whatever the driver does.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(28);
        let status = loop {
            if let Some(status) = child.try_wait().expect("the child's state") {
                break status;
            }
            if std::time::Instant::now() > end {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{arm}: not done after 28 s");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert!(status.success(), "{arm}: {status}");
    }
}

mod full_card {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows::core::{Interface, PCSTR, s};

    use super::*;

    const HEAP: u64 = 256 << 20;
    /// 8 KB of scratch for each of 16,384 threads, read and written where the last read says.
    const SHADER: &str = "RWByteAddressBuffer o : register(u0); cbuffer C : register(b0) { uint k; };
        [numthreads(64, 1, 1)] void main(uint3 i : SV_DispatchThreadID) {
            uint a[2048];
            for (uint j = 0; j < 2048; j++) a[j] = i.x * j + k;
            uint s = i.x + k;
            for (uint n = 0; n < 4096; n++) { a[s & 2047] += n; s = s * 1664525 + a[(s >> 7) & 2047] + 1; }
            o.Store((i.x * 4) & 0xffffc, s);
        }";

    struct Card {
        device: ID3D12Device,
        adapter: IDXGIAdapter3,
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        root: ID3D12RootSignature,
        pipeline: ID3D12PipelineState,
        out: ID3D12Resource,
        times: ID3D12QueryHeap,
        read_back: ID3D12Resource,
        fence: ID3D12Fence,
        submitted: u64,
    }

    fn buffer(size: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        }
    }

    /// # Safety
    /// `state` is one such a resource can start in.
    unsafe fn committed(
        device: &ID3D12Device,
        kind: D3D12_HEAP_TYPE,
        desc: &D3D12_RESOURCE_DESC,
        state: D3D12_RESOURCE_STATES,
    ) -> ID3D12Resource {
        let mut made = None;
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        // SAFETY: a live device, and descriptors that outlive the call.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    }

    impl Card {
        fn new(adapter: &IDXGIAdapter1) -> Card {
            // SAFETY: calls on live objects made here, with descriptors that outlive them.
            unsafe {
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
                let device = device.unwrap();
                let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
                let (mut code, mut errors) = (None, None);
                D3DCompile(
                    SHADER.as_ptr().cast(),
                    SHADER.len(),
                    PCSTR::null(),
                    None,
                    None,
                    s!("main"),
                    s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
                .unwrap();
                let code = code.unwrap();
                let parameters = [
                    D3D12_ROOT_PARAMETER {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                        ..Default::default()
                    },
                    D3D12_ROOT_PARAMETER {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                        Anonymous: D3D12_ROOT_PARAMETER_0 {
                            Constants: D3D12_ROOT_CONSTANTS { Num32BitValues: 1, ..Default::default() },
                        },
                        ..Default::default()
                    },
                ];
                let desc = D3D12_ROOT_SIGNATURE_DESC {
                    NumParameters: 2,
                    pParameters: parameters.as_ptr(),
                    ..Default::default()
                };
                let mut blob = None;
                D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
                let blob = blob.unwrap();
                let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
                let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).unwrap();
                let pipeline = device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
                        CS: D3D12_SHADER_BYTECODE {
                            pShaderBytecode: code.GetBufferPointer(),
                            BytecodeLength: code.GetBufferSize(),
                        },
                        ..Default::default()
                    })
                    .unwrap();
                let allocator: ID3D12CommandAllocator =
                    device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
                list.Close().unwrap();
                let mut times = None;
                device
                    .CreateQueryHeap(
                        &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 },
                        &mut times,
                    )
                    .unwrap();
                let uav = buffer(1 << 20, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                let read = buffer(16, D3D12_RESOURCE_FLAG_NONE);
                Card {
                    out: committed(&device, D3D12_HEAP_TYPE_DEFAULT, &uav, D3D12_RESOURCE_STATE_COMMON),
                    read_back: committed(&device, D3D12_HEAP_TYPE_READBACK, &read, D3D12_RESOURCE_STATE_COPY_DEST),
                    adapter: adapter.cast().unwrap(),
                    fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
                    times: times.unwrap(),
                    device,
                    queue,
                    allocator,
                    list,
                    root,
                    pipeline,
                    submitted: 0,
                }
            }
        }

        fn memory(&self) -> DXGI_QUERY_VIDEO_MEMORY_INFO {
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            // SAFETY: a live adapter fills a structure of numbers.
            unsafe { self.adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.unwrap();
            info
        }

        /// The card's milliseconds for one dispatch, after a copy inside each of `fill`.
        fn dispatch(&mut self, fill: &[(ID3D12Heap, ID3D12Resource)]) -> f64 {
            // SAFETY: live objects of one device; the card is done with them when this returns.
            unsafe {
                self.allocator.Reset().unwrap();
                self.list.Reset(&self.allocator, None).unwrap();
                for (_, held) in fill {
                    self.list.CopyBufferRegion(held, 0, held, HEAP / 2, 16 << 20);
                }
                let all_done = [D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }];
                self.list.ResourceBarrier(&all_done);
                self.list.SetComputeRootSignature(&self.root);
                self.list.SetPipelineState(&self.pipeline);
                self.list.SetComputeRootUnorderedAccessView(0, self.out.GetGPUVirtualAddress());
                self.list.SetComputeRoot32BitConstant(1, self.submitted as u32, 0);
                self.list.EndQuery(&self.times, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                self.list.Dispatch(256, 1, 1);
                self.list.ResourceBarrier(&all_done);
                self.list.EndQuery(&self.times, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                self.list.ResolveQueryData(&self.times, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.read_back, 0);
                self.list.Close().unwrap();
                self.queue.ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
                self.submitted += 1;
                self.queue.Signal(&self.fence, self.submitted).unwrap();
                let done = CreateEventW(None, false, false, None).unwrap();
                self.fence.SetEventOnCompletion(self.submitted, done).unwrap();
                assert_eq!(WaitForSingleObject(done, 10_000).0, 0, "the card did not finish in 10 s");
                let _ = windows::Win32::Foundation::CloseHandle(done);
                self.device.GetDeviceRemovedReason().unwrap();
                let mut at = std::ptr::null_mut();
                self.read_back.Map(0, None, Some(&mut at)).unwrap();
                let [from, to] = at.cast::<[u64; 2]>().read();
                self.read_back.Unmap(0, None);
                (to - from) as f64 * 1000.0 / self.queue.GetTimestampFrequency().unwrap() as f64
            }
        }

        fn median(&mut self, fill: &[(ID3D12Heap, ID3D12Resource)]) -> f64 {
            let mut times: Vec<f64> = (0..5).map(|_| self.dispatch(fill)).collect();
            times.sort_by(f64::total_cmp);
            times[times.len() / 2]
        }
    }

    pub(super) fn measure(zero: bool, raise: bool) {
        // SAFETY: calls on live objects of this function's own, each waited for before the next.
        unsafe {
            let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
            let adapter: IDXGIAdapter1 =
                factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).unwrap();
            let desc = crate::adapter_ids::desc(&adapter).unwrap();
            if desc.DedicatedVideoMemory < 2 << 30 || crate::host::on_wine() {
                eprintln!("skipped: no card with memory of its own on Windows");
                return;
            }
            let Some((stub, code)) = known_stub() else { return };
            // As in a run, on any vendor's card.
            let trial = raise.then(|| {
                hook().unwrap();
                Trial::start()
            });
            GET_PRIORITY.store(address(c"gdi32.dll", c"D3DKMTGetAllocationPriority").unwrap(), Ordering::Release);
            QUERY_STATISTICS.store(address(c"gdi32.dll", c"D3DKMTQueryStatistics").unwrap(), Ordering::Release);
            ZERO.store(zero, Ordering::Relaxed);
            match (zero, raise) {
                (true, true) => place_in_front(stub, &code, watching),
                (true, false) => place(stub, watching, &UNDER).unwrap(),
                _ => {}
            }

            let mut card = Card::new(&adapter);
            match trial {
                Some(trial) => trial.take(desc.AdapterLuid, &card.device),
                None => WATCH.adapter.store(packed(desc.AdapterLuid), Ordering::Relaxed),
            }
            let before = card.median(&[]);
            let mut fill: Vec<(ID3D12Heap, ID3D12Resource)> = Vec::new();
            let memory = card.memory();
            let heaps = (memory.Budget + (1 << 30)).saturating_sub(memory.CurrentUsage).div_ceil(HEAP).min(96);
            for _ in 0..heaps {
                let desc = D3D12_HEAP_DESC {
                    SizeInBytes: HEAP,
                    Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    Alignment: 0,
                    Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                };
                let mut heap: Option<ID3D12Heap> = None;
                card.device.CreateHeap(&desc, &mut heap).unwrap();
                let heap = heap.unwrap();
                crate::residency::set_heap(&card.device, &heap, Priority::Critical);
                let mut held: Option<ID3D12Resource> = None;
                let whole = buffer(HEAP, D3D12_RESOURCE_FLAG_NONE);
                card.device.CreatePlacedResource(&heap, 0, &whole, D3D12_RESOURCE_STATE_COMMON, None, &mut held).unwrap();
                fill.push((heap, held.unwrap()));
            }
            let full = card.median(&fill);
            let moved = moved_off().unwrap();
            fill.truncate(fill.len() - fill.len() / 4);
            std::thread::sleep(std::time::Duration::from_secs(1));
            let after = card.median(&fill);
            let moved_after = moved_off().unwrap();
            let made = priorities(true);
            println!(
                "vendor {:#06x}, the driver's own blocks {}, {}: dispatch {before:.1} ms before, \
                 {full:.1} ms on the full card ({} heaps of 256 MB), {after:.1} ms after a quarter of \
                 them went; card memory in the PC's memory by priority {} then, {} after; blocks {:?}",
                desc.VendorId,
                if zero { "asked for at priority 0" } else { "as the driver asks" },
                if raise { "with the detour" } else { "without the detour" },
                heaps,
                by_step(moved.map(|b| b >> 20), " MB"),
                by_step(moved_after.map(|b| b >> 20), " MB"),
                WATCH.sums.now(),
            );
            if zero {
                assert!(!made.is_empty(), "the driver asked for nothing of its own");
                let wanted = if raise { RENDER_TARGETS } else { 0 };
                assert!(made.iter().all(|&held| held == wanted), "{made:x?}");
            }
            if raise {
                assert_eq!((moved[0], moved_after[0]), (0, 0), "memory of the lowest step left the card");
            }
        }
    }
}
