//! Which sleeping workers a Submit wakes: one for each read it brings.
//!
//! The title submits most reads one or two at a time. With all workers woken
//! for each, the others find nothing, and each of them has taken the
//! scheduler's lock and a processor for it, one after another, while the
//! title's own threads want both.
//!
//! No read is left behind with all workers asleep. A worker goes to sleep only
//! when [`Lanes::start`] gave it nothing, under the lock a Submit takes too:
//!
//! - Nothing waited then. So each read that waits now came later, and its
//!   Submit has woken a worker for it. A worker that is awake asks for a read
//!   again before it sleeps, and which of them takes a read does not matter.
//! - Or what waited had no room in the staging buffer (`starved`). All are
//!   woken as soon as a running read gives its room back, and by a Submit,
//!   since a new read can change which of the waiting ones is next.
//!
//! After Darner's `wakes` by trustno1-coder (b381888346, GPL-3.0-or-later).

use super::*;

impl Lanes {
    /// [`Lanes::submit`], and how many reads it brought.
    pub(super) fn submit_counted(&mut self, id: u64) -> (bool, usize) {
        let waiting = |lanes: &Lanes| lanes.lanes.get(&id).map_or(0, |lane| lane.reads.len());
        let before = waiting(self);
        let any = self.submit(id);
        (any, waiting(self) - before)
    }
}

impl Scheduler {
    /// Wakes workers for `added` reads just submitted. `starved` is
    /// [`Lanes::starved`] under the lock they were submitted with.
    pub(super) fn wake_for(&self, added: usize, starved: bool) {
        let workers = self.workers_started.load(Ordering::Relaxed);
        wake(
            added,
            workers,
            starved,
            || {
                #[cfg(test)]
                tests::note_submit_wake(false);
                self.work.notify_one();
            },
            || {
                #[cfg(test)]
                tests::note_submit_wake(true);
                self.work.notify_all();
            },
        );
    }
}

