//! Compute groups of several rows declared as one row (`LARP_ROW_GROUPS`,
//! [`crate::emit::row_groups`]).
//!
//! A console wave takes its threads row by row. AMD's compiler gives the threads of a group with
//! rows to its waves in blocks of two by two, which derivatives in compute programs need, so the
//! lanes of one wave lie elsewhere on the screen than the console's. A group declared as one row
//! is given out in its own order.
//!
//! The pass has each thread work out its place in the console's group from its index in the
//! group. Direct3D counts that index row by row (`SV_GroupIndex` is `z * X * Y + y * X + x`), and
//! it is `x` in a group of one row, so thread n of the group computes with the same numbers in
//! both forms, whatever the group's shape.
//!
//! What changes is which threads share a wave, and with it the order they run in. The pass leaves
//! a program as it is where either could show in what it writes: one that asks for other lanes or
//! for derivatives, that writes group memory, or whose atomic operations give it an order (one
//! whose old value is used, an exchange, or operations of several kinds). Plain writes of a
//! buffer or an image that two threads race for have no order in either form, nor on the console.

use super::*;

/// The operations whose result, or what they leave, depends on the lanes around one or on the
/// order the threads run in, by the start of their names. (`sample.` and its like take the level
/// from derivatives; `threadId` has the group's shape in it. The derivatives themselves are
/// among the `unary` operations: [`DERIVATIVES`].)
const SEE_LANES: &[&str] = &[
    "wave",
    "quad",
    "isHelperLane",
    "sample.",
    "sampleBias",
    "sampleCmp.",
    "sampleCmpBias",
    "calculateLOD",
    "threadId.",
    "atomicCompareExchange",
    "bufferUpdateCounter",
];

/// The numbers of the `unary` operations that take a derivative: coarse and fine, by x and y.
const DERIVATIVES: std::ops::RangeInclusive<i64> = 83..=86;

impl Module {
    /// Makes a compute program of `threads` one that can be declared with as many threads in one
    /// row (see the module notes); whether it did. A group without two rows is left as it is.
    pub(in crate::emit) fn one_row(&mut self, threads: [u32; 3]) -> bool {
        let [x, y, z] = threads;
        if x < 2 || y < 2 || z == 0 || !self.order_unseen() {
            return false;
        }
        let mut asked = Vec::new();
        for (b, _) in self.reached().iter().enumerate().filter(|(_, reached)| **reached) {
            for &i in &self.blocks[b].body {
                if let Op::Call(f, args) = &self.insts[i as usize].op
                    && self.funcs[*f as usize].name == "dx.op.threadIdInGroup.i32"
                {
                    let Some(c @ 0..=2) = args.get(1).and_then(|&c| self.int_value(c)) else { return false };
                    asked.push((b, i, c as usize));
                }
            }
        }
        if asked.is_empty() {
            return true;
        }

        let i32t = self.int(32);
        let ty = self.func_ty(i32t, vec![i32t]);
        self.ptr(ty);
        let flat = self.function("dx.op.flattenedThreadIdInGroup.i32", ty, Some(Attr::ReadNone), false);
        let opcode = self.i32(96);
        // Made in a block of their own, then put ahead of the entry's.
        let at = self.new_block();
        let index = self.call(at, flat, vec![opcode]);
        let mut place = [None; 3];
        for (b, i, c) in asked {
            let own = *place[c].get_or_insert_with(|| {
                let (below, size, more) = [(1, x, y * z), (x, y, z), (x * y, z, 1)][c];
                self.place_in_group(at, index, below, size, more > 1)
            });
            self.blocks[b].body.retain(|&other| other != i);
            for inst in &mut self.insts {
                map_operands(&mut inst.op, |v| {
                    if *v == V::Inst(i) {
                        *v = own;
                    }
                });
            }
        }
        let made = self.blocks.pop().expect("the block made above").body;
        self.blocks[0].body.splice(0..0, made);
        true
    }

    /// `index / below`, and of that the rest by `size` where the group goes on (`more`).
    fn place_in_group(&mut self, at: usize, index: V, below: u32, size: u32, more: bool) -> V {
        if size == 1 {
            return self.i32(0);
        }
        let mut v = index;
        if below > 1 {
            let (op, by) =
                if below.is_power_of_two() { (Bin::LShr, below.trailing_zeros()) } else { (Bin::UDiv, below) };
            let by = self.i32(by);
            v = self.bin(at, op, v, by);
        }
        if more {
            let (op, by) = if size.is_power_of_two() { (Bin::And, size - 1) } else { (Bin::URem, size) };
            let by = self.i32(by);
            v = self.bin(at, op, v, by);
        }
        v
    }

