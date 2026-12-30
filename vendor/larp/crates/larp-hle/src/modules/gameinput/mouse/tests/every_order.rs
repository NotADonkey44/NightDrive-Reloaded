//! Every order in which the player, the menus, the map, other windows, the
//! input poll and the raw-input thread can act on the mouse: all states they
//! reach are walked, with the system mocked, and the rules in [`broken`] are
//! checked at each step. What another thread does in halves are steps of their
//! own. A second walk has the title's own menus in place of that thread. Not
//! walked: a second game window.
//!
//! A sequence reported here belongs into a test of its own beside the others.

use std::collections::{HashMap, VecDeque};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

use super::*;
use crate::mousehook::HudMenuState;

const WINDOW: usize = 0x1001;
const OTHER: usize = 0x2222;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Click,
    F6,
    F10,
    /// The quarter of a second an F10 waits for its menu is up.
    F10TimeUp,
    MenuOpens,
    MenuCloses,
    MapOpens,
    MapCloses,
    /// Another window comes to the front; the window is told later.
    OtherInFront,
    ToldFocusLost,
    FocusBack,
    PadUsed,
    PadPutDown,
    MouseMoves,
    /// With the pointer beside the window, which gets the raw packets only.
    MouseMovesBeside,
    Poll,
    /// A `WM_NULL`, the poll's or anybody's.
    Null,
    /// A key that closed a menu is down: the title gets no input.
    InputHeldBack,
    InputFree,
    /// A menu of the title, or no player yet.
    NotInPlay,
    InPlay,
    MouseKeyboardOff,
    MouseKeyboardOn,
    /// The raw-input thread has a packet for the window, which it may have noted at any time
    /// before. It decides whether the packet is play's, and posts it if not.
    RawThreadDecides,
    /// It turns the camera with the packet it took for play's, whatever happened since.
    RawThreadTurns,
    PostedPacketArrives,
    RawThreadStops,
    /// A menu of the title that reads the mouse, and what it asks of the window.
    TitleMenuOpens,
    TitleMenuCloses,
    SyncArrives,
}

const WITH_RAW_THREAD: &[Event] = {
    use Event::*;
    &[
        Click, F6, F10, F10TimeUp, MenuOpens, MenuCloses, MapOpens, MapCloses, OtherInFront, ToldFocusLost, FocusBack,
        PadUsed, PadPutDown, MouseMoves, MouseMovesBeside, Poll, Null, InputHeldBack, InputFree, NotInPlay, InPlay,
        MouseKeyboardOff, MouseKeyboardOn, RawThreadDecides, RawThreadTurns, PostedPacketArrives, RawThreadStops,
    ]
};

const WITH_TITLE_MENUS: &[Event] = {
    use Event::*;
    &[
        Click, F6, F10, F10TimeUp, MenuOpens, MenuCloses, MapOpens, MapCloses, OtherInFront, ToldFocusLost, FocusBack,
        PadUsed, PadPutDown, MouseMoves, MouseMovesBeside, Poll, Null, TitleMenuOpens, TitleMenuCloses, SyncArrives,
    ]
};

/// A menu of the title reads the mouse, for the hook this test puts in.
static TITLE_MENU: AtomicBool = AtomicBool::new(false);

/// Why the mouse is free, by what happened and not by what the code notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Free {
    /// Held, or never taken.
    No,
    F6,
    /// F10, and no menu was seen.
    F10,
    /// A menu, the map or another window: it is made good.
    Owed,
    /// A menu seen after the F10's time was up: it may be.
    MayBeOwed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct State {
    // What the code notes.
    held: bool,
    registered: bool,
    last_held_in: bool,
    map_released: bool,
    focus_released: bool,
    title_menu_released: bool,
    menu_capture: u8,
    let_go_by_player: bool,
    pad_last: bool,
    held_back: bool,
    pointer_seen: bool,
    // The world around it.
    pad_in_hand: bool,
    key_down: bool,
    menu: bool,
    map: bool,
    front: bool,
    to_be_told: bool,
    in_play: bool,
    f10_time_up: bool,
    switched_on: bool,
    title_menu: bool,
    // On their way.
    sync_posted: bool,
    raw_thread_turns: bool,
    packet_posted: bool,
    free: Free,
}

fn window() -> HWND {
    WINDOW as HWND
}

fn say(message: u32, wparam: usize, lparam: isize) {
    handle_window_message(window(), message, wparam, lparam);
}

