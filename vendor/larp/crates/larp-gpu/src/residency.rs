//! WDDM video-memory residency priorities (`ID3D12Device1::SetResidencyPriority`):
//! what Windows moves to the PC's memory last when the card is full.
//!
//! What Windows gives by itself (Microsoft's "Residency" page, "Default
//! priority algorithm"): `D3D12_RESIDENCY_PRIORITY_HIGH` for what is created
//! with the flags of a render target, a depth buffer or unordered access, with
//! its size in steps of 10 MB in the low 16 bits, which rank within the step;
//! `D3D12_RESIDENCY_PRIORITY_NORMAL` for everything else. A heap of buffers is
//! everything else, whatever is placed in it. A value between two steps counts
//! as the lower one in Windows' own statistics (`D3DKMTQueryStatistics`).
//!
//! The one order of the layer's memory, highest first ([`Priority`], [`value`]):
//!
//! 1. [`Priority::Critical`]: render targets, depth buffers and their twins, the
//!    alias pool's heaps, the surfaces of frame generation, sharpening and ray
//!    reconstruction.
//! 2. [`Priority::TitleHeap`]: the copy of the title's graphics heap
//!    (`crate::shadow`, fed), one heap of buffers that every frame's shaders read.
//! 3. [`Priority::Elevated`]: what shaders write otherwise (textures and buffers
//!    for unordered access) and the card's heaps of buffers.
//! 4. [`Priority::Normal`], left as Windows has it: textures that are only read and
//!    have memory of their own, and what we do not make: the memory the upscalers,
//!    frame generation and the driver keep, which every frame needs.
//! 5. [`Priority::Streamed`]: the heaps of streamed textures and the other textures the
//!    title only reads from its own memory, the interface's among them
//!    ([`streamed_first_for`]). Beside 4 they would be as good as what the upscaler keeps,
//!    and Windows takes either. Not where texture objects of the title's, which shaders
//!    may write, are cut from the same heaps.
//! 6. [`Priority::Low`]: upload, read-back and shared memory, which is the PC's
//!    already, and cold texture heaps ([`cold_heaps`]).
//!
//! 1 to 3 are all in the step `HIGH`: the low 16 bits hold the rank, and under
//! it the size as Windows counts it. So none of them is under what Windows would
//! give it, and none reaches `D3D12_RESIDENCY_PRIORITY_MAXIMUM`, which is not
//! guaranteed on all systems. 5 and 6 are in the step `LOW`, ranked the same way.
//!
//! Note: D3D12 requires `SetResidencyPriority` to be called on committed
//! resources or on the owning `ID3D12Heap` (never on placed resources).
//!
//! Enabled by default only when the effective DXGI local-memory budget is at
//! least 7 GiB (Night Drive #6086). Set `LARP_RESIDENCY_PRIORITY` to an on
//! word (`1`, `on`, `true`, `yes`) to force it on, or an off word (`0`, `off`,
//! `false`, `no`) to force it off and leave everything as Windows has it, for
//! A/B testing; any other non-empty value warns and leaves the budget default
//! in effect.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::atomic::AtomicU64;

use windows::Win32::Foundation::{E_NOINTERFACE, E_NOTIMPL};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESIDENCY_PRIORITY, D3D12_RESIDENCY_PRIORITY_HIGH, D3D12_RESIDENCY_PRIORITY_LOW,
    D3D12_RESIDENCY_PRIORITY_NORMAL, ID3D12Device, ID3D12Device1, ID3D12Heap, ID3D12Pageable,
    ID3D12Resource,
};
use windows::core::Interface;

/// The bits of a priority under its step that hold the size.
const SIZE_BITS: u32 = 0x3fff;
/// The place of [`Priority::Streamed`] within the step `LOW`, over the cold heaps'.
const STREAMED_RANK: i32 = 0x8000;
/// The bytes of one step of size. Windows counts in "10 MB"; the smaller
/// reading of that never ranks a resource under Windows' own value.
const SIZE_STEP: u64 = 10_000_000;

