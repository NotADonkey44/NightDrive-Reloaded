//! Size-class BLAS allocation and empty-heap reclamation, adapted from Darner cf993fcc (GPL-3.0-or-later).

use super::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use std::sync::atomic::AtomicUsize;

/// Its unit: a placed buffer's alignment.
const BLAS_HEAP_UNIT: u64 = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64;
/// Largest heap's size (class 3); smaller classes use 16 MiB heaps.
const BLAS_HEAP_MAX_BYTES: u64 = 32 << 20;
/// Units in the largest heap (also the bitmap's fixed backing length).
const BLAS_HEAP_MAX_UNITS: usize = (BLAS_HEAP_MAX_BYTES / BLAS_HEAP_UNIT) as usize;
/// A BLAS larger than this keeps a committed buffer.
const BLAS_HEAP_LARGEST: u64 = 16 << 20;
/// Size classes for placed BLAS buffers:
/// 0 = 1 unit (<= 64 KiB, 16 MiB heaps, zero external fragmentation),
/// 1 = 2..=8 units (128..=512 KiB, 16 MiB heaps),
/// 2 = 9..=32 units (576 KiB..=2 MiB, 16 MiB heaps),
/// 3 = 33..=256 units (> 2..=16 MiB, 32 MiB heaps).
const BLAS_HEAP_CLASSES: usize = 4;
/// Size in bytes of one heap in each class.
const BLAS_HEAP_CLASS_BYTES: [u64; BLAS_HEAP_CLASSES] = [16 << 20, 16 << 20, 16 << 20, 32 << 20];
/// Empty heaps kept per class before releasing extras back to D3D12.
const BLAS_HEAP_SPARE: usize = 1;

fn blas_heap_class(units: usize) -> usize {
    if units <= 1 {
        0
    } else if units <= 8 {
        1
    } else if units <= 32 {
        2
    } else {
        3
    }
}

fn blas_heap_class_units(class: usize) -> usize {
    (BLAS_HEAP_CLASS_BYTES[class] / BLAS_HEAP_UNIT) as usize
}

/// Placed BLAS buffers since the start: 0 placed, 1 committed (too large, or
/// the switch off, or a heap could not be made), 2 heaps live now,
/// 3 microseconds spent making BLAS buffers (both kinds), 4 units in use now,
/// 5 heaps released, 6 bytes held by live heaps now.
static BLAS_HEAP_STATS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// The first free run of `units` in a heap's bitmap (bit set: in use).
fn first_free_run(used: &[u64], units: usize) -> Option<usize> {
    if units == 1 {
        for (w, &word) in used.iter().enumerate() {
            if word != u64::MAX {
                return Some(w * 64 + (!word).trailing_zeros() as usize);
            }
        }
        return None;
    }
    let total = used.len() * 64;
    let mut run = 0usize;
    let mut i = 0usize;
    while i < total {
        let word = used[i / 64];
        if i.is_multiple_of(64) && word == u64::MAX {
            run = 0;
            i += 64;
            continue;
        }
        if i.is_multiple_of(64) && word == 0 {
            // The whole word is free: the run that began `run` units back
            // completes inside it if it needs 64 more or fewer.
            if run + 64 >= units {
                return Some(i - run);
            }
            run += 64;
            i += 64;
            continue;
        }
        if word & (1 << (i % 64)) == 0 {
            run += 1;
            if run == units {
                return Some(i + 1 - units);
            }
        } else {
            run = 0;
        }
        i += 1;
    }
    None
}

fn mark_units(used: &mut [u64], start: usize, units: usize, on: bool) {
    for u in start..start + units {
        let bit = 1u64 << (u % 64);
        if on {
            used[u / 64] |= bit;
        } else {
            used[u / 64] &= !bit;
        }
    }
}

struct HeapHandle(ID3D12Heap);

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for HeapHandle {}
// SAFETY: as above.
unsafe impl Sync for HeapHandle {}