/// One input poll; whether it nudges the window. (What it asks for the title's menus is in
/// `SYNC_POSTED`.)
fn poll(s: &State) -> bool {
    MockOsGuard::take_ops();
    note_held_back(s.menu || s.key_down);
    retake_after_release();
    MockOsGuard::take_ops().contains(&MockOsOp::PostCursorSync(WINDOW))
}

impl State {
    fn start(held: bool) -> Self {
        Self {
            held,
            registered: held,
            last_held_in: held,
            map_released: false,
            focus_released: false,
            title_menu_released: false,
            menu_capture: MENU_CAP_IDLE,
            let_go_by_player: false,
            pad_last: false,
            held_back: false,
            pointer_seen: false,
            pad_in_hand: false,
            key_down: false,
            menu: false,
            map: false,
            front: true,
            to_be_told: false,
            in_play: true,
            f10_time_up: true,
            switched_on: true,
            title_menu: false,
            sync_posted: false,
            raw_thread_turns: false,
            packet_posted: false,
            free: Free::No,
        }
    }

    /// Makes the world as it is here.
    fn put_world(&self) {
        crate::settings::set_menu_open_for_test(self.menu);
        crate::mapmouse::set_map_active_for_test(self.map);
        MockOsGuard::set_foreground(if self.front { WINDOW } else { OTHER });
        title_shows(if self.in_play { HudMenuState::Closed } else { HudMenuState::Unknown });
        MNK_LIVE_ENABLED.store(self.switched_on, Ordering::Relaxed);
        TITLE_MENU.store(self.title_menu, Ordering::Relaxed);
        if self.pad_in_hand {
            super::super::super::ACTIVITY.observe(0, super::super::super::now() + 3_600_000_000);
        } else {
            super::super::super::ACTIVITY.gone(0);
        }
        // (Never up by the clock, however slowly this runs.)
        retake::F10_AT.store(if self.f10_time_up { 0 } else { u64::MAX }, Ordering::Relaxed);
    }

    /// Makes the code's notes as they are here.
    fn put_notes(&self) {
        let window_if = |yes: bool| if yes { WINDOW } else { 0 };
        CAPTURED.store(self.held, Ordering::Relaxed);
        CAPTURE_HWND.store(window_if(self.held), Ordering::Relaxed);
        set_thread_hidden_by_hwnd_for_test(window_if(self.held));
        *RAW_INPUT_HWND.lock().unwrap() = window_if(self.registered);
        retake::LAST_HELD_IN.store(window_if(self.last_held_in), Ordering::Relaxed);
        MAP_RELEASED.store(self.map_released, Ordering::Relaxed);
        FOCUS_RELEASED.store(self.focus_released, Ordering::Relaxed);
        TITLE_MENU_RELEASED.store(self.title_menu_released, Ordering::Relaxed);
        SYNC_POSTED.store(self.sync_posted, Ordering::Relaxed);
        RAW_PACKET_POSTED.store(self.packet_posted, Ordering::Relaxed);
        MENU_CAPTURE.store(self.menu_capture, Ordering::Relaxed);
        retake::LET_GO_BY_PLAYER.store(self.let_go_by_player, Ordering::Relaxed);
        PAD_LAST_ACTIVE.store(self.pad_last, Ordering::Relaxed);
        retake::HELD_BACK.store(self.held_back, Ordering::Relaxed);
        UNCAPTURED_MOUSE_HWND.store(window_if(self.pointer_seen), Ordering::Relaxed);
        UNCAPTURED_MOUSE_XY.store(0, Ordering::Relaxed);
    }

    /// This world with the notes as the code has them now. What nothing reads
    /// in a state is left out of it, so that it counts as one.
    fn noted(self) -> Self {
        let held = is_captured();
        let menu_capture = MENU_CAPTURE.load(Ordering::Relaxed);
        let f10_waits = matches!(menu_capture, MENU_CAP_F10_PENDING | MENU_CAP_F10_AWAY | MENU_CAP_F10_OVER)
            || self.free == Free::F10;
        Self {
            held,
            registered: raw_input_hwnd() == WINDOW,
            last_held_in: retake::LAST_HELD_IN.load(Ordering::Relaxed) == WINDOW,
            map_released: MAP_RELEASED.load(Ordering::Relaxed),
            focus_released: FOCUS_RELEASED.load(Ordering::Relaxed),
            title_menu_released: TITLE_MENU_RELEASED.load(Ordering::Relaxed),
            menu_capture,
            let_go_by_player: retake::LET_GO_BY_PLAYER.load(Ordering::Relaxed),
            pad_last: PAD_LAST_ACTIVE.load(Ordering::Relaxed),
            held_back: menu_capture == MENU_CAP_F10_OVER && retake::HELD_BACK.load(Ordering::Relaxed),
            pointer_seen: !held && UNCAPTURED_MOUSE_HWND.load(Ordering::Relaxed) == WINDOW,
            f10_time_up: self.f10_time_up || !f10_waits,
            sync_posted: SYNC_POSTED.load(Ordering::Relaxed),
            packet_posted: RAW_PACKET_POSTED.load(Ordering::Relaxed),
            ..self
        }
    }

