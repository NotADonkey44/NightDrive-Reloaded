//! Our own compiled shaders in place of the translator's output, chosen by
//! the title program's hash (the binding contract: `shaders/replace/README.md`).
//!
//! The folder ([`resolve_folder_for`]) is `LARP_SHADER_REPLACE=<folder>` when that is
//! set, else the first that exists of `shader-replace` in the executable's
//! folder (a distribution's layout), then the build tree's
//! `target\shader-replace`, where the build compiles the replacements
//! ([`candidates`] lists them). The folder taken is logged, with any other set
//! that exists beside it, so a package's older shaders shadowing a local build
//! are visible instead of inferred (#2918).
//! `larp run` and `translate` stop at their start, with the folders
//! they looked for, when none is found or it cannot be read ([`open`]):
//! the programs the layer runs are those with their replacements.
//!
//! The folder holds `<hash>.<stage>.dxil`: the 16 hex digits the layer
//! prints for a program, and `vertex`, `pixel`, `compute` or `mesh`. Only
//! the code is replaced: the translation still runs (or comes from the
//! shader cache, which therefore never holds a replacement) and its
//! [`HostShader`] is kept, its `dxil` swapped for the file's bytes. So a
//! replacement binds a subset of what the translation binds; that is
//! checked against the container's `PSV0` at the program's first use.
//!
//! The folder is read once per process, at [`open`]; every file is checked
//! then and a file that is not a usable container is refused with one
//! line. A refused file, or a replacement whose bindings the host does not
//! declare, leaves the translation in place, as does one whose program uses
//! native 16-bit types (`float16_t`, `SFI0`) on a host device without native
//! 16-bit shader operations ([`device_refusal`]).
//!
//! Beside a container, `<hash>.<stage>.views` declares the structure views
//! the replacement traces with ray queries ([`View`]): what the translation
//! of a program in `sites::TABLE` declares when its walk is substituted, for
//! a program whose walk is not. [`apply`] adds them to the translation's
//! interface. A view declared with `positions` also has its top level's
//! instance array and the pool of the triangles' positions (`crate::rt`) and
//! the counters (`u252`) bound, for the replacement's position reads. A
//! `heap` line says the replacement also traces structures it picks from the
//! view heap by index, which the layer shows in their slots (`crate::rt`
//! "heap slots").
//!
//! A program that does not translate has no interface to take. Its
//! replacement comes with `<hash>.<stage>.interface` ([`Interface`]): the
//! interface is made from the console's layout and that file
//! ([`without_translation`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use larp_shader::emit::sites::{RTAS_VIEWS, SLOT_RT_COUNTS, SLOT_RTAS, USER_RTAS, is_rtas_slot};
use larp_shader::emit::{
    HostShader, ROOT_CBV_SPACE, SAMPLER_SPACE, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES, StaticSampler, USER_DATA_SPACE,
    USER_GROUP_BASE, USER_ZERO, UserData,
};
use larp_shader::{Container, DxilProgram, FourCC, HwStage, NativeProgram, ResourceType, RootType, ShaderKind};

/// The stages a replacement can be for, as the layer names them.
const STAGES: [(&str, ShaderKind); 4] = [
    ("vertex", ShaderKind::Vertex),
    ("pixel", ShaderKind::Pixel),
    ("compute", ShaderKind::Compute),
    ("mesh", ShaderKind::Mesh),
];

/// The layer's name of a translated program's stage.
pub fn stage_name(stage: HwStage) -> Option<&'static str> {
    match stage {
        HwStage::Vs => Some("vertex"),
        HwStage::Ps => Some("pixel"),
        HwStage::Cs => Some("compute"),
        HwStage::Ms => Some("mesh"),
        _ => None,
    }
}

/// A resource bound by register, as `PSV0` lists it.
#[derive(Debug, Clone, Copy)]
struct Binding {
    /// PSV resource type: 1 sampler, 2 CBV, 3 to 5 SRV (typed, raw,
    /// structured), 6 to 9 UAV (the same, and structured with a counter).
    kind: u32,
    space: u32,
    lower: u32,
    upper: u32,
    /// Whether the resource is a `RaytracingAccelerationStructure` (DXIL
    /// resource kind 16, in the records of `PSV0` version 1 and later; a raw
    /// SRV by its type).
    structure: bool,
}

/// DXIL's resource kind of a `RaytracingAccelerationStructure`.
const KIND_STRUCTURE: u32 = 16;

/// A structure view a replacement declares: the host top level bound at
/// `t<SLOT_RTAS + k> space1` is the one the title's view names that begins
/// at dword `dword` of the descriptor table at root parameter `slot`, as the
/// translation of a substituted walk declares it (`emit::sites`: root SRV
/// `SLOT_RTAS + k` and a user-data dword of kind `USER_RTAS + k` naming the
/// table and dword, which the shader does not read).
///
/// With `positions` (the word after the dword): also the root UAVs
/// `u<SLOT_INSTANCES + k> space1`, the instance array of that top level,
/// `u<SLOT_POOL> space1`, the pool of the bottom levels' copies of their
/// triangles' positions, and `u<SLOT_RT_COUNTS> space1`, the counters the
/// replacement adds to (`crate::rt::POSITION_COUNTS_AT`), all read only but
/// the counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct View {
    k: u8,
    slot: u8,
    dword: u32,
    positions: bool,
}

impl std::fmt::Display for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (class, what) = match self.kind {
            4 if self.structure => ('t', "ray-tracing structure"),
            1 => ('s', "sampler"),
            2 => ('b', "constant buffer"),
            3 => ('t', "typed SRV"),
            4 => ('t', "raw SRV"),
            5 => ('t', "structured SRV"),
            6 => ('u', "typed UAV"),
            7 => ('u', "raw UAV"),
            8 => ('u', "structured UAV"),
            9 => ('u', "structured UAV with a counter"),
            _ => ('?', "resource of unknown type"),
        };
        write!(f, "{what} {class}{}", self.lower)?;
        if self.upper != self.lower {
            write!(f, "..{}", self.upper)?;
        }
        write!(f, " space{}", self.space)
    }
}

/// A compact key for the replacement filename's 16 hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ReplacementHash(u64);

impl ReplacementHash {
    fn parse(hash: &str) -> Option<Self> {
        if hash.len() != 16 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        u64::from_str_radix(hash, 16).ok().map(Self)
    }
}

/// A usable file of the folder.
struct File {
    path: PathBuf,
    /// The container, its digest set if the file's did not match.
    bytes: Vec<u8>,
    /// Whether the file's digest was wrong (zero: compiled without
    /// validation) and was set.
    digest_set: bool,
    bindings: Vec<Binding>,
    /// Its program uses native 16-bit types ([`uses_native_16bit`]).
    native_16bit: bool,
    /// The structure views its `.views` file declares (none without one).
    views: Vec<View>,
    /// Its `.views` file has a `heap` line: it picks structures from the view heap.
    heap: bool,
    /// Its `.interface` file, for a program that does not translate.
    interface: Option<Interface>,
    /// Same program and interface compiled for the 2M-slot descriptor heap.
    wide: Option<Box<File>>,
    /// Sidecar `-Od` build for drivers whose compiler OOMs on the `-O3` binary.
    od: Option<Box<File>>,
    /// Same program compiled with its diagnostic counters (`LARP_RT_COUNTS`,
    /// `rt-counts/`): read, and used in its place, by a diagnostics build run
    /// with `LARP_RT_COUNTS` on ([`rt_counts_wanted`]).
    counted: Option<Box<File>>,
    /// Same program and interface compiled with `LARP_COMMITTED_GUARD` defined (`intel/`),
    /// for an Intel or AMD card under Windows ([`host_build`]); its `wide` is that build for the
    /// 2M-slot heap.
    intel: Option<Box<File>>,
    /// Loaded only on explicit request. Guarded builds never have a relaxed child.
    fast: Option<Box<File>>,
}

/// The usable files of the folder, or why the folder was not read.
static FOLDER: OnceLock<Result<HashMap<(ReplacementHash, &'static str), File>, String>> =
    OnceLock::new();

/// Programs replaced; files refused (when the folder was read, or at a
/// program's first use); files whose program does not translate.
static REPLACED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static UNTRANSLATED: AtomicU64 = AtomicU64::new(0);

/// The same heap request governs folder checks, device checks and allocation.
pub(super) fn view_heap_word() -> Option<&'static str> {
    static WORD: OnceLock<Option<&'static str>> = OnceLock::new();
    *WORD.get_or_init(|| larp_core::switch::word("LARP_VIEW_HEAP", &["uncapped", "portable", "auto"]))
}

/// The default checks the original folder. Only an explicit request can
/// select the wide heap on the strength of the guarded builds alone.
pub(super) fn missing_wide_variants(word: Option<&str>) -> usize {
    FOLDER.get().and_then(|folder| folder.as_ref().ok()).map_or(0, |files| {
        if matches!(word, Some("auto" | "uncapped")) {
            missing_wide_variants_for(files, committed_guard())
        } else {
            files.values().filter(|file| file.wide.is_none()).count()
        }
    })
}

fn missing_wide_variants_for(
    files: &HashMap<(ReplacementHash, &'static str), File>,
    guard: bool,
) -> usize {
    files
        .iter()
        .filter(|((hash, _), file)| {
            let hex = format!("{:016x}", hash.0);
            host_build(&hex, file, guard).is_some_and(|active| active.wide.is_none())
        })
        .count()
}

/// Programs replaced without a translation (an interface from the layout and the file).
static WITHOUT: AtomicU64 = AtomicU64::new(0);

fn hash_native_shaders(hash: &mut blake3::Hasher, native: &str) {
    let mut native: Vec<&str> = native.split_ascii_whitespace().collect();
    native.sort_unstable();
    native.dedup();
    hash.update(&(native.len() as u64).to_le_bytes());
    for hash_name in native {
        hash.update(hash_name.as_bytes());
        hash.update(&[0]);
    }
}

/// Mode/open-state identity of shader replacements for [`crate::pipeline::manifest`]:
/// tracks only whether replacements are switched off and whether/how the
/// folder opened; per-program file contents and sidecars live in each
/// pipeline's scoped manifest key via [`entry_identity`].
pub(crate) fn mode_identity() -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&[u8::from(switched_off())]);
    // The hashes `read` leaves to the translated game shaders.
    let native = std::env::var("LARP_NATIVE_SHADERS").unwrap_or_default();
    hash_native_shaders(&mut hash, &native);
    match FOLDER.get() {
        None => {
            hash.update(b"unopened");
        }
        Some(Err(why)) => {
            hash.update(b"unread");
            hash.update(why.as_bytes());
        }
        Some(Ok(_)) => {
            hash.update(b"read");
        }
    }
    *hash.finalize().as_bytes()
}

/// Content identity of a single replacement `(stage, hash)` including its
/// `.dxil`, `.views`, `.interface`, and any `heap-2097152`, `nvidia-od` or `rt-counts`
/// variants. Returns `[0; 32]` when disabled, unreadable, or absent so
/// editing or adding one replacement invalidates only pipelines that use it
/// (except when a missing/added `heap-2097152` variant flips `view_heap_limit`
/// in [`crate::pipeline::manifest`]).
pub(crate) fn entry_identity(stage: &str, hash: &str) -> [u8; 32] {
    if switched_off() || !matches!(FOLDER.get(), Some(Ok(_))) {
        return [0u8; 32];
    }
    entry(hash, stage).map_or([0u8; 32], file_identity)
}

fn file_identity(file: &File) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(b"larp-shader-replace-entry-v1");
    hash_file(&mut hash, file);
    // Append only when loaded, so exact runs keep their existing manifest keys.
    if let Some(fast) = &file.fast {
        hash.update(b"fast");
        hash_file(&mut hash, fast);
    }
    *hash.finalize().as_bytes()
}

fn hash_file(hash: &mut blake3::Hasher, file: &File) {
    let part = |hash: &mut blake3::Hasher, bytes: &[u8]| {
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    part(hash, &file.bytes);
    hash.update(&(file.views.len() as u64).to_le_bytes());
    for v in &file.views {
        hash.update(&[v.k, v.slot]);
        hash.update(&v.dword.to_le_bytes());
        hash.update(&[u8::from(v.positions)]);
    }
    hash.update(&[u8::from(file.heap)]);
    match &file.interface {
        None => {
            hash.update(&[0]);
        }
        Some(iface) => {
            hash.update(&[1]);
            match iface.group_base {
                None => {
                    hash.update(&[0]);
                }
                Some(idx) => {
                    hash.update(&[1]);
                    hash.update(&idx.to_le_bytes());
                }
            }
            hash.update(&[u8::from(iface.strides)]);
            hash.update(&(iface.samplers.len() as u64).to_le_bytes());
            for (words, compare) in &iface.samplers {
                for w in words {
                    hash.update(&w.to_le_bytes());
                }
                hash.update(&[u8::from(*compare)]);
            }
        }
    }
    for variant in [&file.wide, &file.od, &file.counted, &file.intel] {
        match variant {
            None => {
                hash.update(&[0]);
            }
            Some(inner) => {
                hash.update(&[1]);
                hash_file(hash, inner);
            }
        }
    }
}

/// The programs whose replacement in use picks structures from the view heap, by hash.
static HEAP: std::sync::Mutex<Vec<ReplacementHash>> = std::sync::Mutex::new(Vec::new());

/// What `<hash>.<stage>.interface` declares, one per line (`#` begins a comment):
/// - `user <index> group-base`: user-data dword `index` is the number of the first thread
///   group in x (`USER_GROUP_BASE`), which a dispatch in parts sets;
/// - `strides`: the root SRV `t<SLOT_STRIDES> space1`, the stride table of the view heap's
///   buffer views, which also has those views made ready for the dispatch;
/// - `sampler <n> <w0> <w1> <w2> <w3> [compare]`: the immediate sampler `s<n> space0`, the
///   console's four sampler words in hex (a comparison sampler with `compare`), `n` from 0
///   without gaps.
///
/// The rest of the interface is the console layout's (see [`without_translation`]).
#[derive(Debug, Clone, Default)]
struct Interface {
    group_base: Option<u32>,
    strides: bool,
    samplers: Vec<([u32; 4], bool)>,
}

/// These portable lighting replacements embed the 1M-slot heap's null
/// and shared-CBV slots. Use the translation on a wider heap unless a
/// replacement compiled for that layout is available.
fn needs_wide_lighting_variant(hash: &str) -> bool {
    matches!(
        hash,
        "0873f80dd84a3c5c"
            | "32ed072b9f845048"
            | "3592426e3e9142d8"
            | "36f04a4ed0ad1d9b"
            | "b58eb3ca6ee46427"
            | "f22a76fcb967ee59"
            | "f607780aa8e502d0"
    )
}

// Limit wave32-required compute replacements to wave32 profiles.
const WAVE32_ONLY_COMPUTE: &[&str] = &[
    "2dc364df5d3278b8",
    "940c2635dc1312f4",
    "df11dcd012cd7382",
    "e535cfd7baac93b8",
    "f0c91b4d2578f5bf",
];

// Fall back to the translated pixel shader when `LARP_HEAP_FIRST_LANE` is active
// (Windows AMD default or explicit override), because these pixel replacements
// index table-backed handles without `WaveReadLaneFirst` scalarization.
const HEAP_FIRST_LANE_FALLBACK_PIXEL: &[&str] = &["19acd330dacc8f32", "6539386abadf88c7"];

/// The graphics replacements that add the host's zero ([`USER_ZERO`]) to their user-data rows, each
/// with the dword its code reads the zero from: the first past the console layout's own, where the
/// translation has it on an NVIDIA card. No other card's translation asks for the zero, so
/// [`with_zero`] declares it there. Without it the code reads past its root constants, takes
/// what lies there for the row its descriptor tables are in, and draws garbage. Kept equal to the
/// sources by `apps/larp/tests/shader_sources.rs`.
const ZERO_WORDS: &[(&str, u32)] = &[
    ("19acd330dacc8f32", 17),
    ("4f4ec7b16673362f", 10),
    ("6539386abadf88c7", 17),
];

/// Every replacement that adds the host's zero to its rows, with the dword it reads it from, sorted
/// (for the source check in `apps/larp/tests/shader_sources.rs`).
pub fn zero_words() -> &'static [(&'static str, u32)] {
    ZERO_WORDS
}

/// The dword replacement `hash` reads the host's zero from, if it does ([`ZERO_WORDS`]).
fn zero_word(hash: &str) -> Option<u32> {
    ZERO_WORDS.iter().find(|z| z.0 == hash).map(|z| z.1)
}

fn wave_profile_allowed(hash: &str, stage: &str, host_wave32: bool) -> bool {
    host_wave32 || stage != "compute" || !WAVE32_ONLY_COMPUTE.contains(&hash)
}

fn heap_first_lane_allowed(hash: &str, stage: &str, heap_first_lane: bool) -> bool {
    !heap_first_lane || stage != "pixel" || !HEAP_FIRST_LANE_FALLBACK_PIXEL.contains(&hash)
}

/// `LARP_REPLACE_EXCLUDE`: the programs that run their translation although the folder has a
/// replacement, for telling on a tester's card whether a lost device is the replacement's.
fn excluded() -> &'static [ReplacementHash] {
    static EXCLUDED: OnceLock<Vec<ReplacementHash>> = OnceLock::new();
    EXCLUDED.get_or_init(|| {
        let value = std::env::var("LARP_REPLACE_EXCLUDE").unwrap_or_default();
        let (hashes, unknown) = read_excluded(&value);
        if !unknown.is_empty() {
            tracing::warn!(?unknown, "LARP_REPLACE_EXCLUDE: neither `ray-walks` nor a hash of 16 hex digits, ignored");
        }
        if !hashes.is_empty() {
            let programs = hashes.iter().map(|h| format!("{:016x}", h.0)).collect::<Vec<_>>().join(",");
            tracing::info!(programs, "shader replacements left out, their translations are used (LARP_REPLACE_EXCLUDE)");
        }
        hashes
    })
}

/// The programs `value` names, and its words that name none. `ray-walks` is every program whose
/// walks through ray tracing structures the translator turns into host ray queries itself
/// (`larp_shader::emit::sites`).
fn read_excluded(value: &str) -> (Vec<ReplacementHash>, Vec<&str>) {
    let (mut hashes, mut unknown) = (Vec::new(), Vec::new());
    for word in value.split([',', ' ']).map(str::trim).filter(|w| !w.is_empty()) {
        if word.eq_ignore_ascii_case("ray-walks") {
            hashes.extend((0..).map_while(larp_shader::emit::sites::program_hash).map(ReplacementHash));
        } else if let Some(hash) = ReplacementHash::parse(&word.trim_start_matches("0x").to_ascii_lowercase()) {
            hashes.push(hash);
        } else {
            unknown.push(word);
        }
    }
    (hashes, unknown)
}

fn entry(hash: &str, stage: &str) -> Option<&'static File> {
    if !wave_profile_allowed(hash, stage, larp_shader::emit::host_uses_wave32()) {
        return None;
    }
    if !heap_first_lane_allowed(hash, stage, larp_shader::emit::heap_first_lane_enabled()) {
        return None;
    }
    if shadow_atlas_left_out(hash, stage, larp_shader::emit::linear_shadow_atlas()) {
        return None;
    }
    let stage = STAGES.iter().find(|s| s.0 == stage)?.0;
    let key = ReplacementHash::parse(hash)?;
    if excluded().contains(&key) {
        return None;
    }
    files().get(&(key, stage)).and_then(|file| host_build(hash, file, committed_guard()))
}

/// The replacements whose source has something behind `LARP_COMMITTED_GUARD` (its own, or
/// `trace_shadow_rays.hlsli`'s): the reads of a ray query's committed hit, or (in
/// `b0f711280e298008` nothing else) the group-memory fences the translator's
/// `lds_wave_fence_on` puts into translated programs for the same hosts. They are the ones
/// `apps/larp/build.rs` also compiles into `intel/`. Kept equal to the sources
/// by `apps/larp/tests/shader_sources.rs`.
const GUARDED: [&str; 27] = [
    "002e93a6cc2aa355",
    "02737aba304c298a",
    "07c93bfb77fecebb",
    "0e64f14fae060d04",
    "1250dc0656b3c091",
    "17829ac71aab4e8d",
    "2561af9577c47289",
    "306e8053bb5c7b83",
    "32ed072b9f845048",
    "3592426e3e9142d8",
    "36f04a4ed0ad1d9b",
    "3adb6fc86da11a5b",
    "3d121c93c7f9a057",
    "559d9f0184e15fe3",
    "96ccb14ef981fd85",
    "9ac4b1d124bf5473",
    "a1b20bc47e3c9597",
    "a74a0746279f960d",
    "aeb93e0888250bd3",
    "afeea48bbb9913ad",
    "b0f711280e298008",
    "b58eb3ca6ee46427",
    "be59cd593738e557",
    "dbdbf36298727135",
    "f22a76fcb967ee59",
    "fb515ca95d694c18",
    "ffd9788ba9fec033",
];

/// Whether replacement `hash` has reads that need the committed guard on a host
/// that takes it ([`GUARDED`]).
pub fn needs_committed_guard(hash: &str) -> bool {
    GUARDED.binary_search(&hash).is_ok()
}

/// Every replacement [`needs_committed_guard`] names, sorted (for the source check in
/// `apps/larp/tests/shader_sources.rs`).
pub fn committed_guard_hashes() -> &'static [&'static str] {
    &GUARDED
}

/// Whether this host takes the replacements' builds with the ray queries' `Committed*`
/// getters behind a branch: where the translator's own ray queries have them so
/// (`larp_shader::emit::intel_forms`: an Intel card under Windows, an AMD card there
/// in a build with AMD's Windows defaults, or any host where `LARP_COMMITTED_GUARD` asks). Asked at each call: the host is known once its device is.
fn committed_guard() -> bool {
    larp_shader::emit::intel_forms() & larp_shader::emit::INTEL_COMMITTED_GUARD != 0
}

