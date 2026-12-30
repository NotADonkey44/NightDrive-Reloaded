//! Refreshes of host copies that pass over title memory nothing was written in
//! (`LARP_COLD_SKIP=0` disables, `LARP_COLD_SKIP=alt` alternates; on by default).
//!
//! A refresh walks every 64 KiB page of its range and compares the asking the
//! copy last took the page at with the asking that last found it written
//! (`crate::shadow::Shadow::copy_stale`). A large copy that many submissions
//! refresh is walked whole each time, mostly to find nothing.
//!
//! The journal keeps, per 2 MiB chunk ([`CHUNK_PAGES`] pages of 64 KiB), a
//! mark that rises with every note of a write in it. A copy keeps per chunk
//! the mark seen when a walk of the whole chunk left every page [`fresh`].
//! While that mark has not moved, no page of the chunk can be stale, so the
//! chunk is passed over. What puts an older asking on a page outside such a
//! walk has the copy forget its chunk ([`forget`]).

use std::collections::BTreeMap;
use std::ops::Range;

/// Pages of a chunk: 2 MiB of 64 KiB pages.
pub(crate) const CHUNK_PAGES: usize = 32;

/// What `LARP_COLD_SKIP` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    On,
    /// Every other refresh, to compare the two in one run.
    Alternate,
}

fn mode_in(value: Option<&std::ffi::OsStr>) -> Mode {
    if value
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|text| larp_core::switch::match_word(text.trim().trim_matches('"'), &["alt"]).is_some())
    {
        return Mode::Alternate;
    }
    if larp_core::switch::asked_in("LARP_COLD_SKIP", value).unwrap_or(true) { Mode::On } else { Mode::Off }
}

/// `LARP_COLD_SKIP`, read once: a switch word, or `alt`; on unless set.
pub(crate) fn mode() -> Mode {
    static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| mode_in(std::env::var_os("LARP_COLD_SKIP").as_deref()))
}

/// Whether a page taken at asking `taken` (0: never) holds its last write,
/// found at asking `write` (0: none).
pub(crate) fn fresh(taken: u64, write: u64) -> bool {
    taken != 0 && write <= taken
}

/// The journal's written pages (`page -> asking`), with a mark for each chunk
/// that rises whenever one of its pages is noted. Both are read and changed
/// under the journal's lock, so a reader sees them as of one moment.
pub(crate) struct Written {
    pages: BTreeMap<usize, u64>,
    /// Chunk to the count of `notes` at its last note.
    marks: BTreeMap<usize, u64>,
    notes: u64,
}

impl Written {
    pub(crate) const fn new() -> Self {
        Written { pages: BTreeMap::new(), marks: BTreeMap::new(), notes: 0 }
    }

    /// Notes `pages` found written at `asking`. A page given several times in
    /// a row is noted once, and a chunk is marked once for a row of its pages.
    pub(crate) fn note_all(&mut self, pages: impl IntoIterator<Item = usize>, asking: u64) {
        self.note_with(pages, asking, mode() != Mode::Off);
    }

