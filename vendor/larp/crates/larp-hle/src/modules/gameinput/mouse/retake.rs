//! The mouse in play without a click: which free mouse a move takes for the
//! camera, what is done when a taken one stops arriving, and the log's line
//! when neither helps.
//!
//! The click, the menus, the map and a lost focus have their own ways back in
//! the parent module. What is left is a mouse nobody owes anything: never
//! taken since the start, or let go on a way that keeps no note. The keys work
//! without the mouse, so such a player walks about with a camera that stands.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::HWND;

use super::super::now;
use crate::mousehook::HudMenuState;

/// A raw report alone gives no evidence that the pointer is over the game.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AutoCapture {
    Off,
    Window,
    Anywhere,
}

const SWITCH: &str = "LARP_MOUSE_AUTO_CAPTURE";

/// Only an explicit request allows motion on another screen to take the pointer.
pub(super) fn policy(value: Option<&std::ffi::OsStr>) -> AutoCapture {
    match larp_core::switch::word_in(SWITCH, value, &["0", "off", "window", "anywhere"]) {
        Some("0" | "off") => AutoCapture::Off,
        Some("anywhere") => AutoCapture::Anywhere,
        _ => AutoCapture::Window,
    }
}

fn auto_capture() -> AutoCapture {
    #[cfg(test)]
    if let Some(mode) = super::with_mock_os(|mock| mock.auto_capture) {
        return mode;
    }
    static MODE: std::sync::LazyLock<AutoCapture> =
        std::sync::LazyLock::new(|| policy(std::env::var_os(SWITCH).as_deref()));
    *MODE
}

/// The player let the mouse go with F6: only a click, F6 or a menu's own way
/// back takes it again.
pub(super) static LET_GO_BY_PLAYER: AtomicBool = AtomicBool::new(false);
/// The window that holds the mouse, or held it last (0: none, or it is gone).
pub(super) static LAST_HELD_IN: AtomicUsize = AtomicUsize::new(0);
/// When F10 let the mouse go ahead of the menu it opens (µs).
pub(super) static F10_AT: AtomicU64 = AtomicU64::new(0);
/// The last poll held the title's input back ([`note_held_back`]).
pub(super) static HELD_BACK: AtomicBool = AtomicBool::new(false);
/// How long F10's let-go waits for its menu. The poll that opens it comes
/// every 8 ms; an F10 that opened none by then is over.
const F10_WAIT_US: u64 = 250_000;
/// When the free mouse last moved (µs, 0: not since the start).
static FREE_MOVED_AT: AtomicU64 = AtomicU64::new(0);
/// How far the raw packets of the free mouse went since they last made a move
/// (`pack_motion`). Only the window's thread touches it.
static FREE_COUNTS: AtomicU64 = AtomicU64::new(0);

/// What decides whether a move takes the free mouse ([`Free::takes`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Free {
    /// The window is the one in front.
    front: bool,
    hud: HudMenuState,
    /// The F10 menu (also one about to open), the world map, a menu of the
    /// title that reads the mouse, or the start's wait for shaders.
    elsewhere: bool,
    /// [`LET_GO_BY_PLAYER`].
    by_player: bool,
    /// The keyboard and mouse are the device in use, no pad in hand.
    ours: bool,
}

impl Free {
    fn now(target: usize) -> Self {
        use crate::nativekbm::ui;
        Self {
            front: super::os_is_foreground(target),
            hud: hud_now(),
            elsewhere: crate::settings::is_open()
                || !matches!(super::MENU_CAPTURE.load(Ordering::Relaxed), super::MENU_CAP_IDLE | super::MENU_CAP_F10_OVER)
                || crate::mapmouse::is_map_active()
                || crate::menuhover::active()
                || ui::free_reason().is_some()
                || ui::wants_clicks()
                || larp_gpu::pipeline::holding_input(),
            by_player: LET_GO_BY_PLAYER.load(Ordering::Relaxed),
            ours: super::super::maps_keys(),
        }
    }

    /// Whether a move takes the mouse. Only a known "in play" will do: with a
    /// build whose menus cannot be read, it stays with the click.
    fn takes(self) -> bool {
        self.front && self.ours && !self.elsewhere && !self.by_player && self.hud == HudMenuState::Closed
    }
}

