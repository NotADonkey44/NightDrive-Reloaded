//! Control-flow structurisation (decision 0003): the program as one lane
//! runs it, without EXEC.
//!
//! Lane masks (EXEC, compare and carry results, the SGPRs they are saved
//! in) become per-lane booleans ([`Bools`]). A branch on a wave-wide test of
//! a mask (`s_cbranch_execz`, `vccz`, SCC of a mask operation) becomes a
//! branch on the lane's own bit: compiled code only skips work that lanes
//! outside the mask would not change, or tests a value that is the same in
//! every lane, so either way each lane can decide alone. A path-sensitive
//! pass then proves, for each vector instruction, that EXEC holds in every
//! lane that reaches it; what it cannot prove stays as the instruction's
//! guard, a per-lane `if` around it.
//!
//! The control-flow graph keeps its shape and must be reducible (DXIL's
//! only requirement). Helper lanes of a pixel shader count as live: on PC
//! their side effects are dropped too, and what they compute is only read
//! through derivatives and quad reads.
//!
//! A pixel program's kill is the exception to "each lane can decide alone"
//! ([`live_quad_sources`]): the console clears the killed lanes from its live
//! mask, leaves when no lane of the wave is live, and otherwise goes on in
//! whole-quad mode (`s_wqm` of the live mask into EXEC), so a killed lane of a
//! quad that still has a live lane runs on and its quad reads its values. The
//! lane's condition for leaving is that no lane of its quad is live
//! ([`Atom::QuadLive`]), not that its own bit is clear.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use crate::ShaderError;
use crate::gfx10::{Fields, NULL, Operand};
use crate::ir::{EXEC, Exit, Inst, Program, Reg, VCC, Value};

/// A per-lane boolean: a node of [`Bools`]. Equal functions are equal nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bool(u32);

impl Bool {
    pub const FALSE: Bool = Bool(0);
    pub const TRUE: Bool = Bool(1);
}

/// What a variable of [`Bools`] stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Atom {
    /// The lane's bit of the compare or carry result in this VALU-written
    /// value, before EXEC masking.
    Lane(Value),
    /// An SCC value, the same in every lane.
    Uniform(Value),
    /// A lane mask joined at a block entry, by its low dword's phi.
    Phi(Value),
    /// `s_wqm` result: some lane of the quad is in the source mask.
    Quad(Value),
    /// Some lane of the quad has its bit of this mask value set: a pixel program's live
    /// mask after a kill, which `s_wqm` widens into EXEC ([`live_quad_sources`]). The
    /// branch that leaves where SCC of the kill says no lane is live is taken by the
    /// lanes of the quads without a live lane.
    QuadLive(Value),
    /// A mask the pass cannot see into (loaded, built from scalars, an
    /// EXEC write it does not follow): the lane's bit of the register pair
    /// as it is read where the mask is used, (low dword, high dword); in
    /// wave32 both are the one dword. Lanes 32-63 take theirs from the high
    /// dword, whichever instruction wrote it: the halves of a mask moved
    /// apart (two `s_mov_b32`, a parked pair restored as two scalars) are
    /// still the pair the use reads.
    Opaque(Value, Value),
    /// A constant mask other than all lanes or none.
    Constant(u64),
    /// Of a register (low dword, high dword; one dword twice in wave32) that holds a number on
    /// some ways to it and a lane mask on others ([`Structured::mixed`]): where a number came,
    /// whether it is equal to this word, which is one answer for the wave. Where a mask came it
    /// holds: nothing is said there beyond the lane's own bit.
    Same(Value, Value, Word),
}

/// What [`Atom::Same`] compares a register with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Word {
    /// (In wave32 the low dword alone.)
    Constant(u64),
    /// A number in a register: low dword, high dword.
    Register(Value, Value),
}

impl Atom {
    /// The values the atom's lane bit is read from: one, both dwords of an
    /// opaque mask or of each register compared, none for a constant.
    pub fn values(self) -> impl Iterator<Item = Value> {
        let pair = |lo: Value, hi: Value| [Some(lo), (hi != lo).then_some(hi)];
        let none = [None, None];
        let (a, b) = match self {
            Atom::Lane(v) | Atom::Uniform(v) | Atom::Phi(v) | Atom::Quad(v) | Atom::QuadLive(v) => {
                ([Some(v), None], none)
            }
            Atom::Opaque(lo, hi) | Atom::Same(lo, hi, Word::Constant(_)) => (pair(lo, hi), none),
            Atom::Same(lo, hi, Word::Register(l, h)) => (pair(lo, hi), pair(l, h)),
            Atom::Constant(_) => (none, none),
        };
        a.into_iter().chain(b).flatten()
    }
}

/// Reduced ordered binary decision diagrams over [`Atom`]s.
#[derive(Debug, Clone)]
pub struct Bools {
    /// (variable, low, high); nodes 0 and 1 are the constants.
    nodes: Vec<(u32, Bool, Bool)>,
    /// Every node but the constants, found by its (variable, low, high): an open-addressed
    /// table, at most half full, of node numbers with the top bits of their hash above them
    /// ([`unique_slot`]; 0, which names a constant, is an empty slot). It holds exactly the
    /// nodes past the constants, so it is made again from `nodes` when it grows.
    unique: Vec<u32>,
    /// The results of [`Self::ite`] lately asked for, (f, g, h, result), an entry by the hash
    /// of its arguments that a later one overwrites (`u32::MAX`: empty). A result it lost is
    /// made again from nodes that are all still in `unique`, so it makes no new node: the
    /// nodes and their numbers are those of a memo that forgets nothing.
    memo: Vec<[u32; 4]>,
    /// Results stored in `memo` since it last grew.
    memo_stored: usize,
    atoms: Vec<Atom>,
    /// Reverse-postorder index of the block that defines each atom.
    born: Vec<usize>,
    ids: Map<Atom, u32>,
    overflow: bool,
    /// Whether a later atom is nearer the root ([`Self::var_of`]). The functions are the
    /// same either way; what differs is how many nodes they take.
    latest_first: bool,
}

/// The tables below have small integer keys; SipHash dominated run time.
type Map<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;
type Set<K> = HashSet<K, BuildHasherDefault<Fx>>;

/// FxHash's multiply-rotate step.
#[derive(Default)]
struct Fx(u64);

impl Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0.rotate_left(26)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

const TERMINAL: u32 = u32::MAX;
/// The variable of the first atom of a table that puts a later atom nearer the root; each
/// atom after it has the variable below the last one's ([`Bools::var_of`]). All of them are
/// below [`TERMINAL`], the variable of the constants.
const LATEST_FIRST: u32 = TERMINAL - 1;
const MAX_NODES: usize = 1 << 21;
/// Case splits [`Bools::meet`] makes before it gives up.
const MAX_MEET: usize = 1 << 16;
/// Conditions [`Meets`] keeps; past that, they are searched anew.
const MAX_MEETS: usize = 1 << 18;

/// What [`Bools::meet`] found out about one [`Bools`], for its later calls:
/// the conditions no lane satisfies.
#[derive(Debug, Default)]
pub struct Meets {
    /// (only looked up in and added to, never walked: its hash orders nothing)
    none: HashSet<Box<[u32]>, BuildHasherDefault<FxWords>>,
}

/// [`Fx`] eight bytes a step: a condition set of [`Meets`] is hashed as one slice, which
/// [`Fx`] takes a byte at a time.
#[derive(Default)]
struct FxWords(Fx);

impl Hasher for FxWords {
    fn finish(&self) -> u64 {
        self.0.finish()
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut words = bytes.chunks_exact(8);
        for w in &mut words {
            self.0.write_u64(u64::from_le_bytes(w.try_into().expect("eight bytes")));
        }
        let rest = words.remainder();
        if !rest.is_empty() {
            let mut last = [0; 8];
            last[..rest.len()].copy_from_slice(rest);
            self.0.write_u64(u64::from_le_bytes(last));
        }
    }

    fn write_u32(&mut self, n: u32) {
        self.0.write_u32(n);
    }

    fn write_u64(&mut self, n: u64) {
        self.0.write_u64(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.0.write_usize(n);
    }
}

/// Bits of a node number in a slot of [`Bools::unique`] (every node number is below
/// `MAX_NODES`); the hash bits above them tell most other nodes apart without reading them.
const NODE_BITS: u32 = MAX_NODES.trailing_zeros();
const _: () = assert!(MAX_NODES.is_power_of_two() && NODE_BITS < 32);
/// Slots in a fresh `unique` table; it doubles when more than half full.
const UNIQUE_MIN: usize = 1 << 8;

/// The hash of a node (variable, low, high) for [`Bools::unique`]: its low bits pick the
/// first slot to look at, its top bits go into the slot.
#[inline]
fn unique_hash(v: u32, lo: Bool, hi: Bool) -> u64 {
    // (node numbers fit in `NODE_BITS`; a variable past the bits left only shares a hash)
    let k = u64::from(lo.0) | u64::from(hi.0) << NODE_BITS | u64::from(v) << (2 * NODE_BITS);
    // MurmurHash3's finalizer: every bit of the key moves every bit of the hash.
    let k = (k ^ k >> 33).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    let k = (k ^ k >> 33).wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    k ^ k >> 33
}

/// The slot of node `b` of hash `h` in [`Bools::unique`].
#[inline]
fn unique_slot(h: u64, b: Bool) -> u32 {
    ((h >> (32 + NODE_BITS)) as u32) << NODE_BITS | b.0
}

/// Slots in a fresh `ite` cache ([`Bools::memo`]), kept small as most shaders never fill it:
/// it grows 4x when an eighth full, up to `MEMO_MAX`.
const MEMO_MIN: usize = 1 << 8;
/// Cap on the lossy `ite` cache (16 bytes a slot, so 16 MiB at most).
const MEMO_MAX: usize = 1 << 20;

/// The slot of `ite(f, g, h)` in a [`Bools::memo`] of `len` slots.
#[inline]
fn memo_slot(f: Bool, g: Bool, h: Bool, len: usize) -> usize {
    let x = (u64::from(f.0) | u64::from(g.0) << 32).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ u64::from(h.0).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    ((x ^ x >> 29) as usize) & (len - 1)
}

impl Bools {
    fn new() -> Self {
        Bools {
            nodes: vec![
                (TERMINAL, Bool::FALSE, Bool::FALSE),
                (TERMINAL, Bool::TRUE, Bool::TRUE),
            ],
            unique: vec![0; UNIQUE_MIN],
            memo: vec![[u32::MAX; 4]; MEMO_MIN],
            memo_stored: 0,
            atoms: Vec::new(),
            born: Vec::new(),
            ids: Map::default(),
            overflow: false,
            latest_first: false,
        }
    }

    /// An empty table that puts a later atom nearer the root: the order of the
    /// structurisation's own table ([`structure_wide`]).
    ///
    /// A branch tests an atom made after those of the conditions it is nested in. With that
    /// atom at the root, "the condition around it, and the test" is one node whose branch is
    /// the condition's own node. With it furthest from the root the test goes under every
    /// path of the condition, which is a copy of the whole condition for each block, each
    /// mask and each edge under it: the table of a deeply nested program then grows with the
    /// square of the depth, and every operation walks those copies.
    fn latest_at_root() -> Self {
        Bools {
            latest_first: true,
            ..Bools::new()
        }
    }

    /// Whether a later atom is nearer the root.
    pub(crate) fn latest_first(&self) -> bool {
        self.latest_first
    }

    /// The variable of the atom numbered `atom` (its place in `atoms`). A smaller variable
    /// is nearer the root: the number itself where an earlier atom is nearer, and counted
    /// down from [`LATEST_FIRST`] where a later one is. Nothing but this and
    /// [`Self::atom_of`] knows the order: every operation goes by the variables.
    #[inline]
    fn var_of(&self, atom: u32) -> u32 {
        if self.latest_first { LATEST_FIRST - atom } else { atom }
    }

    /// The number of the atom whose variable is `v` ([`Self::var_of`] the other way, which
    /// is the same subtraction).
    #[inline]
    fn atom_of(&self, v: u32) -> usize {
        self.var_of(v) as usize
    }

    /// An empty table of the same order in place, keeping the capacity of every table
    /// (never iterated, so their room changes no result).
    fn clear(&mut self) {
        self.nodes.truncate(2);
        self.unique.fill(0);
        self.memo.fill([u32::MAX; 4]);
        self.memo_stored = 0;
        self.atoms.clear();
        self.born.clear();
        self.ids.clear();
        self.overflow = false;
    }

    /// An empty table that has a variable for each atom of `self`, in the opposite order.
    fn reversed(&self) -> Self {
        let mut b = Bools::new();
        b.atoms = self.atoms.clone();
        b.born = self.born.clone();
        b.ids = self.ids.clone();
        b.latest_first = !self.latest_first;
        b
    }

    /// A table with the nodes and variables of `self`, without its memo of results.
    pub(crate) fn same_nodes(&self) -> Self {
        Bools {
            nodes: self.nodes.clone(),
            unique: self.unique.clone(),
            memo: vec![[u32::MAX; 4]; MEMO_MIN],
            memo_stored: 0,
            atoms: self.atoms.clone(),
            born: self.born.clone(),
            ids: self.ids.clone(),
            overflow: self.overflow,
            latest_first: self.latest_first,
        }
    }

    /// `x`, a node of `other`, as a node here: its Shannon expansion rebuilt in this
    /// table's order, so the same function. `memo` holds the nodes of `other` this
    /// made before. Every atom of `other` has a variable here.
    fn import(&mut self, other: &Bools, x: Bool, memo: &mut Map<Bool, Bool>) -> Bool {
        self.import_bounded(other, x, memo, MAX_NODES)
            .unwrap_or(Bool::FALSE)
    }

    /// Bounded [`Self::import`]: aborts and returns `None` if building `x` would grow
    /// `self.nodes` past `limit`, without poisoning `self.overflow` (unless `MAX_NODES`
    /// itself is reached) or inserting partial results into `memo`.
    fn import_bounded(
        &mut self,
        other: &Bools,
        x: Bool,
        memo: &mut Map<Bool, Bool>,
        limit: usize,
    ) -> Option<Bool> {
        if x == Bool::TRUE || x == Bool::FALSE {
            return Some(x);
        }
        if let Some(&r) = memo.get(&x) {
            return Some(r);
        }
        let (v, lo, hi) = other.nodes[x.0 as usize];
        let lo = self.import_bounded(other, lo, memo, limit)?;
        let hi = self.import_bounded(other, hi, memo, limit)?;
        let var = self.var_of(self.ids[&other.atoms[other.atom_of(v)]]);
        let var = self.mk_bounded(var, Bool::FALSE, Bool::TRUE, limit)?;
        let r = self.ite_bounded(var, hi, lo, limit)?;
        memo.insert(x, r);
        Some(r)
    }

    /// Number of non-constant BDD nodes reachable from `b` (stopping at nodes
    /// where `is_cached(n)` holds), capped at `cap`.
    pub(crate) fn uncached_ops(
        &self,
        b: Bool,
        cap: usize,
        mut is_cached: impl FnMut(Bool) -> bool,
    ) -> usize {
        if cap == 0 || b == Bool::FALSE || b == Bool::TRUE || is_cached(b) {
            return 0;
        }
        let mut seen: Set<Bool> = Set::default();
        let mut stack = vec![b];
        let mut count = 0usize;
        while let Some(cur) = stack.pop() {
            if cur == Bool::FALSE || cur == Bool::TRUE || is_cached(cur) || !seen.insert(cur) {
                continue;
            }
            count += 1;
            if count >= cap {
                return cap;
            }
            let (v, lo, hi) = self.nodes[cur.0 as usize];
            if v != TERMINAL {
                stack.push(lo);
                stack.push(hi);
            }
        }
        count
    }

    /// Looks up `(v, lo, hi)` in `self.unique` without creating any node.
    fn lookup_mk(&self, v: u32, lo: Bool, hi: Bool) -> Option<Bool> {
        if lo == hi {
            return Some(lo);
        }
        let h = unique_hash(v, lo, hi);
        let tag = unique_slot(h, Bool::FALSE);
        let mask = self.unique.len() - 1;
        let mut at = h as usize & mask;
        loop {
            let slot = self.unique[at];
            if slot == 0 {
                return None;
            }
            let b = Bool(slot & ((1 << NODE_BITS) - 1));
            if slot ^ b.0 == tag && self.nodes[b.0 as usize] == (v, lo, hi) {
                return Some(b);
            }
            at = (at + 1) & mask;
        }
    }

