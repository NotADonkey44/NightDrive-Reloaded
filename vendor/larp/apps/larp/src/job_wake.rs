//! A repair in the title's job worker: it no longer goes to sleep past a job
//! of the pool it helps.
//!
//! The title's workers belong to pools, and the workers of one pool help
//! another. A worker with nothing to do looks into the pool it helps, then
//! marks itself asleep, then looks into its own pool once more, and waits for
//! its event. A thread that gives a pool a job wakes only workers that are
//! marked asleep; it takes the others to be at work. The second look into the
//! own pool is there for that reason: a job that came before the mark woke
//! nobody, and that look finds it.
//!
//! The look into the helped pool comes before the mark and has no second one.
//! A job given to that pool between the worker's look and its mark finds the
//! worker marked awake. Nobody is woken for it, and the worker goes to sleep:
//! the job waits until a worker of its own pool is free, or until the wake-up
//! for a later job.
//!
//! [`install`] puts the mark in front of both looks, in the same bytes
//! (`larp_game::hooks::JobWake`). A job the worker then finds in the helped
//! pool goes the way of one found by the second look into its own: the mark
//! says awake again and the job runs.
//!
//! The stale-job guard (`crate::stale_job`) is in another function, the one
//! that runs a job on its object, and the two do not meet.
//!
//! After the same repair in PengVIn (`job_workers.rs`, GPL-3.0-or-later).

const SWITCH: &str = "LARP_JOB_WAKE_REPAIR";

/// Places the repair in the image at `base`.
///
/// # Safety
/// The image of the build with this hash is mapped at `base`, stays so, and
/// no title thread runs yet.
pub(crate) unsafe fn install(hash: &str, base: usize) {
    const WITHOUT: &str = "a worker of the title may sleep while a job waits in the pool it helps";
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("job wake: the title's worker stays as it is ({SWITCH})");
        return;
    }
    let Some(site) = larp_game::hooks::hooks(hash).and_then(|h| h.job_wake) else {
        tracing::debug!("job wake: no such place known in this build: {WITHOUT}");
        return;
    };
    // SAFETY: by contract, code of the image that nothing runs yet; `patch`
    // compares it with the table's bytes before it writes, and the new bytes
    // are whole instructions of the same length.
    match unsafe { larp_loader::patch(base + site.rva, &site.old, &site.new) } {
        Ok(()) => tracing::debug!(
            "hook: a job worker marks itself asleep before it looks into the pool it helps (title+{:#x})",
            site.rva
        ),
        Err(e) => tracing::warn!("job wake: the title's code at title+{:#x} is left as it is: {e}: {WITHOUT}", site.rva),
    }
}

#[cfg(test)]
mod tests {
    use larp_game::hooks::JobWake;

    fn site() -> JobWake {
        larp_game::hooks::hooks(larp_game::KNOWN_BUILDS[0].blake3).unwrap().job_wake.unwrap()
    }

