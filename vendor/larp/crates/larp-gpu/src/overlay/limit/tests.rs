use super::*;

const MB: u64 = 1 << 20;

/// A line of a played run's log, a Ryzen 5 5600X with an RTX 3070 Ti: the rate, the time of a
/// frame, how busy the card was by the layer's queues, and its memory in use and the budget.
/// (Those logs do not have what the threads ran, Windows' own share, or the render thread's wait
/// at the title's fence: none of them is known here.)
fn logged(fps: f64, frame_ms: f64, busy: f64, [used, budget]: [u64; 2], waits: Waits) -> Reading {
    let mut waited = [[0.0; CAUSES]; THREADS];
    waited[0][Cause::Sleep as usize] = waits.sleep / frame_ms;
    waited[2][Cause::Pace as usize] = waits.pace / frame_ms;
    waited[2][Cause::Present as usize] = waits.present / frame_ms;
    Reading {
        fps,
        cap: 60.0,
        queues: Some(busy / 100.0),
        waited,
        render_known: false,
        // (The log's line is of five seconds.)
        pipelines: waits.pipelines / 5000.0,
        memory: Some((used * MB, budget * MB)),
        ..Reading::default()
    }
}

/// The waits such a line has, in ms: of a frame the driver's low latency sleep, the wait for the
/// frame limit and the swap chain's `Present`; and for pipelines, of the whole line.
#[derive(Default)]
struct Waits {
    sleep: f64,
    pace: f64,
    present: f64,
    pipelines: f64,
}

fn none() -> Waits {
    Waits::default()
}

/// What a player of each run would have been told.
#[test]
fn recorded_runs_are_judged_by_what_held_them() {
    let cap = logged(60.2, 16.6, 26.0, [1293, 7249], Waits { pace: 15.32, present: 0.44, ..none() });
    assert_eq!(judge(&cap), Some(Limit::Cap { fps: 60.0 }), "the title's menu");

    let shaders = logged(24.0, 41.6, 45.0, [5179, 6761], Waits { sleep: 1.4, pace: 5.07, present: 0.61, pipelines: 2797.2 });
    assert_eq!(judge(&shaders), Some(Limit::Shaders), "the first streets after an update");
    let few = logged(22.0, 45.5, 60.0, [5801, 6950], Waits { pace: 0.02, present: 0.56, pipelines: 341.5, ..none() });
    assert_eq!(judge(&few), Some(Limit::Nothing), "a few pipelines are not what holds the frames");

    let memory = logged(15.6, 64.0, 98.0, [6852, 6644], Waits { sleep: 34.1, ..none() });
    assert_eq!(judge(&memory), Some(Limit::Memory { used: 6852 * MB, budget: 6644 * MB }), "ray reconstruction");

    let card = Some(Limit::Card { card: 1.0 });
    assert_eq!(judge(&logged(26.7, 37.5, 100.0, [6255, 6829], none())), card);
    // The low latency mode sleeps and leaves the card a gap.
    for (fps, ms, busy, memory, sleep) in [
        (19.5, 51.2, 82.0, [6669, 6912], 25.8),
        (22.9, 43.7, 80.0, [6307, 6862], 21.9),
        (20.4, 49.0, 93.0, [6550, 6644], 25.3),
    ] {
        let reading = logged(fps, ms, busy, memory, Waits { sleep, ..none() });
        assert_eq!(judge(&reading), Some(Limit::Card { card: busy / 100.0 }), "{fps} fps");
    }

    assert_eq!(judge(&logged(22.4, 44.6, 90.0, [6309, 6920], none())), Some(Limit::Both));

    // Not the card, and these logs do not say how busy the processor was.
    for (fps, ms, busy, memory, pace, present) in [
        (26.2, 38.1, 70.0, [5596, 6924], 0.02, 0.41),
        (20.9, 47.9, 71.0, [5832, 6817], 0.10, 0.37),
        (18.0, 55.5, 68.0, [5832, 6767], 0.18, 0.41),
    ] {
        let reading = logged(fps, ms, busy, memory, Waits { pace, present, ..none() });
        assert_eq!(judge(&reading), Some(Limit::Nothing), "{fps} fps");
    }

    // Seconds at the limit and seconds under it in one line: no one cause.
    for (fps, ms, busy, memory, pace) in [(39.4, 25.4, 48.0, [4944, 7249], 7.92), (26.2, 38.1, 58.0, [5503, 6666], 12.17)] {
        assert_eq!(judge(&logged(fps, ms, busy, memory, Waits { pace, ..none() })), Some(Limit::Nothing), "{fps} fps");
    }
}

/// 27 frames a second with the card at 71 %: slow for the title, and not the card's doing. All
/// that a panel can measure is known, and nothing works all the time.
fn slow() -> Reading {
    Reading {
        ran: [0.3, 0.5, 0.2].map(Some),
        render_known: true,
        processors: Some(0.4),
        ..logged(27.0, 37.0, 71.0, [5596, 6924], none())
    }
}

