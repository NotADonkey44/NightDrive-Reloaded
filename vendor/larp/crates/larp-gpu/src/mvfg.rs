//! The layer's own frame generation from the title's motion vectors and depth: the third of [`crate::dlssfg`]'s
//! generators, beside NVIDIA's and AMD's. It needs neither vendor's runtime, so it runs on any card, and it generates
//! one to five frames to each of the title's (2x to 6x).
//!
//! Ported from the frame generator written for the PS5 version of the same title (`mvfg.hlsl` says where from). Its
//! rules were tuned there against real frames: B's texels are carried to the time being generated (the nearest wins a
//! place), the gaps that leaves get their motion from a pyramid fill checked against A's own motion, and each pixel of
//! the generated frame is taken from A and B where both see it, from the one that does where only one does, and from
//! the same place in both where the title's motion does not describe what is shown (shading that stays in place on
//! screen, text outside the interface plane).
//!
//! It is given what FSR's generation is given ([`Frame`]) and keeps the rest itself: the frame before's picture,
//! depth and motion vectors, copied at the end of each generation into textures of its own. The first frame after it
//! is made, or after a reset, has no frame before: the generated frames are the title's picture.
//!
//! The passes are recorded on [`crate::dlssfg`]'s list, with root signatures, pipelines and a shader-visible heap of
//! their own; the shaders are compiled by `D3DCompile` (`crate::host::compile`, cs_5_1) on a worker of their own,
//! from the first present with MVFG as the player's generator ([`warm`]): that takes about a second, and the
//! thread that presents the title's frames does not wait for it ([`ready`]). A failure there makes no context, and
//! [`crate::dlssfg`] says why.
//!
//! [`interface`] is a pass of the same shader for any generator given the title's picture without its interface
//! ([`crate::hudless`]): it puts the interface back, unmoved, over the frames generated from such pictures.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
#[cfg(feature = "diagnostics")]
use std::sync::atomic::AtomicU64;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::transition;

const SOURCE: &str = include_str!("mvfg.hlsl");

#[cfg(feature = "diagnostics")]
static MIXED_PICTURE_RESETS: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "diagnostics")]
pub(crate) fn take_mixed_picture_resets() -> u64 {
    MIXED_PICTURE_RESETS.swap(0, Relaxed)
}

/// The most frames generated to one of the title's.
pub(crate) const MOST: u32 = 5;

/// Pyramid levels below the render size (7 textures in all).
const LEVELS: usize = 6;

/// The levels one dispatch of [`DOWN3`] writes.
const DOWN_STEP: usize = 3;
const _: () = assert!(LEVELS.is_multiple_of(DOWN_STEP));

/// Descriptors in one generated frame's table: t0-t5, then u0 (dilated motion), u1 (keys), u2-u8 (the levels),
/// u9 (the output).
const TABLE: u32 = 16;
const SRVS: u32 = 6;

/// Tables per ring. A depth pass uses the corresponding slot in the second ring so that
/// adding one never shortens the lifetime of a generated frame's descriptors.
const TABLES: u32 = 96;

/// Reserve consecutive slots while keeping the cursor in the ring's own
/// modulus. Wrapping a u32 counter instead would skip 32 of 96 slots,
/// invalidating the ledger's assumption that the next free slot is oldest.
fn reserve_tables(next: &AtomicU32, count: u32) -> u32 {
    debug_assert!(count <= TABLES);
    next.fetch_update(Relaxed, Relaxed, |first| Some((first % TABLES + count) % TABLES))
        .expect("the cursor update always supplies a value") % TABLES
}

#[inline]
fn table_slot(first: u32, k: usize) -> u32 {
    debug_assert!(k <= TABLES as usize);
    (first % TABLES + k as u32) % TABLES * TABLE
}

/// The tables one generation takes from the ring: [`Context::generate`] one a
/// generated frame, and [`interface`] as many again when the picture is
/// without the interface (`bare`).
pub(crate) fn tables_for(outputs: usize, bare: bool) -> u32 {
    let generated = (outputs as u32).min(MOST);
    if bare { generated + outputs as u32 } else { generated }
}

/// What one presented frame generates with, by the tables free in the ring:
/// the picture without the interface and both passes, the title's picture and
/// generation only, or nothing (the ring is full).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    Bare(u32),
    Kept(u32),
    Full,
}

impl Pick {
    /// The tables the frame takes.
    pub(crate) fn tables(self) -> u32 {
        match self {
            Pick::Bare(n) | Pick::Kept(n) => n,
            Pick::Full => 0,
        }
    }

    /// Whether the frame takes the picture without the interface.
    pub(crate) fn bare(self) -> bool {
        matches!(self, Pick::Bare(_))
    }
}

/// Whether the next generation restarts its history, as the presenter decides it:
/// after a frame shown without generated ones (`anew`: the ring was full, the list
/// did not run, the generator stepped aside), when the title resets, or with no
/// frame before (`has_earlier`).
pub(crate) fn starts_anew(anew: bool, title_reset: bool, has_earlier: bool) -> bool {
    anew || title_reset || !has_earlier
}

/// What a frame shown without generated ones (a full ring, a list that did not
/// run, the generator stepping aside) leaves the presenter: the next generation
/// restarts (`anew`) and has no frame before it (`earlier`). [`starts_anew`] reads
/// both back.
pub(crate) fn skipped<T>(anew: &mut bool, earlier: &mut Option<T>) {
    *anew = true;
    *earlier = None;
}

/// [`Pick`] for `outputs` generated frames beside `in_use` tables, with a
/// picture without the interface at hand or not (`bare_ready`).
pub(crate) fn pick(in_use: u32, outputs: usize, bare_ready: bool) -> Pick {
    let both = tables_for(outputs, true);
    if bare_ready && Ledger::fits(in_use, both) {
        return Pick::Bare(both);
    }
    let generation = tables_for(outputs, false);
    if Ledger::fits(in_use, generation) { Pick::Kept(generation) } else { Pick::Full }
}

/// The ring's tables still named by lists that have not finished, each
/// under the fence value signalled behind its list. The ring hands out
/// tables in order and wraps after [`TABLES`], onto the oldest: a list
/// takes tables only when they fit beside those still held, so a table is
/// never rewritten while a list that reads it can still run. Rewriting a
/// descriptor a pending list reads redirects that list's reads and writes;
/// keeping the resource alive does not protect the descriptor.
pub(crate) type Ledger = Held<TABLES>;

/// [`Ledger`], for a ring of `TABLES` tables ([`crate::fsrfg::earlier`] has
/// one of its own).
pub(crate) struct Held<const TABLES: u32> {
    held: std::collections::VecDeque<(u64, u32)>,
}

impl<const TABLES: u32> Default for Held<TABLES> {
    fn default() -> Self {
        // A held entry always reserves at least one table, so at most TABLES
        // entries can be outstanding. Allocate once, not while presenting.
        Self {
            held: std::collections::VecDeque::with_capacity(TABLES as usize),
        }
    }
}

impl<const TABLES: u32> Held<TABLES> {
    /// The tables still held once lists up to `finished` have run.
    pub(crate) fn in_use(&mut self, finished: u64) -> u32 {
        self.held.retain(|&(value, _)| value > finished);
        self.held.iter().map(|&(_, n)| n).sum()
    }

    /// Whether `wanted` tables fit beside `in_use`.
    pub(crate) fn fits(in_use: u32, wanted: u32) -> bool {
        in_use.saturating_add(wanted) <= TABLES
    }

    /// `tables` taken by the list signalled with `value`.
    pub(crate) fn hold(&mut self, value: u64, tables: u32) {
        if tables > 0 {
            self.held.push_back((value, tables));
        }
    }
}

#[cfg(test)]
mod ledger_tests {
    use super::*;

    /// The ring's slots a reservation of `n` from `next` takes.
    fn span(next: u32, n: u32) -> Vec<u32> {
        (0..n).map(|k| (next + k) % TABLES).collect()
    }

    #[test]
    fn five_outputs_with_completion_stalled_never_rewrite_a_pending_table() {
        let mut ledger = Ledger::default();
        let mut next = 0u32;
        // Tables of lists not yet finished, by their fence value.
        let mut pending: Vec<(u64, Vec<u32>)> = Vec::new();
        let mut admitted = Vec::new();
        for frame in 1..=12u64 {
            let in_use = ledger.in_use(0);
            // As the presenter does: the picture without the interface when
            // both passes fit, the title's picture when only generation does,
            // else no generation this frame.
            let wanted = [tables_for(5, true), tables_for(5, false)].into_iter().find(|&n| Ledger::fits(in_use, n));
            let Some(n) = wanted else {
                admitted.push((frame, 0));
                continue;
            };
            let taken = span(next, n);
            for (value, theirs) in &pending {
                assert!(taken.iter().all(|t| !theirs.contains(t)), "frame {frame} rewrote tables of pending list {value}");
            }
            next += n;
            ledger.hold(frame, n);
            pending.push((frame, taken));
            admitted.push((frame, n));
        }
        // Nine whole frames fit in 96 tables, the tenth only without the
        // interface pass, and then nothing until a list finishes.
        assert_eq!(admitted[..9].iter().map(|&(_, n)| n).sum::<u32>(), 90);
        assert_eq!(admitted[9], (10, 5));
        assert_eq!(admitted[10], (11, 0));
        assert_eq!(admitted[11], (12, 0));

        // List 1 finishes: its ten tables are free, and are the next taken.
        let in_use = ledger.in_use(1);
        assert_eq!(in_use, 85);
        pending.retain(|(value, _)| *value > 1);
        assert!(Ledger::fits(in_use, tables_for(5, true)));
        let taken = span(next, tables_for(5, true));
        for (value, theirs) in &pending {
            assert!(taken.iter().all(|t| !theirs.contains(t)), "reuse after list 1 hit pending list {value}");
        }
    }

    #[test]
    fn tables_for_counts_both_passes() {
        assert_eq!(tables_for(5, false), 5);
        assert_eq!(tables_for(5, true), 10);
        assert_eq!(tables_for(1, true), 2);
        assert_eq!(tables_for(0, true), 0);
        assert_eq!(tables_for(7, false), MOST);
    }

    #[test]
    fn ledger_preallocates_all_possible_outstanding_reservations() {
        let mut ledger = Ledger::default();
        let capacity = ledger.held.capacity();
        assert!(capacity >= TABLES as usize);

        for value in 1..=TABLES as u64 {
            assert!(Ledger::fits(ledger.in_use(0), 1));
            ledger.hold(value, 1);
        }

        assert_eq!(
            ledger.held.capacity(),
            capacity,
            "holding a frame must not grow the queue"
        );
        assert_eq!(ledger.in_use(0), TABLES);
    }

    #[test]
    fn interface_reservation_can_fall_back_without_blocking_generation() {
        let in_use = 90;
        assert!(!Ledger::fits(in_use, tables_for(5, true)));
        assert!(Ledger::fits(in_use, tables_for(5, false)));
        assert!(!Ledger::fits(96, tables_for(5, false)));
    }

    #[test]
    fn a_list_that_took_no_table_holds_none() {
        let mut ledger = Ledger::default();
        ledger.hold(3, 0);
        assert_eq!(ledger.in_use(0), 0);
        ledger.hold(4, 6);
        assert_eq!(ledger.in_use(3), 6);
        assert_eq!(ledger.in_use(4), 0);
    }
}

/// The constants' 32-bit values (`Constants` in the shader).
const CONSTANTS: u32 = 16;

/// The passes, by the shader's PASS number.
const CLEAR: usize = 0;
const PREP: usize = 1;
const KEYS: usize = 2;
const SCATTER: usize = 3;
const DOWN: usize = 4;
const UP: usize = 5;
const RESOLVE: usize = 6;
const INTERFACE: usize = 7;
const SCALE_DEPTH: usize = 8;
const DOWN3: usize = 9;
const RESOLVE_FILL: usize = 10;
const PASSES: usize = 11;

/// Whether a generated frame takes 6 dispatches instead of 16
/// (`LARP_MVFG_FEWER_PASSES`): [`DOWN3`] builds three levels of the pyramid at
/// once, and [`RESOLVE_FILL`] looks a hole's motion up in the levels, so the
/// six passes that carry it down to the finest one are not needed. Off by
/// default until its cost is measured on more than one card: the resolve then
/// reads up to six more texels where nothing landed. Read once.
fn fewer_passes_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::on("LARP_MVFG_FEWER_PASSES"))
}

/// The passes of one generated frame, in order, each with its `level`.
fn frame_passes(fewer: bool) -> impl Iterator<Item = (usize, usize)> {
    let first = [(CLEAR, 0), (KEYS, 0), (SCATTER, 0)];
    let step = if fewer { DOWN_STEP } else { 1 };
    let down = (0..LEVELS).step_by(step).map(move |l| (if fewer { DOWN3 } else { DOWN }, l));
    let up = (0..if fewer { 0 } else { LEVELS }).rev().map(|l| (UP, l));
    let resolve = (if fewer { RESOLVE_FILL } else { RESOLVE }, 0);
    first.into_iter().chain(down).chain(up).chain([resolve])
}

// DISPLAY_RESOLUTION_MV changes only the motion grid. MVFG loads depth and motion at the same
// integer coordinates, so map depth to that grid once, before both generation and the history copy.
// Point sampling preserves depth discontinuities. The active rectangle can be smaller than the texture.
const SCALE_DEPTH_SOURCE: &str = r#"
cbuffer Sizes : register(b0) { uint2 grid; uint2 depthSize; };
Texture2D<float> depth : register(t0);
RWTexture2D<float> scaled : register(u0);
[numthreads(8, 8, 1)] void main(uint3 id : SV_DispatchThreadID)
{
    if (any(id.xy >= grid)) return;
    uint2 q = ((2u * id.xy + 1u) * depthSize) / (2u * grid);
    scaled[id.xy] = depth.Load(int3(q, 0));
}
"#;

#[cfg(test)]
#[test]
fn display_motion_depth_pass_compiles() {
    let code = crate::host::compile(SCALE_DEPTH_SOURCE, windows::core::s!("main"), windows::core::s!("cs_5_1"))
        .expect("the depth pass must compile for cs_5_1");
    assert!(!code.is_empty());
}

// The shader's flags.
const F_DEPTH_INVERTED: u32 = 1;
const F_HDR: u32 = 2;
const F_SHOW_B: u32 = 4;

/// The rules turned off for comparing, as the shader's flag bits: `LARP_MVFG_OFF`, names separated by commas
/// (nogap, noedge, noshade, nocore, noboth, nofringe, nobeside), `besideany` and `besidesky` for the outline rule
/// without its check of the surface and for the sky only, and `mvflip` for vectors that point the other way.
fn switches() -> u32 {
    static FLAGS: OnceLock<u32> = OnceLock::new();
    *FLAGS.get_or_init(|| {
        let Ok(list) = std::env::var("LARP_MVFG_OFF") else { return 0 };
        let mut flags = 0;
        for name in list.split(',').map(str::trim) {
            flags |= match name {
                "nogap" => 8,
                "noedge" => 16,
                "noshade" => 32,
                "nocore" => 64,
                "noboth" => 128,
                "mvflip" => 256,
                "nobeside" => 1024,
                "besideany" => 2048,
                "besidesky" => 4096,
                "nofringe" => 0x8000_0000,
                _ => 0,
            };
        }
        if flags != 0 {
            tracing::info!(flags = format_args!("{flags:#x}"), "MVFG frame generation: rules off by LARP_MVFG_OFF={list}");
        }
        flags
    })
}

