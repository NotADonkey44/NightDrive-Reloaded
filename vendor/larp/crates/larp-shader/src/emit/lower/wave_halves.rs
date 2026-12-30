//! Pixel and vertex programs of 32-lane console waves in host waves of 64 lanes.
//!
//! Neither kind of program can declare its wave size, and AMD drivers run most pixel programs in
//! waves of 64. Such a host wave is two console waves: lanes 0 to 31 and lanes 32 to 63. What the
//! program does with its lane masks as numbers is right only within one of them, so each half
//! takes its own: the ballot's own dword ([`super::Lower::mask_dword`]), the lane read at a number
//! that came from it, the first lane, the count below a lane, the sums over the wave.
//!
//! A scalar is then no longer the same in every lane of the host wave. [`Halves::of`] finds the
//! values that can differ, and where one of them picks a descriptor the handle is made
//! non-uniform ([`super::Lower::halves_differ`]).
//!
//! Left as they are, over the whole host wave: a first-lane read of a value that does not come
//! from a half's own numbers, and the minima, maxima and bit joins of such values. The title's
//! loops over them ("the next distinct value") serve the lanes of both halves in turn. So are
//! sums of 64-bit floats, which are compute's.

use std::collections::HashSet;

use super::super::bitcode::{Attr, Bin, Ty, V, pred};
use super::super::shader::flags;
use super::super::wave::{self, Op, Shape};
use super::{Lower, MaskData, Parts, Why, host_is_amd, host_runs_wave64, reads_mask_as_data};
use crate::gfx10::{Fields, Operand};
use crate::ir::Value;
use crate::resource::{Site, Source};

/// Whether pixel and vertex programs of 32-lane waves take the two halves of a host wave of 64
/// lanes as the two console waves they are. `LARP_GRAPHICS_WAVE_HALVES=0|1` overrides it.
pub fn graphics_wave_halves() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_GRAPHICS_WAVE_HALVES.get() {
        return on;
    }
    static ASKED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    let asked = *ASKED.get_or_init(|| larp_core::switch::asked("LARP_GRAPHICS_WAVE_HALVES"));
    graphics_wave_halves_for(host_runs_wave64(), host_is_amd(), asked)
}

