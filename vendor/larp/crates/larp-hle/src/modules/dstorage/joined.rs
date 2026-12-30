//! Reads that lie one behind the other in a file, done with one read of the
//! drive.
//!
//! The title asks for most of what it streams in pieces of 64 KiB unpacked,
//! one behind the other. A drive that is behind answers so many reads a
//! second, and hardly fewer if each brings more. So when more reads wait than
//! there are workers, a worker takes with its own those that lie directly
//! behind it in the same queue and file, reads them all at once and unpacks
//! each into its place.
//!
//! - Nothing waits for a neighbour to come: only what is queued already goes
//!   along, and as many reads as there are workers stay for the others.
//! - Each request stays one: with its own bytes charged to its queue and to
//!   the staging buffer, its own landing, and its own result, which is there
//!   before the next one is unpacked.
//! - If the read fails or comes short, each request is run alone, as if they
//!   had never been together. If a request's bytes do not inflate, they are
//!   read again for it alone ([`super::inflate_source`]).
//! - A queue closed meanwhile drops what is not begun yet, as it drops what
//!   still waits.
//!
//! After Darner's `reads.rs` by trustno1-coder (e4e587eb50, GPL-3.0-or-later).

use super::*;

/// The most requests one read serves, and the bytes it has at most: one
/// thread unpacks them all, and the last one waits for those before it.
pub(super) const MOST: usize = 16;
const TOGETHER: u64 = 256 << 10;
/// Up to so much that nobody asked for is read between two of them.
const GAP: u64 = 4 << 10;

/// `LARP_DSTORAGE_JOIN_READS`: on unless told otherwise.
pub(super) fn on() -> bool {
    larp_core::switch::asked("LARP_DSTORAGE_JOIN_READS").unwrap_or(true)
}

/// The weighted path is a separate experiment, not a change to the default.
/// Do not combine with an alternate deadline policy that may choose a
/// different front than the ordinary weighted scheduler.
fn weighted_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !crate::settings::safe_mode()
        && larp_core::switch::asked("LARP_DSTORAGE_JOIN_WEIGHTED") == Some(true))
}

/// Where a request's bytes are, if one read may have them and others beside
/// them.
#[derive(Clone, Copy)]
struct Piece {
    file: *const c_void,
    at: u64,
    end: u64,
}

impl Piece {
    /// None for a source in memory, for BCPack (large by itself, and the store
    /// may have it), for what the store is asked to keep, and for a request
    /// that fails before it is read.
    fn of(request: &Request) -> Option<Piece> {
        let plain = request.options & ZLIB == 0;
        if request.options & !ZLIB != 0
            || request.source.is_null()
            || request.destination.is_null()
            || request.source_size == 0
            || plain && request.source_size > request.destination_size
            || store::wanted(request, file_id(request)).is_some()
        {
            return None;
        }
        let end = request.offset.checked_add(u64::from(request.source_size))?;
        Some(Piece { file: request.source, at: request.offset, end })
    }

    /// Whether `next` lies behind this one, and one read from `from` can have
    /// both.
    fn goes_on_with(&self, next: &Piece, from: u64) -> bool {
        self.file == next.file
            && next.at.checked_sub(self.end).is_some_and(|gap| gap <= GAP)
            && next.end - from <= TOGETHER
    }
}

/// Union of two ranges of the same live file. The next may overlap, be
/// contained in, or lie just before/after this one; it need not be at a
/// larger offset. No speculative read beyond the bounded union.
fn include(span: Piece, next: Piece) -> Option<Piece> {
    if span.file != next.file
        || next.at.saturating_sub(span.end).max(span.at.saturating_sub(next.end)) > GAP
    {
        return None;
    }
    let at = span.at.min(next.at);
    let end = span.end.max(next.end);
    (end.checked_sub(at)? <= TOGETHER).then_some(Piece { file: span.file, at, end })
}

/// [`Lanes::start`], with the reads that go along with the one it starts in
/// `behind`.
pub(super) fn start(scheduler: &Scheduler, lanes: &mut Lanes, behind: &mut Vec<Job>) -> Option<Job> {
    start_with_policy(scheduler, lanes, behind, weighted_on)
}

fn start_with_policy(scheduler: &Scheduler, lanes: &mut Lanes, behind: &mut Vec<Job>, weighted: impl FnOnce() -> bool) -> Option<Job> {
    let mut first = lanes.start()?;
    take_neighbours(scheduler, lanes, &mut first, behind, weighted);
    Some(first)
}

fn take_neighbours(scheduler: &Scheduler, lanes: &mut Lanes, first: &mut Job, behind: &mut Vec<Job>, weighted: impl FnOnce() -> bool) {
    // A neighbour bypasses both the other lanes' older reads and the poll override limit.
    let fifo = lanes.realtime == RealtimeOrder::Submitted && first.class == PRIORITY_CLASSES - 1;
    if scheduler.joins && !fifo {
        let workers = scheduler.workers_started.load(Ordering::Relaxed);
        if weighted() {
            if !lanes.realtime.polls() {
                lanes.take_weighted(first, workers, behind);
            } else if !first.barrier_override {
                // Weighted joining yields to the barrier policy, but its
                // ordinary selections keep their established same-lane join.
                lanes.take_behind(first, workers, behind);
            }
        } else {
            lanes.take_behind(first, workers, behind);
        }
    }
}

impl Lanes {
    /// Starts the reads that go along with `first`, for the same worker.
    fn take_behind(&mut self, first: &Job, workers: usize, behind: &mut Vec<Job>) {
        let Some(mut last) = Piece::of(&first.request) else { return };
        let from = last.at;
        let mut spare = None;
        while behind.len() + 1 < MOST {
            let next = self.lanes.get(&first.lane).and_then(|lane| lane.reads.front());
            let Some((piece, staging)) = next.and_then(|(_, r, ..)| Some((Piece::of(r)?, staging_bytes(r)))) else {
                break;
            };
            if !last.goes_on_with(&piece, from)
                || *spare.get_or_insert_with(|| self.spare_reads(first.lane, workers)) <= behind.len()
                || self.staged.saturating_add(staging) > self.staging
            {
                break;
            }
            let Some(job) = self.begin_front(first.lane) else { break };
            behind.push(job);
            last = piece;
        }
        if !behind.is_empty() {
            self.refresh_ready(first.lane);
        }
    }

    /// Follow the actual next ordinary winner at each step. No lane is
    /// searched past its front, no staging bypass is taken, no higher class
    /// is delayed, and the same accounting/arrival clocks run as for a
    /// separate worker start. Reserve the full retained union in addition
    /// to each request's usual staging, since those charges can leave early.
    fn take_weighted(&mut self, first: &mut Job, workers: usize, behind: &mut Vec<Job>) {
        self.take_weighted_with_spare(first, behind, |lanes, id| lanes.spare_reads(id, workers));
    }

    fn take_weighted_with_spare(&mut self, first: &mut Job, behind: &mut Vec<Job>, spare_reads: impl FnOnce(&Self, u64) -> usize) {
        if self.realtime.polls() || self.blocked.is_some() {
            return;
        }
        let Some(mut span) = Piece::of(&first.request) else { return };
        let class = self.lanes[&first.lane].class;
        // A nonmatching next ordinary winner needs no scan of all waiting
        // lanes. Compute the spare budget once, only for a possible batch.
        let mut available = Some(spare_reads);
        let mut spare = MOST - 1;
        while behind.len() < spare && behind.len() + 1 < MOST {
            let Some((_, id, seq, staging)) = self.ordinary_winner() else { break };
            let lane = &self.lanes[&id];
            if lane.class != class {
                break;
            }
            let Some(next) = lane.reads.front().and_then(|(_, r, ..)| Piece::of(r)) else { break };
            let Some(union) = include(span, next) else { break };
            let retained = union.end - union.at;
            let extra = retained - first.joined_retained;
            if self.staged.checked_add(staging).and_then(|n| n.checked_add(extra))
                .is_none_or(|n| n > self.staging)
            {
                break;
            }
            if let Some(available) = available.take() {
                spare = available(self, first.lane);
                if behind.len() >= spare {
                    break;
                }
            }
            // The chosen front cannot change under this lock. The ordinary
            // winner fits (including the union), no HoL bypass or barrier
            // policy applies, and the spare scan changes no scheduler state.
            // Commit through the same clock/index path as ordinary start,
            // without looking for the exact same winner a second time.
            debug_assert_eq!(self.lanes[&id].reads.front().map(|(seq, ..)| *seq), Some(seq));
            let Some(job) = self.begin_selected(id, None, false) else { break };
            self.staged += extra;
            first.joined_retained = retained;
            behind.push(job);
            span = union;
        }
    }