/// The build of replacement `hash` (`file`) for this host: its `intel/` build where
/// `guard` ([`committed_guard`]) and the folder has one, the file itself on every other
/// host and for every other program. With the guard on, a program that needs it
/// ([`needs_committed_guard`]) and has no `intel/` build in the folder (a partial
/// install) has none: its unguarded reads hang an AMD card (#6320), and the
/// translation has the guard.
fn host_build<'a>(hash: &str, file: &'a File, guard: bool) -> Option<&'a File> {
    match file.intel.as_deref() {
        Some(intel) if guard => Some(intel),
        None if guard && needs_committed_guard(hash) => {
            tracing::debug!(hash, "shader replacement: no guarded build, the translation is used");
            None
        }
        _ => Some(file),
    }
}

/// The build of a replacement for the host's view heap. Every 1M-slot build
/// has the portable heap's null, title-end and heap-view slots built in, so on
/// the wide heap (2M slots) only a `heap-2097152` build is usable: without one
/// the program is the translation's.
fn pick_heap_variant<'a>(hash: &str, stage: &str, file: &'a File) -> Option<&'a File> {
    pick_for_heap(wide_heap(), hash, stage, file)
}

/// Whether the host's view heap is the wide one (2M slots).
fn wide_heap() -> bool {
    larp_shader::emit::view_heap_limit() == (1 << 21) - 1
}

/// [`pick_heap_variant`] for a heap known to be wide (2M slots) or not.
fn pick_for_heap<'a>(wide_heap: bool, hash: &str, stage: &str, file: &'a File) -> Option<&'a File> {
    if wide_heap {
        if file.wide.is_none() {
            let lighting = needs_wide_lighting_variant(hash);
            tracing::debug!(hash, stage, lighting, "shader replacement: no wide-heap build, the translation is used");
        }
        return file.wide.as_deref();
    }
    Some(file)
}

/// The `-O3` build to use for `base` on a heap known to be wide or not: its
/// counters variant for that heap when it has one (only a diagnostics build
/// run with `LARP_RT_COUNTS` on loads those), then relaxed arithmetic if requested,
/// then the plain build. Skip any variant that can't serve this heap.
fn o3_for_heap<'a>(wide_heap: bool, hash: &str, stage: &str, base: &'a File) -> Option<&'a File> {
    let selected = [base.counted.as_deref(), base.fast.as_deref()]
        .into_iter()
        .flatten()
        .find(|f| !wide_heap || f.wide.is_some())
        .unwrap_or(base);
    pick_for_heap(wide_heap, hash, stage, selected)
}

/// Whether program `hash` of `stage` has a replacement file (which [`apply`]
/// may still skip or refuse): its translation then keeps the console
/// layout's user data (`crate::pipeline`), as the replacement's code reads
/// them there. None before [`open`] has read the folder (unit tests that
/// translate without it, for one), rather than [`files`]' panic.
pub(crate) fn has(hash: &str, stage: &str) -> bool {
    FOLDER.get().is_some_and(Result::is_ok) && entry(hash, stage).is_some()
}

/// The usable file for program `hash` of `stage`.
fn file(hash: &str, stage: &str) -> Option<&'static File> {
    entry(hash, stage).and_then(|f| pick_heap_variant(hash, stage, f))
}

/// Whether the folder has a file for the program with hash `hash`, of any
/// stage and whichever of its builds this host takes: such a program is
/// translated with the bindings every replacement was written for
/// (`crate::shader_cache`). False before the folder is read ([`open`]: at
/// the start, before any program is translated) and with replacements off.
pub(crate) fn replaces(hash: u64) -> bool {
    let h = format!("{hash:016x}");
    STAGES.iter().any(|stage| has(&h, stage.0))
}

/// Reads the folder resolved for this executable once at the start of `larp run`
/// and `translate`. `built` lists this build's base replacement filenames.
pub fn open(built: &str) -> Result<(), String> {
    FOLDER
        .get_or_init(|| {
            let override_value = std::env::var_os("LARP_SHADER_REPLACE");
            let files = match resolve_folder_with_exe(built, override_value.as_deref(), std::env::current_exe)? {
                FolderResolution::Disabled => {
                    tracing::info!(
                        "shader replacements: off (LARP_SHADER_REPLACE=0), every shader is the translation's"
                    );
                    Ok(HashMap::new())
                }
                FolderResolution::NotFound { candidates } => {
                    Err(missing_folder(&candidates))
                }
                FolderResolution::Found {
                    folder,
                    candidates,
                    expected_built,
                    overridden,
                } => {
                    tracing::info!(folder = %folder.display(), "shader replacements: the folder taken");
                    if !overridden {
                        let cwd = std::env::current_dir().ok();
                        let others = other_sets(&folder, &candidates, cwd.as_deref());
                        if !others.is_empty() {
                            let others: Vec<String> =
                                others.iter().map(|d| d.display().to_string()).collect();
                            tracing::info!(
                                folders = %others.join(", "),
                                "shader replacements: these other sets exist and are not the one taken"
                            );
                        }
                    }
                    if expected_built && let Some(why) = emptied_folder(&folder, built) {
                        return Err(why);
                    }
                    let mut files = read(&folder, if expected_built { built } else { "" })?;
                    let uncapped = view_heap_word() == Some("uncapped");
                    settle_shadow_atlas(&mut files, |hash, file| {
                        shadow_atlas_member_usable(hash, file, excluded(), uncapped)
                    });
                    Ok(compact(files))
                }
            }?;
            let loaded = files.values().filter(|file| file.fast.is_some()).count();
            let raw = std::env::var_os("LARP_FAST_REPLACE").unwrap_or_default();
            if !matches!(raw.to_str(), Some("1" | "0" | "")) {
                tracing::info!(
                    "shader replacements: fast variants off (ignored LARP_FAST_REPLACE={raw:?}, expected exactly \"1\")"
                );
            } else {
                let state = if loaded > 0 { "on" } else { "off" };
                tracing::info!(
                    "shader replacements: fast variants {state} ({loaded} loaded, LARP_FAST_REPLACE={raw:?})"
                );
            }
            Ok(files)
        })
        .as_ref()
        .map(|_| ())
        .map_err(Clone::clone)
}

/// The compute replacements that write and read the ray-traced local shadows'
/// mask atlas. They keep its bytes in a layout of the layer's own, as do two
/// programs of the same path that are translated
/// (`larp_shader::emit::use_linear_shadow_atlas`).
const SHADOW_ATLAS: [&str; 7] = [
    "002e93a6cc2aa355",
    "07c93bfb77fecebb",
    "0e64f14fae060d04",
    "96ccb14ef981fd85",
    "b1eb5db361c10621",
    "c07823591d4c66c0",
    "dbdbf36298727135",
];