#[cfg(not(test))]
fn hud_now() -> HudMenuState {
    crate::mousehook::hud_menu_now()
}

#[cfg(test)]
pub(super) static HUD_FOR_TEST: Mutex<HudMenuState> = Mutex::new(HudMenuState::Unavailable);

#[cfg(test)]
fn hud_now() -> HudMenuState {
    *HUD_FOR_TEST.lock().unwrap_or_else(|e| e.into_inner())
}

/// A real move of the free mouse over the window: takes it when nothing else
/// has a claim to it.
pub(super) fn free_mouse_moved(hwnd: HWND) {
    if auto_capture() != AutoCapture::Off {
        take_moved(hwnd, || true);
    }
}

/// A raw packet of the free mouse, wherever the pointer is: beside the window
/// (another screen, a window that does not fill its own) no other message
/// tells of a move, and the camera would stand until the pointer crosses the
/// window. Out there the pointer can also be at work on something else, so
/// beside what a move over the window needs, no button may be down and no pad
/// the last thing used. An F10 without a menu has its own way back.
pub(super) fn free_mouse_sent(hwnd: HWND, delta: Option<(i32, i32)>) {
    if auto_capture() != AutoCapture::Anywhere {
        return;
    }
    let Some(delta) = delta else { return };
    if super::pad_last_active() || f10_undecided() {
        forget_free_counts();
    } else if counts_are_a_move(delta) {
        take_moved(hwnd, || !super::os_mouse_button_down());
    } else if !Free::now(hwnd as usize).takes() || super::os_mouse_button_down() || super::os_window_is_held(hwnd) {
        // Three counts during a drag must not turn one count after it into a move.
        forget_free_counts();
    }
}

/// Adds a raw packet's counts; whether the mouse went as far by now as the
/// pointer has to go for a move.
fn counts_are_a_move((dx, dy): (i32, i32)) -> bool {
    let (x, y) = super::unpack_motion(FREE_COUNTS.load(Ordering::Relaxed));
    let (x, y) = (x.saturating_add(dx), y.saturating_add(dy));
    let moved = super::deliberate_motion(x, y);
    FREE_COUNTS.store(if moved { 0 } else { super::pack_motion(x, y) }, Ordering::Relaxed);
    moved
}

pub(super) fn forget_free_counts() {
    FREE_COUNTS.store(0, Ordering::Relaxed);
}

/// The window the raw-input thread posts a free mouse's packets to. It hears
/// the mouse behind other windows too, where the title's own window would not.
pub(super) fn free_mouse_window() -> Option<usize> {
    let hwnd = super::mouse_hwnd();
    (hwnd != 0 && super::mnk_enabled() && super::os_is_foreground(hwnd)).then_some(hwnd)
}

/// The free mouse moved. `may`: what else has to hold, asked last.
fn take_moved(hwnd: HWND, may: impl FnOnce() -> bool) {
    FREE_MOVED_AT.store(now().max(1), Ordering::Relaxed);
    if Free::now(hwnd as usize).takes() && may() && super::set_capture(hwnd, true) {
        f10_settled();
        super::note_kbm_activity();
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            tracing::info!("mouse: moved in play while it was free, so it turns the camera now, without a click (said once)");
        }
    }
}

/// The window is destroyed.
pub(super) fn window_gone(hwnd: usize) {
    let _ = LAST_HELD_IN.compare_exchange(hwnd, 0, Ordering::Relaxed, Ordering::Relaxed);
}

/// F10 let the mouse go for the menu it is about to open. (Both under the
/// lock: the poll must not find this F10 with the time of the one before.)
pub(super) fn f10_pressed() {
    let _state_guard = super::CAPTURE_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    F10_AT.store(now(), Ordering::Relaxed);
    super::MENU_CAPTURE.store(super::MENU_CAP_F10_PENDING, Ordering::Relaxed);
}

/// Whether an F10 at `at` has waited long enough for its menu.
fn f10_over(at: u64, now: u64) -> bool {
    now.saturating_sub(at) >= F10_WAIT_US
}

/// Goes from one step of F10's let-go to the next, unless it is at another
/// by now: the window's thread and the poll both move it. Whether it went.
fn f10_step(from: u8, to: u8) -> bool {
    super::MENU_CAPTURE.compare_exchange(from, to, Ordering::Relaxed, Ordering::Relaxed).is_ok()
}

