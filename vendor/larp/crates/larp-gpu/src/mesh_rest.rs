//! A mesh pipeline is never left bound behind its own draws on an Intel
//! card under Windows. By MaxiMaster3557's cnf-larp-arc-b580 (`dbcc799f`,
//! `ed0a635e`), the Arc B580 hung (`DXGI_ERROR_DEVICE_HUNG`, page fault in the
//! driver's `0x8000...` address range) whenever a mesh pipeline stayed bound
//! on a list while copies, clears, dispatches, barriers or list close were
//! recorded after it (#2246).
//!
//! So a list that has a mesh pipeline bound gets a plain vertex pipeline (the
//! rest pipeline) before other work is recorded into it (`HostList::leave_mesh`).
//! A run of identical mesh dispatches with nothing recorded between them keeps
//! its one bind.
//!
//! `LARP_MESH_REST`: `off`/`0` (never), `bind`/`1`/`on` (bind the rest
//! pipeline), `draw`/`2` (bind it and draw one clipped point, for drivers that
//! only take in a pipeline at a draw). Default: `bind` on an Intel card under
//! Windows (`crate::host::is_intel`), `off` on every other host, where a list
//! never notes a mesh bind and nothing here is recorded.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_POINTLIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::s;

/// Since the last frame line: mesh pipelines bound on host lists, rest
/// pipelines bound, and rest draws ([`line`]).
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// A mesh pipeline was bound on a host list while the diagnostic mode is enabled.
pub(crate) fn note_mesh_bind(mode: Mode) {
    note_mesh_bind_count(mode, &COUNTS);
}

/// Logs per-frame mesh and rest bind counts alongside the frame-rate line.
pub(crate) fn line(frames: f64) {
    let alone = ALONE.swap(0, Ordering::Relaxed);
    if alone > 0 {
        tracing::info!("mesh draws between two barriers per frame (LARP_MESH_FENCE): {:.1}", alone as f64 / frames);
    }
    let waited = WAITED.swap(0, Ordering::Relaxed);
    if waited > 0 {
        tracing::info!(
            "mesh draws that waited for the ones before them per frame (LARP_MESH_FENCE=0 turns that off): {:.1}",
            waited as f64 / frames
        );
    }
    let mode = mode();
    let Some([mesh, rests, draws]) = drain_counts(mode, &COUNTS) else {
        return;
    };
    let [mesh, rests, draws] = [mesh, rests, draws].map(|count| count as f64 / frames);
    if mesh + rests > 0.0 {
        tracing::info!(
            "mesh pipelines per frame (LARP_MESH_REST={mode:?}): {mesh:.1} bound, {rests:.1} rest pipelines bound ({draws:.1} with a draw)"
        );
    }
}

/// What [`record`] does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Off,
    Bind,
    Draw,
}

/// [`Mode`], from `LARP_MESH_REST` or the host GPU vendor. Asked first when a list binds a
/// mesh pipeline, so after the host device is made.
pub(crate) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = match std::env::var("LARP_MESH_REST").ok().as_deref().map(str::trim) {
            Some("off" | "0") => Mode::Off,
            Some("bind" | "1" | "on") => Mode::Bind,
            Some("draw" | "2") => Mode::Draw,
            _ if crate::host::is_intel() => Mode::Bind,
            _ => Mode::Off,
        };
        if mode != Mode::Off {
            tracing::info!(?mode, "mesh pipelines are unbound before other work (LARP_MESH_REST)");
        }
        mode
    })
}

fn note_mesh_bind_count(mode: Mode, counts: &[AtomicU64; 3]) {
    if mode != Mode::Off {
        counts[0].fetch_add(1, Ordering::Relaxed);
    }
}

fn drain_counts(mode: Mode, counts: &[AtomicU64; 3]) -> Option<[u64; 3]> {
    if mode == Mode::Off {
        return None;
    }
    Some([0, 1, 2].map(|index| counts[index].swap(0, Ordering::Relaxed)))
}