/// All of [`SHADOW_ATLAS`] or none: with one of them missing (a folder that
/// lost files, one refused, `LARP_NATIVE_SHADERS`) or not `usable`, the title's
/// own program in its place would read the others' bytes in the console's
/// layout. The others are then left out too, and the translated writers keep
/// that layout. Before any program is translated.
fn settle_shadow_atlas<F>(files: &mut HashMap<(String, &'static str), F>, usable: impl Fn(&str, &F) -> bool) {
    let key = |hash: &str| (hash.to_owned(), "compute");
    let missing: Vec<&str> =
        SHADOW_ATLAS.into_iter().filter(|h| !files.get(&key(h)).is_some_and(|file| usable(h, file))).collect();
    if !missing.is_empty() && SHADOW_ATLAS.iter().any(|h| files.contains_key(&key(h))) {
        tracing::warn!(
            missing = %missing.join(", "),
            "shader replacements: the ray-traced local shadows' set is not complete, or one of it cannot be used, so \
             none of it is used"
        );
        for hash in SHADOW_ATLAS {
            files.remove(&key(hash));
        }
    }
    larp_shader::emit::use_linear_shadow_atlas(missing.is_empty());
}

/// Whether [`entry`] and [`apply`] take member `hash` of [`SHADOW_ATLAS`] on every host this
/// folder can meet, asked before the host is known:
/// - it is not in `excluded` (`LARP_REPLACE_EXCLUDE`);
/// - one that needs the committed guard has its `intel/` build, for the 2M-slot heap too where the
///   portable file has that one ([`host_build`]);
/// - with `uncapped` (`LARP_VIEW_HEAP=uncapped`) it has its build for that heap. Without it the
///   default checks root builds and `auto` checks the selected host builds.
fn shadow_atlas_member_usable(hash: &str, file: &File, excluded: &[ReplacementHash], uncapped: bool) -> bool {
    if !ReplacementHash::parse(hash).is_some_and(|key| !excluded.contains(&key))
        || (uncapped && file.wide.is_none())
    {
        return false;
    }
    // Even an optional intel/ build is selected by host_build when the guard
    // is on. Check the same O3 selector as apply for both possible heaps:
    // auto can select a guarded wide build even when the root lacks one.
    // The device check below covers that case once the host is known.
    [false, true].into_iter().all(|guard| {
        shadow_atlas_variants_usable(hash, file, guard, uncapped, None)
    })
}

/// The heap size is not fixed until after device creation. Check the real
/// selection for a portable heap and, when possible, for a wide heap.
/// Optional counted/fast variants that lack the wide build fall back to the
/// next variant exactly as apply does. No runtime probing here.
fn shadow_atlas_variants_usable(
    hash: &str,
    file: &File,
    guard: bool,
    uncapped: bool,
    native_16bit_ops: Option<bool>,
) -> bool {
    let Some(base) = host_build(hash, file, guard) else { return false };
    let allowed = |wide| {
        o3_for_heap(wide, hash, "compute", base)
            .is_some_and(|selected| device_refusal(selected.native_16bit, native_16bit_ops).is_none())
    };
    allowed(false) && (!(uncapped || file.wide.is_some()) || allowed(true))
}

/// Leaves all of [`SHADOW_ATLAS`] out ([`entry`]) on a host device that refuses one of them for its
/// native 16-bit types ([`device_refusal`]). Called when the device is made: after [`open`], before
/// any program is translated.
pub(crate) fn settle_shadow_atlas_for_device(native_16bit_ops: Option<bool>) {
    let Some(Ok(files)) = FOLDER.get() else { return };
    let guard = committed_guard();
    if shadow_atlas_device_refused(files, guard, view_heap_word(), native_16bit_ops) {
        tracing::warn!(
            "shader replacements: the host device cannot run all of the ray-traced local shadows' set, so none of it is \
             used"
        );
        larp_shader::emit::use_linear_shadow_atlas(false);
    }
}

fn shadow_atlas_device_refused(
    files: &HashMap<(ReplacementHash, &'static str), File>,
    guard: bool,
    word: Option<&str>,
    native_16bit_ops: Option<bool>,
) -> bool {
    // In auto mode a complete guarded set can select wide without a
    // complete root set. Check it before any atlas writer is translated.
    let check_wide = word == Some("uncapped")
        || (word == Some("auto") && missing_wide_variants_for(files, guard) == 0);
    SHADOW_ATLAS.iter().any(|hash| {
        ReplacementHash::parse(hash)
            .and_then(|key| files.get(&(key, "compute")))
            .is_some_and(|file| {
                // Preserve the conservative portable refusal, and include
                // the selected variant for either heap that may be chosen.
                device_refusal(file.native_16bit, native_16bit_ops).is_some()
                    || !shadow_atlas_variants_usable(hash, file, guard, check_wide, native_16bit_ops)
            })
    })
}

/// Whether `hash` of `stage` is one of [`SHADOW_ATLAS`] while the set is not used (`linear`: what the
/// translated writers were told).
fn shadow_atlas_left_out(hash: &str, stage: &str, linear: bool) -> bool {
    !linear && stage == "compute" && SHADOW_ATLAS.contains(&hash)
}

/// `LARP_SHADER_REPLACE=0` (or `off`): no replacement is read and every
/// shader is the translation's, to tell a fault that goes with a
/// replacement from one that does not without moving the folder.
fn switched_off() -> bool {
    std::env::var("LARP_SHADER_REPLACE").is_ok_and(|v| off_value(&v))
}

/// Whether a `LARP_SHADER_REPLACE` value is an off value: `0`, `off` or
/// `none`, in any case, the spaces and quotes around it left out. (`OFF`
/// was taken for a folder of that name, and `larp run` stopped at the start.)
fn off_value(value: &str) -> bool {
    let value = value.trim().trim_matches('"').trim();
    ["0", "off", "none"].iter().any(|off| value.eq_ignore_ascii_case(off))
}

/// The folder a `LARP_SHADER_REPLACE` value names, the spaces and quotes
/// around it left out as for the other folder variables
/// ([`larp_core::config::env_path_value`]): a cmd line's `set X=<folder> &&
/// ...` keeps the space before `&&`, `set X="<folder>"` keeps the quotes, and
/// the folder with either could not be read, which stopped `larp run` at the
/// start. Nothing left names none (the default folders are looked for, as
/// when it is unset).
fn named_folder(value: &std::ffi::OsStr) -> Option<PathBuf> {
    larp_core::config::env_path_value(value)
}

/// The usable files, read by [`open`] at the start.
fn files() -> &'static HashMap<(ReplacementHash, &'static str), File> {
    FOLDER.get().and_then(|f| f.as_ref().ok()).expect("shader_replace::open succeeded at the start")
}

/// Whether a named folder is the package's, including a relative path to it.
fn is_packaged_folder(dir: &Path, exe: &Path) -> bool {
    let Some(parent) = exe.parent() else { return false };
    let beside = parent.join("shader-replace");
    dir == beside || matches!((dir.canonicalize(), beside.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Result of resolving the replacement folder without loading replacement files
/// or initializing the process-wide cache used by `open`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderResolution {
    /// An explicit off value disables all replacements.
    Disabled,
    /// An explicit override or a default candidate selected by the resolver.
    Found {
        /// The selected directory, not yet opened by the resolver.
        folder: PathBuf,
        /// Search candidates in precedence order.
        candidates: Vec<PathBuf>,
        /// Whether the directory is expected to contain this build's files.
        expected_built: bool,
        /// Whether an explicit folder override selected this directory.
        overridden: bool,
    },
    /// None of the default candidate directories was found.
    NotFound {
        /// The candidate directories in the order they were searched.
        candidates: Vec<PathBuf>,
    },
}

/// Resolve the same folder used by `open`. This does not read shader files,
/// cache the result, or mutate process state.
pub fn resolve_folder_for(
    built: &str,
    exe: &Path,
    override_value: Option<&std::ffi::OsStr>,
) -> Result<FolderResolution, String> {
    resolve_folder_with_exe(built, override_value, || Ok(exe.to_path_buf()))
}

fn resolve_folder_with_exe(
    built: &str,
    override_value: Option<&std::ffi::OsStr>,
    current_exe: impl FnOnce() -> std::io::Result<PathBuf>,
) -> Result<FolderResolution, String> {
    if override_value
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(off_value)
    {
        return Ok(FolderResolution::Disabled);
    }

    let named = override_value.and_then(named_folder);
    let (folder, candidates, expected_built, overridden) = match named {
        Some(folder) => {
            let expected_built = current_exe().is_ok_and(|exe| is_packaged_folder(&folder, &exe));
            (folder.clone(), vec![folder], expected_built, true)
        }
        None => {
            let exe = current_exe().map_err(|e| {
                format!("no replacement shaders: the executable's folder is not known ({e})")
            })?;
            let at = exe.parent().unwrap_or(Path::new("."));
            let candidates = candidates(at);
            let Some(folder) = first_folder(&candidates, built) else {
                return Ok(FolderResolution::NotFound { candidates });
            };
            (folder, candidates, true, false)
        }
    };

    Ok(FolderResolution::Found {
        folder,
        candidates,
        expected_built,
        overridden,
    })
}

fn missing_folder(candidates: &[PathBuf]) -> String {
    let looked: Vec<String> = candidates.iter().map(|d| d.display().to_string()).collect();
    format!(
        "no replacement shaders: none of these folders exists: {} (LARP_SHADER_REPLACE=<folder> names another)",
        looked.join(", ")
    )
}

/// Why the start ends at `dir`, the folder of this package or build, when it
/// holds none of the shaders `built` names. It was there and is empty: deleted
/// for an update after the update was unpacked, or unpacked in part. Without
/// the shaders the ray tracing programs run as translated, at a fraction of
/// the frame rate, and ray traced shadows and reflections are missing, so this
/// ends the start as a missing folder does ([`missing_folder`]).
///
/// A folder of HLSL sources is a developer's and is warned about
/// ([`nothing_usable`]), as is one that lacks only some of the shaders; a
/// folder that cannot be read is [`read`]'s to report.
pub fn emptied_folder(dir: &Path, built: &str) -> Option<String> {
    let mut wanted = built.lines().filter(|name| name.ends_with(".dxil")).peekable();
    wanted.peek()?;
    let names = file_names(&replacement_file_paths(replacement_entries(dir).ok()?.map(|e| e.map(|e| e.path()))));
    if names.iter().any(|name| is_hlsl(name)) || wanted.any(|name| names.iter().any(|n| n == name)) {
        return None;
    }
    Some(format!(
        "no replacement shaders: this folder holds none of them: {} (restore bin/shader-replace from the matching \
         FULL zip. LARP_SHADER_REPLACE=0 starts without them, much slower and without ray traced shadows \
         and reflections)",
        dir.display()
    ))
}

#[cfg(test)]
#[test]
fn an_emptied_folder_ends_the_start_and_any_other_does_not() {
    let dir = std::env::temp_dir().join(format!("larp-shader-replace-emptied-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let built = "0000000000000001.pixel.dxil\n0000000000000001.pixel.views\n0000000000000002.compute.dxil\n";
    let empty = emptied_folder(&dir, built);
    // A build that lists no shader, and a folder that is not there.
    let nothing_listed = emptied_folder(&dir, "");
    let no_folder = emptied_folder(&dir.join("none"), built);
    // What is no shader of this build does not count; one that is does.
    std::fs::write(dir.join("0000000000000001.pixel.views"), b"x").unwrap();
    std::fs::write(dir.join("00000000000000ff.pixel.dxil"), b"x").unwrap();
    let others_only = emptied_folder(&dir, built);
    std::fs::write(dir.join("0000000000000002.compute.dxil"), b"x").unwrap();
    let one_there = emptied_folder(&dir, built);
    std::fs::remove_file(dir.join("0000000000000002.compute.dxil")).unwrap();
    std::fs::write(dir.join("0000000000000002.compute.hlsl"), b"x").unwrap();
    let sources = emptied_folder(&dir, built);
    std::fs::remove_dir_all(&dir).unwrap();
    // The launcher knows the case by these words (`core/endreason.rs`).
    let words = "no replacement shaders: this folder holds none of them: ";
    assert!(empty.is_some_and(|why| why.starts_with(words) && why.contains("FULL zip")));
    assert!(others_only.is_some_and(|why| why.starts_with(words)));
    assert_eq!((nothing_listed, no_folder, one_there, sources), (None, None, None, None));
}

/// Where the replacements' folder is looked for, in order, from the
/// executable's folder `at`: beside the executable (a distribution's
/// layout), then the build tree's `target\shader-replace`, which `build.rs`
/// writes: one level up from `target\<profile>\` (a plain `cargo build`,
/// as the README builds) and two levels up from `target\<target>\<profile>\`
/// (a build with `--target`). `build.rs` writes only `target\shader-replace`,
/// so the folder one level up is tried only when it is `target`: under
/// `--target` it is `target\<target>`, and a stale `shader-replace` left
/// there must not win over the real one.
fn candidates(at: &Path) -> Vec<PathBuf> {
    let up = at.parent().filter(|d| d.file_name().is_some_and(|n| n.eq_ignore_ascii_case("target")));
    [Some(at), up, at.parent().and_then(Path::parent)]
        .into_iter()
        .flatten()
        .map(|d| d.join("shader-replace"))
        .collect()
}

/// A copy of shaders/replace beside a Cargo executable can hide the compiled
/// set and leave ray traced shadows and reflections missing. Only step past
/// sources to a complete target/shader-replace, never past a compiled override.
fn first_folder(looked: &[PathBuf], built: &str) -> Option<PathBuf> {
    first_folder_with(looked, built, Path::is_dir)
}

fn first_folder_with(
    looked: &[PathBuf],
    built: &str,
    is_dir: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    // Keep the runtime's original fallback semantics: a candidate whose
    // metadata cannot be queried is treated as absent, not as a fatal error.
    let first = looked.iter().find(|dir| is_dir(dir))?;
    if let [beside, output, ..] = looked
        && first == beside
        && output
            .parent()
            .is_some_and(|parent| parent.file_name().is_some_and(|n| n.eq_ignore_ascii_case("target")))
        && built.lines().any(|name| name.ends_with(".dxil"))
        && sources_only(beside)
        && output_has_all(output, built)
    {
        return Some(output.clone());
    }
    Some(first.clone())
}

fn output_has_all(output: &Path, built: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(output) else { return false };
    let mut files = std::collections::HashSet::new();
    for entry in entries {
        let Ok(entry) = entry else { return false };
        if std::fs::metadata(entry.path()).is_ok_and(|m| m.is_file()) {
            files.insert(entry.file_name());
        }
    }
    built.lines().all(|name| files.contains(std::ffi::OsStr::new(name)))
}

fn sources_only(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    let mut source = false;
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let Ok(meta) = std::fs::metadata(entry.path()) else { return false };
        if !meta.is_file() {
            continue;
        }
        if entry.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("dxil")) {
            return false;
        }
        source |= entry.file_name().to_str().is_some_and(is_hlsl);
    }
    source
}

/// The sets that exist and are not `taken`: the candidates after it, and the
/// checkout's own build output when the working directory `cwd` is a
/// repository root -- a set a package's layout never searches, which is the
/// one #2918's report was shadowed by. Named in the log only: the folder
/// taken stays [`first_folder`]'s, so a distribution's install is never
/// overridden by whichever checkout the shell happens to be in.
fn other_sets(taken: &Path, looked: &[PathBuf], cwd: Option<&Path>) -> Vec<PathBuf> {
    let mut others: Vec<PathBuf> =
        looked.iter().filter(|dir| dir.as_path() != taken && dir.is_dir()).cloned().collect();
    let built = cwd
        .and_then(checkout_build_output)
        .filter(|built| built != taken && !others.contains(built));
    if let Some(built) = built {
        others.push(built);
    }
    others
}

/// A checkout's own `target\shader-replace`, when `cwd` is the repository root
/// (`Cargo.toml` beside it). `build.rs` writes that folder.
fn checkout_build_output(cwd: &Path) -> Option<PathBuf> {
    let built = cwd.join("target").join("shader-replace");
    (cwd.join("Cargo.toml").is_file() && built.is_dir()).then_some(built)
}

fn folder_read_error(dir: &Path, e: std::io::Error) -> String {
    format!("the replacement shaders' folder {} cannot be read: {e}", dir.display())
}

fn replacement_entries(dir: &Path) -> Result<std::fs::ReadDir, String> {
    std::fs::read_dir(dir).map_err(|e| folder_read_error(dir, e))
}

/// Checks every directory entry for the doctor command; startup intentionally
/// skips individual unreadable entries after opening the directory.
pub fn check_replacement_folder(dir: &Path) -> Result<(), String> {
    for entry in replacement_entries(dir)? {
        entry.map_err(|e| folder_read_error(dir, e))?;
    }
    Ok(())
}

fn replacement_file_paths(
    entries: impl IntoIterator<Item = std::io::Result<PathBuf>>,
) -> Vec<PathBuf> {
    entries.into_iter().flatten().filter(|path| path.is_file()).collect()
}

fn read(dir: &Path, expected: &str) -> Result<HashMap<(String, &'static str), File>, String> {
    let mut files = HashMap::new();
    let mut refused = 0u64;
    // Profiles can keep the translated game shaders for replacements that
    // are incompatible with their host descriptor layout.
    let native = std::env::var("LARP_NATIVE_SHADERS").unwrap_or_default();
    let native: std::collections::HashSet<_> = native.split_ascii_whitespace().collect();
    let mut paths = replacement_file_paths(replacement_entries(dir)?.map(|entry| {
        entry.map(|entry| entry.path())
    }));
    // A native override skips loading a shader that is still present in the package.
    let missing = missing_built_replacements(expected, &paths);
    if !missing.is_empty() {
        tracing::warn!(
            folder = %dir.display(),
            missing = %missing.join(", "),
            "shader replacements: files built for this executable are missing; set LARP_SHADER_REPLACE to the matching compiled folder"
        );
    }
    paths.retain(|path| {
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        !name.split_once('.').is_some_and(|(hash, _)| native.contains(hash))
    });
    paths.sort();
    // The names as this pass saw them, for the warning below (no second listing).
    let names = file_names(&paths);
    let (declarations, paths): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|p| p.extension().is_some_and(|e| e == "views"));
    let (interfaces, paths): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|p| p.extension().is_some_and(|e| e == "interface"));
    let bundled = !expected.is_empty();
    for path in paths {
        match load(&path, bundled) {
            Ok((key, file)) => {
                files.insert(key, file);
            }
            Err(why) => {
                refused += 1;
                tracing::warn!(file = %path.display(), "shader replacement refused: {why}; the translation is used");
            }
        }
    }
    for path in declarations {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let declared = key(name, ".views").ok_or_else(|| {
            "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.views".to_owned()
        });
        let declared = declared.and_then(|(hash, stage, _)| {
            let key = (hash, stage);
            if !files.contains_key(&key) {
                return Err(format!(
                    "a declaration of structure views with no usable {}.{}.dxil beside it",
                    key.0, key.1
                ));
            }
            let views = views(&path);
            match views {
                Ok((views, heap)) => {
                    let file = files.get_mut(&key).expect("checked above");
                    file.views = views;
                    file.heap = heap;
                    Ok(())
                }
                Err(why) => {
                    // The container was written to trace these views: without them it is not used.
                    let name = files.remove(&key).map(|f| f.path.display().to_string()).unwrap_or_default();
                    Err(format!("{why}; the replacement {name} beside it is not used"))
                }
            }
        });
        if let Err(why) = declared {
            refused += 1;
            tracing::warn!(file = %path.display(), "shader replacement refused: {why}; the translation is used");
        }
    }
    for path in interfaces {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let declared = key(name, ".interface")
            .ok_or_else(|| "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.interface".to_owned())
            .and_then(|(hash, stage, _)| {
                let key = (hash, stage);
                if !files.contains_key(&key) {
                    return Err(format!("an interface with no usable {}.{}.dxil beside it", key.0, key.1));
                }
                let interface = read_interface(&path)?;
                files.get_mut(&key).expect("checked above").interface = Some(interface);
                Ok(())
            });
        if let Err(why) = declared {
            refused += 1;
            tracing::warn!(file = %path.display(), "shader replacement interface refused: {why}");
        }
    }
    let fast = fast_enabled();
    attach_variants_with(dir, &mut files, &mut refused, rt_counts_wanted(), fast, |path, base, label, refused| {
        load_variant(path, base, label, refused, bundled)
    });
    let finite = larp_core::switch::exact_on("LARP_FINITE_DECALS", "1");
    if !select_finite_decals(&mut files, finite, if finite { excluded() } else { &[] }, |path, base| {
        load_variant(&dir.join("finite-decals").join(path), base, "finite decals", &mut refused, bundled)
    }) {
        tracing::warn!("shader replacements: incomplete finite-decals set, keeping the original shaders (said once)");
    }
    REFUSED.fetch_add(refused, Relaxed);
    tracing::info!(
        folder = %dir.display(),
        usable = files.len(),
        with_structure_views = files.values().filter(|f| !f.views.is_empty()).count(),
        with_interface = files.values().filter(|f| f.interface.is_some()).count(),
        // Only a diagnostics build run with `LARP_RT_COUNTS` on reads `rt-counts/`.
        with_counters = files.values().filter(|f| f.counted.is_some()).count(),
        refused,
        "shader replacements: folder read"
    );
    if let Some(why) = nothing_usable(files.len(), &names) {
        tracing::warn!(folder = %dir.display(), "shader replacements: {why}");
    }
    Ok(files)
}

// The classifier and resolver must agree about pixels with no object. Publish the
// whole set before entry_identity reads the selected bytes, or keep every original.
const FINITE_DECALS: [(&str, &str); 3] = [
    ("b96880482a17f632", "compute"),
    ("c4183d3cbee28e8e", "compute"),
    ("7c649c422f6208e4", "pixel"),
];

fn select_finite_decals(
    files: &mut HashMap<(String, &'static str), File>,
    enabled: bool,
    excluded: &[ReplacementHash],
    mut load: impl FnMut(&Path, &File) -> Option<File>,
) -> bool {
    if !enabled {
        return true;
    }
    let mut selected = Vec::with_capacity(FINITE_DECALS.len());
    for (hash, stage) in FINITE_DECALS {
        if ReplacementHash::parse(hash).is_none_or(|h| excluded.contains(&h)) {
            return false;
        }
        let key = (hash.to_owned(), stage);
        let Some(base) = files.get(&key) else { return false };
        let name = format!("{hash}.{stage}.dxil");
        let Some(mut normal) = load(Path::new(&name), base) else { return false };
        let Some(wide) = load(&Path::new("heap-2097152").join(&name), base) else { return false };
        normal.wide = Some(Box::new(wide));
        selected.push((key, normal));
    }
    files.extend(selected);
    true
}

fn load_variant(path: &Path, base: &File, label: &str, refused: &mut u64, bundled: bool) -> Option<File> {
    if !path.is_file() {
        return None;
    }
    match load(path, bundled) {
        Ok((_, mut variant)) => {
            variant.views.clone_from(&base.views);
            variant.interface.clone_from(&base.interface);
            variant.heap = base.heap;
            Some(variant)
        }
        Err(why) => {
            *refused += 1;
            tracing::warn!(file = %path.display(), "{label} shader replacement refused: {why}");
            None
        }
    }
}

fn compact(
    files: HashMap<(String, &'static str), File>,
) -> HashMap<(ReplacementHash, &'static str), File> {
    files
        .into_iter()
        .map(|((hash, stage), file)| {
            let hash =
                ReplacementHash::parse(&hash).expect("key() validated the replacement hash");
            ((hash, stage), file)
        })
        .collect()
}

/// The switch that makes a diagnostics build read the `rt-counts/` replacements.
const RT_COUNTS: &str = "LARP_RT_COUNTS";

/// The loader and warm manifest must agree on the literal fast-math opt-in.
pub(crate) fn fast_enabled() -> bool {
    const NAME: &str = "LARP_FAST_REPLACE";
    // exact_on normally accepts command-line padding. This opt-in forbids it.
    larp_core::switch::exact_on(NAME, "1") && std::env::var_os(NAME).is_some_and(|v| v == "1")
}

/// Whether the counters' replacements (`rt-counts/`) are read and used: a
/// diagnostics build with `LARP_RT_COUNTS` on. They add global atomic
/// increments on `u252` to the full-screen ray-tracing passes, which cost far
/// more than the passes themselves, so a profiling run leaves them off. The
/// answer is fixed for the process, as the report that explains its counters
/// reads it again.
pub(crate) fn rt_counts_wanted() -> bool {
    static WANTED: OnceLock<bool> = OnceLock::new();
    *WANTED.get_or_init(|| counters_wanted(cfg!(feature = "diagnostics"), std::env::var_os(RT_COUNTS).as_deref()))
}

/// [`rt_counts_wanted`] for a build known to be a diagnostics build or not,
/// and the value of `LARP_RT_COUNTS` already read. A plain build leaves the
/// variable unparsed, so it never warns of it.
fn counters_wanted(diagnostics: bool, value: Option<&std::ffi::OsStr>) -> bool {
    diagnostics && larp_core::switch::value_on(RT_COUNTS, value)
}

/// A variant inherits the portable file's interface and structure views.
/// Only installed replacements qualify, so removing one also removes its variant.
fn attach_variants_with(
    dir: &Path,
    files: &mut HashMap<(String, &'static str), File>,
    refused: &mut u64,
    counters: bool,
    fast: bool,
    mut load_variant: impl FnMut(&Path, &File, &str, &mut u64) -> Option<File>,
) {
    for file in files.values_mut() {
        let fname = file
            .path
            .file_name()
            .expect("loaded from the folder")
            .to_owned();
        file.wide = load_variant(&dir.join("heap-2097152").join(&fname), file, "wide", refused).map(Box::new);
        if let Some(mut od) = load_variant(&dir.join("nvidia-od").join(&fname), file, "-Od", refused) {
            od.wide = load_variant(
                &dir.join("nvidia-od").join("heap-2097152").join(&fname),
                file,
                "-Od wide",
                refused,
            )
            .map(Box::new);
            file.od = Some(Box::new(od));
        }
        // The counters only a diagnostics build with `LARP_RT_COUNTS` reads
        // (`crate::rt`, positions): any other run leaves the folder alone.
        if counters
            && let Some(mut counted) =
                load_variant(&dir.join("rt-counts").join(&fname), file, "counters", refused)
        {
            counted.wide =
                load_variant(&dir.join("rt-counts").join("heap-2097152").join(&fname), file, "counters wide", refused)
                    .map(Box::new);
            file.counted = Some(Box::new(counted));
        }
        if fast
            && let Some(mut relaxed) = load_variant(&dir.join("fast").join(&fname), file, "fast", refused)
        {
            relaxed.wide =
                load_variant(&dir.join("fast").join("heap-2097152").join(&fname), file, "fast wide", refused)
                    .map(Box::new);
            file.fast = Some(Box::new(relaxed));
        }
        if let Some(mut intel) = load_variant(&dir.join("intel").join(&fname), file, "Intel", refused) {
            intel.wide =
                load_variant(&dir.join("intel").join("heap-2097152").join(&fname), file, "Intel wide", refused)
                    .map(Box::new);
            file.intel = Some(Box::new(intel));
        }
    }
}

/// The file names of `paths` (those that are not valid Unicode left out).
fn file_names(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().filter_map(|p| p.file_name()?.to_str().map(str::to_owned)).collect()
}

fn missing_built_replacements<'a>(expected: &'a str, paths: &[PathBuf]) -> Vec<&'a str> {
    if expected.is_empty() {
        return Vec::new();
    }
    let present: std::collections::HashSet<_> = paths.iter().filter_map(|p| p.file_name()?.to_str()).collect();
    expected.lines().filter(|name| !present.contains(name)).collect()
}

#[cfg(test)]
#[test]
fn an_older_package_reports_only_the_missing_built_shaders() {
    let first = "0000000000000001.pixel.dxil";
    let second = "1aa247ed3653b616.compute.dxil";
    let built = format!("{first}\n{second}");
    let mut paths = vec![
        PathBuf::from("bin/1aa247ed3653b616.compute.views"),
        PathBuf::from("bin/1aa247ed3653b616.pixel.dxil"),
    ];
    assert!(missing_built_replacements("", &paths).is_empty());
    assert_eq!(missing_built_replacements(&built, &paths), [first, second]);
    paths.push(PathBuf::from("bin").join(first));
    assert_eq!(missing_built_replacements(&built, &paths), [second]);
    paths.push(PathBuf::from("bin").join(second));
    assert!(missing_built_replacements(&built, &paths).is_empty());
}

#[cfg(test)]
#[test]
fn missing_built_replacements_reports_missing_sidecars() {
    let dxil = "1aa247ed3653b616.compute.dxil";
    let views = "1aa247ed3653b616.compute.views";
    let iface = "e4a9f58e3acfcf7b.compute.interface";
    let iface_dxil = "e4a9f58e3acfcf7b.compute.dxil";
    let built = format!("{dxil}\n{views}\n{iface_dxil}\n{iface}");

    let only_dxil = vec![PathBuf::from("bin").join(dxil), PathBuf::from("bin").join(iface_dxil)];
    assert_eq!(missing_built_replacements(&built, &only_dxil), [views, iface]);

    let complete = vec![
        PathBuf::from("bin").join(dxil),
        PathBuf::from("bin").join(views),
        PathBuf::from("bin").join(iface_dxil),
        PathBuf::from("bin").join(iface),
    ];
    assert!(missing_built_replacements(&built, &complete).is_empty());
}

/// Whether `name` is an HLSL source, by its extension in any case.
fn is_hlsl(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("hlsl"))
}

/// Why a folder that gave no usable replacement deserves a warning: every
/// program then runs as translated, and the ray tracing programs among them
/// (the distant shadow traces, the shadow rays, the VBuffer trace) walk the
/// console's own structures, which nothing builds under host ray tracing, so
/// their effects silently miss (`rt::walks_unbuilt`). The usual cause is
/// naming the HLSL sources (`shaders\replace`) in place of the compiled
/// folder the build writes (`target\shader-replace`). `None` when something
/// is usable.
fn nothing_usable(usable: usize, names: &[String]) -> Option<String> {
    if usable > 0 {
        return None;
    }
    let sources = names.iter().filter(|n| is_hlsl(n)).count();
    Some(if sources > 0 {
        format!(
            "no usable replacement: the folder holds {sources} HLSL sources (.hlsl), not compiled .dxil files; \
             name the compiled folder the build writes (target\\shader-replace, or bin\\shader-replace in the \
             package). Without them ray traced shadows and reflections are missing"
        )
    } else {
        "no usable replacement in the folder: every program runs as translated, and ray traced shadows and \
         reflections are missing (LARP_SHADER_REPLACE=0 is the way to run without them on purpose)"
            .to_owned()
    })
}

#[cfg(test)]
#[test]
fn a_folder_of_sources_or_of_nothing_is_warned_about_and_a_usable_one_is_not() {
    let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    let sources = names(&["002e93a6cc2aa355.compute.hlsl", "002e93a6cc2aa355.compute.views"]);
    assert!(nothing_usable(0, &sources).is_some_and(|w| w.contains("1 HLSL sources") && w.contains("target\\shader-replace")));
    assert!(nothing_usable(0, &names(&[])).is_some_and(|w| w.contains("no usable replacement in the folder")));
    assert_eq!(nothing_usable(85, &sources), None);
    // Any case of the extension.
    assert!(nothing_usable(0, &names(&["002E93A6CC2AA355.COMPUTE.HLSL"])).is_some_and(|w| w.contains("1 HLSL sources")));
}

#[cfg(test)]
#[test]
fn a_folder_of_hlsl_sources_reads_as_nothing_usable_and_its_names_give_the_hint() {
    let dir = std::env::temp_dir().join(format!("larp-shader-replace-sources-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["002e93a6cc2aa355.compute.hlsl", "02737aba304c298a.compute.HLSL", "002e93a6cc2aa355.compute.views"] {
        std::fs::write(dir.join(name), b"// source, not a container").unwrap();
    }
    let files = read(&dir, "").expect("a readable folder");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
    paths.sort();
    let warning = nothing_usable(files.len(), &file_names(&paths));
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(files.is_empty());
    assert!(warning.is_some_and(|w| w.contains("2 HLSL sources") && w.contains("target\\shader-replace")));
}

/// The (hash, stage name, stage) a file of the folder is for, by its name:
/// `<16 lower-case hex digits>.<stage><suffix>`.
fn key(name: &str, suffix: &str) -> Option<(String, &'static str, ShaderKind)> {
    name.strip_suffix(suffix)
        .and_then(|stem| stem.split_once('.'))
        .filter(|(hash, _)| ReplacementHash::parse(hash).is_some())
        .and_then(|(hash, stage)| STAGES.iter().find(|s| s.0 == stage).map(|s| (hash.to_owned(), s.0, s.1)))
}

/// The structure views a `.views` file declares: one per line, `<k> <root
/// parameter> <dword>` (decimal; `#` begins a comment), `k` below
/// `RTAS_VIEWS` and each at most once, the dword a multiple of 8 (a view
/// descriptor is 32 bytes), optionally followed by the word `positions`
/// ([`View`]); and a line `heap` for a replacement that also picks
/// structures from the view heap. Whether it has that line.
fn views(path: &Path) -> Result<(Vec<View>, bool), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("unreadable: {e}"))?;
    let mut views: Vec<View> = Vec::new();
    let mut heap = false;
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if line == "heap" {
            heap = true;
            continue;
        }
        let bad =
            |what: &str| format!("line {}: {what} (a line is `<k> <root parameter> <dword>` [positions])", n + 1);
        let mut words: Vec<&str> = line.split_whitespace().collect();
        let positions = words.len() == 4 && words[3] == "positions";
        if positions {
            words.pop();
        }
        let words: Vec<u32> = words
            .into_iter()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| bad("not three decimal numbers"))?;
        let &[k, slot, dword] = words.as_slice() else {
            return Err(bad("not three numbers"));
        };
        if k >= u32::from(RTAS_VIEWS) {
            return Err(bad(&format!("structure view {k}: there are {RTAS_VIEWS} (t{SLOT_RTAS}..)")));
        }
        let slot = u8::try_from(slot).map_err(|_| bad(&format!("root parameter {slot}")))?;
        if dword % 8 != 0 {
            return Err(bad(&format!("dword {dword} is not the start of a descriptor (a multiple of 8)")));
        }
        if views.iter().any(|v| u32::from(v.k) == k) {
            return Err(bad(&format!("structure view {k} declared twice")));
        }
        views.push(View { k: k as u8, slot, dword, positions });
    }
    if views.is_empty() {
        return Err("it declares no structure view".to_owned());
    }
    Ok((views, heap))
}

/// What an `.interface` file declares ([`Interface`]).
fn read_interface(path: &Path) -> Result<Interface, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("unreadable: {e}"))?;
    let mut f = Interface::default();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let bad = |what: &str| format!("line {}: {what}", n + 1);
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["user", index, "group-base"] => {
                let index = index.parse().map_err(|_| bad("not a decimal user-data dword"))?;
                if f.group_base.replace(index).is_some() {
                    return Err(bad("the group base declared twice"));
                }
            }
            ["strides"] => f.strides = true,
            ["sampler", at, w @ ..] if (4..=5).contains(&w.len()) => {
                let at: usize = at.parse().map_err(|_| bad("not a decimal sampler number"))?;
                if at != f.samplers.len() {
                    return Err(bad(&format!("sampler {at} where s{} comes next", f.samplers.len())));
                }
                let compare = match w.get(4) {
                    None => false,
                    Some(&"compare") => true,
                    Some(_) => return Err(bad("the word after the sampler's four is not `compare`")),
                };
                let mut words = [0u32; 4];
                for (k, word) in w[..4].iter().enumerate() {
                    words[k] = u32::from_str_radix(word.trim_start_matches("0x"), 16)
                        .map_err(|_| bad("a sampler word that is not hex"))?;
                }
                f.samplers.push((words, compare));
            }
            _ => {
                return Err(bad(
                    "not `user <index> group-base`, `strides` or `sampler <n> <four hex words> [compare]`",
                ));
            }
        }
    }
    Ok(f)
}

/// Returns whether a custom file needed an in-memory digest repair.
fn check_digest(bytes: &mut [u8], bundled: bool) -> Result<bool, String> {
    let digest = larp_shader::emit::container_digest(bytes);
    let stored = bytes.get_mut(4..20).ok_or("missing DXIL digest")?;
    if stored == digest {
        return Ok(false);
    }
    if bundled {
        return Err("invalid DXIL digest, restore shader-replace from the matching release".to_owned());
    }
    stored.copy_from_slice(&digest);
    Ok(true)
}

/// A file of the folder: its key (hash, stage) and contents, or why it is
/// refused.
fn load(path: &Path, bundled: bool) -> Result<((String, &'static str), File), String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let Some((hash, stage, kind)) = key(name, ".dxil") else {
        return Err(
            "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.dxil (or .views, a declaration)".to_owned()
        );
    };
    let mut bytes = std::fs::read(path).map_err(|e| format!("unreadable: {e}"))?;
    let c = Container::parse(&bytes).map_err(|e| format!("its container does not parse ({e})"))?;
    if c.size != bytes.len() {
        return Err(format!("{} bytes, its container {}", bytes.len(), c.size));
    }
    let part = c.part(FourCC::DXIL).ok_or("a container without a DXIL part")?;
    let program = DxilProgram::parse(part.data).map_err(|e| format!("its DXIL part does not parse: {e}"))?;
    if program.kind != kind {
        return Err(format!("a {:?} program, named {stage}", program.kind));
    }
    if c.part(FourCC::RTS0).is_some() {
        return Err("it has a root signature of its own (RTS0); the host's is made from the translation".to_owned());
    }
    let bindings = bindings(&c)?;
    let native_16bit = uses_native_16bit(&c);
    let digest_set = check_digest(&mut bytes, bundled)?;
    let file = File {
        path: path.to_owned(),
        bytes,
        digest_set,
        bindings,
        native_16bit,
        views: Vec::new(),
        heap: false,
        interface: None,
        wide: None,
        od: None,
        counted: None,
        intel: None,
        fast: None,
    };
    Ok(((hash, stage), file))
}

