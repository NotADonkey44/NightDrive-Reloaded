//! Mesh programs that write each of their outputs in one place (`LARP_MESH_OUTPUTS_ONCE`,
//! [`crate::emit::mesh_outputs_once`]).
//!
//! The host draws every primitive of the count it was given, so the lowering writes a lane's
//! primitive culled at the top and again where the program exports it, and an output the console
//! program exports in several places is written in each. Only a lane's last write counts. AMD's
//! compiler sends an output on straight from the lane's registers where the program writes it
//! once, at the lane's own index; an output with more writes is gathered in group memory and
//! copied out at the end.
//!
//! The pass takes the writes of such an output out, carries what they wrote along the program's
//! ways as values (phis where ways meet), and writes it once, at the end:
//!
//! - an output no write reached holds 0: a primitive a lane never exported stays culled, as the
//!   write at the top had it, and a vertex output nothing wrote had no value before;
//! - the write at the end is for the lanes below the count that was set, which are the only ones
//!   whose outputs the host reads;
//! - a way that ends before any of those writes (an empty meshlet, a loop stopped at its limit
//!   ahead of the counts) ends as it did.
//!
//! Outputs are each lane's own and no lane reads them, so where they stand among barriers and
//! the program's own memory accesses makes no difference. A program is left as it is where the
//! pass cannot tell all that from its code.

use std::collections::BTreeMap;
use std::ops::Range;

use super::*;

const SET_COUNTS: i64 = 168;
const EMIT_INDICES: i64 = 169;
const STORE_VERTEX: i64 = 171;
const STORE_PRIMITIVE: i64 = 172;

/// Which output a call writes: its opcode, then the signature element, row and column (0 for a
/// primitive's indices).
type Slot = (i64, i64, i64, i64);

/// The values of one write; those past the call's own repeat its first.
type Values = [V; 3];

/// An output written in several places.
struct Output {
    /// The call, as its first write has it.
    func: u32,
    args: Vec<V>,
    /// Where in `args` the values and the lane's index are.
    values: Range<usize>,
    index: usize,
    /// The writes: block and instruction, in the order of the blocks.
    writes: Vec<(usize, u32)>,
    /// Every write is a call of `func`.
    alike: bool,
}

/// The program's blocks as [`Module::analyze`] gives them, and what the pass needs of them.
struct Ways {
    rpo: Vec<usize>,
    preds: Vec<Vec<usize>>,
    idom: Vec<usize>,
    /// The block the counts are set in, and the blocks behind it on every way to them.
    top: usize,
    under: Vec<bool>,
    /// Where another way comes in beside a block's own (its dominance frontier).
    frontier: Vec<Vec<usize>>,
}

impl Output {
    fn of(&self, args: &[V]) -> Values {
        let given = &args[self.values.clone()];
        std::array::from_fn(|k| given.get(k).copied().unwrap_or(given[0]))
    }
}

