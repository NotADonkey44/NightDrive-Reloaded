//! What holds the title's frames back, as one sentence in the medium and the full performance
//! panel: the frame limit, the card, its memory, the processor, shaders being made, or a limit
//! outside of the game.
//!
//! Each second of the frame line is held against what was measured in it ([`Reading`]): how busy
//! the card was, by the layer's own count and by Windows' ([`card`]), how long the threads a frame
//! goes through worked and what they waited for ([`super::waits`]), and how long threads of the
//! title stood for a pipeline. [`judge`] names the cause from the mean of the last seconds, and a
//! new one is shown only after it was named a few times in a row ([`Judge`]).
//!
//! It names a cause only where the measurements show one. With the card neither busy nor waited
//! for and no thread known to be the reason, it says that no single part clearly holds the frames
//! back.
//!
//! The measuring is done by a thread of its own, which begins with the first second counted for a
//! panel, sleeps between two seconds and ends when the panel is off. Without one a second costs
//! one atomic read here.

mod card;

use std::collections::VecDeque;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetSystemTimes, GetThreadTimes};

use super::waits::{CAUSES, Cause, THREADS, Thread, Waited, numbers, render_known};

/// The seconds the causes are named from.
const SECONDS: usize = 4;
/// A new cause is shown after it was named this many times in a row.
const HELD: u32 = 3;
/// Without a second of the frame line for this long (the title loads, or hangs) nothing is said.
const QUIET: Duration = Duration::from_secs(3);

/// What holds the frames back. Shares are of the time, 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Limit {
    /// The title's own frame limit, in frames a second.
    Cap { fps: f64 },
    /// Threads of the title stand for pipelines the driver is making.
    Shaders,
    /// The card, with more of its memory asked for than Windows gives; in bytes.
    Memory { used: u64, budget: u64 },
    Card { card: f64 },
    /// One thread a frame goes through works nearly all the time.
    Thread { busy: f64, card: f64 },
    /// All of the processor, without one thread that is known to be the reason.
    Processor { card: f64 },
    Both,
    /// The driver holds the title's `Present` while the card has time left: a frame limit or
    /// V-Sync set outside of the game.
    Outside,
    Nothing,
}

impl Limit {
    fn text(self) -> String {
        use larp_core::i18n::format;
        let percent = |share: f64| format!("{:.0}", share.clamp(0.0, 1.0) * 100.0);
        let gb = |bytes: u64| format!("{:.1}", bytes as f64 / f64::from(1u32 << 30));
        match self {
            Self::Cap { fps } => format("perf.limit_cap", &[&format!("{fps:.0}")]),
            Self::Shaders => format("perf.limit_shaders", &[]),
            Self::Memory { used, budget } => format("perf.limit_memory", &[&gb(used), &gb(budget)]),
            Self::Card { card } => format("perf.limit_card", &[&percent(card)]),
            Self::Thread { busy, card } => format("perf.limit_thread", &[&percent(busy), &percent(card)]),
            Self::Processor { card } => format("perf.limit_processor", &[&percent(card)]),
            Self::Both => format("perf.limit_both", &[]),
            Self::Outside => format("perf.limit_outside", &[]),
            Self::Nothing => format("perf.limit_none", &[]),
        }
    }

    fn same_cause(self, other: Self) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }
}

/// What was measured in a second, or its mean over some. Shares are of the time, 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Reading {
    fps: f64,
    /// The rate the title's frames are paced to.
    cap: f64,
    /// The time the layer's queues had something for the card (`None`: not watched), and the time
    /// the card worked for this process as Windows counts it (`None`: it does not say).
    queues: Option<f64>,
    windows: Option<f64>,
    /// The time each thread a frame goes through ran on a processor, and what it waited for, by
    /// [`Cause`].
    ran: [Option<f64>; THREADS],
    waited: [[f64; CAUSES]; THREADS],
    /// The render thread's wait for the card is among them. It says that the waits are known, and
    /// nothing about how busy a thread is.
    render_known: bool,
    /// The time all of the PC's processors worked.
    processors: Option<f64>,
    /// The time threads of the title stood for a pipeline, added up.
    pipelines: f64,
    /// The card's memory in use and the budget Windows gives, in bytes.
    memory: Option<(u64, u64)>,
    /// Frame generation runs: its presenter holds the title's `Present` to space the pictures.
    generated: bool,
}