/// Residency tier for a committed resource or `ID3D12Heap`, as the module's order has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Priority {
    /// Render targets, depth-stencil buffers and frame-gen/sharpening surfaces.
    Critical,
    /// The copy of the title's graphics heap.
    TitleHeap,
    /// Shader-writable UAV textures and card UAV buffers, card-local buffer
    /// heaps, and CPU-visible VRAM buffers.
    Elevated,
    /// Standard WDDM default residency priority (`D3D12_RESIDENCY_PRIORITY_NORMAL`),
    /// used when restoring a previously demoted cold texture heap back to active use.
    Normal,
    /// The heaps of streamed textures: over the cold ones of them, in the step `LOW`.
    Streamed,
    /// System-memory upload, read-back, and shared staging allocations, and
    /// cold texture heaps demoted under VRAM pressure (`D3D12_RESIDENCY_PRIORITY_LOW`).
    Low,
}

impl Priority {
    /// The step of D3D12's this tier is in.
    #[inline]
    pub(crate) const fn raw(self) -> D3D12_RESIDENCY_PRIORITY {
        match self {
            Self::Critical | Self::TitleHeap | Self::Elevated => D3D12_RESIDENCY_PRIORITY_HIGH,
            Self::Normal => D3D12_RESIDENCY_PRIORITY_NORMAL,
            Self::Streamed | Self::Low => D3D12_RESIDENCY_PRIORITY_LOW,
        }
    }

    /// The tier's place within the step `HIGH`, over [`SIZE_BITS`]. None for a tier of another step.
    const fn rank(self) -> Option<u32> {
        match self {
            Self::Critical => Some(0x8000),
            Self::TitleHeap => Some(0x4000),
            Self::Elevated => Some(0),
            Self::Normal | Self::Streamed | Self::Low => None,
        }
    }

    #[cfg(test)]
    #[inline]
    const fn bucket(self) -> usize {
        match self {
            Self::Critical => 0,
            Self::Elevated => 1,
            Self::Low => 2,
            Self::Normal => 4,
            Self::TitleHeap => 5,
            Self::Streamed => 6,
        }
    }
}

/// The priority of `bytes` of memory of the tier `priority`: its step, and within
/// `HIGH` its rank and then its size, the larger the higher, as Windows does it.
const fn value(priority: Priority, bytes: u64) -> D3D12_RESIDENCY_PRIORITY {
    let step = priority.raw();
    if matches!(priority, Priority::Streamed) {
        return D3D12_RESIDENCY_PRIORITY(step.0 | STREAMED_RANK);
    }
    let Some(rank) = priority.rank() else { return step };
    let steps = bytes / SIZE_STEP;
    let size = if steps < SIZE_BITS as u64 { steps as u32 } else { SIZE_BITS };
    D3D12_RESIDENCY_PRIORITY(step.0 | (rank | size) as i32)
}

/// Applied residency priority calls by tier (`[Critical, Elevated, Low, failures, Normal, TitleHeap, Streamed]`).
#[cfg(test)]
static COUNTS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

#[cfg(test)]
thread_local! {
    /// The value this thread set last.
    pub(crate) static LAST_SET: std::cell::Cell<Option<D3D12_RESIDENCY_PRIORITY>> = const { std::cell::Cell::new(None) };
}

/// Cleared once if the runtime reports `ID3D12Device1` / `SetResidencyPriority` unsupported.
static SUPPORTED: AtomicBool = AtomicBool::new(true);

fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| {
            v != "0"
                && !v.eq_ignore_ascii_case("off")
                && !v.eq_ignore_ascii_case("false")
                && !v.eq_ignore_ascii_case("no")
        })
}

const MIN_DEFAULT_LOCAL_BUDGET_BYTES: u64 = 7 << 30;

/// The explicit `LARP_RESIDENCY_PRIORITY` override, read once through
/// the shared three-state switch parser (`larp_core::switch::asked`):
/// on/off words are `Some`, unset/empty/unknown (a typo included) and
/// non-text values are `None`, so the budget default stays in effect
/// rather than an unrecognized word forcing residency on below the
/// gate. Cached here because `enabled` may be asked before the host
/// (and the budget) exists, and the shared reader warns per call.
fn residency_override() -> Option<bool> {
    static OVERRIDE: OnceLock<Option<bool>> = OnceLock::new();
    *OVERRIDE.get_or_init(|| larp_core::switch::asked("LARP_RESIDENCY_PRIORITY"))
}

fn default_enabled_for_local_budget(budget: Option<u64>) -> bool {
    budget.is_some_and(|budget| budget >= MIN_DEFAULT_LOCAL_BUDGET_BYTES)
}