    /// How many waiting reads the other workers can do without. None while a
    /// queue of a higher class waits, or a read for its room in the staging
    /// buffer: a lane then takes one turn at a time.
    fn spare_reads(&self, lane: u64, workers: usize) -> usize {
        let Some(class) = self.lanes.get(&lane).map(|lane| lane.class) else { return 0 };
        if self.blocked.is_some() {
            return 0;
        }
        let mut waiting = 0usize;
        for lane in self.lanes.values().filter(|lane| !lane.reads.is_empty()) {
            if lane.class > class {
                return 0;
            }
            waiting += lane.reads.len();
        }
        waiting.saturating_sub(workers)
    }
}

/// [`run_job`] for `first` and those `behind` it, with one read for all of
/// them. Leaves `behind` empty.
pub(super) fn run<'a>(
    scheduler: &'a Scheduler,
    first: Job,
    behind: &mut Vec<Job>,
    execute: fn(&Request, Option<&Destination>) -> Result<Served, HRESULT>,
    landed: fn(Destination, bool),
) -> MutexGuard<'a, Lanes> {
    let requests = 1 + behind.len();
    let retained = first.joined_retained;
    let (from, size) = if retained != 0 {
        // take_weighted bounded the union; the first selected piece need not
        // be its lowest offset.
        let from = behind.iter().map(|job| job.request.offset).fold(first.request.offset, u64::min);
        (from, retained as u32)
    } else {
        let from = first.request.offset;
        let last = behind.last().map_or(&*first.request, |job| &*job.request);
        // At most TOGETHER bytes, or first alone.
        (from, (last.offset - from) as u32 + last.source_size)
    };
    // What the read brought; none before it, and if it failed.
    let mut bytes: Option<ScratchBuf> = None;
    let mut lanes = run_job(
        scheduler,
        first,
        |request, into| {
            // In here `first` holds the file, and a panic is caught.
            bytes = read_file_bytes(&Request { options: 0, offset: from, source_size: size, ..*request }).ok();
            stats::joined(requests, bytes.is_some());
            serve(request, into, from, bytes.as_deref(), execute)
        },
        landed,
    );
    for job in behind.drain(..) {
        let closed = lanes.lanes.get(&job.lane).is_none_or(|lane| lane.closed);
        drop(lanes);
        lanes = if closed {
            drop_begun(scheduler, job, landed)
        } else {
            run_job(scheduler, job, |request, into| serve(request, into, from, bytes.as_deref(), execute), landed)
        };
    }
    if retained != 0 {
        // Earlier request completion may have released its own staging
        // charge; keep the additional charge until the retained read drops.
        drop(lanes);
        drop(bytes);
        lanes = scheduler.lock();
        lanes.staged -= retained;
        if std::mem::take(&mut lanes.starved) {
            scheduler.work.notify_all();
        }
    }
    lanes
}

/// One request out of the `bytes` read from `from` on, or alone without them.
fn serve(
    request: &Request,
    into: Option<&Destination>,
    from: u64,
    bytes: Option<&[u8]>,
    alone: fn(&Request, Option<&Destination>) -> Result<Served, HRESULT>,
) -> Result<Served, HRESULT> {
    let at = (request.offset - from) as usize;
    let Some(source) = bytes.and_then(|bytes| bytes.get(at..at + request.source_size as usize)) else {
        return alone(request, into);
    };
    let _zone = larp_tracy::zone!("dstorage: request of a joined read", "{} B", request.destination_size);
    let file = file_id(request);
    if request.options & ZLIB != 0 {
        stats::timed(Phase::Write, || {
            into_destination(request, into, request.destination_size as usize, |out| {
                inflate_source(request, file, source, out)
            })
        })?;
        return Ok(Served::Decoded);
    }
    stats::timed(Phase::Write, || {
        into_destination(request, into, source.len(), |out| {
            out.copy_from_slice(source);
            Ok(source.len())
        })
    })
    .map_err(|hr| fail(request, file, hr, "copying"))?;
    Ok(Served::Plain)
}