/// A vertex shader alone, with an empty root signature; its one point is
/// outside the clip volume.
const SOURCE: &str = r#"
[RootSignature("")]
float4 vs(uint id : SV_VertexID) : SV_Position { return float4(2, 2, 2, 1); }
"#;

/// The rest pipeline and its root signature.
pub(crate) struct Rest {
    pub(crate) root: ID3D12RootSignature,
    pub(crate) pso: ID3D12PipelineState,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Rest {}
// SAFETY: as above.
unsafe impl Sync for Rest {}

/// The rest pipeline, made on first use; `None` if it cannot be made.
pub(crate) fn rest() -> Option<&'static Rest> {
    static REST: OnceLock<Option<Rest>> = OnceLock::new();
    REST.get_or_init(|| {
        let made = crate::host::host().ok_or_else(windows::core::Error::empty).and_then(|h| make(&h.device));
        match made {
            Ok(rest) => Some(rest),
            Err(e) => {
                tracing::warn!(error = %e, "no rest pipeline: mesh pipelines stay bound");
                None
            }
        }
    })
    .as_ref()
}

fn make(device: &ID3D12Device) -> windows::core::Result<Rest> {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the calls; the blob's bytes
    // live while it does.
    unsafe {
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            s!("mesh_rest"),
            None,
            None,
            s!("vs"),
            s!("vs_5_1"),
            0,
            0,
            &mut code,
            None,
        )?;
        let vs = code.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(vs.GetBufferPointer().cast::<u8>(), vs.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            VS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: vs.GetBufferPointer(),
                BytecodeLength: vs.GetBufferSize(),
            },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_POINT,
            NumRenderTargets: 0,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let pso = device.CreateGraphicsPipelineState(&desc)?;
        Ok(Rest { root, pso })
    }
}

/// Records the rest pipeline into `list` (and with [`Mode::Draw`] its clipped
/// point). The list's graphics root signature and pipeline change, and with a
/// draw its topology: the caller sets them again. False if nothing was
/// recorded.
pub(crate) fn record(list: &ID3D12GraphicsCommandList) -> bool {
    let mode = mode();
    if mode == Mode::Off {
        return false;
    }
    let Some(rest) = rest() else { return false };
    // SAFETY: an open list and live objects.
    unsafe {
        // `Bind` only takes the mesh pipeline off: the pipeline alone does that, and the root
        // signature 35-58 times a frame cost an A580 its bind time (Arc VI `0801749`).
        if mode == Mode::Draw {
            list.SetGraphicsRootSignature(&rest.root);
        }
        list.SetPipelineState(&rest.pso);
        if mode == Mode::Draw {
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_POINTLIST);
            list.DrawInstanced(1, 1, 0, 0);
        }
    }
    COUNTS[1].fetch_add(1, Ordering::Relaxed);
    if mode == Mode::Draw {
        COUNTS[2].fetch_add(1, Ordering::Relaxed);
    }
    true
}

/// What `LARP_MESH_FENCE` asks for. Draws between two barriers overlap on the GPU, so the
/// report of a hang can only name the whole run it stopped in (`crate::host`'s `in_flight`):
/// barriers around the draws shorten that run to one of them.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Fence {
    Off,
    /// An on word: a barrier behind every mesh draw, with the rest pipeline ([`fenced`]).
    Every,
    /// The direct mesh draws of these programs (any stage's hash), each between two barriers
    /// of its own ([`turn`]), with the rest pipeline or without.
    Of(Vec<String>),
    /// Unset on an RX 7000 card under Windows: draws of [`KNOWN`] wait for the ones before them.
    Known,
}

