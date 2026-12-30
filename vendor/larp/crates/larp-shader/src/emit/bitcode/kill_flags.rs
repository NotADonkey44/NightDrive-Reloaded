//! A pixel program's kills as a flag each lane carries, for a program that is to reject its
//! killed pixels by the depth it exports and not by `dx.op.discard`
//! (`crate::emit::with_kills_by_depth`).

use super::{Bin, Module, Op, Term, V, opt, successors};

impl Module {
    /// Takes every `dx.op.discard` out of the program and has each lane carry, in their
    /// place, whether one of them killed it: false at the entry, ORed with the condition of
    /// each discard the lane runs, and joined by a phi where paths meet behind one. Returns
    /// that flag at the end of each block that returns, for the caller to act on there.
    ///
    /// `None`, with the module as it was, for a program without a discard, and for one in
    /// which a lane may write memory after a discard: D3D12 drops what a discarded pixel
    /// writes from there on, and nothing would once the discard is gone. Stores to the
    /// outputs are no such writes: the caller sees to it that a killed pixel's are rejected.
    pub(crate) fn kills_as_flags(&mut self) -> Option<Vec<(usize, V)>> {
        let discard = *self.func_ids.get("dx.op.discard")?;
        // The condition of a discard.
        let kill_of = |m: &Module, i: u32| match &m.insts[i as usize].op {
            Op::Call(f, args) if *f == discard && args.len() >= 2 => Some(args[1]),
            _ => None,
        };
        let writes = |m: &Module, i: u32| match &m.insts[i as usize].op {
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
            Op::Call(f, _) => {
                let f = &m.funcs[*f as usize];
                let name = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
                name != "discard"
                    && !name.starts_with("storeOutput")
                    && matches!(opt::effect(f), opt::Effect::Writes)
            }
            _ => false,
        };
        let (rpo, preds, _) = self.analyze();
        let n = self.blocks.len();
        // A kill that may happen: one whose condition is not the constant false.
        let may_kill = |m: &Module, i: u32| kill_of(m, i).is_some_and(|c| m.int_value(c) != Some(0));
        let kills: Vec<bool> =
            (0..n).map(|b| self.blocks[b].body.iter().any(|&i| may_kill(self, i))).collect();
        // The entry has no block before it to give a phi its value: no lowering makes one
        // that has, and a module with one is left alone.
        if !rpo.iter().any(|&b| kills[b]) || !preds[0].is_empty() {
            return None;
        }
        // The blocks a lane may be in after a kill.
        let mut after = vec![false; n];
        let mut work: Vec<usize> = rpo.iter().copied().filter(|&b| kills[b]).collect();
        while let Some(b) = work.pop() {
            for &s in successors(self.blocks[b].term).iter() {
                if !after[s] {
                    after[s] = true;
                    work.push(s);
                }
            }
        }
        for &b in &rpo {
            let mut killed = after[b];
            for &i in &self.blocks[b].body {
                if may_kill(self, i) {
                    killed = true;
                } else if killed && writes(self, i) {
                    return None;
                }
            }
        }
        // From here on the module changes. A block nothing reaches is not written, but a call
        // left in one would keep the declaration, which nothing written calls any more.
        let mut reached = vec![false; n];
        for &b in &rpo {
            reached[b] = true;
        }
        for b in (0..n).filter(|&b| !reached[b]) {
            let body = std::mem::take(&mut self.blocks[b].body);
            let kept: Vec<u32> = body.into_iter().filter(|&i| kill_of(self, i).is_none()).collect();
            self.blocks[b].body = kept;
        }
        let i1 = self.int(1);
        let (never, always) = (self.bool(false), self.bool(true));
        // The flag at the end of each block; in reverse postorder a block's only
        // predecessor, which dominates it, comes before it.
        let mut end = vec![never; n];
        let mut joins: Vec<(usize, V)> = Vec::new();
        for &b in &rpo {
            let mut killed = if !after[b] {
                never
            } else if preds[b].iter().all(|&p| p == preds[b][0]) {
                end[preds[b][0]]
            } else {
                let phi = self.phi(b, i1);
                joins.push((b, phi));
                phi
            };
            let body = std::mem::take(&mut self.blocks[b].body);
            for i in body {
                let Some(cond) = kill_of(self, i) else {
                    self.blocks[b].body.push(i);
                    continue;
                };
                killed = match (self.int_value(killed), self.int_value(cond)) {
                    // (killed before)
                    (Some(k), _) if k != 0 => killed,
                    (_, Some(0)) => killed,
                    (_, Some(_)) => always,
                    // (not killed before)
                    (Some(_), None) => cond,
                    (None, None) => self.bin(b, Bin::Or, killed, cond),
                };
            }
            end[b] = killed;
        }
        for (b, phi) in joins {
            let incoming = preds[b].iter().map(|&p| (end[p], p)).collect();
            self.set_phi(phi, incoming);
        }
        Some(
            rpo.iter()
                .copied()
                .filter(|&b| matches!(self.blocks[b].term, Some(Term::Ret)))
                .map(|b| (b, end[b]))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, pred};
    use super::*;

    /// A module with `main` and the declaration of `dx.op.discard`.
    fn module() -> (Module, V) {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        let _ = m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let (i32t, i1) = (m.int(32), m.int(1));
        let ty = m.func_ty(void, vec![i32t, i1]);
        let _ = m.ptr(ty);
        let discard = m.function("dx.op.discard", ty, Some(Attr::NoUnwind), false);
        (m, discard)
    }

    /// A declaration of a call that writes memory.
    fn store(m: &mut Module) -> V {
        let void = m.void();
        let ty = m.func_ty(void, vec![]);
        let _ = m.ptr(ty);
        m.function("dx.op.rawBufferStore.i32", ty, Some(Attr::NoUnwind), false)
    }

    /// Two conditions no constant stands for.
    fn conditions(m: &mut Module, block: usize) -> (V, V) {
        let (zero, one) = (m.i32(0), m.i32(1));
        (m.cmp(block, pred::EQ, zero, one), m.cmp(block, pred::NE, zero, one))
    }

    fn kill(m: &mut Module, block: usize, discard: V, cond: V) {
        let opcode = m.i32(82);
        m.call(block, discard, vec![opcode, cond]);
    }

    /// The discards left in any block.
    fn discards(m: &Module) -> usize {
        let f = m.func_ids["dx.op.discard"];
        m.blocks
            .iter()
            .flat_map(|b| &b.body)
            .filter(|&&i| matches!(&m.insts[i as usize].op, Op::Call(g, _) if *g == f))
            .count()
    }

    #[test]
    fn a_program_without_a_kill_is_left_alone() {
        let (mut m, discard) = module();
        let entry = m.new_block();
        m.terminate(entry, Term::Ret);
        assert_eq!(m.kills_as_flags(), None);
        // One that can never happen is none either, and stays.
        let never = m.bool(false);
        kill(&mut m, entry, discard, never);
        assert_eq!(m.kills_as_flags(), None);
        assert_eq!(discards(&m), 1);
    }

    #[test]
    fn kills_one_after_another_are_ored_where_they_stood() {
        let (mut m, discard) = module();
        let entry = m.new_block();
        let (first, second) = conditions(&mut m, entry);
        kill(&mut m, entry, discard, first);
        let (zero, one) = (m.i32(0), m.i32(1));
        let between = m.bin(entry, Bin::Add, zero, one);
        kill(&mut m, entry, discard, second);
        m.terminate(entry, Term::Ret);
        let ends = m.kills_as_flags().expect("the program kills");
        assert_eq!(discards(&m), 0);
        let [(block, V::Inst(or))] = ends[..] else { panic!("one return with a computed flag: {ends:?}") };
        assert_eq!(block, entry);
        assert!(matches!(m.insts[or as usize].op, Op::Bin(Bin::Or, a, b) if a == first && b == second));
        // The first kill's place holds nothing, the second's the OR, behind what lay between.
        let (V::Inst(first), V::Inst(second), V::Inst(between)) = (first, second, between) else { panic!() };
        assert_eq!(m.blocks[entry].body, [first, second, between, or]);
        assert!(!m.write().is_empty());
    }

    #[test]
    fn a_kill_on_one_path_is_joined_by_a_phi() {
        let (mut m, discard) = module();
        let entry = m.new_block();
        let (killing, plain, join) = (m.new_block(), m.new_block(), m.new_block());
        let (way, cond) = conditions(&mut m, entry);
        m.terminate(entry, Term::CondBr(way, killing, plain));
        kill(&mut m, killing, discard, cond);
        m.terminate(killing, Term::Br(join));
        m.terminate(plain, Term::Br(join));
        m.terminate(join, Term::Ret);
        let ends = m.kills_as_flags().expect("the program kills");
        assert_eq!(discards(&m), 0);
        let [(block, V::Inst(phi))] = ends[..] else { panic!("one return with a computed flag: {ends:?}") };
        assert_eq!(block, join);
        assert_eq!(m.blocks[join].phis, [phi]);
        let Op::Phi(incoming) = &m.insts[phi as usize].op else { panic!("a phi") };
        let mut incoming = incoming.clone();
        incoming.sort_by_key(|x| x.1);
        let never = m.bool(false);
        assert_eq!(incoming, [(cond, killing), (never, plain)]);
        // No block before the kill got a phi.
        assert!(m.blocks[entry].phis.is_empty() && m.blocks[killing].phis.is_empty());
        assert!(!m.write().is_empty());
    }

    #[test]
    fn a_lane_that_leaves_at_its_kill_is_killed_and_the_others_are_not() {
        let (mut m, discard) = module();
        let entry = m.new_block();
        let (leaving, staying) = (m.new_block(), m.new_block());
        let (way, _) = conditions(&mut m, entry);
        m.terminate(entry, Term::CondBr(way, leaving, staying));
        let always = m.bool(true);
        kill(&mut m, leaving, discard, always);
        m.terminate(leaving, Term::Ret);
        m.terminate(staying, Term::Ret);
        let mut ends = m.kills_as_flags().expect("the program kills");
        ends.sort_by_key(|x| x.0);
        let never = m.bool(false);
        assert_eq!(ends, [(leaving, always), (staying, never)]);
        assert_eq!(discards(&m), 0);
        assert!(m.blocks[leaving].body.is_empty());
    }

    #[test]
    fn a_kill_in_a_loop_goes_round_with_the_lane() {
        let (mut m, discard) = module();
        let entry = m.new_block();
        let (head, body, exit) = (m.new_block(), m.new_block(), m.new_block());
        m.terminate(entry, Term::Br(head));
        let (again, cond) = conditions(&mut m, head);
        m.terminate(head, Term::CondBr(again, body, exit));
        kill(&mut m, body, discard, cond);
        m.terminate(body, Term::Br(head));
        m.terminate(exit, Term::Ret);
        let ends = m.kills_as_flags().expect("the program kills");
        let [phi] = m.blocks[head].phis[..] else { panic!("one phi at the loop's head") };
        // The lane leaves the loop with what it came round with.
        assert_eq!(ends, [(exit, V::Inst(phi))]);
        let [or] = m.blocks[body].body[..] else { panic!("the OR in the kill's place") };
        assert!(matches!(m.insts[or as usize].op, Op::Bin(Bin::Or, a, b) if a == V::Inst(phi) && b == cond));
        let Op::Phi(incoming) = &m.insts[phi as usize].op else { panic!("a phi") };
        let mut incoming = incoming.clone();
        incoming.sort_by_key(|x| x.1);
        let never = m.bool(false);
        assert_eq!(incoming, [(never, entry), (V::Inst(or), body)]);
        assert!(!m.write().is_empty());
    }

    #[test]
    fn a_write_a_killed_lane_may_reach_leaves_the_program_alone() {
        // In the kill's block behind it, in a block behind the kill's, and (taken) ahead of it.
        for (place, taken) in [(0, false), (1, false), (2, true)] {
            let (mut m, discard) = module();
            let write = store(&mut m);
            let entry = m.new_block();
            let next = m.new_block();
            let (cond, _) = conditions(&mut m, entry);
            if place == 2 {
                m.call(entry, write, vec![]);
            }
            kill(&mut m, entry, discard, cond);
            if place == 0 {
                m.call(entry, write, vec![]);
            }
            m.terminate(entry, Term::Br(next));
            if place == 1 {
                m.call(next, write, vec![]);
            }
            m.terminate(next, Term::Ret);
            let ends = m.kills_as_flags();
            assert_eq!(ends.is_some(), taken, "place {place}");
            assert_eq!(discards(&m), usize::from(!taken), "place {place}");
            if taken {
                assert_eq!(ends, Some(vec![(next, cond)]));
            }
        }
    }

    #[test]
    fn a_discard_in_a_block_nothing_reaches_goes_too() {
        let (mut m, discard) = module();
        let entry = m.new_block();
        let apart = m.new_block();
        let (cond, _) = conditions(&mut m, entry);
        kill(&mut m, entry, discard, cond);
        m.terminate(entry, Term::Ret);
        kill(&mut m, apart, discard, cond);
        m.terminate(apart, Term::Ret);
        assert_eq!(m.kills_as_flags(), Some(vec![(entry, cond)]));
        assert_eq!(discards(&m), 0);
    }
}
