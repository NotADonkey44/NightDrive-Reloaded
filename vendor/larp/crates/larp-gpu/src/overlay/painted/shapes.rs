//! The card's shapes on a [`Canvas`], with smooth edges: a pixel is covered by how far its middle
//! is inside of the shape's edge.

use super::canvas::Canvas;

/// How far `(px, py)` is outside of the box `[x, y, w, h]` with corners of radius `r` (inside:
/// negative).
fn outside([x, y, w, h]: [f32; 4], r: f32, px: f32, py: f32) -> f32 {
    let dx = (px - (x + w / 2.0)).abs() - (w / 2.0 - r);
    let dy = (py - (y + h / 2.0)).abs() - (h / 2.0 - r);
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
}

/// How far `(px, py)` is from the straight line between `a` and `b`.
fn from_line(a: (f32, f32), b: (f32, f32), px: f32, py: f32) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let along = ((px - a.0) * dx + (py - a.1) * dy) / (dx * dx + dy * dy).max(1e-6);
    let along = along.clamp(0.0, 1.0);
    (px - a.0 - along * dx).hypot(py - a.1 - along * dy)
}

impl Canvas {
    /// The pixels `[x0, y0, x1, y1]` reaches into, within the picture.
    fn pixels(&self, [x0, y0, x1, y1]: [f32; 4]) -> (std::ops::Range<u32>, std::ops::Range<u32>) {
        let range = |from: f32, to: f32, end: u32| {
            let to = (to + 1.0).ceil().clamp(0.0, end as f32) as u32;
            ((from - 1.0).floor().max(0.0) as u32).min(to)..to
        };
        (range(x0, x1, self.w), range(y0, y1, self.h))
    }

    /// `color` where `distance` from the shape's edge is negative, within `area`.
    fn cover(&mut self, area: [f32; 4], color: [u8; 3], alpha: f32, distance: impl Fn(f32, f32) -> f32) {
        let (columns, rows) = self.pixels(area);
        for y in rows {
            for x in columns.clone() {
                let inside = (0.5 - distance(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
                self.put(x as i32, y as i32, color, alpha * inside);
            }
        }
    }

    /// A box `[x, y, w, h]` with corners of radius `r` (as much as fits).
    pub(super) fn rounded(&mut self, shape: [f32; 4], r: f32, color: [u8; 3], alpha: f32) {
        let [x, y, w, h] = shape;
        let r = r.min(w / 2.0).min(h / 2.0);
        self.cover([x, y, x + w, y + h], color, alpha, |px, py| outside(shape, r, px, py));
    }

    /// The rim of such a box, `thick` pixels wide, inside of its edge.
    pub(super) fn outline(&mut self, shape: [f32; 4], r: f32, thick: f32, color: [u8; 3], alpha: f32) {
        let [x, y, w, h] = shape;
        self.cover([x, y, x + w, y + h], color, alpha, |px, py| {
            let d = outside(shape, r, px, py);
            d.max(-thick - d)
        });
    }

    pub(super) fn disc(&mut self, (x, y): (f32, f32), r: f32, color: [u8; 3]) {
        self.rounded([x - r, y - r, 2.0 * r, 2.0 * r], r, color, 1.0);
    }

    /// Lines `thick` pixels wide with round ends, as one shape: where two of them meet, the edge
    /// of neither shows in the other.
    pub(super) fn strokes(&mut self, lines: &[[(f32, f32); 2]], thick: f32, color: [u8; 3]) {
        let reach = thick / 2.0;
        let bounds = |lines: &[[(f32, f32); 2]]| {
            lines.iter().flatten().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, p| {
                [b[0].min(p.0 - reach), b[1].min(p.1 - reach), b[2].max(p.0 + reach), b[3].max(p.1 + reach)]
            })
        };
        if lines.is_empty() {
            return;
        }
        let (columns, rows) = self.pixels(bounds(lines));
        let wide = columns.len();
        let mut covered = vec![0.0f32; wide * rows.len()];
        for line in lines {
            let (own, own_rows) = self.pixels(bounds(std::slice::from_ref(line)));
            for y in own_rows {
                for x in own.clone() {
                    let away = from_line(line[0], line[1], x as f32 + 0.5, y as f32 + 0.5);
                    let at = &mut covered[(y - rows.start) as usize * wide + (x - columns.start) as usize];
                    *at = at.max((0.5 + reach - away).clamp(0.0, 1.0));
                }
            }
        }
        for (i, alpha) in covered.into_iter().enumerate() {
            let (x, y) = (columns.start + (i % wide) as u32, rows.start + (i / wide) as u32);
            self.put(x as i32, y as i32, color, alpha);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(c: &Canvas, x: u32, y: u32) -> u8 {
        c.px[(y * c.w + x) as usize][3]
    }

    #[test]
    fn a_rounded_box_is_whole_inside_and_open_at_its_corners() {
        let mut c = Canvas::new(40, 30);
        c.rounded([4.0, 4.0, 30.0, 20.0], 8.0, [200, 100, 50], 1.0);
        assert_eq!(c.px[(14 * c.w + 20) as usize], [200, 100, 50, 255]);
        assert_eq!([alpha(&c, 4, 14), alpha(&c, 33, 14), alpha(&c, 20, 4), alpha(&c, 20, 23)], [255; 4]);
        assert_eq!([alpha(&c, 3, 14), alpha(&c, 34, 14), alpha(&c, 4, 4), alpha(&c, 33, 23)], [0; 4]);
        // Its area, by the pixels' coverage: the box less what the corners lack.
        let area: f32 = c.px.iter().map(|p| f32::from(p[3]) / 255.0).sum();
        let whole = 30.0 * 20.0 - (4.0 - std::f32::consts::PI) * 64.0;
        assert!((area - whole).abs() < 3.0, "{area} of {whole}");
    }

    #[test]
    fn an_outline_leaves_the_inside_open() {
        let mut c = Canvas::new(40, 30);
        c.outline([0.0, 0.0, 40.0, 30.0], 6.0, 2.0, [90; 3], 1.0);
        assert_eq!([alpha(&c, 20, 0), alpha(&c, 20, 1), alpha(&c, 0, 15), alpha(&c, 39, 15)], [255; 4]);
        assert_eq!([alpha(&c, 20, 3), alpha(&c, 20, 15), alpha(&c, 0, 0)], [0; 3]);
    }

    /// Drawn one after the other, two half covered ends over each other would be darker than one.
    #[test]
    fn lines_that_meet_are_one_shape() {
        let mut once = Canvas::new(30, 12);
        once.strokes(&[[(4.0, 6.25), (26.0, 6.25)]], 3.0, [255; 3]);
        let mut parts = Canvas::new(30, 12);
        parts.strokes(&[[(4.0, 6.25), (15.0, 6.25)], [(15.0, 6.25), (26.0, 6.25)]], 3.0, [255; 3]);
        assert_eq!(once.px, parts.px);
        assert!(once.px.iter().any(|p| p[3] > 0 && p[3] < 255), "smooth edges");
        assert_eq!(alpha(&once, 15, 6), 255);
    }

    #[test]
    fn what_reaches_past_the_picture_is_cut() {
        let mut c = Canvas::new(8, 8);
        c.rounded([-20.0, -20.0, 60.0, 60.0], 2.0, [9; 3], 1.0);
        c.disc((40.0, 3.0), 4.0, [9; 3]);
        c.strokes(&[[(-9.0, 4.0), (99.0, 4.0)], [(4.0, 30.0), (4.0, 60.0)]], 2.0, [9; 3]);
        assert!(c.px.iter().all(|p| *p == [9, 9, 9, 255]));
    }
}
