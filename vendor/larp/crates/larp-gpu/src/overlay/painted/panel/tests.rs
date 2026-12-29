use super::super::canvas::without_segoe;
use super::*;

const GIB: u64 = 1 << 30;

/// The words with this label of the 1 % low.
fn low(low: &str) -> Words<'_> {
    Words { cpu: "CPU (tahmini)", low, without_generated: "Graph and 1% low without generated frames", limit: None }
}

/// One of the longest sentences.
const LONG: &str = "Ein Limit außerhalb des Spiels hält die Bilder zurück: ein Bildlimit oder V-Sync des \
    Grafiktreibers oder eines anderen Programms.";

fn pink() -> Look {
    Look::of(None, 0.875)
}

/// The figures of the picture the panel was made after.
fn generated() -> Figures {
    let mut times: Vec<f32> = (0..120).map(|i| 17.2 + ((i * 37 % 11) as f32 - 5.0) * 0.07).collect();
    for (at, ms) in [(6, 27.0), (43, 29.5), (83, 26.5)] {
        times[at] = ms;
    }
    Figures {
        title_fps: Some(29.1),
        shown_fps: Some(58.1),
        generator: Some(("FSR", 2)),
        upscaler: Some("DLSS RR"),
        rays: true,
        times,
        median: 17.2,
        guide: 1,
        title_only: false,
        card_ms: Some(31.2),
        cpu_ms: Some(32.8),
        low1_fps: Some(42.0),
    }
}

/// The same from a presenter that does not say when it shows the pictures.
fn untimed() -> Figures {
    let f = generated();
    let times = f.times.iter().map(|ms| 2.0 * ms).collect();
    Figures { times, median: 34.4, guide: 2, title_only: true, low1_fps: Some(22.0), ..f }
}

/// Longer values than a title will have.
fn longest() -> Figures {
    Figures {
        title_fps: Some(1200.0),
        shown_fps: Some(4800.0),
        generator: Some(("DittoSR", 4)),
        upscaler: Some("DittoSR"),
        card_ms: Some(1234.5),
        cpu_ms: Some(1234.5),
        low1_fps: Some(1000.0),
        ..generated()
    }
}

/// The colour over grey, as the overlay blends it.
fn over_grey(c: &Canvas, x: f32, y: f32) -> [u8; 3] {
    let p = c.px[y as usize * c.w as usize + x as usize];
    std::array::from_fn(|i| p[i].saturating_add((128 * (255 - u32::from(p[3])) / 255) as u8))
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    (0..3).all(|i| a[i].abs_diff(b[i]) <= 3)
}

/// No text reaches into another or out of the card, whatever the figures, the size, the label's
/// language and the letters are.
#[test]
fn no_text_is_drawn_over_another() {
    texts_are_apart();
    without_segoe();
    texts_are_apart();
}

fn texts_are_apart() {
    let look = pink();
    let lows = ["1% low", "1% peggiore", "1 %-Tiefstwert der Bildrate", "1% самых медленных кадров"];
    let memory = [None, Some((8 * GIB, 0)), Some((24 * GIB, 24 * GIB)), Some((1024 * GIB, 1024 * GIB))];
    let slow = |median: f32| Figures { median, guide: GUIDES.len() - 1, times: vec![median; 9], ..untimed() };
    for (f, k) in [
        (generated(), 0.85),
        (longest(), 0.85),
        (longest(), 1.148),
        (Figures::default(), 2.295),
        (longest(), 4.59),
        (untimed(), 0.85),
        (untimed(), 1.148),
        (slow(90.0), 1.148),
        (slow(180.0), 1.148),
        (slow(900.0), 1.148),
    ] {
        for (label, memory) in lows.iter().zip(memory) {
            let limit = (label.len() % 2 == 0).then_some(LONG);
            let pen = draw(&f, memory, &look, Words { limit, ..low(label) }, k);
            let (w, h) = (pen.canvas.w as f32, pen.canvas.h as f32);
            for (i, a) in pen.texts.iter().enumerate() {
                assert!(a[0] >= 0.0 && a[1] >= 0.0 && a[2] <= w - 14.0 * k && a[3] <= h, "{a:?} of {w} x {h}");
                for b in &pen.texts[i + 1..] {
                    let apart = a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1];
                    assert!(apart, "{a:?} and {b:?} at {k}, {label}");
                }
            }
        }
    }
}

