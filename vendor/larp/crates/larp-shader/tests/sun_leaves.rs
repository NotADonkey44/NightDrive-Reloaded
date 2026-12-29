//! `sun_leaves.hlsli`: the sun's ray traced shadows go by the shape of a leaf, not by the card that carries it.
//!
//! Each quality and each kind of tile is a program of its own with its own candidate bodies, so one that does
//! not ask shows as solid trees at one setting only: every one is looked at here. What the question answers is
//! tried on the card, with a scene of cards that have a hole.

use std::path::{Path, PathBuf};

fn replacements() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace")
}

/// The sources of the sun's programs (`RTShadowTrace32*`): name and lines without their indent.
fn sun_sources() -> Vec<(String, Vec<String>)> {
    let mut found = Vec::new();
    for file in std::fs::read_dir(replacements()).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".compute.hlsl") && !name.ends_with(".unshared.hlsli") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        if text.lines().take(12).any(|line| line.contains("compute: RTShadowTrace32")) {
            found.push((name, text.lines().map(|line| line.trim().to_owned()).collect()));
        }
    }
    found.sort();
    found
}

#[test]
fn every_candidate_body_of_the_sun_asks_for_the_leaf() {
    let sources = sun_sources();
    assert_eq!(sources.iter().filter(|(name, _)| name.ends_with(".compute.hlsl")).count(), 20);
    // Three programs share their walks and keep the walks written out for the build with the committed guard.
    assert_eq!(sources.len(), 23);
    let mut asked = 0;
    for (name, lines) in &sources {
        let (mut bodies, mut asks) = (0, 0);
        // The body being read has asked; the size of the sun is known; the candidate was named.
        let (mut has_asked, mut in_main, mut radius) = (true, false, false);
        for (at, line) in lines.iter().enumerate() {
            if line.starts_with("bool site") && line.contains("_commits(") {
                assert!(has_asked, "{name}:{at}: the body before does not ask");
                (bodies, has_asked) = (bodies + 1, false);
            }
            if !has_asked && line.contains(" = (true && ") && line.contains("3u == (7u & ") {
                let decision = line.split(' ').next().unwrap();
                let ask = format!("if ({decision} != 0u && !leaf_covers(");
                assert!(lines[at + 1].starts_with(&ask), "{name}:{at}: takes a card as solid");
                assert_eq!(lines[at + 2], format!("{decision} = 0u;"), "{name}:{at}");
                (asks, has_asked) = (asks + 1, true);
            }
            in_main |= line.starts_with("void comp_main(");
            radius |= line.starts_with("leaf_radius = ");
            if in_main && (line.contains("rq_hit = trace_") || line.starts_with("RayQuery<")) {
                assert!(radius, "{name}:{at}: a ray before the size of the sun is known");
            }
            if line.contains("&& site") && line.contains("_commits(") {
                assert_eq!(
                    lines[at - 1],
                    "leaf_candidate(rq.CandidatePrimitiveIndex(), rq.CandidateTriangleBarycentrics());",
                    "{name}:{at}: the body is asked about another candidate"
                );
            }
        }
        assert!(has_asked && bodies > 0 && asks == bodies, "{name}: {asks} of {bodies} bodies ask");
        asked += asks;
    }
    assert_eq!(asked, 273, "bodies of all sources");
}

#[cfg(windows)]
larp_core::agility_for_tests!();

