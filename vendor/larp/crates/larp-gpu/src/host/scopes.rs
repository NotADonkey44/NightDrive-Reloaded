//! The ExecuteCommandLists calls inside a submission's existing fence groups.

#[derive(Default)]
pub(super) struct Scopes {
    named: super::FastMap<usize, bool>,
    /// An earlier list in the current `ExecuteCommandLists` scope read ray
    /// reconstruction's shared guides (which NGX or a copy may promote from
    /// `COMMON` via legacy state rules), so a subsequent conversion's enhanced
    /// barrier on those guides must start a new `ExecuteCommandLists` call
    /// after implicit state decay returns them to `COMMON`.
    rr_guides: bool,
    cuts: Vec<usize>,
    unsorted: bool,
}

// A submit owns its scratch outright: nested submits take another value,
// and recycling never holds a borrow across queue submission or destruction.
thread_local! {
    static SCOPES_SCRATCH: std::cell::RefCell<Option<Scopes>> = const { std::cell::RefCell::new(None) };
}

/// Only retain small CPU metadata after a submission (never GPU objects).
const KEEP_NAMES: usize = 4096;
const KEEP_CUTS: usize = 256;

pub(super) struct ScopesLease(Scopes);

impl std::ops::Deref for ScopesLease {
    type Target = Scopes;
    fn deref(&self) -> &Scopes { &self.0 }
}

impl std::ops::DerefMut for ScopesLease {
    fn deref_mut(&mut self) -> &mut Scopes { &mut self.0 }
}

impl Drop for ScopesLease {
    fn drop(&mut self) {
        let mut scopes = std::mem::take(&mut self.0);
        if scopes.named.capacity() > KEEP_NAMES {
            scopes.named = Default::default();
        } else {
            scopes.named.clear();
        }
        if scopes.cuts.capacity() > KEEP_CUTS {
            scopes.cuts = Vec::new();
        } else {
            scopes.cuts.clear();
        }
        scopes.rr_guides = false;
        scopes.unsorted = false;
        let _ = SCOPES_SCRATCH.try_with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() && slot.is_none() {
                *slot = Some(scopes);
            }
        });
    }
}

impl Scopes {
    pub(super) fn cached() -> ScopesLease {
        ScopesLease(SCOPES_SCRATCH.try_with(|slot| {
            slot.try_borrow_mut().ok().and_then(|mut slot| slot.take())
        }).ok().flatten().unwrap_or_default())
    }

    fn cut(&mut self, at: usize) {
        self.unsorted |= self.cuts.last().is_some_and(|&last| last > at);
        self.cuts.push(at);
    }

    pub(super) fn end(&mut self) {
        self.named.clear();
        self.rr_guides = false;
    }

    #[cfg(test)]
    pub(super) fn title(
        &mut self,
        first: usize,
        named: impl IntoIterator<Item = (usize, [bool; 2]), IntoIter: Clone>,
    ) {
        self.title_with_rr(first, named, false, false);
    }

    /// As [`Scopes::title`], for a list that may record an inline ray
    /// reconstruction conversion (`rr_inline`) or consume ray reconstruction's
    /// shared guides (`rr_used`, whether converted inline or in a prelude).
    pub(super) fn title_with_rr(
        &mut self,
        first: usize,
        named: impl IntoIterator<Item = (usize, [bool; 2]), IntoIter: Clone>,
        rr_inline: bool,
        rr_used: bool,
    ) {
        let uses = named
            .into_iter()
            .map(|(copy, [before, after])| (copy, before, after));
        if rr_inline && self.rr_guides {
            self.cut(first);
            self.named.clear();
            self.rr_guides = false;
            let _ = crate::barriers::scope_cut(&mut self.named, uses);
        } else if crate::barriers::scope_cut(&mut self.named, uses) {
            self.cut(first);
            self.rr_guides = false;
        }
        if rr_used {
            self.rr_guides = true;
        }
    }

    /// The list about to be pushed at `at` runs in an `ExecuteCommandLists`
    /// call of its own: a fed heap got a buffer on another element grid while
    /// it was recorded, which its narrowed barriers may lack
    /// (`crate::barriers::grid_made_since`). Behind its own
    /// [`Scopes::title_with_rr`], whose cut, if any, is at or before `at`.
    pub(super) fn alone(&mut self, at: usize) {
        if self.cuts.last() != Some(&at) {
            self.cut(at);
        }
        self.cut(at + 1);
        // The next list begins a scope that holds nothing yet.
        self.named.clear();
        self.rr_guides = false;
    }

