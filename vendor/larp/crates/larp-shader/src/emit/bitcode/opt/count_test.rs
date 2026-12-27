//! A count test one program makes twice, decided once on RX 7000 cards and the chips of their
//! generation inside processors ([`crate::emit::folds_count_test`]).
//!
//! The program that skins people and animals for ray tracing looks through a table of records
//! twice, each time only if the table is not empty: `count == 0` skips the search with "not
//! found", which is -1. Where the first search and its skip meet, the program asks for -1, and
//! on the side with a record it asks `count == 0` again. AMD's Windows compiler for RDNA 3 sees
//! that the second answer is known and then keeps the wrong side: every lane leaves, no vertex is
//! stored, and rays meet whatever the memory held before. Found by LeagueRaINi of larp-amd, who
//! showed it with AMD's shader analyzer and WARP; the narrow form, which changes that branch
//! alone, is Triv89's, also of larp-amd.
//!
//! [`super::FACTS`] cannot know the answer: both sides of the first test lead to the join, so
//! neither is above the second one. The -1 is what tells them apart ([`Module::fold_count_test`]).
//!
//! The way from the skip into the join stays. Without it the block of the first search would be
//! above everything after it, and [`super::REUSE`] would take a descriptor handle made inside
//! that loop for the code behind it, where the lanes have left the loop at different turns.

use super::*;

/// "Not found", as an i32's bits.
const NONE: u64 = 0xffff_ffff;

impl Module {
    /// `v` as `x == k` (`true`) or `x != k` (`false`) of an i32 `x`.
    fn asks_for(&self, v: V, k: u64) -> Option<(V, bool)> {
        let V::Inst(i) = v else { return None };
        let Op::Cmp(p, a, b) = self.insts[i as usize].op else {
            return None;
        };
        let equal = match p {
            pred::EQ => true,
            pred::NE => false,
            _ => return None,
        };
        let is_k = |v| self.int_k(v) == Some((32, k));
        match (is_k(a), is_k(b)) {
            (false, true) => Some((a, equal)),
            (true, false) => Some((b, equal)),
            _ => None,
        }
    }