/// Cards with a round hole in their texture, side by side, and a square of parallel rays through each. Every
/// card is described another way; which rays pass follows from the hole alone.
#[cfg(windows)]
#[test]
#[ignore = "requires a hardware D3D12 adapter with inline ray tracing and dxc; run alone"]
fn a_ray_through_the_hole_of_a_leaf_reaches_the_sun() {
    use card::{BLOCKS, Card, INDICES, LARGE_SUN, Lit, RAYS, TRIANGLES, VERTICES};
    let plain = Card::default();
    // Bytes that are not there read as zeros, and here that place in the texture is the middle of the hole.
    let hollow = Card { place: [1.0, 1.0, 0.5, 0.5], ..plain };
    let packed = Card { packed: true, ..hollow };
    // Texture coordinates of a ray at (x, y) on the card: (x, y) * place.xy + place.zw.
    let cards = [
        ("floats", plain, Lit::Hole),
        ("16-bit coordinates", Card { packed: true, ..plain }, Lit::Hole),
        ("outside 0 to 1", Card { place: [1.0, 1.0, 3.0, -2.0], ..plain }, Lit::Hole),
        ("a picture that repeats", Card { place: [2.0, 3.0, -1.0, 0.0], ..plain }, Lit::Hole),
        // 4 texels wide over the picture's edge, where nothing of the picture is open.
        ("the edge", Card { place: [1.0 / 64.0, 1.0 / 64.0, 127.0 / 128.0, 127.0 / 128.0], ..plain }, Lit::Hole),
        ("corners the other way round", Card { reversed: true, ..plain }, Lit::Hole),
        ("views that begin late", Card { shifts: [4, 12], ..plain }, Lit::Hole),
        ("a large sun", Card { radius: LARGE_SUN, ..plain }, Lit::Nowhere),
        ("no cutoff", Card { cutoff: 0.0, ..plain }, Lit::Nowhere),
        ("a flag the lamps turn away", Card { flags: 0x4000, ..plain }, Lit::Nowhere),
        ("indices in a typed view", Card { typed: true, ..plain }, Lit::Nowhere),
        ("no indices", Card { without: Some(0), ..plain }, Lit::Nowhere),
        ("no vertices", Card { without: Some(1), ..plain }, Lit::Nowhere),
        ("no texture", Card { without: Some(2), ..plain }, Lit::Nowhere),
        // The heads of the streams are there and say what follows, and the views end before it.
        ("indices end after their head", Card { ends: Some((0, BLOCKS)), ..hollow }, Lit::Nowhere),
        ("indices end after the blocks", Card { ends: Some((0, TRIANGLES)), ..hollow }, Lit::Nowhere),
        ("indices end after the triangles", Card { ends: Some((0, INDICES)), ..hollow }, Lit::Nowhere),
        ("vertices end after their head", Card { ends: Some((1, VERTICES)), ..hollow }, Lit::Nowhere),
        ("16-bit vertices end after their head", Card { ends: Some((1, VERTICES)), ..packed }, Lit::Nowhere),
        ("vertices end before their scale", Card { ends: Some((1, VERTICES - 4)), ..packed }, Lit::Nowhere),
        // The views are whole, and what follows the heads is not filled in.
        ("blank triangles", Card { blank: Some((0, TRIANGLES)), ..hollow }, Lit::Nowhere),
        ("blank indices", Card { blank: Some((0, INDICES)), ..hollow }, Lit::Nowhere),
        ("blank vertices", Card { blank: Some((1, VERTICES)), ..hollow }, Lit::Nowhere),
        ("blank 16-bit vertices", Card { blank: Some((1, VERTICES)), ..packed }, Lit::Nowhere),
    ];
    let described: Vec<Card> = cards.iter().map(|c| c.1).collect();
    let runs = card::run(&described);
    if runs.is_empty() {
        eprintln!("skipped: no compiler, or no adapter with inline ray tracing and shader model 6.6");
    }
    for (adapter, lit) in runs {
        let (asked, solid) = lit.split_at(cards.len() * RAYS * RAYS);
        // As before: a card is solid. So every ray does meet its card.
        assert!(solid.iter().all(|&w| w == 0), "{adapter}: a ray passes a card taken as solid");
        for (k, (what, card, expected)) in cards.iter().enumerate() {
            let rays = &asked[k * RAYS * RAYS..][..RAYS * RAYS];
            let (mut open, mut wrong, mut close) = (0, 0, 0);
            for (at, &lit) in rays.iter().enumerate() {
                assert!(lit <= 1, "{adapter}: {what}: no answer for ray {at}");
                open += lit;
                match card.passes(at, *expected) {
                    Some(passes) => wrong += u32::from(passes != (lit == 1)),
                    None => close += 1, // on the rim of the hole
                }
            }
            eprintln!("{adapter}: {what}: {open} of {} rays pass, {wrong} wrong, {close} on the rim", RAYS * RAYS);
            assert_eq!(wrong, 0, "{adapter}: {what}");
        }
    }
}

