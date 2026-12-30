//! Object detail follows streaming pressure automatically. An optional
//! `LARP_LOD_GOVERNOR=<frames a second>` also responds to the card's work.
//!
//! Every [`WINDOW`] the card's work a frame is compared with the time a frame
//! may take. A frame rate the processor limits leaves the card idle and lowers
//! nothing. Frame-generation frames do not count toward the target.
//!
//! The factor ranges from 0.75 to 1 in steps of 0.025 and multiplies the
//! player's own distance. Memory pressure is sampled even in menus and when
//! the card's idle clock is unavailable. It recovers slowly because giving
//! distance back can itself refill the card. Paused worlds do not contribute
//! to the work measurement. Without a frame rate asked for only a small card's
//! pressure counts ([`Mode::pressure`]).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long the work is measured for one decision.
const WINDOW: Duration = Duration::from_secs(2);
/// Below this many draws a frame the title shows no world (menus, loading screens).
const FEW_DRAWS: u64 = 500;
/// Fewer frames than this in a window say nothing.
const FEW_FRAMES: u32 = 5;
/// The factor's step, and the most of them it goes below 1.
const STEP: f32 = 0.025;
const MOST_STEPS: u32 = 10;

/// The share of the frame's time the card worked, above which the factor goes down by four steps, by
/// two, and below which it may go up by one.
const HEAVY: f64 = 1.08;
const FULL: f64 = 0.98;
const LIGHT: f64 = 0.85;

/// Steps requested for each level of streaming pressure.
const STEPS_A_LEVEL: u32 = 2;
/// Consecutive windows of lower pressure before giving one step back.
const MEMORY_CALM: u32 = 5;
/// Maximum doublings of the recovery wait after pressure returns: up to 160 seconds. The pressure
/// follows the distance, so with a shorter wait the two take turns for as long as the title runs.
const MOST_DOUBLINGS: u32 = 4;

/// The title is paused or shows its front end or map; said by `larp-hle` each frame ([`factor`]).
static AWAY: AtomicBool = AtomicBool::new(false);
/// Steps the factor is below 1.
static STEPS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Off,
    Auto,
    Frames(f64),
}

impl Mode {
    /// The streaming pressure the distance follows: `any` card's where a frame
    /// rate is asked for, else only a `small` card's. A larger card short of
    /// memory thins its far textures and keeps the player's distance.
    fn pressure(self, any: u32, small: u32) -> u32 {
        match self {
            Mode::Off => 0,
            Mode::Auto => small,
            Mode::Frames(_) => any,
        }
    }
}

fn mode_of(value: Option<&std::ffi::OsStr>) -> Mode {
    let word = value.and_then(std::ffi::OsStr::to_str).map(larp_core::switch::unquoted);
    if word.and_then(larp_core::switch::on_off) == Some(false) {
        return Mode::Off;
    }
    match larp_core::switch::number_in::<f64>("LARP_LOD_GOVERNOR", value) {
        // Unset or blanked, or no number, of which the log then says that the default is kept.
        None => Mode::Auto,
        Some(n) if (20.0..=240.0).contains(&n) => Mode::Frames(n),
        Some(n) => {
            if n != 0.0 {
                tracing::warn!("LARP_LOD_GOVERNOR={n} is not a frame rate from 20 to 240: the governor stays off");
            }
            Mode::Off
        }
    }
}

/// The automatic memory governor is on when the variable is unset or blank.
/// Zero, an off word or a number that is no frame rate disables both memory
/// and frame-rate control.
fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let value = std::env::var_os("LARP_LOD_GOVERNOR");
        let mode = mode_of(value.as_deref());
        if let Mode::Frames(fps) = mode {
            tracing::info!(
                "object detail governor: on for {fps} title frames a second; the object detail distance goes down to \
                 {:.0}% of yours while the card is over that (LARP_LOD_GOVERNOR)",
                100.0 * factor_of(MOST_STEPS)
            );
        }
        mode
    })
}