/// Each poll, first: whether it holds the title's input back. After the F10
/// menu closed that goes on until the key that closed it is up.
pub(in crate::modules::gameinput) fn note_held_back(held_back: bool) {
    HELD_BACK.store(held_back, Ordering::Relaxed);
}

/// The window loses the focus: whether the mouse was let go for a menu that
/// was seen open, which the focus owes from now on. An F10 whose menu may
/// still open keeps waiting for it; one that opened none is over.
pub(super) fn focus_takes_over_menu() -> bool {
    f10_step(super::MENU_CAP_F10_PENDING, super::MENU_CAP_F10_AWAY);
    f10_settled();
    f10_step(super::MENU_CAP_OPEN, super::MENU_CAP_IDLE)
}

/// The mouse is not the title's at all now (switched off, or no window is
/// known): nothing is owed for an F10 without a menu when it is again.
pub(super) fn f10_abandoned() {
    f10_step(super::MENU_CAP_F10_PENDING, super::MENU_CAP_IDLE);
    f10_step(super::MENU_CAP_F10_AWAY, super::MENU_CAP_IDLE);
    f10_settled();
}

/// The menu of an F10 is open, however late: the mouse comes back when it closes.
pub(super) fn f10_menu_is_open() {
    f10_step(super::MENU_CAP_F10_PENDING, super::MENU_CAP_OPEN);
    f10_step(super::MENU_CAP_F10_AWAY, super::MENU_CAP_OPEN);
    f10_step(super::MENU_CAP_F10_OVER, super::MENU_CAP_OPEN);
}

/// An F10 let the mouse go and no menu of it has been seen: when it comes
/// back is for [`f10_without_a_menu`], whatever else is owed.
pub(super) fn f10_undecided() -> bool {
    matches!(super::MENU_CAPTURE.load(Ordering::Relaxed), super::MENU_CAP_F10_PENDING | super::MENU_CAP_F10_AWAY | super::MENU_CAP_F10_OVER)
}

/// Nothing is owed any more for an F10 that opened no menu.
fn f10_settled() {
    f10_step(super::MENU_CAP_F10_OVER, super::MENU_CAP_IDLE);
}

/// Whether an F10 without a menu gives the mouse back now. No move of the
/// player asks for it, as one does in [`free_mouse_moved`], so beside what
/// holds there a pad must not have been the last thing used.
fn f10_gives_back(target: usize) -> bool {
    auto_capture() != AutoCapture::Off
        && !super::is_captured()
        && !super::pad_last_active()
        && Free::now(target).takes()
}

/// Each poll with the menu shut: an F10 that opened none gives the mouse of
/// the window `target` back in play. Anywhere else it is over with that, and
/// the next move in play takes the mouse: what is owed is never kept for a
/// moment the player no longer connects with the key. Only a key still down
/// that closed the menu ([`note_held_back`]) is waited for.
pub(super) fn f10_without_a_menu(target: usize) {
    use super::{MENU_CAP_F10_AWAY, MENU_CAP_F10_OVER, MENU_CAP_F10_PENDING, MENU_CAPTURE};
    if matches!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_F10_PENDING | MENU_CAP_F10_AWAY) {
        let _state_guard = super::CAPTURE_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if f10_over(F10_AT.load(Ordering::Relaxed), now()) {
            f10_step(MENU_CAP_F10_PENDING, MENU_CAP_F10_OVER);
            f10_step(MENU_CAP_F10_AWAY, super::MENU_CAP_IDLE);
        }
    }
    if MENU_CAPTURE.load(Ordering::Relaxed) != MENU_CAP_F10_OVER {
        return;
    }
    if !f10_gives_back(target) {
        f10_settled();
    } else if !HELD_BACK.load(Ordering::Relaxed) {
        super::os_post_cursor_sync(target);
    }
}

/// On the window's thread, after that nudge or any other: what held at the
/// poll is asked again, as a pad, a menu or another window can have come
/// between.
pub(super) fn settle_f10(hwnd: HWND) {
    // (Held back: the poll has not nudged, the message is another's.)
    if super::MENU_CAPTURE.load(Ordering::Relaxed) != super::MENU_CAP_F10_OVER || HELD_BACK.load(Ordering::Relaxed) {
        return;
    }
    if f10_gives_back(hwnd as usize) {
        super::set_capture(hwnd, true);
    }
    f10_settled();
}