    pub(super) fn copyback<T>(
        &mut self,
        lists: &mut Vec<T>,
        list: T,
        sources: &[(usize, bool, bool)],
    ) {
        if crate::barriers::scope_cut(&mut self.named, sources.iter().copied()) {
            self.cut(lists.len());
            self.rr_guides = false;
        }
        lists.push(list);
    }

    /// Ray reconstruction's conversion `list` ahead of a title list, which
    /// reads `sources`: as [`Scopes::copyback`], cut from lists that leave
    /// one of them without a sync, and cut from any earlier list in this
    /// scope that consumed the shared guides so their legacy read state decays
    /// back to `COMMON` before the enhanced barrier. The title list behind it
    /// is cut from it by [`Scopes::title_with_rr`] where that takes one of
    /// them without a sync.
    pub(super) fn rr_prelude<T>(
        &mut self,
        lists: &mut Vec<T>,
        list: T,
        sources: &[(usize, bool, bool)],
    ) {
        if self.rr_guides {
            self.cut(lists.len());
            self.named.clear();
            self.rr_guides = false;
            let _ = crate::barriers::scope_cut(&mut self.named, sources.iter().copied());
            lists.push(list);
            return;
        }
        self.copyback(lists, list, sources);
    }

    pub(super) fn execute<T>(&self, lists: &[T], base: usize, mut call: impl FnMut(&[T])) {
        let mut from = 0;
        // Skip preceding fence groups in long, monotonic cut streams.
        // An unexpected out-of-order cut keeps the original walk.
        let start = if !self.unsorted && self.cuts.len() > 16 {
            self.cuts.partition_point(|&cut| cut <= base)
        } else { 0 };
        for &cut in &self.cuts[start..] {
            let at = cut.saturating_sub(base).min(lists.len());
            if at > from {
                call(&lists[from..at]);
                from = at;
                if from == lists.len() { return; }
            }
        }
        if from < lists.len() {
            call(&lists[from..]);
        }
    }
}