impl Module {
    /// Writes every output of this mesh program of `threads` lanes once (see the module notes);
    /// whether it changed the program.
    pub(in crate::emit) fn write_mesh_outputs_once(&mut self, threads: u32) -> bool {
        let (rpo, preds, idom) = self.analyze();
        let mut counts = None;
        let mut outputs = BTreeMap::<Slot, Output>::new();
        for &b in &rpo {
            for (at, &i) in self.blocks[b].body.iter().enumerate() {
                let Op::Call(func, args) = &self.insts[i as usize].op else { continue };
                let k = |n: usize| args.get(n).and_then(|&a| self.int_value(a));
                let (slot, values, index) = match k(0) {
                    Some(SET_COUNTS) => {
                        if counts.replace((b, at, args[1], args[2])).is_some() {
                            return false;
                        }
                        continue;
                    }
                    Some(EMIT_INDICES) => ((EMIT_INDICES, 0, 0, 0), 2..5, 1),
                    Some(code @ (STORE_VERTEX | STORE_PRIMITIVE)) => {
                        let (Some(id), Some(row), Some(col)) = (k(1), k(2), k(3)) else { return false };
                        ((code, id, row, col), 4..5, 5)
                    }
                    _ => continue,
                };
                // (A write at another lane's index could be of any output.)
                if !self.is_lane_index(args[index]) {
                    return false;
                }
                let output = outputs.entry(slot).or_insert_with(|| Output {
                    func: *func,
                    args: args.clone(),
                    values,
                    index,
                    writes: Vec::new(),
                    alike: true,
                });
                output.alike &= output.func == *func;
                output.writes.push((b, i));
            }
        }
        let Some((top, at, vertices, primitives)) = counts else { return false };
        outputs.retain(|_, o| o.alike && o.writes.len() > 1 && self.is_word(o.args[o.values.start]));
        if outputs.is_empty() {
            return false;
        }

        let mut under = vec![false; self.blocks.len()];
        for &b in &rpo {
            under[b] = b == top || (b != 0 && under[idom[b]]);
        }
        let written = outputs.values().flat_map(|o| &o.writes);
        if written.clone().any(|&(b, i)| {
            !under[b] || (b == top && self.blocks[b].body.iter().position(|&x| x == i) < Some(at))
        }) {
            return false;
        }
        if self.flood(successors(self.blocks[top].term).to_vec())[top] {
            return false; // (counts set in a loop)
        }
        let reached = self.flood(written.map(|&(b, _)| b).collect());
        let ends: Vec<usize> = rpo
            .iter()
            .copied()
            .filter(|&b| reached[b] && matches!(self.blocks[b].term, Some(Term::Ret)))
            .collect();
        if ends.is_empty() || ends.iter().any(|&b| !under[b]) {
            return false;
        }

        let mut frontier = vec![Vec::new(); self.blocks.len()];
        for &b in rpo.iter().filter(|&&b| preds[b].len() > 1) {
            for &p in &preds[b] {
                let mut up = p;
                while up != idom[b] {
                    if frontier[up].last() != Some(&b) {
                        frontier[up].push(b);
                    }
                    up = idom[up];
                }
            }
        }
        let ways = Ways { rpo, preds, idom, top, under, frontier };

        let end = self.new_block();
        let mut finals = Vec::with_capacity(outputs.len());
        for output in outputs.values() {
            let out = self.values_at_exits(output, &ways);
            let first = out[ends[0]].expect("an end behind the counts");
            finals.push(if ends.len() == 1 {
                first
            } else {
                let incoming = |k: usize| {
                    ends.iter().map(|&b| (out[b].expect("an end behind the counts")[k], b)).collect()
                };
                self.joined(end, output.values.len(), &first, incoming)
            });
        }
        for &b in &ends {
            self.blocks[b].term = Some(Term::Br(end));
        }
        for output in outputs.values() {
            for &(b, i) in &output.writes {
                self.blocks[b].body.retain(|&x| x != i);
            }
        }

        // The lane's index anew: the writes' own need not be on every way here.
        let index = outputs.values().next().map(|o| o.args[o.index]);
        let Some(V::Inst(index)) = index else { unreachable!("a lane index is a call") };
        let Op::Call(f, args) = self.insts[index as usize].op.clone() else {
            unreachable!("a lane index is a call")
        };
        let lane = self.call(end, V::Func(f), args);
        let mut cur = end;
        for primitive in [false, true] {
            let mut own = outputs
                .iter()
                .zip(&finals)
                .filter(|((slot, _), _)| (slot.0 != STORE_VERTEX) == primitive)
                .peekable();
            if own.peek().is_none() {
                continue;
            }
            let count = if primitive { primitives } else { vertices };
            let all = self.int_value(count).is_some_and(|n| n >= i64::from(threads));
            let place = if all {
                cur
            } else {
                let (write, next) = (self.new_block(), self.new_block());
                let within = self.cmp(cur, pred::IULT, lane, count);
                self.blocks[cur].term = Some(Term::CondBr(within, write, next));
                self.blocks[write].term = Some(Term::Br(next));
                cur = next;
                write
            };
            for ((_, output), values) in own {
                let mut args = output.args.clone();
                args[output.values.clone()].copy_from_slice(&values[..output.values.len()]);
                args[output.index] = lane;
                self.call(place, V::Func(output.func), args);
            }
        }
        self.blocks[cur].term = Some(Term::Ret);
        true
    }

