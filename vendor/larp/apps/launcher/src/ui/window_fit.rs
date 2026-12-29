// SPDX-License-Identifier: GPL-3.0-or-later
//! Pure work-area sizing and position clamping for the launcher window.
//!
//! Keeps the large-screen default (`1400x800`) and minimum (`860x560`) sizes unchanged
//! when the monitor's work area can hold them, while shrinking both and keeping the
//! window inside the work area on small or high-DPI screens (such as 1366x768 at 150%,
//! where the entire screen is 910.67x512 logical points before the taskbar).

use std::time::{Duration, Instant};

/// Default inner window size in native logical points.
pub const DEFAULT_INNER_SIZE: [f32; 2] = [1400.0, 800.0];
/// Default minimum inner window size in native logical points.
pub const DEFAULT_MIN_INNER_SIZE: [f32; 2] = [860.0, 560.0];
/// Floor for minimum inner size on unusually tiny displays, preventing zero-sized windows.
pub const FLOOR_MIN_INNER_SIZE: [f32; 2] = [360.0, 240.0];
/// How far a window may hang over the work area, in native logical points. Windows puts the
/// invisible border of a snapped window there (up to 8 points at each side and below), and
/// moving such a window would end the snap.
pub const BORDER_OVERHANG: f32 = 8.0;
/// Quiet window after a resize or move ends before re-clamping back into the work area.
pub const SETTLE_DELAY: Duration = Duration::from_millis(200);

/// A monitor's usable work area (excluding taskbar/docked panels) in physical pixels.
/// Negative coordinates are valid on secondary monitors positioned left of or above primary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorkArea {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl WorkArea {
    pub fn from_size(width_px: f32, height_px: f32) -> Self {
        Self {
            left: 0.0,
            top: 0.0,
            right: width_px.max(0.0),
            bottom: height_px.max(0.0),
        }
    }

    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    /// Integer signature used to detect work-area changes without float jitter.
    pub fn key(self) -> [i32; 4] {
        [
            self.left.round() as i32,
            self.top.round() as i32,
            self.right.round() as i32,
            self.bottom.round() as i32,
        ]
    }
}

/// Fitted startup window geometry in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowFit {
    pub inner_size_px: [f32; 2],
    pub min_inner_size_px: [f32; 2],
    pub max_inner_size_px: [f32; 2],
    pub outer_pos_px: [f32; 2],
}

/// Adjustments to apply to an existing window when work area, DPI, or chrome changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RuntimeClamp {
    pub min_inner_size_px: [f32; 2],
    pub inner_size_px: Option<[f32; 2]>,
    pub outer_pos_px: Option<[f32; 2]>,
}