/// The mesh programs whose overlapping draws hang RX 7000 cards under Windows, or are taken to.
///
/// The first draws the plants a car throws up in the crop fields: RX 7900 XT cards were lost there
/// (larp-amd #1208, #1321 and #1333). The second draws the cables' shadows from lamps, beside
/// the cables themselves (`crate::pipeline::host`'s `CABLE_MESHES`). A wait between the draws
/// stopped the hang at the cables (BoogieWoogie23, larp-amd #1447); Sauce took it to the plants,
/// RYUKI to the cables' shadows. All GPL-3.0-or-later; the count is Hustler AMD's idea.
const KNOWN: [&str; 2] = ["b09233175cb86373", "32c5e0e62380b489"];

/// So many draws of [`KNOWN`] on a list wait, each of them; after them one in so many does. A wait
/// behind every draw of the cables cost Hustler AMD 7 % of the frames on an RX 7900 XT, one
/// behind every eighth less than 1 %.
const EACH: u32 = 8;

/// Whether draw `n` of [`KNOWN`] on its list, from 0, waits for the ones before it. The first does:
/// what the list before left running is not known here.
fn due(n: u32) -> bool {
    n < EACH || n.is_multiple_of(EACH)
}

/// What the barriers around a mesh draw are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Turn {
    Free,
    /// One before it: it waits for the draws before it.
    Waits,
    /// One before it and one behind it.
    Alone,
}

impl Fence {
    /// Of the variable's value on a card that is an RX 7000 one under Windows or not, and those
    /// of its entries that are no program hash.
    fn read(value: Option<&str>, rdna3: bool) -> (Self, Vec<String>) {
        let said = value.map(larp_core::switch::unquoted).unwrap_or_default();
        let unset = if rdna3 { Fence::Known } else { Fence::Off };
        if said.trim().is_empty() {
            return (unset, Vec::new());
        }
        match larp_core::switch::on_off(said) {
            Some(true) => (Fence::Every, Vec::new()),
            Some(false) => (Fence::Off, Vec::new()),
            None => {
                let (programs, unread) = crate::pipeline::parse_program_hashes(Some(said));
                (if programs.is_empty() { unset } else { Fence::Of(programs) }, unread)
            }
        }
    }

    fn names<'a>(&self, mut programs: impl Iterator<Item = &'a str>) -> bool {
        let Fence::Of(named) = self else { return false };
        programs.any(|program| named.iter().any(|n| n.eq_ignore_ascii_case(program)))
    }

    /// Of a direct mesh draw with `programs`, its mesh program first; `drawn` counts those of
    /// [`KNOWN`] on its list.
    fn turn<'a>(&self, mut programs: impl Iterator<Item = &'a str>, drawn: &AtomicU32) -> Turn {
        match self {
            Fence::Off | Fence::Every => Turn::Free,
            Fence::Of(_) => if self.names(programs) { Turn::Alone } else { Turn::Free },
            Fence::Known => {
                let known = programs.next().is_some_and(|mesh| KNOWN.iter().any(|n| n.eq_ignore_ascii_case(mesh)));
                if known && due(drawn.fetch_add(1, Ordering::Relaxed)) { Turn::Waits } else { Turn::Free }
            }
        }
    }
}

fn fence_asked() -> &'static Fence {
    static ASKED: OnceLock<Fence> = OnceLock::new();
    ASKED.get_or_init(|| {
        let (fence, unread) =
            Fence::read(std::env::var("LARP_MESH_FENCE").ok().as_deref(), crate::host::is_windows_rdna3());
        if !unread.is_empty() {
            tracing::warn!(?unread, "LARP_MESH_FENCE: neither a switch word nor a 16-digit program hash, left out");
        }
        if let Fence::Of(programs) = &fence {
            tracing::warn!(?programs, "LARP_MESH_FENCE: each mesh draw of these programs runs between two barriers");
        }
        if fence == Fence::Known {
            tracing::info!(
                programs = ?KNOWN,
                "mesh draws of these programs wait for the ones before them on this card (LARP_MESH_FENCE=0 turns that off)"
            );
        }
        fence
    })
}

