//! Rules for single programs, keyed by hash: what the general forms cannot give a program, and
//! what in its console code justifies the exception. The title is never updated, so a program's
//! code never changes and a rule here is for good. A rule belongs here when only that program
//! needs it; what many programs need is a rule of the translation itself.
//!
//! Three kinds of rule, each with the key available where it is consulted:
//!
//! - Replaced code ([`CODE`]): a stretch of the program's GFX10 code is swapped for other
//!   GFX10 code before the program is decoded (a program may have several such stretches),
//!   on a host of 32-lane waves or on every host as the rule says ([`replace_code`],
//!   consulted from [`crate::native::NativeProgram::patched_code`], which every translation
//!   path builds its IR from). What follows – IR, structurisation, lowering – then treats the
//!   program like any other. The key is the length and FNV-1a of the code, the only bytes
//!   that path holds.
//! - Lowering rules ([`Rules`], [`TABLE`]): what the lowering does differently for the
//!   program ([`rules`], entered in `emit` for every form tried). The key is the first 8
//!   bytes of the BLAKE3 hash of the container's `DXIL` part (the console code and its stage
//!   data): the 16 hex digits whose first 8 the `translate` tool prints as `~code` beside a
//!   container's `#hash`.
//!
//! - Rules by the program's own hash ([`Rule`], [`WHOLE`], [`IDLE_LDS_READS`], and the
//!   lowering lists [`LIFTED_LIMITS`], [`ALIKE`], [`HALF_WAVE_LDS`], [`BATCHED_LANE_READS`], [`COUNTED_VIEWS`],
//!   [`CHOSEN_SAMPLERS`], [`OWN_BARRIERS`], [`ORDERED_VIEWS`], [`EXCHANGED_ADDS`],
//!   [`CUBE_ARRAYS`], [`BOUNDED_SCALAR_READS`], [`ROUNDED_POINT_SAMPLES`], [`FENCED_MEETINGS`], [`ROUNDS_OF_NOTHING`],
//!   [`STOP_LEAVES_LOOP`], [`STRIPPED_GONE`]): a
//!   form chosen for the program in `emit`, or a lowering detail ([`rule_of`], [`idle_lds_reads`],
//!   [`lowering_of`], [`stripped_gone`]: the lists' analyses are general, the lists say for which
//!   programs they are on). The key is the hash a program is known by ([`hash`]): the first 16 hex digits of the BLAKE3 of
//!   its container, which the saved shaders, the logs and the crash reports name it with.
//!
//! Containers that differ only around the code share either of the first two keys, so such a
//! rule holds for each of them; a rule of the third kind is for the one container.

use crate::dxbc::{Container, FourCC};
use crate::ir::Reg;

/// A stretch of one program's code replaced by other code.
pub(crate) struct Code {
    /// The key: the length in bytes and the FNV-1a (64-bit) of the program's GFX10 code as
    /// stored, which is what is replaced. (Containers that differ only around the code share a
    /// rule.)
    pub len: usize,
    pub fnv: u64,
    /// The bytes replaced, `from..to`: `words`, then `s_nop` up to `to`.
    pub from: usize,
    pub to: usize,
    pub words: &'static [u32],
    /// Whether the rule holds on every host, or only on one of 32-lane waves (code that has
    /// no form there; a host with the console's waves runs the title's code as it is).
    pub every_host: bool,
}

/// The table.
pub(crate) const CODE: &[Code] = include!("by_hash/code.rs");

/// The reflections' temporal resolves, with a group's cache of reflection texels made to hold what
/// a group reads of reflections of the screen's size: see the file.
const REFLECTION_CACHE: &[Code] = include!("by_hash/reflection_cache.rs");

/// The group memory that cache takes, in bytes: 256 entries of a position (4 bytes) from byte
/// 3332 on, in the 512-byte steps of a program's header (which asks for 1,024 or 1,536).
const REFLECTION_CACHE_BYTES: u32 = 4608;

/// The bytes of group memory of a compute program: what its header asks for, or what the rules
/// of [`REFLECTION_CACHE`] use instead. `code` is the program's GFX10 code as stored.
pub(super) fn lds_bytes(code: &[u8], cs: &crate::native::ComputeIo) -> u32 {
    #[cfg(test)]
    if let Some(bytes) = TEST_LDS_BYTES.get() {
        return bytes;
    }
    lds_bytes_for_key(code.len(), code_key(code)).unwrap_or_else(|| cs.lds_bytes())
}

/// [`lds_bytes`] of a program whose code has `len` bytes and [`code_key`] `fnv`, where it is not
/// what the header says.
fn lds_bytes_for_key(len: usize, fnv: u64) -> Option<u32> {
    if gi_ultra_rules(len, fnv, gi_ultra_probes()).any(|r| r.fnv == GI_ULTRA_LIGHT_PROBES[0].fnv) {
        return Some(GI_ULTRA_LIGHT_PROBE_BYTES);
    }
    REFLECTION_CACHE.iter().any(|r| r.len == len && r.fnv == fnv).then_some(REFLECTION_CACHE_BYTES)
}

/// The screen's light probes at the global illumination setting Ultra, one on every 8 x 8 pixels:
/// the two programs that take a cell for a block of 16 x 16 ([`gi_ultra_probes`]), see the file.
const GI_ULTRA_PROBES: &[Code] = include!("by_hash/gi_ultra_probes.rs");

/// The world's light probes at Ultra, 32 x 32 texels: the program that writes over its own sums
/// ([`gi_ultra_probes`]), see the file.
const GI_ULTRA_LIGHT_PROBES: &[Code] = include!("by_hash/gi_ultra_light_probes.rs");

/// The group memory [`GI_ULTRA_LIGHT_PROBES`] use: twelve bytes for each of 32 x 32 texels from
/// 0x1400 on, in the 512-byte steps of a program's header (which asks for 5,120).
const GI_ULTRA_LIGHT_PROBE_BYTES: u32 = 17408;

/// Whether the three programs of [`GI_ULTRA_PROBES`] and [`GI_ULTRA_LIGHT_PROBES`] are translated
/// with their rules: on, unless `LARP_GI_ULTRA_PROBES` is an off word. No other program depends
/// on it.
fn gi_ultra_probes() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::asked("LARP_GI_ULTRA_PROBES") != Some(false))
}

/// The rules of [`GI_ULTRA_PROBES`] and [`GI_ULTRA_LIGHT_PROBES`] for the program whose code has
/// `len` bytes and [`code_key`] `fnv`, if `on`.
fn gi_ultra_rules(len: usize, fnv: u64, on: bool) -> impl Iterator<Item = &'static Code> {
    GI_ULTRA_PROBES.iter().chain(GI_ULTRA_LIGHT_PROBES).filter(move |r| on && r.len == len && r.fnv == fnv)
}

/// The containers ([`hash`]) of the three programs of [`GI_ULTRA_PROBES`] and
/// [`GI_ULTRA_LIGHT_PROBES`], for the log only: the rules go by the code.
const GI_ULTRA_PROGRAMS: [u64; 3] = [0xb538_852f_58c9_9307, 0x39f0_e9ae_b156_a61c, 0x5ed7_7e9e_8f08_4dea];

/// What `LARP_GI_ULTRA_PROBES` does to the program `hash` with the code `code`, for the log: how
/// many stretches of it are replaced (0: its code is not as expected and stays the title's), or
/// `None` for any other program and with the switch off.
pub fn gi_ultra_stretches(hash: u64, code: Option<CodeKey>) -> Option<usize> {
    gi_ultra_stretches_if(gi_ultra_probes(), hash, code)
}

fn gi_ultra_stretches_if(on: bool, hash: u64, code: Option<CodeKey>) -> Option<usize> {
    (on && GI_ULTRA_PROGRAMS.contains(&hash))
        .then(|| code.map_or(0, |(len, fnv)| gi_ultra_rules(len as usize, fnv, on).count()))
}

/// Whether the program with the container hash `hash`, as the log writes it, is one of the three
/// that [`gi_ultra_stretches`] speaks of.
pub fn counts_for_gi_ultra(hash: &str) -> bool {
    gi_ultra_probes() && u64::from_str_radix(hash, 16).is_ok_and(|h| GI_ULTRA_PROGRAMS.contains(&h))
}

/// For tests: the words of [`GI_ULTRA_PROBES`]' longest stretch, behind the end of the program that
/// chooses the probes' places, and those of each rule of [`GI_ULTRA_LIGHT_PROBES`].
#[cfg(test)]
pub(super) fn gi_ultra_words() -> (&'static [u32], Vec<&'static [u32]>) {
    let place = GI_ULTRA_PROBES.iter().max_by_key(|r| r.words.len()).expect("a rule").words;
    (place, GI_ULTRA_LIGHT_PROBES.iter().map(|r| r.words).collect())
}

/// For tests: the words of [`REFLECTION_CACHE`] that go into a program's code at `from`.
#[cfg(test)]
pub(super) fn reflection_cache_words(len: usize, fnv: u64, from: usize) -> &'static [u32] {
    REFLECTION_CACHE.iter().find(|r| (r.len, r.fnv, r.from) == (len, fnv, from)).expect("a rule there").words
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: what [`lds_bytes`] says of any program.
    pub(super) static TEST_LDS_BYTES: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// The two translated writers of the ray-traced local shadows' mask atlas, in the byte layout the
/// seven replacements of that path use: rules only while those are used
/// ([`use_linear_shadow_atlas`]).
const SHADOW_ATLAS: &[Code] = include!("by_hash/shadow_atlas.rs");

static LINEAR_SHADOW_ATLAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the programs of [`SHADOW_ATLAS`] take the replacements' byte layout. Said before any
/// program is translated or keyed; off until then, as with no replacements.
pub fn use_linear_shadow_atlas(on: bool) {
    LINEAR_SHADOW_ATLAS.store(on, std::sync::atomic::Ordering::Release);
}

/// What [`use_linear_shadow_atlas`] was last told.
pub fn linear_shadow_atlas() -> bool {
    LINEAR_SHADOW_ATLAS.load(std::sync::atomic::Ordering::Acquire)
}

/// The heat haze left out ([`heat_haze_left_out`]): its programs take their own "no haze" path.
const HEAT_HAZE: &[Code] = include!("by_hash/heat_haze.rs");

/// Whether `LARP_HEAT_HAZE` is an off word: the programs of [`HEAT_HAZE`], and no other, are
/// translated without the haze.
fn heat_haze_left_out() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| larp_core::switch::asked("LARP_HEAT_HAZE") == Some(false))
}

/// The lamps' contact shadows left out ([`lamp_contact_shadows_left_out`]): the branch past the
/// march through the screen's depth of each `CS_GenerateShadowMasks*` program, taken always.
const LAMP_CONTACT: &[Code] = include!("by_hash/lamp_contact.rs");

/// Whether `LARP_LAMP_CONTACT_SHADOWS` is an off word: the programs of [`LAMP_CONTACT`], and
/// no other, are translated without the march.
fn lamp_contact_shadows_left_out() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| larp_core::switch::asked("LARP_LAMP_CONTACT_SHADOWS") == Some(false))
}

/// The bounced light's history kept where the comparison of surfaces is skipped, as at the
/// setting Low ([`low_light_history`]): see the file.
const LOW_LIGHT_HISTORY: &[Code] = include!("by_hash/low_light_history.rs");

/// Whether the program of [`LOW_LIGHT_HISTORY`] is translated with its rules: on, unless
/// `LARP_LOW_LIGHT_HISTORY` is an off word. No other program depends on it.
fn low_light_history() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::asked("LARP_LOW_LIGHT_HISTORY") != Some(false))
}

/// The rules of [`LOW_LIGHT_HISTORY`] for the program whose code has `len` bytes and
/// [`code_key`] `fnv`, if `on`.
fn low_light_history_rules(len: usize, fnv: u64, on: bool) -> impl Iterator<Item = &'static Code> {
    LOW_LIGHT_HISTORY.iter().filter(move |r| on && r.len == len && r.fnv == fnv)
}

/// The replacement of CS_DefragHeap_ComputeRelocations' scan (0xcc..0x5dc), for the two builds
/// of the program in [`CODE`]: see the comment of the first.
const DEFRAG_SCAN: &[u32] = include!("by_hash/defrag_scan.rs");

const S_NOP: u32 = 0xBF80_0000;

/// The rules of [`CODE`] and [`REFLECTION_CACHE`] for a program's GFX10 code as stored, on this
/// host, in the table's order: a program may have several, each a stretch of its own.
fn code_rules(code: &[u8]) -> impl Iterator<Item = &'static Code> {
    code_rules_for_key(code.len(), code_key(code))
}

/// [`code_rules`] of a program whose code has `len` bytes and [`code_key`] `fnv`.
fn code_rules_for_key(len: usize, fnv: u64) -> impl Iterator<Item = &'static Code> {
    code_rules_with(len, fnv, linear_shadow_atlas(), lamp_contact_shadows_left_out(), heat_haze_left_out())
        .chain(low_light_history_rules(len, fnv, low_light_history()))
        .chain(gi_ultra_rules(len, fnv, gi_ultra_probes()))
}

/// [`code_rules_for_key`], with those of [`SHADOW_ATLAS`] if `linear_atlas`, those of
/// [`LAMP_CONTACT`] if `no_contact` and those of [`HEAT_HAZE`] if `no_haze`. The three are
/// independent: the atlas follows the loaded replacements, the others their own switches.
fn code_rules_with(
    len: usize,
    fnv: u64,
    linear_atlas: bool,
    no_contact: bool,
    no_haze: bool,
) -> impl Iterator<Item = &'static Code> {
    let wave32 = super::host_uses_wave32();
    CODE.iter()
        .chain(REFLECTION_CACHE)
        .chain(if linear_atlas { SHADOW_ATLAS } else { &[] })
        .chain(if no_contact { LAMP_CONTACT } else { &[] })
        .chain(if no_haze { HEAT_HAZE } else { &[] })
        .filter(move |r| r.every_host || wave32)
        .filter(move |r| r.len == len && r.fnv == fnv)
}

/// `code` (a program's GFX10 code as stored) with what [`CODE`] replaces in that program on
/// this host. A stretch may lie right behind the code's end: the code grows by it.
pub(crate) fn replace_code(code: &mut Vec<u8>) {
    let rules: Vec<&Code> = code_rules(code).collect();
    for rule in rules {
        put(code, rule);
    }
}

/// `code` with the stretch of `rule` replaced, or added behind its end.
fn put(code: &mut Vec<u8>, rule: &Code) {
    if rule.to > code.len() {
        code.resize(rule.to, 0);
    }
    let words = rule.words.iter().copied().chain(std::iter::repeat(S_NOP));
    for (at, word) in (rule.from..rule.to).step_by(4).zip(words) {
        code[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
}

/// (code length, [`code_key`]): the programs that number the dwords of a pixel's ray record as
/// `uint(3.0 * index)` and are given `3 * uint(index)`: see the file.
const WHOLE_RECORDS: &[(usize, u64)] = include!("by_hash/whole_records.rs");

/// Whether the program of `code` (its GFX10 code as stored) is one of [`WHOLE_RECORDS`].
pub(super) fn whole_records(code: &[u8]) -> bool {
    #[cfg(test)]
    if TEST_WHOLE_RECORDS.get() {
        return true;
    }
    WHOLE_RECORDS.iter().any(|&(len, _)| len == code.len()) && WHOLE_RECORDS.contains(&(code.len(), code_key(code)))
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: [`whole_records`] of any program.
    pub(super) static TEST_WHOLE_RECORDS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The FNV-1a (64-bit) of a program's code as stored: with the code's length, the key of a
/// [`Code`] rule.
pub fn code_key(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Whether `code` matches any entry in [`CODE`], [`REFLECTION_CACHE`], [`SHADOW_ATLAS`],
/// [`LAMP_CONTACT`] or [`HEAT_HAZE`] (on either wave width, whether the switches are off or not).
pub fn has_code_rule(code: Option<CodeKey>) -> bool {
    let Some((len, fnv)) = code else { return false };
    // (its code stays, but the digest of its key is not the empty one)
    if LAMP_SHADOW_FENCE.contains(&(len as usize, fnv)) {
        return true;
    }
    CODE.iter()
        .chain(REFLECTION_CACHE)
        .chain(SHADOW_ATLAS)
        .chain(LAMP_CONTACT)
        .chain(HEAT_HAZE)
        .chain(LOW_LIGHT_HISTORY)
        .chain(GI_ULTRA_PROBES)
        .chain(GI_ULTRA_LIGHT_PROBES)
        .any(|r| r.len == len as usize && r.fnv == fnv)
        || WHOLE_RECORDS.contains(&(len as usize, fnv))
}

/// What is overridden for one program. The default overrides nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Rules {
    /// `ds_swizzle_b32` gives 0 for a source lane outside EXEC, as the ISA has it (the
    /// instruction reads `thread_valid[j] ? data[j] : 0`), where every lane of the wave walks
    /// the code and EXEC is each lane's guard. Without the rule a swizzle reads whatever the
    /// source lane's register holds.
    pub swizzle_exec: bool,
    /// Registers whose values coming into a join over one of its edges the console never
    /// reads ([`Unread`]): the lowering takes those edges for dead (`Lower::live_edges`), so a
    /// value without a host form there stops nothing. The entry's comment says why no lane
    /// that comes that way reads them.
    pub unread: &'static [Unread],
}

/// Registers no lane carries to a read over one edge into a join: the join's and the
/// predecessor's block, each by the offset of its first instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unread {
    pub join: usize,
    pub from: usize,
    pub regs: &'static [Reg],
}

/// (code hash, the saved container and the program's name, what is overridden).
const TABLE: &[(u64, &str, Rules)] = include!("by_hash/rules.rs");

/// The key of the program in `c`: see the module notes. None without a `DXIL` part.
fn key(c: &Container) -> Option<u64> {
    let code = c.part(FourCC::DXIL)?.data;
    let hash = blake3::hash(code);
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash.as_bytes()[..8]);
    Some(u64::from_be_bytes(first))
}

/// The rules of the program in `c`.
pub(super) fn rules(c: &Container) -> Rules {
    let Some(key) = key(c) else {
        return Rules::default();
    };
    let Some(row) = TABLE.iter().find(|row| row.0 == key) else {
        return Rules::default();
    };
    row.2
}

thread_local! {
    /// The rules of the program being emitted on this thread ([`enter`]).
    static CURRENT: std::cell::Cell<Rules> =
        const { std::cell::Cell::new(Rules { swizzle_exec: false, unread: &[] }) };
}

/// Restores the rules that held before [`enter`] when dropped.
pub(super) struct Entered(Rules);

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}