/// What holds the frames of `r` back; `None` where too little is known to say.
fn judge(r: &Reading) -> Option<Limit> {
    /// The card counts as busy from here on, whatever waits for it.
    const FULL: f64 = 0.95;
    /// Nearly full: the card if a thread waits this much, else both about equally.
    const NEARLY: (f64, f64) = (0.88, 0.15);
    /// The low latency modes leave the card a gap and hold the title back meanwhile: still the
    /// card, if a thread waits this much.
    const GAPS: (f64, f64) = (0.75, 0.25);
    /// A thread that works this much of the time has none left for more frames.
    const THREAD: f64 = 0.85;

    let share = |cause: Cause| r.waited.iter().map(|causes| causes[cause as usize]).fold(0.0, f64::max);
    if r.cap > 0.0 && (0.95..=1.05).contains(&(r.fps / r.cap)) && share(Cause::Pace) >= 0.05 {
        return Some(Limit::Cap { fps: r.cap });
    }
    if r.pipelines >= 0.2 {
        return Some(Limit::Shaders);
    }
    // Either count can miss work: the layer's does not see the driver's own, and Windows' stops
    // while the card is another program's.
    let busy = match (r.queues, r.windows) {
        (Some(queues), Some(windows)) => queues.max(windows),
        (one, other) => one.or(other)?,
    };
    // (All but the title's own frame limit.)
    let held = r.waited.iter().map(|c| c.iter().sum::<f64>() - c[Cause::Pace as usize]).fold(0.0, f64::max);
    if busy >= FULL || [NEARLY, GAPS].iter().any(|&(card, wait)| busy >= card && held >= wait) {
        return Some(match r.memory {
            Some((used, budget)) if budget > 0 && used > budget => Limit::Memory { used, budget },
            _ => Limit::Card { card: busy },
        });
    }
    if busy >= NEARLY.0 {
        return Some(Limit::Both);
    }
    // What a thread waits for in a loop of its own is counted as running, too: a thread whose waits
    // are not known is not known to work.
    let known = |thread: &usize| r.render_known || *thread != Thread::Render as usize;
    let works = |thread: usize| r.ran[thread].map(|ran| ran.min(1.0 - r.waited[thread].iter().sum::<f64>()));
    let most = (0..THREADS).filter(known).filter_map(works).fold(0.0, f64::max);
    if most >= THREAD {
        return Some(Limit::Thread { busy: most, card: busy });
    }
    if share(Cause::Present) >= 0.25 && !r.generated && busy < 0.7 {
        return Some(Limit::Outside);
    }
    if r.processors.is_some_and(|all| all >= 0.95) {
        return Some(Limit::Processor { card: busy });
    }
    // (Threads that neither work all the time nor wait for one of these may read files or stand at
    // a lock, and the low latency modes' sleep does not say what it waits for.)
    Some(Limit::Nothing)
}

/// The mean of `readings`; of a figure that was not always known, of the times it was.
fn mean(readings: &VecDeque<Reading>) -> Reading {
    let of = |get: &dyn Fn(&Reading) -> Option<f64>| {
        let known: Vec<f64> = readings.iter().filter_map(get).collect();
        (!known.is_empty()).then(|| known.iter().sum::<f64>() / known.len() as f64)
    };
    let all = |get: &dyn Fn(&Reading) -> f64| of(&|r| Some(get(r))).unwrap_or(0.0);
    let last = readings.back().copied().unwrap_or_default();
    Reading {
        fps: all(&|r| r.fps),
        queues: of(&|r| r.queues),
        windows: of(&|r| r.windows),
        ran: std::array::from_fn(|t| of(&|r| r.ran[t])),
        waited: std::array::from_fn(|t| std::array::from_fn(|c| all(&|r| r.waited[t][c]))),
        processors: of(&|r| r.processors),
        pipelines: all(&|r| r.pipelines),
        ..last
    }
}