    /// Does `event` to the code as it stands; `None`: it cannot happen here.
    fn act(self, event: Event) -> Option<Self> {
        use Event::*;
        let mut s = self;
        let possible = match event {
            // (Behind another window its raw input is not the window's.)
            Click | F6 | F10 | OtherInFront | MouseMovesBeside => s.front,
            F10TimeUp => !s.f10_time_up,
            ToldFocusLost => s.to_be_told,
            FocusBack => !s.front,
            RawThreadDecides => !s.raw_thread_turns,
            RawThreadTurns => s.raw_thread_turns,
            PostedPacketArrives => s.packet_posted,
            RawThreadStops => s.registered,
            TitleMenuOpens => !s.title_menu,
            TitleMenuCloses => s.title_menu,
            SyncArrives => s.sync_posted,
            _ => true,
        };
        if !possible {
            return None;
        }
        match event {
            F10TimeUp => s.f10_time_up = true,
            MenuOpens | MenuCloses => s.menu = event == MenuOpens,
            MapOpens | MapCloses => s.map = event == MapOpens,
            OtherInFront => (s.front, s.to_be_told) = (false, true),
            ToldFocusLost => s.to_be_told = false,
            FocusBack => (s.front, s.to_be_told) = (true, false),
            PadUsed | PadPutDown => s.pad_in_hand = event == PadUsed,
            InputHeldBack | InputFree => s.key_down = event == InputHeldBack,
            NotInPlay | InPlay => s.in_play = event == InPlay,
            MouseKeyboardOff | MouseKeyboardOn => s.switched_on = event == MouseKeyboardOn,
            RawThreadTurns => s.raw_thread_turns = false,
            TitleMenuOpens | TitleMenuCloses => s.title_menu = event == TitleMenuOpens,
            _ => {}
        }
        s.put_world();
        match event {
            Click => say(wm::WM_LBUTTONDOWN, 0, 0),
            F6 => say(wm::WM_KEYDOWN, 0x75, 0),
            F10 => say(wm::WM_SYSKEYDOWN, 0x79, 0),
            ToldFocusLost => say(wm::WM_KILLFOCUS, 0, 0),
            FocusBack => {
                if self.to_be_told {
                    say(wm::WM_KILLFOCUS, 0, 0);
                }
                say(wm::WM_SETFOCUS, 0, 0);
            }
            PadUsed => PAD_LAST_ACTIVE.store(true, Ordering::Relaxed),
            MouseMoves => {
                say(wm::WM_INPUT, 0, 0);
                for place in [0, 9, 0] {
                    say(wm::WM_MOUSEMOVE, 0, place);
                }
            }
            MouseMovesBeside => say(wm::WM_INPUT, 0, 0),
            Poll => {
                poll(&s);
            }
            Null => say(wm::WM_NULL, 0, 0),
            // (The two halves of `raw_thread_packet`.)
            RawThreadDecides if raw_packet_is_plays(WINDOW) => s.raw_thread_turns = true,
            RawThreadDecides => raw_thread_packet(WINDOW, 0),
            RawThreadTurns => turn_if_still_held(WINDOW, 0, Some((4, 0))),
            PostedPacketArrives => say(WM_LARP_RAW_PACKET, 4, 1),
            TitleMenuOpens | TitleMenuCloses => request_sync(),
            SyncArrives => sync_menu_capture(window()),
            RawThreadStops => raw_thread::hand_back_with(0x3003, || None, || ()),
            _ => {}
        }
        s.free = self.freed_by(event, &s, is_captured());
        if self.held && s.free == Free::F10 {
            s.f10_time_up = false;
            retake::F10_AT.store(u64::MAX, Ordering::Relaxed);
        }
        MockOsGuard::take_ops();
        Some(s.noted())
    }