#[test]
fn the_chips_are_of_what_runs() {
    let texts = |f: &Figures| chips(f).into_iter().map(|c| c.0).collect::<Vec<_>>();
    assert_eq!(texts(&generated()), ["FSR 2\u{d7}", "DLSS RR", "RT"]);
    assert_eq!(chips(&generated()).iter().map(|c| c.1).collect::<Vec<_>>(), [true, false, false]);
    assert_eq!(texts(&Figures { upscaler: Some("FSR"), ..Figures::default() }), ["FSR"]);
    assert_eq!(texts(&Figures::default()), Vec::<String>::new());
}

/// Without a chip the card is lower by the row, not left with an empty line.
#[test]
fn no_chips_leave_no_row() {
    let look = pink();
    let tall = |f: &Figures| draw(f, None, &look, low("1% low"), 1.0).canvas.h;
    assert_eq!((tall(&generated()), tall(&Figures::default())), (237, 204));
}

/// The sentence has the room its lines need under the card's memory, and none without one.
#[test]
fn the_sentence_makes_the_card_as_much_higher_as_it_has_lines() {
    let look = pink();
    let card = |limit| draw(&generated(), None, &look, Words { limit, ..low("1% low") }, 1.0);
    let (without, short, long) = (card(None), card(Some("A few words.")), card(Some(LONG)));
    let texts = |pen: &Pen| pen.texts.len() - without.texts.len();
    assert_eq!((without.canvas.h, short.canvas.h, texts(&short)), (237, 260, 1));
    let lines = texts(&long);
    assert!((2..=4).contains(&lines), "{lines} lines");
    assert_eq!(long.canvas.h, (H + CHIPS + SENTENCE + LINE * lines as f32).ceil() as u32);
}

#[test]
fn the_columns_say_what_is_not_known() {
    let values = |f: &Figures| columns(f, low("1% low")).map(|c| c.1);
    let text = |t: &str| Some(t.to_owned());
    assert_eq!(values(&generated()), [text("31.2 ms"), text("32.8 ms"), text("42 FPS")]);
    assert_eq!(values(&Figures { card_ms: Some(120.4), ..Figures::default() }), [text("120 ms"), None, None]);
    assert_eq!((ms(99.94), ms(99.96)), ("99.9 ms".to_owned(), "100 ms".to_owned()));
}

/// The bar is as long as the part of the budget in use, and changes its colour over it.
#[test]
fn the_memorys_bar_is_the_use_of_the_budget() {
    assert_eq!(share(Some((3 * GIB, 12 * GIB))), Some(0.25));
    assert_eq!(share(Some((13 * GIB, 12 * GIB))), Some(1.0));
    assert_eq!([share(None), share(Some((GIB, 0))), share(Some((0, GIB)))], [None; 3]);

    let look = pink();
    let bar = |used: u64| {
        let c = draw(&Figures::default(), Some((used, 12 * GIB)), &look, low("1% low"), 2.0).canvas;
        let y = 2.0 * (H - 15.0);
        [0.2, 0.3, 0.9].map(|part| over_grey(&c, 2.0 * (PAD + (W - 2.0 * PAD) * part), y))
    };
    let [used, free, _] = bar(3 * GIB);
    assert!(near(used, look.accent) && !near(free, look.accent), "{used:?} {free:?}");
    let over = bar(13 * GIB);
    assert!(over.iter().all(|&c| near(c, OVER)), "{over:?}");
}