pub(super) fn fence_groups<T, E>(
    lists: &[T],
    ends: &[usize],
    mut send: impl FnMut(&[T], usize, bool) -> Result<u64, E>,
) -> Result<(Vec<u64>, u64), E> {
    let mut marks = Vec::with_capacity(ends.len());
    let mut start = 0;
    for &end in ends {
        marks.push(send(&lists[start..end], start, false)?);
        start = end;
    }
    Ok((marks, send(&lists[start..], start, true)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    enum Event {
        Execute(Vec<&'static str>),
        Signal(u64),
    }

    #[test]
    fn scratch_reuses_small_storage_and_resets_nested_or_unwound_scopes() {
        // Tests run on their own thread, but explicitly start with an empty slot.
        SCOPES_SCRATCH.with(|slot| { slot.borrow_mut().take(); });
        {
            let mut outer = Scopes::cached();
            outer.title_with_rr(0, [(7, [false, true])], false, true);
            outer.cut(3);
            let mut inner = Scopes::cached();
            assert!(inner.named.is_empty());
            inner.title(0, [(9, [false; 2])]);
            inner.cut(5);
            drop(inner);
            assert_eq!(outer.named.get(&7), Some(&true));
            assert_eq!(outer.cuts, [3]);
        }
        let retained = SCOPES_SCRATCH.with(|slot| {
            let slot = slot.borrow();
            let cached = slot.as_ref().unwrap();
            (cached.named.capacity(), cached.cuts.capacity())
        });
        assert!(retained.0 > 0 && retained.1 > 0);
        let unwind = std::panic::catch_unwind(|| {
            let mut scopes = Scopes::cached();
            assert_eq!((scopes.named.capacity(), scopes.cuts.capacity()), retained);
            assert!(scopes.named.is_empty() && scopes.cuts.is_empty() && !scopes.rr_guides);
            scopes.title_with_rr(0, [(9, [false, true])], false, true);
            scopes.cut(5);
            scopes.cut(2);
            panic!("test unwind");
        });
        assert!(unwind.is_err());
        let scopes = Scopes::cached();
        assert!(scopes.named.is_empty() && scopes.cuts.is_empty());
        assert!(!scopes.rr_guides && !scopes.unsorted);
    }

    #[test]
    fn scratch_discards_oversized_storage() {
        SCOPES_SCRATCH.with(|slot| { slot.borrow_mut().take(); });
        let mut scopes = Scopes::cached();
        scopes.named.reserve(KEEP_NAMES + 1);
        scopes.cuts.reserve(KEEP_CUTS + 1);
        drop(scopes);
        let scopes = Scopes::cached();
        assert_eq!((scopes.named.capacity(), scopes.cuts.capacity()), (0, 0));
    }

    #[test]
    fn cut_walk_matches_original_for_sorted_and_unsorted_groups() {
        let lists: Vec<_> = (0..256).collect();
        for count in [0, 1, 8, 16, 17, 64, 256] {
            for unordered in [false, true] {
                let mut scopes = Scopes::default();
                for i in 0..count {
                    scopes.cut(if unordered { (i * 97) % 512 } else { i / 2 * 3 });
                }
                for base in [0, 1, 17, 64, 255, 512, usize::MAX] {
                    for size in [0, 1, 5, 16, 64, 256] {
                        let group = &lists[..size];
                        let mut expected = Vec::new();
                        let mut from = 0;
                        for &cut in &scopes.cuts {
                            let at = cut.saturating_sub(base).min(group.len());
                            if at > from {
                                expected.push(&group[from..at]);
                                from = at;
                            }
                        }
                        if from < group.len() { expected.push(&group[from..]); }
                        let mut actual = Vec::new();
                        scopes.execute(group, base, |call| actual.push((call[0], call.len())));
                        assert_eq!(actual, expected.iter().map(|call| (call[0], call.len())).collect::<Vec<_>>(), "{count} {unordered} {base} {size}");
                    }
                }
            }
        }
    }

    fn submit(
        scopes: &Scopes,
        lists: &[&'static str],
        ends: &[usize],
    ) -> (Vec<Event>, Vec<u64>, u64) {
        let mut events = Vec::new();
        let mut fence = 40;
        let (marks, last) = fence_groups(lists, ends, |group, base, _last| {
            scopes.execute(group, base, |call| {
                events.push(Event::Execute(call.to_vec()))
            });
            fence += 1;
            events.push(Event::Signal(fence));
            Ok::<_, std::convert::Infallible>(fence)
        })
        .unwrap();
        (events, marks, last)
    }

    #[test]
    fn barriers_cut_a_shader_read_without_a_barrier_before_sync_none() {
        use Event::*;
        let mut scopes = Scopes::default();
        // Only the keys from HostList::uses; no title barrier in the first list.
        scopes.title(0, [(7, [false; 2])]);
        scopes.title(1, [(7, [true, false])]);
        assert_eq!(
            submit(&scopes, &["shader read", "from undefined"], &[]),
            (
                vec![
                    Execute(vec!["shader read"]),
                    Execute(vec!["from undefined"]),
                    Signal(41)
                ],
                vec![],
                41,
            )
        );
    }

    #[test]
    fn a_list_recorded_across_a_new_grid_buffer_runs_alone() {
        use Event::*;
        let lists = ["before", "across", "after", "last"];
        let mut scopes = Scopes::default();
        scopes.title(0, [(7, [false; 2])]);
        scopes.title(1, [(7, [false; 2])]);
        scopes.alone(1);
        // What the list named ends with its scope: 7 from nothing cuts no more.
        scopes.title(2, [(7, [true, false])]);
        scopes.title(3, [(8, [false; 2])]);
        assert_eq!(
            submit(&scopes, &lists, &[]).0,
            [
                Execute(vec!["before"]),
                Execute(vec!["across"]),
                Execute(vec!["after", "last"]),
                Signal(41)
            ]
        );
        // The fence groups stay as they are: no signal more, none moved.
        assert_eq!(
            submit(&scopes, &lists, &[2]),
            (
                vec![
                    Execute(vec!["before"]),
                    Execute(vec!["across"]),
                    Signal(41),
                    Execute(vec!["after", "last"]),
                    Signal(42)
                ],
                vec![41],
                42,
            )
        );
        // A list cut from the ones ahead by its own barrier gets one call, not an empty one.
        let mut scopes = Scopes::default();
        scopes.title(0, [(7, [false; 2])]);
        scopes.title(1, [(7, [true, false])]);
        scopes.alone(1);
        scopes.alone(2);
        assert_eq!(
            submit(&scopes, &lists, &[]).0,
            [
                Execute(vec!["before"]),
                Execute(vec!["across"]),
                Execute(vec!["after"]),
                Execute(vec!["last"]),
                Signal(41)
            ]
        );
    }

    #[test]
    fn barriers_do_not_split_work_for_an_access_before_a_group_fence() {
        use Event::*;
        let mut scopes = Scopes::default();
        scopes.title(0, [(7, [false; 2])]);
        scopes.end();
        scopes.title(1, [(8, [false; 2])]);
        scopes.title(2, [(7, [true, false])]);
        assert_eq!(
            submit(&scopes, &["read", "unrelated", "from undefined"], &[1]),
            (
                vec![
                    Execute(vec!["read"]),
                    Signal(41),
                    Execute(vec!["unrelated", "from undefined"]),
                    Signal(42)
                ],
                vec![41],
                42,
            )
        );
    }

    #[test]
    fn barriers_cut_around_a_conversion_where_a_list_discards_its_source() {
        use Event::*;
        let submitted = |before: [bool; 2], after: [bool; 2]| {
            let mut scopes = Scopes::default();
            let mut lists = vec!["draws"];
            scopes.title(0, [(7, before)]);
            scopes.rr_prelude(&mut lists, "conversion", &[(7, false, false)]);
            let start = lists.len();
            lists.extend(["fills", "dispatch"]);
            scopes.title(start, [(7, after)]);
            submit(&scopes, &lists, &[]).0
        };
        assert_eq!(
            submitted([false; 2], [false; 2]),
            [
                Execute(vec!["draws", "conversion", "fills", "dispatch"]),
                Signal(41)
            ]
        );
        // The dispatch's list discards the target: the fills stay with it.
        assert_eq!(
            submitted([false; 2], [true, false]),
            [
                Execute(vec!["draws", "conversion"]),
                Execute(vec!["fills", "dispatch"]),
                Signal(41)
            ]
        );
        // The list ahead leaves the target without a sync.
        assert_eq!(
            submitted([false, true], [false; 2]),
            [
                Execute(vec!["draws"]),
                Execute(vec!["conversion", "fills", "dispatch"]),
                Signal(41)
            ]
        );
    }

    #[test]
    fn barriers_cut_between_two_rr_conversions_in_one_submission() {
        use Event::*;
        // Prelude + prelude: cut right before the second prelude so the shared
        // guides decay from legacy read state back to COMMON.
        let mut scopes = Scopes::default();
        let mut lists = vec!["draws_a"];
        scopes.title(0, [(7, [false; 2])]);
        scopes.rr_prelude(&mut lists, "conv_1", &[(7, false, false)]);
        let start = lists.len();
        lists.push("dispatch_1");
        scopes.title_with_rr(start, [], false, true);
        let between = lists.len();
        lists.push("between");
        scopes.title(between, [(8, [false; 2])]);
        scopes.rr_prelude(&mut lists, "conv_2", &[]);
        let start2 = lists.len();
        lists.push("dispatch_2");
        scopes.title_with_rr(start2, [], false, true);
        assert_eq!(
            submit(&scopes, &lists, &[]).0,
            [
                Execute(vec!["draws_a", "conv_1", "dispatch_1", "between"]),
                Execute(vec!["conv_2", "dispatch_2"]),
                Signal(41)
            ]
        );

        // Inline + inline: cut right before the second inline conversion.
        let mut scopes = Scopes::default();
        let lists = vec!["inline_1", "between", "inline_2"];
        scopes.title_with_rr(0, [], true, true);
        scopes.title(1, []);
        scopes.title_with_rr(2, [], true, true);
        assert_eq!(
            submit(&scopes, &lists, &[]).0,
            [
                Execute(vec!["inline_1", "between"]),
                Execute(vec!["inline_2"]),
                Signal(41)
            ]
        );

        // A single RR dispatch produces zero extra cuts.
        let mut scopes = Scopes::default();
        let mut lists = vec!["draws"];
        scopes.title(0, [(7, [false; 2])]);
        scopes.rr_prelude(&mut lists, "conv", &[(7, false, false)]);
        let start = lists.len();
        lists.push("dispatch");
        scopes.title_with_rr(start, [], false, true);
        assert_eq!(
            submit(&scopes, &lists, &[]).0,
            [
                Execute(vec!["draws", "conv", "dispatch"]),
                Signal(41)
            ]
        );
    }

    #[test]
    fn barriers_cut_generated_copyback_after_discard_without_moving_fence_marks() {
        use Event::*;
        let mut lists = vec!["value write", "prelude", "discard"];
        let mut scopes = Scopes::default();
        scopes.title(1, [(7, [false, true])]);
        scopes.copyback(&mut lists, "readback", &[(7, true, true)]);
        // The late value write is marked immediately. Neither the cut before
        // the copy nor its return to UNDEFINED adds a signal of its own.
        assert_eq!(
            submit(&scopes, &lists, &[1]),
            (
                vec![
                    Execute(vec!["value write"]),
                    Signal(41),
                    Execute(vec!["prelude", "discard"]),
                    Execute(vec!["readback"]),
                    Signal(42)
                ],
                vec![41],
                42,
            )
        );
        // Synchronous, untimed: only the fence at the end of the submission.
        assert_eq!(
            submit(&scopes, &lists, &[]),
            (
                vec![
                    Execute(vec!["value write", "prelude", "discard"]),
                    Execute(vec!["readback"]),
                    Signal(41)
                ],
                vec![],
                41,
            )
        );
    }
}
