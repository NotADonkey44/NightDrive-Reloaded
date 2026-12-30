//! Small host copies of `crate::shadow` placed on 4 KiB, where the driver
//! places buffers tightly.
//!
//! A copy of memory the GPU owns and a buffer object's copy
//! (`Shadow::owned_copy`, `Shadow::uploaded_copy`) are buffers of their
//! bytes on 64 KiB, because that is the step a buffer is placed on in a heap
//! and the least a committed one takes. Most of them are far smaller: the
//! author of the Heatwave fork counted 6,301 copies of 48 KiB and less alive
//! in a drive, 18.6 MB of title memory in 393 MB of the card's (8 GB). A
//! driver with tight alignment
//! (`D3D12_FEATURE_D3D12_TIGHT_ALIGNMENT`, with the Agility SDK the layer
//! ships) places a buffer made with `D3D12_RESOURCE_FLAG_USE_TIGHT_ALIGNMENT`
//! on far less. Placing small copies on 4 KiB where the driver can is that
//! fork's idea (cokko22, GPL-3.0-or-later); the allocator, the width kept
//! with each copy and the guard are written for this layer.
//!
//! **What is placed so.** A copy whose bytes and [`TAIL`] after them, on
//! [`STEP`], come to [`MOST`] at the most ([`width`]). The tail is what a
//! buffer view may reach past the title's last element
//! (`crate::descriptor::host` `VIEW_SLACK`), and with it a constant view's
//! 256 bytes and the dwords a checked load touches past a view's end: every
//! view that had its room in a buffer on 64 KiB has it here. Wider copies,
//! windows outside buffers and the alias pool's buffers go as before.
//!
//! **The width is the buffer's.** Such a buffer is shorter than its title
//! bytes on 64 KiB, and a view, a copy or a constant view reaching past it
//! loses the device. So the copy keeps the width its buffer was made with
//! (`Shadow::width`), and whatever goes past the title's last byte is
//! bounded by that or by the buffer's own description
//! (`Shadow::host_shape`), never by a width worked out from the length.
//!
//! **Heaps.** Of [`HEAP`] bytes of the card's memory, buffers only, made new
//! and so zeroed: a copy starts as zeros, as a committed one does. Copies are
//! placed from the first byte up, each place once; the last [`GUARD`] bytes
//! take none. A heap a copy no longer fits into is let go here; each copy
//! placed in it holds it (private data), so it goes with the last of them.
//!
//! **Why it has to be asked for.** The title binds a root view by its
//! address alone, and nothing bounds what a program reads through it. On
//! 64 KiB a read past a copy's bytes gives zeros to the end of those 64 KiB;
//! here it gives zeros for [`TAIL`] and then the next copy's bytes (or the
//! guard's zeros: it never leaves the heap where it did not before), and a
//! write goes there too. Those zeros cannot be kept for less than the 64 KiB
//! they are in, so with them nothing is saved. Nor is it known when a copy
//! is made that no root view will name it: any ask for the title buffer that
//! holds an address gets the one copy, and what the GPU wrote into it cannot
//! be moved to a wider buffer while lists that name it are recorded. So this
//! is on only where `LARP_TIGHT_COPIES` asks for it.
//!
//! **What heaps keep.** A copy that lives on keeps its heap, with the places
//! of copies gone before it. So a heap is made only while the heaps held,
//! with it, stay within twice the places alive and [`SLACK`]; past that a
//! copy goes the way it went before, on 64 KiB, until copies are let go.
//!
//! Heap creation is serialized, and the filling lock is not held across a
//! call to the host device: threads waiting for a new heap sleep on a
//! condition variable.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_BARRIER_LAYOUT_UNDEFINED, D3D12_FEATURE, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DESC1,
    D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_FLAGS,
    D3D12_RESOURCE_STATE_COMMON, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12Device, ID3D12Device10, ID3D12Heap,
    ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

/// The step a small copy is placed on, and its buffer's bytes are a
/// multiple of: a page, so its address is on 256 bytes as one placed on
/// 64 KiB is (a constant view's row, `crate::draw` `constants_row`).
pub(crate) const STEP: u64 = 4 << 10;
/// Bytes a small copy's buffer has past the title's at the least: what a
/// buffer view may reach past the title's last element.
pub(crate) const TAIL: u64 = crate::descriptor::host::VIEW_SLACK;
/// The widest buffer placed so. A wider one saves little of its 64 KiB.
pub(crate) const MOST: u64 = 48 << 10;
/// A heap's bytes: 240 copies of 4 KiB before the guard. Small, as a heap
/// stays while any of its copies does.
const HEAP: u64 = 1 << 20;
/// Bytes at a heap's end no copy is placed in: what a copy on 64 KiB had of
/// its own past its first byte at the most.
const GUARD: u64 = 64 << 10;
/// What the heaps held may hold past twice the places alive.
const SLACK: u64 = 16 << 20;
/// `D3D12_RESOURCE_FLAG_USE_TIGHT_ALIGNMENT`.
const TIGHT: D3D12_RESOURCE_FLAGS = D3D12_RESOURCE_FLAGS(0x400);
/// `D3D12_FEATURE_D3D12_TIGHT_ALIGNMENT`; its data is one
/// `D3D12_TIGHT_ALIGNMENT_TIER` (0: not supported, 1: buffers).
const FEATURE: D3D12_FEATURE = D3D12_FEATURE(54);

const _: () = assert!(STEP.is_power_of_two() && TAIL >= 256 && MOST % STEP == 0 && GUARD % STEP == 0);
const _: () = assert!(MOST + GUARD <= HEAP && GUARD >= (64 << 10) && MOST < (64 << 10));

/// The bytes of the buffer of a small copy of `len` bytes of title memory:
/// those and [`TAIL`], on [`STEP`]. `None` for a copy that is not placed so
/// (its buffer would pass [`MOST`]).
pub(crate) fn width(len: u64) -> Option<u64> {
    let width = len.checked_add(TAIL)?.checked_next_multiple_of(STEP)?;
    (width <= MOST).then_some(width)
}

/// Whether a driver that answers the feature with `tier`, and
/// `GetResourceAllocationInfo` for tight buffers of these widths with these
/// (width, bytes, alignment), places small copies as this module does: a
/// buffer on [`STEP`] at the least, in no more than its width.
fn sound(tier: u32, infos: &[(u64, u64, u64)]) -> bool {
    tier >= 1
        && infos.iter().all(|&(width, bytes, alignment)| {
            bytes != u64::MAX && bytes <= width && alignment != 0 && alignment <= STEP && STEP.is_multiple_of(alignment)
        })
}

/// A tight buffer of `width` bytes shaders may write, as both kinds of copy
/// are made.
fn desc(width: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: width.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS | TIGHT,
        ..Default::default()
    }
}