/// `Constants` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Constants {
    rsz: [u32; 2],
    rsz_a: [u32; 2],
    osz: [u32; 2],
    vscale: [f32; 2],
    vscale_a: [f32; 2], // A's motion vectors in B's render-pixel grid
    t: f32,
    level: u32,
    flags: u32,
    near: f32,
    far: f32,
    pad: u32,
}
const _: () = assert!(size_of::<Constants>() == CONSTANTS as usize * 4);

/// What one generation is given.
pub(crate) struct Frame<'a> {
    /// Our copies of the frame's depth and motion vectors, in the state of a shader's read outside the pixel stage.
    pub depth: &'a ID3D12Resource,
    pub vectors: &'a ID3D12Resource,
    /// The title's picture, in the same state; and the generated ones' textures, in the state of unordered access.
    /// Each is left as it was.
    pub picture: &'a ID3D12Resource,
    pub outputs: &'a [ID3D12Resource],
    pub size: [u32; 2],
    pub format: DXGI_FORMAT,
    /// The motion grid and the active depth rectangle, equal unless the vectors are at display resolution.
    pub render: [u32; 2],
    pub depth_size: [u32; 2],
    pub vectors_scale: [f32; 2],
    /// The two plane distances, in the title's order.
    pub planes: [f32; 2],
    pub depth_inverted: bool,
    pub reset: bool,
    /// `picture` is without the interface (`crate::hudless`), which is put
    /// back over the generated frames ([`interface`]).
    pub bare: bool,
}

/// The root signatures, the pipelines and the heap, made once for the run.
struct Shared {
    root: ID3D12RootSignature,
    depth_root: ID3D12RootSignature,
    pipelines: Vec<ID3D12PipelineState>,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

/// A value made once, on a worker of its own where a caller asks for that, so that no thread a frame waits on stands
/// still for the making.
struct Behind<T> {
    value: OnceLock<T>,
    /// A worker was started for it.
    started: AtomicBool,
}

impl<T: Send + Sync + 'static> Behind<T> {
    const fn new() -> Self {
        Self { value: OnceLock::new(), started: AtomicBool::new(false) }
    }

    /// The value, once it is made. Never waits.
    fn get(&self) -> Option<&T> {
        self.value.get()
    }

    /// The value, made here with `make` unless it is there. A caller that comes while it is made, here or on the
    /// worker, waits for that.
    fn get_or_make(&self, make: impl FnOnce() -> T) -> &T {
        self.value.get_or_init(make)
    }

    /// Has `make` run on a worker named `name`, unless the value is there or a worker has it; returns at once.
    /// False: no worker could be started, and the value is made where it is first needed.
    fn start(&'static self, name: &str, make: impl FnOnce() -> T + Send + 'static) -> bool {
        if self.value.get().is_some() || self.started.swap(true, Relaxed) {
            return true;
        }
        let work = move || {
            self.value.get_or_init(make);
        };
        let started = std::thread::Builder::new().name(name.to_owned()).spawn(work).is_ok();
        if !started {
            self.started.store(false, Relaxed);
        }
        started
    }
}

#[cfg(test)]
#[test]
fn what_a_worker_makes_is_waited_for_by_nobody_who_asks_whether_it_is_there() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    static MADE: Behind<u32> = Behind::new();
    static MAKES: AtomicU32 = AtomicU32::new(0);
    let (begun, has_begun) = mpsc::channel::<()>();
    let (go, may_go) = mpsc::channel::<()>();
    assert!(MADE.get().is_none());
    // The making takes as long as the test lets it.
    assert!(MADE.start("larp-test-behind", move || {
        MAKES.fetch_add(1, Relaxed);
        begun.send(()).expect("the test listens");
        may_go.recv().expect("the test lets it go");
        7
    }));
    has_begun.recv_timeout(Duration::from_secs(20)).expect("the worker began");
    // While it is made: it is not there for one who asks, who does not wait; and no second worker starts.
    assert!(MADE.get().is_none());
    assert!(MADE.start("larp-test-behind", || {
        MAKES.fetch_add(1, Relaxed);
        8
    }));
    assert!(MADE.get().is_none());
    go.send(()).expect("the worker waits for it");
    // It comes without being asked for again.
    let waited = Instant::now();
    while MADE.get().is_none() {
        assert!(waited.elapsed() < Duration::from_secs(20), "the worker never finished");
        std::thread::yield_now();
    }
    assert_eq!(MADE.get(), Some(&7));
    // There: nothing is started or made again.
    assert!(MADE.start("larp-test-behind", || 9));
    assert_eq!(*MADE.get_or_make(|| 9), 7);
    assert_eq!(MAKES.load(Relaxed), 1);
}

static SHARED: Behind<Result<Shared, String>> = Behind::new();

fn shared(device: &ID3D12Device) -> Result<&'static Shared, String> {
    SHARED.get_or_make(|| Shared::new(device)).as_ref().map_err(Clone::clone)
}

/// Has the passes compiled on a worker of their own, unless they are compiled or a worker has them; returns at
/// once. Call with the host device made. False: no worker could be started, and they are compiled where they are
/// first needed, as before.
pub(crate) fn warm() -> bool {
    SHARED.start("larp-mvfg-compile", || match crate::host::host() {
        Some(host) => Shared::new(&host.device),
        None => Err("no host device".to_owned()),
    })
}

/// Whether a context can be made, or the interface put back, without waiting for the passes: they are compiled (or
/// did not compile: [`Context::make`] says why), or no worker compiles them. False while a worker has them, about a
/// second (`D3DCompile` of each pass): the caller presents the title's frames as they are meanwhile. Call with the
/// host device made.
pub(crate) fn ready() -> bool {
    // (The tests make their contexts at once, on their own thread.)
    cfg!(test) || SHARED.get().is_some() || !warm()
}

const fn ranges(srvs: u32, uavs: u32) -> [D3D12_DESCRIPTOR_RANGE; 2] {
    let srv = D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: srvs,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: 0,
    };
    let uav = D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
        NumDescriptors: uavs,
        OffsetInDescriptorsFromTableStart: srvs,
        ..srv
    };
    [srv, uav]
}

const FRAME_RANGES: [D3D12_DESCRIPTOR_RANGE; 2] = ranges(SRVS, TABLE - SRVS);
// Tier 1 requires every covered view to be populated, Tier 2 every covered UAV.
static DEPTH_RANGES: [D3D12_DESCRIPTOR_RANGE; 2] = ranges(1, 1);
const DEPTH_TABLE: u32 = DEPTH_RANGES[0].NumDescriptors + DEPTH_RANGES[1].NumDescriptors;
const DEPTH_CONSTANTS: u32 = 4;

fn root_params(ranges: &'static [D3D12_DESCRIPTOR_RANGE; 2], constants: u32) -> [D3D12_ROOT_PARAMETER; 2] {
    [
        crate::host::root_param_constants(0, constants),
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: ranges.len() as u32,
                    pDescriptorRanges: ranges.as_ptr(),
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ]
}

fn depth_params() -> [D3D12_ROOT_PARAMETER; 2] {
    root_params(&DEPTH_RANGES, DEPTH_CONSTANTS)
}

#[cfg(test)]
#[test]
fn scale_depth_table_covers_only_the_two_written_views() {
    // The point load reads t0 and writes u0, with no gaps or unused entries on any binding tier.
    let [sizes, views] = depth_params();
    assert_eq!(sizes.ParameterType, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS);
    assert_eq!(views.ParameterType, D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE);
    // SAFETY: the tags above select these union members. root_params takes static ranges.
    let (constants, table) = unsafe { (sizes.Anonymous.Constants, views.Anonymous.DescriptorTable) };
    assert_eq!((constants.ShaderRegister, constants.RegisterSpace, constants.Num32BitValues), (0, 0, 4));
    assert_eq!(table.NumDescriptorRanges, 2);
    assert_eq!(DEPTH_TABLE, 2);
    assert_eq!(table.pDescriptorRanges, DEPTH_RANGES.as_ptr());
    let [srv, uav] = DEPTH_RANGES;
    for (range, kind, slot) in [(srv, D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), (uav, D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)] {
        assert_eq!(range.RangeType, kind);
        assert_eq!((range.RegisterSpace, range.BaseShaderRegister), (0, 0));
        assert_eq!((range.OffsetInDescriptorsFromTableStart, range.NumDescriptors), (slot, 1));
    }
}

impl Shared {
    fn new(device: &ID3D12Device) -> Result<Shared, String> {
        let depth_root = crate::host::root_signature_from_params(device, &depth_params())
            .map_err(|e| format!("its depth root signature ({e})"))?;
        let params = root_params(&FRAME_RANGES, CONSTANTS);
        let sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            ..Default::default()
        };
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: the description points at the live parameters, ranges and sampler; the blob's bytes are used
        // before it is dropped; plain heap creation and queries.
        let (root, views) = unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)
                .map_err(|e| format!("its root signature ({e})"))?;
            let blob = blob.ok_or("its root signature (no blob)")?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature =
                device.CreateRootSignature(0, bytes).map_err(|e| format!("its root signature ({e})"))?;
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: (TABLE + DEPTH_TABLE) * TABLES,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("its heap ({e})"))?;
            (root, views)
        };
        let started = std::time::Instant::now();
        let mut pipelines = Vec::with_capacity(PASSES);
        // The last two are compiled only where they are used (the tests compare both ways).
        let passes = if fewer_passes_on() || cfg!(test) { PASSES } else { DOWN3 };
        for pass in 0..passes {
            let (source, signature) = if pass == SCALE_DEPTH {
                (SCALE_DEPTH_SOURCE.to_owned(), &depth_root)
            } else {
                (format!("#define PASS {pass}\n{SOURCE}"), &root)
            };
            let code = crate::host::compile(&source, windows::core::s!("main"), windows::core::s!("cs_5_1"))
                .map_err(|e| format!("its pass {pass} did not compile ({e})"))?;
            // SAFETY: the description points at the live code and root signature through the call.
            let pso = unsafe {
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(signature),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
            }
            .map_err(|e| format!("its pass {pass}'s pipeline ({e})"))?;
            pipelines.push(pso);
        }
        tracing::info!(ms = started.elapsed().as_millis() as u64, "MVFG frame generation: {passes} passes compiled");
        // SAFETY: plain queries of a live heap and device.
        unsafe {
            Ok(Shared {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                root,
                depth_root,
                pipelines,
                next: AtomicU32::new(0),
            })
        }
    }
}

fn history_member_reuse_value(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_MVFG_HISTORY_MEMBER_REUSE", value).unwrap_or(false)
}

fn history_member_reuse_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| history_member_reuse_value(std::env::var_os("LARP_MVFG_HISTORY_MEMBER_REUSE").as_deref()))
}

/// The frame before: our copies of its picture, depth and motion vectors, the part of the latter in use and their
/// scale; `valid` once a generation has copied them.
struct History<T = ID3D12Resource> {
    picture: T,
    inputs: Option<[T; 2]>,
    render: [u32; 2],
    vectors_scale: [f32; 2],
    valid: bool,
    /// `picture` was without the interface ([`Frame::bare`]).
    bare: bool,
}

impl<T> History<T> {
    /// Whether a frame whose picture is `bare` or not would be generated
    /// between two pictures of which one has the interface and the other
    /// not: the interface would move in it, half there, so that frame
    /// shows the newer picture as a reset does.
    fn mixes_pictures(&self, bare: bool) -> bool {
        self.valid && self.bare != bare
    }

    /// The frame just generated is the history for the next one.
    fn recorded(&mut self, render: [u32; 2], vectors_scale: [f32; 2], bare: bool) {
        self.render = render;
        self.vectors_scale = vectors_scale;
        self.valid = true;
        self.bare = bare;
    }

    /// Readies the copies of the frame before for a frame whose picture is
    /// `bare` or not. Returns the copies it replaced, whether the frame shows
    /// the newer picture instead of interpolating (no valid history, a
    /// `reset`, or a picture of the other kind than the history's: see
    /// [`History::mixes_pictures`]), and whether that last case applied.
    fn prepare_inputs(
        &mut self,
        [depth, vectors]: [D3D12_RESOURCE_DESC; 2],
        reset: bool,
        bare: bool,
        reuse_member: bool,
        describe: impl Fn(&T) -> D3D12_RESOURCE_DESC,
        mut make: impl FnMut(&D3D12_RESOURCE_DESC, &str) -> Result<T, String>,
    ) -> Result<(Option<[T; 2]>, bool, bool), String>
    where T: Clone
    {
        // Read before the copies are replaced, which invalidates the history.
        let mixed = self.mixes_pictures(bare);
        let like = |mut d: D3D12_RESOURCE_DESC| {
            d.Alignment = 0;
            d.Flags &= D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
            d
        };
        // CopyResource copies all subresources even though the shader reads only mip zero.
        // The copies deliberately omit the source's allocation alignment and usage flags.
        let fits = |copy: D3D12_RESOURCE_DESC, source: D3D12_RESOURCE_DESC| {
            copy.Dimension == source.Dimension
                && copy.Width == source.Width
                && copy.Height == source.Height
                && copy.DepthOrArraySize == source.DepthOrArraySize
                && copy.MipLevels == source.MipLevels
                && copy.Format == source.Format
                && copy.SampleDesc == source.SampleDesc
        };
        let replaced = if self.inputs.as_ref().is_some_and(|[d, v]| fits(describe(d), depth) && fits(describe(v), vectors)) {
            None
        } else {
            // The context's lists share the graphics queue: when just one
            // description changes, the other copy can be overwritten in
            // queue order, exactly as with a completely unchanged pair.
            // Still invalidate history for this transition, and keep both
            // old references for the caller's existing fence retirement.
            // Neither old ownership nor validity changes on a failed allocation.
            let reusable = |index, source| {
                if !reuse_member {
                    return None;
                }
                self.inputs.as_ref().and_then(|old| {
                    let resource: &T = &old[index];
                    let copy = describe(resource);
                    (fits(copy, source) && copy.Layout == source.Layout && copy.Flags == like(source).Flags)
                        .then(|| resource.clone())
                })
            };
            let new_depth = match reusable(0, depth) {
                Some(copy) => copy,
                None => make(&like(depth), "the depth before")?,
            };
            let new_vectors = match reusable(1, vectors) {
                Some(copy) => copy,
                None => make(&like(vectors), "the motion vectors before")?,
            };
            self.replace_inputs(new_depth, new_vectors)
        };
        // A reset skips reading the previous frame, but still copies both inputs for the next one.
        Ok((replaced, !self.valid || reset || mixed, mixed))
    }

    fn replace_inputs(&mut self, depth: T, vectors: T) -> Option<[T; 2]> {
        self.valid = false;
        self.inputs.replace([depth, vectors])
    }
}

