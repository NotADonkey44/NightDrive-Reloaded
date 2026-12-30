//! What the medium panel shows ([`Figures`]), figured from the frames recorded while it shows and
//! from counts kept elsewhere: the rates, the last pictures' times with the guide lines they are
//! held against, what runs (frame generation, the upscaler, ray tracing) and the last second's
//! times of the card and the processor.

use std::collections::VecDeque;

use super::super::perf::PresentCount;
use super::super::steps;

/// The looks at the counts the rates are over: the last second's, at one each half second.
const LOOKS: usize = 3;
/// The graph has this many places, and the pictures of at least [`GRAPH_MS`]: a fast title's are
/// more than the places and share them ([`thinned`]).
pub(super) const PLACES: usize = 120;
const GRAPH_MS: f64 = 2000.0;
/// What ran in this while runs: an upscaler that misses a frame or two does not make its chip
/// blink.
const RUNS_MS: f64 = 1000.0;

/// The figures of the moment, taken every half second. What is not measured is `None`.
#[derive(Clone, Debug, Default)]
pub(super) struct Figures {
    /// The title's frames a second.
    pub title_fps: Option<f64>,
    /// The swap chain's pictures a second, only while frame generation runs.
    pub shown_fps: Option<f64>,
    /// What generates frames, and how many are shown for each of the title's.
    pub generator: Option<(&'static str, u32)>,
    /// What upscales the title's frames.
    pub upscaler: Option<&'static str>,
    /// Whether the title traces rays.
    pub rays: bool,
    /// The last pictures' times in ms, oldest first: with frame generation the shown ones', where
    /// its presenter measures them, else the title's frames'.
    pub times: Vec<f32>,
    /// Frame generation runs, but [`Self::times`] and [`Self::low1_fps`] are the title's frames':
    /// what presents the generated ones does not say when.
    pub title_only: bool,
    /// The middle one of them.
    pub median: f32,
    /// The guide lines the graph is held against, an index into [`GUIDES`].
    pub guide: usize,
    /// Of the title's mean frame time of the last second: the card's busy time, and an estimate of
    /// the processor's (`super::super::perf::frame_ms`).
    pub card_ms: Option<f32>,
    pub cpu_ms: Option<f32>,
    /// The rate of the slowest hundredth of the last minute's pictures, of the same as
    /// [`Self::times`].
    pub low1_fps: Option<f64>,
}

/// The guide lines, by the upper one: the lower one, and what each is written as. The upper one is
/// the frame time of 120, 60, 30, 20 and 15 pictures a second.
pub(super) const GUIDES: [[(f32, &str); 2]; 5] = [
    [(8.3, "8.3"), (4.2, "4.2")],
    [(16.6, "16.6"), (8.3, "8.3")],
    [(33.3, "33.3"), (16.6, "16.6")],
    [(50.0, "50"), (33.3, "33.3")],
    [(66.6, "66.6"), (33.3, "33.3")],
];

/// The pair shown before the first frames are counted.
const FIRST_GUIDE: usize = 1;

/// The guide lines for frames that usually take `median` ms, `now` the ones shown (`None` at the
/// first look): the lowest pair whose upper line is not far under them. The pair shown stays while
/// the median is a little outside of it, so that a rate at the border does not make the graph jump
/// at each look.
fn guide(now: Option<usize>, median: f32) -> usize {
    let fits = |i: usize, room: f32| median <= GUIDES[i][0].0 * room;
    let first = |room: f32| (0..GUIDES.len()).find(|&i| fits(i, room)).unwrap_or(GUIDES.len() - 1);
    match now {
        Some(now) if !fits(now, 1.3) => first(1.2),
        Some(now) => first(1.1).min(now),
        None => first(1.2),
    }
}

/// The title's and the swap chain's rates a second between two looks: when (ms), the presents'
/// count and the title's frames so far.
fn rates(first: (f64, PresentCount, u64), last: (f64, PresentCount, u64)) -> (Option<f64>, Option<f64>) {
    let secs = (last.0 - first.0) / 1000.0;
    if secs <= 0.0 {
        return (None, None);
    }
    let rate = |n: u64| n as f64 / secs;
    (last.2.checked_sub(first.2).map(rate), last.1.since(first.1).map(rate))
}

/// The middle one of the frame times.
fn median(times: &[f32]) -> f32 {
    if times.is_empty() {
        return 0.0;
    }
    let mut sorted = times.to_vec();
    *sorted.select_nth_unstable_by(times.len() / 2, f32::total_cmp).1
}

/// A frame that takes half again as long as the usual one is a spike (the full panel's rule).
pub(super) fn spike(ms: f32, median: f32) -> bool {
    ms > 1.5 * median
}

/// At most `places` of the times, oldest first: with more frames than places each place has the
/// longest of the frames that share it, so that no spike is lost.
pub(super) fn thinned(times: &[f32], places: usize) -> Vec<f32> {
    let n = times.len();
    if n <= places {
        return times.to_vec();
    }
    let longest = |i: usize| times[i * n / places..(i + 1) * n / places].iter().copied().fold(0.0, f32::max);
    (0..places).map(longest).collect()
}

/// The upscaler's chip, from what ran of late: DLSS's features (its ray reconstruction, if `rr`),
/// or another library's (`other`), named by the upscaler that answers (`answers`, `crate::dlss`'s
/// number).
fn upscaler(dlss: bool, rr: bool, other: bool, answers: u32) -> Option<&'static str> {
    match (dlss, other) {
        (true, _) => Some(if rr { "DLSS RR" } else { "DLSS" }),
        (_, true) => Some(match answers {
            crate::dlss::DITTO => "DittoSR",
            crate::dlss::XESS => "XeSS",
            _ => "FSR",
        }),
        _ => None,
    }
}