/// What `device` says of tight buffers: the feature's tier, and for the
/// narrowest and the widest buffer placed here (width, bytes, alignment).
/// `None` where it does not know the feature (an older runtime, Wine).
fn asked_of(device: &ID3D12Device) -> Option<(u32, [(u64, u64, u64); 2])> {
    let mut tier = 0u32;
    // SAFETY: the feature's data is one 32-bit tier, ours for the call.
    unsafe { device.CheckFeatureSupport(FEATURE, (&raw mut tier).cast(), size_of::<u32>() as u32) }.ok()?;
    if tier == 0 {
        // (The flag is an error to a driver without the feature.)
        return Some((0, [(0, u64::MAX, 0); 2]));
    }
    let infos = [STEP, MOST].map(|width| {
        // SAFETY: a plain query with a description of ours.
        let info = unsafe { device.GetResourceAllocationInfo(0, &[desc(width)]) };
        (width, info.SizeInBytes, info.Alignment)
    });
    Some((tier, infos))
}

/// Whether `device`'s driver places small copies on [`STEP`].
#[cfg(test)]
pub(crate) fn supported(device: &ID3D12Device) -> bool {
    asked_of(device).is_some_and(|(tier, infos)| sound(tier, &infos))
}

/// Whether `LARP_TIGHT_COPIES` asks for small copies on 4 KiB. Off unless it
/// does (the module's text says why). Read once.
fn wanted() -> bool {
    static WANTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WANTED.get_or_init(|| larp_core::switch::asked("LARP_TIGHT_COPIES") == Some(true))
}

/// Whether small copies, where they are [`wanted`], are placed on 4 KiB in
/// this process: the driver places buffers so. Asked and said once.
fn on(device: &ID3D12Device) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let driver = asked_of(device);
        let on = driver.is_some_and(|(tier, infos)| sound(tier, &infos));
        let (tier, alignment) = driver.map_or((0, 0), |(tier, infos)| (tier, infos[0].2));
        tracing::info!(
            on,
            tier,
            alignment,
            "host copies: small ones (up to {} KiB with their {} KiB of room) are placed on {} KiB, not 64, in heaps \
             of {} KiB they share, where the driver places buffers tightly (LARP_TIGHT_COPIES asks for it)",
            (MOST - TAIL) >> 10,
            TAIL >> 10,
            STEP >> 10,
            HEAP >> 10,
        );
        on
    })
}

/// The copies placed and alive: how many, their title bytes, their
/// buffers' bytes, what they took on 64 KiB each, and the heaps held for
/// them. Then since the start: copies placed, heaps made, copies sent the
/// old way for a place or a buffer refused, and of those for the heaps'
/// budget.
struct Counts {
    copies: AtomicU64,
    title: AtomicU64,
    used: AtomicU64,
    before: AtomicU64,
    held: AtomicU64,
    placed: AtomicU64,
    heaps: AtomicU64,
    refused: AtomicU64,
    over: AtomicU64,
}

impl Counts {
    const fn new() -> Self {
        Self {
            copies: AtomicU64::new(0),
            title: AtomicU64::new(0),
            used: AtomicU64::new(0),
            before: AtomicU64::new(0),
            held: AtomicU64::new(0),
            placed: AtomicU64::new(0),
            heaps: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            over: AtomicU64::new(0),
        }
    }
}

/// A heap's share of [`Counts::held`], given back when the last copy in it
/// and the heap's turn as the one filled are over.
struct Book {
    counts: &'static Counts,
    bytes: u64,
}

impl Drop for Book {
    fn drop(&mut self) {
        self.counts.held.fetch_sub(self.bytes, Relaxed);
    }
}

// One host device per process. Avoid reserving and abandoning a place
// on every copy if this runtime cannot track resource destruction.
static NO_NOTIFIER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A descriptor slot can keep the resource (and thus its heap) past the
/// shadow's retirement. Keep only the heap charge for that extra lifetime.
/// Without a notifier the caller falls back before publishing this buffer.
fn charge_through_resource(buffer: &ID3D12Resource, book: &Arc<Book>) -> Option<()> {
    use windows::Win32::Graphics::Direct3D::ID3DDestructionNotifier;

    /// # Safety
    /// The notifier calls this once with the owned Arc from registration.
    unsafe extern "system" fn released(data: *mut std::ffi::c_void) {
        // SAFETY: registration transfers one strong reference. Book holds
        // only process-lifetime counters and its drop takes no locks.
        drop(unsafe { Arc::from_raw(data.cast::<Book>()) });
    }

    let Ok(notifier) = buffer.cast::<ID3DDestructionNotifier>() else {
        NO_NOTIFIER.store(true, Relaxed);
        return None;
    };
    let data = Arc::into_raw(Arc::clone(book));
    // SAFETY: the buffer and notifier stay alive through registration.
    // On success the callback owns data until resource destruction.
    if unsafe { notifier.RegisterDestructionCallback(Some(released), data.cast()) }.is_err() {
        // SAFETY: no callback was registered, so this reference is ours.
        drop(unsafe { Arc::from_raw(data) });
        NO_NOTIFIER.store(true, Relaxed);
        return None;
    }
    Some(())
}

/// A copy's place: kept with the copy, it counts the copy as alive and its
/// heap as held until the copy is let go.
pub(crate) struct Placed {
    book: Arc<Book>,
    len: u64,
    width: u64,
}

impl Placed {
    fn new(book: &Arc<Book>, len: u64, width: u64) -> Self {
        let counts = book.counts;
        counts.copies.fetch_add(1, Relaxed);
        counts.title.fetch_add(len, Relaxed);
        counts.used.fetch_add(width, Relaxed);
        counts.before.fetch_add(on_64k(len), Relaxed);
        Placed { book: book.clone(), len, width }
    }
}

impl Drop for Placed {
    fn drop(&mut self) {
        let counts = self.book.counts;
        counts.copies.fetch_sub(1, Relaxed);
        counts.title.fetch_sub(self.len, Relaxed);
        counts.used.fetch_sub(self.width, Relaxed);
        counts.before.fetch_sub(on_64k(self.len), Relaxed);
    }
}

/// What a copy of `len` bytes took before: its bytes on 64 KiB.
fn on_64k(len: u64) -> u64 {
    len.max(1).next_multiple_of(64 << 10)
}

/// Where a buffer of `width` bytes goes in the heap filled up to `next`,
/// and where the next one goes after it; `None` where it does not fit
/// before the guard.
fn cut(next: u64, width: u64) -> Option<(u64, u64)> {
    let end = next.checked_add(width)?;
    (width != 0 && width.is_multiple_of(STEP) && end <= HEAP - GUARD).then_some((next, end))
}

/// Whether one more heap may be made for a buffer of `width` bytes, with
/// `used` bytes of buffers alive and `held` bytes of heaps held.
fn may_grow(used: u64, held: u64, width: u64) -> bool {
    held.saturating_add(HEAP) <= used.saturating_add(width).saturating_mul(2).saturating_add(SLACK)
}