    /// What the worker does on its way to sleep, each one access to memory
    /// other threads share.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Step {
        /// `mov rcx, [rdi+30h]; test rcx, rcx; je; call take; test rax, rax; jne`.
        LookIntoHelped,
        /// `xor eax, eax; xchg [rsi+10h], eax`.
        MarkAsleep,
        /// `mov rcx, rdi; call take; test rax, rax; je`.
        LookIntoOwn,
    }

    const HELPED_POOL: [u8; 4] = [0x48, 0x8B, 0x4F, 0x30];
    const MARK: [u8; 5] = [0x31, 0xC0, 0x87, 0x46, 0x10];
    const OWN_POOL: [u8; 3] = [0x48, 0x89, 0xF9];
    /// `mov rbx, rax; mov dword [rsi+10h], 1`: a job found after the mark.
    const AWAKE_AGAIN: [u8; 10] = [0x48, 0x89, 0xC3, 0xC7, 0x46, 0x10, 0x01, 0x00, 0x00, 0x00];

    fn at(code: &[u8], what: &[u8]) -> usize {
        let mut found = code.windows(what.len()).enumerate().filter(|(_, w)| *w == what).map(|(i, _)| i);
        let first = found.next().unwrap_or_else(|| panic!("{what:02X?} is not in the code"));
        assert_eq!(found.next(), None, "{what:02X?} is in the code twice");
        first
    }

    /// The three steps in the order `code` has them.
    fn order(code: &[u8]) -> [Step; 3] {
        let mut steps = [
            (at(code, &HELPED_POOL), Step::LookIntoHelped),
            (at(code, &MARK), Step::MarkAsleep),
            (at(code, &OWN_POOL), Step::LookIntoOwn),
        ];
        steps.sort_by_key(|&(at, _)| at);
        steps.map(|(_, step)| step)
    }

    /// Where the direct call or the long conditional jump whose displacement
    /// ends at `end` goes, as an offset in the image.
    fn target(site: &JobWake, code: &[u8], end: usize) -> usize {
        let away = i32::from_le_bytes(code[end - 4..end].try_into().unwrap());
        (site.rva + end).wrapping_add_signed(away as isize)
    }

    /// The title's code is what the module says of it: the look into the
    /// helped pool, the mark, the look into the own pool, and a job found by
    /// that last look marks the worker awake.
    #[test]
    fn the_titles_worker_marks_itself_asleep_after_its_look_into_the_helped_pool() {
        let s = site();
        assert_eq!(order(&s.old), [Step::LookIntoHelped, Step::MarkAsleep, Step::LookIntoOwn]);
        // Both looks call the same function.
        let helped = at(&s.old, &HELPED_POOL);
        assert_eq!(s.old[helped + 4..helped + 9], [0x48, 0x85, 0xC9, 0x74, 0x0E]);
        assert_eq!(s.old[helped + 9], 0xE8);
        assert_eq!(target(&s, &s.old, helped + 14), s.take);
        let own = at(&s.old, &OWN_POOL);
        assert_eq!(s.old[own + 3], 0xE8);
        assert_eq!(target(&s, &s.old, own + 8), s.take);
        // No pool to help: on to the mark.
        assert_eq!(helped + 9 + 0x0E, at(&s.old, &MARK));
        // A job in the own pool: awake again, at the end of the code. None:
        // past that, to the wait.
        assert_eq!(s.old[own + 8..own + 13], [0x48, 0x85, 0xC0, 0x74, 0x0F]);
        assert_eq!(at(&s.old, &AWAKE_AGAIN), own + 13);
        assert_eq!(own + 13 + AWAKE_AGAIN.len(), s.old.len());
        assert_eq!(own + 13 + 0x0F, s.old.len() + 5);
    }

    /// The repair has the same instructions with the mark first; the call
    /// still goes to the take, and a job of the helped pool goes where a job
    /// of the own pool found after the mark goes.
    #[test]
    fn the_repair_moves_the_mark_in_front_and_changes_nothing_else() {
        let s = site();
        assert_eq!(order(&s.new), [Step::MarkAsleep, Step::LookIntoHelped, Step::LookIntoOwn]);
        let (mark, helped, own) = (at(&s.old, &MARK), at(&s.old, &HELPED_POOL), at(&s.old, &OWN_POOL));
        assert_eq!((helped, mark, own), (0, 23, 28));
        // The mark, then the look into the helped pool up to its call's end.
        assert_eq!(s.new[..5], s.old[mark..mark + 5]);
        assert_eq!(s.new[5..14], s.old[..9]);
        assert_eq!(s.new[14], 0xE8);
        assert_eq!(target(&s, &s.new, 19), s.take);
        assert_eq!(s.new[19..22], s.old[14..17]);
        // No pool to help: on to the look into the own pool.
        assert_eq!(5 + 9 + 0x0E, own);
        // A job from the helped pool: to where the mark is set back.
        assert_eq!(s.new[22..24], [0x0F, 0x85]);
        assert_eq!(target(&s, &s.new, 28) - s.rva, at(&s.new, &AWAKE_AGAIN));
        // From the look into the own pool on, byte for byte the title's.
        assert_eq!(s.new[own..], s.old[own..]);
    }

    /// The stale-job guard's code and this one are apart.
    #[test]
    fn the_repair_and_the_stale_job_guard_do_not_meet() {
        let s = site();
        let lock = larp_game::hooks::hooks(larp_game::KNOWN_BUILDS[0].blake3).unwrap().job_lock.unwrap();
        let (a, b) = (s.rva..s.rva + s.old.len(), lock.rva..lock.rva + lock.code.len());
        assert!(a.end <= b.start || b.end <= a.start, "{a:x?} and {b:x?}");
        assert!(!a.contains(&lock.lock) && !a.contains(&s.take));
    }

    /// The memory the worker and a giver of jobs share.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    struct Shared {
        /// A job is in the helped pool.
        job: bool,
        /// The worker's mark says awake.
        awake: bool,
        /// The worker's event is set.
        event: bool,
    }

    /// How a run of the worker's `steps` against one giver ended.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum End {
        /// The worker took the job, or was woken for it.
        Served,
        /// The worker sleeps, the job is in the pool, and nobody was woken.
        Missed,
    }

    /// The giver, one access at a time: the job goes into the helped pool;
    /// the worker's mark is read and, if it says asleep, set to awake; then
    /// the worker's event is set.
    fn give(shared: &mut Shared, done: usize) -> usize {
        match done {
            0 => shared.job = true,
            1 if shared.awake => return 3,
            1 => shared.awake = true,
            _ => shared.event = true,
        }
        done + 1
    }

    /// Every way the giver's accesses can fall between the worker's `steps`,
    /// with the worker awake and the pools empty at the start: the ends they
    /// lead to. `given` is how far the giver has come, `next` the worker's
    /// next step.
    fn ends(steps: [Step; 3], shared: Shared, given: usize, next: usize, out: &mut Vec<End>) {
        if given < 3 {
            let mut after = shared;
            let given = give(&mut after, given);
            ends(steps, after, given, next, out);
        }
        let Some(&step) = steps.get(next) else {
            // The wait: it ends at once with the event set. With the giver
            // not done yet, its remaining accesses come first in another
            // branch; here it has had its say.
            if given >= 3 {
                out.push(if shared.event || !shared.job { End::Served } else { End::Missed });
            }
            return;
        };
        let mut after = shared;
        match step {
            Step::LookIntoHelped if shared.job => {
                // The job runs, with the mark at awake. What the giver still
                // does changes nothing for this job.
                out.push(End::Served);
                return;
            }
            Step::LookIntoHelped | Step::LookIntoOwn => {}
            Step::MarkAsleep => after.awake = false,
        }
        ends(steps, after, given, next + 1, out);
    }

    fn all_ends(code: &[u8]) -> Vec<End> {
        let mut out = Vec::new();
        ends(order(code), Shared { job: false, awake: true, event: false }, 0, 0, &mut out);
        assert!(out.contains(&End::Served), "no run at all served the job");
        out
    }

    /// In the title's order one placing of the giver's accesses leaves the
    /// job in the pool with the worker asleep and nobody woken: the job
    /// comes after the look and the mark is read before it says asleep. With
    /// the mark first there is none.
    #[test]
    fn only_the_titles_order_can_sleep_past_a_job_of_the_helped_pool() {
        let s = site();
        assert!(all_ends(&s.old).contains(&End::Missed));
        assert!(!all_ends(&s.new).contains(&End::Missed), "{:?}", all_ends(&s.new));
    }
}