/// Whether the optional frame-rate target is on.
pub fn enabled() -> bool {
    matches!(mode(), Mode::Frames(_))
}

fn factor_of(steps: u32) -> f32 {
    1.0 - STEP * steps.min(MOST_STEPS) as f32
}

/// What the player's object detail distance is to be multiplied by now.
/// `None` means control is disabled, or automatic control has yet to shorten
/// the distance. After shortening it, automatic control also returns 1 when
/// restoring the distance. `playing`: the title is neither paused nor in its
/// front end or map.
pub fn factor(playing: bool) -> Option<f32> {
    static APPLIED: AtomicBool = AtomicBool::new(false);
    let mode = mode();
    if mode == Mode::Off {
        return None;
    }
    if matches!(mode, Mode::Frames(_)) && !playing {
        AWAY.store(true, Ordering::Relaxed);
    }
    let steps = STEPS.load(Ordering::Relaxed);
    if steps > 0 {
        APPLIED.store(true, Ordering::Relaxed);
    }
    if matches!(mode, Mode::Frames(_)) || APPLIED.load(Ordering::Relaxed) {
        Some(factor_of(steps))
    } else {
        None
    }
}

/// What a window of frames says about the card's work.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Load {
    World(f64),
    /// The world is paused or the idle clock is unavailable.
    Unknown,
    /// No world is shown.
    None,
}

/// The steps requested by streaming pressure. A step given back can refill
/// the card, so a return of pressure lengthens the next recovery wait.
#[derive(Debug, Default)]
struct Memory {
    steps: u32,
    calm: u32,
    doublings: u32,
    gave_back: bool,
}

impl Memory {
    /// Raise immediately on pressure. Recovery is counted only by windows.
    fn raise(&mut self, level: u32) -> bool {
        let asked = level.saturating_mul(STEPS_A_LEVEL).min(MOST_STEPS);
        if asked <= self.steps {
            return false;
        }
        if std::mem::take(&mut self.gave_back) {
            self.doublings = (self.doublings + 1).min(MOST_DOUBLINGS);
        }
        (self.steps, self.calm) = (asked, 0);
        true
    }

    fn window(&mut self, level: u32) {
        if self.raise(level) {
            return;
        }
        let asked = level.saturating_mul(STEPS_A_LEVEL).min(MOST_STEPS);
        if level > 0 && asked == self.steps {
            self.calm = 0;
            return;
        }
        self.calm += 1;
        if self.calm < MEMORY_CALM << self.doublings {
            return;
        }
        self.calm = 0;
        if self.steps > 0 {
            self.steps -= 1;
            self.gave_back = true;
        } else {
            // A full quiet wait at full distance ends the pressure episode.
            (self.doublings, self.gave_back) = (0, false);
        }
    }
}

/// Separate steps for GPU work and memory let each recover on its own schedule.
#[derive(Debug, Default)]
struct Control {
    steps: u32,
    light: u32,
    memory: Memory,
}

impl Control {
    const NEW: Control = Control {
        steps: 0,
        light: 0,
        memory: Memory {
            steps: 0,
            calm: 0,
            doublings: 0,
            gave_back: false,
        },
    };

    fn taken(&self) -> u32 {
        self.steps.max(self.memory.steps)
    }

    /// Memory is independent of the world and idle clock. GPU work lowers
    /// detail immediately and restores one step after two light windows.
    fn window(&mut self, load: Load, pressure: u32) {
        self.memory.window(pressure);
        let light = std::mem::take(&mut self.light);
        match load {
            Load::None => self.steps = 0,
            Load::Unknown => {}
            Load::World(load) if load > HEAVY => self.steps = (self.steps + 4).min(MOST_STEPS),
            Load::World(load) if load > FULL => self.steps = (self.steps + 2).min(MOST_STEPS),
            Load::World(load) if load < LIGHT => {
                self.light = light + 1;
                if self.light >= 2 {
                    self.steps = self.steps.saturating_sub(1);
                }
            }
            Load::World(_) => {}
        }
    }
}