#[cfg(test)]
#[test]
fn replaced_inputs_live_until_the_list_retires() {
    use std::sync::Arc;
    let depth = Arc::new(1);
    let vectors = Arc::new(2);
    let old = [Arc::downgrade(&depth), Arc::downgrade(&vectors)];
    let mut history = History {
        picture: Arc::new(0),
        inputs: Some([depth, vectors]),
        render: [1280, 720],
        vectors_scale: [1.0; 2],
        valid: true,
        bare: false,
    };
    let retired = history.replace_inputs(Arc::new(3), Arc::new(4));
    assert!(!history.valid);
    assert!(old.iter().all(|r| r.upgrade().is_some()));
    drop(retired);
    assert!(old.iter().all(|r| r.upgrade().is_none()));
    assert_eq!(history.inputs.map(|pair| pair.map(|r| *r)), Some([3, 4]));
}

#[cfg(test)]
#[test]
fn a_frame_between_a_picture_with_the_interface_and_one_without_is_not_generated() {
    let mut history = History {
        picture: (),
        inputs: None,
        render: [1, 1],
        vectors_scale: [1.0; 2],
        valid: true,
        bare: true,
    };
    assert!(!history.mixes_pictures(true));
    assert!(history.mixes_pictures(false));
    history.bare = false;
    assert!(!history.mixes_pictures(false));
    assert!(history.mixes_pictures(true));
    // Nothing to mix with before a first picture, or after a reset of the history.
    history.valid = false;
    assert!(!history.mixes_pictures(true));
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use std::sync::Arc;

    const GRID: [u32; 2] = [1920, 1080];

    fn inputs(mips: u16) -> [D3D12_RESOURCE_DESC; 2] {
        let mut depth = texture_desc(GRID, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
        depth.MipLevels = mips;
        [depth, texture_desc(GRID, DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_NONE)]
    }

    fn previous(mips: u16) -> History<Arc<D3D12_RESOURCE_DESC>> {
        History {
            picture: Arc::new(texture_desc(GRID, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE)),
            inputs: Some(inputs(mips).map(Arc::new)),
            render: GRID,
            vectors_scale: [1.0; 2],
            valid: true,
            bare: false,
        }
    }

    /// One presented frame of [`run`]: whether a picture without the interface is
    /// offered, whether our list runs, and the fence value finished by then.
    #[derive(Clone, Copy)]
    struct Step {
        offer_bare: bool,
        ran: bool,
        finished: u64,
    }

    fn steps(offer_bare: bool, fences: &[u64]) -> Vec<Step> {
        fences.iter().map(|&finished| Step { offer_bare, ran: true, finished }).collect()
    }

    /// What [`run`] saw at one frame: the tables in use before it was admitted,
    /// and what was shown: `None` for the kept frame alone, else whether the
    /// picture was bare and whether generation restarted its history (`show_b`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Seen {
        in_use: u32,
        shown: Option<(bool, bool)>,
    }

    /// The presenter's MVFG path over a run of frames, on the CPU: [`pick`] by the
    /// ring's free tables, the presenter's restart decision ([`starts_anew`]) and
    /// [`Context::generate`]'s history steps. A full ring, or a list that did not
    /// run, shows the kept frame, holds nothing and sets `anew`, as the presenter.
    fn run(frames: &[Step]) -> Vec<Seen> {
        let mut ledger = Ledger::default();
        let mut history: History<Arc<D3D12_RESOURCE_DESC>> = History {
            picture: Arc::new(texture_desc(GRID, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE)),
            inputs: None,
            render: GRID,
            vectors_scale: [1.0; 2],
            valid: false,
            bare: false,
        };
        let (mut anew, mut earlier) = (true, None::<()>);
        let mut seen = Vec::new();
        for (frame, step) in (1u64..).zip(frames) {
            let in_use = ledger.in_use(step.finished);
            let pick = pick(in_use, 5, step.offer_bare);
            if pick == Pick::Full || !step.ran {
                skipped(&mut anew, &mut earlier);
                seen.push(Seen { in_use, shown: None });
                continue;
            }
            let reset = starts_anew(anew, false, earlier.is_some());
            let bare = pick.bare();
            let (_, show_b, _) = history.prepare_inputs(inputs(1), reset, bare, false, |r| **r, |d, _| Ok(Arc::new(*d))).unwrap();
            history.recorded(GRID, [1.0; 2], bare);
            (anew, earlier) = (false, Some(()));
            ledger.hold(frame, pick.tables());
            seen.push(Seen { in_use, shown: Some((bare, show_b)) });
        }
        seen
    }

    #[test]
    fn mixed_pictures_never_blend_across_a_change_either_way() {
        // Completion stalled for ten frames: nine fit with the interface pass,
        // the tenth only without it. Then list 1 finishes and the eleventh is
        // bare again.
        let seen = run(&steps(true, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2]));
        let shown: Vec<_> = seen.iter().map(|s| s.shown.unwrap()).collect();
        let bare: Vec<_> = shown.iter().map(|s| s.0).collect();
        assert_eq!(bare, [true, true, true, true, true, true, true, true, true, false, true, true]);
        // The first frame has no history; frame 10 (bare to the title's picture)
        // and frame 11 (back) restart it; none between pictures of a kind does.
        let restarted: Vec<_> = shown.iter().map(|s| s.1).collect();
        assert_eq!(restarted, [true, false, false, false, false, false, false, false, false, true, true, false]);
        let in_use: Vec<_> = seen.iter().map(|s| s.in_use).collect();
        assert_eq!(in_use, [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 85, 85]);
    }

    /// Only the title's picture on offer, so the picture type is the same on both
    /// sides of exhaustion and only the full-ring restart can reset the history.
    #[test]
    fn a_full_ring_shows_the_kept_frame_and_restarts_history() {
        // Nineteen five-table frames fill 95 of 96 tables; frames 20 and 21 find no
        // room; list 1 finishing admits frame 22, and list 2 frame 23.
        let mut fences = vec![0; 21];
        fences.extend([1, 2]);
        let seen = run(&steps(false, &fences));
        assert!(seen[..19].iter().all(|s| s.shown.is_some_and(|(bare, _)| !bare)));
        assert_eq!(seen[0].shown, Some((false, true)));
        assert!(seen[1..19].iter().all(|s| s.shown == Some((false, false))));
        let in_use: Vec<_> = seen[18..].iter().map(|s| s.in_use).collect();
        assert_eq!(in_use, [90, 95, 95, 90, 90], "frames 19 to 23");
        assert_eq!(&seen[19..21].iter().map(|s| s.shown).collect::<Vec<_>>(), &[None, None]);
        assert_eq!(seen[21].shown, Some((false, true)), "the first frame after the full ring restarts");
        assert_eq!(seen[22].shown, Some((false, false)), "and the next interpolates");
    }

    /// A list that did not run holds no tables, and the next generation restarts.
    #[test]
    fn a_list_that_did_not_run_holds_nothing_and_restarts_history() {
        let mut frames = steps(false, &[0, 0, 0, 0]);
        frames[1].ran = false;
        let seen = run(&frames);
        let in_use: Vec<_> = seen.iter().map(|s| s.in_use).collect();
        assert_eq!(in_use, [0, 5, 5, 10]);
        assert_eq!(seen.iter().map(|s| s.shown).collect::<Vec<_>>(), [Some((false, true)), None, Some((false, true)), Some((false, false))]);
    }

    fn transition_to(old_mips: u16, new_mips: u16, reset: bool) {
        let mut history = previous(old_mips);
        let old = history.inputs.as_ref().unwrap().each_ref().map(Arc::downgrade);
        let mut sources = inputs(new_mips);
        if new_mips == 1 {
            // Scaling the active depth rectangle to the unchanged motion grid produces a one-mip UAV.
            sources[0] = texture_desc(GRID, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        }
        let (retired, show_b, _) = history.prepare_inputs(sources, reset, false, false, |r| **r, |d, _| Ok(Arc::new(*d))).unwrap();
        let copies = history.inputs.as_ref().unwrap();
        assert_eq!((sources[0].MipLevels, copies[0].MipLevels), (new_mips, new_mips));
        assert_eq!(*copies[1], sources[1]);
        let changed = old_mips != new_mips;
        assert_eq!(show_b, reset || changed);
        assert_eq!(history.valid, !changed);
        assert_eq!(retired.is_some(), changed);
        for (weak, resource) in old.iter().zip(retired.as_ref().unwrap_or(copies)) {
            assert!(Arc::ptr_eq(&weak.upgrade().unwrap(), resource));
        }
        drop(retired);
        assert!(old.iter().all(|r| r.upgrade().is_none() == changed));
    }

    #[test]
    fn depth_mips_2_to_1() {
        transition_to(2, 1, false);
    }

    #[test]
    fn depth_mips_2_to_1_on_reset() {
        transition_to(2, 1, true);
    }

    #[test]
    fn depth_mips_1_to_2() {
        transition_to(1, 2, false);
    }

    #[test]
    fn depth_mips_1_to_2_on_reset() {
        transition_to(1, 2, true);
    }

    #[test]
    fn depth_mips_1_to_1_reuses_both_copies() {
        transition_to(1, 1, false);
        transition_to(1, 1, true);
    }

    #[test]
    fn vector_layout_change_replaces_the_pair() {
        let [depth, vectors] = inputs(1);
        for source in [
            D3D12_RESOURCE_DESC { MipLevels: 2, ..vectors },
            D3D12_RESOURCE_DESC { DepthOrArraySize: 2, ..vectors },
            D3D12_RESOURCE_DESC { SampleDesc: DXGI_SAMPLE_DESC { Count: 2, Quality: 0 }, ..vectors },
        ] {
            let mut history = previous(1);
            let (retired, show_b, _) = history.prepare_inputs([depth, source], false, false, false, |r| **r, |d, _| Ok(Arc::new(*d))).unwrap();
            assert!(retired.is_some() && show_b);
            assert_eq!(*history.inputs.unwrap()[1], source);
        }
    }

    #[test]
    fn member_reuse_requires_an_explicit_on_word() {
        use std::ffi::OsStr;
        assert!(!history_member_reuse_value(None));
        for value in ["", "0", "off", "garbage", "2"] {
            assert!(!history_member_reuse_value(Some(OsStr::new(value))));
        }
        for value in ["1", "on", "yes", " true "] {
            assert!(history_member_reuse_value(Some(OsStr::new(value))));
        }
    }

    #[test]
    fn depth_scale_transition_keeps_the_unchanged_vectors_and_still_restarts_history() {
        for (old_mips, new_mips) in [(2, 1), (1, 2)] {
            for reset in [false, true] {
                let mut history = previous(old_mips);
                let old = history.inputs.as_ref().unwrap().each_ref().map(Arc::downgrade);
                let mut sources = inputs(new_mips);
                if new_mips == 1 {
                    sources[0] = texture_desc(GRID, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                }
                let mut allocations = Vec::new();
                let (retired, show_b, _) = history.prepare_inputs(sources, reset, false, true, |r| **r, |d, what| {
                    allocations.push(what.to_owned());
                    Ok(Arc::new(*d))
                }).unwrap();
                assert_eq!(allocations, ["the depth before"]);
                assert!(show_b && !history.valid);
                let now = history.inputs.as_ref().unwrap();
                assert!(Arc::ptr_eq(&old[1].upgrade().unwrap(), &now[1]));
                assert!(!Arc::ptr_eq(&old[0].upgrade().unwrap(), &now[0]));
                assert_eq!(now[0].MipLevels, new_mips);
                drop(retired);
                assert!(old[0].upgrade().is_none());
                assert!(old[1].upgrade().is_some(), "the active vectors copy is still owned");
            }
        }
    }

    #[test]
    fn a_changed_vector_alone_reuses_depth_and_failure_keeps_the_old_pair() {
        let mut history = previous(1);
        let old = history.inputs.clone().unwrap();
        let [depth, mut vectors] = inputs(1);
        vectors.MipLevels = 2;
        let result = history.prepare_inputs([depth, vectors], false, false, true, |r| **r, |_, what| {
            assert_eq!(what, "the motion vectors before");
            Err("allocation failed".into())
        });
        assert!(result.unwrap_err().contains("allocation"));
        assert!(history.valid);
        assert!(history.inputs.as_ref().unwrap().iter().zip(&old).all(|(a,b)| Arc::ptr_eq(a,b)));
        let mut allocations = Vec::new();
        let (_, show_b, _) = history.prepare_inputs([depth, vectors], false, false, true, |r| **r, |d, what| {
            allocations.push(what.to_owned());
            Ok(Arc::new(*d))
        }).unwrap();
        assert_eq!(allocations, ["the motion vectors before"]);
        assert!(show_b && !history.valid);
        let now = history.inputs.as_ref().unwrap();
        assert!(Arc::ptr_eq(&old[0], &now[0]) && !Arc::ptr_eq(&old[1], &now[1]));
    }

    #[test]
    fn partial_reuse_declines_an_incompatible_layout_or_normalised_flags() {
        for alter in [0, 1] {
            let mut history = previous(2);
            let mut prior = inputs(2);
            match alter {
                0 => prior[1].Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                _ => prior[1].Flags = D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
            }
            history.inputs = Some(prior.map(Arc::new));
            let old = history.inputs.clone().unwrap();
            let mut allocations = 0;
            let (retired, show_b, _) = history.prepare_inputs(inputs(1), false, false, true, |r| **r, |d, _| {
                allocations += 1;
                Ok(Arc::new(*d))
            }).unwrap();
            assert!(show_b && retired.is_some());
            assert_eq!(allocations, 2);
            assert!(history.inputs.as_ref().unwrap().iter().zip(&old).all(|(a,b)| !Arc::ptr_eq(a,b)));
        }
    }

    #[test]
    fn trimmed_scaled_scratch_and_reused_motion_keep_distinct_owners() {
        let cache = ScaledDepthCache::new(true);
        let [scaled, vectors] = inputs(1);
        let [native, _] = inputs(2);
        let source = cache.acquire(|| Ok(Arc::new(scaled))).unwrap().into_owned();
        let weak_source = Arc::downgrade(&source);
        let mut history = previous(1);
        let motion = history.inputs.as_ref().unwrap()[1].clone();
        assert!(!Arc::ptr_eq(&source, &history.inputs.as_ref().unwrap()[0]));

        // The title switches to its native depth grid; only the history
        // depth copy changes. The scaled scratch remains in the cache.
        let (retired, reset, _) = history.prepare_inputs([native, vectors], false, false, true, |r| **r, |d, _| Ok(Arc::new(*d))).unwrap();
        assert!(reset && retired.is_some());
        assert!(Arc::ptr_eq(&motion, &history.inputs.as_ref().unwrap()[1]));
        history.recorded(GRID, [1.0; 2], false);
        assert!(cache.present());

        // Only confirmed same-grid graphics submissions count toward trim.
        for _ in 1..SCALED_DEPTH_IDLE_FRAMES {
            assert!(can_age_scaled_depth(true, false, true));
            assert!(cache.finish_unscaled(|| panic!("too young")).is_none());
        }
        let retired_scratch = cache.finish_unscaled(|| true).expect("aged scratch under pressure");
        assert!(Arc::ptr_eq(&retired_scratch, &source));
        assert!(!cache.present());
        assert!(history.valid && Arc::ptr_eq(&motion, &history.inputs.as_ref().unwrap()[1]));
        drop((retired, retired_scratch, source)); // the presenter's fence completes
        assert!(weak_source.upgrade().is_none());

        // Scaling resumes with a new scratch. The history is reseeded at
        // the usual description change, still without reallocating motion.
        let new_source = cache.acquire(|| Ok(Arc::new(scaled))).unwrap().into_owned();
        let (retired, reset, _) = history.prepare_inputs([scaled, vectors], false, false, true, |r| **r, |d, _| Ok(Arc::new(*d))).unwrap();
        assert!(reset && retired.is_some());
        let current = history.inputs.as_ref().unwrap();
        assert!(!Arc::ptr_eq(&new_source, &current[0]));
        assert!(Arc::ptr_eq(&motion, &current[1]));
        assert!(cache.present());
    }

    #[test]
    fn failed_vector_allocation_keeps_both_old_copies() {
        let mut history = previous(2);
        let old = history.inputs.clone().unwrap();
        let mut allocations = 0;
        let result = history.prepare_inputs(inputs(1), true, false, false, |r| **r, |d, _| {
            allocations += 1;
            if allocations == 2 { Err("allocation failed".into()) } else { Ok(Arc::new(*d)) }
        });
        assert!(result.unwrap_err().contains("allocation"));
        assert!(history.valid);
        assert!(history.inputs.unwrap().iter().zip(&old).all(|(a, b)| Arc::ptr_eq(a, b)));
    }
}

fn scaled_depth<T>(slot: &OnceLock<T>, make: impl FnOnce() -> Result<T, String>) -> Result<&T, String> {
    if let Some(depth) = slot.get() {
        return Ok(depth);
    }
    // Allocate before taking the initialization lock. Only publish a success, so the next frame can retry.
    let depth = make()?;
    Ok(slot.get_or_init(|| depth))
}

#[cfg(test)]
#[test]
fn scaled_depth_retries_after_allocation_failure_and_reuses_success() {
    let slot = OnceLock::new();
    assert!(scaled_depth(&slot, || Err("out of memory".into())).unwrap_err().contains("memory"));
    assert_eq!(scaled_depth(&slot, || Ok(42)), Ok(&42));
    assert_eq!(scaled_depth(&slot, || panic!("already allocated")), Ok(&42));
}

/// Number of successfully submitted generations using the original depth grid
/// before an unused scaled scratch can be returned under card pressure.
const SCALED_DEPTH_IDLE_FRAMES: u32 = 120;

struct ScaledSpare<T> {
    texture: Option<T>,
    matched: u32,
}

impl<T> ScaledSpare<T> {
    fn new() -> Self {
        Self { texture: None, matched: 0 }
    }

    fn note_matched(&mut self) -> bool {
        if self.texture.is_none() {
            return false;
        }
        self.matched = self.matched.saturating_add(1);
        self.matched >= SCALED_DEPTH_IDLE_FRAMES
    }

    fn take_aged(&mut self) -> Option<T> {
        if self.matched < SCALED_DEPTH_IDLE_FRAMES {
            return None;
        }
        self.matched = 0;
        self.texture.take()
    }
}

/// Keep the original one-time allocation in the default path. The opt-in
/// cache may be emptied, so its callers own a clone while recording.
enum ScaledDepthCache<T> {
    Keep(OnceLock<T>),
    Trim(Mutex<ScaledSpare<T>>),
}

impl<T: Clone> ScaledDepthCache<T> {
    fn new(trim: bool) -> Self {
        if trim { Self::Trim(Mutex::new(ScaledSpare::new())) } else { Self::Keep(OnceLock::new()) }
    }

    fn acquire(&self, make: impl FnOnce() -> Result<T, String>) -> Result<std::borrow::Cow<'_, T>, String> {
        use std::borrow::Cow;
        let slot = match self {
            Self::Keep(slot) => return scaled_depth(slot, make).map(Cow::Borrowed),
            Self::Trim(slot) => slot,
        };
        {
            let mut state = slot.lock().unwrap_or_else(|e| e.into_inner());
            state.matched = 0;
            if let Some(depth) = &state.texture {
                return Ok(Cow::Owned(depth.clone()));
            }
        }
        // Like the permanent cache: do not hold its mutex during creation,
        // and publish only a success so the next request can retry.
        let made = make()?;
        let mut state = slot.lock().unwrap_or_else(|e| e.into_inner());
        state.matched = 0;
        if let Some(depth) = &state.texture {
            return Ok(Cow::Owned(depth.clone()));
        }
        state.texture = Some(made.clone());
        Ok(Cow::Owned(made))
    }

    fn present(&self) -> bool {
        match self {
            Self::Keep(slot) => slot.get().is_some(),
            Self::Trim(slot) => slot.lock().unwrap_or_else(|e| e.into_inner()).texture.is_some(),
        }
    }

    /// Called only after a same-grid generation successfully reached the graphics timeline.
    /// The caller retires the returned cache-owner reference behind the
    /// graphics fence; it may still be named by an older list.
    fn finish_unscaled(&self, pressure: impl FnOnce() -> bool) -> Option<T> {
        let Self::Trim(slot) = self else { return None };
        let aged = slot.lock().unwrap_or_else(|e| e.into_inner()).note_matched();
        if !aged || !pressure() {
            return None;
        }
        // Sample pressure outside the cache lock; any intervening acquisition
        // resets the streak and prevents this take.
        slot.lock().unwrap_or_else(|e| e.into_inner()).take_aged()
    }
}