/// One dot for each spike, on the longest of its frames.
#[test]
fn each_spike_has_one_dot() {
    let times = [16.0, 40.0, 16.0, 16.0, 30.0, 55.0, 41.0, 16.0, 33.0];
    assert_eq!(tops(&times, |i| spike(times[i], 16.0)), [1, 5, 8]);
    assert_eq!(tops(&[16.0, 17.0], |_| false), Vec::<usize>::new());
}

/// Spikes, and only they, are drawn in the warmer colour, inside of the graph's box.
#[test]
fn spikes_are_drawn_warm_and_within_the_graph() {
    let look = pink();
    let warm = |f: &Figures| {
        let c = draw(f, None, &look, low("1% low"), 2.0).canvas;
        let at = |i: usize| (i % c.w as usize, i / c.w as usize);
        let found: Vec<_> = (0..c.px.len()).filter(|&i| c.px[i] == [SPIKE[0], SPIKE[1], SPIKE[2], 255]).map(at).collect();
        found
    };
    let mut f = generated();
    let some = warm(&f);
    assert!(some.len() > 100);
    f.times[60] = 900.0;
    let more = warm(&f);
    assert!(more.len() > some.len());
    let top = (50.0 + CHIPS) * 2.0;
    assert!(more.iter().all(|&(_, y)| (top..top + 63.4 * 2.0).contains(&(y as f32))), "in the box");
    f.times = vec![17.0; 120];
    assert_eq!(warm(&f), []);
}

#[test]
fn a_chosen_colour_is_the_accent_and_the_default_the_pictures_pink() {
    assert_eq!((pink().accent, pink().ground), ([231, 156, 196], [17, 16, 20]));
    for (name, background) in panels::COLOURS.into_iter().skip(1) {
        let look = Look::of(Some(background), 1.0);
        let [r, g, b] = look.accent.map(f32::from);
        // Light enough to read on the card, which stays dark.
        assert!(0.2126 * r + 0.7152 * g + 0.0722 * b > 140.0, "{name}: {:?}", look.accent);
        assert!(look.ground.iter().all(|&v| v < 48), "{name}: {:?}", look.ground);
        // In the chosen hue: the channels in the same order.
        let order = |c: [f32; 3]| {
            let mut places = [0, 1, 2];
            places.sort_by(|&i, &j| c[i].total_cmp(&c[j]));
            places
        };
        assert_eq!(order([r, g, b]), order(background[1]), "{name}: {:?}", look.accent);
    }
}

/// A graph of the title's frames alone says so while frame generation runs.
#[test]
fn a_graph_without_the_generated_frames_says_so() {
    let look = pink();
    let texts = |f: &Figures| draw(f, None, &look, low("1% low"), 1.0).texts.len();
    let own = texts(&generated());
    assert_eq!(texts(&untimed()), own + 1);
}

/// "Panel background" at 0 % leaves only the text, the graph and the bar.
#[test]
fn the_ground_is_as_solid_as_chosen() {
    let middle = |strength: f32| {
        let look = Look::of(None, strength);
        let c = draw(&generated(), None, &look, low("1% low"), 1.0).canvas;
        c.px[(6 * c.w + c.w / 2) as usize]
    };
    assert_eq!(middle(0.0), [0; 4]);
    assert_eq!(middle(1.0), [17, 16, 20, 255]);
    assert_eq!(middle(0.5)[3], 128);
}

/// A text of more than its room is set smaller until it fits.
#[test]
fn a_long_text_is_set_smaller() {
    let mut c = Canvas::new(200, 30);
    let style = Style { face: Face::Semibold, size: 15.0, color: WHITE, rim: 0.0 };
    let text = "a text of far more than the room";
    let own = c.line((0.0, 20.0), 1e4, style, Align::Left, text);
    let fitted = c.line((0.0, 20.0), 100.0, style, Align::Left, text);
    assert!(own > 150.0 && fitted > 60.0 && fitted <= 100.0, "{own} {fitted}");
}

