//! How far behind the title's streaming queues are, for the rule that
//! follows it (`crate::stream_speed`): the reads submitted to the real-time
//! queues and not finished, and how long ago the oldest of them was
//! submitted. What a queue adds for it is one time per Submit, and only
//! once [`watch`] was called; the reads themselves carry nothing more. The
//! scheduler's lock guards all of it.

use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The class of the title's streaming queues, real-time: what the world
/// near the player is read through, textures' levels included.
const STREAMING: usize = super::PRIORITY_CLASSES - 1;

static WATCHED: OnceLock<()> = OnceLock::new();

/// Has the streaming queues made from now on keep what [`backlog`] tells.
/// Call before the title makes its queues.
pub(crate) fn watch() {
    let _ = WATCHED.set(());
}

/// The streaming queues at one moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Backlog {
    /// Reads submitted and not finished, those the workers run among them.
    pub reads: usize,
    /// The threads that run the reads of every queue.
    pub workers: usize,
    /// How long ago the oldest of the reads was submitted; none without one.
    pub oldest: Duration,
}

/// The streaming queues now; `None` while the title has made none, or none
/// since [`watch`].
pub(crate) fn backlog() -> Option<Backlog> {
    let scheduler = super::SCHEDULER.get()?.as_ref()?;
    let workers = scheduler.workers_started.load(super::Ordering::Acquire);
    let lanes = scheduler.lock();
    lanes.backlog(workers, Instant::now())
}

/// The submissions of one queue whose reads are not all finished, by the
/// sequence number each began with, the oldest first.
#[derive(Default)]
pub(super) struct Submissions(VecDeque<Submission>);

struct Submission {
    first: u64,
    at: Instant,
    remaining: usize,
}

impl Submissions {
    /// What a new queue of `class` keeps.
    pub(super) fn of(class: usize) -> Option<Submissions> {
        (class == STREAMING && WATCHED.get().is_some()).then(Submissions::default)
    }

    /// One time for a submission that contains at least one read. Completed
    /// submissions are removed independently of older, slower reads.
    pub(super) fn add(&mut self, seq: u64, now: Instant, reads: usize) {
        if reads != 0 {
            self.0.push_back(Submission { first: seq, at: now, remaining: reads });
        }
    }

    fn index(&self, seq: u64) -> Option<usize> {
        self.0.partition_point(|s| s.first <= seq).checked_sub(1)
    }

    /// The timestamp of an unfinished read.
    fn at(&self, seq: u64) -> Option<Instant> {
        self.0.get(self.index(seq)?).map(|s| s.at)
    }

    /// A submitted read leaves the lane, by completion or cancellation.
    /// Only actual unfinished reads may be passed here.
    pub(super) fn finish(&mut self, seq: u64) {
        if let Some(i) = self.index(seq) {
            let item = &mut self.0[i];
            item.remaining -= 1;
            if item.remaining == 0 {
                self.0.remove(i);
            }
        }
    }
}

impl super::Lane {
    /// The first read in submission order that has not finished.
    pub(super) fn oldest_read(&self) -> Option<u64> {
        // (a queue's reads start in order, so a running one is before any that waits)
        self.running.first().or_else(|| self.reads.front().map(|read| read.0))
    }
}

impl super::Lanes {
    fn backlog(&self, workers: usize, now: Instant) -> Option<Backlog> {
        let mut told: Option<Backlog> = None;
        for lane in self.lanes.values() {
            let Some(submissions) = &lane.submissions else { continue };
            let told = told.get_or_insert(Backlog { reads: 0, workers, oldest: Duration::ZERO });
            told.reads += lane.reads.len() + lane.running.len();
            if let Some(at) = lane.oldest_read().and_then(|seq| submissions.at(seq)) {
                told.oldest = told.oldest.max(now.saturating_duration_since(at));
            }
        }
        told
    }
}

#[cfg(test)]
mod tests {
    use super::super::queue_tests::{push_read, test_lanes};
    use super::super::{Lane, Lanes, STAGING};
    use super::*;

    const REALTIME: i8 = 2;

    fn told(lanes: &Lanes) -> (usize, Duration) {
        let told = lanes.backlog(4, Instant::now() + Duration::from_secs(60)).expect("a streaming queue");
        assert_eq!(told.workers, 4);
        (told.reads, told.oldest)
    }