/// The card's driver makes a pipeline of each of the sun's programs, in each form the build installs.
#[cfg(windows)]
#[test]
#[ignore = "requires a hardware D3D12 adapter with inline ray tracing and dxc; compiles for minutes; run alone"]
fn the_driver_takes_every_program_of_the_sun() {
    let programs: Vec<String> =
        sun_sources().into_iter().map(|s| s.0).filter(|name| name.ends_with(".compute.hlsl")).collect();
    let made = card::make_pipelines(&programs);
    if made.is_empty() {
        eprintln!("skipped: no compiler, or no adapter with inline ray tracing and shader model 6.6");
    }
    for (adapter, pipelines) in made {
        eprintln!("{adapter}: {pipelines} pipelines");
        assert_eq!(pipelines, 23, "20 programs, three of them in two forms");
    }
}

#[cfg(windows)]
mod card {
    use super::replacements;
    use std::mem::{ManuallyDrop, transmute_copy};
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, Instant};
    use windows::Win32::Graphics::Direct3D::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;

    /// Rays along each side of a card.
    pub const RAYS: usize = 64;
    /// Texels along each side of the picture, which has three levels: a hole in the first, none below.
    const TEXELS: usize = 256;
    /// The hole's radius in texels.
    const HOLE: f32 = 64.0;
    /// At the cards' distance (1) this asks for a level of 64 texels.
    pub const LARGE_SUN: f32 = 1.0;
    /// Bytes of a record.
    const RECORD: usize = 116;
    /// Where the blocks, the triangles and the indices begin in the view of the indices.
    pub const BLOCKS: u32 = 12;
    pub const TRIANGLES: u32 = BLOCKS + 2 * 16;
    pub const INDICES: u32 = TRIANGLES + 2 * 4;
    /// Where the vertices begin in their view, and the scale of 16-bit coordinates.
    pub const VERTICES: u32 = 128;
    const SCALE: f32 = 4.0;

    #[derive(Clone, Copy, PartialEq)]
    pub enum Lit {
        Hole,
        Nowhere,
    }

    /// A card and how its record describes it.
    #[derive(Clone, Copy)]
    pub struct Card {
        pub packed: bool,
        pub reversed: bool,
        pub typed: bool,
        pub place: [f32; 4],
        pub cutoff: f32,
        pub flags: u32,
        pub radius: f32,
        /// How late the views of the indices and of the vertices begin, in bytes.
        pub shifts: [u32; 2],
        /// The view that is not there: the indices, the vertices or the texture.
        pub without: Option<usize>,
        /// The view (0 the indices, 1 the vertices) that ends early, and after how many of its bytes.
        pub ends: Option<(usize, u32)>,
        /// The stream whose bytes are zeros from a place on, and that place.
        pub blank: Option<(usize, u32)>,
    }

    impl Default for Card {
        fn default() -> Self {
            Self {
                packed: false,
                reversed: false,
                typed: false,
                place: [1.0, 1.0, 0.0, 0.0],
                cutoff: 0.6,
                flags: 0,
                radius: 0.0,
                shifts: [0, 0],
                without: None,
                ends: None,
                blank: None,
            }
        }
    }

    impl Card {
        /// Whether ray `at` of the card passes; `None` within two texels of the hole's rim.
        pub fn passes(&self, at: usize, lit: Lit) -> Option<bool> {
            if lit == Lit::Nowhere {
                return Some(false);
            }
            let ray = [at % RAYS, at / RAYS].map(|n| (n as f32 + 0.5) / RAYS as f32);
            let texel = |axis: usize| {
                let uv = ray[axis] * self.place[axis] + self.place[axis + 2];
                (uv - uv.floor() - 0.5) * TEXELS as f32
            };
            let from_middle = texel(0).hypot(texel(1));
            ((from_middle - HOLE).abs() > 2.0).then_some(from_middle < HOLE)
        }

        /// The index stream: two blocks, so that a corner counts from its own block, the second at an odd place.
        fn indices(&self) -> Vec<u8> {
            let mut corners: [u16; 8] = [9, 0, 1, 2, 9, 3, 2, 1];
            if self.reversed {
                corners[1..4].reverse();
                corners[5..8].reverse();
            }
            let packed = |block: u32| 1 << 7 | 2 << 14 | block << 21;
            let words = [2, 2, 0, /* blocks */ 0, 1, 0, 0, 0, 5, 0, 0, /* triangles */ packed(0), packed(1)];
            let mut bytes = vec![0; self.shifts[0] as usize];
            bytes.extend(words.iter().flat_map(|w: &u32| w.to_le_bytes()));
            bytes.extend(corners.iter().flat_map(|c| c.to_le_bytes()));
            bytes
        }

        /// The vertex stream: the four corners of the card, then ones no triangle has.
        fn vertices(&self) -> Vec<u8> {
            let mut bytes = vec![0u8; (self.shifts[1] + VERTICES) as usize];
            let (kind, stride) = if self.packed { (1u32, 12u32) } else { (2, 16) };
            let mut put = |at: u32, word: u32| {
                let at = (self.shifts[1] + at) as usize;
                bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
            };
            put(12, kind | stride << 3 | VERTICES << 7);
            put(124, SCALE.to_bits());
            for v in 0..10 {
                let uv = if v < 4 { [(v & 1) as f32, (v >> 1) as f32] } else { [0.5, 0.5] };
                let mut vertex = [0xaaaa_aaaau32; 4];
                if self.packed {
                    let [x, y] = uv.map(|c| (c / SCALE * 32767.0).round() as i16 as u16 as u32);
                    vertex[0] = x | y << 16;
                } else {
                    [vertex[0], vertex[1]] = uv.map(f32::to_bits);
                }
                bytes.extend(vertex[..stride as usize / 4].iter().flat_map(|w| w.to_le_bytes()));
            }
            bytes
        }

        fn record(&self, slots: [u32; 3]) -> [u32; RECORD / 4] {
            let mut record = [0xdead_beef; RECORD / 4];
            record[0] = 3 | self.flags;
            record[1] = if self.reversed { 64 } else { 0 };
            record[3] = slots[0] | 1 << 31; // (the bits above a slot's are the title's own)
            record[4] = slots[1] | 1 << 30;
            (record[5], record[6]) = (u32::from(self.typed), if self.typed { 7 } else { 1 << 31 });
            record[13] = slots[2] | 1 << 29;
            record[17..21].copy_from_slice(&self.place.map(f32::to_bits));
            record[21] = self.cutoff.to_bits();
            record
        }
    }

    /// The query and the order of its steps are those of the sun's programs.
    const PROBE: &str = r#"