    /// Gives a count test its answer where a value other than -1 proves it. Returns whether a
    /// branch changed.
    ///
    /// Taken are a join that asks whether one of its own phis is -1, and a branch above it on
    /// `x == 0` with one side above every way into the join that does not bring the constant -1.
    /// That side is the head of the search's loop itself: beside the branch, only blocks below
    /// it lead into it.
    /// A lane past the join with another value came through that side, so every later branch
    /// there on the same `x == 0` goes as the first one did. Exact for every input: `x` is one
    /// value above the first test, and no path makes it again without passing the first test, the
    /// side and the join again.
    pub(super) fn fold_count_test(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let above = |a, b| dominates(&tree.idom, a, b);
        let mut known: Vec<(usize, bool)> = Vec::new();
        for &join in &tree.order {
            let Some(Term::CondBr(test, yes, no)) = self.blocks[join].term else {
                continue;
            };
            let Some((V::Inst(phi), equal)) = self.asks_for(test, NONE) else {
                continue;
            };
            let found = if equal { no } else { yes };
            if yes == no || tree.preds[found] != [join] || !self.blocks[join].phis.contains(&phi) {
                continue;
            }
            let Op::Phi(incoming) = &self.insts[phi as usize].op else {
                continue;
            };
            let brings: Vec<usize> = incoming
                .iter()
                .filter(|&&(v, _)| self.int_k(v) != Some((32, NONE)))
                .map(|&(_, from)| from)
                .collect();
            if brings.is_empty() || brings.len() == incoming.len() {
                continue;
            }
            for &first in tree.order.iter().filter(|&&b| b != join && above(b, join)) {
                let Some(Term::CondBr(c, t, f)) = self.blocks[first].term else {
                    continue;
                };
                let Some((count, empty)) = self.asks_for(c, 0) else {
                    continue;
                };
                if t == f {
                    continue;
                }
                // The side every record comes from, and what the test said there.
                let Some(held) = [(t, true), (f, false)].into_iter().find_map(|(side, held)| {
                    let entered_here = tree.preds[side].iter().all(|&from| from == first || above(side, from));
                    (entered_here && brings.iter().all(|&b| above(side, b))).then_some(held)
                }) else {
                    continue;
                };
                for &again in tree.order.iter().filter(|&&b| above(found, b)) {
                    if let Some(Term::CondBr(c, t, f)) = self.blocks[again].term
                        && t != f
                        && let Some((x, zero)) = self.asks_for(c, 0)
                        && x == count
                    {
                        known.push((again, held == (zero == empty)));
                    }
                }
            }
        }
        for &(b, answer) in &known {
            let answer = self.bool(answer);
            if let Some(Term::CondBr(c, ..)) = &mut self.blocks[b].term {
                *c = answer;
            }
        }
        !known.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::{by_hash, lower};

    struct Searches {
        m: Module,
        /// The way past the first search, a block of its own as the passes find it at first.
        skip: usize,
        /// The first search's loop: its head, entered from the first test and from its own end.
        search: usize,
        join: usize,
        found: usize,
        work: usize,
        exit: usize,
    }

    /// What the second search is asked before it.
    #[derive(Clone, Copy, PartialEq)]
    enum Again {
        /// The first test's own value.
        Same,
        /// The opposite compare of the same count, with its sides changed over.
        Opposite,
        /// Another number of records.
        Other,
    }

    /// The program's two searches cut down: `count == 0` goes past the first one with -1. The
    /// first one is a loop over the records, which ends with a record's number or, behind the
    /// last one, with -1. The join asks for -1, and the side with a record asks for the count
    /// again before the second search, a barrier here. `skipped` is what the way past the
    /// search brings.
    fn searches(again: Again, skipped: u32) -> Searches {
        let mut m = Module::default();
        let (i32t, void) = (m.int(32), m.void());
        let read_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let read = m.function("dx.op.threadId.i32", read_ty, Some(Attr::ReadNone), false);
        let barrier_ty = m.func_ty(void, vec![i32t, i32t]);
        let barrier = m.function("dx.op.barrier", barrier_ty, Some(Attr::NoUnwind), false);
        let [entry, skip, search, next, over, join, found, work, exit] = [(); 9].map(|_| m.new_block());
        let [op_read, op_barrier, zero, one, seven, none, skipped] =
            [93, 80, 0, 1, 7, u32::MAX, skipped].map(|x| m.i32(x));
        let count = m.call(entry, read, vec![op_read, zero]);
        let empty = m.cmp(entry, pred::EQ, count, zero);
        m.terminate(entry, Term::CondBr(empty, skip, search));
        m.terminate(skip, Term::Br(join));
        let turn = m.phi(search, i32t);
        let here = m.call(search, read, vec![op_read, turn]);
        let hit = m.cmp(search, pred::EQ, here, seven);
        m.terminate(search, Term::CondBr(hit, over, next));
        let turned = m.bin(next, Bin::Add, turn, one);
        let last = m.cmp(next, pred::IUGE, turned, count);
        m.terminate(next, Term::CondBr(last, over, search));
        m.set_phi(turn, vec![(zero, entry), (turned, next)]);
        let ended = m.phi(over, i32t);
        m.set_phi(ended, vec![(turn, search), (none, next)]);
        m.terminate(over, Term::Br(join));
        let record = m.phi(join, i32t);
        m.set_phi(record, vec![(skipped, skip), (ended, over)]);
        let some = m.cmp(join, pred::NE, none, record);
        m.terminate(join, Term::CondBr(some, found, exit));
        // Kept by the barrier's argument, so that the blocks stay apart.
        let kept = m.bin(found, Bin::Add, record, one);
        m.call(found, barrier, vec![op_barrier, kept]);
        let (test, yes, no) = match again {
            Again::Same => (empty, exit, work),
            Again::Opposite => (m.cmp(found, pred::NE, zero, count), work, exit),
            Again::Other => (m.cmp(found, pred::EQ, count, seven), exit, work),
        };
        m.terminate(found, Term::CondBr(test, yes, no));
        m.call(work, barrier, vec![op_barrier, one]);
        m.terminate(work, Term::Br(exit));
        m.terminate(exit, Term::Ret);
        Searches { m, skip, search, join, found, work, exit }
    }

    fn sides(m: &Module, b: usize) -> Option<(V, usize, usize)> {
        match m.term(b) {
            Some(Term::CondBr(c, t, f)) => Some((c, t, f)),
            _ => None,
        }
    }

    #[test]
    fn a_count_asked_again_behind_a_record_goes_on_to_the_second_search() {
        for (again, first_asks_not_empty) in
            [(Again::Same, false), (Again::Opposite, false), (Again::Same, true), (Again::Opposite, true)]
        {
            let mut s = searches(again, u32::MAX);
            if first_asks_not_empty {
                // The first test as `count != 0`, its sides changed over; the second as it was.
                let (empty, skip, search) = sides(&s.m, 0).unwrap();
                let (count, _) = s.m.asks_for(empty, 0).unwrap();
                let zero = s.m.i32(0);
                let some = s.m.cmp(0, pred::NE, count, zero);
                s.m.blocks[0].term = Some(Term::CondBr(some, search, skip));
            }
            assert!(s.m.fold_count_test());
            let (c, t, f) = sides(&s.m, s.found).expect("the branch itself stays for `prune`");
            let taken = if s.m.int_k(c) == Some((1, 0)) { f } else { t };
            assert!(s.m.int_k(c).is_some(), "a known answer");
            assert_eq!(taken, s.work, "the table is not empty behind a record");
            // The way past the first search still meets it at the join.
            assert!(matches!(s.m.term(s.skip), Some(Term::Br(to)) if to == s.join));
            assert!(sides(&s.m, s.join).is_some_and(|(c, ..)| s.m.int_k(c).is_none()));
            assert!(!s.m.fold_count_test(), "nothing is left to answer");
        }
    }

    #[test]
    fn a_count_that_is_not_proven_is_asked_again() {
        // Another test, and a way past the search that can bring a record.
        for (again, skipped) in [(Again::Other, u32::MAX), (Again::Same, 3), (Again::Opposite, 0)] {
            let mut s = searches(again, skipped);
            assert!(!s.m.fold_count_test());
            assert!(sides(&s.m, s.found).is_some_and(|(c, ..)| s.m.int_k(c).is_none()));
        }
        // The same count behind the side without a record: the table may be empty there.
        let mut s = searches(Again::Other, u32::MAX);
        let (empty, ..) = sides(&s.m, 0).unwrap();
        let end = s.m.new_block();
        s.m.terminate(end, Term::Ret);
        s.m.blocks[s.exit].term = Some(Term::CondBr(empty, end, s.work));
        s.m.blocks[s.work].term = Some(Term::Br(end));
        assert!(!s.m.fold_count_test());
    }

    /// Beside the -1, the side of an empty table brings a record too: a lane behind the join may
    /// have come from there.
    #[test]
    fn a_record_from_the_side_of_an_empty_table_proves_nothing() {
        for again in [Again::Same, Again::Opposite] {
            let mut s = searches(again, u32::MAX);
            let [one, two] = [1, 2].map(|x| s.m.i32(x));
            let other = s.m.new_block();
            let gate = s.m.cmp(s.skip, pred::IULT, one, two);
            s.m.blocks[s.skip].term = Some(Term::CondBr(gate, s.join, other));
            s.m.terminate(other, Term::Br(s.join));
            let record = s.m.blocks[s.join].phis[0] as usize;
            let Op::Phi(incoming) = &mut s.m.insts[record].op else {
                unreachable!()
            };
            incoming.push((one, other));
            assert!(!s.m.fold_count_test());
            assert!(sides(&s.m, s.found).is_some_and(|(c, ..)| s.m.int_k(c).is_none()));
        }
    }

    /// A search that is also entered from the side of an empty table: its record says nothing.
    #[test]
    fn a_search_entered_from_elsewhere_proves_nothing() {
        for again in [Again::Same, Again::Opposite] {
            let mut s = searches(again, u32::MAX);
            let [zero, one, two] = [0, 1, 2].map(|x| s.m.i32(x));
            let gate = s.m.cmp(s.skip, pred::IULT, one, two);
            s.m.blocks[s.skip].term = Some(Term::CondBr(gate, s.join, s.search));
            let turn = s.m.blocks[s.search].phis[0] as usize;
            let Op::Phi(incoming) = &mut s.m.insts[turn].op else {
                unreachable!()
            };
            incoming.push((zero, s.skip));
            assert!(!s.m.fold_count_test());
            assert!(sides(&s.m, s.found).is_some_and(|(c, ..)| s.m.int_k(c).is_none()));
        }
    }

    /// Whether the second test is still a branch after every pass, for the program `hash` with
    /// the rule on or off.
    fn asked_after_all_passes(hash: u64, on: bool) -> bool {
        let mut s = searches(Again::Same, u32::MAX);
        let was = lower::FOLDS_COUNT_TEST_FOR_TEST.replace(Some(on));
        {
            let _hash = by_hash::enter_hash(hash);
            s.m.optimise(FOLD | FACTS | REUSE | DEAD);
        }
        lower::FOLDS_COUNT_TEST_FOR_TEST.set(was);
        sides(&s.m, s.found).is_some()
    }

    #[test]
    fn only_the_skinning_program_with_the_rule_on_loses_the_second_test() {
        assert!(!asked_after_all_passes(lower::SKINNING, true));
        // The other passes leave it, or the rule would not be needed.
        assert!(asked_after_all_passes(lower::SKINNING, false));
        assert!(asked_after_all_passes(lower::SKINNING ^ 1, true));
        assert!(asked_after_all_passes(0, true));
    }
}