    /// Why the mouse is free after `event`, which left the world as `now`.
    fn freed_by(&self, event: Event, now: &State, held: bool) -> Free {
        use Event::*;
        if held {
            return Free::No;
        }
        if self.held {
            return match event {
                _ if !now.switched_on => Free::No,
                _ if now.menu => Free::Owed,
                F6 => Free::F6,
                F10 => Free::F10,
                _ => Free::Owed,
            };
        }
        // Whoever looks at the menu sees it: the poll and the window at a message.
        let looks = matches!(
            event,
            Click | F6 | F10 | MouseMoves | MouseMovesBeside | Null | Poll | FocusBack | PostedPacketArrives
        );
        match self.free {
            Free::F10 if looks && now.menu && now.switched_on => {
                if self.f10_time_up { Free::MayBeOwed } else { Free::Owed }
            }
            // Switched off, the F10 is dropped.
            Free::F10 if event == Poll && !now.switched_on => Free::No,
            free => free,
        }
    }
}

/// The rules `event` broke on the way from `was` to `is`.
fn broken(was: &State, event: Event, is: &State) -> Vec<&'static str> {
    use Event::*;
    let mut broken = Vec::new();
    let mut must = |holds: bool, rule: &'static str| {
        if !holds {
            broken.push(rule);
        }
    };
    let owed = matches!(was.free, Free::Owed | Free::MayBeOwed);
    let by_player = matches!(event, Click | F6);
    let raw = matches!(event, MouseMovesBeside | PostedPacketArrives);
    let f10_waits = matches!(was.menu_capture, MENU_CAP_F10_PENDING | MENU_CAP_F10_AWAY | MENU_CAP_F10_OVER);
    let expected = match event {
        RawThreadDecides => {
            let plays = was.held && was.switched_on && !was.menu && !was.map;
            State {
                raw_thread_turns: plays,
                packet_posted: was.packet_posted || !plays,
                ..*was
            }
        }
        RawThreadTurns => State { raw_thread_turns: false, pad_last: was.pad_last && !was.held, ..*was },
        _ => *is,
    };
    must(
        *is == expected,
        "in play the raw-input thread turns the camera and notes that the mouse was used last; everything else it only posts",
    );
    if is.held && !was.held {
        must(is.switched_on, "never taken while keyboard and mouse are switched off");
        must(!is.menu, "never taken in the F10 menu");
        must(is.front, "never taken behind another window");
        must(!(is.map || is.title_menu) || event == F6, "on the map and in the title's menus only F6 takes it");
        must(was.free != Free::F6 || by_player, "after F6 only a click or F6 takes it");
        must(event != Click || !was.pad_in_hand, "a click does not take it from a pad in hand");
        must(
            by_player || was.free != Free::F10 || was.f10_time_up,
            "an F10 that waits for its menu keeps it free",
        );
        if event == MouseMoves {
            must(owed || (was.in_play && !was.pad_in_hand), "a move takes it in play and without a pad in hand");
        } else if raw {
            must(
                owed || (was.in_play && !was.pad_in_hand && !was.pad_last && !f10_waits),
                "a move beside the window takes it in play, with no pad used last and no F10 to wait for",
            );
        } else if !by_player {
            let f10_is_over = was.free == Free::F10 && was.in_play && !was.pad_in_hand && !was.pad_last && !was.held_back;
            must(owed || f10_is_over, "without the player it comes back only if that is owed, or for an F10 without a menu in play");
        }
    }
    if is.held && is.switched_on {
        must(
            !is.map_released && !is.focus_released && !is.title_menu_released && !is.let_go_by_player
                && is.menu_capture == MENU_CAP_IDLE,
            "nothing is owed for a held mouse",
        );
        must(
            !is.menu || !matches!(event, Click | MouseMoves | MouseMovesBeside | Null | PostedPacketArrives),
            "let go in the F10 menu",
        );
        must(!was.to_be_told || !matches!(event, ToldFocusLost | FocusBack), "let go when the focus went");
    }
    let nothing_open = is.switched_on && is.front && !is.menu && !is.map && !is.title_menu;
    if event == MouseMoves && nothing_open && is.in_play && !is.pad_in_hand {
        must(
            is.held || was.free == Free::F6 || matches!(was.menu_capture, MENU_CAP_F10_PENDING | MENU_CAP_F10_AWAY),
            "a move in play takes it, unless F6 let it go or an F10 waits",
        );
    }
    if raw && nothing_open && is.in_play && !is.pad_in_hand && !was.pad_last {
        must(
            is.held || was.free == Free::F6 || f10_waits,
            "a move beside the window in play takes it too, unless F6 let it go or an F10 waits",
        );
    }
    // (After a menu of the title it waits until the pad is put down.)
    if is.free == Free::Owed && nothing_open && !(is.title_menu_released && is.pad_in_hand) {
        // (The caller puts the next state, so this one can go on.)
        if poll(is) {
            say(wm::WM_NULL, 0, 0);
        }
        if SYNC_POSTED.load(Ordering::Relaxed) {
            sync_menu_capture(window());
        }
        must(is_captured(), "what is owed is made good by the poll, with a pad too");
    }
    broken
}