/// [`Scheduler::wake_for`], with what wakes given.
fn wake(added: usize, workers: usize, starved: bool, one: impl Fn(), all: impl FnOnce()) {
    if added == 0 {
        // (what waits already has had its wake-up)
    } else if starved || added >= workers {
        all();
    } else {
        (0..added).for_each(|_| one());
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use super::super::queue_tests::{test_lanes, test_req};
    use super::*;

    const PATIENCE: Duration = Duration::from_secs(60);

    // Count notification calls in the actual submit path, not Condvar returns:
    // Windows may wake sleepers spuriously or let another worker steal a wake.
    // Only the test's submitting thread records calls, never other tests.
    thread_local! {
        static SUBMIT_WAKES: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    }

    pub(super) fn note_submit_wake(all: bool) {
        SUBMIT_WAKES.with(|calls| {
            if let Some((one, every)) = calls.get() {
                calls.set(Some((one + usize::from(!all), every + usize::from(all))));
            }
        });
    }

    #[test]
    fn a_submit_wakes_one_worker_for_each_read() {
        let woken = |added, workers, starved| {
            let (ones, alls) = (Cell::new(0), Cell::new(0));
            wake(added, workers, starved, || ones.set(ones.get() + 1), || alls.set(alls.get() + 1));
            (ones.get(), alls.get())
        };
        assert_eq!(woken(0, 8, false), (0, 0));
        assert_eq!(woken(0, 8, true), (0, 0));
        assert_eq!(woken(1, 8, false), (1, 0));
        assert_eq!(woken(7, 8, false), (7, 0));
        assert_eq!(woken(8, 8, false), (0, 1));
        assert_eq!(woken(500, 8, false), (0, 1));
        assert_eq!(woken(1, 8, true), (0, 1));
        assert_eq!(woken(1, 1, false), (0, 1));
    }

    /// What the workers of a [`Pool`] did.
    #[derive(Default)]
    struct Seen {
        asleep: usize,
        /// Returns from Condvar::wait, including spurious ones (diagnostic only).
        woken: usize,
        /// Broadcasts required by a finished read giving staging room back.
        staging_wakes: usize,
        started: usize,
        done: usize,
    }

    /// Workers that take reads as [`work`] does. A read ends only once
    /// `together` of them have started.
    struct Pool {
        scheduler: Scheduler,
        seen: Mutex<Seen>,
        changed: Condvar,
        together: usize,
    }

    impl Pool {
        fn start(workers: usize, together: usize) -> &'static Pool {
            let mut lanes = test_lanes(STAGING);
            for id in 1..=2 {
                lanes.lanes.insert(id, Lane::new(0, 4096));
            }
            // (its threads sleep until the process ends)
            let pool: &'static Pool = Box::leak(Box::new(Pool {
                scheduler: Scheduler {
                    lanes: Mutex::new(lanes),
                    work: Condvar::new(),
                    finished: Condvar::new(),
                    workers_started: AtomicUsize::new(workers),
                    joins: false,
                },
                seen: Mutex::default(),
                changed: Condvar::new(),
                together,
            }));
            for _ in 0..workers {
                std::thread::spawn(|| pool.work());
            }
            pool.wait("they fall asleep", |seen| seen.asleep == workers);
            pool
        }

        fn work(&self) {
            let mut lanes = self.scheduler.lock();
            loop {
                let Some(job) = lanes.start() else {
                    self.see(|seen| seen.asleep += 1);
                    lanes = self.scheduler.wait_for_work(lanes, SCRATCH_IDLE);
                    self.see(|seen| {
                        seen.asleep -= 1;
                        seen.woken += 1;
                    });
                    continue;
                };
                drop(lanes);
                self.see(|seen| seen.started += 1);
                self.wait("the reads run at once", |seen| seen.started >= self.together);
                self.see(|seen| seen.done += 1);
                lanes = self.scheduler.lock();
                lanes.finish(&job, Ok(()));
                if std::mem::take(&mut lanes.starved) {
                    self.see(|seen| seen.staging_wakes += 1);
                    self.scheduler.work.notify_all();
                }
            }
        }

        fn see(&self, change: impl FnOnce(&mut Seen)) {
            change(&mut self.seen.lock().unwrap());
            self.changed.notify_all();
        }

        fn wait(&self, what: &str, until: impl Fn(&Seen) -> bool) {
            let seen = self.seen.lock().unwrap();
            let (seen, late) = self.changed.wait_timeout_while(seen, PATIENCE, |seen| !until(seen)).unwrap();
            assert!(!late.timed_out(), "in vain: {what} ({} asleep, {} done)", seen.asleep, seen.done);
        }

        fn submit(&self, id: u64, reads: usize) {
            let mut lanes = self.scheduler.lock();
            let lane = lanes.lanes.get_mut(&id).unwrap();
            for _ in 0..reads {
                lane.unsubmitted.push(Command::Read(QueuedRequest::new(test_req(16, 0)), None));
            }
            drop(lanes);
            self.scheduler.submit_explicit(id);
        }
    }

    #[test]
    fn the_other_workers_sleep_on() {
        const WORKERS: usize = 8;
        let pool = Pool::start(WORKERS, 1);
        SUBMIT_WAKES.with(|calls| assert!(calls.replace(Some((0, 0))).is_none()));
        for round in 1..=20 {
            pool.submit(1, 1);
            pool.wait("a read is done and all sleep", |seen| {
                seen.done == round && seen.asleep == WORKERS
            });
            // Without a staging shortage a single read must notify exactly one
            // worker. The real workers still have to complete every round.
            SUBMIT_WAKES.with(|calls| assert_eq!(calls.get(), Some((round, 0))));
        }
        assert_eq!(
            SUBMIT_WAKES.with(|calls| calls.replace(None)),
            Some((20, 0))
        );
        let seen = pool.seen.lock().unwrap();
        assert_eq!(seen.staging_wakes, 0, "no read was staging-starved here");
        // Condvar returns are not an API guarantee, so only report them.
        println!(
            "{} wait returns for 20 single-worker notifications",
            seen.woken
        );
    }

    #[test]
    fn reads_of_one_submit_run_at_once() {
        for reads in [2, 3, 5, 8] {
            // Each read ends only when all of them run: too few woken, and
            // none ends.
            let pool = Pool::start(8, reads);
            pool.submit(1, reads);
            pool.wait("the reads of one submit", |seen| seen.done == reads);
        }
    }

    #[test]
    fn no_read_is_left_with_all_workers_asleep() {
        let pool = Pool::start(3, 1);
        let submitters = [1u64, 2].map(|id| {
            std::thread::spawn(move || {
                for round in 0..5_000 {
                    pool.submit(id, 1 + round % 4);
                    if round % 7 == 0 {
                        std::thread::yield_now();
                    }
                }
            })
        });
        for submitter in submitters {
            submitter.join().unwrap();
        }
        let each: usize = (0..5_000).map(|round| 1 + round % 4).sum();
        pool.wait("all reads", |seen| seen.done == 2 * each);
        // And one after another, with the workers just falling asleep.
        for more in 1..=2_000 {
            pool.submit(1, 1);
            pool.wait("a read by itself", |seen| seen.done == 2 * each + more);
        }
    }

    /// The same with every order of the threads: two workers, a Submit of two
    /// reads and one of one, and a staging buffer with room for one read.
    #[test]
    fn loom_no_submitted_read_waits_for_ever() {
        use loom::sync::{Arc, Condvar, Mutex};

        #[derive(Default)]
        struct State {
            waiting: usize,
            running: usize,
            starved: bool,
            done: usize,
            closed: bool,
        }
        struct Model {
            state: Mutex<State>,
            work: Condvar,
            finished: Condvar,
        }
        impl Model {
            fn submit(&self, added: usize) {
                let mut state = self.state.lock().unwrap();
                state.waiting += added;
                let starved = state.starved;
                drop(state);
                wake(added, 2, starved, || self.work.notify_one(), || self.work.notify_all());
            }

            fn work(&self) {
                let mut state = self.state.lock().unwrap();
                while !state.closed {
                    if state.waiting == 0 || state.running == 1 {
                        state.starved |= state.waiting != 0;
                        state = self.work.wait(state).unwrap();
                        continue;
                    }
                    state.waiting -= 1;
                    state.running += 1;
                    drop(state);
                    state = self.state.lock().unwrap();
                    state.running -= 1;
                    state.done += 1;
                    if std::mem::take(&mut state.starved) {
                        self.work.notify_all();
                    }
                    self.finished.notify_all();
                }
            }
        }

        let mut builder = loom::model::Builder::new();
        builder.preemption_bound = Some(2);
        builder.check(|| {
            let model = Arc::new(Model {
                state: Mutex::new(State::default()),
                work: Condvar::new(),
                finished: Condvar::new(),
            });
            let workers = [(); 2].map(|()| {
                let model = model.clone();
                loom::thread::spawn(move || model.work())
            });
            model.submit(2);
            // (after this one nothing else wakes a worker)
            model.submit(1);
            // With a wake-up lost this waits for ever, which loom reports.
            let mut state = model.state.lock().unwrap();
            while state.done < 3 {
                state = model.finished.wait(state).unwrap();
            }
            state.closed = true;
            drop(state);
            model.work.notify_all();
            for worker in workers {
                worker.join().unwrap();
            }
        });
    }
}