/// A successful graphics-fence submission carrying an original-grid MVFG
/// generation is the only one that can age the unused scaled scratch.
pub(crate) fn can_age_scaled_depth(sent: bool, failed: bool, unscaled: bool) -> bool {
    sent && !failed && unscaled
}

#[cfg(test)]
mod scaled_depth_trim_tests {
    use super::*;
    use std::{borrow::Cow, sync::Arc};

    #[test]
    fn only_a_successfully_sent_unscaled_generation_ages_the_scratch() {
        for sent in [false, true] {
            for failed in [false, true] {
                for unscaled in [false, true] {
                    assert_eq!(can_age_scaled_depth(sent, failed, unscaled), sent && !failed && unscaled);
                }
            }
        }
        let cache = ScaledDepthCache::new(true);
        cache.acquire(|| Ok(19)).unwrap();
        // Failed/unsent/skipped frames cannot age the cache, even if a
        // recording had prepared a same-grid generation.
        for _ in 0..SCALED_DEPTH_IDLE_FRAMES * 2 {
            for (sent, failed, unscaled) in [(false, false, true), (true, true, true), (true, false, false)] {
                if can_age_scaled_depth(sent, failed, unscaled) {
                    assert!(cache.finish_unscaled(|| panic!("must not probe pressure")).is_none());
                }
            }
        }
        assert!(cache.present());
        for _ in 1..SCALED_DEPTH_IDLE_FRAMES {
            assert!(cache.finish_unscaled(|| panic!("too young")).is_none());
        }
        assert!(can_age_scaled_depth(true, false, true));
        assert_eq!(cache.finish_unscaled(|| true), Some(19));
    }

    #[test]
    fn disabled_cache_keeps_original_borrow_and_does_not_probe_pressure() {
        let cache = ScaledDepthCache::new(false);
        assert!(matches!(cache.acquire(|| Ok(42)), Ok(Cow::Borrowed(&42))));
        for _ in 0..SCALED_DEPTH_IDLE_FRAMES * 2 {
            assert!(cache.finish_unscaled(|| panic!("disabled trim must not sample pressure")).is_none());
        }
        assert!(cache.present());
        assert_eq!(*cache.acquire(|| panic!("already allocated")).unwrap(), 42);
    }

    #[test]
    fn cached_scaled_depth_retires_only_after_matched_frames_and_pressure() {
        let cache = ScaledDepthCache::new(true);
        assert!(cache.finish_unscaled(|| panic!("empty cache")).is_none());
        let created = Arc::new(1);
        let recording = cache.acquire(|| Ok(Arc::clone(&created))).unwrap().into_owned();
        assert!(Arc::ptr_eq(&created, &recording));
        for _ in 1..SCALED_DEPTH_IDLE_FRAMES {
            assert!(cache.finish_unscaled(|| panic!("too young")).is_none());
        }
        assert!(cache.finish_unscaled(|| false).is_none());
        assert!(cache.present());
        let retired = cache.finish_unscaled(|| true).expect("aged under pressure");
        assert!(Arc::ptr_eq(&retired, &recording));
        assert!(!cache.present());
        drop(retired);
        assert_eq!(*recording, 1, "an older recording/retirement reference stays alive");
        assert!(cache.acquire(|| Err("allocation failed".into())).is_err());
        assert!(!cache.present());
        assert_eq!(**cache.acquire(|| Ok(Arc::new(2))).unwrap(), 2);
    }

    #[test]
    fn oscillation_and_acquisition_during_pressure_check_reset_age() {
        let cache = ScaledDepthCache::new(true);
        cache.acquire(|| Ok(5)).unwrap();
        for _ in 0..3 {
            for _ in 1..SCALED_DEPTH_IDLE_FRAMES {
                assert!(cache.finish_unscaled(|| panic!("too young")).is_none());
            }
            assert_eq!(*cache.acquire(|| panic!("still cached")).unwrap(), 5);
        }
        for _ in 1..SCALED_DEPTH_IDLE_FRAMES {
            assert!(cache.finish_unscaled(|| panic!("too young")).is_none());
        }
        assert!(cache.finish_unscaled(|| {
            assert_eq!(*cache.acquire(|| panic!("still cached")).unwrap(), 5);
            true
        }).is_none(), "fresh acquisition must defeat stale pressure decision");
        for _ in 1..SCALED_DEPTH_IDLE_FRAMES {
            assert!(cache.finish_unscaled(|| panic!("too young")).is_none());
        }
        assert_eq!(cache.finish_unscaled(|| true), Some(5));
    }
}

/// A frame generation context: for pictures of one size and format, and inputs of one render size at most.
pub(crate) struct Context {
    size: [u32; 2],
    format: DXGI_FORMAT,
    render: [u32; 2],
    scaled_depth: ScaledDepthCache<ID3D12Resource>,
    dilated: ID3D12Resource,
    keys: ID3D12Resource,
    levels: Vec<ID3D12Resource>,
    level_size: Vec<[u32; 2]>,
    history: Mutex<History>,
    base_memory: u64,
    /// [`fewer_passes_on`].
    fewer: bool,
    /// The rules turned off ([`switches`]).
    off: u32,
}

// SAFETY: D3D12 objects are free-threaded; the history is behind its lock.
unsafe impl Send for Context {}
// SAFETY: as above.
unsafe impl Sync for Context {}

fn heap_default() -> D3D12_HEAP_PROPERTIES {
    D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() }
}

fn make_resource(desc: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES, what: &str) -> Result<ID3D12Resource, String> {
    let host = crate::host::host().ok_or("no host device")?;
    let heap = heap_default();
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a resource.
    unsafe { host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }
        .map_err(|e| format!("{what} could not be made ({e})"))?;
    let made = made.ok_or_else(|| format!("{what} could not be made"))?;
    crate::hostmem::committed(crate::hostmem::Pool::FrameGen, &heap, &made);
    crate::residency::set_resource(&host.device, &made, crate::residency::Priority::Critical);
    Ok(made)
}

fn texture_desc(size: [u32; 2], format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0].max(1)),
        Height: size[1].max(1),
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: flags,
        ..Default::default()
    }
}

/// The state our history copies rest in: a shader's read outside the pixel stage, as the inputs.
const HISTORY_REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

/// A format a shader can read a texture of `format` through: depth formats and typeless ones by their data.
pub(crate) fn read_format(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_TYPELESS => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_D32_FLOAT_S8X24_UINT | DXGI_FORMAT_R32G8X24_TYPELESS => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_R24G8_TYPELESS => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_R16_TYPELESS => DXGI_FORMAT_R16_UNORM,
        DXGI_FORMAT_R16G16_TYPELESS => DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_TYPELESS => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        other => other,
    }
}

/// A format the generated pictures can be written through (no sRGB storage).
pub(crate) fn write_format(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match read_format(format) {
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => DXGI_FORMAT_B8G8R8A8_UNORM,
        other => other,
    }
}