/// How far from the centre, in client pixels, a taken pointer shows that its
/// clip does not hold.
const STRAY_PX: u32 = 4;

/// Whether the pointer of `lparam` left the `centre` it is kept at.
fn strayed(centre: (i32, i32), lparam: isize) -> bool {
    let (x, y) = (i32::from(lparam as u16 as i16), i32::from((lparam >> 16) as u16 as i16));
    x.abs_diff(centre.0).saturating_add(y.abs_diff(centre.1)) >= STRAY_PX
}

/// A move of the pointer while the mouse is taken: at the centre it cannot
/// move, so the system no longer holds it, whatever it says its clip is. The
/// check in `keep_clipped` runs on raw packets, and a system that sends those
/// only while it holds the pointer (Wayland's compositors) sends none now.
pub(super) fn taken_pointer_moved(hwnd: HWND, lparam: isize) {
    if !super::os_client_centre(hwnd).is_some_and(|centre| strayed(centre, lparam)) {
        return;
    }
    let now = now();
    if !super::clip_check_due(now, super::CLIP_CHECKED_AT.load(Ordering::Relaxed), false)
        || !super::os_is_foreground(hwnd as usize)
    {
        return;
    }
    super::CLIP_CHECKED_AT.store(now, Ordering::Relaxed);
    // Let go first: the same clip asked for again can count as no change.
    super::os_unclip();
    super::os_clip_center(hwnd);
}

/// How long a taken mouse sends nothing before its registration is looked at,
/// and how often then.
const SILENT_US: u64 = 1_000_000;

/// Time of capture, the last raw packet or the last registration check.
/// Window moves and a wandering pointer can keep the clip busy without a
/// single raw packet. Neither should postpone a registration check.
pub(super) static RAW_SEEN_OR_CHECKED_AT: AtomicU64 = AtomicU64::new(0);

/// Whether a taken mouse has sent nothing for [`SILENT_US`], nor was looked
/// at since.
fn taken_and_silent(now: u64) -> bool {
    if !super::is_captured() {
        return false;
    }
    let last = RAW_SEEN_OR_CHECKED_AT.load(Ordering::Relaxed);
    now.saturating_sub(last) >= SILENT_US
        && RAW_SEEN_OR_CHECKED_AT.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
}

/// Each poll: a taken mouse at rest, or one whose raw input another part of
/// the process (a mod's own menu) took and gave up again, which leaves the
/// process without any. A registration somebody has is left alone.
pub(super) fn watch_registration(now: u64) {
    if taken_and_silent(now) && super::restore_raw_mouse() {
        tracing::info!("mouse: another part of the process gave up the raw mouse input; the game window reads it again");
    }
}

/// The keys in use beside a moving mouse that is not taken.
#[derive(Debug)]
struct Unheld {
    since: u64,
    key_at: u64,
    said: bool,
}

/// How long keys and moves go on beside each other before the log says so.
const UNHELD_US: u64 = 3_000_000;
/// The longest pause of either that still counts as going on.
const UNHELD_GAP_US: u64 = 1_000_000;

impl Unheld {
    const NONE: Self = Self { since: 0, key_at: 0, said: false };

    /// One poll at `now`, with the mouse free. True once: time for the line.
    fn poll(&mut self, now: u64, keys: bool, moved_at: u64) -> bool {
        if keys {
            self.key_at = now.max(1);
        }
        let recent = |at: u64| at != 0 && now.saturating_sub(at) <= UNHELD_GAP_US;
        if !recent(self.key_at) || !recent(moved_at) {
            self.since = 0;
            return false;
        }
        if self.since == 0 {
            self.since = now.max(1);
        }
        !self.said && now.saturating_sub(self.since) >= UNHELD_US
    }

    /// The title gets no input for a while: what comes after does not go on
    /// from before.
    fn interrupted(&mut self) {
        (self.since, self.key_at) = (0, 0);
    }
}

static UNHELD: Mutex<Unheld> = Mutex::new(Unheld::NONE);
/// [`UNHELD`] holds something to forget once the mouse is taken.
static UNHELD_USED: AtomicBool = AtomicBool::new(false);