/// Lets go of a read of a closed queue that was taken along and not begun, as
/// [`close_lane`] does with those still waiting. It waits for this one.
fn drop_begun(scheduler: &Scheduler, mut job: Job, landed: fn(Destination, bool)) -> MutexGuard<'_, Lanes> {
    if let Some(into) = job.into.take() {
        landed_guarded(&job, into, false, landed);
    }
    job.request.release_file();
    let mut lanes = scheduler.lock();
    lanes.finish(&job, Err(E_FAIL));
    if std::mem::take(&mut lanes.starved) {
        scheduler.work.notify_all();
    }
    scheduler.finished.notify_all();
    lanes
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::Cell;
    use std::path::PathBuf;

    use super::super::drive_wait::tests::RAISES;
    use super::super::failure_tests::HELLO;
    use super::super::queue_tests::{status_array_for_test, test_lanes, test_status};
    use super::*;

    /// A file of ours, deleted with it.
    struct Source(*mut Instance<File>, PathBuf);

    impl Source {
        fn new(bytes: &[u8]) -> Source {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("larp-dstorage-joined-{}-{id}", std::process::id()));
            std::fs::write(&path, bytes).unwrap();
            let file = std::fs::File::open(&path).unwrap();
            Source(instance(File::new(file, Some(true), None)), path)
        }
    }

    impl Drop for Source {
        fn drop(&mut self) {
            release::<File>(self.0);
            let _ = std::fs::remove_file(&self.1);
        }
    }

    fn instance(file: File) -> *mut Instance<File> {
        Instance::create(Object::new("dstorage file", &FILE_VTABLE), file).cast()
    }

    fn request(source: *const c_void, options: u64, offset: u64, source_size: u32, out: &mut [u8]) -> Request {
        Request {
            options,
            destination: out.as_mut_ptr().cast(),
            _page_offset: 0,
            destination_size: out.len() as u32,
            source,
            offset,
            source_size,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        }
    }

    fn scheduler(lanes: Lanes, workers: usize, joins: bool) -> Scheduler {
        Scheduler {
            lanes: Mutex::new(lanes),
            work: Condvar::new(),
            finished: Condvar::new(),
            workers_started: AtomicUsize::new(workers),
            joins,
        }
    }

    /// Lane 1, of normal priority, with `requests` submitted, each with a
    /// status entry behind it.
    fn lane_of(requests: &[Request], array: Array) -> Lanes {
        let mut lanes = test_lanes(STAGING);
        lanes.lanes.insert(1, Lane::new(0, 64));
        submit_to(&mut lanes, 1, requests, array);
        lanes
    }

    fn submit_to(lanes: &mut Lanes, id: u64, requests: &[Request], array: Array) {
        let lane = lanes.lanes.get_mut(&id).unwrap();
        for (index, &request) in requests.iter().enumerate() {
            lane.unsubmitted.push(Command::Read(QueuedRequest::new(request), Some(Destination::Title)));
            if !array.is_null() {
                lane.unsubmitted.push(test_status(array, index as u32));
            }
        }
        lanes.submit(id);
    }

    thread_local! {
        /// Requests run alone, and those landed as good and as failed.
        static ALONE: Cell<usize> = const { Cell::new(0) };
        static LANDED: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
        /// Whose lane 1 the first landing closes.
        static CLOSES: Cell<Option<&'static Scheduler>> = const { Cell::new(None) };
    }

    fn run_alone(request: &Request, into: Option<&Destination>) -> Result<Served, HRESULT> {
        ALONE.set(ALONE.get() + 1);
        execute(request, into)
    }

    fn landed(_into: Destination, ok: bool) {
        let (good, bad) = LANDED.get();
        LANDED.set(if ok { (good + 1, bad) } else { (good, bad + 1) });
        if let Some(scheduler) = CLOSES.take() {
            scheduler.lock().lanes.get_mut(&1).unwrap().closed = true;
        }
    }

    /// One worker's turn on this thread; how many requests it took.
    fn turn(scheduler: &Scheduler) -> usize {
        ALONE.set(0);
        LANDED.set((0, 0));
        let mut behind = Vec::new();
        let first = start(scheduler, &mut scheduler.lock(), &mut behind).expect("a read waits");
        let took = 1 + behind.len();
        drop(run(scheduler, first, &mut behind, run_alone, landed));
        assert!(behind.is_empty());
        took
    }

    fn assert_nothing_is_held(scheduler: &Scheduler) {
        let lanes = scheduler.lock();
        assert_eq!(lanes.staged, 0);
        assert!(lanes.lanes[&1].running.is_empty(), "close_lane would not end");
    }

    /// `n` pieces, every second one compressed, with `gap` bytes between them:
    /// the file's bytes, and each one's options, offset, stored size and
    /// contents.
    fn pieces(n: usize, gap: usize) -> (Vec<u8>, Vec<(u64, u64, u32, Vec<u8>)>) {
        let mut content = vec![0xEE; 100];
        let mut all = Vec::new();
        for i in 0..n {
            let at = content.len() as u64;
            let (options, stored, whole) = if i % 2 == 0 {
                (ZLIB, HELLO.to_vec(), b"hello world ".repeat(20))
            } else {
                (0, vec![i as u8; 300], vec![i as u8; 300])
            };
            content.extend(&stored);
            content.extend(std::iter::repeat_n(0xEE, gap));
            all.push((options, at, stored.len() as u32, whole));
        }
        (content, all)
    }

    #[test]
    fn neighbours_are_read_at_once_and_each_gets_its_own_bytes() {
        for gap in [0, 7, GAP as usize] {
            let (content, pieces) = pieces(5, gap);
            let source = Source::new(&content);
            let mut outs: Vec<Vec<u8>> = pieces.iter().map(|(.., whole)| vec![0xCC; whole.len()]).collect();
            let requests: Vec<Request> = pieces
                .iter()
                .zip(&mut outs)
                .map(|(&(options, at, stored, _), out)| request(source.0.cast(), options, at, stored, out))
                .collect();
            let array = status_array_for_test(5);
            let scheduler = scheduler(lane_of(&requests, array), 0, true);
            assert_eq!(turn(&scheduler), 5, "gap {gap}");
            assert_eq!((ALONE.get(), LANDED.get()), (0, (5, 0)), "gap {gap}");
            for (i, (.., whole)) in pieces.iter().enumerate() {
                assert_eq!(status_result(array, i as u32), S_OK, "piece {i}, gap {gap}");
                assert!(outs[i] == *whole, "piece {i}, gap {gap}");
            }
            assert_nothing_is_held(&scheduler);
            release(array);
        }
    }

    #[test]
    fn a_request_is_reported_before_the_next_one_is_unpacked() {
        thread_local! {
            static ARRAY: Cell<Array> = const { Cell::new(std::ptr::null_mut()) };
            static SEEN: Cell<[HRESULT; 2]> = const { Cell::new([0; 2]) };
        }
        fn look(_into: Destination, _ok: bool) {
            SEEN.set([0, 1].map(|index| status_result(ARRAY.get(), index)));
        }
        let source = Source::new(&[7; 64]);
        let (mut a, mut b) = ([0; 32], [0; 32]);
        let requests = [request(source.0.cast(), 0, 0, 32, &mut a), request(source.0.cast(), 0, 32, 32, &mut b)];
        let array = status_array_for_test(2);
        ARRAY.set(array);
        let scheduler = scheduler(lane_of(&requests, array), 0, true);
        let mut behind = Vec::new();
        let first = start(&scheduler, &mut scheduler.lock(), &mut behind).unwrap();
        assert_eq!(behind.len(), 1);
        drop(run(&scheduler, first, &mut behind, run_alone, look));
        assert_eq!(SEEN.get(), [S_OK, E_PENDING], "as the second one landed");
        assert_eq!(status_result(array, 1), S_OK);
        release(array);
    }

    /// The last piece runs past the file's end, so the read of all of them
    /// fails: the others are read alone and are good.
    #[test]
    fn a_failed_read_leaves_each_request_its_own_result() {
        let source = Source::new(&[5; 100]);
        let mut outs = [[0u8; 40]; 3];
        let requests: Vec<Request> = outs
            .iter_mut()
            .enumerate()
            .map(|(i, out)| request(source.0.cast(), 0, i as u64 * 40, 40, out))
            .collect();
        let array = status_array_for_test(3);
        let scheduler = scheduler(lane_of(&requests, array), 0, true);
        assert_eq!(turn(&scheduler), 3);
        assert_eq!((ALONE.get(), LANDED.get()), (3, (2, 1)));
        assert_eq!([0, 1, 2].map(|i| status_result(array, i)), [S_OK, S_OK, END_OF_FILE]);
        assert_eq!(outs, [[5; 40], [5; 40], [0; 40]]);
        assert_nothing_is_held(&scheduler);
        release(array);
    }

    #[test]
    fn a_damaged_piece_fails_alone() {
        let (mut content, pieces) = pieces(3, 0);
        content[pieces[2].1 as usize + 9] ^= 0x10;
        let source = Source::new(&content);
        let mut outs: Vec<Vec<u8>> = pieces.iter().map(|(.., whole)| vec![0; whole.len()]).collect();
        let requests: Vec<Request> = pieces
            .iter()
            .zip(&mut outs)
            .map(|(&(options, at, stored, _), out)| request(source.0.cast(), options, at, stored, out))
            .collect();
        let array = status_array_for_test(3);
        let scheduler = scheduler(lane_of(&requests, array), 0, true);
        assert_eq!(turn(&scheduler), 3);
        assert_eq!([0, 1, 2].map(|i| status_result(array, i)), [S_OK, S_OK, INVALID_DATA]);
        assert_eq!(LANDED.get(), (2, 1));
        assert!(outs[0] == pieces[0].3 && outs[1] == pieces[1].3);
        assert_nothing_is_held(&scheduler);
        release(array);
    }

    #[test]
    fn a_queue_closed_meanwhile_drops_what_is_not_begun() {
        let source = Source::new(&[9; 96]);
        let mut outs = [[0u8; 32]; 3];
        let requests: Vec<Request> = outs
            .iter_mut()
            .enumerate()
            .map(|(i, out)| request(source.0.cast(), 0, i as u64 * 32, 32, out))
            .collect();
        let scheduler: &'static Scheduler =
            Box::leak(Box::new(scheduler(lane_of(&requests, std::ptr::null_mut()), 0, true)));
        CLOSES.set(Some(scheduler));
        assert_eq!(turn(scheduler), 3);
        assert_eq!((ALONE.get(), LANDED.get()), (0, (1, 2)));
        assert_eq!(outs, [[9; 32], [0; 32], [0; 32]]);
        assert_nothing_is_held(scheduler);
        // SAFETY: a file of ours, held by `source`.
        assert_eq!(unsafe { &*source.0 }.refs.load(Ordering::Relaxed), 1, "the dropped requests let go of the file");
    }

    #[test]
    fn a_panic_fails_its_own_request_only() {
        fn panics(_: &Request, _: Option<&Destination>) -> Result<Served, HRESULT> {
            panic!("injected execute panic");
        }
        fn quiet(_into: Destination, _ok: bool) {}
        // Past the file's end: each runs alone, into the panic.
        let source = Source::new(&[1; 8]);
        let (mut a, mut b) = ([0; 32], [0; 32]);
        let requests = [request(source.0.cast(), 0, 0, 32, &mut a), request(source.0.cast(), 0, 32, 32, &mut b)];
        let array = status_array_for_test(2);
        let scheduler = scheduler(lane_of(&requests, array), 0, true);
        let mut behind = Vec::new();
        let first = start(&scheduler, &mut scheduler.lock(), &mut behind).unwrap();
        drop(run(&scheduler, first, &mut behind, panics, quiet));
        assert_eq!([0, 1].map(|i| status_result(array, i)), [WORKER_PANICKED; 2]);
        assert_nothing_is_held(&scheduler);
        release(array);
    }

    #[test]
    fn weighted_span_includes_overlapping_repeated_and_backward_ranges() {
        let file = std::ptr::without_provenance::<c_void>(1);
        let piece = |at, end| Piece { file, at, end };
        let one = piece(64, 128);
        for next in [piece(64, 128), piece(80, 90), piece(96, 160), piece(0, 64)] {
            let span = include(one, next).expect("same read");
            assert_eq!(span.at, one.at.min(next.at));
            assert_eq!(span.end, one.end.max(next.end));
        }
        assert!(include(one, piece(128 + GAP + 1, 128 + GAP + 2)).is_none());
        assert!(include(one, piece(128, 64 + TOGETHER + 1)).is_none());
        assert!(include(one, Piece { file: std::ptr::without_provenance(2), ..one }).is_none());
    }

    #[test]
    fn weighted_batch_shares_ranges_across_lanes_without_skipping_the_next_winner() {
        let bytes: Vec<u8> = (0..256).map(|i| i as u8).collect();
        let source = Source::new(&bytes);
        for indexed in [false, true] {
            let mut outs = [[0u8; 64]; 5];
            let offsets = [64, 64, 32, 8192, 128];
            let mut lanes = test_lanes(STAGING);
            for id in 1..=if indexed { ready::ENABLE_AT as u64 } else { outs.len() as u64 } {
                lanes.insert_lane(id, Lane::new(0, 64));
            }
            for (i, out) in outs.iter_mut().enumerate() {
                let id = i as u64 + 1;
                submit_to(&mut lanes, id, &[request(source.0.cast(), 0, offsets[i], 64, out)], std::ptr::null_mut());
            }
            let scheduler = scheduler(lanes, 1, true);
            let mut lanes = scheduler.lock();
            assert_eq!(lanes.ready.is_some(), indexed);
            let mut behind = Vec::new();
            let first = start_with_policy(&scheduler, &mut lanes, &mut behind, || true).expect("first");
            assert_eq!(first.lane, 1);
            assert_eq!(behind.iter().map(|j| j.lane).collect::<Vec<_>>(), [2, 3]);
            assert_eq!(first.joined_retained, 96);
            assert_eq!(lanes.staged, 3 * 64 + 96);
            assert_eq!(lanes.ordinary_winner().unwrap().1, 4, "cannot skip to lane 5");
            assert_eq!(lanes.clock[1], 3 * 64 * COST[1]);
            assert_eq!(lanes.now, 2 * 64 * COST[1]);
            assert_eq!(lanes.lane_now[1], 0);
            for id in 1..=3 {
                assert_eq!(lanes.lanes[&id].clock, 64);
                assert_eq!(lanes.lanes[&id].running.len(), 1);
            }
            drop(lanes);
            ALONE.set(0);
            LANDED.set((0, 0));
            drop(run(&scheduler, first, &mut behind, run_alone, landed));
            let lanes = scheduler.lock();
            assert_eq!(lanes.staged, 0);
            assert_eq!(lanes.ordinary_winner().unwrap().1, 4);
            assert_eq!(ALONE.get(), 0, "one read served all three");
            assert_eq!(LANDED.get(), (3, 0));
            for id in 1..=3 { assert!(lanes.lanes[&id].running.is_empty()); }
            for i in [3, 4] { assert_eq!(lanes.lanes[&(i as u64 + 1)].reads.len(), 1); }
            assert_eq!(&outs[0], &bytes[64..128]);
            assert_eq!(&outs[1], &bytes[64..128]);
            assert_eq!(&outs[2], &bytes[32..96]);
        }
    }

    #[test]
    fn weighted_nonmatching_winner_never_scans_spare_or_skips_to_a_match() {
        let source = Source::new(&[0; 8]);
        let mut outs = [[0u8; 64]; 3];
        let offsets = [64, 8192, 128];
        for indexed in [false, true] {
            let mut lanes = test_lanes(STAGING);
            for id in 1..=if indexed { ready::ENABLE_AT as u64 } else { outs.len() as u64 } {
                lanes.insert_lane(id, Lane::new(0, 64));
            }
            for (i, out) in outs.iter_mut().enumerate() {
                submit_to(&mut lanes, i as u64 + 1,
                    &[request(source.0.cast(), 0, offsets[i], 64, out)], std::ptr::null_mut());
            }
            assert_eq!(lanes.ready.is_some(), indexed);
            let mut first = lanes.start().unwrap();
            assert_eq!(first.lane, 1);
            let winner = lanes.ordinary_winner();
            assert_eq!(winner.unwrap().1, 2, "lane 3 is nearby but not due");
            let clocks = (lanes.clock, lanes.now, lanes.lane_now);
            let mut behind = Vec::new();
            lanes.take_weighted_with_spare(&mut first, &mut behind, |_, _| {
                panic!("nonmatching winner should not scan the spare budget")
            });
            assert!(behind.is_empty());
            assert_eq!(first.joined_retained, 0);
            assert_eq!(lanes.staged, 64);
            assert_eq!((lanes.clock, lanes.now, lanes.lane_now), clocks);
            assert_eq!(lanes.ordinary_winner(), winner);
            assert_eq!(lanes.lanes[&1].running.len(), 1);
            for id in [2, 3] {
                assert_eq!(lanes.lanes[&id].reads.len(), 1);
                assert!(lanes.lanes[&id].running.is_empty());
            }
            lanes.finish(&first, Ok(()));
            for id in [2, 3] {
                let next = lanes.start().unwrap();
                assert_eq!(next.lane, id);
                lanes.finish(&next, Ok(()));
            }
            assert_eq!(lanes.staged, 0);
        }
    }

    #[test]
    fn weighted_batch_never_borrows_staging_or_crosses_a_class_turn() {
        let source = Source::new(&[1; 64]);
        let mut a = [0; 64];
        let mut b = [0; 64];
        let requests = [request(source.0.cast(), 0, 0, 64, &mut a),
            request(source.0.cast(), 0, 0, 64, &mut b)];
        // The ordinary next request fits, but its retained joined buffer does not.
        let mut lanes = lane_of(&requests, std::ptr::null_mut());
        lanes.staging = 160;
        let mut first = lanes.start().unwrap();
        let mut behind = Vec::new();
        lanes.take_weighted(&mut first, 0, &mut behind);
        assert!(behind.is_empty());
        assert_eq!((lanes.staged, first.joined_retained), (64, 0));
        assert!(lanes.start().is_some(), "ordinary request still fits");

        let mut lanes = lane_of(&requests[..1], std::ptr::null_mut());
        lanes.lanes.insert(2, Lane::new(-1, 64));
        submit_to(&mut lanes, 2, &requests[1..], std::ptr::null_mut());
        lanes.clock[0] = 1;
        let mut first = lanes.start().unwrap();
        assert_eq!(first.lane, 1);
        assert_eq!(lanes.ordinary_winner().unwrap().1, 2);
        lanes.take_weighted(&mut first, 0, &mut behind);
        assert!(behind.is_empty(), "another class gets its ordinary turn");
        assert_eq!((lanes.staged, first.joined_retained), (64, 0));
    }

    #[test]
    fn weighted_read_failure_retries_each_piece_and_returns_the_retained_charge() {
        let source = Source::new(&[5; 96]);
        let (mut a, mut b) = ([0; 64], [0; 64]);
        let first = request(source.0.cast(), 0, 32, 64, &mut a);
        let second = request(source.0.cast(), 0, 64, 64, &mut b);
        let mut lanes = lane_of(&[first], std::ptr::null_mut());
        lanes.lanes.insert(2, Lane::new(0, 64));
        submit_to(&mut lanes, 2, &[second], std::ptr::null_mut());
        let scheduler = scheduler(lanes, 0, true);
        let mut lanes = scheduler.lock();
        let mut first = lanes.start().expect("first");
        let mut behind = Vec::new();
        lanes.take_weighted(&mut first, 0, &mut behind);
        assert_eq!(behind.len(), 1);
        assert_eq!(first.joined_retained, 96);
        drop(lanes);
        ALONE.set(0);
        LANDED.set((0, 0));
        drop(run(&scheduler, first, &mut behind, run_alone, landed));
        assert_eq!(ALONE.get(), 2);
        assert_eq!(LANDED.get(), (1, 1));
        assert_eq!(a, [5; 64]);
        assert_eq!(b, [0; 64]);
        let lanes = scheduler.lock();
        assert_eq!(lanes.staged, 0);
        assert!(lanes.lanes.values().all(|l| l.running.is_empty()));
    }

    /// What goes along with the first of `requests`, in a lane of its own.
    fn taken(requests: &[Request], workers: usize, change: impl FnOnce(&mut Lanes)) -> usize {
        let mut lanes = lane_of(requests, std::ptr::null_mut());
        change(&mut lanes);
        let mut behind = Vec::new();
        let workers = scheduler(test_lanes(0), workers, true);
        start_with_policy(&workers, &mut lanes, &mut behind, || false).expect("the first read");
        behind.len()
    }

    #[test]
    fn only_weighted_joining_takes_a_repeated_range_in_one_lane() {
        let source = Source::new(&[7; 64]);
        let mut outs = [[0; 64]; 2];
        let reads = outs.each_mut().map(|out| request(source.0.cast(), 0, 0, 64, out));
        assert_eq!(taken(&reads, 0, |_| {}), 0);
        let scheduler = scheduler(lane_of(&reads, std::ptr::null_mut()), 0, true);
        let mut behind = Vec::new();
        let first = start_with_policy(&scheduler, &mut scheduler.lock(), &mut behind, || true).unwrap();
        assert_eq!((behind.len(), first.joined_retained), (1, 64));
        drop(run(&scheduler, first, &mut behind, run_alone, landed));
        assert_eq!(outs, [[7; 64]; 2]);
        assert_nothing_is_held(&scheduler);
    }

    #[test]
    fn only_what_lies_directly_behind_in_the_same_file_goes_along() {
        let (one, other) = (Source::new(&[0; 8]), Source::new(&[0; 8]));
        let (file, elsewhere) = (one.0.cast_const().cast::<c_void>(), other.0.cast_const().cast::<c_void>());
        let mut out = vec![0; 300 << 10];
        let mut ask = |source, options, offset, size: u32| request(source, options, offset, size, &mut out[..size as usize]);
        let first = ask(file, ZLIB, 1000, 1000);
        for (what, next, goes) in [
            ("directly behind", ask(file, ZLIB, 2000, 1000), 1),
            ("plain behind compressed", ask(file, 0, 2000, 1000), 1),
            ("the largest gap", ask(file, ZLIB, 2000 + GAP, 1000), 1),
            ("a larger gap", ask(file, ZLIB, 2001 + GAP, 1000), 0),
            ("over the first one's end", ask(file, ZLIB, 1999, 1000), 0),
            ("before the first", ask(file, ZLIB, 0, 1000), 0),
            ("the same again", ask(file, ZLIB, 1000, 1000), 0),
            ("another file", ask(elsewhere, ZLIB, 2000, 1000), 0),
            ("BCPack", ask(file, ZLIB | 2, 2000, 1000), 0),
            ("nothing", ask(file, ZLIB, 2000, 0), 0),
            ("the largest read", ask(file, ZLIB, 2000, (TOGETHER - 1000) as u32), 1),
            ("a larger read", ask(file, ZLIB, 2000, (TOGETHER - 999) as u32), 0),
            ("past the last offset", ask(file, ZLIB, u64::MAX - 10, 1000), 0),
        ] {
            assert_eq!(taken(&[first, next], 0, |_| {}), goes, "{what}");
        }
        // A plain request that `execute` refuses, and one from memory.
        let refused = Request { options: 0, destination_size: 10, ..ask(file, 0, 2000, 1000) };
        assert_eq!(taken(&[first, refused], 0, |_| {}), 0);
        let bytes = [0u8; 64];
        let mut memory = |at: u64| Request {
            options: ZLIB | MEMORY_SOURCE,
            offset: at,
            ..ask(bytes.as_ptr().cast(), 0, 0, 32)
        };
        assert_eq!(taken(&[memory(0), memory(32)], 0, |_| {}), 0);
    }

    #[test]
    fn fifo_workers_start_realtime_neighbours_in_order_with_and_without_the_index() {
        let source = Source::new(&[0; 384]);
        let mut out = [0; 384];
        let workers = scheduler(test_lanes(0), 2, true);
        for count in [ready::ENABLE_AT - 1, ready::ENABLE_AT] {
            let mut starts = |order, priority, weighted: bool| {
                let mut lanes = test_lanes(STAGING);
                lanes.realtime = order;
                for id in 0..count as u64 {
                    lanes.insert_lane(id, Lane::new(priority, 8));
                }
                assert_eq!(lanes.ready.is_some(), count == ready::ENABLE_AT);
                // Lane zero's second piece sits next to its first, but was submitted last.
                for ((id, offset), dst) in [(0, 0), (1, 128), (2, 192), (3, 256), (4, 320), (0, 64)]
                    .into_iter().zip(out.chunks_exact_mut(64))
                {
                    let piece = request(source.0.cast(), 0, offset, 64, dst);
                    submit_to(&mut lanes, id, &[piece], std::ptr::null_mut());
                }
                let mut seq = Vec::new();
                let mut behind = Vec::new();
                while let Some(first) = start_with_policy(&workers, &mut lanes, &mut behind, || weighted) {
                    seq.push(first.seq);
                    seq.extend(behind.drain(..).map(|job| job.seq));
                }
                seq
            };
            assert_eq!(starts(RealtimeOrder::Weighted, 2, false), [0, 5, 1, 2, 3, 4]);
            assert_eq!(starts(RealtimeOrder::Submitted, 1, false), [0, 5, 1, 2, 3, 4]);
            for weighted in [false, true] {
                assert_eq!(starts(RealtimeOrder::Submitted, 2, weighted), [0, 1, 2, 3, 4, 5], "{count} lanes, weighted {weighted}");
            }
        }
    }

    #[test]
    fn a_joined_read_is_bounded_and_leaves_the_others_their_turns() {
        let source = Source::new(&[0; 8]);
        let file = source.0;
        let mut out = vec![0; 64];
        let small: Vec<Request> = (0..40).map(|i| request(file.cast(), 0, i * 64, 64, &mut out)).collect();
        assert_eq!(taken(&small, 0, |_| {}), MOST - 1);
        // A read stays for each worker: one more has to wait for one to go along.
        assert_eq!(taken(&small[..5], 4, |_| {}), 0);
        assert_eq!(taken(&small[..7], 4, |_| {}), 2);
        // The staging buffer has room for three of them.
        assert_eq!(taken(&small, 0, |lanes| lanes.staging = 3 * 64), 2);
        // A queue of a higher class waits, or one of a lower.
        let higher = |class| {
            move |lanes: &mut Lanes| {
                lanes.lanes.insert(2, Lane::new(class, 64));
                submit_to(lanes, 2, &[small_one(file)], std::ptr::null_mut());
                // The lane's own turn all the same.
                lanes.clock = [0; PRIORITY_CLASSES];
                lanes.clock[(class + 1) as usize] = u64::MAX / 2;
            }
        };
        assert_eq!(taken(&small, 0, higher(2)), 0);
        assert_eq!(taken(&small, 0, higher(-1)), MOST - 1);
        // A read of another queue waits for staging: this one passes it once.
        let blocked = |lanes: &mut Lanes| {
            lanes.lanes.insert(2, Lane::new(-1, 64));
            let large = Request { source_size: 4096, ..small_one(file) };
            submit_to(lanes, 2, &[large], std::ptr::null_mut());
            (lanes.staging, lanes.staged) = (4096, 64);
            // Its turn, for which there is no room.
            lanes.clock = [0, 1, 1, 1];
        };
        assert_eq!(taken(&small, 0, blocked), 0);
        // Switched off.
        let mut lanes = lane_of(&small, std::ptr::null_mut());
        let mut behind = Vec::new();
        assert!(start(&scheduler(test_lanes(0), 0, false), &mut lanes, &mut behind).is_some());
        assert!(behind.is_empty());
    }

    #[test]
    fn weighted_join_leaves_fifo_to_the_oldest_realtime_lane() {
        let source = Source::new(&[0; 64]);
        let mut outs = [[0u8; 64]; 2];
        for indexed in [false, true] {
            for order in [RealtimeOrder::Submitted, RealtimeOrder::Weighted] {
                let mut lanes = test_lanes(STAGING);
                lanes.realtime = order;
                for id in 1..=if indexed { ready::ENABLE_AT as u64 } else { 2 } {
                    let mut lane = Lane::new(2, 64);
                    if id == 1 {
                        lane.clock = 256;
                    }
                    lanes.insert_lane(id, lane);
                }
                for (i, out) in outs.iter_mut().enumerate() {
                    let read = request(source.0.cast(), 0, 0, 64, out);
                    submit_to(&mut lanes, i as u64 + 1, &[read], std::ptr::null_mut());
                }
                assert_eq!(lanes.ready.is_some(), indexed);
                let scheduler = scheduler(test_lanes(0), 0, true);
                let mut behind = Vec::new();
                let first = start_with_policy(&scheduler, &mut lanes, &mut behind, || true).unwrap();
                if order == RealtimeOrder::Submitted {
                    assert_eq!((first.lane, first.joined_retained), (1, 0));
                    assert!(behind.is_empty());
                } else {
                    assert_eq!((first.lane, first.joined_retained), (2, 64));
                    assert_eq!(behind.len(), 1);
                    assert_eq!(behind[0].lane, 1);
                }
            }
        }
    }

    #[test]
    fn weighted_yields_to_barrier_priority_without_disabling_ordinary_joining() {
        let source = Source::new(&[0; 8]);
        let mut out = vec![0; 64];
        let reads: Vec<Request> = (0..4)
            .map(|i| request(source.0.cast(), 0, i * 64, 64, &mut out))
            .collect();
        for indexed in [false, true] {
            for weighted in [false, true] {
                let mut lanes = test_lanes(STAGING);
                lanes.realtime = RealtimeOrder::AgedTail;
                for id in 1..=if indexed { ready::ENABLE_AT as u64 } else { 2 } {
                    lanes.insert_lane(id, Lane::new(2, 64));
                }
                submit_to(&mut lanes, 1, &reads, std::ptr::null_mut());
                submit_to(&mut lanes, 2, &reads, std::ptr::null_mut());
                lanes.lanes.get_mut(&2).unwrap().clock = 64;
                lanes.refresh_ready(2);
                let array: Array = Instance::create(
                    Object::new("dstorage status array", &STATUS_VTABLE),
                    StatusArray::new(1, true),
                ).cast();
                let state = &unsafe { &*array }.state;
                assert!(state.begin(0));
                add_ref_instance(array);
                lanes.lanes.get_mut(&2).unwrap().unsubmitted.push(Command::Status(Status {
                    array, index: 0, submitted: Stamp::now(),
                }));
                lanes.submit(2);
                assert_eq!(state.result(0, || 1), E_PENDING);
                assert_eq!(lanes.ready.is_some(), indexed);
                let scheduler = scheduler(test_lanes(0), 0, true);
                let mut behind = Vec::new();
                for _ in 0..if weighted { 3 } else { 1 } {
                    let mut first = lanes.start_with_clock(|| 1 + BARRIER_AGE_US).unwrap();
                    assert_eq!(first.lane, 2);
                    assert!(first.barrier_override);
                    take_neighbours(&scheduler, &mut lanes, &mut first, &mut behind, || weighted);
                    assert_eq!(first.joined_retained, 0);
                    assert_eq!(behind.len(), if weighted { 0 } else { 3 });
                    lanes.finish(&first, Ok(()));
                    for extra in behind.drain(..) {
                        assert_eq!(extra.lane, 2);
                        lanes.finish(&extra, Ok(()));
                    }
                }
                let mut first = lanes.start_with_clock(|| 1 + BARRIER_AGE_US).unwrap();
                assert_eq!(first.lane, 1);
                assert!(!first.barrier_override);
                take_neighbours(&scheduler, &mut lanes, &mut first, &mut behind, || weighted);
                assert_eq!(first.joined_retained, 0);
                assert_eq!(behind.len(), 3);
                lanes.finish(&first, Ok(()));
                for extra in behind.drain(..) {
                    assert_eq!(extra.lane, 1);
                    lanes.finish(&extra, Ok(()));
                }
                if weighted {
                    let last = lanes.start_with_clock(|| 1 + BARRIER_AGE_US).unwrap();
                    assert_eq!(last.lane, 2);
                    assert!(!last.barrier_override);
                    lanes.finish(&last, Ok(()));
                }
                assert_eq!(lanes.staged, 0);
                assert_eq!(status_result(array, 0), S_OK);
                release(array);
            }
        }
    }

    /// A bounded, warm-file, single-worker scheduling microbenchmark only.
    /// No title, renderer, codec, cold-device or physical-drive throughput claim.
    #[test]
    #[ignore = "manual bounded warm-file scheduling benchmark; use --nocapture"]
    fn weighted_warm_file_toy_benchmark() {
        use std::time::{Duration, Instant};

        const LANES: usize = 16;
        const PER_LANE: usize = 2;
        const REQUESTS: usize = LANES * PER_LANE;
        const BLOCK: usize = 16 * 1024;
        const PAYLOAD: usize = REQUESTS * BLOCK;
        const TRIALS: usize = 6;

        struct Sample {
            elapsed: Duration,
            max_selection_age: Duration,
            joined_reads: usize,
            individual_reads: usize,
            peak_staged: u64,
            peak_retained: u64,
        }
        impl Sample {
            fn reads(&self) -> usize {
                self.joined_reads + self.individual_reads
            }
        }

        // All patterns share one sub-1 MiB temporary file. Setup and output
        // validation are excluded; only enqueue through final finish is timed.
        let bytes: Vec<u8> = (0..(2 * BLOCK * (REQUESTS - 1) + BLOCK))
            .map(|i| (i ^ (i >> 8) ^ (i >> 16)) as u8)
            .collect();
        let source = Source::new(&bytes);

        let trial = |weighted: bool, stride: usize| {
            let mut lanes = test_lanes(2 * TOGETHER);
            for id in 1..=LANES as u64 {
                lanes.insert_lane(id, Lane::new(0, 64));
            }
            assert!(lanes.ready.is_some());
            let mut outputs = vec![vec![0u8; BLOCK]; REQUESTS];
            let offsets: Vec<_> = (0..REQUESTS)
                .map(|i| ((i % PER_LANE) * LANES + i / PER_LANE) * stride)
                .collect();
            let start = Instant::now();
            let mut queued_at = [start; LANES];
            for lane in 0..LANES {
                let from = lane * PER_LANE;
                let requests: Vec<_> = outputs[from..from + PER_LANE].iter_mut()
                    .enumerate()
                    .map(|(slot, out)| request(source.0.cast(), 0, offsets[from + slot] as u64, BLOCK as u32, out))
                    .collect();
                queued_at[lane] = Instant::now();
                submit_to(&mut lanes, lane as u64 + 1, &requests, std::ptr::null_mut());
            }

            let scheduler = scheduler(lanes, 1, true);
            let mut lanes = scheduler.lock();
            let mut behind = Vec::new();
            let mut max_selection_age = Duration::ZERO;
            let (mut joined_reads, mut joined_requests) = (0, 0);
            let (mut peak_staged, mut peak_retained) = (0, 0);
            ALONE.set(0);
            LANDED.set((0, 0));

            while let Some(first) = start_with_policy(&scheduler, &mut lanes, &mut behind, || weighted) {
                let selected_at = Instant::now();
                for job in std::iter::once(&first).chain(&behind) {
                    max_selection_age = max_selection_age.max(selected_at.duration_since(queued_at[job.lane as usize - 1]));
                }
                peak_staged = peak_staged.max(lanes.staged);
                peak_retained = peak_retained.max(first.joined_retained);
                drop(lanes);
                lanes = if behind.is_empty() {
                    run_job(&scheduler, first, run_alone, landed)
                } else {
                    joined_reads += 1;
                    joined_requests += 1 + behind.len();
                    run(&scheduler, first, &mut behind, run_alone, landed)
                };
            }
            let elapsed = start.elapsed();
            let individual_reads = ALONE.get();
            assert!(behind.is_empty());
            assert_eq!(lanes.staged, 0);
            assert!(lanes.lanes.values().all(|l| l.reads.is_empty() && l.running.is_empty()));
            assert_eq!(LANDED.get(), (REQUESTS, 0));
            assert_eq!(individual_reads + joined_requests, REQUESTS, "no fallback on a valid file");
            assert!(peak_staged <= 2 * TOGETHER);
            drop(lanes);
            for (out, offset) in outputs.iter().zip(offsets) {
                assert_eq!(out.as_slice(), &bytes[offset..offset + BLOCK]);
            }
            Sample {
                elapsed, max_selection_age, joined_reads, individual_reads, peak_staged, peak_retained,
            }
        };
        eprintln!("toy warm-file one-worker fixture; {} B payload/run, {} paired trials; logical read calls, not physical IO", PAYLOAD, TRIALS);
        for (pattern, stride) in [
            ("repeat", 0), ("overlap", BLOCK / 2), ("adjacent", BLOCK), ("nonmatching", 2 * BLOCK),
        ] {
            // Warm both paths against the same file before alternating AB/BA.
            let _ = trial(false, stride);
            let _ = trial(true, stride);
            for pair in 0..TRIALS {
                let (base, new) = if pair % 2 == 0 {
                    (trial(false, stride), trial(true, stride))
                } else {
                    let new = trial(true, stride);
                    (trial(false, stride), new)
                };
                if stride == 2 * BLOCK {
                    assert_eq!(base.reads(), new.reads());
                    assert_eq!(new.peak_retained, 0);
                } else {
                    assert!(new.reads() < base.reads(), "coalescible ranges should need fewer logical calls");
                    assert!(new.peak_retained > 0);
                }
                for (mode, sample) in [("baseline", base), ("weighted", new)] {
                    let seconds = sample.elapsed.as_secs_f64();
                    let mib_per_sec = (PAYLOAD as f64 / (1024.0 * 1024.0)) / seconds;
                    eprintln!(
                        "{pattern:11} pair={pair} {mode:8} logical_reads={} joined={} individual={} peak_staged_B={} peak_retained_B={} max_selection_age_us={} elapsed_us={} toy_payload_MiB_s={mib_per_sec:.2}",
                        sample.reads(), sample.joined_reads, sample.individual_reads,
                        sample.peak_staged, sample.peak_retained, sample.max_selection_age.as_micros(), sample.elapsed.as_micros(),
                    );
                }
            }
        }
    }

    /// Mixed warm-file fixture with two actual scheduler worker threads.
    /// No title, renderer, codec, cold-drive or physical IO inference.
    #[test]
    #[ignore = "manual bounded mixed two-worker IO benchmark; use --nocapture"]
    fn weighted_mixed_two_worker_benchmark() {
        use std::sync::{Barrier, OnceLock};
        use std::time::{Duration, Instant};

        const LANES: usize = 16;
        const PER_LANE: usize = 2;
        const REQUESTS: usize = LANES * PER_LANE;
        const BLOCK: usize = 64 * 1024;
        const FILE_BYTES: usize = 2 * 1024 * 1024;
        const PAYLOAD: usize = REQUESTS * BLOCK;
        const STAGING_CAP: u64 = 4 * TOGETHER;
        const TRIALS: usize = 6;
        // Each entry is (file, offset in half-blocks); the first table has
        // repeated, adjacent, scattered and overlapping groups. The second
        // has fewer local runs and more unrelated/interleaved files.
        const LOCAL: [(usize, usize); LANES] = [
            (0, 0), (0, 2), (0, 4), (0, 6), (1, 12), (1, 12), (1, 12), (1, 12),
            (0, 42), (1, 28), (0, 18), (1, 44), (0, 24), (0, 25), (0, 26), (0, 27),
        ];
        const SCATTERED: [(usize, usize); LANES] = [
            (0, 0), (0, 0), (0, 0), (1, 10), (1, 12), (1, 14), (0, 28), (1, 48),
            (0, 8), (1, 30), (0, 50), (1, 18), (0, 38), (1, 4), (0, 48), (1, 40),
        ];
        #[derive(Default)]
        struct Worker {
            joined: usize,
            individual: usize,
            joined_requests: usize,
            landed: (usize, usize),
            selected: usize,
            peak_staged: u64,
            peak_batch_retained: u64,
            oldest_ready_age: Duration,
            elapsed: Duration,
        }
        let bytes: [Vec<u8>; 2] = std::array::from_fn(|file| {
            (0..FILE_BYTES).map(|i| (i ^ (i >> 8) ^ (i >> 16) ^ (file * 93)) as u8).collect()
        });
        // Two 2 MiB temp files; outputs in each trial total 2 MiB.
        // Source::new uses the ordinary shared per-file handle, not a USB probe.
        let sources = [Source::new(&bytes[0]), Source::new(&bytes[1])];
        let trial = |weighted: bool, table: &[(usize, usize); LANES]| {
            let mut lanes = test_lanes(STAGING_CAP);
            for id in 1..=LANES as u64 {
                lanes.insert_lane(id, Lane::new(0, 64));
            }
            assert!(lanes.ready.is_some());
            let specs: Vec<_> = (0..REQUESTS).map(|i| {
                let lane = i / PER_LANE;
                let (file, half) = table[lane];
                // Some second reads are adjacent in their own lane, so the
                // default same-lane join also has an opportunity.
                let (file, half) = if i % PER_LANE == 0 { (file, half) }
                    else if lane % 4 == 0 { (file, half + 2) }
                    else { (1 - file, half + 8) };
                (file, half * (BLOCK / 2))
            }).collect();
            let mut outputs = vec![vec![0u8; BLOCK]; REQUESTS];
            for lane in 0..LANES {
                let from = lane * PER_LANE;
                let requests: Vec<_> = outputs[from..from + PER_LANE].iter_mut()
                    .enumerate().map(|(slot, out)| {
                        let (file, offset) = specs[from + slot];
                        request(sources[file].0.cast(), 0, offset as u64, BLOCK as u32, out)
                    }).collect();
                submit_to(&mut lanes, lane as u64 + 1, &requests, std::ptr::null_mut());
            }
            let scheduler = scheduler(lanes, 2, true);
            let ready_to_start = Barrier::new(3);
            let go = Barrier::new(3);
            let started = OnceLock::new();
            let worker = || {
                let mut sample = Worker::default();
                let mut behind = Vec::new();
                ALONE.set(0);
                LANDED.set((0, 0));
                ready_to_start.wait();
                go.wait();
                let start: Instant = *started.get().unwrap();
                let mut lanes = scheduler.lock();
                while let Some(first) = start_with_policy(&scheduler, &mut lanes, &mut behind, || weighted) {
                    sample.selected += 1 + behind.len();
                    sample.oldest_ready_age = sample.oldest_ready_age.max(start.elapsed());
                    sample.peak_staged = sample.peak_staged.max(lanes.staged);
                    sample.peak_batch_retained = sample.peak_batch_retained.max(first.joined_retained);
                    drop(lanes);
                    lanes = if behind.is_empty() {
                        run_job(&scheduler, first, run_alone, landed)
                    } else {
                        sample.joined += 1;
                        sample.joined_requests += 1 + behind.len();
                        run(&scheduler, first, &mut behind, run_alone, landed)
                    };
                }
                sample.elapsed = start.elapsed();
                sample.individual = ALONE.get();
                sample.landed = LANDED.get();
                assert!(behind.is_empty());
                sample
            };
            // Both worker threads exist before the timing origin; no file
            // setup, output allocation, thread launch or join is timed.
            // Worker-local scratch starts fresh in each trial, unlike the
            // warm file pages. Age means ready-at-release to selection.
            let samples = std::thread::scope(|s| {
                let a = s.spawn(&worker);
                let b = s.spawn(&worker);
                ready_to_start.wait();
                started.set(Instant::now()).unwrap();
                go.wait();
                [a.join().unwrap(), b.join().unwrap()]
            });
            assert_eq!(samples.iter().map(|w| w.selected).sum::<usize>(), REQUESTS);
            assert_eq!(samples.iter().map(|w| w.landed.0).sum::<usize>(), REQUESTS);
            assert_eq!(samples.iter().map(|w| w.landed.1).sum::<usize>(), 0);
            assert_eq!(samples.iter().map(|w| w.individual + w.joined_requests).sum::<usize>(),
                REQUESTS, "no fallback on valid file ranges");
            assert!(samples.iter().all(|w| w.peak_staged <= STAGING_CAP));
            let lanes = scheduler.lock();
            assert_eq!(lanes.staged, 0);
            assert!(lanes.lanes.values().all(|l| l.reads.is_empty() && l.running.is_empty()));
            drop(lanes);
            for (out, (file, offset)) in outputs.iter().zip(specs) {
                assert_eq!(out.as_slice(), &bytes[file][offset..offset + BLOCK]);
            }
            samples
        };
        eprintln!("mixed toy warm-file two-thread fixture with fresh worker scratch; {} B payload/run, {} paired trials; logical calls, not physical IO", PAYLOAD, TRIALS);
        for (pattern, table) in [("local-mix", &LOCAL), ("scattered-mix", &SCATTERED)] {
            let _ = trial(false, table);
            let _ = trial(true, table);
            let mut timings = [Vec::new(), Vec::new()];
            let mut weighted_wins = 0;
            let mut read_deltas = Vec::new();
            for pair in 0..TRIALS {
                let (base, new) = if pair % 2 == 0 {
                    (trial(false, table), trial(true, table))
                } else {
                    let new = trial(true, table);
                    (trial(false, table), new)
                };
                let elapsed = |workers: &[Worker; 2]| workers.iter().map(|w| w.elapsed).max().unwrap();
                let count = |workers: &[Worker; 2]| workers.iter().map(|w| w.joined + w.individual).sum::<usize>();
                weighted_wins += usize::from(elapsed(&new) < elapsed(&base));
                read_deltas.push(count(&new) as i32 - count(&base) as i32);
                for (mode, workers) in [("baseline", base), ("weighted", new)] {
                    let duration = elapsed(&workers);
                    timings[usize::from(mode == "weighted")].push(duration.as_micros());
                    let logical = count(&workers);
                    let joined = workers.iter().map(|w| w.joined).sum::<usize>();
                    let peak_staged = workers.iter().map(|w| w.peak_staged).max().unwrap();
                    let peak_batch_retained = workers.iter().map(|w| w.peak_batch_retained).max().unwrap();
                    let oldest = workers.iter().map(|w| w.oldest_ready_age).max().unwrap();
                    let throughput = (PAYLOAD as f64 / (1024.0 * 1024.0)) / duration.as_secs_f64();
                    eprintln!(
                        "{pattern:14} pair={pair} {mode:8} logical_reads={logical} joined={joined} individual={} worker_requests={}/{} peak_staged_B={peak_staged} peak_batch_retained_B={peak_batch_retained} oldest_ready_age_us={} elapsed_us={} toy_payload_MiB_s={throughput:.2}",
                        logical - joined, workers[0].selected, workers[1].selected, oldest.as_micros(), duration.as_micros(),
                    );
                }
            }
            for times in &mut timings { times.sort_unstable(); }
            let median = |times: &[u128]| (times[TRIALS / 2 - 1] + times[TRIALS / 2]) as f64 / 2.0;
            eprintln!("{pattern}: baseline_median_us={} weighted_median_us={} weighted_wins={weighted_wins}/{TRIALS} logical_read_deltas={read_deltas:?}",
                median(&timings[0]), median(&timings[1]));
        }
    }

    fn small_one(source: *mut Instance<File>) -> Request {
        request(source.cast(), 0, 0, 64, &mut [0; 64])
    }

    /// Reads that go along are charged as if each had been started by itself.
    #[test]
    fn a_joined_read_is_charged_like_its_requests() {
        let source = Source::new(&[0; 8]);
        let mut out = vec![0; 64];
        let small: Vec<Request> = (0..6).map(|i| request(source.0.cast(), 0, i * 64, 64, &mut out)).collect();
        let (mut joined, mut single) = (test_lanes(STAGING), test_lanes(STAGING));
        for lanes in [&mut joined, &mut single] {
            // Enough lanes for the ready index.
            for id in 1..=ready::ENABLE_AT as u64 {
                lanes.insert_lane(id, Lane::new(0, 64));
            }
            assert!(lanes.ready.is_some());
            submit_to(lanes, 1, &small, std::ptr::null_mut());
        }
        let mut behind = Vec::new();
        // Weighted batches charge the retained union as well.
        let workers = scheduler(test_lanes(0), 2, true);
        let mut jobs = vec![start_with_policy(&workers, &mut joined, &mut behind, || false).unwrap()];
        jobs.append(&mut behind);
        assert_eq!(jobs.len(), 4);
        let alone: Vec<Job> = (0..4).map(|_| single.start().unwrap()).collect();
        let state = |lanes: &Lanes| {
            let lane = &lanes.lanes[&1];
            (lanes.staged, lanes.clock, lane.clock, lane.running.len(), lane.reads.len())
        };
        assert_eq!(state(&joined), state(&single));
        assert_eq!(jobs.iter().map(|job| job.seq).collect::<Vec<_>>(), alone.iter().map(|job| job.seq).collect::<Vec<_>>());
        // The ready index knows what the lane has been charged: one that has
        // been charged with less comes first.
        for lanes in [&mut joined, &mut single] {
            lanes.lanes.get_mut(&2).unwrap().clock = 100;
            submit_to(lanes, 2, &small[..1], std::ptr::null_mut());
            assert_eq!(lanes.start().unwrap().lane, 2);
        }
    }

    /// The worker's own loop: everything lands, in whatever company.
    #[test]
    fn a_worker_finishes_a_queue_of_neighbours() {
        let (content, pieces) = pieces(48, 3);
        let source = Source::new(&content);
        let mut outs: Vec<Vec<u8>> = pieces.iter().map(|(.., whole)| vec![0; whole.len()]).collect();
        let requests: Vec<Request> = pieces
            .iter()
            .zip(&mut outs)
            .map(|(&(options, at, stored, _), out)| request(source.0.cast(), options, at, stored, out))
            .collect();
        let array = status_array_for_test(48);
        let mut lanes = test_lanes(STAGING);
        lanes.lanes.insert(1, Lane::new(0, 128));
        submit_to(&mut lanes, 1, &requests, array);
        let scheduler: &'static Scheduler = Box::leak(Box::new(scheduler(lanes, 2, true)));
        for _ in 0..2 {
            // (they wait for more work until the process ends)
            std::thread::spawn(move || work(scheduler));
        }
        wait_until_idle(scheduler);
        for (i, (.., whole)) in pieces.iter().enumerate() {
            assert_eq!(status_result(array, i as u32), S_OK, "piece {i}");
            assert!(outs[i] == *whole, "piece {i}");
        }
        release(array);
    }

    fn wait_until_idle(scheduler: &Scheduler) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut lanes = scheduler.lock();
        while lanes.lanes.values().any(|lane| !lane.reads.is_empty() || !lane.running.is_empty()) {
            assert!(std::time::Instant::now() < deadline, "the workers do not finish");
            let wait = std::time::Duration::from_millis(100);
            lanes = scheduler.finished.wait_timeout(lanes, wait).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    #[test]
    fn a_read_of_a_file_raises_the_thread_and_one_of_memory_does_not() {
        if larp_core::wine::on_wine() {
            return;
        }
        let source = Source::new(&[3; 64]);
        std::thread::spawn({
            let file = source.0 as usize;
            move || {
                let mut out = [0; 64];
                let from_file = request(file as *const c_void, 0, 0, 64, &mut out);
                assert!(read_file_bytes(&from_file).is_ok());
                assert_eq!(RAISES.get(), 1);
                let bytes = [1u8; 64];
                let memory = Request { options: MEMORY_SOURCE, source: bytes.as_ptr().cast(), ..from_file };
                assert_eq!(read_into(&memory, &mut [0; 64]), Ok(()));
                assert_eq!(RAISES.get(), 1);
            }
        })
        .join()
        .unwrap();
    }

    /// A file of `size` bytes in `LARP_TEST_READ_DIR` (the first folder, if it
    /// names several), deleted with it.
    pub(in super::super) struct BenchFile {
        path: PathBuf,
    }

    impl BenchFile {
        /// Neighbouring zlib streams of [`Self::blobs`], over and over.
        pub(in super::super) fn new(size: usize) -> Option<BenchFile> {
            use std::io::Write;
            let dirs = std::env::var_os("LARP_TEST_READ_DIR");
            let Some(dir) = dirs.and_then(|dirs| std::env::split_paths(&dirs).next()) else {
                println!("skipped: LARP_TEST_READ_DIR names no folder");
                return None;
            };
            let bench = BenchFile { path: dir.join(format!("larp-read-bench-{}", std::process::id())) };
            let mut file = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&bench.path).unwrap());
            let blobs = Self::blobs();
            let mut written = 0;
            for blob in blobs.iter().cycle() {
                if written + blob.len() > size {
                    break;
                }
                file.write_all(blob).unwrap();
                written += blob.len();
            }
            file.write_all(&vec![0; size - written]).unwrap();
            file.into_inner().unwrap().sync_all().unwrap();
            Some(bench)
        }

        pub(in super::super) fn open(&self) -> std::fs::File {
            std::fs::File::open(&self.path).unwrap()
        }

        /// 64 pieces of 64 KiB unpacked, each about half of that stored.
        fn blobs() -> Vec<Vec<u8>> {
            let mut random = 0x9E37_79B9_7F4A_7C15u64;
            (0..64)
                .map(|_| {
                    let whole: Vec<u8> = (0..UNPACKED)
                        .map(|i| {
                            random ^= random << 13;
                            random ^= random >> 7;
                            random ^= random << 17;
                            if i % 2 == 0 { random as u8 } else { 0 }
                        })
                        .collect();
                    let mut packed = vec![0; UNPACKED * 2];
                    let mut deflate = zlib_rs::Deflate::new(1, true, 15);
                    let done = deflate.compress(&whole, &mut packed, zlib_rs::DeflateFlush::Finish).unwrap();
                    assert_eq!(done, zlib_rs::Status::StreamEnd);
                    packed.truncate(deflate.total_out() as usize);
                    packed
                })
                .collect()
        }
    }

    impl Drop for BenchFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    const UNPACKED: usize = 64 << 10;

    /// How fast the workers read and unpack a queue of neighbouring pieces
    /// past Windows' file cache, one by one and joined, turn about. In the folder
    /// `LARP_TEST_READ_DIR` (384 MiB, deleted afterwards). Run alone:
    /// `cargo test -p larp-hle --lib joined_reads_throughput -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore = "writes 384 MiB and reads it many times; run alone"]
    fn joined_reads_throughput() {
        const QUEUES: usize = 16;
        const ROUNDS: usize = 6;
        /// Of one queue's pieces, so many have a place of their own: one is
        /// written again long after its last read has landed.
        const PLACES: usize = 128;
        const SIZE: usize = 384 << 20;
        let Some(bench) = BenchFile::new(SIZE) else { return };
        println!("the drive pays for seeks: {:?}", seek_penalty(&bench.open()));
        let sizes: Vec<usize> = BenchFile::blobs().iter().map(Vec::len).collect();
        let mut at = 0;
        let mut pieces: Vec<(u64, u32)> = Vec::new();
        for &size in sizes.iter().cycle() {
            if at + size > SIZE {
                break;
            }
            pieces.push((at as u64, size as u32));
            at += size;
        }
        let mut out = vec![0u8; UNPACKED * PLACES * QUEUES];
        let file = instance(File::with(bench.open(), Some(false), None, true));
        for workers in [1usize, 4, 8, 12] {
            let mut run = |joins: bool| {
                let mut lanes = test_lanes(STAGING);
                // Each queue has its own part of the file, in runs of 32
                // pieces that lie apart.
                let part = pieces.len() / QUEUES;
                for (id, own) in pieces.chunks_exact(part).enumerate() {
                    lanes.insert_lane(id as u64, Lane::new(2, u16::MAX));
                    let runs: Vec<&[(u64, u32)]> = own.chunks(32).collect();
                    let requests: Vec<Request> = (0..runs.len())
                        .flat_map(|i| runs[i * 7 % runs.len()])
                        .enumerate()
                        .map(|(i, &(at, stored))| {
                            let to = (id * PLACES + i % PLACES) * UNPACKED;
                            request(file.cast(), ZLIB, at, stored, &mut out[to..to + UNPACKED])
                        })
                        .collect();
                    submit_to(&mut lanes, id as u64, &requests, std::ptr::null_mut());
                }
                let scheduler: &'static Scheduler = Box::leak(Box::new(scheduler(lanes, workers, joins)));
                let since = std::time::Instant::now();
                for _ in 0..workers {
                    std::thread::spawn(move || work(scheduler));
                }
                wait_until_idle(scheduler);
                SIZE as f64 / 1e6 / since.elapsed().as_secs_f64()
            };
            let mut speeds = [Vec::new(), Vec::new()];
            for round in 0..ROUNDS {
                for joins in if round % 2 == 0 { [false, true] } else { [true, false] } {
                    speeds[usize::from(joins)].push(run(joins));
                }
            }
            let [alone, joined] = speeds.map(|mut speeds| {
                speeds.sort_by(f64::total_cmp);
                (speeds[0], (speeds[ROUNDS / 2 - 1] + speeds[ROUNDS / 2]) / 2.0, speeds[ROUNDS - 1])
            });
            println!(
                "{workers} workers: one by one {:.0} MB/s stored ({:.0} to {:.0}), joined {:.0} ({:.0} to {:.0})",
                alone.1, alone.0, alone.2, joined.1, joined.0, joined.2
            );
        }
        release::<File>(file);
    }
}