/// The same with the render thread at work all the time.
fn thread() -> Reading {
    Reading { ran: [0.4, 0.97, 0.6].map(Some), ..slow() }
}

const THREAD: Option<Limit> = Some(Limit::Thread { busy: 0.97, card: 0.71 });

/// The threads of a frame may stand at a lock or read files: that they wait for nothing the layer
/// knows of does not make it the processor.
#[test]
fn the_processor_is_named_only_where_it_is_seen_at_work() {
    assert_eq!(judge(&slow()), Some(Limit::Nothing));
    assert_eq!(judge(&Reading { ran: [None; THREADS], processors: None, ..slow() }), Some(Limit::Nothing));
    assert_eq!(judge(&thread()), THREAD);
    assert_eq!(judge(&Reading { processors: Some(0.97), ..slow() }), Some(Limit::Processor { card: 0.71 }));
    assert_eq!(judge(&Reading { processors: Some(0.9), ..slow() }), Some(Limit::Nothing));
}

#[test]
fn a_thread_that_works_all_the_time_is_named() {
    assert_eq!(judge(&thread()), THREAD);
    assert_eq!(judge(&Reading { ran: [0.4, 0.8, 0.6].map(Some), ..slow() }), Some(Limit::Nothing));
    // One that spins in a wait runs, and does no work.
    let mut spins = thread();
    spins.waited[1][Cause::Card as usize] = 0.5;
    assert_eq!(judge(&spins), Some(Limit::Nothing));
    // Whether the render thread spins is not known without its waits; of the others it is.
    assert_eq!(judge(&Reading { render_known: false, ..thread() }), Some(Limit::Nothing));
    assert_eq!(judge(&Reading { render_known: false, ran: [0.97, 0.4, 0.6].map(Some), ..slow() }), THREAD);
}

#[test]
fn a_limit_outside_of_the_game_is_told_from_a_generators_pacing() {
    let mut held = Reading { fps: 40.0, queues: Some(0.5), ..slow() };
    held.waited[2][Cause::Present as usize] = 0.4;
    assert_eq!(judge(&held), Some(Limit::Outside));
    assert_eq!(judge(&Reading { generated: true, ..held }), Some(Limit::Nothing));
}

/// The driver's low latency sleep is the game's own setting at work, however long it is.
#[test]
fn the_low_latency_sleep_is_no_limit_outside_of_the_game() {
    let mut sleeps = Reading { fps: 40.0, queues: Some(0.5), ..slow() };
    sleeps.waited[0][Cause::Sleep as usize] = 0.6;
    assert_eq!(judge(&sleeps), Some(Limit::Nothing));
    // With the card nearly full it is the card that the sleep waits for.
    assert_eq!(judge(&Reading { queues: Some(0.8), ..sleeps }), Some(Limit::Card { card: 0.8 }));
}

/// The larger of the two counts is right: each can miss work of the card's.
#[test]
fn windows_count_and_the_layers_complete_each_other() {
    let of = |queues, windows| judge(&Reading { queues, windows, ..slow() });
    assert_eq!(of(Some(0.71), Some(0.99)), Some(Limit::Card { card: 0.99 }));
    assert_eq!(of(Some(0.99), Some(0.4)), Some(Limit::Card { card: 0.99 }));
    assert_eq!(of(None, Some(0.9)), Some(Limit::Both));
}

#[test]
fn nothing_is_claimed_without_the_measurements_for_it() {
    // Not how busy the card is: only what needs no such count.
    let blind = Reading { queues: None, ..thread() };
    assert_eq!(judge(&blind), None);
    assert_eq!(judge(&Reading { pipelines: 0.5, ..blind }), Some(Limit::Shaders));
    // At the limit's rate by chance, with no thread waiting for the limit.
    assert_eq!(judge(&Reading { fps: 59.0, ..thread() }), THREAD);
}

/// The first cause shows after three seconds, another one only after it held, and one odd second
/// changes nothing.
#[test]
fn a_cause_is_shown_once_it_held() {
    // (Figures whose means are exact.)
    let of = |queues| Reading { queues: Some(queues), processors: Some(1.0), ..slow() };
    let (processor, card) = (of(0.75), of(1.0));
    let mut judge = Judge::default();
    let mut shown = |reading| judge.add(reading);
    let first = Some(Limit::Processor { card: 0.75 });
    assert_eq!([processor; 3].map(&mut shown), [None, None, first]);
    // One second of another kind: the figure follows the mean, the cause stays.
    assert_eq!(shown(card), Some(Limit::Processor { card: 0.8125 }));
    assert_eq!([processor; 4].map(&mut shown)[3], first);
    let later = [card; 8].map(&mut shown);
    let at = later.iter().position(|l| matches!(l, Some(Limit::Card { .. }))).expect("the card in the end");
    assert!((HELD as usize - 1..=SECONDS + HELD as usize).contains(&at), "{later:?}");
    assert_eq!(later[7], Some(Limit::Card { card: 1.0 }));
}