struct BlasHeap<H> {
    heap: H,
    class: usize,
    cap_units: usize,
    /// Mirrors `used.1` (updated under `used`) so candidate selection skips
    /// full and draining heaps without taking each heap's lock.
    free_units: AtomicUsize,
    /// Bit set: the unit is in use (active prefix `..cap_units / 64`).
    /// With the free units' count.
    used: Mutex<([u64; BLAS_HEAP_MAX_UNITS / 64], usize)>,
}

impl<H> BlasHeap<H> {
    fn try_take(&self, units: usize, allow_empty: bool) -> Option<usize> {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        if used.1 < units || (!allow_empty && used.1 == self.cap_units) {
            return None;
        }
        let words = self.cap_units / 64;
        let start = first_free_run(&used.0[..words], units)?;
        mark_units(&mut used.0, start, units, true);
        used.1 -= units;
        self.free_units.store(used.1, Ordering::Release);
        Some(start)
    }

    /// Returns `units` starting at `start`; true when the heap is now empty.
    fn return_units(&self, start: usize, units: usize) -> bool {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        mark_units(&mut used.0, start, units, false);
        used.1 += units;
        let free = used.1;
        self.free_units.store(free, Ordering::Release);
        free == self.cap_units
    }
}

struct BlasHeapPool<H> {
    classes: [Vec<Arc<BlasHeap<H>>>; BLAS_HEAP_CLASSES],
}

impl<H> BlasHeapPool<H> {
    fn new() -> Self {
        Self { classes: std::array::from_fn(|_| Vec::new()) }
    }

    /// Takes a contiguous run of `units` from an existing heap in its class:
    /// fullest partially used heap first (smallest `free >= units`) so nearly
    /// full heaps pack to 100% while LRU-draining heaps finish emptying and
    /// can be released, falling back to an empty spare only when none fits.
    fn take_existing(&self, units: usize) -> Option<(Arc<BlasHeap<H>>, usize)> {
        let class = blas_heap_class(units);
        let heaps = &self.classes[class];
        let mut best: Option<(usize, usize)> = None;
        let mut spare: Option<usize> = None;
        for (idx, heap) in heaps.iter().enumerate() {
            let free = heap.free_units.load(Ordering::Acquire);
            if free == heap.cap_units {
                if spare.is_none() {
                    spare = Some(idx);
                }
                continue;
            }
            if free < units {
                continue;
            }
            if best.is_none_or(|(best_free, _)| free < best_free) {
                best = Some((free, idx));
            }
        }
        if let Some((_, best_idx)) = best {
            let heap = &heaps[best_idx];
            if let Some(start) = heap.try_take(units, false) {
                return Some((heap.clone(), start));
            }
            // The fullest heap was fragmented for a multi-unit run: try the
            // remaining partially used heaps in ascending order of free units.
            let mut rest: Vec<(usize, usize)> = heaps
                .iter()
                .enumerate()
                .filter_map(|(idx, h)| {
                    if idx == best_idx {
                        return None;
                    }
                    let free = h.free_units.load(Ordering::Acquire);
                    (free >= units && free < h.cap_units).then_some((free, idx))
                })
                .collect();
            rest.sort_unstable_by_key(|&(free, _)| free);
            for (_, idx) in rest {
                let heap = &heaps[idx];
                if let Some(start) = heap.try_take(units, false) {
                    return Some((heap.clone(), start));
                }
            }
        }
        if let Some(idx) = spare {
            let heap = &heaps[idx];
            if let Some(start) = heap.try_take(units, true) {
                return Some((heap.clone(), start));
            }
        }
        None
    }

    fn push_new(&mut self, heap: H, units: usize) -> (Arc<BlasHeap<H>>, usize) {
        let class = blas_heap_class(units);
        let cap_units = blas_heap_class_units(class);
        let free = cap_units - units;
        let mut used = ([0u64; BLAS_HEAP_MAX_UNITS / 64], free);
        mark_units(&mut used.0, 0, units, true);
        let heap = Arc::new(BlasHeap {
            heap,
            class,
            cap_units,
            free_units: AtomicUsize::new(free),
            used: Mutex::new(used),
        });
        self.classes[class].push(heap.clone());
        (heap, 0)
    }