impl Context {
    /// A context for pictures of `size` and `format`, from inputs of `render` at most.
    pub(crate) fn make(size: [u32; 2], format: DXGI_FORMAT, render: [u32; 2]) -> Result<Context, String> {
        let host = crate::host::host().ok_or("no host device")?;
        shared(&host.device)?;
        let uav = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        let state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let dilated = make_resource(&texture_desc(render, DXGI_FORMAT_R16G16B16A16_FLOAT, uav), state, "the dilated motion")?;
        let elements = u64::from(render[0].max(1)) * u64::from(render[1].max(1));
        let keys_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: elements * 4,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_UNKNOWN,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: uav,
            ..Default::default()
        };
        let keys = make_resource(&keys_desc, D3D12_RESOURCE_STATE_COMMON, "the scatter keys")?;
        let mut levels = Vec::with_capacity(LEVELS + 1);
        let mut level_size = Vec::with_capacity(LEVELS + 1);
        let mut s = render;
        for l in 0..=LEVELS {
            if l > 0 {
                s = [s[0].div_ceil(2).max(1), s[1].div_ceil(2).max(1)];
            }
            levels.push(make_resource(&texture_desc(s, DXGI_FORMAT_R16G16B16A16_FLOAT, uav), state, "a motion level")?);
            level_size.push(s);
        }
        let picture = make_resource(&texture_desc(size, format, D3D12_RESOURCE_FLAG_NONE), HISTORY_REST, "the picture before")?;
        let memory = 8 * u64::from(render[0]) * u64::from(render[1]) * 2 + elements * 4 + 4 * u64::from(size[0]) * u64::from(size[1]);
        Ok(Context {
            size,
            format,
            render,
            scaled_depth: ScaledDepthCache::new(larp_core::switch::asked("LARP_MVFG_SCALED_DEPTH_TRIM") == Some(true)),
            dilated,
            keys,
            levels,
            level_size,
            history: Mutex::new(History {
                picture,
                inputs: None,
                render: [0, 0],
                vectors_scale: [0.0, 0.0],
                valid: false,
                bare: false,
            }),
            base_memory: memory,
            fewer: fewer_passes_on(),
            off: switches(),
        })
    }

    /// Estimated card memory in bytes, including the optional R32_FLOAT texture once allocated.
    pub(crate) fn memory(&self) -> u64 {
        let [w, h] = self.render;
        self.base_memory + if self.scaled_depth.present() { 4 * u64::from(w) * u64::from(h) } else { 0 }
    }

    /// After a successfully submitted original-grid generation whose graphics
    /// fence was signalled, the presenter may retire this scratch with that
    /// fence. Failed or skipped lists never age or drop the spare.
    pub(crate) fn retire_unscaled_depth(&self) -> Option<ID3D12Resource> {
        let old = self
            .scaled_depth
            .finish_unscaled(|| crate::cardmem::last_figures().is_some_and(crate::cardmem::Figures::over_target))?;
        // How often this line comes is how often the texture is made again.
        let [w, h] = self.render;
        tracing::info!(
            size = format_args!("{w}x{h}"),
            mib = (4 * u64::from(w) * u64::from(h)) >> 20,
            "MVFG frame generation: the scaled depth is let go, unused while the card holds more than its target"
        );
        Some(old)
    }

    /// Records the generation of `f.outputs.len()` frames between the frame before and `f`'s picture on `list`,
    /// at even steps. The caller retires any replaced depth and motion copies with the list.
    pub(crate) fn generate(&self, list: &ID3D12GraphicsCommandList, f: &Frame) -> Result<Option<[ID3D12Resource; 2]>, String> {
        if f.render.contains(&0) || f.depth_size.contains(&0) {
            return Err(format!(
                "motion {}x{} and depth {}x{} must have non-zero dimensions",
                f.render[0], f.render[1], f.depth_size[0], f.depth_size[1]
            ));
        }
        let host = crate::host::host().ok_or("no host device")?;
        let device = &host.device;
        let shared = shared(device)?;
        if f.size != self.size || f.format != self.format || f.render[0] > self.render[0] || f.render[1] > self.render[1] {
            return Err(format!(
                "the frame ({}x{} format {}, render {}x{}) does not fit the context",
                f.size[0], f.size[1], f.format.0, f.render[0], f.render[1]
            ));
        }
        let count = f.outputs.len().min(MOST as usize);
        if count == 0 {
            return Ok(None);
        }
        let scale_depth = f.depth_size != f.render;
        let scaled = if scale_depth {
            Some(self.scaled_depth.acquire(|| {
                let desc = texture_desc(self.render, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                make_resource(&desc, HISTORY_REST, "the depth at motion resolution")
            })?)
        } else {
            None
        };
        let depth = scaled.as_deref().unwrap_or(f.depth);
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the frame and context keep the resources alive throughout generation.
        let describe = |r: &ID3D12Resource| unsafe { r.GetDesc() };
        let (replaced, show_b, _mixed) = history.prepare_inputs(
            [describe(depth), describe(f.vectors)],
            f.reset,
            f.bare,
            history_member_reuse_on(),
            describe,
            |desc, what| make_resource(desc, HISTORY_REST, what),
        )?;
        #[cfg(feature = "diagnostics")]
        if _mixed {
            MIXED_PICTURE_RESETS.fetch_add(1, Relaxed);
        }
        let Some([depth_a, vectors_a]) = history.inputs.as_ref() else {
            return Err("no copies of the frame before".to_owned());
        };
        let mut flags = self.off;
        if f.depth_inverted {
            flags |= F_DEPTH_INVERTED;
        }
        if read_format(f.format) == DXGI_FORMAT_R16G16B16A16_FLOAT {
            flags |= F_HDR;
        }
        if show_b {
            flags |= F_SHOW_B;
        }
        let a_render = if history.valid { history.render } else { f.render };
        let a_scale = if history.valid { history.vectors_scale } else { f.vectors_scale };
        // The shader compares A and B motion in B's render-pixel units.
        let a_scale =
            motion_scale_to_render_grid(a_scale, a_render, f.render);
        let base = Constants {
            rsz: f.render,
            rsz_a: a_render,
            osz: f.size,
            vscale: f.vectors_scale,
            vscale_a: a_scale,
            t: 0.5,
            level: 0,
            flags,
            near: f.planes[0],
            far: f.planes[1],
            pad: 0,
        };

        // The tables: one per generated frame, alike but for the output.
        let first = reserve_tables(&shared.next, count as u32);
        let srv = |resource: &ID3D12Resource, format: DXGI_FORMAT, at: D3D12_CPU_DESCRIPTOR_HANDLE| {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: read_format(format),
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
                },
            };
            // SAFETY: a live resource and a slot of our heap.
            unsafe { device.CreateShaderResourceView(resource, Some(&desc), at) };
        };
        let uav_tex = |resource: &ID3D12Resource, format: DXGI_FORMAT, at: D3D12_CPU_DESCRIPTOR_HANDLE| {
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
            };
            // SAFETY: a live resource and a slot of our heap.
            unsafe { device.CreateUnorderedAccessView(resource, None::<&ID3D12Resource>, Some(&desc), at) };
        };
        let format_of = |r: &ID3D12Resource| {
            // SAFETY: a live resource.
            unsafe { r.GetDesc() }.Format
        };
        let cpu_at = |slot: u32, at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: shared.cpu + ((slot + at) * shared.step) as usize };
        let gpu_at = |slot: u32| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: shared.gpu + u64::from(slot * shared.step) };
        // At most MOST outputs per frame; keep descriptor handles on the stack.
        let mut tables: [D3D12_GPU_DESCRIPTOR_HANDLE; MOST as usize] =
            std::array::from_fn(|_| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0 });
        for k in 0..count {
            let slot = table_slot(first, k);
            let cpu = |at| cpu_at(slot, at);
            srv(&history.picture, f.format, cpu(0));
            srv(f.picture, f.format, cpu(1));
            srv(depth, format_of(depth), cpu(2));
            srv(f.vectors, format_of(f.vectors), cpu(3));
            srv(depth_a, format_of(depth_a), cpu(4));
            srv(vectors_a, format_of(vectors_a), cpu(5));
            uav_tex(&self.dilated, DXGI_FORMAT_R16G16B16A16_FLOAT, cpu(6));
            let keys = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_UINT,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: self.render[0].max(1) * self.render[1].max(1),
                        ..Default::default()
                    },
                },
            };
            // SAFETY: a live buffer and a slot of our heap.
            unsafe { device.CreateUnorderedAccessView(&self.keys, None::<&ID3D12Resource>, Some(&keys), cpu(7)) };
            for (l, level) in self.levels.iter().enumerate() {
                uav_tex(level, DXGI_FORMAT_R16G16B16A16_FLOAT, cpu(8 + l as u32));
            }
            uav_tex(&f.outputs[k], write_format(f.format), cpu(15));
            tables[k] = gpu_at(slot);
        }

        let groups = |s: [u32; 2]| (s[0].div_ceil(8), s[1].div_ceil(8));
        let all_uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: std::mem::ManuallyDrop::new(None) }),
            },
        };
        // SAFETY: an open list; our heap, root signature and pipelines, live for the run; tables written above;
        // resources that live at least as long as the list (the context's, kept by the caller until its lists have
        // run; the caller's inputs and pictures, likewise).
        unsafe {
            let dispatch = |pass: usize, table: D3D12_GPU_DESCRIPTOR_HANDLE, c: &Constants, size: [u32; 2]| {
                list.SetPipelineState(&shared.pipelines[pass]);
                list.SetComputeRoot32BitConstants(0, CONSTANTS, (c as *const Constants).cast(), 0);
                list.SetComputeRootDescriptorTable(1, table);
                let (x, y) = groups(size);
                list.Dispatch(x, y, 1);
                list.ResourceBarrier(std::slice::from_ref(&all_uav));
            };
            list.SetDescriptorHeaps(&[Some(shared.views.clone())]);
            if scale_depth {
                let slot = TABLES * TABLE + first % TABLES * DEPTH_TABLE;
                let [input, output] = DEPTH_RANGES;
                srv(f.depth, format_of(f.depth), cpu_at(slot, input.OffsetInDescriptorsFromTableStart));
                uav_tex(depth, DXGI_FORMAT_R32_FLOAT, cpu_at(slot, output.OffsetInDescriptorsFromTableStart));
                let sizes = [f.render, f.depth_size];
                let write = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
                list.ResourceBarrier(&[transition(depth, HISTORY_REST, write)]);
                list.SetComputeRootSignature(&shared.depth_root);
                list.SetPipelineState(&shared.pipelines[SCALE_DEPTH]);
                list.SetComputeRoot32BitConstants(0, DEPTH_CONSTANTS, sizes.as_ptr().cast(), 0);
                list.SetComputeRootDescriptorTable(1, gpu_at(slot));
                let (x, y) = groups(f.render);
                list.Dispatch(x, y, 1);
                list.ResourceBarrier(&[transition(depth, write, HISTORY_REST)]);
            }
            list.SetComputeRootSignature(&shared.root);
            if !show_b {
                dispatch(PREP, tables[0], &base, f.render);
            }
            for (k, table) in tables.into_iter().take(count).enumerate() {
                let mut c = base;
                c.t = (k + 1) as f32 / (count + 1) as f32;
                if !show_b {
                    for (pass, l) in frame_passes(self.fewer) {
                        c.level = l as u32;
                        // A thread to each cell of the (coarsest) level written.
                        let size = match pass {
                            DOWN => self.level_size[l + 1],
                            DOWN3 => self.level_size[l + DOWN_STEP],
                            UP => self.level_size[l],
                            RESOLVE | RESOLVE_FILL => f.size,
                            _ => f.render,
                        };
                        dispatch(pass, table, &c, size);
                    }
                } else {
                    dispatch(RESOLVE, table, &c, f.size);
                }
            }
            // This frame becomes the frame before.
            let copy = |from: &ID3D12Resource, to: &ID3D12Resource| {
                list.ResourceBarrier(&[
                    transition(from, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_SOURCE),
                    transition(to, HISTORY_REST, D3D12_RESOURCE_STATE_COPY_DEST),
                ]);
                list.CopyResource(to, from);
                list.ResourceBarrier(&[
                    transition(from, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
                    transition(to, D3D12_RESOURCE_STATE_COPY_DEST, HISTORY_REST),
                ]);
            };
            copy(f.picture, &history.picture);
            copy(depth, depth_a);
            copy(f.vectors, vectors_a);
        }
        history.recorded(f.render, f.vectors_scale, f.bare);
        Ok(replaced)
    }
}

/// Whether [`interface`] can run: its shader compiled (the first call compiles it).
pub(crate) fn interface_ready() -> bool {
    // Not waited for: while a worker compiles the passes the interface is not put back ([`ready`]).
    crate::host::host().is_some_and(|host| ready() && shared(&host.device).is_ok())
}

/// Records on `list` the title's interface put back over `outputs`, frames generated from its pictures without it:
/// where `picture` (the title's) and `hudless` (the same before the interface was drawn, [`crate::hudless`]) differ,
/// `picture`'s, unmoved, so the interface does not move with the scene. `picture` and `hudless` of `size` and
/// `format`, in the state of a shader's read outside the pixel stage; the outputs in that of unordered access; each
/// left as it was. Err: what failed.
pub(crate) fn interface(
    list: &ID3D12GraphicsCommandList,
    picture: &ID3D12Resource,
    hudless: &ID3D12Resource,
    outputs: &[ID3D12Resource],
    size: [u32; 2],
    format: DXGI_FORMAT,
) -> Result<(), String> {
    let host = crate::host::host().ok_or("no host device")?;
    let device = &host.device;
    let shared = shared(device)?;
    // SAFETY: live resources.
    let (a, b) = unsafe { (picture.GetDesc(), hudless.GetDesc()) };
    if (a.Width, a.Height) != (b.Width, b.Height) || read_format(a.Format) != read_format(b.Format) {
        return Err(format!(
            "the picture ({}x{} format {}) and the one without the interface ({}x{} format {}) differ",
            a.Width, a.Height, a.Format.0, b.Width, b.Height, b.Format.0
        ));
    }
    if outputs.len() > MOST as usize {
        return Err(format!(
            "{} interface outputs exceed the MVFG maximum of {}",
            outputs.len(),
            MOST
        ));
    }
    if outputs.is_empty() {
        return Ok(());
    }
    let mut flags = 0;
    if read_format(format) == DXGI_FORMAT_R16G16B16A16_FLOAT {
        flags |= F_HDR;
    }
    let constants = Constants { osz: size, flags, ..Default::default() };
    // One table a frame: t0 the picture, t1 the one without the interface, u9 the frame; the pass reads no other.
    let first = reserve_tables(&shared.next, outputs.len() as u32);
    let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: read_format(format),
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: write_format(format),
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
    };
    // The interface pass has the same output bound; avoid a heap allocation per frame.
    let mut tables: [D3D12_GPU_DESCRIPTOR_HANDLE; MOST as usize] =
        std::array::from_fn(|_| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0 });
    for (k, output) in outputs.iter().enumerate() {
        let slot = table_slot(first, k);
        let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: shared.cpu + ((slot + at) * shared.step) as usize };
        // SAFETY: live resources and slots of our heap.
        unsafe {
            device.CreateShaderResourceView(picture, Some(&srv), cpu(0));
            device.CreateShaderResourceView(hudless, Some(&srv), cpu(1));
            device.CreateUnorderedAccessView(output, None::<&ID3D12Resource>, Some(&uav), cpu(15));
        }
        tables[k] = D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: shared.gpu + u64::from(slot * shared.step),
        };
    }
    let all_uav = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: std::mem::ManuallyDrop::new(None) }),
        },
    };
    // SAFETY: an open list; our heap, root signature and pipeline, live for the run; tables written above; the
    // caller's resources live until the list has run.
    unsafe {
        // (the generator's writes to the frames finished before they are read here)
        list.ResourceBarrier(std::slice::from_ref(&all_uav));
        list.SetDescriptorHeaps(&[Some(shared.views.clone())]);
        list.SetComputeRootSignature(&shared.root);
        list.SetPipelineState(&shared.pipelines[INTERFACE]);
        list.SetComputeRoot32BitConstants(0, CONSTANTS, (&constants as *const Constants).cast(), 0);
        for table in tables.into_iter().take(outputs.len()) {
            list.SetComputeRootDescriptorTable(1, table);
            list.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
        }
        list.ResourceBarrier(std::slice::from_ref(&all_uav));
    }
    Ok(())
}

/// Converts a motion-vector multiplier from the source frame's render grid to the current frame's grid.
/// MVFG compares A's and B's motion in B's render-pixel units.
fn motion_scale_to_render_grid(scale: [f32; 2], source: [u32; 2], target: [u32; 2]) -> [f32; 2] {
    // Avoid divisions on the steady-state path; render grids usually remain unchanged.
    if source == target {
        return scale;
    }
    [
        scale[0] * target[0] as f32 / source[0].max(1) as f32,
        scale[1] * target[1] as f32 / source[1].max(1) as f32,
    ]
}

#[cfg(test)]
#[test]
fn previous_motion_scale_is_converted_to_current_render_grid() {
    assert_eq!(
        motion_scale_to_render_grid([1.0, 1.0], [1280, 720], [1920, 1080]),
        [1.5, 1.5]
    );
    assert_eq!(
        motion_scale_to_render_grid([0.5, 2.0], [1280, 720], [2560, 720]),
        [1.0, 2.0]
    );
    assert_eq!(
        motion_scale_to_render_grid([1.5, 1.5], [1920, 1080], [1280, 720]),
        [1.0, 1.0]
    );
    assert_eq!(
        motion_scale_to_render_grid([1.25, 0.5], [1920, 1080], [1920, 1080]),
        [1.25, 0.5]
    );
}

#[cfg(test)]
#[test]
fn descriptor_table_slots_wrap_at_ring_and_u32_boundaries() {
    assert_eq!(table_slot(TABLES - 1, 1), 0);
    assert_eq!(table_slot(u32::MAX, 1), 64 * TABLE);
    assert_eq!(table_slot(0, TABLES as usize), 0);
    assert_eq!(table_slot(7, 0), 7 * TABLE);

    // At the old counter's integer wrap, the 64 occupied slots are 0..64.
    // The ledger still admits 32 more; they must be 64..96, not 0..32.
    let next = AtomicU32::new(u32::MAX - 63);
    let mut ledger = Ledger::default();
    let occupied = reserve_tables(&next, 64);
    ledger.hold(1, 64);
    assert!(Ledger::fits(ledger.in_use(0), 32));
    let remaining = reserve_tables(&next, 32);
    for k in 0..32 {
        let slot = table_slot(remaining, k);
        assert!((0..64).all(|j| table_slot(occupied, j) != slot));
    }
    ledger.hold(2, 32);
    assert_eq!(ledger.in_use(0), TABLES);
    assert_eq!(next.load(Relaxed), 0);
    assert!(!Ledger::fits(ledger.in_use(0), 1));
    assert_eq!(ledger.in_use(1), 32);
    assert!(Ledger::fits(32, 64));
    assert_eq!(reserve_tables(&next, 64), 0);
}