fn clean_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn clean_inset(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

fn clamp_axis(avail_px: f32, default_px: f32, default_min_px: f32, floor_px: f32) -> (f32, f32) {
    let inner = default_px.floor().min(avail_px).max(1.0);
    let min_inner = default_min_px
        .floor()
        .min(avail_px)
        .max(floor_px.floor().min(avail_px))
        .min(inner)
        .max(1.0);
    (inner, min_inner)
}

/// Computes startup window size, minimum size, and centered outer position inside `work`.
pub fn fit_window(work: WorkArea, native_scale: f32, insets_px: [f32; 2]) -> WindowFit {
    let scale = clean_scale(native_scale);
    let insets = [clean_inset(insets_px[0]), clean_inset(insets_px[1])];
    let avail_w = (work.width() - insets[0]).max(1.0).floor();
    let avail_h = (work.height() - insets[1]).max(1.0).floor();

    let (inner_w, min_w) = clamp_axis(
        avail_w,
        DEFAULT_INNER_SIZE[0] * scale,
        DEFAULT_MIN_INNER_SIZE[0] * scale,
        FLOOR_MIN_INNER_SIZE[0] * scale,
    );
    let (inner_h, min_h) = clamp_axis(
        avail_h,
        DEFAULT_INNER_SIZE[1] * scale,
        DEFAULT_MIN_INNER_SIZE[1] * scale,
        FLOOR_MIN_INNER_SIZE[1] * scale,
    );

    let outer_w = inner_w + insets[0];
    let outer_h = inner_h + insets[1];
    let outer_x = work.left + ((work.width() - outer_w) * 0.5).max(0.0).floor();
    let outer_y = work.top + ((work.height() - outer_h) * 0.5).max(0.0).floor();

    WindowFit {
        inner_size_px: [inner_w, inner_h],
        min_inner_size_px: [min_w, min_h],
        max_inner_size_px: [avail_w, avail_h],
        outer_pos_px: [outer_x, outer_y],
    }
}

/// Computes runtime clamping for an already-open window without fighting user sizing or placement.
///
/// Only shrinks `inner_size_px` when the window exceeds `work` (minus `insets_px`), and only
/// shifts `outer_pos_px` when the outer frame extends past `work`, both by more than
/// [`BORDER_OVERHANG`].
pub fn clamp_existing(
    current_inner_px: Option<[f32; 2]>,
    current_outer_pos_px: Option<[f32; 2]>,
    work: WorkArea,
    insets_px: [f32; 2],
    native_scale: f32,
) -> RuntimeClamp {
    let slack = BORDER_OVERHANG * clean_scale(native_scale) + 1.0;
    let insets = [clean_inset(insets_px[0]), clean_inset(insets_px[1])];
    let fit = fit_window(work, native_scale, insets);

    let inner_size_px = current_inner_px.and_then(|cur| {
        let max_w = fit.max_inner_size_px[0];
        let max_h = fit.max_inner_size_px[1];
        if cur[0] > max_w + slack || cur[1] > max_h + slack {
            Some([cur[0].min(max_w).max(1.0), cur[1].min(max_h).max(1.0)])
        } else {
            None
        }
    });

    let outer_pos_px = current_outer_pos_px.and_then(|pos| {
        let effective_inner = inner_size_px
            .or(current_inner_px)
            .unwrap_or(fit.inner_size_px);
        let outer_w = effective_inner[0] + insets[0];
        let outer_h = effective_inner[1] + insets[1];
        let max_x = (work.right - outer_w).max(work.left);
        let max_y = (work.bottom - outer_h).max(work.top);
        let clamped_x = pos[0].clamp(work.left, max_x);
        let clamped_y = pos[1].clamp(work.top, max_y);
        if (clamped_x - pos[0]).abs() > slack || (clamped_y - pos[1]).abs() > slack {
            Some([clamped_x, clamped_y])
        } else {
            None
        }
    });

    RuntimeClamp {
        min_inner_size_px: fit.min_inner_size_px,
        inner_size_px,
        outer_pos_px,
    }
}

/// Converts physical pixels into egui points using `pixels_per_point` (`native_scale * zoom_factor`).
///
/// `egui-winit` multiplies `ViewportCommand` sizes and positions by `pixels_per_point`, so dividing
/// here prevents double-scaling when the launcher's `text_scale` is not 100%.
pub fn px_to_egui_points(px: [f32; 2], pixels_per_point: f32) -> [f32; 2] {
    let ppp = clean_scale(pixels_per_point);
    [px[0] / ppp, px[1] / ppp]
}

/// Signature of the monitor/scaling inputs that require an immediate re-fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FitKey {
    pub work: [i32; 4],
    pub scale_bits: u32,
    pub native_scale_bits: u32,
    pub zoom_bits: u32,
    pub insets: [i32; 2],
    pub has_outer: bool,
}

/// Rounded physical window geometry used to detect settled manual resizes/moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowGeom {
    pub inner_px: Option<[i32; 2]>,
    pub outer_pos_px: Option<[i32; 2]>,
}

impl WindowGeom {
    pub fn from_f32(inner_px: Option<[f32; 2]>, outer_pos_px: Option<[f32; 2]>) -> Self {
        Self {
            inner_px: inner_px.map(|[w, h]| [w.round() as i32, h.round() as i32]),
            outer_pos_px: outer_pos_px.map(|[x, y]| [x.round() as i32, y.round() as i32]),
        }
    }
}

/// Action returned by [`FitTracker::step`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FitDecision {
    None,
    RepaintNextFrame,
    RepaintAfter(Duration),
    Apply {
        clamp: RuntimeClamp,
        send_min: bool,
    },
}

/// Per-frame snapshot evaluated by [`FitTracker::step`].
pub struct FitInput {
    pub now: Instant,
    pub work: WorkArea,
    pub fit_scale: f32,
    pub native_scale: f32,
    pub zoom: f32,
    pub insets_px: [f32; 2],
    pub current_inner_px: Option<[f32; 2]>,
    pub current_outer_pos_px: Option<[f32; 2]>,
    pub send_position: bool,
    pub has_outer: bool,
    pub dragging: bool,
}