    fn note_with(&mut self, pages: impl IntoIterator<Item = usize>, asking: u64, mark: bool) {
        let (mut last_page, mut last_chunk) = (usize::MAX, usize::MAX);
        for page in pages {
            if page == last_page {
                continue;
            }
            last_page = page;
            self.pages.insert(page, asking);
            let chunk = page / CHUNK_PAGES;
            if mark && chunk != last_chunk {
                last_chunk = chunk;
                self.notes += 1;
                self.marks.insert(chunk, self.notes);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn note(&mut self, page: usize, asking: u64) {
        self.note_with([page], asking, true);
    }

    /// Adds the pages of `[first, last)` that were written, each with its
    /// asking, to `out`, and to `marks` the marks of the chunks they are in.
    pub(crate) fn extend_noted(
        &self,
        first: usize,
        last: usize,
        marks: Option<&mut Vec<(usize, u64)>>,
        out: &mut Vec<(usize, u64)>,
    ) {
        if let Some(marks) = marks
            && first < last
        {
            let chunks = first / CHUNK_PAGES..last.div_ceil(CHUNK_PAGES);
            marks.extend(self.marks.range(chunks).map(|(&c, &m)| (c, m)));
        }
        out.extend(self.pages.range(first..last).map(|(&p, &w)| (p, w)));
    }
}

impl std::ops::Deref for Written {
    type Target = BTreeMap<usize, u64>;

    fn deref(&self) -> &Self::Target {
        &self.pages
    }
}

/// Pages `[first, last]` split at 2 MiB chunk boundaries.
pub(crate) fn spans(first: usize, last: usize) -> impl Iterator<Item = Range<usize>> {
    (first / CHUNK_PAGES..=last / CHUNK_PAGES).map(move |chunk| {
        (chunk * CHUNK_PAGES).max(first)..((chunk + 1) * CHUNK_PAGES).min(last + 1)
    })
}

/// Whether a refresh of `bytes` is long enough to hold a whole chunk: below
/// that the walk costs less than asking for the marks.
pub(crate) fn worth(bytes: usize) -> bool {
    bytes >= CHUNK_PAGES * crate::watch::PAGE
}

/// Has the chunk of `page`, of a copy whose first page is `base`, walked at
/// its next refresh.
pub(crate) fn forget(verified: &mut [u64], base: usize, page: usize) {
    if let Some(seen) = (page / CHUNK_PAGES)
        .checked_sub(base / CHUNK_PAGES)
        .and_then(|at| verified.get_mut(at))
    {
        *seen = 0;
    }
}

/// Per-chunk verification cursor for a single `copy_stale` pass.
pub(crate) struct Chunks<'a> {
    pages: Range<usize>,
    verified: &'a mut Vec<u64>,
    marks: &'a [(usize, u64)],
}

impl<'a> Chunks<'a> {
    /// Initializes a chunk cursor over `pages` using `verified` and journal `marks`.
    pub(crate) fn new(
        verified: &'a mut Vec<u64>,
        pages: Range<usize>,
        marks: &'a [(usize, u64)],
    ) -> Self {
        let count = pages
            .end
            .div_ceil(CHUNK_PAGES)
            .saturating_sub(pages.start / CHUNK_PAGES);
        verified.resize(count, 0);
        Chunks {
            pages,
            verified,
            marks,
        }
    }

    fn of(&self, page: usize) -> (usize, u64) {
        let chunk = page / CHUNK_PAGES;
        let mark = self
            .marks
            .binary_search_by_key(&chunk, |m| m.0)
            .map_or(0, |i| self.marks[i].1);
        (chunk.saturating_sub(self.pages.start / CHUNK_PAGES), mark)
    }

    /// True if every page of `span` was verified fresh and its chunk mark has
    /// not advanced since.
    pub(crate) fn unchanged(&self, span: &Range<usize>) -> bool {
        let (at, mark) = self.of(span.start);
        self.verified.get(at).is_some_and(|&v| v != 0 && mark < v)
    }

    /// Records completion of `span`: stores `mark + 1` if all pages in the
    /// copy's slice of this chunk were walked and left fresh.
    pub(crate) fn walked(&mut self, span: &Range<usize>, all_fresh: bool) {
        let chunk = span.start / CHUNK_PAGES;
        let whole = span.start <= (chunk * CHUNK_PAGES).max(self.pages.start)
            && span.end >= ((chunk + 1) * CHUNK_PAGES).min(self.pages.end);
        if all_fresh && whole {
            let (at, mark) = self.of(span.start);
            if let Some(slot) = self.verified.get_mut(at) {
                *slot = mark + 1;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    struct Rig {
        pages: Range<usize>,
        copied: Vec<u64>,
        verified: Vec<u64>,
        written: Written,
        asked: u64,
    }

    type Walk = (Vec<Range<usize>>, usize);

    impl Rig {
        fn new(base: usize, pages: usize) -> Self {
            Rig {
                pages: base..base + pages,
                copied: vec![0; pages],
                verified: Vec::new(),
                written: Written::new(),
                asked: 0,
            }
        }

        fn ask(&mut self) -> u64 {
            self.asked += 1;
            self.asked
        }

        fn write(&mut self, page: usize) {
            let asking = self.ask();
            self.written.note(page, asking);
        }

        fn refresh(&mut self, first: usize, last: usize, skip: bool) -> Walk {
            let now = self.ask();
            self.refresh_at(now, first, last, skip, |_| true)
        }

        fn refresh_at(
            &mut self,
            now: u64,
            first: usize,
            last: usize,
            skip: bool,
            whole: impl Fn(usize) -> bool,
        ) -> Walk {
            let mut marks = Vec::new();
            let mut noted = Vec::new();
            self.written
                .extend_noted(first, last + 1, skip.then_some(&mut marks), &mut noted);
            let written: BTreeMap<_, _> = noted.into_iter().collect();
            let mut chunks =
                skip.then(|| Chunks::new(&mut self.verified, self.pages.clone(), &marks));
            let (mut runs, mut run, mut passed) = (Vec::new(), None, 0);
            for span in spans(first, last) {
                if chunks.as_ref().is_some_and(|c| c.unchanged(&span)) {
                    runs.extend(run.take().map(|a| a..span.start));
                    passed += span.len();
                    continue;
                }
                let mut all_fresh = true;
                for page in span.clone() {
                    let write = written.get(&page).copied().unwrap_or(0);
                    let at = &mut self.copied[page - self.pages.start];
                    if !fresh(*at, write) {
                        if whole(page) {
                            *at = now;
                        }
                        all_fresh &= fresh(*at, write);
                        run.get_or_insert(page);
                    } else {
                        runs.extend(run.take().map(|a| a..page));
                    }
                }
                if let Some(chunks) = chunks.as_mut() {
                    chunks.walked(&span, all_fresh);
                }
            }
            runs.extend(run.map(|a| a..last + 1));
            (runs, passed)
        }
    }

    #[test]
    fn spans_are_cut_where_chunks_begin() {
        assert_eq!(spans(5, 5).collect::<Vec<_>>(), [5..6]);
        assert_eq!(
            spans(31, 64).collect::<Vec<_>>(),
            [31..32, 32..64, 64..65]
        );
    }

    #[test]
    fn the_first_walk_takes_all_and_the_next_passes_over_all() {
        let mut r = Rig::new(40, 100);
        assert_eq!(r.refresh(40, 139, true), (vec![40..140], 0));
        assert_eq!(r.refresh(40, 139, true), (vec![], 100));
    }

    #[test]
    fn a_write_has_its_chunk_walked_and_no_other() {
        let mut r = Rig::new(0, 128);
        r.refresh(0, 127, true);
        r.write(70);
        assert_eq!(r.refresh(0, 127, true), (vec![70..71], 96));
        assert_eq!(r.refresh(0, 127, true), (vec![], 128));
    }

    #[test]
    fn a_chunk_walked_in_part_is_not_remembered() {
        let mut r = Rig::new(0, 64);
        r.refresh(0, 39, true);
        assert_eq!(r.refresh(0, 63, true), (vec![40..64], 32));
    }

    #[test]
    fn a_page_taken_in_part_keeps_its_chunk_walked() {
        let mut r = Rig::new(0, 32);
        let now = r.ask();
        r.refresh_at(now, 0, 31, true, |p| p != 5);
        assert_eq!(r.refresh(0, 31, true), (vec![5..6], 0));
    }

    #[test]
    fn a_write_numbered_after_the_standing_asking_keeps_its_chunk_walked() {
        let mut r = Rig::new(0, 32);
        r.refresh(0, 31, true);
        let standing = r.ask();
        r.write(3);
        for _ in 0..2 {
            assert_eq!(
                r.refresh_at(standing, 0, 31, true, |_| true),
                (vec![3..4], 0)
            );
        }
        assert_eq!(r.refresh(0, 31, true), (vec![3..4], 0));
        assert_eq!(r.refresh(0, 31, true), (vec![], 32));
    }

    #[test]
    fn a_passed_over_chunk_ends_a_run_where_it_starts() {
        let mut r = Rig::new(0, 96);
        r.refresh(32, 63, true);
        assert_eq!(r.refresh(0, 95, true), (vec![0..32, 64..96], 32));
    }

    #[test]
    fn the_same_runs_with_and_without_the_skip() {
        let (mut on, mut off) = (Rig::new(17, 300), Rig::new(17, 300));
        let mut x: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        let (mut standing, mut passed) = (None, 0);
        for _ in 0..20_000 {
            match next(8) {
                0 | 1 => {
                    let p = 17 + next(300);
                    on.write(p);
                    off.write(p);
                }
                2 => {
                    let asking = on.ask();
                    assert_eq!(asking, off.ask());
                    standing = Some(asking);
                }
                3 => standing = None,
                _ => {
                    let a = 17 + next(300);
                    let b = (a + next(200)).min(316);
                    let new = on.ask();
                    assert_eq!(new, off.ask());
                    let now = standing.unwrap_or(new);
                    let (head, tail) = (next(2) == 0, next(2) == 0);
                    let whole = move |p| !(p == a && head || p == b && tail);
                    let (runs_on, skipped) = on.refresh_at(now, a, b, true, whole);
                    let (runs_off, none) = off.refresh_at(now, a, b, false, whole);
                    assert_eq!(runs_on, runs_off);
                    assert_eq!(on.copied, off.copied);
                    assert_eq!(none, 0);
                    passed += skipped;
                }
            }
        }
        assert!(passed > 0);
    }

    #[test]
    fn every_note_moves_its_chunks_mark_and_none_while_off() {
        let read = |w: &Written, last: usize| {
            let (mut marks, mut noted) = (Vec::new(), Vec::new());
            w.extend_noted(0, last, Some(&mut marks), &mut noted);
            (marks, noted)
        };
        let mut w = Written::new();
        w.note_with([3, 3, 4], 9, false);
        assert_eq!(read(&w, 64), (vec![], vec![(3, 9), (4, 9)]));
        w.note_with([3, 3, 5, 33], 10, true);
        assert_eq!(read(&w, 64), (vec![(0, 1), (1, 2)], vec![(3, 10), (4, 9), (5, 10), (33, 10)]));
        // The same pages at the same asking are a new note all the same.
        w.note(3, 10);
        assert_eq!(read(&w, 32).0, [(0, 3)]);
        assert_eq!(read(&w, 0), (vec![], vec![]));
        assert_eq!(w.get(&33), Some(&10), "read as the map it holds");
    }

    #[test]
    fn the_switch_takes_the_usual_words_and_alt() {
        for (value, mode) in [
            (None, Mode::On),
            (Some(""), Mode::On),
            (Some("1"), Mode::On),
            (Some("what"), Mode::On),
            (Some("0 "), Mode::Off),
            (Some("\"0\""), Mode::Off),
            (Some("No"), Mode::Off),
            (Some("ALT"), Mode::Alternate),
            (Some("\"alt\""), Mode::Alternate),
        ] {
            assert_eq!(mode_in(value.map(std::ffi::OsStr::new)), mode, "{value:?}");
        }
    }
}

/// Refreshes of real write-watched memory, through the copy's own code.
#[cfg(test)]
mod refresh_tests {
    use super::super::{PAGE, Shadow};
    use super::CHUNK_PAGES;
    use crate::host::pix_test_support::mock_resource;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };

    /// `windows-sys` does not name it.
    const MEM_WRITE_WATCH: u32 = 0x20_0000;

    /// Pages of memory, given back at the end.
    struct Memory(*mut u8, usize);
    // SAFETY: plain memory, reached through raw pointers alone.
    unsafe impl Send for Memory {}
    // SAFETY: as above.
    unsafe impl Sync for Memory {}

    impl Memory {
        fn new(pages: usize, watched: bool) -> Memory {
            let kind = MEM_RESERVE | MEM_COMMIT | if watched { MEM_WRITE_WATCH } else { 0 };
            // SAFETY: a new allocation.
            let at = unsafe { VirtualAlloc(std::ptr::null(), pages * PAGE, kind, PAGE_READWRITE) };
            assert!(!at.is_null());
            if watched {
                // Memory the title has used. The first read of a page never
                // touched can count as a write of it.
                // SAFETY: the whole new allocation.
                unsafe { at.cast::<u8>().write_bytes(0, pages * PAGE) };
            }
            Memory(at.cast(), pages * PAGE)
        }

        fn write(&self, at: usize, value: u64) {
            assert!(at + 8 <= self.1 && at.is_multiple_of(8));
            // SAFETY: inside the allocation, and aligned.
            unsafe { (*self.0.add(at).cast::<std::sync::atomic::AtomicU64>()).store(value, std::sync::atomic::Ordering::Release) }
        }

        fn bytes(&self, from: usize, to: usize) -> &[u8] {
            assert!(from <= to && to <= self.1);
            // SAFETY: inside the allocation; the callers read while nothing writes.
            unsafe { std::slice::from_raw_parts(self.0.add(from), to - from) }
        }
    }

    impl Drop for Memory {
        fn drop(&mut self) {
            // SAFETY: allocated by `new`, and given back once.
            unsafe { VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
        }
    }

    /// A copy of `len` bytes of `title` from `first` on, held in `data`.
    fn copy_of(title: &Memory, first: usize, len: usize, data: &Memory) -> Shadow {
        Shadow::new(mock_resource(), data.0, 0, title.0 as u64 + first as u64, len as u64)
    }

    fn random(mut seed: u64) -> impl FnMut(usize) -> usize {
        move |n| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        }
    }

    /// The kernel's word on pages that are only read: none once they were
    /// written, and possibly all of them if they never were.
    #[test]
    fn reading_used_memory_is_no_write() {
        let title = Memory::new(CHUNK_PAGES, true);
        let (from, to) = (title.0 as usize, title.0 as usize + title.1);
        let mut written = Vec::new();
        let first = crate::watch::writes_into(from, to, &mut written).expect("watched memory");
        assert_eq!(written.len(), CHUNK_PAGES);
        std::hint::black_box(title.bytes(0, title.1).iter().map(|&b| b as usize).sum::<usize>());
        crate::watch::writes_into(from, to, &mut written).expect("watched memory");
        assert!(written.iter().all(|&(_, asking)| asking <= first));
    }

    /// Two copies of the same memory, one passing over unwritten chunks and
    /// one walking every page, take the same bytes at every refresh.
    #[test]
    fn a_copy_that_passes_over_chunks_takes_what_one_that_walks_takes() {
        const PAGES: usize = 4 * CHUNK_PAGES;
        let title = Memory::new(PAGES, true);
        // The copy begins and ends inside a chunk, and ends inside a page.
        let (first, len) = (5 * PAGE, (PAGES - 12) * PAGE - 0x3000);
        let (held, plain) = (Memory::new(PAGES, false), Memory::new(PAGES, false));
        let (skips, walks) = (copy_of(&title, first, len, &held), copy_of(&title, first, len, &plain));
        let mut next = random(0x1576_9E37_79B9_7F4A);
        let whole = (title.0 as usize + first, title.0 as usize + first + len);
        for step in 0..1500u64 {
            if next(3) == 0 {
                title.write(next(title.1 / 8) * 8, step + 1);
                continue;
            }
            let (from, to) = match next(3) {
                0 => whole,
                _ => {
                    let from = whole.0 + next(len);
                    (from, from + 1 + next(whole.1 - from))
                }
            };
            let taken = if next(2) == 0 {
                (skips.update_free_by(from, to, true), walks.update_free_by(from, to, false))
            } else {
                let walked = walks.update_free_by(from, to, false);
                (skips.update_free_by(from, to, true), walked)
            };
            assert_eq!(taken.0, taken.1, "step {step}");
            let (a, b) = (from - whole.0, to - whole.0);
            assert!(held.bytes(a, b) == title.bytes(first + a, first + b), "stale bytes at step {step}");
        }
        skips.update_free_by(whole.0, whole.1, true);
        assert!(skips.verified.lock().unwrap().iter().all(|&seen| seen != 0), "a whole refresh leaves every chunk seen");
    }

    /// While several threads refresh one copy and another writes, nothing
    /// written is passed over: the refresh after the last write has it all.
    #[test]
    fn refreshes_beside_writes_lose_no_page() {
        const PAGES: usize = 3 * CHUNK_PAGES;
        let (title, held) = (Memory::new(PAGES, true), Memory::new(PAGES, false));
        let copy = copy_of(&title, 0, title.1, &held);
        let base = title.0 as usize;
        for round in 0..12u64 {
            std::thread::scope(|s| {
                for thread in 0..3u64 {
                    let copy = &copy;
                    s.spawn(move || {
                        let mut next = random(0x5EED_0001 + round * 8 + thread);
                        for _ in 0..60 {
                            let from = next(PAGES) * PAGE;
                            let to = if next(2) == 0 { PAGES * PAGE } else { from + (1 + next(PAGES - from / PAGE)) * PAGE };
                            copy.update_free_by(base + from, base + to, true);
                        }
                    });
                }
                let title = &title;
                s.spawn(move || {
                    let mut next = random(0xA11C_E000 + round);
                    for i in 0..400u64 {
                        title.write(next(title.1 / 8) * 8, (round << 32) + i + 1);
                    }
                });
            });
            copy.update_free_by(base, base + title.1, true);
            assert!(held.bytes(0, held.1) == title.bytes(0, title.1), "round {round}");
        }
    }

    /// A merge that asked before a refresh and notes its page after it takes
    /// the refresh's note back: the chunk is not passed over for it.
    #[test]
    fn a_page_a_merge_took_earlier_is_looked_at_again() {
        let (title, held) = (Memory::new(CHUNK_PAGES, true), Memory::new(CHUNK_PAGES, false));
        let copy = copy_of(&title, 0, title.1, &held);
        let (from, to) = (title.0 as usize, title.0 as usize + title.1);
        assert_eq!(copy.update_free_by(from, to, true), title.1);
        let page = from / PAGE + 7;
        let earlier = copy.copied.lock().unwrap()[7];
        title.write(7 * PAGE, 1);
        assert_eq!(copy.update_free_by(from, to, true), PAGE);
        assert_eq!(copy.update_free_by(from, to, true), 0);
        copy.note_merged(page, earlier);
        assert_eq!(copy.update_free_by(from, to, true), PAGE);
        assert_eq!(copy.update_free_by(from, to, true), 0);
    }

    /// Not a check: a refresh with nothing to take, by the walk and by the
    /// marks (`cargo test --release -p larp-gpu -- --ignored --nocapture
    /// --exact shadow::cold_skip::refresh_tests::time_refreshes_with_nothing_written`).
    #[test]
    #[ignore = "benchmark"]
    fn time_refreshes_with_nothing_written() {
        const PAGES: usize = 64 * CHUNK_PAGES;
        for (what, every) in [("every page written once", 1), ("one page in 16 written once", 16)] {
            let (title, held) = (Memory::new(PAGES, true), Memory::new(PAGES, false));
            for page in (0..PAGES).step_by(every) {
                title.write(page * PAGE, 1);
            }
            let copy = copy_of(&title, 0, title.1, &held);
            let base = title.0 as usize;
            copy.update_free_by(base, base + title.1, true);
            // One asking for all, as a submission's.
            crate::watch::ask_once(&[(base, base + title.1)]);
            for pages in [1, 4, 16, 32, 64, 256, 1024, PAGES] {
                let runs = (400_000 / pages).clamp(200, 40_000);
                let mut best = [f64::MAX; 2];
                for _ in 0..7 {
                    for (use_marks, best) in [false, true].into_iter().zip(&mut best) {
                        let started = std::time::Instant::now();
                        for _ in 0..runs {
                            std::hint::black_box(copy.update_free_by(base, base + pages * PAGE, use_marks));
                        }
                        *best = best.min(started.elapsed().as_nanos() as f64 / runs as f64);
                    }
                }
                println!("{what}: {pages} pages: walk {:.0} ns, marks {:.0} ns", best[0], best[1]);
            }
            crate::watch::ask_once_end();
        }
    }

    /// Not a check: what the marks add to noting a frame's written pages.
    #[test]
    #[ignore = "benchmark"]
    fn time_noting_written_pages() {
        for (what, step) in [("in a row", 1), ("one per chunk", CHUNK_PAGES)] {
            let mut best = [f64::MAX; 2];
            for _ in 0..9 {
                for (mark, best) in [false, true].into_iter().zip(&mut best) {
                    let mut written = super::Written::new();
                    let started = std::time::Instant::now();
                    for asking in 1..200 {
                        written.note_with((0..2048 * step).step_by(step), asking, mark);
                    }
                    *best = best.min(started.elapsed().as_nanos() as f64 / (199.0 * 2048.0));
                    std::hint::black_box(&written);
                }
            }
            println!("pages {what}: {:.1} ns a page without marks, {:.1} ns with", best[0], best[1]);
        }
    }
}