fn enabled_for_local_budget(budget: Option<u64>, override_setting: Option<bool>) -> bool {
    override_setting.unwrap_or_else(|| default_enabled_for_local_budget(budget))
}

/// Whether WDDM residency priority tagging is active. The default uses the
/// effective DXGI local budget (including `--card-budget`), not nominal VRAM.
#[inline]
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if let Some(on) = ON.get() {
        return *on;
    }
    let override_setting = residency_override();
    // Do not cache a pre-host answer: the budget is not available until the
    // D3D12 host is published. Unknown budget defaults conservatively to off.
    if crate::host::host_if_initialized().is_none() {
        return override_setting.unwrap_or(false);
    }
    let budget = crate::cardmem::residency_budget();
    let on = enabled_for_local_budget(budget, override_setting);
    *ON.get_or_init(|| {
        tracing::info!(
            on,
            local_budget_mib = ?budget.map(|bytes| bytes >> 20),
            override_setting = ?override_setting,
            "residency: WDDM tiered residency priorities (LARP_RESIDENCY_PRIORITY)"
        );
        on
    })
}

fn flag_opt_in(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_some_and(|v| {
            v == "1"
                || v.eq_ignore_ascii_case("on")
                || v.eq_ignore_ascii_case("true")
                || v.eq_ignore_ascii_case("yes")
        })
}

/// Whether completely cold texture heaps may be softly demoted to
/// [`Priority::Low`] under VRAM pressure (85% engage / 80% release) and
/// restored to [`Priority::Normal`] on reuse (`LARP_RESIDENCY_COLD_HEAPS`,
/// opt-in, default off; requires `LARP_RESIDENCY_PRIORITY` on).
pub(crate) fn cold_heaps() -> bool {
    // Only the env flag is cached: `enabled()` is asked each time, so a
    // call made before the host (and its budget) exists cannot latch the
    // demotion off for the rest of the run.
    static FLAG: OnceLock<bool> = OnceLock::new();
    enabled()
        && *FLAG.get_or_init(|| {
            let flag = flag_opt_in(std::env::var_os("LARP_RESIDENCY_COLD_HEAPS").as_deref());
            tracing::info!(flag, "residency: cold texture heap demotion (LARP_RESIDENCY_COLD_HEAPS)");
            flag
        })
}

/// Cards of the 8 GB class report a little under 8 GiB; under this are the 6 GB ones.
const STREAMED_FIRST_FROM: u64 = 7 << 30;

/// Whether the heaps of streamed textures are the first memory to leave a full card
/// ([`Priority::Streamed`], `LARP_RESIDENCY_STREAMED_FIRST`; needs `LARP_RESIDENCY_PRIORITY` on),
/// for a card with `card` bytes of its own (0: not known). By default on cards of 8 GB and more:
/// on 6 GB ranking the targets over all else has been seen to leave Windows too little to move,
/// and this would take more from the same textures. On Windows only by default (`wine`: vkd3d-proton
/// hands a priority to the driver, for which nothing of this was measured).
///
/// Never where the heaps are `mixed`: with `LARP_TITLE_TEXTURES_IN_HEAPS` they also hold texture
/// objects of the title's. Keep the ordinary priority for the whole shared heap.
///
/// Beer measured it on a card of 12 GB asked for more than it has: DLSS's own memory was moved
/// to the PC's, and a frame took 764 ms instead of 50 at 3440x1440, 280 instead of 48 at 4K.
pub(crate) fn streamed_first_for(tiers: bool, asked: Option<bool>, card: u64, wine: bool, mixed: bool) -> bool {
    tiers && !mixed && asked.unwrap_or(!wine && card >= STREAMED_FIRST_FROM)
}

/// The priority the texture heaps are made with, as the shim takes it (0: left alone).
pub(crate) fn of_heaps_made(streamed_first: bool) -> i32 {
    if streamed_first { value(Priority::Streamed, 0).0 } else { 0 }
}

/// [`streamed_first_for`] this run, settled as the texture heaps' allocator is made.
static STREAMED_FIRST: OnceLock<bool> = OnceLock::new();