/// The heap being filled.
struct Filling<H> {
    heap: H,
    next: u64,
    book: Arc<Book>,
}

struct State<H> {
    filling: Option<Filling<H>>,
    creating: bool,
}

/// The heaps small copies are placed in, of `H` (a host heap; a stand-in in
/// the tests).
struct Heaps<H> {
    state: Mutex<State<H>>,
    ready: Condvar,
    counts: &'static Counts,
}

impl<H: Clone> Heaps<H> {
    const fn new(counts: &'static Counts) -> Self {
        Self { state: Mutex::new(State { filling: None, creating: false }), ready: Condvar::new(), counts }
    }

    /// A place for a buffer of `width` bytes of a copy of `len`: a heap, the
    /// offset in it, never placed before, and what the copy keeps. One heap
    /// is made at a time, by `make`, with the lock let go. `None` where the
    /// heaps' budget or `make` gives none: the copy goes the old way.
    fn place(&self, len: u64, width: u64, make: impl FnOnce() -> Option<H>) -> Option<(H, u64, Placed)> {
        let mut make = Some(make);
        loop {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(f) = state.filling.as_mut()
                && let Some((at, end)) = cut(f.next, width)
            {
                f.next = end;
                return Some((f.heap.clone(), at, Placed::new(&f.book, len, width)));
            }
            if state.creating {
                drop(self.ready.wait(state).unwrap_or_else(|e| e.into_inner()));
                continue;
            }
            // The heap filled, if its copies are all gone, is held by
            // nothing but this turn: it does not count against a new one.
            let own = state.filling.as_ref().filter(|f| Arc::strong_count(&f.book) == 1).map_or(0, |f| f.book.bytes);
            let held = self.counts.held.load(Relaxed).saturating_sub(own);
            if !may_grow(self.counts.used.load(Relaxed), held, width) {
                self.counts.over.fetch_add(1, Relaxed);
                return None;
            }
            // This thread makes the heap. Waiters sleep without the lock; a
            // creation that fails wakes them to try for themselves.
            state.creating = true;
            drop(state);
            let creating = Creating { heaps: self, active: true };
            let make = make.take()?;
            let made = make().and_then(|heap| Some((heap, cut(0, width)?)));
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some((heap, (at, end))) = made else {
                creating.finish(&mut state);
                return None;
            };
            self.counts.heaps.fetch_add(1, Relaxed);
            self.counts.held.fetch_add(HEAP, Relaxed);
            let book = Arc::new(Book { counts: self.counts, bytes: HEAP });
            let placed = Placed::new(&book, len, width);
            let old = state.filling.replace(Filling { heap: heap.clone(), next: end, book });
            creating.finish(&mut state);
            drop(state);
            // The last reference to the heap before may go here: never
            // under the lock.
            drop(old);
            return Some((heap, at, placed));
        }
    }
}

struct Creating<'a, H> {
    heaps: &'a Heaps<H>,
    active: bool,
}

impl<H> Creating<'_, H> {
    fn finish(mut self, state: &mut State<H>) {
        state.creating = false;
        self.active = false;
        self.heaps.ready.notify_all();
    }
}

impl<H> Drop for Creating<'_, H> {
    fn drop(&mut self) {
        if self.active {
            self.heaps.state.lock().unwrap_or_else(|e| e.into_inner()).creating = false;
            self.heaps.ready.notify_all();
        }
    }
}

static COUNTS: Counts = Counts::new();
static HEAPS: Heaps<ID3D12Heap> = Heaps::new(&COUNTS);

/// What a small copy is made as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Title memory the GPU owns (`Shadow::owned_copy`): a buffer of the
    /// enhanced barriers, as `Host::owned_title_buffer` makes it.
    Owned,
    /// A buffer object's copy (`Shadow::uploaded_copy`): in the common
    /// state, as `Host::uav_buffer_from` makes it.
    Uploaded,
}

/// A small copy's buffer, placed on [`STEP`].
pub(crate) struct Tight {
    pub(crate) buffer: ID3D12Resource,
    /// The buffer's bytes: what the copy keeps (`Shadow::width`).
    pub(crate) width: u64,
    pub(crate) placed: Placed,
}

/// A tight buffer of `width` bytes at `at` in `heap`, of `kind`.
fn make_buffer(device: &ID3D12Device, heap: &ID3D12Heap, at: u64, width: u64, kind: Kind) -> Option<ID3D12Resource> {
    let plain = desc(width);
    let mut buffer: Option<ID3D12Resource> = None;
    let made = match kind {
        Kind::Owned => {
            let device = device.cast::<ID3D12Device10>().ok()?;
            let desc = D3D12_RESOURCE_DESC1 {
                Dimension: plain.Dimension,
                Width: plain.Width,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: plain.SampleDesc,
                Layout: plain.Layout,
                Flags: plain.Flags,
                ..Default::default()
            };
            // SAFETY: a plain buffer in a live heap, at a place nothing else lies in.
            unsafe { device.CreatePlacedResource2(heap, at, &desc, D3D12_BARRIER_LAYOUT_UNDEFINED, None, None, &mut buffer) }
        }
        // SAFETY: as above.
        Kind::Uploaded => unsafe {
            device.CreatePlacedResource(heap, at, &plain, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)
        },
    };
    match made {
        Ok(()) => buffer,
        Err(error) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(%error, at, width, ?kind, "host copies: a small copy could not be placed on 4 KiB: made as before (said once)")
            });
            None
        }
    }
}

/// [`copy`] on `device` in `heaps`, a heap made by `make_heap`.
fn copy_in(
    device: &ID3D12Device,
    heaps: &Heaps<ID3D12Heap>,
    len: u64,
    kind: Kind,
    make_heap: impl FnOnce() -> Option<ID3D12Heap>,
) -> Option<Tight> {
    let width = width(len)?;
    let made = heaps.place(len, width, make_heap).and_then(|(heap, at, placed)| {
        // (A buffer that cannot be made or made to hold its heap gives its
        // place up: `placed` goes, and the place is not used again.)
        let buffer = make_buffer(device, &heap, at, width, kind).filter(|buffer| crate::poolheap::hold(buffer, &heap))?;
        charge_through_resource(&buffer, &placed.book)?;
        Some(Tight { buffer, width, placed })
    });
    match &made {
        Some(_) => heaps.counts.placed.fetch_add(1, Relaxed),
        None => heaps.counts.refused.fetch_add(1, Relaxed),
    };
    made
}

