//! The medium performance panel: a card with the rates, what runs, a graph of the last frames'
//! times, the card's and the processor's time of a frame with the 1 % low, the card's memory, and
//! a sentence on what holds the frames back.
//! Only the drawing is here; what each figure is stands in [`super::figures`].

use super::super::{limit, panels, perf};
use super::canvas::{Align, Canvas, Face, Style, reach};
use super::figures::{Figures, GUIDES, PLACES, spike, thinned};
use super::small;

/// The card's width and the room inside of its edge, in the units [`small::scale`] is of, as every
/// size here.
const W: f32 = 340.0;
const PAD: f32 = 15.3;
/// Its height without the row of chips, and what that row adds.
const H: f32 = 203.8;
const CHIPS: f32 = 33.2;
/// What the sentence at the bottom adds, and each line of it.
const SENTENCE: f32 = 6.0;
const LINE: f32 = 16.4;
/// On a low screen the card shrinks no further than this many pixels a unit: its small letters
/// would close up.
const LEAST_SCALE: f32 = 0.85;

const WHITE: [u8; 3] = [246, 244, 249];
const LABEL: [u8; 3] = [172, 168, 178];
/// A frame that took far longer than the others, and memory in use over the budget (the full
/// panel's colour for that).
const SPIKE: [u8; 3] = [241, 160, 166];
const OVER: [u8; 3] = [228, 182, 100];

const RATE: (Face, f32) = (Face::Bold, 29.0);
const VALUE: (Face, f32) = (Face::Bold, 15.0);
const TEXT: (Face, f32) = (Face::Semibold, 13.0);
const SMALL: (Face, f32) = (Face::Semibold, 12.3);

/// The colours the menu decides ("Panel colour" and "Panel background").
pub(super) struct Look {
    /// The generator's chip, the graph's line and the memory's bar.
    accent: [u8; 3],
    ground: [u8; 3],
    /// How solid the ground is, 0 to 1.
    strength: f32,
}

impl Look {
    pub(super) fn chosen() -> Self {
        Self::of(panels::chosen_background(), panels::text_opacity())
    }

    /// Without a colour chosen the card's own: soft pink on near black. A chosen one, by its
    /// corners, is the accent in its hue and tints the ground.
    fn of(chosen: Option<[[f32; 3]; 4]>, strength: f32) -> Self {
        const GROUND: [u8; 3] = [17, 16, 20];
        let (accent, ground) = match chosen {
            None => ([231, 156, 196], GROUND),
            Some([dark, light, _, _]) => {
                (accent_of(light), std::array::from_fn(|i| (f32::from(GROUND[i]) * 0.75 + dark[i] * 0.25).round() as u8))
            }
        };
        Self { accent, ground, strength }
    }
}

/// `color` as light and at most as strong as the card's own pink, in its own hue: the backgrounds
/// to choose from are too dark for a line or a letter on the card.
fn accent_of(color: [f32; 3]) -> [u8; 3] {
    const LIGHT: f32 = 0.76;
    const STRONG: f32 = 0.61;
    // (Lightness and saturation as HSL has them; the hue is each channel's place between the two.)
    let room = |light: f32| 1.0 - (2.0 * light - 1.0).abs();
    let color = color.map(|v| v / 255.0);
    let (most, least) = (color.iter().copied().fold(0.0, f32::max), color.iter().copied().fold(1.0, f32::min));
    let (middle, spread) = ((most + least) / 2.0, most - least);
    let strong = (1.5 * spread / room(middle).max(1e-3)).min(STRONG);
    let wider = if spread > 0.0 { strong * room(LIGHT) / spread } else { 0.0 };
    color.map(|v| ((LIGHT + (v - middle) * wider) * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// The card's words that have a translation.
#[derive(Clone, Copy)]
struct Words<'a> {
    /// The processor's time is an estimate, and its label says so.
    cpu: &'a str,
    low: &'a str,
    /// Said in the graph when it and the low leave the generated frames out ([`Figures::title_only`]).
    without_generated: &'a str,
    /// What holds the frames back ([`limit::sentence`]).
    limit: Option<&'a str>,
}

/// The canvas with the card's units on it.
struct Pen<'a> {
    canvas: Canvas,
    k: f32,
    look: &'a Look,
    /// Where each text is, `[left, top, right, bottom]` in pixels.
    #[cfg(test)]
    texts: Vec<[f32; 4]>,
}

impl Pen<'_> {
    fn style(&self, (face, size): (Face, f32), color: [u8; 3]) -> Style {
        Style { face, size: size * self.k, color, rim: (1.0 - self.look.strength) * 1.6 }
    }

    fn reach(&self, font: (Face, f32), text: &str) -> f32 {
        reach(self.style(font, WHITE), text) / self.k
    }

    /// A text on the line `base` in no more than `room` units; returns how far it reaches.
    fn text(&mut self, (x, base): (f32, f32), room: f32, font: (Face, f32), color: [u8; 3], align: Align, text: &str) -> f32 {
        let style = self.style(font, color);
        let k = self.k;
        let reach = self.canvas.line((x * k, base * k), room * k, style, align, text);
        #[cfg(test)]
        {
            let left = if align == Align::Right { x * k - reach } else { x * k };
            self.texts.push([left, base * k - 0.72 * style.size, left + reach, base * k]);
        }
        reach / k
    }

    /// `[x, y, w, h]` in whole pixels, so that straight edges are sharp.
    fn pixels(&self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        let at = |v: f32| (v * self.k).round();
        let (left, top) = (at(x), at(y));
        [left, top, (at(x + w) - left).max(1.0), (at(y + h) - top).max(1.0)]
    }

    fn rounded(&mut self, shape: [f32; 4], r: f32, color: [u8; 3], alpha: f32) {
        let shape = self.pixels(shape);
        self.canvas.rounded(shape, r * self.k, color, alpha);
    }

    /// A lighter place on the ground, as solid as the ground is.
    fn lighter(&mut self, shape: [f32; 4], r: f32, by: f32) {
        self.rounded(shape, r, [255; 3], by * self.look.strength);
    }

    fn strokes(&mut self, lines: &[[(f32, f32); 2]], thick: f32, color: [u8; 3]) {
        let k = self.k;
        let lines: Vec<_> = lines.iter().map(|line| line.map(|(x, y)| (x * k, y * k))).collect();
        self.canvas.strokes(&lines, (thick * k).max(1.25), color);
    }
}