/// `SFI0`'s feature bit for native 16-bit (low precision) types, which dxc
/// sets for a program compiled with `-enable-16bit-types` that uses them
/// (`float16_t`, `uint16_t`).
const SFI0_NATIVE_LOW_PRECISION: u64 = 1 << 18;

/// Whether the container's program uses native 16-bit types (its `SFI0`
/// feature bits), which only a device with native 16-bit shader operations
/// runs.
fn uses_native_16bit(c: &Container) -> bool {
    c.part(FourCC::SFI0)
        .and_then(|p| p.data.get(..8))
        .is_some_and(|b| u64::from_le_bytes(b.try_into().expect("8 bytes")) & SFI0_NATIVE_LOW_PRECISION != 0)
}

/// Why a replacement cannot run on the host device, if it cannot: its
/// program uses native 16-bit types (`uses`) and the device reports no
/// native 16-bit shader operations (`device`, `crate::host::native_16bit_ops`).
/// An unknown answer (no host device yet, as offline, or a failed query)
/// refuses nothing: the pipeline's creation is then the test.
fn device_refusal(uses: bool, device: Option<bool>) -> Option<&'static str> {
    (uses && device == Some(false)).then_some(
        "it uses native 16-bit types (float16_t) and the host device has no native 16-bit shader operations",
    )
}

/// The resources a container binds by register (`PSV0`: the runtime
/// info's size and the info, the resource count, the record size, the
/// records, each starting type, space, lower and upper register, from
/// version 1 (24-byte records) then the resource kind and flags).
fn bindings(c: &Container) -> Result<Vec<Binding>, String> {
    let psv = c.part(FourCC::PSV0).ok_or("no PSV0 part: its bindings cannot be checked")?.data;
    psv_bindings(psv)
}

fn psv_bindings(psv: &[u8]) -> Result<Vec<Binding>, String> {
    let word = |at: usize| {
        psv.get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")))
            .ok_or_else(|| "a PSV0 part cut short".to_owned())
    };
    let info = word(0)? as usize;
    let count = word(4 + info)? as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    let stride = word(8 + info)? as usize;
    if stride < 16 {
        return Err(format!("PSV0 resource records of {stride} bytes"));
    }
    // The last record must include even the fields the host does not read.
    if count > psv.len().saturating_sub(12 + info) / stride {
        return Err("PSV0 resource table extends past the part".to_owned());
    }
    (0..count)
        .map(|i| {
            let at = 12 + info + i * stride;
            Ok(Binding {
                kind: word(at)?,
                space: word(at + 4)?,
                lower: word(at + 8)?,
                upper: word(at + 12)?,
                structure: stride >= 24 && word(at + 16)? == KIND_STRUCTURE,
            })
        })
        .collect()
}

/// Whether the host's root signature declares register `register` of
/// binding `b`'s kind for a stage translated as `host`
/// (`pipeline::host::HostPipeline::new`): user data as root constants at
/// `b0 space0`, root views at `b/t/u<root parameter> space1` (SRVs and UAVs
/// are raw views or, the layer's own, root descriptors), immediate samplers
/// at `s<n> space0`. A structure binds only at a host structure's slot
/// (`t<SLOT_RTAS + k>`), and nothing else does.
fn declared(host: &HostShader, b: &Binding, register: u32) -> bool {
    let root = |slots: &[u8]| b.space == ROOT_CBV_SPACE && u8::try_from(register).is_ok_and(|r| slots.contains(&r));
    match b.kind {
        2 => {
            (b.space == USER_DATA_SPACE && register == 0 && host.user_data_dwords() > 0) || root(&host.root_cbvs)
        }
        4 => root(&host.root_srvs) && u8::try_from(register).is_ok_and(is_rtas_slot) == b.structure,
        7 => root(&host.root_uavs),
        1 => b.space == SAMPLER_SPACE && (register as usize) < host.static_samplers.len(),
        _ => false,
    }
}

/// What the host declares for a stage translated as `host`, for the log.
fn interface(host: &HostShader) -> String {
    let slots = |s: &[u8]| s.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    let user = host
        .user_data
        .iter()
        .map(|u| format!("{}:{}/{:?}/{}", u.index, u.slot, u.root, u.dword))
        .collect::<Vec<_>>()
        .join(" ");
    let (structures, raw): (Vec<u8>, Vec<u8>) = host.root_srvs.iter().partition(|&&s| is_rtas_slot(s));
    format!(
        "user data b0 space0 {} dwords [dword:root parameter/type/dword {user}]; root CBVs b space1 [{}]; raw SRVs t \
         space1 [{}]; structures t space1 [{}]; raw UAVs u space1 [{}]; immediate samplers s0..s{} space0",
        host.user_data_dwords(),
        slots(&host.root_cbvs),
        slots(&raw),
        slots(&structures),
        slots(&host.root_uavs),
        host.static_samplers.len() as i64 - 1,
    )
}

/// The declared structure views, for the log: `t<slot>=<root parameter>/<dword>`, and
/// `+positions` for one declared with them.
fn views_text(views: &[View]) -> String {
    if views.is_empty() {
        return "none declared".to_owned();
    }
    let positions = |v: &View| {
        if v.positions {
            format!("+positions(u{},u{})", crate::rt::SLOT_INSTANCES + v.k, crate::rt::SLOT_POOL)
        } else {
            String::new()
        }
    };
    views
        .iter()
        .map(|v| format!("t{}={}/{}{}", SLOT_RTAS + v.k, v.slot, v.dword, positions(v)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a container binds the positions' pool (`u<SLOT_POOL> space1`).
fn reads_positions(file: &File) -> bool {
    file.bindings.iter().any(|b| {
        b.kind == 7 && b.space == ROOT_CBV_SPACE && (b.lower..=b.upper).contains(&u32::from(crate::rt::SLOT_POOL))
    })
}

/// vkd3d-proton's hash of a shader (`vkd3d_shader_hash`, FNV-1 over the
/// bytes): the name of its dumps (`VKD3D_SHADER_DUMP_PATH`).
fn fnv1(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| h.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(b))
}

/// `host` with the structure views `views` declared as the translation of a
/// substituted walk declares them (`emit::sites`): root SRV `SLOT_RTAS + k`,
/// and a user-data dword of kind `USER_RTAS + k` naming the view's table and
/// dword, at the first dword after the translation's last (so the root
/// constants, `user_data_dwords`, cover it). A view the translation already
/// declares must be declared at the same place; why not otherwise.
fn with_views(host: &HostShader, views: &[View]) -> Result<HostShader, String> {
    let mut with = host.clone();
    for v in views {
        let root = RootType::Other(USER_RTAS + u32::from(v.k));
        if let Some(u) = host.user_data.iter().find(|u| u.root == root) {
            if (u.slot, u.dword) != (v.slot, v.dword) {
                return Err(format!(
                    "it declares structure view {} at root parameter {} dword {}, the translation at root parameter {} \
                     dword {}",
                    v.k, v.slot, v.dword, u.slot, u.dword
                ));
            }
        } else {
            let index = with.user_data.iter().map(|u| u.index + 1).max().unwrap_or(0);
            with.user_data.push(UserData { index, slot: v.slot, root, dword: v.dword });
        }
        let slot = SLOT_RTAS + v.k;
        if !with.root_srvs.contains(&slot) {
            with.root_srvs.push(slot);
        }
        if v.positions {
            for slot in [crate::rt::SLOT_INSTANCES + v.k, crate::rt::SLOT_POOL, SLOT_RT_COUNTS] {
                if !with.root_uavs.contains(&slot) {
                    with.root_uavs.push(slot);
                }
            }
        }
    }
    Ok(with)
}

/// `host` with the host's zero ([`USER_ZERO`]) at user-data dword `word`, where a replacement reads
/// it ([`zero_word`]; none: `host` as it is), as the translation for an NVIDIA card has it. Why not,
/// where the translation keeps something else there.
fn with_zero(mut host: HostShader, word: Option<u32>) -> Result<HostShader, String> {
    let Some(index) = word else { return Ok(host) };
    let zero = RootType::Other(USER_ZERO);
    match host.user_data.iter().find(|u| u.index == index) {
        Some(u) if u.root == zero => {}
        Some(u) => {
            return Err(format!(
                "it reads the host's zero at user-data dword {index}, where the translation has {:?}, root parameter \
                 {} dword {}",
                u.root, u.slot, u.dword
            ));
        }
        None => {
            host.user_data.push(UserData { index, slot: 0, root: zero, dword: 0 });
            host.user_data.sort_by_key(|u| u.index);
        }
    }
    Ok(host)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NvidiaShadowPolicy {
    UseO3,
    UseOd,
    SkipByOverride,
    SkipMissingOd,
}

/// DXIL byte-size ceiling below which the refactored structured `-O3`
/// replacement for `191ecaed66eea3b1` (`CS_ShadowRenderTiledCascades`) avoids
/// NVIDIA Blackwell 616-620 `ptxas` OOM (#249/#230/#520/#750). The legacy flat
/// `-O3` DXIL is ~173 KB (~5,182 PHIs) and triggers `ptxas` OOM, whereas the
/// structured `-O3` DXIL is ~41 KB (~269 PHIs) and compiles cleanly in ~244 ms /
/// ~96 MB RAM. Any replacement larger than this ceiling keeps the `-Od` / skip
/// safety fallback.
const STRUCTURED_O3_MAX_BYTES: usize = 80_000;

/// Selects how `191ecaed66eea3b1` (`CS_ShadowRenderTiledCascades`) is loaded:
/// - Only NVIDIA Blackwell (`RTX 50xx`) on `616.00..621.00` triggers `ptxas` OOM
///   (#249/#230/#520/#750) on large flat `-O3` packs (`o3_bytes > STRUCTURED_O3_MAX_BYTES`);
///   those automatically select the `-Od` sidecar (falling back to `SkipMissingOd`
///   if `nvidia-od/` is absent).
/// - Compact structured `-O3` replacements (`o3_bytes <= STRUCTURED_O3_MAX_BYTES`)
///   compile cleanly on Blackwell 616-620 without OOM and are used directly (`UseO3`).
/// - Ada/Ampere/Turing (`#1201`) keep the `-O3` replacement so blocky shadows do not regress.
/// - `LARP_NVIDIA_SHADOW_REPLACE` overrides: `1`/`o3`/`on`, `od`, or `0`/`off`/`skip`.
fn nvidia_shadow_policy(
    hash: &str,
    stage: &str,
    env_override: Option<&str>,
    driver_version: Option<u32>,
    is_blackwell: bool,
    has_od: bool,
    o3_bytes: usize,
) -> NvidiaShadowPolicy {
    if stage != "compute" || hash != "191ecaed66eea3b1" {
        return NvidiaShadowPolicy::UseO3;
    }
    match env_override.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "o3" | "on") => return NvidiaShadowPolicy::UseO3,
        Some("od") => {
            return if has_od {
                NvidiaShadowPolicy::UseOd
            } else {
                NvidiaShadowPolicy::UseO3
            };
        }
        Some("0" | "off" | "skip") => return NvidiaShadowPolicy::SkipByOverride,
        _ => {}
    }
    if is_blackwell && driver_version.is_some_and(|v| (61600..62100).contains(&v)) {
        if o3_bytes <= STRUCTURED_O3_MAX_BYTES {
            return NvidiaShadowPolicy::UseO3;
        }
        return if has_od {
            NvidiaShadowPolicy::UseOd
        } else {
            NvidiaShadowPolicy::SkipMissingOd
        };
    }
    NvidiaShadowPolicy::UseO3
}

/// Reads NVIDIA driver/Blackwell metadata only if the host D3D12 device is
/// already initialized. Offline `larp translate` runs without a host device and
/// must not lazily initialize D3D12 here, because host creation mutates the
/// process-wide `HOST_MAX_WAVE` mid-run (#3238).
fn initialized_nvidia_shadow_info<T>(
    cell: &std::sync::OnceLock<Option<T>>,
    inspect: impl FnOnce(&T) -> (Option<u32>, bool),
) -> (Option<u32>, bool) {
    match crate::host::initialized(cell) {
        Some(host) => inspect(host),
        None => (None, false),
    }
}

/// Puts the replacement for program `hash` of `stage`, if the folder has a
/// usable one, in place of `host`'s code, with the structure views it
/// declares and the zero its rows add ([`ZERO_WORDS`]) added to the
/// interface. The file's path when it did.
///
/// `console_layout`: whether `host` was translated with its user data at the
/// console layout's places (`larp_shader::emit::with_console_layout`), where
/// the replacement's code reads them. While a switch moves user data
/// (`larp_shader::emit::moves_user_data`) a translation that was not is
/// refused here, loudly: a replacement given the moved places reads other
/// dwords than it means.
pub fn apply(hash: &str, stage: &str, host: &mut HostShader, console_layout: bool) -> Option<&'static Path> {
    let base = entry(hash, stage)?;
    if !console_layout && larp_shader::emit::moves_user_data() {
        REFUSED.fetch_add(1, Relaxed);
        tracing::warn!(
            hash,
            stage,
            "shader replacement refused: its translation moved the user data off the console layout's places \
             (LARP_USER_DATA_DENSE or another layout switch), which its code reads; the translation is used"
        );
        return None;
    }
    let o3_variant = o3_for_heap(wide_heap(), hash, stage, base);
    let od_variant = base.od.as_deref().and_then(|f| pick_heap_variant(hash, stage, f));
    let env = std::env::var("LARP_NVIDIA_SHADOW_REPLACE").ok();
    let file = if stage == "compute" && hash == "191ecaed66eea3b1" {
        let (ver, blackwell) = initialized_nvidia_shadow_info(crate::host::host_cell(), |h| {
            (h.nvidia_driver_version(), h.is_nvidia_blackwell())
        });
        let o3_bytes = o3_variant.map_or(usize::MAX, |f| f.bytes.len());
        match nvidia_shadow_policy(
            hash,
            stage,
            env.as_deref(),
            ver,
            blackwell,
            od_variant.is_some(),
            o3_bytes,
        ) {
            NvidiaShadowPolicy::SkipByOverride => {
                tracing::warn!(hash, "shader replacement skipped by LARP_NVIDIA_SHADOW_REPLACE override");
                return None;
            }
            NvidiaShadowPolicy::SkipMissingOd => {
                if let Some(version) = ver {
                    tracing::warn!(
                        hash,
                        driver = format_args!("{}.{:02}", version / 100, version % 100),
                        "shader replacement skipped on NVIDIA Blackwell 616-620 driver (nvidia-od sidecar missing; set LARP_NVIDIA_SHADOW_REPLACE=1 to force)"
                    );
                } else {
                    tracing::warn!(hash, "shader replacement skipped (nvidia-od sidecar missing)");
                }
                return None;
            }
            NvidiaShadowPolicy::UseOd => {
                let driver = ver.map_or_else(|| "override".to_owned(), |v| format!("{}.{:02}", v / 100, v % 100));
                tracing::info!(
                    hash,
                    driver = %driver,
                    "shader replacement using -Od variant for 191ecaed66eea3b1 on NVIDIA Blackwell 616-620 driver to avoid compiler OOM (#249) while keeping shadow fixes (#1201/#1215)"
                );
                od_variant?
            }
            NvidiaShadowPolicy::UseO3 => {
                if env
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("od"))
                    && od_variant.is_none()
                {
                    tracing::warn!(
                        hash,
                        stage,
                        "LARP_NVIDIA_SHADOW_REPLACE=od requested, but nvidia-od variant is missing; falling back to default replacement"
                    );
                } else if blackwell
                    && ver.is_some_and(|v| (61600..62100).contains(&v))
                    && o3_bytes <= STRUCTURED_O3_MAX_BYTES
                {
                    let driver = ver.map_or_else(
                        || "unknown".to_owned(),
                        |v| format!("{}.{:02}", v / 100, v % 100),
                    );
                    tracing::info!(
                        hash,
                        driver = %driver,
                        o3_bytes,
                        max_bytes = STRUCTURED_O3_MAX_BYTES,
                        "shader replacement using compact structured -O3 variant directly on NVIDIA Blackwell 616-620 driver"
                    );
                }
                o3_variant?
            }
        }
    } else {
        o3_variant?
    };
    if let Some(why) = device_refusal(file.native_16bit, crate::host::native_16bit_ops()) {
        REFUSED.fetch_add(1, Relaxed);
        tracing::warn!(
            hash,
            stage,
            file = %file.path.display(),
            "shader replacement refused: {why}; the translation is used"
        );
        return None;
    }
    let mut with = match with_views(host, &file.views).and_then(|with| with_zero(with, zero_word(hash))) {
        Ok(with) => with,
        Err(why) => {
            REFUSED.fetch_add(1, Relaxed);
            tracing::warn!(
                hash,
                stage,
                file = %file.path.display(),
                "shader replacement refused: {why}; the translation is used"
            );
            return None;
        }
    };
    // The translation reads a view's raw-view shift from the slot's `t253`
    // (`SLOT_SHIFTS`) dword, tables and the view heap alike. Replacement HLSL
    // shaders receive stripped `t252` words and still read `t253`, which the
    // host always keeps populated; this declares it for a replacement that
    // reads it while its translation binds no shifts.
    if !with.root_srvs.contains(&SLOT_SHIFTS)
        && file.bindings.iter().any(|b| {
            b.kind == 4
                && !b.structure
                && b.space == ROOT_CBV_SPACE
                && b.lower <= u32::from(SLOT_SHIFTS)
                && u32::from(SLOT_SHIFTS) <= b.upper
        })
    {
        with.root_srvs.push(SLOT_SHIFTS);
    }
    let undeclared = file.bindings.iter().find_map(|b| {
        let unbounded = b.upper < b.lower || b.upper - b.lower >= 256;
        (unbounded || (b.lower..=b.upper).any(|r| !declared(&with, b, r))).then_some(b)
    });
    if let Some(b) = undeclared {
        REFUSED.fetch_add(1, Relaxed);
        tracing::warn!(
            hash,
            stage,
            file = %file.path.display(),
            "shader replacement refused: it binds {b}, which the host does not declare for this program (it \
             declares: {}); the translation is used",
            interface(&with)
        );
        return None;
    }
    *host = with;
    host.dxil = file.bytes.clone();
    // The replacement's own code says how it reads its views: no place is
    // shown an unsigned twin for it (`crate::halves`).
    host.half_views.clear();
    host.half_accesses = 0;
    // And it takes every entry of its tables as a view's slot alone: none
    // is named by its bytes' place for it
    // (`larp_shader::emit::BYTES_IN_HEAP`).
    host.slot_views = host
        .user_data
        .iter()
        .filter(|u| u.root == RootType::Table)
        .map(|u| (u.slot, larp_shader::emit::EVERY_ENTRY))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    // (nor are the translation's meetings its)
    host.lds_meetings = [0; 2];
    REPLACED.fetch_add(1, Relaxed);
    if file.heap {
        let mut heap = HEAP.lock().unwrap_or_else(|e| e.into_inner());
        let hash = ReplacementHash::parse(hash).expect("entry validated the replacement hash");
        if !heap.contains(&hash) {
            heap.push(hash);
        }
    }
    tracing::info!(
        hash,
        stage,
        file = %file.path.display(),
        size = file.bytes.len(),
        blake3 = %&blake3::hash(&file.bytes).to_hex()[..16],
        vkd3d_hash = format_args!("{:016x}", fnv1(&file.bytes)),
        digest = if file.digest_set { "set (the file's did not match)" } else { "kept" },
        structure_views = %views_text(&file.views),
        heap_structures = file.heap,
        positions = if reads_positions(file) { "read" } else { "not read" },
        interface = %interface(host),
        "shader replaced"
    );
    Some(&file.path)
}

/// Program `hash` of `stage` does not translate: said if the folder has a
/// replacement for it, which then is not used.
pub fn untranslated(hash: &str, stage: &str) {
    let Some(file) = file(hash, stage) else {
        return;
    };
    if file.interface.is_some() {
        // Its interface from the layout was refused: said there.
        return;
    }
    UNTRANSLATED.fetch_add(1, Relaxed);
    tracing::warn!(
        hash,
        stage,
        file = %file.path.display(),
        "shader replacement not used: the program does not translate, and its binding interface comes from the \
         translation"
    );
}