/// Makes `rules` the current ones on this thread until the result is dropped: the lowering
/// reads them ([`current`]) for every form of the program it tries.
pub(super) fn enter(rules: Rules) -> Entered {
    Entered(CURRENT.replace(rules))
}

/// The rules of the program being emitted on this thread; none outside [`enter`].
pub(super) fn current() -> Rules {
    CURRENT.get()
}

thread_local! {
    /// The hash of the program being emitted on this thread ([`enter_hash`]).
    static HASH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Restores the hash that held before [`enter_hash`] when dropped.
pub(super) struct EnteredHash(u64);

impl Drop for EnteredHash {
    fn drop(&mut self) {
        HASH.set(self.0);
    }
}

/// Makes `hash` ([`hash`]) the current program's on this thread until the result is dropped.
pub(super) fn enter_hash(hash: u64) -> EnteredHash {
    EnteredHash(HASH.replace(hash))
}

/// The hash of the program being emitted on this thread; 0 outside [`enter_hash`].
pub(super) fn current_hash() -> u64 {
    HASH.get()
}

/// Multi-wave descriptor joins and their cache tag must apply to the same programs.
/// Adapted from cuddlyblanket/larp-frontier (61211a18, 9140499a), GPL-3.0-or-later.
pub(super) fn wide_joins_any_group(hash: u64) -> bool {
    const PROGRAMS: [u64; 3] = [
        0x5451_38fd_b1d9_4e1b,
        0x8cb2_7ccf_2d50_c606,
        0xc309_eb1b_2234_e63c,
    ];
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    PROGRAMS.contains(&hash)
        && *ON.get_or_init(|| larp_core::switch::exact_on("LARP_WIDE_JOINS_ANY_GROUP", "1"))
}

/// For tests: the words of [`LOW_LIGHT_HISTORY`] by the offset they lie at.
#[cfg(test)]
pub(super) fn low_light_history_words() -> impl Iterator<Item = (usize, &'static [u32])> {
    LOW_LIGHT_HISTORY.iter().map(|r| (r.from, r.words))
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: treat the program being emitted as having [`Rule::NoLdsFence`].
    pub(super) static TEST_NO_LDS_FENCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the program currently being emitted on this thread has [`Rule::NoLdsFence`].
pub(super) fn current_no_lds_fence() -> bool {
    #[cfg(test)]
    if TEST_NO_LDS_FENCE.get() {
        return true;
    }
    rule_of(current_hash()) == Some(Rule::NoLdsFence)
}

/// What is done differently for a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: the program as it is, with the per-lane branches around its cross-lane
    /// code taken by the whole console wave (`widen` in the parent module) and the two host
    /// waves exchanging through group memory – before the forms that leave skips out and
    /// before any approximate form. For a program whose wave is its unit of work (a tile, a probe):
    /// each half-wave on its own would compute half-tile results.
    WaveWide,
    /// A console wave64 compute program on a host of 32-lane waves: before any other form
    /// for such a host, the program as the console runs it with every thread carrying two
    /// console lanes (`lane_pairs` in the parent module). A host wave then is a whole console
    /// wave and gives the wave-wide values itself: no group barrier between host waves, and
    /// no group memory but the dword the host waves count themselves with, or in a group of
    /// one console wave the program's own. The entry's comment names the wave-wide
    /// values and why each half-wave's own would be wrong.
    LanePairs,
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: before any approximate form, the program as the console runs it. The
    /// per-lane branches around its wave-wide values are taken by the whole console wave
    /// (`widen` in the parent module, on the program with every skip left in), and the two
    /// host waves exchange those values through group memory. The entry's comment names the
    /// wave-wide values and why each half-wave's own would be wrong.
    ///
    /// Unlike [`Rule::WaveWide`] it is tried after the exact forms, with the resources
    /// (waterfall proofs) tracked on the per-lane form of the program and with the lowering's
    /// rules for console branches (`lower::with_console_branches`: lane loops kept whole in
    /// their regions, values made of scalars read without an exchange).
    ConsoleBranches,
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: the program as it is, with the per-lane branches around its cross-lane
    /// code taken by the whole console wave (`widen` in the parent module) and the two host
    /// waves exchanging through group memory – before the forms that leave skips out and
    /// before any approximate form – and its first-lane reads of values made of scalars alone
    /// given as what each thread's scalars make (`lower::with_made`, `made`), with no
    /// exchange. For a program whose wave is its unit of work: each half-wave on its own would
    /// compute half-wave results.
    ///
    /// Not `emit`'s own wave-wide form, which starts from the program with its skips left
    /// out: there a wave with no lane in EXEC walks into loops the console never enters with
    /// EXEC empty, and a loop left by a VCC test (`s_cbranch_vccz` back while no lane's compare
    /// holds) never ends, since no lane's compare can hold. It runs to the iteration limit
    /// with every group barrier inside it, which is what stood on the card in four runs
    /// (`ptfx_CS_lightAtlas_Sprite`, 0x3898..0x612c, entered with the skip at 0x377c gone).
    WaveWideMade,
    /// A console wave64 compute program on a host of 32-lane waves whose only wave-wide values
    /// are the allocation idiom's (`lower::wave_local` proves it, or the rule does nothing):
    /// before any other form, each host wave as a wave of its own (`lower::with_local_waves`).
    /// Each host wave counts its own lanes and reserves its own slots with its own atomic add:
    /// no group barrier and no group memory but the dword the host waves count themselves with.
    /// For a program whose first form translates, with the two host waves exchanging lane masks
    /// and the reservation's base through group memory, and loses one host wave's slots on a
    /// host: the entry's comment says what was seen.
    LocalWaves,
    /// A console wave64 compute program of the allocation idiom whose thread group is one
    /// console wave, on a host of 32-lane waves: before any other form, the program as the
    /// console runs it with every thread carrying two console lanes (`lane_pairs` in the parent
    /// module). The one host wave is the whole console wave, and its first lane reserves the
    /// slots of all 64 lanes with the console's one atomic add. Where the pairing does not
    /// take the program, the rule is [`Rule::LocalWaves`]. For a program that loses slots on a
    /// host with each host wave reserving its own as well: the entry's comment says what was
    /// seen.
    PairsOrLocalWaves,
    /// A compute program whose unsplit wave must not emit [`super::lower::lds_wave_fence_on`]
    /// shared-memory fences before its LDS accesses: an emergency per-hash kill-switch.
    NoLdsFence,
}

const WHOLE: &[(u64, Rule)] = include!("by_hash/whole.rs");

/// Programs whose LDS reads stay inside the group's memory in the lanes outside EXEC
/// (`lower::with_idle_lds_reads`). Each of them runs on a host of 32-lane waves in a form that
/// leaves skips or early-outs out, so that every lane walks to the group barriers its LDS
/// accesses need; the lanes the console keeps out of a region then stand at its `ds_read`s
/// with whatever their address registers last held (the places of each program with its
/// entries).
// The same holds for every program that reads LDS under a guard; the rule is by hash only so
// that the other programs' translations stay as they are.
const IDLE_LDS_READS: &[u64] = include!("by_hash/idle_lds_reads.rs");

pub(super) fn idle_lds_reads_of(h: u64) -> bool {
    IDLE_LDS_READS.contains(&h)
}

/// Programs that are one console wave per group and keep wave-uniform data in VGPRs: the
/// lowering asks [`super::alike`] what every lane of the console wave holds alike and which
/// blocks the wave reaches together, instead of the plainer `lower::lane_uniform` and
/// `lower::all_lane_blocks`. A first-lane read of a value alike in every lane is then the
/// lane's own value (no exchange), and a branch on such values is one the wave takes
/// together (the two host waves can meet behind it).
const ALIKE: &[u64] = include!("by_hash/alike.rs");

/// Programs whose LDS is read and written in one lane-branch region that only lanes of one
/// half of the console wave enter (`lower::lds_meetings` with the lane's number): one host wave
/// holds all of them, and the halves meet before and after the region.
const HALF_WAVE_LDS: &[u64] = include!("by_hash/half_wave_lds.rs");

/// Programs whose lane reads (`v_readlane_b32` at a lane of the other host wave, in a block
/// every lane runs) that stand together in one block share their two group barriers, one LDS
/// dword each (`Lower::lane_reads`).
const BATCHED_LANE_READS: &[u64] = include!("by_hash/batched_lane_reads.rs");

/// Programs that load a 4-dword buffer view from their table only to read its record count
/// (dword 2) as a number, and use the view for nothing else (`Lower::descriptor_data`): the
/// count is the host view's size over the stride of the program's used-resource entry, as for
/// a view an instruction uses.
const COUNTED_VIEWS: &[u64] = include!("by_hash/counted_views.rs");

/// Programs whose immediate sampler is one of two constants by the branch the wave took
/// (`Lower::chosen_samplers`): each constant gets a static sampler of its own, the sample is made
/// with each at the same place and coordinates, and each channel is taken from the sample of the
/// edge the wave came into the join by. The host has no sampler handle that control flow picks
/// (neither a phi nor a select of handles), so the program does not translate otherwise. What
/// the console code does, and the places of each program: with the entries.
const CHOSEN_SAMPLERS: &[u64] = include!("by_hash/chosen_samplers.rs");

/// Programs of several console waves per group, on a host of 32-lane waves, whose LDS needs no
/// barrier beyond the console's own when each host wave runs as a wave of its own (local waves,
/// `lower::with_local_waves`): between two of the console's `s_barrier`s, every LDS dword that
/// one lane writes and another lane reads is touched only by atomics, or by one lane alone. The
/// two host waves of a console wave then keep every order the program relies on without the
/// group barriers a console wave split in two otherwise gets before its LDS accesses
/// (`lower::lds_meetings`), and the wave-wide values are the allocation idiom's, whose
/// reservation may be an atomic add on a counter in LDS (`lower::wave_local`), shared by the
/// whole group as a buffer counter is by every group. These programs' local waves reserve no
/// exchange dwords. (The host waves' own count, `wave_base`, keeps its barrier in the prologue.)
///
/// The number is the LDS the program's own arrays take, in dwords (the console allocates in
/// 512-byte steps): the dword the host waves count themselves with (`wave_base`) goes after it,
/// inside the 32 KiB a host group may have. Every form of the program gets its LDS cut to that
/// number, so the program must not reach past it: say in the entry what bounds its addresses.
const OWN_BARRIERS: &[(u64, u32)] = include!("by_hash/own_barriers.rs");

/// Pixel programs whose unordered views are all rasterizer ordered on the console (its
/// primitive-ordered section, which waits for the earlier overlapping waves before it reads
/// and writes them): every UAV handle of the program is declared rasterizer ordered
/// (`Shader::heap_handle`). What in the console code shows which views the section orders:
/// with the entries.
const ORDERED_VIEWS: &[u64] = include!("by_hash/ordered_views.rs");

/// Compute programs whose LDS atomic adds (`ds_add_u32`, `ds_add_rtn_u32`) are emitted as a
/// compare-exchange loop on the dword (`lower::Lower::lds_exchanged_add`) instead of an
/// `atomicrmw add`: the same value stored, the same old value returned, for a host driver that
/// refuses the pipeline of the program with the atomic add. What the program adds and what
/// the driver refuses: with the entries.
const EXCHANGED_ADDS: &[u64] = include!("by_hash/exchanged_adds.rs");

/// Compute programs in which many lanes of a wave add to the same few dwords of a buffer and do
/// not take the old value: where `lower::summed_adds` is on, one lane adds the sum for all that
/// have its dword (`lower::Lower::one_add`). The memory ends up the same. What each program
/// counts: with the entries.
const SUMMED_ADDS: &[u64] = include!("by_hash/summed_adds.rs");

/// Programs whose scalar buffer reads (`s_buffer_load_dword*`) of a table's SRV at an offset
/// the code computes must stop at the title's view (`Lower::smem`): each such entry is taken
/// as a slot alone (`HostShader::slot_views`), so the host binds a raw view with the title's
/// bounds and D3D12 gives zero past it, as the console's range check does. Elsewhere the
/// entry may be served from the whole-heap view (`BYTES_IN_HEAP`), which keeps the view's
/// start but not its end. What the program reads past its view: with the entries.
const BOUNDED_SCALAR_READS: &[u64] = include!("by_hash/bounded_scalar_reads.rs");

/// Programs that sample a cube array by the console's 2D array dimension, with the byte offset of
/// that `image_sample_lz`. The console's image instructions have one dimension for both: such a
/// read names the texel by a cube's face coordinates and, as its layer, the face plus 8 times the
/// cube (`lower`, `array_kind`). The host's sampler takes a direction and a cube, and gets
/// nothing from a view of another kind. What each reads: with the entries.
const CUBE_ARRAYS: &[(u64, usize)] = include!("by_hash/cube_arrays.rs");

/// Programs whose point samples through an immediate sampler that rounds (truncation bit clear)
/// move their coordinates up by 1/512 of a texel, half the 1/256 grid read back on PC RDNA2 (the
/// console's own is not measured), so the host reads the texel that grid rounds to at an edge
/// (`lower`, `point_rounds`), on every host; on NVIDIA all compute programs do
/// (`lower`, `round_point_samples`). Each entry's comment says which samples read at texel edges
/// and what reading the texel before them breaks.
const ROUNDED_POINT_SAMPLES: &[u64] = include!("by_hash/rounded_point_samples.rs");

/// Programs that go as many rounds of a loop as the place of a number's lowest set bit says, and
/// do not look first whether it has one: of 0 the console's `s_ff1_i32_b32` gives -1, which as a
/// count is 4,294,967,295 rounds. In these it is 0 (`lower`). Which programs: with the entries.
const ROUNDS_OF_NOTHING: &[u64] = include!("by_hash/rounds_of_nothing.rs");

/// Programs in which the iteration limit of a loop closed by jumps sends a lane on behind the loop
/// (`lower`, `ways_out`), not out of the program: CS_DepthProcessingHBO and CS_DepthProcessing, its
/// build without the HBO part. Each lane looks for the shadow cascade its pixel lies in and leaves
/// that loop in its own round. Behind the loop the
/// wave's lanes work out the nearest and farthest depth of a tile together, and the group meets at
/// barriers. A limit that ends the program is a second way out, and the two ways meet only at the
/// program's end. A driver then need not bring the lanes together behind the loop: on an RTX 3070 Ti
/// two or four of 32 met there, and all 32 with the limit at the loop's own way out. That such a
/// loop is what parts them is the find of the Hustler AMD contributors (GPL-3.0-or-later).
/// An off word in `LARP_LOOP_FOLD` leaves the limit where it was.
const STOP_LEAVES_LOOP: &[u64] = &[0x2f03_a2df_1050_3cef, 0x6298_cb5b_feb3_8e94];

/// (code length, [`code_key`]): programs whose accesses to group memory are each behind a fence
/// of it (`lower::Fixed::lds_fence`) on every card, as `lower::lds_wave_fence_on` has it for all
/// programs on some. One lane hands the others a value there with no `s_barrier`, which the
/// lanes of a console wave, run in step, do not need; a host's compiler may take the read first.
/// Which programs: with the entries.
const LAMP_SHADOW_FENCE: &[(usize, u64)] = include!("by_hash/lamp_shadow_fence.rs");

/// Whether the program of `code` (its GFX10 code as stored) is one of [`LAMP_SHADOW_FENCE`].
pub(super) fn fences_group_memory(code: &[u8]) -> bool {
    #[cfg(test)]
    if TEST_FENCES_GROUP_MEMORY.get() {
        return true;
    }
    LAMP_SHADOW_FENCE.iter().any(|&(len, _)| len == code.len())
        && LAMP_SHADOW_FENCE.contains(&(code.len(), code_key(code)))
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: [`fences_group_memory`] of any program.
    pub(super) static TEST_FENCES_GROUP_MEMORY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Programs whose LDS meetings (`lower::lds_meetings`: a console wave run as two host waves) also
/// fence the writes to buffers (`Lower::meeting_mode`). They pass a value through LDS that says
/// what may be read from buffers other threads wrote before it; the console orders the two with
/// waits that have no host form of their own. They also get one meeting more, before the counts
/// of a batch are replaced (`bitcode::opt::closing_count`). Which programs: with the entries.
const FENCED_MEETINGS: &[u64] = include!("by_hash/fenced_meetings.rs");

/// A limit a program keeps by one compare (true: within it), so that whatever is over it is left
/// out: the compare is taken as true, and the compares behind it have fixed results for what it
/// was false for. Each by the byte offset of its vector compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LiftedLimit {
    pub limit: usize,
    pub over: &'static [(usize, bool)],
}

/// Programs whose limit is lifted (`lower::Lower::lift_limit`). What each leaves out, and what the
/// fixed results do with it: with the entries.
const LIFTED_LIMITS: &[(u64, LiftedLimit)] = include!("by_hash/lifted_limits.rs");

/// Programs whose tables' buffer views are read through the tables' lists whatever
/// `LARP_PROMOTE_SRVS` asks (`lower::Lower::plan_promoted`): the two compute programs of the
/// sun's tile classification (its depth pass and the classifier). With table views bound
/// through root parameters they left black 16x16 tiles in sunlight on NVIDIA, AMD and Intel
/// hosts alike in a fork that binds them so, by a cause not found; nothing here has shown
/// that a root shader resource view alone does not.
const PLAIN_BINDINGS: [u64; 2] = [0x2f03_a2df_1050_3cef, 0x9991_e29f_eaa2_6e3e];

/// Whether the program with hash `h` is one of [`PLAIN_BINDINGS`].
pub(super) fn plain_bindings(h: u64) -> bool {
    PLAIN_BINDINGS.contains(&h)
}

/// Programs whose tables' buffer views are read through the tables' lists where
/// `LARP_PROMOTE_SRVS` is on (`lower::PromoteSrvs::ScreenBounded`), because they are no faster
/// for root views: a compute program that took 0.31 ms a frame in place of 0.21 ms with its
/// table views bound through root parameters, in a fork that binds them so (an RTX 4090 at
/// 4K). The switch's word `all` binds its views too, so that it can be measured here.
const NO_FASTER_PROMOTED: [u64; 1] = [0x915e_d81e_a580_a276];

/// Whether the program with hash `h` is one of [`NO_FASTER_PROMOTED`].
pub(super) fn no_faster_promoted(h: u64) -> bool {
    NO_FASTER_PROMOTED.contains(&h)
}

/// The lowering details switched on for one program. The default switches nothing on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Lowering {
    /// [`ALIKE`].
    pub alike: bool,
    /// [`HALF_WAVE_LDS`].
    pub halves: bool,
    /// [`BATCHED_LANE_READS`].
    pub batch: bool,
    /// [`COUNTED_VIEWS`].
    pub counted: bool,
    /// [`CHOSEN_SAMPLERS`].
    pub chosen_samplers: bool,
    /// [`OWN_BARRIERS`]: the dwords of LDS the program's own arrays take.
    pub own_barriers: Option<u32>,
    /// [`ORDERED_VIEWS`].
    pub ordered_views: bool,
    /// [`EXCHANGED_ADDS`].
    pub exchanged_adds: bool,
    /// [`SUMMED_ADDS`], where `lower::summed_adds` is on.
    pub summed_adds: bool,
    /// [`CUBE_ARRAYS`]: the offset of the sample.
    pub cube_array: Option<usize>,
    /// [`BOUNDED_SCALAR_READS`].
    pub bounded_scalar_reads: bool,
    /// [`ROUNDED_POINT_SAMPLES`].
    pub rounded_points: bool,
    /// [`FENCED_MEETINGS`].
    pub fenced_meetings: bool,
    /// [`ROUNDS_OF_NOTHING`].
    pub rounds_of_nothing: bool,
    /// [`STOP_LEAVES_LOOP`], unless `LARP_LOOP_FOLD` is off.
    pub stop_leaves_loop: bool,
    /// Table view containing a scalar unsigned UAV: user-data index and table dword,
    /// disabled only by an explicit `LARP_CLASSIFIER_UINT=0`.
    pub uint_buffer: Option<(u8, u32)>,
    /// Table view containing an unsigned image UAV accessed as bitcast floats:
    /// user-data index and table dword.
    pub uint_image: Option<(u8, u32)>,
    /// [`LIFTED_LIMITS`].
    pub lifted_limit: Option<LiftedLimit>,
}