/// Without Segoe UI (Wine) other letters stand in for it, and the card has its figures all the same.
#[test]
fn a_card_without_segoe_has_its_text() {
    let look = pink();
    let bright = |c: &Canvas| c.px.iter().filter(|p| p[0] > 200 && p[1] > 200 && p[2] > 200).count();
    let own = bright(&draw(&generated(), None, &look, low("1% low"), 1.148).canvas);
    without_segoe();
    let other = bright(&draw(&generated(), None, &look, low("1% low"), 1.148).canvas);
    assert!(own > 500 && other > 500, "{own} {other}");
}

/// The panel at the usual heights over a bright and a dark scene, for the eye: BMP files in
/// `LARP_PANEL_PICTURES`.
#[test]
#[ignore = "writes pictures to LARP_PANEL_PICTURES"]
fn medium_panel_pictures() {
    let Some(dir) = std::env::var_os("LARP_PANEL_PICTURES") else {
        return;
    };
    let plain = Figures {
        title_fps: Some(74.0),
        shown_fps: None,
        generator: None,
        upscaler: Some("DLSS"),
        times: (0..120).map(|i| 13.5 + ((i * 53 % 17) as f32 - 8.0) * 0.12).collect(),
        median: 13.5,
        guide: 1,
        card_ms: Some(12.9),
        cpu_ms: Some(9.4),
        low1_fps: Some(61.0),
        ..generated()
    };
    let fast = Figures {
        title_fps: Some(120.0),
        shown_fps: Some(480.0),
        generator: Some(("DLSS", 4)),
        times: (0..120).map(|i| if i % 29 == 11 { 15.0 } else { 8.3 + ((i * 53 % 17) as f32 - 8.0) * 0.06 }).collect(),
        median: 8.3,
        guide: 0,
        card_ms: Some(8.1),
        cpu_ms: Some(5.9),
        low1_fps: Some(104.0),
        ..generated()
    };
    let bare = Figures { upscaler: None, rays: false, ..plain.clone() };
    let slow = Figures {
        title_fps: Some(8.0),
        times: (0..40).map(|i| 125.0 + (i % 7) as f32 * 4.0).collect(),
        median: 137.0,
        guide: 4,
        card_ms: Some(121.0),
        cpu_ms: None,
        low1_fps: None,
        ..bare.clone()
    };
    let chosen = |name: &str| panels::COLOURS.iter().find(|c| c.0 == name).map(|c| c.1);
    let shade = 0.875;
    let mem = |used: f64, budget: f64| Some(((used * GIB as f64) as u64, (budget * GIB as f64) as u64));
    let english = Words {
        cpu: "CPU est.",
        limit: Some("The processor holds the frames back: one game thread is busy 97% of the time, the card 71%."),
        ..low("1% low")
    };
    let german = Words { cpu: "CPU ca.", low: "1%-Tiefstwert (Bildrate)", without_generated: "Graph und 1%-Low ohne erzeugte Bilder", limit: Some(LONG) };
    let russian = Words { cpu: "CPU (оценка)", low: "1% самых медленных", without_generated: "График и 1% low без сгенерированных кадров", limit: None };
    let chinese = Words { cpu: "CPU（估算）", low: "1% 低帧", without_generated: "图表和 1% 低帧不含生成帧", limit: Some("处理器限制了帧率：一个游戏线程有 97% 的时间在忙，显卡为 71%。") };
    let fast_untimed = Figures { title_only: true, ..fast.clone() };
    for (name, height, f, memory, look, words, scale) in [
        ("fg", 1080, &generated(), mem(8.3, 10.5), Look::of(None, shade), english, 1.0),
        ("fg", 2160, &generated(), mem(8.3, 10.5), Look::of(None, shade), english, 1.0),
        ("fg", 1440, &generated(), mem(8.3, 10.5), Look::of(None, shade), english, 1.0),
        ("fg", 720, &generated(), mem(8.3, 10.5), Look::of(None, shade), english, 1.0),
        ("plain", 1080, &plain, mem(8.3, 10.5), Look::of(None, shade), english, 1.0),
        ("plain", 2160, &plain, mem(8.3, 10.5), Look::of(None, shade), english, 1.0),
        ("bare", 1080, &bare, mem(8.3, 10.5), Look::of(None, shade), english, 1.0),
        ("slow", 1080, &slow, None, Look::of(None, shade), english, 1.0),
        ("fast-german", 1080, &fast, mem(24.0, 24.0), Look::of(None, shade), german, 1.0),
        ("untimed", 1080, &untimed(), mem(8.3, 10.5), Look::of(None, shade), english, 1.0),
        ("untimed", 720, &untimed(), mem(8.3, 10.5), Look::of(None, shade), english, 1.0),
        ("untimed-russian", 2160, &fast_untimed, mem(24.0, 24.0), Look::of(None, shade), russian, 1.0),
        ("untimed-german", 1080, &untimed(), mem(24.0, 24.0), Look::of(None, shade), german, 1.0),
        ("untimed-chinese", 2160, &untimed(), mem(24.0, 24.0), Look::of(None, shade), chinese, 1.0),
        ("fast-russian", 2160, &fast, mem(24.0, 24.0), Look::of(None, shade), russian, 1.0),
        ("longest", 1080, &longest(), mem(11.2, 10.5), Look::of(None, shade), german, 1.0),
        ("petrol", 1080, &generated(), mem(8.3, 10.5), Look::of(chosen("petrol"), shade), english, 1.0),
        ("navy", 2160, &generated(), mem(8.3, 10.5), Look::of(chosen("navy"), shade), english, 1.0),
        ("wine", 1080, &generated(), mem(11.2, 10.5), Look::of(chosen("wine"), shade), english, 1.0),
        ("no-ground", 1080, &generated(), mem(8.3, 10.5), Look::of(None, 0.0), english, 1.0),
        ("double", 1080, &generated(), mem(8.3, 10.5), Look::of(None, shade), english, 2.0),
        // (The last ones: these letters stay for the rest of the thread.)
        ("other-letters", 1080, &generated(), mem(8.3, 10.5), Look::of(None, shade), english, 1.0),
        ("other-letters-longest", 2160, &longest(), mem(24.0, 24.0), Look::of(None, shade), german, 1.0),
    ] {
        if name.starts_with("other-letters") {
            without_segoe();
        }
        let started = std::time::Instant::now();
        let card = draw(f, memory, &look, words, small::scale(height).max(LEAST_SCALE) * scale).canvas;
        println!("{name} at {height}: {} x {} in {:?}", card.w, card.h, started.elapsed());
        let (w, h, margin) = (card.w + 40, card.h + 40, 20);
        let mut bmp = b"BM".to_vec();
        for v in [54 + w * h * 4, 0, 54, 40, w, h.wrapping_neg(), 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
            bmp.extend(v.to_le_bytes());
        }
        for y in 0..h {
            for x in 0..w {
                // A sky that goes from bright to dark, and a pattern to see what is let through.
                let light = 0.35 + 0.65 * x as f32 / w as f32 - if (x / 16 + y / 16) % 2 == 0 { 0.08 } else { 0.0 };
                let under = [200.0 * light, 170.0 * light, 185.0 * light];
                let over = (x.wrapping_sub(margin) < card.w && y.wrapping_sub(margin) < card.h)
                    .then(|| card.px[((y - margin) * card.w + x - margin) as usize]);
                let [r, g, b, a] = over.unwrap_or_default();
                let mix = |c: u8, under: f32| (f32::from(c) + under * (255.0 - f32::from(a)) / 255.0).min(255.0) as u8;
                bmp.extend([mix(b, under[2]), mix(g, under[1]), mix(r, under[0]), 255]);
            }
        }
        std::fs::write(std::path::Path::new(&dir).join(format!("medium-{name}-{height}.bmp")), bmp).expect("written");
    }
}