/// The priority the streamed textures' heaps are made with on `host`'s card (0: left alone).
pub(crate) fn of_streamed_heaps(host: &crate::host::Host) -> i32 {
    let on = *STREAMED_FIRST.get_or_init(|| {
        let asked = larp_core::switch::asked("LARP_RESIDENCY_STREAMED_FIRST");
        // D3D12 Memory Allocator sets the priority of the heaps it makes and tells nobody how that
        // went, so whether there is anything to ask is found out here.
        let tiers = enabled() && SUPPORTED.load(Ordering::Relaxed) && host.device.cast::<ID3D12Device1>().is_ok();
        let mixed = crate::texheap::title_textures_in_heaps(&host.device);
        let card = crate::cardmem::known_card_memory(host);
        let on = streamed_first_for(tiers, asked, card, crate::host::on_wine(), mixed);
        tracing::info!(
            on,
            tiers,
            mixed,
            "residency: streamed textures are asked to leave a full card first (LARP_RESIDENCY_STREAMED_FIRST)"
        );
        on
    });
    of_heaps_made(on)
}

/// What a texture heap in use has: [`of_streamed_heaps`]'s tier, or Windows' own.
pub(crate) fn warm_heap() -> Priority {
    if STREAMED_FIRST.get() == Some(&true) { Priority::Streamed } else { Priority::Normal }
}

/// Whether the shared alias pool's heaps (`crate::poolheap`, on the cards
/// `crate::cardmem::share_pool` names) are tagged [`Priority::Critical`], as the committed
/// render targets and depth buffers they stand for are
/// (`LARP_RESIDENCY_ALIAS_POOL`, default on, `0` turns it off; needs
/// `LARP_RESIDENCY_PRIORITY` on).
///
/// Left at the default priority, that heap (about 0.5 GiB of every pass's
/// targets) ranks under the card buffer heaps and is what the system moves
/// to the PC's memory when a new heap needs room: a kernel trace of a run
/// on a card of 8 GB (issue #3789) shows a 512 MiB heap of aliased placed
/// resources at the default class moved off the card for two new 128 MiB
/// heaps of the high class, 22 failed moves back, and the wait for the card
/// at 90 to 128 ms a frame from then on. On by default since a run on a
/// card of 8 GB (issue #4650) compared the two: without it 25.9 fps fell to
/// 7.7 with the wait for the card at 98 ms, with it 26.5 fps fell only to
/// 18 to 20 with the wait at 3 to 15 ms.
pub(crate) fn alias_pool() -> bool {
    // Only the env flag is cached: `enabled()` is asked each time, so a
    // call made before the host (and its budget) exists cannot latch the
    // pool off for the rest of the run.
    static FLAG: OnceLock<bool> = OnceLock::new();
    enabled()
        && *FLAG.get_or_init(|| {
            let flag = flag_on(std::env::var_os("LARP_RESIDENCY_ALIAS_POOL").as_deref());
            tracing::info!(flag, "residency: the shared alias pool's heaps at the render targets' priority (LARP_RESIDENCY_ALIAS_POOL)");
            flag
        })
}

/// Classifies a committed texture's `D3D12_RESOURCE_FLAGS` bitmask into a
/// residency tier, or `None` to leave read-only/streamed textures at WDDM's
/// default `NORMAL` priority.
///
/// Bit definitions match `D3D12_RESOURCE_FLAGS`:
/// `0x1` = `ALLOW_RENDER_TARGET`, `0x2` = `ALLOW_DEPTH_STENCIL`,
/// `0x4` = `ALLOW_UNORDERED_ACCESS`.
#[inline]
pub(crate) const fn for_texture_flags(flags: u32) -> Option<Priority> {
    const ALLOW_RENDER_TARGET: u32 = 1;
    const ALLOW_DEPTH_STENCIL: u32 = 2;
    const ALLOW_UNORDERED_ACCESS: u32 = 4;
    if flags & (ALLOW_RENDER_TARGET | ALLOW_DEPTH_STENCIL) != 0 {
        Some(Priority::Critical)
    } else if flags & ALLOW_UNORDERED_ACCESS != 0 {
        Some(Priority::Elevated)
    } else {
        None
    }
}