/// For program `hash` of `stage`, which does not translate, the interface
/// its replacement's `.interface` file asks for, if the folder has both: what
/// [`apply`] then puts the replacement in. Made from the console layout
/// `native`, as the translation binds the same parameters:
/// - user data for each `Constants` and `Table` parameter: dword `d` of the
///   parameter at index `user_data + d` (a parameter's ranges share it);
/// - the table lists `t<SLOT_TABLES>` when a table holds views;
/// - root descriptors (`Descriptor` parameters) as root views `b`, `t` or
///   `u<root parameter> space1` by the kind the used-resource list gives (a
///   root UAV gets no bias dword: the replacement reads it from its start);
/// - what the file adds ([`Interface`]).
///
/// A program with a spilled user-data table is refused (its parameters'
/// dwords are not where the layout says), as is a layout parameter of another
/// kind.
pub fn without_translation(hash: &str, stage: &str, native: &NativeProgram) -> Option<HostShader> {
    let file = file(hash, stage)?;
    let f = file.interface.as_ref()?;
    let refuse = |why: String| {
        REFUSED.fetch_add(1, Relaxed);
        tracing::warn!(hash, stage, file = %file.path.display(), "shader replacement refused: {why}");
        None
    };
    if larp_shader::spill::is_spilled(native) {
        return refuse("the program does not translate and has a spilled user-data table".to_owned());
    }
    let mut host = HostShader {
        stage: native.stage,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0; 2],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
        promoted_srvs: Vec::new(),
    };
    for p in &native.layout {
        match p.root {
            RootType::Constants | RootType::Table => {
                for dword in 0..p.sgprs.max(1) {
                    let index = u32::from(p.user_data) + dword;
                    if !host.user_data.iter().any(|u| u.index == index) {
                        host.user_data.push(UserData { index, slot: p.slot, root: p.root, dword });
                    }
                }
            }
            RootType::Descriptor => {
                let kinds: Vec<ResourceType> =
                    native.used.iter().filter(|u| u.slot == p.slot && u.root == p.root).map(|u| u.kind).collect();
                let list = match kinds.first() {
                    Some(ResourceType::Cbv) => &mut host.root_cbvs,
                    Some(ResourceType::Srv) => &mut host.root_srvs,
                    Some(ResourceType::Uav) => &mut host.root_uavs,
                    _ => return refuse(format!("root descriptor parameter {} is read as {kinds:?}", p.slot)),
                };
                if !list.contains(&p.slot) {
                    list.push(p.slot);
                }
            }
            RootType::ImmediateSampler | RootType::ResourceHeap | RootType::SamplerHeap => {}
            RootType::Other(n) => return refuse(format!("a layout parameter of kind {n}")),
        }
    }
    let views_in_tables =
        native.used.iter().any(|u| u.root == RootType::Table && !matches!(u.kind, ResourceType::Sampler));
    if views_in_tables {
        host.root_srvs.push(SLOT_TABLES);
    }
    if f.strides {
        host.root_srvs.push(SLOT_STRIDES);
    }
    // The bytes each raw buffer view of the heap begins early by, as the
    // translation binds them for a program that reads views from tables or
    // the heap.
    if views_in_tables || f.strides {
        host.root_srvs.push(SLOT_SHIFTS);
    }
    if let Some(index) = f.group_base {
        if host.user_data.iter().any(|u| u.index == index) {
            return refuse(format!("user-data dword {index} is the layout's and the group base's"));
        }
        host.user_data.push(UserData { index, slot: 0, root: RootType::Other(USER_GROUP_BASE), dword: 0 });
    }
    for &(words, compare) in &f.samplers {
        let mut s = StaticSampler::from_words(words);
        if compare {
            s.filter |= 0x80;
        }
        host.samplers.push(words);
        host.static_samplers.push(s);
    }
    host.user_data.sort_by_key(|u| u.index);
    WITHOUT.fetch_add(1, Relaxed);
    tracing::debug!(
        hash,
        stage,
        file = %file.path.display(),
        interface = %interface(&host),
        "shader replacement: the program does not translate, the replacement's interface is made from the console \
         layout and its .interface file"
    );
    Some(host)
}

/// Whether the replacement in use for program `hash` picks structures from
/// the view heap (its `.views` file's `heap` line).
pub fn heap_structures(hash: &str) -> bool {
    ReplacementHash::parse(hash).is_some_and(|hash| {
        HEAP.lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&hash)
    })
}

/// Programs replaced, files refused and files for programs that do not
/// translate (and have no interface of their own), since the start.
pub fn counts() -> [u64; 3] {
    [REPLACED.load(Relaxed), REFUSED.load(Relaxed), UNTRANSLATED.load(Relaxed)]
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let [replaced, refused, untranslated] = counts();
    let without_translation = WITHOUT.load(Relaxed);
    tracing::debug!(
        replaced,
        without_translation,
        refused,
        untranslated,
        "shader replacements since the start: programs replaced, of which without a translation (an interface \
         from the layout), files refused (when the folder was read or at the program's first use), files for \
         programs that do not translate"
    );
}