#[test]
fn in_every_order_the_mouse_is_taken_only_where_it_may_be() {
    // Alone in its process: other tests open the menu and the map for themselves.
    const CHILD: &str = "LARP_TEST_MOUSE_EVERY_ORDER_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
            .env_remove("LARP_CONTROLS")
            .env_remove("DARNER_CONTROLS")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success(), "{said}\n{}", String::from_utf8_lossy(&result.stderr));
        assert!(said.contains("states walked"), "the walk did not run:\n{said}");
        println!("{said}");
        return;
    }
    let _guard = INPUT_TEST_LOCK.lock().unwrap();
    let _mock = MockOsGuard::install();
    let _reset = CaptureStateReset::save_and_reset(false);
    // Walk the most permissive mode, including motion beside the window.
    with_mock_os(|mock| mock.auto_capture = retake::AutoCapture::Anywhere);
    MockOsGuard::set_raw_mouse_delta(Some((4, 0)));
    // The clock is past an F10's wait, for the states in which that is up.
    retake::age_f10_for_test();
    let hook = crate::nativekbm::ui::Cursor {
        wheel_owns_buttons: || false,
        left_press: |_| crate::nativekbm::ui::LeftPress::Titles,
        takes_wheel: |_| false,
        free_reason: || TITLE_MENU.load(Ordering::Relaxed).then_some("a menu"),
        watch_state: || (),
        refresh_arrow: |_| (),
        apply_pad_cursor: || (),
        wants_clicks: || TITLE_MENU.load(Ordering::Relaxed),
        on_message: |_, _, _, _| false,
    };
    assert!(crate::nativekbm::ui::CURSOR.set(hook).is_ok());
    let failed = [walk(WITH_RAW_THREAD, 20_000), walk(WITH_TITLE_MENUS, 2_000)].concat();
    assert!(failed.is_empty(), "{failed}");
}

/// Walks every state that `events` lead to, at least `fewest`. The rules that were broken, each
/// with the shortest way there.
fn walk(events: &[Event], fewest: usize) -> String {
    let started = std::time::Instant::now();
    let mut from: HashMap<State, Option<(State, Event)>> = HashMap::new();
    let mut next = VecDeque::new();
    for held in [false, true] {
        from.insert(State::start(held), None);
        next.push_back(State::start(held));
    }
    let path = |from: &HashMap<State, Option<(State, Event)>>, mut at: State| {
        let mut events = Vec::new();
        while let Some((before, event)) = from[&at] {
            events.push(event);
            at = before;
        }
        events.reverse();
        (at, events)
    };
    let mut failed: Vec<(&str, String)> = Vec::new();
    let (mut steps, mut longest) = (0u32, 0);
    while let Some(was) = next.pop_front() {
        for &event in events {
            was.put_world();
            was.put_notes();
            let Some(is) = was.act(event) else { continue };
            steps += 1;
            if !from.contains_key(&is) {
                from.insert(is, Some((was, event)));
                next.push_back(is);
                // Now and then the whole way from the start, nothing put in between: a state is
                // all there is to know, and each of them can really be reached.
                if from.len() % 97 == 0 {
                    let (start, events) = path(&from, is);
                    start.put_world();
                    start.put_notes();
                    let end = events.iter().fold(start, |s, &event| s.act(event).unwrap());
                    assert_eq!(end, is, "from held: {}, {events:?}", start.held);
                    longest = longest.max(events.len());
                }
            }
            for rule in broken(&was, event, &is) {
                if failed.iter().all(|(known, _)| *known != rule) {
                    let (start, mut events) = path(&from, was);
                    events.push(event);
                    failed.push((rule, format!("from {}: {events:?}\n    {was:?}\n    {is:?}", if start.held { "held" } else { "free" })));
                }
            }
        }
    }
    println!("{} states walked, {steps} steps, the longest way tried {longest}, {:?}", from.len(), started.elapsed());
    assert!(from.len() > fewest, "the events no longer reach much");
    failed.iter().map(|(rule, way)| format!("\n{rule}\n  {way}")).collect()
}