/// Microbenchmark for the per-frame descriptor-handle collection strategy.
/// Run: `cargo test -p larp-gpu --lib mvfg::benchmark_descriptor_table_storage -- --ignored --nocapture`.
#[cfg(test)]
#[test]
#[ignore = "microbenchmark"]
fn benchmark_descriptor_table_storage() {
    use std::hint::black_box;
    use std::time::Instant;

    const ITERATIONS: u32 = 1_000_000;
    for outputs in [1usize, MOST as usize] {
        let count = black_box(outputs);
        let mut vec_checksum = 0u64;
        let start = Instant::now();
        for first in 0..ITERATIONS {
            let mut tables = Vec::with_capacity(count);
            for k in 0..count {
                tables.push(u64::from(table_slot(first, k)) * 32);
            }
            for table in tables {
                vec_checksum = vec_checksum.wrapping_add(black_box(table));
            }
        }
        let vec_elapsed = start.elapsed();

        let mut stack_checksum = 0u64;
        let start = Instant::now();
        for first in 0..ITERATIONS {
            let mut tables = [0u64; MOST as usize];
            for k in 0..count {
                tables[k] = u64::from(table_slot(first, k)) * 32;
            }
            for table in tables.into_iter().take(count) {
                stack_checksum = stack_checksum.wrapping_add(black_box(table));
            }
        }
        let stack_elapsed = start.elapsed();

        assert_eq!(
            vec_checksum, stack_checksum,
            "{count} outputs produced different descriptor sequences"
        );
        println!(
            "descriptor tables ({count} outputs, {ITERATIONS} frames): Vec={vec_elapsed:?}, stack={stack_elapsed:?}, checksum={vec_checksum}"
        );
    }
}