#[cfg(test)]
thread_local! {
    /// What [`lowering_of`] gives every program on this thread instead ([`set_test_lowering`]).
    static TEST_LOWERING: std::cell::Cell<Option<Lowering>> = const { std::cell::Cell::new(None) };
}

/// Makes [`lowering_of`] give `l` for every program on this thread (None: by hash again); returns
/// what held before.
#[cfg(test)]
pub(super) fn set_test_lowering(l: Option<Lowering>) -> Option<Lowering> {
    TEST_LOWERING.replace(l)
}

fn classifier_uint_from(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_CLASSIFIER_UINT", value).unwrap_or(true)
}

fn classifier_uint() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| classifier_uint_from(std::env::var_os("LARP_CLASSIFIER_UINT").as_deref()))
}

pub(super) fn lowering_of(h: u64) -> Lowering {
    #[cfg(test)]
    if let Some(l) = TEST_LOWERING.get() {
        return l;
    }
    lowering_of_with_classifier_uint(h, classifier_uint())
}

fn lowering_of_with_classifier_uint(h: u64, classifier_uint: bool) -> Lowering {
    Lowering {
        alike: ALIKE.contains(&h),
        halves: HALF_WAVE_LDS.contains(&h),
        batch: BATCHED_LANE_READS.contains(&h),
        counted: COUNTED_VIEWS.contains(&h),
        chosen_samplers: CHOSEN_SAMPLERS.contains(&h),
        own_barriers: OWN_BARRIERS.iter().find(|e| e.0 == h).map(|e| e.1),
        ordered_views: ORDERED_VIEWS.contains(&h),
        exchanged_adds: EXCHANGED_ADDS.contains(&h),
        summed_adds: SUMMED_ADDS.contains(&h) && super::lower::summed_adds(),
        cube_array: CUBE_ARRAYS.iter().find(|e| e.0 == h).map(|e| e.1),
        bounded_scalar_reads: BOUNDED_SCALAR_READS.contains(&h),
        rounded_points: ROUNDED_POINT_SAMPLES.contains(&h),
        fenced_meetings: FENCED_MEETINGS.contains(&h),
        rounds_of_nothing: ROUNDS_OF_NOTHING.contains(&h),
        stop_leaves_loop: STOP_LEAVES_LOOP.contains(&h) && super::loop_fold() != super::LoopFold::Off,
        // Keep the classifiers' packed tile flags in R32_UINT as main does; allow an
        // explicit diagnostic opt-out for the reported but unverified tiled-shadow regression.
        uint_buffer: (classifier_uint
            && matches!(
                h,
                0x9991e29feaa26e3e | 0x67353810417f6c19 | 0x4e9b58cc637d9272
            ))
        .then_some((4, 480)),
        // Water polygon clipping LUT baker accesses its R32_UINT atomic working
        // texture through bitcast float stores/loads (asuint(1.0f) reset and
        // asfloat() blit), which cannot be distinguished from float views by ISA.
        uint_image: match h {
            0x6daa342503914b24 => Some((4, 0)),
            0x2dc300328b06cea3 => Some((4, 8)),
            _ => None,
        },
        lifted_limit: LIFTED_LIMITS.iter().find(|e| e.0 == h).map(|e| e.1),
    }
}

thread_local! {
    /// The lowering details of the program being emitted on this thread ([`enter_lowering`]).
    static LOWERING: std::cell::Cell<Lowering> =
        const { std::cell::Cell::new(Lowering {
            alike: false,
            halves: false,
            batch: false,
            counted: false,
            chosen_samplers: false,
            own_barriers: None,
            ordered_views: false,
            exchanged_adds: false,
            summed_adds: false,
            cube_array: None,
            bounded_scalar_reads: false,
            rounded_points: false,
            fenced_meetings: false,
            rounds_of_nothing: false,
            stop_leaves_loop: false,
            uint_buffer: None,
            uint_image: None,
            lifted_limit: None,
        }) };
}

/// Restores the details that held before [`enter_lowering`] when dropped.
pub(super) struct EnteredLowering(Lowering);

impl Drop for EnteredLowering {
    fn drop(&mut self) {
        LOWERING.set(self.0);
    }
}

/// Makes `l` the current details on this thread until the result is dropped: the lowering
/// reads them ([`current_lowering`]) for every form of the program it tries.
pub(super) fn enter_lowering(l: Lowering) -> EnteredLowering {
    EnteredLowering(LOWERING.replace(l))
}

/// The lowering details of the program being emitted on this thread; none outside
/// [`enter_lowering`].
pub(super) fn current_lowering() -> Lowering {
    LOWERING.get()
}

/// Programs whose stripped forms (`ir::without_early_outs`, `ir::without_skips`, alone or under
/// the wave-wide branches) keep each `s_cbranch_execz` they leave out as a mark, and keep a wave
/// that has no lane left there from what the console does not run behind it (`ir::gone_on`,
/// `lower::Lower::gone`): at an early-out it ends; behind a skip it loads and stores nothing and
/// leaves every loop at its next test. What in the console code asks for it: with the entries.
///
/// Keyed by hash so that no other program reaches the code: CS_ClusterLightsWorldSpace
/// (d3e5b737ea7cc150), whose APPROXIMATE local-waves form also leaves early-outs out, chose
/// another form with it and stays as it was.
pub(super) const STRIPPED_GONE: &[u64] = include!("by_hash/stripped_gone.rs");

pub(super) fn stripped_gone_of(h: u64) -> bool {
    STRIPPED_GONE.contains(&h)
}

/// The hash `c` is known by, as a number (its 16 hex digits).
pub(super) fn hash(c: &Container) -> u64 {
    let h = blake3::hash(c.raw);
    u64::from_be_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"))
}

pub(super) fn rule_of(h: u64) -> Option<Rule> {
    rule_for_host(h, super::host_nvidia(), super::lower::light_forms())
}

/// The programs whose rule `LARP_LIGHT_WAVE_FORMS=1` leaves out
/// (`super::lower::light_forms`): the ones Intel's compiler for Arc A-series cards was
/// seen to work on for minutes, or to spill in, under their exact form, and two whose
/// rule made them larger still (one to twice the size, one with 83 barriers for 3). The other
/// programs of [`WHOLE`] keep their rule, `CS_ShadowRenderTiledMiscCB`
/// (804b342cb4b9d1e9) too: without lane pairs its shadows are 16 x 16-pixel steps.
pub(super) fn light_on_asking(h: u64) -> bool {
    matches!(
        h,
        0xa53a_7977_fe76_2268 // CS_IrradianceCache_Shade
            | 0xbe14_e72d_8636_2031 // CS_IrradianceCache_ShadeSecondary
            | 0x6f22_5b64_1c5b_0708 // TV_Tiled_LocalLights
            | 0x65de_113e_23fa_4fdd // CS_ShadowRenderTiled* from here on
            | 0x466e_c41d_3f9d_24c0
            | 0x56f3_bf2d_9388_e5a7
            | 0x31d7_0320_7b51_549a
            | 0x240c_b516_c1af_0bc3
            | 0x1d44_a723_bdeb_bf27
            | 0xb4b0_4272_3270_7598
            | 0xabd7_a221_0689_8c66
            | 0xab54_55fc_6abb_804f
            | 0xd7db_5773_1ada_919b
            | 0x2620_6188_6907_2a85 // CS_RTConstantCostShadowsTileClassificationNormalCones
            | 0xeb9a_057a_81d1_8c42 // CS_TraceShadowRays_ScreenSpaceOnlyFullRes
    )
}

fn rule_for_host(h: u64, nvidia: bool, light: bool) -> Option<Rule> {
    if light && light_on_asking(h) {
        return None;
    }
    // CS_ShadowRenderTiledCascadesAlphaCB chooses a filter for the whole console wave.
    // On NVIDIA keep both halves in that decision when targeting 32-lane waves.
    if h == 0x922e_1d0e_e1e1_9a85 && nvidia {
        return Some(Rule::LanePairs);
    }
    WHOLE.iter().find(|e| e.0 == h).map(|e| e.1)
}

/// [`rules_for`] of a program no table names.
pub const NO_RULES: [u8; 32] = [0; 32];

fn scoped_digest(cell: &'static std::sync::OnceLock<[u8; 32]>, text: &'static str) -> &'static [u8; 32] {
    cell.get_or_init(|| *blake3::hash(text.as_bytes()).as_bytes())
}

fn scoped_rayquery_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, crate::SCOPED_RAYQUERY)
}

pub(super) fn scoped_alike_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, crate::SCOPED_ALIKE)
}

fn scoped_own_bits_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, crate::SCOPED_OWN_BITS)
}

fn scoped_sites_plan_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, crate::SCOPED_SITES_PLAN)
}

fn scoped_pairs_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, crate::SCOPED_PAIRS)
}

fn scoped_intersect_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, crate::SCOPED_INTERSECT)
}

fn scoped_perm_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, crate::SCOPED_PERM)
}

fn scoped_counted_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, crate::SCOPED_COUNTED)
}

pub(super) fn tag13_gate(program: &crate::native::NativeProgram, host_wave32: bool) -> bool {
    host_wave32
        && program.wave64
        && matches!(
            program.io,
            crate::native::StageIo::Cs(cs) if cs.threads.iter().product::<u32>() > 32
        )
}

/// The rules by hash and optional subsystem sources that apply to `container`,
/// as one digest (tags 1–7 for rules/tables, 40 for wide descriptor joins, 41 for no depth of field, 42 for kills by depth, 48 for the check of the rays of `sites`, and tags 11–17 for scoped
/// subsystems: `rayquery.rs` + `sites/plan.rs` for `sites`, `alike.rs` for
/// `ALIKE`, `own_bits.rs` for wave64 CS > 32 threads on wave32 hosts,
/// `bitcode/pairs.rs` for `Rule::LanePairs` and `Rule::PairsOrLocalWaves` on wave64 CS targeting wave32 and
/// for a one-wave wave64 CS with a loop or multiple returning LDS counter atomics there,
/// `intersect.rs` for BVH ops, `lower/perm.rs` for `v_perm_b32`/`v_movrel*`,
/// and `counted.rs` for backward branches); [`NO_RULES`] when none applies.
pub fn rules_for(container: &[u8]) -> [u8; 32] {
    let Ok(c) = Container::parse(container) else {
        return NO_RULES;
    };
    let h = hash(&c);
    let (code, facts) = program_code_and_facts(&c);
    rules_for_with_code(&c, h, code, facts)
}

/// Extracts `(code_key, ProgramFacts)` of the native program in `c`, matching [`rules_for`].
pub(crate) fn program_code_and_facts(c: &Container) -> (Option<CodeKey>, ProgramFacts) {
    let program = super::translated_program(c).ok();
    let code = program
        .as_ref()
        .and_then(|p| Some((u32::try_from(p.code.len()).ok()?, code_key(&p.code))));
    (code, ProgramFacts::of(program.as_ref()))
}

/// [`rules_digest`] on this host. `may_retry_wave32`: the host's widest waves are 64 lanes
/// and it runs waves of 32 too (AMD RDNA), so `translate` may translate a program once more
/// with the forms for 32 lanes (`lower::with_forced_wave32`). The rules and scoped sources
/// that retry runs through (the 32-lane CODE rules, `own_bits.rs`, `bitcode/pairs.rs`) are
/// then in the digest as well, or an edit to them alone would serve the retried programs a
/// translation made before it. The digest is the host's own wherever the two agree.
#[cfg(test)]
fn host_rules_digest(
    h: u64,
    program: Option<&crate::native::NativeProgram>,
    r: Rules,
    may_retry_wave32: bool,
) -> [u8; 32] {
    let code = program.and_then(|p| Some((u32::try_from(p.code.len()).ok()?, code_key(&p.code))));
    cached_rules_digest(h, code, ProgramFacts::of(program), r, may_retry_wave32)
}