/// [`graphics_wave_halves`]'s rule: where a host wave can have 64 lanes. An AMD card has them
/// whatever width the translator was told to take for compute programs: that width is declared by
/// a compute program and cannot be by these.
fn graphics_wave_halves_for(waves_of_64: bool, amd: bool, asked: Option<bool>) -> bool {
    asked.unwrap_or(waves_of_64 || amd)
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: override [`graphics_wave_halves`].
    pub(crate) static TEST_GRAPHICS_WAVE_HALVES: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// What can differ between the two console waves of a host wave.
#[derive(Debug, Default)]
pub(super) struct Halves {
    /// Values that come from a half's own numbers. A compare with the half's count carries
    /// that dependence through its mask to a select or a reduction.
    values: HashSet<Value>,
    /// A scalar branch is taken on one of them, so a scalar that a join picks can differ too.
    branches: bool,
}

impl Halves {
    pub(super) fn of(x: &Parts<'_>) -> Halves {
        let (p, st) = (x.p, x.st);
        let is_mask = |v: Value| st.masks.contains_key(&v) || st.highs.contains_key(&v);
        let sections: Vec<_> = (0..p.blocks.len()).map(|b| wave::sections(p, b)).collect();
        let mut out = Halves::default();
        loop {
            let before = (out.values.len(), out.branches);
            for (b, block) in p.blocks.iter().enumerate() {
                for phi in &block.phis {
                    if out.branches || phi.args.iter().any(|a| out.values.contains(a)) {
                        out.values.insert(phi.value);
                    }
                }
                for (i, inst) in block.insts.iter().enumerate() {
                    let from_half = inst.reads.iter().any(|r| out.values.contains(&r.1));
                    if let Some((_, section)) = sections[b].iter().find(|(s, section)| i > **s && i < section.end) {
                        for &(_, w) in &inst.writes {
                            // The AND of saved EXEC and the compare is a mask inside the
                            // section. The simulator names it in the shape but gives it none.
                            if (from_half && is_mask(w))
                                || section.shapes.get(&w).is_some_and(|&shape| out.shape_differs(shape))
                            {
                                out.values.insert(w);
                            }
                        }
                        continue;
                    }
                    if !from_half && !own_number(inst) && !reads_mask_as_data(st, inst) {
                        continue;
                    }
                    out.branches |= inst.name().starts_with("s_cbranch");
                    out.values.extend(inst.writes.iter().map(|w| w.1));
                }
            }
            if before == (out.values.len(), out.branches) {
                return out;
            }
        }
    }

    /// Whether what a whole-wave section leaves is taken over the lane's half: a sum, a count
    /// below a lane, or anything of a value that differs already.
    fn shape_differs(&self, shape: Shape) -> bool {
        match shape {
            Shape::K(_) => false,
            Shape::Value(v) => self.values.contains(&v),
            Shape::Active(Op::AddU | Op::AddF | Op::AddH | Op::Xor, ..) | Shape::Prefix(..) => true,
            Shape::ActiveF64(..) => false,
            Shape::Masked(v, mask, _) | Shape::Active(_, v, mask, _) => {
                self.values.contains(&v) || self.values.contains(&mask)
            }
        }
    }

    pub(super) fn contains(&self, v: Value) -> bool {
        self.values.contains(&v)
    }
}

/// Whether `inst` gives a lane's number in its wave, or reads a lane by its number.
fn own_number(inst: &crate::ir::Inst) -> bool {
    inst.name().starts_with("v_mbcnt_")
        || inst.name() == "v_readlane_b32"
            && matches!(&inst.fields, Fields::Valu(v) if !matches!(v.src.get(1), Some(&Operand::Const(_))))
}

impl<'a> Lower<'a> {
    /// The values that can differ between the console waves of a host wave, where this program's
    /// host waves can hold two ([`graphics_wave_halves`]).
    pub(super) fn wave_halves(&self) -> Option<&Halves> {
        if self.mask_data != MaskData::Host || self.x.native.wave64 || !graphics_wave_halves() {
            return None;
        }
        Some(self.fixed.wave_halves.get_or_init(|| Halves::of(self.x)))
    }

    /// Whether the descriptor `src` can be another one in the other half of the host wave.
    pub(super) fn halves_differ(&self, src: &Source) -> bool {
        let Some(halves) = self.wave_halves() else { return false };
        let picks = |site: Site| {
            let inst = &self.x.p.blocks[site.0].insts[site.1];
            inst.reads.iter().any(|r| halves.contains(r.1))
        };
        match src {
            Source::Loaded { load, .. } | Source::Fetched { load, .. } => picks(*load),
            Source::Phi { args, .. } => halves.branches || args.iter().any(|a| self.halves_differ(a)),
            Source::Select { scc, args } => halves.contains(*scc) || args.iter().any(|a| self.halves_differ(a)),
            // (these are each lane's own already)
            Source::Lanes { .. } | Source::LanePhi { .. } | Source::Built { .. } | Source::Constant(_) => false,
        }
    }

    /// Whether this lane is in the upper half of the host wave, and the number its half begins at.
    fn upper_half(&mut self, c: usize) -> (V, V) {
        let me = self.s.op(c, "waveGetLaneIndex", Attr::ReadOnly, self.s.t.i32, 111, &[]);
        let k32 = self.s.m.i32(32);
        let zero = self.s.m.i32(0);
        let base = self.s.m.bin(c, Bin::And, me, k32);
        (self.s.m.cmp(c, pred::NE, base, zero), base)
    }

    /// A ballot's dword of this lane's half, in block `at`: `low` is that of lanes 0 to 31.
    pub(super) fn own_half_dword(&mut self, at: usize, low: V, high: V) -> V {
        if self.wave_halves().is_none() {
            return low;
        }
        let (upper, _) = self.upper_half(at);
        self.s.m.select(at, upper, high, low)
    }

    /// `x` of the lane that has number `lane` in this lane's half.
    pub(super) fn half_lane(&mut self, x: V, lane: V) -> V {
        let c = self.cur;
        let (_, base) = self.upper_half(c);
        let k31 = self.s.m.i32(31);
        let lane = self.s.m.bin(c, Bin::And, lane, k31);
        let lane = self.s.m.bin(c, Bin::Or, lane, base);
        self.read_lane(x, lane)
    }

    /// `x` of the first lane of this lane's half where `guard` holds (its own where none does).
    pub(super) fn half_first_lane(&mut self, x: V, guard: Option<V>) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        self.s.flags |= flags::WAVE_OPS;
        let here = guard.unwrap_or_else(|| self.s.m.bool(true));
        let four = self.s.m.named_struct("dx.types.fouri32", vec![i32t; 4]);
        let r = self.s.op(c, "waveActiveBallot", Attr::NoUnwind, four, 116, &[here]);
        let (low, high) = (self.s.m.extract(c, r, 0), self.s.m.extract(c, r, 1));
        let lanes = self.own_half_dword(c, low, high);
        let zero = self.s.m.i32(0);
        let any = self.s.m.cmp(c, pred::NE, lanes, zero);
        // FirstbitLo; with no lane, this lane's own number
        let first = self.s.op(c, "unaryBits.i32", Attr::ReadNone, i32t, 32, &[lanes]);
        let me = self.s.op(c, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[]);
        let lane = self.s.m.select(c, any, first, me);
        self.half_lane(x, lane)
    }

    /// `op` over the lanes of this lane's half (with `prefix`, over those below it; `true`: and
    /// itself). `arg` is the lane's own operand and `ident` what changes no result, both in the
    /// type `ty` (`sfx` its name): each half asks with the other's lanes at `ident`.
    pub(super) fn half_wave_op(
        &mut self,
        op: Op,
        prefix: Option<bool>,
        arg: V,
        ident: V,
        ty: Ty,
        sfx: &str,
    ) -> Result<V, Why> {
        let c = self.cur;
        let (name, code, args) = match (op, prefix) {
            (Op::AddU | Op::AddF, Some(_)) => ("wavePrefixOp", 121, [0, 0]),
            (_, Some(_)) => return Err("a wave prefix of an operation other than a sum"),
            (Op::And, None) => ("waveActiveBit", 120, [0, 0]),
            (Op::Or, None) => ("waveActiveBit", 120, [1, 0]),
            (Op::Xor, None) => ("waveActiveBit", 120, [2, 0]),
            (Op::AddU, None) => ("waveActiveOp", 119, [0, 1]),
            (Op::AddF, None) => ("waveActiveOp", 119, [0, 0]),
            (Op::MinU, None) => ("waveActiveOp", 119, [2, 1]),
            (Op::MaxU, None) => ("waveActiveOp", 119, [3, 1]),
            (Op::MinI | Op::MinF, None) => ("waveActiveOp", 119, [2, 0]),
            (Op::MaxI | Op::MaxF, None) => ("waveActiveOp", 119, [3, 0]),
            (Op::AddH, None) => return Err("a wave sum of 16-bit floats outside compute"),
        };
        let name = format!("{name}.{sfx}");
        let (upper, _) = self.upper_half(c);
        let ask = |l: &mut Self, x: V| {
            let (k, unsigned) = (l.s.m.i8(args[0]), l.s.m.i8(args[1]));
            let all = [x, k, unsigned];
            // (a bit operation has no sign)
            l.s.op(c, &name, Attr::NoUnwind, ty, code, if code == 120 { &all[..2] } else { &all })
        };
        let low = self.s.m.select(c, upper, ident, arg);
        let high = self.s.m.select(c, upper, arg, ident);
        let (low, high) = (ask(self, low), ask(self, high));
        let r = self.s.m.select(c, upper, high, low);
        Ok(if prefix == Some(true) { self.s.m.bin(c, Bin::Add, r, arg) } else { r })
    }
}

#[cfg(test)]
#[test]
fn the_halves_are_taken_apart_where_a_host_wave_can_have_64_lanes() {
    for (waves_of_64, amd, asked, expected) in [
        (true, true, None, true),
        // Compute programs held to waves of 32 (`LARP_HOST_MAX_WAVE=32`) leave the others alone.
        (false, true, None, true),
        (true, false, None, true),
        (false, false, None, false),
        (true, true, Some(false), false),
        (false, false, Some(true), true),
    ] {
        assert_eq!(graphics_wave_halves_for(waves_of_64, amd, asked), expected, "{waves_of_64} {amd} {asked:?}");
    }
}