    /// Whether the program neither asks which threads share a wave nor is given an order of the
    /// group's threads (see the module notes).
    fn order_unseen(&self) -> bool {
        let reached = self.reached();
        let blocks = || self.blocks.iter().zip(&reached).filter(|(_, reached)| **reached).map(|(b, _)| b);
        let mut read = vec![false; self.insts.len()];
        for &i in blocks().flat_map(|b| b.phis.iter().chain(&b.body)) {
            for_each_operand(&self.insts[i as usize].op, |v| {
                if let V::Inst(i) = v {
                    read[i as usize] = true;
                }
            });
        }
        for b in blocks() {
            if let Some(Term::CondBr(V::Inst(i), ..)) = b.term {
                read[i as usize] = true;
            }
        }
        let shared = |p: V| matches!(self.types[self.type_of(p).0 as usize], TypeDef::Ptr(_, 3));
        let mut kind = None;
        blocks().flat_map(|b| &b.body).all(|&i| match &self.insts[i as usize].op {
            Op::Store(p, _) | Op::AtomicRmw(_, p, _) | Op::CmpXchg(p, ..) => !shared(*p),
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                let name = name.strip_prefix("dx.op.").unwrap_or(name);
                if name.starts_with("atomicBinOp") {
                    // Add, and, or, xor, and the least and greatest: the same in any order.
                    let op = args.get(2).and_then(|&op| self.int_value(op));
                    return !read[i as usize] && matches!(op, Some(0..=7)) && *kind.get_or_insert(op) == op;
                }
                let derivative = name.starts_with("unary.")
                    && args.first().and_then(|&op| self.int_value(op)).is_some_and(|op| DERIVATIVES.contains(&op));
                !derivative && !SEE_LANES.iter().any(|start| name.starts_with(start))
            }
            _ => true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::shader::Shader;

    /// A compute program that takes its place in the group from the host, and the three uses of
    /// it, a sum each.
    fn places(threads: [u32; 3]) -> (Shader, [u32; 3]) {
        let mut s = Shader::new(false);
        s.threads = Some(threads);
        let (b, i32t, zero) = (s.entry, s.t.i32, s.m.i32(0));
        let uses = [0, 1, 2].map(|c| {
            let c = s.m.i32(c);
            let id = s.op(b, "threadIdInGroup.i32", Attr::ReadNone, i32t, 95, &[c]);
            let V::Inst(sum) = s.m.bin(b, Bin::Add, id, zero) else { unreachable!() };
            sum
        });
        s.m.terminate(b, Term::Ret);
        (s, uses)
    }

    /// The values of `block`'s instructions for the threads `0..n` of a group of one row.
    fn values(m: &Module, block: usize, n: u32) -> HashMap<u32, Vec<u32>> {
        let mut all = HashMap::<u32, Vec<u32>>::new();
        for &i in &m.blocks[block].body {
            let own = match &m.insts[i as usize].op {
                Op::Call(_, args) if m.int_value(args[0]) == Some(96) => (0..n).collect(),
                Op::Bin(op, a, b) => {
                    let b = m.int_value(*b).expect("a constant") as u32;
                    let of = |v: u32| match op {
                        Bin::Add => v + b,
                        Bin::And => v & b,
                        Bin::LShr => v >> b,
                        Bin::UDiv => v / b,
                        Bin::URem => v % b,
                        op => panic!("{op:?}"),
                    };
                    match a {
                        V::Inst(a) => all[a].iter().map(|&v| of(v)).collect(),
                        a => vec![of(m.int_value(*a).expect("a constant") as u32); n as usize],
                    }
                }
                op => panic!("{op:?}"),
            };
            all.insert(i, own);
        }
        all
    }

    /// In a group of any shape Direct3D allows (1,024 threads, 64 layers), thread n of the row has
    /// the place the thread of index n has in the group with rows.
    #[test]
    fn every_thread_keeps_its_place_in_every_shape() {
        let mut shapes = 0;
        for x in 2..=512 {
            for y in 2..=1024 / x {
                for z in 1..=(1024 / (x * y)).min(64) {
                    let (mut s, uses) = places([x, y, z]);
                    assert!(s.m.one_row([x, y, z]), "{x}x{y}x{z}");
                    let all = values(&s.m, 0, x * y * z);
                    let got = uses.map(|u| &all[&u]);
                    // As the specification counts the index: x first, then y, then z.
                    let spec = (0..z).flat_map(|k| (0..y).flat_map(move |j| (0..x).map(move |i| [i, j, k])));
                    for (n, place) in spec.enumerate() {
                        assert_eq!(got.map(|of| of[n]), place, "{x}x{y}x{z}, thread {n}");
                    }
                    shapes += 1;
                }
            }
        }
        assert_eq!(shapes, 16_076);
    }

    /// Groups with one row or one column stay as they are.
    #[test]
    fn a_group_without_two_rows_is_left_alone() {
        for threads in [[64, 1, 1], [1, 64, 1], [1, 1, 64], [8, 1, 8], [1, 8, 8]] {
            let (mut s, _) = places(threads);
            let was = s.m.listing();
            assert!(!s.m.one_row(threads), "{threads:?}");
            assert_eq!(s.m.listing(), was);
        }
    }

    /// A program that could tell which threads share a wave, or the order they run in, keeps its
    /// rows; the like of it that could not does not.
    #[test]
    fn programs_that_see_lanes_or_order_keep_their_rows() {
        type Extra = fn(&mut Shader, usize);
        fn op(s: &mut Shader, b: usize, name: &str, attr: Attr, code: u32, args: usize) {
            let (i32t, zero) = (s.t.i32, s.m.i32(0));
            s.op(b, name, attr, i32t, code, &vec![zero; args]);
        }
        fn unary(s: &mut Shader, b: usize, code: u32) {
            let (f32t, one) = (s.t.f32, s.m.f32(1f32.to_bits()));
            s.op(b, "unary.f32", Attr::ReadNone, f32t, code, &[one]);
        }
        fn atomic(s: &mut Shader, b: usize, kinds: &[u32], used: bool) {
            let (i32t, zero, undef) = (s.t.i32, s.m.i32(0), s.m.undef(s.t.i32));
            let h = s.root_uav_handle(0);
            for &kind in kinds {
                let kind = s.m.i32(kind);
                let was = s.op(b, "atomicBinOp.i32", Attr::NoUnwind, i32t, 78, &[h, kind, zero, undef, undef, zero]);
                if used {
                    s.m.bin(b, Bin::Add, was, zero);
                }
            }
        }
        fn group_memory(s: &mut Shader, b: usize, write: bool) {
            s.lds_dwords = 16;
            let (lds, zero) = (s.lds(), s.m.i32(0));
            let at = s.m.element(b, lds, zero);
            if write {
                s.m.store(b, at, zero);
            } else {
                s.m.load(b, at);
            }
        }
        let cases: [(&str, bool, Extra); 23] = [
            ("nothing more", true, |_, _| {}),
            ("a wave operation", false, |s, b| op(s, b, "waveReadLaneFirst.i32", Attr::NoUnwind, 118, 1)),
            ("a lane's number", false, |s, b| op(s, b, "waveGetLaneIndex", Attr::ReadOnly, 111, 0)),
            ("a quad operation", false, |s, b| op(s, b, "quadOp.i32", Attr::NoUnwind, 123, 2)),
            ("a coarse derivative by x", false, |s, b| unary(s, b, 83)),
            ("a coarse derivative by y", false, |s, b| unary(s, b, 84)),
            ("a fine derivative by x", false, |s, b| unary(s, b, 85)),
            ("a fine derivative by y", false, |s, b| unary(s, b, 86)),
            ("a number without its sign", true, |s, b| unary(s, b, 6)),
            ("a sample with its own level", false, |s, b| op(s, b, "sample.f32", Attr::ReadOnly, 60, 10)),
            ("the same with a bias", false, |s, b| op(s, b, "sampleBias.f32", Attr::ReadOnly, 61, 11)),
            ("the same compared", false, |s, b| op(s, b, "sampleCmp.f32", Attr::ReadOnly, 64, 11)),
            ("a sample's level", false, |s, b| op(s, b, "calculateLOD.f32", Attr::ReadOnly, 81, 6)),
            ("a sample at a level", true, |s, b| op(s, b, "sampleLevel.f32", Attr::ReadOnly, 62, 10)),
            ("one compared at level 0", true, |s, b| op(s, b, "sampleCmpLevelZero.f32", Attr::ReadOnly, 65, 10)),
            ("the thread's place in the dispatch", false, |s, b| op(s, b, "threadId.i32", Attr::ReadNone, 93, 1)),
            ("the group's place", true, |s, b| op(s, b, "groupId.i32", Attr::ReadNone, 94, 1)),
            ("sums", true, |s, b| atomic(s, b, &[0, 0], false)),
            ("sums whose old value is used", false, |s, b| atomic(s, b, &[0], true)),
            ("a sum and a greatest", false, |s, b| atomic(s, b, &[0, 7], false)),
            ("an exchange", false, |s, b| atomic(s, b, &[8], false)),
            ("a write of group memory", false, |s, b| group_memory(s, b, true)),
            ("a read of group memory", true, |s, b| group_memory(s, b, false)),
        ];
        for (what, taken, extra) in cases {
            let (mut s, _) = places([8, 8, 1]);
            let b = s.m.new_block();
            s.m.terminate(s.entry, Term::Br(b));
            extra(&mut s, b);
            s.m.terminate(b, Term::Ret);
            let was = s.m.listing();
            assert_eq!(s.m.one_row([8, 8, 1]), taken, "{what}");
            assert_eq!(s.m.listing() == was, !taken, "{what}");
        }
    }

    /// Code no way leads to does not count.
    #[test]
    fn code_that_never_runs_keeps_no_rows() {
        let (mut s, _) = places([8, 8, 1]);
        let dead = s.m.new_block();
        let (i32t, zero) = (s.t.i32, s.m.i32(0));
        s.op(dead, "quadOp.i32", Attr::NoUnwind, i32t, 123, &[zero, zero]);
        s.m.terminate(dead, Term::Ret);
        assert!(s.m.one_row([8, 8, 1]));
    }
}