fn cached_rules_digest(
    h: u64,
    code: Option<CodeKey>,
    facts: ProgramFacts,
    r: Rules,
    may_retry_wave32: bool,
) -> [u8; 32] {
    let digest = |host_wave32| rules_digest_with_scoped(
        h, code, facts, r, host_wave32,
        scoped_rayquery_digest(), scoped_sites_plan_digest(), scoped_alike_digest(),
        scoped_own_bits_digest(), scoped_pairs_digest(), scoped_intersect_digest(),
        scoped_perm_digest(), scoped_counted_digest(),
        #[cfg(test)]
        None,
    );
    let own = digest(super::host_uses_wave32());
    if !may_retry_wave32 {
        return own;
    }
    let forced = super::lower::with_forced_wave32(|| digest(true));
    if forced == own {
        return own;
    }
    let mut both = blake3::Hasher::new();
    both.update(&own);
    both.update(&forced);
    *both.finalize().as_bytes()
}

/// The `(length, [`code_key`])` of a program's code as stored, which picks its [`CODE`] rules.
pub type CodeKey = (u32, u64);

/// What the scoped tags 13–17 of [`rules_for`] read of the program `translate` builds from,
/// beside its hash and the host. A pure function of the container and the host's wave size,
/// so the shader cache (`larp-gpu` `shader_cache`), whose key holds both, keeps it with a
/// translation and checks a warm entry's rules with it ([`rules_for_with_code`]) without
/// decoding the program again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgramFacts {
    own_bits: bool,
    pairs_target: bool,
    bvh: bool,
    perm: bool,
    backward_branch: bool,
    /// A compute group of one console wave ([`super::one_console_wave`]).
    one_wave: bool,
    /// At least two returning `ds_add_rtn_u32` / `ds_sub_rtn_u32` counter atomics.
    multi_returning_lds_atomics: bool,
}

impl ProgramFacts {
    /// Of no program: every scoped source that could apply does (`CodeFeatures::ALL`).
    const UNKNOWN: Self = Self {
        own_bits: false,
        pairs_target: true,
        bvh: true,
        perm: true,
        backward_branch: true,
        one_wave: false,
        multi_returning_lds_atomics: true,
    };

    /// Keep wave32 eligibility even on a wave64 host that may retry.
    pub fn of(program: Option<&crate::native::NativeProgram>) -> Self {
        let Some(p) = program else { return Self::UNKNOWN };
        let features = crate::gfx10::scan_features(&p.patched_code());
        Self {
            own_bits: tag13_gate(p, true),
            pairs_target: p.stage == crate::native::HwStage::Cs && p.wave64,
            bvh: features.bvh,
            perm: features.perm_or_indexed_vgpr,
            backward_branch: features.backward_branch,
            one_wave: super::one_console_wave(p),
            multi_returning_lds_atomics: features.multi_returning_lds_atomics,
        }
    }

    /// As 7 bits, for a cache entry.
    pub fn bits(self) -> u8 {
        u8::from(self.own_bits)
            | u8::from(self.pairs_target) << 1
            | u8::from(self.bvh) << 2
            | u8::from(self.perm) << 3
            | u8::from(self.backward_branch) << 4
            | u8::from(self.one_wave) << 5
            | u8::from(self.multi_returning_lds_atomics) << 6
    }

    /// Of [`Self::bits`]; `None` for bits it never sets.
    pub fn from_bits(bits: u8) -> Option<Self> {
        (bits < 1 << 7).then_some(Self {
            own_bits: bits & 1 != 0,
            pairs_target: bits & 1 << 1 != 0,
            bvh: bits & 1 << 2 != 0,
            perm: bits & 1 << 3 != 0,
            backward_branch: bits & 1 << 4 != 0,
            one_wave: bits & 1 << 5 != 0,
            multi_returning_lds_atomics: bits & 1 << 6 != 0,
        })
    }
}

/// The digest of the rules of tags 2–7, 40 to 42 and 48 (the tables, [`WHOLE`], the lowering lists,
/// [`super::sites`], wide joins, no depth of field and kills by depth): what the program's hash picks, known without its code. The
/// shader cache keys on it; [`rules_for_with_code`] gives the full digest.
pub(crate) fn static_rules_for(c: &Container, h: u64) -> [u8; 32] {
    let mut f = Feed(blake3::Hasher::new());
    let (any, _) = feed_static(h, rules(c), &mut f, &mut |_| {});
    if any { *f.0.finalize().as_bytes() } else { NO_RULES }
}

/// [`rules_for`] of the program in `c` (hash `h`) from what the shader cache keeps of it:
/// its [`CodeKey`] and [`ProgramFacts`].
pub(crate) fn rules_for_with_code(c: &Container, h: u64, code: Option<CodeKey>, facts: ProgramFacts) -> [u8; 32] {
    let retry = super::lower::host_runs_wave64() && !super::host_uses_wave32();
    cached_rules_digest(h, code, facts, rules(c), retry)
}

#[cfg(test)]
fn rules_digest(
    h: u64,
    program: Option<&crate::native::NativeProgram>,
    r: Rules,
    host_wave32: bool,
    #[cfg(test)] tags: Option<&mut Vec<u64>>,
) -> [u8; 32] {
    let code = program.and_then(|p| Some((u32::try_from(p.code.len()).ok()?, code_key(&p.code))));
    rules_digest_with_scoped(
        h,
        code,
        ProgramFacts::of(program),
        r,
        host_wave32,
        scoped_rayquery_digest(),
        scoped_sites_plan_digest(),
        scoped_alike_digest(),
        scoped_own_bits_digest(),
        scoped_pairs_digest(),
        scoped_intersect_digest(),
        scoped_perm_digest(),
        scoped_counted_digest(),
        #[cfg(test)]
        tags,
    )
}

/// Tags 2–7, 40 to 42 and 48 into `f`, each tag also to `log`: whether any applies, and whether the
/// [`super::sites`] entry does.
fn feed_static(h: u64, r: Rules, f: &mut Feed, log: &mut dyn FnMut(u64)) -> (bool, bool) {
    let mut any = false;
    let mut tag = |f: &mut Feed, t: u64| {
        f.u64(t);
        log(t);
    };
    // [`TABLE`], by the code's key
    if r != Rules::default() {
        let Rules { swizzle_exec, unread } = r;
        tag(f, 2);
        f.bool(swizzle_exec);
        f.list(unread, |f, u| {
            let Unread { join, from, regs } = u;
            f.usize(*join);
            f.usize(*from);
            f.list(regs, |f, &r| f.reg(r));
        });
        any = true;
    }
    // [`WHOLE`]
    if let Some(rule) = rule_of(h) {
        tag(f, 3);
        f.u64(match rule {
            Rule::WaveWide => 0,
            Rule::LanePairs => 1,
            Rule::ConsoleBranches => 2,
            Rule::WaveWideMade => 3,
            Rule::LocalWaves => 4,
            Rule::NoLdsFence => 5,
            Rule::PairsOrLocalWaves => 6,
        });
        any = true;
    }
    // the lowering lists
    let l = lowering_of(h);
    if l != Lowering::default() {
        let Lowering {
            cube_array,
            alike, halves, batch, counted, chosen_samplers, own_barriers, ordered_views, exchanged_adds,
            summed_adds, bounded_scalar_reads, rounded_points, fenced_meetings, rounds_of_nothing, stop_leaves_loop, uint_buffer,
            uint_image, lifted_limit,
        } = l;
        tag(f, 4);
        for on in [alike, halves, batch, counted, chosen_samplers] {
            f.bool(on);
        }
        match own_barriers {
            None => f.u64(0),
            Some(dwords) => {
                f.u64(1);
                f.u32(dwords);
            }
        }
        f.bool(ordered_views);
        f.bool(exchanged_adds);
        if let Some((user_data, dword)) = uint_buffer {
            f.u64(8);
            f.u64(u64::from(user_data));
            f.u32(dword);
        }
        // (its own marker, and only when there is one)
        if let Some(offset) = cube_array {
            f.u64(13);
            f.usize(offset);
        }
        // Only when on, so that the digest of every program the list does not name stays
        // as it was.
        if bounded_scalar_reads {
            f.u64(9);
        }
        // (likewise only when on; its own marker, so a program on one list never
        // digests as a program on the other)
        if rounded_points {
            f.u64(10);
        }
        if fenced_meetings {
            f.u64(11);
        }
        if let Some((user_data, dword)) = uint_image {
            f.u64(12);
            f.u64(u64::from(user_data));
            f.u32(dword);
        }
        if let Some(LiftedLimit { limit, over }) = lifted_limit {
            f.u64(14);
            f.usize(limit);
            f.list(over, |f, &(at, is)| {
                f.usize(at);
                f.bool(is);
            });
        }
        if rounds_of_nothing {
            f.u64(15);
        }
        if summed_adds {
            f.u64(16);
        }
        if stop_leaves_loop {
            f.u64(17);
        }
        any = true;
    }
    if idle_lds_reads_of(h) {
        tag(f, 5);
        any = true;
    }
    if stripped_gone_of(h) {
        tag(f, 6);
        any = true;
    }
    if wide_joins_any_group(h) {
        tag(f, 40);
        any = true;
    }
    // (only when on, so that the digest of every program stays as it was without the switch)
    if super::dof::clamps_to_zero(h).is_some() {
        tag(f, 41);
        any = true;
    }
    // (likewise only for a program `LARP_KILLS_BY_DEPTH` takes, which unset takes none: its pipelines are
    // made from another translation of it then, and the warm manifest follows this digest)
    if super::depth_kill::kills_by_depth(h) {
        tag(f, 42);
        any = true;
    }
    // (tag 7)
    let has_site = super::sites::feed(h, f);
    if has_site {
        log(7);
        any = true;
        // (48: the check of a site's rays, only when on)
        if super::sites::sound_rays() {
            f.u64(48);
            log(48);
        }
    }
    (any, has_site)
}

#[allow(clippy::too_many_arguments)]
fn rules_digest_with_scoped(
    h: u64,
    code: Option<CodeKey>,
    facts: ProgramFacts,
    r: Rules,
    host_wave32: bool,
    scoped_rayquery: &[u8; 32],
    scoped_sites_plan: &[u8; 32],
    scoped_alike: &[u8; 32],
    scoped_own_bits: &[u8; 32],
    scoped_pairs: &[u8; 32],
    scoped_intersect: &[u8; 32],
    scoped_perm: &[u8; 32],
    scoped_counted: &[u8; 32],
    #[cfg(test)] mut tags: Option<&mut Vec<u64>>,
) -> [u8; 32] {
    let mut f = Feed(blake3::Hasher::new());
    let mut any = false;
    let mut log = |_t: u64| {
        #[cfg(test)]
        if let Some(log) = tags.as_deref_mut() {
            log.push(_t);
        }
    };
    macro_rules! push_tag {
        ($tag:expr) => {{
            f.u64($tag);
            log($tag);
        }};
    }
    // [`CODE`], by the code of the program `translate` builds from
    // (`NativeProgram::patched_code`), on this host
    for rule in code.into_iter().flat_map(|(len, fnv)| code_rules_for_key(len as usize, fnv)) {
        let Code { len, fnv, from, to, words, every_host } = rule;
        push_tag!(1);
        f.usize(*len);
        f.u64(*fnv);
        f.usize(*from);
        f.usize(*to);
        f.list(words, |f, &w| f.u32(w));
        f.bool(*every_host);
        any = true;
    }
    // [`lds_bytes`], where the header does not say it
    if let Some(bytes) = code.and_then(|(len, fnv)| lds_bytes_for_key(len as usize, fnv)) {
        push_tag!(45);
        f.u32(bytes);
        any = true;
    }
    let (fed, has_site) = feed_static(h, r, &mut f, &mut log);
    any |= fed;
    // [`WHOLE_RECORDS`]
    if code.is_some_and(|(len, fnv)| WHOLE_RECORDS.contains(&(len as usize, fnv))) {
        push_tag!(43);
        any = true;
    }
    // (tag 11 for scoped `emit/rayquery.rs` and `emit/sites/plan.rs`)
    if has_site {
        push_tag!(11);
        f.bytes(scoped_rayquery);
        f.bytes(scoped_sites_plan);
    }
    if lowering_of(h).alike {
        push_tag!(12);
        f.bytes(scoped_alike);
        any = true;
    }
    if host_wave32 && facts.own_bits {
        push_tag!(13);
        f.bytes(scoped_own_bits);
        any = true;
    }
    // [`LAMP_SHADOW_FENCE`]
    if code.is_some_and(|(len, fnv)| LAMP_SHADOW_FENCE.contains(&(len as usize, fnv))) {
        push_tag!(44);
        any = true;
    }
    // (`emit_forms` may also take lane pairs for a group of one console wave with a loop or
    // multiple returning LDS counter atomics, once it has lowered the program: [`super::one_console_wave`])
    let one_wave_pairs =
        facts.one_wave && (facts.backward_branch || facts.multi_returning_lds_atomics);
    let pairs_rule = matches!(rule_of(h), Some(Rule::LanePairs | Rule::PairsOrLocalWaves));
    if host_wave32 && (pairs_rule && facts.pairs_target || one_wave_pairs) {
        push_tag!(14);
        f.bytes(scoped_pairs);
        any = true;
    }
    if facts.bvh {
        push_tag!(15);
        f.bytes(scoped_intersect);
        any = true;
    }
    if facts.perm {
        push_tag!(16);
        f.bytes(scoped_perm);
        any = true;
    }
    if facts.backward_branch || has_site {
        push_tag!(17);
        f.bytes(scoped_counted);
        any = true;
    }
    if any { *f.0.finalize().as_bytes() } else { NO_RULES }
}

/// The encoding [`rules_for`] digests: every number as 8 bytes little-endian, a list with its
/// length first, a choice by a number of its own.
pub(super) struct Feed(blake3::Hasher);

impl Feed {
    pub(super) fn u64(&mut self, v: u64) {
        self.0.update(&v.to_le_bytes());
    }

    pub(super) fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }

    pub(super) fn u32(&mut self, v: u32) {
        self.u64(u64::from(v));
    }

    pub(super) fn u8(&mut self, v: u8) {
        self.u64(u64::from(v));
    }

    pub(super) fn bool(&mut self, v: bool) {
        self.u64(u64::from(v));
    }

    pub(super) fn reg(&mut self, r: Reg) {
        match r {
            Reg::S(n) => {
                self.u64(0);
                self.u8(n);
            }
            Reg::Scc => self.u64(1),
            Reg::V(n) => {
                self.u64(2);
                self.u8(n);
            }
            Reg::ModeIeee => self.u64(3),
        }
    }

    pub(super) fn list<T>(&mut self, items: &[T], mut each: impl FnMut(&mut Self, &T)) {
        self.usize(items.len());
        for item in items {
            each(self, item);
        }
    }

    pub(super) fn bytes(&mut self, v: &[u8]) {
        self.usize(v.len());
        self.0.update(v);
    }
}

#[cfg(test)]
#[path = "../../tests/page_boundaries/page_boundary_input.rs"]
mod page_boundary_fixture;

#[cfg(test)]
mod tests {
    use super::*;

    /// The one program [`LIFTED_LIMITS`] names gets its entry in its lowering details, the
    /// compares in the order of the code, and a program it does not name gets none.
    #[test]
    fn lifted_limits_reach_the_lowering() {
        let hashes: Vec<u64> = LIFTED_LIMITS.iter().map(|e| e.0).collect();
        assert_eq!(hashes, [0x2620_6188_6907_2a85]);
        for &(h, lifted) in LIFTED_LIMITS {
            assert_eq!(lowering_of(h).lifted_limit, Some(lifted), "{h:016x}");
            assert!(lifted.over.first().is_some_and(|e| e.0 > lifted.limit), "{h:016x}");
            assert!(lifted.over.is_sorted_by(|a, b| a.0 < b.0), "{h:016x}");
        }
        assert_eq!(lowering_of(LIFTED_LIMITS[0].0 ^ 1).lifted_limit, None);
    }

    #[test]
    fn classifier_uint_switch_uses_shared_switch_words() {
        use std::ffi::OsStr;

        assert!(classifier_uint_from(None));
        for (value, expected) in [
            ("", true),
            ("   ", true),
            ("invalid", true),
            ("OFF ", false),
            ("\"0\"", false),
            ("0", false),
            ("off", false),
            ("false", false),
            ("no", false),
            ("1", true),
            ("on", true),
            ("true", true),
            ("yes", true),
        ] {
            assert_eq!(
                classifier_uint_from(Some(OsStr::new(value))),
                expected,
                "{value:?}"
            );
        }
    }

