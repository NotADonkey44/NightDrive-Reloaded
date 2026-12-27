//! The noise the reflections fade out by (`f0c91b4d2578f5bf`): what each of its nine places
//! compares the fade with, computed from the replacement's own text, and the same change in the
//! table of code rules for the hosts that run the translation.

use larp_shader::gfx10;
use std::collections::HashMap;

const SHADER: &str = include_str!("../../../shaders/replace/f0c91b4d2578f5bf.compute.hlsl");

/// The frames after which the camera's shift per frame comes round again: `ceil(8 * r * r)` of
/// the upscaler's ratios (native, 1.33, 1.5, 1.72, 2).
const CAMERA_CYCLES: [u32; 5] = [8, 14, 18, 24, 32];

#[derive(Clone, Copy, Debug)]
enum Value {
    U(u32),
    F(f32),
    B(bool),
}

impl Value {
    fn u(self) -> u32 {
        let Value::U(v) = self else { panic!("{self:?} read as a uint") };
        v
    }

    fn f(self) -> f32 {
        let Value::F(v) = self else { panic!("{self:?} read as a float") };
        v
    }
}

/// `name = expression` of one line of the replacement, without its type.
fn assignment(line: &str) -> Option<(&str, &str)> {
    let line = line.split("//").next()?.trim().strip_suffix(';')?;
    let (left, right) = line.split_once(" = ")?;
    Some((left.rsplit(' ').next()?, right))
}

fn operand(known: &HashMap<&str, Value>, text: &str) -> Option<Value> {
    if let Some(bits) = text.strip_prefix("asfloat(0x").and_then(|t| t.strip_suffix("u)")) {
        return Some(Value::F(f32::from_bits(u32::from_str_radix(bits, 16).ok()?)));
    }
    if let Some(number) = text.strip_suffix('f') {
        return number.parse().ok().map(Value::F);
    }
    if let Some(number) = text.strip_suffix('u') {
        return number.parse().ok().map(Value::U);
    }
    known.get(text).copied()
}

/// The value of `text`, if all of it is known.
fn value(known: &HashMap<&str, Value>, text: &str) -> Option<Value> {
    let get = |t: &str| operand(known, t);
    if let Some((condition, sides)) = text.split_once(" ? ") {
        let (yes, no) = sides.split_once(" : ")?;
        let Value::B(condition) = get(condition)? else { return None };
        return if condition { get(yes) } else { get(no) };
    }
    if let Some(args) = text.strip_prefix("mad(").and_then(|t| t.strip_suffix(')')) {
        let args: Vec<_> = args.split(", ").map(get).collect::<Option<_>>()?;
        return Some(Value::F(args[0].f() * args[1].f() + args[2].f()));
    }
    if let Some(arg) = text.strip_prefix("frac(").and_then(|t| t.strip_suffix(')')) {
        let v = get(arg)?.f();
        return Some(Value::F(v - v.floor()));
    }
    if let Some(arg) = text.strip_prefix("float(").and_then(|t| t.strip_suffix(')')) {
        return Some(Value::F(get(arg)?.u() as f32));
    }
    let words: Vec<_> = text.split(' ').collect();
    match words[..] {
        [a, op, b] => Some(match (get(a)?, op, get(b)?) {
            (Value::U(a), "+", Value::U(b)) => Value::U(a.wrapping_add(b)),
            (Value::U(a), "&", Value::U(b)) => Value::U(a & b),
            (Value::F(a), "*", Value::F(b)) => Value::F(a * b),
            (Value::F(a), ">=", Value::F(b)) => Value::B(a >= b),
            (Value::F(a), "==", Value::F(b)) => Value::B(a == b),
            _ => return None,
        }),
        [a] => get(a),
        _ => None,
    }
}

/// One place: the lines from the frame number's to the comparison with the fade.
struct Place {
    line: usize,
    chain: Vec<(&'static str, &'static str)>,
}

/// Every place of the replacement that makes a noise of the frame number.
fn places() -> Vec<Place> {
    let lines: Vec<&'static str> = SHADER.lines().collect();
    let starts: Vec<usize> = (0..lines.len())
        .filter(|&i| assignment(lines[i]).is_some_and(|(_, e)| e.split(' ').next() == Some("v543.x")))
        .collect();
    // Two of them leave their noise to one block after the branches.
    let shared = lines.iter().position(|l| l.trim() == "if (applyThreshold) {").unwrap();
    let block = |from: usize, end: usize| {
        lines[from..end.min(from + 95)].iter().filter_map(|&l| assignment(l)).collect::<Vec<_>>()
    };
    starts
        .iter()
        .map(|&start| {
            let next = starts.iter().copied().find(|&s| s > start).unwrap_or(lines.len());
            let shares = lines[start..start + 20].iter().any(|l| l.trim() == "applyThreshold = true;");
            let mut chain = if shares { block(start, start + 20) } else { block(start, next) };
            if shares {
                chain.extend(block(shared, lines.len()));
            }
            Place { line: start + 1, chain }
        })
        .collect()
}