/// Each poll: says once per let-go that a player's camera stands because the
/// mouse is free, and why it is. `keys`: some are down; `None`: the title's
/// input is held back.
pub(in crate::modules::gameinput) fn watch_unheld(keys: Option<bool>) {
    let lock = || UNHELD.lock().unwrap_or_else(|e| e.into_inner());
    let Some(keys) = keys.filter(|_| super::mnk_enabled()) else {
        if UNHELD_USED.load(Ordering::Relaxed) {
            lock().interrupted();
        }
        return;
    };
    if super::is_captured() {
        if UNHELD_USED.swap(false, Ordering::Relaxed) {
            *lock() = Unheld::NONE;
        }
        return;
    }
    if !keys && !UNHELD_USED.load(Ordering::Relaxed) {
        return;
    }
    UNHELD_USED.store(true, Ordering::Relaxed);
    let mut unheld = lock();
    if !unheld.poll(now(), keys, FREE_MOVED_AT.load(Ordering::Relaxed)) {
        return;
    }
    let free = Free::now(super::mouse_hwnd());
    if !matches!(free.hud, HudMenuState::Closed | HudMenuState::Unavailable) || crate::mapmouse::is_map_active() {
        return;
    }
    unheld.said = true;
    drop(unheld);
    tracing::info!(
        window_in_front = free.front,
        let_go_with_f6 = free.by_player,
        menu_has_it = free.elsewhere,
        pad_in_hand = !free.ours,
        menus_readable = free.hud != HudMenuState::Unavailable,
        "mouse: the keys play and the mouse moves, but it does not turn the camera; a click into the game takes it (said once until then)"
    );
}

/// What a test found here, put back when it ends.
#[cfg(test)]
pub(super) struct Saved(bool, u64, u64, HudMenuState, usize);

#[cfg(test)]
impl Saved {
    pub(super) fn save_and_reset() -> Self {
        *UNHELD.lock().unwrap_or_else(|e| e.into_inner()) = Unheld::NONE;
        HELD_BACK.store(false, Ordering::Relaxed);
        let mut hud = HUD_FOR_TEST.lock().unwrap_or_else(|e| e.into_inner());
        Self(
            LET_GO_BY_PLAYER.swap(false, Ordering::Relaxed),
            F10_AT.swap(0, Ordering::Relaxed),
            FREE_MOVED_AT.swap(0, Ordering::Relaxed),
            std::mem::replace(&mut *hud, HudMenuState::Unavailable),
            LAST_HELD_IN.swap(0, Ordering::Relaxed),
        )
    }
}

#[cfg(test)]
impl Drop for Saved {
    fn drop(&mut self) {
        LET_GO_BY_PLAYER.store(self.0, Ordering::Relaxed);
        F10_AT.store(self.1, Ordering::Relaxed);
        FREE_MOVED_AT.store(self.2, Ordering::Relaxed);
        *HUD_FOR_TEST.lock().unwrap_or_else(|e| e.into_inner()) = self.3;
        LAST_HELD_IN.store(self.4, Ordering::Relaxed);
    }
}