/// A time as the panels write it: with a decimal under 100 ms.
fn ms(ms: f64) -> String {
    if ms < 99.95 { format!("{ms:.1} ms") } else { format!("{ms:.0} ms") }
}

/// What stands for a figure that is not known.
const UNKNOWN: &str = "\u{2013}";

/// The row under the rates: what runs, the generator with its factor first and in the accent.
fn chips(f: &Figures) -> Vec<(String, bool)> {
    let mut chips = Vec::with_capacity(3);
    if let Some((name, times)) = f.generator {
        chips.push((format!("{name} {times}\u{d7}"), true));
    }
    chips.extend(f.upscaler.map(|name| (name.to_owned(), false)));
    chips.extend(f.rays.then(|| ("RT".to_owned(), false)));
    chips
}

/// The three columns: the label and its value.
fn columns(f: &Figures, words: Words) -> [(String, Option<String>); 3] {
    [
        ("GPU".to_owned(), f.card_ms.map(|v| ms(v.into()))),
        (words.cpu.to_owned(), f.cpu_ms.map(|v| ms(v.into()))),
        (words.low.to_owned(), f.low1_fps.map(|v| format!("{v:.0} FPS"))),
    ]
}

/// The card for a screen `height` high; `memory`: the card's memory in use and its budget, in bytes.
pub(super) fn paint(f: &Figures, memory: Option<(u64, u64)>, look: &Look, height: u32, panel_scale: f32) -> Canvas {
    let sentence = limit::sentence();
    let words = Words {
        limit: sentence.as_deref(),
        cpu: larp_core::i18n::text("perf.cpu_estimate"),
        low: larp_core::i18n::text("perf.1pct_low"),
        without_generated: larp_core::i18n::text("perf.without_generated"),
    };
    draw(f, memory, look, words, small::scale(height).max(LEAST_SCALE) * panel_scale).canvas
}