/// Mesh draws run alone since the last frame line, and those that waited ([`line`]).
static ALONE: AtomicU64 = AtomicU64::new(0);
static WAITED: AtomicU64 = AtomicU64::new(0);

/// The barriers around a direct mesh draw with this pipeline: the caller records [`barrier`]
/// before the draw's marker, which has to stay next to the draw, and for [`Turn::Alone`]
/// again behind the draw. `pipeline` is asked only where a program can matter; `drawn` is
/// the list's count ([`Fence::turn`]).
pub(crate) fn turn<'a>(
    drawn: &AtomicU32,
    pipeline: impl FnOnce() -> Option<&'a crate::pipeline::host::HostPipeline>,
) -> Turn {
    let fence = fence_asked();
    if !matches!(fence, Fence::Of(_) | Fence::Known) {
        return Turn::Free;
    }
    let turn = pipeline().map_or(Turn::Free, |p| fence.turn(p.stages.iter().map(|s| s.shader.hash.as_str()), drawn));
    match turn {
        Turn::Free => {}
        Turn::Waits => _ = WAITED.fetch_add(1, Ordering::Relaxed),
        Turn::Alone => _ = ALONE.fetch_add(1, Ordering::Relaxed),
    }
    turn
}

/// [`turn`] of an indirect mesh draw, which named programs leave as it is: whether it waits.
pub(crate) fn waits(drawn: &AtomicU32, pipeline: &crate::pipeline::host::HostPipeline) -> bool {
    *fence_asked() == Fence::Known && turn(drawn, || Some(pipeline)) == Turn::Waits
}

/// `LARP_MESH_FENCE=1`: emit an empty UAV barrier after every rest transition
/// and leave the mesh pipeline after every mesh dispatch/indirect.
pub(crate) fn fenced() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = mode() != Mode::Off && *fence_asked() == Fence::Every;
        if on {
            tracing::warn!("LARP_MESH_FENCE: a UAV barrier follows every mesh draw");
        }
        on
    })
}

/// `LARP_MESH_REST_DIRECT=1`: leave the mesh pipeline immediately after every
/// mesh dispatch/indirect (not just on pipeline/work transitions).
pub(crate) fn rest_direct() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = mode() != Mode::Off && std::env::var("LARP_MESH_REST_DIRECT").as_deref() == Ok("1");
        if on {
            tracing::info!("LARP_MESH_REST_DIRECT: the rest pipeline follows every mesh draw");
        }
        on
    })
}

/// The barrier of [`fenced`], recorded after the rest pipeline.
pub(crate) fn fence(list: &ID3D12GraphicsCommandList) {
    if fenced() {
        barrier(list);
    }
}

/// A UAV barrier naming no resource: shader work recorded before it ends before what follows.
pub(crate) fn barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; a UAV barrier naming no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

#[cfg(test)]
mod fence_tests {
    use super::*;

    const GLASS: &str = "00000000000f3a11";
    const OTHER: &str = "00000000000f3a12";

    #[test]
    fn the_switch_takes_words_and_program_hashes() {
        let of = |names: &[&str]| Fence::Of(names.iter().map(|&n| n.to_owned()).collect());
        for (value, fence) in [
            (None, Fence::Off),
            (Some(""), Fence::Off),
            (Some("0"), Fence::Off),
            (Some(" off "), Fence::Off),
            (Some("1"), Fence::Every),
            (Some("\"on\""), Fence::Every),
            (Some("00000000000F3A11"), of(&[GLASS])),
            (Some("0x00000000000f3a11, 00000000000f3a12"), of(&[GLASS, OTHER])),
        ] {
            assert_eq!(Fence::read(value, false), (fence, Vec::new()), "{value:?}");
        }
        // What is no hash is said and never widens a list to every draw.
        assert_eq!(Fence::read(Some("glass"), false), (Fence::Off, vec!["glass".to_owned()]));
        assert_eq!(Fence::read(Some("1,00000000000f3a11"), false), (of(&[GLASS]), vec!["1".to_owned()]));
    }