/// A count of what runs, and when it last moved. (Reports of a diagnostics build set the counts
/// back to 0: any change but to 0 is work done.)
struct Runs {
    count: u64,
    moved: Option<f64>,
}

impl Runs {
    fn new(count: u64) -> Self {
        Self { count, moved: None }
    }

    /// Whether it ran within [`RUNS_MS`] of `now`.
    fn look(&mut self, count: u64, now: f64) -> bool {
        if count != self.count && count != 0 {
            self.moved = Some(now);
        }
        self.count = count;
        self.moved.is_some_and(|at| now - at <= RUNS_MS)
    }
}

/// DLSS's evaluations so far, the FidelityFX runtime's with XeSS's, and the title's dispatches
/// that trace rays.
fn counts() -> [u64; 3] {
    [crate::dlss::evaluated(), crate::fsr::evaluated() + crate::xess::evaluated(), crate::rt::traced()]
}

/// The last minute's pictures: when each ended (ms, on a clock of their own) and its time.
type Minute = VecDeque<(f64, f32)>;

/// The pictures shown while frame generation runs, by [`steps`].
struct Shown {
    /// The steps taken so far.
    from: u64,
    /// The route ([`steps::token`]) of those kept.
    token: u32,
    minute: Minute,
    /// The last looks in a row at which there were no new ones.
    none: u32,
}

impl Shown {
    /// Those of the route `token` shown since the last look too, if `count`ed; none are kept from
    /// another route, or where nobody times the pictures. After two looks without any none are kept
    /// either: the title's frames are presented as they are for longer. (One look without any is a
    /// hitch of the title's: the look comes with the first frame after it, whose pictures are not
    /// shown yet.)
    fn look(&mut self, token: u32, count: bool, new: impl ExactSizeIterator<Item = f32>) {
        if self.token != token {
            self.token = token;
            self.minute.clear();
            self.none = 0;
        }
        self.none = if new.len() == 0 { self.none + 1 } else { 0 };
        if !count || token & 7 == 0 || self.none > 1 {
            self.minute.clear();
            return;
        }
        for ms in new {
            let at = self.minute.back().map_or(0.0, |last| last.0) + f64::from(ms);
            self.minute.push_back((at, ms));
        }
        let now = self.minute.back().map_or(0.0, |last| last.0);
        while self.minute.front().is_some_and(|f| now - f.0 > super::MINUTE_MS) {
            self.minute.pop_front();
        }
    }
}

/// The times of a minute's last pictures: [`GRAPH_MS`] of them, and at least [`PLACES`] if there
/// are that many.
fn last(minute: &Minute) -> Vec<f32> {
    let now = minute.back().map_or(0.0, |last| last.0);
    let n = minute.iter().rev().enumerate().take_while(|(i, f)| *i < PLACES || now - f.0 < GRAPH_MS).count();
    minute.range(minute.len() - n..).map(|f| f.1).collect()
}