/// Sets the WDDM residency priority of a **committed** `ID3D12Resource`.
///
/// Must not be called on placed resources (call [`set_heap`] on their owning
/// `ID3D12Heap` instead).
pub(crate) fn set_resource(device: &ID3D12Device, resource: &ID3D12Resource, priority: Priority) {
    if !enabled() || !SUPPORTED.load(Ordering::Relaxed) {
        return;
    }
    // Asked for only where it counts: a size that cannot be told counts as none.
    let bytes = priority.rank().map_or(0, |_| {
        // SAFETY: plain queries on a live resource and its device.
        let bytes = unsafe { device.GetResourceAllocationInfo(0, &[resource.GetDesc()]) }.SizeInBytes;
        if bytes == u64::MAX { 0 } else { bytes }
    });
    if let Ok(pageable) = resource.cast::<ID3D12Pageable>() {
        set_pageable(device, &pageable, priority, bytes);
    }
}

/// Sets the WDDM residency priority of an `ID3D12Heap` (covering all resources
/// placed inside it).
pub(crate) fn set_heap(device: &ID3D12Device, heap: &ID3D12Heap, priority: Priority) {
    if !enabled() || !SUPPORTED.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: a plain query on a live heap.
    let bytes = unsafe { heap.GetDesc() }.SizeInBytes;
    if let Ok(pageable) = heap.cast::<ID3D12Pageable>() {
        set_pageable(device, &pageable, priority, bytes);
    }
}