    #[test]
    fn a_read_is_as_old_as_the_submission_it_came_with() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut s = Submissions::default();
        assert_eq!(s.at(0), None);
        s.add(10, at(1), 2);
        s.add(14, at(2), 1);
        s.add(20, at(3), 2);
        s.add(25, at(4), 0);
        assert_eq!([9, 10, 13, 14, 20, 21].map(|seq| s.at(seq)), [None, Some(at(1)), Some(at(1)), Some(at(2)), Some(at(3)), Some(at(3))]);
        // A later submission finishes first; the oldest and newest are unchanged.
        s.finish(14);
        assert_eq!((s.0.len(), s.at(10), s.at(20)), (2, Some(at(1)), Some(at(3))));
        s.finish(13);
        assert_eq!(s.at(10), Some(at(1)));
        s.finish(10);
        assert_eq!((s.0.len(), s.at(20)), (1, Some(at(3))));
        s.finish(21);
        s.finish(20);
        assert!(s.0.is_empty());
    }

    #[test]
    fn waiting_and_running_reads_of_the_streaming_queues_count_and_others_do_not() {
        watch();
        let mut lanes = test_lanes(STAGING);
        assert_eq!(lanes.backlog(4, Instant::now()), None, "no queue, nothing known");
        lanes.lanes.insert(1, Lane::new(1, 16));
        push_read(&mut lanes, 1, 16);
        assert_eq!(lanes.backlog(4, Instant::now()), None, "a queue of another class is not the streaming's");
        for id in [2, 3] {
            lanes.lanes.insert(id, Lane::new(REALTIME, 16));
        }
        assert_eq!(told(&lanes), (0, Duration::ZERO), "nothing in flight has no age");
        push_read(&mut lanes, 2, 16);
        push_read(&mut lanes, 3, 16);
        push_read(&mut lanes, 3, 16);
        assert_eq!(told(&lanes).0, 3);
        let oldest = lanes.lanes[&2].submissions.as_ref().unwrap().at(1).expect("its submission");
        let look = Instant::now() + Duration::from_secs(60);
        assert_eq!(lanes.backlog(4, look).unwrap().oldest, look - oldest);

        // Started reads are in flight until they finish, and keep their age.
        let mut running = Vec::new();
        while let Some(job) = lanes.start() {
            running.push(job);
        }
        assert_eq!(lanes.backlog(4, look), Some(Backlog { reads: 3, workers: 4, oldest: look - oldest }));
        let first = running.iter().position(|job| job.lane == 2).unwrap();
        lanes.finish(&running.swap_remove(first), Ok(()));
        let later = lanes.lanes[&3].submissions.as_ref().unwrap().at(2).expect("its submission");
        assert_eq!(lanes.backlog(4, look), Some(Backlog { reads: 2, workers: 4, oldest: look - later }));
        for job in running {
            lanes.finish(&job, Ok(()));
        }
        assert_eq!(told(&lanes), (0, Duration::ZERO));
    }

    #[test]
    fn later_completions_are_discarded_while_the_oldest_is_still_running() {
        watch();
        let mut lanes = test_lanes(STAGING);
        lanes.lanes.insert(1, Lane::new(REALTIME, 16));
        push_read(&mut lanes, 1, 16);
        let oldest = lanes.start().expect("old read runs");
        let at = lanes.lanes[&1].submissions.as_ref().unwrap().at(oldest.seq).unwrap();
        for _ in 0..200 {
            push_read(&mut lanes, 1, 16);
            let job = lanes.start().expect("later read runs");
            lanes.finish(&job, Ok(()));
            let kept = lanes.lanes[&1].submissions.as_ref().unwrap();
            assert_eq!(kept.0.len(), 1);
            assert_eq!(kept.at(oldest.seq), Some(at));
            assert_eq!(lanes.backlog(4, at).unwrap().reads, 1);
        }
        lanes.finish(&oldest, Ok(()));
        assert!(lanes.lanes[&1].submissions.as_ref().unwrap().0.is_empty());
    }

    #[test]
    fn cancelled_waiting_reads_and_failed_running_read_leave_no_timestamps() {
        watch();
        let mut lanes = test_lanes(STAGING);
        lanes.lanes.insert(1, Lane::new(REALTIME, 16));
        push_read(&mut lanes, 1, 16);
        let running = lanes.start().expect("a running read");
        let at = lanes.lanes[&1].submissions.as_ref().unwrap().at(running.seq).unwrap();
        push_read(&mut lanes, 1, 16);
        push_read(&mut lanes, 1, 16);
        let lane = lanes.lanes.get_mut(&1).unwrap();
        // The same retirement as close_lane's queued-read drain.
        for (seq, ..) in lane.reads.drain(..) {
            lane.submissions.as_mut().unwrap().finish(seq);
        }
        let kept = lane.submissions.as_ref().unwrap();
        assert_eq!((kept.0.len(), kept.at(running.seq)), (1, Some(at)));
        let told = lanes.backlog(4, at).unwrap();
        assert_eq!((told.reads, told.oldest), (1, Duration::ZERO));
        lanes.finish(&running, Err(-1));
        assert!(lanes.lanes[&1].submissions.as_ref().unwrap().0.is_empty());
    }

    #[test]
    fn a_queue_that_never_empties_keeps_only_submissions_in_flight() {
        watch();
        let mut lanes = test_lanes(STAGING);
        lanes.lanes.insert(1, Lane::new(REALTIME, 16));
        push_read(&mut lanes, 1, 16);
        for _ in 0..200 {
            push_read(&mut lanes, 1, 16);
            let job = lanes.start().expect("a submitted read");
            lanes.finish(&job, Ok(()));
            assert_eq!(lanes.lanes[&1].reads.len(), 1);
            let kept = lanes.lanes[&1].submissions.as_ref().unwrap();
            assert!(kept.0.len() <= 2, "{} submissions kept for one read", kept.0.len());
        }
    }
}