impl Place {
    /// What this place compares the fade with, for the pixel (`x`, `y`) in a frame.
    fn noise(&self, x: u32, y: u32, frame: u32) -> f32 {
        let (px, py) = (Value::F(x as f32 + 0.5), Value::F(y as f32 + 0.5));
        // (the pixel under the names it has at the nine places)
        let mut known = HashMap::from([
            ("v543.x", Value::U(frame)),
            ("v524", px),
            ("v523", py),
            ("v4971", px),
            ("v4972", py),
            ("v5593", px),
            ("v5594", py),
        ]);
        for &(name, expression) in &self.chain {
            if known.contains_key(name) {
                continue;
            }
            if let Some(v) = value(&known, expression) {
                known.insert(name, v);
            }
        }
        // The comparison: `fade > noise`, whose fade depends on the scene.
        let noise = self.chain.iter().find_map(|(_, e)| known.get(e.split_once(" > ")?.1));
        noise.unwrap_or_else(|| panic!("line {}: no noise found", self.line)).f()
    }
}

/// The title's noise for the frame's number `n`.
fn gradient_noise(x: u32, y: u32, n: u32) -> f32 {
    let at = |p: u32| f32::from_bits(0x40b2_d2d8) * n as f32 + (p as f32 + 0.5);
    let fract = |v: f32| v - v.floor();
    let line = f32::from_bits(0x3d89_7143) * at(x) + f32::from_bits(0x3bbf_4590) * at(y);
    fract(f32::from_bits(0x4253_ee82) * fract(line))
}

const PIXELS: [(u32, u32); 6] = [(0, 0), (1, 0), (17, 5), (640, 361), (1919, 1079), (2559, 1438)];

#[test]
fn all_nine_places_take_the_whole_frame_number() {
    let places = places();
    assert_eq!(places.len(), 9);
    for place in &places {
        for frame in [0, 1, 7, 8, 9, 100, 251, 252, 256, 1_000_003] {
            for (x, y) in PIXELS {
                let (made, want) =
                    (place.noise(x, y, frame), gradient_noise(x, y, (frame + 4) & 255));
                // (within the rounding: `mad` rounds once or twice)
                let apart = (made - want).abs();
                assert!(
                    apart.min(1.0 - apart) < 0.01,
                    "line {}, frame {frame}, pixel {x},{y}: {made}, not {want}",
                    place.line
                );
            }
        }
    }
}

#[test]
fn the_fade_averages_out_in_every_cycle_of_the_camera() {
    for place in places() {
        for cycle in CAMERA_CYCLES {
            for phase in [0, 3, cycle - 1] {
                for (x, y) in PIXELS {
                    // What the denoiser and the upscaler gather for one shift of the camera.
                    let met: Vec<f32> =
                        (0..64).map(|round| place.noise(x, y, phase + round * cycle)).collect();
                    for fade in [0.25, 0.5, 0.75] {
                        let kept = met.iter().filter(|&&n| fade > n).count() as f32 / 64.0;
                        assert!(
                            (kept - fade).abs() <= 0.15,
                            "line {}, a cycle of {cycle} frames, pixel {x},{y}: a fade of {fade} \
                             keeps {kept} of the reflection",
                            place.line
                        );
                    }
                }
            }
        }
    }
}

struct Code {
    len: usize,
    fnv: u64,
    from: usize,
    to: usize,
    words: &'static [u32],
    every_host: bool,
}

// `code.rs` names this constant, so the file only compiles here with it in scope.
const DEFRAG_SCAN: &[u32] = include!("../src/emit/by_hash/defrag_scan.rs");
const CODE: &[Code] = include!("../src/emit/by_hash/code.rs");

#[test]
fn the_translation_takes_the_whole_frame_number_too() {
    let made: Vec<(usize, String)> = CODE
        .iter()
        .filter(|c| c.len == 16512 && c.fnv == 0xdba2_8495_e5b3_36c0)
        .map(|c| {
            assert!(c.every_host && c.to - c.from == 4 && c.words.len() == 1);
            // (and an s_endpgm, which ends the decoding)
            let bytes: Vec<u8> =
                [c.words[0], 0xbf81_0000].into_iter().flat_map(u32::to_le_bytes).collect();
            (c.from, gfx10::decode(&bytes).unwrap()[0].text(true).to_string())
        })
        .collect();
    let want = [
        (0x32ac, "s23"),
        (0x3368, "s23"),
        (0x3428, "s23"),
        (0x3690, "s23"),
        (0x374c, "s23"),
        (0x37fc, "s23"),
        (0x39c8, "s20"),
        (0x3a84, "s20"),
        (0x3b34, "s4"),
    ]
    .map(|(at, to)| (at, format!("s_mov_b32 {to}, s48")));
    assert_eq!(made, want);
}