/// F10's let-go is as old as if its menu had been waited for.
#[cfg(test)]
pub(super) fn age_f10_for_test() {
    F10_AT.store(0, Ordering::Relaxed);
    let started = std::time::Instant::now();
    while !f10_over(0, now()) {
        assert!(started.elapsed().as_secs() < 5, "the clock stands");
        std::thread::yield_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IN_PLAY: Free =
        Free { front: true, hud: HudMenuState::Closed, elsewhere: false, by_player: false, ours: true };

    #[test]
    fn a_move_takes_the_free_mouse_in_play_and_nowhere_else() {
        assert!(IN_PLAY.takes());
        for (why, free) in [
            ("another window in front", Free { front: false, ..IN_PLAY }),
            ("the title's pause menu", Free { hud: HudMenuState::Open, ..IN_PLAY }),
            ("no player yet", Free { hud: HudMenuState::Unknown, ..IN_PLAY }),
            ("menus that cannot be read", Free { hud: HudMenuState::Unavailable, ..IN_PLAY }),
            ("a menu or the map", Free { elsewhere: true, ..IN_PLAY }),
            ("let go with F6", Free { by_player: true, ..IN_PLAY }),
            ("a pad in hand", Free { ours: false, ..IN_PLAY }),
        ] {
            assert!(!free.takes(), "{why}");
        }
    }

    #[test]
    fn a_taken_pointer_off_its_centre_is_not_held() {
        let at = |x: i16, y: i16| ((y as u16 as isize) << 16) | x as u16 as isize;
        assert!(!strayed((960, 540), at(960, 540)));
        assert!(!strayed((960, 540), at(961, 542)));
        assert!(strayed((960, 540), at(964, 540)));
        assert!(strayed((960, 540), at(-3, -7)), "left of and above the window");
    }

    #[test]
    fn an_f10_waits_a_quarter_of_a_second_for_its_menu() {
        assert!(!f10_over(1_000, 1_000));
        assert!(!f10_over(1_000, 250_999));
        assert!(f10_over(1_000, 251_000));
        assert!(!f10_over(2_000, 1_000), "pressed after this poll read the clock");
    }

    /// Runs `unheld` in polls of 8 ms from `from` to `to`; when it spoke.
    fn run(unheld: &mut Unheld, from: u64, to: u64, keys: bool, moving: bool) -> Option<u64> {
        let mut moved_at = 0;
        (from..to).step_by(8_000).find(|&now| {
            if moving {
                moved_at = now;
            }
            let due = unheld.poll(now, keys, moved_at);
            unheld.said |= due;
            due
        })
    }

    #[test]
    fn the_log_speaks_after_three_seconds_of_both_and_once() {
        let mut unheld = Unheld::NONE;
        let at = run(&mut unheld, 1_000_000, 10_000_000, true, true).expect("said");
        assert!((4_000_000..4_008_000).contains(&at), "{at}");
        assert_eq!(run(&mut unheld, at, 20_000_000, true, true), None, "said already");
        assert_eq!(run(&mut { Unheld::NONE }, 1_000_000, 10_000_000, true, false), None, "a mouse at rest");
        assert_eq!(run(&mut { Unheld::NONE }, 1_000_000, 10_000_000, false, true), None, "no keys");
    }

    #[test]
    fn a_pause_starts_the_three_seconds_again() {
        let mut unheld = Unheld::NONE;
        assert_eq!(run(&mut unheld, 1_000_000, 3_000_000, true, true), None);
        assert_eq!(run(&mut unheld, 3_000_000, 5_000_000, false, false), None);
        assert_eq!(run(&mut unheld, 5_000_000, 7_900_000, true, true), None);
        assert!(run(&mut unheld, 7_900_000, 9_000_000, true, true).is_some());
    }

    /// Too short to count as a pause: a menu that was open for a moment, with keys and moves
    /// from the first poll after it on.
    #[test]
    fn input_held_back_starts_the_three_seconds_again() {
        let mut unheld = Unheld::NONE;
        assert_eq!(run(&mut unheld, 1_000_000, 3_900_000, true, true), None);
        unheld.interrupted();
        let at = run(&mut unheld, 3_908_000, 10_000_000, true, true).expect("said");
        assert!((6_908_000..6_916_000).contains(&at), "{at}");
        unheld.interrupted();
        assert_eq!(run(&mut unheld, at, 20_000_000, true, true), None, "said already");
    }

    #[test]
    fn a_poll_with_the_input_held_back_interrupts_the_watch() {
        use super::super::{CAPTURED, INPUT_TEST_LOCK, MNK_LIVE_ENABLED, controls_mode, ControlsMode};
        let _guard = INPUT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _saved = Saved::save_and_reset();
        let captured = CAPTURED.swap(false, Ordering::Relaxed);
        let enabled = MNK_LIVE_ENABLED.swap(true, Ordering::Relaxed);
        assert_ne!(controls_mode(), ControlsMode::Pad);
        let since = || UNHELD.lock().unwrap_or_else(|e| e.into_inner()).since;
        let play = || {
            FREE_MOVED_AT.store(now().max(1), Ordering::Relaxed);
            watch_unheld(Some(true));
            since()
        };
        let began = play();
        let held_back = {
            watch_unheld(None);
            since()
        };
        let again = play();
        MNK_LIVE_ENABLED.store(false, Ordering::Relaxed);
        watch_unheld(Some(true));
        let switched_off = since();
        CAPTURED.store(captured, Ordering::Relaxed);
        MNK_LIVE_ENABLED.store(enabled, Ordering::Relaxed);
        assert!(began != 0 && again != 0);
        assert_eq!((held_back, switched_off), (0, 0));
    }
}