/// Tracks scale synchronization and post-drag settle timing across frames.
#[derive(Default)]
pub struct FitTracker {
    /// `(native_scale_bits, zoom_bits)` seen on the preceding frame so stale viewport rects
    /// collected before `egui` applied a new zoom/scale are skipped for one frame.
    last_ppp: Option<(u32, u32)>,
    last_key: Option<FitKey>,
    last_geom: Option<WindowGeom>,
    settled_geom: Option<WindowGeom>,
    settle_at: Option<Instant>,
    /// True when a [`FitKey`] change has not yet delivered its `MinInnerSize` update
    /// (for example while deferred until a cross-monitor drag settles).
    pending_min: bool,
}

impl FitTracker {
    /// Returns `true` once both `native_scale` and `zoom` stayed stable since the previous
    /// frame (guaranteeing `vp.inner_rect` / `vp.outer_rect` were collected with the same
    /// `pixels_per_point`). Does not require `zoom` to match `cfg.text_scale`, so keyboard
    /// zoom (`Ctrl++`/`Ctrl+-`/`Ctrl+0`) never stalls window fitting.
    pub fn sync_scale(&mut self, native_scale: f32, zoom: f32) -> bool {
        let current = (native_scale.to_bits(), zoom.to_bits());
        if self.last_ppp != Some(current) {
            self.last_ppp = Some(current);
            return false;
        }
        true
    }

    /// Evaluates whether the window should be clamped now, deferred until a drag settles, or left alone.
    /// Call only after [`Self::sync_scale`] returned `true`.
    pub fn step(&mut self, input: FitInput) -> FitDecision {
        let key = FitKey {
            work: input.work.key(),
            scale_bits: input.fit_scale.to_bits(),
            native_scale_bits: input.native_scale.to_bits(),
            zoom_bits: input.zoom.to_bits(),
            insets: [
                input.insets_px[0].round() as i32,
                input.insets_px[1].round() as i32,
            ],
            has_outer: input.has_outer,
        };
        let outer_for_clamp = if input.send_position {
            input.current_outer_pos_px
        } else {
            None
        };
        let geom = WindowGeom::from_f32(input.current_inner_px, outer_for_clamp);

        if self.last_key != Some(key) {
            self.last_key = Some(key);
            self.last_geom = Some(geom);
            self.pending_min = true;
            if input.dragging {
                self.settled_geom = None;
                self.settle_at = Some(input.now + SETTLE_DELAY);
                return FitDecision::RepaintAfter(SETTLE_DELAY);
            }
            self.settled_geom = Some(geom);
            self.settle_at = None;
            self.pending_min = false;
            let clamp = clamp_existing(
                input.current_inner_px,
                outer_for_clamp,
                input.work,
                input.insets_px,
                input.fit_scale,
            );
            return FitDecision::Apply {
                clamp,
                send_min: true,
            };
        }

        if self.last_geom != Some(geom) {
            self.last_geom = Some(geom);
            self.settled_geom = None;
            self.settle_at = Some(input.now + SETTLE_DELAY);
            return FitDecision::RepaintAfter(SETTLE_DELAY);
        }

        if self.settled_geom == Some(geom) {
            return FitDecision::None;
        }

        if input.dragging {
            return FitDecision::RepaintAfter(SETTLE_DELAY);
        }

        if let Some(deadline) = self.settle_at
            && input.now < deadline
        {
            return FitDecision::RepaintAfter(deadline.saturating_duration_since(input.now));
        }

        self.settled_geom = Some(geom);
        self.settle_at = None;
        let send_min = std::mem::take(&mut self.pending_min);
        let mut clamp = clamp_existing(
            input.current_inner_px,
            outer_for_clamp,
            input.work,
            input.insets_px,
            input.fit_scale,
        );
        // The player has just put it there. A window that fits may stand half off the
        // screen or on two of them.
        if clamp.inner_size_px.is_none() {
            clamp.outer_pos_px = None;
        }
        if send_min || clamp.inner_size_px.is_some() || clamp.outer_pos_px.is_some() {
            FitDecision::Apply { clamp, send_min }
        } else {
            FitDecision::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_screen_keeps_defaults_and_centers_in_work_area() {
        let work = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 1032.0,
        };
        let fit = fit_window(work, 1.0, [0.0, 0.0]);
        assert_eq!(fit.inner_size_px, [1400.0, 800.0]);
        assert_eq!(fit.min_inner_size_px, [860.0, 560.0]);
        assert_eq!(fit.outer_pos_px, [260.0, 116.0]);
    }

    #[test]
    fn laptop_1366x768_at_150_percent_shrinks_inner_and_min_to_work_area() {
        // 1366x768 at 150% DPI with a 48 logical-pt (72 px) Win11 taskbar.
        let work = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1366.0,
            bottom: 696.0,
        };
        let fit = fit_window(work, 1.5, [0.0, 0.0]);
        assert_eq!(fit.inner_size_px, [1366.0, 696.0]);
        // Min width stays 860 logical pt (1290 px); min height shrinks from 560 pt to 464 pt (696 px).
        assert_eq!(fit.min_inner_size_px, [1290.0, 696.0]);
        assert_eq!(fit.outer_pos_px, [0.0, 0.0]);

        // With system title bar and borders (16x39 logical pt = 24x58.5 px), outer rect stays inside rcWork.
        let framed = fit_window(work, 1.5, [24.0, 58.5]);
        assert_eq!(framed.inner_size_px, [1342.0, 637.0]);
        assert_eq!(framed.min_inner_size_px, [1290.0, 637.0]);
        assert!(framed.outer_pos_px[0] >= work.left);
        assert!(framed.outer_pos_px[1] >= work.top);
        assert!(framed.outer_pos_px[0] + framed.inner_size_px[0] + 24.0 <= work.right);
        assert!(framed.outer_pos_px[1] + framed.inner_size_px[1] + 58.5 <= work.bottom);
    }