#[cfg(test)]
#[test]
fn the_shadow_atlas_set_is_used_whole_or_not_at_all() {
    use larp_shader::emit::linear_shadow_atlas;

    let replace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    for hash in SHADOW_ATLAS {
        assert!(replace.join(format!("{hash}.compute.hlsl")).is_file(), "{hash}: no replacement of ours");
    }
    let other = ("0123456789abcdef".to_owned(), "compute");
    let folder = |without: &[&str]| {
        let mut files: HashMap<(String, &'static str), ()> = SHADOW_ATLAS
            .iter()
            .filter(|h| !without.contains(h))
            .map(|h| (((*h).to_owned(), "compute"), ()))
            .collect();
        files.insert(other.clone(), ());
        files
    };
    // All seven: every one kept, and the translated writers join them.
    let mut files = folder(&[]);
    settle_shadow_atlas(&mut files, |_, _| true);
    let whole = (files.len(), linear_shadow_atlas());
    // One missing, whichever: none of the seven, the console's layout, other files untouched.
    let partial = SHADOW_ATLAS.map(|hash| {
        larp_shader::emit::use_linear_shadow_atlas(true);
        let mut files = folder(&[hash]);
        settle_shadow_atlas(&mut files, |_, _| true);
        (files.len(), files.contains_key(&other), linear_shadow_atlas())
    });
    // None (replacements off, or a folder without them).
    larp_shader::emit::use_linear_shadow_atlas(true);
    let mut files = folder(&SHADOW_ATLAS);
    settle_shadow_atlas(&mut files, |_, _| true);
    let none = (files.len(), linear_shadow_atlas());
    // With `LARP_FAST_REPLACE` on: a fast build goes with its portable file, so it changes neither
    // the count nor the layout, whether `fast/` holds none of the seven (as built now), one or all.
    let dir = Path::new("shader-replace");
    let with_fast = |without: &[&str], built: &[&str]| {
        larp_shader::emit::use_linear_shadow_atlas(without.len() == 1);
        let name = |hash: &str| format!("{hash}.compute.dxil");
        let mut files: HashMap<_, _> = SHADOW_ATLAS
            .iter()
            .filter(|h| !without.contains(h))
            .map(|h| (((*h).to_owned(), "compute"), tests::plain_file(dir.join(name(h)))))
            .collect();
        let built: Vec<PathBuf> = built.iter().map(|h| dir.join("fast").join(name(h))).collect();
        attach_variants_with(dir, &mut files, &mut 0, false, true, |path, _, _, _| {
            built.iter().any(|b| b == path).then(|| tests::plain_file(path.to_owned()))
        });
        settle_shadow_atlas(&mut files, |_, _| true);
        let fast = files.values().filter(|f| f.fast.is_some()).count();
        (files.len(), fast, linear_shadow_atlas())
    };
    let one = SHADOW_ATLAS[0];
    let fast = [
        with_fast(&[], &[]),
        with_fast(&[], &[one]),
        with_fast(&[], &SHADOW_ATLAS),
        // A fast build does not stand in for its missing portable file.
        with_fast(&[one], &SHADOW_ATLAS),
    ];
    // All seven there, but one the host may refuse, whichever: none of the seven either.
    let refused = SHADOW_ATLAS.map(|hash| {
        larp_shader::emit::use_linear_shadow_atlas(true);
        let mut files = folder(&[]);
        settle_shadow_atlas(&mut files, |h, _| h != hash);
        (files.len(), files.contains_key(&other), linear_shadow_atlas())
    });
    larp_shader::emit::use_linear_shadow_atlas(false);
    assert_eq!(refused, [(1, true, false); 7]);
    assert_eq!(fast, [(7, 0, true), (7, 1, true), (7, 7, true), (0, 0, false)]);
    assert_eq!(whole, (8, true));
    assert_eq!(partial, [(1, true, false); 7]);
    assert_eq!(none, (1, false));
}

/// A flag of a word that is one for the wave is asked of the word whole. The translation the
/// replacements were made from gave each lane its own bit of a constant (`0x80 >> lane & 1`) where
/// a register held a number on one way and a lane mask on another, so one lane in 32 had an answer.
#[cfg(test)]
#[test]
fn no_replacement_asks_each_lane_for_its_own_bit_of_a_constant() {
    // the lane's half of a constant lane set, as the translation writes it: any but every lane
    let asks = |source: &str| {
        source.split("(WaveGetLaneIndex() < 32u) ? ").skip(1).any(|rest| {
            let digits = rest.split(|c: char| !c.is_ascii_digit()).next().unwrap_or_default();
            digits.parse::<u32>().is_ok_and(|lanes| lanes != u32::MAX)
        })
    };
    assert!(asks("if ((((((WaveGetLaneIndex() < 32u) ? 128u : 0u) >> _580) & 1u) != 0u))"));
    assert!(!asks("if ((((((WaveGetLaneIndex() < 32u) ? 4294967295u : 0u) >> _580) & 1u) != 0u))"));
    assert!(!asks("if ((_308 & 128u) != 0u)"));
    let replace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    let (mut read, mut found) = (0, Vec::new());
    for entry in std::fs::read_dir(replace).expect("the replacements' folder") {
        let path = entry.expect("an entry").path();
        if path.extension().is_some_and(|e| e == "hlsl" || e == "hlsli") {
            read += 1;
            if asks(&std::fs::read_to_string(&path).expect("a source")) {
                found.push(path);
            }
        }
    }
    assert!(read > 50, "{read} sources");
    assert!(found.is_empty(), "{found:?}");
}

#[cfg(test)]
#[test]
fn a_shadow_atlas_member_is_usable_only_with_every_build_a_host_may_take() {
    let file = |wide: bool, intel: Option<bool>| {
        let plain = || Box::new(tests::plain_file(PathBuf::from("member.dxil")));
        let mut file = *plain();
        file.wide = wide.then(plain);
        file.intel = intel.map(|wide| {
            let mut intel = plain();
            intel.wide = wide.then(plain);
            intel
        });
        file
    };
    let guarded: Vec<&str> = SHADOW_ATLAS.into_iter().filter(|h| needs_committed_guard(h)).collect();
    assert_eq!(guarded.len(), 5);
    for hash in SHADOW_ATLAS {
        let needs = guarded.contains(&hash);
        let usable = |wide, intel, uncapped| shadow_atlas_member_usable(hash, &file(wide, intel), &[], uncapped);
        assert!(usable(true, Some(true), false) && usable(true, Some(true), true), "{hash}: whole");
        // An Intel card, or AMD with `LARP_COMMITTED_GUARD=1`, has no build of a guarded one.
        assert_eq!(usable(true, None, false), !needs, "{hash}: no intel/ build");
        assert_eq!(host_build(hash, &file(true, None), true).is_some(), !needs, "{hash}: as host_build");
        assert!(!usable(true, Some(false), false), "{hash}: selected intel/ build lacks larger heap");
        // The larger heap is taken without a build for it only when asked for.
        assert!(usable(false, Some(false), false), "{hash}: portable builds only");
        assert!(!usable(false, Some(false), true), "{hash}: portable builds only, uncapped");
        // `LARP_REPLACE_EXCLUDE` naming it, or another.
        let named = |name: &str| read_excluded(name).0;
        assert!(!shadow_atlas_member_usable(hash, &file(true, Some(true)), &named(hash), false), "{hash}: excluded");
        assert!(shadow_atlas_member_usable(hash, &file(true, Some(true)), &named("0123456789abcdef"), false));
    }
}

#[cfg(test)]
#[test]
fn shadow_atlas_native16_preflight_covers_the_selected_builds() {
    let hash = SHADOW_ATLAS[0];
    let variant = |native_16bit| {
        let mut file = tests::plain_file(PathBuf::from("member.dxil"));
        file.native_16bit = native_16bit;
        Box::new(file)
    };
    let mut base = *variant(false);
    base.wide = Some(variant(false));
    base.intel = Some(variant(false));
    base.intel.as_mut().unwrap().wide = Some(variant(false));

    for guard in [false, true] {
        assert!(shadow_atlas_variants_usable(hash, &base, guard, false, Some(false)));
    }
    // A selected wide variant may be the only one requiring native 16-bit.
    base.wide.as_mut().unwrap().native_16bit = true;
    assert!(!shadow_atlas_variants_usable(hash, &base, false, false, Some(false)));
    assert!(shadow_atlas_variants_usable(hash, &base, false, false, Some(true)));
    assert!(shadow_atlas_variants_usable(hash, &base, false, false, None));
    assert!(shadow_atlas_variants_usable(hash, &base, true, false, Some(false)));
    base.wide.as_mut().unwrap().native_16bit = false;
    base.intel.as_mut().unwrap().native_16bit = true;
    assert!(!shadow_atlas_variants_usable(hash, &base, true, false, Some(false)));
    assert!(shadow_atlas_variants_usable(hash, &base, false, false, Some(false)));
    base.intel.as_mut().unwrap().native_16bit = false;
    base.intel.as_mut().unwrap().wide.as_mut().unwrap().native_16bit = true;
    assert!(!shadow_atlas_variants_usable(hash, &base, true, false, Some(false)));
    // A guarded wide build alone matters only when the heap may use it.
    let saved_root_wide = base.wide.take();
    assert!(shadow_atlas_variants_usable(hash, &base, true, false, Some(false)));
    assert!(!shadow_atlas_variants_usable(hash, &base, true, true, Some(false)));
    assert!(shadow_atlas_variants_usable(hash, &base, true, true, Some(true)));
    base.wide = saved_root_wide;
    base.intel.as_mut().unwrap().wide.as_mut().unwrap().native_16bit = false;

    // A fast or counted build with no wide child falls back on a wide heap;
    // a counted wide child takes precedence over fast or the base.
    base.fast = Some(variant(false));
    base.counted = Some(variant(false));
    assert!(shadow_atlas_variants_usable(hash, &base, false, true, Some(false)));
    base.fast.as_mut().unwrap().wide = Some(variant(true));
    assert!(!shadow_atlas_variants_usable(hash, &base, false, true, Some(false)));
    base.counted.as_mut().unwrap().wide = Some(variant(false));
    assert!(shadow_atlas_variants_usable(hash, &base, false, true, Some(false)));
    base.counted.as_mut().unwrap().native_16bit = true;
    assert!(!shadow_atlas_variants_usable(hash, &base, false, true, Some(false)));
}

#[cfg(test)]
#[test]
fn one_refused_shadow_atlas_variant_disables_the_whole_set() {
    let member = || {
        let plain = || Box::new(tests::plain_file(PathBuf::from("member.dxil")));
        let mut file = *plain();
        file.wide = Some(plain());
        file.intel = Some(plain());
        file.intel.as_mut().unwrap().wide = Some(plain());
        file
    };
    let mut files: HashMap<_, _> = SHADOW_ATLAS.into_iter()
        .map(|hash| ((ReplacementHash::parse(hash).unwrap(), "compute"), member())).collect();
    let mut unrelated = member();
    unrelated.native_16bit = true;
    files.insert((ReplacementHash::parse("191ecaed66eea3b1").unwrap(), "compute"), unrelated);
    for guard in [false, true] {
        assert!(!shadow_atlas_device_refused(&files, guard, None, Some(false)));
    }
    for hash in SHADOW_ATLAS {
        let key = (ReplacementHash::parse(hash).unwrap(), "compute");
        files.get_mut(&key).unwrap().intel.as_mut().unwrap().wide.as_mut().unwrap().native_16bit = true;
        assert!(shadow_atlas_device_refused(&files, true, None, Some(false)));
        assert!(!shadow_atlas_device_refused(&files, false, None, Some(false)));
        assert!(!shadow_atlas_device_refused(&files, true, None, Some(true)));
        let saved_wide = files.get_mut(&key).unwrap().wide.take();
        assert!(!shadow_atlas_device_refused(&files, true, None, Some(false)));
        assert!(!shadow_atlas_device_refused(&files, true, Some("portable"), Some(false)));
        assert!(shadow_atlas_device_refused(&files, true, Some("auto"), Some(false)));
        assert!(!shadow_atlas_device_refused(&files, true, Some("auto"), Some(true)));
        files.get_mut(&key).unwrap().wide = saved_wide;
        files.get_mut(&key).unwrap().intel.as_mut().unwrap().wide.as_mut().unwrap().native_16bit = false;
    }
}

#[cfg(test)]
#[test]
fn the_shadow_atlas_replacements_are_not_taken_while_the_set_is_off() {
    for hash in SHADOW_ATLAS {
        assert!(shadow_atlas_left_out(hash, "compute", false));
        assert!(!shadow_atlas_left_out(hash, "compute", true));
        assert!(!shadow_atlas_left_out(hash, "pixel", false));
    }
    assert!(!shadow_atlas_left_out("191ecaed66eea3b1", "compute", false));
}

#[cfg(test)]
fn check_selected_folder(
    exe: &Path,
    built: &str,
    configured: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let override_value = configured.as_ref().map(|path| path.as_os_str());
    match resolve_folder_for(built, exe, override_value)? {
        FolderResolution::Disabled => Err("shader replacements are disabled".to_owned()),
        FolderResolution::Found { folder, .. } => {
            replacement_entries(&folder)?;
            Ok(folder)
        }
        FolderResolution::NotFound { candidates } => {
            Err(missing_folder(&candidates))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{File, NvidiaShadowPolicy, attach_variants_with, counters_wanted, nvidia_shadow_policy, o3_for_heap};

    use larp_shader::RootType;
    use larp_shader::emit::{HostShader, USER_MEMORY_BASE, USER_ZERO, UserData};
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};

    fn word(index: u32, slot: u8, root: RootType, dword: u32) -> UserData {
        UserData { index, slot, root, dword }
    }

    /// A pixel program's interface that lists `user_data` and nothing else.
    fn pixel_host(user_data: &[UserData]) -> HostShader {
        HostShader {
            stage: larp_shader::HwStage::Ps,
            dxil: Vec::new(),
            user_data: user_data.to_vec(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: Vec::new(),
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
            half_accesses: 0,
            lds_meetings: [0; 2],
            constant_reads: Vec::new(),
            slot_views: Vec::new(),
            promoted_srvs: Vec::new(),
        }
    }

    /// A graphics replacement whose rows add the host's zero finds it at the dword its code reads on
    /// every card. Only an NVIDIA card's translation asks for it; on another card the code would
    /// read past its root constants.
    #[test]
    fn the_zero_a_replacement_adds_to_its_rows_is_declared_on_every_card() {
        // What the translations read, as `shader replaced` lists it on an Intel or AMD card.
        let material = [
            word(8, 0, RootType::Table, 0),
            word(9, 1, RootType::Table, 0),
            word(10, 2, RootType::Table, 0),
            word(14, 4, RootType::Constants, 1),
        ];
        let cubic = [word(8, 0, RootType::Table, 0), word(9, 1, RootType::Table, 0)];
        for (hash, own, index, dwords) in [
            ("6539386abadf88c7", &material[..], 17, 20),
            ("19acd330dacc8f32", &material[..], 17, 20),
            ("4f4ec7b16673362f", &cubic[..], 10, 12),
        ] {
            let zero = word(index, 0, RootType::Other(USER_ZERO), 0);
            let nvidia: Vec<UserData> = own.iter().copied().chain([zero]).collect();
            for (card, user_data) in [("NVIDIA", &nvidia[..]), ("another", own)] {
                let with = super::with_zero(pixel_host(user_data), super::zero_word(hash)).unwrap();
                assert_eq!(with.user_data, nvidia, "{hash} on {card} card");
                assert_eq!(with.user_data_dwords(), dwords, "{hash} on {card} card");
            }
        }
        assert_eq!(super::zero_word("7c649c422f6208e4"), None);
        assert_eq!(super::with_zero(pixel_host(&cubic), None).unwrap().user_data, cubic);
    }

    /// Another word where a replacement reads the zero: the code would add it to its rows.
    #[test]
    fn a_replacement_is_refused_where_another_word_stands_for_its_zero() {
        for &(hash, index) in super::zero_words() {
            let taken = [word(8, 0, RootType::Table, 0), word(index, 0, RootType::Other(USER_MEMORY_BASE), 0)];
            assert!(super::with_zero(pixel_host(&taken), Some(index)).is_err(), "{hash}");
        }
    }

    #[test]
    fn final_gather_compute_requires_wave32() {
        for hash in [
            "2dc364df5d3278b8",
            "940c2635dc1312f4",
            "df11dcd012cd7382",
            "e535cfd7baac93b8",
            "f0c91b4d2578f5bf",
        ] {
            assert!(super::wave_profile_allowed(hash, "compute", true));
            assert!(!super::wave_profile_allowed(hash, "compute", false));
        }
    }

    #[test]
    fn other_compute_programs_and_stages_allow_both_wave_profiles() {
        for wave32 in [false, true] {
            assert!(super::wave_profile_allowed("191ecaed66eea3b1", "compute", wave32));
            assert!(super::wave_profile_allowed("c7feccae4e01e454", "compute", wave32));
            assert!(super::wave_profile_allowed("34fb51b8a0312e82", "compute", wave32));
            assert!(super::wave_profile_allowed("2dc364df5d3278b8", "pixel", wave32));
            assert!(super::wave_profile_allowed("940c2635dc1312f4", "pixel", wave32));
            assert!(super::wave_profile_allowed("df11dcd012cd7382", "pixel", wave32));
            assert!(super::wave_profile_allowed("e535cfd7baac93b8", "pixel", wave32));
            assert!(super::wave_profile_allowed("f0c91b4d2578f5bf", "pixel", wave32));
        }
    }

    #[test]
    fn pixel_replacements_fall_back_under_heap_first_lane() {
        for hash in ["6539386abadf88c7", "19acd330dacc8f32"] {
            assert!(super::heap_first_lane_allowed(hash, "pixel", false));
            assert!(!super::heap_first_lane_allowed(hash, "pixel", true));
            assert!(super::heap_first_lane_allowed(hash, "compute", true));
        }
        assert!(super::heap_first_lane_allowed("4f4ec7b16673362f", "pixel", true));
    }

    pub(super) fn plain_file(path: PathBuf) -> File {
        File {
            path,
            bytes: Vec::new(),
            digest_set: false,
            bindings: Vec::new(),
            native_16bit: false,
            views: Vec::new(),
            heap: false,
            interface: None,
            wide: None,
            od: None,
            counted: None,
            intel: None,
            fast: None,
        }
    }

    const NAME: &str = "191ecaed66eea3b1.compute.dxil";

    #[test]
    fn corrupt_bundled_shader_is_rejected_without_rewriting_its_digest() {
        let mut bytes = [0u8; 32];
        let digest = larp_shader::emit::container_digest(&bytes);
        bytes[4..20].copy_from_slice(&digest);
        assert_eq!(super::check_digest(&mut bytes, true), Ok(false));
        bytes[31] ^= 1;
        assert!(super::check_digest(&mut bytes, true).is_err());
        assert_eq!(&bytes[4..20], &digest);
        assert_eq!(super::check_digest(&mut bytes, false), Ok(true));
        assert_eq!(super::check_digest(&mut bytes, true), Ok(false));
    }

    #[test]
    fn psv_requires_the_entire_declared_record_including_flags() {
        let mut bytes = [0u8; 36];
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&24u32.to_le_bytes());
        assert_eq!(super::psv_bindings(&bytes).unwrap().len(), 1);
        assert!(super::psv_bindings(&bytes[..35]).is_err());
        bytes[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(super::psv_bindings(&bytes).is_err());
    }

    /// Attaches the variants of one replacement whose folder holds the files
    /// `present` (paths relative to the folder). Returns the file with its
    /// variants and every path the attach tried to read.
    fn attached(counters: bool, present: &[&str]) -> (File, Vec<PathBuf>) {
        attached_with_fast(counters, false, present)
    }

    fn attached_with_fast(counters: bool, fast: bool, present: &[&str]) -> (File, Vec<PathBuf>) {
        let dir = Path::new("shader-replace");
        let present: HashSet<PathBuf> = present.iter().map(|p| dir.join(p)).collect();
        let mut files = HashMap::new();
        files.insert(("191ecaed66eea3b1".to_owned(), "compute"), plain_file(dir.join(NAME)));
        let mut read = Vec::new();
        attach_variants_with(dir, &mut files, &mut 0, counters, fast, |path, _base, _label, _refused| {
            read.push(path.to_owned());
            present.contains(path).then(|| plain_file(path.to_owned()))
        });
        (files.into_values().next().unwrap(), read)
    }

    #[test]
    fn finite_decals_need_an_explicit_request_and_both_heaps_of_all_three_passes() {
        let mut files = HashMap::new();
        for (hash, stage) in super::FINITE_DECALS {
            files.insert((hash.to_owned(), stage), plain_file(PathBuf::from("original")));
        }
        assert!(super::select_finite_decals(&mut files, false, &[], |_, _| panic!("read while off")));
        let (excluded, _) = super::read_excluded("c4183d3cbee28e8e");
        assert!(!super::select_finite_decals(&mut files, true, &excluded, |path, _| {
            Some(plain_file(path.to_owned()))
        }));
        let missing = Path::new("heap-2097152/7c649c422f6208e4.pixel.dxil");
        assert!(!super::select_finite_decals(&mut files, true, &[], |path, _| {
            (path != missing).then(|| plain_file(path.to_owned()))
        }));
        assert!(files.values().all(|f| f.path == Path::new("original")));
        assert!(super::select_finite_decals(&mut files, true, &[], |path, _| {
            let mut f = plain_file(path.to_owned());
            f.bytes.push(1);
            Some(f)
        }));
        assert_eq!(files.len(), 3);
        for ((hash, stage), file) in &files {
            let name = format!("{hash}.{stage}.dxil");
            assert_eq!(o3_for_heap(false, hash, stage, file).unwrap().path, Path::new(&name));
            assert_eq!(o3_for_heap(true, hash, stage, file).unwrap().path, Path::new("heap-2097152").join(name));
            assert_ne!(super::file_identity(file), super::file_identity(&plain_file(PathBuf::new())));
        }
    }

    #[test]
    fn fast_is_opt_in_and_respects_heap_counters_and_guard() {
        let paths = [
            ALL[0],
            "fast/191ecaed66eea3b1.compute.dxil",
            "fast/heap-2097152/191ecaed66eea3b1.compute.dxil",
            ALL[1],
            "intel/191ecaed66eea3b1.compute.dxil",
        ];
        let hash = "191ecaed66eea3b1";
        let pick = |file: &File, wide| o3_for_heap(wide, hash, "compute", file).unwrap().path.clone();
        let (exact, read) = attached(false, &paths);
        assert!(read.iter().all(|p| !p.starts_with("shader-replace/fast")));
        assert_eq!(pick(&exact, false), exact.path);
        let (partial, _) = attached_with_fast(false, true, &paths[..2]);
        assert!(pick(&partial, false).ends_with(paths[1]));
        assert!(pick(&partial, true).ends_with(paths[0]));
        let (both, _) = attached_with_fast(true, true, &paths);
        assert!(pick(&both, false).ends_with(paths[3]));
        assert!(pick(&both, true).ends_with(paths[2]));
        let guarded = super::host_build(hash, &both, true).unwrap();
        assert!(pick(guarded, false).ends_with(paths[4]));
        assert!(o3_for_heap(true, hash, "compute", guarded).is_none());
    }

    const ALL: [&str; 3] = [
        "heap-2097152/191ecaed66eea3b1.compute.dxil",
        "rt-counts/191ecaed66eea3b1.compute.dxil",
        "rt-counts/heap-2097152/191ecaed66eea3b1.compute.dxil",
    ];

    fn same(a: Option<&File>, b: &File) -> bool {
        a.is_some_and(|a| std::ptr::eq(a, b))
    }

    #[test]
    fn counters_wanted_uses_the_counters_variant_in_place_of_the_plain_file() {
        let (file, _) = attached(true, &ALL);
        let counted = file.counted.as_deref().expect("a run that wants the counters loads rt-counts/");
        let counted_wide = counted.wide.as_deref().expect("and its heap-2097152 build");
        assert!(counted.path.ends_with("rt-counts/191ecaed66eea3b1.compute.dxil"));
        assert!(same(o3_for_heap(false, "191ecaed66eea3b1", "compute", &file), counted));
        assert!(same(o3_for_heap(true, "191ecaed66eea3b1", "compute", &file), counted_wide));
    }

    #[test]
    fn counters_not_wanted_never_reads_rt_counts_and_uses_the_plain_file() {
        let (file, read) = attached(false, &ALL);
        assert!(file.counted.is_none());
        assert!(read.iter().all(|p| !p.components().any(|c| c.as_os_str() == "rt-counts")), "read {read:?}");
        let wide = file.wide.as_deref().expect("the plain heap-2097152 build is still read");
        assert!(same(o3_for_heap(false, "191ecaed66eea3b1", "compute", &file), &file));
        assert!(same(o3_for_heap(true, "191ecaed66eea3b1", "compute", &file), wide));
    }

    fn wanted(diagnostics: bool, value: Option<&str>) -> bool {
        counters_wanted(diagnostics, value.map(std::ffi::OsStr::new))
    }

    /// The pick as the loader makes it: from the switch's value and the build, through the
    /// attach, to the build the dispatch uses and every path the attach read.
    fn picked(diagnostics: bool, value: Option<&str>) -> (bool, Vec<PathBuf>) {
        let (file, read) = attached(wanted(diagnostics, value), &ALL);
        let plain_pick = same(o3_for_heap(false, "191ecaed66eea3b1", "compute", &file), &file);
        assert_eq!(plain_pick, file.counted.is_none(), "the pick follows what was loaded");
        (file.counted.is_some(), read)
    }

    fn reads_rt_counts(read: &[PathBuf]) -> bool {
        read.iter().any(|p| p.components().any(|c| c.as_os_str() == "rt-counts"))
    }

    #[test]
    fn a_diagnostics_build_leaves_rt_counts_alone_unless_the_switch_is_on() {
        for value in [None, Some("0"), Some("off"), Some("false"), Some(" 0 "), Some("")] {
            let (loaded, read) = picked(true, value);
            assert!(!loaded && !reads_rt_counts(&read), "LARP_RT_COUNTS={value:?} read {read:?}");
        }
        // The plain `heap-2097152` variant is still read: only the counters' folder is gated.
        let (_, read) = picked(true, None);
        assert!(read.iter().any(|p| p.components().any(|c| c.as_os_str() == "heap-2097152")), "read {read:?}");
        // Positive control: the same folder with the switch on does load them.
        for value in ["1", "on", "true", "YES", " 1 "] {
            let (loaded, read) = picked(true, Some(value));
            assert!(loaded && reads_rt_counts(&read), "LARP_RT_COUNTS={value:?} read {read:?}");
        }
    }

    #[test]
    fn a_plain_build_leaves_rt_counts_alone_whatever_the_switch_says() {
        for value in [None, Some("0"), Some("1"), Some("on"), Some("garbage")] {
            assert!(!wanted(false, value), "LARP_RT_COUNTS={value:?} wanted the counters in a plain build");
            let (loaded, read) = picked(false, value);
            assert!(!loaded && !reads_rt_counts(&read), "LARP_RT_COUNTS={value:?} read {read:?}");
        }
    }

    #[test]
    fn a_missing_wide_counters_variant_falls_back_to_the_plain_wide_file() {
        let (file, _) = attached(true, &[ALL[0], ALL[1]]);
        let counted = file.counted.as_deref().expect("the 1M-slot counters variant is there");
        assert!(counted.wide.is_none());
        let wide = file.wide.as_deref().expect("the plain wide file is there");
        assert!(same(o3_for_heap(true, "191ecaed66eea3b1", "compute", &file), wide));
        // The 1M-slot heap still gets the counters variant.
        assert!(same(o3_for_heap(false, "191ecaed66eea3b1", "compute", &file), counted));
    }

    #[test]
    fn a_wide_heap_without_any_wide_build_uses_the_translation() {
        let (file, _) = attached(true, &[ALL[1]]);
        assert!(o3_for_heap(true, "191ecaed66eea3b1", "compute", &file).is_none());
    }

    #[test]
    fn launcher_paths_to_the_packaged_folder_are_checked() {
        let root = std::env::temp_dir().join(format!("larp-shader-launcher-{}", std::process::id()));
        let bin = root.join("bin");
        let package = bin.join("shader-replace");
        let custom = root.join("shader-replace");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::create_dir_all(&custom).unwrap();
        let exe = bin.join("larp.exe");
        assert!(super::is_packaged_folder(&package, &exe));
        assert!(super::is_packaged_folder(&bin.join("..").join("bin").join("shader-replace"), &exe));
        assert!(!super::is_packaged_folder(&custom, &exe));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn replacement_folder_is_looked_for_beside_the_exe_then_in_both_build_tree_layouts() {
        use std::path::Path;
        let repo = Path::new("repo");
        let target = repo.join("target");
        // `cargo build --release -p larp`: target\release\larp.exe, and build.rs
        // writes target\shader-replace, one level up.
        let plain = target.join("release");
        assert_eq!(
            super::candidates(&plain),
            vec![
                plain.join("shader-replace"),
                target.join("shader-replace"),
                repo.join("shader-replace"),
            ]
        );
        // `--target x86_64-pc-windows-msvc`: target\<target>\release\larp.exe,
        // two levels up, as before, and not target\<target>\shader-replace,
        // which the build never writes.
        let explicit = target.join("x86_64-pc-windows-msvc").join("release");
        assert_eq!(super::candidates(&explicit), vec![explicit.join("shader-replace"), target.join("shader-replace")]);
    }

    #[test]
    fn sources_beside_the_executable_do_not_hide_a_complete_build() {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("larp-sources-{}-{unique}", std::process::id()));
        let target = root.join("target");
        let output = target.join("shader-replace");
        let dxil = "002e93a6cc2aa355.compute.dxil";
        let views = "002e93a6cc2aa355.compute.views";
        let built = format!("{dxil}\n{views}");
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join(dxil), []).unwrap();
        for profile in ["release", "triple/debug"] {
            let looked = super::candidates(&target.join(profile));
            let beside = &looked[0];
            let pick = || super::first_folder(&looked, &built).unwrap();
            std::fs::create_dir_all(beside).unwrap();
            std::fs::write(beside.join("shader.HLSL"), []).unwrap();
            assert_eq!(&pick(), beside); // Missing sidecar.
            std::fs::write(output.join(views), []).unwrap();
            assert_eq!(pick(), output);
            std::fs::write(beside.join("custom.dxil"), []).unwrap();
            assert_eq!(&pick(), beside);
            std::fs::remove_file(output.join(views)).unwrap();
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fallback_requires_exact_case_outputs_and_ignores_directories() {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("larp-sources-case-{}-{unique}", std::process::id()));
        let target = root.join("target");
        let output = target.join("shader-replace");
        let dxil = "002e93a6cc2aa355.compute.dxil";
        let views = "002e93a6cc2aa355.compute.views";
        let iface = "002e93a6cc2aa355.compute.interface";
        let built = format!("{dxil}\n{views}\n{iface}");
        std::fs::create_dir_all(&output).unwrap();

        let looked = super::candidates(&target.join("release"));
        let beside = &looked[0];
        let pick = || super::first_folder(&looked, &built).unwrap();

        // Lone archive.HLSL directory with no source files keeps `beside`.
        std::fs::create_dir_all(beside.join("archive.HLSL")).unwrap();
        std::fs::write(output.join(dxil), []).unwrap();
        std::fs::write(output.join(views), []).unwrap();
        std::fs::write(output.join(iface), []).unwrap();
        assert_eq!(&pick(), beside);

        // Real HLSL source + empty archive.DXIL directory falls back to `output`.
        std::fs::write(beside.join("shader.HLSL"), []).unwrap();
        std::fs::create_dir_all(beside.join("archive.DXIL")).unwrap();
        assert_eq!(pick(), output);

        // Case-only rename on DXIL or either sidecar must fail completeness.
        for (lower, upper) in [
            (dxil, "002e93a6cc2aa355.compute.DXIL"),
            (views, "002e93a6cc2aa355.compute.VIEWS"),
            (iface, "002e93a6cc2aa355.compute.INTERFACE"),
        ] {
            std::fs::remove_file(output.join(lower)).unwrap();
            std::fs::write(output.join(upper), []).unwrap();
            assert_eq!(&pick(), beside, "case-only rename {upper} must not count as complete");
            std::fs::remove_file(output.join(upper)).unwrap();
            std::fs::write(output.join(lower), []).unwrap();
            assert_eq!(pick(), output);
        }

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn startup_enumeration_keeps_files_after_an_unreadable_entry() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "larp-replacements-list-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let file = root.join("replacement.dxil");
        std::fs::write(&file, []).unwrap();
        let paths = super::replacement_file_paths([
            Err(std::io::Error::other("unreadable directory entry")),
            Ok(root.clone()),
            Ok(file.clone()),
        ]);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(paths, [file]);
    }

    #[test]
    fn replacement_modes_only_require_executable_path_for_default_search() {
        use std::{ffi::OsStr, io};
        use super::{FolderResolution, resolve_folder_with_exe};

        let disabled = resolve_folder_with_exe("", Some(OsStr::new("0")), || {
            panic!("disabled replacements do not need the executable path")
        });
        assert_eq!(disabled, Ok(FolderResolution::Disabled));
        let unavailable = || Err(io::Error::other("executable unavailable"));
        let named = PathBuf::from("explicit-replacements");
        assert_eq!(
            resolve_folder_with_exe("", Some(named.as_os_str()), unavailable),
            Ok(FolderResolution::Found {
                folder: named.clone(),
                candidates: vec![named],
                expected_built: false,
                overridden: true,
            })
        );
        assert!(
            resolve_folder_with_exe("", None, unavailable)
                .unwrap_err()
                .contains("executable unavailable")
        );
    }

    #[test]
    fn doctor_reports_a_missing_folder_and_honors_the_named_override() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("larp-doctor-folder-{}-{unique}", std::process::id()));
        let beside = root.join("package").join("BIN").join("shader-replace");
        let exe = beside.with_file_name("larp.exe");
        let named = root.join("compiled");
        std::fs::create_dir_all(&named).unwrap();

        let missing = super::check_selected_folder(&exe, "", None);
        let explicit = super::check_selected_folder(&exe, "", Some(named.clone()));
        std::fs::create_dir_all(&beside).unwrap();
        let packaged = super::check_selected_folder(&exe, "", None);
        let missing_override = super::check_selected_folder(&exe, "", Some(root.join("absent")));
        std::fs::remove_dir_all(&root).unwrap();

        assert!(missing.unwrap_err().contains(&beside.display().to_string()));
        assert_eq!(explicit.unwrap(), named);
        assert_eq!(packaged.unwrap(), beside);
        assert!(missing_override.unwrap_err().contains("cannot be read"));
    }

    #[test]
    fn a_stale_target_triple_shader_replace_does_not_win_over_the_build_output() {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let repo = std::env::temp_dir().join(format!("larp-shader-replace-order-{}-{unique}", std::process::id()));
        let triple = repo.join("target").join("x86_64-pc-windows-msvc");
        let built = repo.join("target").join("shader-replace");
        std::fs::create_dir_all(triple.join("shader-replace")).unwrap();
        std::fs::create_dir_all(triple.join("release")).unwrap();
        std::fs::create_dir_all(&built).unwrap();
        let found = super::first_folder(&super::candidates(&triple.join("release")), "");
        std::fs::remove_dir_all(&repo).unwrap();
        assert_eq!(found, Some(built));
    }

    #[test]
    fn the_sets_that_lose_or_are_never_searched_are_named_and_the_taken_one_is_not() {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("larp-shader-replace-others-{}-{unique}", std::process::id()));
        let repo = root.join("repo");
        let package_bin = root.join("Larp").join("bin");
        let packaged = package_bin.join("shader-replace");
        let sibling = root.join("Larp").join("shader-replace");
        let built = repo.join("target").join("shader-replace");
        std::fs::create_dir_all(&packaged).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::create_dir_all(&built).unwrap();
        std::fs::write(repo.join("Cargo.toml"), "[workspace]\n").unwrap();
        let looked = vec![packaged.clone(), sibling.clone()];
        // Started from the checkout: its build output is named although the
        // search path never reached it, and the candidates after `taken` too.
        let from_checkout = super::other_sets(&packaged, &looked, Some(&repo));
        // Started from a package: nothing of the checkout is named.
        let from_package = super::other_sets(&packaged, &looked, Some(&package_bin));
        // A build output that is already a candidate is not named twice.
        let candidate_copy = super::other_sets(&packaged, &looked, Some(&repo));
        let deduplicated = super::other_sets(&built, &[packaged.clone(), built.clone()], Some(&repo));
        // Every set is the taken one: nothing to say.
        let alone = super::other_sets(&packaged, std::slice::from_ref(&packaged), None);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(from_checkout, vec![sibling.clone(), built.clone()]);
        assert_eq!(from_package, vec![sibling.clone()]);
        assert_eq!(candidate_copy, from_checkout);
        assert_eq!(deduplicated, vec![packaged]);
        assert!(alone.is_empty());
    }

    #[test]
    fn no_set_that_exists_is_reported_as_none() {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("larp-shader-replace-none-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let looked = vec![root.join("bin").join("shader-replace"), root.join("target").join("shader-replace")];
        let taken = super::first_folder(&looked, "");
        let others = super::other_sets(&root, &looked, Some(&root));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(taken, None);
        assert!(others.is_empty());
    }

    #[test]
    fn an_unqueryable_candidate_does_not_block_a_later_folder() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "larp-shader-replace-fallback-{}-{unique}",
            std::process::id()
        ));
        let first = root.join("bin").join("shader-replace");
        let later = root.join("target").join("shader-replace");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&later).unwrap();
        let looked = vec![first.clone(), later.clone()];

        // Model Path::is_dir returning false for an inaccessible candidate:
        // the old runtime skipped it and continued to the next location.
        let picked = super::first_folder_with(&looked, "", |dir| {
            dir != first.as_path() && dir.is_dir()
        });
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(picked, Some(later));
    }

    #[test]
    fn replacement_hash_uses_inline_u64_and_preserves_filename_format() {
        assert_eq!(
            std::mem::size_of::<super::ReplacementHash>(),
            std::mem::size_of::<u64>()
        );
        let hash = super::ReplacementHash::parse("191ecaed66eea3b1").unwrap();
        assert_eq!(hash.0, 0x191ecaed66eea3b1);

        assert!(super::ReplacementHash::parse("191ECAED66EEA3B1").is_none());
        assert!(super::ReplacementHash::parse("191ecaed66eea3").is_none());
        assert!(super::ReplacementHash::parse("191ecaed66eea3bZ").is_none());
        let (parsed, stage, _) = super::key("191ecaed66eea3b1.compute.dxil", ".dxil").unwrap();
        assert_eq!(super::ReplacementHash::parse(&parsed), Some(hash));
        assert_eq!(stage, "compute");
        assert!(super::key("191ECAED66EEA3B1.compute.dxil", ".dxil").is_none());
    }

    #[test]
    fn nvidia_shadow_policy_scopes_oom_workaround_to_blackwell_and_selects_od() {
        const H: &str = "191ecaed66eea3b1";
        const LEGACY_O3: usize = 173_496;
        const COMPACT_O3: usize = 40_712;
        assert_eq!(nvidia_shadow_policy(H, "compute", None, Some(61742), false, true, LEGACY_O3), NvidiaShadowPolicy::UseO3);
        assert_eq!(nvidia_shadow_policy(H, "compute", None, Some(61692), false, false, LEGACY_O3), NvidiaShadowPolicy::UseO3);

        // Legacy large flat -O3 keeps the Blackwell 616-620 -Od / skip safety fallback.
        for drv in [61656, 61664, 61692, 61714] {
            assert_eq!(nvidia_shadow_policy(H, "compute", None, Some(drv), true, true, LEGACY_O3), NvidiaShadowPolicy::UseOd);
            assert_eq!(
                nvidia_shadow_policy(H, "compute", None, Some(drv), true, false, LEGACY_O3),
                NvidiaShadowPolicy::SkipMissingOd
            );
            // Compact structured -O3 avoids ptxas OOM and runs directly on Blackwell 616-620.
            assert_eq!(nvidia_shadow_policy(H, "compute", None, Some(drv), true, true, COMPACT_O3), NvidiaShadowPolicy::UseO3);
            assert_eq!(nvidia_shadow_policy(H, "compute", None, Some(drv), true, false, COMPACT_O3), NvidiaShadowPolicy::UseO3);
        }

        assert_eq!(nvidia_shadow_policy(H, "compute", None, Some(62147), true, true, LEGACY_O3), NvidiaShadowPolicy::UseO3);
        assert_eq!(nvidia_shadow_policy(H, "compute", None, None, true, true, LEGACY_O3), NvidiaShadowPolicy::UseO3);

        assert_eq!(nvidia_shadow_policy(H, "compute", Some("1"), Some(61664), true, true, LEGACY_O3), NvidiaShadowPolicy::UseO3);
        assert_eq!(nvidia_shadow_policy(H, "compute", Some("o3"), Some(61664), true, true, LEGACY_O3), NvidiaShadowPolicy::UseO3);
        assert_eq!(nvidia_shadow_policy(H, "compute", Some("od"), Some(61742), false, true, COMPACT_O3), NvidiaShadowPolicy::UseOd);
        assert_eq!(nvidia_shadow_policy(H, "compute", Some("od"), Some(61742), false, false, COMPACT_O3), NvidiaShadowPolicy::UseO3);
        assert_eq!(nvidia_shadow_policy(H, "compute", Some("0"), Some(61742), false, true, COMPACT_O3), NvidiaShadowPolicy::SkipByOverride);
        assert_eq!(nvidia_shadow_policy(H, "compute", Some("off"), Some(62147), true, true, COMPACT_O3), NvidiaShadowPolicy::SkipByOverride);
        assert_eq!(nvidia_shadow_policy(H, "compute", Some("0"), Some(62147), true, true, COMPACT_O3), NvidiaShadowPolicy::SkipByOverride);
        assert_eq!(nvidia_shadow_policy("07c93bfb77fecebb", "compute", Some("0"), Some(61664), true, true, LEGACY_O3), NvidiaShadowPolicy::UseO3);
    }

    #[test]
    fn nvidia_shadow_info_skips_uninitialized_host_without_creating_device() {
        use std::sync::OnceLock;
        const H: &str = "191ecaed66eea3b1";

        let uninitialized: OnceLock<Option<(Option<u32>, bool)>> = OnceLock::new();
        let mut called = false;
        let (ver, blackwell) = super::initialized_nvidia_shadow_info(&uninitialized, |&(v, b)| {
            called = true;
            (v, b)
        });
        assert!(!called);
        assert!(uninitialized.get().is_none());
        assert_eq!((ver, blackwell), (None, false));
        const LEGACY_O3: usize = 173_496;
        const COMPACT_O3: usize = 40_712;
        assert_eq!(
            nvidia_shadow_policy(H, "compute", None, ver, blackwell, true, LEGACY_O3),
            NvidiaShadowPolicy::UseO3
        );
        assert_eq!(
            nvidia_shadow_policy(H, "compute", Some("od"), ver, blackwell, true, COMPACT_O3),
            NvidiaShadowPolicy::UseOd
        );

        let initialized: OnceLock<Option<(Option<u32>, bool)>> = OnceLock::new();
        let _ = initialized.set(Some((Some(61714), true)));
        let (ver, blackwell) = super::initialized_nvidia_shadow_info(&initialized, |&(v, b)| (v, b));
        assert_eq!((ver, blackwell), (Some(61714), true));
        assert_eq!(
            nvidia_shadow_policy(H, "compute", None, ver, blackwell, true, LEGACY_O3),
            NvidiaShadowPolicy::UseOd
        );
        assert_eq!(
            nvidia_shadow_policy(H, "compute", None, ver, blackwell, true, COMPACT_O3),
            NvidiaShadowPolicy::UseO3
        );
    }

    #[test]
    fn compact_structured_o3_bypasses_blackwell_od_fallback_at_ceiling() {
        const H: &str = "191ecaed66eea3b1";
        let at_ceiling = super::STRUCTURED_O3_MAX_BYTES;
        let above_ceiling = at_ceiling + 1;

        for drv in [61600, 61664, 61714, 62099] {
            // Compact structured -O3 (<= STRUCTURED_O3_MAX_BYTES) runs directly on Blackwell 616-620,
            // even when no -Od sidecar is present.
            assert_eq!(
                nvidia_shadow_policy(H, "compute", None, Some(drv), true, true, at_ceiling),
                NvidiaShadowPolicy::UseO3
            );
            assert_eq!(
                nvidia_shadow_policy(H, "compute", None, Some(drv), true, false, at_ceiling),
                NvidiaShadowPolicy::UseO3
            );
            // Any pack above the ceiling keeps the -Od / skip safety guard against ptxas OOM.
            assert_eq!(
                nvidia_shadow_policy(H, "compute", None, Some(drv), true, true, above_ceiling),
                NvidiaShadowPolicy::UseOd
            );
            assert_eq!(
                nvidia_shadow_policy(H, "compute", None, Some(drv), true, false, above_ceiling),
                NvidiaShadowPolicy::SkipMissingOd
            );
            // Explicit user overrides remain honored for compact packs too.
            assert_eq!(
                nvidia_shadow_policy(H, "compute", Some("od"), Some(drv), true, true, at_ceiling),
                NvidiaShadowPolicy::UseOd
            );
            assert_eq!(
                nvidia_shadow_policy(H, "compute", Some("0"), Some(drv), true, true, at_ceiling),
                NvidiaShadowPolicy::SkipByOverride
            );
        }
    }
}