/// What is kept from look to look while the medium panel shows.
pub(super) struct Past {
    /// The title's frames since the panel shows.
    frames: u64,
    /// The last [`LOOKS`]: when, the presents' count and the title's frames.
    looks: VecDeque<(f64, PresentCount, u64)>,
    guide: Option<usize>,
    /// Of each of [`counts`].
    runs: [Runs; 3],
    shown: Shown,
}

impl Past {
    /// The panel shows from `now` (ms since the record's start) on.
    pub(super) fn new(now: f64, presents: PresentCount) -> Self {
        let mut looks = VecDeque::with_capacity(LOOKS + 1);
        looks.push_back((now, presents, 0));
        let shown = Shown { from: steps::now(), token: steps::token(), minute: Minute::new(), none: 0 };
        Self { frames: 0, looks, guide: None, runs: counts().map(Runs::new), shown }
    }

    /// One of the title's frames.
    pub(super) fn frame(&mut self) {
        self.frames += 1;
    }

    /// When the last look was.
    pub(super) fn looked(&self) -> f64 {
        self.looks.back().map_or(0.0, |l| l.0)
    }

    /// The figures at `now`; `minute`: the title's frames of the last minute, oldest first.
    pub(super) fn figures(&mut self, now: f64, presents: PresentCount, minute: &Minute) -> Figures {
        self.looks.push_back((now, presents, self.frames));
        while self.looks.len() > LOOKS {
            self.looks.pop_front();
        }
        let (title_fps, shown_fps) = rates(self.looks[0], self.looks[self.looks.len() - 1]);
        let generator = match super::super::perf::generation() {
            (times, name, _) if times > 1 => Some((name, times)),
            _ => None,
        };

        // (As the title's frames, the first shown ones are not counted.)
        let token = steps::token();
        let new: Vec<f32> = steps::take(&mut self.shown.from, token).collect();
        self.shown.look(token, generator.is_some() && now >= super::WARM_MS, new.into_iter());
        let measured = !self.shown.minute.is_empty();
        let minute = if measured { &self.shown.minute } else { minute };
        let times = last(minute);
        let median = median(&times);
        if !times.is_empty() {
            self.guide = Some(guide(self.guide, median));
        }

        let counts = counts();
        let [dlss, ffx, rays] = [0, 1, 2].map(|i| self.runs[i].look(counts[i], now));
        let [card_ms, cpu_ms] = super::super::perf::frame_ms();
        Figures {
            title_fps,
            shown_fps: generator.and(shown_fps),
            generator,
            upscaler: upscaler(dlss, crate::rr::running(), ffx, crate::dlss::upscaler()),
            rays,
            title_only: generator.is_some() && !measured && !times.is_empty(),
            times,
            median,
            guide: self.guide.unwrap_or(FIRST_GUIDE),
            card_ms,
            cpu_ms,
            low1_fps: super::super::perf::frame_lows(minute.iter().map(|f| f.1)).map(|[ms, _, _]| 1000.0 / f64::from(ms)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rates_are_the_titles_frames_and_the_swap_chains_pictures() {
        let layer = PresentCount::Layer;
        assert_eq!(rates((500.0, layer(100), 40), (1500.0, layer(158), 69)), (Some(29.0), Some(58.0)));
        assert_eq!(rates((0.0, layer(0), 0), (500.0, layer(60), 60)), (Some(120.0), Some(120.0)));
        // The count changed hands between the looks: its rate is not known, the title's is.
        assert_eq!(rates((0.0, layer(9), 0), (1000.0, PresentCount::Proxy(40), 30)), (Some(30.0), None));
        assert_eq!(rates((7.0, layer(9), 1), (7.0, layer(9), 1)), (None, None));
    }

    #[test]
    fn the_guide_lines_are_near_the_usual_frame_time() {
        let upper = |median: f32| GUIDES[guide(None, median)][0].1;
        for (median, line) in [
            (2.1, "8.3"),
            (6.9, "8.3"),
            (8.4, "8.3"),
            (11.1, "16.6"),
            (17.2, "16.6"),
            (25.0, "33.3"),
            (34.5, "33.3"),
            (48.0, "50"),
            (66.0, "66.6"),
            (200.0, "66.6"),
        ] {
            assert_eq!(upper(median), line, "{median} ms");
        }
    }

    #[test]
    fn the_guide_lines_stay_while_the_frame_time_sways_over_a_border() {
        // 16.6 x 1.2 is 19.9 ms: a first look on either side of it takes another pair.
        assert_eq!((guide(None, 19.5), guide(None, 20.5)), (1, 2));
        let mut now = guide(None, 19.5);
        for median in [20.5, 19.5, 21.0, 19.0, 21.5] {
            now = guide(Some(now), median);
            assert_eq!(now, 1, "{median} ms");
        }
        // Well past it the pair follows, and stays there in turn.
        now = guide(Some(now), 22.0);
        assert_eq!(now, 2);
        for median in [20.5, 19.0, 21.0] {
            now = guide(Some(now), median);
            assert_eq!(now, 2, "{median} ms");
        }
        assert_eq!(guide(Some(now), 17.0), 1);
        // Over two borders at once, in either direction.
        assert_eq!((guide(Some(0), 34.0), guide(Some(4), 7.0)), (2, 0));
    }

    #[test]
    fn a_spike_is_half_again_as_long_as_the_usual_frame() {
        let times = [16.0, 17.0, 16.0, 40.0, 16.0];
        assert_eq!(median(&times), 16.0);
        assert_eq!(times.map(|ms| spike(ms, 16.0)), [false, false, false, true, false]);
        assert!(!spike(24.0, 16.0));
        assert_eq!(median(&[]), 0.0);
    }

    #[test]
    fn no_spike_is_lost_where_frames_share_a_place() {
        let mut times = vec![4.0f32; 1000];
        times[617] = 31.0;
        times[999] = 22.0;
        let points = thinned(&times, 120);
        assert_eq!(points.len(), 120);
        assert_eq!(points.iter().filter(|&&ms| ms == 4.0).count(), 118);
        // 617 of 1000 frames is 74 of 120 places.
        assert_eq!((points[74], points[119]), (31.0, 22.0));
        assert_eq!(thinned(&[1.0, 2.0], 120), [1.0, 2.0]);
    }

    #[test]
    fn the_upscalers_chip_names_what_ran() {
        use crate::dlss::{DITTO, DLSS, FSR, XESS};
        assert_eq!(upscaler(true, false, false, DLSS), Some("DLSS"));
        assert_eq!(upscaler(true, true, false, DLSS), Some("DLSS RR"));
        assert_eq!(upscaler(false, false, true, FSR), Some("FSR"));
        assert_eq!(upscaler(false, false, true, DITTO), Some("DittoSR"));
        assert_eq!(upscaler(false, false, true, XESS), Some("XeSS"));
        // Ray reconstruction and DittoSR or XeSS chosen, but nothing upscaled.
        assert_eq!(upscaler(false, true, false, DITTO), None);
        assert_eq!(upscaler(false, false, false, XESS), None);
    }

    #[test]
    fn what_ran_of_late_runs() {
        let mut runs = Runs::new(40);
        assert!(!runs.look(40, 0.0), "the count before the panel opened says nothing");
        assert!(runs.look(70, 500.0));
        assert!(runs.look(70, 1500.0), "a short pause");
        assert!(!runs.look(70, 1501.0));
        assert!(!runs.look(0, 2000.0), "a report set the count back");
        assert!(runs.look(3, 2500.0));
    }

    /// Half a minute of frames at 50 a second, one of them long, and a look each half second.
    #[test]
    fn a_look_takes_the_last_second_and_the_last_frames() {
        let layer = PresentCount::Layer;
        let mut past = Past::new(0.0, layer(0));
        let mut minute = Minute::new();
        let mut last = None;
        for i in 1..=1500u64 {
            let now = i as f64 * 20.0;
            past.frame();
            minute.push_back((now, if i == 1450 { 90.0 } else { 20.0 }));
            if i % 25 == 0 {
                assert!(now - past.looked() == 500.0);
                last = Some(past.figures(now, layer(i), &minute));
            }
        }
        let f = last.expect("sixty looks");
        assert_eq!(f.title_fps, Some(50.0));
        assert_eq!((f.times.len(), f.median), (PLACES, 20.0));
        assert_eq!(f.times[PLACES - 51], 90.0);
        assert_eq!(GUIDES[f.guide][0].1, "33.3");
        // The slowest hundredth: 15 of 1500 frames, one of 90 ms and fourteen of 20.
        let low = f.low1_fps.expect("enough frames");
        assert!((low - 1000.0 / (370.0 / 15.0)).abs() < 1e-3, "{low}");
    }

    /// With frame generation the pictures its presenter timed are what the graph and the low are of,
    /// for as long as it does.
    #[test]
    fn the_shown_pictures_are_kept_while_they_are_measured() {
        let mut shown = Shown { from: 0, token: 9, minute: Minute::new(), none: 0 };
        shown.look(9, true, vec![8.0; 60].into_iter());
        shown.look(9, true, vec![9.0; 60].into_iter());
        assert_eq!((shown.minute.len(), shown.minute[119]), (120, (1020.0, 9.0)));
        // A minute of them, no more.
        shown.look(9, true, vec![10.0; 7000].into_iter());
        assert_eq!((shown.minute.len(), shown.minute[0].1), (6001, 10.0));
        // After a hitch the first look has none yet: the minute stays, and the hitch is in it.
        shown.look(9, true, Vec::new().into_iter());
        assert_eq!(shown.minute.len(), 6001);
        shown.look(9, true, vec![700.0, 10.0].into_iter());
        assert_eq!(shown.minute.iter().map(|f| f.1).rev().take(3).collect::<Vec<_>>(), [10.0, 700.0, 10.0]);
        // The title's frames are presented as they are for longer, or the panel is new.
        shown.look(9, true, Vec::new().into_iter());
        shown.look(9, true, Vec::new().into_iter());
        assert!(shown.minute.is_empty());
        shown.look(9, true, vec![8.0; 60].into_iter());
        shown.look(9, false, vec![8.0; 60].into_iter());
        assert!(shown.minute.is_empty());
    }

    /// Timed, only counted, and timed again, with a look between and without: the times are of the
    /// pictures shown now. A frame that only steps aside costs the step over it and nothing else.
    #[test]
    fn no_time_is_kept_from_one_presenter_to_the_next() {
        let (steps, start) = (steps::Steps::new(), std::time::Instant::now());
        let mut row = steps::Accepted::default();
        let mut clock = 0;
        // `pictures` of them `ms` after each other by `provider`; `aside`: a frame was presented as
        // it is before the first.
        let mut show = |provider: u64, pictures: u64, ms: u64, aside: bool| {
            steps.route(provider);
            let token = Some(steps.token()).filter(|_| provider != 0);
            for i in 0..pictures {
                clock += ms;
                let at = start + std::time::Duration::from_millis(clock);
                if let Some((token, us)) = row.record(token, true, !(aside && i == 0), at) {
                    steps.put(token, us);
                }
            }
        };
        let mut shown = Shown { from: 0, token: 0, minute: Minute::new(), none: 0 };
        let mut look = || {
            let token = steps.token();
            let new: Vec<f32> = steps.take(&mut shown.from, token).collect();
            shown.look(token, true, new.into_iter());
            last(&shown.minute)
        };

        show(1, 5, 8, false);
        assert_eq!(look(), [8.0; 4]);
        show(1, 3, 8, true);
        assert_eq!(look(), [8.0; 6]);
        show(0, 5, 30, false);
        assert!(look().is_empty());
        show(1, 4, 5, false);
        assert_eq!(look(), [5.0; 3]);

        show(1, 5, 8, false);
        show(0, 5, 30, false);
        show(1, 4, 6, false);
        assert_eq!(look(), [6.0; 3]);
        // To another generator at last.
        show(2, 3, 7, false);
        assert_eq!(look(), [7.0; 2]);
    }

    #[test]
    fn the_new_route_never_reuses_old_measured_history() {
        let mut shown = Shown { from: 0, token: 9, minute: Minute::new(), none: 0 };
        shown.look(9, true, vec![8.0; 60].into_iter());
        shown.look(16, true, Vec::new().into_iter()); // count-only, first look
        assert!(shown.minute.is_empty());
        shown.look(25, true, vec![20.0; 60].into_iter());
        assert_eq!(shown.minute.len(), 60);
        shown.look(41, true, vec![30.0].into_iter()); // rapid round trip
        assert_eq!(shown.minute.iter().map(|one| one.1).collect::<Vec<_>>(), [30.0]);
    }

    /// Two seconds of a fast title are more frames than the graph has places.
    #[test]
    fn a_fast_titles_graph_holds_two_seconds() {
        let layer = PresentCount::Layer;
        let mut past = Past::new(0.0, layer(0));
        let minute: Minute = (1..=4000).map(|i| (f64::from(i) * 2.0, 2.0)).collect();
        assert_eq!(past.figures(8000.0, layer(0), &minute).times.len(), 1000);
        assert_eq!(last(&minute.range(..80).copied().collect()).len(), 80);
    }
}
