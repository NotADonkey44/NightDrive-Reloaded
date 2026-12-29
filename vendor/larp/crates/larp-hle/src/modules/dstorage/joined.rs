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

/// [`Lanes::start`], with the reads that go along with the one it starts in
/// `behind`.
pub(super) fn start(scheduler: &Scheduler, lanes: &mut Lanes, behind: &mut Vec<Job>) -> Option<Job> {
    let first = lanes.start()?;
    if scheduler.joins {
        lanes.take_behind(&first, scheduler.workers_started.load(Ordering::Relaxed), behind);
    }
    Some(first)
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
    let from = first.request.offset;
    let last = behind.last().map_or(&*first.request, |job| &*job.request);
    // At most TOGETHER bytes ([`Piece::goes_on_with`]), or `first` alone.
    let size = (last.offset - from) as u32 + last.source_size;
    // What the read brought; none before it, and if it failed.
    let mut bytes: Option<ScratchBuf> = None;
    let mut lanes = run_job(
        scheduler,
        first,
        |request, into| {
            // In here `first` holds the file, and a panic is caught.
            bytes = read_file_bytes(&Request { options: 0, source_size: size, ..*request }).ok();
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

    /// What goes along with the first of `requests`, in a lane of its own.
    fn taken(requests: &[Request], workers: usize, change: impl FnOnce(&mut Lanes)) -> usize {
        let mut lanes = lane_of(requests, std::ptr::null_mut());
        change(&mut lanes);
        let mut behind = Vec::new();
        start(&scheduler(test_lanes(0), workers, true), &mut lanes, &mut behind).expect("the first read");
        behind.len()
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
        let mut jobs = vec![start(&scheduler(test_lanes(0), 2, true), &mut joined, &mut behind).unwrap()];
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