#[cfg(test)]
mod native_16bit_tests {
    use super::{Container, device_refusal, uses_native_16bit};

    /// A container of one `SFI0` part holding `flags`.
    fn with_features(flags: u64) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"DXBC");
        bytes.extend_from_slice(&[0; 16]);
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&52u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&36u32.to_le_bytes());
        bytes.extend_from_slice(b"SFI0");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&flags.to_le_bytes());
        bytes
    }

    #[test]
    fn the_native_low_precision_feature_bit_is_read_from_sfi0() {
        // What dxc 1.10 writes for a cs_6_6 program using float16_t with
        // -enable-16bit-types (0x40000), alone and with other feature bits beside it.
        for flags in [0x4_0000, 0x4_0000 | 0x4000 | 0x2] {
            let bytes = with_features(flags);
            assert!(uses_native_16bit(&Container::parse(&bytes).unwrap()), "{flags:#x}");
        }
        for flags in [0, 0x4000 | 0x2, 0x10] {
            let bytes = with_features(flags);
            assert!(!uses_native_16bit(&Container::parse(&bytes).unwrap()), "{flags:#x}");
        }
        // No SFI0 part: nothing is required.
        let mut none = with_features(0);
        none.truncate(32);
        none[24..28].copy_from_slice(&32u32.to_le_bytes());
        none[28..32].copy_from_slice(&0u32.to_le_bytes());
        assert!(!uses_native_16bit(&Container::parse(&none).unwrap()));
    }

    #[test]
    fn only_a_device_known_to_lack_native_16bit_ops_refuses_a_16bit_replacement() {
        assert!(device_refusal(true, Some(false)).is_some_and(|why| why.contains("16-bit")));
        assert_eq!(device_refusal(true, Some(true)), None);
        // Unknown (no host device yet, offline translate, failed query): not refused here.
        assert_eq!(device_refusal(true, None), None);
        for device in [Some(false), Some(true), None] {
            assert_eq!(device_refusal(false, device), None);
        }
    }
}

#[cfg(test)]
mod env_tests {
    use super::{named_folder, off_value};
    use std::ffi::OsStr;
    use std::path::PathBuf;

    #[test]
    fn the_off_values_are_read_whatever_their_case_and_spaces() {
        for v in ["0", "off", "none", "OFF", "Off", " None ", "0 ", "\"off\""] {
            assert!(off_value(v), "{v:?} turns the replacements off");
        }
        for v in ["1", r"D:\shaders", "offline"] {
            assert!(!off_value(v), "{v:?} is not an off value");
        }
    }