/// A second of `frames` frames, to tell it from others.
fn second(frames: f64) -> Second {
    Second { frames, frame_ms: 20.0, busy_percent: None, waited: [[0; CAUSES]; THREADS], generated: false }
}

/// What is there for the thread of the opening `of`, without a wait: a second's frames, 0 for none,
/// `None` where it has to end.
fn next(desk: &Desk, of: u64) -> Option<f64> {
    match desk.next(of, Duration::ZERO) {
        Came::Second(second) => Some(second.frames),
        Came::Quiet => Some(0.0),
        Came::Closed => None,
    }
}

/// A thread that was busy for three seconds measures the last one, and nothing is left over.
#[test]
fn only_the_newest_second_waits_to_be_measured() {
    let desk = Desk::new();
    let first = desk.put(second(1.0)).expect("the panel opened");
    assert_eq!([2.0, 3.0].map(|frames| desk.put(second(frames))), [None, None], "one thread for it");
    assert_eq!(next(&desk, first), Some(3.0));
    assert_eq!(next(&desk, first), Some(0.0));
}

/// The panel closes and opens again while its thread is still at a query.
#[test]
fn the_thread_of_a_closed_panel_touches_nothing_of_the_next_one() {
    let desk = Desk::new();
    let old = desk.put(second(1.0)).expect("the panel opened");
    assert_eq!(next(&desk, old), Some(1.0));
    desk.show(old, Some(Limit::Shaders));
    assert_eq!(desk.shown(), Some(Limit::Shaders));
    desk.close();
    assert_eq!(desk.shown(), None, "gone with the panel");
    desk.show(old, Some(Limit::Shaders));
    assert_eq!(desk.shown(), None, "nobody is there to write for");

    let new = desk.put(second(2.0)).expect("a thread of its own");
    assert_eq!(next(&desk, old), None);
    desk.show(new, Some(Limit::Both));
    for late in [Some(Limit::Shaders), None] {
        desk.show(old, late);
        assert_eq!(desk.shown(), Some(Limit::Both), "{late:?}");
    }
    assert_eq!(next(&desk, new), Some(2.0), "the old one did not take it");
}

#[test]
fn a_waiting_thread_is_told_of_a_second_and_of_the_end() {
    let desk = Desk::new();
    let of = desk.put(second(1.0)).expect("the panel opened");
    let hour = Duration::from_secs(3600);
    std::thread::scope(|threads| {
        let told = threads.spawn(|| {
            let mut frames = Vec::new();
            while let Came::Second(second) = desk.next(of, hour) {
                frames.push(second.frames);
            }
            frames
        });
        while desk.papers().latest.is_some() {
            std::thread::yield_now();
        }
        desk.put(second(2.0));
        while desk.papers().latest.is_some() {
            std::thread::yield_now();
        }
        desk.close();
        assert_eq!(told.join().expect("it ended"), [1.0, 2.0]);
    });
}

#[test]
fn every_cause_has_its_sentence_and_figures() {
    for (limit, figures) in [
        (Limit::Cap { fps: 60.0 }, &["60"][..]),
        (Limit::Shaders, &[]),
        (Limit::Memory { used: 6852 * MB, budget: 6644 * MB }, &["6.7", "6.5"]),
        (Limit::Card { card: 0.98 }, &["98"]),
        (Limit::Thread { busy: 0.97, card: 0.71 }, &["97", "71"]),
        (Limit::Processor { card: 0.71 }, &["71"]),
        (Limit::Both, &[]),
        (Limit::Outside, &[]),
        (Limit::Nothing, &[]),
    ] {
        let text = limit.text();
        assert!(!text.contains("perf.") && !text.contains('{'), "{text}");
        assert!(figures.iter().all(|figure| text.contains(figure)), "{text}");
    }
}

#[test]
fn a_sentence_is_broken_where_its_language_breaks() {
    let at = |columns: usize| move |line: &str| larp_core::i18n::display_width(line) <= columns;
    let text = "The graphics card holds the frames back.";
    assert_eq!(lines(text, at(20)), ["The graphics card", "holds the frames", "back."]);
    assert_eq!(lines(text, at(80)), [text]);
    // No line begins with a full stop, and a number stays whole.
    assert_eq!(lines("显卡限制了帧率：它有 97% 的时间在忙。", at(16)), ["显卡限制了帧率：", "它有 97% 的时间", "在忙。"]);
    // A word longer than a line has one of its own.
    assert_eq!(lines("a Bildschirmsynchronisation b", at(8)), ["a", "Bildschirmsynchronisation", "b"]);
    assert_eq!(lines("", at(8)), Vec::<String>::new());
}
