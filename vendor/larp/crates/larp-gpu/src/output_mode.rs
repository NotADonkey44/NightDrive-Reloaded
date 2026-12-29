//! The output mode and the sizes of the display planes composited into it
//! are independent. In particular a 1080p scene can carry a 4K UI plane.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

type Size = (u32, u32);
static SELECTED: OnceLock<Size> = OnceLock::new();
static MAX_IMPLICIT: OnceLock<Size> = OnceLock::new();

/// The output sizes the title's resolution setting offers (its choices,
/// `LARP_RESOLUTION`'s and the F10 row's), set once at launch by the
/// settings: what a message may tell a player to pick.
static OFFERED: OnceLock<Vec<Size>> = OnceLock::new();

/// Sets the sizes the resolution setting takes (once; later calls change
/// nothing).
pub fn set_output_sizes(sizes: &[(u32, u32)]) {
    let _ = OFFERED.set(sizes.to_vec());
}

/// The sizes the resolution setting takes; empty until the settings set
/// them.
pub(crate) fn output_sizes() -> &'static [Size] {
    OFFERED.get().map_or(&[], Vec::as_slice)
}

/// Set at launch only; the title's resolution setting requires a restart.
pub fn set_present_size(width: u32, height: u32) {
    if width != 0 && height != 0 {
        let _ = SELECTED.set((width, height));
    }
}

/// Caps implicit swapchain sizing (used when no explicit resolution was requested)
/// so a high-res UI overlay plane does not inflate a default Series S swapchain to 4K.
pub fn set_default_present_cap(width: u32, height: u32) {
    if width != 0 && height != 0 {
        let _ = MAX_IMPLICIT.set((width, height));
    }
}

pub(crate) fn for_planes(scene: Size, overlays: impl Iterator<Item = Size>) -> Size {
    SCENE.store(u64::from(scene.0) << 32 | u64::from(scene.1), Ordering::Relaxed);
    resolve(SELECTED.get().copied(), MAX_IMPLICIT.get().copied(), scene, overlays)
}

/// The title's own picture (its first plane) as it last presented it, `w << 32 | h`; 0 before
/// the first.
static SCENE: AtomicU64 = AtomicU64::new(0);

/// A size that nothing the title renders is larger than, where one is known: the output size
/// the player chose (the resolution setting, `LARP_RESOLUTION`).
///
/// The setting writes the title's output size before the title runs, and the title sizes its
/// targets from it at every frame reset. The render size is a part of it and never above it:
/// the render scale's choices end at 1/1, and an upscaler's render size is at most its output
/// (`larp_core::upscale::scaled_size`). The title's own picture is taken into the bound once
/// one is presented, should it be larger than the chosen size.
///
/// Not known without a chosen size: the title then sizes its targets from its own saved
/// setting, which nothing shows before a picture is presented, which need not be the size of
/// its back buffers, and which the default cap of the output can be below.
pub(crate) fn render_bound() -> Option<Size> {
    let scene = SCENE.load(Ordering::Relaxed);
    bound(SELECTED.get().copied(), ((scene >> 32) as u32, scene as u32))
}

fn bound(selected: Option<Size>, scene: Size) -> Option<Size> {
    selected.map(|(width, height)| (width.max(scene.0), height.max(scene.1)))
}

fn resolve(selected: Option<Size>, cap: Option<Size>, scene: Size, overlays: impl Iterator<Item = Size>) -> Size {
    selected.unwrap_or_else(|| {
        let (w, h) = overlays.fold(scene, |(w, h), (x, y)| (w.max(x), h.max(y)));
        match cap {
            Some((cw, ch)) => (w.min(cw), h.min(ch)),
            None => (w, h),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_gameplay_and_hud_toggles_do_not_resize_an_explicit_output() {
        let hd = (1920, 1080);
        let uhd = (3840, 2160);
        for output in [hd, (2560, 1440), (3840, 1200), uhd] {
            for (scene, planes) in [(uhd, &[][..]), (hd, &[uhd][..]), (hd, &[][..]), (output, &[uhd][..])] {
                assert_eq!(resolve(Some(output), None, scene, planes.iter().copied()), output);
            }
        }
    }

    #[test]
    fn what_the_title_renders_is_bounded_by_a_chosen_size_alone() {
        let hd = (1920, 1080);
        // no chosen size: not known, whatever the title presented
        assert_eq!(bound(None, (0, 0)), None);
        assert_eq!(bound(None, hd), None);
        // the chosen size, from the start; a larger picture of the title's own widens it
        assert_eq!(bound(Some(hd), (0, 0)), Some(hd));
        assert_eq!(bound(Some(hd), (1280, 720)), Some(hd));
        assert_eq!(bound(Some(hd), (3840, 2160)), Some((3840, 2160)));
        assert_eq!(bound(Some((2560, 1080)), (1920, 1200)), Some((2560, 1200)));
    }

    #[test]
    fn without_a_mode_the_title_still_sizes_the_display_with_all_its_planes() {
        assert_eq!(resolve(None, None, (1280, 720), [].into_iter()), (1280, 720));
        assert_eq!(resolve(None, None, (1920, 1080), [(3840, 2160)].into_iter()), (3840, 2160));
        assert_eq!(resolve(None, None, (1920, 1200), [(2560, 1080)].into_iter()), (2560, 1200));
    }

    #[test]
    fn series_s_default_cap_prevents_4k_ui_overlay_from_inflating_swapchain_but_preserves_explicit_mode() {
        let cap = Some((1920, 1080));
        assert_eq!(resolve(None, cap, (1920, 1080), [(3840, 2160)].into_iter()), (1920, 1080));
        assert_eq!(resolve(None, cap, (1280, 720), [].into_iter()), (1280, 720));
        assert_eq!(resolve(Some((2560, 1440)), cap, (2560, 1440), [(3840, 2160)].into_iter()), (2560, 1440));
    }
}