    /// What `output` holds at the end of every block behind the counts, with the phis that takes.
    fn values_at_exits(&mut self, output: &Output, ways: &Ways) -> Vec<Option<Values>> {
        let Ways { rpo, preds, idom, top, under, frontier } = ways;
        let mut last = vec![None; under.len()];
        for &(b, i) in &output.writes {
            let Op::Call(_, args) = &self.insts[i as usize].op else { unreachable!("a write is a call") };
            last[b] = Some(output.of(args));
        }
        let mut meets = vec![false; under.len()];
        let mut work: Vec<usize> = output.writes.iter().map(|w| w.0).collect();
        while let Some(b) = work.pop() {
            for &f in &frontier[b] {
                if under[f] && !std::mem::replace(&mut meets[f], true) {
                    work.push(f);
                }
            }
        }
        let zero = self.zero_like(output.args[output.values.start]);
        let mut out: Vec<Option<Values>> = vec![None; under.len()];
        let mut phis = Vec::new();
        for &b in rpo.iter().filter(|&&b| under[b]) {
            let start = if b == *top {
                [zero; 3]
            } else if meets[b] {
                let own = self.joined(b, output.values.len(), &[zero; 3], |_| Vec::new());
                phis.push((b, own));
                own
            } else {
                out[idom[b]].expect("a block's dominator comes before it")
            };
            out[b] = Some(last[b].unwrap_or(start));
        }
        for (b, own) in phis {
            for (k, &phi) in own.iter().enumerate().take(output.values.len()) {
                let incoming = preds[b]
                    .iter()
                    .map(|&p| (out[p].expect("the ways in are behind the counts too")[k], p))
                    .collect();
                self.set_phi(phi, incoming);
            }
        }
        out
    }

    /// `len` phis at the top of `block`, of the types of `like` and with the values `incoming`
    /// gives for each.
    fn joined(
        &mut self,
        block: usize,
        len: usize,
        like: &Values,
        incoming: impl Fn(usize) -> Vec<(V, usize)>,
    ) -> Values {
        let phis: Vec<V> = (0..len)
            .map(|k| {
                let ty = self.type_of(like[k]);
                let phi = self.phi(block, ty);
                self.set_phi(phi, incoming(k));
                phi
            })
            .collect();
        std::array::from_fn(|k| phis.get(k).copied().unwrap_or(phis[0]))
    }

    /// Whether `v` is of a type mesh outputs have here: an `i32` or an `f32`.
    fn is_word(&self, v: V) -> bool {
        matches!(self.types[self.type_of(v).0 as usize], TypeDef::Int(32) | TypeDef::Float)
    }

    /// The zero of `v`'s type ([`Self::is_word`]).
    fn zero_like(&mut self, v: V) -> V {
        match self.types[self.type_of(v).0 as usize] {
            TypeDef::Float => self.f32(0),
            _ => self.i32(0),
        }
    }

    /// Whether `v` is the lane's index in its group.
    fn is_lane_index(&self, v: V) -> bool {
        let V::Inst(i) = v else { return false };
        matches!(&self.insts[i as usize].op, Op::Call(f, _)
            if self.funcs[*f as usize].name == "dx.op.flattenedThreadIdInGroup.i32")
    }