/// The last seconds, and what is shown for them.
#[derive(Default)]
struct Judge {
    readings: VecDeque<Reading>,
    shown: Option<Limit>,
    /// Another cause than the shown one, and how many times in a row it was named.
    next: Option<(Limit, u32)>,
}

impl Judge {
    /// What to show after another second.
    fn add(&mut self, reading: Reading) -> Option<Limit> {
        if self.readings.len() == SECONDS {
            self.readings.pop_front();
        }
        self.readings.push_back(reading);
        let Some(now) = judge(&mean(&self.readings)) else {
            (self.shown, self.next) = (None, None);
            return None;
        };
        if self.shown.is_some_and(|shown| shown.same_cause(now)) {
            (self.shown, self.next) = (Some(now), None);
            return self.shown;
        }
        let times = self.next.filter(|(next, _)| next.same_cause(now)).map_or(1, |(_, times)| times + 1);
        if times >= HELD {
            (self.shown, self.next) = (Some(now), None);
        } else {
            self.next = Some((now, times));
        }
        self.shown
    }
}

/// A second of the frame line, for the measuring thread.
pub(super) struct Second {
    pub frames: f64,
    pub frame_ms: f64,
    /// How busy the layer's queues kept the card, in percent.
    pub busy_percent: Option<f64>,
    pub waited: Waited,
    pub generated: bool,
}

/// Between the frame line, the measuring thread and the panels.
static DESK: Desk = Desk::new();
/// Whether a measuring thread is wanted.
static OPEN: AtomicBool = AtomicBool::new(false);

/// What the frame line leaves for the measuring thread, and that for the panels.
///
/// Each time the panel opens has a number of its own, and a thread of its own that knows it. A
/// thread that is still at a slow query when its panel closes finds another number afterwards: it
/// writes nothing and ends.
struct Desk {
    papers: Mutex<Papers>,
    came: Condvar,
}

struct Papers {
    /// The number of the panel's opening while it is open.
    open: Option<u64>,
    opened: u64,
    /// The newest second alone: one that was not measured in time is not measured late.
    latest: Option<Second>,
    /// What the panels say.
    shown: Option<Limit>,
}

/// What the measuring thread wakes for.
enum Came {
    Second(Second),
    /// No second for as long as it was ready to wait.
    Quiet,
    /// The panel it measures for is closed.
    Closed,
}

impl Desk {
    const fn new() -> Self {
        let papers = Papers { open: None, opened: 0, latest: None, shown: None };
        Self { papers: Mutex::new(papers), came: Condvar::new() }
    }

    fn papers(&self) -> MutexGuard<'_, Papers> {
        self.papers.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Leaves `second`. The number of this opening, if it opens the panel: it needs a thread.
    fn put(&self, second: Second) -> Option<u64> {
        let mut papers = self.papers();
        papers.latest = Some(second);
        self.came.notify_all();
        if papers.open.is_some() {
            return None;
        }
        papers.opened += 1;
        papers.open = Some(papers.opened);
        papers.open
    }

    fn close(&self) {
        let mut papers = self.papers();
        (papers.open, papers.latest, papers.shown) = (None, None, None);
        self.came.notify_all();
    }