    #[test]
    fn an_rx_7000_has_the_known_programs_unless_the_switch_says_otherwise() {
        for unset in [None, Some(""), Some(" ")] {
            assert_eq!(Fence::read(unset, true), (Fence::Known, Vec::new()), "{unset:?}");
            assert_eq!(Fence::read(unset, false), (Fence::Off, Vec::new()), "{unset:?}");
        }
        assert_eq!(Fence::read(Some("glass"), true), (Fence::Known, vec!["glass".to_owned()]));
        assert_eq!(Fence::read(Some("0"), true).0, Fence::Off);
        assert_eq!(Fence::read(Some("1"), true).0, Fence::Every);
        assert_eq!(Fence::read(Some(GLASS), true).0, Fence::Of(vec![GLASS.to_owned()]));
    }

    #[test]
    fn the_first_eight_known_draws_of_a_list_wait_and_then_one_in_eight() {
        let drawn = AtomicU32::new(0);
        let waits = |mesh: &str| Fence::Known.turn([mesh, OTHER].into_iter(), &drawn) == Turn::Waits;
        // Others in between neither wait nor count.
        let of: Vec<bool> = (0..32)
            .map(|n| {
                assert!(!waits(OTHER));
                waits(KNOWN[n % 2])
            })
            .collect();
        for (n, waited) in of.iter().enumerate() {
            assert_eq!(*waited, n < 8 || n % 8 == 0, "draw {n}");
        }
        // Only the mesh program names them.
        assert_eq!(Fence::Known.turn([OTHER, KNOWN[0]].into_iter(), &AtomicU32::new(0)), Turn::Free);
        for fence in [Fence::Off, Fence::Every] {
            assert_eq!(fence.turn([KNOWN[0]].into_iter(), &AtomicU32::new(0)), Turn::Free);
        }
    }

    #[test]
    fn a_named_program_runs_alone_at_every_draw() {
        let (fence, drawn) = (Fence::Of(vec![GLASS.to_owned()]), AtomicU32::new(0));
        assert!((0..20).all(|_| fence.turn([OTHER, GLASS].into_iter(), &drawn) == Turn::Alone));
        assert_eq!(fence.turn([KNOWN[0]].into_iter(), &drawn), Turn::Free, "the list takes the place of the known ones");
    }

    #[test]
    fn a_program_of_any_stage_names_the_draw() {
        let fence = Fence::Of(vec![GLASS.to_owned()]);
        assert!(fence.names([OTHER, GLASS].into_iter()));
        assert!(fence.names([GLASS, OTHER].into_iter()));
        assert!(!fence.names([OTHER].into_iter()));
        assert!(!Fence::Off.names([GLASS].into_iter()));
        assert!(!Fence::Every.names([GLASS].into_iter()));
    }
}

#[cfg(test)]
mod counter_tests {
    use super::*;

    #[test]
    fn off_mode_skips_mesh_bind_increment_and_frame_drain() {
        let counts = [
            AtomicU64::new(7),
            AtomicU64::new(11),
            AtomicU64::new(13),
        ];

        note_mesh_bind_count(Mode::Off, &counts);
        assert_eq!(counts[0].load(Ordering::Relaxed), 7);
        assert_eq!(drain_counts(Mode::Off, &counts), None);
        assert_eq!(counts[1].load(Ordering::Relaxed), 11);
        assert_eq!(counts[2].load(Ordering::Relaxed), 13);
    }

    #[test]
    fn enabled_mode_records_and_drains_mesh_rest_counts() {
        let counts = [
            AtomicU64::new(7),
            AtomicU64::new(11),
            AtomicU64::new(13),
        ];

        note_mesh_bind_count(Mode::Bind, &counts);
        assert_eq!(drain_counts(Mode::Bind, &counts), Some([8, 11, 13]));
        assert_eq!(drain_counts(Mode::Bind, &counts), Some([0, 0, 0]));
    }
}