fn draw<'a>(f: &Figures, memory: Option<(u64, u64)>, look: &'a Look, words: Words, k: f32) -> Pen<'a> {
    let chips = chips(f);
    let sentence = words.limit.map_or(Vec::new(), |text| {
        let style = Style { face: SMALL.0, size: SMALL.1 * k, color: WHITE, rim: 0.0 };
        limit::lines(text, |line| reach(style, line) <= (W - 2.0 * PAD) * k)
    });
    let above = if chips.is_empty() { H } else { H + CHIPS };
    let h = if sentence.is_empty() { above } else { above + SENTENCE + LINE * sentence.len() as f32 };
    let mut pen = Pen {
        canvas: Canvas::new((W * k).ceil() as u32, (h * k).ceil() as u32),
        k,
        look,
        #[cfg(test)]
        texts: Vec::new(),
    };
    let edge = pen.pixels([0.0, 0.0, W, h]);
    pen.canvas.rounded(edge, 13.0 * k, look.ground, look.strength);
    let rim = look.ground.map(|v| v.saturating_add(34));
    pen.canvas.outline(edge, 13.0 * k, k.max(1.0), rim, look.strength);

    head(&mut pen, f);
    let mut top = 50.0;
    if !chips.is_empty() {
        chip_row(&mut pen, &chips, 48.4);
        top += CHIPS;
    }
    graph(&mut pen, f, words.without_generated, top);
    top += 63.4;
    let room = (W - 2.0 * PAD) / 3.0;
    for (i, (label, value)) in columns(f, words).iter().enumerate() {
        let x = PAD + room * i as f32;
        // (The last one ends at the card's edge, the others clear of the next.)
        let room = if i == 2 { room } else { room - 8.0 };
        pen.text((x, top + 20.8), room, TEXT, LABEL, Align::Left, label);
        let (value, color) = value.as_deref().map_or((UNKNOWN, LABEL), |v| (v, WHITE));
        pen.text((x, top + 39.8), room, VALUE, color, Align::Left, value);
    }
    memory_row(&mut pen, memory, top + 64.2);
    for (i, line) in sentence.iter().enumerate() {
        pen.text((PAD, above + 6.7 + LINE * i as f32), W - 2.0 * PAD, SMALL, WHITE, Align::Left, line);
    }
    pen
}

/// The title's rate, with frame generation an arrow and the swap chain's, and at the right the time
/// from picture to picture of the rate named last.
fn head(pen: &mut Pen, f: &Figures) {
    const BASE: f32 = 36.6;
    const ARROW: f32 = 20.5;
    const GAP: f32 = 8.5;
    let rate = |fps: f64| format!("{fps:.0}");
    let title = f.title_fps.map_or(UNKNOWN.to_owned(), rate);
    let shown = f.shown_fps.map(rate);
    let time = f.shown_fps.or(f.title_fps).filter(|fps| *fps > 0.0).map(|fps| ms(1000.0 / fps));

    let mut room = W - 2.0 * PAD;
    if let Some(time) = time {
        room -= pen.text((W - PAD, BASE), room, (TEXT.0, 14.5), LABEL, Align::Right, &time) + 10.0;
    }
    // (All of it smaller where the rates are too long for the rest: the letters keep their size
    // to each other.)
    let own = pen.reach(RATE, &title)
        + shown.as_deref().map_or(0.0, |shown| 2.0 * GAP + ARROW + pen.reach(RATE, shown))
        + 7.0
        + pen.reach(TEXT, "FPS");
    let fit = (room / own).min(1.0);
    let sized = |(face, size): (Face, f32)| (face, size * fit);
    let mut x = PAD;
    x += pen.text((x, BASE), room, sized(RATE), WHITE, Align::Left, &title);
    if let Some(shown) = shown {
        x += GAP * fit;
        let (tip, middle, wing) = (x + ARROW * fit, BASE - 10.2 * fit, 7.4 * fit);
        let lines = [
            [(x + 1.3, middle), (tip - 1.3, middle)],
            [(tip - wing - 1.3, middle - wing), (tip - 1.3, middle)],
            [(tip - wing - 1.3, middle + wing), (tip - 1.3, middle)],
        ];
        pen.strokes(&lines, 2.6 * fit, WHITE);
        x = tip + GAP * fit;
        x += pen.text((x, BASE), room, sized(RATE), WHITE, Align::Left, &shown);
    }
    pen.text((x + 7.0 * fit, BASE), room, sized(TEXT), LABEL, Align::Left, "FPS");
}

fn chip_row(pen: &mut Pen, chips: &[(String, bool)], y: f32) {
    const TALL: f32 = 24.2;
    const SIDE: f32 = 8.2;
    const GAP: f32 = 6.0;
    let own: f32 = chips.iter().map(|(text, _)| pen.reach(TEXT, text) + 2.0 * SIDE + GAP).sum::<f32>() - GAP;
    let fit = ((W - 2.0 * PAD) / own).min(1.0);
    let font = (TEXT.0, TEXT.1 * fit);
    let mut x = PAD;
    for (text, accent) in chips {
        let wide = pen.reach(font, text) + 2.0 * SIDE * fit;
        let shape = [x, y, wide, TALL];
        let color = if *accent {
            let accent = pen.look.accent;
            // (Not less than a hint of it where the ground is let through: it is the chip's colour.)
            pen.rounded(shape, 6.0, accent, 0.18 * pen.look.strength.max(0.5));
            accent.map(|v| (f32::from(v) + (255.0 - f32::from(v)) * 0.25) as u8)
        } else {
            pen.lighter(shape, 6.0, 0.095);
            WHITE
        };
        pen.text((x + SIDE * fit, y + 16.7), wide, font, color, Align::Left, text);
        x += wide + GAP * fit;
    }
}