    #[test]
    fn a_named_folder_is_taken_without_the_spaces_around_it() {
        // `set LARP_SHADER_REPLACE=D:\x && larp ...` in cmd keeps the space
        // before `&&`; Windows names never end in a space.
        assert_eq!(named_folder(OsStr::new(r"D:\larp\shader-replace ")), Some(PathBuf::from(r"D:\larp\shader-replace")));
        assert_eq!(named_folder(OsStr::new(r"D:\larp\shader-replace")), Some(PathBuf::from(r"D:\larp\shader-replace")));
        // cmd keeps the quotes of `set X="D:\My Games\shader-replace"`.
        assert_eq!(
            named_folder(OsStr::new(r#""D:\My Games\shader-replace" "#)),
            Some(PathBuf::from(r"D:\My Games\shader-replace"))
        );
        // Only spaces or quotes: as if unset, the default folders are looked for.
        assert_eq!(named_folder(OsStr::new("  ")), None);
        assert_eq!(named_folder(OsStr::new(r#""""#)), None);
    }
}

#[cfg(test)]
mod host_build_tests {
    use super::{
        FOLDER, File, GUARDED, ReplacementHash, entry, host_build, missing_wide_variants_for, needs_committed_guard,
        needs_wide_lighting_variant, pick_for_heap, read_excluded,
    };

    #[test]
    fn missing_wide_variants_checks_host_selected_build() {
        let mut files = std::collections::HashMap::new();
        let guarded = ReplacementHash::parse(GUARDED[0]).unwrap();
        let ordinary = ReplacementHash(0x0123_4567_89ab_cdef);
        // Base has wide, guarded intel/ build does NOT: missing when guard is on, present when off.
        files.insert((guarded, "compute"), file(Some(file(None, false)), true));
        files.insert((ordinary, "compute"), file(None, true));
        assert_eq!(missing_wide_variants_for(&files, false), 0);
        assert_eq!(missing_wide_variants_for(&files, true), 1);

        // Once the intel/ build also has wide, both modes report 0 missing.
        files.insert((guarded, "compute"), file(Some(file(None, true)), true));
        assert_eq!(missing_wide_variants_for(&files, false), 0);
        assert_eq!(missing_wide_variants_for(&files, true), 0);

        // A guarded shader with no intel/ build falls back to translation (host_build == None),
        // so it does not count as a missing replacement wide variant.
        files.insert((guarded, "compute"), file(None, true));
        assert_eq!(missing_wide_variants_for(&files, true), 0);
    }

    fn file(intel: Option<File>, wide: bool) -> File {
        File {
            path: std::path::PathBuf::from("x.compute.dxil"),
            bytes: vec![1],
            digest_set: false,
            bindings: Vec::new(),
            native_16bit: false,
            views: Vec::new(),
            heap: false,
            interface: None,
            wide: wide.then(|| Box::new(file(None, false))),
            od: None,
            counted: None,
            intel: intel.map(Box::new),
            fast: None,
        }
    }

    /// `ray-walks` names the lighting programs whose replacements walk structures, and only
    /// programs whose walks the translator replaces: without the file none runs the console's.
    #[test]
    fn replacements_are_excluded_by_name() {
        assert!(read_excluded(" ").0.is_empty());
        let (walks, unknown) = read_excluded("Ray-Walks");
        assert!(unknown.is_empty());
        assert!(walks.iter().all(|h| larp_shader::emit::sites::listed(h.0)));
        assert!(walks.contains(&ReplacementHash(0x3592_426e_3e91_42d8)));
        for h in &walks {
            assert!(needs_wide_lighting_variant(&format!("{:016x}", h.0)), "{h:?}");
        }
        let (named, unknown) = read_excluded("0xB58EB3CA6EE46427, 191ecaed66eea3b1,shadows");
        assert_eq!(named, [ReplacementHash(0xb58e_b3ca_6ee4_6427), ReplacementHash(0x191e_caed_66ee_a3b1)]);
        assert_eq!(unknown, ["shadows"]);
    }

    /// Every candidate loop of the far light gather ends within 65,535 candidates, whatever
    /// the structure holds: a longer one outlasts the time the driver gives a dispatch.
    #[test]
    fn every_candidate_loop_of_the_far_light_gather_has_an_end() {
        const SOURCE: &str = include_str!("../../../shaders/replace/3592426e3e9142d8.compute.hlsl");
        let lines: Vec<&str> = SOURCE.lines().map(str::trim).collect();
        let mut ends = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let Some((count, sum)) = line.split_once(" = ").filter(|(count, _)| count.ends_with("_count")) else {
                continue;
            };
            if sum != format!("{count} + 1u;") {
                continue;
            }
            // `if (COUNT > N)` ends at N + 1, `if (!(COUNT < N))` and `if (COUNT == N)` at N.
            let test = lines[i + 1].strip_prefix("if (").and_then(|t| t.strip_suffix(')')).expect("the count's test");
            let number = |n: &str| n.trim_end_matches(')').trim_end_matches('u').parse::<u64>().expect("a constant");
            let end = if let Some(n) = test.strip_prefix(&format!("{count} > ")) {
                number(n) + 1
            } else if let Some(n) = test.strip_prefix(&format!("!({count} < ")) {
                number(n)
            } else if let Some(n) = test.strip_prefix(&format!("{count} == ")) {
                number(n)
            } else {
                panic!("a test this does not know: {test}");
            };
            // The test's block ends the query and leaves the loop.
            let block: Vec<&str> = lines[i + 2..].iter().copied().take_while(|l| *l != "}").collect();
            assert!(block.iter().any(|l| l.ends_with(".Abort();")), "{count}: {block:?}");
            assert_eq!(block.last(), Some(&"break;"), "{count}");
            ends.push((count, end));
        }
        assert_eq!(ends.len(), SOURCE.matches(".Proceed()").count(), "each loop counts its candidates: {ends:?}");
        assert_eq!(ends.len(), 8);
        assert!(ends.iter().all(|&(_, end)| end == 65_535), "{ends:?}");
    }

    /// An excluded program has no replacement, its neighbour in the folder still has.
    #[test]
    fn an_excluded_program_has_no_replacement() {
        const EXCLUDED: &str = "3592426e3e9142d8";
        if std::env::var("LARP_REPLACE_EXCLUDE").as_deref() != Ok(EXCLUDED) {
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "shader_replace::host_build_tests::an_excluded_program_has_no_replacement"])
                .env("LARP_REPLACE_EXCLUDE", EXCLUDED)
                .output()
                .unwrap();
            assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
            return;
        }
        let key = |h: &str| (ReplacementHash::parse(h).unwrap(), "compute");
        let files = [EXCLUDED, "0123456789abcdef"].map(|h| (key(h), file(None, false)));
        assert!(FOLDER.set(Ok(files.into_iter().collect())).is_ok(), "the folder was read already");
        assert!(entry("0123456789abcdef", "compute").is_some());
        assert!(entry(EXCLUDED, "compute").is_none());
    }

    /// The two ray programs that read the triangle they hit take the buffers from descriptor words
    /// of the hit geometry's record. Two rays of a wave hit different geometry, so every use of such
    /// a slot is marked as different in each lane: unmarked, the driver may read one lane's buffer
    /// for the whole wave.
    #[test]
    fn slots_read_from_a_hit_geometrys_record_are_marked_per_lane() {
        for (hash, source) in [
            ("08e50a381bf0a55d", include_str!("../../../shaders/replace/08e50a381bf0a55d.compute.hlsl")),
            ("0fa0a1fcb90a8d21", include_str!("../../../shaders/replace/0fa0a1fcb90a8d21.compute.hlsl")),
        ] {
            let defined: Vec<(&str, &str)> = source
                .lines()
                .filter_map(|l| l.trim().strip_prefix("uint ")?.strip_suffix(';')?.split_once(" = "))
                .collect();
            // A word of title memory, held to the slots a title has; a list's own word is not.
            let from_title = |word: &str| defined.iter().any(|&(n, e)| n == word && e.contains(", TITLE_LIMIT)"));
            let slots: Vec<&str> = defined
                .iter()
                .filter(|(_, e)| {
                    e.strip_prefix("min(").and_then(|e| e.strip_suffix(", NULL_SLOT)")).is_some_and(from_title)
                })
                .map(|&(n, _)| n)
                .collect();
            assert_eq!(slots.len(), 5, "{hash}: {slots:?}");
            for slot in slots {
                let marked = source.matches(&format!("heap_ByteAddressBuffer(NonUniformResourceIndex({slot}))")).count();
                assert!(marked > 0, "{hash}: {slot} is not used");
                let bare = source.matches(&format!("heap_ByteAddressBuffer({slot})")).count();
                assert_eq!(bare, 0, "{hash}: {slot} without its mark");
            }
        }
    }

    /// dxc joins the same marked index of two branches into one, and the handle made of that has
    /// lost the mark. The two programs where it did take such a view once, ahead of the branches.
    #[test]
    fn a_view_read_in_several_branches_is_taken_from_the_heap_once() {
        let normals = include_str!("../../../shaders/replace/caf96a3229145fa6.compute.hlsl");
        assert_eq!(normals.matches("min(min((_7778 >> 5u), TITLE_LIMIT), NULL_SLOT)").count(), 1);
        assert_eq!(normals.matches("heap_srv_raw_nu(_7778_slot)").count(), 1);
        assert_eq!(normals.matches("_7778_view.Load<uint>(").count(), 8);
        let decals = include_str!("../../../shaders/replace/c4183d3cbee28e8e.compute.hlsl");
        assert_eq!(decals.matches("decal_texture(m16)").count(), 1);
        assert_eq!(decals.matches("decal_sample(masks, ").count(), 3);
    }

    #[test]
    fn guarded_list_is_sorted_and_unique() {
        assert!(GUARDED.windows(2).all(|w| w[0] < w[1]));
        assert!(needs_committed_guard("3592426e3e9142d8"), "the #6320 shader");
        assert!(!needs_committed_guard("0123456789abcdef"));
    }

    /// In five lighting programs every loop over a ray's candidates ends within 65,535 of them,
    /// whatever the structure holds: a longer one outlasts the time the driver gives a dispatch.
    #[test]
    fn every_candidate_loop_of_five_lighting_programs_has_an_end() {
        for (hash, loops, source) in [
            ("36f04a4ed0ad1d9b", 4, include_str!("../../../shaders/replace/36f04a4ed0ad1d9b.compute.hlsl")),
            ("3d121c93c7f9a057", 2, include_str!("../../../shaders/replace/3d121c93c7f9a057.compute.hlsl")),
            ("a74a0746279f960d", 3, include_str!("../../../shaders/replace/a74a0746279f960d.compute.hlsl")),
            ("aeb93e0888250bd3", 3, include_str!("../../../shaders/replace/aeb93e0888250bd3.compute.hlsl")),
            ("b58eb3ca6ee46427", 8, include_str!("../../../shaders/replace/b58eb3ca6ee46427.compute.hlsl")),
        ] {
            let lines: Vec<&str> = source.lines().map(str::trim).collect();
            let steps = lines.iter().enumerate().filter(|(_, l)| !l.starts_with("//") && l.contains(".Proceed()"));
            let mut found = 0;
            for (at, step) in steps {
                found += 1;
                let query = step.split_once(".Proceed()").unwrap().0.rsplit(' ').next().unwrap();
                // The loop counts the candidate, tests the count, and on its end stops the query and leaves.
                let counted = lines[at..]
                    .iter()
                    .position(|l| l.split_once(" = ").is_some_and(|(n, sum)| n.ends_with("_count") && sum == format!("{n} + 1u;")))
                    .map(|i| at + i)
                    .expect("the loop's count");
                let count = lines[counted].split_once(" = ").unwrap().0;
                let ends = [format!("if ({count} > 65534u)"), format!("if (!({count} < 65535u))")];
                assert!(ends.iter().any(|e| e == lines[counted + 1]), "{hash}, {query}: {}", lines[counted + 1]);
                let block: Vec<&str> = lines[counted + 2..].iter().copied().take_while(|l| *l != "}").collect();
                assert!(block.contains(&format!("{query}.Abort();").as_str()), "{hash}, {query}: {block:?}");
                assert_eq!(block.last(), Some(&"break;"), "{hash}, {query}");
                // Where the title has a mark for a walk that was stopped, the end leaves it.
                let mark = count.replace("_count", "_cap");
                if source.contains(&format!("uint {mark} = 0u;")) {
                    assert!(block.contains(&format!("{mark} = 4294967295u;").as_str()), "{hash}, {query}: {block:?}");
                }
            }
            assert_eq!(found, loops, "{hash}");
        }
    }

    /// With the guard on, a program that needs it takes its `intel/` build, or none (the
    /// translation) when a partial install lacks it, on either heap; an ordinary program
    /// keeps its file. With the guard off (other hosts, Wine, `LARP_COMMITTED_GUARD=0`)
    /// every program keeps its plain file.
    #[test]
    fn a_missing_guarded_build_falls_back_to_the_translation() {
        let guarded = GUARDED[0];
        let plain_only = file(None, true);
        assert!(host_build(guarded, &plain_only, true).is_none());
        assert!(std::ptr::eq(host_build(guarded, &plain_only, false).unwrap(), &plain_only));
        assert!(std::ptr::eq(host_build("0123456789abcdef", &plain_only, true).unwrap(), &plain_only));

        // Both builds at 1M slots; the guarded one lacks its 2M-slot build.
        let both = file(Some(file(None, false)), true);
        let taken = host_build(guarded, &both, true).unwrap();
        assert!(std::ptr::eq(taken, both.intel.as_deref().unwrap()));
        assert!(pick_for_heap(false, guarded, "compute", taken).is_some());
        assert!(pick_for_heap(true, guarded, "compute", taken).is_none(), "not the plain wide build");
        // Guard off: the plain build and its wide one.
        let plain = host_build(guarded, &both, false).unwrap();
        assert!(pick_for_heap(true, guarded, "compute", plain).is_some());

        // Complete: the guarded build on both heaps.
        let complete = file(Some(file(None, true)), true);
        let taken = host_build(guarded, &complete, true).unwrap();
        assert!(std::ptr::eq(
            pick_for_heap(true, guarded, "compute", taken).unwrap(),
            complete.intel.as_deref().unwrap().wide.as_deref().unwrap()
        ));
    }
}

#[cfg(test)]
mod entry_identity_tests {
    use super::{File, Interface, View, entry_identity, file_identity, hash_native_shaders};

    #[test]
    fn entry_identity_covers_file_variants_and_metadata() {
        let empty = || File {
            path: std::path::PathBuf::from("0123456789abcdef.compute.dxil"),
            bytes: vec![1, 2, 3, 4],
            digest_set: false,
            bindings: Vec::new(),
            native_16bit: false,
            views: Vec::new(),
            heap: false,
            interface: None,
            wide: None,
            od: None,
            counted: None,
            intel: None,
            fast: None,
        };
        let base = file_identity(&empty());
        assert_ne!(base, [0u8; 32]);
        assert_eq!(base, file_identity(&empty()));

        let mut mod_bytes = empty();
        mod_bytes.bytes[0] ^= 1;
        assert_ne!(file_identity(&mod_bytes), base);

        let base_view = View { k: 0, slot: 2, dword: 8, positions: true };
        let mut mod_views = empty();
        mod_views.views.push(base_view.clone());
        let with_view = file_identity(&mod_views);
        assert_ne!(with_view, base);

        // Isolated single-field mutations on `View`.
        for (label, flip) in [
            ("View.k", View { k: 1, ..base_view.clone() }),
            ("View.slot", View { slot: 3, ..base_view.clone() }),
            ("View.dword", View { dword: 12, ..base_view.clone() }),
            ("View.positions", View { positions: false, ..base_view.clone() }),
        ] {
            let mut f = empty();
            f.views.push(flip);
            assert_ne!(file_identity(&f), with_view, "{label} did not change file_identity");
        }

        let mut mod_heap = empty();
        mod_heap.heap = true;
        assert_ne!(file_identity(&mod_heap), base);

        let base_iface = Interface {
            group_base: Some(3),
            strides: true,
            samplers: vec![([1, 2, 3, 4], true)],
        };
        let mut mod_iface = empty();
        mod_iface.interface = Some(base_iface.clone());
        let with_iface = file_identity(&mod_iface);
        assert_ne!(with_iface, base);

        // Isolated single-field mutations on `Interface`.
        for (label, flipped) in [
            ("Interface.group_base None", Interface { group_base: None, ..base_iface.clone() }),
            ("Interface.group_base Some(4)", Interface { group_base: Some(4), ..base_iface.clone() }),
            ("Interface.strides", Interface { strides: false, ..base_iface.clone() }),
            (
                "Interface.samplers word",
                Interface { samplers: vec![([1, 2, 3, 5], true)], ..base_iface.clone() },
            ),
            (
                "Interface.samplers compare",
                Interface { samplers: vec![([1, 2, 3, 4], false)], ..base_iface.clone() },
            ),
        ] {
            let mut f = empty();
            f.interface = Some(flipped);
            assert_ne!(file_identity(&f), with_iface, "{label} did not change file_identity");
        }

        let mut mod_wide = empty();
        mod_wide.wide = Some(Box::new(empty()));
        assert_ne!(file_identity(&mod_wide), base);

        let mut mod_od = empty();
        mod_od.od = Some(Box::new(empty()));
        assert_ne!(file_identity(&mod_od), base);

        let mut mod_fast = empty();
        mod_fast.fast = Some(Box::new(empty()));
        let fast = file_identity(&mod_fast);
        assert_ne!(fast, base);
        mod_fast.fast.as_mut().unwrap().wide = Some(Box::new(empty()));
        assert_ne!(file_identity(&mod_fast), fast);

        let mut mod_counted = empty();
        mod_counted.counted = Some(Box::new(empty()));
        let counted = file_identity(&mod_counted);
        assert_ne!(counted, base);
        assert_ne!(counted, file_identity(&mod_wide));
        assert_ne!(counted, file_identity(&mod_od));
        mod_counted.counted.as_mut().unwrap().wide = Some(Box::new(empty()));
        assert_ne!(file_identity(&mod_counted), counted);

        // The `intel/` build an Intel or AMD card under Windows takes is part of the identity too.
        let mut mod_intel = empty();
        mod_intel.intel = Some(Box::new(empty()));
        let intel = file_identity(&mod_intel);
        assert_ne!(intel, base);
        assert_ne!(intel, counted);

        // When no replacement folder is opened (or hash is unknown), returns zero.
        assert_eq!(entry_identity("compute", "0000000000000000"), [0u8; 32]);
    }

    #[test]
    fn mode_identity_native_shaders_list_is_length_prefixed_and_canonical() {
        let digest = |native: &str, tag: &[u8]| {
            let mut h = blake3::Hasher::new();
            hash_native_shaders(&mut h, native);
            h.update(tag);
            *h.finalize().as_bytes()
        };
        assert_eq!(digest("b a a", b"read"), digest("a b", b"read"));
        assert_ne!(digest("unopened", b""), digest("", b"unopened"));
        assert_ne!(digest("unopened", b""), digest("", b"unopened\0"));
        assert_ne!(digest("ab c", b"read"), digest("a bc", b"read"));
    }

    #[test]
    fn purple_outline_shaders_sanitize_math_and_gate_has_obj() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
        let ps = std::fs::read_to_string(dir.join("7c649c422f6208e4.pixel.hlsl"))
            .expect("read 7c649c422f6208e4.pixel.hlsl");
        // The grading LUT's coordinates: each through safe_log2, the colours before it as they are.
        for (value, word) in [("_201", "_3087"), ("_202", "_3088"), ("_203", "_3086")] {
            assert_eq!(ps.matches(&format!("log2({value})")).count(), 1, "{value}");
            assert!(ps.contains(&format!("safe_log2({value})")), "{value}");
            assert!(
                ps.contains(&format!("precise float {value} = 0.00310505204834043979644775390625f + asfloat({word});")),
                "{value}"
            );
        }
        // Its body, which the closure of the same name below repeats.
        assert!(ps.contains("float safe_log2(float x) { return x > 0.0f ? min(log2(x), 128.0f) : -126.0f; }"));

        for name in ["b96880482a17f632.compute.hlsl", "c4183d3cbee28e8e.compute.hlsl"] {
            let cs = std::fs::read_to_string(dir.join(name)).expect("read compute shader");
            assert!(cs.contains("has_obj = (vis.y & 0xffffu) != 0u"));
            assert!(!cs.contains("has_obj ? uav("));
            assert!(!cs.contains("1e-12f"));
            assert!(cs.contains("isfinite("));
        }

        let cs_classify = std::fs::read_to_string(dir.join("b96880482a17f632.compute.hlsl"))
            .expect("read b96880482a17f632.compute.hlsl");
        let (_, classify_hit) = cs_classify
            .split_once("bool pixel_hit(")
            .expect("pixel_hit present");
        let (before_obj_classify, after_obj_classify) = classify_hit
            .split_once("if (vis.y == 0u || !has_obj) return false;")
            .expect("has_obj early return present in pixel_hit");
        assert!(!before_obj_classify.contains("triangle_indices("));
        assert!(!before_obj_classify.contains("uav(g.objects)"));
        assert!(after_obj_classify.contains("uint obj = (vis.y & 0xffffu) - 1u;"));
        assert!(cs_classify.contains("(rad == 0.0f) ? asfloat(0x7f800000u) : (1.0f / rad)"));

        let cs_resolve = std::fs::read_to_string(dir.join("c4183d3cbee28e8e.compute.hlsl"))
            .expect("read c4183d3cbee28e8e.compute.hlsl");
        let (_, resolve_main) = cs_resolve
            .split_once("void main(")
            .expect("main present in c4183d3c");
        let (before_has_obj, after_has_obj) = resolve_main
            .split_once("if (has_obj) {")
            .expect("has_obj block present in c4183d3c");
        assert!(!before_has_obj.contains("triangle_indices("));
        assert!(!before_has_obj.contains("uav(objects)"));
        assert!(after_has_obj.contains("uint obj = (vis.y & 0xffffu) - 1u;"));
        assert!(after_has_obj.contains("triangle_indices(w0,"));
        assert!(cs_resolve.contains("safe_rsqrt("));
        let (_, safe_rsqrt) = cs_resolve
            .split_once("float safe_rsqrt(precise float l) {")
            .expect("safe_rsqrt present");
        let (safe_rsqrt, _) = safe_rsqrt
            .split_once('}')
            .expect("safe_rsqrt body closes");
        assert!(safe_rsqrt.contains("l > 0.0f"));
        assert!(safe_rsqrt.contains("rsqrt(l)"));
        assert!(!safe_rsqrt.contains("isfinite(l)"));
        assert!(safe_rsqrt.contains("isfinite(r)"));
        assert!(cs_resolve.contains(
            "float safe_sqrt(precise float x) { precise float r = sqrt(x); return x > 0.0f ? r : 0.0f; }"
        ));
        // An empty range is a step at its start: the infinity has to reach `isinf(f24)`.
        assert!(cs_resolve.contains("precise float f24 = 1.0f / (s3 - s2);"));
        assert!(cs_resolve.contains("precise float r21 = isinf(f24) ? abs(f24) : f24;"));
        assert_eq!(cs_resolve.matches("f24 = ").count(), 1);

        // Verify low-16-bit zero with non-zero high instance bits (`vis.y != 0`)
        // keeps `has_obj == false` and never indexes object 0.
        let decode_obj = |vis_y: u32| -> Option<u32> {
            let has_obj = (vis_y & 0xffff) != 0;
            if vis_y == 0 || !has_obj { None } else { Some((vis_y & 0xffff) - 1) }
        };
        assert_eq!(decode_obj(0), None);
        assert_eq!(decode_obj(0x0001_0000), None);
        assert_eq!(decode_obj(0x0001_0002), Some(1));

        let safe_rsqrt = |l: f32| -> f32 {
            let r = if l > 0.0 { l.sqrt().recip() } else { 0.0 };
            if r.is_finite() { r } else { 0.0 }
        };
        assert!((safe_rsqrt(4.0_f32) - 0.5_f32).abs() < 1e-7);
        assert!((safe_rsqrt(1e-20_f32) - 1e10_f32).abs() < 1.0);
        assert!((safe_rsqrt(1e-36_f32) - 1e18_f32).abs() < 1e12);
        assert_eq!(safe_rsqrt(f32::MIN_POSITIVE), f32::MIN_POSITIVE.sqrt().recip());
        for bad in [0.0_f32, -0.0_f32, -1.0_f32, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(safe_rsqrt(bad).to_bits(), 0);
        }

        let safe_sqrt = |x: f32| -> f32 { if x > 0.0 { x.sqrt() } else { 0.0 } };
        assert_eq!(safe_sqrt(4.0_f32), 2.0_f32);
        for bad in [0.0_f32, -0.0_f32, -1.0_f32, f32::NAN, f32::NEG_INFINITY] {
            assert_eq!(safe_sqrt(bad).to_bits(), 0);
        }
        // The root of one less a root, as three channels are stored: 0 past the range, not 1.
        assert_eq!(safe_sqrt(1.0 - safe_sqrt(f32::INFINITY)), 0.0);

        // The LUT's coordinate for a colour, as its clamping sampler takes it.
        let safe_log2 = |x: f32| -> f32 { if x > 0.0 { x.log2().min(128.0) } else { -126.0 } };
        let coordinate = |colour: f32| -> f32 {
            let c = safe_log2(0.003105052_f32 + colour).mul_add(0.069264077, 0.5922053);
            assert!(c.is_finite(), "{colour}");
            c.clamp(0.0, 1.0)
        };
        // Half a texel of its 33 is where black lies; everything up to there reads the first texel.
        let first_texel = 0.5 / 33.0 + 1e-5;
        assert!((coordinate(0.0) - 0.5 / 33.0).abs() < 1e-5);
        for dark in [-0.0_f32, -0.001, -0.01, -1.0, f32::NAN, f32::NEG_INFINITY] {
            assert!(coordinate(dark) <= first_texel, "{dark}");
        }
        assert!(coordinate(0.5) > 0.5 && coordinate(0.5) < 0.6);
        // A colour past the LUT's range is its brightest, an infinite one too: not black.
        for bright in [100.0_f32, f32::MAX, f32::INFINITY] {
            assert_eq!(coordinate(bright), 1.0, "{bright}");
        }
    }

    fn replacement_source(name: &str) -> String {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
        std::fs::read_to_string(dir.join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
    }

    /// The checks of the three programs above by numbers: the formula of the console's program and
    /// the one with the check, over every kind of `f32`. The two give the same bits wherever the
    /// first one's result is finite; where it is not, the second one's is.
    #[test]
    fn finite_checks_change_only_results_that_were_not_finite() {
        let classify = replacement_source("b96880482a17f632.compute.hlsl");
        let resolve = replacement_source("c4183d3cbee28e8e.compute.hlsl");
        let grade = replacement_source("7c649c422f6208e4.pixel.hlsl");

        // The lines the closures below repeat.
        for line in [
            "precise float r = (l > 0.0f) ? rsqrt(l) : 0.0f;",
            "return isfinite(r) ? r : 0.0f;",
            "{ precise float r = sqrt(x); return x > 0.0f ? r : 0.0f; }",
            "{ precise float p = a * b; return (a == 0.0f || b == 0.0f) ? 0.0f : p; }",
            "precise float z = (1.0f - abs(x)) - abs(y);",
            "precise float t = saturate(-z);",
            "precise float y2 = ((0.0f <= y) ? -t : t) + y;",
            "precise float x2 = ((0.0f <= x) ? -t : t) + x;",
            "precise float l = mad(z, z, mad(x2, x2, mul_legacy(y2, y2)));",
            // The normal's sum has no check: its infinity ends in a conversion to uint.
            "precise float hr = 1.0f / ((abs(r17) + abs(r16)) + abs(r9));",
        ] {
            assert!(resolve.contains(line), "{line}");
        }
        for line in [
            "precise float r = (l > 0.0f && isfinite(l)) ? rsqrt(l) : 0.0f;",
            "if (!isfinite(r)) r = 0.0f;",
            "precise float l = mad(z, z, mad(x2, x2, mul_legacy(y2, y2)));",
            "precise float inv = (rad == 0.0f) ? asfloat(0x7f800000u) : (1.0f / rad);",
            "precise float d2 = mad(dz, dz, mad(dx, dx, mul_legacy(dy, dy)));",
        ] {
            assert!(classify.contains(line), "{line}");
        }
        assert!(grade.contains("float safe_log2(float x) { return x > 0.0f ? min(log2(x), 128.0f) : -126.0f; }"));

        let mul_legacy = |a: f32, b: f32| if a == 0.0 || b == 0.0 { 0.0 } else { a * b };
        let rsqrt = |l: f32| 1.0 / l.sqrt();
        let safe_rsqrt = |l: f32| {
            let r = if l > 0.0 { rsqrt(l) } else { 0.0 };
            if r.is_finite() { r } else { 0.0 }
        };
        let classify_rsqrt = |l: f32| {
            let r = if l > 0.0 && l.is_finite() { rsqrt(l) } else { 0.0 };
            if r.is_finite() { r } else { 0.0 }
        };
        let safe_sqrt = |x: f32| if x > 0.0 { x.sqrt() } else { 0.0 };
        // The grading LUT's coordinate as its clamping sampler takes it; a NaN stays one.
        let coordinate = |log: f32| log.mul_add(0.069264077, 0.5922053).clamp(0.0, 1.0);
        let safe_log2 = |x: f32| if x > 0.0 { x.log2().min(128.0) } else { -126.0 };

        // Every sign and exponent with 512 mantissas each, the infinities, NaNs and both zeros among them.
        let mut same = 0u32;
        let mut mended = 0u32;
        for bits in (0..=u32::MAX >> 14).map(|i| i << 14) {
            let x = f32::from_bits(bits);

            let (old, new) = (rsqrt(x), safe_rsqrt(x));
            assert_eq!(classify_rsqrt(x).to_bits(), new.to_bits(), "{x:e}");
            assert!(new.is_finite(), "{x:e}");
            if old.is_finite() {
                assert_eq!(old.to_bits(), new.to_bits(), "rsqrt {x:e}");
                same += 1;
            } else {
                assert_eq!(new.to_bits(), 0, "rsqrt {x:e}");
                mended += 1;
            }

            let (old, new) = (x.sqrt(), safe_sqrt(x));
            if old.is_nan() {
                assert_eq!(new.to_bits(), 0, "sqrt {x:e}");
            } else {
                assert!(old == new, "sqrt {x:e}"); // -0 and 0 are the same number
            }

            let (old, new) = (coordinate(x.log2()), coordinate(safe_log2(x)));
            if old.is_nan() {
                assert_eq!(new, 0.0, "log2 {x:e}");
            } else {
                assert_eq!(old, new, "log2 {x:e}");
            }

            // The decal's radius: only the square of the product with `inv` is read.
            if !x.is_nan() {
                let (old, new) = (1.0 / x, if x == 0.0 { f32::INFINITY } else { 1.0 / x });
                for d in [0.0_f32, 1e-3, -2.5] {
                    let (old, new) = (mul_legacy(d, old), mul_legacy(d, new));
                    assert_eq!((old * old).to_bits(), (new * new).to_bits(), "{d} / {x:e}");
                }
            }
        }
        assert!(same > 100_000 && mended > 100_000, "{same} {mended}");

        // A vector of exactly no length was 0 before as well: the legacy multiply gives 0 for 0 * Inf.
        assert_eq!(mul_legacy(0.0, rsqrt(0.0)).to_bits(), mul_legacy(0.0, safe_rsqrt(0.0)).to_bits());

        // An octahedral normal of 8, 10 or 12 bits a side is never near no length, so no check on
        // one ever takes: every pair of 8 and 10 bits, and every 12-bit value against every 15th.
        for (scale, top, step) in [(0x3c00_8081_u32, 255_u32, 1), (0x3b00_2008, 1023, 1), (0x3a00_0801, 4095, 15)] {
            let scale = f32::from_bits(scale);
            for i in 0..=top {
                let x = scale * i as f32 - 1.0;
                for j in (0..=top).step_by(step) {
                    let y = scale * j as f32 - 1.0;
                    let z = (1.0 - x.abs()) - y.abs();
                    let t = (-z).clamp(0.0, 1.0);
                    let y2 = (if 0.0 <= y { -t } else { t }) + y;
                    let x2 = (if 0.0 <= x { -t } else { t }) + x;
                    let l = z * z + (x2 * x2 + y2 * y2);
                    assert!(l > 0.33 && l < 1.01, "{i} {j} of {top}: {l}");
                }
            }
        }

        // The root of 1 less a root, as three channels are stored: just past the range it goes on
        // from the value just inside it, where it was a NaN.
        let before = |x: f32| (1.0 - x.sqrt()).sqrt();
        let stored = |x: f32| safe_sqrt(1.0 - safe_sqrt(x));
        for inside in [1e-6_f32, 0.25, 1.0] {
            assert_eq!(before(inside).to_bits(), stored(inside).to_bits(), "{inside}");
        }
        assert!(stored(1e-6) > 0.999);
        assert!(before(-1e-6).is_nan());
        assert_eq!(stored(-1e-6), 1.0);
    }

    /// One pixel of a quad whose depth divisor is 0, NaN or infinite has no view vector: the other
    /// three take their own in its place, so their differences stay finite and none is taken
    /// against the origin. A quad without such a pixel has the console's differences, bit for bit.
    #[test]
    fn a_quad_does_without_the_view_vector_of_a_pixel_at_no_depth() {
        let resolve = replacement_source("c4183d3cbee28e8e.compute.hlsl");
        for line in [
            "bool vs_ok = vs_denom != 0.0f && isfinite(vs_denom);",
            "precise float vs = vs_ok ? mul_legacy(s8, 1.0f / vs_denom) : 0.0f;",
            "has_view = vs_ok && all(isfinite(view_vec));",
            "float3 quad_view(uint j, float3 own) { return (lane_flags[j] & HAS_VIEW) != 0u ? lane_view[j] : own; }",
            "precise float3 qdx = w1 - w0, qdy = w2 - w0;",
        ] {
            assert!(resolve.contains(line), "{line}");
        }
        let mul_legacy = |a: f32, b: f32| if a == 0.0 || b == 0.0 { 0.0 } else { a * b };
        let rays = [[-0.5_f32, 0.25, 1.0], [-0.49, 0.25, 1.0], [-0.5, 0.26, 1.0], [-0.49, 0.26, 1.0]];
        // The differences each pixel of the quad takes, x and y in a row.
        let differences = |view: [([f32; 3], bool); 4]| -> [[f32; 6]; 4] {
            std::array::from_fn(|lane| {
                let of = |j: usize| if view[j].1 { view[j].0 } else { view[lane].0 };
                std::array::from_fn(|c| of(1 + c / 3)[c % 3] - of(0)[c % 3])
            })
        };
        let console = |divisor: [f32; 4]| {
            differences(std::array::from_fn(|i| {
                let vs = mul_legacy(0.1, 1.0 / divisor[i]);
                (rays[i].map(|r| mul_legacy(vs, r)), true)
            }))
        };
        let checked = |divisor: [f32; 4]| {
            differences(std::array::from_fn(|i| {
                let ok = divisor[i] != 0.0 && divisor[i].is_finite();
                let vs = if ok { mul_legacy(0.1, 1.0 / divisor[i]) } else { 0.0 };
                let view = rays[i].map(|r| mul_legacy(vs, r));
                (view, ok && view.iter().all(|v| v.is_finite()))
            }))
        };

        for depth in 0..1000 {
            let near = 1.0001 - depth as f32 / 1000.0;
            let divisor = [near, near * 1.01, near * 0.99, near];
            assert_eq!(
                console(divisor).map(|d| d.map(f32::to_bits)),
                checked(divisor).map(|d| d.map(f32::to_bits)),
                "{near}"
            );
        }
        let good = [0.01_f32; 4];
        let largest = |d: [f32; 6]| d.iter().fold(0.0_f32, |a, v| a.max(v.abs()));
        let usual = largest(checked(good)[0]);
        for bad in [0.0_f32, f32::NAN, f32::INFINITY] {
            for place in 0..4 {
                let mut divisor = good;
                divisor[place] = bad;
                let quad = checked(divisor);
                for lane in (0..4).filter(|&lane| lane != place) {
                    assert!(quad[lane].iter().all(|v| v.is_finite()), "{bad} at {place}, lane {lane}");
                    assert!(largest(quad[lane]) <= usual * 1.5, "{bad} at {place}, lane {lane}: {:?}", quad[lane]);
                }
            }
        }
        // What it was before: an infinite vector beside a finite one.
        assert!(!console([0.01, 0.0, 0.01, 0.01])[0].iter().all(|v| v.is_finite()));
    }
}