    /// Waits for a second of the opening `of`, up to `quiet`.
    fn next(&self, of: u64, quiet: Duration) -> Came {
        let waits = |papers: &mut Papers| papers.open == Some(of) && papers.latest.is_none();
        let (mut papers, _) = self.came.wait_timeout_while(self.papers(), quiet, waits).unwrap_or_else(|e| e.into_inner());
        if papers.open != Some(of) {
            return Came::Closed;
        }
        papers.latest.take().map_or(Came::Quiet, Came::Second)
    }

    /// The panels say `limit`, if the opening `of` is still the one that is open.
    fn show(&self, of: u64, limit: Option<Limit>) {
        let mut papers = self.papers();
        if papers.open == Some(of) {
            papers.shown = limit;
        }
    }

    fn shown(&self) -> Option<Limit> {
        self.papers().shown
    }
}

/// The sentence for the panels, in the menu's language.
pub(super) fn sentence() -> Option<String> {
    DESK.shown().map(Limit::text)
}

/// A second of the frame line ended; `shown`: a panel with the sentence shows. The first second
/// after it opened is not a whole one and has no figures.
pub(super) fn second(shown: bool, of: Option<Second>) {
    if !shown {
        if OPEN.load(Relaxed) {
            OPEN.store(false, Relaxed);
            DESK.close();
        }
        return;
    }
    let Some(opened) = of.and_then(|second| DESK.put(second)) else { return };
    match std::thread::Builder::new().name("larp-frame-limit".into()).spawn(move || read(opened)) {
        Ok(_) => OPEN.store(true, Relaxed),
        Err(error) => {
            DESK.close();
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(%error, "performance panel: what holds the frames back is not measured, no thread for it (said once)");
            });
        }
    }
}

/// The measuring thread of the panel's opening `of`: from its first second to its end.
fn read(of: u64) {
    let mut meter = Meter::new();
    let mut judge = Judge::default();
    loop {
        match DESK.next(of, QUIET) {
            Came::Second(second) => {
                let reading = meter.read(&second);
                let before = judge.shown;
                let now = judge.add(reading);
                DESK.show(of, now);
                if let Some(limit) = now
                    && !before.is_some_and(|before| before.same_cause(limit))
                {
                    tracing::info!("what holds the frames back (F9): {limit:?}; measured: {:?}", mean(&judge.readings));
                }
            }
            Came::Quiet => {
                judge = Judge::default();
                DESK.show(of, None);
            }
            Came::Closed => return,
        }
    }
}

/// The counts the shares of a second are made from, as they were at the last one.
struct Meter {
    at: Instant,
    threads: [Option<(u32, OwnedHandle, u64)>; THREADS],
    /// The idle and the whole time of all processors.
    processors: Option<(u64, u64)>,
    pipelines_us: u64,
    card: Option<card::Share>,
}

impl Meter {
    fn new() -> Self {
        let mut meter = Self {
            at: Instant::now(),
            threads: [const { None }; THREADS],
            processors: processors(),
            pipelines_us: crate::pipeline::blocked_us(),
            card: crate::host::host_if_initialized().and_then(|host| {
                // SAFETY: a plain query of a live device.
                card::Share::of(unsafe { host.device.GetAdapterLuid() })
            }),
        };
        meter.ran(0.0);
        meter
    }

    /// The share of `wall` seconds each thread of a frame ran, of those that were there last time.
    fn ran(&mut self, wall: f64) -> [Option<f64>; THREADS] {
        let numbers = numbers();
        std::array::from_fn(|t| {
            let number = numbers[t];
            if let Some((known, thread, before)) = &mut self.threads[t]
                && *known == number
            {
                // (One that is not told is measured from the next second on, not over two.)
                if let Some(now) = thread_time(thread) {
                    let ran = now.saturating_sub(std::mem::replace(before, now));
                    return (wall > 0.0).then(|| (ran as f64 / 1e7 / wall).min(1.0));
                }
            }
            self.threads[t] = None;
            if number != 0 {
                // SAFETY: a plain call.
                let process = unsafe { GetCurrentProcessId() };
                let (_, thread) = crate::driverthreads::open(number, process)?;
                let now = thread_time(&thread)?;
                self.threads[t] = Some((number, thread, now));
            }
            None
        })
    }