    /// The blocks `from` and those they lead to.
    fn flood(&self, mut from: Vec<usize>) -> Vec<bool> {
        let mut seen = vec![false; self.blocks.len()];
        while let Some(b) = from.pop() {
            if !std::mem::replace(&mut seen[b], true) {
                from.extend(successors(self.blocks[b].term).iter());
            }
        }
        seen
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::container::SigElement;
    use crate::emit::shader::{Mesh, Shader};
    use crate::emit::validator::Validator;

    const THREADS: u32 = 8;
    const GROUPS: i64 = 8;

    /// What the generated programs export in as many places as it comes: the indices, two columns
    /// of a vertex output and one of a primitive's.
    const SLOTS: [Slot; 4] =
        [(EMIT_INDICES, 0, 0, 0), (STORE_VERTEX, 1, 0, 0), (STORE_VERTEX, 1, 0, 1), (STORE_PRIMITIVE, 0, 0, 0)];

    fn element(name: &str, kind: u8, comp: u8, row: u32, cols: u8) -> SigElement {
        SigElement {
            name: name.into(),
            index: 0,
            kind,
            comp,
            interp: if comp == 9 { 0 } else { 1 },
            row: Some(row),
            col: 0,
            cols,
            usage: (1 << cols) - 1,
            half: false,
        }
    }

    /// A mesh program being made up, with every value from the lane's and the group's index.
    struct Gen {
        s: Shader,
        seed: u64,
        lane: V,
        counts: (V, V),
        /// Whether lanes past the counts must be kept from writing.
        guarded: bool,
        /// The writes made of each of [`SLOTS`].
        written: [usize; 4],
    }

    impl Gen {
        fn below(&mut self, n: u64) -> u64 {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 7;
            self.seed ^= self.seed << 17;
            (self.seed >> 11) % n
        }

        fn any(&mut self, vars: &[V]) -> V {
            if self.below(3) == 0 {
                let k = self.below(9) as u32;
                return self.s.m.i32(k);
            }
            vars[self.below(vars.len() as u64) as usize]
        }

        fn condition(&mut self, b: usize, vars: &[V]) -> V {
            let (x, y) = (self.any(vars), self.any(vars));
            let p = [pred::EQ, pred::NE, pred::IULT, pred::IUGE][self.below(4) as usize];
            self.s.m.cmp(b, p, x, y)
        }

        /// A write of `SLOTS[slot]` in `b`, for the lanes below the count; the block after it.
        fn write(&mut self, b: usize, slot: usize, values: Values) -> usize {
            self.written[slot] += 1;
            let (code, id, row, col) = SLOTS[slot];
            let count = if code == STORE_VERTEX { self.counts.0 } else { self.counts.1 };
            let (at, next) = if self.guarded {
                let (at, next) = (self.s.m.new_block(), self.s.m.new_block());
                let within = self.s.m.cmp(b, pred::IULT, self.lane, count);
                self.s.m.terminate(b, Term::CondBr(within, at, next));
                self.s.m.terminate(at, Term::Br(next));
                (at, next)
            } else {
                (b, b)
            };
            let void = self.s.t.void;
            if code == EMIT_INDICES {
                let [x, y, z] = values;
                self.s.op(at, "emitIndices", Attr::NoUnwind, void, 169, &[self.lane, x, y, z]);
            } else {
                let name = if code == STORE_VERTEX { "storeVertexOutput.i32" } else { "storePrimitiveOutput.i32" };
                let (id, row, col) = (self.s.m.i32(id as u32), self.s.m.i32(row as u32), self.s.m.i8(col as u8));
                self.s.op(at, name, Attr::NoUnwind, void, code as u32, &[id, row, col, values[0], self.lane]);
            }
            next
        }

        /// Up to five statements from `b` on; the block they end in, if not all ways returned.
        fn statements(&mut self, mut b: usize, vars: &[V], depth: u32, leave: Option<usize>) -> Option<usize> {
            let mut vars = vars.to_vec();
            for _ in 0..=self.below(5) {
                match self.below(9) {
                    0..=2 => {
                        let slot = self.below(4) as usize;
                        let values = std::array::from_fn(|_| self.any(&vars));
                        b = self.write(b, slot, values);
                    }
                    3 => {
                        let (x, y) = (self.any(&vars), self.any(&vars));
                        let op = [Bin::Add, Bin::Xor, Bin::Mul, Bin::And][self.below(4) as usize];
                        vars.push(self.s.m.bin(b, op, x, y));
                    }
                    4 | 5 if depth < 3 => {
                        let (yes, no, join) = (self.s.m.new_block(), self.s.m.new_block(), self.s.m.new_block());
                        let c = self.condition(b, &vars);
                        self.s.m.terminate(b, Term::CondBr(c, yes, no));
                        let mut ways = Vec::new();
                        for side in [yes, no] {
                            if let Some(end) = self.statements(side, &vars, depth + 1, leave) {
                                self.s.m.terminate(end, Term::Br(join));
                                let own = self.any(&vars);
                                ways.push((own, end));
                            }
                        }
                        if ways.is_empty() {
                            return None;
                        }
                        let i32t = self.s.t.i32;
                        let met = self.s.m.phi(join, i32t);
                        self.s.m.set_phi(met, ways);
                        vars.push(met);
                        b = join;
                    }
                    6 if depth < 2 => {
                        let (head, exit) = (self.s.m.new_block(), self.s.m.new_block());
                        self.s.m.terminate(b, Term::Br(head));
                        let i32t = self.s.t.i32;
                        let n = self.s.m.phi(head, i32t);
                        let (zero, one) = (self.s.m.i32(0), self.s.m.i32(1));
                        let mut inner = vars.clone();
                        inner.push(n);
                        let mut incoming = vec![(zero, b)];
                        if let Some(end) = self.statements(head, &inner, depth + 1, Some(exit)) {
                            let passes = 1 + self.below(4) as u32;
                            let passes = self.s.m.i32(passes);
                            let next = self.s.m.bin(end, Bin::Add, n, one);
                            let again = self.s.m.cmp(end, pred::IULT, next, passes);
                            self.s.m.terminate(end, Term::CondBr(again, head, exit));
                            incoming.push((next, end));
                        }
                        self.s.m.set_phi(n, incoming);
                        if !self.s.m.reached()[exit] {
                            self.s.m.terminate(exit, Term::Ret);
                            return None;
                        }
                        b = exit;
                    }
                    7 => {
                        let (gone, on) = (self.s.m.new_block(), self.s.m.new_block());
                        let c = self.condition(b, &vars);
                        self.s.m.terminate(b, Term::CondBr(c, gone, on));
                        self.s.m.terminate(gone, Term::Ret);
                        b = on;
                    }
                    8 if leave.is_some() => {
                        let on = self.s.m.new_block();
                        let c = self.condition(b, &vars);
                        self.s.m.terminate(b, Term::CondBr(c, leave.unwrap(), on));
                        b = on;
                    }
                    _ => {}
                }
            }
            if depth > 0 && self.below(9) == 0 {
                self.s.m.terminate(b, Term::Ret);
                return None;
            }
            Some(b)
        }
    }

    /// A made-up mesh program: counts known or computed, the primitive culled at the top as the
    /// lowering does it or not, then writes of [`SLOTS`] among branches, loops, breaks and returns.
    /// With it, whether every output has a write, as the validator asks.
    fn made_up(seed: u64) -> (Shader, bool) {
        let mut s = Shader::new(false);
        s.threads = Some([THREADS, 1, 1]);
        s.mesh = Some(Mesh { max_vertices: THREADS, max_primitives: THREADS, topology: 2 });
        s.outputs = vec![element("SV_Position", 3, 9, 0, 4), element("TEXCOORD", 0, 4, 1, 2)];
        s.prims = vec![element("COLOR", 0, 4, 0, 1)];
        let (mut b, i32t, void) = (s.entry, s.t.i32, s.t.void);
        let lane = s.op(b, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[]);
        let zero = s.m.i32(0);
        let group = s.op(b, "groupId.i32", Attr::ReadNone, i32t, 94, &[zero]);
        let mut g = Gen {
            s,
            seed: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            lane,
            counts: (zero, zero),
            guarded: true,
            written: [0; 4],
        };
        let vars = [lane, group];
        if g.below(4) == 0 {
            let (gone, on) = (g.s.m.new_block(), g.s.m.new_block());
            let c = g.condition(b, &[group]);
            g.s.m.terminate(b, Term::CondBr(c, gone, on));
            g.s.m.terminate(gone, Term::Ret);
            b = on;
        }
        g.counts = match g.below(3) {
            0 => {
                g.guarded = false;
                let all = g.s.m.i32(THREADS);
                (all, all)
            }
            1 => (g.s.m.i32(5), g.s.m.i32(3)),
            _ => {
                let (k3, k7) = (g.s.m.i32(3), g.s.m.i32(7));
                let v = g.s.m.bin(b, Bin::And, group, k7);
                let p = g.s.m.bin(b, Bin::Mul, group, k3);
                (v, g.s.m.bin(b, Bin::And, p, k7))
            }
        };
        let (v, p) = g.counts;
        g.s.op(b, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[v, p]);
        if g.guarded && g.below(3) == 0 {
            // An empty meshlet ends before any write.
            let (gone, on) = (g.s.m.new_block(), g.s.m.new_block());
            let empty = g.s.m.cmp(b, pred::EQ, v, zero);
            g.s.m.terminate(b, Term::CondBr(empty, gone, on));
            g.s.m.terminate(gone, Term::Ret);
            b = on;
        }
        if g.below(4) != 0 {
            b = g.write(b, 0, [zero; 3]);
        }
        let (at, next) = (g.s.m.new_block(), g.s.m.new_block());
        let within = g.s.m.cmp(b, pred::IULT, lane, v);
        g.s.m.terminate(b, Term::CondBr(within, at, next));
        g.s.m.terminate(at, Term::Br(next));
        for col in 0..4 {
            let (col, one) = (g.s.m.i8(col), g.s.m.f32(1f32.to_bits()));
            g.s.op(at, "storeVertexOutput.f32", Attr::NoUnwind, void, 171, &[zero, zero, col, one, lane]);
        }
        if let Some(mut end) = g.statements(next, &vars, 0, None) {
            for slot in 0..4 {
                if g.written[slot] == 0 {
                    end = g.write(end, slot, [lane; 3]);
                }
            }
            g.s.m.terminate(end, Term::Ret);
        }
        let whole = g.written.iter().all(|&n| n > 0);
        (g.s, whole)
    }

    /// The writes of each output in the code reached.
    fn places(m: &Module) -> BTreeMap<Slot, usize> {
        let mut all = BTreeMap::new();
        for (b, _) in m.reached().iter().enumerate().filter(|(_, r)| **r) {
            for &i in &m.blocks[b].body {
                let Op::Call(_, args) = &m.insts[i as usize].op else { continue };
                let k = |n: usize| m.int_value(args[n]).unwrap();
                match k(0) {
                    EMIT_INDICES => *all.entry((EMIT_INDICES, 0, 0, 0)).or_default() += 1,
                    code @ (STORE_VERTEX | STORE_PRIMITIVE) => *all.entry((code, k(1), k(2), k(3))).or_default() += 1,
                    _ => {}
                }
            }
        }
        all
    }

    /// The counts `lane` of `group` sets, and what its outputs hold when it ends. It writes none
    /// past the count.
    fn picture(m: &Module, lane: i64, group: i64) -> (Option<(i64, i64)>, BTreeMap<Slot, Vec<i64>>) {
        let (mut counts, mut held) = (None, BTreeMap::new());
        for c in m.mesh_calls_in(lane, group, &mut HashMap::new()) {
            let (slot, values, index) = match c[0] {
                SET_COUNTS => {
                    assert!(counts.replace((c[1], c[2])).is_none(), "counts set twice");
                    continue;
                }
                EMIT_INDICES => ((EMIT_INDICES, 0, 0, 0), c[2..5].to_vec(), c[1]),
                code => ((code, c[1], c[2], c[3]), vec![c[4]], c[5]),
            };
            let (vertices, primitives) = counts.expect("a write before the counts");
            assert_eq!(index, lane);
            let count = if slot.0 == STORE_VERTEX { vertices } else { primitives };
            assert!(index < count, "{slot:?} of lane {lane} written past the count {count}");
            held.insert(slot, values);
        }
        (counts, held)
    }

    /// Of `s` with its outputs written once: every lane of every group sets the same counts and
    /// ends with the same outputs, but for those it never wrote, which hold 0.
    fn check_same(before: &Module, after: &Module, what: &str) {
        for group in 0..GROUPS {
            for lane in 0..i64::from(THREADS) {
                let (was, now) = (picture(before, lane, group), picture(after, lane, group));
                assert_eq!(was.0, now.0, "{what}, lane {lane}, group {group}: the counts");
                for (slot, values) in &now.1 {
                    let none = vec![0; values.len()];
                    let want = was.1.get(slot).unwrap_or(&none);
                    assert_eq!(values, want, "{what}, lane {lane}, group {group}: {slot:?}");
                }
                for slot in was.1.keys() {
                    assert!(now.1.contains_key(slot), "{what}, lane {lane}, group {group}: {slot:?} lost");
                }
            }
        }
    }

    /// Whatever the ways through a program, each output is written in one place and holds what
    /// the last of its writes gave it.
    #[test]
    fn outputs_hold_what_their_last_write_gave_them() {
        let (mut changed, mut never) = (0, 0);
        for seed in 1..=4000 {
            let (mut s, _) = made_up(seed);
            let before = made_up(seed).0.m;
            let several = places(&before).values().any(|&n| n > 1);
            assert_eq!(s.m.write_mesh_outputs_once(THREADS), several, "program {seed}");
            assert!(places(&s.m).values().all(|&n| n == 1), "program {seed}: {:?}", places(&s.m));
            assert!(s.m.mesh_counts_set_once_before_outputs() || !before.mesh_counts_set_once_before_outputs());
            check_same(&before, &s.m, &format!("program {seed}"));
            changed += usize::from(several);
            never += (0..i64::from(THREADS))
                .filter(|&lane| {
                    let (counts, held) = picture(&before, lane, 7);
                    counts.is_some_and(|c| lane < c.1) && !held.contains_key(&SLOTS[0])
                })
                .count();
        }
        // (The programs have what is to be shown: several writes, and primitives without one.)
        assert!(changed > 2000, "{changed} programs changed");
        assert!(never > 100, "{never} primitives never written");
    }

    /// The finished programs pass the validator, with and without the clean-up after the pass, if
    /// they do with their writes where they were. (Where the clean-up finds a condition constant,
    /// no way may be left to an output, which the validator refuses in either form.)
    #[test]
    fn programs_with_outputs_written_once_validate() {
        let path = Validator::default_path();
        let mut validator = match Validator::load(path.as_deref()) {
            Ok(v) => v,
            Err(e) => {
                assert!(std::env::var_os("LARP_DXIL").is_none(), "LARP_DXIL is set but does not load: {e}");
                return;
            }
        };
        let (mut ran, mut refused) = (0, 0);
        for (seed, passes) in (1..=300).flat_map(|seed| [(seed, 0), (seed, 0x7f)]) {
            let (s, whole) = made_up(seed);
            if !whole || !places(&s.m).values().any(|&n| n > 1) {
                continue;
            }
            let finish = |s: Shader, once: bool| {
                crate::emit::with_shader_opt(passes, || {
                    crate::scope::with_cell(&crate::emit::TEST_MESH_OUTPUTS_ONCE, Some(once), || s.finish())
                })
            };
            if validator.validate(&mut finish(made_up(seed).0, false)).is_err() {
                refused += 1;
                continue;
            }
            if let Err(e) = validator.validate(&mut finish(s, true)) {
                panic!("program {seed}, passes {passes:#x}: {e}");
            }
            ran += 1;
        }
        assert!(ran > 200 && refused < ran / 10, "{ran} programs, and {refused} refused as they were");
        eprintln!("{ran} programs, and {refused} refused as they were");
    }

    /// A program of eight lanes with its counts set in the entry block, and that block, the lane's
    /// index and 0.
    fn started() -> (Shader, usize, V, V) {
        let mut s = Shader::new(false);
        s.threads = Some([THREADS, 1, 1]);
        let (b, i32t) = (s.entry, s.t.i32);
        let lane = s.op(b, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[]);
        let zero = s.m.i32(0);
        (s, b, lane, zero)
    }

    fn set_counts(s: &mut Shader, b: usize, primitives: u32) {
        let (void, v, p) = (s.t.void, s.m.i32(THREADS), s.m.i32(primitives));
        s.op(b, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[v, p]);
    }

    fn indices(s: &mut Shader, b: usize, at: V, v: V) {
        let void = s.t.void;
        s.op(b, "emitIndices", Attr::NoUnwind, void, 169, &[at, v, v, v]);
    }

    /// The pass leaves `s` as it is.
    fn left_alone(mut s: Shader, what: &str) {
        let was = s.m.listing();
        assert!(!s.m.write_mesh_outputs_once(THREADS), "{what}");
        assert_eq!(s.m.listing(), was, "{what}");
    }

    /// Programs whose outputs the pass cannot follow keep all their writes; next to each stands
    /// the like of it that the pass takes.
    #[test]
    fn programs_it_cannot_follow_are_left_alone() {
        // A write at another lane's index.
        for other in [false, true] {
            let (mut s, b, lane, zero) = started();
            set_counts(&mut s, b, 2 * THREADS);
            indices(&mut s, b, lane, zero);
            let k = s.m.i32(THREADS);
            let past = s.m.bin(b, Bin::Add, lane, k);
            indices(&mut s, b, if other { past } else { lane }, zero);
            s.m.terminate(b, Term::Ret);
            if other {
                left_alone(s, "a write at another lane's index");
            } else {
                assert!(s.m.write_mesh_outputs_once(THREADS));
            }
        }
        // Counts set on one of two ways to a return that writes reach.
        for both in [false, true] {
            let (mut s, b, lane, zero) = started();
            let (with, end) = (s.m.new_block(), s.m.new_block());
            if both {
                s.m.terminate(b, Term::Br(with));
            } else {
                let c = s.m.cmp(b, pred::EQ, lane, zero);
                s.m.terminate(b, Term::CondBr(c, with, end));
            }
            set_counts(&mut s, with, THREADS);
            indices(&mut s, with, lane, zero);
            indices(&mut s, with, lane, lane);
            s.m.terminate(with, Term::Br(end));
            s.m.terminate(end, Term::Ret);
            if both {
                assert!(s.m.write_mesh_outputs_once(THREADS));
            } else {
                left_alone(s, "a return with and without counts");
            }
        }
        // One of the writes in a block ahead of the counts.
        for ahead in [false, true] {
            let (mut s, b, lane, zero) = started();
            let (one, two) = (s.m.new_block(), s.m.new_block());
            s.m.terminate(b, Term::Br(one));
            set_counts(&mut s, if ahead { two } else { one }, THREADS);
            indices(&mut s, one, lane, zero);
            s.m.terminate(one, Term::Br(two));
            indices(&mut s, two, lane, lane);
            s.m.terminate(two, Term::Ret);
            if ahead {
                left_alone(s, "a write in a block ahead of the counts");
            } else {
                assert!(s.m.write_mesh_outputs_once(THREADS));
            }
        }
        // Counts set in a loop.
        let (mut s, b, lane, zero) = started();
        let (body, end) = (s.m.new_block(), s.m.new_block());
        s.m.terminate(b, Term::Br(body));
        set_counts(&mut s, body, THREADS);
        indices(&mut s, body, lane, zero);
        indices(&mut s, body, lane, lane);
        let c = s.m.cmp(body, pred::EQ, lane, zero);
        s.m.terminate(body, Term::CondBr(c, body, end));
        s.m.terminate(end, Term::Ret);
        left_alone(s, "counts set in a loop");
        // Counts after a write, none, and two.
        for sets in [&[2][..], &[], &[0, 1]] {
            let (mut s, b, lane, zero) = started();
            for step in 0..3 {
                if sets.contains(&step) {
                    set_counts(&mut s, b, THREADS);
                }
                if step < 2 {
                    indices(&mut s, b, lane, zero);
                }
            }
            s.m.terminate(b, Term::Ret);
            left_alone(s, &format!("counts set at {sets:?}"));
        }
    }

    /// One element written as a float in one place and as an integer in another keeps both writes;
    /// the program's other outputs are still written once.
    #[test]
    fn an_output_of_two_types_keeps_its_writes() {
        let (mut s, b, lane, zero) = started();
        set_counts(&mut s, b, THREADS);
        let (void, col, half) = (s.t.void, s.m.i8(0), s.m.f32(0.5f32.to_bits()));
        s.op(b, "storeVertexOutput.f32", Attr::NoUnwind, void, 171, &[zero, zero, col, half, lane]);
        s.op(b, "storeVertexOutput.i32", Attr::NoUnwind, void, 171, &[zero, zero, col, lane, lane]);
        indices(&mut s, b, lane, zero);
        indices(&mut s, b, lane, lane);
        s.m.terminate(b, Term::Ret);
        assert!(s.m.write_mesh_outputs_once(THREADS));
        let all = places(&s.m);
        assert_eq!(all, BTreeMap::from([(SLOTS[0], 1), ((STORE_VERTEX, 0, 0, 0), 2)]));
    }
}