/// The buffer of a copy of `len` bytes of title memory, of `kind`, placed
/// on 4 KiB in a heap shared with other small copies, new and zeroed.
/// `None` where it is not placed so (not [`wanted`], too wide, the driver
/// says no, the heaps' budget is full, the host refuses): the caller makes
/// it as before.
pub(crate) fn copy(len: u64, kind: Kind) -> Option<Tight> {
    if !wanted() || NO_NOTIFIER.load(Relaxed) {
        return None;
    }
    width(len)?;
    let host = crate::host::host()?;
    if !on(&host.device) {
        return None;
    }
    copy_in(&host.device, &HEAPS, len, kind, || {
        let heap = host.buffer_heap(crate::hostmem::Pool::Copies, HEAP)?;
        crate::host::name(&heap, || "small host copies on 4 KiB, a heap of them".to_owned());
        Some(heap)
    })
}

/// For the memory lines, once a small copy was placed: the copies placed
/// on 4 KiB that are alive, what they use and hold now, and what they took
/// on 64 KiB each.
pub(crate) fn line() -> Option<String> {
    line_of(&COUNTS)
}

fn line_of(counts: &Counts) -> Option<String> {
    let placed = counts.placed.load(Relaxed);
    if placed == 0 {
        return None;
    }
    let mb = |n: &AtomicU64| n.load(Relaxed) as f64 / 1_048_576.0;
    Some(format!(
        "  small host copies placed on 4 KiB: {} alive, {:.1} MB of title memory in buffers of {:.1} MB, in heaps of \
         {:.1} MB held; on 64 KiB each they took {:.1} MB; since the start {placed} placed, {} heaps made, {} sent \
         the old way ({} for the heaps' budget) (LARP_TIGHT_COPIES=1)",
        counts.copies.load(Relaxed),
        mb(&counts.title),
        mb(&counts.used),
        mb(&counts.held),
        mb(&counts.before),
        counts.heaps.load(Relaxed),
        counts.refused.load(Relaxed),
        counts.over.load(Relaxed),
    ))
}

/// Set for a test's own process: its host device is one of the Agility SDK in
/// the folder `TEST_TIGHT_COPIES_SDK` names, where that is set.
#[cfg(test)]
pub(crate) const TEST_SDK_HOST: &str = "TEST_TIGHT_COPIES_SDK_HOST";