    #[test]
    fn classifier_uint_views_keep_main_default_and_are_limited_to_classifier_programs() {
        for h in [0x9991e29feaa26e3e, 0x67353810417f6c19, 0x4e9b58cc637d9272] {
            assert_eq!(lowering_of_with_classifier_uint(h, false).uint_buffer, None);
            assert_eq!(lowering_of_with_classifier_uint(h, classifier_uint_from(None)).uint_buffer, Some((4, 480)));
            assert_eq!(
                lowering_of_with_classifier_uint(h, true).uint_buffer,
                Some((4, 480))
            );
        }
        assert_eq!(lowering_of_with_classifier_uint(0, false).uint_buffer, None);
        assert_eq!(lowering_of_with_classifier_uint(0, true).uint_buffer, None);
        // The separate R32_UINT water LUT image added on main must not
        // change when the classifier buffer diagnostic is disabled.
        for (h, slot) in [(0x6daa342503914b24, (4, 0)), (0x2dc300328b06cea3, (4, 8))] {
            for on in [false, true] {
                let lowering = lowering_of_with_classifier_uint(h, on);
                assert_eq!(lowering.uint_buffer, None);
                assert_eq!(lowering.uint_image, Some(slot));
            }
        }
    }

    #[test]
    fn summed_adds_change_only_the_ray_binning_rules() {
        use super::super::lower::{INTEL_SUMMED_ADDS, TEST_INTEL_FORMS};
        let digest = |h, forms| {
            crate::scope::with_cell(&TEST_INTEL_FORMS, Some(forms), || {
                rules_digest(h, None, Rules::default(), false, None)
            })
        };
        let bins = 0xcb6a_dcc6_da26_13ff;
        assert_ne!(digest(bins, 0), digest(bins, INTEL_SUMMED_ADDS));
        assert_eq!(digest(bins ^ 1, 0), digest(bins ^ 1, INTEL_SUMMED_ADDS));
    }

    #[test]
    fn classifier_uint_changes_only_named_rule_digests() {
        let digest = |h, on| {
            let previous = set_test_lowering(Some(lowering_of_with_classifier_uint(h, on)));
            let digest = rules_digest(h, None, Rules::default(), false, None);
            set_test_lowering(previous);
            digest
        };
        for h in [0x9991e29feaa26e3e, 0x67353810417f6c19, 0x4e9b58cc637d9272] {
            assert_ne!(digest(h, false), digest(h, true), "{h:#018x}");
        }
        for h in [0, FENCED_MEETINGS[0], 0x6daa342503914b24, 0x2dc300328b06cea3] {
            assert_eq!(digest(h, false), digest(h, true), "{h:#018x}");
        }
    }

    #[test]
    fn classifier_uint_is_a_shader_cache_switch() {
        assert!(crate::SWITCHES.contains(&"LARP_CLASSIFIER_UINT"));
    }

    /// Each program [`ROUNDED_POINT_SAMPLES`] names gets the move in its lowering details, and
    /// a program it does not name does not.
    #[test]
    fn rounded_point_samples_reach_the_lowering() {
        assert!(!ROUNDED_POINT_SAMPLES.is_empty());
        for &h in ROUNDED_POINT_SAMPLES {
            assert!(lowering_of(h).rounded_points, "{h:016x}");
        }
        assert!(!lowering_of(0).rounded_points);
    }

    /// A program `LARP_KILLS_BY_DEPTH` takes has tag 42 in its rules, so that its key, and with
    /// it its pipelines' entries in the warm manifest, are another's than without; a program it
    /// does not take keeps its digest. Unset, it takes none, the two reported ones included.
    #[test]
    fn a_program_that_kills_by_depth_is_keyed_so() {
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0042;
        let fed = |h: u64| {
            let mut tags: Vec<u64> = Vec::new();
            let mut f = Feed(blake3::Hasher::new());
            let (any, _) = feed_static(h, Rules::default(), &mut f, &mut |t| tags.push(t));
            (any, tags, *f.0.finalize().as_bytes())
        };
        let before = fed(UNLISTED);
        assert!(!before.0 && before.1.is_empty(), "{before:?}");
        let (taken, other) =
            super::super::depth_kill::taking(UNLISTED, || (fed(UNLISTED), fed(UNLISTED + 1)));
        assert!(taken.0);
        assert_eq!(taken.1, [42]);
        assert_ne!(taken.2, before.2);
        assert_eq!(other, fed(UNLISTED + 1));
        assert_eq!(fed(UNLISTED), before);
        assert!(std::env::var_os("LARP_KILLS_BY_DEPTH").is_none(), "what follows is of the variable unset");
        for reported in [0xa565_0efa_ef27_41c6, 0x47ec_4323_5084_505f] {
            assert!(!super::super::depth_kill::kills_by_depth(reported), "{reported:016x}");
            assert!(!fed(reported).1.contains(&42), "{reported:016x}");
        }
    }

    /// Each program [`ROUNDS_OF_NOTHING`] names gets the 0 in its lowering details, and a
    /// program it does not name does not.
    #[test]
    fn rounds_of_nothing_reach_the_lowering() {
        assert_eq!(ROUNDS_OF_NOTHING.len(), 2);
        for &h in ROUNDS_OF_NOTHING {
            assert!(lowering_of(h).rounds_of_nothing, "{h:016x}");
        }
        assert!(!lowering_of(0).rounds_of_nothing);
    }

    /// The programs [`STOP_LEAVES_LOOP`] names are lowered so and keyed so, unless `LARP_LOOP_FOLD`
    /// is off; no other program is.
    #[test]
    fn stop_leaves_loop_reaches_the_lowering() {
        use super::super::{LOOP_FOLD_FOR_TEST, LoopFold};
        let under = |fold, h| {
            crate::scope::with_cell(&LOOP_FOLD_FOR_TEST, Some(fold), || {
                (lowering_of(h).stop_leaves_loop, rules_digest(h, None, Rules::default(), false, None))
            })
        };
        for &h in STOP_LEAVES_LOOP {
            let (named, off) = (under(LoopFold::Named, h), under(LoopFold::Off, h));
            assert!(named.0 && !off.0, "{h:016x}");
            assert_ne!(named.1, off.1, "{h:016x}: kept apart in the cache");
        }
        assert!(!under(LoopFold::Named, 0).0);
        assert_eq!(under(LoopFold::Named, 0).1, under(LoopFold::Off, 0).1);
    }

    /// Each program [`CUBE_ARRAYS`] names gets its sample in its lowering details, and a program
    /// it does not name does not.
    #[test]
    fn cube_arrays_reach_the_lowering() {
        assert_eq!(CUBE_ARRAYS.len(), 6);
        for &(h, offset) in CUBE_ARRAYS {
            assert_eq!(lowering_of(h).cube_array, Some(offset), "{h:016x}");
        }
        assert_eq!(lowering_of(CUBE_ARRAYS[0].0 ^ 1).cube_array, None);
    }

    /// [`rules_digest_with_scoped`] of `program`, as [`rules_digest`] derives its code key
    /// and facts.
    #[allow(clippy::too_many_arguments)]
    fn scoped_of_program(
        h: u64,
        program: Option<&crate::native::NativeProgram>,
        r: Rules,
        host_wave32: bool,
        scoped_rayquery: &[u8; 32],
        scoped_sites_plan: &[u8; 32],
        scoped_alike: &[u8; 32],
        scoped_own_bits: &[u8; 32],
        scoped_pairs: &[u8; 32],
        scoped_intersect: &[u8; 32],
        scoped_perm: &[u8; 32],
        scoped_counted: &[u8; 32],
        tags: Option<&mut Vec<u64>>,
    ) -> [u8; 32] {
        let code = program.and_then(|p| Some((u32::try_from(p.code.len()).ok()?, code_key(&p.code))));
        rules_digest_with_scoped(
            h,
            code,
            ProgramFacts::of(program),
            r,
            host_wave32,
            scoped_rayquery,
            scoped_sites_plan,
            scoped_alike,
            scoped_own_bits,
            scoped_pairs,
            scoped_intersect,
            scoped_perm,
            scoped_counted,
            tags,
        )
    }

    #[test]
    fn program_facts_round_trip_through_their_bits() {
        for bits in 0..1u8 << 7 {
            assert_eq!(ProgramFacts::from_bits(bits).map(ProgramFacts::bits), Some(bits));
        }
        assert_eq!(ProgramFacts::from_bits(1 << 7), None);
    }

    /// Each program once per table: of a hash [`TABLE`], [`WHOLE`] or [`OWN_BARRIERS`] names
    /// twice only the first entry would be read, and a list that names one twice holds a copy
    /// meant for another program. ([`CODE`] may hold several stretches of one program's code.)
    /// The tables are grouped by program family, not sorted; lookups and [`rules_for`] do not
    /// depend on the order.
    #[test]
    fn tables_name_each_program_once() {
        let tables: [(&str, Vec<u64>); 18] = [
            ("CUBE_ARRAYS", CUBE_ARRAYS.iter().map(|e| e.0).collect()),
            ("TABLE", TABLE.iter().map(|e| e.0).collect()),
            ("WHOLE", WHOLE.iter().map(|e| e.0).collect()),
            ("OWN_BARRIERS", OWN_BARRIERS.iter().map(|e| e.0).collect()),
            ("IDLE_LDS_READS", IDLE_LDS_READS.to_vec()),
            ("ALIKE", ALIKE.to_vec()),
            ("HALF_WAVE_LDS", HALF_WAVE_LDS.to_vec()),
            ("BATCHED_LANE_READS", BATCHED_LANE_READS.to_vec()),
            ("COUNTED_VIEWS", COUNTED_VIEWS.to_vec()),
            ("CHOSEN_SAMPLERS", CHOSEN_SAMPLERS.to_vec()),
            ("ORDERED_VIEWS", ORDERED_VIEWS.to_vec()),
            ("EXCHANGED_ADDS", EXCHANGED_ADDS.to_vec()),
            ("BOUNDED_SCALAR_READS", BOUNDED_SCALAR_READS.to_vec()),
            ("ROUNDED_POINT_SAMPLES", ROUNDED_POINT_SAMPLES.to_vec()),
            ("FENCED_MEETINGS", FENCED_MEETINGS.to_vec()),
            ("ROUNDS_OF_NOTHING", ROUNDS_OF_NOTHING.to_vec()),
            ("STOP_LEAVES_LOOP", STOP_LEAVES_LOOP.to_vec()),
            ("STRIPPED_GONE", STRIPPED_GONE.to_vec()),
        ];
        for (name, table) in tables {
            let mut seen = std::collections::HashSet::new();
            let twice: Vec<String> = table
                .iter()
                .filter(|&&h| !seen.insert(h))
                .map(|h| format!("{h:016x}"))
                .collect();
            assert!(twice.is_empty(), "{name} names {twice:?} more than once");
        }
    }

    #[test]
    fn scoped_and_core_sources_are_disjoint_and_unparsed_rules_stay_empty() {
        let core = crate::sources();
        let scoped = crate::scoped_sources();
        let aux = crate::aux_sources();
        assert!(!core.is_empty());
        assert_eq!(scoped.len(), 8);
        // `aux_sources()` is the one list: no count here to bump, so two
        // branches adding a module cannot merge to a wrong number.
        for s in scoped {
            assert!(!core.contains(s), "scoped source leaked into core sources");
            assert!(!aux.contains(s), "scoped source overlapped aux sources");
        }
        for s in aux {
            assert!(!core.contains(s), "aux source leaked into core sources");
        }
        assert_eq!(rules_for(b"not-a-dxbc"), NO_RULES);
    }

    fn cs_program(wave64: bool, threads: [u32; 3]) -> crate::native::NativeProgram {
        crate::native::NativeProgram {
            stage: crate::native::HwStage::Cs,
            wave64,
            vgprs: 0,
            layout: Vec::new(),
            used: Vec::new(),
            io: crate::native::StageIo::Cs(crate::native::ComputeIo { rsrc2: 0, threads }),
            code: 0xBF81_0000u32.to_le_bytes().to_vec(),
        }
    }

    /// On a host of 64-lane waves that may retry a program with the forms for 32 lanes
    /// (AMD RDNA), the scoped sources that retry runs (`own_bits.rs` for a wave64 CS of
    /// more than 32 threads) reach the program's digest; without the retry, as before.
    #[test]
    fn retry_with_wave32_forms_keys_what_the_retry_runs() {
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0002;
        let p = cs_program(true, [64, 1, 1]);
        let own = host_rules_digest(UNLISTED, Some(&p), Rules::default(), false);
        assert_eq!(own, NO_RULES, "a wave64 host alone runs no 32-lane forms for it");
        let retried = host_rules_digest(UNLISTED, Some(&p), Rules::default(), true);
        let facts = ProgramFacts::from_bits(ProgramFacts::of(Some(&p)).bits()).unwrap();
        let code = Some((p.code.len() as u32, code_key(&p.code)));
        assert_eq!(cached_rules_digest(UNLISTED, code, facts, Rules::default(), true), retried);
        assert_ne!(retried, own, "the retry runs own_bits.rs, which must reach the key");
        let forced = rules_digest(UNLISTED, Some(&p), Rules::default(), true, None);
        assert_ne!(retried, forced, "both forms are keyed, not only the retry's");
        // A program the 32-lane forms treat the same keeps its digest.
        let small = cs_program(true, [32, 1, 1]);
        assert_eq!(
            host_rules_digest(UNLISTED, Some(&small), Rules::default(), true),
            host_rules_digest(UNLISTED, Some(&small), Rules::default(), false)
        );
    }

    #[test]
    fn tag13_gate_respects_wave64_cs_threads_and_host() {
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0001;
        assert_eq!(rule_of(UNLISTED), None);
        for threads in [[64, 1, 1], [8, 8, 1], [128, 1, 1]] {
            let p = cs_program(true, threads);
            let mut tags = Vec::new();
            let d = rules_digest(UNLISTED, Some(&p), Rules::default(), true, Some(&mut tags));
            assert!(tags.contains(&13), "threads {threads:?} on wave32 host must emit tag 13");
            assert_ne!(d, NO_RULES);

            tags.clear();
            let d_off = rules_digest(UNLISTED, Some(&p), Rules::default(), false, Some(&mut tags));
            assert!(!tags.contains(&13), "wave64 host must not emit tag 13");
            assert_eq!(d_off, NO_RULES);
        }

        let small = cs_program(true, [32, 1, 1]);
        let mut tags = Vec::new();
        let d_small = rules_digest(UNLISTED, Some(&small), Rules::default(), true, Some(&mut tags));
        assert!(!tags.contains(&13));
        assert_eq!(d_small, NO_RULES);

        let w32 = cs_program(false, [64, 1, 1]);
        tags.clear();
        let _ = rules_digest(UNLISTED, Some(&w32), Rules::default(), true, Some(&mut tags));
        assert!(!tags.contains(&13));

        for stage in [crate::native::HwStage::Ps, crate::native::HwStage::Vs] {
            let mut gfx = cs_program(true, [64, 1, 1]);
            gfx.stage = stage;
            gfx.io = crate::native::StageIo::None;
            tags.clear();
            let _ = rules_digest(UNLISTED, Some(&gfx), Rules::default(), true, Some(&mut tags));
            assert!(!tags.contains(&13), "{stage:?} must not emit tag 13");
        }
    }

    #[test]
    fn tag13_includes_local_waves() {
        // `0x1aa247ed3653b616` has `Rule::PairsOrLocalWaves`: where the pairing does not take
        // it, it is `Rule::LocalWaves`, which falls back to `own_bits::find`.
        const H: u64 = 0x1aa247ed3653b616;
        assert_eq!(rule_of(H), Some(Rule::PairsOrLocalWaves));
        let p = cs_program(true, [128, 1, 1]);
        let mut tags = Vec::new();
        let _ = rules_digest(H, Some(&p), Rules::default(), true, Some(&mut tags));
        assert!(tags.contains(&3));
        assert!(tags.contains(&13), "LocalWaves fallback must keep tag 13");
    }