    /// Returns the existing node for `!b` if already present in this table,
    /// without mutating the table.
    pub(crate) fn lookup_not(&self, b: Bool) -> Option<Bool> {
        fn go(
            s: &Bools,
            b: Bool,
            memo: &mut Map<Bool, Bool>,
            budget: &mut usize,
        ) -> Option<Bool> {
            if b == Bool::FALSE {
                return Some(Bool::TRUE);
            }
            if b == Bool::TRUE {
                return Some(Bool::FALSE);
            }
            if let Some(&r) = memo.get(&b) {
                return Some(r);
            }
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            let (v, lo, hi) = s.nodes[b.0 as usize];
            let nlo = go(s, lo, memo, budget)?;
            let nhi = go(s, hi, memo, budget)?;
            let r = s.lookup_mk(v, nlo, nhi)?;
            memo.insert(b, r);
            Some(r)
        }
        let mut budget = 256usize;
        go(self, b, &mut Map::default(), &mut budget)
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn test_new() -> Self {
        Bools::new()
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn test_atom(&mut self, atom: Atom, born: usize) -> Bool {
        self.atom(atom, born)
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn test_ite(&mut self, f: Bool, g: Bool, h: Bool) -> Bool {
        self.ite(f, g, h)
    }

    /// The atom tested at the top of `b` and the results when it is false
    /// and true; `None` for the constants.
    pub fn node(&self, b: Bool) -> Option<(Atom, Bool, Bool)> {
        let (v, lo, hi) = self.nodes[b.0 as usize];
        (v != TERMINAL).then(|| (self.atoms[self.atom_of(v)], lo, hi))
    }

    /// The atoms `b` depends on, the earliest first (whatever the order of the table).
    pub fn support(&self, b: Bool) -> Vec<Atom> {
        let mut atoms: Vec<usize> = self.vars(b).into_iter().map(|v| self.atom_of(v)).collect();
        atoms.sort_unstable();
        atoms.into_iter().map(|a| self.atoms[a]).collect()
    }

    fn vars(&self, b: Bool) -> Vec<u32> {
        let mut seen: Set<Bool> = Set::default();
        let mut have: Set<u32> = Set::default();
        let (mut vars, mut stack) = (Vec::new(), vec![b]);
        while let Some(b) = stack.pop() {
            let (v, lo, hi) = self.nodes[b.0 as usize];
            if v == TERMINAL || !seen.insert(b) {
                continue;
            }
            if have.insert(v) {
                vars.push(v);
            }
            stack.extend([lo, hi]);
        }
        vars
    }

    fn atom(&mut self, atom: Atom, born: usize) -> Bool {
        let v = *self.ids.entry(atom).or_insert_with(|| {
            self.atoms.push(atom);
            self.born.push(born);
            (self.atoms.len() - 1) as u32
        });
        let var = self.var_of(v);
        self.mk(var, Bool::FALSE, Bool::TRUE)
    }

    fn mk(&mut self, v: u32, lo: Bool, hi: Bool) -> Bool {
        self.mk_bounded(v, lo, hi, MAX_NODES).unwrap_or(Bool::FALSE)
    }

    fn mk_bounded(&mut self, v: u32, lo: Bool, hi: Bool, limit: usize) -> Option<Bool> {
        if lo == hi {
            return Some(lo);
        }
        let h = unique_hash(v, lo, hi);
        let tag = unique_slot(h, Bool::FALSE);
        let mask = self.unique.len() - 1;
        let mut at = h as usize & mask;
        loop {
            let slot = self.unique[at];
            if slot == 0 {
                break;
            }
            let b = Bool(slot & ((1 << NODE_BITS) - 1));
            if slot ^ b.0 == tag && self.nodes[b.0 as usize] == (v, lo, hi) {
                return Some(b);
            }
            at = (at + 1) & mask;
        }
        if self.nodes.len() >= MAX_NODES {
            // The caller fails once it sees `overflow`.
            self.overflow = true;
            return None;
        }
        if self.nodes.len() >= limit {
            // Per-call budget exhausted: abort without poisoning `self.overflow`.
            return None;
        }
        let b = Bool(self.nodes.len() as u32);
        self.nodes.push((v, lo, hi));
        if 2 * (self.nodes.len() - 2) > self.unique.len() {
            self.remake_unique(2 * self.unique.len());
        } else {
            self.unique[at] = unique_slot(h, b);
        }
        Some(b)
    }

    /// `unique` made again, with `slots` slots, from `nodes`.
    fn remake_unique(&mut self, slots: usize) {
        self.unique.clear();
        self.unique.resize(slots, 0);
        let mask = slots - 1;
        for (b, &(v, lo, hi)) in self.nodes.iter().enumerate().skip(2) {
            let h = unique_hash(v, lo, hi);
            let mut at = h as usize & mask;
            while self.unique[at] != 0 {
                at = (at + 1) & mask;
            }
            self.unique[at] = unique_slot(h, Bool(b as u32));
        }
    }

    /// Cofactors of `b` for `v`, which is `b`'s top variable or above it.
    fn split(&self, b: Bool, v: u32) -> (Bool, Bool) {
        match self.nodes[b.0 as usize] {
            (bv, lo, hi) if bv == v => (lo, hi),
            _ => (b, b),
        }
    }

    fn ite(&mut self, f: Bool, g: Bool, h: Bool) -> Bool {
        self.ite_bounded(f, g, h, MAX_NODES).unwrap_or(Bool::FALSE)
    }

    /// [`Self::ite`] that gives up (`None`) once building it would grow `self.nodes`
    /// past `limit`; see [`Self::mk_bounded`].
    fn ite_bounded(&mut self, mut f: Bool, mut g: Bool, mut h: Bool, limit: usize) -> Option<Bool> {
        if f == g {
            g = Bool::TRUE;
        }
        if f == h {
            h = Bool::FALSE;
        }
        if f == Bool::TRUE || g == h {
            return Some(g);
        }
        if f == Bool::FALSE {
            return Some(h);
        }
        if (g, h) == (Bool::TRUE, Bool::FALSE) {
            return Some(f);
        }
        if h == Bool::FALSE && g.0 < f.0 {
            std::mem::swap(&mut f, &mut g);
        } else if g == Bool::TRUE && h.0 < f.0 {
            std::mem::swap(&mut f, &mut h);
        }
        let slot = memo_slot(f, g, h, self.memo.len());
        let e = self.memo[slot];
        if e[0] == f.0 && e[1] == g.0 && e[2] == h.0 {
            return Some(Bool(e[3]));
        }
        let top = |b: Bool| self.nodes[b.0 as usize].0;
        let v = top(f).min(top(g)).min(top(h));
        let ((f0, f1), (g0, g1), (h0, h1)) = (self.split(f, v), self.split(g, v), self.split(h, v));
        let lo = self.ite_bounded(f0, g0, h0, limit)?;
        let hi = self.ite_bounded(f1, g1, h1, limit)?;
        let r = self.mk_bounded(v, lo, hi, limit)?;
        self.memo_put(f, g, h, r);
        Some(r)
    }

    pub(crate) fn and(&mut self, mut a: Bool, mut b: Bool) -> Bool {
        if a == Bool::FALSE || b == Bool::FALSE {
            return Bool::FALSE;
        }
        if a == Bool::TRUE {
            return b;
        }
        if b == Bool::TRUE || a == b {
            return a;
        }
        if b.0 < a.0 {
            std::mem::swap(&mut a, &mut b);
        }
        let slot = memo_slot(a, b, Bool::FALSE, self.memo.len());
        let e = self.memo[slot];
        if e[0] == a.0 && e[1] == b.0 && e[2] == Bool::FALSE.0 {
            return Bool(e[3]);
        }
        let (va, a0, a1) = self.nodes[a.0 as usize];
        let (vb, b0, b1) = self.nodes[b.0 as usize];
        let (v, lo, hi) = match va.cmp(&vb) {
            std::cmp::Ordering::Less => (va, self.and(a0, b), self.and(a1, b)),
            std::cmp::Ordering::Greater => (vb, self.and(a, b0), self.and(a, b1)),
            std::cmp::Ordering::Equal => (va, self.and(a0, b0), self.and(a1, b1)),
        };
        let r = self.mk(v, lo, hi);
        self.memo_put(a, b, Bool::FALSE, r);
        r
    }

    pub(crate) fn or(&mut self, mut a: Bool, mut b: Bool) -> Bool {
        if a == Bool::TRUE || b == Bool::TRUE {
            return Bool::TRUE;
        }
        if a == Bool::FALSE {
            return b;
        }
        if b == Bool::FALSE || a == b {
            return a;
        }
        if b.0 < a.0 {
            std::mem::swap(&mut a, &mut b);
        }
        let slot = memo_slot(a, Bool::TRUE, b, self.memo.len());
        let e = self.memo[slot];
        if e[0] == a.0 && e[1] == Bool::TRUE.0 && e[2] == b.0 {
            return Bool(e[3]);
        }
        let (va, a0, a1) = self.nodes[a.0 as usize];
        let (vb, b0, b1) = self.nodes[b.0 as usize];
        let (v, lo, hi) = match va.cmp(&vb) {
            std::cmp::Ordering::Less => (va, self.or(a0, b), self.or(a1, b)),
            std::cmp::Ordering::Greater => (vb, self.or(a, b0), self.or(a, b1)),
            std::cmp::Ordering::Equal => (va, self.or(a0, b0), self.or(a1, b1)),
        };
        let r = self.mk(v, lo, hi);
        self.memo_put(a, Bool::TRUE, b, r);
        r
    }

    pub(crate) fn not(&mut self, a: Bool) -> Bool {
        if a == Bool::FALSE {
            return Bool::TRUE;
        }
        if a == Bool::TRUE {
            return Bool::FALSE;
        }
        let slot = memo_slot(a, Bool::FALSE, Bool::TRUE, self.memo.len());
        let e = self.memo[slot];
        if e[0] == a.0 && e[1] == Bool::FALSE.0 && e[2] == Bool::TRUE.0 {
            return Bool(e[3]);
        }
        let (va, a0, a1) = self.nodes[a.0 as usize];
        let lo = self.not(a0);
        let hi = self.not(a1);
        let r = self.mk(va, lo, hi);
        self.memo_put(a, Bool::FALSE, Bool::TRUE, r);
        r
    }

    // (the table grows, keeping its results, while it is an eighth full, up to its cap: a
    // larger one forgets less)
    #[inline]
    fn memo_put(&mut self, f: Bool, g: Bool, h: Bool, r: Bool) {
        self.memo_stored += 1;
        if self.memo_stored * 8 > self.memo.len() && self.memo.len() < MEMO_MAX {
            let grown = (self.memo.len() * 4).min(MEMO_MAX);
            let old = std::mem::replace(&mut self.memo, vec![[u32::MAX; 4]; grown]);
            for e in old.into_iter().filter(|e| e[0] != u32::MAX) {
                let at = memo_slot(Bool(e[0]), Bool(e[1]), Bool(e[2]), self.memo.len());
                self.memo[at] = e;
            }
            self.memo_stored = 0;
        }
        let slot = memo_slot(f, g, h, self.memo.len());
        self.memo[slot] = [f.0, g.0, h.0, r.0];
    }

    pub(crate) fn xor(&mut self, a: Bool, b: Bool) -> Bool {
        let nb = self.not(b);
        self.ite(a, nb, b)
    }

    /// Whether some lane can satisfy every `(b, holds)` of `all` at once:
    /// `b` where `holds`, its negation where not. Yes when the search grows
    /// too large to finish.
    pub fn meet(&self, all: &[(Bool, bool)]) -> bool {
        self.meet_seen(all, &mut Meets::default())
    }

    /// [`Self::meet`], which looks up in `seen` what earlier calls on these
    /// `Bools` found out and adds what it finds. Where `meet` answers that no
    /// lane satisfies them, so does this; it can also answer so where `meet`
    /// gives up.
    pub fn meet_seen(&self, all: &[(Bool, bool)], seen: &mut Meets) -> bool {
        self.meet_within(all, MAX_MEET, seen)
    }

    /// [`Self::meet_seen`] with `budget` case splits.
    fn meet_within(&self, all: &[(Bool, bool)], mut budget: usize, seen: &mut Meets) -> bool {
        let mut work = all
            .iter()
            .map(|&(b, holds)| b.0 << 1 | u32::from(holds))
            .collect();
        self.meet_in(0, &mut work, &mut budget, seen)
    }

    /// The search of [`Self::meet`] for the conditions `work[at..]` (a node
    /// doubled, plus one where it must hold), which it takes off `work`.
    ///
    /// The search is a case split on the top variable, and the cofactors of
    /// a few large functions come down to the same conditions over and over
    /// (a block's reach under a mask and under its negation share most of
    /// their nodes), so splitting each anew is exponential where the
    /// distinct conditions are few. `seen` keeps the conditions that no lane
    /// satisfies, and meeting one of them again costs nothing: the budget
    /// counts the splits this search makes, and it gives up only when the
    /// distinct conditions are that many. A search that splitting everything
    /// anew gives up for the paths through one large condition (a block's
    /// reach beside two small masks that exclude each other) finishes; and
    /// where splitting anew finds that no lane satisfies the conditions,
    /// this one finds the same.
    fn meet_in(
        &self,
        at: usize,
        work: &mut Vec<u32>,
        budget: &mut usize,
        seen: &mut Meets,
    ) -> bool {
        // Constants either fail or say nothing.
        let mut kept = at;
        for i in at..work.len() {
            let (b, holds) = (work[i] >> 1, work[i] & 1 != 0);
            if b > Bool::TRUE.0 {
                work[kept] = work[i];
                kept += 1;
            } else if (b == Bool::TRUE.0) != holds {
                work.truncate(at);
                return false;
            }
        }
        work.truncate(kept);
        if kept == at || *budget == 0 {
            work.truncate(at);
            return true;
        }
        // As a set: neither order nor repeats change the search.
        work[at..].sort_unstable();
        let mut end = at + 1;
        for i in at + 1..kept {
            if work[i] != work[end - 1] {
                work[end] = work[i];
                end += 1;
            }
        }
        work.truncate(end);
        if seen.none.contains(&work[at..]) {
            work.truncate(at);
            return false;
        }
        *budget -= 1;
        let top = |code: u32| self.nodes[(code >> 1) as usize].0;
        let v = work[at..].iter().map(|&c| top(c)).min().expect("not empty");
        let mut found = false;
        for value in [false, true] {
            for i in at..end {
                let (lo, hi) = self.split(Bool(work[i] >> 1), v);
                work.push((if value { hi } else { lo }).0 << 1 | work[i] & 1);
            }
            if self.meet_in(end, work, budget, seen) {
                found = true;
                break;
            }
        }
        if !found && seen.none.len() < MAX_MEETS {
            seen.none.insert(work[at..end].into());
        }
        work.truncate(at);
        found
    }

    pub(crate) fn implies(&self, a: Bool, b: Bool) -> bool {
        if a == Bool::FALSE || b == Bool::TRUE || a == b {
            return true;
        }
        if a == Bool::TRUE || b == Bool::FALSE {
            return false;
        }
        let mut seen: Set<(Bool, Bool)> = Set::default();
        self.implies_with(a, b, &mut seen)
    }

    fn implies_with(&self, a: Bool, b: Bool, seen: &mut Set<(Bool, Bool)>) -> bool {
        if a == Bool::FALSE || b == Bool::TRUE || a == b {
            return true;
        }
        if a == Bool::TRUE || b == Bool::FALSE {
            return false;
        }
        seen.clear();
        self.implies_in(a, b, seen)
    }

    fn implies_in(&self, a: Bool, b: Bool, seen: &mut Set<(Bool, Bool)>) -> bool {
        if a == Bool::FALSE || b == Bool::TRUE || a == b {
            return true;
        }
        if a == Bool::TRUE || b == Bool::FALSE {
            return false;
        }
        if !seen.insert((a, b)) {
            return true;
        }
        let v = self.nodes[a.0 as usize].0.min(self.nodes[b.0 as usize].0);
        let (a0, a1) = self.split(a, v);
        let (b0, b1) = self.split(b, v);
        self.implies_in(a0, b0, seen) && self.implies_in(a1, b1, seen)
    }

    fn disjoint_with(&self, a: Bool, b: Bool, seen: &mut Set<(Bool, Bool)>) -> bool {
        if a == Bool::FALSE || b == Bool::FALSE {
            return true;
        }
        if a == Bool::TRUE || b == Bool::TRUE || a == b {
            return false;
        }
        seen.clear();
        self.disjoint_in(a, b, seen)
    }

    fn disjoint_in(&self, mut a: Bool, mut b: Bool, seen: &mut Set<(Bool, Bool)>) -> bool {
        if a == Bool::FALSE || b == Bool::FALSE {
            return true;
        }
        if a == Bool::TRUE || b == Bool::TRUE || a == b {
            return false;
        }
        if b.0 < a.0 {
            std::mem::swap(&mut a, &mut b);
        }
        if !seen.insert((a, b)) {
            return true;
        }
        let v = self.nodes[a.0 as usize].0.min(self.nodes[b.0 as usize].0);
        let (a0, a1) = self.split(a, v);
        let (b0, b1) = self.split(b, v);
        self.disjoint_in(a0, b0, seen) && self.disjoint_in(a1, b1, seen)
    }

    /// `b` with every atom born at reverse-postorder index `from` or later
    /// existentially quantified: what still holds once those are redefined.
    fn forget(&mut self, b: Bool, from: usize, memo: &mut Map<Bool, Bool>) -> Bool {
        let (v, lo, hi) = self.nodes[b.0 as usize];
        if v == TERMINAL {
            return b;
        }
        if let Some(&r) = memo.get(&b) {
            return r;
        }
        let lo = self.forget(lo, from, memo);
        let hi = self.forget(hi, from, memo);
        let r = if self.born[self.atom_of(v)] >= from {
            self.or(lo, hi)
        } else {
            self.mk(v, lo, hi)
        };
        memo.insert(b, r);
        r
    }

    fn restrict(&mut self, b: Bool, v: u32, value: bool, memo: &mut Map<Bool, Bool>) -> Bool {
        let (bv, lo, hi) = self.nodes[b.0 as usize];
        if bv == TERMINAL || bv > v {
            return b;
        }
        if bv == v {
            return if value { hi } else { lo };
        }
        if let Some(&r) = memo.get(&b) {
            return r;
        }
        let l = self.restrict(lo, v, value, memo);
        let h = self.restrict(hi, v, value, memo);
        let r = self.mk(bv, l, h);
        memo.insert(b, r);
        r
    }

    /// Whether more nodes were asked for than the table holds: every result since is wrong.
    pub(crate) fn overflowed(&self) -> bool {
        self.overflow
    }

    /// Number of ROBDD nodes currently allocated in this table.
    pub(crate) fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// `b` with every atom born at reverse-postorder index `from` or later
    /// existentially quantified.
    pub(crate) fn forget_from(&mut self, b: Bool, from: usize) -> Bool {
        self.forget(b, from, &mut Map::default())
    }

    /// The variable of `atom` as a boolean, if any function so far depends on it.
    pub(crate) fn var(&mut self, atom: Atom) -> Option<Bool> {
        let var = self.var_of(*self.ids.get(&atom)?);
        Some(self.mk(var, Bool::FALSE, Bool::TRUE))
    }

    /// `b` with the variable `var` (a [`Self::var`]) replaced by the function `f`.
    pub(crate) fn compose(&mut self, b: Bool, var: Bool, f: Bool) -> Bool {
        let v = self.nodes[var.0 as usize].0;
        if v == TERMINAL {
            return b;
        }
        let hi = self.restrict(b, v, true, &mut Map::default());
        let lo = self.restrict(b, v, false, &mut Map::default());
        self.ite(f, hi, lo)
    }

    /// `b` with every atom born at a reverse-postorder index for which `gone` holds
    /// existentially quantified: what still holds for some value of those atoms.
    pub(crate) fn forget_where(&mut self, b: Bool, gone: &dyn Fn(usize) -> bool) -> Bool {
        fn go(s: &mut Bools, b: Bool, gone: &dyn Fn(usize) -> bool, memo: &mut Map<Bool, Bool>) -> Bool {
            let (v, lo, hi) = s.nodes[b.0 as usize];
            if v == TERMINAL {
                return b;
            }
            if let Some(&r) = memo.get(&b) {
                return r;
            }
            let lo = go(s, lo, gone, memo);
            let hi = go(s, hi, gone, memo);
            let r = if gone(s.born[s.atom_of(v)]) { s.or(lo, hi) } else { s.mk(v, lo, hi) };
            memo.insert(b, r);
            r
        }
        go(self, b, gone, &mut Map::default())
    }

    /// Atoms forced by `known` on every satisfying assignment, by the atom's number: `1` =
    /// forced false, `2` = forced true, `0` = not forced (so is an atom past the end).
    /// Returns `None` when `known == Bool::FALSE` (every atom is implied true by `FALSE`)
    /// or empty vec when `known == Bool::TRUE`.
    fn forced_vars(&self, known: Bool) -> Option<Vec<u8>> {
        if known == Bool::FALSE {
            return None;
        }
        if known == Bool::TRUE {
            return Some(Vec::new());
        }
        let n = self.atoms.len();
        if n == 0 {
            return Some(Vec::new());
        }
        // A variable's place from the root, 0 to `n - 1`: the variables are `n` in a row,
        // from the one of the last atom where a later atom is nearer the root.
        let top = self.var_of(if self.latest_first { n as u32 - 1 } else { 0 });
        let level = |v: u32| (v - top) as usize;
        let root_v = level(self.nodes[known.0 as usize].0);
        let mut branch_seen = vec![0u8; n];
        let mut diff = vec![0i32; n + 1];
        if root_v > 0 {
            diff[0] += 1;
            diff[root_v] -= 1;
        }
        let mut visited: Set<Bool> = Set::default();
        let mut stack = vec![known];
        visited.insert(known);
        while let Some(u) = stack.pop() {
            let (v, lo, hi) = self.nodes[u.0 as usize];
            if v == TERMINAL {
                continue;
            }
            let vu = level(v);
            for (child, bit) in [(lo, 1u8), (hi, 2u8)] {
                if child == Bool::FALSE {
                    continue;
                }
                branch_seen[vu] |= bit;
                let cv = if child == Bool::TRUE {
                    n
                } else {
                    if visited.insert(child) {
                        stack.push(child);
                    }
                    level(self.nodes[child.0 as usize].0)
                };
                if vu + 1 < cv {
                    diff[vu + 1] += 1;
                    diff[cv] -= 1;
                }
            }
        }
        let mut forced = vec![0u8; n];
        let mut skipped = 0i32;
        let mut any = false;
        for v in 0..n {
            skipped += diff[v];
            if skipped == 0 {
                let s = branch_seen[v];
                if s == 1 || s == 2 {
                    forced[self.atom_of(top + v as u32)] = s;
                    any = true;
                }
            }
        }
        if any { Some(forced) } else { Some(Vec::new()) }
    }

    fn restrict_many(&mut self, b: Bool, forced: &[u8], memo: &mut Map<Bool, Bool>) -> Bool {
        let (bv, lo, hi) = self.nodes[b.0 as usize];
        if bv == TERMINAL {
            return b;
        }
        if let Some(&r) = memo.get(&b) {
            return r;
        }
        let r = match forced.get(self.atom_of(bv)).copied().unwrap_or(0) {
            1 => self.restrict_many(lo, forced, memo),
            2 => self.restrict_many(hi, forced, memo),
            _ => {
                let l = self.restrict_many(lo, forced, memo);
                let h = self.restrict_many(hi, forced, memo);
                self.mk(bv, l, h)
            }
        };
        memo.insert(b, r);
        r
    }

    fn given_with(&mut self, b: Bool, forced: Option<&[u8]>) -> Bool {
        match forced {
            None => {
                // `known == FALSE` implies every variable is true: follow `hi` to terminal.
                let mut cur = b;
                loop {
                    let (v, _, hi) = self.nodes[cur.0 as usize];
                    if v == TERMINAL {
                        return cur;
                    }
                    cur = hi;
                }
            }
            Some([]) => b,
            Some(f) => {
                let mut memo: Map<Bool, Bool> = Map::default();
                self.restrict_many(b, f, &mut memo)
            }
        }
    }

    /// `b` with each atom that `known` decides replaced by its value.
    fn given(&mut self, b: Bool, known: Bool) -> Bool {
        let forced = self.forced_vars(known);
        self.given_with(b, forced.as_deref())
    }
}

/// The lane booleans of a [`Bools`] in the opposite variable order: the other of the two
/// forms they are lowered to code from.
///
/// The structurisation creates a branch's condition after the conditions it is nested
/// in. With a later atom further from the root, a nested guard (its parent's and one atom
/// more) tests that atom at the bottom of every path: it shares no node with its parent's
/// guard, and code made node by node repeats the whole parent for each nested guard and
/// each test of one. With the latest atom at the root the nested guard is a node on the new
/// atom whose other branch is the parent's guard itself, and its code is the parent's and
/// one instruction. That is the order of the structurisation's own table
/// ([`Bools::latest_at_root`]), but for the few programs it is too large in
/// ([`structure_wide`]); this table then has the earliest atom at the root, the smaller
/// form of a choice between masks made before what chooses. A reduced ordered decision
/// diagram is the function under any variable order, so a guard imported here holds in the
/// same lanes (in diagnostics builds, [`Self::import`] imports each result back and checks
/// that it is the node it came from).
pub(crate) struct Reordered {
    b: Bools,
    /// The nodes of the structurisation's table imported so far, and theirs here.
    from: Map<Bool, Bool>,
    /// Nodes of `of` whose reversed BDD exceeded the per-call node budget (mapped to
    /// the budget tried), so repeated calls abort in O(1) without wasting nodes or
    /// poisoning `self.b.overflow`.
    rejected: Map<Bool, usize>,
    /// Diagnostics builds: a table with the structurisation's nodes, and the nodes of
    /// this one imported back into it.
    back: Option<(Bools, Map<Bool, Bool>)>,
}

impl Reordered {
    /// An empty table over the atoms of `of`.
    pub(crate) fn new(of: &Bools) -> Self {
        Reordered {
            b: of.reversed(),
            from: Map::default(),
            rejected: Map::default(),
            back: None,
        }
    }

    /// `x`, a node of `of` (the table this was made for), as a node here; `None` if
    /// importing `x` exceeds its per-call node budget or the table is full.
    pub(crate) fn import(&mut self, of: &Bools, x: Bool) -> Option<Bool> {
        if x == Bool::TRUE || x == Bool::FALSE {
            return Some(x);
        }
        if let Some(&r) = self.from.get(&x) {
            return Some(r);
        }
        if self.b.overflowed() {
            return None;
        }
        let orig_nodes = of.uncached_ops(x, 512, |_| false);
        let budget = 64usize.max(orig_nodes.saturating_mul(4));
        if self.rejected.get(&x).is_some_and(|&tried| budget <= tried) {
            return None;
        }
        let limit = self.b.nodes.len().saturating_add(budget).min(MAX_NODES);
        let Some(r) = self.b.import_bounded(of, x, &mut self.from, limit) else {
            if !self.b.overflowed() {
                self.rejected.insert(x, budget);
            }
            return None;
        };
        if self.b.overflowed() {
            return None;
        }
        if cfg!(feature = "diagnostics") {
            let (back, memo) = self.back.get_or_insert_with(|| (of.same_nodes(), Map::default()));
            let again = back.import(&self.b, r, memo);
            // (a copy too full to finish proves nothing either way)
            assert!(
                back.overflowed() || again == x,
                "a lane boolean reordered for lowering is another function"
            );
        }
        Some(r)
    }

    /// [`Bools::node`] of a node of this table.
    pub(crate) fn node(&self, b: Bool) -> Option<(Atom, Bool, Bool)> {
        self.b.node(b)
    }

    /// [`Bools::uncached_ops`] of a node of this table.
    pub(crate) fn uncached_ops(
        &self,
        b: Bool,
        cap: usize,
        is_cached: impl FnMut(Bool) -> bool,
    ) -> usize {
        self.b.uncached_ops(b, cap, is_cached)
    }
}

/// The lane booleans of a [`Bools`] with the earliest atom at the root, whichever order the
/// table has: for what goes through a condition test by test from the earliest one (a branch
/// decided by the tests an edge settles, `emit/threading.rs`; code made in that order).
/// It reads the table itself where that is its order, and a [`Reordered`] of it where not.
pub(crate) struct EarliestFirst<'a> {
    of: &'a Bools,
    /// Made by the first [`Self::import`] from a table with the latest atom at the root.
    other: Option<Reordered>,
}

impl<'a> EarliestFirst<'a> {
    pub(crate) fn new(of: &'a Bools) -> Self {
        EarliestFirst { of, other: None }
    }

    /// `x`, a node of the table, as a node of this form; `None` as [`Reordered::import`].
    pub(crate) fn import(&mut self, x: Bool) -> Option<Bool> {
        let of = self.of;
        if !of.latest_first() {
            return Some(x);
        }
        self.other.get_or_insert_with(|| Reordered::new(of)).import(of, x)
    }

    /// [`Bools::node`] of a node [`Self::import`] gave.
    pub(crate) fn node(&self, b: Bool) -> Option<(Atom, Bool, Bool)> {
        match &self.other {
            Some(other) => other.node(b),
            // (the table's own order; or nothing imported yet, and `b` is a constant)
            None => self.of.node(b),
        }
    }
}

/// How a lane leaves a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneExit {
    Jump(usize),
    /// To `taken` in lanes where `when` holds. A condition over
    /// [`Atom::Uniform`]s only is a uniform branch.
    Branch {
        when: Bool,
        taken: usize,
        not_taken: usize,
    },
    End,
    Indirect,
}

/// A [`Program`] as one lane runs it: same blocks, per-lane branches.
#[derive(Debug, Clone)]
pub struct Structured {
    pub bools: Bools,
    /// Per block.
    pub exits: Vec<LaneExit>,
    /// Per block and instruction: the condition, beyond reaching it, under
    /// which a lane runs a vector instruction; `None` when reaching it is
    /// enough (lanes outside EXEC then never get there, so a VGPR write
    /// needs no old value). Always `None` for scalar instructions.
    pub guards: Vec<Vec<Option<Bool>>>,
    /// Per block: what holds in every lane that enters it (over forward
    /// edges; a loop header forgets what its loop redefines).
    pub reach: Vec<Bool>,
    /// The lane's bit of each lane-mask value, by its low dword's value.
    pub masks: HashMap<Value, Bool>,
    /// Exact Wave64 pairs for checking masks at their uses.
    paired_masks: Map<Key, Bool>,
    /// Wave64 masks: low dword's value by the high dword's.
    pub highs: HashMap<Value, Value>,
    /// Masks (low dwords) set only in lanes whose EXEC bit is set where
    /// they are written: every such lane reaches the writing block, so a
    /// ballot there gives the mask as data. No split low dword, as in
    /// `masks`.
    pub active: HashSet<Value>,
    /// Incoming lane boolean per predecessor edge (in block predecessor order)
    /// for each [`Atom::Phi`] id.
    pub phi_masks: HashMap<Value, Vec<Bool>>,
    /// The dwords of registers that hold a number on some ways to them and a lane mask on
    /// others, where a branch goes by what they hold ([`Atom::Same`]): joins, and what moves and
    /// mask operations make of them on the way to that branch.
    pub mixed: HashSet<Value>,
    /// Blocks whose closing branch the whole wave takes together ([`structure_wide`]): its
    /// `when` is still the lane's own bit; the wave goes by all of them.
    pub wide: HashSet<usize>,
    /// Per block closed by a branch on a lane mask: whether the console takes it when some
    /// lane's `when` holds (`true`) or when every lane's does (`false`).
    pub wave_any: Vec<Option<bool>>,
    /// SCC values a mask operation sets when some lane's bit of its result is set, with that
    /// lane bit: as data such an SCC is "some lane of the wave has it".
    pub scc_some: HashMap<Value, Bool>,
    /// Per block closed by an `s_cbranch_execz` a stripped form left out
    /// ([`crate::ir::left`]): the lane's own condition for it (its EXEC bit is clear there).
    /// The console's wave takes the branch when that holds in every lane.
    pub left: HashMap<usize, Bool>,
    /// Instructions (block, index) inside the region of such a branch whose EXEC is not
    /// known to hold only lanes that were in EXEC at the branch: a wave the console takes
    /// past the region must be kept from them by more than their guard.
    pub revived: HashSet<(usize, usize)>,
    /// Such branches (by block) whose region may hand on an EXEC with lanes that were not
    /// in EXEC at the branch: after the region a wave the console took past it would have
    /// lanes it does not have on the console.
    pub leaks: HashSet<usize>,
}

impl Structured {
    pub(crate) fn mask_bits(&self, low: Value, high: Option<Value>) -> Option<Bool> {
        match high {
            Some(high) => self.paired_masks.get(&(low, high)),
            None => self.masks.get(&low),
        }
        .copied()
    }
}

/// The mask values an `s_wqm` reads (low and high dwords): a pixel program's live mask,
/// whose quads go on in whole-quad mode. SCC of the mask operation that writes such a value
/// (`s_andn2 live, live, exec`, the kill) is "some lane is live", and the branch on it that
/// leaves when none is ([`Atom::QuadLive`]) is not the lane's own bit's to take: past it
/// the console's EXEC is `wqm(live)`, which holds the killed lanes of every quad with a
/// live lane. The quad reads (`ds_swizzle` and DPP quad permutations, derivatives) after
/// it take those lanes' values.
pub fn live_quad_sources(program: &Program) -> HashSet<Value> {
    let mut sources = HashSet::new();
    for inst in program.blocks.iter().flat_map(|b| &b.insts) {
        if inst.name().starts_with("s_wqm_b") {
            sources.extend(inst.reads.iter().filter(|r| matches!(r.0, Reg::S(_))).map(|r| r.1));
        }
    }
    sources
}

thread_local! {
    /// Off inside [`without_live_quads`].
    static LIVE_QUADS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// `f` with a pixel program's killed lanes leaving at the kill on their own bit, as every
/// lane-mask branch is taken ([`Atom::QuadLive`] not made): for a program whose form with
/// them going on with their quad does not translate.
pub fn without_live_quads<T>(f: impl FnOnce() -> T) -> T {
    crate::scope::with_cell(&LIVE_QUADS, false, f)
}

thread_local! {
    /// On inside [`without_dither_kills`].
    static KEEP_DITHERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The tests the last [`structure`] of a program in there left out ([`dither_tests_left_out`]).
    static LEFT_OUT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// `f` with the pixels a fade's dither pattern would discard kept: the tests of the pattern
/// ([`dither_tests`]) are taken to come out the way that kills no lane.
pub fn without_dither_kills<T>(f: impl FnOnce() -> T) -> T {
    LEFT_OUT.set(0);
    crate::scope::with_cell(&KEEP_DITHERED, true, f)
}

/// How many tests of a dither pattern the last translation in [`without_dither_kills`] on this
/// thread left out; taken once.
pub fn dither_tests_left_out() -> u32 {
    LEFT_OUT.take()
}

/// 52.9829189, by which interleaved gradient noise (`fract(52.98 * fract(dot(pixel, k)))`, the
/// usual screen-space dither pattern) is scaled before its last `fract`.
const NOISE_SCALE: u32 = 0x4253_EE82;

/// The compare results of `program` (their low dwords) that test interleaved gradient noise
/// against something other than a texture: what a fade between two levels of detail discards
/// by. A test with a sampled value in it is a cutout and not among them.
fn dither_tests(program: &Program) -> HashSet<Value> {
    let defs: Map<Value, &Inst> = program
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .flat_map(|i| i.writes.iter().map(move |w| (w.1, i)))
        .collect();
    let literal = |inst: &Inst| match &inst.fields {
        Fields::Valu(v) => v.src.iter().any(|s| *s == Operand::Literal(NOISE_SCALE)),
        Fields::Sop { src, .. } => src.iter().any(|s| *s == Operand::Literal(NOISE_SCALE)),
        _ => false,
    };
    // Multiplied by the scale, as a literal or from a register that holds it.
    let scaled = |inst: &Inst| {
        literal(inst)
            || inst.reads.iter().filter_map(|r| defs.get(&r.1)).any(|d| d.name().contains("_mov_b32") && literal(d))
    };
    let noise = |v: Value| -> bool {
        // (value, the steps of arithmetic between it and the compare)
        let mut open = vec![(v, 0)];
        while let Some((v, steps)) = open.pop() {
            let Some(&inst) = defs.get(&v) else { continue };
            let name = inst.name();
            if name == "v_fract_f32" {
                if inst.reads.iter().filter_map(|r| defs.get(&r.1)).any(|d| scaled(d)) {
                    return true;
                }
            } else if steps < 2
                && ["v_add_f", "v_sub_f", "v_subrev_f", "v_mul_f", "v_mad_f", "v_fma_f", "v_mac_f", "v_fmac_f",
                    "v_cvt_f16_f32", "v_mov_b32"].iter().any(|p| name.starts_with(p))
            {
                open.extend(inst.reads.iter().map(|r| (r.1, steps + 1)));
            }
        }
        false
    };
    let sampled = |inst: &Inst| -> bool {
        let mut seen = HashSet::new();
        let mut open: Vec<Value> = inst.reads.iter().map(|r| r.1).collect();
        while let Some(v) = open.pop() {
            if !seen.insert(v) {
                continue;
            }
            match defs.get(&v) {
                Some(d) if matches!(d.fields, Fields::Image { .. }) => return true,
                Some(d) if matches!(d.fields, Fields::Valu(_)) => {
                    let lanes = |r: &&(Reg, Value)| !matches!(r.0, Reg::S(EXEC) | Reg::S(127));
                    open.extend(d.reads.iter().filter(lanes).map(|r| r.1));
                }
                _ => {}
            }
        }
        false
    };
    program
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter(|i| {
            let name = i.name();
            name.starts_with("v_cmp")
                && !name.contains("_class_")
                && (name.ends_with("_f32") || name.ends_with("_f16"))
                && i.reads.iter().any(|r| noise(r.1))
                && !sampled(i)
        })
        .filter_map(|i| i.writes.iter().find(|w| matches!(w.0, Reg::S(_))).map(|w| w.1))
        .collect()
}

/// Builds the per-lane form of `program`.
pub fn structure(program: &Program) -> Result<Structured, ShaderError> {
    structure_wide(program, &HashSet::new())
}

/// [`structure`], with the branches that close the blocks of `wide` kept as the console has
/// them: one decision for the whole wave (`s_cbranch_execz` and `vccz`: taken when no lane's
/// bit is set; `execnz` and `vccnz`: when some lane's is; SCC of a mask operation likewise,
/// [`Structured::wave_any`]), which every lane follows. A lane
/// then learns nothing about its own bit from the way it went, so past such a branch EXEC
/// stays a guard on every vector instruction, as it is on the console. For a console wave
/// run as two host waves, which exchange that decision and can then meet (a group barrier)
/// inside the branch.
pub fn structure_wide(program: &Program, wide: &HashSet<usize>) -> Result<Structured, ShaderError> {
    let _zone = larp_tracy::zone!("shader: structurise");
    #[cfg(test)]
    if TEST_EARLIEST_FIRST.get() {
        return structure_in(program, wide, false);
    }
    latest_first_unless_too_large(|latest_first| structure_in(program, wide, latest_first))
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: every structurisation with the earliest atom at the root
    /// of its table, the order it had before [`Bools::latest_at_root`].
    pub(crate) static TEST_EARLIEST_FIRST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What `in_order(true)` makes (the table with the latest atom at the root), or, where the
/// lane conditions are too large in that order, what `in_order(false)` makes. The other
/// order is the smaller one for a choice between masks made before the test that chooses:
/// with the chooser at the root there is a node for every combination of the masks. A
/// program fails for its size only if it does in both orders, so none fails that the
/// earliest atom at the root alone translated.
fn latest_first_unless_too_large<T>(
    mut in_order: impl FnMut(bool) -> Result<T, ShaderError>,
) -> Result<T, ShaderError> {
    match in_order(true) {
        Err(e) if e == TOO_LARGE => in_order(false),
        made => made,
    }
}

/// [`structure_wide`] with its table in one order: the latest atom at the root
/// (`latest_first`) or the earliest. The order changes no function in the table, so none
/// of what the result says of a lane: only how many nodes the table takes.
fn structure_in(
    program: &Program,
    wide: &HashSet<usize>,
    latest_first: bool,
) -> Result<Structured, ShaderError> {
    let mut l = Lanes::new(program)?;
    if latest_first {
        l.b = Bools::latest_at_root();
    }
    l.wide = wide.clone();
    for &b in wide {
        if let Some(slot) = l.wide_bits.get_mut(b) {
            *slot = true;
        }
    }
    loop {
        let execs = l.masks_in_order();
        let cond = l.paths()?;
        let (wrong, new_derived) = l.check_joins(&cond);
        if l.b.overflow {
            return Err(TOO_LARGE);
        }
        if wrong.is_empty() && new_derived.is_empty() {
            if !l.dithers.is_empty() && l.kept.is_empty() {
                l.kept = l.dithers_kept(&execs, &cond);
                LEFT_OUT.set(l.kept.len() as u32);
                if !l.kept.is_empty() {
                    // Once more from the start, with those tests decided.
                    l.unresolved.clear();
                    l.derived_phis.clear();
                    l.reset();
                    continue;
                }
            }
            return l.finish(&execs, &cond);
        }
        l.unresolved.extend(wrong);
        l.derived_phis.extend(new_derived);
        l.reset();
    }
}

/// A lane mask by the values of its low and high dword (both the low one in
/// wave32).
type Key = (Value, Value);

/// The scalar operations on two masks (`s_<op>_b32`, `s_<op>_b64`).
pub(crate) const MASK_OPERATIONS: [&str; 8] =
    ["and", "or", "xor", "andn2", "orn2", "nand", "nor", "xnor"];

/// An integer constant operand as a lane-wide word: 64 bits (an inline one sign-extended, a
/// literal zero-extended), in wave32 the low 32 of them.
pub(crate) fn constant(op: &Operand, wave64: bool) -> Option<u64> {
    let v = match *op {
        Operand::Const(c @ 128..=192) => u64::from(c) - 128,
        Operand::Const(c @ 193..=208) => (192 - i64::from(c)) as u64,
        Operand::Literal(x) => u64::from(x),
        _ => return None,
    };
    Some(if wave64 { v } else { v & 0xFFFF_FFFF })
}

struct Lanes<'a> {
    p: &'a Program,
    order: Vec<usize>,
    /// Reverse-postorder index per block.
    index: Vec<usize>,
    /// Per block, in predecessor order: (block, over its taken edge).
    incoming: Vec<Vec<(usize, bool)>>,
    /// Block and instruction index writing each value.
    defs: Map<Value, (usize, usize)>,
    /// Block and index of each phi value.
    phis: Map<Value, (usize, usize)>,
    /// Mask joins found wrong when resolved to a constant: atoms instead.
    unresolved: HashSet<Value>,
    /// Phi ids whose joins depend on EXEC or VALU results (including along
    /// back edges), carried across resets so their joins stay in `masks`.
    derived_phis: HashSet<Value>,
    b: Bools,
    /// Masks derived from EXEC and VALU results.
    masks: Map<Key, Bool>,
    /// Other values read as masks: constants, uniform selects, opaque ones.
    other: Map<Key, Bool>,
    /// Pairs read as masks that `mask` does not see: carry-ins, and pairs
    /// joins take over back edges.
    seen: Vec<Key>,
    /// For branches: SCC of a mask operation ("some lane is set") as the
    /// lane's own bit.
    scc_lane: Map<Value, Bool>,
    /// Joins resolved to a constant, to check once all edges are known.
    joins: Vec<Join>,
    /// [`Atom::Phi`] joins created in the current pass, resolved in
    /// `check_joins` and exported in `finish`.
    phi_joins: Vec<PhiJoin>,
    phi_join_ids: HashSet<Value>,
    /// Per block: what a lane knows on entry, over forward edges only.
    first: Vec<Bool>,
    /// Per block ending in a branch: when a lane takes it.
    when: Vec<Option<Bool>>,
    /// See [`Structured::active`].
    active: HashSet<Value>,
    /// See [`Structured::wide`].
    wide: HashSet<usize>,
    /// Dense O(1) lookup mirror of [`Self::wide`] for [`Self::edge`].
    wide_bits: Vec<bool>,
    /// SCC values of [`Self::scc_lane`] that are set when EVERY lane's bit is (`s_cmp_eq` of
    /// two masks: "no lane differs"); the others are set when some lane's is.
    scc_every: HashSet<Value>,
    /// See [`Structured::wave_any`].
    wave_any: Vec<Option<bool>>,
    /// See [`Structured::left`].
    left: Vec<Option<Bool>>,
    /// [`live_quad_sources`]; empty inside [`without_live_quads`].
    quad_sources: HashSet<Value>,
    /// For branches: SCC of a kill ([`Atom::QuadLive`]), in place of [`Self::scc_lane`]'s.
    scc_quad: Map<Value, Bool>,
    /// [`dither_tests`] inside [`without_dither_kills`], none elsewhere.
    dithers: HashSet<Value>,
    /// Of those, what each is taken to come out as in every lane ([`Self::dithers_kept`]).
    kept: Map<Value, bool>,
    /// Answers of [`Self::origin`]; they follow from the program alone, so no pass clears them.
    origins: Map<Key, Origin>,
    /// See [`Structured::mixed`].
    mixed: HashSet<Value>,
}

/// What a register holds, over all the ways to it ([`Lanes::origin`]). No lane and every lane (0
/// and -1) are a mask as much as a number, so they count as neither.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Origin {
    /// A lane mask: EXEC, the lanes of a compare or a carry, or what mask operations make of them.
    mask: bool,
    /// A number: loaded, computed, read from one lane, or a constant.
    number: bool,
}

impl Origin {
    const MASK: Origin = Origin { mask: true, number: false };
    const NUMBER: Origin = Origin { mask: false, number: true };

    fn both(self) -> bool {
        self.mask && self.number
    }

    fn or(self, other: Origin) -> Origin {
        Origin { mask: self.mask | other.mask, number: self.number | other.number }
    }
}

/// A mask join taken as `value` in every lane that reaches `block`: each
/// incoming mask held (or failed) on its edge.
struct Join {
    block: usize,
    /// The phi value naming the join.
    id: Value,
    value: bool,
    derived: bool,
    args: Vec<Key>,
}

/// A mask join represented as [`Atom::Phi`], whose incoming edge masks are
/// resolved once every block (including loop back edges) has been visited.
struct PhiJoin {
    block: usize,
    id: Value,
    derived: bool,
    args: Vec<Key>,
}

struct SopMasks {
    dst: Option<(Key, Bool)>,
    exec: Option<(Key, Bool)>,
    /// Some operand derives from EXEC or a VALU result.
    derived: bool,
    /// For branches: SCC ("result is not zero") per lane.
    scc: Option<Bool>,
}

const MAX_ROUNDS: usize = 256;

impl<'a> Lanes<'a> {
    fn new(p: &'a Program) -> Result<Self, ShaderError> {
        let blocks = &p.blocks;
        let order = crate::ir::reverse_postorder(blocks);
        let mut index = vec![usize::MAX; blocks.len()];
        for (i, &b) in order.iter().enumerate() {
            index[b] = i;
        }
        check_reducible(p, &order, &index)?;
        let mut incoming = vec![Vec::new(); blocks.len()];
        let (mut defs, mut phis) = (Map::default(), Map::default());
        for (b, block) in blocks.iter().enumerate() {
            for (k, s) in block.exit.successors().into_iter().enumerate() {
                incoming[s].push((b, k == 0));
            }
            for (i, phi) in block.phis.iter().enumerate() {
                phis.insert(phi.value, (b, i));
            }
            for (i, inst) in block.insts.iter().enumerate() {
                for &(_, v) in &inst.writes {
                    defs.insert(v, (b, i));
                }
            }
        }
        Ok(Lanes {
            p,
            order,
            index,
            incoming,
            defs,
            phis,
            unresolved: HashSet::new(),
            derived_phis: HashSet::new(),
            b: Bools::new(),
            masks: Map::default(),
            other: Map::default(),
            seen: Vec::new(),
            scc_lane: Map::default(),
            joins: Vec::new(),
            phi_joins: Vec::new(),
            phi_join_ids: HashSet::new(),
            first: vec![Bool::FALSE; blocks.len()],
            when: vec![None; blocks.len()],
            active: HashSet::new(),
            wide: HashSet::new(),
            wide_bits: vec![false; blocks.len()],
            scc_every: HashSet::new(),
            wave_any: vec![None; blocks.len()],
            left: vec![None; blocks.len()],
            quad_sources: if LIVE_QUADS.get() { live_quad_sources(p) } else { HashSet::new() },
            scc_quad: Map::default(),
            dithers: if KEEP_DITHERED.get() { dither_tests(p) } else { HashSet::new() },
            kept: Map::default(),
            origins: Map::default(),
            mixed: HashSet::new(),
        })
    }

    fn reset(&mut self) {
        self.b.clear();
        self.masks.clear();
        self.other.clear();
        self.seen.clear();
        self.scc_lane.clear();
        self.scc_quad.clear();
        self.scc_every.clear();
        self.wave_any.fill(None);
        self.joins.clear();
        self.phi_joins.clear();
        self.phi_join_ids.clear();
        self.first.fill(Bool::FALSE);
        self.when.fill(None);
        self.left.fill(None);
        self.active.clear();
    }

    /// Lane masks, branch conditions and forward-edge knowledge, block by
    /// block in reverse postorder; returns EXEC at each instruction reading it.
    fn masks_in_order(&mut self) -> Vec<Vec<Option<Bool>>> {
        let p = self.p;
        let input = |reg| p.inputs.iter().find(|i| i.0 == reg).map(|i| i.1);
        if let Some(lo) = input(Reg::S(EXEC)) {
            let hi = if p.wave64 {
                input(Reg::S(EXEC + 1)).unwrap_or(lo)
            } else {
                lo
            };
            self.masks.insert((lo, hi), Bool::TRUE);
            self.active.insert(lo);
        }
        let mut execs: Vec<Vec<Option<Bool>>> =
            p.blocks.iter().map(|b| vec![None; b.insts.len()]).collect();
        for n in 0..self.order.len() {
            let b = self.order[n];
            let mut c = if n == 0 { Bool::TRUE } else { Bool::FALSE };
            for k in 0..self.incoming[b].len() {
                let (q, taken) = self.incoming[b][k];
                if self.index[q] < n {
                    let e = self.edge(self.first[q], q, taken);
                    c = self.b.or(c, e);
                }
            }
            self.first[b] = c;
            // EXEC joined at the block's entry holds the lanes that arrive.
            for phi in &p.blocks[b].phis {
                if phi.reg == Reg::S(EXEC) {
                    self.active.insert(phi.value);
                }
            }
            // EXEC where known in this block (read or written so far).
            let mut now = None;
            for (i, inst) in p.blocks[b].insts.iter().enumerate() {
                if inst.read(Reg::S(EXEC)).is_some() {
                    let e = self.exec(inst);
                    execs[b][i] = Some(e);
                    now = Some(e);
                }
                self.step(inst, now);
                if let Some(k) = self.key(|r| inst.write(r), EXEC) {
                    now = self.masks.get(&k).or(self.other.get(&k)).copied();
                }
            }
            if let Exit::Branch { .. } = p.blocks[b].exit
                && let Some(last) = p.blocks[b].insts.last()
            {
                self.when[b] = Some(self.branch(last));
                self.wave_any[b] = self.wave_kind(last);
            }
            // A branch a stripped form left out: the block only goes on, and the lane's
            // condition for it is kept beside the path conditions (it narrows no edge).
            if let Exit::Jump(_) = p.blocks[b].exit
                && let Some(last) = p.blocks[b].insts.last()
                && last.name() == "s_cbranch_execz"
            {
                self.left[b] = Some(self.branch(last));
            }
        }
        execs
    }

    /// `c` narrowed by the branch at the end of `q` towards one successor.
    fn edge(&mut self, c: Bool, q: usize, taken: bool) -> Bool {
        if self.wide_bits.get(q).copied().unwrap_or(false) {
            // the wave's decision: it says nothing about this lane's own bit
            return c;
        }
        match self.when[q] {
            Some(w) if taken => self.b.and(c, w),
            Some(w) => {
                let nw = self.b.not(w);
                self.b.and(c, nw)
            }
            None => c,
        }
    }

    /// Joins whose constant fails on some edge, and joins that need another
    /// pass because a later edge turned out to derive from EXEC or VALU.
    fn check_joins(&mut self, cond: &[Bool]) -> (Vec<Value>, Vec<Value>) {
        let mut wrong = Vec::new();
        let mut new_derived = Vec::new();
        let mut seen_derived = HashSet::new();
        let mut bdd_seen: Set<(Bool, Bool)> = Set::default();
        let mut j = 0;
        let mut p = 0;
        // Checking an argument can resolve another join; it is checked too.
        while j < self.joins.len() || p < self.phi_joins.len() {
            while j < self.joins.len() {
                let (block, id, value, was_derived) = (
                    self.joins[j].block,
                    self.joins[j].id,
                    self.joins[j].value,
                    self.joins[j].derived,
                );
                let mut failed = false;
                for (n, a) in self.joins[j].args.clone().into_iter().enumerate() {
                    let (q, taken) = self.incoming[block][n];
                    let e = self.edge(cond[q], q, taken);
                    let (m, d) = self.mask(a);
                    if !was_derived
                        && d
                        && !self.derived_phis.contains(&id)
                        && seen_derived.insert(id)
                    {
                        new_derived.push(id);
                    }
                    if !failed
                        && !(if value {
                            self.b.implies_with(e, m, &mut bdd_seen)
                        } else {
                            self.b.disjoint_with(e, m, &mut bdd_seen)
                        })
                    {
                        wrong.push(id);
                        failed = true;
                    }
                }
                j += 1;
            }
            while p < self.phi_joins.len() {
                let (id, was_derived) = (self.phi_joins[p].id, self.phi_joins[p].derived);
                for a in self.phi_joins[p].args.clone() {
                    let (_, d) = self.mask(a);
                    if !was_derived
                        && d
                        && !self.derived_phis.contains(&id)
                        && seen_derived.insert(id)
                    {
                        new_derived.push(id);
                    }
                }
                p += 1;
            }
        }
        (wrong, new_derived)
    }

    fn finish(
        mut self,
        execs: &[Vec<Option<Bool>>],
        cond: &[Bool],
    ) -> Result<Structured, ShaderError> {
        let phi_joins = std::mem::take(&mut self.phi_joins);
        let mut phi_masks = HashMap::with_capacity(phi_joins.len());
        // (per joined mask: its block, and what each edge brings where the edge is taken;
        // only where a stripped form left a branch out)
        let sites = crate::ir::left(self.p);
        let mut joined: Vec<(Value, usize, Vec<Bool>)> = Vec::new();
        for pj in phi_joins {
            let mut brought = Vec::new();
            let incoming: Vec<Bool> = pj
                .args
                .into_iter()
                .enumerate()
                .map(|(n, a)| {
                    let (q, taken) = self.incoming[pj.block][n];
                    let e = self.edge(cond[q], q, taken);
                    let m = self.mask(a).0;
                    if !sites.is_empty() {
                        brought.push(self.b.and(m, e));
                    }
                    self.b.given(m, e)
                })
                .collect();
            if !sites.is_empty() {
                joined.push((pj.id, pj.block, brought));
            }
            phi_masks.insert(pj.id, incoming);
        }
        let blocks = &self.p.blocks;
        let b = &mut self.b;
        let mut forced_cache: Map<Bool, Option<Vec<u8>>> = Map::default();
        let mut gcache: Map<(Bool, Bool), Option<Bool>> = Map::default();
        let mut bdd_seen: Set<(Bool, Bool)> = Set::default();
        let guards = blocks
            .iter()
            .enumerate()
            .map(|(n, block)| {
                let cn = cond[n];
                block
                    .insts
                    .iter()
                    .zip(&execs[n])
                    .map(|(inst, exec)| match (exec, &inst.fields) {
                        (None, _)
                        | (_, Fields::Sop { .. } | Fields::Sopp { .. } | Fields::Smem { .. }) => {
                            None
                        }
                        (&Some(e), _) => *gcache.entry((e, cn)).or_insert_with(|| {
                            if b.implies_with(cn, e, &mut bdd_seen) {
                                None
                            } else {
                                let f = forced_cache.entry(cn).or_insert_with(|| b.forced_vars(cn));
                                Some(b.given_with(e, f.as_deref()))
                            }
                        }),
                    })
                    .collect()
            })
            .collect();
        let mut when_cache: Map<(Bool, Bool), Bool> = Map::default();
        let exits = blocks
            .iter()
            .enumerate()
            .map(|(n, block)| match block.exit {
                Exit::Jump(t) => LaneExit::Jump(t),
                Exit::End => LaneExit::End,
                Exit::Indirect => LaneExit::Indirect,
                Exit::Branch { taken, not_taken } => {
                    let w = self.when[n].unwrap_or(Bool::FALSE);
                    let cn = cond[n];
                    let when = *when_cache.entry((w, cn)).or_insert_with(|| {
                        let f = forced_cache.entry(cn).or_insert_with(|| b.forced_vars(cn));
                        b.given_with(w, f.as_deref())
                    });
                    LaneExit::Branch {
                        when,
                        taken,
                        not_taken,
                    }
                }
            })
            .collect();
        if self.b.overflow {
            return Err(TOO_LARGE);
        }
        // Exports go by low dword. A low dword read with two high dwords
        // (one rewritten alone) names no one mask: it is left out, so
        // lowering refuses what reads it instead of taking the other
        // pair's lanes 32-63. Not where the low dword holds a number: see
        // the shortcut in `mask`.
        let (mut high, mut split) = (Map::default(), HashSet::new());
        let keys = self.masks.keys().chain(self.other.keys());
        for &(lo, hi) in keys.chain(&self.seen) {
            if *high.entry(lo).or_insert(hi) != hi {
                split.insert(lo);
            }
        }
        self.masks.retain(|k, _| !split.contains(&k.0));
        self.active.retain(|lo| !split.contains(lo));
        let mut left = HashMap::new();
        let mut revived = HashSet::new();
        let mut leaks = HashSet::new();
        for site in &sites {
            let Some(gone) = self.left[site.block] else { continue };
            let stayed = self.b.not(gone);
            // Masks joined inside the region (the lanes still in a loop, the lanes of
            // either arm of a branch) hold only lanes that stayed if every edge brings
            // only such lanes, taking the same of the other joins: the largest set of
            // joins for which that holds, found by dropping the ones that fail.
            let mut tame: Vec<usize> =
                (0..joined.len()).filter(|&j| site.region[joined[j].1]).collect();
            let mut known;
            loop {
                known = Bool::TRUE;
                for &j in &tame {
                    let born = self.index[joined[j].1];
                    let phi = self.b.atom(Atom::Phi(joined[j].0), born);
                    let not = self.b.not(phi);
                    let within = self.b.or(not, stayed);
                    known = self.b.and(known, within);
                }
                let before = tame.len();
                tame.retain(|&j| {
                    joined[j].2.iter().all(|&m| {
                        let m = self.b.and(m, known);
                        self.b.implies(m, stayed)
                    })
                });
                if tame.len() == before {
                    break;
                }
            }
            for x in (0..blocks.len()).filter(|&x| site.region[x]) {
                for (i, e) in execs[x].iter().enumerate() {
                    let &Some(e) = e else { continue };
                    let e = self.b.and(e, cond[x]);
                    let e = self.b.and(e, known);
                    if !self.b.implies(e, stayed) {
                        revived.insert((x, i));
                    }
                }
            }
            // EXEC as the region leaves it: joined after the region from one of its blocks, or
            // written in it and read after it. (A pair no instruction reads as a mask is no
            // one's EXEC.)
            let wave64 = self.p.wave64;
            let mut handed: Vec<(Key, Bool)> = Vec::new();
            for (t, block) in blocks.iter().enumerate().filter(|(t, _)| !site.region[*t]) {
                let arg = |reg: Reg, n: usize| block.phis.iter().find(|f| f.reg == reg).map(|f| f.args[n]);
                for n in 0..self.incoming[t].len() {
                    let (q, taken) = self.incoming[t][n];
                    if !site.region[q] {
                        continue;
                    }
                    let Some(lo) = arg(Reg::S(EXEC), n) else { continue };
                    let hi = if wave64 { arg(Reg::S(EXEC + 1), n).unwrap_or(lo) } else { lo };
                    let e = self.edge(cond[q], q, taken);
                    handed.push(((lo, hi), e));
                }
                for inst in &block.insts {
                    let Some(k) = self.key(|r| inst.read(r), EXEC) else { continue };
                    let made = self.defs.get(&k.0).or(self.phis.get(&k.0)).map(|d| d.0);
                    if made.is_some_and(|x| site.region[x]) {
                        handed.push((k, Bool::TRUE));
                    }
                }
            }
            for (k, e) in handed {
                let Some(&m) = self.masks.get(&k).or(self.other.get(&k)) else { continue };
                let m = self.b.and(m, e);
                let m = self.b.and(m, known);
                if !self.b.implies(m, stayed) {
                    leaks.insert(site.block);
                }
            }
            left.insert(site.block, self.b.given(gone, cond[site.block]));
        }
        if !sites.is_empty() && self.b.overflow {
            return Err(TOO_LARGE);
        }
        Ok(Structured {
            masks: self.masks.iter().map(|(&(lo, _), &m)| (lo, m)).collect(),
            highs: self
                .masks
                .keys()
                .filter(|(lo, hi)| lo != hi)
                .map(|&(lo, hi)| (hi, lo))
                .collect(),
            paired_masks: if self.p.wave64 { self.masks } else { Map::default() },
            active: self.active,
            wide: self.wide,
            wave_any: self.wave_any,
            scc_some: self
                .scc_lane
                .iter()
                .filter(|(scc, _)| !self.scc_every.contains(scc))
                .map(|(&scc, &m)| (scc, m))
                .collect(),
            phi_masks,
            mixed: self.mixed,
            left,
            revived,
            leaks,
            bools: self.b,
            exits,
            guards,
            reach: cond.to_vec(),
        })
    }

    fn key(&self, value: impl Fn(Reg) -> Option<Value>, code: u8) -> Option<Key> {
        let lo = value(Reg::S(code))?;
        let hi = if self.p.wave64 {
            value(Reg::S(code + 1))?
        } else {
            lo
        };
        Some((lo, hi))
    }

    fn born(&self, v: Value) -> usize {
        match (self.defs.get(&v), self.phis.get(&v)) {
            (Some(&(b, _)), _) | (_, Some(&(b, _))) => self.index[b],
            _ => 0,
        }
    }

    fn exec(&mut self, inst: &Inst) -> Bool {
        match self.key(|r| inst.read(r), EXEC) {
            Some(k) => self.mask(k).0,
            None => Bool::TRUE,
        }
    }

    /// The mask a value pair holds, and whether it derives from EXEC or a
    /// VALU result.
    fn mask(&mut self, k: Key) -> (Bool, bool) {
        if let Some(&m) = self.masks.get(&k) {
            return (m, true);
        }
        if let Some(&m) = self.other.get(&k) {
            return (m, false);
        }
        let p = self.p;
        let (m, derived) = match self.join(k) {
            Some(join) => join,
            None => {
                let (lo, hi) = (self.defs.get(&k.0).copied(), self.defs.get(&k.1).copied());
                let def = |d: Option<(usize, usize)>| d.map(|(b, i)| &p.blocks[b].insts[i]);
                let m = match (lo, hi) {
                    (Some(at), Some(hi)) if at == hi => def(lo)
                        .and_then(|i| self.sop(i))
                        .and_then(|r| r.dst)
                        .map(|d| d.1),
                    _ => None,
                };
                // What an EXEC write the pass does not follow leaves there.
                let exec_write = |d: Option<(usize, usize)>, v: Value| {
                    def(d).is_some_and(|i| {
                        i.write(Reg::S(EXEC)) == Some(v) || i.write(Reg::S(EXEC + 1)) == Some(v)
                    })
                };
                let derived = exec_write(lo, k.0) || exec_write(hi, k.1);
                // The atom holds both dwords as read here, so each lane
                // tests its own half however the two were written.
                let m = m.unwrap_or_else(|| {
                    let born = self.born(k.0).max(self.born(k.1));
                    self.b.atom(Atom::Opaque(k.0, k.1), born)
                });
                (m, derived)
            }
        };
        let cache = if derived {
            &mut self.masks
        } else {
            &mut self.other
        };
        cache.insert(k, m);
        (m, derived)
    }

    /// The block that joins the pair `k`, and what each of its predecessors brings; none for a
    /// pair no block joins.
    fn ways(&self, k: Key) -> Option<(usize, Vec<Key>)> {
        let (lo, hi) = (self.phis.get(&k.0).copied(), self.phis.get(&k.1).copied());
        let block = match (lo, hi) {
            (Some((a, _)), Some((b, _))) if a != b => return None,
            (Some((b, _)), _) | (_, Some((b, _))) => b,
            _ => return None,
        };
        let target = &self.p.blocks[block];
        let arg = |phi: Option<(usize, usize)>, own: Value, n: usize| {
            phi.map_or(own, |(_, i)| target.phis[i].args[n])
        };
        let args = (0..target.preds.len()).map(|n| (arg(lo, k.0, n), arg(hi, k.1, n)));
        Some((block, args.collect()))
    }

    /// A mask joined by phis at a block entry, and whether a mask coming in
    /// on a forward edge derives from EXEC or a VALU result. Where every
    /// lane arriving so far has the incoming mask set (or clear), the join
    /// is that constant, for a lane can only read it after arriving.
    fn join(&mut self, k: Key) -> Option<(Bool, bool)> {
        let (block, args) = self.ways(k)?;
        let id = if self.phis.contains_key(&k.0) { k.0 } else { k.1 };
        let mut derived = self.derived_phis.contains(&id);
        // (edge condition, mask) per forward edge; back edges come later.
        let mut forward = Vec::new();
        for (n, &a) in args.iter().enumerate() {
            let (q, taken) = self.incoming[block][n];
            if self.index[q] < self.index[block] {
                let (m, d) = self.mask(a);
                derived |= d;
                let e = self.edge(self.first[q], q, taken);
                forward.push((e, m));
            } else {
                self.seen.push(a);
            }
        }
        if forward.len() == args.len()
            && let Some(&(_, m)) = forward.first()
            && forward.iter().all(|f| f.1 == m)
        {
            return Some((m, derived));
        }
        if !self.unresolved.contains(&id) {
            let mut bdd_seen: Set<(Bool, Bool)> = Set::default();
            for value in [true, false] {
                let b = &mut self.b;
                let holds = forward.iter().all(|&(e, m)| {
                    if value {
                        b.implies_with(e, m, &mut bdd_seen)
                    } else {
                        b.disjoint_with(e, m, &mut bdd_seen)
                    }
                });
                if holds {
                    self.joins.push(Join {
                        block,
                        id,
                        value,
                        derived,
                        args,
                    });
                    let m = if value { Bool::TRUE } else { Bool::FALSE };
                    return Some((m, derived));
                }
            }
        }
        if self.phi_join_ids.insert(id) {
            self.phi_joins.push(PhiJoin {
                block,
                id,
                derived,
                args,
            });
        }
        let born = self.index[block];
        Some((self.b.atom(Atom::Phi(id), born), derived))
    }

    fn operand(&mut self, inst: &Inst, op: &Operand) -> Option<(Bool, bool)> {
        if let Operand::Scalar { code, .. } = *op
            && code != NULL
        {
            let k = self.key(|r| inst.read(r), code)?;
            return Some(self.mask(k));
        }
        let m = match constant(op, self.p.wave64)? {
            0 => Bool::FALSE,
            v if v == self.every_lane() => Bool::TRUE,
            v => self.b.atom(Atom::Constant(v), 0),
        };
        Some((m, false))
    }

    /// The mask of every lane.
    fn every_lane(&self) -> u64 {
        u64::MAX >> (32 * u8::from(!self.p.wave64))
    }

    /// What `k` holds, followed back through joins, moves and the operations masks and numbers
    /// both go through. What an operation makes of a register that is a mask on every way to it
    /// is a mask too: the lanes the other operand picks.
    fn origin(&mut self, k: Key) -> Origin {
        if let Some(&known) = self.origins.get(&k) {
            return known;
        }
        // (only where both are found does it matter where the walk ends)
        let mut found = self.follow(k, false, &mut Vec::new());
        if found.both() {
            found = self.follow(k, true, &mut Vec::new());
        }
        self.origins.insert(k, found);
        found
    }

    /// The walk of [`Self::origin`]; the registers it comes through go to `through`. `ends`:
    /// whether it ends at an operation with a mask, else both operands count.
    fn follow(&self, k: Key, ends: bool, through: &mut Vec<Key>) -> Origin {
        let mut found = Origin::default();
        let mut seen: Set<Key> = Set::default();
        let mut open = vec![k];
        while let Some(k) = open.pop() {
            if !seen.insert(k) {
                continue;
            }
            // (known to be the one or the other alone: so it is with either `ends`)
            if let Some(&known) = self.origins.get(&k)
                && !known.both()
            {
                found = found.or(known);
                continue;
            }
            through.push(k);
            let from = open.len();
            let (direct, operation) = self.sources(k, &mut open);
            let mask = |&s: &Key| self.follow(s, false, &mut Vec::new()) == Origin::MASK;
            if ends && operation && open[from..].iter().any(mask) {
                open.truncate(from);
                found.mask = true;
            } else {
                found = found.or(direct);
            }
        }
        found
    }

    /// One step of [`Self::follow`]: the registers `k` is made of go to `open`; what else it is
    /// made of comes back, with whether an operation on two masks made it.
    fn sources(&self, k: Key, open: &mut Vec<Key>) -> (Origin, bool) {
        let p = self.p;
        let neither = Origin::default();
        if let Some((block, args)) = self.ways(k) {
            if p.blocks[block].phis.iter().any(|f| f.reg == Reg::S(EXEC) && f.value == k.0) {
                return (Origin::MASK, false);
            }
            open.extend(args);
            return (neither, false);
        }
        let inst = match (self.defs.get(&k.0), self.defs.get(&k.1)) {
            (Some(&lo), Some(&hi)) if lo == hi => &p.blocks[lo.0].insts[lo.1],
            (None, None) if p.inputs.contains(&(Reg::S(EXEC), k.0)) => return (Origin::MASK, false),
            // (halves written apart are read as they are: [`Atom::Opaque`])
            _ => return (Origin::NUMBER, false),
        };
        if inst.write(Reg::S(EXEC)) == Some(k.0) {
            return (Origin::MASK, false);
        }
        let src = match &inst.fields {
            Fields::Valu(_) => {
                let one_lane = matches!(inst.name(), "v_readfirstlane_b32" | "v_readlane_b32");
                return (if one_lane { Origin::NUMBER } else { Origin::MASK }, false);
            }
            Fields::Sop { src, .. } => src,
            _ => return (Origin::NUMBER, false),
        };
        let width = if p.wave64 { "_b64" } else { "_b32" };
        let op = inst.name().strip_prefix("s_").and_then(|n| n.strip_suffix(width)).unwrap_or_default();
        if op == "wqm" || op.ends_with("_saveexec") || op.ends_with("_wrexec") {
            return (Origin::MASK, false);
        }
        let operation = MASK_OPERATIONS.contains(&op);
        if !operation && !matches!(op, "mov" | "not" | "cselect") {
            return (Origin::NUMBER, false);
        }
        let mut found = neither;
        for op in src {
            let register = match *op {
                Operand::Scalar { code, .. } if code != NULL => self.key(|r| inst.read(r), code),
                _ => None,
            };
            match (register, constant(op, p.wave64)) {
                (Some(k), _) => open.push(k),
                (_, Some(v)) if v == 0 || v == self.every_lane() => {}
                _ => found.number = true,
            }
        }
        (found, operation)
    }

    /// [`Atom::Same`] of the register `k` and `word`, where `k` holds a number on some ways to it
    /// and a lane mask on others; none where it holds the one or the other however the wave
    /// came, and none where `word` holds a mask: two masks are compared lane by lane.
    fn same(&mut self, k: Key, word: Word) -> Option<Bool> {
        if !self.origin(k).both() {
            return None;
        }
        let mut born = self.born(k.0).max(self.born(k.1));
        if let Word::Register(lo, hi) = word {
            if self.origin((lo, hi)).mask {
                return None;
            }
            born = born.max(self.born(lo)).max(self.born(hi));
        }
        if !self.mixed.contains(&k.0) || !self.mixed.contains(&k.1) {
            let mut through = Vec::new();
            self.follow(k, true, &mut through);
            for k in through {
                if self.origin(k).both() {
                    self.mixed.extend([k.0, k.1]);
                }
            }
        }
        Some(self.b.atom(Atom::Same(k.0, k.1, word), born))
    }

    /// [`Self::same`] of the two operands of a comparison, whichever of them is the register.
    fn same_operands(&mut self, inst: &Inst, a: &Operand, c: &Operand) -> Option<Bool> {
        for (x, y) in [(a, c), (c, a)] {
            let register = |op: &Operand| match *op {
                Operand::Scalar { code, .. } if code != NULL => self.key(|r| inst.read(r), code),
                _ => None,
            };
            let Some(k) = register(x) else { continue };
            let word = match register(y) {
                Some((lo, hi)) => Word::Register(lo, hi),
                None => Word::Constant(constant(y, self.p.wave64)?),
            };
            if let Some(same) = self.same(k, word) {
                return Some(same);
            }
        }
        None
    }

    /// "Some lane is set" of what the register `k` holds, as the lane's own answer `m`: a number
    /// that came there is asked whether it is zero ([`Atom::Same`]).
    fn not_zero(&mut self, k: Key, m: Bool) -> Bool {
        match self.same(k, Word::Constant(0)) {
            Some(zero) => {
                let some = self.b.not(zero);
                self.b.or(m, some)
            }
            None => m,
        }
    }

    /// Lane-mask meaning of a lane-width scalar operation.
    fn sop(&mut self, inst: &Inst) -> Option<SopMasks> {
        let Fields::Sop { dst, src, .. } = &inst.fields else {
            return None;
        };
        let width = if self.p.wave64 { "_b64" } else { "_b32" };
        let op = inst.name().strip_prefix("s_")?.strip_suffix(width)?;
        let dst = match dst {
            Some(Operand::Scalar { code, .. }) if *code != NULL => {
                self.key(|r| inst.write(r), *code)
            }
            _ => None,
        };
        let exec_out = self.key(|r| inst.write(r), EXEC);
        let (save, f) = match (op.strip_suffix("_saveexec"), op.strip_suffix("_wrexec")) {
            (Some(f), _) => (Some(true), f),
            (_, Some(f)) => (Some(false), f),
            _ => (None, op),
        };
        let mut derived = exec_out.is_some() || save.is_some();
        let mut arg = |n: usize, l: &mut Self| {
            let (m, d) = l.operand(inst, src.get(n)?)?;
            derived |= d;
            Some(m)
        };
        if let Some(saveexec) = save {
            let s = arg(0, self)?;
            let exec = self.exec(inst);
            let new = self.combine(f, s, exec)?;
            let saved = if saveexec { exec } else { new };
            return Some(SopMasks {
                dst: dst.map(|d| (d, saved)),
                exec: exec_out.map(|e| (e, new)),
                derived,
                scc: Some(new),
            });
        }
        let (result, scc) = match op {
            "mov" => (arg(0, self)?, None),
            "not" => {
                let a = arg(0, self)?;
                let r = self.b.not(a);
                (r, Some(r))
            }
            "wqm" => {
                let a = arg(0, self)?;
                let lo = dst.or(exec_out)?.0;
                let born = self.born(lo);
                let q = self.b.atom(Atom::Quad(lo), born);
                let r = self.b.or(a, q);
                (r, Some(r))
            }
            "cselect" => {
                let (a, c) = (arg(0, self)?, arg(1, self)?);
                let scc = inst.read(Reg::Scc)?;
                if self.clear_after_loop(scc) {
                    (c, None)
                } else {
                    let born = self.born(scc);
                    let u = self.b.atom(Atom::Uniform(scc), born);
                    (self.b.ite(u, a, c), None)
                }
            }
            _ => {
                let (a, c) = (arg(0, self)?, arg(1, self)?);
                let r = self.combine(op, a, c)?;
                (r, Some(r))
            }
        };
        Some(SopMasks {
            dst: dst.map(|d| (d, result)),
            exec: exec_out.map(|e| (e, result)),
            derived,
            scc,
        })
    }

    /// Whether SCC value `scc` is clear wherever it is read: the instruction before an
    /// `s_cbranch_execnz` that closes a loop wrote it as "the EXEC it leaves is not
    /// empty" (`s_andn2_wrexec`, say), and the wave leaves `do { .. } while (EXEC)`
    /// with EXEC empty. A read inside the loop or behind another way out of it sees a
    /// join of this value, not the value itself.
    fn clear_after_loop(&self, scc: Value) -> bool {
        let Some(&(b, i)) = self.defs.get(&scc) else {
            return false;
        };
        let block = &self.p.blocks[b];
        let (Some(writer), Some(last)) = (block.insts.get(i), block.insts.last()) else {
            return false;
        };
        let exec = writer.write(Reg::S(EXEC));
        let back = match block.exit {
            Exit::Branch { taken, .. } => self.index[taken] <= self.index[b],
            _ => false,
        };
        back && i + 2 == block.insts.len()
            && exec.is_some()
            && last.name() == "s_cbranch_execnz"
            && last.read(Reg::S(EXEC)) == exec
            && (!self.p.wave64 || last.read(Reg::S(EXEC + 1)) == writer.write(Reg::S(EXEC + 1)))
    }

    fn combine(&mut self, f: &str, a: Bool, c: Bool) -> Option<Bool> {
        let b = &mut self.b;
        Some(match f {
            "and" => b.and(a, c),
            "or" => b.or(a, c),
            "xor" => b.xor(a, c),
            "andn2" => {
                let nc = b.not(c);
                b.and(a, nc)
            }
            "orn2" => {
                let nc = b.not(c);
                b.or(a, nc)
            }
            "andn1" => {
                let na = b.not(a);
                b.and(na, c)
            }
            "orn1" => {
                let na = b.not(a);
                b.or(na, c)
            }
            "nand" => {
                let r = b.and(a, c);
                b.not(r)
            }
            "nor" => {
                let r = b.or(a, c);
                b.not(r)
            }
            "xnor" => {
                let r = b.xor(a, c);
                b.not(r)
            }
            _ => return None,
        })
    }

    /// Records the masks `inst` defines; `exec` is EXEC there, if known.
    fn step(&mut self, inst: &Inst, exec: Option<Bool>) {
        let name = inst.name();
        match &inst.fields {
            Fields::Sop { src, .. } => {
                let mut takes_mask = false;
                for s in src {
                    if let Operand::Scalar { code, .. } = *s
                        && code != NULL
                        && let Some(k) = self.key(|r| inst.read(r), code)
                    {
                        let phi = self.phis.contains_key(&k.0) || self.phis.contains_key(&k.1);
                        takes_mask |= self.masks.contains_key(&k) || phi && self.mask(k).1;
                    }
                }
                let touches_exec =
                    inst.write(Reg::S(EXEC)).is_some() || inst.read(Reg::S(EXEC)).is_some();
                if (takes_mask || touches_exec)
                    && let Some(r) = self.sop(inst).filter(|r| r.derived)
                {
                    for (k, m) in r.dst.into_iter().chain(r.exec) {
                        self.masks.insert(k, m);
                        // EXEC itself holds the lanes that run here.
                        if r.exec.is_some_and(|e| e.0 == k)
                            || exec.is_some_and(|e| self.b.implies(m, e))
                        {
                            self.active.insert(k.0);
                        }
                    }
                    if let (Some(scc), Some(m)) = (inst.write(Reg::Scc), r.scc) {
                        let some = match (r.dst, r.exec) {
                            (Some((k, _)), None) if !self.quad_sources.contains(&k.0) => self.not_zero(k, m),
                            _ => m,
                        };
                        self.scc_lane.insert(scc, some);
                        // A kill: SCC is "the result is not zero", and `s_wqm` widens the
                        // result into EXEC past the branch on it.
                        if let (Some((k, d)), None) = (r.dst, r.exec)
                            && d == m
                            && self.quad_sources.contains(&k.0)
                            // (nothing killed: its only test was left out)
                            && (m != Bool::TRUE || self.kept.is_empty())
                        {
                            let born = self.born(k.0);
                            let q = self.b.atom(Atom::QuadLive(k.0), born);
                            self.scc_quad.insert(scc, q);
                        }
                    }
                }
                // `s_cmp_eq/lg` of a mask: "no lane differs" per lane. A register that holds a
                // number where the wave came another way is compared there as the number it is
                // ([`Atom::Same`]): a lane's bit of a flag 0x80 is set in lane 7 alone. Equal
                // numbers have equal bits, so the lane's bit stays in the condition, with all
                // that follows from it.
                let width = if self.p.wave64 { "64" } else { "32" };
                if takes_mask
                    && let (Some(rest), Some(scc)) =
                        (name.strip_prefix("s_cmp_"), inst.write(Reg::Scc))
                    && rest
                        .strip_suffix(width)
                        .is_some_and(|r| r == "eq_u" || r == "lg_u")
                    && let [a, c] = &src[..]
                    && let (Some((a, _)), Some((c, _))) =
                        (self.operand(inst, a), self.operand(inst, c))
                {
                    let mut ne = self.b.xor(a, c);
                    if let Some(same) = self.same_operands(inst, &src[0], &src[1]) {
                        let other = self.b.not(same);
                        ne = self.b.or(ne, other);
                    }
                    let m = if rest.starts_with("eq") {
                        self.b.not(ne)
                    } else {
                        ne
                    };
                    self.scc_lane.insert(scc, m);
                    if rest.starts_with("eq") {
                        self.scc_every.insert(scc);
                    }
                }
                // `s_bcnt1` of a mask every running lane sees alike (EXEC under a scalar
                // condition, or EXEC itself): its SCC, "some lane is set", is each lane's own
                // bit. A branch on it then reads no ballot.
                if takes_mask
                    && name.starts_with("s_bcnt1_i32_b")
                    && let Some(scc) = inst.write(Reg::Scc)
                    && let [a] = &src[..]
                    && let Some((m, true)) = self.operand(inst, a)
                {
                    let e = exec.unwrap_or(Bool::TRUE);
                    let own = self.b.given(m, e);
                    if self.b.implies(m, e)
                        && self.b.support(own).iter().all(|a| matches!(a, Atom::Uniform(_)))
                    {
                        self.scc_lane.insert(scc, own);
                    }
                }
            }
            Fields::Valu(v) => {
                let exec = self.exec(inst);
                let lane = |l: &mut Self, k: Key| {
                    let a = match l.kept.get(&k.0) {
                        Some(true) => Bool::TRUE,
                        Some(false) => Bool::FALSE,
                        None => {
                            let born = l.born(k.0);
                            l.b.atom(Atom::Lane(k.0), born)
                        }
                    };
                    let m = l.b.and(exec, a);
                    l.masks.insert(k, m);
                    l.active.insert(k.0);
                };
                // A select reads a mask nothing else may: a join of compare
                // results is resolved here, as for EXEC. A carry-in is only
                // recorded for `finish`: resolving its join would turn a
                // refusal into a per-lane phi, wrong after a divergent branch.
                if (name == "v_cndmask_b32" || name.contains("_co_ci_"))
                    && let Some(&Operand::Scalar { code, .. }) = v.src.get(2)
                    && code != NULL
                    && let Some(k) = self.key(|r| inst.read(r), code)
                {
                    if name == "v_cndmask_b32" {
                        self.mask(k);
                    } else {
                        self.seen.push(k);
                    }
                }
                if matches!(name, "v_div_fmas_f32" | "v_div_fmas_f64")
                    && let Some(k) = self.key(|r| inst.read(r), VCC)
                {
                    self.mask(k);
                }
                if name.starts_with("v_cmpx") {
                    if let Some(k) = self.key(|r| inst.write(r), EXEC) {
                        lane(self, k);
                    }
                } else {
                    let compare = v.dst.filter(|_| name.starts_with("v_cmp"));
                    for op in compare.iter().chain(&v.carry) {
                        if let Operand::Scalar { code, .. } = *op
                            && let Some(k) = self.key(|r| inst.write(r), code)
                        {
                            lane(self, k);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// The tests of [`Self::dithers`] that do nothing but discard, with the result that does
    /// not: with the other one no lane reaches a last export. So every lane the title exports
    /// had the result taken here, and its pixel stays what it was; only the discarded ones are
    /// added. A test that also chooses between two exports, or between two values of a lane
    /// exported either way, is left as it is.
    fn dithers_kept(&mut self, execs: &[Vec<Option<Bool>>], cond: &[Bool]) -> Map<Value, bool> {
        let p = self.p;
        let mut exported = Bool::FALSE;
        for (n, block) in p.blocks.iter().enumerate() {
            for (inst, exec) in block.insts.iter().zip(&execs[n]) {
                if let Fields::Exp { done: true, .. } = inst.fields {
                    let here = self.b.and(cond[n], exec.unwrap_or(Bool::TRUE));
                    exported = self.b.or(exported, here);
                }
            }
        }
        let mut kept = Map::default();
        for atom in self.b.support(exported) {
            let Atom::Lane(v) = atom else { continue };
            if !self.dithers.contains(&v) {
                continue;
            }
            let born = self.born(v);
            let set = self.b.atom(atom, born);
            let clear = self.b.not(set);
            let (with, without) = (self.b.given(exported, set), self.b.given(exported, clear));
            if without == Bool::FALSE {
                kept.insert(v, true);
            } else if with == Bool::FALSE {
                kept.insert(v, false);
            }
        }
        kept
    }

    /// The per-lane condition under which a block's closing branch is taken.
    /// How the console decides the branch `inst` on a lane mask, in terms of the lanes' own
    /// `when` ([`Self::branch`]): taken when some lane's holds (`true`) or when every lane's
    /// does (`false`). `execnz`/`vccnz` ask for some set bit, `execz`/`vccz` for none; SCC
    /// of a mask operation is "some lane's bit is set", SCC of `s_cmp_eq` of two masks is
    /// "every lane's is" ([`Self::scc_every`]), and `scc0` branches on the opposite. None
    /// for a branch on a scalar condition.
    fn wave_kind(&self, inst: &Inst) -> Option<bool> {
        match inst.name() {
            "s_cbranch_execnz" | "s_cbranch_vccnz" => Some(true),
            "s_cbranch_execz" | "s_cbranch_vccz" => Some(false),
            n @ ("s_cbranch_scc0" | "s_cbranch_scc1") => {
                let scc = inst.read(Reg::Scc)?;
                self.scc_lane.get(&scc)?;
                // set: SCC is 1 when some lane's bit is set (every lane's, for a compare)
                let every = self.scc_every.contains(&scc);
                Some((n == "s_cbranch_scc1") != every)
            }
            _ => None,
        }
    }

    fn branch(&mut self, inst: &Inst) -> Bool {
        let exec = self.exec(inst);
        match inst.name() {
            "s_cbranch_execz" => self.b.not(exec),
            "s_cbranch_execnz" => exec,
            n @ ("s_cbranch_vccz" | "s_cbranch_vccnz") => {
                let any = match self.key(|r| inst.read(r), VCC) {
                    Some(k) => {
                        let vcc = self.mask(k).0;
                        let any = self.b.and(vcc, exec);
                        self.not_zero(k, any)
                    }
                    None => Bool::FALSE,
                };
                if n.ends_with("nz") {
                    any
                } else {
                    self.b.not(any)
                }
            }
            n => {
                let Some(scc) = inst.read(Reg::Scc) else {
                    return Bool::FALSE;
                };
                let set = match self.scc_quad.get(&scc).or(self.scc_lane.get(&scc)) {
                    Some(&m) => m,
                    None => {
                        let born = self.born(scc);
                        self.b.atom(Atom::Uniform(scc), born)
                    }
                };
                if n == "s_cbranch_scc1" {
                    set
                } else {
                    self.b.not(set)
                }
            }
        }
    }

    /// What a lane knows on entering each block, to a fixpoint. A loop
    /// header forgets what the back edge says about atoms the loop redefines.
    fn paths(&mut self) -> Result<Vec<Bool>, ShaderError> {
        let n = self.p.blocks.len();
        let mut cond = vec![Bool::FALSE; n];
        let mut changed_at = vec![0u32; n];
        let mut done_at = vec![0u32; n];
        let mut stamp = 1u32;
        if let Some(&entry) = self.order.first() {
            cond[entry] = Bool::TRUE;
            changed_at[entry] = stamp;
        }
        let mut forget_cache: Map<(Bool, usize), Bool> = Map::default();
        let mut forget_memo: Map<Bool, Bool> = Map::default();
        for _ in 0..MAX_ROUNDS {
            let mut changed = false;
            for i in 1..self.order.len() {
                let s = self.order[i];
                let d = done_at[s];
                if d != 0 && self.incoming[s].iter().all(|&(q, _)| changed_at[q] < d) {
                    continue;
                }
                let mut c = Bool::FALSE;
                for k in 0..self.incoming[s].len() {
                    let (q, taken) = self.incoming[s][k];
                    let mut e = self.edge(cond[q], q, taken);
                    if i <= self.index[q] {
                        e = *forget_cache.entry((e, i)).or_insert_with(|| {
                            forget_memo.clear();
                            self.b.forget(e, i, &mut forget_memo)
                        });
                    }
                    c = self.b.or(c, e);
                }
                stamp = stamp.wrapping_add(1);
                done_at[s] = stamp;
                if c != cond[s] {
                    cond[s] = c;
                    changed = true;
                    stamp = stamp.wrapping_add(1);
                    changed_at[s] = stamp;
                }
            }
            if self.b.overflow {
                return Err(TOO_LARGE);
            }
            if !changed {
                return Ok(cond);
            }
        }
        Err(ShaderError::Isa {
            offset: 0,
            reason: "lane conditions do not settle",
        })
    }
}

const TOO_LARGE: ShaderError = ShaderError::Isa {
    offset: 0,
    reason: "lane conditions too large",
};

/// `ir::build` splits irreducible loops; checked again because everything
/// here assumes a reducible graph.
fn check_reducible(p: &Program, order: &[usize], index: &[usize]) -> Result<(), ShaderError> {
    match crate::ir::irreducible_edge(&p.blocks, order, index) {
        Some((from, _)) => Err(ShaderError::Unsupported {
            offset: p.blocks[from].offset,
            what: "irreducible control flow",
        }),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small xorshift generator: the same operations on every run.
    fn next(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    /// The table as a map for each of its parts, the memo forgetting nothing. [`Bools`] must
    /// number its nodes as this does: the numbers name the conditions every later pass reads,
    /// so a translation follows them byte for byte.
    struct Reference {
        nodes: Vec<(u32, u32, u32)>,
        unique: HashMap<(u32, u32, u32), u32>,
        memo: HashMap<(u32, u32, u32), u32>,
    }

    impl Reference {
        fn new() -> Self {
            Reference {
                nodes: vec![(TERMINAL, 0, 0), (TERMINAL, 1, 1)],
                unique: HashMap::new(),
                memo: HashMap::new(),
            }
        }

        fn mk(&mut self, v: u32, lo: u32, hi: u32) -> u32 {
            if lo == hi {
                return lo;
            }
            if let Some(&b) = self.unique.get(&(v, lo, hi)) {
                return b;
            }
            let b = self.nodes.len() as u32;
            self.nodes.push((v, lo, hi));
            self.unique.insert((v, lo, hi), b);
            b
        }

        fn ite(&mut self, f: u32, g: u32, h: u32) -> u32 {
            if f == 1 || g == h {
                return g;
            }
            if f == 0 {
                return h;
            }
            if (g, h) == (1, 0) {
                return f;
            }
            if let Some(&r) = self.memo.get(&(f, g, h)) {
                return r;
            }
            let top = |b: u32| self.nodes[b as usize].0;
            let v = top(f).min(top(g)).min(top(h));
            let split = |s: &Self, b: u32| match s.nodes[b as usize] {
                (bv, lo, hi) if bv == v => (lo, hi),
                _ => (b, b),
            };
            let ((f0, f1), (g0, g1), (h0, h1)) = (split(self, f), split(self, g), split(self, h));
            let lo = self.ite(f0, g0, h0);
            let hi = self.ite(f1, g1, h1);
            let r = self.mk(v, lo, hi);
            self.memo.insert((f, g, h), r);
            r
        }
    }

    /// Random functions over `atoms` variables made in both tables, `steps` operations or
    /// until there are `MAX_NODES / 8` nodes; each result must be the same node in both.
    /// Every `wipe` steps `ite`'s memo forgets all it holds, the worst a lossy memo can do.
    fn same_as_reference(b: &mut Bools, seed: u64, atoms: u32, steps: usize, wipe: usize) {
        let mut state = seed;
        let mut r = Reference::new();
        let mut pool: Vec<Bool> = vec![Bool::FALSE, Bool::TRUE];
        for a in 0..atoms {
            let x = b.atom(Atom::Lane(Value(a)), a as usize);
            assert_eq!(x.0, r.mk(a, 0, 1));
            pool.push(x);
        }
        for step in 1..=steps {
            let mut pick = || pool[next(&mut state) as usize % pool.len()];
            let (f, g, h) = (pick(), pick(), pick());
            let (got, want) = match next(&mut state) % 4 {
                0 => (b.and(f, g), r.ite(f.0, g.0, 0)),
                1 => (b.or(f, g), r.ite(f.0, 1, g.0)),
                2 => {
                    let ng = r.ite(g.0, 0, 1);
                    (b.xor(f, g), r.ite(f.0, ng, g.0))
                }
                _ => (b.ite(f, g, h), r.ite(f.0, g.0, h.0)),
            };
            assert_eq!(got.0, want, "step {step}");
            pool.push(got);
            if step % wipe == 0 {
                b.memo.fill([u32::MAX; 4]);
            }
            if r.nodes.len() > MAX_NODES / 8 {
                break;
            }
        }
        let nodes: Vec<(u32, u32, u32)> =
            b.nodes.iter().map(|&(v, lo, hi)| (v, lo.0, hi.0)).collect();
        assert_eq!(nodes, r.nodes);
        assert!(!b.overflowed());
    }

    /// Every node is found again by its (variable, low, high), and `unique` holds each one
    /// but the constants once, at most half full.
    fn unique_holds_every_node(b: &mut Bools) {
        let count = b.nodes.len();
        for n in 2..count {
            let (v, lo, hi) = b.nodes[n];
            assert_eq!(b.mk(v, lo, hi), Bool(n as u32));
        }
        assert_eq!(b.nodes.len(), count, "a node made again");
        let mut held = vec![false; count];
        for &slot in b.unique.iter().filter(|&&s| s != 0) {
            let n = (slot & ((1 << NODE_BITS) - 1)) as usize;
            let (v, lo, hi) = b.nodes[n];
            let want = unique_slot(unique_hash(v, lo, hi), Bool(n as u32));
            assert_eq!(slot, want, "node {n} mistagged");
            let again = std::mem::replace(&mut held[n], true);
            assert!(!again, "node {n} held twice");
        }
        assert!(!held[0] && !held[1], "a constant held");
        assert!(held[2..].iter().all(|&h| h), "a node not held");
        let (used, slots) = (count - 2, b.unique.len());
        assert!(2 * used <= slots, "{used} nodes in {slots} slots");
    }

    #[test]
    fn nodes_are_numbered_as_with_maps() {
        let mut b = Bools::new();
        same_as_reference(&mut b, 0x9E37_79B9_7F4A_7C15, 12, 20_000, usize::MAX);
        // (far past the first table of each kind)
        assert!(b.nodes.len() > 16 * UNIQUE_MIN, "{} nodes", b.nodes.len());
        assert!(b.memo.len() > MEMO_MIN);
        unique_holds_every_node(&mut b);
    }

    #[test]
    fn a_memo_that_forgets_makes_no_other_node() {
        let mut b = Bools::new();
        same_as_reference(&mut b, 0xD1B5_4A32_D192_ED03, 10, 5_000, 7);
        unique_holds_every_node(&mut b);
    }

    #[test]
    fn cleared_is_new() {
        let mut b = Bools::new();
        same_as_reference(&mut b, 0xA076_1D64_78BD_642F, 12, 10_000, usize::MAX);
        b.clear();
        assert_eq!(b.nodes.len(), 2);
        assert!(b.unique.iter().all(|&s| s == 0) && b.memo.iter().all(|e| e[0] == u32::MAX));
        // (again from nothing, in tables already grown)
        same_as_reference(&mut b, 0xE703_7ED1_A0B4_28DB, 9, 4_000, usize::MAX);
        unique_holds_every_node(&mut b);
        let mut fresh = Bools::new();
        same_as_reference(&mut fresh, 0xE703_7ED1_A0B4_28DB, 9, 4_000, usize::MAX);
        assert_eq!(b.nodes, fresh.nodes);
    }

    #[test]
    fn same_nodes_keeps_the_numbering() {
        let mut b = Bools::new();
        same_as_reference(&mut b, 0x8EBC_6AF0_9C88_C6E3, 8, 3_000, usize::MAX);
        let mut c = b.same_nodes();
        unique_holds_every_node(&mut c);
        let n = b.nodes.len() as u32;
        let (x, y) = (Bool(n - 1), Bool(n - 2));
        assert_eq!(b.xor(x, y), c.xor(x, y));
        assert_eq!(b.nodes, c.nodes);
    }

    /// [`Meets::none`] adds a `Box<[u32]>` and looks up a `&[u32]` cut from a longer slice:
    /// [`FxWords`] must hash the two alike, an odd count of `u32`s (half a last word) too, and
    /// the zeros that fill that half word must not make `[x]` the same as `[x, 0]`.
    #[test]
    fn fx_words_hashes_a_boxed_condition_set_as_its_slice() {
        use std::hash::BuildHasher;
        let words = BuildHasherDefault::<FxWords>::default();
        let work: Vec<u32> = (0..9).map(|n| 0x9E37_79B9u32.wrapping_mul(n + 1)).collect();
        let mut seen = Meets::default();
        for len in 0..=6 {
            let cut = &work[3..3 + len];
            let boxed: Box<[u32]> = cut.into();
            assert_eq!(words.hash_one(&boxed), words.hash_one(cut), "length {len}");
            assert!(!seen.none.contains(cut), "length {len}");
            seen.none.insert(boxed);
            assert!(seen.none.contains(cut), "length {len}");
        }
        assert_eq!(seen.none.len(), 7);
        for len in 0..=6 {
            let padded: Vec<u32> = work[3..3 + len].iter().copied().chain([0]).collect();
            assert!(!seen.none.contains(&padded[..]), "length {len} and a zero");
        }
    }

    #[test]
    fn implies_and_disjoint_match_bdd_operations() {
        let mut b = Bools::new();
        let mut state = 0x517C_C1B7_2722_0A95u64;
        let mut pool = vec![Bool::FALSE, Bool::TRUE];
        for i in 0..8u32 {
            pool.push(b.atom(Atom::Uniform(Value(i)), i as usize));
        }
        for _ in 0..120 {
            let pick = |s: &mut u64, pool: &[Bool]| pool[next(s) as usize % pool.len()];
            let (x, y) = (pick(&mut state, &pool), pick(&mut state, &pool));
            let r = match next(&mut state) % 4 {
                0 => b.and(x, y),
                1 => b.or(x, y),
                2 => b.not(x),
                _ => b.xor(x, y),
            };
            pool.push(r);
        }
        let sample = &pool[..pool.len().min(60)];
        let mut seen: Set<(Bool, Bool)> = Set::default();
        let nodes_before = b.nodes.len();
        let mut imp_results = Vec::new();
        let mut disj_results = Vec::new();
        for &a in sample {
            for &c in sample {
                imp_results.push((a, c, b.implies_with(a, c, &mut seen)));
                disj_results.push((a, c, b.disjoint_with(a, c, &mut seen)));
            }
        }
        assert_eq!(
            b.nodes.len(),
            nodes_before,
            "implies/disjoint must not allocate BDD nodes"
        );
        for (a, c, got) in imp_results {
            let nc = b.not(c);
            let want = b.and(a, nc) == Bool::FALSE;
            assert_eq!(got, want, "implies({a:?}, {c:?})");
        }
        for (a, c, got) in disj_results {
            let want = b.and(a, c) == Bool::FALSE;
            assert_eq!(got, want, "disjoint({a:?}, {c:?})");
        }
    }

    #[test]
    fn given_matches_naive_implies_restrict() {
        let mut b = Bools::new();
        let mut state = 0x94D0_49BB_1331_11EBu64;
        let mut pool = vec![Bool::FALSE, Bool::TRUE];
        for i in 0..7u32 {
            pool.push(b.atom(Atom::Uniform(Value(i)), i as usize));
        }
        for _ in 0..100 {
            let pick = |s: &mut u64, pool: &[Bool]| pool[next(s) as usize % pool.len()];
            let (x, y) = (pick(&mut state, &pool), pick(&mut state, &pool));
            let r = match next(&mut state) % 4 {
                0 => b.and(x, y),
                1 => b.or(x, y),
                2 => b.not(x),
                _ => b.xor(x, y),
            };
            pool.push(r);
        }
        let sample = &pool[..pool.len().min(50)];
        for &known in sample {
            let forced = b.forced_vars(known);
            for &f in sample {
                let got = b.given_with(f, forced.as_deref());
                // Naive reference: restrict each variable implied true or false by `known`.
                let mut want = f;
                let mut memo: Map<Bool, Bool> = Map::default();
                for v in b.vars(f) {
                    let x = b.mk(v, Bool::FALSE, Bool::TRUE);
                    let nx = b.not(x);
                    if b.and(known, nx) == Bool::FALSE {
                        memo.clear();
                        want = b.restrict(want, v, true, &mut memo);
                    } else if b.and(known, x) == Bool::FALSE {
                        memo.clear();
                        want = b.restrict(want, v, false, &mut memo);
                    }
                }
                assert_eq!(got, want, "given({f:?}, {known:?})");
                assert_eq!(b.given(f, known), want, "given wrapper({f:?}, {known:?})");
            }
        }
    }

    /// The bounded `ite` keeps the operand canonicalisation the specialised `and`, `or`
    /// and `not` share their memo keys with: every form gives the same node, before and
    /// after a bounded call that ran out of nodes, and that call leaves the table usable.
    #[test]
    fn bounded_ite_agrees_with_and_or_not_and_gives_up_cleanly() {
        let mut b = Bools::new();
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut pool = vec![Bool::FALSE, Bool::TRUE];
        for i in 0..8u32 {
            pool.push(b.atom(Atom::Uniform(Value(i)), i as usize));
        }
        let check = |b: &mut Bools, x: Bool, y: Bool| {
            let and = b.and(x, y);
            assert_eq!(b.ite(x, y, Bool::FALSE), and, "ite(x, y, 0) == and");
            assert_eq!(b.ite(y, x, Bool::FALSE), and, "ite(y, x, 0) == and");
            assert_eq!(b.ite(x, x, y), b.or(x, y), "ite(x, x, y) == or (f == g)");
            assert_eq!(b.ite(x, y, x), and, "ite(x, y, x) == and (f == h)");
            let or = b.or(x, y);
            assert_eq!(b.ite(y, Bool::TRUE, x), or, "ite(y, 1, x) == or");
            assert_eq!(b.ite(x, Bool::FALSE, Bool::TRUE), b.not(x), "ite(x, 0, 1) == not");
        };
        for _ in 0..80 {
            let pick = |s: &mut u64, pool: &[Bool]| pool[next(s) as usize % pool.len()];
            let (x, y, z) = (pick(&mut state, &pool), pick(&mut state, &pool), pick(&mut state, &pool));
            check(&mut b, x, y);
            // A call with no room for one more node either finds its result made already
            // or gives up, never poisoning the table.
            let room = b.nodes.len();
            match b.ite_bounded(x, y, z, room) {
                Some(r) => assert_eq!(r, b.ite(x, y, z), "a result made within the budget is ite's"),
                None => assert!(!b.overflowed(), "a call out of budget must not mark the table full"),
            }
            assert_eq!(b.nodes.len(), room, "a call with no room must make no node");
            let r = b.ite(x, y, z);
            pool.push(r);
            check(&mut b, r, x);
        }
    }

    const fn sop2(op: u32, dst: u32, a: u32, b: u32) -> u32 {
        0x8000_0000 | op << 23 | dst << 16 | b << 8 | a
    }
    const fn sop1(op: u32, dst: u32, a: u32) -> u32 {
        0xBE80_0000 | dst << 16 | op << 8 | a
    }
    const VCC_LO: u32 = 106;
    const EXEC_LO: u32 = 126;
    const S_AND: u32 = 0x0E;
    const S_ANDN2: u32 = 0x14;
    /// v0 = fract(52.9829189 * v0): the end of interleaved gradient noise.
    const NOISE: [u32; 3] = [0x08 << 25 | 255, super::NOISE_SCALE, 0x7E00_0000 | 0x20 << 9 | 256];

    /// `v_cmp_<op>_f32 vcc_lo, v<a>, v<b>`.
    const fn compare(op: u32, a: u32, b: u32) -> u32 {
        0x7C00_0000 | op << 17 | b << 9 | (256 + a)
    }

    /// A pixel program that computes the noise in v0, kills the lanes each of `kills` (a
    /// compare and what the live mask in s0 makes of it) says, and exports the rest.
    fn killing(before: &[u32], kills: &[(u32, u32)]) -> Program {
        let mut words = before.to_vec();
        words.extend(NOISE);
        words.push(sop1(0x03, 0, EXEC_LO));
        for (n, &(compare, op)) in kills.iter().enumerate() {
            // compare; s0 = s0 op vcc; leave if no lane is live; exec = wqm(s0)
            let after = (kills.len() - n - 1) as u32 * 4 + 5;
            words.extend([compare, sop2(op, 0, 0, VCC_LO), 0xBF84_0000 | after, sop1(0x09, EXEC_LO, 0)]);
        }
        // v1 = 1.0; exec &= s0; exp mrt0 v1 done vm; s_endpgm
        words.extend([0x7E00_0000 | 1 << 17 | 1 << 9 | 242, sop2(S_AND, EXEC_LO, EXEC_LO, 0)]);
        words.extend([0xF800_180F, 0x0101_0101, 0xBF81_0000]);
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        crate::ir::build(&code, false, 8).expect("builds")
    }

    /// What decides whether a lane leaves early or is exported: the atoms of the branches'
    /// conditions and of the export's guard.
    fn decided_by(p: &Program, s: &Structured) -> Vec<Atom> {
        let mut atoms = Vec::new();
        for (n, block) in p.blocks.iter().enumerate() {
            if let LaneExit::Branch { when, .. } = s.exits[n] {
                atoms.extend(s.bools.support(when));
            }
            for (inst, guard) in block.insts.iter().zip(&s.guards[n]) {
                if let (Fields::Exp { .. }, Some(g)) = (&inst.fields, guard) {
                    assert_ne!(*g, Bool::FALSE, "nothing would be exported");
                    atoms.extend(s.bools.support(*g));
                }
            }
        }
        atoms
    }

    /// `noise > fade` killed, and the same said in the three other ways a compiler may.
    #[test]
    fn a_dithered_fade_kills_no_lane_where_it_is_left_out() {
        for kill in [
            (compare(4, 0, 2), S_ANDN2),  // live & !(noise > fade)
            (compare(3, 0, 2), S_AND),    // live & noise <= fade
            (compare(1, 2, 0), S_ANDN2),  // live & !(fade < noise)
            (compare(6, 2, 0), S_AND),    // live & fade >= noise
        ] {
            let p = killing(&[], &[kill]);
            assert!(!decided_by(&p, &structure(&p).unwrap()).is_empty(), "the fade as the title has it");
            assert_eq!(dither_tests_left_out(), 0);
            let s = without_dither_kills(|| structure(&p)).unwrap();
            assert_eq!(decided_by(&p, &s), [], "{kill:x?}");
            assert_eq!(dither_tests_left_out(), 1);
            assert_eq!(dither_tests_left_out(), 0, "taken once");
        }
    }

    #[test]
    fn a_cutout_beside_the_fade_still_kills() {
        // v3 < v4 is killed too.
        let p = killing(&[], &[(compare(4, 0, 2), S_ANDN2), (compare(1, 3, 4), S_ANDN2)]);
        let s = without_dither_kills(|| structure(&p)).unwrap();
        assert_eq!(dither_tests_left_out(), 1);
        let cutout = p.blocks.iter().flat_map(|b| &b.insts).filter(|i| i.name() == "v_cmp_lt_f32");
        let cutout: Vec<_> = cutout.filter_map(|i| i.write(Reg::S(VCC_LO as u8))).collect();
        let left = decided_by(&p, &s);
        assert!(left.contains(&Atom::Lane(cutout[0])), "{left:?}");
        assert!(left.iter().all(|a| matches!(a, Atom::QuadLive(_)) || *a == Atom::Lane(cutout[0])), "{left:?}");
    }

    /// Lanes with more noise than the fade are exported from one block (where v3 >= v4, or all
    /// of them), the others from another: the test chooses the pixel, so it stays.
    #[test]
    fn a_dither_that_chooses_between_two_exports_is_no_fade() {
        let export = [0xF800_180F, 0x0101_0101, 0xBF81_0000];
        for cut in [None, Some(compare(1, 3, 4))] {
            let mut words = NOISE.to_vec();
            // s0 = exec; vcc = noise > fade; exec = s0 & vcc; to the other export if none is left
            words.extend([sop1(0x03, 0, EXEC_LO), compare(4, 0, 2), sop2(S_AND, 2, 0, VCC_LO)]);
            words.extend([sop2(S_ANDN2, 3, 0, VCC_LO), sop1(0x03, EXEC_LO, 2)]);
            let first = cut.map_or(vec![], |c| vec![c, sop2(S_ANDN2, EXEC_LO, EXEC_LO, VCC_LO)]);
            words.push(0xBF88_0000 | (first.len() + 3) as u32);
            words.extend(&first);
            // v1 = 1.0, exported; exec = the other lanes; v1 = 0, exported
            words.extend([0x7E00_0000 | 1 << 17 | 1 << 9 | 242, export[0], export[1]]);
            words.extend([sop1(0x03, EXEC_LO, 3), 0x7E00_0000 | 1 << 17 | 1 << 9 | 128]);
            words.extend(export);
            let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            let p = crate::ir::build(&code, false, 8).expect("builds");
            assert_eq!(dither_tests(&p).len(), 1, "the noise is found");
            let before = decided_by(&p, &structure(&p).unwrap());
            assert!(!before.is_empty());
            let s = without_dither_kills(|| structure(&p)).unwrap();
            assert_eq!(dither_tests_left_out(), 0, "cut {cut:x?}");
            assert_eq!(decided_by(&p, &s), before);
        }
    }

    #[test]
    fn a_cutout_dithered_by_a_texture_is_no_fade() {
        // image_sample v2, v[5:6], s[8:15], s[16:19] dmask:1 dim:2D
        let sample = [0xF080_0108, 5 | 2 << 8 | 2 << 16 | 4 << 21];
        let p = killing(&sample, &[(compare(4, 0, 2), S_ANDN2)]);
        assert!(p.blocks.iter().flat_map(|b| &b.insts).any(|i| matches!(i.fields, Fields::Image { .. })));
        let s = without_dither_kills(|| structure(&p)).unwrap();
        assert_eq!(dither_tests_left_out(), 0);
        assert!(!decided_by(&p, &s).is_empty());
    }

    #[test]
    fn without_live_quads_restores_its_thread_local_flag_after_unwind() {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            without_live_quads(|| panic!("without live quads"));
        }));
        assert!(result.is_err());
        assert!(LIVE_QUADS.get());
    }

    // ---- the order of the table ----

    /// The truth table of atom `a` among six: bit `m` is the atom's value where the six
    /// atoms are the bits of `m`.
    fn atom_table(a: u32) -> u64 {
        (0..64u64).filter(|&m| m >> a & 1 != 0).fold(0, |t, m| t | 1 << m)
    }

    /// The truth table of a function where atom `a` is `value`.
    fn where_atom(t: u64, a: u32, value: bool) -> u64 {
        if value {
            let half = t & atom_table(a);
            half | half >> (1u32 << a)
        } else {
            let half = t & !atom_table(a);
            half | half << (1u32 << a)
        }
    }

    /// The truth table of `x`, a function of [`Atom::Lane`]s of the values 0 to 5, read
    /// from the diagram one set of atom values at a time.
    fn table(b: &Bools, x: Bool) -> u64 {
        let holds = |m: u64| {
            let mut x = x;
            while let Some((Atom::Lane(Value(a)), lo, hi)) = b.node(x) {
                x = if m >> a & 1 != 0 { hi } else { lo };
            }
            x == Bool::TRUE
        };
        (0..64u64).filter(|&m| holds(m)).fold(0, |t, m| t | 1 << m)
    }

    /// Whether `x` of `a` and `y` of the view `c` are one diagram: the same atom tested at
    /// each node, with the same two diagrams under it.
    fn one_diagram(a: &Bools, x: Bool, c: &EarliestFirst<'_>, y: Bool) -> bool {
        match (a.node(x), c.node(y)) {
            (None, None) => x == y,
            (Some((p, lo, hi)), Some((q, l, h))) => {
                p == q && one_diagram(a, lo, c, l) && one_diagram(a, hi, c, h)
            }
            _ => false,
        }
    }

    /// The table in each order against truth tables worked out with `u64` arithmetic, which
    /// know no order: every operation the structurisation and the passes behind it use makes
    /// the function its definition says, a function is one node, and every question has the
    /// definition's answer. So the two orders hold the same functions and answer alike; what
    /// differs is the nodes they take. Then node against node: a function of the one table
    /// brought into the other is that table's own node, and the earliest-first view of
    /// either is the same diagram.
    #[test]
    fn either_order_holds_the_functions_the_operations_define() {
        const ATOMS: u32 = 6;
        // An atom's birth is not its place in the table: one read from several values is
        // born with the latest of them, before or after the atoms made around it.
        const BORN: [usize; ATOMS as usize] = [2, 0, 5, 1, 4, 3];
        let lane = |a: u32| Atom::Lane(Value(a));
        let mut made = Vec::new();
        for latest_first in [false, true] {
            let mut b = if latest_first { Bools::latest_at_root() } else { Bools::new() };
            assert_eq!(b.latest_first(), latest_first);
            let mut pool = vec![(Bool::FALSE, 0u64), (Bool::TRUE, u64::MAX)];
            for a in 0..ATOMS {
                pool.push((b.atom(lane(a), BORN[a as usize]), atom_table(a)));
            }
            let mut node_of: HashMap<u64, Bool> = pool.iter().map(|&(x, t)| (t, x)).collect();
            let mut state = 0x6A09_E667_F3BC_C908u64;
            for step in 0..480usize {
                let (f, g, h) = {
                    let mut pick = || pool[next(&mut state) as usize % pool.len()];
                    (pick(), pick(), pick())
                };
                let a = next(&mut state) as u32 % ATOMS;
                let (x, want) = match step % 8 {
                    0 => (b.and(f.0, g.0), f.1 & g.1),
                    1 => (b.or(f.0, g.0), f.1 | g.1),
                    2 => (b.xor(f.0, g.0), f.1 ^ g.1),
                    3 => (b.not(f.0), !f.1),
                    4 => (b.ite(f.0, g.0, h.0), f.1 & g.1 | !f.1 & h.1),
                    5 => {
                        // each atom `g` settles takes its value (all of them where no
                        // lane has `g`: they count as set)
                        let mut t = f.1;
                        for a in 0..ATOMS {
                            if g.1 & !atom_table(a) == 0 {
                                t = where_atom(t, a, true);
                            } else if g.1 & atom_table(a) == 0 {
                                t = where_atom(t, a, false);
                            }
                        }
                        (b.given(f.0, g.0), t)
                    }
                    6 => {
                        // some value of each atom born at `from` or later
                        let from = a as usize;
                        let t = (0..ATOMS)
                            .filter(|&a| BORN[a as usize] >= from)
                            .fold(f.1, |t, a| where_atom(t, a, false) | where_atom(t, a, true));
                        (b.forget_from(f.0, from), t)
                    }
                    _ => {
                        // atom `a` replaced by `g`
                        let var = b.var(lane(a)).expect("the atom has a variable");
                        let t = g.1 & where_atom(f.1, a, true) | !g.1 & where_atom(f.1, a, false);
                        (b.compose(f.0, var, g.0), t)
                    }
                };
                let what = format!("step {step}, the latest atom at the root: {latest_first}");
                assert_eq!(table(&b, x), want, "{what}");
                assert_eq!(*node_of.entry(want).or_insert(x), x, "one function, two nodes: {what}");
                assert_eq!(b.implies(f.0, g.0), f.1 & !g.1 == 0, "{what}");
                assert_eq!(b.disjoint_with(f.0, g.0, &mut Set::default()), f.1 & g.1 == 0, "{what}");
                assert_eq!(b.meet(&[(f.0, true), (g.0, false), (h.0, true)]), f.1 & !g.1 & h.1 != 0, "{what}");
                let depends: Vec<Atom> = (0..ATOMS)
                    .filter(|&a| where_atom(want, a, false) != where_atom(want, a, true))
                    .map(lane)
                    .collect();
                assert_eq!(b.support(x), depends, "the atoms it depends on, the earliest first: {what}");
                pool.push((x, want));
            }
            assert!(!b.overflowed());
            made.push((b, pool));
        }
        let (new, new_pool) = made.pop().expect("the latest atom at the root");
        let (old, old_pool) = made.pop().expect("the earliest atom at the root");
        let (mut back, mut memo) = (old.same_nodes(), Map::default());
        let (mut of_old, mut of_new) = (EarliestFirst::new(&old), EarliestFirst::new(&new));
        let mut walked = 0;
        for (&(x, t), &(y, u)) in old_pool.iter().zip(&new_pool) {
            assert_eq!(t, u);
            assert_eq!(back.import(&new, y, &mut memo), x, "brought into the other order");
            assert_eq!(of_old.import(x), Some(x), "that table has the earliest atom at its root");
            // (a function too large to bring over in one go is left to the caller)
            if let Some(y) = of_new.import(y) {
                assert!(one_diagram(&old, x, &of_new, y), "the earliest-first view of {t:#018x}");
                walked += 1;
            }
        }
        assert!(walked > ATOMS as usize, "{walked} functions walked");
    }

    /// `depth` lane branches, each inside the one before, as a compiler writes them:
    /// `if (v0 == 0) { v1 = 1.0; if (v0 == 0) { .. } }`. The lanes that fail a test leave
    /// EXEC, which is saved before the branch and restored behind it, and the branch skips
    /// the block where no lane is left.
    fn nested(depth: u32) -> Program {
        const S_OR: u32 = 0x10;
        const S_AND_SAVEEXEC: u32 = 0x3C;
        let mut words = Vec::new();
        for level in 0..depth {
            // vcc = v0 == 0; s[16 + level] = exec, exec &= vcc; past the inner levels to this
            // level's restore if no lane is left; v1 = 1.0
            let over = 5 * (depth - level) - 4;
            words.extend([0x7C00_0000 | 0xC2 << 17 | 128, sop1(S_AND_SAVEEXEC, 16 + level, VCC_LO)]);
            words.extend([0xBF88_0000 | over, 0x7E00_0000 | 1 << 17 | 1 << 9 | 242]);
        }
        for level in (0..depth).rev() {
            words.push(sop2(S_OR, EXEC_LO, EXEC_LO, 16 + level));
        }
        words.push(0xBF81_0000);
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        crate::ir::build(&code, false, 8).expect("builds")
    }

    /// A branch tests a mask made after those of the branches around it. With the latest
    /// atom at the root, the lanes that reach its block (and each mask and edge there) are
    /// one node on that test above the node of the block around it: a level deeper costs
    /// the table the same few nodes at any depth, so twice the depth is twice the nodes.
    /// With the earliest atom at the root each of them is a copy of the whole condition
    /// around it with the test put under it, so twice the depth is four times the nodes.
    #[test]
    fn a_branch_inside_others_adds_a_few_nodes_and_no_copy_of_them() {
        let nodes = |depth: u32, latest_first: bool| {
            let st = structure_in(&nested(depth), &HashSet::new(), latest_first).expect("structures");
            assert_eq!(st.bools.latest_first(), latest_first);
            st.bools.node_count()
        };
        let as_made = |depth: u32| structure(&nested(depth)).expect("structures").bools.node_count();
        let (once, twice) = (as_made(40), as_made(80));
        assert!(2 * twice < 5 * once, "{once} nodes at 40 levels, {twice} at 80");
        assert_eq!((once, twice), (nodes(40, true), nodes(80, true)), "the order `structure` takes");
        // The order the table had: it fails that bound, and is several times the size.
        let (old_once, old_twice) = (nodes(40, false), nodes(80, false));
        assert!(2 * old_twice > 5 * old_once, "{old_once} nodes at 40 levels, {old_twice} at 80");
        assert!(old_twice > 2 * twice, "{old_twice} nodes against {twice}");
    }

    /// The two orders say the same of every lane of a made-up program: each branch's
    /// condition, each guard and each block's reach is the same function of the same atoms.
    #[test]
    fn either_order_structures_a_program_alike() {
        let p = nested(6);
        let old = structure_in(&p, &HashSet::new(), false).expect("structures");
        let new = structure_in(&p, &HashSet::new(), true).expect("structures");
        // The new table's functions brought into the old one are the old one's own nodes.
        let (mut back, mut memo) = (old.bools.same_nodes(), Map::default());
        let mut same = |x: Bool, y: Bool| back.import(&new.bools, y, &mut memo) == x;
        let mut lane_branches = 0;
        for (n, (a, c)) in old.exits.iter().zip(&new.exits).enumerate() {
            match (*a, *c) {
                (
                    LaneExit::Branch { when, taken, not_taken },
                    LaneExit::Branch { when: w, taken: t, not_taken: e },
                ) => {
                    assert!(same(when, w) && (taken, not_taken) == (t, e), "the branch of block {n}");
                    lane_branches += 1;
                }
                (a, c) => assert_eq!(a, c, "the exit of block {n}"),
            }
        }
        assert!(lane_branches >= 6, "a branch a level, {lane_branches} found");
        assert_eq!(old.guards.len(), new.guards.len());
        for (a, c) in old.guards.iter().flatten().zip(new.guards.iter().flatten()) {
            match (*a, *c) {
                (Some(x), Some(y)) => assert!(same(x, y), "a guard"),
                (a, c) => assert_eq!(a.is_some(), c.is_some(), "a guard"),
            }
        }
        assert_eq!(old.reach.len(), new.reach.len());
        for (n, (&x, &y)) in old.reach.iter().zip(&new.reach).enumerate() {
            assert!(same(x, y), "the reach of block {n}");
        }
        assert_eq!(old.active, new.active);
        let masks = |st: &Structured| {
            let mut values: Vec<Value> = st.masks.keys().copied().collect();
            values.sort_unstable();
            values
        };
        assert_eq!(masks(&old), masks(&new));
        for v in masks(&old) {
            assert!(same(old.masks[&v], new.masks[&v]), "the mask {v:?}");
        }
    }

    /// The order with the latest atom at the root is tried first; only a table too large in
    /// it is made again in the other order, and what that gives is the answer.
    #[test]
    fn only_a_table_too_large_is_made_again_in_the_other_order() {
        type Made = Result<u32, ShaderError>;
        fn tried(latest: fn() -> Made, earliest: fn() -> Made) -> (Made, Vec<bool>) {
            let mut orders = Vec::new();
            let made = latest_first_unless_too_large(|latest_first| {
                orders.push(latest_first);
                if latest_first { latest() } else { earliest() }
            });
            (made, orders)
        }
        let unsettled = || -> Made {
            Err(ShaderError::Isa { offset: 4, reason: "lane conditions do not settle" })
        };
        assert_eq!(tried(|| Ok(1), || Ok(2)), (Ok(1), vec![true]));
        assert_eq!(tried(|| Err(TOO_LARGE), || Ok(2)), (Ok(2), vec![true, false]));
        assert_eq!(tried(|| Err(TOO_LARGE), || Err(TOO_LARGE)), (Err(TOO_LARGE), vec![true, false]));
        assert_eq!(tried(|| Err(TOO_LARGE), unsettled), (unsettled(), vec![true, false]));
        assert_eq!(tried(unsettled, || Ok(2)), (unsettled(), vec![true]));
    }
}