#[cfg(test)]
mod fewer_passes_tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::core::Interface;

    #[test]
    fn six_passes_build_every_level_the_sixteen_do() {
        let old: Vec<_> = frame_passes(false).collect();
        assert_eq!(old.len(), 16);
        assert_eq!(old[3..9], [0, 1, 2, 3, 4, 5].map(|l| (DOWN, l)));
        assert_eq!(old[9..15], [5, 4, 3, 2, 1, 0].map(|l| (UP, l)));
        assert_eq!(old[15], (RESOLVE, 0));
        let new: Vec<_> = frame_passes(true).collect();
        assert_eq!(new, [(CLEAR, 0), (KEYS, 0), (SCATTER, 0), (DOWN3, 0), (DOWN3, 3), (RESOLVE_FILL, 0)]);
    }

    /// Whether the compiler knows arrays of textures, which every pass declares (`lvl`). Wine's own
    /// (vkd3d-shader) answers E_NOTIMPL to the declaration, whatever else the source says.
    fn compiler_knows_texture_arrays() -> bool {
        use windows::Win32::Foundation::E_NOTIMPL;
        const ARRAY: &str = "RWTexture2D<float4> l[2] : register(u0); cbuffer C : register(b0) { uint n; };
            [numthreads(1, 1, 1)] void main() { l[n][uint2(0, 0)] = 0.0; }";
        match crate::host::compile(ARRAY, windows::core::s!("main"), windows::core::s!("cs_5_1")) {
            Ok(_) => true,
            Err(e) if crate::host::on_wine() && e.code() == E_NOTIMPL => false,
            Err(e) => panic!("an array of textures: {e}"),
        }
    }

    #[test]
    fn the_changed_passes_compile() {
        if !compiler_knows_texture_arrays() {
            eprintln!("not compiled: Wine's compiler has no arrays of textures");
            return;
        }
        for pass in [DOWN, RESOLVE, DOWN3, RESOLVE_FILL] {
            let source = format!("#define PASS {pass}\n{SOURCE}");
            let code = crate::host::compile(&source, windows::core::s!("main"), windows::core::s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("pass {pass}: {e}"));
            assert!(!code.is_empty());
        }
    }

    // host::alone_in_process waits in Command::output. Here the parent must
    // still be able to stop a child blocked inside a driver call.
    fn isolated_host(name: &str) -> Option<&'static crate::host::Host> {
        use std::process::{Command, Stdio};

        const CHILD: &str = "TEST_MVFG_CHILD";
        // The clock test alone warms the card for 70 half-second intervals.
        const LIMIT: Duration = Duration::from_secs(300);
        let exact = format!("mvfg::fewer_passes_tests::{name}");
        let args = ["--exact", exact.as_str(), "--ignored", "--nocapture"];
        if let Ok(marker) = std::env::var(CHILD) {
            assert_eq!(marker, exact);
            assert!(std::env::args().skip(1).eq(args), "expected an isolated MVFG test");
            let host = crate::host::host();
            if host.is_none() {
                eprintln!("SKIPPED: no D3D12 host");
            }
            return host;
        }

        let mut child = Command::new(std::env::current_exe().expect("this test binary"))
            .args(args)
            .env(CHILD, &exact)
            .stdout(Stdio::piped())
            .spawn()
            .expect("start isolated MVFG test");
        let deadline = Instant::now() + LIMIT;
        let pipe = child.stdout.take().expect("piped child stdout");
        let output = std::thread::Builder::new().spawn(move || std::io::read_to_string(pipe))
            .unwrap_or_else(|error| {
                let _ = child.kill();
                panic!("MVFG test could not read child output: {error}");
            });
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) if output.is_finished() => break status,
                Ok(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
                result => {
                    let killed = child.kill();
                    panic!("MVFG test {name} failed to finish within {LIMIT:?} ({result:?}, kill {killed:?})");
                }
            }
        };
        let said = output.join().unwrap().expect("read MVFG test output");
        print!("{said}");
        assert!(status.success() && said.contains("test result: ok. 1 passed;"), "{name} exited with {status}");
        None
    }

    // Signal retries and fence polling draw on the same time left since submission.
    fn wait_for_list(
        mut left: impl FnMut() -> Duration,
        mut signal: impl FnMut() -> bool,
        mut completed: impl FnMut() -> u64,
        mut removed: impl FnMut() -> bool,
        mut pause: impl FnMut(Duration),
    ) -> Result<(), &'static str> {
        let mut sent = false;
        while !left().is_zero() {
            if removed() {
                return Err("device removed");
            }
            if !sent {
                sent = signal();
            }
            if sent {
                match completed() {
                    1 => return Ok(()),
                    0 => {}
                    _ => return Err("unexpected fence value or device removal"),
                }
            }
            pause(left().min(Duration::from_millis(1)));
        }
        Err(if sent { "fence timed out" } else { "Signal timed out" })
    }

    #[test]
    fn signal_and_completion_share_one_deadline() {
        use std::cell::Cell;

        let run = |failures: u32, end: u64| {
            let left = Cell::new(Duration::from_millis(3));
            let mut attempts = 0;
            let mut reads = 0;
            let mut checks = 0;
            let result = wait_for_list(
                || left.get(),
                || { attempts += 1; attempts > failures },
                || { reads += 1; if reads == 1 { 0 } else { end } },
                || { checks += 1; assert!(checks <= 3); false },
                |slice| left.set(left.get() - slice),
            );
            assert_eq!(checks, 3);
            assert_eq!(attempts, failures.saturating_add(1).min(3));
            result
        };
        assert_eq!(run(0, 0), Err("fence timed out"));
        assert_eq!(run(u32::MAX, 1), Err("Signal timed out"));
        assert_eq!(run(2, 1), Err("fence timed out"));
        assert_eq!(run(1, 1), Ok(()));
        assert!(run(1, u64::MAX).is_err());
    }

    #[test]
    fn removal_ends_a_wait_even_with_a_zero_fence() {
        for sent in [false, true] {
            let mut checks = [false, true].into_iter();
            let mut budget = [3, 2, 1, 0].into_iter();
            let result = wait_for_list(
                || Duration::from_millis(budget.next().expect("wait exceeded budget")),
                || sent,
                || 0,
                || checks.next().expect("one check too many"),
                |_| {},
            );
            assert_eq!(result, Err("device removed"));
        }
    }

    // Declared last, before Execute. Even a panic must end the isolated child
    // before unwinding past the list, its allocator, queue and fence or the
    // caller's frame, context, replaced textures, query heap and buffers.
    // The shared descriptor heap, root signatures and PSOs are process globals.
    struct InFlight;

    impl Drop for InFlight {
        fn drop(&mut self) {
            std::process::exit(1);
        }
    }

    /// Runs what `record` puts on a direct list and waits for it.
    fn run(device: &ID3D12Device, mut record: impl FnMut(&ID3D12GraphicsCommandList)) -> ID3D12CommandQueue {
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        // SAFETY: the queue, list and allocator live until the fence is reached; `record`'s resources outlive the call.
        unsafe {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).unwrap();
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None).unwrap();
            record(&list);
            list.Close().unwrap();
            let lists = [Some(list.cast().unwrap())];
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            let in_flight = InFlight;
            queue.ExecuteCommandLists(&lists);
            let result = wait_for_list(
                || deadline.saturating_duration_since(Instant::now()),
                || queue.Signal(&fence, 1).is_ok(),
                || fence.GetCompletedValue(),
                || device.GetDeviceRemovedReason().is_err(),
                std::thread::sleep,
            );
            if let Err(reason) = result {
                eprintln!("MVFG test: direct list failed after submission ({reason})");
                std::process::exit(1);
            }
            std::mem::forget(in_flight);
            queue
        }
    }

    /// A buffer the processor reads or writes, and the place of a texture in it.
    fn staging(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, size: [u32; 2], format: DXGI_FORMAT, bytes: u32) -> (ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT) {
        let row = (size[0] * bytes).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: u64::from(row) * u64::from(size[1]),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let state = if kind == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_STATE_GENERIC_READ } else { D3D12_RESOURCE_STATE_COPY_DEST };
        let mut made: Option<ID3D12Resource> = None;
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        // SAFETY: plain creation of a buffer.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
        let place = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: size[0], Height: size[1], Depth: 1, RowPitch: row },
        };
        (made.unwrap(), place)
    }

    /// Copies between a texture's only level and its place in a buffer.
    fn copy(list: &ID3D12GraphicsCommandList, texture: &ID3D12Resource, buffer: &ID3D12Resource, place: D3D12_PLACED_SUBRESOURCE_FOOTPRINT, up: bool) {
        let mut in_texture = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(texture.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let mut in_buffer = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(buffer.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: place },
        };
        let (to, from) = if up { (&in_texture, &in_buffer) } else { (&in_buffer, &in_texture) };
        // SAFETY: an open list and live resources, kept by the caller until it has run; our references are dropped once.
        unsafe {
            list.CopyTextureRegion(to, 0, 0, 0, from, None);
            std::mem::ManuallyDrop::drop(&mut in_texture.pResource);
            std::mem::ManuallyDrop::drop(&mut in_buffer.pResource);
        }
    }

    fn texture<const N: usize>(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT, texel: impl Fn(u32, u32) -> [u8; N]) -> ID3D12Resource {
        assert!(matches!(N, 4 | 8));
        let made = make_resource(&texture_desc(size, format, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COPY_DEST, "a test input").unwrap();
        let (buffer, place) = staging(device, D3D12_HEAP_TYPE_UPLOAD, size, format, N as u32);
        let mut at = std::ptr::null_mut();
        // SAFETY: the mapping covers every row written.
        unsafe {
            buffer.Map(0, None, Some(&mut at)).unwrap();
            for y in 0..size[1] {
                for x in 0..size[0] {
                    let offset = (y * place.Footprint.RowPitch + x * N as u32) as usize;
                    at.cast::<u8>().add(offset).cast::<[u8; N]>().write(texel(x, y));
                }
            }
            buffer.Unmap(0, None);
        }
        run(device, |list| {
            copy(list, &made, &buffer, place, true);
            // SAFETY: an open list and a live texture.
            unsafe { list.ResourceBarrier(&[transition(&made, D3D12_RESOURCE_STATE_COPY_DEST, HISTORY_REST)]) };
        });
        made
    }

    fn read_texels<const N: usize>(device: &ID3D12Device, from: &ID3D12Resource, rest: D3D12_RESOURCE_STATES, size: [u32; 2], format: DXGI_FORMAT) -> Vec<[u8; N]> {
        assert!(matches!(N, 4 | 8));
        let (buffer, place) = staging(device, D3D12_HEAP_TYPE_READBACK, size, format, N as u32);
        run(device, |list| {
            // SAFETY: an open list and a live texture, left as it was.
            unsafe { list.ResourceBarrier(&[transition(from, rest, D3D12_RESOURCE_STATE_COPY_SOURCE)]) };
            copy(list, from, &buffer, place, false);
            // SAFETY: as above.
            unsafe { list.ResourceBarrier(&[transition(from, D3D12_RESOURCE_STATE_COPY_SOURCE, rest)]) };
        });
        let mut at = std::ptr::null_mut();
        // SAFETY: the copy has finished, and the mapping covers every row read.
        unsafe {
            buffer.Map(0, None, Some(&mut at)).unwrap();
            let texel = |x, y| at.cast::<u8>().add((y * place.Footprint.RowPitch + x * N as u32) as usize).cast::<[u8; N]>().read();
            let texels = (0..size[1]).flat_map(|y| (0..size[0]).map(move |x| (x, y))).map(|(x, y)| texel(x, y)).collect();
            buffer.Unmap(0, None);
            texels
        }
    }

    fn read(device: &ID3D12Device, from: &ID3D12Resource, rest: D3D12_RESOURCE_STATES, size: [u32; 2]) -> Vec<[u8; 4]> {
        read_texels(device, from, rest, size, DXGI_FORMAT_R8G8B8A8_UNORM)
    }

    /// The ordinary sixteen-pass path must not use motion outside the
    /// active render rectangle after a shrink, regardless of its history.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn a_shrunk_render_ignores_poisoned_level_zero_tail() {
        let Some(host) = isolated_host("a_shrunk_render_ignores_poisoned_level_zero_tail") else { return };
        let device = &host.device;
        const LARGEST: [u32; 2] = [203, 137];
        const SMALL: [u32; 2] = [119, 89];
        const SIZE: [u32; 2] = [301, 203];
        const COLOR: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;
        const MOTION: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
        const UAV: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let depth = texture(device, LARGEST, DXGI_FORMAT_R32_FLOAT, |_, _| 0.02f32.to_le_bytes());
        // All vectors move left by 16 render pixels (taking the host's
        // optional flip into account). At t=1/2, the right-hand gap of SMALL
        // contains (118,40), sharing a level-1 cell with inactive (119,40).
        // The interior at (32,40) has valid motion.
        let snorm = if switches() & 256 == 0 { -8192i16 } else { 8192i16 };
        let [lo, hi] = snorm.to_le_bytes();
        let vectors = texture(device, LARGEST, DXGI_FORMAT_R16G16_SNORM, |_, _| [lo, hi, 0, 0]);
        let picture_a = texture(device, SIZE, COLOR, |x, y| [x as u8, y as u8, 41, 255]);
        let picture_b = texture(device, SIZE, COLOR, |x, y| [(x + 23) as u8, y as u8, 97, 255]);
        // Valid, very far motion pointing the other way (half: 32,16,0,1).
        // The unbounded PASS 4 would prefer it to active motion of depth 0.02.
        let poison = [0x00, 0x50, 0x00, 0x4c, 0x00, 0x00, 0x00, 0x3c];
        let pictures = [[0; 8], poison].map(|tail| {
            let mut context = Context::make(SIZE, COLOR, LARGEST).unwrap();
            context.fewer = false;
            let outputs = [make_resource(
                &texture_desc(SIZE, COLOR, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                UAV,
                "a test output",
            ).unwrap()];
            let generate = |render, picture: &ID3D12Resource| {
                let frame = Frame {
                    depth: &depth,
                    vectors: &vectors,
                    picture,
                    outputs: &outputs,
                    size: SIZE,
                    format: COLOR,
                    render,
                    depth_size: render,
                    vectors_scale: [64.0, 64.0],
                    planes: [0.1, 10_000.0],
                    depth_inverted: true,
                    reset: false,
                    bare: false,
                };
                run(device, |list| assert!(context.generate(list, &frame).unwrap().is_none()));
            };
            generate(LARGEST, &picture_a);
            let seed = texture(device, LARGEST, MOTION, |x, y| {
                if x < SMALL[0] && y < SMALL[1] { [0; 8] } else { tail }
            });
            run(device, |list| {
                let level = &context.levels[0];
                // SAFETY: matching whole texture descriptors; seed and level
                // are held until run waits for the recorded copy to finish.
                unsafe {
                    list.ResourceBarrier(&[
                        transition(&seed, HISTORY_REST, D3D12_RESOURCE_STATE_COPY_SOURCE),
                        transition(level, UAV, D3D12_RESOURCE_STATE_COPY_DEST),
                    ]);
                    list.CopyResource(level, &seed);
                    list.ResourceBarrier(&[
                        transition(level, D3D12_RESOURCE_STATE_COPY_DEST, UAV),
                        transition(&seed, D3D12_RESOURCE_STATE_COPY_SOURCE, HISTORY_REST),
                    ]);
                }
            });
            generate(SMALL, &picture_b);
            let filled = read_texels::<8>(device, &context.levels[0], UAV, LARGEST, MOTION);
            let sample = |x: u32, y: u32| filled[(y * LARGEST[0] + x) as usize];
            let interior = sample(32, 40);
            assert_eq!(interior[..2], [0, 0xcc], "active motion is -16 in half precision");
            assert_eq!(interior[6..], [0, 0x3c], "active motion is valid");
            assert_eq!(sample(118, 40), interior, "the rightmost hole must take active motion; tail={tail:x?}");
            read(device, &outputs[0], UAV, SIZE)
        });
        assert_eq!(pictures[0], pictures[1], "inactive tail must not change generated pixels");
        eprintln!("MVFG_POISONED_TAIL_VALIDATED");
    }

    /// A box near the camera moves over a far ground that moves the other way, so gaps open on every side: both ways
    /// give the same bytes, also after the render size went down.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn six_passes_give_the_picture_of_the_sixteen() {
        let Some(host) = isolated_host("six_passes_give_the_picture_of_the_sixteen") else { return };
        let device = &host.device;
        const SIZE: [u32; 2] = [301, 203];
        const LARGEST: [u32; 2] = [203, 137];
        let format = DXGI_FORMAT_R8G8B8A8_UNORM;
        let output = || {
            let desc = texture_desc(SIZE, format, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
            make_resource(&desc, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "a test output").unwrap()
        };
        let ways = [false, true].map(|fewer| {
            let mut context = Context::make(SIZE, format, LARGEST).unwrap();
            context.fewer = fewer;
            (context, [output(), output(), output()])
        });
        let mut mixed = 0;
        // (the render size, where the box is)
        for (n, (render, left)) in [(LARGEST, 20u32), (LARGEST, 48), ([120, 90], 40), ([120, 90], 62)].into_iter().enumerate() {
            let inside = |x: u32, y: u32| (left..left + 40).contains(&x) && (25..70).contains(&y);
            let depth = texture(device, LARGEST, DXGI_FORMAT_R32_FLOAT, |x, y| {
                (if inside(x, y) { 0.02f32 } else { 0.0005 + 0.00001 * (y % 7) as f32 }).to_le_bytes()
            });
            let vectors = texture(device, LARGEST, DXGI_FORMAT_R16G16_SNORM, |x, y| {
                // Scaled by 64 below.
                let m: [f32; 2] = if inside(x, y) { [-28.0, 3.0] } else { [17.0, -9.0] };
                let [a, b] = m.map(|m| ((m / 64.0 * 32767.0) as i16).to_le_bytes());
                [a[0], a[1], b[0], b[1]]
            });
            let picture = texture(device, SIZE, format, |x, y| {
                let k = (x / 5 * 37 + y / 4 * 91 + n as u32 * 53) as u8;
                [k, k.wrapping_mul(3), (x + y) as u8, 255]
            });
            let shown = ways.each_ref().map(|(context, outputs)| {
                let frame = Frame {
                    depth: &depth,
                    vectors: &vectors,
                    picture: &picture,
                    outputs,
                    size: SIZE,
                    format,
                    render,
                    depth_size: render,
                    vectors_scale: [64.0, 64.0],
                    planes: [0.1, 10_000.0],
                    depth_inverted: true,
                    reset: false,
                    bare: false,
                };
                let mut replaced = None;
                run(device, |list| replaced = context.generate(list, &frame).unwrap());
                assert!(replaced.is_none() || n == 0);
                outputs.each_ref().map(|o| read(device, o, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, SIZE))
            });
            for (k, (old, new)) in shown[0].iter().zip(&shown[1]).enumerate() {
                let differ = old.iter().zip(new).filter(|(a, b)| a != b).count();
                assert_eq!(differ, 0, "frame {n}, generated {k}: {differ} of {} pixels differ", old.len());
            }
            // Not only the title's own picture shown twice.
            let own = read(device, &picture, HISTORY_REST, SIZE);
            mixed += usize::from(n > 0 && shown[0][1] != own);
        }
        assert_eq!(mixed, 3, "the later frames were generated");
    }

    /// A larger frame leaves its motion in level 0 past the part a smaller one uses. Two runs that differ only in
    /// that larger frame's motion give the same bytes once the frame before is the same again. Everything moves up,
    /// so the lowest rows are a gap whose coarser cells reach into what was left there. The coarser levels are
    /// compared too: in a gap the resolve can put the title's own motion over the pyramid's, and the picture then
    /// does not tell what the pyramid took.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn a_larger_frames_motion_does_not_show_in_a_smaller_one() {
        let Some(host) = isolated_host("a_larger_frames_motion_does_not_show_in_a_smaller_one") else { return };
        let device = &host.device;
        const SIZE: [u32; 2] = [301, 203];
        const LARGEST: [u32; 2] = [203, 137];
        const SMALLER: [u32; 2] = [120, 90];
        let format = DXGI_FORMAT_R8G8B8A8_UNORM;
        let depth = texture(device, LARGEST, DXGI_FORMAT_R32_FLOAT, |_, _| 0.0005f32.to_le_bytes());
        // Scaled by 64 below.
        let moving = |m: [f32; 2]| {
            let [a, b] = m.map(|m| ((m / 64.0 * 32767.0) as i16).to_le_bytes());
            texture(device, LARGEST, DXGI_FORMAT_R16G16_SNORM, |_, _| [a[0], a[1], b[0], b[1]])
        };
        let up = moving([0.0, -20.0]);
        let pictures = [0u32, 1, 2].map(|n| {
            texture(device, SIZE, format, |x, y| {
                let k = (x / 5 * 37 + y / 4 * 91 + n * 53) as u8;
                [k, k.wrapping_mul(3), (x + y) as u8, 255]
            })
        });
        let own = read(device, &pictures[2], HISTORY_REST, SIZE);
        for fewer in [false, true] {
            let shown = [[24.0, 10.0], [-24.0, -10.0]].map(|left_behind| {
                let mut context = Context::make(SIZE, format, LARGEST).unwrap();
                context.fewer = fewer;
                let output = {
                    let desc = texture_desc(SIZE, format, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                    [make_resource(&desc, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "a test output").unwrap()]
                };
                let larger = moving(left_behind);
                // Generation begins with the second frame, so the larger size goes twice.
                for (vectors, picture, render) in
                    [(&larger, 0, LARGEST), (&larger, 1, LARGEST), (&up, 0, SMALLER), (&up, 1, SMALLER), (&up, 2, SMALLER)]
                {
                    let frame = Frame {
                        depth: &depth,
                        vectors,
                        picture: &pictures[picture],
                        outputs: &output,
                        size: SIZE,
                        format,
                        render,
                        depth_size: render,
                        vectors_scale: [64.0, 64.0],
                        planes: [0.1, 10_000.0],
                        depth_inverted: true,
                        reset: false,
                        bare: false,
                    };
                    let mut replaced = None;
                    run(device, |list| replaced = context.generate(list, &frame).unwrap());
                    drop(replaced);
                }
                let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
                let motion = DXGI_FORMAT_R16G16B16A16_FLOAT;
                let coarser: Vec<Vec<[u8; 8]>> = (1..=LEVELS)
                    .map(|l| read_texels(device, &context.levels[l], uav, context.level_size[l], motion))
                    .collect();
                (read(device, &output[0], uav, SIZE), coarser)
            });
            let [(shown_a, coarser_a), (shown_b, coarser_b)] = &shown;
            for (l, (a, b)) in (1..).zip(coarser_a.iter().zip(coarser_b)) {
                let differ = a.iter().zip(b).filter(|(a, b)| a != b).count();
                assert_eq!(differ, 0, "fewer passes {fewer}, level {l}: {differ} of {} cells differ", a.len());
            }
            let differ = shown_a.iter().zip(shown_b).filter(|(a, b)| a != b).count();
            assert_eq!(differ, 0, "fewer passes {fewer}: {differ} of {} pixels differ", own.len());
            assert_ne!(*shown_a, own, "the frame was generated");
        }
    }

    /// A camera turn: what is near the camera stands still on the screen, and the sky behind it moves `TURN` to the
    /// right each frame. The depth and the vectors are two thirds of the picture's size, as under an upscaler, and
    /// the picture's outlines are soft. `many` adds thin trunks all over the picture. With `walls` there is no sky:
    /// a wall 10 m off, in bands, moves as the sky did, and behind it a wall 60 m off moves a third as far. With
    /// `shrunk` the last frame's depth and vectors are three quarters as large each way as the others'.
    struct Turn {
        size: [u32; 2],
        render: [u32; 2],
        many: bool,
        walls: bool,
        shrunk: bool,
    }

    /// How far a generated picture of a [`Turn`] is from the true one ([`Turn::wrong`]).
    struct Off {
        /// Places of clear sky that are off by more than 20 of 255, and how many places of clear sky there are.
        dots: usize,
        clear: usize,
        /// The same for those of them whose sample in the frame before or in the frame after lies within three
        /// pixels of something near: the places an outline can be carried to.
        by_outline: usize,
        outline_places: usize,
        /// `by_outline` by tenth of the picture's width, left to right.
        across: [usize; 10],
        /// The mean difference of all places.
        mean: f64,
        /// With walls: places of the nearer wall, two pixels inside a band, that an outline can be carried to;
        /// those of them that are off by more than 20 of 255; and the sum of their differences.
        wall: usize,
        wall_off: usize,
        wall_sum: u64,
    }

    impl Turn {
        /// The sky's way in a frame, for a picture 270 high, as all lengths here.
        const TURN: f32 = 36.0;

        /// The width of a band of the nearer wall, and of the gap to the next.
        const BAND: f32 = 11.0;

        fn unit(&self) -> f32 {
            self.size[1] as f32 / 270.0
        }

        /// With walls: is the nearer wall at `x` of the picture (in its pixels) at `frame`?
        fn wall(&self, x: f32, frame: f32) -> bool {
            self.walls && ((x / self.unit() - frame * Self::TURN) / Self::BAND).floor().rem_euclid(2.0) == 0.0
        }

        /// The size of the depth and the vectors of frame `n` of `0..=last`.
        fn render_of(&self, n: u32, last: u32) -> [u32; 2] {
            if self.shrunk && n == last {
                self.render.map(|side| side * 3 / 4)
            } else {
                self.render
            }
        }

        /// Is something near at this place of the picture (in its pixels)?
        fn near(&self, x: f32, y: f32) -> bool {
            let (x, y) = (x / self.unit(), y / self.unit());
            let lean = |slope: f32| slope * (y - 135.0);
            let trunk = |at: f32, slope: f32, half: f32| (x - at - lean(slope)).abs() < half && (40.0..250.0).contains(&y);
            // One alone; two whose facing sides are one turn apart, so a place of the sky between them has both of
            // its samples beside one; one half a turn from the right side, where the later frame has no sample.
            trunk(110.0, 0.35, 7.0)
                || trunk(230.0, 0.35, 5.0)
                || trunk(240.0 + Self::TURN, 0.35, 5.0)
                || trunk(452.0, 0.1, 5.0)
                || (x - 160.0).powi(2) + (y - 70.0).powi(2) < 22.0 * 22.0
                || (self.many && y > 20.0 && {
                    let across = x - lean(0.2);
                    (across - 19.0 * (across / 19.0).round()).abs() < 1.5
                })
        }

        /// How much of a pixel of the picture is covered by something near.
        fn cover(&self, x: u32, y: u32) -> f32 {
            let at = |dx: f32, dy: f32| self.near(x as f32 + dx, y as f32 + dy);
            let corners = [at(0.0, 0.0), at(1.0, 0.0), at(0.0, 1.0), at(1.0, 1.0)];
            if corners.iter().all(|c| *c == corners[0]) {
                return f32::from(u8::from(corners[0]));
            }
            let inside = (0..16).filter(|k| at((0.5 + (k % 4) as f32) / 4.0, (0.5 + (k / 4) as f32) / 4.0)).count();
            inside as f32 / 16.0
        }

        fn pixel(&self, x: u32, y: u32, frame: f32) -> [u8; 4] {
            let (sx, sy) = ((x as f32 + 0.5) / self.unit() - frame * Self::TURN, (y as f32 + 0.5) / self.unit());
            let pattern = |sx: f32| 0.62 + 0.2 * (sx / 41.0).sin() * (sy / 29.0).cos();
            let c = if !self.walls {
                pattern(sx)
            } else if self.wall(x as f32 + 0.5, frame) {
                // The nearer wall is light and finely patterned; the farther one is the sky's pattern at half its light.
                0.75 + 0.1 * (sx / 2.0).sin() * (sy / 3.0).cos()
            } else {
                0.5 * pattern((x as f32 + 0.5) / self.unit() - frame * Self::TURN / 3.0)
            };
            let k = self.cover(x, y);
            let mix = |sky: f32, thing: f32| ((sky * (1.0 - k) + thing * k) * 255.0).round() as u8;
            [mix(c * 0.85, 0.10), mix(c * 0.93, 0.11), mix(c, 0.09), 255]
        }

        /// The middle of a texel of the depth and the vectors of the size `render`, in the picture's pixels.
        fn middle(&self, render: [u32; 2], x: u32, y: u32) -> (f32, f32) {
            ((x as f32 + 0.5) * self.size[0] as f32 / render[0] as f32, (y as f32 + 0.5) * self.size[1] as f32 / render[1] as f32)
        }

        /// Generates the frame between each two of the title's frames `0..=last`, with the rules `off` (the shader's
        /// flags); the last one generated, and with `clock` what each generation but the first took the card, in ms,
        /// with the card's clock right after it ([`clock_now`]).
        fn generated(&self, device: &ID3D12Device, off: u32, last: u32, clock: bool) -> (Vec<[u8; 4]>, Vec<(f64, Option<u32>)>) {
            const VECTORS: f32 = 256.0;
            let format = DXGI_FORMAT_R8G8B8A8_UNORM;
            let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            let mut context = Context::make(self.size, format, self.render).unwrap();
            context.off = off;
            // A card left idle between two measures lowers its clock, which a title never lets it do: a second
            // context keeps it busy for half a second before each measure, sixteen generations to a list.
            let warm = clock.then(|| Context::make(self.size, format, self.render).unwrap());
            let output = make_resource(&texture_desc(self.size, format, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS), uav, "a test output").unwrap();
            let mut took = Vec::new();
            for n in 0..=last {
                // (A smaller frame uses the upper left part of its textures.)
                let render = self.render_of(n, last);
                let near = |x: u32, y: u32| {
                    let (x, y) = self.middle(render, x, y);
                    self.near(x, y)
                };
                let wall = |x: u32, y: u32| self.wall(self.middle(render, x, y).0, n as f32);
                // 3 m in front of the camera, and the sky; or the walls, 10 m and 60 m off.
                let behind = |x: u32, y: u32| if !self.walls {
                    0.0f32
                } else if wall(x, y) {
                    0.01
                } else {
                    0.1 / 60.0
                };
                let depth = texture(device, self.render, DXGI_FORMAT_R32_FLOAT, |x, y| (if near(x, y) { 0.0333f32 } else { behind(x, y) }).to_le_bytes());
                // Where the sky was a frame earlier, in texels; the farther wall a third of it.
                let back = -Self::TURN * self.unit() * render[0] as f32 / self.size[0] as f32;
                let [lo, hi] = ((back / VECTORS * 32767.0).round() as i16).to_le_bytes();
                let [lo3, hi3] = ((back / 3.0 / VECTORS * 32767.0).round() as i16).to_le_bytes();
                let vectors = texture(device, self.render, DXGI_FORMAT_R16G16_SNORM, |x, y| {
                    if near(x, y) {
                        [0; 4]
                    } else if self.walls && !wall(x, y) {
                        [lo3, hi3, 0, 0]
                    } else {
                        [lo, hi, 0, 0]
                    }
                });
                let picture = texture(device, self.size, format, |x, y| self.pixel(x, y, n as f32));
                let frame = Frame {
                    depth: &depth,
                    vectors: &vectors,
                    picture: &picture,
                    outputs: std::slice::from_ref(&output),
                    size: self.size,
                    format,
                    render,
                    depth_size: render,
                    vectors_scale: [VECTORS; 2],
                    planes: [0.1, 10_000.0],
                    depth_inverted: true,
                    reset: n == 0,
                    bare: false,
                };
                if let Some(warm) = &warm {
                    let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
                    while std::time::Instant::now() < until {
                        let mut left = Vec::new();
                        run(device, |list| {
                            for _ in 0..16 {
                                left.extend(warm.generate(list, &frame).unwrap());
                            }
                        });
                        drop(left);
                    }
                }
                // (What the context no longer needs lives until the card is done.)
                let mut left = None;
                let ms = timed(device, clock, |list| left = context.generate(list, &frame).unwrap());
                drop(left);
                if n > 0 {
                    took.extend(ms.map(|ms| (ms, clock_now())));
                }
            }
            (read(device, &output, uav, self.size), took)
        }

        /// `got` against the true picture at `frame`. Clear sky is sky with nothing near within two pixels.
        fn wrong(&self, got: &[[u8; 4]], frame: f32) -> Off {
            let [w, h] = self.size;
            let places = || (0..h).flat_map(move |y| (0..w).map(move |x| (x, y)));
            let cover: Vec<bool> = places().map(|(x, y)| self.cover(x, y) > 0.0).collect();
            // Is something near within `by` pixels of each place?
            let spread = |by: u32| -> Vec<bool> {
                let row: Vec<bool> =
                    places().map(|(x, y)| (x.saturating_sub(by)..=(x + by).min(w - 1)).any(|u| cover[(y * w + u) as usize])).collect();
                places().map(|(x, y)| (y.saturating_sub(by)..=(y + by).min(h - 1)).any(|v| row[(v * w + x) as usize])).collect()
            };
            let (close, beside) = (spread(2), spread(3));
            // The sky's way from the frame before to this picture and from it to the frame after, in pixels.
            let way = Self::TURN * self.unit();
            let (from, to) = ((way * frame.fract()).round() as i64, (way * (1.0 - frame.fract())).round() as i64);
            let near_at = |x: i64, y: u32| (0..i64::from(w)).contains(&x) && beside[(i64::from(y) * i64::from(w) + x) as usize];
            let mut off = Off { dots: 0, clear: 0, by_outline: 0, outline_places: 0, across: [0; 10], mean: 0.0, wall: 0, wall_off: 0, wall_sum: 0 };
            let mut sum = 0u64;
            for (x, y) in places() {
                let at = (y * w + x) as usize;
                let want = self.pixel(x, y, frame);
                let by = (0..3).map(|k| got[at][k].abs_diff(want[k])).max().unwrap_or(0);
                sum += u64::from(by);
                if close[at] {
                    continue;
                }
                let dot = usize::from(by > 20);
                off.clear += 1;
                off.dots += dot;
                if near_at(i64::from(x) - from, y) || near_at(i64::from(x) + to, y) {
                    off.outline_places += 1;
                    off.by_outline += dot;
                    off.across[(x * 10 / w) as usize] += dot;
                    let on_wall = |dx: f32| self.wall(x as f32 + 0.5 + dx, frame);
                    if on_wall(0.0) && on_wall(-2.0) && on_wall(2.0) {
                        off.wall += 1;
                        off.wall_off += dot;
                        off.wall_sum += u64::from(by);
                    }
                }
            }
            off.mean = sum as f64 / f64::from(w * h);
            off
        }
    }

    /// As [`run`]; with `clock`, what the list took on the card's clock, in ms.
    fn timed(device: &ID3D12Device, clock: bool, mut record: impl FnMut(&ID3D12GraphicsCommandList)) -> Option<f64> {
        if !clock {
            run(device, record);
            return None;
        }
        let (back, _) = staging(device, D3D12_HEAP_TYPE_READBACK, [4, 1], DXGI_FORMAT_R8G8B8A8_UNORM, 4);
        // SAFETY: as in `run`; the two stamps are written before the buffer that holds them is read.
        unsafe {
            let mut heap: Option<ID3D12QueryHeap> = None;
            let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 };
            device.CreateQueryHeap(&desc, &mut heap).unwrap();
            let heap = heap.unwrap();
            let queue = run(device, |list| {
                list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                record(list);
                list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                list.ResolveQueryData(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &back, 0);
            });
            let mut at = std::ptr::null_mut();
            back.Map(0, None, Some(&mut at)).unwrap();
            let [from, to] = at.cast::<[u64; 2]>().read();
            back.Unmap(0, None);
            Some((to - from) as f64 * 1000.0 / queue.GetTimestampFrequency().unwrap() as f64)
        }
    }

    /// The card's clock now, in MHz, where NVIDIA's tool is there to ask.
    fn clock_now() -> Option<u32> {
        let asked = ["--query-gpu=clocks.current.graphics", "--format=csv,noheader,nounits"];
        let said = std::process::Command::new("nvidia-smi").args(asked).output().ok()?;
        String::from_utf8_lossy(&said.stdout).lines().next()?.trim().parse().ok()
    }

    /// The measures of [`Turn::generated`] that count, least first, and the clocks seen with all of them. A measure
    /// taken at a clock under half of the highest seen is left out.
    fn counted(took: &[(f64, Option<u32>)]) -> (Vec<f64>, String) {
        let clocks = || took.iter().filter_map(|t| t.1);
        let highest = clocks().max();
        let mut ms: Vec<f64> = took.iter().filter(|t| t.1.zip(highest).is_none_or(|(mhz, top)| mhz * 2 >= top)).map(|t| t.0).collect();
        ms.sort_by(f64::total_cmp);
        let seen = match (clocks().min(), highest) {
            (Some(low), Some(high)) => format!("{low} to {high} MHz"),
            _ => "not known".to_owned(),
        };
        (ms, seen)
    }

    const NOFRINGE: u32 = 0x8000_0000;
    /// The rule as it was before the corners and the second sample ([`switches`]).
    const NOBESIDE: u32 = 1024;
    /// The rule without its check that the place taken is of the sample's surface.
    const BESIDEANY: u32 = 2048;
    /// The rule taking a sample again for the sky only.
    const BESIDESKY: u32 = 4096;

    /// On a camera turn a sample of the sky taken right beside something near carries that thing's soft outline
    /// into the sky: a line of dots half a turn away from it. Counted where an outline can be carried to, the rule
    /// as it was must leave fewer than no rule, and the rule fewer again; elsewhere it changes nothing.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn a_camera_turn_leaves_fewer_outlines_in_the_sky() {
        let Some(host) = isolated_host("a_camera_turn_leaves_fewer_outlines_in_the_sky") else { return };
        let scene = Turn { size: [960, 540], render: [640, 360], many: false, walls: false, shrunk: false };
        let [with, before, without] =
            [0, NOBESIDE, NOFRINGE].map(|off| scene.wrong(&scene.generated(&host.device, off, 3, false).0, 2.5));
        println!(
            "sky off by more than 20 of 255 where an outline can be carried to, of {} places: {} with the rule, {} with the rule as it was, {} without; by tenth of the width {:?}, {:?}, {:?}",
            with.outline_places, with.by_outline, before.by_outline, without.by_outline, with.across, before.across, without.across
        );
        println!(
            "in the rest of the clear sky, of {} places: {}, {}, {}; mean difference of the whole picture {:.3}, {:.3}, {:.3}",
            with.clear - with.outline_places,
            with.dots - with.by_outline,
            before.dots - before.by_outline,
            without.dots - without.by_outline,
            with.mean,
            before.mean,
            without.mean
        );
        assert!(with.clear > 300_000 && with.outline_places > 10_000, "the scene has its sky: {} {}", with.clear, with.outline_places);
        assert!(before.by_outline < without.by_outline, "the rule as it was took some away: {} of {}", before.by_outline, without.by_outline);
        assert!(
            with.by_outline * 10 < before.by_outline * 9,
            "the corners and the second sample take more: {} of {}",
            with.by_outline,
            before.by_outline
        );
        assert!(with.mean <= before.mean, "and the picture as a whole is no further from the true one: {} {}", with.mean, before.mean);
        let rest = |off: &Off| off.dots - off.by_outline;
        assert!(rest(&with) <= rest(&before), "nor the rest of the clear sky: {} {}", rest(&with), rest(&before));
    }

    /// No sky: a nearer wall in bands before a farther one that moves otherwise. A sample of the nearer wall
    /// beside something near must not be taken again from the farther wall behind it, which has another color;
    /// nor where the later frame's depth and vectors are smaller than the earlier one's.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn a_walls_sample_beside_something_near_is_not_taken_from_a_farther_wall() {
        let Some(host) = isolated_host("a_walls_sample_beside_something_near_is_not_taken_from_a_farther_wall") else { return };
        let of = |scene: &Turn, off: u32| scene.wrong(&scene.generated(&host.device, off, 3, false).0, 2.5);
        let show = |name: &str, off: &Off| {
            println!(
                "{name}: the nearer wall off by more than 20 of 255 where an outline can be carried to, {} of {} places, mean difference there {:.3}; all such places, {} of {}; mean difference of the whole picture {:.3}",
                off.wall_off,
                off.wall,
                off.wall_sum as f64 / off.wall.max(1) as f64,
                off.by_outline,
                off.outline_places,
                off.mean
            );
        };
        let scene = Turn { size: [960, 540], render: [640, 360], many: false, walls: true, shrunk: false };
        let [with, sky, any, before, without] = [0, BESIDESKY, BESIDEANY, NOBESIDE, NOFRINGE].map(|off| of(&scene, off));
        show("with the rule", &with);
        show("with it for the sky only", &sky);
        show("where it takes any place that is not nearer", &any);
        show("with the rule as it was", &before);
        show("without", &without);
        assert!(with.wall > 1_000, "the scene has its nearer wall: {}", with.wall);
        assert!(with.wall_off < any.wall_off, "the farther wall is taken for the nearer one less: {} of {}", with.wall_off, any.wall_off);
        assert!(with.wall_off <= before.wall_off, "and the nearer wall is no worse than by the rule as it was: {} of {}", with.wall_off, before.wall_off);
        let smaller = Turn { size: [960, 540], render: [640, 360], many: false, walls: true, shrunk: true };
        let [with, any] = [0, BESIDEANY].map(|off| of(&smaller, off));
        show("the later frame smaller, with the rule", &with);
        show("the later frame smaller, where it takes any place that is not nearer", &any);
        assert!(with.wall > 1_000, "the scene has its nearer wall: {}", with.wall);
        assert!(with.wall_off <= any.wall_off, "nor with a smaller later frame: {} of {}", with.wall_off, any.wall_off);
    }

    /// What the rule costs the card at 2560x1440 from 1707x960, with few outlines in the picture and with many, and
    /// with walls in place of the sky.
    #[test]
    #[ignore = "requires a hardware D3D12 device; run alone"]
    fn what_the_outline_rule_costs_on_this_card() {
        let Some(host) = isolated_host("what_the_outline_rule_costs_on_this_card") else { return };
        for (many, walls) in [(false, false), (true, false), (false, true)] {
            let scene = Turn { size: [2560, 1440], render: [1707, 960], many, walls, shrunk: false };
            let rules: &[(&str, u32)] = if walls {
                &[("with the rule", 0), ("with it for the sky only", BESIDESKY), ("with the rule as it was", NOBESIDE), ("without", NOFRINGE)]
            } else {
                &[("with the rule", 0), ("with the rule as it was", NOBESIDE), ("without", NOFRINGE)]
            };
            for &(name, off) in rules {
                let (got, took) = scene.generated(&host.device, off, 6, true);
                let (ms, clocks) = counted(&took);
                let off = scene.wrong(&got, 5.5);
                println!(
                    "many outlines {many}, walls {walls}, {name}: a generated frame takes the card {:.3} ms at the least (of {} counted, {} left out at a low clock; median {:.3}, most {:.3}; the card's clock {clocks}); sky off {} of {}, where an outline can be carried to {} of {}, mean difference {:.3}",
                    ms[0],
                    ms.len(),
                    took.len() - ms.len(),
                    ms[ms.len() / 2],
                    ms[ms.len() - 1],
                    off.dots,
                    off.clear,
                    off.by_outline,
                    off.outline_places,
                    off.mean
                );
            }
        }
    }
}