#include "view_heap_layout.hlsli"
ByteAddressBuffer view_shifts : register(t253, space1);
#include "sun_leaves.hlsli"
RaytracingAccelerationStructure scene : register(t0);
ByteAddressBuffer records : register(t1);
ByteAddressBuffer suns : register(t2);
RWByteAddressBuffer lit : register(u0);
SamplerState border : register(s0);
cbuffer Count : register(b0) { uint cards; }

[RootSignature("RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED), SRV(t253, space = 1), SRV(t0), SRV(t1), SRV(t2), UAV(u0), "
    "RootConstants(num32BitConstants = 1, b0), StaticSampler(s0, addressU = TEXTURE_ADDRESS_BORDER, "
    "addressV = TEXTURE_ADDRESS_BORDER, borderColor = STATIC_BORDER_COLOR_TRANSPARENT_BLACK)")]
[WaveSize(32)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    uint card = id.z % cards;
    bool solid = id.z >= cards;
    leaf_radius = asfloat(suns.Load(card * 4u));
    RayDesc ray = { float3(card * 2.0f + (id.x + 0.5f) / 64.0f, (id.y + 0.5f) / 64.0f, 0.0f), 0.0f, float3(0.0f, 0.0f, 1.0f), 5000.0f };
    RayQuery<RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> rq;
    rq.TraceRayInline(scene, RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES, 0xE5u, ray);
    while (rq.Proceed())
    {
        leaf_candidate(rq.CandidatePrimitiveIndex(), rq.CandidateTriangleBarycentrics());
        uint record = ((16383u & rq.CandidateInstanceContributionToHitGroupIndex()) + rq.CandidateGeometryIndex()) * 116u;
        if ((rq.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE)
            && (solid || leaf_covers(records, record, rq.CandidateTriangleRayT(), border)))
        {
            rq.CommitNonOpaqueTriangleHit();
            break;
        }
    }
    uint at = (id.z * 64u + id.y) * 64u + id.x;
    lit.Store(at * 4u, rq.CommittedStatus() == COMMITTED_TRIANGLE_HIT ? 0u : 1u);
}
"#;

    /// The dxc named in `DXC`, else the newest of the Windows SDKs: the one the build takes.
    fn dxc() -> Option<PathBuf> {
        if let Some(named) = std::env::var_os("DXC").filter(|v| !v.is_empty()) {
            return Some(named.into());
        }
        let kits = std::fs::read_dir(r"C:\Program Files (x86)\Windows Kits\10\bin").ok()?;
        kits.flatten().map(|kit| kit.path().join("x64").join("dxc.exe")).filter(|exe| exe.is_file()).max()
    }

    enum Source<'a> {
        /// In the folder of the replacements.
        File(&'a str),
        Text(&'a str),
    }

    /// `source` compiled with the build's flags.
    fn compile(source: Source<'_>, define: Option<&str>) -> Option<Vec<u8>> {
        let Some(dxc) = dxc() else {
            eprintln!("no dxc.exe in DXC or the Windows SDKs");
            return None;
        };
        let since = std::time::UNIX_EPOCH.elapsed().unwrap();
        let dir = std::env::temp_dir().join(format!("larp-sun-leaves-{}-{}", std::process::id(), since.as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let to = dir.join("made.dxil");
        let from = match source {
            Source::File(file) => replacements().join(file),
            Source::Text(text) => {
                std::fs::write(dir.join("probe.hlsl"), text).unwrap();
                dir.join("probe.hlsl")
            }
        };
        let mut command = Command::new(&dxc);
        command.args(["-nologo", "-T", "cs_6_6", "-E", "main", "-HV", "2021", "-enable-16bit-types", "-O3"]);
        command.args(define.map(|d| format!("-D{d}"))).arg("-I").arg(replacements());
        let ran = command.arg(from).arg("-Fo").arg(&to).output();
        let program = std::fs::read(&to);
        let _ = std::fs::remove_dir_all(&dir);
        let ran = ran.unwrap_or_else(|e| panic!("{}: {e}", dxc.display()));
        assert!(ran.status.success(), "dxc: {}", String::from_utf8_lossy(&ran.stderr));
        Some(program.unwrap())
    }

    /// The hardware adapters with inline ray tracing, shader model 6.6, waves of 32 and 16-bit types.
    fn devices() -> Vec<(String, ID3D12Device5)> {
        let mut found = Vec::new();
        if larp_core::agility::tests_lack_shader_model_6_6() {
            return found;
        }
        // SAFETY: plain enumeration and questions; every pointer is a live local.
        unsafe {
            let Ok(factory) = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)) else { return found };
            for at in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(at) else { break };
                let Ok(desc) = adapter.GetDesc1() else { continue };
                let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_owned();
                let mut device: Option<ID3D12Device5> = None;
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
                    || D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).is_err()
                {
                    continue;
                }
                let Some(device) = device else { continue };
                let mut model = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_6 };
                let mut rays = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
                let mut waves = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
                let mut small = D3D12_FEATURE_DATA_D3D12_OPTIONS4::default();
                let all = device
                    .CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, (&raw mut model).cast(), size_of_val(&model) as u32)
                    .and(device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut rays).cast(), size_of_val(&rays) as u32))
                    .and(device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, (&raw mut waves).cast(), size_of_val(&waves) as u32))
                    .and(device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS4, (&raw mut small).cast(), size_of_val(&small) as u32));
                if all.is_err()
                    || model.HighestShaderModel.0 < D3D_SHADER_MODEL_6_6.0
                    || rays.RaytracingTier.0 < D3D12_RAYTRACING_TIER_1_1.0
                    || !(waves.WaveLaneCountMin..=waves.WaveLaneCountMax).contains(&32)
                    || !small.Native16BitShaderOpsSupported.as_bool()
                {
                    eprintln!("{name}: not asked, it lacks what the programs need");
                    continue;
                }
                found.push((name, device));
            }
        }
        found
    }

    /// Makes a pipeline of each of `files` on every adapter, and of the form for the committed guard where a
    /// file has one: how many were made.
    pub fn make_pipelines(files: &[String]) -> Vec<(String, usize)> {
        let devices = devices();
        if devices.is_empty() {
            return Vec::new();
        }
        let mut programs = Vec::new();
        for file in files {
            let guarded = std::fs::read_to_string(replacements().join(file)).unwrap().contains("LARP_COMMITTED_GUARD");
            let forms: &[Option<&str>] = if guarded { &[None, Some("LARP_COMMITTED_GUARD")] } else { &[None] };
            for &define in forms {
                let Some(program) = compile(Source::File(file), define) else { return Vec::new() };
                programs.push((format!("{file} {}", define.unwrap_or_default()), program));
            }
        }
        // What the twenty name: b0, five views in space 1, four samplers and the view heap.
        let root = compile(
            Source::Text(r#"[RootSignature("RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED), CBV(b0), SRV(t248, space = 1), SRV(t249, space = 1), "
                "SRV(t252, space = 1), SRV(t253, space = 1), SRV(t255, space = 1), StaticSampler(s0), StaticSampler(s1), "
                "StaticSampler(s2), StaticSampler(s3)")] [numthreads(1, 1, 1)] void main() {}"#),
            None,
        )
        .unwrap();
        let mut made = Vec::new();
        for (name, device) in devices {
            // SAFETY: a live device; the programs and the root signature outlive each call.
            let root: ID3D12RootSignature = unsafe { device.CreateRootSignature(0, &root) }.unwrap();
            for (file, program) in &programs {
                let since = Instant::now();
                pipeline(&device, &root, program).unwrap_or_else(|e| panic!("{name}: {file}: {e}"));
                eprintln!("{name}: {file}: {:.1} s", since.elapsed().as_secs_f32());
            }
            // SAFETY: as above.
            unsafe { device.GetDeviceRemovedReason() }.unwrap_or_else(|e| panic!("{name}: {e}"));
            made.push((name, programs.len()));
        }
        made
    }

    fn pipeline(device: &ID3D12Device5, root: &ID3D12RootSignature, program: &[u8]) -> windows::core::Result<ID3D12PipelineState> {
        // SAFETY: the description borrows the root signature and the program for the call.
        unsafe {
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: transmute_copy(root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: program.as_ptr().cast(), BytecodeLength: program.len() },
                ..Default::default()
            };
            device.CreateComputePipelineState(&desc)
        }
    }

    /// On every adapter: a word for each ray of each card, 1 where it reaches the sun; then the same for the
    /// cards taken as solid.
    pub fn run(cards: &[Card]) -> Vec<(String, Vec<u32>)> {
        let devices = devices();
        if devices.is_empty() {
            return Vec::new();
        }
        let Some(program) = compile(Source::Text(PROBE), None) else { return Vec::new() };
        // SAFETY: `on_device` is given the probe above and cards of this module.
        devices.into_iter().map(|(name, device)| (name, unsafe { on_device(&device, &program, cards) })).collect()
    }

    fn buffer(device: &ID3D12Device5, bytes: usize, kind: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes.max(4).next_multiple_of(256) as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: if kind == D3D12_HEAP_TYPE_DEFAULT { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
            ..Default::default()
        };
        let mut made = None;
        // SAFETY: plain creation into an out pointer of ours.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    }

    fn filled(device: &ID3D12Device5, bytes: &[u8]) -> ID3D12Resource {
        let made = buffer(device, bytes.len(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        // SAFETY: the buffer has room for `bytes` and stays mapped only here.
        unsafe {
            let mut to = std::ptr::null_mut();
            made.Map(0, None, Some(&mut to)).unwrap();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), to.cast(), bytes.len());
            made.Unmap(0, None);
        }
        made
    }

    fn words(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// # Safety
    /// `program` is [`PROBE`] compiled.
    unsafe fn on_device(device: &ID3D12Device5, program: &[u8], cards: &[Card]) -> Vec<u32> {
        const UAV: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        // SAFETY: a live device; every resource, heap and description lives past the fence's wait; the buffers are
        // as large as what is written and read.
        unsafe {
            // A card is one square of two triangles, a side of 1, at z = 1.
            let corners = [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0], [0.0, 1.0], [1.0, 0.0]];
            let corners: Vec<u32> = corners.iter().flat_map(|c| [c[0].to_bits(), c[1].to_bits(), 1.0f32.to_bits()]).collect();
            let corners = filled(device, &words(&corners));
            let square = D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_NONE,
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                        VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                        VertexCount: 6,
                        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: corners.GetGPUVirtualAddress(), StrideInBytes: 12 },
                        ..Default::default()
                    },
                },
            };
            let bottom_in = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
                NumDescs: 1,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: &square },
                ..Default::default()
            };
            let room = |inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS| {
                let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
                device.GetRaytracingAccelerationStructurePrebuildInfo(inputs, &mut info);
                let structure = D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE;
                (
                    buffer(device, info.ResultDataMaxSizeInBytes as usize, D3D12_HEAP_TYPE_DEFAULT, structure),
                    buffer(device, info.ScratchDataSizeInBytes as usize, D3D12_HEAP_TYPE_DEFAULT, UAV),
                )
            };
            let (bottom, bottom_scratch) = room(&bottom_in);
            let instances: Vec<D3D12_RAYTRACING_INSTANCE_DESC> = (0..cards.len())
                .map(|k| D3D12_RAYTRACING_INSTANCE_DESC {
                    Transform: [1.0, 0.0, 0.0, k as f32 * 2.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                    _bitfield1: 0xff << 24,
                    _bitfield2: k as u32, // the record
                    AccelerationStructure: bottom.GetGPUVirtualAddress(),
                })
                .collect();
            let instances = filled(device, std::slice::from_raw_parts(instances.as_ptr().cast(), size_of_val(&instances[..])));
            let top_in = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
                NumDescs: cards.len() as u32,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: instances.GetGPUVirtualAddress() },
                ..Default::default()
            };
            let (top, top_scratch) = room(&top_in);

            // The picture: alpha 0 in the hole of its first level, 1 elsewhere and on the levels below.
            let levels = 3u32;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: TEXELS as u64,
                Height: TEXELS as u32,
                DepthOrArraySize: 1,
                MipLevels: levels as u16,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            let mut picture: Option<ID3D12Resource> = None;
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut picture)
                .unwrap();
            let picture = picture.unwrap();
            let mut places = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); levels as usize];
            let mut bytes = 0;
            device.GetCopyableFootprints(&desc, 0, levels, 0, Some(places.as_mut_ptr()), None, None, Some(&mut bytes));
            let mut texels = vec![0xffu8; bytes as usize];
            for y in 0..TEXELS {
                for x in 0..TEXELS {
                    let middle = |n: usize| n as f32 + 0.5 - TEXELS as f32 / 2.0;
                    if middle(x).hypot(middle(y)) < HOLE {
                        texels[places[0].Offset as usize + y * places[0].Footprint.RowPitch as usize + x * 4 + 3] = 0;
                    }
                }
            }
            let texels = filled(device, &texels);

            // Three views for each card, and what the layer writes of each slot: how late a raw view begins.
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: cards.len() as u32 * 3,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    ..Default::default()
                })
                .unwrap();
            let (start, step) = (
                heap.GetCPUDescriptorHandleForHeapStart().ptr,
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize,
            );
            let (mut streams, mut records, mut shifts, mut suns) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for (k, card) in cards.iter().enumerate() {
                for (n, mut bytes) in [card.indices(), card.vertices()].into_iter().enumerate() {
                    let place = |of: Option<(usize, u32)>| of.filter(|of| of.0 == n).map(|of| (card.shifts[n] + of.1) as usize);
                    if let Some(from) = place(card.blank) {
                        bytes[from..].fill(0);
                    }
                    let stream = filled(device, &bytes);
                    let end = place(card.ends).unwrap_or(bytes.len());
                    let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: DXGI_FORMAT_R32_TYPELESS,
                        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            Buffer: D3D12_BUFFER_SRV {
                                NumElements: end as u32 / 4,
                                Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                                ..Default::default()
                            },
                        },
                    };
                    let there = (card.without != Some(n)).then_some(&stream);
                    device.CreateShaderResourceView(there, Some(&view), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + (k * 3 + n) * step });
                    shifts.push(card.shifts[n]);
                    streams.push(stream);
                }
                let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: levels, ..Default::default() } },
                };
                let there = (card.without != Some(2)).then_some(&picture);
                device.CreateShaderResourceView(there, Some(&view), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + (k * 3 + 2) * step });
                shifts.push(0);
                records.extend(card.record([0, 1, 2].map(|n| k as u32 * 3 + n)));
                suns.push(card.radius.to_bits());
            }
            let [records, shifts, suns] = [records, shifts, suns].map(|w| filled(device, &words(&w)));

            let answers = cards.len() * 2 * RAYS * RAYS;
            let lit = buffer(device, answers * 4, D3D12_HEAP_TYPE_DEFAULT, UAV);
            let readback = buffer(device, answers * 4, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);

            let root: ID3D12RootSignature = device.CreateRootSignature(0, program).unwrap();
            let pipeline = pipeline(device, &root, program).unwrap();
            let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).unwrap();
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
            let list: ID3D12GraphicsCommandList4 = device.CreateCommandList(0, kind, &allocator, &pipeline).unwrap();
            let turned = |resource: &ID3D12Resource, before, after| D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: transmute_copy(resource),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: before,
                        StateAfter: after,
                    }),
                },
                ..Default::default()
            };
            let written = || D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
            for (level, place) in places.iter().enumerate() {
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: transmute_copy(&picture),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: level as u32 },
                };
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: transmute_copy(&texels),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *place },
                };
                list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            }
            list.ResourceBarrier(&[turned(&picture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)]);
            for (inputs, result, scratch) in [(bottom_in, &bottom, &bottom_scratch), (top_in, &top, &top_scratch)] {
                let build = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: result.GetGPUVirtualAddress(),
                    Inputs: inputs,
                    ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
                    ..Default::default()
                };
                list.BuildRaytracingAccelerationStructure(&build, None);
                list.ResourceBarrier(&[written()]);
            }
            list.SetDescriptorHeaps(&[Some(heap.clone())]);
            list.SetComputeRootSignature(&root);
            for (n, view) in [&shifts, &top, &records, &suns].into_iter().enumerate() {
                list.SetComputeRootShaderResourceView(n as u32, view.GetGPUVirtualAddress());
            }
            list.SetComputeRootUnorderedAccessView(4, lit.GetGPUVirtualAddress());
            list.SetComputeRoot32BitConstant(5, cards.len() as u32, 0);
            list.Dispatch(1, RAYS as u32, cards.len() as u32 * 2);
            list.ResourceBarrier(&[turned(&lit, UAV, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            list.CopyBufferRegion(&readback, 0, &lit, 0, answers as u64 * 4);
            list.Close().unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            queue.Signal(&fence, 1).unwrap();
            let end = Instant::now() + Duration::from_secs(30);
            while fence.GetCompletedValue() == 0 {
                assert!(Instant::now() < end, "the probe did not end");
                std::thread::sleep(Duration::from_millis(1));
            }
            device.GetDeviceRemovedReason().expect("the device");
            let mut mapped = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut mapped)).unwrap();
            let read = std::slice::from_raw_parts(mapped.cast::<u32>(), answers).to_vec();
            readback.Unmap(0, None);
            drop((corners, bottom_scratch, top_scratch, instances, bottom, texels, streams));
            read
        }
    }
}