    fn read(&mut self, second: &Second) -> Reading {
        let now = Instant::now();
        let wall = now.duration_since(std::mem::replace(&mut self.at, now)).as_secs_f64();
        let pipelines = crate::pipeline::blocked_us();
        let blocked = pipelines.saturating_sub(std::mem::replace(&mut self.pipelines_us, pipelines));
        let all = processors();
        let worked = std::mem::replace(&mut self.processors, all).zip(all).and_then(|(before, now)| {
            let whole = now.1.saturating_sub(before.1);
            (whole > 0).then(|| 1.0 - now.0.saturating_sub(before.0) as f64 / whole as f64)
        });
        let us = second.frames * second.frame_ms * 1000.0;
        Reading {
            fps: if second.frame_ms > 0.0 { 1000.0 / second.frame_ms } else { 0.0 },
            cap: crate::frame::paced_fps(),
            queues: second.busy_percent.map(|percent| percent / 100.0),
            windows: self.card.as_mut().and_then(|card| card.read()),
            ran: self.ran(wall),
            waited: second.waited.map(|causes| causes.map(|waited| if us > 0.0 { waited as f64 / us } else { 0.0 })),
            render_known: render_known(),
            processors: worked,
            pipelines: if wall > 0.0 { blocked as f64 / 1e6 / wall } else { 0.0 },
            memory: crate::host::host_if_initialized()
                .and_then(|host| host.video_memory_groups())
                .map(|[own, _]| (own[1], own[0])),
            generated: second.generated,
        }
    }
}

fn ticks(time: FILETIME) -> u64 {
    u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
}

const NONE: FILETIME = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };

/// The time `thread` ran so far, in units of 100 ns.
fn thread_time(thread: &OwnedHandle) -> Option<u64> {
    let [mut began, mut ended, mut kernel, mut user] = [NONE; 4];
    // SAFETY: a live handle and four writable times.
    let told = unsafe { GetThreadTimes(thread.as_raw_handle(), &mut began, &mut ended, &mut kernel, &mut user) };
    (told != 0).then(|| ticks(kernel) + ticks(user))
}

/// The idle and the whole time of all processors so far, in units of 100 ns.
fn processors() -> Option<(u64, u64)> {
    let [mut idle, mut kernel, mut user] = [NONE; 3];
    // SAFETY: three writable times.
    let told = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    // (The kernel's time has the idle one in it.)
    (told != 0).then(|| (ticks(idle), ticks(kernel) + ticks(user)))
}

/// `text` in lines that `fits` takes. It breaks at spaces, and between two letters where one is
/// as wide as Chinese ones are, but not before a mark that ends a clause.
pub(super) fn lines(text: &str, fits: impl Fn(&str) -> bool) -> Vec<String> {
    let wide = |c: char| larp_core::i18n::char_width(c) > 1;
    let ends = |c: char| matches!(c, '，' | '。' | '：' | '；' | '、' | '！' | '？' | '）');
    let mut lines = Vec::new();
    let mut line = String::new();
    // The line up to its last place to break, in bytes.
    let mut good = 0;
    let mut last = None;
    for c in text.chars() {
        if c == ' ' || last.is_some_and(|last| last != ' ' && (wide(c) || wide(last)) && !ends(c)) {
            good = line.len();
        }
        line.push(c);
        if c != ' ' && good > 0 && !fits(line.trim_start()) {
            let rest = line.split_off(good);
            lines.push(line.trim().to_owned());
            line = rest.trim_start().to_owned();
            good = 0;
        }
        last = Some(c);
    }
    if !line.trim().is_empty() {
        lines.push(line.trim().to_owned());
    }
    lines
}

#[cfg(test)]
mod tests;