    /// Removes empty heaps past [`BLAS_HEAP_SPARE`] in `class` and returns
    /// them so the caller can drop them outside the pool lock.
    fn release_empty(&mut self, class: usize) -> Vec<Arc<BlasHeap<H>>> {
        let mut kept_empty = 0usize;
        let mut released = Vec::new();
        self.classes[class].retain(|heap| {
            let is_empty = heap.used.lock().unwrap_or_else(|e| e.into_inner()).1 == heap.cap_units;
            if !is_empty {
                return true;
            }
            if kept_empty < BLAS_HEAP_SPARE {
                kept_empty += 1;
                true
            } else {
                released.push(heap.clone());
                false
            }
        });
        released
    }

    #[cfg(test)]
    fn heap_count(&self) -> usize {
        self.classes.iter().map(Vec::len).sum()
    }

    #[cfg(test)]
    fn class_heap_count(&self, class: usize) -> usize {
        self.classes[class].len()
    }

    #[cfg(test)]
    fn allocated_units(&self) -> usize {
        self.classes
            .iter()
            .enumerate()
            .map(|(c, v)| v.len() * blas_heap_class_units(c))
            .sum()
    }
}

fn blas_heaps() -> &'static Mutex<BlasHeapPool<HeapHandle>> {
    static HEAPS: OnceLock<Mutex<BlasHeapPool<HeapHandle>>> = OnceLock::new();
    HEAPS.get_or_init(|| Mutex::new(BlasHeapPool::new()))
}

fn release_empty_blas_heaps(class: usize) {
    let released = {
        let mut pool = blas_heaps().lock().unwrap_or_else(|e| e.into_inner());
        pool.release_empty(class)
    };
    if !released.is_empty() {
        let count = released.len() as u64;
        let bytes = count * BLAS_HEAP_CLASS_BYTES[class];
        BLAS_HEAP_STATS[2].fetch_sub(count, Ordering::Relaxed);
        BLAS_HEAP_STATS[5].fetch_add(count, Ordering::Relaxed);
        BLAS_HEAP_STATS[6].fetch_sub(bytes, Ordering::Relaxed);
        // Drop outside `blas_heaps()` so `ID3D12Heap::Release` does not stall
        // other threads placing BLAS buffers.
        drop(released);
    }
}

/// Gives a placed BLAS buffer's units back when the runtime releases it
/// (kept as the buffer's private data: released when the object goes).
struct SlotReturn {
    heap: Arc<BlasHeap<HeapHandle>>,
    start: usize,
    units: usize,
}

impl Drop for SlotReturn {
    fn drop(&mut self) {
        // Release `heap.used` before taking `blas_heaps()` so lock order stays
        // `blas_heaps -> heap.used`, matching `take_units`.
        let empty = self.heap.return_units(self.start, self.units);
        BLAS_HEAP_STATS[4].fetch_sub(self.units as u64, Ordering::Relaxed);
        if empty {
            release_empty_blas_heaps(self.heap.class);
        }
    }
}

/// A [`SlotReturn`] as a plain COM object (`IUnknown` only, written out so
/// that this crate needs no `windows-core` of its own: a new dependency
/// would change `Cargo.lock`, which is hashed into every shader cache).
#[repr(C)]
struct SlotReturnCom {
    vtable: *const windows::core::IUnknown_Vtbl,
    refs: std::sync::atomic::AtomicU32,
    slot: SlotReturn,
}

static SLOT_RETURN_VTABLE: windows::core::IUnknown_Vtbl = windows::core::IUnknown_Vtbl {
    QueryInterface: slot_return_query,
    AddRef: slot_return_add_ref,
    Release: slot_return_release,
};