fn set_pageable(device: &ID3D12Device, pageable: &ID3D12Pageable, priority: Priority, bytes: u64) {
    let Ok(device1) = device.cast::<ID3D12Device1>() else {
        if SUPPORTED.swap(false, Ordering::Relaxed) {
            tracing::info!("residency: ID3D12Device1 unavailable; leaving default residency priorities");
        }
        return;
    };
    let objects = [Some(pageable.clone())];
    let priorities = [value(priority, bytes)];
    // SAFETY: `objects` and `priorities` are valid 1-element arrays backed by a live pageable.
    let result = unsafe { device1.SetResidencyPriority(1, objects.as_ptr(), priorities.as_ptr()) };
    match result {
        Ok(()) => {
            #[cfg(test)]
            {
                COUNTS[priority.bucket()].fetch_add(1, Ordering::Relaxed);
                LAST_SET.set(Some(priorities[0]));
            }
        }
        Err(e) if e.code() == E_NOTIMPL || e.code() == E_NOINTERFACE => {
            if SUPPORTED.swap(false, Ordering::Relaxed) {
                tracing::info!(error = %e, "residency: SetResidencyPriority unsupported; leaving default priorities");
            }
        }
        Err(e) => {
            #[cfg(test)]
            COUNTS[3].fetch_add(1, Ordering::Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::debug!(error = %e, ?priority, "residency: SetResidencyPriority failed (said once)");
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn counts() -> [u64; 5] {
    [
        COUNTS[0].load(Ordering::Relaxed),
        COUNTS[1].load(Ordering::Relaxed),
        COUNTS[2].load(Ordering::Relaxed),
        COUNTS[3].load(Ordering::Relaxed),
        COUNTS[5].load(Ordering::Relaxed),
    ]
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES,
        D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESIDENCY_PRIORITY_HIGH,
        D3D12_RESIDENCY_PRIORITY_LOW, D3D12_RESIDENCY_PRIORITY_MAXIMUM, D3D12_RESIDENCY_PRIORITY_MINIMUM,
        D3D12_RESIDENCY_PRIORITY_NORMAL, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12CreateDevice, ID3D12Device,
        ID3D12Heap, ID3D12Pageable, ID3D12Resource,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    use windows::core::Interface;
    use super::{
        LAST_SET, Priority, counts, enabled_for_local_budget, flag_on, for_texture_flags, set_heap, set_pageable, set_resource, streamed_first_for, value,
    };

    #[test]
    fn env_flag_parses_explicit_overrides_and_empty_means_default() {
        // Through the shared three-state reader (`asked_in`): on/off
        // words are explicit, unset/empty/unknown are the budget default.
        let setting = |v: Option<&str>| {
            larp_core::switch::asked_in("LARP_RESIDENCY_PRIORITY", v.map(OsStr::new))
        };
        assert_eq!(setting(None), None);
        assert_eq!(setting(Some("")), None);
        assert_eq!(setting(Some("  ")), None);
        assert_eq!(setting(Some("1")), Some(true));
        assert_eq!(setting(Some("on")), Some(true));
        assert_eq!(setting(Some("true")), Some(true));
        assert_eq!(setting(Some("\"off\"")), Some(false));
        for off in ["0", "off", "OFF", "false", "FALSE", "no", "NO", " 0 ", "off\r\n", "\tfalse "] {
            assert_eq!(setting(Some(off)), Some(false), "{off:?} should disable residency priorities");
        }
        // An unrecognized word is not an override: the budget gate keeps
        // deciding instead of a typo forcing residency on.
        assert_eq!(setting(Some("treu")), None);
    }

    #[test]
    fn the_alias_pool_switch_is_on_unless_turned_off() {
        // `alias_pool` reads LARP_RESIDENCY_ALIAS_POOL with `flag_on`: unset is on.
        assert!(flag_on(None));
        for on in ["", "1", "on", "ON", "true", "Yes", " 1 ", "on\r\n"] {
            assert!(flag_on(Some(OsStr::new(on))), "{on:?} should keep the alias pool's priority");
        }
        for off in ["0", "off", "OFF", "false", "no", " 0 ", "0\r\n"] {
            assert!(!flag_on(Some(OsStr::new(off))), "{off:?} should leave the alias pool's priority alone");
        }
    }

    /// Nothing to 128 GB, with the sizes around a step and those the layer makes.
    const SIZES: [u64; 9] = [0, 1, 9_999_999, 10 << 20, 66 << 20, 128 << 20, 174 << 20, 512 << 20, 128 << 30];

    /// What Windows gives a resource created for targets, depth or unordered access: `HIGH`
    /// with its size in steps of 10 MB in the low 16 bits (Microsoft's "Residency" page).
    fn windows_own(bytes: u64) -> u32 {
        D3D12_RESIDENCY_PRIORITY_HIGH.0 as u32 + (bytes / (10 << 20)).min(0xffff) as u32
    }

    /// Night Drive #6086: the default follows the effective local budget, and an
    /// explicit on/off word overrides it either way.
    #[test]
    fn low_effective_budget_defaults_to_normal_but_explicit_override_wins() {
        const GIB: u64 = 1 << 30;
        assert!(!enabled_for_local_budget(None, None));
        assert!(!enabled_for_local_budget(Some(6 * GIB + (800 << 20)), None));
        assert!(!enabled_for_local_budget(Some(7 * GIB - 1), None));
        assert!(enabled_for_local_budget(Some(7 * GIB), None));
        assert!(enabled_for_local_budget(Some(8 * GIB), None));
        assert!(enabled_for_local_budget(Some(6 * GIB), Some(true)));
        assert!(!enabled_for_local_budget(Some(12 * GIB), Some(false)));
    }

    #[test]
    fn targets_are_over_the_titles_heap_and_that_over_the_rest_whatever_their_sizes() {
        let tiers = [
            Priority::Critical,
            Priority::TitleHeap,
            Priority::Elevated,
            Priority::Normal,
            Priority::Streamed,
            Priority::Low,
        ];
        for pair in tiers.windows(2) {
            for (upper, lower) in SIZES.iter().flat_map(|&a| SIZES.map(|b| (a, b))) {
                let of = |tier, bytes| value(tier, bytes).0 as u32;
                assert!(of(pair[0], upper) > of(pair[1], lower), "{pair:?} with {upper} and {lower} bytes");
                assert!(of(pair[0], 0) > of(pair[1], u64::MAX), "{pair:?}: the size never reaches the rank");
            }
        }
    }

    /// Which of the things on a full card Windows moves out first, by priority alone: `names` in
    /// the order they go.
    #[test]
    fn a_full_card_loses_streamed_textures_before_what_the_upscaler_keeps() {
        let own = D3D12_RESIDENCY_PRIORITY_NORMAL.0;
        let order = |streamed: Priority| {
            let mut held = [
                ("targets", value(Priority::Critical, 66 << 20).0),
                ("the title's graphics heap", value(Priority::TitleHeap, 174 << 20).0),
                ("buffers", value(Priority::Elevated, 128 << 20).0),
                ("the upscaler's memory", own),
                ("streamed textures", value(streamed, 32 << 20).0),
                ("cold textures", value(Priority::Low, 32 << 20).0),
            ]
            .map(|(name, p)| (p as u32, name));
            held.sort_unstable();
            held
        };
        let ours = order(Priority::Streamed);
        assert_eq!(
            ours.map(|(_, name)| name),
            [
                "cold textures",
                "streamed textures",
                "the upscaler's memory",
                "buffers",
                "the title's graphics heap",
                "targets"
            ]
        );
        assert!(ours.windows(2).all(|w| w[0].0 < w[1].0), "no two are level: {ours:x?}");
        // As Windows has them, the textures and the upscaler's memory are level.
        let level = order(Priority::Normal).iter().filter(|(p, _)| *p == own as u32).count();
        assert_eq!(level, 2);
    }

    #[test]
    fn streamed_textures_go_first_on_cards_of_8_gb_and_more() {
        const MB: u64 = 1 << 20;
        for (card, usual) in [(0, false), (5980 * MB, false), (7956 * MB, true), (12 << 30, true), (24 << 30, true)] {
            assert_eq!(streamed_first_for(true, None, card, false, false), usual, "{card}");
            assert!(!streamed_first_for(true, None, card, true, false), "not by itself under Wine");
            for wine in [false, true] {
                assert!(streamed_first_for(true, Some(true), card, wine, false), "asked for");
                assert!(!streamed_first_for(true, Some(false), card, wine, false), "turned off");
                for asked in [None, Some(true)] {
                    assert!(!streamed_first_for(false, asked, card, wine, false), "Windows ranks everything");
                    assert!(!streamed_first_for(true, asked, card, wine, true), "title objects in the same heaps");
                }
            }
        }
    }

    #[test]
    fn nothing_a_frame_is_made_with_is_under_what_windows_gives_it() {
        for bytes in SIZES {
            for tier in [Priority::Critical, Priority::TitleHeap, Priority::Elevated] {
                let ours = value(tier, bytes).0 as u32;
                assert!(ours >= windows_own(bytes), "{tier:?} of {bytes} bytes: {ours:#x}");
                assert!(ours < D3D12_RESIDENCY_PRIORITY_MAXIMUM.0 as u32, "{tier:?} of {bytes} bytes: {ours:#x}");
            }
        }
        // The larger of two targets stays the longer, as without us.
        assert!(value(Priority::Critical, 66 << 20).0 as u32 > value(Priority::Critical, 8 << 20).0 as u32);
    }

    #[test]
    fn what_is_only_read_or_is_the_pcs_keeps_a_step_of_its_own_whatever_its_size() {
        for bytes in SIZES {
            assert_eq!(value(Priority::Normal, bytes), D3D12_RESIDENCY_PRIORITY_NORMAL);
            assert_eq!(value(Priority::Low, bytes), D3D12_RESIDENCY_PRIORITY_LOW);
        }
        assert!((D3D12_RESIDENCY_PRIORITY_MINIMUM.0 as u32) < D3D12_RESIDENCY_PRIORITY_LOW.0 as u32);
    }

    /// The fed copy's heap as the feed asks for it, beside another heap of buffers.
    #[test]
    fn the_copy_of_the_titles_graphics_heap_gets_its_own_tier() {
        use windows::Win32::Graphics::Direct3D12::D3D12_HEAP_TYPE_DEFAULT;
        let Some(host) = crate::host::host() else {
            eprintln!("skipped: no D3D12 device");
            return;
        };
        if !super::enabled() {
            eprintln!("skipped: LARP_RESIDENCY_PRIORITY=0");
            return;
        }
        let pool = crate::hostmem::Pool::FedHeap;
        LAST_SET.set(None);
        let _other = host.buffer_heap(pool, 1 << 16).expect("a small heap");
        let Some(other) = LAST_SET.take() else {
            eprintln!("skipped: the device takes no priorities");
            return;
        };
        assert_eq!(other, value(Priority::Elevated, 1 << 16));
        let _copy = host.uav_buffer_in_heap(pool, 1 << 16, 1 << 16, D3D12_HEAP_TYPE_DEFAULT).expect("a small copy");
        assert_eq!(LAST_SET.take(), Some(value(Priority::TitleHeap, 2 << 16)));
    }

    #[test]
    fn texture_flags_classify_targets_uavs_and_read_only_textures() {
        // Plain read-only / streamed texture -> untouched WDDM NORMAL.
        assert_eq!(for_texture_flags(0), None);
        // Deny-shader-resource (0x8) without RT/DS/UAV -> untouched NORMAL.
        assert_eq!(for_texture_flags(0x8), None);
        // Render target, depth-stencil, or combined with UAV -> Critical.
        assert_eq!(for_texture_flags(0x1), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x2), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x1 | 0x4), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x2 | 0x4), Some(Priority::Critical));
        // Compute UAV-only texture -> Elevated.
        assert_eq!(for_texture_flags(0x4), Some(Priority::Elevated));
    }

    #[test]
    fn cold_heaps_flag_is_opt_in() {
        use std::ffi::OsStr;
        assert!(!super::flag_opt_in(None));
        assert!(!super::flag_opt_in(Some(OsStr::new(""))));
        assert!(!super::flag_opt_in(Some(OsStr::new("0"))));
        assert!(!super::flag_opt_in(Some(OsStr::new("off"))));
        assert!(!super::flag_opt_in(Some(OsStr::new("false"))));
        assert!(super::flag_opt_in(Some(OsStr::new("1"))));
        assert!(super::flag_opt_in(Some(OsStr::new("on"))));
        assert!(super::flag_opt_in(Some(OsStr::new("true"))));
        assert!(super::flag_opt_in(Some(OsStr::new("YES"))));
    }

    #[test]
    #[ignore = "requires a D3D12 device"]
    fn set_residency_priority_succeeds_for_all_tiers_on_hardware() {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }
            .expect("D3D12CreateDevice failed");
        let device = device.expect("D3D12 device missing");

        let before = counts();

        // 1. Committed DEFAULT UAV buffer -> Elevated.
        let default_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let uav_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 65536,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut uav_buf: Option<ID3D12Resource> = None;
        // SAFETY: plain committed buffer creation.
        unsafe {
            device.CreateCommittedResource(
                &default_heap,
                D3D12_HEAP_FLAG_NONE,
                &uav_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut uav_buf,
            )
        }
        .expect("CreateCommittedResource (default) failed");
        // Bypass `enabled()`/`set_resource` on purpose: this test creates a
        // standalone device without the host, so the policy gate would no-op
        // every call; what is under test is the COM call itself.
        let uav_pageable = uav_buf
            .as_ref()
            .unwrap()
            .cast::<ID3D12Pageable>()
            .expect("resource is pageable");
        set_pageable(&device, &uav_pageable, Priority::Elevated, 65536);

        // 2. Committed UPLOAD buffer -> Low.
        let upload_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let upload_desc = D3D12_RESOURCE_DESC { Flags: Default::default(), ..uav_desc };
        let mut upload_buf: Option<ID3D12Resource> = None;
        // SAFETY: plain committed upload buffer creation.
        unsafe {
            device.CreateCommittedResource(
                &upload_heap,
                D3D12_HEAP_FLAG_NONE,
                &upload_desc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut upload_buf,
            )
        }
        .expect("CreateCommittedResource (upload) failed");
        let upload_pageable = upload_buf
            .as_ref()
            .unwrap()
            .cast::<ID3D12Pageable>()
            .expect("resource is pageable");
        set_pageable(&device, &upload_pageable, Priority::Low, 65536);

        // 3. Card ID3D12Heap -> Critical.
        let heap_desc = D3D12_HEAP_DESC {
            SizeInBytes: 65536,
            Properties: default_heap,
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        let mut card_heap: Option<ID3D12Heap> = None;
        // SAFETY: plain heap creation.
        unsafe { device.CreateHeap(&heap_desc, &mut card_heap) }.expect("CreateHeap failed");
        let heap_pageable = card_heap
            .as_ref()
            .unwrap()
            .cast::<ID3D12Pageable>()
            .expect("heap is pageable");
        set_pageable(&device, &heap_pageable, Priority::Critical, 65536);
        assert_eq!(LAST_SET.get(), Some(value(Priority::Critical, 65536)));
        // The copy of the title's graphics heap has a tier of its own, between
        // the targets and the rest; counted in `counts()`'s last slot.
        set_pageable(&device, &heap_pageable, Priority::TitleHeap, 65536);

        let after = counts();
        assert_eq!(after[0] - before[0], 1, "Critical heap priority should succeed");
        assert_eq!(after[1] - before[1], 1, "Elevated resource priority should succeed");
        assert_eq!(after[2] - before[2], 1, "Low resource priority should succeed");
        assert_eq!(after[3] - before[3], 0, "no SetResidencyPriority errors expected");
        assert_eq!(after[4] - before[4], 1, "the title's heap's priority should succeed");
    }
}