/// The host device of such a process.
#[cfg(test)]
pub(crate) fn test_sdk_device() -> Option<ID3D12Device> {
    std::env::var_os(TEST_SDK_HOST)?;
    std::env::var_os("TEST_TIGHT_COPIES_SDK").filter(|folder| !folder.is_empty())?;
    tests::card::hardware().map(|(device, _)| device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const K4: u64 = 4 << 10;
    const K64: u64 = 64 << 10;

    fn counts() -> &'static Counts {
        Box::leak(Box::new(Counts::new()))
    }

    #[test]
    fn a_small_copys_buffer_is_its_bytes_and_a_views_slack_on_4_kib() {
        assert_eq!(width(0), Some(K4));
        assert_eq!(width(1), Some(2 * K4));
        assert_eq!(width(K4), Some(2 * K4));
        assert_eq!(width(K4 + 1), Some(3 * K4));
        // The widest: 44 KiB of title memory and the tail.
        assert_eq!(width(MOST - TAIL), Some(MOST));
        assert_eq!(width(MOST - TAIL + 1), None);
        assert_eq!(width(K64), None);
        assert_eq!(width(u64::MAX), None, "no overflow");
        assert_eq!(width(u64::MAX - TAIL), None, "no overflow");
        for len in [0, 1, 255, 4000, 4095, 4096, 4097, 12_000, 40_000, MOST - TAIL] {
            let width = width(len).expect("small");
            assert!(width.is_multiple_of(STEP) && width < K64, "{len}");
            // Room for a view's slack, a constant view's 256 bytes from the
            // last byte, and the three dwords of a checked load.
            assert!(width >= len + crate::descriptor::host::VIEW_SLACK, "{len}");
            assert!(width >= (len + 255).next_multiple_of(256), "{len}");
            // Never more than a step past what is needed.
            assert!(width < len + TAIL + STEP, "{len}");
        }
    }

    #[test]
    fn only_a_driver_that_places_on_4_kib_or_less_in_the_buffers_width_is_taken() {
        let fits = [(K4, K4, 128), (MOST, MOST, 128)];
        assert!(sound(1, &fits));
        assert!(sound(2, &fits));
        assert!(!sound(0, &fits), "the feature's tier says no");
        // What a driver without the feature answers for the flag.
        assert!(!sound(1, &[(K4, u64::MAX, K64)]));
        // Placed on 64 KiB after all, or in more than the width.
        assert!(!sound(1, &[(K4, K64, K64), (MOST, K64, K64)]));
        assert!(!sound(1, &[(K4, K4, K4), (MOST, MOST + 128, 128)]));
        assert!(!sound(1, &[(K4, K4, 0)]));
        assert!(!sound(1, &[(K4, K4, 3 << 10)]), "a step of ours is not on its alignment");
        assert!(sound(1, &[(K4, K4, K4), (MOST, MOST, 8)]));
    }

    #[test]
    fn copies_lie_side_by_side_on_4_kib_and_never_in_the_guard() {
        let heaps = Heaps::<usize>::new(counts());
        let made = AtomicUsize::new(0);
        let make = || Some(made.fetch_add(1, Ordering::Relaxed));
        let mut next = 0;
        for len in [1, 4096, 4097, 100, 30_000, 0, 0] {
            let width = width(len).unwrap();
            let (heap, at, placed) = heaps.place(len, width, make).expect("a place");
            assert_eq!((heap, at), (0, next), "{len}");
            assert!(at.is_multiple_of(STEP));
            next += width;
            std::mem::forget(placed);
        }
        // To the guard and no further: the next copy starts a heap.
        let mut last = next;
        while let Some((_, end)) = cut(last, 2 * K4) {
            let (heap, at, placed) = heaps.place(1, 2 * K4, make).expect("a place");
            assert_eq!((heap, at), (0, last));
            assert!(at + 2 * K4 <= HEAP - GUARD);
            // What a copy on 64 KiB had past its first byte is in the heap.
            assert!(at + K64 <= HEAP);
            last = end;
            std::mem::forget(placed);
        }
        assert_eq!(last, HEAP - GUARD);
        let (heap, at, placed) = heaps.place(1, 2 * K4, make).expect("a place in a new heap");
        assert_eq!((heap, at), (1, 0));
        std::mem::forget(placed);
        assert_eq!(made.load(Ordering::Relaxed), 2);
        assert_eq!(cut(0, MOST), Some((0, MOST)));
        assert_eq!(cut(HEAP - GUARD - MOST, MOST), Some((HEAP - GUARD - MOST, HEAP - GUARD)));
        assert_eq!(cut(HEAP - GUARD - MOST + K4, MOST), None);
        assert_eq!(cut(0, K4 + 1), None, "only whole steps");
        assert_eq!(cut(0, 0), None);
        assert_eq!(cut(u64::MAX - K4, 2 * K4), None, "no overflow");
    }

    #[test]
    fn a_place_is_used_once_and_a_heap_goes_with_its_last_copy() {
        let counts = counts();
        let heaps = Heaps::<Arc<()>>::new(counts);
        let first = Arc::new(());
        let (heap_a, at_a, a) = heaps.place(100, 2 * K4, || Some(first.clone())).expect("a place");
        let (heap_b, at_b, b) = heaps.place(5000, 3 * K4, || unreachable!("the heap has room")).expect("a place");
        assert!(Arc::ptr_eq(&heap_a, &heap_b));
        assert_eq!((at_a, at_b), (0, 2 * K4));
        let alive = |c: &Counts| {
            [&c.copies, &c.title, &c.used, &c.before, &c.held].map(|n| n.load(Relaxed))
        };
        assert_eq!(alive(counts), [2, 5100, 5 * K4, 2 * K64, HEAP]);
        // The first copy is retired: its place is not handed out again (it
        // is not zeroed any more), the next copy goes behind the second.
        drop((heap_a, a));
        assert_eq!(alive(counts), [1, 5000, 3 * K4, K64, HEAP]);
        let (heap_c, at_c, c) = heaps.place(100, 2 * K4, || unreachable!("the heap has room")).expect("a place");
        assert!(Arc::ptr_eq(&heap_b, &heap_c));
        assert_eq!(at_c, 5 * K4);
        drop((heap_b, heap_c, b, c));
        assert_eq!(alive(counts), [0, 0, 0, 0, HEAP], "the heap filled stays for the next copy");
        // A copy that no longer fits takes a new heap, and the old one,
        // with no copy left in it, goes: nothing but the test holds it.
        let filled = heaps.state.lock().unwrap().filling.as_ref().unwrap().next;
        heaps.state.lock().unwrap().filling.as_mut().unwrap().next = HEAP - GUARD;
        assert!(filled < HEAP - GUARD);
        let second = Arc::new(());
        let (heap_d, at_d, d) = heaps.place(1, 2 * K4, || Some(second.clone())).expect("a place");
        assert!(Arc::ptr_eq(&heap_d, &second));
        assert_eq!(at_d, 0, "a new heap's first place: zeroed");
        assert_eq!(Arc::strong_count(&first), 1, "the heap before was let go");
        assert_eq!(alive(counts), [1, 1, 2 * K4, K64, HEAP]);
        drop((heap_d, d));
        assert_eq!(counts.heaps.load(Relaxed), 2);
    }

    #[test]
    fn heaps_are_made_within_twice_the_places_alive_and_the_slack() {
        assert!(may_grow(0, 0, 2 * K4));
        assert!(may_grow(0, SLACK - HEAP, 2 * K4));
        assert!(!may_grow(0, SLACK, 0));
        assert!(may_grow(HEAP, SLACK + HEAP, 0));
        assert!(!may_grow(HEAP, SLACK + HEAP + 1, 0));
        assert!(!may_grow(0, u64::MAX, 0), "no overflow");
        assert!(may_grow(u64::MAX, u64::MAX - HEAP, K4), "no overflow");

        // Each heap keeps one copy alive and is otherwise empty: once the
        // heaps held pass the budget, a copy is sent the old way.
        let counts = counts();
        let heaps = Heaps::<usize>::new(counts);
        let mut kept = Vec::new();
        let mut made = 0;
        loop {
            let got = heaps.place(1, 2 * K4, || {
                made += 1;
                Some(made)
            });
            let Some((_, _, placed)) = got else { break };
            kept.push(placed);
            heaps.state.lock().unwrap().filling.as_mut().unwrap().next = HEAP - GUARD;
            assert!(made < 1000, "the budget never stopped the heaps");
        }
        let (used, held) = (counts.used.load(Relaxed), counts.held.load(Relaxed));
        assert_eq!(used, kept.len() as u64 * 2 * K4);
        assert!(held <= 2 * (used + 2 * K4) + SLACK, "{held} held for {used} used");
        assert!(held + HEAP > 2 * (used + 2 * K4) + SLACK);
        assert_eq!(counts.over.load(Relaxed), 1);
        // Copies let go make room in the budget again.
        kept.clear();
        assert_eq!(counts.held.load(Relaxed), HEAP, "only the heap filled is held");
        assert!(heaps.place(1, 2 * K4, || Some(0)).is_some());
    }

    #[test]
    fn a_heap_that_cannot_be_made_leaves_the_copy_to_the_old_way_and_the_next_tries_again() {
        let counts = counts();
        let heaps = Heaps::<usize>::new(counts);
        assert!(heaps.place(1, 2 * K4, || None).is_none());
        assert!(!heaps.state.lock().unwrap().creating);
        assert_eq!([&counts.copies, &counts.used, &counts.held, &counts.heaps].map(|n| n.load(Relaxed)), [0; 4]);
        let made = heaps.place(1, 2 * K4, || {
            // A heap is made with the lock let go.
            assert!(heaps.state.try_lock().is_ok());
            Some(7)
        });
        let (heap, at, _placed) = made.expect("a place");
        assert_eq!((heap, at), (7, 0));
    }

    #[test]
    fn threads_share_one_new_heap_and_no_place_is_given_twice() {
        const THREADS: usize = 8;
        const EACH: usize = 100;
        let heaps = Arc::new(Heaps::<usize>::new(counts()));
        let made = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(std::sync::Barrier::new(THREADS));
        let workers: Vec<_> = (0..THREADS)
            .map(|_| {
                let (heaps, made, start) = (heaps.clone(), made.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    (0..EACH)
                        .map(|_| {
                            let (heap, at, placed) = heaps
                                .place(1, 2 * K4, || Some(made.fetch_add(1, Ordering::Relaxed)))
                                .expect("a place");
                            std::mem::forget(placed);
                            (heap, at)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut places: Vec<_> = workers.into_iter().flat_map(|w| w.join().expect("a worker")).collect();
        places.sort_unstable();
        let per_heap = ((HEAP - GUARD) / (2 * K4)) as usize;
        let expected: Vec<_> =
            (0..THREADS * EACH).map(|i| (i / per_heap, (i % per_heap) as u64 * 2 * K4)).collect();
        assert_eq!(places, expected);
        assert_eq!(made.load(Ordering::Relaxed), (THREADS * EACH).div_ceil(per_heap));
    }

    #[test]
    fn the_line_says_what_the_copies_use_hold_and_took_before() {
        let counts = counts();
        assert_eq!(line_of(counts), None, "nothing placed: no line");
        let heaps = Heaps::<usize>::new(counts);
        let kept: Vec<_> = (0..104).map(|_| heaps.place(3000, 2 * K4, || Some(0)).expect("a place").2).collect();
        counts.placed.store(104, Relaxed);
        let line = line_of(counts).expect("a line");
        assert!(
            line.contains("104 alive, 0.3 MB of title memory in buffers of 0.8 MB, in heaps of 1.0 MB held; on 64 KiB each they took 6.5 MB")
                && line.contains("104 placed, 1 heaps made, 0 sent the old way (0 for the heaps' budget)"),
            "{line}"
        );
        drop(kept);
    }

    /// On the card, in a process of its own (it makes a device of its own,
    /// with the Agility SDK of `TEST_TIGHT_COPIES_SDK`'s folder where that
    /// is set, as `larp.exe` loads it: Windows' own runtime may not have
    /// the feature a driver has with it). Small copies of both kinds are
    /// placed, written whole and read back by a program through views at
    /// their ends: their last bytes are theirs, the bytes past a view's
    /// end are zeros, the place past the last copy and the guard are
    /// zeros, and the device lives. A report goes to the file
    /// `TEST_TIGHT_COPIES_REPORT` names. Passes with a note where there is
    /// no device or the driver does not place buffers tightly.
    #[test]
    fn small_copies_on_the_card_end_where_their_width_says() {
        const CHILD: &str = "TEST_TIGHT_COPIES_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let path = module_path!().split_once("::").unwrap().1;
            let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
                .args(["--exact", &format!("{path}::small_copies_on_the_card_end_where_their_width_says"), "--nocapture"])
                .env(CHILD, "1")
                .output()
                .expect("the test binary started again");
            let said = String::from_utf8_lossy(&out.stderr);
            let report: String = said.lines().filter(|l| l.starts_with("tight copies: ")).map(|l| format!("{l}\n")).collect();
            if let Some(file) = std::env::var_os("TEST_TIGHT_COPIES_REPORT") {
                std::fs::write(file, &report).expect("the report written");
            }
            assert!(out.status.success(), "{said}");
            assert!(report.contains("tight copies: done") || report.contains("tight copies: skipped"), "{said}");
            return;
        }
        card::run();
    }

    pub(super) mod card {
        use super::super::*;
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_UNKNOWN};
        use windows::Win32::Graphics::Dxgi::*;
        use windows::core::s;

        /// The first hardware adapter and its name.
        fn adapter() -> Option<(IDXGIAdapter1, String)> {
            // SAFETY: plain DXGI queries.
            unsafe {
                let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
                let skip = (DXGI_ADAPTER_FLAG_SOFTWARE.0 | DXGI_ADAPTER_FLAG_REMOTE.0) as u32;
                (0..).map_while(|i| factory.EnumAdapters1(i).ok()).find_map(|adapter| {
                    let desc = adapter.GetDesc1().ok()?;
                    let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
                    (desc.Flags & skip == 0).then(|| (adapter, String::from_utf16_lossy(&desc.Description[..end])))
                })
            }
        }

        /// A device on `adapter`: with the Agility SDK in the folder
        /// `TEST_TIGHT_COPIES_SDK` names (a device factory: no developer
        /// mode needed), else with the runtime this process has. `None`
        /// where that one makes no device on it (Wine lists adapters no
        /// Vulkan driver stands behind); with the SDK named that fails.
        fn device(adapter: &IDXGIAdapter1) -> Option<(ID3D12Device, String)> {
            let folder = std::env::var("TEST_TIGHT_COPIES_SDK").ok().filter(|f| !f.is_empty());
            if let Some(folder) = folder {
                let folder = if folder.ends_with(['\\', '/']) { folder } else { format!("{folder}\\") };
                let dll = std::fs::read(format!("{folder}D3D12Core.dll")).expect("the SDK folder's D3D12Core.dll");
                let version = larp_core::agility::agility_version(&dll).expect("an Agility SDK's D3D12Core.dll");
                let path = std::ffi::CString::new(folder.clone()).expect("a path");
                // SAFETY: plain creation; the path lives through the call.
                unsafe {
                    let mut config: Option<ID3D12SDKConfiguration1> = None;
                    D3D12GetInterface(&CLSID_D3D12SDKConfiguration, &mut config).expect("the SDK configuration");
                    let factory: ID3D12DeviceFactory = config
                        .expect("the SDK configuration")
                        .CreateDeviceFactory(version, windows::core::PCSTR(path.as_ptr().cast()))
                        .expect("a device factory of the SDK");
                    let mut device: Option<ID3D12Device> = None;
                    factory.CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a device of the SDK");
                    Some((device.expect("a device"), format!("Agility SDK {version} of {folder}")))
                }
            } else {
                let mut device: Option<ID3D12Device> = None;
                // SAFETY: plain creation.
                unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut device) }.ok()?;
                Some((device?, "this process's Direct3D 12 runtime".to_owned()))
            }
        }

        /// A device on the first hardware adapter ([`device`]), and what it is.
        pub(crate) fn hardware() -> Option<(ID3D12Device, String)> {
            let (adapter, name) = adapter()?;
            let (device, runtime) = device(&adapter)?;
            Some((device, format!("{name}, {runtime}")))
        }

        /// Reads 24 dwords from byte `first` on: through the view of the
        /// table, or (`rooted`) from the root view's address, which has no
        /// end the host knows.
        const SOURCE: &str = "ByteAddressBuffer copy : register(t0);\n\
            ByteAddressBuffer root : register(t1);\n\
            RWByteAddressBuffer result : register(u0);\n\
            cbuffer at : register(b0) { uint first; uint rooted; };\n\
            [numthreads(1, 1, 1)]\n\
            void main() {\n\
                for (uint k = 0; k < 24; k++) {\n\
                    uint value = copy.Load(first + 4 * k);\n\
                    if (rooted != 0) value = root.Load(first + 4 * k);\n\
                    result.Store(4 * k, value);\n\
                }\n\
            }\n";
        const READ: usize = 24;

        pub(super) fn run() {
            let Some((adapter, name)) = adapter() else {
                eprintln!("tight copies: skipped: no hardware adapter");
                return;
            };
            let Some((device, runtime)) = device(&adapter) else {
                eprintln!("tight copies: skipped: no Direct3D 12 device on {name}");
                return;
            };
            let device = &device;
            let asked = asked_of(device);
            eprintln!("tight copies: {name}, {runtime}: the driver says of tight buffers {asked:?} (tier, then width, bytes, alignment)");
            if !supported(device) {
                eprintln!("tight copies: skipped: this driver does not place buffers tightly with this runtime");
                return;
            }
            let plain = |heap: D3D12_HEAP_TYPE, bytes: u64, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES| {
                let desc = D3D12_RESOURCE_DESC { Flags: flags, Format: DXGI_FORMAT_UNKNOWN, Width: bytes, ..desc(bytes) };
                let props = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
                let mut made: Option<ID3D12Resource> = None;
                // SAFETY: plain creation of a buffer.
                unsafe { device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }
                    .expect("a buffer");
                made.expect("a buffer")
            };
            let made_heaps = std::cell::RefCell::new(Vec::<ID3D12Heap>::new());
            let make_heap = || {
                let desc = D3D12_HEAP_DESC {
                    SizeInBytes: HEAP,
                    Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    Alignment: 0,
                    Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                };
                let mut heap: Option<ID3D12Heap> = None;
                // SAFETY: plain creation.
                unsafe { device.CreateHeap(&desc, &mut heap) }.expect("a heap");
                made_heaps.borrow_mut().push(heap.clone().expect("a heap"));
                heap
            };
            let counts: &'static Counts = Box::leak(Box::new(Counts::new()));
            let heaps = Heaps::<ID3D12Heap>::new(counts);

            // Copies of both kinds, with the lengths at the edges of a step.
            let lens = [1u64, 100, 4000, 4095, 4096, 4097, 12_000, 40_000, MOST - TAIL];
            let copies: Vec<(u64, Kind, Tight)> = lens
                .iter()
                .enumerate()
                .map(|(i, &len)| {
                    let kind = if i % 2 == 0 { Kind::Owned } else { Kind::Uploaded };
                    (len, kind, copy_in(device, &heaps, len, kind, make_heap).expect("a small copy placed"))
                })
                .collect();
            // One more behind them that nothing writes: the bytes past the last copy.
            let fresh = copy_in(device, &heaps, 1, Kind::Owned, make_heap).expect("a small copy placed");
            assert_eq!(made_heaps.borrow().len(), 1, "one heap for them all");
            let heap = made_heaps.borrow()[0].clone();
            // SAFETY: live buffers.
            let at = |buffer: &ID3D12Resource| unsafe { buffer.GetGPUVirtualAddress() };
            let base = at(&copies[0].2.buffer);
            let mut next = base;
            for (len, kind, tight) in &copies {
                // SAFETY: a live buffer.
                let desc = unsafe { tight.buffer.GetDesc() };
                assert_eq!(Some(tight.width), width(*len), "{len}");
                assert_eq!(desc.Width, tight.width, "the width kept is the buffer's ({len}, {kind:?})");
                assert_eq!(at(&tight.buffer), next, "side by side ({len})");
                assert!(at(&tight.buffer).is_multiple_of(STEP));
                next += tight.width;
            }
            assert_eq!(at(&fresh.buffer), next);
            let total = next - base;
            assert!(total + fresh.width <= HEAP - GUARD);
            // A buffer over the guard, made by the test alone, to read it.
            let guard = make_buffer(device, &heap, HEAP - GUARD, MOST, Kind::Uploaded).expect("a buffer over the guard");
            assert_eq!(at(&guard), base + HEAP - GUARD);

            // Every byte of every copy written, to its buffer's last: each
            // dword says which copy and where.
            let dword = |copy: usize, k: u64| 0xC000_0000u32 | (copy as u32) << 16 | k as u32;
            let upload = plain(D3D12_HEAP_TYPE_UPLOAD, total, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
            // SAFETY: the upload buffer is mapped for its whole size while it is written.
            unsafe {
                let mut to = std::ptr::null_mut();
                upload.Map(0, None, Some(&mut to)).expect("mapped upload memory");
                let mut offset = 0;
                for (i, (.., tight)) in copies.iter().enumerate() {
                    for k in 0..tight.width / 4 {
                        to.cast::<u32>().add((offset / 4 + k) as usize).write(dword(i, k));
                    }
                    offset += tight.width;
                }
                upload.Unmap(0, None);
            }
            // SAFETY: plain creation on a live device.
            let (queue, allocator, list, fence) = unsafe {
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                    .expect("a queue");
                let allocator: ID3D12CommandAllocator =
                    device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("an allocator");
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).expect("a list");
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
                (queue, allocator, list, fence)
            };
            let mut sent = 0u64;
            // Runs the open list, waits for it and opens it again.
            let mut submit = || {
                sent += 1;
                // SAFETY: an open list of this queue's kind; everything it names lives past the wait.
                unsafe {
                    list.Close().expect("a closed list");
                    queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().expect("a list"))]);
                    queue.Signal(&fence, sent).expect("a signal");
                    let waited = std::time::Instant::now();
                    while fence.GetCompletedValue() < sent {
                        assert!(waited.elapsed().as_secs() < 30, "the card did not run the list");
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    device.GetDeviceRemovedReason().expect("a live device");
                    allocator.Reset().expect("the allocator again");
                    list.Reset(&allocator, None).expect("the list again");
                }
            };
            let mut offset = 0;
            for (.., tight) in &copies {
                // SAFETY: live buffers; the copy takes the write from the common state.
                unsafe { list.CopyBufferRegion(&tight.buffer, 0, &upload, offset, tight.width) };
                offset += tight.width;
            }
            submit();

            // The program, a view heap of one slot, its output and what is read back of it.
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
            let output = crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0);
            let first = D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 2 },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            };
            let rooted = crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 1);
            let root =
                crate::host::root_signature_from_params(device, &[table, output, first, rooted]).expect("a root signature");
            let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1")).expect("the program");
            // SAFETY: the description points at the live code and root signature through the call.
            let pipeline: ID3D12PipelineState = unsafe {
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
            }
            .expect("a pipeline");
            // SAFETY: plain creation.
            let views: ID3D12DescriptorHeap = unsafe {
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
            }
            .expect("a view heap");
            let result = plain(
                D3D12_HEAP_TYPE_DEFAULT,
                512,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COMMON,
            );
            let back = plain(D3D12_HEAP_TYPE_READBACK, 512, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
            // What a program reads of `buffer` through a raw view of its
            // dwords `[from, from + count)`, from the view's dword `first`
            // on; with `rooted`, from that dword of a root view at the
            // buffer's first byte.
            let mut read_how = |buffer: &ID3D12Resource, from: u64, count: u32, first: u32, rooted: bool| -> [u32; READ] {
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_SRV {
                            FirstElement: from,
                            NumElements: count,
                            StructureByteStride: 0,
                            Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                        },
                    },
                };
                // SAFETY: a live buffer and view heap; an open list; all of it lives past the wait.
                unsafe {
                    device.CreateShaderResourceView(buffer, Some(&desc), views.GetCPUDescriptorHandleForHeapStart());
                    list.SetDescriptorHeaps(&[Some(views.clone())]);
                    list.SetComputeRootSignature(&root);
                    list.SetPipelineState(&pipeline);
                    list.SetComputeRootDescriptorTable(0, views.GetGPUDescriptorHandleForHeapStart());
                    list.SetComputeRootUnorderedAccessView(1, result.GetGPUVirtualAddress());
                    list.SetComputeRoot32BitConstant(2, 4 * first, 0);
                    list.SetComputeRoot32BitConstant(2, u32::from(rooted), 1);
                    list.SetComputeRootShaderResourceView(3, buffer.GetGPUVirtualAddress());
                    list.Dispatch(1, 1, 1);
                }
                submit();
                // SAFETY: as above; the output is back in the common state.
                unsafe { list.CopyBufferRegion(&back, 0, &result, 0, 4 * READ as u64) };
                submit();
                let mut got = [0u32; READ];
                // SAFETY: the readback buffer holds that many dwords and is mapped while read.
                unsafe {
                    let mut from = std::ptr::null_mut();
                    back.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 4 * READ }), Some(&mut from)).expect("mapped readback memory");
                    std::ptr::copy_nonoverlapping(from.cast::<u32>(), got.as_mut_ptr(), READ);
                    back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
                }
                got
            };
            for (i, (len, kind, tight)) in copies.iter().enumerate() {
                let dwords = tight.width / 4;
                // A view of the whole buffer, read from 8 dwords before its
                // end: the buffer's last 8, then zeros for the 16 past it
                // (the next copy's bytes lie there, and are not read).
                let got = read_how(&tight.buffer, 0, dwords as u32, dwords as u32 - 8, false);
                let want: Vec<u32> = (0..READ as u64).map(|k| if k < 8 { dword(i, dwords - 8 + k) } else { 0 }).collect();
                assert_eq!(got.as_slice(), want.as_slice(), "the whole buffer's view of copy {i} ({len}, {kind:?})");
                // A view of the buffer's last 16 dwords alone, as a view at
                // the end of the title's buffer is made.
                let got = read_how(&tight.buffer, dwords - 16, 16, 8, false);
                assert_eq!(got.as_slice(), want.as_slice(), "the view at the end of copy {i} ({len}, {kind:?})");
            }
            eprintln!(
                "tight copies: {} copies of {} to {} bytes of both kinds, side by side in {} KiB: through views of the \
                 whole buffer and of its last 64 bytes a program read each buffer's last 8 dwords as written and \
                 zeros for the 16 dwords past the end",
                copies.len(),
                lens[0],
                lens[lens.len() - 1],
                total >> 10,
            );
            // A root view has no end: a program reading past a copy's last
            // byte through one reads what lies behind it in the heap (the
            // next copy's bytes; a driver that knows the buffer's end may
            // give zeros), and the device lives. From 8 dwords before the
            // end of each copy: its last 8, then the first 16 of the next.
            let mut behind = [0usize; 2];
            for (i, (len, kind, tight)) in copies.iter().enumerate() {
                let dwords = tight.width / 4;
                let got = read_how(&tight.buffer, 0, dwords as u32, dwords as u32 - 8, true);
                for (k, &value) in got.iter().enumerate() {
                    let k = k as u64;
                    if k < 8 {
                        assert_eq!(value, dword(i, dwords - 8 + k), "the root view of copy {i} ({len}, {kind:?}), dword {k}");
                    } else {
                        // (Behind the last copy written lies the one nothing wrote.)
                        let next = if i + 1 < copies.len() { dword(i + 1, k - 8) } else { 0 };
                        assert!(value == next || value == 0, "behind copy {i} ({len}, {kind:?}), dword {k}: {value:#x}");
                        if next != 0 {
                            behind[usize::from(value == 0)] += 1;
                        }
                    }
                }
            }
            // And from the last place a copy can have, 64 KiB on: the
            // guard, to the heap's last dword.
            let got = read_how(&guard, 0, (MOST / 4) as u32, (GUARD / 4) as u32 - READ as u32, true);
            assert_eq!(got, [0u32; READ], "the guard's last dwords through a root view");
            eprintln!(
                "tight copies: through root views, which have no end, a program read each copy's last 8 dwords as \
                 written and behind them {} dwords of the next copy in the heap and {} zeros where the next copy has \
                 bytes; the guard's last bytes read as zeros; the device lives",
                behind[0], behind[1],
            );
            // The place past the last copy written, and the guard: zeros,
            // whatever was written before them.
            for (what, buffer, width) in [("the place past the last copy", &fresh.buffer, fresh.width), ("the guard", &guard, MOST)] {
                for first in [0, width / 4 - 8] {
                    let got = read_how(buffer, 0, (width / 4) as u32, first as u32, false);
                    assert_eq!(got, [0u32; READ], "{what} from dword {first}");
                }
            }
            eprintln!("tight copies: the place past the last copy written and the heap's guard of {} KiB read as zeros", GUARD >> 10);

            // Retirement: the copies go, and the heap with the last of them
            // once it is no more the one filled; a copy made then lies in a
            // new heap, zeroed.
            let first_heap = heap.as_raw() as usize;
            drop((copies, fresh, guard, heap));
            assert_eq!([&counts.copies, &counts.used].map(|n| n.load(Relaxed)), [0, 0]);
            assert_eq!(counts.held.load(Relaxed), HEAP, "the heap filled is held for the next copy");
            let again = copy_in(device, &heaps, 1, Kind::Owned, make_heap).expect("a small copy placed");
            assert_eq!(made_heaps.borrow().len(), 1, "it has room: no new heap");
            assert_eq!(at(&again.buffer), next + 2 * STEP, "behind every place handed out before, never in one of them");
            let got = read_how(&again.buffer, 0, (again.width / 4) as u32, 0, false);
            assert_eq!(got, [0u32; READ], "a place never used before: zeros");
            // The heap filled to its guard: the next copy starts a new one.
            heaps.state.lock().unwrap().filling.as_mut().unwrap().next = HEAP - GUARD;
            let moved = copy_in(device, &heaps, 4097, Kind::Uploaded, make_heap).expect("a small copy placed");
            assert_eq!(made_heaps.borrow().len(), 2);
            assert_ne!(made_heaps.borrow()[1].as_raw() as usize, first_heap);
            let got = read_how(&moved.buffer, 0, (moved.width / 4) as u32, (moved.width / 4) as u32 - 8, false);
            assert_eq!(got, [0u32; READ], "a new heap's copy: zeros to its last byte");
            assert_eq!(counts.held.load(Relaxed), 2 * HEAP, "the first heap is held by the copy still in it");
            // As descriptor::host::keep does, retain the resource alone.
            let view = again.buffer.clone();
            drop(again);
            assert_eq!(counts.held.load(Relaxed), 2 * HEAP, "a descriptor still holds the old buffer");
            assert_eq!(counts.used.load(Relaxed), moved.width, "only one shadow is alive");
            drop(view);
            assert_eq!(counts.held.load(Relaxed), HEAP, "the last view released the old buffer");
            // SAFETY: a live device.
            unsafe { device.GetDeviceRemovedReason() }.expect("a live device");
            eprintln!("tight copies: after retirement no place was handed out twice, a new copy read as zeros, and the device lives");
            eprintln!("tight copies: done");
        }
    }
}