/// The last pictures' times as a line on two guide lines, each spike in a warmer colour with a dot
/// on its top. One past the top of the box is drawn at its top.
fn graph(pen: &mut Pen, f: &Figures, without_generated: &str, y: f32) {
    const TALL: f32 = 63.4;
    /// How far above the time 0 the upper guide line is.
    const UPPER: f32 = 32.0;
    let (left, right) = (PAD, W - PAD);
    pen.lighter([left, y, right - left, TALL], 7.8, 0.045);
    let zero = y + TALL - 7.5;
    let guides = GUIDES[f.guide.min(GUIDES.len() - 1)];
    // (Past the last guide lines the lines come down, so that slow frames still have their shape.)
    let upper = guides[0].0.max(f.median / 1.3);
    let at = |ms: f32| (zero - ms / upper * UPPER).max(y + 7.0);
    let (plot, end) = (left + 41.6, right - 8.2);
    // (A guide line come down so far that its number would stand in the one under it is left out.)
    for (ms, text) in guides.into_iter().filter(|g| zero - at(g.0) > 13.0) {
        pen.text((left + 8.2, at(ms) + 4.4), 30.0, (TEXT.0, 12.3), LABEL, Align::Left, text);
        let [x, y, w, _] = pen.pixels([plot, at(ms) - 0.5, end - plot, 1.0]);
        let thick = pen.k.round().max(1.0);
        pen.canvas.rounded([x, y, w, thick], 0.0, [255; 3], 0.085);
    }

    if f.title_only {
        // (Under the lower guide line, where the frames of a usual rate do not reach.)
        pen.text((left + 8.2, y + TALL - 4.8), end - left - 8.2, (TEXT.0, 11.0), LABEL, Align::Left, without_generated);
    }

    let times = thinned(&f.times, PLACES);
    // The newest frame at the right end; fewer frames than places leave the left open.
    let (first, step) = (plot + 4.0, (end - plot - 4.0) / (PLACES - 1) as f32);
    let place = |i: usize| (first + step * (PLACES - times.len() + i) as f32, at(times[i]));
    let long = |i: usize| spike(times[i], f.median);
    let (warm, usual): (Vec<usize>, Vec<usize>) = (1..times.len()).partition(|&i| long(i - 1) || long(i));
    let lines = |ends: &[usize]| ends.iter().map(|&i| [place(i - 1), place(i)]).collect::<Vec<_>>();
    pen.strokes(&lines(&usual), 2.0, pen.look.accent);
    pen.strokes(&lines(&warm), 2.0, SPIKE);
    for i in tops(&times, long) {
        let (x, y) = place(i);
        let k = pen.k;
        pen.canvas.disc((x * k, y * k), (4.0 * k).max(2.5), SPIKE);
    }
}

/// The longest frame of each run of long ones: where its dot is.
fn tops(times: &[f32], long: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut tops: Vec<usize> = Vec::new();
    for i in (0..times.len()).filter(|&i| long(i)) {
        match tops.last_mut() {
            Some(top) if (*top..i).all(&long) => {
                if times[i] > times[*top] {
                    *top = i;
                }
            }
            _ => tops.push(i),
        }
    }
    tops
}

/// The card's memory in use and the budget the system gives, and a bar of the one in the other.
fn memory_row(pen: &mut Pen, memory: Option<(u64, u64)>, base: f32) {
    let wide = W - 2.0 * PAD;
    let over = memory.is_some_and(|(used, budget)| budget > 0 && used > budget);
    let value = match memory {
        None => UNKNOWN.to_owned(),
        Some((used, 0)) => format!("{:.1} GB", used as f64 / f64::from(1u32 << 30)),
        Some((used, budget)) => perf::memory_usage_text(used, budget),
    };
    let label = pen.text((PAD, base), wide / 2.0, TEXT, LABEL, Align::Left, "VRAM");
    let color = if over { OVER } else if memory.is_some() { WHITE } else { LABEL };
    pen.text((W - PAD, base), wide - label - 10.0, (TEXT.0, 13.2), color, Align::Right, &value);
    let track = [PAD, base + 8.2, wide, 5.7];
    pen.rounded(track, track[3], [255; 3], 0.095);
    if let Some(share) = share(memory) {
        // (Not narrower than high: its round ends would not fit.)
        let filled = (wide * share).max(track[3]);
        let color = if over { OVER } else { pen.look.accent };
        pen.rounded([track[0], track[1], filled, track[3]], track[3], color, 1.0);
    }
}

/// The part of the budget in use, at most the whole; `None` without a budget or any use.
fn share(memory: Option<(u64, u64)>) -> Option<f32> {
    memory.filter(|(used, budget)| *used > 0 && *budget > 0).map(|(used, budget)| (used as f64 / budget as f64).min(1.0) as f32)
}

#[cfg(test)]
mod tests;