/// A window under way.
#[derive(Clone, Copy, Debug)]
struct Window {
    since: Instant,
    /// The card's idle time and the draws counted so far when it began.
    idle: Option<Duration>,
    drawn: u64,
    frames: u32,
}

impl Window {
    fn load(&self, now: Instant, idle: Option<Duration>, drawn: u64, away: bool, fps: f64) -> Load {
        if self.frames < FEW_FRAMES {
            return Load::Unknown;
        }
        if drawn.saturating_sub(self.drawn) < FEW_DRAWS * u64::from(self.frames) {
            return Load::None;
        }
        if away {
            return Load::Unknown;
        }
        let (Some(before), Some(after)) = (self.idle, idle) else {
            return Load::Unknown;
        };
        let work = now
            .saturating_duration_since(self.since)
            .saturating_sub(after.saturating_sub(before));
        Load::World(work.as_secs_f64() / f64::from(self.frames) * fps)
    }
}

/// Whether [`frame`] asks for the card's idle time in this run.
pub(crate) fn wants_idle() -> bool {
    matches!(mode(), Mode::Frames(_))
}

/// A frame the title presented. `idle`: how long neither host queue had anything of ours so far, the
/// stretch under way included; `None` while that is not counted.
pub(crate) fn frame(now: Instant, idle: impl FnOnce() -> Option<Duration>) {
    let fps = match mode() {
        Mode::Off => return,
        Mode::Auto => None,
        Mode::Frames(fps) => Some(fps),
    };
    static STATE: Mutex<(Option<Window>, Control)> = Mutex::new((None, Control::NEW));
    // Lock order: governor STATE -> host card-clock state via `idle()` at a
    // window boundary. Keep this order if either side gains callbacks.
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let (window, control) = &mut *state;
    // A pressure increase can affect objects even when the player already
    // selected the coarsest textures. Do not wait for a GPU work window.
    let pressure = mode().pressure(crate::cardmem::pressure_level(), crate::cardmem::small_card_pressure_level());
    let was = control.taken();
    if control.memory.raise(pressure) {
        let steps = control.taken();
        if steps != was {
            STEPS.store(steps, Ordering::Relaxed);
            tracing::info!(
                "object detail governor: {:.3} of your distance, was {:.3} (memory pressure {pressure})",
                factor_of(steps),
                factor_of(was)
            );
        }
    }

    if let Some(w) = window {
        w.frames += 1;
        if now.saturating_duration_since(w.since) < WINDOW {
            return;
        }
    }
    let idle = if fps.is_some() { idle() } else { None };
    let drawn = if fps.is_some() {
        crate::draw::drawn()
    } else {
        0
    };
    let away = AWAY.swap(false, Ordering::Relaxed);
    if let Some(w) = window {
        let load = fps.map_or(Load::Unknown, |fps| w.load(now, idle, drawn, away, fps));
        let was = control.taken();
        control.window(load, pressure);
        let steps = control.taken();
        if steps != was {
            STEPS.store(steps, Ordering::Relaxed);
            tracing::info!(
                "object detail governor: {:.3} of your distance, was {:.3} ({load:?}, memory pressure {pressure})",
                factor_of(steps),
                factor_of(was)
            );
        }
    }
    *window = Some(Window {
        since: now,
        idle,
        drawn,
        frames: 0,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(loads: &[f64]) -> f32 {
        let mut c = Control::default();
        loads.iter().for_each(|&l| c.window(Load::World(l), 0));
        factor_of(c.steps)
    }

    #[test]
    fn detail_goes_down_at_once_and_up_slowly() {
        assert_eq!(after(&[0.9]), 1.0);
        assert_eq!(after(&[1.2]), 0.9);
        assert_eq!(after(&[1.0]), 0.95);
        assert_eq!(after(&[1.2, 1.2, 1.2, 1.2]), 0.75, "never below three quarters");
        assert_eq!(after(&[1.2, 0.9, 0.9]), 0.9, "between the two limits it stays");
        assert_eq!(after(&[1.2, 0.5]), 0.9, "one light window is not enough");
        assert_eq!(after(&[1.2, 0.5, 0.9, 0.5]), 0.9, "nor are two that do not follow each other");
        assert_eq!(after(&[1.2, 0.5, 0.5]), 0.925);
        assert_eq!(after(&[1.0, 0.5, 0.5, 0.5, 0.5, 0.5]), 1.0, "never above the player's own");
    }

    #[test]
    fn a_pause_decides_nothing_and_no_world_gives_full_detail() {
        let mut c = Control::default();
        c.window(Load::World(1.2), 0);
        c.window(Load::World(0.5), 0);
        c.window(Load::Unknown, 0);
        c.window(Load::World(0.5), 0);
        assert_eq!(c.steps, 4, "a pause ends a row of light windows");
        c.window(Load::None, 0);
        assert_eq!(c.steps, 0);
    }

    #[test]
    fn leaving_a_heavy_world_for_the_front_end_gives_full_detail_and_a_pause_does_not() {
        let since = Instant::now();
        let now = since + WINDOW;
        let w = Window { since, idle: Some(Duration::ZERO), drawn: 0, frames: 50 };
        let steps_after = |drawn: u64, away: bool| {
            let mut c = Control::default();
            c.window(w.load(now, Some(Duration::ZERO), 300_000, false, 50.0), 0);
            assert_eq!(c.steps, 4, "the world is too much");
            c.window(w.load(now, Some(Duration::ZERO), drawn, away, 50.0), 0);
            c.steps
        };
        assert_eq!(steps_after(300_000, true), 4, "paused, or the map over the world");
        assert_eq!(steps_after(2_000, true), 0, "the front end");
        assert_eq!(steps_after(2_000, false), 0);
    }

    #[test]
    fn a_window_counts_the_cards_work_only() {
        let since = Instant::now();
        let now = since + Duration::from_secs(2);
        let idle = |ms| Some(Duration::from_millis(ms));
        let w = Window { since, idle: idle(500), drawn: 1_000, frames: 50 };
        // 2 s with 1 s idle: 20 ms a frame, at 50 frames a second the whole of it.
        assert_eq!(w.load(now, idle(1_500), 301_000, false, 50.0), Load::World(1.0));
        assert_eq!(w.load(now, idle(1_500), 301_000, false, 25.0), Load::World(0.5));
        // Clocks that disagree by more than the window: no work, not a wrapped one.
        assert_eq!(w.load(now, idle(9_000), 301_000, false, 50.0), Load::World(0.0));
        assert_eq!(w.load(now, idle(1_500), 301_000, true, 50.0), Load::Unknown, "paused, the world drawn");
        assert_eq!(w.load(now, idle(1_500), 2_000, true, 50.0), Load::None, "the front end or a loading screen");
        assert_eq!(w.load(now, idle(1_500), 2_000, false, 50.0), Load::None, "a menu's draws");
        assert_eq!(w.load(now, None, 301_000, false, 50.0), Load::Unknown, "a queue nobody watches");
        let started = Window { idle: None, ..w };
        assert_eq!(started.load(now, idle(1_500), 301_000, false, 50.0), Load::Unknown);
        let few = Window { frames: 2, ..w };
        assert_eq!(few.load(now, idle(1_500), 301_000, false, 50.0), Load::Unknown);
    }

    #[test]
    fn only_a_frame_rate_turns_it_on() {
        for (asked, on) in [(45.0, true), (20.0, true), (240.0, true), (0.0, false), (1.0, false), (f64::NAN, false)] {
            let text = asked.to_string();
            assert_eq!(matches!(mode_of(Some(std::ffi::OsStr::new(&text))), Mode::Frames(_)), on, "{asked}");
        }
    }

    #[test]
    fn a_blank_value_keeps_the_automatic_control_and_an_off_word_ends_it() {
        let mode = |value: Option<&str>| mode_of(value.map(std::ffi::OsStr::new));
        for value in [None, Some(""), Some(" "), Some("\"\""), Some("sixty")] {
            assert_eq!(mode(value), Mode::Auto, "{value:?}");
        }
        for value in ["0", "0.0", "off", "No", "false", "\"0\"", "5", "1000"] {
            assert_eq!(mode(Some(value)), Mode::Off, "{value:?}");
        }
    }
}

#[cfg(test)]
mod memory_pressure_tests {
    use super::*;

    #[test]
    fn pressure_applies_in_menus_and_without_an_idle_clock() {
        let since = Instant::now();
        let now = since + WINDOW;
        let world = Window {
            since,
            idle: None,
            drawn: 0,
            frames: FEW_FRAMES,
        };
        let mut control = Control::default();
        let menu = world.load(now, None, 0, true, 60.0);
        let unknown = world.load(now, None, FEW_DRAWS * u64::from(FEW_FRAMES), false, 60.0);
        assert_eq!(menu, Load::None);
        assert_eq!(unknown, Load::Unknown);
        control.window(menu, 2);
        assert_eq!(control.taken(), 4, "a menu must not erase memory pressure");
        control.window(unknown, 3);
        assert_eq!(
            control.taken(),
            6,
            "missing idle samples must not prevent a raise"
        );
        control.window(menu, 3);
        assert_eq!(
            control.taken(),
            6,
            "a steady level must not keep lowering detail"
        );
    }

    #[test]
    fn pressure_raises_between_windows_without_counting_them_as_calm() {
        let mut memory = Memory::default();
        assert!(memory.raise(1));
        assert_eq!(memory.steps, 2);
        for _ in 0..100 {
            assert!(!memory.raise(0));
        }
        assert_eq!(memory.calm, 0);
        assert!(memory.raise(2));
        assert_eq!(memory.steps, 4);
    }

    #[test]
    fn a_larger_card_keeps_its_distance_unless_a_frame_rate_is_asked_for() {
        // On a card from 10 GB up the small card's level is 0.
        assert_eq!(Mode::Auto.pressure(4, 0), 0);
        assert_eq!(Mode::Auto.pressure(2, 2), 2);
        assert_eq!(Mode::Frames(60.0).pressure(2, 0), 2);
        assert_eq!(Mode::Off.pressure(2, 2), 0);
    }

    #[test]
    fn memory_pressure_still_shortens_objects_with_manual_texture_detail() {
        let mut control = Control::default();
        control.window(Load::None, 1);
        assert_eq!(factor_of(control.taken()), 0.95);
    }

    #[test]
    fn pressure_recovers_one_step_at_a_time_and_backs_off_on_return() {
        let mut control = Control::default();
        control.window(Load::None, 2);
        for _ in 1..MEMORY_CALM {
            control.window(Load::Unknown, 0);
        }
        assert_eq!(control.taken(), 4, "a short calm is insufficient");
        control.window(Load::Unknown, 0);
        assert_eq!(control.taken(), 3);
        control.window(Load::None, 2);
        assert_eq!(control.taken(), 4);
        for _ in 0..(2 * MEMORY_CALM - 1) {
            control.window(Load::None, 0);
        }
        assert_eq!(control.taken(), 4, "a return of pressure doubles the wait");
        control.window(Load::None, 0);
        assert_eq!(control.taken(), 3);
    }

    #[test]
    fn a_window_without_an_idle_sample_keeps_the_steps_of_the_work_and_of_the_memory() {
        let since = Instant::now();
        let now = since + WINDOW;
        let measured = Some(Duration::ZERO);
        let drawn = FEW_DRAWS * u64::from(FEW_FRAMES);
        for (before, after) in [(None, measured), (measured, None), (None, None)] {
            let world = Window { since, idle: before, drawn: 0, frames: FEW_FRAMES };
            let mut control = Control::default();
            control.window(Load::World(HEAVY + 0.1), 1);
            let load = world.load(now, after, drawn, false, 60.0);
            assert_eq!(load, Load::Unknown);
            control.window(load, 1);
            assert_eq!((control.steps, control.memory.steps), (4, STEPS_A_LEVEL), "the world is still drawn");
            // One draw a frame less and the world is away, measured or not.
            let load = world.load(now, after, drawn - 1, false, 60.0);
            assert_eq!(load, Load::None);
            control.window(load, 1);
            assert_eq!((control.steps, control.memory.steps), (0, STEPS_A_LEVEL), "a menu frees no memory");
        }
    }

    #[test]
    fn a_long_calm_ends_the_longer_wait_of_an_earlier_pressure() {
        /// Windows from the pressure's end until the player's own distance is back.
        fn recovery(control: &mut Control) -> u32 {
            control.window(Load::Unknown, 1);
            assert_eq!(control.taken(), STEPS_A_LEVEL);
            let mut windows = 0;
            while control.taken() > 0 {
                control.window(Load::Unknown, 0);
                windows += 1;
            }
            windows
        }
        let mut control = Control::default();
        let first = recovery(&mut control);
        assert_eq!(first, STEPS_A_LEVEL * MEMORY_CALM);
        assert_eq!(recovery(&mut control), 2 * first, "the pressure came back at once");
        // An hour without pressure, then the next one, again and again.
        for spell in 0..5 {
            for _ in 0..1800 {
                control.window(Load::Unknown, 0);
            }
            assert_eq!(recovery(&mut control), first, "spell {spell}");
        }
    }

    /// How often the distance changes in `windows` windows of 120 frames in which the card is past
    /// its target while fewer than `needs` steps are taken off, with the pressure's own controller
    /// between them, as [`frame`] runs it. The last value too.
    fn changes(needs: u32, windows: u32) -> (usize, u32) {
        let mut pressure = crate::cardmem::Pressure::default();
        let mut control = Control::default();
        let mut taken = vec![0];
        for _ in 0..windows {
            for _ in 0..120 {
                let _ = pressure.step(crate::cardmem::Sample { refused: 0, card_over: control.taken() < needs }, 1);
                control.memory.raise(pressure.level);
                taken.push(control.taken());
            }
            control.window(Load::Unknown, pressure.level);
            taken.push(control.taken());
        }
        (taken.windows(2).filter(|w| w[0] != w[1]).count(), control.taken())
    }

    #[test]
    fn the_distance_does_not_swing_with_the_pressure_it_lets_down() {
        let card_most = crate::cardmem::CARD_OVER_MOST * STEPS_A_LEVEL;
        for needs in 1..=card_most {
            // An hour of windows.
            let (changes, _) = changes(needs, 1800);
            assert!(changes <= 60, "{changes} changes an hour where {needs} steps are enough");
        }
        // Where no distance is short enough it holds, short of the floor.
        assert_eq!(changes(MOST_STEPS + 1, 300), (2, card_most));
    }

    #[test]
    fn gpu_and_memory_share_the_detail_floor_and_recover_independently() {
        let mut control = Control::default();
        control.window(Load::World(1.2), 2);
        assert_eq!(control.taken(), 4, "the larger request determines detail");
        control.window(Load::World(1.2), 2);
        assert_eq!(control.taken(), 8);
        control.window(Load::None, 2);
        assert_eq!(control.taken(), 4, "the menu clears GPU work only");
        control.window(Load::World(1.2), u32::MAX);
        assert_eq!(control.taken(), MOST_STEPS, "unbounded pressure is clamped");
    }
}