    #[test]
    fn steam_deck_1280x800_at_150_percent_shrinks_both_axes() {
        // 1280x800 at 150% DPI = 853.3x533.3 logical pt; minus 72 px taskbar = 853.3x485.3 pt.
        let work = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1280.0,
            bottom: 728.0,
        };
        let fit = fit_window(work, 1.5, [0.0, 0.0]);
        assert_eq!(fit.inner_size_px, [1280.0, 728.0]);
        assert_eq!(fit.min_inner_size_px, [1280.0, 728.0]);
        assert_eq!(fit.outer_pos_px, [0.0, 0.0]);
    }

    #[test]
    fn full_hd_at_200_percent_shrinks_height_to_work_area() {
        // 1920x1080 at 200% DPI with 48 logical-pt (96 px) taskbar -> 960x492 logical pt.
        let work = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 984.0,
        };
        let fit = fit_window(work, 2.0, [0.0, 0.0]);
        assert_eq!(fit.inner_size_px, [1920.0, 984.0]);
        assert_eq!(fit.min_inner_size_px, [1720.0, 984.0]);
        assert_eq!(fit.outer_pos_px, [0.0, 0.0]);
    }

    #[test]
    fn respects_top_left_taskbar_and_negative_secondary_monitor_origin() {
        let top_left_bar = WorkArea {
            left: 72.0,
            top: 60.0,
            right: 1366.0,
            bottom: 768.0,
        };
        let fit = fit_window(top_left_bar, 1.5, [0.0, 0.0]);
        assert_eq!(fit.inner_size_px, [1294.0, 708.0]);
        assert_eq!(fit.outer_pos_px, [72.0, 60.0]);

        let left_monitor = WorkArea {
            left: -1920.0,
            top: 0.0,
            right: 0.0,
            bottom: 1032.0,
        };
        let fit = fit_window(left_monitor, 1.0, [0.0, 0.0]);
        assert_eq!(fit.inner_size_px, [1400.0, 800.0]);
        assert_eq!(fit.outer_pos_px, [-1660.0, 116.0]);
    }

    #[test]
    fn runtime_clamp_shrinks_and_pulls_window_back_without_fighting_user() {
        let small = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1366.0,
            bottom: 696.0,
        };
        // Window moved from a 1080p monitor while still 1400x800 and hanging off the bottom-right.
        let clamp = clamp_existing(Some([1400.0, 800.0]), Some([120.0, 80.0]), small, [0.0, 0.0], 1.5);
        assert_eq!(clamp.min_inner_size_px, [1290.0, 696.0]);
        assert_eq!(clamp.inner_size_px, Some([1366.0, 696.0]));
        assert_eq!(clamp.outer_pos_px, Some([0.0, 0.0]));

        // Window already inside a large work area and resized smaller by the user stays untouched.
        let large = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 1032.0,
        };
        let untouched =
            clamp_existing(Some([1000.0, 600.0]), Some([50.0, 40.0]), large, [0.0, 0.0], 1.0);
        assert_eq!(untouched.min_inner_size_px, [860.0, 560.0]);
        assert_eq!(untouched.inner_size_px, None);
        assert_eq!(untouched.outer_pos_px, None);
    }

    /// The left half of a 1920x1080 screen as Windows 11 gives it to a window with a title
    /// bar: 7 px of invisible border hang over at the left, at the right and below.
    #[test]
    fn a_snapped_window_stays_snapped() {
        let work = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 1032.0,
        };
        for (scale, insets, inner, pos) in [
            (1.0, [16.0, 39.0], [958.0, 1000.0], [-7.0, 0.0]),
            (1.0, [16.0, 39.0], [958.0, 1000.0], [953.0, 0.0]),
            (1.5, [22.0, 56.0], [960.0, 987.0], [-11.0, 0.0]),
        ] {
            let clamp = clamp_existing(Some(inner), Some(pos), work, insets, scale);
            assert_eq!((clamp.inner_size_px, clamp.outer_pos_px), (None, None), "{pos:?}");
        }
    }

    #[test]
    fn a_window_that_fits_stays_where_the_player_puts_it() {
        let work = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 1032.0,
        };
        let t0 = Instant::now();
        let mut tracker = FitTracker::default();
        let mut at = |ms: u64, pos: [f32; 2], dragging: bool| {
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(ms),
                work,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some(pos),
                send_position: true,
                has_outer: true,
                dragging,
            })
        };
        assert!(matches!(at(0, [260.0, 116.0], false), FitDecision::Apply { .. }));
        // Half of it off the right side, let go there.
        assert!(matches!(at(50, [1200.0, 500.0], true), FitDecision::RepaintAfter(_)));
        assert_eq!(at(400, [1200.0, 500.0], false), FitDecision::None);
        assert_eq!(at(800, [1200.0, 500.0], false), FitDecision::None);
    }

    #[test]
    fn px_to_egui_points_avoids_double_scaling_with_text_zoom() {
        // 1366x696 px at native DPI 1.5 and launcher text_scale 1.5 -> pixels_per_point = 2.25.
        let pts = px_to_egui_points([1366.0, 696.0], 1.5 * 1.5);
        assert!((pts[0] * 2.25 - 1366.0).abs() < 1e-3);
        assert!((pts[1] * 2.25 - 696.0).abs() < 1e-3);

        let pts_2x = px_to_egui_points([1290.0, 696.0], 1.5 * 2.0);
        assert!((pts_2x[0] * 3.0 - 1290.0).abs() < 1e-3);
        assert!((pts_2x[1] * 3.0 - 696.0).abs() < 1e-3);
    }

    #[test]
    fn degenerate_tiny_work_area_never_returns_zero_or_inverted_bounds() {
        let tiny = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 120.0,
            bottom: 80.0,
        };
        let fit = fit_window(tiny, 1.5, [24.0, 58.0]);
        assert!(fit.inner_size_px[0] >= 1.0 && fit.inner_size_px[1] >= 1.0);
        assert!(fit.min_inner_size_px[0] >= 1.0 && fit.min_inner_size_px[1] >= 1.0);
        assert!(fit.min_inner_size_px[0] <= fit.inner_size_px[0]);
        assert!(fit.min_inner_size_px[1] <= fit.inner_size_px[1]);
    }

    #[test]
    fn zoom_change_skips_stale_viewport_frame_and_requests_repaint() {
        let work = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 1032.0,
        };
        let t0 = Instant::now();
        let mut tracker = FitTracker::default();

        // Startup at 100%: first frame records scale, second frame applies baseline min size.
        assert!(!tracker.sync_scale(1.0, 1.0));
        assert!(tracker.sync_scale(1.0, 1.0));
        let initial = tracker.step(FitInput {
            now: t0,
            work,
            fit_scale: 1.0,
            native_scale: 1.0,
            zoom: 1.0,
            insets_px: [0.0, 0.0],
            current_inner_px: Some([1400.0, 800.0]),
            current_outer_pos_px: Some([260.0, 116.0]),
            send_position: true,
            has_outer: true,
            dragging: false,
        });
        assert!(matches!(
            initial,
            FitDecision::Apply {
                clamp: RuntimeClamp {
                    inner_size_px: None,
                    outer_pos_px: None,
                    ..
                },
                send_min: true,
            }
        ));

        // While egui zoom is still 1.0 (before `new_zoom_factor` takes effect), rects match 1.0.
        assert!(tracker.sync_scale(1.0, 1.0));
        // Next frame: egui zoom is now 2.0, while viewport rects are still from the old 1.0 frame
        // (1400x800 would look like 2800x1600 if multiplied by 2.0). Must skip this frame.
        assert!(!tracker.sync_scale(1.0, 2.0));
        // Following frame: viewport rects are refreshed at 2.0 (700x400 * 2.0 = 1400x800).
        assert!(tracker.sync_scale(1.0, 2.0));
        let after_zoom = tracker.step(FitInput {
            now: t0 + Duration::from_millis(32),
            work,
            fit_scale: 1.0,
            native_scale: 1.0,
            zoom: 2.0,
            insets_px: [0.0, 0.0],
            current_inner_px: Some([1400.0, 800.0]),
            current_outer_pos_px: Some([260.0, 116.0]),
            send_position: true,
            has_outer: true,
            dragging: false,
        });
        assert!(matches!(
            after_zoom,
            FitDecision::Apply {
                clamp: RuntimeClamp {
                    inner_size_px: None,
                    outer_pos_px: None,
                    ..
                },
                send_min: true,
            }
        ));
    }

    #[test]
    fn same_monitor_manual_resize_past_work_area_clamps_after_settle() {
        let work = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1366.0,
            bottom: 696.0,
        };
        let t0 = Instant::now();
        let mut tracker = FitTracker::default();
        assert!(!tracker.sync_scale(1.5, 1.0));
        assert!(tracker.sync_scale(1.5, 1.0));

        // Initial settled window fills the 1366x696 work area.
        let _ = tracker.step(FitInput {
            now: t0,
            work,
            fit_scale: 1.5,
            native_scale: 1.5,
            zoom: 1.0,
            insets_px: [0.0, 0.0],
            current_inner_px: Some([1366.0, 696.0]),
            current_outer_pos_px: Some([0.0, 0.0]),
            send_position: true,
            has_outer: true,
            dragging: false,
        });
        assert_eq!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(16),
                work,
                fit_scale: 1.5,
                native_scale: 1.5,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1366.0, 696.0]),
                current_outer_pos_px: Some([0.0, 0.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::None
        );

        // User drags height from 696 px to 736 px while holding mouse button: never pull mid-drag.
        let resized = FitInput {
            now: t0 + Duration::from_millis(50),
            work,
            fit_scale: 1.5,
            native_scale: 1.5,
            zoom: 1.0,
            insets_px: [0.0, 0.0],
            current_inner_px: Some([1366.0, 736.0]),
            current_outer_pos_px: Some([0.0, 0.0]),
            send_position: true,
            has_outer: true,
            dragging: true,
        };
        assert!(matches!(
            tracker.step(resized),
            FitDecision::RepaintAfter(_)
        ));
        assert!(matches!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(500),
                work,
                fit_scale: 1.5,
                native_scale: 1.5,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1366.0, 736.0]),
                current_outer_pos_px: Some([0.0, 0.0]),
                send_position: true,
                has_outer: true,
                dragging: true,
            }),
            FitDecision::RepaintAfter(_)
        ));

        // Released at 600 ms (past settle deadline): clamps back to 696 px without resending min.
        let clamped = tracker.step(FitInput {
            now: t0 + Duration::from_millis(600),
            work,
            fit_scale: 1.5,
            native_scale: 1.5,
            zoom: 1.0,
            insets_px: [0.0, 0.0],
            current_inner_px: Some([1366.0, 736.0]),
            current_outer_pos_px: Some([0.0, 0.0]),
            send_position: true,
            has_outer: true,
            dragging: false,
        });
        assert_eq!(
            clamped,
            FitDecision::Apply {
                clamp: RuntimeClamp {
                    min_inner_size_px: [1290.0, 696.0],
                    inner_size_px: Some([1366.0, 696.0]),
                    outer_pos_px: None,
                },
                send_min: false,
            }
        );

        // Even if the WM ignores the clamp and stays at 736 px, settled_geom prevents looping.
        assert_eq!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(900),
                work,
                fit_scale: 1.5,
                native_scale: 1.5,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1366.0, 736.0]),
                current_outer_pos_px: Some([0.0, 0.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::None
        );
    }

    #[test]
    fn keyboard_zoom_mismatch_skips_only_transition_frame() {
        let work = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 1032.0,
        };
        let t0 = Instant::now();
        let mut tracker = FitTracker::default();
        assert!(!tracker.sync_scale(1.0, 1.0));
        assert!(tracker.sync_scale(1.0, 1.0));
        assert!(matches!(
            tracker.step(FitInput {
                now: t0,
                work,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([260.0, 116.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::Apply { send_min: true, .. }
        ));

        // Keyboard zoom switches egui zoom to 1.25 while cfg.text_scale stays 1.0.
        assert!(!tracker.sync_scale(1.0, 1.25));
        for _ in 0..60 {
            assert!(tracker.sync_scale(1.0, 1.25));
        }

        // First settled frame after keyboard zoom refreshes min size and subsequent frames rest.
        assert!(matches!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(32),
                work,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.25,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([260.0, 116.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::Apply {
                clamp: RuntimeClamp {
                    inner_size_px: None,
                    outer_pos_px: None,
                    ..
                },
                send_min: true,
            }
        ));
        assert_eq!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(48),
                work,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.25,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([260.0, 116.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::None
        );
    }

    #[test]
    fn cross_monitor_drag_defers_apply_and_retries_after_release_even_if_unchanged() {
        let large = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 1032.0,
        };
        let small = WorkArea {
            left: 1920.0,
            top: 0.0,
            right: 1920.0 + 1366.0,
            bottom: 696.0,
        };
        let t0 = Instant::now();
        let mut tracker = FitTracker::default();
        assert!(!tracker.sync_scale(1.0, 1.0));
        assert!(tracker.sync_scale(1.0, 1.0));
        assert!(matches!(
            tracker.step(FitInput {
                now: t0,
                work: large,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([260.0, 116.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::Apply { send_min: true, .. }
        ));

        // Entering the smaller monitor mid-drag defers refit until release and settle.
        assert!(matches!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(50),
                work: small,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([1920.0, 0.0]),
                send_position: true,
                has_outer: true,
                dragging: true,
            }),
            FitDecision::RepaintAfter(_)
        ));
        assert!(matches!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(100),
                work: small,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([1920.0, 0.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::RepaintAfter(_)
        ));

        // Once settled with unchanged geometry, Apply fires with send_min: true.
        assert_eq!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(450),
                work: small,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([1920.0, 0.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::Apply {
                clamp: RuntimeClamp {
                    min_inner_size_px: [860.0, 560.0],
                    inner_size_px: Some([1366.0, 696.0]),
                    outer_pos_px: None,
                },
                send_min: true,
            }
        );

        // If the WM ignores the post-release clamp, later frames do not loop.
        assert_eq!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(750),
                work: small,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([1920.0, 0.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::None
        );
    }

    #[test]
    fn cross_monitor_drag_preserves_send_min_when_window_moves_before_release() {
        let large = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 1032.0,
        };
        let small = WorkArea {
            left: 1920.0,
            top: 0.0,
            right: 1920.0 + 1366.0,
            bottom: 696.0,
        };
        let t0 = Instant::now();
        let mut tracker = FitTracker::default();
        assert!(!tracker.sync_scale(1.0, 1.0));
        assert!(tracker.sync_scale(1.0, 1.0));
        let _ = tracker.step(FitInput {
            now: t0,
            work: large,
            fit_scale: 1.0,
            native_scale: 1.0,
            zoom: 1.0,
            insets_px: [0.0, 0.0],
            current_inner_px: Some([1400.0, 800.0]),
            current_outer_pos_px: Some([260.0, 116.0]),
            send_position: true,
            has_outer: true,
            dragging: false,
        });

        assert!(matches!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(50),
                work: small,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([1920.0, 0.0]),
                send_position: true,
                has_outer: true,
                dragging: true,
            }),
            FitDecision::RepaintAfter(_)
        ));
        assert!(matches!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(100),
                work: small,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([1940.0, 0.0]),
                send_position: true,
                has_outer: true,
                dragging: true,
            }),
            FitDecision::RepaintAfter(_)
        ));
        assert_eq!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(500),
                work: small,
                fit_scale: 1.0,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([1940.0, 0.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::Apply {
                clamp: RuntimeClamp {
                    min_inner_size_px: [860.0, 560.0],
                    inner_size_px: Some([1366.0, 696.0]),
                    outer_pos_px: Some([1920.0, 0.0]),
                },
                send_min: true,
            }
        );
    }

    #[test]
    fn cross_monitor_drag_into_roomy_monitor_still_sends_pending_min() {
        let large = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 1032.0,
        };
        let second = WorkArea {
            left: 1920.0,
            top: 0.0,
            right: 1920.0 + 1366.0,
            bottom: 696.0,
        };
        let t0 = Instant::now();
        let mut tracker = FitTracker::default();
        assert!(!tracker.sync_scale(1.0, 1.0));
        assert!(tracker.sync_scale(1.0, 1.0));
        let _ = tracker.step(FitInput {
            now: t0,
            work: large,
            fit_scale: 1.0,
            native_scale: 1.0,
            zoom: 1.0,
            insets_px: [0.0, 0.0],
            current_inner_px: Some([1000.0, 600.0]),
            current_outer_pos_px: Some([100.0, 100.0]),
            send_position: true,
            has_outer: true,
            dragging: false,
        });

        assert!(matches!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(50),
                work: second,
                fit_scale: 1.5,
                native_scale: 1.5,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1000.0, 600.0]),
                current_outer_pos_px: Some([2000.0, 20.0]),
                send_position: true,
                has_outer: true,
                dragging: true,
            }),
            FitDecision::RepaintAfter(_)
        ));
        assert_eq!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(400),
                work: second,
                fit_scale: 1.5,
                native_scale: 1.5,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1000.0, 600.0]),
                current_outer_pos_px: Some([2000.0, 20.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::Apply {
                clamp: RuntimeClamp {
                    min_inner_size_px: [1290.0, 696.0],
                    inner_size_px: None,
                    outer_pos_px: None,
                },
                send_min: true,
            }
        );
    }

    #[test]
    fn native_scale_catchup_after_monitor_change_resends_min() {
        let large = WorkArea {
            left: 0.0,
            top: 0.0,
            right: 1920.0,
            bottom: 1032.0,
        };
        let hidpi = WorkArea {
            left: 1920.0,
            top: 0.0,
            right: 1920.0 + 1920.0,
            bottom: 984.0,
        };
        let t0 = Instant::now();
        let mut tracker = FitTracker::default();
        assert!(!tracker.sync_scale(1.0, 1.0));
        assert!(tracker.sync_scale(1.0, 1.0));
        let _ = tracker.step(FitInput {
            now: t0,
            work: large,
            fit_scale: 1.0,
            native_scale: 1.0,
            zoom: 1.0,
            insets_px: [0.0, 0.0],
            current_inner_px: Some([1400.0, 800.0]),
            current_outer_pos_px: Some([260.0, 116.0]),
            send_position: true,
            has_outer: true,
            dragging: false,
        });

        // Target monitor DPI is already 1.5 while winit has not yet updated native_scale.
        assert!(matches!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(50),
                work: hidpi,
                fit_scale: 1.5,
                native_scale: 1.0,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([2000.0, 20.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::Apply { send_min: true, .. }
        ));

        // Once winit delivers ScaleFactorChanged (native_scale catches up to 1.5), sync_scale
        // skips the stale transition frame and step() resends MinInnerSize with the fresh ppp.
        assert!(!tracker.sync_scale(1.5, 1.0));
        assert!(tracker.sync_scale(1.5, 1.0));
        assert!(matches!(
            tracker.step(FitInput {
                now: t0 + Duration::from_millis(82),
                work: hidpi,
                fit_scale: 1.5,
                native_scale: 1.5,
                zoom: 1.0,
                insets_px: [0.0, 0.0],
                current_inner_px: Some([1400.0, 800.0]),
                current_outer_pos_px: Some([2000.0, 20.0]),
                send_position: true,
                has_outer: true,
                dragging: false,
            }),
            FitDecision::Apply { send_min: true, .. }
        ));
    }
}