    /// The water tile list builder is taken as lane pairs first, on every host and with the
    /// light forms asked for, and keyed with the pairing's source on a host of 32-lane waves.
    #[test]
    fn the_water_tile_builder_is_keyed_with_the_pairing() {
        const H: u64 = 0x1aa2_47ed_3653_b616;
        for (nvidia, light) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(rule_for_host(H, nvidia, light), Some(Rule::PairsOrLocalWaves));
            assert_eq!(rule_for_host(H + 1, nvidia, light), None);
        }
        assert!(WHOLE.iter().all(|&(h, rule)| (rule == Rule::PairsOrLocalWaves) == (h == H)));
        assert!(!WHOLE.iter().any(|&(_, rule)| rule == Rule::LocalWaves));
        let one_wave = cs_program(true, [64, 1, 1]);
        let mut tags = Vec::new();
        let on_32 = rules_digest(H, Some(&one_wave), Rules::default(), true, Some(&mut tags));
        assert!(tags.contains(&3) && tags.contains(&14), "{tags:?}");
        tags.clear();
        let on_64 = rules_digest(H, Some(&one_wave), Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&3) && !tags.contains(&14), "{tags:?}");
        assert_ne!(on_32, on_64);
        assert_ne!(on_64, NO_RULES);
    }

    #[test]
    fn tag12_iff_alike() {
        let p = cs_program(true, [32, 1, 1]);
        let mut tags = Vec::new();
        let _ = rules_digest(ALIKE[0], Some(&p), Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&4));
        assert!(tags.contains(&12), "ALIKE entry must emit tag 12: {tags:?}");

        tags.clear();
        let _ = rules_digest(0xDEAD_BEEF_CAFE_0002, Some(&p), Rules::default(), false, Some(&mut tags));
        assert!(!tags.contains(&12));
    }

    #[test]
    fn tag11_iff_sites() {
        let h_site = super::super::sites::first_table_hash();
        let p = cs_program(false, [64, 1, 1]);
        let mut tags = Vec::new();
        let _ = rules_digest(h_site, Some(&p), Rules::default(), false, Some(&mut tags));
        assert!(
            tags.contains(&7) && tags.contains(&11) && tags.contains(&17),
            "sites entry must emit tags 7, 11, and 17: {tags:?}"
        );

        tags.clear();
        let _ = rules_digest(0xDEAD_BEEF_CAFE_0003, Some(&p), Rules::default(), false, Some(&mut tags));
        assert!(!tags.contains(&7) && !tags.contains(&11) && !tags.contains(&17));
    }

    #[test]
    fn tag48_iff_a_site_and_its_rays_are_checked() {
        let h_site = super::super::sites::first_table_hash();
        let p = cs_program(false, [64, 1, 1]);
        let digest = |h: u64, on: bool| {
            let mut tags = Vec::new();
            let digest = crate::scope::with_cell(&super::super::sites::TEST_SOUND_RAYS, Some(on), || {
                rules_digest(h, Some(&p), Rules::default(), false, Some(&mut tags))
            });
            (digest, tags.contains(&48))
        };
        let (on, off) = (digest(h_site, true), digest(h_site, false));
        assert_eq!((on.1, off.1), (true, false));
        assert_ne!(on.0, off.0, "a program translated the other way is another one in the cache");
        let other = 0xDEAD_BEEF_CAFE_0003;
        assert_eq!(digest(other, true), digest(other, false), "a program without a site stays as it was");
    }

    #[test]
    fn tags_14_to_17_gate_by_rule_and_code_features() {
        let to_bytes = |words: &[u32]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0004;

        // Tag 14: Rule::LanePairs on wave64 CS targeting wave32 host (one-wave programs with a
        // loop: `tag14_keys_a_one_wave_program_with_a_loop_on_wave32`).
        let h_pairs = WHOLE
            .iter()
            .find(|(_, r)| *r == Rule::LanePairs)
            .expect("LanePairs rule entry")
            .0;
        let cs64 = cs_program(true, [64, 1, 1]);
        let mut tags = Vec::new();
        let _ = rules_digest(h_pairs, Some(&cs64), Rules::default(), true, Some(&mut tags));
        assert!(tags.contains(&14), "LanePairs wave64 CS on wave32 must emit tag 14: {tags:?}");
        tags.clear();
        let _ = rules_digest(h_pairs, Some(&cs64), Rules::default(), false, Some(&mut tags));
        assert!(!tags.contains(&14), "wave64 host must not emit tag 14: {tags:?}");

        // Tag 15: BVH opcode (`image_bvh64_intersect_ray`: MIMG op 0xE7 => bit 7 in bit 0).
        let mut p_bvh = cs_program(false, [64, 1, 1]);
        p_bvh.code = to_bytes(&[0xF000_0000 | (0x67u32 << 18) | 1, 0x0000_0000, 0xBF81_0000]);
        tags.clear();
        let _ = rules_digest(UNLISTED, Some(&p_bvh), Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&15) && !tags.contains(&16) && !tags.contains(&17), "{tags:?}");

        // Tag 16: v_perm_b32 / v_movrel*.
        let mut p_perm = cs_program(false, [64, 1, 1]);
        p_perm.code = to_bytes(&[0xD400_0000 | (0x344 << 16), 0x0402_0000, 0xBF81_0000]);
        tags.clear();
        let _ = rules_digest(UNLISTED, Some(&p_perm), Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&16) && !tags.contains(&15) && !tags.contains(&17), "{tags:?}");

        // Tag 17: backward branch.
        let mut p_loop = cs_program(false, [64, 1, 1]);
        p_loop.code = to_bytes(&[0x0600_0200, 0xBF82_FFFE, 0xBF81_0000]);
        tags.clear();
        let _ = rules_digest(UNLISTED, Some(&p_loop), Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&17) && !tags.contains(&15) && !tags.contains(&16), "{tags:?}");

        // None program fails closed on code feature tags (15..=17).
        tags.clear();
        let _ = rules_digest(UNLISTED, None, Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&15) && tags.contains(&16) && tags.contains(&17), "{tags:?}");
    }

    /// A wave64 compute program of one console wave with a loop may take lane pairs once it
    /// is lowered (`emit_forms`), with no rule by hash: `bitcode/pairs.rs` reaches its key on
    /// a 32-lane host, and only there and only for such a program.
    #[test]
    fn tag14_keys_a_one_wave_program_with_a_loop_on_wave32() {
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0005;
        assert_eq!(rule_of(UNLISTED), None);
        let looping = |wave64: bool, threads: [u32; 3]| {
            let mut p = cs_program(wave64, threads);
            // s_nop, s_branch back to it, s_endpgm
            p.code = [0xBF80_0000u32, 0xBF82_FFFE, 0xBF81_0000]
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect();
            p
        };
        let tags = |p: &crate::native::NativeProgram, host_wave32: bool| {
            let mut tags = Vec::new();
            let _ = rules_digest(
                UNLISTED,
                Some(p),
                Rules::default(),
                host_wave32,
                Some(&mut tags),
            );
            tags
        };
        // As the shader cache checks a kept translation: from the facts its entry stores.
        let kept_tags = |p: &crate::native::NativeProgram| {
            let facts =
                ProgramFacts::from_bits(ProgramFacts::of(Some(p)).bits()).expect("valid facts");
            let k = [0x44u8; 32];
            let mut tags = Vec::new();
            let code = Some((p.code.len() as u32, code_key(&p.code)));
            let _ = rules_digest_with_scoped(
                UNLISTED,
                code,
                facts,
                Rules::default(),
                true,
                &k,
                &k,
                &k,
                &k,
                &k,
                &k,
                &k,
                &k,
                Some(&mut tags),
            );
            tags
        };
        for threads in [[64, 1, 1], [8, 8, 1]] {
            let p = looping(true, threads);
            assert!(
                tags(&p, true).contains(&14),
                "{threads:?} on wave32: {:?}",
                tags(&p, true)
            );
            assert_eq!(kept_tags(&p), tags(&p, true), "{threads:?} kept");
            assert!(!tags(&p, false).contains(&14), "{threads:?} on wave64");
        }
        for (p, what) in [
            (looping(true, [128, 1, 1]), "two console waves"),
            (looping(false, [64, 1, 1]), "console waves of 32"),
            (cs_program(true, [64, 1, 1]), "no loop"),
        ] {
            assert_eq!(kept_tags(&p), tags(&p, true), "{what}, kept");
        }
        assert!(
            !tags(&looping(true, [128, 1, 1]), true).contains(&14),
            "two console waves"
        );
        assert!(
            !tags(&looping(false, [64, 1, 1]), true).contains(&14),
            "console waves of 32"
        );
        let no_loop = cs_program(true, [64, 1, 1]);
        assert!(!tags(&no_loop, true).contains(&14), "no loop");
    }

    #[test]
    fn tag14_keys_a_loop_free_one_wave_program_with_two_returning_lds_atomics_on_wave32() {
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0006;
        assert_eq!(rule_of(UNLISTED), None);
        let with_words = |wave64: bool, threads: [u32; 3], words: &[u32]| {
            let mut p = cs_program(wave64, threads);
            p.code = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            p
        };
        let two_atomics = [
            0xD880_0008, 0x0700_0005, // ds_add_rtn_u32 v7, v5, v0 offset:8
            0xD884_000C, 0x0800_0605, // ds_sub_rtn_u32 v8, v5, v6 offset:12
            0xBF81_0000,              // s_endpgm
        ];
        let one_atomic = [
            0xD880_0008, 0x0700_0005, // ds_add_rtn_u32 v7, v5, v0 offset:8
            0xBF81_0000,              // s_endpgm
        ];
        let tags = |p: &crate::native::NativeProgram, host_wave32: bool| {
            let mut tags = Vec::new();
            let _ = rules_digest(
                UNLISTED,
                Some(p),
                Rules::default(),
                host_wave32,
                Some(&mut tags),
            );
            tags
        };
        let kept_tags = |p: &crate::native::NativeProgram| {
            let facts =
                ProgramFacts::from_bits(ProgramFacts::of(Some(p)).bits()).expect("valid facts");
            let k = [0x44u8; 32];
            let mut tags = Vec::new();
            let code = Some((p.code.len() as u32, code_key(&p.code)));
            let _ = rules_digest_with_scoped(
                UNLISTED,
                code,
                facts,
                Rules::default(),
                true,
                &k,
                &k,
                &k,
                &k,
                &k,
                &k,
                &k,
                &k,
                Some(&mut tags),
            );
            tags
        };
        let p_two = with_words(true, [64, 1, 1], &two_atomics);
        assert!(tags(&p_two, true).contains(&14), "{:?}", tags(&p_two, true));
        assert_eq!(kept_tags(&p_two), tags(&p_two, true));
        assert!(!tags(&p_two, false).contains(&14));

        let p_128 = with_words(true, [128, 1, 1], &two_atomics);
        assert!(!tags(&p_128, true).contains(&14));

        let p_one = with_words(true, [64, 1, 1], &one_atomic);
        assert!(!tags(&p_one, true).contains(&14));
    }

    #[test]
    fn flipping_each_scoped_digest_changes_only_matching_programs() {
        let to_bytes = |words: &[u32]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0011;
        let h_site = super::super::sites::first_table_hash();
        let h_alike = ALIKE[0];
        let h_pairs = WHOLE.iter().find(|(_, r)| *r == Rule::LanePairs).unwrap().0;

        let p_plain = cs_program(false, [64, 1, 1]);
        let p_own_off = cs_program(true, [32, 1, 1]);
        let p_own_on = cs_program(true, [64, 1, 1]);
        let p_pairs = {
            let mut p = cs_program(true, [32, 1, 1]);
            p.code = vec![0x00, 0x00, 0x81, 0xBF]; // s_endpgm
            p
        };
        let mut p_bvh = cs_program(false, [64, 1, 1]);
        p_bvh.code = to_bytes(&[0xF000_0000 | (0x67u32 << 18) | 1, 0x0000_0000, 0xBF81_0000]);
        let mut p_perm = cs_program(false, [64, 1, 1]);
        p_perm.code = to_bytes(&[0xD400_0000 | (0x344 << 16), 0x0402_0000, 0xBF81_0000]);
        let mut p_loop = cs_program(false, [64, 1, 1]);
        p_loop.code = to_bytes(&[0x0600_0200, 0xBF82_FFFE, 0xBF81_0000]);

        let base: [[u8; 32]; 8] = std::array::from_fn(|i| [0x10 + i as u8; 32]);
        let eval = |d: &[[u8; 32]; 8]| -> Vec<[u8; 32]> {
            vec![
                scoped_of_program(h_site, Some(&p_plain), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                scoped_of_program(h_alike, Some(&p_own_off), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                scoped_of_program(UNLISTED, Some(&p_own_on), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                scoped_of_program(h_pairs, Some(&p_pairs), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                scoped_of_program(UNLISTED, Some(&p_bvh), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                scoped_of_program(UNLISTED, Some(&p_perm), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                scoped_of_program(UNLISTED, Some(&p_loop), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                scoped_of_program(UNLISTED, Some(&p_plain), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
            ]
        };

        let ref_out = eval(&base);
        // Expected changed indices when each scoped module digest flips:
        // 0:rayquery -> [0], 1:sites/plan -> [0], 2:alike -> [1], 3:own_bits -> [2],
        // 4:pairs -> [3], 5:intersect -> [4], 6:perm -> [5], 7:counted -> [0, 6]
        let expected: [&[usize]; 8] = [&[0], &[0], &[1], &[2], &[3], &[4], &[5], &[0, 6]];
        for (slot, want_changed) in expected.iter().enumerate() {
            let mut mutated = base;
            mutated[slot][0] ^= 1;
            let got = eval(&mutated);
            for (idx, (g, r)) in got.iter().zip(ref_out.iter()).enumerate() {
                assert_eq!(
                    g != r,
                    want_changed.contains(&idx),
                    "slot {slot} flip mismatched at program index {idx}"
                );
            }
        }
    }

    /// #3683's three-bucket flip test, kept beside #3875's eight-bucket one (merge of
    /// both): the other five scoped digests are held fixed.
    #[test]
    fn flipping_rayquery_alike_own_bits_changes_only_matching_programs() {
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0010;
        let h_site = super::super::sites::first_table_hash();
        let h_alike = ALIKE[0];
        let p_w32 = cs_program(false, [64, 1, 1]);
        let p_own_off = cs_program(true, [32, 1, 1]);
        let p_own_on = cs_program(true, [64, 1, 1]);

        let d_rq0 = [0x11u8; 32];
        let d_al0 = [0x22u8; 32];
        let d_ob0 = [0x33u8; 32];
        let flip = |mut d: [u8; 32]| {
            d[0] ^= 1;
            d
        };
        let compute = |h, p: &crate::native::NativeProgram, hw32, rq: &[u8; 32], al: &[u8; 32], ob: &[u8; 32]| {
            let k = [0x44u8; 32];
            scoped_of_program(h, Some(p), Rules::default(), hw32, rq, &k, al, ob, &k, &k, &k, &k, None)
        };
        let baseline = [
            compute(h_site, &p_w32, true, &d_rq0, &d_al0, &d_ob0),
            compute(h_alike, &p_own_off, true, &d_rq0, &d_al0, &d_ob0),
            compute(UNLISTED, &p_own_on, true, &d_rq0, &d_al0, &d_ob0),
            compute(UNLISTED, &p_w32, true, &d_rq0, &d_al0, &d_ob0),
        ];

        let after_rq = [
            compute(h_site, &p_w32, true, &flip(d_rq0), &d_al0, &d_ob0),
            compute(h_alike, &p_own_off, true, &flip(d_rq0), &d_al0, &d_ob0),
            compute(UNLISTED, &p_own_on, true, &flip(d_rq0), &d_al0, &d_ob0),
            compute(UNLISTED, &p_w32, true, &flip(d_rq0), &d_al0, &d_ob0),
        ];
        assert_ne!(after_rq[0], baseline[0]);
        assert_eq!(after_rq[1..], baseline[1..]);

        let after_al = [
            compute(h_site, &p_w32, true, &d_rq0, &flip(d_al0), &d_ob0),
            compute(h_alike, &p_own_off, true, &d_rq0, &flip(d_al0), &d_ob0),
            compute(UNLISTED, &p_own_on, true, &d_rq0, &flip(d_al0), &d_ob0),
            compute(UNLISTED, &p_w32, true, &d_rq0, &flip(d_al0), &d_ob0),
        ];
        assert_ne!(after_al[1], baseline[1]);
        assert_eq!(after_al[0], baseline[0]);
        assert_eq!(after_al[2..], baseline[2..]);

        let after_ob = [
            compute(h_site, &p_w32, true, &d_rq0, &d_al0, &flip(d_ob0)),
            compute(h_alike, &p_own_off, true, &d_rq0, &d_al0, &flip(d_ob0)),
            compute(UNLISTED, &p_own_on, true, &d_rq0, &d_al0, &flip(d_ob0)),
            compute(UNLISTED, &p_w32, true, &d_rq0, &d_al0, &flip(d_ob0)),
        ];
        assert_ne!(after_ob[2], baseline[2]);
        assert_eq!(after_ob[..2], baseline[..2]);
        assert_eq!(after_ob[3], baseline[3]);

        let w64_base = compute(UNLISTED, &p_own_on, false, &d_rq0, &d_al0, &d_ob0);
        let w64_flip = compute(UNLISTED, &p_own_on, false, &d_rq0, &d_al0, &flip(d_ob0));
        assert_eq!(w64_flip, w64_base);
    }

    #[test]
    fn digest_injective_over_tables() {
        let mut all_hashes: Vec<u64> = WHOLE
            .iter()
            .map(|e| e.0)
            .chain(OWN_BARRIERS.iter().map(|e| e.0))
            .chain(CUBE_ARRAYS.iter().map(|e| e.0))
            .chain(IDLE_LDS_READS.iter().copied())
            .chain(ALIKE.iter().copied())
            .chain(HALF_WAVE_LDS.iter().copied())
            .chain(BATCHED_LANE_READS.iter().copied())
            .chain(COUNTED_VIEWS.iter().copied())
            .chain(CHOSEN_SAMPLERS.iter().copied())
            .chain(ORDERED_VIEWS.iter().copied())
            .chain(EXCHANGED_ADDS.iter().copied())
            .chain(ROUNDED_POINT_SAMPLES.iter().copied())
            .chain(FENCED_MEETINGS.iter().copied())
            .chain(ROUNDS_OF_NOTHING.iter().copied())
            .chain(STOP_LEAVES_LOOP.iter().copied())
            .chain(STRIPPED_GONE.iter().copied())
            .chain([0x9991e29feaa26e3e, 0x67353810417f6c19, 0x4e9b58cc637d9272])
            .chain([0x6daa342503914b24, 0x2dc300328b06cea3])
            .chain(super::super::sites::table_hashes())
            .collect();
        all_hashes.sort_unstable();
        all_hashes.dedup();

        let site_digest = |h: u64| -> Option<[u8; 32]> {
            let mut f = Feed(blake3::Hasher::new());
            super::super::sites::feed(h, &mut f).then(|| *f.0.finalize().as_bytes())
        };
        let mut rows: Vec<(u64, [u8; 32])> = all_hashes
            .into_iter()
            .map(|h| (h, rules_digest(h, None, Rules::default(), false, None)))
            .collect();
        for i in 0..rows.len() {
            for j in (i + 1)..rows.len() {
                let (h1, d1) = rows[i];
                let (h2, d2) = rows[j];
                let eq_vals = rule_of(h1) == rule_of(h2)
                    && lowering_of(h1) == lowering_of(h2)
                    && idle_lds_reads_of(h1) == idle_lds_reads_of(h2)
                    && stripped_gone_of(h1) == stripped_gone_of(h2)
                    && site_digest(h1) == site_digest(h2);
                assert_eq!(d1 == d2, eq_vals, "digest equality mismatch for {h1:#018x} vs {h2:#018x}");
            }
        }
        rows.clear();
    }

    #[test]
    fn program_code_and_facts_matches_rules_for_on_xbch_and_plain_containers() {
        let plain_dxbc = {
            let mut c = vec![0u8; 32];
            c[..4].copy_from_slice(b"DXBC");
            c[20..24].copy_from_slice(&1u32.to_le_bytes());
            c[24..28].copy_from_slice(&32u32.to_le_bytes());
            c
        };
        let bvh_words = [0xF000_0000 | (0x67u32 << 18) | 1, 0x0000_0000, 0xBF81_0000];
        let perm_words = [0xD400_0000 | (0x344 << 16), 0x0402_0000, 0xBF81_0000];
        let loop_words = [0x0600_0200, 0xBF82_FFFE, 0xBF81_0000];
        let plain_xbch = super::page_boundary_fixture::boundary_container(&[0xBF81_0000], 0, 0, [64, 1, 1]);
        let bvh_xbch = super::page_boundary_fixture::boundary_container(&bvh_words, 0, 0, [64, 1, 1]);
        let perm_xbch = super::page_boundary_fixture::boundary_container(&perm_words, 0, 0, [64, 1, 1]);
        let loop_xbch = super::page_boundary_fixture::boundary_container(&loop_words, 0, 0, [64, 1, 1]);

        for bytes in [&plain_dxbc, &plain_xbch, &bvh_xbch, &perm_xbch, &loop_xbch] {
            let parsed = Container::parse(bytes).unwrap();
            let (code, facts) = program_code_and_facts(&parsed);
            let round_tripped = ProgramFacts::from_bits(facts.bits()).expect("valid ProgramFacts");
            assert_eq!(round_tripped, facts);
            assert_eq!(
                rules_for_with_code(&parsed, hash(&parsed), code, round_tripped),
                rules_for(bytes)
            );
        }
        assert!(program_code_and_facts(&Container::parse(&plain_dxbc).unwrap()).0.is_none());
        assert!(program_code_and_facts(&Container::parse(&bvh_xbch).unwrap()).0.is_some());
        assert_ne!(rules_for(&bvh_xbch), NO_RULES);
        assert_ne!(rules_for(&perm_xbch), NO_RULES);
        assert_ne!(rules_for(&loop_xbch), NO_RULES);
    }

    #[test]
    fn has_code_rule_matches_every_table_entry_on_both_wave_widths() {
        assert!(!CODE.is_empty());
        let check = || {
            assert!(!has_code_rule(None));
            assert!(!has_code_rule(Some((0, 0))));
            for rule in CODE.iter().chain(REFLECTION_CACHE).chain(SHADOW_ATLAS) {
                let len = u32::try_from(rule.len).expect("CODE entry length fits u32");
                assert!(
                    has_code_rule(Some((len, rule.fnv))),
                    "missing CODE rule ({}, {:#018x}, every_host={})",
                    rule.len,
                    rule.fnv,
                    rule.every_host
                );
            }
        };
        check();
        crate::emit::lower::with_forced_wave32(check);
    }

    /// A group of 8 x 8 pixels finds in its cache what it reads of reflections of the screen's
    /// size, 12 x 12 texels: the programs' own words, run for every thread and pass of the fill,
    /// give each texel an entry of its own, every read makes its entries the same way, and
    /// colours, positions and group memory do not run into each other.
    #[test]
    fn the_reflection_cache_holds_what_a_group_reads_at_full_size() {
        // (code, where its colours begin, its reads of a position)
        let programs = [
            ((8512, 0x425f_4f8e_ab8c_7578), 260, 5),
            ((9728, 0x4a91_3b36_d8c4_f41d), 260, 5),
            ((8512, 0x7e3c_ed6b_269c_dc97), 260, 5),
            ((7168, 0x1b47_fc62_14f0_1eab), 256, 5),
            ((6272, 0x9182_a516_b505_e2ab), 256, 6),
        ];
        assert!(REFLECTION_CACHE.iter().all(|r| programs.iter().any(|p| p.0 == (r.len, r.fnv))));
        let text = |r: &Code| -> Vec<Vec<String>> {
            let code: Vec<u8> = r.words.iter().chain(&[0xBF81_0000]).flat_map(|w| w.to_le_bytes()).collect();
            let mut lines = crate::gfx10::decode(&code).unwrap();
            assert_eq!(lines.pop().unwrap().text(false), "s_endpgm");
            let parts = |t: String| t.split([' ', ',']).filter(|s| !s.is_empty()).map(str::to_owned).collect();
            lines.iter().map(|i| parts(i.text(false))).collect()
        };
        let number = |t: &str| match t.strip_prefix("lit(0x") {
            Some(hex) => u32::from_str_radix(hex.trim_end_matches(')'), 16).unwrap(),
            None => t.parse().unwrap(),
        };
        for ((len, fnv), colours, reads) in programs {
            let rules: Vec<&Code> = code_rules_for_key(len, fnv).collect();
            assert!(rules.iter().all(|r| r.every_host && r.to == r.from + 4 * r.words.len() && r.to <= len));
            assert!(rules.windows(2).all(|w| w[0].to <= w[1].from), "in the order of the code");
            let [of_index, to_entry, end, rest @ ..] = &rules[..] else { panic!("the fill") };
            let (of_index, to_entry, end) = (text(of_index), text(to_entry), text(end));
            // x = index & mask, y = index >> shift
            let ([and, x_reg, mask, index], [shift_right, y_reg, right, same]) = (&of_index[0][..], &of_index[1][..]) else {
                panic!("{of_index:?}")
            };
            assert_eq!((and.as_str(), shift_right.as_str(), index), ("v_and_b32", "v_lshrrev_b32", same));
            let [shift_add, _, x, left, y] = &to_entry[0][..] else { panic!("{to_entry:?}") };
            assert_eq!((shift_add.as_str(), x, y), ("v_lshl_add_u32", x_reg, y_reg));
            let ([write, _, _, positions], [test, _, bound, tested]) = (&end[0][..], &end[1][..]) else { panic!("{end:?}") };
            assert_eq!((write.as_str(), test.as_str(), tested), ("ds_write_b32", "v_cmpx_le_u32", index));

            let mut cached = std::collections::HashMap::new();
            for thread in 0..64u32 {
                for index in (thread..).step_by(64) {
                    let (x, y) = (index & number(mask), index >> number(right));
                    assert_eq!(cached.insert((x, y), (x << number(left)) + y), None, "filled twice");
                    if number(bound) <= index {
                        break;
                    }
                }
            }
            for x in 0..12 {
                for y in 0..12 {
                    assert!(cached.contains_key(&(x, y)), "{fnv:x}: nothing fills ({x}, {y})");
                }
            }
            let entries: std::collections::BTreeSet<u32> = cached.values().copied().collect();
            assert_eq!(entries.len(), cached.len(), "{fnv:x}: two texels share an entry");
            let most = *entries.last().unwrap();
            let at = number(positions.strip_prefix("offset:").unwrap());
            assert!(colours + 12 * most + 12 <= at, "{fnv:x}: a colour runs into the positions");
            assert!(at + 4 * most + 4 <= lds_bytes_for_key(len, fnv).unwrap(), "{fnv:x}: past the group memory");

            let mut position_reads = 0;
            for line in rest.iter().flat_map(|r| text(r)) {
                match &line.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                    ["ds_read_b32", _, _, offset] => {
                        assert_eq!(offset, positions, "{fnv:x}");
                        position_reads += 1;
                    }
                    ["v_lshl_add_u32", _, x, by, y] => {
                        assert_ne!(x, y);
                        assert!(cached.iter().all(|(&(x, y), &e)| (x << number(by)) + y == e), "{fnv:x}: {line:?}");
                    }
                    ["v_add_lshl_u32", _, _, _, by] | ["v_lshlrev_b32", _, by, _] => {
                        assert!((0..12).all(|x| x << number(by) == cached[&(x, 0)]), "{fnv:x}: {line:?}");
                    }
                    other => panic!("{fnv:x}: {other:?}"),
                }
            }
            assert_eq!(position_reads, reads, "{fnv:x}");
        }
    }

    /// The group memory those rules use reaches the translation and the program's digest, on any
    /// host; every other program keeps what its header asks for and has no such entry.
    #[test]
    fn the_reflection_cache_is_given_its_group_memory() {
        let header = crate::native::ComputeIo { rsrc2: 3 << 15, threads: [8, 8, 1] };
        assert_eq!(lds_bytes(&[0; 8], &header), 1536);
        let tags_of = |len: usize, fnv: u64| {
            let mut tags = Vec::new();
            rules_digest_with_scoped(
                0,
                Some((len as u32, fnv)),
                ProgramFacts::of(None),
                Rules::default(),
                false,
                scoped_rayquery_digest(),
                scoped_sites_plan_digest(),
                scoped_alike_digest(),
                scoped_own_bits_digest(),
                scoped_pairs_digest(),
                scoped_intersect_digest(),
                scoped_perm_digest(),
                scoped_counted_digest(),
                Some(&mut tags),
            );
            tags
        };
        for r in REFLECTION_CACHE {
            assert_eq!(lds_bytes_for_key(r.len, r.fnv), Some(4608));
            assert_eq!(tags_of(r.len, r.fnv).iter().filter(|&&t| t == 45).count(), 1);
        }
        for r in CODE {
            assert_eq!(lds_bytes_for_key(r.len, r.fnv), None);
            assert!(!tags_of(r.len, r.fnv).contains(&45));
        }
    }

    /// The two translated writers of the shadow-mask atlas (issue #2806) store
    /// `round(63 v) << 2 | (3 - class)`, and what they replace it with is the code meant.
    #[test]
    fn the_shadow_atlas_writers_store_the_linear_value_above_the_inverted_class() {
        let text = |len: usize, fnv: u64| -> Vec<(usize, Vec<String>)> {
            SHADOW_ATLAS
                .iter()
                .filter(|r| r.len == len && r.fnv == fnv)
                .map(|r| {
                    assert_eq!(r.words.len() * 4, r.to - r.from, "{:#x}: no word left over", r.from);
                    assert!(r.every_host);
                    let code: Vec<u8> =
                        r.words.iter().chain(&[0xBF81_0000]).flat_map(|w| w.to_le_bytes()).collect();
                    let mut lines: Vec<String> =
                        crate::gfx10::decode(&code).unwrap().iter().map(|i| i.text(len == 29632)).collect();
                    assert_eq!(lines.pop().as_deref(), Some("s_endpgm"));
                    (r.from, lines)
                })
                .collect()
        };
        let line = |s: &str| s.to_owned();
        assert_eq!(
            text(29632, 0x40c3_10aa_bce1_82f4),
            [
                (0x60d0, vec![line("s_mov_b64 s[36:37], exec")]),
                (
                    0x60d8,
                    vec![
                        line("v_fma_f32 v5, lit(0x427c0000), v5, 0.5"),
                        line("v_cvt_u32_f32 v5, v5"),
                        line("v_lshl_or_b32 v5, v5, 2, 3"),
                    ]
                ),
                (0x6318, vec![line("s_mov_b64 exec, s[36:37]")]),
            ]
        );
        assert_eq!(
            text(32896, 0x342a_9848_c7dc_1377),
            [
                (0x6ccc, vec![line("s_and_b32 s39, s80, exec_lo")]),
                (
                    0x6cd4,
                    vec![
                        line("s_mov_b32 s36, exec_lo"),
                        line("v_fma_f32 v9, lit(0x427c0000), v9, 0.5"),
                        line("v_cvt_u32_f32 v5, v9"),
                        line("v_lshl_or_b32 v5, v5, 2, 3"),
                    ]
                ),
                (0x6f50, vec![line("v_mov_b32 v6, v7")]),
                (0x6f80, vec![line("v_sub_nc_u32 v7, 3, v7")]),
                (0x6f94, vec![line("v_lshl_or_b32 v6, v6, 2, v7")]),
            ]
        );
    }

    /// The programs of the lamps' shadows with fenced group memory are each named once, and that
    /// they are reaches their digest and no other's.
    #[test]
    fn the_lamp_shadow_fence_reaches_its_programs_digests_alone() {
        let digest = |len: usize, fnv: u64| {
            cached_rules_digest(0, Some((len as u32, fnv)), ProgramFacts::of(None), Rules::default(), false)
        };
        let other = digest(8, 1);
        for (n, &(len, fnv)) in LAMP_SHADOW_FENCE.iter().enumerate() {
            assert!(len % 4 == 0 && !LAMP_SHADOW_FENCE[..n].contains(&(len, fnv)));
            assert!(has_code_rule(Some((len as u32, fnv))));
            assert_ne!(digest(len, fnv), other, "{fnv:016x}");
            assert_eq!(digest(len, fnv ^ 1), other, "{fnv:016x}");
        }
        assert!(!fences_group_memory(&[0; 8]));
    }

    /// The two writers take the replacements' layout only while those are said to be used, and
    /// no other program's rules depend on it.
    #[test]
    fn the_shadow_atlas_writers_are_changed_only_beside_their_replacements() {
        let writers = [(29632, 0x40c3_10aa_bce1_82f4, 3), (32896, 0x342a_9848_c7dc_1377, 5)];
        assert_eq!(SHADOW_ATLAS.len(), 8);
        for (len, fnv, rules) in writers {
            assert!(CODE.iter().all(|r| (r.len, r.fnv) != (len, fnv)));
            assert!(has_code_rule(Some((len as u32, fnv))), "keyed by its code either way");
            assert_eq!(code_rules_with(len, fnv, false, false, false).count(), 0);
            assert_eq!(code_rules_with(len, fnv, true, false, false).count(), rules);
        }
        for r in CODE {
            assert_eq!(code_rules_with(r.len, r.fnv, true, false, false).count(), code_rules_with(r.len, r.fnv, false, false, false).count());
        }
        let used = || writers.map(|(len, fnv, _)| code_rules_for_key(len, fnv).count());
        assert_eq!(used(), [0, 0], "off until said");
        use_linear_shadow_atlas(true);
        let on = used();
        use_linear_shadow_atlas(false);
        assert_eq!((on, used()), ([3, 5], [0, 0]));
    }

    /// The programs with whole record indices are each named once, and that they are reaches
    /// their digest and no other's.
    #[test]
    fn whole_records_reach_their_programs_digests_alone() {
        let digest = |len: usize, fnv: u64| {
            cached_rules_digest(0, Some((len as u32, fnv)), ProgramFacts::of(None), Rules::default(), false)
        };
        let other = digest(8, 1);
        for (n, &(len, fnv)) in WHOLE_RECORDS.iter().enumerate() {
            assert!(len % 4 == 0 && !WHOLE_RECORDS[..n].contains(&(len, fnv)));
            assert!(has_code_rule(Some((len as u32, fnv))));
            assert_ne!(digest(len, fnv), other, "{fnv:016x}");
            assert_eq!(digest(len, fnv ^ 1), other, "{fnv:016x}");
        }
        assert!(!whole_records(&[0; 8]));
    }

    /// No replacement numbers a pixel's ray record by a float product: `3.0 * (y * width + x)`
    /// rounds from 2^24 on, and the materials' own programs read the record at the whole number.
    #[test]
    fn the_replacements_number_ray_records_in_integers() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../shaders/replace");
        let mut whole = 0;
        for file in std::fs::read_dir(dir).expect(dir) {
            let path = file.unwrap().path();
            if path.extension().is_none_or(|e| e != "hlsl") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for line in text.lines() {
                whole += usize::from(line.contains("(3u * uint(_") || line.contains("= 3u * uint(_"));
                let Some((_, factor)) = line.split_once("= 3.0f * _") else { continue };
                let index = format!("float _{} = mad(", factor.trim_end().trim_end_matches(';'));
                let made = text.lines().find(|l| l.trim_start().starts_with(&index));
                assert!(made.is_none(), "{}: {}", path.display(), line.trim());
            }
        }
        assert_eq!(whole, 12, "the replacements that write or read a record");
    }

    /// The local-shadow classifier and the whole-tile screen trace run as console waves.
    #[test]
    fn the_local_shadow_tile_programs_run_as_console_waves() {
        assert_eq!(rule_of(0x2620_6188_6907_2a85), Some(Rule::LanePairs));
        assert_eq!(rule_of(0xeb9a_057a_81d1_8c42), Some(Rule::WaveWide));
        assert!(idle_lds_reads_of(0xeb9a_057a_81d1_8c42));
    }

    /// The word that keeps every lane in the scattering writes what the title's own writes
    /// there: the saved mask, EXEC and SCC, so nothing after it reads an older SCC.
    #[test]
    fn heat_haze_split_writes_what_the_titles_does() {
        let written = |word: u32| {
            let code: Vec<u8> = [word, 0xbf81_0000].iter().flat_map(|w| w.to_le_bytes()).collect();
            let program = crate::ir::build(&code, true, 16).expect("ir::build");
            let inst = &program.blocks[0].insts[0];
            (inst.name().to_owned(), inst.writes.iter().map(|w| w.0).collect::<Vec<_>>())
        };
        let (title, title_writes) = written(0xbeca_246a);
        let (ours, our_writes) = written(0xbeca_257e);
        assert_eq!((title.as_str(), ours.as_str()), ("s_and_saveexec_b64", "s_or_saveexec_b64"));
        assert!(title_writes.contains(&crate::ir::Reg::Scc));
        assert_eq!(our_writes, title_writes);
        // The plain move this could be mistaken for leaves SCC as it was.
        assert!(!written(0xbeca_047e).1.contains(&crate::ir::Reg::Scc));
        assert!(HEAT_HAZE.iter().any(|r| r.words == [0xbeca_257e]));
    }

    /// The switch adds one rule of one word to each of its programs and nothing to any other:
    /// a conditional branch made unconditional over the same distance, or the compute
    /// programs' split into lanes with and without haze sending every lane the first way.
    #[test]
    fn heat_haze_rules_only_take_the_programs_own_path() {
        assert_eq!(HEAT_HAZE.len(), 6);
        for (n, rule) in HEAT_HAZE.iter().enumerate() {
            assert!(rule.every_host && rule.to == rule.from + 4 && rule.to < rule.len);
            let &[word] = rule.words else { panic!("one word") };
            assert!(
                word >> 16 == 0xbf82 || word == 0xbeca_257e || word == S_NOP,
                "{word:#010x}: s_branch, s_or_saveexec_b64 s[74:75], exec or s_nop"
            );
            assert!(HEAT_HAZE[..n].iter().all(|r| r.fnv != rule.fnv));
            assert!(CODE.iter().all(|r| (r.len, r.fnv) != (rule.len, rule.fnv)));
            assert!(has_code_rule(Some((rule.len as u32, rule.fnv))));
            assert_eq!(code_rules_with(rule.len, rule.fnv, false, false, false).count(), 0);
            assert_eq!(code_rules_with(rule.len, rule.fnv, false, false, true).count(), 1);
        }
        for rule in CODE {
            assert_eq!(
                code_rules_with(rule.len, rule.fnv, false, false, true).count(),
                code_rules_with(rule.len, rule.fnv, false, false, false).count()
            );
        }
    }

    /// The switch adds one rule to each of its programs, a branch made one that is always taken
    /// over the same distance, and nothing to any other.
    #[test]
    fn lamp_contact_rules_only_make_a_branch_unconditional() {
        assert_eq!(LAMP_CONTACT.len(), 6);
        for (n, rule) in LAMP_CONTACT.iter().enumerate() {
            assert!(rule.every_host && rule.to == rule.from + 4 && rule.to < rule.len);
            let &[word] = rule.words else { panic!("one word") };
            let distance = word & 0xffff;
            assert_eq!(word >> 16, 0xbf82, "s_branch");
            assert!(rule.to + 4 * distance as usize <= rule.len && distance < 0x8000);
            assert!(LAMP_CONTACT[..n].iter().all(|r| r.fnv != rule.fnv));
            assert!(CODE.iter().all(|r| (r.len, r.fnv) != (rule.len, rule.fnv)));
            assert!(has_code_rule(Some((rule.len as u32, rule.fnv))));
            assert_eq!(code_rules_with(rule.len, rule.fnv, false, false, false).count(), 0);
            assert_eq!(code_rules_with(rule.len, rule.fnv, false, true, false).count(), 1);
        }
        for rule in CODE {
            assert_eq!(
                code_rules_with(rule.len, rule.fnv, false, true, false).count(),
                code_rules_with(rule.len, rule.fnv, false, false, false).count()
            );
        }
    }

    /// The switch adds two rules to one program and nothing to any other: a multiplication
    /// becomes a branch to unused words behind the program's end, which do it or leave it out and
    /// come back to the instruction after it.
    #[test]
    fn low_light_history_goes_past_the_end_and_comes_back() {
        let [there, detour] = LOW_LIGHT_HISTORY else { panic!("a branch and its detour") };
        assert_eq!((there.len, there.fnv), (detour.len, detour.fnv));
        assert!(there.every_host && detour.every_host);
        assert!(there.to <= detour.from && detour.to <= there.len);
        assert_eq!((there.to - there.from, detour.to - detour.from), (4, 4 * detour.words.len()));
        let text = |words: &[u32]| -> Vec<String> {
            let code: Vec<u8> = words.iter().chain(&[0xBF81_0000]).flat_map(|w| w.to_le_bytes()).collect();
            crate::gfx10::decode(&code).unwrap().iter().map(|i| i.text(true)).collect()
        };
        assert_eq!(text(&detour.words[..1])[0], "s_cmp_le_i32 s42, 0");
        assert_eq!(text(&detour.words[2..3])[0], "v_mul_legacy_f32 v35, v35, v52");
        // where a branch at `at` goes, and which it is
        let branch = |at: usize, word: u32| (word >> 16, at.wrapping_add_signed(4 + 4 * isize::from(word as u16 as i16)));
        assert_eq!(branch(there.from, there.words[0]), (0xBF82, detour.from), "s_branch");
        assert_eq!(branch(detour.from + 4, detour.words[1]), (0xBF85, detour.from + 12), "s_cbranch_scc1");
        assert_eq!(branch(detour.from + 12, detour.words[3]), (0xBF82, there.to), "s_branch");
        for (on, rules) in [(true, 2), (false, 0)] {
            assert_eq!(low_light_history_rules(there.len, there.fnv, on).count(), rules);
            assert_eq!(low_light_history_rules(there.len, there.fnv ^ 1, on).count(), 0);
        }
        assert!(has_code_rule(Some((there.len as u32, there.fnv))), "keyed by its code either way");
        assert!(CODE.iter().all(|r| (r.len, r.fnv) != (there.len, there.fnv)));
    }

    /// The light probes' rules at Ultra are for three programs, apart from each other and from
    /// every other table, inside their program or right behind its end, and gone with the switch.
    #[test]
    fn the_probes_of_ultra_have_rules_in_three_programs_only() {
        let programs = [
            (488960, 0xcd23_0f7c_c5d9_725e, 6),
            (333760, 0x8631_d364_a1b0_2e46, 2),
            (14528, 0x6adf_0d11_6bee_b3e7, 7),
        ];
        for (len, fnv, n) in programs {
            assert_eq!(gi_ultra_rules(len, fnv, true).count(), n);
            assert_eq!(gi_ultra_rules(len, fnv, false).count(), 0);
            assert_eq!(gi_ultra_rules(len, fnv ^ 1, true).count(), 0);
            assert!(has_code_rule(Some((len as u32, fnv))), "keyed by its code either way");
            assert!(CODE.iter().chain(REFLECTION_CACHE).chain(LOW_LIGHT_HISTORY).all(|r| r.fnv != fnv));
        }
        for (hash, (len, fnv, n)) in GI_ULTRA_PROGRAMS.into_iter().zip(programs) {
            let code = Some((len as u32, fnv));
            assert_eq!(gi_ultra_stretches_if(true, hash, code), Some(n));
            assert_eq!(gi_ultra_stretches_if(true, hash, Some((len as u32, fnv ^ 1))), Some(0));
            assert_eq!(gi_ultra_stretches_if(false, hash, code), None);
            assert_eq!(gi_ultra_stretches_if(true, hash ^ 1, code), None);
        }
        let all: Vec<&Code> = GI_ULTRA_PROBES.iter().chain(GI_ULTRA_LIGHT_PROBES).collect();
        assert_eq!(all.len(), 15);
        for (i, r) in all.iter().enumerate() {
            let at = format!("{:#018x} at {:#x}", r.fnv, r.from);
            assert!(r.every_host && r.from < r.to && r.from % 4 == 0 && r.to % 4 == 0, "{at}");
            assert!(r.to <= r.len || r.from == r.len, "{at}: neither in the code nor right behind it");
            assert!(r.words.len() * 4 <= r.to - r.from, "{at}: too many words");
            assert!(all[i + 1..].iter().all(|b| r.fnv != b.fnv || r.to <= b.from || b.to <= r.from), "{at}: overlaps");
        }
        assert_eq!(GI_ULTRA_LIGHT_PROBE_BYTES, (0x1400u32 + 12 * 32 * 32).next_multiple_of(512));
    }

    /// The stretch behind a program's end is reached from the place it stands in for and leads
    /// back to the instruction after it: the decoder walks the jump, the stretch and the way back.
    #[test]
    fn the_stretches_behind_the_end_lead_back() {
        use crate::gfx10::{Flow, control, decode};
        for (len, fnv, from, back) in
            [(488960, 0xcd23_0f7c_c5d9_725e, 0x2f8, 0x34c), (333760, 0x8631_d364_a1b0_2e46, 0xc50, 0xc68)]
        {
            let mut code: Vec<u8> = S_NOP.to_le_bytes().repeat(len / 4);
            code[len - 4..].copy_from_slice(&0xBF81_0000u32.to_le_bytes()); // s_endpgm
            for rule in gi_ultra_rules(len, fnv, true) {
                put(&mut code, rule);
            }
            let list = decode(&code).unwrap();
            let jumps: Vec<(usize, usize)> = list
                .iter()
                .enumerate()
                .filter(|(_, i)| i.name() == Some("s_setpc_b64"))
                .map(|(n, i)| match control(i, code.len(), |at| list[..n].iter().rfind(|b| b.offset < at)).unwrap() {
                    Flow::Jump(to) => (i.offset, to),
                    _ => panic!("{:#x} leads nowhere", i.offset),
                })
                .collect();
            assert_eq!(jumps, [(from + 16, len), (code.len() - 4, back)], "{fnv:#018x}");
        }
    }

    /// The three optional sets are independent: each adds only its own rules, whatever is said
    /// of the others.
    #[test]
    fn optional_rule_sets_do_not_touch_each_other() {
        for (n, table) in [SHADOW_ATLAS, LAMP_CONTACT, HEAT_HAZE].into_iter().enumerate() {
            for rule in table {
                let own: Vec<_> = table.iter().filter(|r| (r.len, r.fnv) == (rule.len, rule.fnv)).map(|r| (r.from, r.to)).collect();
                for gates in 0..8u32 {
                    let on = |set: usize| gates >> set & 1 == 1;
                    let got: Vec<_> = code_rules_with(rule.len, rule.fnv, on(0), on(1), on(2)).map(|r| (r.from, r.to)).collect();
                    assert_eq!(got, if on(n) { own.clone() } else { Vec::new() }, "set {n}, gates {gates:03b}");
                }
            }
        }
    }

    /// The decoration blur's two programs, and no other, read their table's SRV with bounds.
    #[test]
    fn bounded_scalar_reads_name_the_decoration_blur_only() {
        for h in [0xfd67_a8f1_ed9d_bd52, 0x99c7_7b68_6a2d_332c] {
            let on = Lowering { bounded_scalar_reads: true, ..Lowering::default() };
            assert_eq!(lowering_of(h), on, "{h:016x}");
        }
        assert!(!lowering_of(0xfd67_a8f1_ed9d_bd53).bounded_scalar_reads);
        assert_eq!(BOUNDED_SCALAR_READS.len(), 2);
    }

    #[test]
    fn ssr_prepass_hashes_resolve_to_wave_wide() {
        for h in [0x7168_dd78_1ca7_efb9, 0xd2b1_69b8_2f67_ec5b] {
            for (nvidia, light) in [(false, false), (false, true), (true, false), (true, true)] {
                assert_eq!(rule_for_host(h, nvidia, light), Some(Rule::WaveWide), "{h:#018x}");
            }
            assert!(idle_lds_reads_of(h), "{h:#018x}");
            assert!(stripped_gone_of(h), "{h:#018x}");
        }
    }

    #[test]
    fn uint_image_names_water_distance_baker_slots_only() {
        assert_eq!(lowering_of(0x6daa_3425_0391_4b24).uint_image, Some((4, 0)));
        assert_eq!(lowering_of(0x2dc3_0032_8b06_cea3).uint_image, Some((4, 8)));
        assert_eq!(lowering_of(0x6daa_3425_0391_4b25).uint_image, None);
    }
}

#[cfg(test)]
mod tiled_shadow_tests {
    use super::{Rule, rule_for_host, stripped_gone_of};

    /// Keep the stripped forms' marks even for programs that try lane pairs first.
    const SHADOWS: [u64; 9] = [
        0xd7db57731ada919b,
        0xb4b0427232707598,
        0xabd7a22106898c66,
        0xf133e35efed2a48a,
        0x20b78ee12ecdb57d,
        0xce79e9eba7ae0348,
        0xfa0bd10a35bfef3c,
        0x922e1d0ee1e19a85,
        0xbe6ce5d849d51127,
    ];

    #[test]
    fn cascades_alpha_pairs_on_nvidia_only() {
        let alpha = 0x922e_1d0e_e1e1_9a85;
        assert_eq!(rule_for_host(alpha, true, false), Some(Rule::LanePairs));
        assert_eq!(rule_for_host(alpha, false, false), None);
        for h in SHADOWS.into_iter().filter(|&h| h != alpha) {
            assert_eq!(rule_for_host(h, true, false), rule_for_host(h, false, false));
        }
    }

    /// The light forms take the rule of the fifteen named programs and of no other.
    #[test]
    fn light_forms_leave_out_the_named_rules_only() {
        let mut left_out = 0;
        for &(h, rule) in super::WHOLE {
            assert_eq!(rule_for_host(h, false, false), Some(rule), "{h:#018x}");
            let light = rule_for_host(h, false, true);
            if super::light_on_asking(h) {
                assert!(matches!(rule, Rule::WaveWide | Rule::LanePairs), "{h:#018x}");
                assert_eq!(light, None, "{h:#018x}");
                left_out += 1;
            } else {
                assert_eq!(light, Some(rule), "{h:#018x}");
            }
        }
        assert_eq!(left_out, 15);
        assert_eq!(rule_for_host(0xd2b1_69b8_2f67_ec5b, false, true), Some(Rule::WaveWide));
        assert_eq!(rule_for_host(0x804b_342c_b4b9_d1e9, false, true), Some(Rule::LanePairs));
    }

    #[test]
    fn every_shadow_program_is_stripped_gone() {
        for h in SHADOWS {
            assert!(stripped_gone_of(h), "{h:#018x}");
        }
    }
}