unsafe extern "system" fn slot_return_query(
    this: *mut std::ffi::c_void,
    iid: *const windows::core::GUID,
    out: *mut *mut std::ffi::c_void,
) -> windows::core::HRESULT {
    if out.is_null() {
        return windows::core::HRESULT(0x8000_4003_u32 as i32); // E_POINTER
    }
    // SAFETY: the runtime passes a valid IID and out pointer.
    unsafe {
        if !iid.is_null() && *iid == <windows::core::IUnknown as Interface>::IID {
            slot_return_add_ref(this);
            *out = this;
            windows::core::HRESULT(0)
        } else {
            *out = std::ptr::null_mut();
            windows::core::HRESULT(0x8000_4002_u32 as i32) // E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn slot_return_add_ref(this: *mut std::ffi::c_void) -> u32 {
    // SAFETY: `this` is a live `SlotReturnCom` (one of ours).
    let com = unsafe { &*this.cast::<SlotReturnCom>() };
    com.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn slot_return_release(this: *mut std::ffi::c_void) -> u32 {
    // SAFETY: `this` is a live `SlotReturnCom` (one of ours).
    let left = unsafe { &*this.cast::<SlotReturnCom>() }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference: made by `Box::into_raw` in `slot_return`.
        drop(unsafe { Box::from_raw(this.cast::<SlotReturnCom>()) });
    }
    left
}

/// `slot` as an `IUnknown` holding the only reference.
fn slot_return(slot: SlotReturn) -> windows::core::IUnknown {
    let com = Box::into_raw(Box::new(SlotReturnCom {
        vtable: &SLOT_RETURN_VTABLE,
        refs: std::sync::atomic::AtomicU32::new(1),
        slot,
    }));
    // SAFETY: a COM object with one reference, which the `IUnknown` takes.
    unsafe { windows::core::IUnknown::from_raw(com.cast()) }
}

/// The private data GUID under which a placed BLAS buffer keeps its
/// [`SlotReturn`].
const SLOT_RETURN_GUID: windows::core::GUID = windows::core::GUID::from_u128(0x6d61_7262_4c41_5348_6561_7053_6c6f_7431);

/// A run of `units` in one of the heaps, a new heap made if none has one.
fn take_units(device: &ID3D12Device, units: usize) -> Option<(Arc<BlasHeap<HeapHandle>>, usize)> {
    {
        let pool = blas_heaps().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = pool.take_existing(units) {
            return Some(slot);
        }
    }
    // Create the heap outside `blas_heaps()` so `SlotReturn::drop` (which runs
    // under the D3D12 runtime's release path) can never invert lock order with
    // `CreateHeap`.
    let bytes = BLAS_HEAP_CLASS_BYTES[blas_heap_class(units)];
    let mut made: Option<ID3D12Heap> = None;
    // SAFETY: plain heap creation.
    unsafe {
        device.CreateHeap(
            &D3D12_HEAP_DESC {
                SizeInBytes: bytes,
                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                Alignment: 0,
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
            },
            &mut made,
        )
    }
    .ok()?;
    let heap = made?;
    let mut pool = blas_heaps().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(slot) = pool.take_existing(units) {
        // Another thread freed space or added a heap while `CreateHeap` ran;
        // drop the extra heap outside the pool lock.
        drop(pool);
        drop(heap);
        return Some(slot);
    }
    BLAS_HEAP_STATS[2].fetch_add(1, Ordering::Relaxed);
    BLAS_HEAP_STATS[6].fetch_add(bytes, Ordering::Relaxed);
    Some(pool.push_new(HeapHandle(heap), units))
}

pub(super) fn place_blas_buffer(device: &ID3D12Device, width: u64) -> Option<ID3D12Resource> {
    if width > BLAS_HEAP_LARGEST { return None; }
    let units = width.div_ceil(BLAS_HEAP_UNIT) as usize;
    let (heap, start) = take_units(device, units)?;
    // From here on the units go back when `ret` (or the buffer holding it) goes.
    BLAS_HEAP_STATS[4].fetch_add(units as u64, Ordering::Relaxed);
    let ret = slot_return(SlotReturn { heap: heap.clone(), start, units });
    let mut res: Option<ID3D12Resource> = None;
    // SAFETY: a buffer placed at a 64 KiB-aligned offset inside the heap
    // (`start + units <= heap.cap_units`), in units no other live buffer has.
    unsafe {
        device.CreatePlacedResource(
            &heap.heap.0,
            start as u64 * BLAS_HEAP_UNIT,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: width,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
            None,
            &mut res,
        )
    }
    .ok()?;
    let res = res?;
    // SAFETY: a plain call on a live object; the runtime holds `ret` until
    // the buffer goes, then releases it (its units go back).
    unsafe { res.SetPrivateDataInterface(&SLOT_RETURN_GUID, &ret) }.ok()?;
    BLAS_HEAP_STATS[0].fetch_add(1, Ordering::Relaxed);
    Some(res)
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blas_heaps_separate_small_and_large_size_classes() {
        assert_eq!(blas_heap_class(1), 0);
        assert_eq!(blas_heap_class(2), 1);
        assert_eq!(blas_heap_class(8), 1);
        assert_eq!(blas_heap_class(9), 2);
        assert_eq!(blas_heap_class(32), 2);
        assert_eq!(blas_heap_class(33), 3);
        assert_eq!(blas_heap_class(256), 3);

        let mut pool = BlasHeapPool::<usize>::new();
        let (h0, s0) = pool.push_new(0, 1);
        let (h1, s1) = pool.push_new(1, 4);
        let (h2, s2) = pool.push_new(2, 16);
        let (h3, s3) = pool.push_new(3, 64);
        assert_eq!((h0.heap, s0, h0.cap_units), (0, 0, 256));
        assert_eq!((h1.heap, s1, h1.cap_units), (1, 0, 256));
        assert_eq!((h2.heap, s2, h2.cap_units), (2, 0, 256));
        assert_eq!((h3.heap, s3, h3.cap_units), (3, 0, 512));
        for c in 0..BLAS_HEAP_CLASSES {
            assert_eq!(pool.class_heap_count(c), 1);
        }

        // Another 1-unit allocation shares class 0, never touching class 3.
        let (h0_b, s0_b) = pool.take_existing(1).expect("fits in class 0");
        assert_eq!((h0_b.heap, s0_b), (0, 1));
        assert_eq!(pool.heap_count(), 4);
    }

    #[test]
    fn blas_heaps_prefer_fullest_heap_so_draining_heaps_can_empty() {
        let mut pool = BlasHeapPool::<usize>::new();
        let alloc = |pool: &mut BlasHeapPool<usize>, next_id: &mut usize, units: usize| {
            if let Some(hit) = pool.take_existing(units) {
                hit
            } else {
                let id = *next_id;
                *next_id += 1;
                pool.push_new(id, units)
            }
        };
        let cap = blas_heap_class_units(1);
        let mut next_id = 0usize;
        // Fill heap 0 and heap 1 completely with 4-unit slots, then put one
        // slot in heap 2 as an empty-spare test below.
        let mut heap0_slots = Vec::new();
        for _ in 0..(cap / 4) {
            heap0_slots.push(alloc(&mut pool, &mut next_id, 4));
        }
        let mut heap1_slots = Vec::new();
        for _ in 0..(cap / 4) {
            heap1_slots.push(alloc(&mut pool, &mut next_id, 4));
        }
        let (h2, s2) = alloc(&mut pool, &mut next_id, 4);
        assert_eq!((h2.heap, s2), (2, 0));

        // Drain heap 2 completely: it stays as the single empty spare.
        assert!(h2.return_units(s2, 4));
        assert!(pool.release_empty(1).is_empty());

        // Drain most of heap 0 (simulating LRU eviction of an old area), while
        // freeing just one slot in heap 1 (so heap 1 is nearly full).
        for (h, s) in heap0_slots.drain(1..) {
            assert!(!h.return_units(s, 4));
        }
        let (h1, hole) = heap1_slots.pop().unwrap();
        assert!(!h1.return_units(hole, 4));

        // Fullest-fit must pick nearly-full heap 1 instead of refilling the
        // almost-empty heap 0 or dirtying the empty spare heap 2.
        let (packed, at) = alloc(&mut pool, &mut next_id, 4);
        assert_eq!((packed.heap, at), (1, hole));
        assert_eq!(h2.used.lock().unwrap().1, cap, "empty spare stayed clean");

        // Evicting the last entry in heap 0 empties it and releases one heap.
        let (h0, last) = heap0_slots.pop().unwrap();
        assert!(h0.return_units(last, 4));
        assert_eq!(pool.release_empty(1).len(), 1);
        assert_eq!(pool.class_heap_count(1), 2, "full heap 1 + one spare remain");
    }

    #[test]
    fn empty_blas_heaps_past_the_spare_are_released() {
        let mut pool = BlasHeapPool::<usize>::new();
        let mut next_id = 0usize;
        let mut live = Vec::new();
        // 6 blocks of 256 units = 3 full 32 MiB heaps in class 3.
        for _ in 0..6 {
            let slot = if let Some(hit) = pool.take_existing(256) {
                hit
            } else {
                let id = next_id;
                next_id += 1;
                pool.push_new(id, 256)
            };
            live.push(slot);
        }
        assert_eq!(pool.class_heap_count(3), 3);

        let mut released_total = 0usize;
        for (heap, start) in live {
            if heap.return_units(start, 256) {
                released_total += pool.release_empty(heap.class).len();
            }
        }
        assert_eq!(released_total, 3 - BLAS_HEAP_SPARE);
        assert_eq!(pool.class_heap_count(3), BLAS_HEAP_SPARE);
    }

    #[test]
    fn blas_heaps_bound_overhead_under_lru_driving_churn() {
        use std::collections::VecDeque;
        let mut pool = BlasHeapPool::<usize>::new();
        let mut next_id = 0usize;
        let mut released = 0usize;
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut next_u64 = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        // Mix FIFO-evicted transient BLASes (cars/areas left behind) with
        // long-lived static BLASes, matching `BlasLru` during a long drive.
        let mut transient = VecDeque::new();
        let mut static_live = Vec::new();
        let mut live_units = 0usize;
        let cap_units = 24 * 1024; // 1.5 GiB of live 64 KiB units
        let mut peak_alloc_units = 0usize;

        for step in 0..16_000usize {
            let r = next_u64() % 100;
            let units = if r < 55 {
                1
            } else if r < 85 {
                2 + (next_u64() as usize % 7)
            } else if r < 97 {
                9 + (next_u64() as usize % 24)
            } else {
                33 + (next_u64() as usize % 96)
            };
            let (heap, start) = if let Some(hit) = pool.take_existing(units) {
                hit
            } else {
                let id = next_id;
                next_id += 1;
                pool.push_new(id, units)
            };
            live_units += units;
            if step < 400 {
                static_live.push((heap, start, units));
            } else {
                transient.push_back((heap, start, units));
            }
            peak_alloc_units = peak_alloc_units.max(pool.allocated_units());

            while live_units > cap_units
                && let Some((h, s, u)) = transient.pop_front()
            {
                live_units -= u;
                if h.return_units(s, u) {
                    released += pool.release_empty(h.class).len();
                }
            }
        }
        let overhead_pct = ((peak_alloc_units - cap_units) as f64 / peak_alloc_units as f64) * 100.0;
        assert!(
            overhead_pct < 20.0,
            "peak heap overhead stayed well under main's ~35-40% (got {overhead_pct:.1}%: {peak_alloc_units} vs {cap_units} units, {released} released)"
        );
        assert!(released > 0, "empty heaps were actively released during LRU churn");

        let mut drained = 0usize;
        for (h, s, u) in transient.into_iter().chain(static_live) {
            if h.return_units(s, u) {
                drained += pool.release_empty(h.class).len();
            }
        }
        assert!(drained > 0, "remaining heaps were released on final drain");
        assert!(
            pool.heap_count() <= BLAS_HEAP_CLASSES * BLAS_HEAP_SPARE,
            "at most one spare heap per class remains (got {})",
            pool.heap_count()
        );
    }

}
